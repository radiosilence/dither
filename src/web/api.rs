//! The JSON the uploader speaks, and the app with it: create an album,
//! declare a batch of files, send each in chunks, finish each. What else the
//! app does is in [`session`] (signing in, with a bearer token), [`library`]
//! (photos, albums and shares) and [`changes`] (what it waits on). Each
//! answer names the addresses that follow from it (`url`, `finish`, `href`),
//! so a client formats none of its own.
//!
//! ```text
//! POST   /api/albums                 {id?, title?}       → {id, href, api}
//! POST   /api/uploads                {files: [{name, size, type?, folder?, photo?, edited?, sha256?}], album?, import?, source?, as_recorded?}
//!                                                        → {import, uploads: [{id, photo, url, finish, known}], chunk}
//! PUT    /api/uploads/{id}           Content-Range: bytes a-b/size, the bytes → {received}
//! GET    /api/uploads/{id}                               → {received, size, photo?, error?}
//! POST   /api/uploads/{id}/finish                        → {photo: {..., processing}} | {error}
//! DELETE /api/uploads/{id}
//! ```
//!
//! A batch goes to the sender's library, and into `album` as well when it
//! names one. Files of one name in one `folder` are one photo: a raw, the
//! JPEG taken with it and its sidecar. A client that knows better says which
//! photo each is a file of, one that is there or an id it has made. More
//! batches of one import name the first's. A sidecar with none of its photo's
//! own files beside it goes to the one photo here with its name.
//!
//! `edited` marks a new version of the photo named, which is shown from then
//! on. A file declared with its `sha256` that the library has already is
//! `known`: its photo is listed where it was going, the files declared with
//! it are of that photo, and it is not to be sent.
//!
//! A file's `type` is the MIME type its browser gives: a video's is held to
//! the video limit rather than the photo one. `as_recorded` has the copy of a
//! video that is shown kept as it was recorded; otherwise it is converted to
//! H.264. Either way the file itself is kept as it came. The bytes decide
//! what it is when it finishes, and a video finishes as processing: what is
//! shown of it follows.

pub mod answers;
#[cfg(test)]
mod app_tests;
pub mod changes;
pub mod library;
pub mod session;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};

use crate::auth::session::Session;
use crate::db::{self, Declared, Refused, Status, TITLE_MAX, Upload, cut};
use crate::error::{AppError, AppResult};
use crate::upload::{CHUNK, ChunkError, Outcome};
use crate::web::paths::Copies;
use crate::web::routes::_signed_in::_writer::photos::id as photo;
use crate::web::{AppState, human, paths};
use answers::{
    ApiError, Begin, Begun, Finished, FinishedPhoto, Incomplete, MadeAlbum, Received, UploadStatus,
};

/// More files than this in one batch is refused: a client can send several.
const BATCH_MAX: usize = 1000;
const NAME_MAX: usize = 200;
/// The longest folder kept, which is several names deep.
const FOLDER_MAX: usize = 1000;

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    let error = ApiError {
        error: message.into(),
        second_factor: false,
    };
    (status, Json(error)).into_response()
}

#[derive(serde::Deserialize, Default)]
pub struct NewAlbum {
    /// Its maker's own, so that a client offline knows it before it is made.
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    title: String,
}

pub async fn create_album(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    body: Option<Json<NewAlbum>>,
) -> AppResult<Response> {
    let NewAlbum { id, title } = body.map(|b| b.0).unwrap_or_default();
    let title = cut(&title, TITLE_MAX);
    let made = state
        .db
        .create_album(session.user_id, &session.library, id, &title)
        .await?;
    let Some(album) = made else {
        return Ok(error(
            StatusCode::CONFLICT,
            "that id is taken, or is not one",
        ));
    };
    Ok(Json(MadeAlbum {
        href: crate::web::routes::albums::id::Album::at(&album.id).to_string(),
        api: paths::api_album(&album.id),
        id: album.id,
    })
    .into_response())
}

#[derive(serde::Deserialize)]
pub struct File {
    name: String,
    size: u64,
    #[serde(default, rename = "type")]
    mime: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    photo: Option<String>,
    #[serde(default)]
    edited: bool,
    #[serde(default)]
    sha256: Option<String>,
}

/// The video types dither takes, as browsers name them: the containers
/// `sanitize::sniff_video` knows.
pub const VIDEO_TYPES: [&str; 7] = [
    "video/mp4",
    "video/quicktime",
    "video/x-m4v",
    "video/3gpp",
    "video/3gpp2",
    "video/webm",
    "video/x-matroska",
];

impl File {
    /// Whether the browser says it is a video dither takes, or its name does
    /// when the browser says nothing.
    fn video(&self) -> bool {
        let ext = crate::format::extension(&self.name);
        VIDEO_TYPES.contains(&self.mime.as_str())
            || (self.mime.is_empty()
                && matches!(ext.as_str(), "mp4" | "mov" | "m4v" | "3gp" | "webm" | "mkv"))
    }
}

#[derive(serde::Deserialize)]
pub struct Batch {
    files: Vec<File>,
    /// The album that is to list them.
    #[serde(default)]
    album: Option<String>,
    /// The import they are more of.
    #[serde(default)]
    import: Option<String>,
    /// What sends them.
    #[serde(default)]
    source: String,
    /// Keep the copy of a video that is shown as recorded, rather than
    /// converting it to H.264.
    #[serde(default)]
    as_recorded: bool,
}

pub async fn begin(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Json(batch): Json<Batch>,
) -> Response {
    if batch.files.is_empty() || batch.files.len() > BATCH_MAX {
        return error(
            StatusCode::BAD_REQUEST,
            format!("send between 1 and {BATCH_MAX} files at a time"),
        );
    }
    // A video this server does not take is told so now, not after it has
    // all arrived.
    let videos = state.uploads.max_video_bytes();
    if let Some(f) = batch
        .files
        .iter()
        .find(|f| (f.mime.starts_with("video/") || f.video()) && (videos.is_none() || !f.video()))
    {
        let why = if videos.is_none() {
            format!("{}: this server doesn't take videos", f.name)
        } else {
            format!(
                "{}: MP4, MOV and WebM videos are taken, not {}",
                f.name, f.mime
            )
        };
        return error(StatusCode::UNSUPPORTED_MEDIA_TYPE, why);
    }
    let max = |f: &File| match videos {
        Some(max) if f.video() => max,
        _ => state.config.max_upload_bytes,
    };
    if let Some(f) = batch.files.iter().find(|f| f.size == 0 || f.size > max(f)) {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "{} is {}; the limit is {}",
                f.name,
                human(f.size),
                human(max(f))
            ),
        );
    }
    let total: u64 = batch.files.iter().map(|f| f.size).sum();
    if !state.uploads.room_for(total) {
        return error(
            StatusCode::INSUFFICIENT_STORAGE,
            "the disk is nearly full, so nothing more can be stored",
        );
    }
    let hashes: Option<Vec<Option<[u8; 32]>>> = batch
        .files
        .iter()
        .map(|f| match &f.sha256 {
            Some(hex) => crate::hex::decode32(hex).map(Some),
            None => Some(None),
        })
        .collect();
    let Some(hashes) = hashes else {
        return error(
            StatusCode::BAD_REQUEST,
            "a SHA-256 is 64 hexadecimal digits",
        );
    };
    let batch = db::Batch {
        album: batch.album,
        import: batch.import,
        source: cut(&batch.source, NAME_MAX),
        as_recorded: batch.as_recorded,
        files: batch
            .files
            .into_iter()
            .zip(hashes)
            .map(|(f, sha256)| Declared {
                name: cut(&f.name, NAME_MAX),
                folder: cut(&f.folder, FOLDER_MAX),
                size: f.size,
                photo: f.photo,
                edited: f.edited,
                sha256,
            })
            .collect(),
    };
    let begun = state
        .db
        .begin_uploads(session.user_id, &session.library, batch)
        .await;
    match begun {
        Ok(Ok(uploads)) => Json(Begun {
            import: uploads
                .first()
                .map(|u| u.import.clone())
                .unwrap_or_default(),
            uploads: uploads
                .into_iter()
                .map(|u| Begin {
                    url: paths::api_upload(&u.id),
                    finish: paths::api_finish(&u.id),
                    known: u.file.is_some(),
                    photo: u.photo,
                    id: u.id,
                })
                .collect(),
            chunk: CHUNK,
        })
        .into_response(),
        Ok(Err(Refused::NotFound)) => error(StatusCode::NOT_FOUND, "no such album or import"),
        Ok(Err(Refused::BadPhoto)) => error(StatusCode::CONFLICT, "that photo's id can't be used"),
        Err(e) => AppError::from(e).into_response(),
    }
}

/// The upload, if it exists and is `session`'s.
async fn mine(state: &AppState, session: &Session, id: &str) -> AppResult<Upload> {
    if !crate::id::valid(id) {
        return Err(AppError::NotFound);
    }
    let upload = state.db.upload(session.user_id, id).await?;
    upload.ok_or(AppError::NotFound)
}

/// `bytes start-end/size`, inclusive, as a start and a length.
fn content_range(headers: &HeaderMap) -> Option<(u64, u64, u64)> {
    let v = headers.get(header::CONTENT_RANGE)?.to_str().ok()?;
    let (range, size) = v.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let (start, end, size): (u64, u64, u64) =
        (start.parse().ok()?, end.parse().ok()?, size.parse().ok()?);
    (end >= start && end < size).then(|| (start, end - start + 1, size))
}

pub async fn chunk(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let upload = match mine(&state, &session, &id).await {
        Ok(u) => u,
        Err(e) => return e.into_response(),
    };
    if upload.file.is_some() || upload.error.is_some() {
        return error(StatusCode::GONE, "this upload has already ended");
    }
    let Some((start, len, size)) = content_range(&headers) else {
        return error(
            StatusCode::BAD_REQUEST,
            "a chunk needs a Content-Range of bytes a-b/size",
        );
    };
    if size != upload.size {
        return error(
            StatusCode::BAD_REQUEST,
            "the Content-Range's size is not the upload's",
        );
    }
    match state
        .uploads
        .append(&upload, start, len, body.into_data_stream())
        .await
    {
        Ok(received) => Json(Received { received }).into_response(),
        Err(ChunkError::Conflict(received)) => {
            (StatusCode::CONFLICT, Json(Received { received })).into_response()
        }
        Err(ChunkError::TooLong) => error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "the chunk is longer than it says",
        ),
        Err(ChunkError::Full) => error(
            StatusCode::INSUFFICIENT_STORAGE,
            "the disk is nearly full, so nothing more can be stored",
        ),
        // No `received`: a client must not read this as a place to resume.
        Err(ChunkError::Ended) => error(StatusCode::GONE, "this upload has already ended"),
        // Both are worth sending again, which a client knows from the status.
        Err(ChunkError::Broken(e)) => {
            tracing::info!(upload = %id, error = %e, "a chunk broke off");
            error(
                StatusCode::REQUEST_TIMEOUT,
                "the chunk did not arrive whole; send it again",
            )
        }
        Err(ChunkError::Io(e)) => {
            tracing::error!(upload = %id, error = %e, "saving a chunk failed");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the chunk could not be saved; send it again",
            )
        }
    }
}

pub async fn status(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
) -> AppResult<Json<UploadStatus>> {
    let u = mine(&state, &session, &id).await?;
    Ok(Json(UploadStatus {
        received: u.received,
        size: u.size,
        photo: u.file.map(|_| u.photo),
        error: u.error,
    }))
}

pub async fn finish(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
) -> Response {
    let upload = match mine(&state, &session, &id).await {
        Ok(u) => u,
        Err(e) => return e.into_response(),
    };
    if upload.file.is_none() && upload.error.is_none() && upload.received < upload.size {
        return (
            StatusCode::CONFLICT,
            Json(Incomplete {
                received: upload.received,
                error: "the upload is incomplete".into(),
            }),
        )
            .into_response();
    }
    let album = upload.album.clone();
    match state.uploads.finish(upload).await {
        Outcome::Done(id) => match finished(&state, &session, &id, album.as_deref()).await {
            Ok(Some(photo)) => Json(Finished { photo }).into_response(),
            // Deleted between finishing and answering.
            Ok(None) => error(StatusCode::GONE, "the photo was deleted"),
            Err(e) => e.into_response(),
        },
        Outcome::Rejected(why) => error(StatusCode::UNPROCESSABLE_ENTITY, why),
        Outcome::Failed(why) => error(StatusCode::SERVICE_UNAVAILABLE, why),
    }
}

/// Photo `id` for whoever sent it: with the links to share, when the album it
/// went to is public.
async fn finished(
    state: &AppState,
    session: &Session,
    id: &str,
    album: Option<&str>,
) -> AppResult<Option<FinishedPhoto>> {
    let Some(p) = state.db.photo(session.user_id, id).await? else {
        return Ok(None);
    };
    let share = photo::address(state, session, &p, album).await?;
    let link = |path: fn(Copies<'_>, &db::Photo) -> String| {
        let path = path(Copies::Share(share.as_ref()?), &p);
        Some(paths::absolute(&state.config.public_url, &path))
    };
    Ok(Some(FinishedPhoto {
        href: paths::api_photo(&p.id),
        page: link(|copies, p| copies.page(p)),
        file: link(|copies, p| copies.clean(p)),
        thumb: p.ready().then(|| Copies::Library.thumb(&p)),
        width: p.width,
        height: p.height,
        bytes: p.bytes,
        processing: p.status == Status::Processing,
        failure: p.failure.map(|f| f.key().into()),
        id: p.id,
    }))
}

pub async fn cancel(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
) -> AppResult<StatusCode> {
    let upload = mine(&state, &session, &id).await?;
    if upload.file.is_none() {
        state.uploads.cancel(&upload).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(v: &str) -> Option<(u64, u64, u64)> {
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_RANGE, v.parse().unwrap());
        content_range(&h)
    }

    #[test]
    fn content_ranges_parse_to_a_start_and_a_length() {
        assert_eq!(range("bytes 0-99/1000"), Some((0, 100, 1000)));
        assert_eq!(range("bytes 900-999/1000"), Some((900, 100, 1000)));
        assert_eq!(range("bytes 900-1000/1000"), None);
        assert_eq!(range("bytes 5-4/10"), None);
        assert_eq!(range("bytes */10"), None);
        assert_eq!(range("0-9/10"), None);
    }
}
