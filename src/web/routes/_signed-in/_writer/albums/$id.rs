//! What can be done to an album on its page. What is done to its images is in
//! `images.rs`, as its address is.
//!
//! None of it draws anything of the page, whose own parts show what came of
//! it. One asked for in the page's question answers with why it failed, which
//! the question says and stays open.

use askamastar::{Address as _, post};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Redirect, Response, Result};
use axum::{Extension, Json};

use crate::auth::session::Session;
use crate::db::{AlbumEdit, TEXT_MAX, TITLE_MAX, cut};
use crate::error::{AppError, AppResult};
use crate::web::AppState;
use crate::web::routes::_signed_in::_writer::images::{done, id as viewer, refused};
use crate::web::routes::index::Albums;

/// Making the one image ticked in the selection the album's cover.
#[post("/albums/{id}/cover")]
pub struct CoverChosen {
    id: String,
    ids: Vec<String>,
}

/// Making `image` the album's cover, from the viewer.
#[post("/albums/{id}/cover/{image}")]
pub struct Cover {
    id: String,
    image: String,
}

#[post("/albums/{id}/delete")]
pub struct Delete {
    id: String,
}

/// Saved as it is typed: nothing is drawn again, since the fields already
/// show it.
pub async fn meta(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(mut edit): Json<AlbumEdit>,
) -> AppResult<StatusCode> {
    edit.title = edit.title.map(|t| cut(&t, TITLE_MAX));
    edit.description = edit.description.map(|d| cut(&d, TEXT_MAX));
    if state.db.edit_album(&session.username, &id, edit).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[derive(serde::Deserialize)]
pub struct Order {
    ids: Vec<String>,
}

/// The order the script's drag left the grid in.
pub async fn order(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(order): Json<Order>,
) -> AppResult<StatusCode> {
    if state.db.reorder(&session.username, &id, order.ids).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

async fn set_cover(state: &AppState, session: &Session, id: &str, image: &str) -> AppResult<()> {
    if state.db.set_cover(&session.username, id, image).await? {
        Ok(())
    } else {
        Err(AppError::NotFound)
    }
}

/// Answered with the viewer drawn again, since its button says whether the
/// image is the cover. The page's own mark follows by itself.
pub async fn cover(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Cover { id, image }: Cover,
) -> AppResult<viewer::Viewer> {
    set_cover(&state, &session, &id, &image).await?;
    viewer::viewer(&state, &session, &image).await
}

/// Answered with the choice ended. None ticked, or several, is refused and
/// leaves the cover as it was.
pub async fn cover_chosen(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    CoverChosen { id, ids }: CoverChosen,
) -> AppResult<Response> {
    let [image] = ids.as_slice() else {
        return Err(AppError::BadRequest("one image is the cover".into()));
    };
    set_cover(&state, &session, &id, image).await?;
    Ok(askama_datastar::events([done().into()]))
}

/// Leads to the albums, since the page it was asked on is gone with it.
pub async fn delete(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Delete { id }: Delete,
) -> Result<Redirect> {
    let deleted = state.db.delete_album(&session.username, &id).await;
    let deleted = deleted.map_err(|error| {
        tracing::warn!(album = %id, %error, "deleting an album failed");
        refused(None)
    })?;
    // Not this person's is as not found as everywhere else, though their page
    // would never ask.
    let images = deleted.ok_or(AppError::NotFound)?;
    let count = images.len();
    state.uploads.jobs.forget(&images).await;
    crate::store::discard(&state.store, &state.db, images).await;
    tracing::info!(album = %id, images = count, "album deleted");
    Ok(Albums::at().redirect())
}
