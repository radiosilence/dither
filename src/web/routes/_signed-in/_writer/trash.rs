//! The trash, at `/trash`: photos on their way out, which no album and no
//! link shows. They are put back where they were, or deleted for good, which
//! happens by itself thirty days after they were put here.

use askamastar::{Changes, Live, Page, Part, get, post, view};
use axum::Extension;
use axum::extract::State;
use axum::response::{Response, Result};
use koan_kit_web as kit;

use crate::auth::session::Session;
use crate::error::AppError;
use crate::topics::Topic;
use crate::web::AppState;
use crate::web::layout::{Frame, Helpers as _, Name};
use crate::web::routes::__root::Who;
use crate::web::routes::_signed_in::_writer::library::Library;
use crate::web::routes::_signed_in::_writer::photos::_tile::{Among, Tile};
use crate::web::routes::_signed_in::_writer::photos::{Failed, done, refused};

/// Photos on the page: the last put there. The others come as these go.
const SHOWN: u32 = 600;

#[get("/trash")]
pub struct Trash {}

/// Putting the photos ticked back where they were.
#[post("/trash/restore")]
pub struct Restore {
    ids: Vec<String>,
}

/// Deleting the photos ticked for good.
#[post("/trash/delete")]
pub struct Purge {
    ids: Vec<String>,
}

#[view("_signed-in/_writer/trash/page.html")]
pub struct TrashPage {
    frame: Frame,
    grid: Live<Grid>,
}

#[view("_signed-in/_writer/trash/-grid.html")]
struct Grid {
    tiles: Vec<Live<Tile>>,
}

crate::i18n::translated!(TrashPage, Grid);

impl Part for Grid {
    type Key = ();
    type Cx = Who;

    fn key(&self) {}

    async fn load((): (), cx: &Who) -> Result<Self> {
        let Who { state, session } = cx;
        session.stands()?;
        let photos = state
            .db
            .trashed(session.user_id, &session.library, SHOWN)
            .await
            .map_err(AppError::from)?;
        let tile = |photo| Tile::new(photo, Among::Trash, false, cx).into_live(cx);
        Ok(Self {
            tiles: photos.into_iter().map(tile).collect(),
        })
    }

    fn changes((): (), Who { state, session }: &Who) -> Changes {
        let library = Topic::Library(session.library.clone());
        state.db.topics().follow([library])
    }
}

impl Page for Trash {
    type Cx = Who;
    type View = TrashPage;

    async fn load(&self, cx: &Who) -> Result<TrashPage> {
        let Who { state, session } = cx;
        session.stands()?;
        Ok(TrashPage {
            frame: Frame::new(state, session, Name::Trash),
            grid: Grid::live((), cx).await?,
        })
    }

    fn changes(&self, cx: &Who) -> Changes {
        Changes::default().or(cx.session.changed())
    }
}

pub async fn restore(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Restore { ids }: Restore,
) -> Result<Response> {
    let restored = state.db.trash(session.user_id, ids, false).await;
    restored.map_err(AppError::from)?;
    Ok(askama_datastar::events([done().into()]))
}

/// The page loses them as they go, before the last of their files has gone.
pub async fn purge(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Purge { ids }: Purge,
) -> Result<Response, Failed> {
    let asked = ids.len() as u64;
    let purged = state.db.purge(session.user_id, ids).await;
    let (photos, files) = purged.map_err(|error| {
        tracing::warn!(%error, "deleting photos failed");
        refused(Some(asked))
    })?;
    tracing::info!(photos = photos.len(), "photos deleted for good");
    crate::store::discard(&state.store, &state.db, files).await;
    Ok(askama_datastar::events([done().into()]))
}
