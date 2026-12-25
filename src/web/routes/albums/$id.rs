//! An album, at `/albums/<id>`, as its owner edits it: its title,
//! description and privacy saved as they are typed, its images ([`grid`]) to
//! add, order, choose, open in the viewer ([`viewer`]) and move ([`mover`]),
//! and deleting it ([`actions`]). It is live: the page follows what the album
//! says of itself, and the images, each of them, and what they come to are
//! parts that follow their own. What is being typed is the browser's (`keep`).
//! Selection and drag to reorder are the browser script's (`browser/app.ts`),
//! since they live in the browser.

use askamastar::{Action, Changes, Live, Page, Part, get, view};
use axum::Router;
use axum::extract::{FromRequestParts, OriginalUri, Path};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Redirect, Response, Result};
use koan_kit_web as kit;

use super::_grid::{self, Grid};
use crate::auth::session::Session;
use crate::db::{self, Card};
use crate::error::{AppError, AppResult};
use crate::topics::Topic;
use crate::web::layers::app_host_only;
use crate::web::layout::{Frame, Helpers as _, Name, human, wash_url};
use crate::web::routes::_signed_in::_writer::albums::id::{CoverChosen, Delete, mover};
use crate::web::routes::_signed_in::_writer::images::DeleteChosen;
use crate::web::routes::index::Albums;
use crate::web::{AppState, paths};

/// An album is not on the public domain.
pub fn layer(router: Router<AppState>, state: &AppState) -> Router<AppState> {
    router.layer(from_fn_with_state(state.clone(), app_host_only))
}

#[get("/albums/{id}")]
pub struct Album {
    id: String,
    /// How many of its images are drawn.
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
    /// The address its link shares.
    share: String,
    takes_videos: bool,
    /// The colours behind the page, its cover's.
    wash: Option<String>,
    grid: Live<Grid>,
    summary: Live<Summary>,
    foot: Live<Foot>,
    views: ViewCounts,
}

impl Edited {
    fn meta_url(&self) -> String {
        paths::album_meta(&self.id)
    }
    fn order_url(&self) -> String {
        paths::album_order(&self.id)
    }
    fn uploads_url(&self) -> String {
        paths::api_uploads(&self.id)
    }
}

/// How many images the album holds, what they take, and its hearts.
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
    type Cx = Editor;

    fn key(&self) -> String {
        self.album.clone()
    }

    async fn load(album: String, cx: &Editor) -> Result<Self> {
        Ok(Self::from(&cx.card(&album).await?))
    }

    fn changes(album: String, cx: &Editor) -> Changes {
        cx.state.db.topics().follow([Topic::Holds(album)])
    }
}

/// The album's foot: deleting it, asked with how many images go with it.
#[view("albums/$id/-foot.html")]
struct Foot {
    album: String,
    count: u64,
}

impl Foot {
    fn delete(&self) -> Action {
        Delete::at(&self.album)
    }
}

impl From<&Card> for Foot {
    fn from(card: &Card) -> Self {
        Self {
            album: card.album.id.clone(),
            count: card.count,
        }
    }
}

impl Part for Foot {
    type Key = String;
    type Cx = Editor;

    fn key(&self) -> String {
        self.album.clone()
    }

    async fn load(album: String, cx: &Editor) -> Result<Self> {
        Ok(Self::from(&cx.card(&album).await?))
    }

    fn changes(album: String, cx: &Editor) -> Changes {
        cx.state.db.topics().follow([Topic::Holds(album)])
    }
}

/// An image's or album's view counts, as its owner sees them.
#[view("albums/$id/-views.html")]
pub struct ViewCounts {
    recent: Line,
    all: Line,
    shared: Vec<(String, u64)>,
    referrers: Vec<(String, u64)>,
}

struct Line {
    views: u64,
    visitors: u64,
    size: String,
}

impl Line {
    fn new(t: crate::views::Totals) -> Self {
        Self {
            views: t.views,
            visitors: t.visitors,
            size: human(t.bytes),
        }
    }
}

crate::i18n::translated!(AlbumPage, Edited, Summary, Foot, ViewCounts);

/// The view counts of image or album `target`. Only its owner's pages draw
/// them.
pub async fn view_counts(state: &AppState, target: &str) -> AppResult<ViewCounts> {
    let since = crate::views::today() - crate::views::RECENT_DAYS + 1;
    let stats = state.db.view_stats(target, since).await?;
    Ok(ViewCounts {
        recent: Line::new(stats.recent),
        all: Line::new(stats.all),
        shared: stats.shared,
        referrers: stats.referrers,
    })
}

/// Album `id` if `owner`'s; not found otherwise, as if there were none.
pub async fn owned(state: &AppState, owner: &str, id: &str) -> AppResult<db::Album> {
    if !crate::id::valid(id) {
        return Err(AppError::NotFound);
    }
    match state.db.album(id).await? {
        Some(album) if album.owner == owner => Ok(album),
        _ => Err(AppError::NotFound),
    }
}

impl Page for Album {
    type Cx = Editor;
    type View = AlbumPage;

    async fn load(&self, cx: &Editor) -> Result<AlbumPage> {
        let Editor { state, session } = cx;
        session.stands()?;
        let frame = Frame::new(state, session, Name::Album);
        let card = state.db.card(&session.username, &self.id).await;
        let Some(card) = card.map_err(AppError::from)? else {
            return Ok(AlbumPage { frame, album: None });
        };
        let (summary, foot) = (Summary::from(&card), Foot::from(&card));
        let Card { album, cover, .. } = card;
        Ok(AlbumPage {
            frame: frame.wash(cover.as_ref()),
            album: Some(Edited {
                share: paths::absolute(&state.config.public_url, &paths::public_album(&album.id)),
                takes_videos: state.uploads.max_video_bytes().is_some(),
                wash: cover.as_ref().and_then(wash_url),
                grid: Grid::live((album.id.clone(), self.shown), cx).await?,
                summary: summary.into_live(cx),
                foot: foot.into_live(cx),
                views: view_counts(state, &album.id).await?,
                id: album.id,
                title: album.title,
                description: album.description,
                private: album.private,
                accepts_hearts: album.accepts_hearts,
            }),
        })
    }

    fn changes(&self, Editor { state, session }: &Editor) -> Changes {
        let album = Topic::Album(self.id.clone());
        state.db.topics().follow([album]).or(session.changed())
    }
}

/// The owner of the album at `/albums/<id>`, for whom its address is its
/// editor. That address is what a browser's bar shows, so it is what people
/// copy: anyone else is sent to the page its link shares, unless the album is
/// private. Someone not signed in whose browser has held a session, likely its
/// owner, goes to sign-in. A private or missing album is not found for someone
/// signed in, and sends anyone else to sign-in, which says nothing of whether
/// it exists. The app's own requests are answered with a status, never
/// redirected.
#[derive(Clone)]
pub struct Editor {
    pub state: AppState,
    pub session: Session,
}

impl Editor {
    /// Album `id`, if it is still theirs.
    async fn card(&self, id: &str) -> Result<Card> {
        self.session.stands()?;
        let card = self.state.db.card(&self.session.username, id).await;
        Ok(card.map_err(AppError::from)?.ok_or(AppError::NotFound)?)
    }
}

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
        let found = if crate::id::valid(&id) {
            state
                .db
                .album(&id)
                .await
                .map_err(|e| AppError::from(e).into_response())?
        } else {
            None
        };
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
        Err(match (session, found) {
            (Some(session), Some(album)) if album.owner == session.username => {
                return Ok(Self {
                    state: state.clone(),
                    session,
                });
            }
            (Some(session), None) if reopened => {
                return Ok(Self {
                    state: state.clone(),
                    session,
                });
            }
            (None, _) if app_request => StatusCode::UNAUTHORIZED.into_response(),
            (Some(_), _) if app_request => AppError::NotFound.into_response(),
            (None, _) if lapsed && page_load => sign_in(),
            (_, Some(album)) if !album.private => Redirect::to(&paths::absolute(
                &state.config.public_url,
                &paths::public_album(&album.id),
            ))
            .into_response(),
            (None, _) if page_load => sign_in(),
            (None, _) => StatusCode::UNAUTHORIZED.into_response(),
            (Some(_), _) => AppError::NotFound.into_response(),
        })
    }
}
