//! Every answer the JSON API sends, as a type: the handlers build these and
//! the tests read the answers back into them, so a field renamed or dropped
//! on one side fails to compile on the other rather than at run time. The
//! fields are as the app and the uploader read them (`app/client/src/api.rs`
//! and `browser/app.ts` name them again; their shapes follow these).

use serde::{Deserialize, Serialize};

use crate::web::page::album::viewer::Links;

/// A refused request: what went wrong, in words a person reads.
#[derive(Debug, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

/// `POST /api/albums`: the album made, and its addresses.
#[derive(Debug, Serialize, Deserialize)]
pub struct MadeAlbum {
    pub id: String,
    /// Its page in the web UI.
    pub href: String,
    /// It as JSON.
    pub api: String,
    /// Where its uploads are declared.
    pub uploads: String,
}

/// `POST /api/albums/{id}/uploads`: one upload per file declared, in the
/// order declared, and the size chunks are sent in.
#[derive(Debug, Serialize, Deserialize)]
pub struct Begun {
    pub uploads: Vec<Begin>,
    pub chunk: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Begin {
    pub id: String,
    /// Where its chunks are put, and its status read.
    pub url: String,
    /// Where it is finished.
    pub finish: String,
}

/// A chunk taken, or refused as out of place (409): how much the server
/// holds, where the next chunk starts.
#[derive(Debug, Serialize, Deserialize)]
pub struct Received {
    pub received: u64,
}

/// An upload finished before all of it arrived (409).
#[derive(Debug, Serialize, Deserialize)]
pub struct Incomplete {
    pub received: u64,
    pub error: String,
}

/// `GET /api/uploads/{id}`: how far it has come, and how it ended.
#[derive(Debug, Serialize, Deserialize)]
pub struct UploadStatus {
    pub received: u64,
    pub size: u64,
    pub image: Option<String>,
    pub error: Option<String>,
}

/// `POST /api/uploads/{id}/finish`: the image it made.
#[derive(Debug, Serialize, Deserialize)]
pub struct Finished {
    pub image: FinishedImage,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct FinishedImage {
    pub id: String,
    /// Its public page and file, on the public address.
    pub page: String,
    pub file: String,
    pub thumb: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    /// Still being made: a video, or a picture's copies.
    pub processing: bool,
}

/// `GET /api/albums`.
#[derive(Debug, Serialize, Deserialize)]
pub struct Albums {
    pub albums: Vec<AlbumOut>,
    pub usage: Usage,
}

/// What an owner's albums hold.
#[derive(Debug, Serialize, Deserialize)]
pub struct Usage {
    pub images: u64,
    pub bytes: u64,
}

/// `GET /api/albums/{id}`.
#[derive(Debug, Serialize, Deserialize)]
pub struct AlbumAnswer {
    pub album: AlbumOut,
    pub images: Vec<ImageOut>,
    pub views: ViewsOut,
}

/// `GET /api/images/{id}`.
#[derive(Debug, Serialize, Deserialize)]
pub struct ImageAnswer {
    pub image: ImageOut,
    pub views: ViewsOut,
}

/// `POST /api/images/move`: how many moved, and the album they are in now.
#[derive(Debug, Serialize, Deserialize)]
pub struct Moved {
    pub moved: usize,
    pub album: String,
    pub href: String,
}

/// `POST /api/images/delete`: the ids deleted, fewer when some were gone or
/// not the caller's.
#[derive(Debug, Serialize, Deserialize)]
pub struct Deleted {
    pub deleted: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AlbumOut {
    pub id: String,
    pub title: String,
    pub description: String,
    pub private: bool,
    /// The image chosen as its cover, if one was: otherwise its first is.
    pub cover: Option<String>,
    /// The cover's thumbnail, if it has one to show.
    pub thumb: Option<String>,
    pub count: u64,
    pub bytes: u64,
    pub created_at: i64,
    pub updated_at: i64,
    /// This album as JSON, where it is edited and deleted.
    pub href: String,
    /// Where its uploads are declared (`api::begin`).
    pub uploads: String,
    /// Where its images' order is put.
    pub reorder: String,
    /// Where its cover is put.
    pub set_cover: String,
    /// Its public page, to share.
    pub share: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ImageOut {
    pub id: String,
    pub album: String,
    /// `picture` or `video`.
    pub kind: String,
    /// The file's extension, which names its type.
    pub ext: String,
    /// The name it was uploaded under.
    pub name: String,
    pub caption: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub animated: bool,
    pub duration_ms: Option<u64>,
    pub audio: bool,
    pub as_recorded: bool,
    /// A video asked to be kept as recorded and converted instead, since
    /// the original could not be kept (MP4 cannot hold it, or it did not
    /// decode cleanly): its owner is told.
    pub converted_from_recorded: bool,
    pub created_at: i64,
    /// `ready`, `processing` or `failed`.
    pub status: String,
    /// A video being made: thousandths done.
    pub progress: Option<u16>,
    /// Why it could not be made: `unreadable`, `too-long`, `too-large`,
    /// `unsupported` or `failed`.
    pub failure: Option<String>,
    /// This image as JSON, where its caption is edited.
    pub href: String,
    pub thumb: String,
    /// What to show it large by: a picture's display copy where it has one,
    /// a video's playing copy, otherwise the file.
    pub display: String,
    /// A video's still, as large as a picture's display copy: what to draw
    /// it by where it cannot play.
    pub poster: Option<String>,
    /// The file as kept.
    pub file: String,
    pub share: Links,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TotalsOut {
    pub views: u64,
    pub visitors: u64,
    pub bytes: u64,
}

/// An image's or album's view counts, as the web UI's owner sees them.
#[derive(Debug, Serialize, Deserialize)]
pub struct ViewsOut {
    /// The last [`crate::views::RECENT_DAYS`] days, today included.
    pub recent: TotalsOut,
    pub all: TotalsOut,
    /// Link previews' fetchers by name, most first.
    pub shared: Vec<(String, u64)>,
    /// Sites that linked here, most first; an empty host is other sites.
    pub referrers: Vec<(String, u64)>,
}

/// Who a session is.
#[derive(Debug, Serialize, Deserialize)]
pub struct Account {
    pub username: String,
    /// `admin`, `user` or `readonly`: a readonly account's writes are refused.
    pub role: String,
}

/// `POST /api/session`: the bearer token, until when it holds (seconds since
/// the epoch), and whose it is.
#[derive(Debug, Serialize, Deserialize)]
pub struct SignedIn {
    pub token: String,
    pub expires: i64,
    pub account: Account,
}

/// `GET /api/me`: who the app is signed in as, and what this server takes,
/// so an app can refuse a file before sending it and know where share links
/// point.
#[derive(Debug, Serialize, Deserialize)]
pub struct Me {
    pub account: Account,
    pub version: String,
    pub public_url: String,
    pub links: MeLinks,
    pub limits: Limits,
}

/// The addresses no album or image names, so an app knows only `/api/me`
/// and `/api/session`.
#[derive(Debug, Serialize, Deserialize)]
pub struct MeLinks {
    pub albums: String,
    #[serde(rename = "move")]
    pub move_images: String,
    pub delete: String,
    pub changes: String,
    pub session: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Limits {
    /// The largest picture taken, in bytes, and in pixels.
    pub picture_bytes: u64,
    pub pixels: u64,
    /// The largest video taken, and the longest; `null` when this server
    /// takes none.
    pub video_bytes: Option<u64>,
    pub video_seconds: Option<u64>,
    /// What a chunk of an upload is sent in.
    pub chunk: u64,
}

/// One `change` event on `GET /api/changes`.
#[derive(Debug, Serialize, Deserialize)]
pub struct Change {
    /// How far the owner's changes have gone: given back as `seen` when the
    /// feed is opened again.
    pub seen: String,
    /// The owner's albums or images changed.
    pub mine: bool,
    /// Videos' progress, in thousandths, by image.
    pub progress: std::collections::HashMap<String, u16>,
}
