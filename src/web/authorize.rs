//! Signing the app in from the browser, at `/authorize`.
//!
//! The app opens this page in the device's own browser, where a password
//! manager works, and sees no password itself. Whoever is signed in there
//! approves it, and is sent back to the app with a code, which the app trades
//! for a session (`api::session::redeem`).
//!
//! It is OAuth's authorization code grant with PKCE, for the one client there
//! is. The app keeps a random verifier and sends only its SHA-256, so a code
//! seen on the way back is no use without it. A code goes only where that
//! device alone can catch it: the app's URL scheme, or a port of its own
//! loopback address. So a link sent to someone else can sign in nothing but
//! an app on their own device, and it asks first. It cannot tell the app from
//! another program there, so the page says when to go on and vouches for
//! nothing.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use askama::Template;
use askama_datastar::Csp;
use axum::Form;
use axum::extract::{OriginalUri, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use koan_kit_web as kit;
use parking_lot::Mutex;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use super::layout::Helpers as _;
use super::sign::{cross_site, redirect};
use super::{AppState, paths};
use crate::error::{AppError, AppResult};

/// How long a code waits for the app: it is redeemed as soon as it arrives.
const CODE_TTL: Duration = Duration::from_secs(60);
/// Where the app on a phone is sent back to: its URL scheme, which it holds
/// for the browser sheet it opened.
const APP: &str = "dither://signed-in";
/// The most a `state` may be: the app's is 43 characters.
const STATE_MAX: usize = 128;

/// Approvals waiting for the app that asked, by their code. In memory: a
/// server that restarts forgets them, and the app is approved again.
#[derive(Default)]
pub struct Codes(Mutex<HashMap<String, Approval>>);

struct Approval {
    account: i64,
    /// The secret of the browser's session it was approved from.
    session: String,
    challenge: String,
    expires: Instant,
}

impl Codes {
    /// A code for the app that made `challenge`, to be signed in as `account`
    /// while the browser's `session` lasts. An account has one at a time, so
    /// there are never more than there are accounts.
    fn issue(
        &self,
        account: i64,
        session: String,
        challenge: String,
    ) -> Result<String, koan_auth::AuthError> {
        let code = koan_auth::secret::random_token()?;
        let now = Instant::now();
        let mut codes = self.0.lock();
        codes.retain(|_, a| a.expires > now && a.account != account);
        let expires = now + CODE_TTL;
        codes.insert(
            code.clone(),
            Approval {
                account,
                session,
                challenge,
                expires,
            },
        );
        Ok(code)
    }

    /// The secret of the session that approved the app holding `verifier`, for
    /// the `code` it was given. A code is spent by asking, right or wrong. The
    /// session may have ended since (`Db::session_from`).
    pub fn redeem(&self, code: &str, verifier: &str) -> Option<String> {
        let approval = self.0.lock().remove(code)?;
        let made = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let holds = approval.expires > Instant::now() && approval.challenge == made;
        holds.then_some(approval.session)
    }
}

/// What the app asks, in the page's address and again in its form.
#[derive(Deserialize)]
#[serde(default)]
#[derive(Default)]
pub(super) struct Request {
    /// The verifier's SHA-256, in base64url.
    challenge: String,
    /// Sent back as it came, for the app to know its own answer by.
    state: String,
    /// Where the answer goes.
    to: String,
}

impl Request {
    /// Where the answer goes, as the page's policy names it, or nothing for a
    /// request the app would not make.
    fn source(&self) -> Option<String> {
        let plain = |s: &str| {
            s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        };
        let asked = self.challenge.len() == 43
            && plain(&self.challenge)
            && (1..=STATE_MAX).contains(&self.state.len())
            && plain(&self.state);
        asked.then(|| returns_to(&self.to)).flatten()
    }
}

/// `to` as a policy's source, when it is an address of the app's.
fn returns_to(to: &str) -> Option<String> {
    if to == APP {
        return Some("dither:".into());
    }
    let port = to
        .strip_prefix("http://127.0.0.1:")?
        .strip_suffix("/signed-in")?;
    let number: u16 = port.parse().ok()?;
    // As a number is written, so that nothing else is let through as one.
    (number > 0 && number.to_string() == port).then(|| format!("http://127.0.0.1:{port}"))
}

#[derive(Template)]
#[template(path = "sign/authorize.html")]
struct AuthorizePage {
    /// Whose session the app is given, and what it asked; `None` for a
    /// request the app would not make.
    asked: Option<(String, Request)>,
    /// Where someone else signs in, to come back here.
    elsewhere: String,
}

crate::i18n::translated!(AuthorizePage);

pub(super) async fn form(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(request): Query<Request>,
) -> AppResult<Response> {
    let here = uri.path_and_query().map_or("/", |p| p.as_str());
    let Some(source) = request.source() else {
        return page(StatusCode::BAD_REQUEST, Csp::new(), None, "");
    };
    let Some(session) = crate::auth::extract::current(&state, &headers).await else {
        return Ok(redirect(&paths::login_next(here), &[]));
    };
    // Browsers hold the redirect a form is answered with to the page's
    // `form-action` as well.
    let policy = Csp::new().allow("form-action", source);
    page(
        StatusCode::OK,
        policy,
        Some((session.username, request)),
        here,
    )
}

fn page(
    status: StatusCode,
    policy: Csp,
    asked: Option<(String, Request)>,
    here: &str,
) -> AppResult<Response> {
    let html = AuthorizePage {
        asked,
        elsewhere: paths::logout_next(here),
    }
    .render()
    .map_err(|e| AppError::Internal(e.into()))?;
    let mut response = (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        axum::response::Html(html),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_SECURITY_POLICY, policy.header_value());
    Ok(response)
}

pub(super) async fn approve(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(request): Form<Request>,
) -> AppResult<Response> {
    if !koan_auth::web::same_origin(&headers) {
        return Ok(cross_site());
    }
    if request.source().is_none() {
        return page(StatusCode::BAD_REQUEST, Csp::new(), None, "");
    }
    let session = crate::auth::extract::current(&state, &headers).await;
    let secret = crate::auth::session::secret(&headers);
    let (Some(session), Some(secret)) = (session, secret) else {
        let again = paths::authorize(&request.challenge, &request.state, &request.to);
        return Ok(redirect(&paths::login_next(&again), &[]));
    };
    let code = state
        .app_codes
        .issue(session.user_id, secret.to_string(), request.challenge)
        .map_err(|e| AppError::Internal(e.into()))?;
    tracing::info!(username = %session.username, "approved the app");
    let answer = [("code", code.as_str()), ("state", &request.state)];
    Ok(redirect(
        &format!("{}?{}", request.to, paths::query(&answer)),
        &[],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_goes_only_to_the_app_on_this_device() {
        assert_eq!(returns_to(APP).as_deref(), Some("dither:"));
        assert_eq!(
            returns_to("http://127.0.0.1:49152/signed-in").as_deref(),
            Some("http://127.0.0.1:49152")
        );
        for elsewhere in [
            "",
            "dither://signed-in/",
            "dither://shared/x",
            "https://evil.example/signed-in",
            "http://127.0.0.1/signed-in",
            "http://127.0.0.1:0/signed-in",
            "http://127.0.0.1:+80/signed-in",
            "http://127.0.0.1:080/signed-in",
            "http://127.0.0.1:80@evil.example/signed-in",
            "http://127.0.0.1:80/other",
            "http://127.0.0.1:80/signed-in?x=/signed-in",
            "http://localhost:80/signed-in",
        ] {
            assert_eq!(returns_to(elsewhere), None, "{elsewhere:?}");
        }
    }
}
