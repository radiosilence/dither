//! What can be done to an album on its page, and to the photos it lists as
//! its photos: what is done to them wherever they are is [`photo`]'s.
//!
//! None of these draws anything of the page, whose own parts show what came
//! of it. One asked for in the page's question answers with why it failed,
//! which the question says and stays open.

use askamastar::{Address as _, post};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Redirect, Response, Result};
use axum::{Extension, Json};

use super::super::albums::Albums;
use super::super::photo::{self, Failed, Viewer, done, gone, refused};
use crate::auth::session::Session;
use crate::db::{AlbumEdit, TEXT_MAX, TITLE_MAX, cut};
use crate::error::{AppError, AppResult};
use crate::web::AppState;

/// Making the one photo ticked in the selection the album's cover.
#[post("/albums/{id}/cover")]
pub(in crate::web) struct CoverChosen {
    id: String,
    ids: Vec<String>,
}

/// Making `photo` the album's cover, from the viewer.
#[post("/albums/{id}/cover/{photo}")]
pub(in crate::web) struct Cover {
    id: String,
    photo: String,
}

#[post("/albums/{id}/delete")]
pub(in crate::web) struct Delete {
    id: String,
}

/// Taking the photos ticked in the selection out of the album.
#[post("/albums/{id}/remove")]
pub(in crate::web) struct RemoveChosen {
    id: String,
    ids: Vec<String>,
}

/// Taking one photo out of the album, from the viewer.
#[post("/albums/{id}/remove/{photo}")]
pub(in crate::web) struct RemoveOne {
    id: String,
    photo: String,
}

/// Saved as it is typed: nothing is drawn again, since the fields already
/// show it.
pub(in crate::web) async fn meta(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(mut edit): Json<AlbumEdit>,
) -> AppResult<StatusCode> {
    edit.title = edit.title.map(|t| cut(&t, TITLE_MAX));
    edit.description = edit.description.map(|d| cut(&d, TEXT_MAX));
    if state.db.edit_album(session.user_id, &id, edit).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[derive(serde::Deserialize)]
pub(in crate::web) struct Order {
    ids: Vec<String>,
}

/// The order the script's drag left the grid in.
pub(in crate::web) async fn order(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(order): Json<Order>,
) -> AppResult<StatusCode> {
    if state.db.reorder(session.user_id, &id, order.ids).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

async fn set_cover(state: &AppState, session: &Session, id: &str, photo: &str) -> AppResult<()> {
    if state.db.set_cover(session.user_id, id, photo).await? {
        Ok(())
    } else {
        Err(AppError::NotFound)
    }
}

/// Answered with the viewer drawn again, since its button says whether the
/// photo is the cover. The page's own mark follows by itself.
pub(in crate::web) async fn cover(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Cover { id, photo }: Cover,
) -> AppResult<Viewer> {
    set_cover(&state, &session, &id, &photo).await?;
    photo::viewer(&state, &session, &photo, Some(&id)).await
}

/// Answered with the choice ended. None ticked, or several, is refused and
/// leaves the cover as it was.
pub(in crate::web) async fn cover_chosen(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    CoverChosen { id, ids }: CoverChosen,
) -> AppResult<Response> {
    let [photo] = ids.as_slice() else {
        return Err(AppError::BadRequest("one photo is the cover".into()));
    };
    set_cover(&state, &session, &id, photo).await?;
    Ok(askama_datastar::events([done().into()]))
}

/// Leads to the albums, since the page it was asked on is gone with it. Its
/// photos stay in the library.
pub(in crate::web) async fn delete(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Delete { id }: Delete,
) -> Result<Redirect> {
    let deleted = state.db.delete_album(session.user_id, &id).await;
    let deleted = deleted.map_err(|error| {
        tracing::warn!(album = %id, %error, "deleting an album failed");
        refused(None)
    })?;
    if !deleted {
        // One that is not theirs is as not found as everywhere else, though
        // their page would never ask.
        return Err(AppError::NotFound.into());
    }
    tracing::info!(album = %id, "album deleted");
    Ok(Albums::at().redirect())
}

async fn remove(
    state: &AppState,
    session: &Session,
    album: &str,
    ids: Vec<String>,
) -> Result<(), Failed> {
    let asked = ids.len() as u64;
    let removed = state
        .db
        .remove_from_album(session.user_id, album, ids)
        .await;
    removed.map(drop).map_err(|error| {
        tracing::warn!(album, %error, "taking photos out of an album failed");
        refused(Some(asked))
    })
}

pub(in crate::web) async fn remove_one(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    RemoveOne { id, photo }: RemoveOne,
) -> Result<Response, Failed> {
    remove(&state, &session, &id, vec![photo.clone()]).await?;
    Ok(askama_datastar::events([gone(photo).into()]))
}

pub(in crate::web) async fn remove_chosen(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    RemoveChosen { id, ids }: RemoveChosen,
) -> Result<Response, Failed> {
    remove(&state, &session, &id, ids).await?;
    Ok(askama_datastar::events([done().into()]))
}
