//! Albums, at `/`: a person's albums, the place to drop images into a new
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

use super::album::Album;
use crate::auth::session::Session;
use crate::db::{self, Card};
use crate::error::AppError;
use crate::topics::Topic;
use crate::web::layout::{Frame, Helpers as _, Name, human};
use crate::web::{AppState, paths};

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

impl AlbumsPage {
    fn max_label(&self) -> String {
        human(self.frame.shell.max_upload)
    }

    fn max_video_label(&self) -> String {
        self.frame.shell.max_video.map(human).unwrap_or_default()
    }
}

/// An album as a card leading to its page. The move dialog offers one as a
/// choice.
#[view("albums/card.html")]
pub(in crate::web) struct CardView {
    pub(in crate::web) id: String,
    pub(in crate::web) title: String,
    pub(in crate::web) count: u64,
    /// What its images take, when they take anything.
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
            cover: c.cover.map(|i| paths::thumb(&i.id)),
            private: c.album.private,
        }
    }
}

impl Part for CardView {
    type Key = String;
    type Cx = Home;

    fn key(&self) -> String {
        self.id.clone()
    }

    async fn load(id: String, Home { state, session }: &Home) -> Result<Self> {
        session.stands()?;
        let card = state.db.card(&session.username, &id).await;
        let card = card.map_err(AppError::from)?.ok_or(AppError::NotFound)?;
        Ok(Self::new(card))
    }

    fn changes(id: String, Home { state, .. }: &Home) -> Changes {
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
    fn of(usage: &db::Usage, Home { state, session }: &Home) -> Self {
        let link = (usage.albums > PIECE as u64).then(|| {
            let version = state.db.seen(&session.username);
            Albums::at().whole(true).rest("rest", version)
        });
        Self {
            count: usage.albums,
            link,
        }
    }
}

impl Part for All {
    type Key = ();
    type Cx = Home;

    fn key(&self) {}

    async fn load((): (), cx: &Home) -> Result<Self> {
        cx.session.stands()?;
        let usage = cx.state.db.usage(&cx.session.username).await;
        Ok(Self::of(&usage.map_err(AppError::from)?, cx))
    }

    fn changes((): (), Home { state, session }: &Home) -> Changes {
        let cards = Topic::Cards(session.username.clone());
        state.db.topics().follow([cards])
    }
}

/// What the albums add up to.
#[view("albums/usage.html")]
struct Usage {
    albums: u64,
    images: u64,
    size: String,
}

impl From<db::Usage> for Usage {
    fn from(usage: db::Usage) -> Self {
        Self {
            albums: usage.albums,
            images: usage.images,
            size: human(usage.bytes),
        }
    }
}

impl Part for Usage {
    type Key = ();
    type Cx = Home;

    fn key(&self) {}

    async fn load((): (), Home { state, session }: &Home) -> Result<Self> {
        session.stands()?;
        let usage = state.db.usage(&session.username).await;
        Ok(usage.map_err(AppError::from)?.into())
    }

    fn changes((): (), Home { state, session }: &Home) -> Changes {
        let owner = || session.username.clone();
        let topics = state.db.topics();
        topics.follow([Topic::Albums(owner()), Topic::Usage(owner())])
    }
}

crate::i18n::translated!(AlbumsPage, CardView, All, Usage);

/// Whose albums `/` shows. On the public domain it is a page that says
/// nothing, and someone who is not signed in is sent to do so.
#[derive(Clone)]
pub(in crate::web) struct Home {
    state: AppState,
    session: Session,
}

impl FromRequestParts<AppState> for Home {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        if crate::web::client::on_public_host(&state.config, &parts.headers) {
            return Err(crate::web::public::pages::landing().await);
        }
        match crate::auth::extract::current(state, &parts.headers).await {
            Some(session) => Ok(Self {
                state: state.clone(),
                session,
            }),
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

    async fn load(&self, cx: &Home) -> Result<AlbumsPage> {
        let Home { state, session } = cx;
        session.stands()?;
        let limit = if self.whole { u32::MAX } else { PIECE as u32 };
        let cards = state.db.first_cards(&session.username, limit).await;
        let cards = cards.map_err(AppError::from)?.into_iter();
        let mut cards = cards.map(|c| CardView::new(c).into_live(cx));
        let usage = state.db.usage(&session.username).await;
        let usage = usage.map_err(AppError::from)?;
        Ok(AlbumsPage {
            frame: Frame::new(state, session, Name::Albums),
            broadcasts: session.admin() && state.config.live.is_some(),
            first: cards.by_ref().take(PIECE).collect(),
            rest: cards.collect(),
            all: (!self.whole).then(|| All::of(&usage, cx).into_live(cx)),
            usage: Usage::from(usage).into_live(cx),
        })
    }

    fn changes(&self, Home { state, session }: &Home) -> Changes {
        let albums = Topic::Albums(session.username.clone());
        state.db.topics().follow([albums]).or(session.changed())
    }
}

/// Leads to the album made, untitled and empty.
pub(in crate::web) async fn create(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    _: New,
) -> Result<Redirect> {
    let album = state.db.create_album(&session.username, "").await;
    Ok(Album::at(&album.map_err(AppError::from)?.id).redirect())
}
