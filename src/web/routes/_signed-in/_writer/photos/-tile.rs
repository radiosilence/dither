//! A photo as a tile, wherever photos are shown together: opened in the
//! viewer, and chosen by the box on it. It follows its photo, and the bar of
//! one that is being made its progress, which is read from memory.

use askamastar::{Changes, Live, Part, view};
use axum::response::Result;
use koan_kit_web as kit;

use crate::db::{Photo, Status};
use crate::error::AppError;
use crate::jobs::Failure;
use crate::topics::Topic;
use crate::web::layout::wash_url;
use crate::web::paths::Copies;
use crate::web::routes::__root::Who;
use crate::web::routes::_signed_in::_writer::photos::id::Open;

/// What a tile is among, which is what the viewer goes through from it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Among {
    Library,
    Album(String),
    /// Chosen by a press, since the viewer shows nothing that is there.
    Trash,
}

#[view("_signed-in/_writer/photos/-tile.html")]
pub struct Tile {
    id: String,
    among: Among,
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
    /// Why there is nothing to show of it.
    failure: Option<Failure>,
}

impl Tile {
    pub fn new(p: Photo, among: Among, is_cover: bool, cx: &Who) -> Self {
        let making = p.status == Status::Processing;
        let progress = making.then(|| Progress::of(p.id.clone(), cx).into_live(cx));
        let words = crate::markdown::plain(&p.caption);
        Self {
            among,
            is_cover,
            thumb: Copies::Library.thumb(&p),
            wash: wash_url(&p, Copies::Library),
            animated: p.animated,
            length: (p.is_video() && p.ready()).then(|| crate::video::clock(p.seconds())),
            progress,
            failure: p.failure,
            captioned: !p.caption.is_empty(),
            label: if words.is_empty() { p.name } else { words },
            id: p.id,
        }
    }

    /// Where the viewer is read with it.
    fn open(&self) -> Option<String> {
        let open = Open::at(&self.id);
        match &self.among {
            Among::Library => Some(open.to_string()),
            Among::Album(album) => Some(open.album(album).to_string()),
            Among::Trash => None,
        }
    }
}

impl Part for Tile {
    /// The photo, what it is among, and whether it is marked as the album's
    /// cover, which the grid says.
    type Key = (String, Among, bool);
    type Cx = Who;

    fn key(&self) -> Self::Key {
        (self.id.clone(), self.among.clone(), self.is_cover)
    }

    async fn load((id, among, is_cover): Self::Key, cx: &Who) -> Result<Self> {
        cx.session.stands()?;
        let photo = cx.state.db.photo(cx.session.user_id, &id).await;
        let photo = photo
            .map_err(AppError::from)?
            .filter(|p| p.trashed_at.is_some() == (among == Among::Trash))
            .ok_or(AppError::NotFound)?;
        Ok(Self::new(photo, among, is_cover, cx))
    }

    fn changes((id, ..): Self::Key, cx: &Who) -> Changes {
        cx.state.db.topics().follow([Topic::Photo(id)])
    }
}

/// How far along the making of a photo is.
#[view("_signed-in/_writer/photos/-progress.html")]
pub struct Progress {
    id: String,
    /// In thousandths.
    done: u16,
}

impl Progress {
    fn of(id: String, cx: &Who) -> Self {
        let done = cx.state.uploads.jobs.progress(&id).unwrap_or(0);
        Self { id, done }
    }
}

impl Part for Progress {
    type Key = String;
    type Cx = Who;

    fn key(&self) -> String {
        self.id.clone()
    }

    async fn load(id: String, cx: &Who) -> Result<Self> {
        cx.session.stands()?;
        Ok(Self::of(id, cx))
    }

    fn changes(id: String, cx: &Who) -> Changes {
        cx.state.db.topics().follow([Topic::Progress(id)])
    }
}

crate::i18n::translated!(Tile);
