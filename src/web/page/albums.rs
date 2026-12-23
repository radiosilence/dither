//! Albums, at `/`: a person's albums, the place to drop images into a new
//! one, and what they add up to. It is live: it follows which albums there
//! are, and each card, and the usage line, what it says.

use askamastar::{Changes, Live, Page, Part, get, view};
use axum::extract::FromRequestParts;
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

#[get("/")]
pub(in crate::web) struct Albums {}

#[view("albums/page.html")]
pub(in crate::web) struct AlbumsPage {
    frame: Frame,
    broadcasts: bool,
    cards: Vec<Live<CardView>>,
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

crate::i18n::translated!(AlbumsPage, CardView, Usage);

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
        let cards = state.db.cards(&session.username).await;
        let cards = cards.map_err(AppError::from)?;
        let usage = db::Usage {
            albums: cards.len() as u64,
            images: cards.iter().map(|card| card.count).sum(),
            bytes: cards.iter().map(|card| card.bytes).sum(),
        };
        let cards = cards.into_iter();
        Ok(AlbumsPage {
            frame: Frame::new(state, session, Name::Albums),
            broadcasts: session.admin() && state.config.live.is_some(),
            cards: cards.map(|c| CardView::new(c).into_live(cx)).collect(),
            usage: Usage::from(usage).into_live(cx),
        })
    }

    fn changes(&self, Home { state, session }: &Home) -> Changes {
        let albums = Topic::Albums(session.username.clone());
        state.db.topics().follow([albums]).or(session.changed())
    }
}
