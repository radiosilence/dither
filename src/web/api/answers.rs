//! Every answer the JSON API sends, as a type: the handlers build these and
//! the tests read the answers back into them, so a handler and its tests
//! cannot disagree on a field. The app (`app/client/src/api.rs`) reads them
//! into its own types, checked against samples of these (`samples`). The
//! uploader (`browser/app.ts`) reads each field it needs with a check of its
//! type, so a malformed answer fails as a refused request would; it names the
//! fields itself, so a renamed field here is a change there too.

use serde::{Deserialize, Serialize};

use crate::web::routes::_signed_in::_writer::images::id::Links;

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
    pub accepts_hearts: bool,
    pub hearts: i64,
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
    pub effect: dither_effects::Effect,
    pub dot_size: u8,
    pub tweaks: dither_effects::Tweaks,
    pub set_effect: Option<String>,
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
    /// `unsupported`, `unattended` or `failed`.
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
    pub broadcast: Option<String>,
    pub albums: String,
    #[serde(rename = "move")]
    pub move_images: String,
    pub delete: String,
    pub changes: String,
    pub session: String,
    /// Where an app's session is renewed (`api::session::renew`).
    pub renew: String,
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

/// One of each answer the app reads, written to `app/client/answers/`, where
/// the app's tests read each into its own types and check that every field
/// it reads is there. A change here fails this test until the samples are
/// written again (`DITHER_WRITE_ANSWERS=1 cargo test answers::`), and the
/// new samples then fail the app's tests if the app reads them wrong. Every
/// value differs from its type's default, so a field the app reads under
/// another name cannot pass by being empty on both sides.
#[cfg(test)]
mod samples {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use serde::Serialize;

    use super::*;

    fn album() -> AlbumOut {
        AlbumOut {
            id: "a1b2c3d4".into(),
            title: "a trip".into(),
            description: "by the sea".into(),
            private: true,
            accepts_hearts: false,
            hearts: 3,
            cover: Some("i1b2c3d4".into()),
            thumb: Some("/t/i1b2c3d4.webp".into()),
            count: 2,
            bytes: 4096,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_100,
            href: "/api/albums/a1b2c3d4".into(),
            uploads: "/api/albums/a1b2c3d4/uploads".into(),
            reorder: "/api/albums/a1b2c3d4/order".into(),
            set_cover: "/api/albums/a1b2c3d4/cover".into(),
            share: "https://dither.test/a/a1b2c3d4".into(),
        }
    }

    fn image() -> ImageOut {
        ImageOut {
            id: "i1b2c3d4".into(),
            album: "a1b2c3d4".into(),
            kind: "video".into(),
            ext: "mp4".into(),
            name: "clip.mov".into(),
            caption: "waves".into(),
            effect: Default::default(),
            dot_size: 4,
            tweaks: Default::default(),
            set_effect: None,
            width: 1920,
            height: 1080,
            bytes: 2048,
            animated: true,
            duration_ms: Some(4500),
            audio: true,
            as_recorded: true,
            converted_from_recorded: true,
            created_at: 1_700_000_050,
            status: "processing".into(),
            progress: Some(250),
            failure: Some("too-long".into()),
            href: "/api/images/i1b2c3d4".into(),
            thumb: "/t/i1b2c3d4.webp".into(),
            display: "/v/i1b2c3d4.mp4".into(),
            poster: Some("/p/i1b2c3d4.webp".into()),
            file: "/i1b2c3d4.mp4".into(),
            share: Links {
                page: "https://dither.test/i1b2c3d4".into(),
                file: "https://dither.test/i1b2c3d4.mp4".into(),
                markdown: "[waves](https://dither.test/i1b2c3d4)".into(),
                bbcode: "[url]https://dither.test/i1b2c3d4[/url]".into(),
                html: "<video src=\"https://dither.test/i1b2c3d4.mp4\"></video>".into(),
            },
        }
    }

    fn views() -> ViewsOut {
        ViewsOut {
            recent: TotalsOut {
                views: 3,
                visitors: 2,
                bytes: 300,
            },
            all: TotalsOut {
                views: 30,
                visitors: 20,
                bytes: 3000,
            },
            shared: vec![("Discord".into(), 4)],
            referrers: vec![("example.org".into(), 5)],
        }
    }

    fn account() -> Account {
        Account {
            username: "ann".into(),
            role: "readonly".into(),
        }
    }

    /// Each sample, by the name of its file.
    fn all() -> Vec<(&'static str, serde_json::Value)> {
        fn value(answer: impl Serialize) -> serde_json::Value {
            serde_json::to_value(answer).expect("an answer is plain data")
        }
        vec![
            (
                "error",
                value(ApiError {
                    error: "no such album".into(),
                }),
            ),
            (
                "signed-in",
                value(SignedIn {
                    token: "a-session-secret".into(),
                    expires: 1_702_592_000,
                    account: account(),
                }),
            ),
            (
                "me",
                value(Me {
                    account: account(),
                    version: "9.8.7".into(),
                    public_url: "https://dither.test".into(),
                    links: MeLinks {
                        broadcast: None,
                        albums: "/api/albums".into(),
                        move_images: "/api/images/move".into(),
                        delete: "/api/images/delete".into(),
                        changes: "/api/changes".into(),
                        session: "/api/session".into(),
                        renew: "/api/session/renew".into(),
                    },
                    limits: Limits {
                        picture_bytes: 52_428_800,
                        pixels: 100_000_000,
                        video_bytes: Some(1_073_741_824),
                        video_seconds: Some(600),
                        chunk: 8_388_608,
                    },
                }),
            ),
            (
                "albums",
                value(Albums {
                    albums: vec![album()],
                    usage: Usage {
                        images: 2,
                        bytes: 4096,
                    },
                }),
            ),
            (
                "album",
                value(AlbumAnswer {
                    album: album(),
                    images: vec![image()],
                    views: views(),
                }),
            ),
            (
                "image",
                value(ImageAnswer {
                    image: image(),
                    views: views(),
                }),
            ),
            (
                "made-album",
                value(MadeAlbum {
                    id: "a1b2c3d4".into(),
                    href: "/albums/a1b2c3d4".into(),
                    api: "/api/albums/a1b2c3d4".into(),
                    uploads: "/api/albums/a1b2c3d4/uploads".into(),
                }),
            ),
            (
                "moved",
                value(Moved {
                    moved: 3,
                    album: "a5b6c7d8".into(),
                    href: "/api/albums/a5b6c7d8".into(),
                }),
            ),
            (
                "begun",
                value(Begun {
                    uploads: vec![Begin {
                        id: "u1b2c3d4".into(),
                        url: "/api/uploads/u1b2c3d4".into(),
                        finish: "/api/uploads/u1b2c3d4/finish".into(),
                    }],
                    chunk: 8_388_608,
                }),
            ),
            (
                "upload-status",
                value(UploadStatus {
                    received: 100,
                    size: 200,
                    image: Some("i1b2c3d4".into()),
                    error: Some("unreadable".into()),
                }),
            ),
            (
                "finished",
                value(Finished {
                    image: FinishedImage {
                        id: "i1b2c3d4".into(),
                        page: "https://dither.test/i1b2c3d4".into(),
                        file: "https://dither.test/i1b2c3d4.jpg".into(),
                        thumb: "/t/i1b2c3d4.webp".into(),
                        width: 3000,
                        height: 2000,
                        bytes: 4096,
                        processing: true,
                    },
                }),
            ),
            (
                "incomplete",
                value(Incomplete {
                    received: 100,
                    error: "the upload is incomplete".into(),
                }),
            ),
            (
                "change",
                value(Change {
                    seen: "17".into(),
                    mine: true,
                    progress: HashMap::from([("i1b2c3d4".to_string(), 250)]),
                }),
            ),
        ]
    }

    #[test]
    fn the_apps_samples_are_these_answers() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("app/client/answers");
        let write = std::env::var_os("DITHER_WRITE_ANSWERS").is_some();
        let mut stale = Vec::new();
        for (name, answer) in all() {
            let path = dir.join(format!("{name}.json"));
            let text = serde_json::to_string_pretty(&answer).unwrap() + "\n";
            if write {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(&path, &text).unwrap();
            } else if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
                stale.push(name);
            }
        }
        assert!(
            stale.is_empty(),
            "app/client/answers is stale for {stale:?}: run \
             DITHER_WRITE_ANSWERS=1 cargo test answers:: and check the app's tests"
        );
    }
}
