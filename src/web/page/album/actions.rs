//! What can be done to an album and its images on their page.
//!
//! None of them draws anything of the page, whose own parts show what came of
//! it. One asked for in the page's question answers with why it failed, which
//! the question says and stays open.

use askama::Template;
use askamastar::{Address as _, post};
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Redirect, Response, Result};
use axum::{Extension, Json};

use super::super::albums::Albums;
use super::viewer;
use crate::auth::session::Session;
use crate::db::{AlbumEdit, TEXT_MAX, TITLE_MAX, cut};
use crate::error::{AppError, AppResult};
use crate::web::AppState;
use crate::web::layout::Draw;

/// Making the one image ticked in the selection the album's cover.
#[post("/albums/{id}/cover")]
pub(in crate::web) struct CoverChosen {
    id: String,
    ids: Vec<String>,
}

/// Making `image` the album's cover, from the viewer.
#[post("/albums/{id}/cover/{image}")]
pub(in crate::web) struct Cover {
    id: String,
    image: String,
}

#[post("/albums/{id}/delete")]
pub(in crate::web) struct Delete {
    id: String,
}

/// Deleting the images ticked in the selection.
#[post("/images/delete")]
pub(in crate::web) struct DeleteChosen {
    ids: Vec<String>,
}

/// Deleting one image, from the viewer.
#[post("/images/{id}/delete")]
pub(in crate::web) struct DeleteImage {
    id: String,
}

/// Why a change asked for in the page's question failed, as the question says
/// it.
#[derive(Template)]
#[template(path = "album/failed.html", escape = "none")]
struct Refused {
    /// Deleting this many images; else the album.
    images: Option<u64>,
}

crate::i18n::translated!(Refused);

type Failed = (StatusCode, String);

fn refused(images: Option<u64>) -> Failed {
    let words = Refused { images }.draw();
    (StatusCode::INTERNAL_SERVER_ERROR, words.into())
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
    if state.db.edit_album(&session.username, &id, edit).await? {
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
pub(in crate::web) async fn cover(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Cover { id, image }: Cover,
) -> AppResult<viewer::Viewer> {
    set_cover(&state, &session, &id, &image).await?;
    viewer::viewer(&state, &session, &image).await
}

/// Answered with the choice ended. None ticked, or several, is refused and
/// leaves the cover as it was.
pub(in crate::web) async fn cover_chosen(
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
pub(in crate::web) async fn delete(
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

#[derive(serde::Deserialize)]
pub(in crate::web) struct Effect {
    effect: dither_effects::Effect,
    dot_size: Option<u8>,
    tweaks: Option<dither_effects::Tweaks>,
}

pub(in crate::web) async fn effect(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    body: Result<Json<Effect>, JsonRejection>,
) -> AppResult<StatusCode> {
    // An unknown name is the caller's mistake to read about.
    let Json(body) = body.map_err(|e| AppError::BadRequest(e.body_text()))?;
    if body
        .dot_size
        .is_some_and(|size| !dither_effects::DOT_SIZES.contains(&size))
    {
        return Err(AppError::BadRequest(
            "dot size must be between 2 and 16".into(),
        ));
    }
    if body.tweaks.is_some_and(|t| !t.valid()) {
        return Err(AppError::BadRequest(
            "strength runs from 0 to 100, and brightness, contrast and colour from -100 to 100"
                .into(),
        ));
    }
    if state
        .db
        .set_effect(
            &session.username,
            &id,
            body.effect,
            body.dot_size,
            body.tweaks,
        )
        .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[derive(serde::Deserialize)]
pub(in crate::web) struct Caption {
    caption: String,
}

/// Saved as it is typed, and as the viewer moves on.
pub(in crate::web) async fn caption(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(body): Json<Caption>,
) -> AppResult<StatusCode> {
    if state
        .db
        .set_caption(&session.username, &id, &cut(&body.caption, TEXT_MAX))
        .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

/// What tells the page that an action on the images chosen was made, so its
/// script closes the viewer and ends the choice: a cancel or a failed request
/// does neither.
#[derive(Template)]
#[template(path = "album/done.html")]
struct Done;

/// What tells the page that image `id` was deleted, so a viewer still showing it moves on.
#[derive(Template)]
#[template(path = "album/deleted.html")]
struct Deleted {
    id: String,
}

/// [`Done`], as an event that appends it to the page.
pub(in crate::web) fn done() -> askama_datastar::PatchElements {
    tell(&Done)
}

fn tell(what: &impl Template) -> askama_datastar::PatchElements {
    what.draw()
        .patch()
        .selector("body")
        .mode(askama_datastar::ElementPatchMode::Append)
}

pub(in crate::web) async fn delete_image(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    DeleteImage { id }: DeleteImage,
) -> Result<Response, Failed> {
    delete_images(&state, &session, vec![id.clone()]).await?;
    Ok(askama_datastar::events([tell(&Deleted { id }).into()]))
}

pub(in crate::web) async fn delete_chosen(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    DeleteChosen { ids }: DeleteChosen,
) -> Result<Response, Failed> {
    delete_images(&state, &session, ids).await?;
    Ok(askama_datastar::events([done().into()]))
}

/// The page loses them as they go, and may have grown before the last of their files has: so the answer leads to no
/// address, which would be that of the page as it was asked on.
async fn delete_images(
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
