//! An owner's albums and images as JSON: what the app's pages show and do,
//! as the web UI's album page and viewer do. Every write goes through the
//! same `Db` call the web UI's action does, which takes the owner and checks
//! it in the same statement, so an album or image of someone else's is not
//! found, as everywhere else.
//!
//! ```text
//! GET    /api/albums                    → {albums: [album], usage: {images, bytes}}
//! GET    /api/albums/{id}               → {album, images: [image], views}
//! PATCH  /api/albums/{id}               {title?, description?, private?} → 204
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
use serde::{Deserialize, Serialize};

use crate::auth::session::Session;
use crate::db::{AlbumEdit, Image, Status, TEXT_MAX, TITLE_MAX, cut};
use crate::error::{AppError, AppResult};
use crate::jobs::Failure;
use crate::views::{Stats, Totals};
use crate::web::page::album::{owned, viewer};
use crate::web::{AppState, paths};

#[derive(Serialize)]
struct AlbumOut {
    id: String,
    title: String,
    description: String,
    private: bool,
    /// The image chosen as its cover, if one was: otherwise its first is.
    cover: Option<String>,
    /// The cover's thumbnail, if it has one to show.
    thumb: Option<String>,
    count: u64,
    bytes: u64,
    created_at: i64,
    updated_at: i64,
    /// This album as JSON, where it is edited and deleted.
    href: String,
    /// Where its uploads are declared (`api::begin`).
    uploads: String,
    /// Where its images' order is put.
    reorder: String,
    /// Where its cover is put.
    set_cover: String,
    /// Its public page, to share.
    share: String,
}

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
            cover: a.cover,
            count,
            bytes,
            created_at: a.created_at,
            updated_at: a.updated_at,
        }
    }
}

#[derive(Serialize)]
struct ImageOut {
    id: String,
    album: String,
    /// `picture` or `video`.
    kind: &'static str,
    /// The file's extension, which names its type.
    ext: &'static str,
    /// The name it was uploaded under.
    name: String,
    caption: String,
    width: u32,
    height: u32,
    bytes: u64,
    animated: bool,
    duration_ms: Option<u64>,
    audio: bool,
    as_recorded: bool,
    /// A video asked to be kept as recorded and converted instead, since
    /// the original could not be kept (MP4 cannot hold it, or it did not decode cleanly): its owner is told.
    converted_from_recorded: bool,
    created_at: i64,
    /// `ready`, `processing` or `failed`.
    status: &'static str,
    /// A video being made: thousandths done.
    progress: Option<u16>,
    /// Why it could not be made: `unreadable`, `too-long`, `too-large`,
    /// `unsupported` or `failed`.
    failure: Option<&'static str>,
    /// This image as JSON, where its caption is edited.
    href: String,
    thumb: String,
    /// What to show it large by: a picture's display copy where it has one,
    /// a video's playing copy, otherwise the file.
    display: String,
    /// A video's still, as large as a picture's display copy: what to draw
    /// it by where it cannot play.
    poster: Option<String>,
    /// The file as kept.
    file: String,
    share: viewer::Links,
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
            thumb: paths::thumb(&i.id),
            poster: i.is_video().then(|| paths::preview(&i.id)),
            display,
            file,
            kind: if i.is_video() { "video" } else { "picture" },
            ext: i.kind.ext(),
            progress: (i.status == Status::Processing)
                .then(|| state.uploads.jobs.progress(&i.id).unwrap_or(0)),
            failure: (i.status == Status::Failed).then(|| Failure::of(&i.failure).key()),
            status: match i.status {
                Status::Ready => "ready",
                Status::Processing => "processing",
                Status::Failed => "failed",
            },
            id: i.id,
            album: i.album,
            name: i.name,
            caption: i.caption,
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

#[derive(Serialize)]
struct TotalsOut {
    views: u64,
    visitors: u64,
    bytes: u64,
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

/// An image's or album's view counts, as the web UI's owner sees them.
#[derive(Serialize)]
struct ViewsOut {
    /// The last [`crate::views::RECENT_DAYS`] days, today included.
    recent: TotalsOut,
    all: TotalsOut,
    /// Link previews' fetchers by name, most first.
    shared: Vec<(String, u64)>,
    /// Sites that linked here, most first; an empty host is other sites.
    referrers: Vec<(String, u64)>,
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
) -> AppResult<Json<serde_json::Value>> {
    let cards = state.db.cards(&session.username).await?;
    let (images, bytes) = state.db.usage(&session.username).await?;
    let albums: Vec<AlbumOut> = cards
        .into_iter()
        .map(|c| AlbumOut::new(&state, c.album, c.count, c.bytes, c.cover.as_ref()))
        .collect();
    Ok(Json(serde_json::json!({
        "albums": albums,
        "usage": { "images": images, "bytes": bytes },
    })))
}

pub async fn album(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
) -> AppResult<Json<serde_json::Value>> {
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
    Ok(Json(serde_json::json!({
        "album": out,
        "images": images,
        "views": views,
    })))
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
) -> AppResult<Json<serde_json::Value>> {
    if !crate::id::valid(&id) {
        return Err(AppError::NotFound);
    }
    let (image, album) = state.db.image(&id).await?.ok_or(AppError::NotFound)?;
    if album.owner != session.username {
        return Err(AppError::NotFound);
    }
    let views = views(&state, &image.id).await?;
    Ok(Json(serde_json::json!({
        "image": ImageOut::new(&state, image),
        "views": views,
    })))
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
    Ok(
        Json(serde_json::json!({ "moved": moved, "album": to, "href": paths::api_album(&to) }))
            .into_response(),
    )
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
    Ok(Json(serde_json::json!({ "deleted": deleted })).into_response())
}
