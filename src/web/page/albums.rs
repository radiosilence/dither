//! Albums, at `/`: a library's albums, the place to drop photos into a new
//! one, and what they add up to. It is live: it follows which albums there
//! are, and each card, and the usage line, what it says. It opens with the
//! newest albums. The link to all of them brings the rest, a piece at a time,
//! and follows every album, since the cards it brings follow none.

use askama_datastar::Html;
use askamastar::{Address as _, Changes, Live, Page, Part, get, post, view};
use axum::Extension;
use axum::extract::{FromRequestParts, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Redirect, Response, Result};
use koan_kit_web as kit;

use super::Who;
use super::album::Album;
use crate::auth::session::Session;
use crate::db::{self, Card};
use crate::error::AppError;
use crate::topics::Topic;
use crate::web::AppState;
use crate::web::layout::{Frame, Helpers as _, Name, human};
use crate::web::paths::{self, Copies};

/// Albums in a piece of the list, of which the page opens with one: more than
/// a large window shows. Each is a grid of its own, so this divides by every
/// number of columns that `.albums` has.
const PIECE: usize = 60;

#[get("/")]
pub(in crate::web) struct Albums {
    /// Whether all of them are drawn at once, however many.
    whole: bool,
}

/// Making an album.
#[post("/albums")]
pub(in crate::web) struct New {}

#[view("albums/page.html")]
pub(in crate::web) struct AlbumsPage {
    frame: Frame,
    broadcasts: bool,
    first: Vec<Live<CardView>>,
    /// The others, where all are drawn at once.
    rest: Vec<Live<CardView>>,
    all: Option<Live<All>>,
    usage: Live<Usage>,
}

/// An album as a card leading to its page. The move dialog offers one as a
/// choice.
#[view("albums/card.html")]
pub(in crate::web) struct CardView {
    pub(in crate::web) id: String,
    pub(in crate::web) title: String,
    pub(in crate::web) count: u64,
    /// What its photos take, when they take anything.
    pub(in crate::web) size: Option<String>,
    pub(in crate::web) cover: Option<String>,
    pub(in crate::web) private: bool,
}

impl CardView {
    pub(in crate::web) fn new(c: Card) -> Self {
        Self {
            id: c.album.id,
            title: c.album.title,
            count: c.count,
            size: (c.bytes > 0).then(|| human(c.bytes)),
            cover: c.cover.map(|p| Copies::Library.thumb(&p)),
            private: c.album.private,
        }
    }
}

impl Part for CardView {
    type Key = String;
    type Cx = Who;

    fn key(&self) -> String {
        self.id.clone()
    }

    async fn load(id: String, Who { state, session }: &Who) -> Result<Self> {
        session.stands()?;
        let card = state.db.card(session.user_id, &id).await;
        let card = card.map_err(AppError::from)?.ok_or(AppError::NotFound)?;
        Ok(Self::new(card))
    }

    fn changes(id: String, Who { state, .. }: &Who) -> Changes {
        let topics = state.db.topics();
        topics.follow([Topic::Album(id.clone()), Topic::Holds(id)])
    }
}

/// The link to all of the albums, where there are more than the page opens
/// with.
#[view("albums/all.html")]
struct All {
    count: u64,
    link: Option<Html>,
}

impl All {
    /// `change` is the library's latest, which any card changing moves.
    fn of(usage: &db::Usage, change: i64) -> Self {
        let link =
            (usage.albums > PIECE as u64).then(|| Albums::at().whole(true).rest("rest", change));
        Self {
            count: usage.albums,
            link,
        }
    }
}

impl Part for All {
    type Key = ();
    type Cx = Who;

    fn key(&self) {}

    async fn load((): (), Who { state, session }: &Who) -> Result<Self> {
        session.stands()?;
        // Before the count, so that a change between is one more to come.
        let change = latest(state, session).await?;
        let usage = state.db.usage(session.user_id, &session.library).await;
        Ok(Self::of(&usage.map_err(AppError::from)?, change))
    }

    fn changes((): (), Who { state, session }: &Who) -> Changes {
        let cards = Topic::Cards(session.library.clone());
        state.db.topics().follow([cards])
    }
}

/// The number of the library's latest change.
async fn latest(state: &AppState, session: &Session) -> Result<i64> {
    let change = state.db.change(session.user_id, &session.library).await;
    Ok(change.map_err(AppError::from)?.unwrap_or_default())
}

/// What the library adds up to.
#[view("albums/usage.html")]
pub(super) struct Usage {
    albums: u64,
    photos: u64,
    size: String,
}

impl From<db::Usage> for Usage {
    fn from(usage: db::Usage) -> Self {
        Self {
            albums: usage.albums,
            photos: usage.photos,
            size: human(usage.bytes),
        }
    }
}

impl Part for Usage {
    type Key = ();
    type Cx = Who;

    fn key(&self) {}

    async fn load((): (), Who { state, session }: &Who) -> Result<Self> {
        session.stands()?;
        let usage = state.db.usage(session.user_id, &session.library).await;
        Ok(usage.map_err(AppError::from)?.into())
    }

    fn changes((): (), Who { state, session }: &Who) -> Changes {
        let library = || session.library.clone();
        let topics = state.db.topics();
        topics.follow([Topic::Albums(library()), Topic::Usage(library())])
    }
}

crate::i18n::translated!(AlbumsPage, CardView, All, Usage);

/// Whose library `/` shows. On the public domain it is a page that says
/// nothing, and someone who is not signed in is sent to do so.
pub(in crate::web) struct Home(Who);

impl FromRequestParts<AppState> for Home {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        if crate::web::client::on_public_host(&state.config, &parts.headers) {
            return Err(crate::web::public::pages::landing().await);
        }
        match crate::auth::extract::current(state, &parts.headers).await {
            Some(session) => Ok(Self(Who {
                state: state.clone(),
                session,
            })),
            None if crate::auth::extract::is_page_load(&parts.headers) => {
                Err(Redirect::to(paths::LOGIN).into_response())
            }
            None => Err(StatusCode::UNAUTHORIZED.into_response()),
        }
    }
}

impl Page for Albums {
    type Cx = Home;
    type View = AlbumsPage;

    async fn load(&self, Home(cx): &Home) -> Result<AlbumsPage> {
        let Who { state, session } = cx;
        session.stands()?;
        let change = latest(state, session).await?;
        let limit = if self.whole { u32::MAX } else { PIECE as u32 };
        let cards = state
            .db
            .first_cards(session.user_id, &session.library, limit)
            .await;
        let cards = cards.map_err(AppError::from)?.into_iter();
        let mut cards = cards.map(|c| CardView::new(c).into_live(cx));
        let usage = state.db.usage(session.user_id, &session.library).await;
        let usage = usage.map_err(AppError::from)?;
        Ok(AlbumsPage {
            frame: Frame::new(state, session, Name::Albums),
            broadcasts: session.admin() && state.config.live.is_some(),
            first: cards.by_ref().take(PIECE).collect(),
            rest: cards.collect(),
            all: (!self.whole).then(|| All::of(&usage, change).into_live(cx)),
            usage: Usage::from(usage).into_live(cx),
        })
    }

    fn changes(&self, Home(Who { state, session }): &Home) -> Changes {
        let albums = Topic::Albums(session.library.clone());
        state.db.topics().follow([albums]).or(session.changed())
    }
}

/// Leads to the album made, untitled and empty.
pub(in crate::web) async fn create(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    _: New,
) -> Result<Redirect> {
    let (who, library) = (session.user_id, &session.library);
    let album = state.db.create_album(who, library, None, "").await;
    let album = album.map_err(AppError::from)?.ok_or(AppError::NotFound)?;
    Ok(Album::at(&album.id).redirect())
}
