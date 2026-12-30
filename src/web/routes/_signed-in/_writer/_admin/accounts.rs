//! Accounts, at `/accounts`: the admins' page of accounts.
//!
//! An admin makes an account with a username and a role, and is given an
//! invite link to send its owner, who chooses a password with it. The
//! account's password until then is generated and told to nobody. Inviting an
//! account again sends a new link and changes nothing; resetting its password
//! signs it out everywhere and withdraws every link sent before, which is how
//! a link that went to the wrong place is taken back. Turning an account's
//! two-step sign-in off is for someone who has lost theirs. Deleting an account
//! deletes its albums and their files. The last admin can be neither demoted
//! nor deleted (koan-auth's rules), and an admin does not delete themselves
//! here.
//!
//! This page is not live. An action whose answer is nowhere else, an invite
//! link or why a name was refused, draws the outcome and the list if an account
//! changed. Deleting an account leads to the page.

use askama::Template;
use askama_datastar::{Html, PatchSignals};
use askamastar::{Address as _, Page, get, post, view};
use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{Redirect, Response, Result};
use koan_auth::Role;
use koan_auth::accounts::AccountError;
use koan_kit_web as kit;

use crate::auth::session::Session;
use crate::error::{AppError, AppResult};
use crate::web::AppState;
use crate::web::layout::{Draw, Frame, Helpers as _, Name, human};
use crate::web::paths;
use crate::web::routes::__root::SignedIn;

/// The signal the new account's name is bound to: the page's own, never sent,
/// so a made account's answer can empty it.
pub const NEW_USER: &str = "_newuser";

#[get("/accounts")]
pub struct Accounts {}

/// Making an account.
#[post("/accounts")]
pub struct Create {
    newuser: String,
    newrole: Role,
}

/// A new invite link for an account.
#[post("/accounts/{id}/invite")]
pub struct Invite {
    id: i64,
}

/// Resetting an account's password.
#[post("/accounts/{id}/reset")]
pub struct Reset {
    id: i64,
}

/// Turning an account's two-step sign-in off.
#[post("/accounts/{id}/two-step/off")]
pub struct TwoStepOff {
    id: i64,
}

#[post("/accounts/{id}/role")]
pub struct SetRole {
    id: i64,
    role: Role,
}

#[post("/accounts/{id}/delete")]
pub struct Delete {
    id: i64,
}

#[view("_signed-in/_writer/_admin/accounts/page.html")]
pub struct AccountsPage {
    frame: Frame,
    outcome: Html,
    list: Html,
}

/// The accounts, each with what can be done to it.
#[derive(Template)]
#[template(path = "_signed-in/_writer/_admin/accounts/-list.html")]
struct List {
    accounts: Vec<Row>,
}

struct Row {
    id: i64,
    username: String,
    role: Role,
    photos: u64,
    size: String,
    two_step: bool,
    /// The admin looking.
    me: bool,
}

/// The roles to choose from, worded by the template that asks: the words
/// are the template's, so a translator reaches them.
pub fn roles(
    user: impl Into<kit::Text<'static>>,
    readonly: impl Into<kit::Text<'static>>,
    admin: impl Into<kit::Text<'static>>,
) -> [kit::Choice<'static>; 3] {
    [
        kit::Choice::new(Role::User.as_str(), user),
        kit::Choice::new(Role::Readonly.as_str(), readonly),
        kit::Choice::new(Role::Admin.as_str(), admin),
    ]
}

/// Why an account was not changed. Each is said in the template's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    Taken,
    BadUsername,
    LastAdmin,
    Yourself,
    Gone,
}

/// What the last action on the page came to.
enum Shown {
    Nothing,
    Invite {
        username: String,
        link: String,
        /// The account's password was reset to send it.
        reset: bool,
    },
    Problem(Problem),
}

#[derive(Template)]
#[template(path = "_signed-in/_writer/_admin/accounts/-outcome.html")]
struct Outcome {
    shown: Shown,
}

/// A [`Problem`] in words, for the page's question.
#[derive(Template)]
#[template(
    path = "_signed-in/_writer/_admin/accounts/-refused.html",
    escape = "none"
)]
struct Refused {
    problem: Problem,
}

crate::i18n::translated!(AccountsPage, List, Outcome, Refused);

/// The problem an account's refusal is, or the failure to report.
fn problem(e: AccountError) -> AppResult<Problem> {
    match e {
        AccountError::Taken(_) => Ok(Problem::Taken),
        AccountError::BadUsername | AccountError::Reserved(_) => Ok(Problem::BadUsername),
        AccountError::LastAdmin => Ok(Problem::LastAdmin),
        AccountError::NoSuchUser(_) => Ok(Problem::Gone),
        e => Err(AppError::Internal(e.into())),
    }
}

async fn list(state: &AppState, session: &Session) -> AppResult<Html> {
    let accounts = state
        .db
        .accounts()
        .await?
        .into_iter()
        .map(|a| Row {
            me: a.id == session.user_id,
            id: a.id,
            username: a.username,
            role: a.role,
            photos: a.photos,
            size: human(a.bytes),
            two_step: a.two_step,
        })
        .collect();
    Ok(List { accounts }.draw())
}

impl Page for Accounts {
    type Cx = SignedIn;
    type View = AccountsPage;

    async fn load(&self, (State(state), Extension(session)): &SignedIn) -> Result<AccountsPage> {
        Ok(AccountsPage {
            frame: Frame::new(state, session, Name::Accounts),
            outcome: Outcome {
                shown: Shown::Nothing,
            }
            .draw(),
            list: list(state, session).await?,
        })
    }
}

/// An answer redrawing the outcome and, with `list`, the accounts.
fn answer(shown: Shown, list: Option<Html>) -> Response {
    let mut events = vec![Outcome { shown }.draw().patch().into()];
    events.extend(list.map(|l| l.patch().into()));
    askama_datastar::events(events)
}

/// The answer to a change that was not made, as the question which asked for it
/// says it.
fn refused(problem: Problem) -> (StatusCode, String) {
    let words = Refused { problem }.draw();
    (StatusCode::UNPROCESSABLE_ENTITY, words.into())
}

async fn invited(state: &AppState, id: i64, reset: bool) -> AppResult<Shown> {
    match state
        .db
        .invite(id, state.config.signing_key.private.clone())
        .await
    {
        Ok((user, token)) => Ok(Shown::Invite {
            link: paths::invite(&state.config.app_url, &user.username, &token),
            username: user.username,
            reset,
        }),
        Err(e) => Ok(Shown::Problem(problem(e)?)),
    }
}

pub async fn create(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Create { newuser, newrole }: Create,
) -> AppResult<Response> {
    let role = newrole;
    let shown = match state.db.create_account(&newuser, role).await {
        Ok(user) => {
            tracing::info!(username = %user.username, %role, by = %session.username, "account made");
            invited(&state, user.id, false).await?
        }
        Err(e) => Shown::Problem(problem(e)?),
    };
    let made = matches!(shown, Shown::Invite { .. });
    let mut events = vec![
        Outcome { shown }.draw().patch().into(),
        list(&state, &session).await?.patch().into(),
    ];
    if made {
        let emptied = serde_json::Map::from_iter([(NEW_USER.to_string(), "".into())]);
        events.push(PatchSignals::new(serde_json::Value::from(emptied).to_string()).into());
    }
    Ok(askama_datastar::events(events))
}

pub async fn invite(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Invite { id }: Invite,
) -> AppResult<Response> {
    let shown = invited(&state, id, false).await?;
    if let Shown::Invite { username, .. } = &shown {
        tracing::info!(%username, by = %session.username, "invite made");
    }
    Ok(answer(shown, None))
}

pub async fn reset(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Reset { id }: Reset,
) -> Result<Response> {
    // It would sign them out, with the link shown once the only way back in.
    if id == session.user_id {
        return Err(refused(Problem::Yourself).into());
    }
    let user = match state.db.reset_password(id).await {
        Ok(user) => user,
        Err(e) => return Err(refused(problem(e)?).into()),
    };
    tracing::info!(username = %user.username, by = %session.username, "password reset");
    Ok(answer(invited(&state, id, true).await?, None))
}

pub async fn two_step_off(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    TwoStepOff { id }: TwoStepOff,
) -> Result<Response> {
    // Their own is on Account, which leaves them signed in.
    if id == session.user_id {
        return Err(refused(Problem::Yourself).into());
    }
    let user = match state.db.turn_off_two_step(id).await {
        Ok(user) => user,
        Err(e) => return Err(refused(problem(e)?).into()),
    };
    tracing::info!(username = %user.username, by = %session.username, "two-step sign-in turned off");
    let list = list(&state, &session).await?;
    Ok(answer(Shown::Nothing, Some(list)))
}

pub async fn set_role(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    SetRole { id, role }: SetRole,
) -> AppResult<Response> {
    let shown = match state.db.set_role(id, role).await {
        Ok(user) => {
            tracing::info!(username = %user.username, %role, by = %session.username, "role changed");
            Shown::Nothing
        }
        Err(e) => Shown::Problem(problem(e)?),
    };
    // Redrawn either way, so a refused change shows the role as it is.
    Ok(answer(shown, Some(list(&state, &session).await?)))
}

pub async fn delete(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Delete { id }: Delete,
) -> Result<Redirect> {
    if id == session.user_id {
        return Err(refused(Problem::Yourself).into());
    }
    let files = match state.db.delete_account(id).await {
        Ok(files) => files,
        Err(e) => return Err(refused(problem(e)?).into()),
    };
    let count = files.len();
    crate::store::discard(&state.store, &state.db, files).await;
    tracing::info!(account = id, files = count, by = %session.username, "account deleted");
    Ok(Accounts::at().redirect())
}
