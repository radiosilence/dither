//! A library as JSON: its photos, albums and shares, as the web UI's pages
//! show and change them. Every read and write goes through the `Db` call the
//! web UI's does, which checks in the same statement that whoever asks is in
//! the library, so what is in another is not found, as everywhere else.
//!
//! ```text
//! GET    /api/library?since=N           → {change, more, photos, albums, shares, gone}
//! PUT    /api/library/maps              {on} → 204
//! GET    /api/photos?after=…            → {photos: [photo], next?}
//! POST   /api/photos/known              {sha256: [hex]} → {known: {hex: photo id}}
//! POST   /api/photos/trash              {ids} → {ids}
//! POST   /api/photos/restore            {ids} → {ids}
//! POST   /api/photos/purge              {ids} → {ids}
//! GET    /api/photos/{id}               → {photo, files, albums, shares, views, map}
//! PATCH  /api/photos/{id}               {caption} → 204
//! POST   /api/photos/{id}/shares        {metadata?, originals?} → share
//! GET    /api/albums                    → {albums: [album], usage: {photos, bytes}}
//! GET    /api/albums/{id}               → {album, photos: [photo], shares, views}
//! PATCH  /api/albums/{id}               {title?, description?, private?, accepts_hearts?} → 204
//! DELETE /api/albums/{id}               → 204
//! PUT    /api/albums/{id}/order         {ids} → 204
//! PUT    /api/albums/{id}/cover         {photo} → 204
//! POST   /api/albums/{id}/photos        {ids, from?} → {count}
//! POST   /api/albums/{id}/photos/remove {ids} → {count}
//! POST   /api/albums/{id}/shares        {metadata?, originals?} → share
//! PATCH  /api/shares/{id}               {metadata?, originals?} → share
//! DELETE /api/shares/{id}               → 204
//! ```
//!
//! An answer names every address that follows from it (`href`, `thumb`,
//! `file`), relative to the app's own, and `/api/me` names the rest; what is
//! to be shared is absolute, on the public address. A photo's copies and
//! files are fetched with the bearer token like anything else.
//!
//! `/api/library` is how a client keeps a copy of a library: everything that
//! has changed since the number it has, each thing as it is now, and the ids
//! of what has gone. Asked again from the `change` it answered until there is
//! no `more`, it leaves the client with what reading it all from 0 would.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::auth::session::Session;
use crate::db::{Album, AlbumEdit, File, Photo, Share, Status, TEXT_MAX, TITLE_MAX, Target, cut};
use crate::error::{AppError, AppResult};
use crate::maps;
use crate::views::{Stats, Totals};
use crate::web::paths::Copies;
use crate::web::routes::_signed_in::_writer::photos::id as photo;
use crate::web::{AppState, paths};

use super::answers::{
    AlbumAnswer, AlbumOut, Albums, Count, FileOut, GoneOut, Ids, Known, LibraryAlbum,
    LibraryAnswer, LibraryPhoto, MapOut, PhotoAnswer, PhotoOut, Photos, PieceOut, ShareOut,
    TotalsOut, Usage, ViewsOut,
};

/// Photos in one answer to `/api/photos`.
const PAGE: u32 = 200;

impl AlbumOut {
    fn new(state: &AppState, a: Album, count: u64, bytes: u64, cover: Option<&Photo>) -> Self {
        let href = paths::api_album(&a.id);
        Self {
            reorder: format!("{href}/order"),
            set_cover: format!("{href}/cover"),
            add: format!("{href}/photos"),
            remove: format!("{href}/photos/remove"),
            shares: format!("{href}/shares"),
            href,
            share: a
                .open()
                .map(|id| paths::absolute(&state.config.public_url, &paths::shared_album(id))),
            thumb: cover.map(|p| Copies::Library.thumb(p)),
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

impl PhotoOut {
    /// `share` is the one its links are for.
    fn new(state: &AppState, p: Photo, share: Option<&Share>) -> Self {
        let copies = Copies::Library;
        let ready = p.ready();
        let href = paths::api_photo(&p.id);
        Self {
            links: share
                .filter(|_| ready)
                .map(|share| photo::links(&state.config.public_url, share, &p)),
            set_effect: (!p.is_video() && !p.animated && ready).then(|| paths::effect(&p.id)),
            thumb: ready.then(|| copies.thumb(&p)),
            poster: (ready && p.is_video()).then(|| copies.preview(&p)),
            display: ready.then(|| copies.shown(&p)),
            clean: ready.then(|| copies.clean(&p)),
            shares: format!("{href}/shares"),
            href,
            kind: if p.is_video() { "video" } else { "picture" }.into(),
            ext: p.kind.ext().into(),
            progress: (p.status == Status::Processing)
                .then(|| state.uploads.jobs.progress(&p.id).unwrap_or(0)),
            failure: p.failure.map(|f| f.key().into()),
            status: match p.status {
                Status::Ready => "ready",
                Status::Processing => "processing",
                Status::Failed => "failed",
            }
            .into(),
            id: p.id,
            name: p.name,
            caption: p.caption,
            effect: p.look.effect,
            dot_size: p.look.dot_size,
            tweaks: p.look.tweaks,
            width: p.width,
            height: p.height,
            bytes: p.bytes,
            animated: p.animated,
            duration_ms: p.duration_ms,
            audio: p.audio,
            as_recorded: p.as_recorded,
            converted_from_recorded: p.converted_from_recorded,
            details: p.said,
            at: p.at,
            added_at: p.added_at,
            trashed_at: p.trashed_at,
        }
    }
}

impl From<File> for FileOut {
    fn from(f: File) -> Self {
        Self {
            href: paths::file(&f.id),
            id: f.id,
            role: f.role,
            format: f.format.name().into(),
            name: f.name,
            folder: f.folder,
            bytes: f.bytes,
            sha256: crate::hex::encode(&f.sha256),
            replaces: f.replaces,
            added_at: f.added_at,
        }
    }
}

impl ShareOut {
    fn new(state: &AppState, s: Share) -> Self {
        let (album, photo, page) = match s.target {
            Target::Album(id) => (Some(id), None, paths::shared_album(&s.id)),
            Target::Photo(id) => (None, Some(id), paths::shared_photo(&s.id)),
        };
        Self {
            href: paths::api_share(&s.id),
            url: paths::absolute(&state.config.public_url, &page),
            id: s.id,
            album,
            photo,
            metadata: s.metadata,
            originals: s.originals,
            created_at: s.created_at,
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

async fn views(state: &AppState, session: &Session, of: Target) -> AppResult<ViewsOut> {
    let since = crate::views::today() - crate::views::RECENT_DAYS + 1;
    let stats = state.db.view_stats(session.user_id, of, since).await?;
    Ok(stats.into())
}

/// 204 for a change made, and not found for one that is not theirs to make.
fn made(changed: bool) -> AppResult<StatusCode> {
    if changed {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[derive(Deserialize)]
pub struct Since {
    #[serde(default)]
    since: i64,
}

pub async fn library(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Query(Since { since }): Query<Since>,
) -> AppResult<Json<LibraryAnswer>> {
    let since = state
        .db
        .since(session.user_id, &session.library, since)
        .await?
        .ok_or(AppError::NotFound)?;
    let mut files: HashMap<String, Vec<FileOut>> = HashMap::new();
    for file in since.files {
        files
            .entry(file.photo.clone())
            .or_default()
            .push(file.into());
    }
    let photos = since.photos.into_iter().map(|p| LibraryPhoto {
        files: files.remove(&p.id).unwrap_or_default(),
        photo: PhotoOut::new(&state, p, None),
    });
    let albums = since.albums.into_iter().map(|(a, photos)| LibraryAlbum {
        href: paths::api_album(&a.id),
        id: a.id,
        title: a.title,
        description: a.description,
        private: a.private,
        accepts_hearts: a.accepts_hearts,
        hearts: a.hearts,
        cover: a.cover,
        created_at: a.created_at,
        updated_at: a.updated_at,
        photos,
    });
    let gone = since.gone.into_iter().map(|g| GoneOut {
        kind: g.kind,
        id: g.id,
    });
    Ok(Json(LibraryAnswer {
        change: since.change,
        more: since.more,
        photos: photos.collect(),
        albums: albums.collect(),
        shares: since
            .shares
            .into_iter()
            .map(|s| ShareOut::new(&state, s))
            .collect(),
        gone: gone.collect(),
    }))
}

#[derive(Deserialize)]
pub struct After {
    /// The last photo a client has, as `next` wrote it.
    after: Option<String>,
}

/// The newest first. The next of them are at `next`, for as long as there
/// are any.
pub async fn photos(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Query(After { after }): Query<After>,
) -> AppResult<Json<Photos>> {
    let after = match &after {
        Some(after) => {
            let read = after
                .split_once('.')
                .and_then(|(at, id)| Some((at.parse().ok()?, id.to_string())));
            Some(read.ok_or_else(|| AppError::BadRequest("after is not one of these".into()))?)
        }
        None => None,
    };
    let photos = state
        .db
        .library_photos(session.user_id, &session.library, after, PAGE)
        .await?;
    let next = photos
        .last()
        .filter(|_| photos.len() == PAGE as usize)
        .map(|p| format!("{}?after={}.{}", paths::API_PHOTOS, p.at, p.id));
    Ok(Json(Photos {
        photos: photos
            .into_iter()
            .map(|p| PhotoOut::new(&state, p, None))
            .collect(),
        next,
    }))
}

pub async fn albums(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
) -> AppResult<Json<Albums>> {
    let cards = state.db.cards(session.user_id, &session.library).await?;
    let usage = state.db.usage(session.user_id, &session.library).await?;
    let albums = cards
        .into_iter()
        .map(|c| AlbumOut::new(&state, c.album, c.count, c.bytes, c.cover.as_ref()))
        .collect();
    Ok(Json(Albums {
        albums,
        usage: Usage {
            photos: usage.photos,
            bytes: usage.bytes,
        },
    }))
}

pub async fn album(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
) -> AppResult<Json<AlbumAnswer>> {
    let who = session.user_id;
    let card = state.db.card(who, &id).await?.ok_or(AppError::NotFound)?;
    let photos = state.db.album_photos(who, &id).await?;
    let shares = state.db.shares(who, Target::Album(id.clone())).await?;
    let open = shares.first().filter(|_| !card.album.private);
    Ok(Json(AlbumAnswer {
        photos: photos
            .into_iter()
            .map(|p| PhotoOut::new(&state, p, open))
            .collect(),
        shares: shares
            .iter()
            .cloned()
            .map(|s| ShareOut::new(&state, s))
            .collect(),
        views: views(&state, &session, Target::Album(id)).await?,
        album: AlbumOut::new(
            &state,
            card.album,
            card.count,
            card.bytes,
            card.cover.as_ref(),
        ),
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
    made(state.db.edit_album(session.user_id, &id, edit).await?)
}

/// Its photos stay in the library.
pub async fn delete_album(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
) -> AppResult<StatusCode> {
    made(state.db.delete_album(session.user_id, &id).await?)
}

/// More photos than this in one request is refused: as many as a batch of
/// uploads.
const IDS_MAX: usize = 1000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chosen {
    ids: Vec<String>,
}

impl Chosen {
    /// The ids, when there are as many as one request may name.
    fn some(ids: Vec<String>) -> AppResult<Vec<String>> {
        if ids.is_empty() || ids.len() > IDS_MAX {
            return Err(AppError::BadRequest(format!(
                "name between 1 and {IDS_MAX} photos at a time"
            )));
        }
        Ok(ids)
    }
}

/// `ids` first, in that order, and the album's others after them as they
/// were, so an order read before an upload landed still applies.
pub async fn order(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(order): Json<Chosen>,
) -> AppResult<StatusCode> {
    made(state.db.reorder(session.user_id, &id, order.ids).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cover {
    photo: String,
}

/// `photo`, one of those the album lists that there is something to show of,
/// as its cover.
pub async fn cover(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(cover): Json<Cover>,
) -> AppResult<StatusCode> {
    made(
        state
            .db
            .set_cover(session.user_id, &id, &cover.photo)
            .await?,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Add {
    ids: Vec<String>,
    /// The album they are taken out of: a move. Without it they stay in every
    /// album they are in.
    #[serde(default)]
    from: Option<String>,
}

/// Photos to the end of an album. `count` says how many: fewer when some
/// were gone meanwhile, or not theirs.
pub async fn add(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(Add { ids, from }): Json<Add>,
) -> AppResult<Json<Count>> {
    let ids = Chosen::some(ids)?;
    let who = session.user_id;
    if state.db.album(who, &id).await?.is_none() {
        return Err(AppError::NotFound);
    }
    let count = state.db.add_to_album(who, &id, ids, from).await?;
    Ok(Json(Count { count }))
}

/// Photos out of an album, which stay in the library.
pub async fn remove(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(Chosen { ids }): Json<Chosen>,
) -> AppResult<Json<Count>> {
    let ids = Chosen::some(ids)?;
    let who = session.user_id;
    if state.db.album(who, &id).await?.is_none() {
        return Err(AppError::NotFound);
    }
    let count = state.db.remove_from_album(who, &id, ids).await?;
    Ok(Json(Count { count }))
}

pub async fn photo(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
) -> AppResult<Json<PhotoAnswer>> {
    let who = session.user_id;
    let photo = state.db.photo(who, &id).await?.ok_or(AppError::NotFound)?;
    let share = photo::address(&state, &session, &photo, None).await?;
    let files = state.db.files(who, &id).await?;
    let albums = state.db.albums_with(who, &id).await?;
    let shares = state.db.shares(who, Target::Photo(id.clone())).await?;
    let place = photo.said.place;
    let map = match place {
        Some(place) if state.db.maps(who, &photo.library).await? => Some(MapOut {
            width: maps::WIDTH,
            height: maps::HEIGHT,
            side: maps::PIECE,
            pieces: maps::pieces(place)
                .iter()
                .map(|piece| PieceOut {
                    href: paths::map_piece(piece),
                    left: piece.left,
                    top: piece.top,
                })
                .collect(),
            credit: maps::CREDIT.into(),
        }),
        _ => None,
    };
    Ok(Json(PhotoAnswer {
        photo: PhotoOut::new(&state, photo, share.as_ref()),
        files: files.into_iter().map(FileOut::from).collect(),
        albums: albums.into_iter().map(|a| a.id).collect(),
        shares: shares
            .into_iter()
            .map(|s| ShareOut::new(&state, s))
            .collect(),
        views: views(&state, &session, Target::Photo(id)).await?,
        map,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Maps {
    on: bool,
}

/// Whether the library's photos are shown on maps, for everyone in it.
pub async fn set_maps(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Json(Maps { on }): Json<Maps>,
) -> AppResult<StatusCode> {
    let set = state.db.set_maps(session.user_id, &session.library, on);
    made(set.await?)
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
    let caption = cut(&body.caption, TEXT_MAX);
    made(state.db.set_caption(session.user_id, &id, &caption).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hashes {
    sha256: Vec<String>,
}

/// Which of the files with these SHA-256s the library has, and as which
/// photos, so that a client sends only the others.
pub async fn known(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Json(Hashes { sha256 }): Json<Hashes>,
) -> AppResult<Json<Known>> {
    if sha256.len() > IDS_MAX {
        return Err(AppError::BadRequest(format!(
            "ask of {IDS_MAX} files at a time at most"
        )));
    }
    let hashes: Option<Vec<[u8; 32]>> = sha256.iter().map(|h| crate::hex::decode32(h)).collect();
    let hashes =
        hashes.ok_or_else(|| AppError::BadRequest("a SHA-256 is 64 hexadecimal digits".into()))?;
    let known = state
        .db
        .known(session.user_id, &session.library, hashes)
        .await?;
    Ok(Json(Known {
        known: known
            .into_iter()
            .map(|(hash, photo)| (crate::hex::encode(&hash), photo))
            .collect(),
    }))
}

/// Into the trash, which is emptied of what has been there thirty days.
pub async fn trash(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Json(Chosen { ids }): Json<Chosen>,
) -> AppResult<Json<Ids>> {
    let ids = Chosen::some(ids)?;
    let ids = state.db.trash(session.user_id, ids, true).await?;
    Ok(Json(Ids { ids }))
}

/// Out of the trash, into the albums and shares they were in.
pub async fn restore(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Json(Chosen { ids }): Json<Chosen>,
) -> AppResult<Json<Ids>> {
    let ids = Chosen::some(ids)?;
    let ids = state.db.trash(session.user_id, ids, false).await?;
    Ok(Json(Ids { ids }))
}

/// Deleted for good, those that are in the trash.
pub async fn purge(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Json(Chosen { ids }): Json<Chosen>,
) -> AppResult<Json<Ids>> {
    let ids = Chosen::some(ids)?;
    let (ids, keys) = state.db.purge(session.user_id, ids).await?;
    tracing::info!(photos = ids.len(), "photos deleted for good");
    crate::store::discard(&state.store, &state.db, keys).await;
    Ok(Json(Ids { ids }))
}

/// What a share gives beyond the pictures, each as it was when left out.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Gives {
    #[serde(default)]
    metadata: Option<bool>,
    #[serde(default)]
    originals: Option<bool>,
}

async fn share(
    state: AppState,
    session: Session,
    target: Target,
    gives: Option<Json<Gives>>,
) -> AppResult<Response> {
    let Gives {
        metadata,
        originals,
    } = gives.map(|g| g.0).unwrap_or_default();
    let (metadata, originals) = (metadata.unwrap_or(false), originals.unwrap_or(false));
    let share = state
        .db
        .create_share(session.user_id, target, metadata, originals)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok((StatusCode::CREATED, Json(ShareOut::new(&state, share))).into_response())
}

pub async fn share_album(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    gives: Option<Json<Gives>>,
) -> AppResult<Response> {
    share(state, session, Target::Album(id), gives).await
}

pub async fn share_photo(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    gives: Option<Json<Gives>>,
) -> AppResult<Response> {
    share(state, session, Target::Photo(id), gives).await
}

pub async fn edit_share(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(gives): Json<Gives>,
) -> AppResult<Json<ShareOut>> {
    let share = state
        .db
        .edit_share(session.user_id, &id, gives.metadata, gives.originals)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(ShareOut::new(&state, share)))
}

pub async fn end_share(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
) -> AppResult<StatusCode> {
    made(state.db.end_share(session.user_id, &id).await?.is_some())
}
