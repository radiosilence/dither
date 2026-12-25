//! What is done to photos chosen together, wherever they are looked at:
//! putting them in the trash, or in an album, which answers with a flash
//! leading there. The page they were chosen on follows by itself. The dialogs
//! such a page opens are here too, and what tells it that an action was made.

use askama::Template;
use askamastar::{post, view};
use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{Response, Result};
use koan_kit_web as kit;

use super::mover;
use crate::auth::session::Session;
use crate::db::{TITLE_MAX, cut};
use crate::error::{AppError, AppResult};
use crate::web::AppState;
use crate::web::layout::{Draw, Helpers as _};
use crate::web::routes::albums::id::Album;

/// Putting the photos ticked in the selection in the trash.
#[post("/photos/trash")]
pub struct TrashChosen {
    ids: Vec<String>,
}

/// The dialogs a page of photos opens: the viewer, and the albums to put
/// photos in.
#[view("_signed-in/_writer/photos/-dialogs.html")]
pub struct Dialogs {
    /// The album whose page they are on, or nothing for the library's.
    pub of: String,
}

/// Why a change asked for in the page's question failed, as the question says
/// it.
#[derive(Template)]
#[template(path = "_signed-in/_writer/photos/-failed.html", escape = "none")]
struct Refused {
    /// What was to be done to this many photos; else to an album.
    photos: Option<u64>,
}

crate::i18n::translated!(Refused, Dialogs, Moved);

pub type Failed = (StatusCode, String);

pub fn refused(photos: Option<u64>) -> Failed {
    let words = Refused { photos }.draw();
    (StatusCode::INTERNAL_SERVER_ERROR, words.into())
}

/// What tells the page that an action on the photos chosen was made, so its
/// script closes the viewer and ends the choice: a cancel or a failed request
/// does neither.
#[derive(Template)]
#[template(path = "_signed-in/_writer/photos/-done.html")]
struct Done;

/// What tells the page that photo `id` has gone from what is looked through,
/// so a viewer still showing it moves on.
#[derive(Template)]
#[template(path = "_signed-in/_writer/photos/-gone.html")]
struct Gone {
    id: String,
}

/// [`Done`], as an event that appends it to the page.
pub fn done() -> askama_datastar::PatchElements {
    tell(&Done)
}

/// [`Gone`], likewise.
pub fn gone(id: String) -> askama_datastar::PatchElements {
    tell(&Gone { id })
}

fn tell(what: &impl Template) -> askama_datastar::PatchElements {
    what.draw()
        .patch()
        .selector("body")
        .mode(askama_datastar::ElementPatchMode::Append)
}

pub async fn trash_chosen(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    TrashChosen { ids }: TrashChosen,
) -> Result<Response, Failed> {
    trash(&state, &session, ids).await?;
    Ok(askama_datastar::events([done().into()]))
}

pub async fn trash(state: &AppState, session: &Session, ids: Vec<String>) -> Result<(), Failed> {
    let asked = ids.len() as u64;
    let moved = state.db.trash(session.user_id, ids, true).await;
    moved.map(drop).map_err(|error| {
        tracing::warn!(%error, "putting photos in the trash failed");
        refused(Some(asked))
    })
}

/// The photos named in `ids`, comma-separated, as the sheet's address and
/// form carry them.
pub fn listed(ids: &str) -> Vec<String> {
    ids.split(',')
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

/// The flash that answers, leading to where the photos went.
#[derive(Template)]
#[template(path = "_signed-in/_writer/photos/-moved.html")]
struct Moved {
    count: u64,
    to: String,
    /// They left the album they were in.
    moved: bool,
}

/// Putting photos in an album, out of the one they were chosen in or as well.
#[post("/photos/move")]
pub struct Move {
    /// Comma-separated.
    ids: String,
    /// The album to put them in, or empty for a new one called `title`.
    to: String,
    #[default(String::new())]
    title: String,
    /// The album to take them out of, or empty.
    #[default(String::new())]
    from: String,
    /// They stay in it all the same.
    #[default(false)]
    keep: bool,
}

pub async fn move_photos(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Move {
        ids,
        to,
        title,
        from,
        keep,
    }: Move,
) -> AppResult<Response> {
    let who = session.user_id;
    let to = if to.is_empty() {
        let title = cut(&title, TITLE_MAX);
        let made = state
            .db
            .create_album(who, &session.library, None, &title)
            .await?;
        made.ok_or(AppError::NotFound)?.id
    } else {
        to
    };
    let from = (!from.is_empty() && !keep).then_some(from);
    let moved = from.is_some();
    // The count says if some did not go: deleted meanwhile, or not theirs.
    let count = state.db.add_to_album(who, &to, listed(&ids), from).await?;
    let moved = Moved {
        count: count as u64,
        to: Album::at(&to).to_string(),
        moved,
    };
    Ok(askama_datastar::events([
        kit::Sheet::dismiss("mover").into(),
        moved.draw().patch().into(),
        done().into(),
    ]))
}
