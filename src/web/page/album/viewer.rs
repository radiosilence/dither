//! The album page's viewer: an image large, with its caption to edit, the
//! ways to share it, and its neighbours in the album. Read into the page's
//! viewer dialog when a tile is opened, and drawn again as it moves on.
//!
//! The share snippets are templates of their own, one per format, so the
//! caption that becomes an image's alt text is escaped as each format needs:
//! as an HTML attribute, or as Markdown's link text.

use askama::Template;
use askamastar::{Action, get};
use axum::Extension;
use axum::body::Body;
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use koan_kit_web as kit;

use super::{Cover, DeleteImage, mover, view_counts};
use crate::auth::session::Session;
use crate::db::Status;
use crate::error::{AppError, AppResult};
use crate::jobs::Failure;
use crate::media::{DISPLAY_MAX, fit};
use crate::store;
use crate::web::layout::{Draw, Helpers as _, human, wash_url};
use crate::web::public::clip::{Clip, clip};
use crate::web::{AppState, paths};

/// An image in the viewer.
#[get("/images/{id}/view")]
pub(in crate::web) struct Open {
    id: String,
}

/// The TIFF an image was uploaded as.
#[get("/images/{id}/tiff")]
pub(in crate::web) struct Tiff {
    id: String,
}

#[derive(Template)]
#[template(path = "album/viewer/body.html")]
pub(in crate::web) struct Viewer {
    id: String,
    wash: Option<String>,
    album: String,
    src: String,
    width: u32,
    height: u32,
    caption: String,
    look: dither_effects::Look,
    /// The caption's words without its Markdown.
    alt: String,
    /// Where it falls in the album, from 1.
    position: usize,
    total: usize,
    prev: Option<String>,
    next: Option<String>,
    is_cover: bool,
    links: Links,
    /// The original, to download, and the name it downloads as.
    file: String,
    download: String,
    /// Uploaded as a TIFF, which its owner can download.
    tiff: bool,
    name: String,
    width_full: u32,
    height_full: u32,
    size: String,
    animated: bool,
    /// A video, ready to play.
    clip: Option<Clip>,
    video: bool,
    /// A video's length.
    length: Option<String>,
    /// A video being made: thousandths done.
    progress: Option<u16>,
    /// Why a video could not be made.
    failure: Option<Failure>,
    /// A video asked to be kept as recorded and converted instead, since the
    /// original could not be kept (MP4 cannot hold it, or it did not decode cleanly).
    converted: bool,
    views: askama_datastar::Html,
}

impl Viewer {
    fn view_url(&self, id: &str) -> String {
        Open::at(id).to_string()
    }

    /// Its own id per image: morphed into the next image's, a textarea that
    /// has been typed in keeps what was typed, whatever the new one holds.
    fn caption_id(&self) -> String {
        format!("caption-{}", self.id)
    }

    fn tiff_url(&self) -> String {
        Tiff::at(&self.id).to_string()
    }

    fn caption_url(&self) -> String {
        paths::caption(&self.id)
    }

    fn make_cover(&self) -> Action {
        Cover::at(&self.album, &self.id)
    }

    fn mover_url(&self) -> String {
        mover::Choose::at(&self.album).ids(&self.id).to_string()
    }

    fn delete(&self) -> Action {
        DeleteImage::at(&self.id)
    }
}

/// The ways the viewer offers to share an image, each as text to copy. The
/// app's JSON (`api::library`) offers the same.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Links {
    pub(crate) page: String,
    pub(crate) file: String,
    pub(crate) markdown: String,
    pub(crate) bbcode: String,
    pub(crate) html: String,
}

/// An image's share links, on the public address `public`.
pub(in crate::web) fn links(public: &str, image: &crate::db::Image) -> Links {
    let direct = paths::absolute(public, &paths::original(&image.id, image.kind.ext()));
    let alt = crate::markdown::line(&image.caption);
    let page = paths::absolute(public, &paths::image_page(&image.id));
    // An embedded video plays the copy every browser plays. Markdown and
    // BBCode have no video: a video's is its poster, linked to its page,
    // where it plays.
    let (html, picture, link) = if image.is_video() {
        let c = clip(image);
        let poster = paths::absolute(public, &c.poster);
        let html = text(&ShareHtml {
            src: &paths::absolute(public, &c.src),
            alt: &alt,
            poster: Some(&poster),
        });
        (html, poster, Some(page.as_str()))
    } else {
        let html = text(&ShareHtml {
            src: &direct,
            alt: &alt,
            poster: None,
        });
        (html, direct.clone(), None)
    };
    Links {
        markdown: text(&ShareMarkdown {
            src: &picture,
            alt: &alt,
            link,
        }),
        bbcode: text(&ShareBbcode {
            src: &picture,
            link,
        }),
        html,
        file: direct,
        page,
    }
}

/// An image or video as HTML for another site's page.
#[derive(Template)]
#[template(path = "album/viewer/share.html")]
struct ShareHtml<'a> {
    src: &'a str,
    alt: &'a str,
    /// A video's poster: the snippet is a `<video>`.
    poster: Option<&'a str>,
}

/// An image as Markdown, linked to `link` when it is a video's poster.
#[derive(Template)]
#[template(path = "album/viewer/share.md", escape = "none")]
struct ShareMarkdown<'a> {
    src: &'a str,
    alt: &'a str,
    link: Option<&'a str>,
}

impl ShareMarkdown<'_> {
    /// `alt` as Markdown's link text: the characters that would end or
    /// escape it, escaped.
    fn text(&self) -> String {
        let mut out = String::with_capacity(self.alt.len());
        for c in self.alt.chars() {
            if matches!(c, '\\' | '[' | ']') {
                out.push('\\');
            }
            out.push(c);
        }
        out
    }
}

/// An image as forum BBCode, linked to `link` when it is a video's poster.
#[derive(Template)]
#[template(path = "album/viewer/share.bbcode", escape = "none")]
struct ShareBbcode<'a> {
    src: &'a str,
    link: Option<&'a str>,
}

crate::i18n::translated!(Viewer);

/// What a template rendered, as the text a copy field holds.
fn text(view: &impl Template) -> String {
    view.draw().into()
}

/// Image `id` in the viewer, if `session`'s.
pub(in crate::web) async fn region(
    state: &AppState,
    session: &Session,
    id: &str,
) -> AppResult<askama_datastar::Html> {
    if !crate::id::valid(id) {
        return Err(AppError::NotFound);
    }
    let (image, album) = state.db.image(id).await?.ok_or(AppError::NotFound)?;
    if album.owner != session.username {
        return Err(AppError::NotFound);
    }
    let images = state.db.images(&album.id).await?;
    let at = images.iter().position(|i| i.id == id).unwrap_or_default();
    let ext = image.kind.ext();
    let file = paths::original(&image.id, ext);
    let (src, width, height) = if image.display && !image.is_video() {
        let (w, h) = fit(image.width, image.height, DISPLAY_MAX);
        (paths::display_image(&image.id), w, h)
    } else {
        (file.clone(), image.width, image.height)
    };
    let video = image.is_video();
    let player = (video && image.ready()).then(|| clip(&image));
    let links = links(&state.config.public_url, &image);
    let cover = album
        .cover
        .as_deref()
        .or(images.first().map(|i| i.id.as_str()));
    let download = format!("{}.{ext}", image.id);
    let viewer = Viewer {
        album: album.id.clone(),
        src,
        width,
        height,
        caption: image.caption.clone(),
        look: image.look,
        alt: crate::markdown::plain(&image.caption),
        position: at + 1,
        total: images.len(),
        prev: at
            .checked_sub(1)
            .and_then(|p| images.get(p))
            .map(|i| i.id.clone()),
        next: images.get(at + 1).map(|i| i.id.clone()),
        is_cover: cover == Some(image.id.as_str()),
        links,
        name: if image.name.is_empty() {
            download.clone()
        } else {
            image.name.clone()
        },
        download,
        file,
        width_full: image.width,
        height_full: image.height,
        size: human(image.bytes),
        animated: image.animated,
        tiff: image.tiff() && image.ready(),
        clip: player,
        video,
        length: (video && image.ready()).then(|| crate::video::clock(image.seconds())),
        progress: (image.status == Status::Processing)
            .then(|| state.uploads.jobs.progress(&image.id).unwrap_or(0)),
        failure: image.failure,
        converted: image.converted_from_recorded,
        views: view_counts(state, &image.id).await?.draw(),
        wash: wash_url(&image),
        id: image.id,
    };
    Ok(viewer.draw())
}

/// The viewer's body, morphed into its dialog.
pub(in crate::web) async fn view(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Open { id }: Open,
) -> AppResult<askama_datastar::Html> {
    region(&state, &session, &id).await
}

/// The TIFF, its metadata still in it, for the album's owner alone whether or not the album is private.
pub(in crate::web) async fn tiff(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Tiff { id }: Tiff,
) -> AppResult<Response> {
    if !crate::id::valid(&id) {
        return Err(AppError::NotFound);
    }
    let (image, album) = state.db.image(&id).await?.ok_or(AppError::NotFound)?;
    if album.owner != session.username || !image.tiff() || !image.ready() {
        return Err(AppError::NotFound);
    }
    let body = state
        .store
        .get(&store::tiff(&id))
        .await
        .map_err(anyhow::Error::from)?
        .ok_or(AppError::NotFound)?;
    let (size, body) = match body {
        store::Body::Bytes(bytes) => (bytes.len() as u64, Body::from(bytes)),
        store::Body::Stream { size, stream } => (size, Body::from_stream(stream)),
    };
    let headers = [
        (header::CONTENT_TYPE, "image/tiff".to_string()),
        (header::CONTENT_LENGTH, size.to_string()),
        (header::CACHE_CONTROL, "private, no-store".to_string()),
        (
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{id}.tiff\""),
        ),
    ];
    Ok((headers, body).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caption_is_escaped_as_each_format_needs() {
        let html = text(&ShareHtml {
            src: "https://x.test/a.jpg",
            alt: r#"a "b" <c> & d"#,
            poster: None,
        });
        assert_eq!(
            html.trim(),
            r#"<img src="https://x.test/a.jpg" alt="a &#34;b&#34; &#60;c&#62; &#38; d">"#
        );
        let md = text(&ShareMarkdown {
            src: "https://x.test/a.jpg",
            alt: r"a [b] \c",
            link: None,
        });
        assert_eq!(md.trim(), r"![a \[b\] \\c](https://x.test/a.jpg)");
    }

    /// Markdown and BBCode cannot play a video, so a video's snippet is its
    /// poster linked to the page that plays it.
    #[test]
    fn a_video_is_shared_as_its_poster_linked_to_its_page() {
        let md = text(&ShareMarkdown {
            src: "https://x.test/p/a.jpg",
            alt: "a",
            link: Some("https://x.test/i/a"),
        });
        assert_eq!(
            md.trim(),
            "[![a](https://x.test/p/a.jpg)](https://x.test/i/a)"
        );
        let bb = text(&ShareBbcode {
            src: "https://x.test/p/a.jpg",
            link: Some("https://x.test/i/a"),
        });
        assert_eq!(
            bb.trim(),
            "[url=https://x.test/i/a][img]https://x.test/p/a.jpg[/img][/url]"
        );
        let picture = text(&ShareBbcode {
            src: "https://x.test/a.jpg",
            link: None,
        });
        assert_eq!(picture.trim(), "[img]https://x.test/a.jpg[/img]");
    }
}
