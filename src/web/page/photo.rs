//! A photo large, in the viewer over the page it was opened from: its
//! caption to edit, what its files say of it, the files to download, what it
//! is shared by, and its neighbours in the album or the library. It is read
//! into the page's viewer dialog when a tile is opened, and drawn again as it
//! moves on. What can be done to photos from there or by choosing them is
//! here too.
//!
//! The snippets to share one are templates of their own, one per format, so
//! the caption that becomes its alt text is escaped as each format needs: as
//! an HTML attribute, or as Markdown's link text.

use askama::Template;
use askamastar::{get, post, view};
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Response, Result};
use axum::{Extension, Json};
use koan_kit_web as kit;

use super::album::Album;
use super::album::actions::{Cover, RemoveOne};
use super::mover;
use super::share::{Shares, ViewCounts, view_counts};
use crate::auth::session::Session;
use crate::db::{self, Photo, Position, Share, Status, TEXT_MAX, Target, Within, cut};
use crate::details::Details;
use crate::error::{AppError, AppResult};
use crate::jobs::Failure;
use crate::media::{DISPLAY_MAX, fit};
use crate::web::layout::{Draw, Helpers as _, human, wash_url};
use crate::web::paths::Copies;
use crate::web::public::clip::{Clip, clip};
use crate::web::{AppState, paths};

/// A photo in the viewer.
#[get("/photos/{id}/view")]
pub(in crate::web) struct Open {
    id: String,
    /// The album it is looked at in; the library without one.
    album: String,
}

/// Making its pictures again, when that failed.
#[post("/photos/{id}/again")]
pub(in crate::web) struct Again {
    id: String,
}

/// Putting the photos ticked in the selection in the trash.
#[post("/photos/trash")]
pub(in crate::web) struct TrashChosen {
    ids: Vec<String>,
}

/// Putting one photo in the trash, from the viewer.
#[post("/photos/{id}/trash")]
pub(in crate::web) struct TrashOne {
    id: String,
}

#[view("photo/viewer.html")]
pub(in crate::web) struct Viewer {
    id: String,
    wash: Option<String>,
    /// The album it is looked at in.
    album: Option<String>,
    src: String,
    width: u32,
    height: u32,
    caption: String,
    look: dither_effects::Look,
    /// The caption's words without its Markdown.
    alt: String,
    place: Position,
    is_cover: bool,
    /// The clean copy, to download, and the name it downloads as.
    clean: String,
    download: String,
    facts: Facts,
    files: Vec<Kept>,
    /// The albums that list it, but for the one it is looked at in.
    albums: Vec<Listing>,
    shares: Shares,
    width_full: u32,
    height_full: u32,
    animated: bool,
    /// A video, ready to play.
    clip: Option<Clip>,
    video: bool,
    /// A video's length.
    length: Option<String>,
    /// One being made: thousandths done.
    progress: Option<u16>,
    /// Why there is nothing to show of it.
    failure: Option<Failure>,
    /// A video whose copy was asked to be kept as recorded and was converted
    /// instead, since the original could not be (MP4 cannot hold it, or it did
    /// not decode cleanly).
    converted: bool,
    views: ViewCounts,
}

/// An album that lists a photo.
struct Listing {
    id: String,
    title: String,
}

/// A file as it arrived.
struct Kept {
    id: String,
    name: String,
    size: String,
    /// Another took its place.
    replaced: bool,
}

/// What a photo's files say of it, as it is read: a camera's settings are
/// written as they are everywhere.
struct Facts {
    taken: String,
    camera: String,
    lens: String,
    settings: String,
    place: String,
}

impl Facts {
    fn of(d: &Details) -> Self {
        let make = d.make.as_deref().unwrap_or_default();
        let model = d.model.as_deref().unwrap_or_default();
        let settings = [
            d.focal_length.map(|mm| format!("{} mm", short(mm))),
            d.aperture.map(|f| format!("f/{}", short(f))),
            d.exposure.map(exposure),
            d.iso.map(|iso| format!("ISO {iso}")),
        ];
        let settings: Vec<String> = settings.into_iter().flatten().collect();
        Self {
            taken: d
                .taken
                .as_deref()
                .and_then(|t| t.get(..16))
                .map(|t| t.replace('T', " "))
                .unwrap_or_default(),
            // Some cameras say who made them in the model too.
            camera: if model.to_lowercase().starts_with(&make.to_lowercase()) {
                model.into()
            } else {
                format!("{make} {model}").trim().into()
            },
            lens: d.lens.clone().unwrap_or_default(),
            settings: settings.join(" · "),
            place: d
                .place
                .map(|p| format!("{:.5}, {:.5}", p.latitude, p.longitude))
                .unwrap_or_default(),
        }
    }

    fn any(&self) -> bool {
        [
            &self.taken,
            &self.camera,
            &self.lens,
            &self.settings,
            &self.place,
        ]
        .iter()
        .any(|fact| !fact.is_empty())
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

impl Viewer {
    /// Its own id per photo: morphed into the next one's, a textarea that has
    /// been typed in keeps what was typed, whatever the new one holds.
    fn caption_id(&self) -> String {
        format!("caption-{}", self.id)
    }

    fn caption_url(&self) -> String {
        paths::caption(&self.id)
    }

    /// Whether there is something to show of it.
    fn shows(&self) -> bool {
        self.progress.is_none() && self.failure.is_none()
    }

    /// A neighbour, looked at in the same place.
    fn open(&self, id: &str) -> String {
        let open = Open::at(id);
        match &self.album {
            Some(album) => open.album(album).to_string(),
            None => open.to_string(),
        }
    }

    /// Where the script asks whether the photo is still there.
    fn photo_url(&self) -> String {
        paths::api_photo(&self.id)
    }

    /// The albums to put it in, taking it from the one it is looked at in.
    fn mover_url(&self) -> String {
        let choose = mover::Choose::at().ids(&self.id);
        match &self.album {
            Some(album) => choose.from(album).to_string(),
            None => choose.to_string(),
        }
    }
}

/// The ways offered to share a photo, each as text to copy. The JSON
/// (`api::library`) offers the same.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Links {
    pub(crate) page: String,
    pub(crate) file: String,
    pub(crate) markdown: String,
    pub(crate) bbcode: String,
    pub(crate) html: String,
}

/// The links to `photo` in `share`, on the public address `public`.
pub(in crate::web) fn links(public: &str, share: &Share, photo: &Photo) -> Links {
    let copies = Copies::Share(share);
    let direct = paths::absolute(public, &copies.clean(photo));
    let alt = crate::markdown::line(&photo.caption);
    let page = paths::absolute(public, &copies.page(photo));
    // Markdown and BBCode have no video: a video's is its poster, linked to
    // its page, where it plays.
    let (html, picture, link) = if photo.is_video() {
        let poster = paths::absolute(public, &copies.preview(photo));
        let html = text(&ShareHtml {
            src: &direct,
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

/// The share that gives a photo to anyone with its link: the album's it is
/// looked at in, one of its own, or another album's.
pub(in crate::web) async fn address(
    state: &AppState,
    session: &Session,
    photo: &Photo,
    album: Option<&str>,
) -> AppResult<Option<Share>> {
    let who = session.user_id;
    let albums = state.db.albums_with(who, &photo.id).await?;
    let own = state
        .db
        .shares(who, Target::Photo(photo.id.clone()))
        .await?;
    let here = albums.iter().filter(|a| Some(a.id.as_str()) == album);
    let candidates = here
        .filter_map(|a| a.open())
        .chain(own.iter().map(|s| s.id.as_str()))
        .chain(albums.iter().filter_map(|a| a.open()));
    for id in candidates {
        // One that says so to anyone who asks: whoever made it may have no
        // right to publish this photo.
        if let Some((share, _)) = state.db.shared_photo(id, &photo.id).await? {
            return Ok(Some(share));
        }
    }
    Ok(None)
}

/// A photo or video as HTML for another site's page.
#[derive(Template)]
#[template(path = "photo/share.html")]
struct ShareHtml<'a> {
    src: &'a str,
    alt: &'a str,
    /// A video's poster: the snippet is a `<video>`.
    poster: Option<&'a str>,
}

/// A photo as Markdown, linked to `link` when it is a video's poster.
#[derive(Template)]
#[template(path = "photo/share.md", escape = "none")]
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

/// A photo as forum BBCode, linked to `link` when it is a video's poster.
#[derive(Template)]
#[template(path = "photo/share.bbcode", escape = "none")]
struct ShareBbcode<'a> {
    src: &'a str,
    link: Option<&'a str>,
}

/// Why a change asked for in the page's question failed, as the question says
/// it.
#[derive(Template)]
#[template(path = "photo/failed.html", escape = "none")]
struct Refused {
    /// What was to be done to this many photos; else to an album.
    photos: Option<u64>,
}

crate::i18n::translated!(Viewer, Refused);

pub(super) type Failed = (StatusCode, String);

pub(super) fn refused(photos: Option<u64>) -> Failed {
    let words = Refused { photos }.draw();
    (StatusCode::INTERNAL_SERVER_ERROR, words.into())
}

/// What a template rendered, as the text a copy field holds.
fn text(view: &impl Template) -> String {
    view.draw().into()
}

/// Photo `id` in the viewer, looked at in `album` or else in the library.
pub(super) async fn viewer(
    state: &AppState,
    session: &Session,
    id: &str,
    album: Option<&str>,
) -> AppResult<Viewer> {
    let who = session.user_id;
    let photo = state.db.photo(who, id).await?.ok_or(AppError::NotFound)?;
    let within = match album {
        Some(album) => Within::Album(album.to_string()),
        None => Within::Library(photo.library.clone()),
    };
    let place = state.db.position(who, within, id).await?;
    let place = place.ok_or(AppError::NotFound)?;
    let (here, others): (Vec<db::Album>, Vec<db::Album>) = state
        .db
        .albums_with(who, id)
        .await?
        .into_iter()
        .partition(|a| Some(a.id.as_str()) == album);
    let files = state.db.files(who, id).await?;
    let replaced: Vec<&String> = files.iter().filter_map(|f| f.replaces.as_ref()).collect();
    let files = files
        .iter()
        .map(|f| Kept {
            replaced: replaced.contains(&&f.id),
            id: f.id.clone(),
            name: f.name.clone(),
            size: human(f.bytes),
        })
        .collect();
    let copies = Copies::Library;
    let video = photo.is_video();
    let ready = photo.ready();
    let (width, height) = if photo.display && !video {
        fit(photo.width, photo.height, DISPLAY_MAX)
    } else {
        (photo.width, photo.height)
    };
    Ok(Viewer {
        src: copies.shown(&photo),
        width,
        height,
        caption: photo.caption.clone(),
        look: photo.look,
        alt: crate::markdown::plain(&photo.caption),
        is_cover: here
            .first()
            .is_some_and(|a| a.cover.as_ref().unwrap_or(&place.first) == id),
        place,
        clean: copies.clean(&photo),
        download: format!("{}.{}", crate::format::stem(&photo.name), photo.kind.ext()),
        facts: Facts::of(&photo.said),
        files,
        albums: others
            .into_iter()
            .map(|a| Listing {
                id: a.id,
                title: a.title,
            })
            .collect(),
        shares: Shares::of_photo(state, session, id, album).await?,
        width_full: photo.width,
        height_full: photo.height,
        animated: photo.animated,
        clip: (video && ready).then(|| clip(&photo, copies)),
        video,
        length: (video && ready).then(|| crate::video::clock(photo.seconds())),
        progress: (photo.status == Status::Processing)
            .then(|| state.uploads.jobs.progress(id).unwrap_or(0)),
        failure: photo.failure,
        converted: photo.converted_from_recorded,
        views: view_counts(state, session, Target::Photo(id.to_string())).await?,
        wash: wash_url(&photo, copies),
        album: album.map(str::to_string),
        id: photo.id,
    })
}

/// The viewer's body, morphed into its dialog.
pub(in crate::web) async fn view(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Open { id, album }: Open,
) -> AppResult<Viewer> {
    let album = (!album.is_empty()).then_some(album);
    viewer(&state, &session, &id, album.as_deref()).await
}

/// The dialogs a page of photos opens: the viewer, and the albums to put
/// photos in.
#[view("photo/dialogs.html")]
pub(super) struct Dialogs {
    /// The album whose page they are on, or nothing for the library's.
    pub(super) of: String,
}

crate::i18n::translated!(Dialogs);

#[derive(serde::Deserialize)]
pub(in crate::web) struct Effect {
    effect: dither_effects::Effect,
    dot_size: Option<u8>,
    tweaks: Option<dither_effects::Tweaks>,
}

pub(in crate::web) async fn effect(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    body: std::result::Result<Json<Effect>, JsonRejection>,
) -> AppResult<StatusCode> {
    // An unknown name is the caller's mistake to read about.
    let Json(body) = body.map_err(|e| AppError::BadRequest(e.body_text()))?;
    if body
        .dot_size
        .is_some_and(|size| !dither_effects::DOT_SIZES.contains(&size))
    {
        return Err(AppError::BadRequest(
            "dot size must be between 2 and 16".into(),
        ));
    }
    if body.tweaks.is_some_and(|t| !t.valid()) {
        return Err(AppError::BadRequest(
            "strength runs from 0 to 100, and brightness, contrast and colour from -100 to 100"
                .into(),
        ));
    }
    if state
        .db
        .set_effect(
            session.user_id,
            &id,
            body.effect,
            body.dot_size,
            body.tweaks,
        )
        .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[derive(serde::Deserialize)]
pub(in crate::web) struct Caption {
    caption: String,
}

/// Saved as it is typed, and as the viewer moves on.
pub(in crate::web) async fn caption(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(body): Json<Caption>,
) -> AppResult<StatusCode> {
    if state
        .db
        .set_caption(session.user_id, &id, &cut(&body.caption, TEXT_MAX))
        .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

/// Its tile shows it waiting again, and the viewer with it.
pub(in crate::web) async fn again(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Again { id }: Again,
) -> AppResult<StatusCode> {
    if !state.db.try_again(session.user_id, &id).await? {
        return Err(AppError::NotFound);
    }
    state.uploads.jobs.wake();
    Ok(StatusCode::NO_CONTENT)
}

/// What tells the page that an action on the photos chosen was made, so its
/// script closes the viewer and ends the choice: a cancel or a failed request
/// does neither.
#[derive(Template)]
#[template(path = "photo/done.html")]
struct Done;

/// What tells the page that photo `id` has gone from what is looked through,
/// so a viewer still showing it moves on.
#[derive(Template)]
#[template(path = "photo/gone.html")]
struct Gone {
    id: String,
}

/// [`Done`], as an event that appends it to the page.
pub(super) fn done() -> askama_datastar::PatchElements {
    tell(&Done)
}

/// [`Gone`], likewise.
pub(super) fn gone(id: String) -> askama_datastar::PatchElements {
    tell(&Gone { id })
}

fn tell(what: &impl Template) -> askama_datastar::PatchElements {
    what.draw()
        .patch()
        .selector("body")
        .mode(askama_datastar::ElementPatchMode::Append)
}

pub(in crate::web) async fn trash_one(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    TrashOne { id }: TrashOne,
) -> Result<Response, Failed> {
    trash(&state, &session, vec![id.clone()]).await?;
    Ok(askama_datastar::events([gone(id).into()]))
}

pub(in crate::web) async fn trash_chosen(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    TrashChosen { ids }: TrashChosen,
) -> Result<Response, Failed> {
    trash(&state, &session, ids).await?;
    Ok(askama_datastar::events([done().into()]))
}

async fn trash(state: &AppState, session: &Session, ids: Vec<String>) -> Result<(), Failed> {
    let asked = ids.len() as u64;
    let moved = state.db.trash(session.user_id, ids, true).await;
    moved.map(drop).map_err(|error| {
        tracing::warn!(%error, "putting photos in the trash failed");
        refused(Some(asked))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cameras_settings_read_as_it_writes_them() {
        let facts = Facts::of(&Details {
            taken: Some("2026-05-01T12:34:56".into()),
            make: Some("Canon".into()),
            model: Some("Canon EOS R5".into()),
            focal_length: Some(35.0),
            aperture: Some(2.8),
            exposure: Some(0.004),
            iso: Some(400),
            ..Details::default()
        });
        assert_eq!(facts.taken, "2026-05-01 12:34");
        assert_eq!(facts.camera, "Canon EOS R5");
        assert_eq!(facts.settings, "35 mm · f/2.8 · 1/250 s · ISO 400");
        assert_eq!(exposure(2.5), "2.5 s");
        assert!(facts.any() && !Facts::of(&Details::default()).any());
    }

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
