//! The files: a photo's copies and its files as they arrived, for its library
//! behind sign-in ([`library_copy`], [`library_file`]) and for anyone with a
//! share. Each is served with its type, `nosniff` and a sandboxing policy, so
//! no browser treats one as a document, and a share's with permission to be
//! embedded anywhere, which is the point of an image host. An address that
//! names the version of a copy never changes what it gives, so it is kept for
//! a year. Every file is served with byte ranges, which seeking a video needs
//! and Safari requires before it plays one at all.

use askama::Template;
use axum::Extension;
use axum::body::Body as HttpBody;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;

use super::AppState;
use super::layout::WASH_LEVEL;
use super::paths::Copies;
use super::public::pages::{Missing, Needs, page};
use crate::auth::session::Session;
use crate::db::{File, Photo, Share, Target};
use crate::metrics::{self, Served};
use crate::store::{self, Variant};

/// Image files: nothing at all, in a sandbox, should a browser ever render
/// one as a document. This and the video file's policy are written out rather
/// than built as a `Csp`, which starts from a page's policy and has no
/// directive without sources, as `sandbox` is.
const CSP_FILE: &str = "default-src 'none'; sandbox";
/// A video file. A browser opening one on its own plays it in a document of
/// its making, which this governs: it loads the video from here and styles
/// itself inline. Not sandboxed, since a sandboxed document has no origin of
/// its own for `'self'` to match, and Safari's then never loads the video; a
/// file served as video with `nosniff` is never read as a page regardless.
const CSP_VIDEO_FILE: &str = "default-src 'none'; media-src 'self'; style-src 'unsafe-inline'";
/// A range from the start ending before this byte is a probe of the file
/// rather than a look at it.
const PROBE_MAX: u64 = 16;

/// `response`, marked as serving `share`, or `photo` of it, for the counting
/// layer, and as a view or not.
pub(super) fn counted(
    mut response: Response,
    share: &Share,
    photo: Option<&str>,
    kind: Served,
    view: bool,
) -> Response {
    let photo = photo.filter(|_| share.album().is_some());
    response.extensions_mut().insert(crate::views::Counted {
        on: crate::views::On {
            share: share.id.clone(),
            photo: photo.unwrap_or_default().to_string(),
        },
        account: share.account,
        kind,
        view,
    });
    response
}

/// A 404 that nothing keeps. What is missing to one person can be there for
/// another (whoever is in its library) or a moment later (a private album made
/// public again), and a shared cache keys neither.
pub async fn not_found() -> Response {
    let html = Missing.render().unwrap_or_default();
    let mut response = page(html, Needs::default());
    *response.status_mut() = StatusCode::NOT_FOUND;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The app dither publishes, as Apple names it: its team and bundle.
pub const APPLE_APP: &str = "2256Q92VF2.cc.blit.dither";

/// Apple's association file: the app may fill in and save this site's
/// passwords (`webcredentials`), so the system's AutoFill and a password
/// manager offer the site's login in the app's sign-in. The app names the
/// domain in its entitlements; the two together are the association.
pub async fn apple_app_site_association() -> Response {
    let body = serde_json::json!({ "webcredentials": { "apps": [APPLE_APP] } });
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        body.to_string(),
    )
        .into_response()
}

pub async fn robots() -> Response {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "User-agent: *\nAllow: /\n",
    )
        .into_response()
}

/// Which version of a copy an address names, as [`Copies`] writes it.
#[derive(serde::Deserialize)]
pub struct Named {
    v: Option<String>,
}

/// `<id>.<ext>`, the id checked.
fn split(file: &str) -> Option<(&str, &str)> {
    file.split_once('.').filter(|(id, _)| crate::id::valid(id))
}

/// Photo `photo` as share `share` gives it, once there is something to show
/// of it.
async fn given(state: &AppState, share: &str, photo: &str) -> Option<(Share, Photo)> {
    if !crate::id::valid(share) || !crate::id::valid(photo) {
        return None;
    }
    let given = state.db.shared_photo(share, photo).await;
    given.ok().flatten().filter(|(_, photo)| photo.ready())
}

/// `file` of `share`, `<photo>.<ext>`, as the copy of `variant`.
async fn shared(
    state: &AppState,
    headers: &HeaderMap,
    named: &Named,
    (share, file): (String, String),
    variant: Variant,
) -> Response {
    let Some((id, ext)) = split(&file) else {
        return not_found().await;
    };
    let Some((share, photo)) = given(state, &share, id).await else {
        return not_found().await;
    };
    copy(
        state,
        headers,
        named,
        Copies::Share(&share),
        &photo,
        variant,
        ext,
    )
    .await
}

pub async fn thumb(
    State(state): State<AppState>,
    Path(at): Path<(String, String)>,
    Query(named): Query<Named>,
    headers: HeaderMap,
) -> Response {
    shared(&state, &headers, &named, at, Variant::Thumb).await
}

pub async fn display(
    State(state): State<AppState>,
    Path(at): Path<(String, String)>,
    Query(named): Query<Named>,
    headers: HeaderMap,
) -> Response {
    shared(&state, &headers, &named, at, Variant::Display).await
}

pub async fn preview(
    State(state): State<AppState>,
    Path(at): Path<(String, String)>,
    Query(named): Query<Named>,
    headers: HeaderMap,
) -> Response {
    shared(&state, &headers, &named, at, Variant::Preview).await
}

/// `/a/<share>/<photo>.<ext>`: a photo at its own size.
pub async fn in_album(
    State(state): State<AppState>,
    Path((share, slug)): Path<(String, String)>,
    Query(named): Query<Named>,
    headers: HeaderMap,
) -> Response {
    if slug.contains('.') {
        return shared(&state, &headers, &named, (share, slug), Variant::Clean).await;
    }
    super::public::pages::in_album(&state, &share, &slug).await
}

/// `/<share>`: the page of a photo shared by itself. `/<share>.<ext>`, the
/// photo itself, is a file.
pub async fn alone(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(named): Query<Named>,
    headers: HeaderMap,
) -> Response {
    let (id, ext) = match slug.split_once('.') {
        Some((id, ext)) => (id, Some(ext)),
        None => (slug.as_str(), None),
    };
    if !crate::id::valid(id) {
        return not_found().await;
    }
    let Ok(Some(Share {
        target: Target::Photo(photo),
        ..
    })) = state.db.share(id).await
    else {
        return not_found().await;
    };
    let Some((share, photo)) = given(&state, id, &photo).await else {
        return not_found().await;
    };
    match ext {
        Some(ext) => {
            let to = Copies::Share(&share);
            copy(&state, &headers, &named, to, &photo, Variant::Clean, ext).await
        }
        None => super::public::pages::alone(&state, share, photo).await,
    }
}

/// The colours of a photo's wash, drawn for the page's: a few kilobytes, made
/// from what its row holds, and counted as nothing, being part of a page.
pub async fn wash(
    State(state): State<AppState>,
    Path((share, file)): Path<(String, String)>,
) -> Response {
    let Some((id, "png")) = split(&file) else {
        return not_found().await;
    };
    match given(&state, &share, id).await {
        Some((share, photo)) => washed(Copies::Share(&share), &photo).await,
        None => not_found().await,
    }
}

async fn washed(to: Copies<'_>, photo: &Photo) -> Response {
    let Some(field) = &photo.wash else {
        return not_found().await;
    };
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, kept(to, true)),
            (header::CONTENT_SECURITY_POLICY, CSP_FILE),
        ],
        field.png(WASH_LEVEL),
    )
        .into_response()
}

/// `/o/<share>/<file>.<ext>`: a file as it arrived, from a share that gives
/// those.
pub async fn shared_file(
    State(state): State<AppState>,
    Path((share, file)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some((id, _)) = split(&file).filter(|_| crate::id::valid(&share)) else {
        return not_found().await;
    };
    let Ok(Some((share, file))) = state.db.shared_file(&share, id).await else {
        return not_found().await;
    };
    as_it_came(&state, &headers, Copies::Share(&share), &file).await
}

/// A photo's copy, for its library: `/photos/<id>/<copy>.<ext>`.
pub async fn library_copy(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path((id, name)): Path<(String, String)>,
    Query(named): Query<Named>,
    headers: HeaderMap,
) -> Response {
    let Some((name, ext)) = name.split_once('.') else {
        return not_found().await;
    };
    let photo = state.db.photo(session.user_id, &id).await;
    let Some(photo) = photo.ok().flatten().filter(Photo::ready) else {
        return not_found().await;
    };
    let to = Copies::Library;
    match (name, Variant::named(name)) {
        (_, Some(variant)) => copy(&state, &headers, &named, to, &photo, variant, ext).await,
        ("wash", _) => washed(to, &photo).await,
        _ => not_found().await,
    }
}

/// A file as it arrived, for its library to download.
pub async fn library_file(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    match state.db.file(session.user_id, &id).await {
        Ok(Some(file)) => as_it_came(&state, &headers, Copies::Library, &file).await,
        Ok(None) => not_found().await,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// A piece of a map, where the library is shown on them.
pub async fn map_piece(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path((x, y)): Path<(u32, String)>,
) -> Response {
    let y = y.strip_suffix(".png").and_then(|y| y.parse().ok());
    let on = state.db.maps(session.user_id, &session.library).await;
    let (Some(y), Ok(true)) = (y, on) else {
        return not_found().await;
    };
    match state.maps.piece(x, y).await {
        Some(png) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, "private, max-age=604800"),
                (header::CONTENT_SECURITY_POLICY, CSP_FILE),
            ],
            png,
        )
            .into_response(),
        None => StatusCode::BAD_GATEWAY.into_response(),
    }
}

/// How long what is given is kept, at an address that names what it is or at
/// one that may come to give another. A shared cache (a CDN in front) keeps a
/// share's ten minutes, so ending the share, or making its album private, stops
/// it being served within that. A browser keeps it for good: whoever has it has
/// seen it.
fn kept(to: Copies<'_>, named: bool) -> &'static str {
    match (to, named) {
        (Copies::Library, true) => "private, max-age=31536000, immutable",
        (Copies::Library, false) => "private, no-cache",
        (Copies::Share(_), true) => "public, max-age=31536000, s-maxage=600, immutable",
        (Copies::Share(_), false) => "public, max-age=600",
    }
}

/// A file to send, and what is said of it.
struct Sent {
    key: object_store::path::Path,
    etag: String,
    /// In milliseconds since the epoch.
    modified: i64,
    mime: &'static str,
    disposition: String,
    cache: &'static str,
    served: Served,
    /// The photo it is counted as.
    photo: String,
    /// What someone looks at on its own rather than part of a page.
    viewable: bool,
}

async fn copy(
    state: &AppState,
    headers: &HeaderMap,
    named: &Named,
    to: Copies<'_>,
    photo: &Photo,
    variant: Variant,
    ext: &str,
) -> Response {
    let (mime, wanted, served, tag) = match variant {
        Variant::Clean => {
            // `/abc.png` for a JPEG is a typo away from right: send it there.
            if !photo.kind.matches_ext(ext) {
                let to = to.clean(photo);
                return (StatusCode::MOVED_PERMANENTLY, [(header::LOCATION, to)]).into_response();
            }
            (photo.kind.mime(), ext, Served::Original, 'c')
        }
        Variant::Thumb => ("image/webp", "webp", Served::Thumb, 't'),
        Variant::Display => ("image/webp", "webp", Served::Display, 'd'),
        Variant::Preview => ("image/jpeg", "jpg", Served::Preview, 'p'),
    };
    if ext != wanted || (variant == Variant::Display && !photo.display) {
        return not_found().await;
    }
    let current = named.v.as_deref() == Some(photo.version().as_str());
    let sent = Sent {
        key: photo.key(variant),
        etag: photo.etag(tag),
        modified: photo.added_at,
        mime,
        disposition: format!("inline; filename=\"{}.{ext}\"", photo.id),
        cache: kept(to, current),
        served,
        photo: photo.id.clone(),
        // Thumbnails and previews are only ever parts of pages and previews.
        viewable: matches!(served, Served::Original | Served::Display),
    };
    send(state, headers, to, sent).await
}

/// `file` with every byte it arrived with.
async fn as_it_came(
    state: &AppState,
    headers: &HeaderMap,
    to: Copies<'_>,
    file: &File,
) -> Response {
    let sent = Sent {
        key: store::file(&file.id),
        etag: file.etag(),
        modified: file.added_at,
        mime: file.format.mime(),
        disposition: disposition(
            matches!(to, Copies::Share(_)) && file.format.shows(),
            &file.name,
        ),
        cache: kept(to, true),
        served: Served::Original,
        photo: file.photo.clone(),
        viewable: true,
    };
    send(state, headers, to, sent).await
}

/// How a file named `name` is offered: shown where it is, or saved under that
/// name.
fn disposition(shown: bool, name: &str) -> String {
    let plain: String = name
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '-' | '_' | ' ' => c,
            _ => '_',
        })
        .collect();
    let mut full = String::new();
    for b in name.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' => full.push(b.into()),
            _ => full.push_str(&format!("%{b:02X}")),
        }
    }
    let how = if shown { "inline" } else { "attachment" };
    format!("{how}; filename=\"{plain}\"; filename*=UTF-8''{full}")
}

async fn send(state: &AppState, headers: &HeaderMap, to: Copies<'_>, sent: Sent) -> Response {
    let Sent {
        key,
        etag,
        served,
        viewable,
        ..
    } = sent;
    let mark = |response: Response, view: bool| match to {
        Copies::Library => response,
        Copies::Share(share) => counted(response, share, Some(&sent.photo), served, view),
    };
    let modified = httpdate::fmt_http_date(
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(sent.modified as u64),
    );
    let mut h = HeaderMap::new();
    h.insert(header::ETAG, HeaderValue::from_str(&etag).expect("hex"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(sent.cache));
    h.insert(
        header::LAST_MODIFIED,
        HeaderValue::from_str(&modified).expect("an HTTP date"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(if sent.mime.starts_with("video/") {
            CSP_VIDEO_FILE
        } else {
            CSP_FILE
        }),
    );
    if matches!(to, Copies::Share(_)) {
        h.insert(
            "cross-origin-resource-policy",
            HeaderValue::from_static("cross-origin"),
        );
        h.insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
    }
    h.insert("x-robots-tag", HeaderValue::from_static("noindex"));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"))
    {
        metrics::not_modified();
        // A revalidation: neither a view nor anything sent.
        return (StatusCode::NOT_MODIFIED, h).into_response();
    }
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(sent.mime));
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&sent.disposition).expect("printable ASCII"),
    );
    if let Some(wanted) = Wanted::from(headers, &etag, &modified) {
        let response = partial(state, &key, wanted, served, h).await;
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return response;
        }
        // A player's later ranges are the same view, and so is the probe
        // Safari sends before it plays (`bytes=0-1`).
        let view = viewable
            && match wanted {
                Wanted::Between(0, end) => end >= PROBE_MAX,
                Wanted::From(0) => true,
                _ => false,
            };
        return mark(response, view);
    }
    match state.store.get(&key).await {
        Ok(Some(store::Body::Bytes(bytes))) => {
            metrics::served(served, bytes.len() as u64);
            mark((h, bytes).into_response(), viewable)
        }
        Ok(Some(store::Body::Stream { size, stream })) => {
            metrics::served(served, size);
            h.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
            let stream = stream.map(|r| r.map_err(std::io::Error::other));
            mark((h, HttpBody::from_stream(stream)).into_response(), viewable)
        }
        Ok(None) => {
            tracing::error!(%key, "a file is missing from the store");
            not_found().await
        }
        Err(e) => {
            tracing::error!(%key, error = %e, "reading the store failed");
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}

/// The one range of bytes a request asks for. Several ranges in one request
/// are answered with the whole file, which the standard allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wanted {
    /// `bytes=a-b`, inclusive.
    Between(u64, u64),
    /// `bytes=a-`.
    From(u64),
    /// `bytes=-n`: the last `n`.
    Last(u64),
}

impl Wanted {
    /// The range `headers` ask for, unless an `If-Range` names something
    /// other than this file as it is (`etag`, or its `modified` date).
    fn from(headers: &HeaderMap, etag: &str, modified: &str) -> Option<Self> {
        if let Some(condition) = headers.get(header::IF_RANGE) {
            let condition = condition.to_str().ok()?.trim();
            if condition != etag && condition != modified {
                return None;
            }
        }
        Self::parse(headers.get(header::RANGE)?.to_str().ok()?)
    }

    fn parse(value: &str) -> Option<Self> {
        let spec = value.trim().strip_prefix("bytes=")?.trim();
        if spec.contains(',') {
            return None;
        }
        let (a, b) = spec.split_once('-')?;
        let (a, b) = (a.trim(), b.trim());
        match (a.is_empty(), b.is_empty()) {
            (false, false) => {
                let (a, b) = (a.parse().ok()?, b.parse().ok()?);
                (a <= b).then_some(Wanted::Between(a, b))
            }
            (false, true) => Some(Wanted::From(a.parse().ok()?)),
            (true, false) => Some(Wanted::Last(b.parse().ok()?)),
            (true, true) => None,
        }
    }

    fn range(self) -> object_store::GetRange {
        use object_store::GetRange;
        match self {
            Wanted::Between(a, b) => GetRange::Bounded(a..b.saturating_add(1)),
            Wanted::From(a) => GetRange::Offset(a),
            Wanted::Last(n) => GetRange::Suffix(n),
        }
    }
}

/// Part of a file, as a range request asked: 206 with the part, or 416 when
/// the range is outside the file.
async fn partial(
    state: &AppState,
    key: &object_store::path::Path,
    wanted: Wanted,
    served: Served,
    mut h: HeaderMap,
) -> Response {
    let (body, range, total) = match state.store.get_range(key, wanted.range()).await {
        Ok(Some(store::Part::Within { body, range, total })) if range.start < range.end => {
            (body, range, total)
        }
        // Some stores answer an empty range rather than refusing it.
        Ok(Some(store::Part::Within { total, .. } | store::Part::Outside { total })) => {
            h.insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes */{total}")).expect("digits"),
            );
            return (StatusCode::RANGE_NOT_SATISFIABLE, h).into_response();
        }
        Ok(None) => {
            tracing::error!(%key, "a file is missing from the store");
            return not_found().await;
        }
        Err(e) => {
            tracing::error!(%key, error = %e, "reading the store failed");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    let len = range.end - range.start;
    h.insert(
        header::CONTENT_RANGE,
        HeaderValue::from_str(&format!("bytes {}-{}/{total}", range.start, range.end - 1))
            .expect("digits"),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    metrics::served(served, len);
    let body = match body {
        store::Body::Bytes(bytes) => HttpBody::from(bytes),
        store::Body::Stream { stream, .. } => {
            HttpBody::from_stream(stream.map(|r| r.map_err(std::io::Error::other)))
        }
    };
    (StatusCode::PARTIAL_CONTENT, h, body).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_offered_under_its_own_name() {
        assert_eq!(
            disposition(false, "Señal \"1\".raf"),
            "attachment; filename=\"Se_al _1_.raf\"; filename*=UTF-8''Se%C3%B1al%20%221%22.raf"
        );
        assert!(disposition(true, "a.jpg").starts_with("inline; "));
    }

    #[test]
    fn ranges_parse_and_fall_within_the_file() {
        assert_eq!(Wanted::parse("bytes=0-99"), Some(Wanted::Between(0, 99)));
        assert_eq!(Wanted::parse("bytes=100-"), Some(Wanted::From(100)));
        assert_eq!(Wanted::parse("bytes=-500"), Some(Wanted::Last(500)));
        assert_eq!(Wanted::parse("bytes=0-1,5-6"), None);
        assert_eq!(Wanted::parse("bytes=9-3"), None);
        assert_eq!(Wanted::parse("items=0-1"), None);
        assert_eq!(Wanted::parse("bytes=-"), None);
        assert_eq!(
            Wanted::Between(0, 99).range(),
            object_store::GetRange::Bounded(0..100)
        );
    }
}
