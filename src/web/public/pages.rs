//! What anyone with a link sees: an album, a photo's page, and the public
//! domain's front page.
//!
//! Shared pages load local scripts only for playback, washes, saved effects
//! and opt-in album reactions. Open Graph and Twitter card tags supply
//! previews. Unlisted pages request no indexing.
//!
//! A preview's picture is its own copy (`Copies::preview`): a JPEG held to
//! [`crate::media::PREVIEW_BYTES`], since WhatsApp shows nothing for a larger
//! `og:image` and not every fetcher reads WebP. The worker makes it with the
//! other copies; nothing here decodes a picture. An animated picture small
//! enough is its own preview, so it plays where previews do. A video's page
//! names the file that plays as `og:video` and a frame as its picture.

use askama::Template;
use askama_datastar::Csp;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use dither_effects::Effect;
use koan_kit_web as kit;

use super::clip::{Clip, clip};
use crate::db::{Photo, Share};
use crate::media::{DISPLAY_MAX, fit, preview_size};
use crate::metrics::{self, Served};
use crate::web::files::{counted, not_found};
use crate::web::layout::{Helpers as _, human, wash, wash_url};
use crate::web::paths::Copies;
use crate::web::{AppState, paths};

#[derive(Default)]
pub(in crate::web) struct Needs {
    wash: bool,
    video: bool,
    hearts: bool,
    effects: bool,
}

impl Needs {
    fn policy(&self) -> HeaderValue {
        let mut policy = Csp::new().deny("default-src").deny("form-action");
        policy = if self.hearts {
            policy.allow("connect-src", "'self'")
        } else {
            policy.deny("connect-src")
        };
        if self.video {
            policy = policy.allow("media-src", "'self'");
        }
        if self.effects {
            policy = policy.allow("script-src", "'wasm-unsafe-eval'");
        } else if !self.wash && !self.video && !self.hearts {
            policy = policy.deny("script-src");
        }
        policy.header_value()
    }
}

/// An animated picture up to this size is its own `og:image`, so it plays in
/// the previews that play one (X's limit is 5 MB).
const OG_ANIMATED_MAX: u64 = 5_000_000;

/// A photo as a page draws it.
pub struct Pic {
    pub id: String,
    /// Its own page.
    pub page: String,
    /// What to show: the display copy where there is one.
    pub src: String,
    /// The display copy and the clean one by width, for a browser to choose.
    pub srcset: String,
    /// The photo at its own size.
    pub file: String,
    pub width: u32,
    pub height: u32,
    /// The caption's words without its Markdown, for alt text.
    pub caption: String,
    pub look: dither_effects::Look,
    /// The caption drawn from its Markdown.
    pub caption_html: askama_datastar::Html,
    /// Portrait: drawn narrower in an album, so it fits a screen.
    pub tall: bool,
    /// A video, drawn by the player rather than as a picture.
    pub clip: Option<Clip>,
    /// The colours behind the page while it is the one in view.
    pub wash: Option<String>,
}

impl Pic {
    pub fn new(p: &Photo, copies: Copies<'_>) -> Self {
        let src = copies.shown(p);
        let srcset = if p.display {
            let (dw, _) = fit(p.width, p.height, DISPLAY_MAX);
            format!("{src} {dw}w, {} {}w", copies.full(p), p.width)
        } else {
            String::new()
        };
        Self {
            id: p.id.clone(),
            page: copies.page(p),
            src,
            srcset,
            file: copies.clean(p),
            width: p.width,
            height: p.height,
            look: p.look,
            caption: crate::markdown::plain(&p.caption),
            caption_html: crate::markdown::html(&p.caption),
            tall: u64::from(p.height) * 20 > u64::from(p.width) * 23,
            clip: p.is_video().then(|| clip(p, copies)),
            wash: wash_url(p, copies),
        }
    }
}

/// A file as it arrived, to download.
pub struct Download {
    pub name: String,
    pub size: String,
    pub href: String,
}

/// What a video's preview plays.
pub struct OgVideo {
    pub url: String,
    pub width: u32,
    pub height: u32,
}

pub struct OgImage {
    pub url: String,
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
    pub alt: String,
}

/// What a link preview is built from.
pub struct Og {
    /// What a person called it: an album's title, a photo's caption. Empty
    /// when they called it nothing, and the template words a fallback.
    pub title: String,
    /// An album's count, for that fallback; `None` for a photo.
    pub album_count: Option<u64>,
    pub description: String,
    pub url: String,
    pub image: Option<OgImage>,
    pub video: Option<OgVideo>,
}

fn og_video(public_url: &str, p: &Photo, copies: Copies<'_>) -> Option<OgVideo> {
    p.is_video().then(|| OgVideo {
        url: paths::absolute(public_url, &copies.full(p)),
        width: p.width,
        height: p.height,
    })
}

fn og_image(public_url: &str, p: &Photo, copies: Copies<'_>) -> OgImage {
    if !p.is_video() && p.animated && p.bytes <= OG_ANIMATED_MAX {
        return OgImage {
            url: paths::absolute(public_url, &copies.full(p)),
            mime: p.kind.mime(),
            width: p.width,
            height: p.height,
            alt: crate::markdown::plain(&p.caption),
        };
    }
    let (width, height) = preview_size(p.width, p.height, p.animated);
    OgImage {
        url: paths::absolute(public_url, &copies.preview(p)),
        mime: "image/jpeg",
        width,
        height,
        alt: crate::markdown::plain(&p.caption),
    }
}

/// The first line of the words of Markdown `text`, cut to about `max`
/// characters at a word.
fn summary(text: &str, max: usize) -> String {
    let line = crate::markdown::line(text);
    if line.chars().count() <= max {
        return line;
    }
    let cut: String = line.chars().take(max).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", cut.trim_end())
}

#[derive(Template)]
#[template(path = "public/album.html")]
struct AlbumPage {
    heart: Option<String>,
    hearts: i64,
    effects: bool,
    og: Og,
    /// Whether it holds a video, and so needs the player's script.
    video: bool,
    title: String,
    /// Drawn from its Markdown.
    description: askama_datastar::Html,
    count: u64,
    pics: Vec<Pic>,
    wash: kit::Wash<'static>,
    /// The cover's colours, behind the top of the page.
    cover_wash: Option<String>,
    /// Whether the colours follow the picture in view, by the kit's script.
    follows: bool,
}

pub struct AlbumLink {
    pub href: String,
    pub title: String,
    pub count: u64,
}

#[derive(Template)]
#[template(path = "public/photo.html")]
struct PhotoPage {
    effects: bool,
    og: Og,
    video: bool,
    pic: Pic,
    meta: String,
    wash: kit::Wash<'static>,
    /// Never: there is one picture.
    follows: bool,
    /// Its files as they arrived, where the share gives them.
    files: Vec<Download>,
    /// The album it is shared in, when that holds more than this photo.
    album: Option<AlbumLink>,
}

#[derive(Template)]
#[template(path = "public/missing.html")]
pub(in crate::web) struct Missing;

#[derive(Template)]
#[template(path = "public/landing.html")]
struct Landing;

crate::i18n::translated!(AlbumPage, PhotoPage, Missing, Landing);

pub(in crate::web) fn page(html: String, needs: Needs) -> Response {
    let cache = if needs.hearts {
        "private, no-store"
    } else {
        "public, max-age=60"
    };
    (
        [(header::CONTENT_SECURITY_POLICY, needs.policy())],
        [
            (header::CACHE_CONTROL, cache),
            (header::HeaderName::from_static("x-robots-tag"), "noindex"),
            // The page's own requests for its files say they are its, so the
            // files are not counted as views of their own; other sites learn
            // nothing.
            (header::REFERRER_POLICY, "same-origin"),
        ],
        Html(html),
    )
        .into_response()
}

/// The public domain's front page, which says nothing: a name there would
/// be a thread from the domain back to whoever runs it.
pub async fn landing() -> Response {
    page(Landing.render().unwrap_or_default(), Needs::default())
}

/// Anonymous feedback carries no text, credentials or stored visitor identity.
pub async fn heart(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    extensions: axum::http::Extensions,
) -> crate::error::AppResult<axum::Json<i64>> {
    use crate::error::AppError;
    if !koan_auth::web::same_origin(&headers) {
        return Err(AppError::NotFound);
    }
    let ip = crate::web::client::client_ip(&state.config, &headers, &extensions);
    if !state.reactions.allow(ip) {
        return Err(AppError::BadRequest("too many reactions".into()));
    }
    if !crate::id::valid(&id) {
        return Err(AppError::NotFound);
    }
    state
        .db
        .heart(&id)
        .await?
        .map(axum::Json)
        .ok_or(AppError::NotFound)
}

pub async fn album(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if !crate::id::valid(&id) {
        return not_found().await;
    }
    let Ok(Some((share, album))) = state.db.shared_album(&id).await else {
        return not_found().await;
    };
    let Ok(photos) = state.db.shared_photos(&id).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let copies = Copies::Share(&share);
    let public = &state.config.public_url;
    let cover = album
        .cover
        .as_ref()
        .and_then(|c| photos.iter().find(|p| &p.id == c))
        .or(photos.first());
    let description = if album.description.is_empty() {
        photos
            .iter()
            .map(|p| summary(&p.caption, 200))
            .find(|s| !s.is_empty())
            .unwrap_or_default()
    } else {
        summary(&album.description, 200)
    };
    let og = Og {
        title: album.title.clone(),
        album_count: Some(photos.len() as u64),
        description,
        url: paths::absolute(public, &paths::shared_album(&id)),
        image: cover.map(|c| og_image(public, c, copies)),
        video: cover.and_then(|c| og_video(public, c, copies)),
    };
    let video = photos.iter().any(Photo::is_video);
    let follows = photos.iter().filter(|p| p.wash.is_some()).count() > 1;
    let hearts = album.accepts_hearts;
    let effects = photos.iter().any(|p| p.look.effect != Effect::Original);
    let html = AlbumPage {
        heart: hearts.then(|| paths::heart(&id)),
        hearts: album.hearts,
        effects: hearts || effects,
        og,
        wash: wash(cover, copies),
        cover_wash: cover.and_then(|c| wash_url(c, copies)),
        follows,
        video,
        title: album.title.clone(),
        description: crate::markdown::html(&album.description),
        count: photos.len() as u64,
        pics: photos.iter().map(|p| Pic::new(p, copies)).collect(),
    }
    .render();
    let needs = Needs {
        video,
        wash: follows,
        hearts,
        effects,
    };
    shown(html, needs, &share, None)
}

/// A rendered page of `share`, or of `photo` in it, counted as a view.
fn shown(
    html: askama::Result<String>,
    needs: Needs,
    share: &Share,
    photo: Option<&str>,
) -> Response {
    metrics::served(Served::Page, 0);
    match html {
        Ok(html) => counted(page(html, needs), share, photo, Served::Page, true),
        Err(e) => {
            tracing::error!(error = %e, "rendering a shared page failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// `/a/<share>/<photo>`: the page of a photo in a shared album.
pub(in crate::web) async fn in_album(state: &AppState, share: &str, id: &str) -> Response {
    if !crate::id::valid(share) || !crate::id::valid(id) {
        return not_found().await;
    }
    let (Ok(Some((_, album))), Ok(Some((share, photo)))) = (
        state.db.shared_album(share).await,
        state.db.shared_photo(share, id).await,
    ) else {
        return not_found().await;
    };
    if !photo.ready() {
        return not_found().await;
    }
    let count = state.db.shared_count(&share.id).await.unwrap_or(1);
    let link = (count > 1).then(|| AlbumLink {
        href: paths::shared_album_at(&share.id, id),
        title: album.title.clone(),
        count,
    });
    photo_page(state, &share, &photo, album.title, link).await
}

/// `/<share>`: the page of `photo`, which `share` is of.
pub(in crate::web) async fn alone(state: &AppState, share: Share, photo: Photo) -> Response {
    photo_page(state, &share, &photo, String::new(), None).await
}

/// `photo`'s page, called `title` where its caption does not name it.
async fn photo_page(
    state: &AppState,
    share: &Share,
    photo: &Photo,
    title: String,
    album: Option<AlbumLink>,
) -> Response {
    let copies = Copies::Share(share);
    let Ok(files) = state.db.shared_files(&share.id, &photo.id).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let public = &state.config.public_url;
    let caption = summary(&photo.caption, 90);
    let og = Og {
        title: if caption.is_empty() { title } else { caption },
        album_count: None,
        description: summary(&photo.caption, 200),
        url: paths::absolute(public, &copies.page(photo)),
        image: Some(og_image(public, photo, copies)),
        video: og_video(public, photo, copies),
    };
    let length = if photo.is_video() {
        format!(" · {}", crate::video::clock(photo.seconds()))
    } else {
        String::new()
    };
    let video = photo.is_video();
    let effects = photo.look.effect != Effect::Original;
    let html = PhotoPage {
        effects,
        og,
        video,
        pic: Pic::new(photo, copies),
        meta: format!("{}×{}{length}", photo.width, photo.height),
        wash: wash(Some(photo), copies),
        follows: false,
        files: files
            .into_iter()
            .map(|f| Download {
                href: paths::shared_file(&share.id, &f.id, &f.ext()),
                size: human(f.bytes),
                name: f.name,
            })
            .collect(),
        album,
    }
    .render();
    let needs = Needs {
        video,
        effects,
        ..Needs::default()
    };
    shown(html, needs, share, Some(&photo.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_is_the_first_line_cut_at_a_word() {
        assert_eq!(summary("\n  first line\nsecond", 50), "first line");
        assert_eq!(summary("one two three four", 9), "one two…");
        assert_eq!(summary("", 10), "");
    }
}
