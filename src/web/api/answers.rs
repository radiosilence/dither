//! Every answer the JSON API sends, as a type: the handlers build these and
//! the tests read the answers back into them, so a handler and its tests
//! cannot disagree on a field. The app (`app/client/src/api.rs`) reads them
//! into its own types, checked against samples of these (`samples`). The
//! uploader (`browser/app.ts`) reads each field it needs with a check of its
//! type, so a malformed answer fails as a refused request would; it names the
//! fields itself, so a renamed field here is a change there too.

use serde::{Deserialize, Serialize};

use crate::web::routes::_signed_in::_writer::photos::id::Links;

/// A refused request: what went wrong, in words a person reads.
#[derive(Debug, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
    /// The password was right, and the account asks for a `code` with it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub second_factor: bool,
}

/// `POST /api/albums`: the album made, and its addresses.
#[derive(Debug, Serialize, Deserialize)]
pub struct MadeAlbum {
    pub id: String,
    /// Its page in the web UI.
    pub href: String,
    /// It as JSON.
    pub api: String,
}

/// `POST /api/uploads`: one upload per file declared, in the order declared,
/// and the size chunks are sent in.
#[derive(Debug, Serialize, Deserialize)]
pub struct Begun {
    /// What another batch of the same import names.
    pub import: String,
    pub uploads: Vec<Begin>,
    pub chunk: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Begin {
    pub id: String,
    /// The photo it will be a file of.
    pub photo: String,
    /// Where its chunks are put, and its status read.
    pub url: String,
    /// Where it is finished.
    pub finish: String,
    /// The library has it already, by the hash it was declared with: there is nothing to send.
    pub known: bool,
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
    /// The photo it is a file of, once it is in.
    pub photo: Option<String>,
    pub error: Option<String>,
}

/// `POST /api/uploads/{id}/finish`: the photo it is a file of.
#[derive(Debug, Serialize, Deserialize)]
pub struct Finished {
    pub photo: FinishedPhoto,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct FinishedPhoto {
    pub id: String,
    /// It as JSON.
    pub href: String,
    /// Its public page and file, on the public address, when the album it
    /// went to is public.
    pub page: Option<String>,
    pub file: Option<String>,
    /// Its thumbnail, once there is one.
    pub thumb: Option<String>,
    pub width: u32,
    pub height: u32,
    /// What all its files take.
    pub bytes: u64,
    /// Its copies are still being made.
    pub processing: bool,
    /// Why there is nothing to show of it, as [`PhotoOut::failure`]: its
    /// file is kept all the same.
    pub failure: Option<String>,
}

/// `GET /api/library`: what has changed since a number.
#[derive(Debug, Serialize, Deserialize)]
pub struct LibraryAnswer {
    /// The number this goes up to, to ask from next.
    pub change: i64,
    /// There is more after it: ask again at once.
    pub more: bool,
    pub photos: Vec<LibraryPhoto>,
    pub albums: Vec<LibraryAlbum>,
    pub shares: Vec<ShareOut>,
    pub gone: Vec<GoneOut>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LibraryPhoto {
    #[serde(flatten)]
    pub photo: PhotoOut,
    /// Every file it has, oldest first.
    pub files: Vec<FileOut>,
}

/// An album, and every photo it lists in order, those in the trash among
/// them, which it shows again once they are out of it.
#[derive(Debug, Serialize, Deserialize)]
pub struct LibraryAlbum {
    pub id: String,
    pub title: String,
    pub description: String,
    pub private: bool,
    pub accepts_hearts: bool,
    pub hearts: i64,
    pub cover: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub href: String,
    pub photos: Vec<String>,
}

/// Something deleted.
#[derive(Debug, Serialize, Deserialize)]
pub struct GoneOut {
    /// `photo`, `album` or `share`.
    pub kind: String,
    pub id: String,
}

/// `GET /api/photos`.
#[derive(Debug, Serialize, Deserialize)]
pub struct Photos {
    pub photos: Vec<PhotoOut>,
    /// Where the next of them are, if there may be more.
    pub next: Option<String>,
}

/// `GET /api/photos/{id}`.
#[derive(Debug, Serialize, Deserialize)]
pub struct PhotoAnswer {
    pub photo: PhotoOut,
    /// Every file it has, oldest first.
    pub files: Vec<FileOut>,
    /// The albums that list it.
    pub albums: Vec<String>,
    /// The shares of it by itself.
    pub shares: Vec<ShareOut>,
    pub views: ViewsOut,
    /// Where it was taken, when its files say and the library is shown on maps.
    pub map: Option<MapOut>,
}

/// A map to draw, with the place in the middle of it.
#[derive(Debug, Serialize, Deserialize)]
pub struct MapOut {
    pub width: u32,
    pub height: u32,
    /// The side of a piece, which is drawn from twice as many pixels.
    pub side: u32,
    pub pieces: Vec<PieceOut>,
    /// What is said wherever it is shown.
    pub credit: String,
}

/// A square of a map, and where it goes on it.
#[derive(Debug, Serialize, Deserialize)]
pub struct PieceOut {
    pub href: String,
    pub left: i64,
    pub top: i64,
}

/// `POST /api/photos/known`: the photo each file is of, by its SHA-256, for
/// those the library has.
#[derive(Debug, Serialize, Deserialize)]
pub struct Known {
    pub known: std::collections::HashMap<String, String>,
}

/// The photos a change was made to: fewer than asked when some were gone, or
/// not the caller's.
#[derive(Debug, Serialize, Deserialize)]
pub struct Ids {
    pub ids: Vec<String>,
}

/// How many photos went into an album, or out of one.
#[derive(Debug, Serialize, Deserialize)]
pub struct Count {
    pub count: usize,
}

/// `GET /api/albums`.
#[derive(Debug, Serialize, Deserialize)]
pub struct Albums {
    pub albums: Vec<AlbumOut>,
    pub usage: Usage,
}

/// What a library holds.
#[derive(Debug, Serialize, Deserialize)]
pub struct Usage {
    pub photos: u64,
    /// What every file takes, those in the trash among them.
    pub bytes: u64,
}

/// `GET /api/albums/{id}`.
#[derive(Debug, Serialize, Deserialize)]
pub struct AlbumAnswer {
    pub album: AlbumOut,
    pub photos: Vec<PhotoOut>,
    pub shares: Vec<ShareOut>,
    pub views: ViewsOut,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AlbumOut {
    pub id: String,
    pub title: String,
    pub description: String,
    /// None of its shares answer while it is.
    pub private: bool,
    pub accepts_hearts: bool,
    pub hearts: i64,
    /// The photo chosen as its cover, if one was: otherwise its first is.
    pub cover: Option<String>,
    /// The cover's thumbnail, if it has one to show.
    pub thumb: Option<String>,
    pub count: u64,
    pub bytes: u64,
    pub created_at: i64,
    pub updated_at: i64,
    /// This album as JSON, where it is edited and deleted.
    pub href: String,
    /// Where its photos' order is put.
    pub reorder: String,
    /// Where its cover is put.
    pub set_cover: String,
    /// Where photos are added to it, and taken out of it.
    pub add: String,
    pub remove: String,
    /// Where another share of it is made.
    pub shares: String,
    /// Its public page, the first of its shares', while it is public.
    pub share: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PhotoOut {
    pub id: String,
    /// `picture` or `video`.
    pub kind: String,
    /// The extension of its clean copy, which names its type.
    pub ext: String,
    /// The name of the file it is shown by.
    pub name: String,
    pub caption: String,
    pub effect: dither_effects::Effect,
    pub dot_size: u8,
    pub tweaks: dither_effects::Tweaks,
    /// Where its effect is put, when it takes one.
    pub set_effect: Option<String>,
    pub width: u32,
    pub height: u32,
    /// What all its files take.
    pub bytes: u64,
    pub animated: bool,
    pub duration_ms: Option<u64>,
    pub audio: bool,
    pub as_recorded: bool,
    /// A video whose copy was asked to be kept as recorded and was converted
    /// instead, since MP4 cannot hold the original or it did not decode
    /// cleanly.
    pub converted_from_recorded: bool,
    /// What its files say of it, as they say it.
    pub details: crate::details::Details,
    /// What it is sorted by: when it was taken by the camera's clock, as
    /// though that were UTC, or else when it was added. In milliseconds, as
    /// every time here is.
    pub at: i64,
    pub added_at: i64,
    /// In the trash since.
    pub trashed_at: Option<i64>,
    /// `ready`, `processing` or `failed`.
    pub status: String,
    /// One being made: thousandths done.
    pub progress: Option<u16>,
    /// Why there is nothing to show of it: `unreadable`, `too-long`,
    /// `too-large`, `unsupported`, `unattended` or `failed`.
    pub failure: Option<String>,
    /// This photo as JSON, where its caption is edited.
    pub href: String,
    /// Where a share of it by itself is made.
    pub shares: String,
    /// Its pictures, once they are made.
    pub thumb: Option<String>,
    /// What to show it large by: a picture's display copy where it has one,
    /// or its clean copy.
    pub display: Option<String>,
    /// A video's still, as large as a picture's display copy: what to draw
    /// it by where it cannot play.
    pub poster: Option<String>,
    /// It at its own size, with nothing in it of where or with what it was
    /// taken. The files as they arrived are its `files`.
    pub clean: Option<String>,
    /// The ways to share it: through the album it was read with, or by
    /// itself. A list of the library's says none.
    pub links: Option<Links>,
}

/// A file, as it arrived.
#[derive(Debug, Serialize, Deserialize)]
pub struct FileOut {
    pub id: String,
    /// `original`, `sidecar`, `edit` or `export`.
    pub role: crate::db::FileRole,
    /// `jpeg`, `raw`, `heif`, `xmp` and so on.
    pub format: String,
    pub name: String,
    pub folder: String,
    pub bytes: u64,
    pub sha256: String,
    /// The file it is a new version of.
    pub replaces: Option<String>,
    pub added_at: i64,
    /// Where it is downloaded, byte for byte.
    pub href: String,
}

/// An address anyone can open.
#[derive(Debug, Serialize, Deserialize)]
pub struct ShareOut {
    pub id: String,
    /// What it is of: an album, or a photo by itself.
    pub album: Option<String>,
    pub photo: Option<String>,
    /// Photos can be had as they arrived, with all that their files say.
    pub metadata: bool,
    /// Every file can be downloaded, raws among them.
    pub originals: bool,
    pub created_at: i64,
    /// This share as JSON, where it is changed and ended.
    pub href: String,
    /// Its page, to send.
    pub url: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TotalsOut {
    pub views: u64,
    pub visitors: u64,
    pub bytes: u64,
}

/// A photo's or album's view counts, as its library sees them.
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

/// The addresses no album or photo names, so an app knows only `/api/me` and
/// `/api/session`.
#[derive(Debug, Serialize, Deserialize)]
pub struct MeLinks {
    pub broadcast: Option<String>,
    /// Where uploads are declared.
    pub uploads: String,
    pub albums: String,
    pub photos: String,
    /// Where a client asks which files the library has.
    pub known: String,
    pub trash: String,
    pub restore: String,
    pub purge: String,
    /// What has changed since a number.
    pub library: String,
    /// Where it is said whether the library is shown on maps.
    pub maps: String,
    /// Says so as it changes.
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
    /// The number of the library's latest change: given back as `seen` when
    /// the feed is opened again, and what `/api/library` is asked since.
    pub change: i64,
    /// It has changed since what the client last read.
    pub changed: bool,
    /// How far along photos being made are, in thousandths, by photo.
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
            cover: Some("p1b2c3d4".into()),
            thumb: Some("/photos/p1b2c3d4/thumb.webp?v=f1b2c3d4.1".into()),
            count: 2,
            bytes: 4096,
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_100_000,
            href: "/api/albums/a1b2c3d4".into(),
            reorder: "/api/albums/a1b2c3d4/order".into(),
            set_cover: "/api/albums/a1b2c3d4/cover".into(),
            add: "/api/albums/a1b2c3d4/photos".into(),
            remove: "/api/albums/a1b2c3d4/photos/remove".into(),
            shares: "/api/albums/a1b2c3d4/shares".into(),
            share: Some("https://dither.test/a/s1b2c3d4".into()),
        }
    }

    fn details() -> crate::details::Details {
        crate::details::Details {
            taken: Some("2023-11-14T22:14:10".into()),
            zone: Some("+01:00".into()),
            make: Some("FUJIFILM".into()),
            model: Some("X-H2".into()),
            serial: Some("3A000001".into()),
            lens: Some("XF33mmF1.4 R LM WR".into()),
            focal_length: Some(33.0),
            aperture: Some(2.8),
            exposure: Some(0.004),
            iso: Some(400),
            place: Some(crate::details::Place {
                latitude: 54.5,
                longitude: -3.2,
                altitude: Some(120.0),
            }),
            orientation: Some(6),
            rating: Some(4),
            label: Some("Red".into()),
            keywords: vec!["sea".into()],
            title: Some("a beach".into()),
            caption: Some("waves".into()),
        }
    }

    fn photo() -> PhotoOut {
        PhotoOut {
            id: "p1b2c3d4".into(),
            kind: "video".into(),
            ext: "mp4".into(),
            name: "clip.mov".into(),
            caption: "waves".into(),
            effect: Default::default(),
            dot_size: 4,
            tweaks: Default::default(),
            set_effect: Some("/photos/p1b2c3d4/effect".into()),
            width: 1920,
            height: 1080,
            bytes: 2048,
            animated: true,
            duration_ms: Some(4500),
            audio: true,
            as_recorded: true,
            converted_from_recorded: true,
            details: details(),
            at: 1_700_000_050_000,
            added_at: 1_700_000_060_000,
            trashed_at: Some(1_700_000_070_000),
            status: "processing".into(),
            progress: Some(250),
            failure: Some("too-long".into()),
            href: "/api/photos/p1b2c3d4".into(),
            shares: "/api/photos/p1b2c3d4/shares".into(),
            thumb: Some("/photos/p1b2c3d4/thumb.webp?v=f1b2c3d4.1".into()),
            display: Some("/photos/p1b2c3d4/clean.mp4?v=f1b2c3d4.1".into()),
            poster: Some("/photos/p1b2c3d4/preview.jpg?v=f1b2c3d4.1".into()),
            clean: Some("/photos/p1b2c3d4/clean.mp4".into()),
            links: Some(Links {
                page: "https://dither.test/s5b6c7d8".into(),
                file: "https://dither.test/s5b6c7d8.mp4".into(),
                markdown: "[waves](https://dither.test/s5b6c7d8)".into(),
                bbcode: "[url]https://dither.test/s5b6c7d8[/url]".into(),
                html: "<video src=\"https://dither.test/s5b6c7d8.mp4\"></video>".into(),
            }),
        }
    }

    fn file() -> FileOut {
        FileOut {
            id: "f1b2c3d4".into(),
            role: crate::db::FileRole::Edit,
            format: "raw".into(),
            name: "clip.mov".into(),
            folder: "DCIM/100_FUJI".into(),
            bytes: 2048,
            sha256: "ab".repeat(32),
            replaces: Some("f5b6c7d8".into()),
            added_at: 1_700_000_060_000,
            href: "/files/f1b2c3d4".into(),
        }
    }

    fn share() -> ShareOut {
        ShareOut {
            id: "s1b2c3d4".into(),
            album: Some("a1b2c3d4".into()),
            photo: Some("p1b2c3d4".into()),
            metadata: true,
            originals: true,
            created_at: 1_700_000_080_000,
            href: "/api/shares/s1b2c3d4".into(),
            url: "https://dither.test/a/s1b2c3d4".into(),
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
                    second_factor: false,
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
                        uploads: "/api/uploads".into(),
                        albums: "/api/albums".into(),
                        photos: "/api/photos".into(),
                        known: "/api/photos/known".into(),
                        trash: "/api/photos/trash".into(),
                        restore: "/api/photos/restore".into(),
                        purge: "/api/photos/purge".into(),
                        library: "/api/library".into(),
                        maps: "/api/library/maps".into(),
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
                        photos: 2,
                        bytes: 4096,
                    },
                }),
            ),
            (
                "album",
                value(AlbumAnswer {
                    album: album(),
                    photos: vec![photo()],
                    shares: vec![share()],
                    views: views(),
                }),
            ),
            (
                "photo",
                value(PhotoAnswer {
                    photo: photo(),
                    files: vec![file()],
                    albums: vec!["a1b2c3d4".into()],
                    shares: vec![share()],
                    views: views(),
                    map: Some(MapOut {
                        width: 320,
                        height: 200,
                        side: 128,
                        pieces: vec![PieceOut {
                            href: "/maps/16383/10900.png".into(),
                            left: -32,
                            top: 40,
                        }],
                        credit: crate::maps::CREDIT.into(),
                    }),
                }),
            ),
            (
                "photos",
                value(Photos {
                    photos: vec![photo()],
                    next: Some("/api/photos?after=1700000050000.p1b2c3d4".into()),
                }),
            ),
            (
                "library",
                value(LibraryAnswer {
                    change: 17,
                    more: true,
                    photos: vec![LibraryPhoto {
                        photo: photo(),
                        files: vec![file()],
                    }],
                    albums: vec![LibraryAlbum {
                        id: "a1b2c3d4".into(),
                        title: "a trip".into(),
                        description: "by the sea".into(),
                        private: true,
                        accepts_hearts: true,
                        hearts: 3,
                        cover: Some("p1b2c3d4".into()),
                        created_at: 1_700_000_000_000,
                        updated_at: 1_700_000_100_000,
                        href: "/api/albums/a1b2c3d4".into(),
                        photos: vec!["p1b2c3d4".into()],
                    }],
                    shares: vec![share()],
                    gone: vec![GoneOut {
                        kind: "album".into(),
                        id: "a5b6c7d8".into(),
                    }],
                }),
            ),
            (
                "known",
                value(Known {
                    known: HashMap::from([("ab".repeat(32), "p1b2c3d4".to_string())]),
                }),
            ),
            (
                "ids",
                value(Ids {
                    ids: vec!["p1b2c3d4".into()],
                }),
            ),
            ("count", value(Count { count: 3 })),
            ("share", value(share())),
            (
                "made-album",
                value(MadeAlbum {
                    id: "a1b2c3d4".into(),
                    href: "/albums/a1b2c3d4".into(),
                    api: "/api/albums/a1b2c3d4".into(),
                }),
            ),
            (
                "begun",
                value(Begun {
                    import: "n1b2c3d4".into(),
                    uploads: vec![Begin {
                        id: "u1b2c3d4".into(),
                        photo: "p1b2c3d4".into(),
                        url: "/api/uploads/u1b2c3d4".into(),
                        finish: "/api/uploads/u1b2c3d4/finish".into(),
                        known: false,
                    }],
                    chunk: 8_388_608,
                }),
            ),
            (
                "upload-status",
                value(UploadStatus {
                    received: 100,
                    size: 200,
                    photo: Some("p1b2c3d4".into()),
                    error: Some("unreadable".into()),
                }),
            ),
            (
                "finished",
                value(Finished {
                    photo: FinishedPhoto {
                        id: "p1b2c3d4".into(),
                        href: "/api/photos/p1b2c3d4".into(),
                        page: Some("https://dither.test/a/s1b2c3d4/p1b2c3d4".into()),
                        file: Some("https://dither.test/a/s1b2c3d4/p1b2c3d4.jpg".into()),
                        thumb: Some("/photos/p1b2c3d4/thumb.webp?v=f1b2c3d4.1".into()),
                        width: 3000,
                        height: 2000,
                        bytes: 4096,
                        processing: true,
                        failure: Some("unreadable".into()),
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
                    change: 17,
                    changed: true,
                    progress: HashMap::from([("p1b2c3d4".to_string(), 250)]),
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
