//! The server's JSON, as dither's `web::api` speaks it. Every request carries
//! the session's bearer token and `X-Dither`, the marker dither needs on every
//! write. Answers are read leniently: a field this version does not know is
//! ignored, and one it expects but does not find takes its default, so the
//! app and the server release apart. Addresses come from the answers (an
//! album's `href`, `add`, `reorder`; `/api/me`'s `links`): the app formats
//! none but `/api/session`, `/api/me` and those that sign it in.

use std::collections::HashMap;
use std::io::Read;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::authorize::Attempt;
use crate::effects::{DOT_SIZES, Effect, Look, Tweaks};

/// A JSON request's whole life: dither answers these from its database.
const ANSWER: Duration = Duration::from_secs(30);
/// One chunk of an upload: 4 MiB at half a megabit a second takes a minute,
/// which is also how long the proxy in front of dither waits.
const CHUNK: Duration = Duration::from_secs(120);
/// The largest picture fetched to show: a display copy is at most 2048 px.
const FETCH_MAX: u64 = 64 << 20;

/// Where the session starts and who it is: the only addresses formatted here.
const AUTHORIZE: &str = "/authorize";
const SESSION: &str = "/api/session";
const SESSION_CODE: &str = "/api/session/code";
const ME: &str = "/api/me";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The token is missing, lapsed or ended: sign in again.
    #[error("signed out: sign in again")]
    SignedOut,
    #[error("it isn't there any more")]
    NotFound,
    /// A readonly account's write.
    #[error("this account can't change anything")]
    Forbidden,
    /// The server said no, and why, in its own words. `retry` when sending
    /// again may succeed (408, 429 and a 5xx other than 507, as the browser
    /// judges it).
    #[error("{message}")]
    Refused {
        status: u16,
        message: String,
        retry: bool,
    },
    #[error("can't reach the server: {0}")]
    Network(String),
    #[error("the server's answer couldn't be read: {0}")]
    Answer(String),
}

impl Error {
    /// Whether the same request may succeed if sent again.
    pub fn retry(&self) -> bool {
        match self {
            Error::Network(_) => true,
            Error::Refused { retry, .. } => *retry,
            _ => false,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Statuses worth sending again: the browser's `retryable`.
pub fn retryable(status: u16) -> bool {
    status == 408 || status == 429 || (status >= 500 && status != 507)
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Account {
    pub username: String,
    /// `admin`, `user` or `readonly`.
    pub role: String,
}

impl Account {
    pub fn writes(&self) -> bool {
        self.role != "readonly"
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(default)]
pub struct SignedIn {
    pub token: String,
    /// Unix seconds.
    pub expires: i64,
    pub account: Account,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Limits {
    pub picture_bytes: u64,
    pub pixels: u64,
    /// `None` when the server takes no videos.
    pub video_bytes: Option<u64>,
    pub video_seconds: Option<u64>,
    pub chunk: u64,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Links {
    pub broadcast: Option<String>,
    /// Where files are declared, into an album or none.
    pub uploads: String,
    pub albums: String,
    /// Where every photo of the library is, the newest first.
    pub photos: String,
    /// Where it is asked which files the library has.
    pub known: String,
    pub trash: String,
    pub changes: String,
    /// Where it is said whether the library is shown on maps.
    pub maps: String,
    pub session: String,
    pub renew: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Me {
    pub account: Account,
    pub version: String,
    /// What share links name.
    pub public_url: String,
    pub links: Links,
    pub limits: Limits,
}

impl Me {
    /// Whether the server that said this speaks the API this app does.
    pub fn current(&self) -> bool {
        !self.links.uploads.is_empty() && !self.links.photos.is_empty()
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Album {
    pub id: String,
    pub title: String,
    pub description: String,
    pub private: bool,
    pub accepts_hearts: bool,
    pub hearts: u64,
    pub cover: Option<String>,
    pub thumb: Option<String>,
    pub count: u64,
    pub bytes: u64,
    pub created_at: i64,
    pub updated_at: i64,
    pub href: String,
    /// Where photos of the library are listed in it.
    pub add: String,
    /// Where they are taken out of it, and stay in the library.
    pub remove: String,
    pub reorder: String,
    pub set_cover: String,
    /// The address people are given; `None` while it is private or has no
    /// link.
    pub share: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Usage {
    pub photos: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Albums {
    pub albums: Vec<Album>,
    pub usage: Usage,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct ShareLinks {
    pub page: String,
    pub file: String,
    pub markdown: String,
    pub bbcode: String,
    pub html: String,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    #[default]
    Ready,
    Processing,
    Failed,
    /// One this version does not know, shown as it would be while processing.
    #[serde(other)]
    Unknown,
}

/// What a newer server says and this app does not know, as its default.
fn or_default<'de, D: serde::Deserializer<'de>, T: DeserializeOwned + Default>(
    d: D,
) -> std::result::Result<T, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

impl Photo {
    /// How its shared pages draw it.
    pub fn look(&self) -> Look {
        Look {
            effect: self.effect,
            dot_size: self.dot_size.clamp(*DOT_SIZES.start(), *DOT_SIZES.end()),
            tweaks: self.tweaks,
        }
    }

    pub fn set_look(&mut self, look: Look) {
        Look {
            effect: self.effect,
            dot_size: self.dot_size,
            tweaks: self.tweaks,
        } = look;
    }
}

/// Where a photo was taken: in degrees, and metres above the sea.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Place {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: Option<f64>,
}

impl Place {
    /// As maps and their searches take it.
    pub fn reading(&self) -> String {
        format!("{:.5}, {:.5}", self.latitude, self.longitude)
    }

    /// The same place on maps with more to them, by name: the server's (`maps::elsewhere`).
    pub fn elsewhere(&self) -> [(&'static str, String); 3] {
        let Place {
            latitude,
            longitude,
            ..
        } = self;
        let at = format!("{latitude:.6},{longitude:.6}");
        [
            (
                "Apple Maps",
                format!("https://maps.apple.com/?ll={at}&q={at}"),
            ),
            (
                "Google Maps",
                format!("https://www.google.com/maps/search/?api=1&query={at}"),
            ),
            (
                "OpenStreetMap",
                format!(
                    "https://www.openstreetmap.org/?mlat={latitude:.6}&mlon={longitude:.6}#map=17/{latitude:.6}/{longitude:.6}"
                ),
            ),
        ]
    }
}

/// What a photo's files say of it: the camera's, and the sidecar's over them.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Details {
    /// `2023-11-14T22:14:10`, where it was taken.
    pub taken: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub focal_length: Option<f64>,
    pub aperture: Option<f64>,
    /// In seconds.
    pub exposure: Option<f64>,
    pub iso: Option<u32>,
    pub place: Option<Place>,
    pub rating: Option<i8>,
    pub label: Option<String>,
    pub keywords: Vec<String>,
    pub title: Option<String>,
    pub caption: Option<String>,
}

impl Details {
    /// What there is to say, each under its name, as dither's pages word it.
    pub fn facts(&self) -> Vec<(&'static str, String)> {
        let text = |t: &Option<String>| t.clone().unwrap_or_default();
        let settings = [
            self.focal_length.map(|mm| format!("{} mm", short(mm))),
            self.aperture.map(|f| format!("f/{}", short(f))),
            self.exposure.map(exposure),
            self.iso.map(|iso| format!("ISO {iso}")),
        ];
        let settings: Vec<String> = settings.into_iter().flatten().collect();
        [
            ("taken", self.when()),
            ("camera", self.camera()),
            ("lens", text(&self.lens)),
            ("settings", settings.join(" · ")),
            ("title", text(&self.title)),
            ("description", text(&self.caption)),
            (
                "rating",
                "★".repeat(self.stars().unwrap_or_default().into()),
            ),
            ("label", text(&self.label)),
            ("keywords", self.keywords.join(", ")),
        ]
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .collect()
    }

    /// An editor's rating in stars, when it gave any.
    pub fn stars(&self) -> Option<u8> {
        self.rating
            .and_then(|stars| u8::try_from(stars).ok())
            .filter(|stars| (1..=5).contains(stars))
    }

    fn when(&self) -> String {
        let to_the_minute = self.taken.as_deref().and_then(|t| t.get(..16));
        to_the_minute.unwrap_or_default().replace('T', " ")
    }

    /// Some cameras say who made them in the model too: `NIKON Z 6`, by `NIKON CORPORATION`.
    fn camera(&self) -> String {
        let make = self.make.as_deref().unwrap_or_default();
        let model = self.model.as_deref().unwrap_or_default();
        let maker = make.split_whitespace().next().unwrap_or_default();
        if model.to_lowercase().starts_with(&maker.to_lowercase()) {
            model.into()
        } else {
            format!("{make} {model}").trim().into()
        }
    }
}

/// `2.8`, and `35` rather than `35.0`.
fn short(n: f64) -> String {
    let text = format!("{n:.1}");
    text.strip_suffix(".0").map_or(text.clone(), str::to_string)
}

/// An exposure as cameras write it: `1/250 s`, or `2.5 s`.
fn exposure(seconds: f64) -> String {
    if seconds > 0.0 && seconds < 0.3 {
        format!("1/{:.0} s", 1.0 / seconds)
    } else {
        format!("{} s", short(seconds))
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Photo {
    pub id: String,
    /// `picture` or `video`.
    pub kind: String,
    pub ext: String,
    pub name: String,
    pub caption: String,
    #[serde(deserialize_with = "or_default")]
    pub effect: Effect,
    pub dot_size: u8,
    #[serde(deserialize_with = "or_default")]
    pub tweaks: Tweaks,
    pub set_effect: Option<String>,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub animated: bool,
    pub duration_ms: Option<u64>,
    pub audio: bool,
    pub as_recorded: bool,
    /// A video asked to be kept as recorded and converted instead, since the
    /// original could not be kept (MP4 cannot hold it, or it did not decode cleanly): [`Photo::converted_note`].
    pub converted_from_recorded: bool,
    /// When it was taken by its camera's clock, or came where its files do not say: what the library is in order of,
    /// in milliseconds.
    pub at: i64,
    pub added_at: i64,
    pub status: Status,
    /// A video being made: thousandths done.
    pub progress: Option<u16>,
    /// Why it could not be made, as a key the app words ([`failure`]).
    pub failure: Option<String>,
    pub href: String,
    /// Where a link to it alone is made.
    pub shares: String,
    /// This and the copies below are there once they are made.
    pub thumb: Option<String>,
    /// What to show it large by: a picture's display copy, or a video's
    /// playing copy, which is no picture.
    pub display: Option<String>,
    /// A video's still, as large as a display copy.
    pub poster: Option<String>,
    /// The whole picture or video without what its file says of where and
    /// with what it was made: what is handed to others.
    pub clean: Option<String>,
    /// How it is given to others; `None` where no link reaches it.
    pub links: Option<ShareLinks>,
    pub details: Details,
}

impl Photo {
    pub fn is_video(&self) -> bool {
        self.kind == "video"
    }

    /// The day it was taken, as `2026-05-01`.
    pub fn day(&self) -> String {
        date(self.at)
    }

    /// The picture to draw it large by: a picture's display copy, a video's
    /// poster, or its thumbnail where it has neither.
    pub fn still(&self) -> Option<&str> {
        let large = if self.is_video() {
            &self.poster
        } else {
            &self.display
        };
        large.as_deref().or(self.thumb.as_deref())
    }

    /// What its owner is told of a video they asked to keep as recorded and
    /// the server converted, as dither's pages tell it; `None` for any other.
    pub fn converted_note(&self) -> Option<&'static str> {
        (self.is_video() && self.converted_from_recorded)
            .then_some("converted: this video couldn't be kept as recorded")
    }
}

/// The date a time in milliseconds falls on, as the server works it out (`details::date`).
fn date(ms: i64) -> String {
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// A failure key as the app words it, as dither's pages word it.
pub fn failure(key: &str) -> &'static str {
    match key {
        "unreadable" => "it can't be read: it may be damaged",
        "too-long" => "it's longer than this server takes",
        "too-large" => "it's larger than this server takes",
        "unsupported" => "this server can't process videos",
        "unattended" => "the server had nothing running to process it; try again later",
        _ => "it couldn't be processed",
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Totals {
    pub views: u64,
    pub visitors: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Views {
    pub recent: Totals,
    pub all: Totals,
    pub shared: Vec<(String, u64)>,
    pub referrers: Vec<(String, u64)>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct AlbumDetail {
    pub album: Album,
    pub photos: Vec<Photo>,
    pub views: Views,
}

/// Photos of the library, the newest first.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Photos {
    pub photos: Vec<Photo>,
    /// Where the ones after these are; `None` once there are none.
    pub next: Option<String>,
}

impl AlbumDetail {
    /// The photos that came to the library since the album was made: sent
    /// into it, where the others were in the library already.
    pub fn brought(&self) -> impl Iterator<Item = &Photo> {
        self.photos
            .iter()
            .filter(|p| p.added_at >= self.album.created_at)
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct PhotoDetail {
    pub photo: Photo,
    pub files: Vec<PhotoFile>,
    /// The albums it is in, by id.
    pub albums: Vec<String>,
    pub views: Views,
    /// Where it was taken, when its files say and the library is shown on maps.
    pub map: Option<Map>,
}

/// A map to draw, with the place in the middle of it.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Map {
    pub width: u32,
    pub height: u32,
    /// The side of a piece, which has twice as many pixels.
    pub side: u32,
    pub pieces: Vec<MapPiece>,
    /// What is said wherever it is shown.
    pub credit: String,
}

/// A square of a map, and where it goes on it.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct MapPiece {
    pub href: String,
    pub left: i32,
    pub top: i32,
}

impl PhotoDetail {
    /// Its files as they are now: those that no other is a new version of.
    pub fn latest(&self) -> impl Iterator<Item = &PhotoFile> {
        let replaced = |f: &PhotoFile| {
            self.files
                .iter()
                .any(|g| g.replaces.as_ref() == Some(&f.id))
        };
        self.files.iter().filter(move |f| !replaced(f))
    }
}

/// A file of a photo, as it arrived.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct PhotoFile {
    pub id: String,
    /// `original`, `sidecar`, `edit` or `export`.
    pub role: String,
    pub name: String,
    pub bytes: u64,
    /// In hex.
    pub sha256: String,
    /// The file it is a new version of.
    pub replaces: Option<String>,
    /// Where it is downloaded, byte for byte.
    pub href: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(default)]
pub struct NewAlbum {
    pub id: String,
    /// Its address in the API, as `Album::href` is.
    #[serde(rename = "api")]
    pub href: String,
}

/// A link to one photo or an album, as making it answers.
#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(default)]
pub struct Share {
    pub url: String,
}

/// Ephemeral broadcast details are never written to the library cache.
#[derive(Deserialize)]
pub struct Studio {
    pub server: String,
    pub busy: bool,
    pub stream: Option<Broadcast>,
}

#[derive(Deserialize)]
pub struct Broadcast {
    pub id: String,
    pub key: String,
    pub watch: String,
}

pub enum StudioAction {
    Read,
    Create,
    End(String),
}

/// The fields of an album to change, each only when given.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct AlbumEdit {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub private: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepts_hearts: Option<bool>,
}

/// The photos a request was done to.
#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(default)]
struct Ids {
    ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(default)]
struct Known {
    known: HashMap<String, String>,
}

/// A file declared in a batch: what `begin` is told of it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Declared {
    pub name: String,
    pub size: u64,
    /// The MIME type, which holds a video to the video limit.
    #[serde(rename = "type")]
    pub mime: String,
    /// The photo it is a file of, by an id made here: a raw, its JPEG and
    /// their `.xmp` are declared one at a time and are one photo. `None`
    /// leaves a sidecar for the server to find the photo of, by its name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub photo: Option<String>,
    /// It is a new version of that photo, to be shown from then on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    /// In hex, for the server to say that it has it already.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// Where declared files go, and how.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Into {
    /// The album that is to list them; `None` for the library alone.
    pub album: Option<String>,
    /// The import they are more of, as the first [`Batch`] of it named it.
    pub import: Option<String>,
    /// Show a video as it was recorded rather than converted.
    pub as_recorded: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(default)]
pub struct Begun {
    pub id: String,
    /// The photo it will be a file of, which is another than was declared
    /// where the server has a file of these bytes.
    pub photo: String,
    /// The server has it already: there is nothing to send.
    pub known: bool,
    /// Where its chunks go, its state is read, and it is cancelled.
    pub url: String,
    pub finish: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(default)]
pub struct Batch {
    pub import: String,
    pub uploads: Vec<Begun>,
    pub chunk: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(default)]
pub struct UploadState {
    pub received: u64,
    pub size: u64,
    pub photo: Option<String>,
    pub error: Option<String>,
}

/// What finishing an upload came to.
#[derive(Debug)]
pub enum Finished {
    /// The id of the photo it is a file of, which may still be processing.
    Photo(String),
    /// The server has fewer bytes than the file: send from `received`.
    Incomplete { received: u64 },
}

/// How a chunk went.
#[derive(Debug)]
pub enum Sent {
    /// The server now holds this many bytes.
    Received(u64),
}

/// The answer to finishing an upload: the photo it is of (200), how much the
/// server holds of an upload that is not all there (409), or why not.
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(default)]
struct FinishAnswer {
    photo: Option<Made>,
    received: Option<u64>,
    error: Option<String>,
}

/// The photo an upload is of, as finishing names it; the rest is read with
/// its album.
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(default)]
struct Made {
    id: String,
}

/// A refusal's body, where the API wrote one.
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(default)]
struct Said {
    error: Option<String>,
}

/// A session with one dither server.
#[derive(Clone)]
pub struct Client {
    base: Url,
    token: Option<String>,
    http: reqwest::blocking::Client,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The token stays out of every log.
        f.debug_struct("Client")
            .field("base", &self.base.as_str())
            .field("signed_in", &self.token.is_some())
            .finish()
    }
}

/// `server` as the address requests are made against: a scheme, a host, and
/// nothing after. HTTPS unless it says otherwise, and plain HTTP only to this
/// machine, since the session's token would otherwise cross the network in
/// the clear.
pub fn server_url(server: &str) -> std::result::Result<Url, String> {
    let server = server.trim().trim_end_matches('/');
    if server.is_empty() {
        return Err("give the server's address".into());
    }
    let with_scheme = if server.contains("://") {
        server.to_string()
    } else {
        format!("https://{server}")
    };
    let url = Url::parse(&with_scheme).map_err(|e| format!("{server} isn't an address: {e}"))?;
    let local = matches!(
        url.host(),
        Some(url::Host::Domain("localhost"))
            | Some(url::Host::Ipv4(std::net::Ipv4Addr::LOCALHOST))
            | Some(url::Host::Ipv6(std::net::Ipv6Addr::LOCALHOST))
    );
    match url.scheme() {
        "https" => {}
        "http" if local => {}
        "http" => {
            return Err("use https: the session would cross the network in the clear".into());
        }
        other => return Err(format!("{other} isn't a web address")),
    }
    if url.host().is_none() {
        return Err(format!("{server} names no host"));
    }
    if url.path() != "/" || url.query().is_some() {
        return Err("give the server's address alone, with no path".into());
    }
    Ok(url)
}

impl Client {
    pub fn new(server: &str, token: Option<String>) -> std::result::Result<Self, String> {
        let base = server_url(server)?;
        let http = reqwest::blocking::Client::builder()
            .user_agent(concat!("dither-app/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(ANSWER)
            // A redirect would carry the token somewhere the person did not
            // name; dither's API never answers with one.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { base, token, http })
    }

    pub fn server(&self) -> &Url {
        &self.base
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// An address the server named, on the server: never another host,
    /// whatever a URL parser makes of it (it reads `/\host`, and tabs in
    /// an address, as another host's), since the token goes with it.
    fn url(&self, path: &str) -> Result<Url> {
        let elsewhere = || Error::Answer(format!("{path} is not an address on this server"));
        if !path.starts_with('/') || path.starts_with("//") {
            return Err(elsewhere());
        }
        let url = self
            .base
            .join(path)
            .map_err(|e| Error::Answer(format!("{path}: {e}")))?;
        if url.origin() != self.base.origin() {
            return Err(elsewhere());
        }
        Ok(url)
    }

    fn request(
        &self,
        method: reqwest::Method,
        path: &str,
    ) -> Result<reqwest::blocking::RequestBuilder> {
        let mut req = self
            .http
            .request(method, self.url(path)?)
            .header("x-dither", "1");
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        Ok(req)
    }

    fn send(req: reqwest::blocking::RequestBuilder) -> Result<reqwest::blocking::Response> {
        let res = req.send().map_err(|e| Error::Network(e.to_string()))?;
        let status = res.status().as_u16();
        match status {
            200..=299 => Ok(res),
            401 => Err(Error::SignedOut),
            403 => Err(Error::Forbidden),
            404 | 410 => Err(Error::NotFound),
            _ => Err(refusal(status, res)),
        }
    }

    fn json<T: DeserializeOwned>(req: reqwest::blocking::RequestBuilder) -> Result<T> {
        Self::send(req)?
            .json()
            .map_err(|e| Error::Answer(e.to_string()))
    }

    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        Self::json(self.request(reqwest::Method::GET, path)?)
    }

    fn write<B: Serialize, T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &B,
    ) -> Result<T> {
        Self::json(self.request(method, path)?.json(body))
    }

    fn act<B: Serialize>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<()> {
        let mut req = self.request(method, path)?;
        if let Some(body) = body {
            req = req.json(body);
        }
        Self::send(req).map(drop)
    }

    /// The page where `attempt` is approved in a browser, once the server is
    /// known to have it: a browser would show someone a page saying nothing
    /// is there.
    pub fn authorize(&self, attempt: &Attempt) -> Result<Url> {
        let mut page = self.url(AUTHORIZE)?;
        attempt.asks(&mut page);
        let res = self
            .http
            .get(page.clone())
            .send()
            .map_err(|e| Error::Network(e.to_string()))?;
        match res.status().as_u16() {
            // The page, or the way to sign in first.
            200..=399 => Ok(page),
            404 => Err(Error::Refused {
                status: 404,
                message:
                    "this server has no app sign-in: it isn't dïther, or it is older than the app"
                        .into(),
                retry: false,
            }),
            status => Err(refusal(status, res)),
        }
    }

    /// Sign in with the code `attempt` was answered with, and keep the
    /// session's token for every request after.
    pub fn redeem(&mut self, attempt: &Attempt, code: &str) -> Result<SignedIn> {
        self.token = None;
        let signed = self
            .write(
                reqwest::Method::POST,
                SESSION_CODE,
                &serde_json::json!({ "code": code, "verifier": attempt.verifier() }),
            )
            .map_err(|e| match e {
                // Not a lapsed session: the code was too old, or spent.
                Error::SignedOut => Error::Refused {
                    status: 401,
                    message: "that sign-in is over: start it again".into(),
                    retry: false,
                },
                e => e,
            })?;
        self.signed(signed)
    }

    /// Sign in with a password, and keep the session's token for every
    /// request after: for a program with no browser to open. An account with
    /// two-step sign-in needs a `code` too, from its authenticator app or a
    /// recovery code.
    pub fn sign_in(
        &mut self,
        username: &str,
        password: &str,
        code: Option<&str>,
    ) -> Result<SignedIn> {
        self.token = None;
        let mut asked = serde_json::json!({ "username": username, "password": password });
        // Left out when there is none: a server older than two-step sign-in
        // refuses a field it does not know.
        if let Some(code) = code {
            asked["code"] = code.into();
        }
        let signed = self
            .write(reqwest::Method::POST, SESSION, &asked)
            .map_err(|e| match e {
                // Not a lapsed session: the password or the code was wrong,
                // or a code is needed.
                Error::SignedOut => Error::Refused {
                    status: 401,
                    message: match code {
                        Some(_) => "wrong username, password or code".into(),
                        None => "wrong username or password, or the account needs a code too".into(),
                    },
                    retry: false,
                },
                // No session route at all: not dither, or one older than its
                // app API (0.19).
                Error::NotFound => Error::Refused {
                    status: 404,
                    message: "this server has no app sign-in: it isn't dïther, or needs dïther 0.19 or later".into(),
                    retry: false,
                },
                e => e,
            })?;
        self.signed(signed)
    }

    fn signed(&mut self, signed: SignedIn) -> Result<SignedIn> {
        if signed.token.is_empty() {
            return Err(Error::Answer("no token in the answer".into()));
        }
        self.token = Some(signed.token.clone());
        Ok(signed)
    }

    /// End the session on the server. The token is forgotten here whatever
    /// the server said: a sign-out that could not reach it still signs out.
    pub fn sign_out(&mut self) -> Result<()> {
        let ended = match self.token {
            Some(_) => self.act::<()>(reqwest::Method::DELETE, SESSION, None),
            None => Ok(()),
        };
        self.token = None;
        ended
    }

    pub fn me(&self) -> Result<Me> {
        let me: Me = self.get(ME)?;
        if !me.current() {
            return Err(Error::Refused {
                status: 404,
                message: "this server is older than the app, which needs dïther 0.30 or later"
                    .into(),
                retry: false,
            });
        }
        Ok(me)
    }

    /// Renew the session in its last week (`api::session::renew`), keeping
    /// the new token for every request after. `Some` with a new session to
    /// keep; `None` while the one held has longer to run. The old session is left running: end it, with a
    /// client of its own, once the new token is kept.
    pub fn renew(&mut self, me: &Me) -> Result<Option<SignedIn>> {
        if self.token.is_none() {
            return Ok(None);
        }
        let signed: SignedIn = self.write(
            reqwest::Method::POST,
            &me.links.renew,
            &serde_json::json!({}),
        )?;
        if signed.token.is_empty() || self.token.as_deref() == Some(signed.token.as_str()) {
            return Ok(None);
        }
        self.token = Some(signed.token.clone());
        Ok(Some(signed))
    }

    pub fn studio(&self, me: &Me, action: StudioAction) -> Result<Studio> {
        let path = me.links.broadcast.as_deref().ok_or(Error::NotFound)?;
        let change = match action {
            StudioAction::Read => None,
            StudioAction::Create => Some(serde_json::json!({})),
            StudioAction::End(id) => Some(serde_json::json!({"end":id})),
        };
        if let Some(body) = change {
            self.act(reqwest::Method::POST, path, Some(&body))?;
        }
        self.get(path)
    }

    pub fn albums(&self, me: &Me) -> Result<Albums> {
        self.get(&me.links.albums)
    }

    pub fn album(&self, href: &str) -> Result<AlbumDetail> {
        self.get(href)
    }

    pub fn photo(&self, href: &str) -> Result<PhotoDetail> {
        self.get(href)
    }

    /// The library's first photos, `least` of them or more where it has as many.
    pub fn photos(&self, me: &Me, least: usize) -> Result<Photos> {
        let mut read: Photos = self.get(&me.links.photos)?;
        while let Some(next) = read.next.take_if(|_| read.photos.len() < least) {
            let more = self.more_photos(&next)?;
            read.photos.extend(more.photos);
            read.next = more.next;
        }
        Ok(read)
    }

    /// The photos at `next`, where an earlier answer said there are more.
    pub fn more_photos(&self, next: &str) -> Result<Photos> {
        self.get(next)
    }

    pub fn create_album(&self, me: &Me, title: &str) -> Result<NewAlbum> {
        self.write(
            reqwest::Method::POST,
            &me.links.albums,
            &serde_json::json!({ "title": title }),
        )
    }

    pub fn edit_album(&self, album: &Album, edit: &AlbumEdit) -> Result<()> {
        self.act(reqwest::Method::PATCH, &album.href, Some(edit))
    }

    pub fn delete_album(&self, album: &Album) -> Result<()> {
        self.act::<()>(reqwest::Method::DELETE, &album.href, None)
    }

    /// `ids` first in that order, the album's others after as they were.
    pub fn reorder(&self, album: &Album, ids: &[String]) -> Result<()> {
        self.act(
            reqwest::Method::PUT,
            &album.reorder,
            Some(&serde_json::json!({ "ids": ids })),
        )
    }

    /// `photo`, one of the album's that is ready, as its cover.
    pub fn set_cover(&self, album: &Album, photo: &str) -> Result<()> {
        self.act(
            reqwest::Method::PUT,
            &album.set_cover,
            Some(&serde_json::json!({ "photo": photo })),
        )
    }

    /// The photos that files the library has are of, by the SHA-256 of each
    /// in hex.
    pub fn known(&self, me: &Me, sha256: &[String]) -> Result<HashMap<String, String>> {
        let known: Known = self.write(
            reqwest::Method::POST,
            &me.links.known,
            &serde_json::json!({ "sha256": sha256 }),
        )?;
        Ok(known.known)
    }

    /// Show the library's photos on maps, or no longer.
    pub fn set_maps(&self, me: &Me, on: bool) -> Result<()> {
        self.act(
            reqwest::Method::PUT,
            &me.links.maps,
            Some(&serde_json::json!({ "on": on })),
        )
    }

    pub fn set_effect(&self, url: &str, look: Look) -> Result<()> {
        self.act(reqwest::Method::POST, url, Some(&look))
    }

    pub fn set_caption(&self, photo: &Photo, caption: &str) -> Result<()> {
        self.act(
            reqwest::Method::PATCH,
            &photo.href,
            Some(&serde_json::json!({ "caption": caption })),
        )
    }

    /// Lists `ids` at the end of `album`, and takes them out of `from`.
    pub fn move_photos(&self, album: &Album, ids: &[String], from: Option<&str>) -> Result<()> {
        self.act(
            reqwest::Method::POST,
            &album.add,
            Some(&serde_json::json!({ "ids": ids, "from": from })),
        )
    }

    /// Takes `ids` out of `album`. They stay in the library.
    pub fn take_out(&self, album: &Album, ids: &[String]) -> Result<()> {
        self.act(
            reqwest::Method::POST,
            &album.remove,
            Some(&serde_json::json!({ "ids": ids })),
        )
    }

    /// Puts `ids` in the trash: the ids that went.
    pub fn trash(&self, me: &Me, ids: &[String]) -> Result<Vec<String>> {
        let gone: Ids = self.write(
            reqwest::Method::POST,
            &me.links.trash,
            &serde_json::json!({ "ids": ids }),
        )?;
        Ok(gone.ids)
    }

    /// A link to `photo` alone, which answers whether or not an album of it
    /// is private.
    pub fn share(&self, photo: &Photo) -> Result<Share> {
        self.write(reqwest::Method::POST, &photo.shares, &serde_json::json!({}))
    }

    /// A file the server named (a thumbnail, a display copy), whole: what
    /// the app shows. Capped, since the bytes are held in memory to decode.
    pub fn fetch(&self, path: &str) -> Result<Vec<u8>> {
        let res = Self::send(self.request(reqwest::Method::GET, path)?)?;
        if res.content_length().is_some_and(|n| n > FETCH_MAX) {
            return Err(Error::Answer(format!("{path} is too large to show")));
        }
        let mut bytes = Vec::new();
        res.take(FETCH_MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| Error::Network(e.to_string()))?;
        if bytes.len() as u64 > FETCH_MAX {
            return Err(Error::Answer(format!("{path} is too large to show")));
        }
        Ok(bytes)
    }

    /// A file the server named (a display copy, to hand to another app),
    /// written to `to` as it arrives, `progress` told the bytes so far and
    /// the whole when the server says. At most `most` bytes, within `time`
    /// for the whole request; set `stop` and it ends at the next piece.
    /// Whatever ended it early, nothing is left at `to`.
    pub fn download(
        &self,
        path: &str,
        to: &std::path::Path,
        most: u64,
        time: Duration,
        stop: &crate::Stop,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<()> {
        let written = (|| {
            let mut res = Self::send(self.request(reqwest::Method::GET, path)?.timeout(time))?;
            let whole = res.content_length();
            if whole.is_some_and(|n| n > most) {
                return Err(Error::Answer(format!("{path} is too large to hand over")));
            }
            let mut file = std::fs::File::create(to).map_err(|e| Error::Answer(e.to_string()))?;
            let mut piece = vec![0u8; 64 << 10];
            let mut got = 0u64;
            loop {
                if stop.stopped() {
                    return Err(Error::Answer("stopped".into()));
                }
                let n = res
                    .read(&mut piece)
                    .map_err(|e| Error::Network(e.to_string()))?;
                if n == 0 {
                    break;
                }
                got += n as u64;
                if got > most {
                    return Err(Error::Answer(format!("{path} is too large to hand over")));
                }
                std::io::Write::write_all(&mut file, &piece[..n])
                    .map_err(|e| Error::Answer(e.to_string()))?;
                progress(got, whole);
            }
            file.sync_all().map_err(|e| Error::Answer(e.to_string()))
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(to);
        }
        written
    }

    // Uploads: the browser's uploader's requests.

    pub fn begin(&self, me: &Me, into: &Into, files: &[Declared]) -> Result<Batch> {
        #[derive(Serialize)]
        struct Declares<'a> {
            source: &'static str,
            #[serde(flatten)]
            into: &'a Into,
            files: &'a [Declared],
        }
        self.write(
            reqwest::Method::POST,
            &me.links.uploads,
            &Declares {
                source: "app",
                into,
                files,
            },
        )
    }

    /// Bytes `start..start + bytes.len()` of an upload of `size`. A 409
    /// says where the server got to, which is where to go on from.
    pub fn chunk(&self, url: &str, start: u64, bytes: Vec<u8>, size: u64) -> Result<Sent> {
        let end = start + bytes.len() as u64 - 1;
        let res = self
            .request(reqwest::Method::PUT, url)?
            .timeout(CHUNK)
            .header("content-range", format!("bytes {start}-{end}/{size}"))
            .header("content-type", "application/octet-stream")
            .body(bytes)
            .send()
            .map_err(|e| Error::Network(e.to_string()))?;
        let status = res.status().as_u16();
        match status {
            200 | 409 => {
                let state: UploadState = res.json().map_err(|e| Error::Answer(e.to_string()))?;
                Ok(Sent::Received(state.received))
            }
            401 => Err(Error::SignedOut),
            404 => Err(Error::NotFound),
            _ => Err(refusal(status, res)),
        }
    }

    pub fn upload_state(&self, url: &str) -> Result<UploadState> {
        self.get(url)
    }

    pub fn finish(&self, finish: &str) -> Result<Finished> {
        // Finishing waits on the server's checks of the file; a large
        // picture's take a while.
        let res = self
            .request(reqwest::Method::POST, finish)?
            .timeout(CHUNK)
            .send()
            .map_err(|e| Error::Network(e.to_string()))?;
        let status = res.status().as_u16();
        match status {
            401 => return Err(Error::SignedOut),
            // Only these carry the API's answer; anything else may be a
            // proxy's page, and a 502 is worth sending again.
            200 | 409 => {}
            _ => return Err(refusal(status, res)),
        }
        let answer: FinishAnswer = res.json().map_err(|e| Error::Answer(e.to_string()))?;
        match (status, answer) {
            (
                200,
                FinishAnswer {
                    photo: Some(made), ..
                },
            ) => Ok(Finished::Photo(made.id)),
            (
                409,
                FinishAnswer {
                    received: Some(received),
                    ..
                },
            ) => Ok(Finished::Incomplete { received }),
            (status, answer) => Err(Error::Refused {
                status,
                message: answer
                    .error
                    .unwrap_or_else(|| format!("processing failed ({status})")),
                retry: retryable(status),
            }),
        }
    }

    pub fn cancel(&self, url: &str) -> Result<()> {
        self.act::<()>(reqwest::Method::DELETE, url, None)
    }

    /// The change feed's response, read as it arrives by [`crate::changes`].
    pub(crate) fn open_changes(
        &self,
        me: &Me,
        seen: Option<i64>,
    ) -> Result<reqwest::blocking::Response> {
        let mut url = self.url(&me.links.changes)?;
        if let Some(seen) = seen {
            url.query_pairs_mut().append_pair("seen", &seen.to_string());
        }
        let path = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_string(),
        };
        Self::send(
            self.request(reqwest::Method::GET, &path)?
                // No timeout of its own: a request's would end the whole
                // feed. The client's, which applies to each read, is
                // twice the 15 seconds between dither's heartbeats.
                .header("accept", "text/event-stream"),
        )
    }
}

/// A refusal, in the server's words where it gave some.
fn refusal(status: u16, res: reqwest::blocking::Response) -> Error {
    let message = res
        .json::<Said>()
        .ok()
        .and_then(|s| s.error)
        .unwrap_or_else(|| format!("the server answered {status}"));
    Error::Refused {
        status,
        message,
        retry: retryable(status),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The server's answers as `app/client/answers/` holds them, written by
    /// the server's own test from its answer types (`web::api::answers`).
    /// Each is read into the type that reads it here and written back: every
    /// field the app reads must be in the answer, with the value it holds
    /// there. The app's types default a missing field, so without this a
    /// field renamed on one side would read as empty.
    /// `absent` names the fields this answer rightly leaves out, which the
    /// app reads as `None`.
    fn agrees<T: DeserializeOwned + Serialize>(name: &str, absent: &[&str]) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("answers")
            .join(format!("{name}.json"));
        let text = std::fs::read_to_string(&path).unwrap();
        let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
        let read: T = serde_json::from_value(answer.clone()).unwrap();
        let read = serde_json::to_value(read).unwrap();
        if let Err(at) = within(&read, &answer, String::new(), absent) {
            panic!("{name}.json: the app reads {at}, which the server does not answer");
        }
    }

    /// Whether everything in `read` is in `answer`, with the same value;
    /// otherwise the path where it is not.
    fn within(
        read: &serde_json::Value,
        answer: &serde_json::Value,
        at: String,
        absent: &[&str],
    ) -> std::result::Result<(), String> {
        use serde_json::Value;
        match (read, answer) {
            (Value::Object(read), Value::Object(answer)) => read.iter().try_for_each(|(k, v)| {
                let at = format!("{at}.{k}");
                match answer.get(k) {
                    Some(a) => within(v, a, at, absent),
                    None if v.is_null() && absent.contains(&at.as_str()) => Ok(()),
                    None => Err(at),
                }
            }),
            (Value::Array(read), Value::Array(answer)) if read.len() == answer.len() => read
                .iter()
                .zip(answer)
                .enumerate()
                .try_for_each(|(n, (v, a))| within(v, a, format!("{at}[{n}]"), absent)),
            (read, answer) if read == answer => Ok(()),
            (read, answer) => Err(format!("{at} as {read}, not {answer}")),
        }
    }

    #[test]
    fn the_app_reads_every_answer_as_the_server_writes_it() {
        agrees::<Said>("error", &[]);
        agrees::<SignedIn>("signed-in", &[]);
        agrees::<Me>("me", &[]);
        agrees::<Albums>("albums", &[]);
        agrees::<AlbumDetail>("album", &[]);
        agrees::<PhotoDetail>("photo", &[]);
        agrees::<Photos>("photos", &[]);
        agrees::<NewAlbum>("made-album", &[]);
        agrees::<Share>("share", &[]);
        agrees::<Ids>("ids", &[]);
        agrees::<Known>("known", &[]);
        agrees::<Batch>("begun", &[]);
        agrees::<UploadState>("upload-status", &[]);
        agrees::<FinishAnswer>("finished", &[".received", ".error"]);
        agrees::<FinishAnswer>("incomplete", &[".photo"]);
        agrees::<crate::changes::Change>("change", &[]);
    }

    #[test]
    fn details_read_as_dithers_pages_write_them() {
        let details = Details {
            taken: Some("2026-05-01T12:34:56".into()),
            make: Some("NIKON CORPORATION".into()),
            model: Some("NIKON Z 6".into()),
            focal_length: Some(35.0),
            aperture: Some(2.8),
            exposure: Some(0.004),
            iso: Some(400),
            rating: Some(-1),
            ..Details::default()
        };
        assert_eq!(
            details.facts(),
            [
                ("taken", "2026-05-01 12:34".to_string()),
                ("camera", "NIKON Z 6".to_string()),
                ("settings", "35 mm · f/2.8 · 1/250 s · ISO 400".to_string()),
            ]
        );
        assert_eq!(details.stars(), None);
        assert_eq!(Details::default().facts(), []);
    }

    #[test]
    fn a_photo_is_of_the_day_its_camera_said() {
        let day = |at| {
            Photo {
                at,
                ..Photo::default()
            }
            .day()
        };
        assert_eq!(day(0), "1970-01-01");
        assert_eq!(day(-1), "1969-12-31");
        assert_eq!(day(1_700_000_050_000), "2023-11-14");
        assert_eq!(day(951_782_400_000), "2000-02-29");
        assert_eq!(day(1_777_679_999_999), "2026-05-01");
        assert_eq!(day(1_777_680_000_000), "2026-05-02");
    }

    #[test]
    fn a_server_is_an_https_address_unless_it_is_this_machine() {
        assert_eq!(
            server_url("pics.example").unwrap().as_str(),
            "https://pics.example/"
        );
        assert_eq!(
            server_url(" https://pics.example/ ").unwrap().as_str(),
            "https://pics.example/"
        );
        assert!(server_url("http://localhost:8080").is_ok());
        assert!(server_url("http://127.0.0.1:8080").is_ok());
        assert!(server_url("http://pics.example").is_err());
        assert!(server_url("ftp://pics.example").is_err());
        assert!(server_url("https://pics.example/albums").is_err());
        assert!(server_url("").is_err());
    }

    #[test]
    fn an_address_the_server_names_stays_on_the_server() {
        let c = Client::new("https://pics.example", None).unwrap();
        assert_eq!(
            c.url("/api/albums").unwrap().as_str(),
            "https://pics.example/api/albums"
        );
        assert!(c.url("//elsewhere.example/x").is_err());
        assert!(c.url("https://elsewhere.example/x").is_err());
        // What a URL parser reads as another host, the token with it.
        assert!(c.url("/\\elsewhere.example/x").is_err());
        assert!(c.url("/\t/elsewhere.example/x").is_err());
        assert!(c.url("/\n/elsewhere.example/x").is_err());
    }

    #[test]
    fn the_browsers_statuses_are_the_ones_sent_again() {
        for s in [408, 429, 500, 502, 503] {
            assert!(retryable(s), "{s}");
        }
        for s in [400, 401, 404, 409, 413, 415, 422, 507] {
            assert!(!retryable(s), "{s}");
        }
    }

    /// A server answering every request with `status` and nothing else, on
    /// loopback, for as many requests as `n`.
    fn answering(status: u16, n: usize) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(n) {
                let mut stream = stream.unwrap();
                let mut buf = [0; 4096];
                let _ = stream.read(&mut buf);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn signing_in_where_there_is_no_app_api_says_so() {
        let mut c = Client::new(&answering(404, 1), None).unwrap();
        let e = c.sign_in("someone", "secret", None).unwrap_err();
        assert!(e.to_string().contains("dïther 0.19"), "{e}");
        assert!(!e.retry());
    }

    #[test]
    fn a_browser_is_opened_only_where_the_server_has_the_page() {
        let attempt = Attempt::new(crate::authorize::APP);
        let page = |status| {
            let c = Client::new(&answering(status, 1), None).unwrap();
            c.authorize(&attempt)
        };
        // Signed out in the browser, the page sends someone to sign in.
        assert_eq!(page(303).unwrap().path(), "/authorize");
        let e = page(404).unwrap_err();
        assert!(e.to_string().contains("no app sign-in"), "{e}");
        assert!(page(502).unwrap_err().retry());
    }

    #[test]
    fn a_spent_code_says_to_start_again() {
        let attempt = Attempt::new(crate::authorize::APP);
        let mut c = Client::new(&answering(401, 1), None).unwrap();
        let e = c.redeem(&attempt, "code").unwrap_err();
        assert!(e.to_string().contains("start it again"), "{e}");
        assert!(c.token().is_none());
    }

    #[test]
    fn answers_from_a_newer_server_still_read() {
        let photo: Photo = serde_json::from_value(serde_json::json!({
            "id": "abc", "status": "sideways", "something_new": [1, 2]
        }))
        .unwrap();
        assert_eq!(photo.status, Status::Unknown);
        assert_eq!(photo.id, "abc");
    }

    #[test]
    fn an_album_tells_what_was_sent_into_it_from_what_was_there() {
        let detail: AlbumDetail = serde_json::from_value(serde_json::json!({
            "album": { "created_at": 1000 },
            "photos": [
                { "id": "before", "added_at": 999 },
                { "id": "sent", "added_at": 1000 },
            ],
        }))
        .unwrap();
        let brought: Vec<&str> = detail.brought().map(|p| p.id.as_str()).collect();
        assert_eq!(brought, ["sent"]);
    }

    #[test]
    fn a_video_converted_though_asked_as_recorded_says_so() {
        let read = |v: serde_json::Value| serde_json::from_value::<Photo>(v).unwrap();
        let converted = read(serde_json::json!({
            "kind": "video", "as_recorded": true, "converted_from_recorded": true
        }));
        assert!(converted.converted_note().is_some());
        // One kept as asked has nothing to tell.
        let kept = read(serde_json::json!({ "kind": "video", "as_recorded": true }));
        assert!(kept.converted_note().is_none());
    }

    /// A server answering one request with `body`, on loopback.
    fn serving(body: &'static [u8]) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Some(Ok(mut stream)) = listener.incoming().next() {
                let mut buf = [0; 4096];
                let _ = stream.read(&mut buf);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn a_download_is_written_whole_and_told_as_it_comes() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("a.mp4");
        let c = Client::new(&serving(b"moving pictures"), None).unwrap();
        let mut heard = Vec::new();
        c.download(
            "/d/a.mp4",
            &to,
            1 << 20,
            Duration::from_secs(10),
            &crate::Stop::new(),
            |got, whole| heard.push((got, whole)),
        )
        .unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"moving pictures");
        assert_eq!(heard.last(), Some(&(15, Some(15))));
    }

    #[test]
    fn a_download_too_large_or_stopped_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("a.mp4");
        let c = Client::new(&serving(b"moving pictures"), None).unwrap();
        let none = |_, _| {};
        assert!(
            c.download(
                "/d/a.mp4",
                &to,
                4,
                Duration::from_secs(10),
                &crate::Stop::new(),
                none
            )
            .is_err()
        );
        assert!(!to.exists());
        let stop = crate::Stop::new();
        stop.stop();
        let c = Client::new(&serving(b"moving pictures"), None).unwrap();
        assert!(
            c.download(
                "/d/a.mp4",
                &to,
                1 << 20,
                Duration::from_secs(10),
                &stop,
                none
            )
            .is_err()
        );
        assert!(!to.exists());
        // Never another host's, whatever it is named.
        assert!(
            c.download(
                "//elsewhere.example/a.mp4",
                &to,
                1 << 20,
                Duration::from_secs(10),
                &crate::Stop::new(),
                none
            )
            .is_err()
        );
    }

    #[test]
    fn the_debug_form_never_shows_the_token() {
        let c = Client::new("https://pics.example", Some("secret-token".into())).unwrap();
        assert!(!format!("{c:?}").contains("secret-token"));
    }
}
