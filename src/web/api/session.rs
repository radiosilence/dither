//! Signing an app in and out. An app sends a username and password once and
//! is given the secret a browser's cookie would hold, which it sends as a
//! bearer token from then on (`auth::session::secret`). It is the same kind
//! of session: thirty days, ended by signing out, a new password or the
//! account's deletion, and counted against the same limits as the sign-in
//! page, through the same verifier.
//!
//! ```text
//! POST   /api/session   {username, password} → {token, expires, account: {username, role}}
//! DELETE /api/session                         → 204
//! GET    /api/me                              → {account, version, public_url, links, limits}
//! ```

use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, extract};
use koan_auth::password::Refused;
use serde::{Deserialize, Serialize};

use super::error;
use crate::auth::session::{SESSION_TTL, Session};
use crate::error::AppError;
use crate::upload::CHUNK;
use crate::web::{AppState, paths};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignIn {
    username: String,
    password: String,
}

#[derive(Serialize)]
pub(super) struct Account {
    username: String,
    /// `admin`, `user` or `readonly`: a readonly account's writes are refused.
    role: &'static str,
}

impl Account {
    pub(super) fn of(session: &Session) -> Self {
        Self::named(&session.username, session.role)
    }

    fn named(username: &str, role: koan_auth::Role) -> Self {
        Self {
            username: username.to_string(),
            role: role.as_str(),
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
    Json(f): Json<SignIn>,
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
    match checked {
        Ok(Ok(user)) => {
            state.verifier.signed_in(&username, from);
            let token = match state.db.open_session(user.id, SESSION_TTL).await {
                Ok(token) => token,
                Err(e) => return AppError::from(e).into_response(),
            };
            tracing::info!(username = %user.username, "an app signed in");
            Json(serde_json::json!({
                "token": token,
                "expires": crate::db::now() / 1000 + SESSION_TTL.as_secs() as i64,
                "account": Account::named(&user.username, user.role),
            }))
            .into_response()
        }
        Ok(Err(Refused::Wrong)) => {
            state.verifier.failed(&username);
            error(StatusCode::UNAUTHORIZED, "wrong username or password")
        }
        Ok(Err(Refused::Busy)) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "too many sign-ins at once: try again",
        ),
        Err(e) => AppError::Internal(e.into()).into_response(),
    }
}

/// Ends the session the request carries: what signing out of an app does.
pub async fn sign_out(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(secret) = crate::auth::session::secret(&headers)
        && let Err(e) = state.db.end_session(secret).await
    {
        return AppError::from(e).into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Serialize)]
struct Limits {
    /// The largest picture taken, in bytes, and in pixels.
    picture_bytes: u64,
    pixels: u64,
    /// The largest video taken, and the longest; `null` when this server
    /// takes none.
    video_bytes: Option<u64>,
    video_seconds: Option<u64>,
    /// What a chunk of an upload is sent in.
    chunk: u64,
}

/// Who the app is signed in as, and what this server takes, so an app can
/// refuse a file before sending it and know where share links point. `links`
/// names the addresses no album or image does, so an app knows only this
/// one and `/api/session`.
pub async fn me(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
) -> extract::Json<serde_json::Value> {
    let videos = state.uploads.max_video_bytes();
    Json(serde_json::json!({
        "account": Account::of(&session),
        "version": env!("CARGO_PKG_VERSION"),
        "public_url": state.config.public_url,
        "links": {
            "albums": paths::API_ALBUMS,
            "move": paths::API_IMAGES_MOVE,
            "delete": paths::API_IMAGES_DELETE,
            "changes": paths::API_CHANGES,
            "session": paths::API_SESSION,
        },
        "limits": Limits {
            picture_bytes: state.config.max_upload_bytes,
            pixels: state.config.max_pixels,
            video_bytes: videos,
            video_seconds: videos.map(|_| state.config.video.max_seconds),
            chunk: CHUNK,
        },
    }))
}
