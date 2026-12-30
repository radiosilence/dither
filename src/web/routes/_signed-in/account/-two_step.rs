//! Two-step sign-in on the Account page: an authenticator app, passkeys and
//! security keys, and the recovery codes that stand in for them. The rules are
//! `koan_auth::second_factor`'s, and what each change does to the account's
//! sessions is `db::factors`'.
//!
//! The section can be changed only once the password has been typed in it, which
//! `auth::confirmed` remembers of the browser for a while: a session alone may
//! be one somebody came by. The page as it loads never shows it open, so what
//! an authenticator app is set up with is only ever in the answer to an action.
//!
//! Every action answers with the section as it then stands. A key is added in
//! two requests, with the browser asking the person for it in between: the
//! page's script (`browser/passkey.ts`) fetches a challenge, and sends what the
//! browser made of it with the form.

use askama::Template;
use askama_datastar::Html;
use askamastar::post;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use koan_auth::second_factor::{self as factor, Factors, Purpose, SecondFactorError};
use koan_auth::webauthn;
use koan_kit_web as kit;

use crate::auth::cookie::session_id;
use crate::auth::session::{SESSION_TTL, Session};
use crate::db::{Browser, Changed};
use crate::error::{AppError, AppResult};
use crate::i18n::Words;
use crate::web::AppState;
use crate::web::layout::Draw;
use crate::web::routes::_signed_in::account::{Outcome, check_password, keep_signed_in};

/// Typing the password, which every change below asks for.
#[post("/account/two-step/open")]
pub struct Open {
    password: String,
}

/// Setting up an authenticator app, or starting that again.
#[post("/account/two-step/app")]
pub struct BeginApp {}

/// Turning the app on, with the code it shows.
#[post("/account/two-step/app/confirm")]
pub struct ConfirmApp {
    code: String,
}

/// Removing the app, or giving up on setting it up.
#[post("/account/two-step/app/remove")]
pub struct RemoveApp {}

/// What the browser is asked to make a key for.
#[post("/account/two-step/keys/begin")]
pub struct BeginKey {}

#[post("/account/two-step/keys")]
pub struct AddKey {
    name: String,
    ticket: String,
    /// A [`webauthn::Registration`], as the page's script wrote it.
    registration: String,
}

#[post("/account/two-step/keys/{id}/remove")]
pub struct RemoveKey {
    id: i64,
}

#[post("/account/two-step/codes")]
pub struct NewCodes {}

/// Why a second step was not changed. Each is said in the template's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    AlreadyOn,
    NothingPending,
    WrongCode,
    TooMany,
    TooManyKeys,
    KeyTaken,
    KeyRefused,
    BadName,
    TooSlow,
    WrongPassword,
    TooManyPasswords,
    Busy,
    /// The password was typed too long ago, or never.
    Closed,
    /// The session ended meanwhile.
    Lapsed,
}

impl Problem {
    fn of(e: SecondFactorError) -> AppResult<Self> {
        match e {
            SecondFactorError::AlreadyOn => Ok(Problem::AlreadyOn),
            SecondFactorError::NothingPending => Ok(Problem::NothingPending),
            SecondFactorError::WrongCode => Ok(Problem::WrongCode),
            SecondFactorError::TooManyKeys => Ok(Problem::TooManyKeys),
            SecondFactorError::KeyTaken => Ok(Problem::KeyTaken),
            SecondFactorError::WebAuthn(_) => Ok(Problem::KeyRefused),
            SecondFactorError::Db(e) => Err(e.into()),
            SecondFactorError::Auth(e) => Err(AppError::Internal(e.into())),
        }
    }

    /// Whether it is said beside the keys, rather than the app.
    fn of_a_key(self) -> bool {
        matches!(
            self,
            Problem::TooManyKeys
                | Problem::KeyTaken
                | Problem::KeyRefused
                | Problem::BadName
                | Problem::TooSlow
        )
    }
}

#[derive(Template)]
#[template(path = "_signed-in/account/-two_step.html")]
struct TwoStep {
    username: String,
    factors: Factors,
    /// This browser has just typed the password, and may change what is here.
    open: bool,
    setup: Option<Setup>,
    /// Browsers allow keys at this server's address.
    keys_allowed: bool,
    /// Recovery codes just made, shown this once.
    codes: Vec<String>,
    problem: Option<Problem>,
}

/// An authenticator app being set up: its QR code, and the key to type instead,
/// in fours as the apps show it.
struct Setup {
    qr: Option<kit::Qr<'static>>,
    key: String,
}

crate::i18n::translated!(TwoStep);

impl TwoStep {
    async fn read(state: &AppState, session: &Session, open: bool) -> AppResult<Self> {
        let key = state.config.totp_key();
        let two_step = state.db.two_step(session.user_id, key).await?;
        Ok(Self {
            username: session.username.clone(),
            factors: two_step.factors,
            open,
            setup: two_step.pending.filter(|_| open).map(|secret| {
                // Named for the server, to be told from another's in the app.
                let host = state.config.app_host();
                let uri = koan_auth::totp::key_uri(
                    &format!("dïther ({host})"),
                    &session.username,
                    &secret,
                );
                let key = koan_auth::totp::base32(&secret);
                let fours = key.as_bytes().chunks(4).map(String::from_utf8_lossy);
                Setup {
                    qr: kit::Qr::new(&uri),
                    key: fours.collect::<Vec<_>>().join(" "),
                }
            }),
            keys_allowed: state.config.relying_party().is_some(),
            codes: Vec::new(),
            problem: None,
        })
    }

    /// What is asked before a step is removed: `last` of the only one, with
    /// which two-step sign-in goes.
    fn question(&self, last: &Words, other: Words) -> Words {
        let steps = usize::from(self.factors.totp) + self.factors.keys.len();
        if steps == 1 { last.clone() } else { other }
    }
}

/// The section, for the page.
pub async fn section(state: &AppState, session: &Session) -> AppResult<Html> {
    Ok(TwoStep::read(state, session, false).await?.draw())
}

/// The browser asking, if it has just typed the password.
fn browser(state: &AppState, session: &Session, headers: &HeaderMap) -> Option<Browser> {
    let secret = session_id(headers)?;
    Some(Browser {
        id: session.user_id,
        secret: secret.to_string(),
        password_hash: state.confirmed.password(secret)?,
    })
}

/// The answer to a change: the section, and the new session's cookie when the
/// change ended the one it was made from.
async fn answer(
    state: &AppState,
    session: &Session,
    browser: &Browser,
    changed: Result<Option<Changed>, SecondFactorError>,
) -> AppResult<Response> {
    let (open, changed, problem) = match changed {
        Ok(Some(changed)) => (true, changed, None),
        Ok(None) => (false, Changed::default(), Some(Problem::Lapsed)),
        Err(e) => (true, Changed::default(), Some(Problem::of(e)?)),
    };
    let section = TwoStep {
        codes: changed.codes.unwrap_or_default(),
        problem,
        ..TwoStep::read(state, session, open).await?
    };
    let mut response = askama_datastar::events(vec![section.draw().patch().into()]);
    if let Some(secret) = changed.secret {
        state.confirmed.moved(&browser.secret, &secret);
        keep_signed_in(&mut response, &secret)?;
    }
    Ok(response)
}

/// The section with why nothing was changed, `open` or asking for the password.
async fn refused(
    state: &AppState,
    session: &Session,
    open: bool,
    problem: Problem,
) -> AppResult<Response> {
    let section = TwoStep {
        problem: Some(problem),
        ..TwoStep::read(state, session, open).await?
    };
    Ok(askama_datastar::events(vec![section.draw().patch().into()]))
}

pub async fn open(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    Open { password }: Open,
) -> AppResult<Response> {
    let Some(secret) = session_id(&headers) else {
        return refused(&state, &session, false, Problem::Lapsed).await;
    };
    let problem = match check_password(&state, &session, password).await? {
        Ok(hash) => {
            state.confirmed.record(secret, hash);
            let section = TwoStep::read(&state, &session, true).await?;
            return Ok(askama_datastar::events(vec![section.draw().patch().into()]));
        }
        Err(Outcome::TooMany) => Problem::TooManyPasswords,
        Err(Outcome::Busy) => Problem::Busy,
        Err(Outcome::Lapsed) => Problem::Lapsed,
        Err(_) => Problem::WrongPassword,
    };
    refused(&state, &session, false, problem).await
}

pub async fn begin_app(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    _: BeginApp,
) -> AppResult<Response> {
    let Some(browser) = browser(&state, &session, &headers) else {
        return refused(&state, &session, false, Problem::Closed).await;
    };
    let key = state.config.totp_key();
    let begun = state.db.begin_totp(browser.clone(), key, SESSION_TTL).await;
    answer(&state, &session, &browser, begun).await
}

pub async fn confirm_app(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    ConfirmApp { mut code }: ConfirmApp,
) -> AppResult<Response> {
    // As apps space it, which signing in takes too.
    code.retain(|c| !c.is_whitespace() && c != '-');
    let Some(browser) = browser(&state, &session, &headers) else {
        return refused(&state, &session, false, Problem::Closed).await;
    };
    if state.verifier.codes_spent(&session.username) {
        return refused(&state, &session, true, Problem::TooMany).await;
    }
    let key = state.config.totp_key();
    let confirmed = state
        .db
        .confirm_totp(browser.clone(), key, code, SESSION_TTL)
        .await;
    match &confirmed {
        Ok(Some(_)) => {
            tracing::info!(username = %session.username, "authenticator app turned on");
        }
        Err(SecondFactorError::WrongCode) => state.verifier.code_failed(&session.username),
        _ => {}
    }
    answer(&state, &session, &browser, confirmed).await
}

pub async fn remove_app(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    _: RemoveApp,
) -> AppResult<Response> {
    let Some(browser) = browser(&state, &session, &headers) else {
        return refused(&state, &session, false, Problem::Closed).await;
    };
    let removed = state.db.remove_totp(browser.clone(), SESSION_TTL).await;
    if let Ok(Some(Changed { removed: true, .. })) = removed {
        tracing::info!(username = %session.username, "authenticator app removed");
    }
    answer(&state, &session, &browser, removed).await
}

/// A ticket that holds the challenge, and what the browser is asked for.
pub async fn begin_key(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    _: BeginKey,
) -> AppResult<Response> {
    if browser(&state, &session, &headers).is_none() {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let Some(rp) = state.config.relying_party() else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let id = session.user_id;
    let (has, _) = state.db.second_steps(id).await?;
    let (ticket, held) = state
        .waiting
        .keys
        .open(id, &session.username, Purpose::Register)
        .map_err(|e| AppError::Internal(e.into()))?;
    let options = webauthn::creation_options(
        &rp,
        &factor::user_handle(id),
        &session.username,
        &held.challenge,
        &has,
    );
    let asked = Json(serde_json::json!({ "ticket": ticket, "options": options }));
    Ok(([(header::CACHE_CONTROL, "no-store")], asked).into_response())
}

pub async fn add_key(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    new: AddKey,
) -> AppResult<Response> {
    let Some(browser) = browser(&state, &session, &headers) else {
        return refused(&state, &session, false, Problem::Closed).await;
    };
    let held = state.waiting.keys.take(&new.ticket, Purpose::Register);
    let held = held.filter(|t| t.user_id == session.user_id);
    let (Some(held), Some(rp)) = (held, state.config.relying_party()) else {
        return refused(&state, &session, true, Problem::TooSlow).await;
    };
    let Some(name) = factor::key_name(&new.name) else {
        return refused(&state, &session, true, Problem::BadName).await;
    };
    let made = serde_json::from_str(&new.registration)
        .ok()
        .and_then(|made| webauthn::register(&rp, &held.challenge, &made).ok());
    let Some(credential) = made else {
        return refused(&state, &session, true, Problem::KeyRefused).await;
    };
    let added = state
        .db
        .add_key(browser.clone(), name, credential, SESSION_TTL)
        .await;
    if let Ok(Some(_)) = added {
        tracing::info!(username = %session.username, "passkey or security key added");
    }
    answer(&state, &session, &browser, added).await
}

pub async fn remove_key(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    RemoveKey { id: key }: RemoveKey,
) -> AppResult<Response> {
    let Some(browser) = browser(&state, &session, &headers) else {
        return refused(&state, &session, false, Problem::Closed).await;
    };
    let removed = state.db.remove_key(browser.clone(), key, SESSION_TTL).await;
    if let Ok(Some(Changed { removed: true, .. })) = removed {
        tracing::info!(username = %session.username, key, "passkey or security key removed");
    }
    answer(&state, &session, &browser, removed).await
}

pub async fn new_codes(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    _: NewCodes,
) -> AppResult<Response> {
    let Some(browser) = browser(&state, &session, &headers) else {
        return refused(&state, &session, false, Problem::Closed).await;
    };
    let made = state
        .db
        .new_recovery_codes(browser.clone(), SESSION_TTL)
        .await;
    answer(&state, &session, &browser, made).await
}
