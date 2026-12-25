//! An owner's albums and images as JSON: what the app's pages show and do,
//! as the web UI's album page and viewer do. Every write goes through the
//! same `Db` call the web UI's action does, which takes the owner and checks
//! it in the same statement, so an album or image of someone else's is not
//! found, as everywhere else.
//!
//! ```text
//! GET    /api/albums                    → {albums: [album], usage: {images, bytes}}
//! GET    /api/albums/{id}               → {album, images: [image], views}
//! PATCH  /api/albums/{id}               {title?, description?, private?, accepts_hearts?} → 204
//! DELETE /api/albums/{id}                → 204
//! PUT    /api/albums/{id}/order          {ids} → 204
//! PUT    /api/albums/{id}/cover          {image: id | null} → 204
//! GET    /api/images/{id}               → {image, views}
//! PATCH  /api/images/{id}               {caption} → 204
//! POST   /api/images/move                {ids, to?: id, title?} → {moved, album}
//! POST   /api/images/delete              {ids} → {deleted}
//! ```
//!
//! An answer names every address that follows from it (`href`, `uploads`,
//! `reorder`, `set_cover`, `thumb`, `display`, `poster`, `file`), relative to the
//! app's own, and `/api/me` names the rest; share links are
//! absolute, on the public address. A thumbnail or file of a private album
//! is fetched with the bearer token like anything else.

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::auth::session::Session;
use crate::db::{AlbumEdit, Image, Status, TEXT_MAX, TITLE_MAX, cut};
use crate::error::{AppError, AppResult};
use crate::views::{Stats, Totals};
use crate::web::routes::_signed_in::_writer::images::id as viewer;
use crate::web::routes::albums::id::owned;
use crate::web::{AppState, paths};

use super::answers::{
    AlbumAnswer, AlbumOut, Albums, Deleted, ImageAnswer, ImageOut, Moved, TotalsOut, Usage,
    ViewsOut,
};

impl AlbumOut {
    fn new(
        state: &AppState,
        a: crate::db::Album,
        count: u64,
        bytes: u64,
        cover: Option<&Image>,
    ) -> Self {
        Self {
            href: paths::api_album(&a.id),
            uploads: paths::api_uploads(&a.id),
            reorder: paths::api_album_order(&a.id),
            set_cover: paths::api_album_cover(&a.id),
            share: paths::absolute(&state.config.public_url, &paths::public_album(&a.id)),
            thumb: cover.map(|i| paths::thumb(&i.id)),
            id: a.id,
            title: a.title,
            description: a.description,
            private: a.private,
            accepts_hearts: a.accepts_hearts,
            hearts: a.hearts,
            cover: a.cover,
            count,
            bytes,
            created_at: a.created_at,
            updated_at: a.updated_at,
        }
    }
}

impl ImageOut {
    fn new(state: &AppState, i: Image) -> Self {
        let file = paths::original(&i.id, i.kind.ext());
        let display = if i.is_video() {
            crate::web::public::clip::clip(&i).src
        } else if i.display {
            paths::display_image(&i.id)
        } else {
            file.clone()
        };
        Self {
            share: viewer::links(&state.config.public_url, &i),
            href: paths::api_image(&i.id),
            set_effect: (!i.is_video() && !i.animated && i.status == Status::Ready)
                .then(|| paths::effect(&i.id)),
            thumb: paths::thumb(&i.id),
            poster: i.is_video().then(|| paths::preview(&i.id)),
            display,
            file,
            kind: if i.is_video() { "video" } else { "picture" }.into(),
            ext: i.kind.ext().into(),
            progress: (i.status == Status::Processing)
                .then(|| state.uploads.jobs.progress(&i.id).unwrap_or(0)),
            failure: i.failure.map(|f| f.key().into()),
            status: match i.status {
                Status::Ready => "ready",
                Status::Processing => "processing",
                Status::Failed => "failed",
            }
            .into(),
            id: i.id,
            album: i.album,
            name: i.name,
            caption: i.caption,
            effect: i.look.effect,
            dot_size: i.look.dot_size,
            tweaks: i.look.tweaks,
            width: i.width,
            height: i.height,
            bytes: i.bytes,
            animated: i.animated,
            duration_ms: i.duration_ms,
            audio: i.audio,
            as_recorded: i.as_recorded,
            converted_from_recorded: i.converted_from_recorded,
            created_at: i.created_at,
        }
    }
}

impl From<Totals> for TotalsOut {
    fn from(t: Totals) -> Self {
        Self {
            views: t.views,
            visitors: t.visitors,
            bytes: t.bytes,
        }
    }
}

impl From<Stats> for ViewsOut {
    fn from(s: Stats) -> Self {
        Self {
            recent: s.recent.into(),
            all: s.all.into(),
            shared: s.shared,
            referrers: s.referrers,
        }
    }
}

async fn views(state: &AppState, target: &str) -> AppResult<ViewsOut> {
    let since = crate::views::today() - crate::views::RECENT_DAYS + 1;
    Ok(state.db.view_stats(target, since).await?.into())
}

pub async fn albums(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
) -> AppResult<Json<Albums>> {
    let cards = state.db.cards(&session.username).await?;
    let usage = state.db.usage(&session.username).await?;
    let albums: Vec<AlbumOut> = cards
        .into_iter()
        .map(|c| AlbumOut::new(&state, c.album, c.count, c.bytes, c.cover.as_ref()))
        .collect();
    Ok(Json(Albums {
        albums,
        usage: Usage {
            images: usage.images,
            bytes: usage.bytes,
        },
    }))
}

pub async fn album(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
) -> AppResult<Json<AlbumAnswer>> {
    let album = owned(&state, &session.username, &id).await?;
    let images = state.db.images(&album.id).await?;
    let bytes = images.iter().map(|i| i.stored()).sum();
    let cover = album
        .cover
        .as_deref()
        .and_then(|c| images.iter().find(|i| i.id == c))
        .or_else(|| images.iter().find(|i| i.ready()))
        .cloned();
    let views = views(&state, &album.id).await?;
    let out = AlbumOut::new(&state, album, images.len() as u64, bytes, cover.as_ref());
    let images: Vec<ImageOut> = images
        .into_iter()
        .map(|i| ImageOut::new(&state, i))
        .collect();
    Ok(Json(AlbumAnswer {
        album: out,
        images,
        views,
    }))
}

pub async fn edit_album(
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

pub async fn delete_album(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
) -> AppResult<StatusCode> {
    let images = state
        .db
        .delete_album(&session.username, &id)
        .await?
        .ok_or(AppError::NotFound)?;
    let count = images.len();
    state.uploads.jobs.forget(&images).await;
    crate::store::discard(&state.store, &state.db, images).await;
    tracing::info!(album = %id, images = count, "album deleted");
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Order {
    ids: Vec<String>,
}

/// `ids` first, in that order, and the album's others after them as they
/// were, so an order read before an upload landed still applies.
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cover {
    image: String,
}

/// `image`, one of the album's ready images, as its cover.
pub async fn cover(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(cover): Json<Cover>,
) -> AppResult<StatusCode> {
    if state
        .db
        .set_cover(&session.username, &id, &cover.image)
        .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

pub async fn image(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
) -> AppResult<Json<ImageAnswer>> {
    if !crate::id::valid(&id) {
        return Err(AppError::NotFound);
    }
    let (image, album) = state.db.image(&id).await?.ok_or(AppError::NotFound)?;
    if album.owner != session.username {
        return Err(AppError::NotFound);
    }
    let views = views(&state, &image.id).await?;
    Ok(Json(ImageAnswer {
        image: ImageOut::new(&state, image),
        views,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Caption {
    caption: String,
}

pub async fn caption(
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

/// More images than this in one move or delete is refused: as many as a
/// batch of uploads.
const IDS_MAX: usize = 1000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Move {
    ids: Vec<String>,
    /// The album to move them to; a new one, titled `title`, without.
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    title: String,
}

/// The images to the end of album `to`, or of a new album. `moved` says how
/// many did: fewer when some were gone meanwhile, or not theirs.
pub async fn move_images(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Json(m): Json<Move>,
) -> AppResult<Response> {
    if m.ids.is_empty() || m.ids.len() > IDS_MAX {
        return Ok(super::error(
            StatusCode::BAD_REQUEST,
            format!("move between 1 and {IDS_MAX} images at a time"),
        ));
    }
    let to = match m.to {
        Some(to) => owned(&state, &session.username, &to).await?.id,
        None => {
            state
                .db
                .create_album(&session.username, &cut(&m.title, TITLE_MAX))
                .await?
                .id
        }
    };
    let moved = state.db.move_images(&session.username, m.ids, &to).await?;
    Ok(Json(Moved {
        moved,
        href: paths::api_album(&to),
        album: to,
    })
    .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ids {
    ids: Vec<String>,
}

/// The ids actually deleted: fewer when some were gone, or not theirs.
pub async fn delete_images(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Json(Ids { ids }): Json<Ids>,
) -> AppResult<Response> {
    if ids.is_empty() || ids.len() > IDS_MAX {
        return Ok(super::error(
            StatusCode::BAD_REQUEST,
            format!("delete between 1 and {IDS_MAX} images at a time"),
        ));
    }
    let deleted = state.db.delete_images(&session.username, ids).await?;
    state.uploads.jobs.forget(&deleted).await;
    crate::store::discard(&state.store, &state.db, deleted.clone()).await;
    Ok(Json(Deleted { deleted }).into_response())
}
