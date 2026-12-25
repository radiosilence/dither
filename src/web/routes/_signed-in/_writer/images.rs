//! What is done to several images of an album: deleting those chosen, and moving
//! them, which answers with a flash leading to the album they went to. The page
//! they left follows.

use askama::Template;
use askamastar::post;
use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{Response, Result};
use koan_kit_web as kit;

use crate::auth::session::Session;
use crate::db::{TITLE_MAX, cut};
use crate::error::AppResult;
use crate::web::AppState;
use crate::web::layout::Draw;
use crate::web::routes::albums::id::Album;

/// Deleting the images ticked in the selection.
#[post("/images/delete")]
pub struct DeleteChosen {
    ids: Vec<String>,
}

/// Why a change asked for in the page's question failed, as the question says
/// it.
#[derive(Template)]
#[template(path = "_signed-in/_writer/images/-failed.html", escape = "none")]
struct Refused {
    /// Deleting this many images; else the album.
    images: Option<u64>,
}

crate::i18n::translated!(Refused, Moved);

pub type Failed = (StatusCode, String);

pub fn refused(images: Option<u64>) -> Failed {
    let words = Refused { images }.draw();
    (StatusCode::INTERNAL_SERVER_ERROR, words.into())
}

/// The flash answering a move, leading to where the images went.
#[derive(Template)]
#[template(path = "_signed-in/_writer/images/-moved.html")]
struct Moved {
    count: u64,
    to: String,
}

/// The images named in `ids`, comma-separated, as the sheet's address and form
/// carry them.
pub fn listed(ids: &str) -> Vec<String> {
    ids.split(',')
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

#[post("/images/move")]
pub struct Move {
    /// Comma-separated.
    ids: String,
    /// An album to move to, or empty for a new one called `title`.
    to: String,
    #[default(String::new())]
    title: String,
}

pub async fn move_images(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Move { ids, to, title }: Move,
) -> AppResult<Response> {
    let ids = listed(&ids);
    let to = if to.is_empty() {
        state
            .db
            .create_album(&session.username, &cut(&title, TITLE_MAX))
            .await?
            .id
    } else {
        to
    };
    // The count says if some did not move: gone meanwhile, or not theirs.
    let count = state.db.move_images(&session.username, ids, &to).await?;
    let moved = Moved {
        count: count as u64,
        to: Album::at(&to).to_string(),
    };
    Ok(askama_datastar::events([
        kit::Sheet::dismiss("mover").into(),
        moved.draw().patch().into(),
        done().into(),
    ]))
}

/// What tells the page that an action on the images chosen was made, so its
/// script closes the viewer and ends the choice: a cancel or a failed request
/// does neither.
#[derive(Template)]
#[template(path = "_signed-in/_writer/images/-done.html")]
struct Done;

/// [`Done`], as an event that appends it to the page.
pub fn done() -> askama_datastar::PatchElements {
    tell(&Done)
}

pub fn tell(what: &impl Template) -> askama_datastar::PatchElements {
    what.draw()
        .patch()
        .selector("body")
        .mode(askama_datastar::ElementPatchMode::Append)
}

pub async fn delete_chosen(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    DeleteChosen { ids }: DeleteChosen,
) -> Result<Response, Failed> {
    delete_images(&state, &session, ids).await?;
    Ok(askama_datastar::events([done().into()]))
}

/// The page loses them as they go, before the last of their files has gone.
pub async fn delete_images(
    state: &AppState,
    session: &Session,
    ids: Vec<String>,
) -> Result<(), Failed> {
    let asked = ids.len() as u64;
    let deleted = state.db.delete_images(&session.username, ids).await;
    let deleted = deleted.map_err(|error| {
        tracing::warn!(%error, "deleting images failed");
        refused(Some(asked))
    })?;
    state.uploads.jobs.forget(&deleted).await;
    crate::store::discard(&state.store, &state.db, deleted).await;
    Ok(())
}
