//! The second step of a sign-in, at `/login/second`, for an account that asks
//! for more than its password, and a passkey signing in on its own.
//!
//! The password's page is answered with the second step's, which holds a
//! ticket for the sign-in (`koan_auth::second_factor::Tickets`): in memory, for
//! five minutes and five answers, after which the password is asked for again.
//! A passkey signs a challenge the sign-in page's script asks for first, so
//! that loading the page keeps nothing here.

use axum::Json;
use koan_auth::second_factor::{Purpose, Ticket, Tickets};
use koan_auth::webauthn;

use super::*;
use crate::db::{Answer, SignIn, password_mark};

/// Sign-ins part way through and keys being registered, by what each waits
/// for: apart, so that asking for many of one crowds out none of another.
#[derive(Default)]
pub struct Waiting {
    /// The password was right, and the second step is awaited.
    pub second: Tickets,
    /// Challenges for a passkey to sign in with on its own.
    pub passkeys: Tickets,
    /// Keys being registered from Account.
    pub keys: Tickets,
}

#[derive(Template)]
#[template(path = "sign/second.html")]
pub(super) struct SecondPage {
    next: String,
    /// The ticket's id and the mark of the password it was opened for.
    ticket: String,
    username: String,
    /// A code from an authenticator app will do, and not a recovery code only.
    totp: bool,
    /// What the browser is asked of the account's keys, as JSON, when it has
    /// any and this server's address allows them.
    keys: Option<String>,
    problem: Option<Problem>,
}

/// Asks `user`, whose password was right, for their second step.
pub(super) async fn ask(
    state: &AppState,
    user: &koan_auth::users::UserRow,
    next: String,
) -> AppResult<Response> {
    let opened = state
        .waiting
        .second
        .open(user.id, &user.username, Purpose::SignIn);
    let (id, held) = opened.map_err(|e| AppError::Internal(e.into()))?;
    let ticket = format!("{id}.{}", password_mark(&id, user));
    second_page(state, ticket, &held, next, None).await
}

async fn second_page(
    state: &AppState,
    ticket: String,
    held: &Ticket,
    next: String,
    problem: Option<Problem>,
) -> AppResult<Response> {
    let (ids, totp) = state.db.second_steps(held.user_id).await?;
    let keys = state
        .config
        .relying_party()
        .filter(|_| !ids.is_empty())
        .map(|rp| webauthn::request_options(&rp, &held.challenge, &ids).to_string());
    page(
        &SecondPage {
            next,
            ticket,
            username: held.username.clone(),
            totp,
            keys,
            problem,
        },
        problem,
    )
}

/// The sign-in page again, saying why.
fn start_over(state: &AppState, next: String, problem: Problem) -> AppResult<Response> {
    let page_ = LoginPage {
        next,
        username: String::new(),
        passkeys: state.config.relying_party().is_some(),
        problem: Some(problem),
    };
    page(&page_, Some(problem))
}

#[derive(serde::Deserialize)]
pub(in crate::web) struct SecondForm {
    ticket: String,
    #[serde(default)]
    next: String,
    #[serde(default)]
    code: String,
    /// A key's answer, as the page's script wrote it.
    #[serde(default)]
    assertion: String,
}

pub(in crate::web) async fn second(
    State(state): State<AppState>,
    headers: HeaderMap,
    extensions: Extensions,
    Form(f): Form<SecondForm>,
) -> AppResult<Response> {
    if !koan_auth::web::same_origin(&headers) {
        return Ok(cross_site());
    }
    let next = local(Some(&f.next));
    let from = crate::web::client::client_ip(&state.config, &headers, &extensions);
    if !state.sign_ins.allow(from) {
        return start_over(&state, next, Problem::TooMany);
    }
    // Held while it is answered, so that answers racing each other cannot
    // both be looked at, and given back unless it was right.
    let tickets = &state.waiting.second;
    let (id, mark) = f.ticket.split_once('.').unwrap_or_default();
    let Some(held) = tickets.take(id, Purpose::SignIn) else {
        return start_over(&state, next, Problem::Over);
    };
    if state.verifier.codes_spent(&held.username) {
        tickets.missed_answer(id, held);
        return start_over(&state, next, Problem::TooMany);
    }
    let answer = match (state.config.relying_party(), f.assertion.is_empty()) {
        (Some(rp), false) => serde_json::from_str(&f.assertion)
            .map_or(Answer::Code(String::new()), |a| Answer::Key(rp, a)),
        _ => Answer::Code(f.code),
    };
    let key = state.config.totp_key();
    let signed = state
        .db
        .second_step((id, mark), held.clone(), answer, key, SESSION_TTL)
        .await;
    match signed {
        Ok(SignIn::Done(user, secret)) => {
            state.verifier.signed_in(&user.username, from);
            tracing::info!(username = %user.username, "signed in with a second step");
            Ok(signed_in(&state, &headers, &secret, &next).await)
        }
        Ok(SignIn::Locked) => start_over(&state, next, Problem::Locked),
        Ok(SignIn::Wrong) => {
            state.verifier.code_failed(&held.username);
            tickets.missed_answer(id, held);
            // On the same ticket, whose tries and time run on.
            match tickets.get(id, Purpose::SignIn) {
                Some(held) => {
                    let problem = Some(Problem::WrongSecond);
                    second_page(&state, f.ticket.clone(), &held, next, problem).await
                }
                None => start_over(&state, next, Problem::Over),
            }
        }
        Ok(SignIn::Second { .. } | SignIn::Changed) => start_over(&state, next, Problem::Over),
        Err(e) => {
            tickets.give_back(id, held);
            Err(e.into())
        }
    }
}

/// What a passkey signs to sign in on its own: the ticket that holds the
/// challenge, and what the browser is asked. Signs nobody in, so it has an
/// allowance of its own: the sign-in page asks as it loads.
pub(in crate::web) async fn challenge(
    State(state): State<AppState>,
    headers: HeaderMap,
    extensions: Extensions,
) -> AppResult<Response> {
    if !koan_auth::web::same_origin(&headers) {
        return Ok(cross_site());
    }
    let Some(rp) = state.config.relying_party() else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let from = crate::web::client::client_ip(&state.config, &headers, &extensions);
    if !state.passkey_challenges.allow(from) {
        return Ok(StatusCode::TOO_MANY_REQUESTS.into_response());
    }
    let opened = state.waiting.passkeys.open(0, "", Purpose::Passkey);
    let (ticket, held) = opened.map_err(|e| AppError::Internal(e.into()))?;
    let options = webauthn::passkey_options(&rp, &held.challenge);
    let asked = Json(serde_json::json!({ "ticket": ticket, "options": options }));
    Ok(([(header::CACHE_CONTROL, "no-store")], asked).into_response())
}

#[derive(serde::Deserialize)]
pub(in crate::web) struct PasskeyForm {
    ticket: String,
    #[serde(default)]
    next: String,
    /// The passkey's answer, as the page's script wrote it.
    assertion: String,
}

pub(in crate::web) async fn passkey(
    State(state): State<AppState>,
    headers: HeaderMap,
    extensions: Extensions,
    Form(f): Form<PasskeyForm>,
) -> AppResult<Response> {
    if !koan_auth::web::same_origin(&headers) {
        return Ok(cross_site());
    }
    let next = local(Some(&f.next));
    let from = crate::web::client::client_ip(&state.config, &headers, &extensions);
    if !state.sign_ins.allow(from) {
        return start_over(&state, next, Problem::TooMany);
    }
    // A challenge is answered once, right or wrong.
    let Some(held) = state.waiting.passkeys.take(&f.ticket, Purpose::Passkey) else {
        return start_over(&state, next, Problem::Over);
    };
    let assertion = serde_json::from_str(&f.assertion).ok();
    let (Some(rp), Some(assertion)) = (state.config.relying_party(), assertion) else {
        return start_over(&state, next, Problem::WrongPasskey);
    };
    let signed = state
        .db
        .passkey_sign_in(rp, held.challenge, assertion, SESSION_TTL)
        .await?;
    match signed {
        SignIn::Done(user, secret) => {
            state.verifier.signed_in(&user.username, from);
            tracing::info!(username = %user.username, "signed in with a passkey");
            Ok(signed_in(&state, &headers, &secret, &next).await)
        }
        _ => start_over(&state, next, Problem::WrongPasskey),
    }
}

/// A page only a form leads to, loaded by itself: back to the start.
pub(in crate::web) async fn from_the_start() -> Response {
    redirect(paths::LOGIN, &[])
}
