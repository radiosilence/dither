//! Signing an app in and out. An app trades a code from the browser
//! (`web::authorize`), or a username and password, for the secret a browser's
//! cookie would hold, which it sends as a bearer token from then on
//! (`auth::session::secret`). It is the same kind of session: thirty days,
//! ended by signing out, a new password or the account's deletion. Either way
//! counts against the same limits as the sign-in page, and a password goes
//! through the same verifier and is not enough for an account that asks for a
//! second step.
//!
//! ```text
//! POST   /api/session   {username, password, code?} → {token, expires, account: {username, role}}
//! POST   /api/session/code   {code, verifier} → {token, expires, account}
//! POST   /api/session/renew                   → {token, expires, account}: the same token, or a new one in its last week
//! DELETE /api/session                         → 204
//! GET    /api/me                              → {account, version, public_url, links, limits}
//! ```

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use koan_auth::password::Refused;
use serde::Deserialize;

use super::answers::{Account, ApiError, Limits, Me, MeLinks, SignedIn};
use super::error;
use crate::auth::session::{SESSION_TTL, Session};
use crate::db::SignIn;
use crate::error::AppError;
use crate::upload::CHUNK;
use crate::web::{AppState, paths};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credentials {
    username: String,
    password: String,
    /// From an authenticator app, or a recovery code, for an account that asks
    /// for one.
    code: Option<String>,
}

impl Account {
    pub(super) fn of(session: &Session) -> Self {
        Self::named(&session.username, session.role)
    }

    fn named(username: &str, role: koan_auth::Role) -> Self {
        Self {
            username: username.to_string(),
            role: role.as_str().to_string(),
        }
    }
}

/// A session for an app. Refused as the sign-in page refuses: wrong, too
/// many tries from this address or at this account, or the verifier busy.
/// The body is JSON, which a cross-site form cannot send, and the answer is
/// read only by whoever asked, so it needs no origin check: nothing is set
/// in a browser.
pub async fn sign_in(
    State(state): State<AppState>,
    headers: HeaderMap,
    extensions: axum::http::Extensions,
    Json(f): Json<Credentials>,
) -> Response {
    let username = f.username.trim().to_string();
    let from = crate::web::client::client_ip(&state.config, &headers, &extensions);
    if !state.sign_ins.allow(from) || state.verifier.spent(&username, from) {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many tries: wait a minute",
        );
    }
    let user = match state.db.account_named(&username).await {
        Ok(user) => user,
        Err(e) => return AppError::from(e).into_response(),
    };
    let checking = state.clone();
    let (name, password) = (username.clone(), f.password);
    let checked =
        tokio::task::spawn_blocking(move || checking.verifier.verify(&name, &password, user)).await;
    let user = match checked {
        Ok(Ok(user)) => user,
        Ok(Err(Refused::Wrong)) => {
            state.verifier.failed(&username);
            return error(StatusCode::UNAUTHORIZED, "wrong username or password");
        }
        Ok(Err(Refused::Busy)) => {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "too many sign-ins at once: try again",
            );
        }
        Err(e) => return AppError::Internal(e.into()).into_response(),
    };
    let code = f.code.filter(|c| !c.trim().is_empty());
    if code.is_some() && state.verifier.codes_spent(&username) {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many wrong codes: wait a minute",
        );
    }
    let key = state.config.totp_key();
    match state.db.sign_in(user, code, key, SESSION_TTL).await {
        Ok(SignIn::Done(user, token)) => {
            state.verifier.signed_in(&username, from);
            tracing::info!(username = %user.username, "an app signed in");
            opened(&user, token)
        }
        Ok(SignIn::Second { totp }) => {
            let needed = ApiError {
                error: if totp {
                    "this account asks for a code too, from its authenticator app or a recovery code"
                } else {
                    "this account asks for a passkey or security key too: sign in through the browser, or send a recovery code"
                }
                .into(),
                second_factor: true,
            };
            (StatusCode::UNAUTHORIZED, Json(needed)).into_response()
        }
        Ok(SignIn::Wrong) => {
            state.verifier.code_failed(&username);
            error(StatusCode::UNAUTHORIZED, "wrong code")
        }
        Ok(SignIn::Locked) => error(
            StatusCode::LOCKED,
            "too many wrong codes in a row: sign in with a passkey, or ask an admin to turn two-step sign-in off",
        ),
        Ok(SignIn::Changed) => error(StatusCode::UNAUTHORIZED, "wrong username or password"),
        Err(e) => AppError::from(e).into_response(),
    }
}

/// A session just opened, as its app keeps it.
fn opened(user: &koan_auth::users::UserRow, token: String) -> Response {
    Json(SignedIn {
        token,
        expires: crate::db::now() / 1000 + SESSION_TTL.as_secs() as i64,
        account: Account::named(&user.username, user.role),
    })
    .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Redeem {
    code: String,
    verifier: String,
}

/// A session for the app that was approved in a browser, for the code it was
/// sent back with.
pub async fn redeem(
    State(state): State<AppState>,
    headers: HeaderMap,
    extensions: axum::http::Extensions,
    Json(r): Json<Redeem>,
) -> Response {
    let from = crate::web::client::client_ip(&state.config, &headers, &extensions);
    if !state.sign_ins.allow(from) {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many tries: wait a minute",
        );
    }
    let over = || {
        error(
            StatusCode::UNAUTHORIZED,
            "that sign-in is over: start it again",
        )
    };
    let Some(session) = state.app_codes.redeem(&r.code, &r.verifier) else {
        return over();
    };
    match state.db.session_from(&session, SESSION_TTL).await {
        Ok(None) => over(),
        Ok(Some((user, token))) => {
            tracing::info!(username = %user.username, "an app signed in from a browser");
            opened(&user, token)
        }
        Err(e) => AppError::from(e).into_response(),
    }
}

/// An app's session with at least [`RENEW_WITHIN`] still to run: the one it
/// sent while that holds, so asking often makes nothing, and otherwise a new
/// one of [`SESSION_TTL`]. The old one is left to run out rather than ended
/// here, so an answer lost on the way cannot sign the app out; the app ends
/// it once the new one is kept. Only a bearer token is renewed: a browser's
/// cookie session is not traded for a token. A new password still ends
/// every session, renewed ones too.
pub async fn renew(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
) -> Response {
    // The session this request was signed in by must be the bearer token's:
    // with a cookie as well, the session would be the cookie's, and its
    // account would be given a token.
    let secret = match crate::auth::session::bearer(&headers) {
        Some(bearer) if crate::auth::session::secret(&headers) == Some(bearer) => bearer,
        _ => return error(StatusCode::BAD_REQUEST, "only an app's session is renewed"),
    };
    let expires = match state.db.session_expires(secret).await {
        Ok(Some(expires)) => expires,
        // Ended between reading it and now.
        Ok(None) => return error(StatusCode::UNAUTHORIZED, "signed out"),
        Err(e) => return AppError::from(e).into_response(),
    };
    let now = crate::db::now() / 1000;
    if expires - now > RENEW_WITHIN.as_secs() as i64 {
        return Json(SignedIn {
            token: secret.to_string(),
            expires,
            account: Account::of(&session),
        })
        .into_response();
    }
    match state.db.session_from(secret, SESSION_TTL).await {
        Ok(Some((user, token))) => opened(&user, token),
        Ok(None) => error(StatusCode::UNAUTHORIZED, "signed out"),
        Err(e) => AppError::from(e).into_response(),
    }
}

/// How near its end a session is renewed: a week, so an app opened weekly
/// never has to sign in again.
pub const RENEW_WITHIN: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

/// Ends the session the request carries: what signing out of an app does.
pub async fn sign_out(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(secret) = crate::auth::session::secret(&headers)
        && let Err(e) = state.db.end_session(secret).await
    {
        return AppError::from(e).into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Who the app is signed in as, and what this server takes, so an app can
/// refuse a file before sending it and know where share links point. `links`
/// names the addresses no album or photo does, so an app knows only this
/// one and `/api/session`.
pub async fn me(State(state): State<AppState>, Extension(session): Extension<Session>) -> Json<Me> {
    let videos = state.uploads.max_video_bytes();
    Json(Me {
        account: Account::of(&session),
        version: env!("CARGO_PKG_VERSION").to_string(),
        public_url: state.config.public_url.clone(),
        links: MeLinks {
            broadcast: (session.admin() && state.config.live.is_some())
                .then(|| paths::API_BROADCAST.to_string()),
            uploads: paths::API_UPLOADS.to_string(),
            albums: paths::API_ALBUMS.to_string(),
            photos: paths::API_PHOTOS.to_string(),
            known: paths::API_PHOTOS_KNOWN.to_string(),
            trash: paths::API_PHOTOS_TRASH.to_string(),
            restore: paths::API_PHOTOS_RESTORE.to_string(),
            purge: paths::API_PHOTOS_PURGE.to_string(),
            library: paths::API_LIBRARY.to_string(),
            maps: paths::API_MAPS.to_string(),
            changes: paths::API_CHANGES.to_string(),
            session: paths::API_SESSION.to_string(),
            renew: paths::API_SESSION_RENEW.to_string(),
        },
        limits: Limits {
            picture_bytes: state.config.max_upload_bytes,
            pixels: state.config.max_pixels,
            video_bytes: videos,
            video_seconds: videos.map(|_| state.config.video.max_seconds),
            chunk: CHUNK,
        },
    })
}
