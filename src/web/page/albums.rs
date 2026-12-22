//! Albums, at `/`: a person's albums, the place to drop images into a new
//! one, and what they add up to. It is live: the cards and the usage line move
//! as uploads land.

use askama::Template;
use askama_datastar::Html;
use askamastar::{Changes, Page, get, view};
use axum::extract::FromRequestParts;
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Redirect, Response};
use koan_kit_web as kit;

use super::album::Album;
use crate::auth::session::Session;
use crate::db::Card;
use crate::error::AppResult;
use crate::web::layout::{Draw, Frame, Helpers as _, Name, human};
use crate::web::{AppState, changes, paths};

#[get("/")]
pub(in crate::web) struct Albums {}

#[view("albums/page.html")]
pub(in crate::web) struct AlbumsPage {
    frame: Frame,
    broadcasts: bool,
    list: Html,
    usage: Html,
}

impl AlbumsPage {
    fn max_label(&self) -> String {
        human(self.frame.shell.max_upload)
    }

    fn max_video_label(&self) -> String {
        self.frame.shell.max_video.map(human).unwrap_or_default()
    }
}

/// The albums, each a card leading to its page.
#[derive(Template)]
#[template(path = "albums/list.html")]
struct List {
    cards: Vec<CardView>,
}

/// What the albums add up to.
#[derive(Template)]
#[template(path = "albums/usage.html")]
struct Usage {
    albums: u64,
    images: u64,
    size: String,
}

crate::i18n::translated!(AlbumsPage, List, Usage);

/// An album as a card, or as a choice in the move dialog.
pub(in crate::web) struct CardView {
    pub(in crate::web) id: String,
    pub(in crate::web) href: String,
    pub(in crate::web) title: String,
    pub(in crate::web) count: u64,
    /// What its images take, when they take anything.
    pub(in crate::web) size: Option<String>,
    pub(in crate::web) cover: Option<String>,
    pub(in crate::web) private: bool,
}

impl CardView {
    pub(in crate::web) fn new(c: &Card) -> Self {
        Self {
            id: c.album.id.clone(),
            href: Album::at(&c.album.id).to_string(),
            title: c.album.title.clone(),
            count: c.count,
            size: (c.bytes > 0).then(|| human(c.bytes)),
            cover: c.cover.as_ref().map(|i| paths::thumb(&i.id)),
            private: c.album.private,
        }
    }
}

/// The list, and what the albums add up to.
async fn regions(state: &AppState, owner: &str) -> AppResult<(List, Usage)> {
    let cards = state.db.cards(owner).await?;
    let (images, bytes) = state.db.usage(owner).await?;
    let usage = Usage {
        albums: cards.len() as u64,
        images,
        size: human(bytes),
    };
    let list = List {
        cards: cards.iter().map(CardView::new).collect(),
    };
    Ok((list, usage))
}

/// Whose albums `/` shows. On the public domain it is a page that says
/// nothing, and someone who is not signed in is sent to do so.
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

    async fn load(&self, Home { state, session }: &Home) -> axum::response::Result<AlbumsPage> {
        let (list, usage) = regions(state, &session.username).await?;
        Ok(AlbumsPage {
            frame: Frame::new(state, session, Name::Albums),
            broadcasts: session.admin() && state.config.live.is_some(),
            list: list.draw(),
            usage: usage.draw(),
        })
    }

    fn changes(&self, Home { state, session }: &Home) -> Option<Changes> {
        Some(changes::pages(state, session, false))
    }
}
