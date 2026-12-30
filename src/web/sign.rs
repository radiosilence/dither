//! Signing in: `/login`, `/setup` and `/join`, the pages that sign someone
//! in, and `/auth/logout`, the link that signs them out. An account that asks
//! for more than its password goes on to [`second`], and a passkey does
//! without one.
//!
//! Each page's form posts back to it. A form cannot carry the header the
//! app's writes need, so these posts prove they came from this origin the way
//! a browser does (`koan_auth::web::same_origin`). Every password goes through
//! the one verifier (`koan_auth::password::Verifier`), with its ceiling on
//! argon2 and its budget of failures per account, and every post counts
//! against its address's allowance.

pub(super) mod second;

use axum::Form;
use axum::extract::{Query, State};
use axum::http::{Extensions, HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};

use askama::Template;
use koan_auth::accounts::AccountError;
use koan_auth::password::Refused;
use koan_kit_web as kit;

use super::layout::Helpers as _;
use super::routes::index::Albums;
use super::{AppState, paths};
use crate::auth::cookie::{SESSION_COOKIE, clear_cookie, session_id, set_cookie};
use crate::auth::session::SESSION_TTL;
use crate::db::SignIn;
use crate::error::{AppError, AppResult};

/// A path on this site to return to: anything else would make the sign-in
/// page an open redirect (`koan_auth::web::local_path`), and these pages
/// themselves would loop.
fn local(next: Option<&str>) -> String {
    next.and_then(koan_auth::web::local_path)
        .filter(|p| {
            ![paths::LOGIN, paths::SETUP, paths::JOIN, "/auth/"]
                .iter()
                .any(|own| p.starts_with(own))
        })
        .map_or_else(|| Albums::at().to_string(), str::to_string)
}

pub(super) fn redirect(location: &str, cookies: &[String]) -> Response {
    let mut response = (
        StatusCode::SEE_OTHER,
        [
            (header::LOCATION, location),
            (header::CACHE_CONTROL, "no-store"),
        ],
    )
        .into_response();
    for cookie in cookies {
        if let Ok(value) = cookie.parse() {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

/// Signed in with the session `secret` opens: its cookie, and the end of any
/// session the browser held before.
async fn signed_in(state: &AppState, headers: &HeaderMap, secret: &str, to: &str) -> Response {
    if let Some(old) = session_id(headers)
        && let Err(e) = state.db.end_session(old).await
    {
        tracing::warn!(error = %e, "ending the session a sign-in replaced failed");
    }
    redirect(
        to,
        &[set_cookie(
            SESSION_COOKIE,
            secret,
            SESSION_TTL.as_secs() as i64,
        )],
    )
}

/// A post from another site: a status alone, since words here would be
/// outside the templates, for a request nobody meant to make.
pub(super) fn cross_site() -> Response {
    StatusCode::FORBIDDEN.into_response()
}

/// Why a sign-in page is shown again. Each is said in the template's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Problem {
    Wrong,
    TooMany,
    Busy,
    WrongCode,
    Mismatch,
    Short,
    BadUsername,
    BadInvite,
    WrongSecond,
    WrongPasskey,
    /// The second step took too long, or too many tries.
    Over,
    /// Too many wrong codes in a row: none is looked at any more.
    Locked,
}

impl Problem {
    fn status(self) -> StatusCode {
        match self {
            Problem::Wrong | Problem::WrongSecond | Problem::WrongPasskey | Problem::Over => {
                StatusCode::UNAUTHORIZED
            }
            Problem::Locked => StatusCode::LOCKED,
            Problem::TooMany => StatusCode::TOO_MANY_REQUESTS,
            Problem::Busy => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::BAD_REQUEST,
        }
    }

    /// The problem an account's refusal is, or the failure to report.
    fn of(e: AccountError) -> Result<Self, AppError> {
        match e {
            AccountError::ShortPassword => Ok(Problem::Short),
            AccountError::BadUsername | AccountError::Reserved(_) => Ok(Problem::BadUsername),
            AccountError::BadInvite | AccountError::NoSuchUser(_) => Ok(Problem::BadInvite),
            e => Err(AppError::Internal(e.into())),
        }
    }
}

#[derive(Template)]
#[template(path = "sign/login.html")]
struct LoginPage {
    next: String,
    username: String,
    /// Browsers allow passkeys at this server's address.
    passkeys: bool,
    problem: Option<Problem>,
}

#[derive(Template)]
#[template(path = "sign/setup.html")]
struct SetupPage {
    username: String,
    problem: Option<Problem>,
}

#[derive(Template)]
#[template(path = "sign/join.html")]
struct JoinPage {
    /// Put back after a refused post; the page's script fills it, and the
    /// username, from the link the first time.
    invite: String,
    username: String,
    problem: Option<Problem>,
}

crate::i18n::translated!(LoginPage, second::SecondPage, SetupPage, JoinPage);

fn page(template: &impl Template, problem: Option<Problem>) -> AppResult<Response> {
    let html = template
        .render()
        .map_err(|e| AppError::Internal(e.into()))?;
    Ok((
        problem.map_or(StatusCode::OK, Problem::status),
        [(header::CACHE_CONTROL, "no-store")],
        axum::response::Html(html),
    )
        .into_response())
}

#[derive(serde::Deserialize)]
pub(super) struct Next {
    next: Option<String>,
}

pub(super) async fn login_form(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<Next>,
) -> AppResult<Response> {
    let next = local(q.next.as_deref());
    if crate::auth::extract::current(&state, &headers)
        .await
        .is_some()
    {
        return Ok(redirect(&next, &[]));
    }
    // Nobody to sign in as yet: the first admin comes first.
    if !state.db.has_accounts().await? {
        return Ok(redirect(paths::SETUP, &[]));
    }
    page(
        &LoginPage {
            next,
            username: String::new(),
            passkeys: state.config.relying_party().is_some(),
            problem: None,
        },
        None,
    )
}

#[derive(serde::Deserialize)]
pub(super) struct LoginForm {
    username: String,
    password: String,
    #[serde(default)]
    next: String,
}

pub(super) async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    extensions: Extensions,
    Form(f): Form<LoginForm>,
) -> AppResult<Response> {
    if !koan_auth::web::same_origin(&headers) {
        return Ok(cross_site());
    }
    let next = local(Some(&f.next));
    let username = f.username.trim().to_string();
    let refused = |problem| {
        page(
            &LoginPage {
                next: next.clone(),
                username: username.clone(),
                passkeys: state.config.relying_party().is_some(),
                problem: Some(problem),
            },
            Some(problem),
        )
    };
    let from = super::client::client_ip(&state.config, &headers, &extensions);
    if !state.sign_ins.allow(from) || state.verifier.spent(&username, from) {
        return refused(Problem::TooMany);
    }
    let user = state.db.account_named(&username).await?;
    let checking = state.clone();
    let (name, password) = (username.clone(), f.password);
    let checked =
        tokio::task::spawn_blocking(move || checking.verifier.verify(&name, &password, user))
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
    let user = match checked {
        Ok(user) => user,
        Err(Refused::Wrong) => {
            state.verifier.failed(&username);
            return refused(Problem::Wrong);
        }
        Err(Refused::Busy) => return refused(Problem::Busy),
    };
    let key = state.config.totp_key();
    match state
        .db
        .sign_in(user.clone(), None, key, SESSION_TTL)
        .await?
    {
        SignIn::Done(user, secret) => {
            state.verifier.signed_in(&username, from);
            tracing::info!(username = %user.username, "signed in");
            Ok(signed_in(&state, &headers, &secret, &next).await)
        }
        SignIn::Second { .. } => second::ask(&state, &user, next).await,
        SignIn::Changed | SignIn::Wrong | SignIn::Locked => refused(Problem::Wrong),
    }
}

pub(super) async fn setup_form(State(state): State<AppState>) -> AppResult<Response> {
    if state.db.has_accounts().await? {
        return Ok(redirect(paths::LOGIN, &[]));
    }
    page(
        &SetupPage {
            username: String::new(),
            problem: None,
        },
        None,
    )
}

#[derive(serde::Deserialize)]
pub(super) struct SetupForm {
    code: String,
    username: String,
    password: String,
    confirm: String,
}

/// The first admin, made with the code the server logged at start. Whoever
/// reached an empty server first would otherwise become its admin, and its
/// database can be empty for worse reasons than a new install, such as a
/// bucket with no copy to restore.
pub(super) async fn setup(
    State(state): State<AppState>,
    headers: HeaderMap,
    extensions: Extensions,
    Form(f): Form<SetupForm>,
) -> AppResult<Response> {
    if !koan_auth::web::same_origin(&headers) {
        return Ok(cross_site());
    }
    if state.db.has_accounts().await? {
        return Ok(redirect(paths::LOGIN, &[]));
    }
    let refused = |problem| {
        page(
            &SetupPage {
                username: f.username.clone(),
                problem: Some(problem),
            },
            Some(problem),
        )
    };
    let from = super::client::client_ip(&state.config, &headers, &extensions);
    if !state.sign_ins.allow(from) {
        return refused(Problem::TooMany);
    }
    if !state
        .setup
        .as_ref()
        .is_some_and(|code| code.matches(&f.code))
    {
        return refused(Problem::WrongCode);
    }
    if f.password != f.confirm {
        return refused(Problem::Mismatch);
    }
    match state
        .db
        .create_first_admin(&f.username, &f.password, SESSION_TTL)
        .await
    {
        Ok((user, secret)) => {
            tracing::warn!(username = %user.username, %from, "the first admin was made through /setup");
            Ok(signed_in(&state, &headers, &secret, &Albums::at().to_string()).await)
        }
        // Someone else finished first: theirs is the server now.
        Err(AccountError::AlreadySetUp) => Ok(redirect(paths::LOGIN, &[])),
        Err(e) => refused(Problem::of(e)?),
    }
}

pub(super) async fn join_form() -> AppResult<Response> {
    page(
        &JoinPage {
            invite: String::new(),
            username: String::new(),
            problem: None,
        },
        None,
    )
}

#[derive(serde::Deserialize)]
pub(super) struct JoinForm {
    #[serde(default)]
    invite: String,
    password: String,
    confirm: String,
}

/// An invite's account gets the password its owner chose, which spends the
/// invite, and is signed in, once its second step is answered if it has one.
pub(super) async fn join(
    State(state): State<AppState>,
    headers: HeaderMap,
    extensions: Extensions,
    Form(f): Form<JoinForm>,
) -> AppResult<Response> {
    if !koan_auth::web::same_origin(&headers) {
        return Ok(cross_site());
    }
    let public = state.config.signing_key.public.clone();
    // Whose account it is, from the invite rather than the form, for the
    // page shown again.
    let username = state
        .db
        .invited(f.invite.trim(), public.clone())
        .await
        .map(|user| user.username)
        .unwrap_or_default();
    let refused = |problem| {
        page(
            &JoinPage {
                invite: f.invite.clone(),
                username: username.clone(),
                problem: Some(problem),
            },
            Some(problem),
        )
    };
    let from = super::client::client_ip(&state.config, &headers, &extensions);
    if !state.sign_ins.allow(from) {
        return refused(Problem::TooMany);
    }
    if f.password != f.confirm {
        return refused(Problem::Mismatch);
    }
    match state
        .db
        .join(f.invite.trim(), public, &f.password, SESSION_TTL)
        .await
    {
        Ok((user, secret)) => {
            tracing::info!(username = %user.username, "joined from an invite");
            let home = Albums::at().to_string();
            match secret {
                Some(secret) => Ok(signed_in(&state, &headers, &secret, &home).await),
                None => second::ask(&state, &user, home).await,
            }
        }
        Err(e) => refused(Problem::of(e)?),
    }
}

pub(super) async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<Next>,
) -> Response {
    // Another site's link or script cannot sign anyone out: browsers say
    // where a navigation came from. One that says nothing, an older browser,
    // is let through.
    if headers
        .get("sec-fetch-site")
        .is_some_and(|v| v != "same-origin" && v != "none")
    {
        return redirect(&Albums::at().to_string(), &[]);
    }
    if let Some(id) = session_id(&headers)
        && let Err(e) = state.db.end_session(id).await
    {
        tracing::warn!(error = %e, "ending a session failed");
    }
    redirect(&local(q.next.as_deref()), &[clear_cookie(SESSION_COOKIE)])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The set-up page shows the username it was given back when it refuses
    /// one; the fixture's server has accounts, so it never shows the page,
    /// and the guard checks it drawn here.
    #[test]
    fn the_setup_page_escapes_its_username_once() {
        use askama_datastar::escaping::{Guard, escaped};
        const NAME: &str = r#"<b>who</b>"&'"#;
        let page = SetupPage {
            username: NAME.into(),
            problem: Some(Problem::Mismatch),
        }
        .render()
        .unwrap();
        let guard = Guard::new(&[NAME])
            .templates(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"))
            .unwrap();
        assert_eq!(guard.problems(&page), []);
        assert!(page.contains(&escaped(NAME)));
    }

    #[test]
    fn only_a_local_path_is_returned_to() {
        assert_eq!(local(Some("/albums/abc?x=1")), "/albums/abc?x=1");
        assert_eq!(local(Some("//evil.example/x")), "/");
        assert_eq!(local(Some("https://evil.example")), "/");
        assert_eq!(local(Some("/\\evil.example")), "/");
        // Browsers strip these before parsing, leaving `//evil.example`.
        for sneaky in [
            "/\t/evil.example",
            "/\n/evil.example",
            "/\r/evil.example",
            "/ /evil.example",
            "/\u{0}/x",
        ] {
            assert_eq!(local(Some(sneaky)), "/", "{sneaky:?}");
        }
        assert_eq!(local(None), "/");
        // The sign-in pages themselves would loop.
        assert_eq!(local(Some("/login?next=/x")), "/");
        assert_eq!(local(Some("/auth/logout")), "/");
    }
}
