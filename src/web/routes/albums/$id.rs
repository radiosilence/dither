//! An album, at `/albums/<id>`, as those in its library edit it: its title,
//! description and privacy saved as they are typed, what it is shared by, its
//! photos ([`_grid`]) to add, order, choose, open in the viewer and put in
//! another, and deleting it. It is live: the page follows what
//! the album says of itself, and the photos, each of them, and what they come
//! to are parts that follow their own. What is being typed is the browser's
//! (`keep`). Selection and drag to reorder are the browser script's
//! (`browser/app.ts`), since they live in the browser.

use askamastar::{Action, Changes, Live, Page, Part, get, view};
use axum::Router;
use axum::extract::{FromRequestParts, OriginalUri, Path};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Redirect, Response, Result};
use koan_kit_web as kit;

use super::_grid::{self, Grid};
use crate::db::{Card, Target};
use crate::error::AppError;
use crate::topics::Topic;
use crate::web::AppState;
use crate::web::layers::app_host_only;
use crate::web::layout::{Frame, Helpers as _, Name, human, wash_url};
use crate::web::paths::{self, Copies};
use crate::web::routes::__root::Who;
use crate::web::routes::_signed_in::_writer::albums::id::{CoverChosen, Delete, RemoveChosen};
use crate::web::routes::_signed_in::_writer::photos::{Dialogs, TrashChosen, mover};
use crate::web::routes::_signed_in::_writer::shares::id::{Shares, ViewCounts, view_counts};
use crate::web::routes::index::Albums;

/// An album is not on the public domain.
pub fn layer(router: Router<AppState>, state: &AppState) -> Router<AppState> {
    router.layer(from_fn_with_state(state.clone(), app_host_only))
}

#[get("/albums/{id}")]
pub struct Album {
    id: String,
    /// How many of its photos are drawn.
    #[default(_grid::STEP)]
    shown: u32,
}

#[view("albums/$id/page.html")]
pub struct AlbumPage {
    frame: Frame,
    /// None once it has been deleted, here or elsewhere, while its page is
    /// open.
    album: Option<Edited>,
}

impl AlbumPage {
    fn title(&self) -> &str {
        self.album.as_ref().map_or("", |album| &album.title)
    }
}

#[view("albums/$id/-edited.html")]
struct Edited {
    id: String,
    title: String,
    description: String,
    private: bool,
    accepts_hearts: bool,
    shares: Shares,
    takes_videos: bool,
    /// The colours behind the page, its cover's.
    wash: Option<String>,
    grid: Live<Grid>,
    summary: Live<Summary>,
    foot: Foot,
    views: ViewCounts,
    dialogs: Dialogs,
}

impl Edited {
    fn meta_url(&self) -> String {
        paths::album_meta(&self.id)
    }
    fn order_url(&self) -> String {
        paths::album_order(&self.id)
    }
}

/// How many photos the album holds, what they take, and its hearts.
#[view("albums/$id/-summary.html")]
struct Summary {
    album: String,
    hearts: i64,
    count: u64,
    size: Option<String>,
}

impl From<&Card> for Summary {
    fn from(card: &Card) -> Self {
        Self {
            album: card.album.id.clone(),
            hearts: card.album.hearts,
            count: card.count,
            size: (card.bytes > 0).then(|| human(card.bytes)),
        }
    }
}

impl Part for Summary {
    type Key = String;
    type Cx = Who;

    fn key(&self) -> String {
        self.album.clone()
    }

    async fn load(album: String, cx: &Who) -> Result<Self> {
        Ok(Self::from(&card(cx, &album).await?))
    }

    fn changes(album: String, cx: &Who) -> Changes {
        cx.state.db.topics().follow([Topic::Holds(album)])
    }
}

/// The album's foot: deleting it.
#[view("albums/$id/-foot.html")]
struct Foot {
    album: String,
}

impl Foot {
    fn delete(&self) -> Action {
        Delete::at(&self.album)
    }
}

crate::i18n::translated!(AlbumPage, Edited, Summary, Foot);

/// Album `id`, for as long as its page's reader is in its library.
async fn card(Who { state, session }: &Who, id: &str) -> Result<Card> {
    session.stands()?;
    let card = state.db.card(session.user_id, id).await;
    Ok(card.map_err(AppError::from)?.ok_or(AppError::NotFound)?)
}

impl Page for Album {
    type Cx = Editor;
    type View = AlbumPage;

    async fn load(&self, Editor(cx): &Editor) -> Result<AlbumPage> {
        let Who { state, session } = cx;
        session.stands()?;
        let frame = Frame::new(state, session, Name::Album);
        let card = state.db.card(session.user_id, &self.id).await;
        let Some(card) = card.map_err(AppError::from)? else {
            return Ok(AlbumPage { frame, album: None });
        };
        let summary = Summary::from(&card);
        let Card { album, cover, .. } = card;
        let of = || Target::Album(album.id.clone());
        Ok(AlbumPage {
            frame: frame.wash(cover.as_ref()),
            album: Some(Edited {
                shares: Shares::of_album(state, session, &album.id).await?,
                takes_videos: state.uploads.max_video_bytes().is_some(),
                wash: cover.as_ref().and_then(|p| wash_url(p, Copies::Library)),
                grid: Grid::live((album.id.clone(), self.shown), cx).await?,
                summary: summary.into_live(cx),
                foot: Foot {
                    album: album.id.clone(),
                },
                views: view_counts(state, session, of()).await?,
                dialogs: Dialogs {
                    of: album.id.clone(),
                },
                id: album.id,
                title: album.title,
                description: album.description,
                private: album.private,
                accepts_hearts: album.accepts_hearts,
            }),
        })
    }

    fn changes(&self, Editor(Who { state, session }): &Editor) -> Changes {
        let album = Topic::Album(self.id.clone());
        state.db.topics().follow([album]).or(session.changed())
    }
}

/// Someone in the library of the album at `/albums/<id>`, for whom its
/// address is its editor. That address is what a browser's bar shows, so it is
/// what people copy: anyone else is sent to the page its link shares, unless
/// the album is private or has none. Someone not signed in whose browser has
/// held a session, likely its owner, goes to sign-in. A private or missing
/// album is not found for someone signed in, and sends anyone else to sign-in,
/// which says nothing of whether it exists. The app's own requests are
/// answered with a status, never redirected.
pub struct Editor(Who);

impl FromRequestParts<AppState> for Editor {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> std::result::Result<Self, Response> {
        let Path(id) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        let OriginalUri(uri) = OriginalUri::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        let headers = &parts.headers;
        let session = crate::auth::extract::current(state, headers).await;
        let failed = |e| AppError::from(e).into_response();
        let theirs = match &session {
            Some(session) => state.db.album(session.user_id, &id).await,
            None => Ok(None),
        };
        let theirs = theirs.map_err(failed)?.is_some();
        let page_load = crate::auth::extract::is_page_load(headers);
        // The app's own requests, which a redirect would swap a page into. A
        // link preview's fetcher may not ask for HTML, so this is not
        // `!page_load`.
        let app_request = askama_datastar::is_datastar(headers) || headers.contains_key("x-dither");
        // An open page's stream, opened again: the album was theirs as the
        // page loaded, and the page says so if it has gone.
        let reopened =
            askama_datastar::is_datastar(headers) && headers.contains_key("last-event-id");
        let lapsed = crate::auth::cookie::session_id(headers).is_some();
        let sign_in =
            || Redirect::to(&paths::login_next(&askama_datastar::address(&uri))).into_response();
        let session = match session {
            Some(session) if theirs || reopened => {
                return Ok(Self(Who {
                    state: state.clone(),
                    session,
                }));
            }
            session => session,
        };
        if app_request {
            return Err(match session {
                Some(_) => AppError::NotFound.into_response(),
                None => StatusCode::UNAUTHORIZED.into_response(),
            });
        }
        if session.is_none() && lapsed && page_load {
            return Err(sign_in());
        }
        if let Some(share) = state.db.address(&id).await.map_err(failed)? {
            let to = paths::absolute(&state.config.public_url, &paths::shared_album(&share));
            return Err(Redirect::to(&to).into_response());
        }
        Err(match session {
            None if page_load => sign_in(),
            None => StatusCode::UNAUTHORIZED.into_response(),
            Some(_) => AppError::NotFound.into_response(),
        })
    }
}
