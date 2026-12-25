//! The library, at `/library`: every photo in it, the newest first and a day
//! at a time, whether an album lists it or not. Photos are uploaded to it
//! here, opened in the viewer, and chosen to be put in an album or the trash.
//! It is live: the days follow which photos there are, and each tile its own.

use askama_datastar::Html;
use askamastar::{Address as _, Changes, Live, Page, Part, get, view};
use axum::response::Result;
use koan_kit_web as kit;

use crate::error::AppError;
use crate::topics::Topic;
use crate::web::layout::{Frame, Helpers as _, Name};
use crate::web::routes::__root::Who;
use crate::web::routes::_signed_in::_writer::cameras::Cameras;
use crate::web::routes::_signed_in::_writer::photos::_tile::{Among, Tile};
use crate::web::routes::_signed_in::_writer::photos::{Dialogs, TrashChosen, mover};
use crate::web::routes::_signed_in::_writer::trash::Trash;
use crate::web::routes::index::Usage;

/// Photos on the page as it opens, and how many more each time their end is
/// near.
const STEP: u32 = 180;

#[get("/library")]
pub struct Library {
    /// How many of its photos are drawn.
    #[default(STEP)]
    shown: u32,
}

#[view("_signed-in/_writer/library/page.html")]
pub struct LibraryPage {
    frame: Frame,
    takes_videos: bool,
    /// The server answers cameras that send photos by themselves.
    cameras: bool,
    days: Live<Days>,
    usage: Live<Usage>,
    dialogs: Dialogs,
}

#[view("_signed-in/_writer/library/-days.html")]
struct Days {
    shown: u32,
    days: Vec<Day>,
    /// The link to the page with more of them.
    more: Option<Html>,
}

/// The photos taken on one day, by their cameras' clocks.
struct Day {
    /// As `2026-05-01`.
    date: String,
    tiles: Vec<Live<Tile>>,
}

crate::i18n::translated!(LibraryPage, Days);

impl Part for Days {
    /// How many photos are drawn.
    type Key = u32;
    type Cx = Who;

    fn key(&self) -> u32 {
        self.shown
    }

    async fn load(shown: u32, cx: &Who) -> Result<Self> {
        let Who { state, session } = cx;
        session.stands()?;
        // One past the last says whether there are more.
        let ask = shown.saturating_add(1);
        let photos = state
            .db
            .library_photos(session.user_id, &session.library, None, ask);
        let mut photos = photos.await.map_err(AppError::from)?;
        let more = photos.len() > shown as usize;
        photos.truncate(shown as usize);
        let mut days: Vec<Day> = Vec::new();
        for photo in photos {
            let date = crate::details::date(photo.at);
            let tile = Tile::new(photo, Among::Library, false, cx).into_live(cx);
            match days.last_mut() {
                Some(day) if day.date == date => day.tiles.push(tile),
                _ => days.push(Day {
                    date,
                    tiles: vec![tile],
                }),
            }
        }
        let further = || Library::at().shown(shown.saturating_add(STEP));
        Ok(Self {
            more: more.then(|| further().more()),
            shown,
            days,
        })
    }

    fn changes(_: u32, Who { state, session }: &Who) -> Changes {
        let library = Topic::Library(session.library.clone());
        state.db.topics().follow([library])
    }
}

impl Page for Library {
    type Cx = Who;
    type View = LibraryPage;

    async fn load(&self, cx: &Who) -> Result<LibraryPage> {
        let Who { state, session } = cx;
        session.stands()?;
        Ok(LibraryPage {
            frame: Frame::new(state, session, Name::Library),
            takes_videos: state.uploads.max_video_bytes().is_some(),
            cameras: state.cameras.is_some(),
            days: Days::live(self.shown, cx).await?,
            usage: Usage::live((), cx).await?,
            dialogs: Dialogs { of: String::new() },
        })
    }

    fn changes(&self, cx: &Who) -> Changes {
        Changes::default().or(cx.session.changed())
    }
}
