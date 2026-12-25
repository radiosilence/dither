//! The album's images as tiles to open, choose and drag. The grid follows
//! which images there are and in what order, each tile its image, and the bar
//! of one that is being made its progress, which is read from memory. It has
//! the first of them and grows as it is scrolled, as Albums does.

use askama_datastar::Html;
use askamastar::{Address as _, Changes, Live, Part, view};
use axum::response::Result;
use koan_kit_web as kit;

use super::{Album, Editor, owned};
use crate::db::{Image, Status};
use crate::error::AppError;
use crate::jobs::Failure;
use crate::topics::Topic;
use crate::web::layout::wash_url;
use crate::web::paths;
use crate::web::routes::_signed_in::_writer::images::id as viewer;

/// Images on the page as it opens, and how many more each time their end is
/// near.
pub const STEP: u32 = 120;

#[view("albums/$id/-grid.html")]
pub struct Grid {
    album: String,
    shown: u32,
    tiles: Vec<Live<Tile>>,
    /// The link to the page with more of them.
    more: Option<Html>,
}

impl Part for Grid {
    /// The album, and how many of its images are drawn.
    type Key = (String, u32);
    type Cx = Editor;

    fn key(&self) -> (String, u32) {
        (self.album.clone(), self.shown)
    }

    async fn load((album, shown): (String, u32), cx: &Editor) -> Result<Self> {
        let Editor { state, session } = cx;
        session.stands()?;
        let album = owned(state, &session.username, &album).await?;
        // One past the last says whether there are more.
        let images = state.db.first_images(&album.id, shown.saturating_add(1));
        let mut images = images.await.map_err(AppError::from)?;
        let more = images.len() > shown as usize;
        images.truncate(shown as usize);
        let first = || images.first().map(|image| image.id.clone());
        let cover = album.cover.or_else(first).unwrap_or_default();
        let tile = |image: Image| {
            let is_cover = image.id == cover;
            Tile::new(image, is_cover, cx).into_live(cx)
        };
        let further = || Album::at(&album.id).shown(shown.saturating_add(STEP));
        Ok(Self {
            more: more.then(|| further().more()),
            tiles: images.into_iter().map(tile).collect(),
            shown,
            album: album.id,
        })
    }

    fn changes((album, _): (String, u32), cx: &Editor) -> Changes {
        cx.state.db.topics().follow([Topic::Images(album)])
    }
}

#[view("albums/$id/-tile.html")]
struct Tile {
    id: String,
    is_cover: bool,
    thumb: String,
    wash: Option<String>,
    animated: bool,
    captioned: bool,
    label: String,
    /// A video's length.
    length: Option<String>,
    /// One that is being made.
    progress: Option<Live<Progress>>,
    /// Why it could not be made.
    failure: Option<Failure>,
}

impl Tile {
    fn new(image: Image, is_cover: bool, cx: &Editor) -> Self {
        let making = image.status == Status::Processing;
        let progress = making.then(|| Progress::of(image.id.clone(), cx).into_live(cx));
        let words = crate::markdown::plain(&image.caption);
        Self {
            is_cover,
            thumb: paths::thumb(&image.id),
            wash: wash_url(&image),
            animated: image.animated,
            length: (image.is_video() && image.ready())
                .then(|| crate::video::clock(image.seconds())),
            progress,
            failure: image.failure,
            captioned: !image.caption.is_empty(),
            label: if words.is_empty() { image.name } else { words },
            id: image.id,
        }
    }
}

impl Part for Tile {
    /// The image, and whether it is marked as the album's cover, which the
    /// grid says.
    type Key = (String, bool);
    type Cx = Editor;

    fn key(&self) -> (String, bool) {
        (self.id.clone(), self.is_cover)
    }

    async fn load((id, is_cover): (String, bool), cx: &Editor) -> Result<Self> {
        let Editor { state, session } = cx;
        session.stands()?;
        let image = state.db.image(&id).await.map_err(AppError::from)?;
        let theirs = image.filter(|(_, album)| album.owner == session.username);
        let (image, _) = theirs.ok_or(AppError::NotFound)?;
        Ok(Self::new(image, is_cover, cx))
    }

    fn changes((id, _): (String, bool), cx: &Editor) -> Changes {
        cx.state.db.topics().follow([Topic::Image(id)])
    }
}

/// How far along the making of an image is.
#[view("albums/$id/-progress.html")]
struct Progress {
    id: String,
    /// In thousandths.
    done: u16,
}

impl Progress {
    fn of(id: String, cx: &Editor) -> Self {
        let done = cx.state.uploads.jobs.progress(&id).unwrap_or(0);
        Self { id, done }
    }
}

impl Part for Progress {
    type Key = String;
    type Cx = Editor;

    fn key(&self) -> String {
        self.id.clone()
    }

    async fn load(id: String, cx: &Editor) -> Result<Self> {
        cx.session.stands()?;
        Ok(Self::of(id, cx))
    }

    fn changes(id: String, cx: &Editor) -> Changes {
        cx.state.db.topics().follow([Topic::Progress(id)])
    }
}

crate::i18n::translated!(Grid, Tile);
