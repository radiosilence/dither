//! An album, at `/albums/<id>`, as its owner edits it: its title,
//! description and privacy saved as they are typed, its images to add,
//! order, choose, open in the viewer ([`viewer`]) and move ([`mover`]), and
//! deleting it. It is live: a tile is added as its upload lands, and a video's
//! bar moves as it is made. What is being typed is the browser's (`keep`).
//! Selection and drag to reorder are the browser script's (`browser/app.ts`),
//! since they live in the browser.

pub(in crate::web) mod mover;
pub(in crate::web) mod viewer;

use askama::Template;
use askama_datastar::Html;
use askamastar::{Action, Changes, Page, View, get, post, view};
use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequestParts, OriginalUri, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Json};
use koan_kit_web as kit;

use super::albums::Albums;
use crate::auth::session::Session;
use crate::db::{AlbumEdit, Image, Status, TEXT_MAX, TITLE_MAX, cut};
use crate::error::{AppError, AppResult};
use crate::jobs::Failure;
use crate::web::layout::{Draw, Frame, Helpers as _, Name, human, wash_url};
use crate::web::{AppState, changes, paths};

#[get("/albums/{id}")]
pub(in crate::web) struct Album {
    id: String,
}

/// Making the one image ticked in the selection the album's cover.
#[post("/albums/{id}/cover")]
pub(in crate::web) struct CoverChosen {
    id: String,
    #[default(Vec::new())]
    ids: Vec<String>,
}

/// Making `image` the album's cover, from the viewer.
#[post("/albums/{id}/cover/{image}")]
pub(in crate::web) struct Cover {
    id: String,
    image: String,
}

#[post("/albums/{id}/delete")]
pub(in crate::web) struct Delete {
    id: String,
}

/// Deleting the images ticked in the selection.
#[post("/images/delete")]
pub(in crate::web) struct DeleteChosen {
    #[default(Vec::new())]
    ids: Vec<String>,
}

/// Deleting one image, from the viewer.
#[post("/images/{id}/delete")]
pub(in crate::web) struct DeleteImage {
    id: String,
}

/// What the page draws: the album, or that it has been deleted meanwhile.
pub(in crate::web) enum AlbumView {
    Album(Box<AlbumPage>),
    Deleted(Box<Deleted>),
}

impl View for AlbumView {
    fn draw(&self) -> askama::Result<String> {
        match self {
            AlbumView::Album(page) => View::draw(page.as_ref()),
            AlbumView::Deleted(page) => View::draw(page.as_ref()),
        }
    }
}

#[view("album/page.html")]
pub(in crate::web) struct AlbumPage {
    frame: Frame,
    id: String,
    title: String,
    description: String,
    private: bool,
    accepts_hearts: bool,
    /// The address its link shares.
    share: String,
    grid: Html,
    summary: Html,
    foot: Html,
    views: Html,
}

impl AlbumPage {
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

/// The album's images as tiles to open, choose and drag.
#[derive(Template)]
#[template(path = "album/grid.html")]
struct Grid {
    cover: String,
    /// The colours behind the album, its cover's.
    wash: Option<String>,
    tiles: Vec<Tile>,
}

impl Grid {
    fn meter(&self, id: &str, done: &u16) -> kit::Meter<'static> {
        progress(id, *done)
    }
}

/// A video's progress on its tile, in thousandths. Its `id` has it sent alone
/// as it moves.
fn progress(id: &str, done: u16) -> kit::Meter<'static> {
    kit::Meter::new(done, 1000).id(format!("vp-{id}"))
}

struct Tile {
    id: String,
    thumb: String,
    wash: Option<String>,
    view: String,
    animated: bool,
    captioned: bool,
    label: String,
    /// A video's length.
    length: Option<String>,
    /// A video being made: thousandths done.
    progress: Option<u16>,
    /// Why a video could not be made.
    failure: Option<Failure>,
}

impl Tile {
    fn new(i: &Image, jobs: &crate::jobs::Hub) -> Self {
        Self {
            id: i.id.clone(),
            thumb: paths::thumb(&i.id),
            wash: wash_url(i),
            view: viewer::Open::at(&i.id).to_string(),
            animated: i.animated,
            length: (i.is_video() && i.ready()).then(|| crate::video::clock(i.seconds())),
            progress: (i.status == Status::Processing).then(|| jobs.progress(&i.id).unwrap_or(0)),
            failure: i.failure,
            captioned: !i.caption.is_empty(),
            label: Some(crate::markdown::plain(&i.caption))
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| i.name.clone()),
        }
    }
}

/// How many images the album holds, and what they take.
#[derive(Template)]
#[template(path = "album/summary.html")]
struct Summary {
    hearts: i64,
    count: u64,
    size: Option<String>,
}

/// The album's foot: deleting it, asked with how many images go with it.
#[derive(Template)]
#[template(path = "album/foot.html")]
struct Foot {
    id: String,
    count: u64,
}

impl Foot {
    fn delete(&self) -> Action {
        Delete::at(&self.id)
    }
}

/// An album deleted elsewhere while its page is open.
#[view("album/deleted.html")]
pub(in crate::web) struct Deleted {
    frame: Frame,
}

/// Why a change asked for in the page's question failed, as markup for
/// `kit::Confirm::error`.
#[derive(Template)]
#[template(path = "album/failed.html")]
struct Refused {
    /// Deleting this many images; else the album.
    images: Option<u64>,
}

/// An image's or album's view counts, as its owner sees them.
#[derive(Template)]
#[template(path = "album/views.html")]
pub(in crate::web) struct ViewCounts {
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

crate::i18n::translated!(AlbumPage, Grid, Summary, Foot, Deleted, Refused, ViewCounts);

/// The view counts of image or album `target`. Only its owner's pages draw
/// them.
pub(in crate::web) async fn view_counts(state: &AppState, target: &str) -> AppResult<ViewCounts> {
    let since = crate::views::today() - crate::views::RECENT_DAYS + 1;
    let stats = state.db.view_stats(target, since).await?;
    Ok(ViewCounts {
        recent: Line::new(stats.recent),
        all: Line::new(stats.all),
        shared: stats.shared,
        referrers: stats.referrers,
    })
}

/// What moves as the album does: the grid, the count and the foot.
async fn regions(state: &AppState, album: &crate::db::Album) -> AppResult<(Grid, Summary, Foot)> {
    let images = state.db.images(&album.id).await?;
    let cover = album
        .cover
        .clone()
        .or_else(|| images.first().map(|i| i.id.clone()))
        .unwrap_or_default();
    let bytes: u64 = images.iter().map(|i| i.stored()).sum();
    let count = images.len() as u64;
    let grid = Grid {
        wash: images.iter().find(|i| i.id == cover).and_then(wash_url),
        cover,
        tiles: images
            .iter()
            .map(|i| Tile::new(i, &state.uploads.jobs))
            .collect(),
    };
    let summary = Summary {
        hearts: album.hearts,
        count,
        size: (bytes > 0).then(|| human(bytes)),
    };
    let foot = Foot {
        id: album.id.clone(),
        count,
    };
    Ok((grid, summary, foot))
}

/// Album `id` if `owner`'s; not found otherwise, as if there were none.
pub(in crate::web) async fn owned(
    state: &AppState,
    owner: &str,
    id: &str,
) -> AppResult<crate::db::Album> {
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
    type View = AlbumView;

    async fn load(&self, Editor { state, session }: &Editor) -> axum::response::Result<AlbumView> {
        let frame = Frame::new(state, session, Name::Album);
        let album = match owned(state, &session.username, &self.id).await {
            Ok(album) => album,
            // There was one as the page opened, or `Editor` would have
            // refused it.
            Err(AppError::NotFound) => return Ok(AlbumView::Deleted(Box::new(Deleted { frame }))),
            Err(e) => return Err(e.into()),
        };
        let (grid, summary, foot) = regions(state, &album).await?;
        let views = view_counts(state, &album.id).await?;
        let cover = state.db.image(&grid.cover).await.map_err(AppError::from)?;
        Ok(AlbumView::Album(Box::new(AlbumPage {
            frame: frame.wash(cover.as_ref().map(|(image, _)| image)),
            share: paths::absolute(&state.config.public_url, &paths::public_album(&album.id)),
            id: album.id,
            title: album.title,
            description: album.description,
            private: album.private,
            accepts_hearts: album.accepts_hearts,
            grid: grid.draw(),
            summary: summary.draw(),
            foot: foot.draw(),
            views: views.draw(),
        })))
    }

    fn changes(&self, Editor { state, session }: &Editor) -> Option<Changes> {
        Some(changes::pages(state, session, true))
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
pub(in crate::web) struct Editor {
    state: AppState,
    session: Session,
}

impl FromRequestParts<AppState> for Editor {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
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

/// The answer to a change the page's question asked for that failed: why,
/// inside the question, which stays open.
fn refused(images: Option<u64>) -> Response {
    askama_datastar::events([kit::Confirm::error(Refused { images }.markup()).into()])
}

/// Saved as it is typed: nothing is drawn again, since the fields already
/// show it.
pub(in crate::web) async fn meta(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(mut edit): Json<AlbumEdit>,
) -> AppResult<StatusCode> {
    edit.title = edit.title.map(|t| cut(&t, TITLE_MAX));
    edit.description = edit.description.map(|d| cut(&d, TEXT_MAX));
    if state.db.edit_album(&session.username, &id, edit).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[derive(serde::Deserialize)]
pub(in crate::web) struct Order {
    ids: Vec<String>,
}

/// The order the script's drag left the grid in.
pub(in crate::web) async fn order(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(order): Json<Order>,
) -> AppResult<StatusCode> {
    if state.db.reorder(&session.username, &id, order.ids).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

async fn set_cover(state: &AppState, session: &Session, id: &str, image: &str) -> AppResult<()> {
    if state.db.set_cover(&session.username, id, image).await? {
        Ok(())
    } else {
        Err(AppError::NotFound)
    }
}

/// Answered with the viewer drawn again, since its button says whether the
/// image is the cover. The page's own mark follows by itself.
pub(in crate::web) async fn cover(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Cover { id, image }: Cover,
) -> AppResult<Html> {
    set_cover(&state, &session, &id, &image).await?;
    viewer::region(&state, &session, &image).await
}

/// Answered with the choice ended. None ticked, or several, is refused and
/// leaves the cover as it was.
pub(in crate::web) async fn cover_chosen(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    CoverChosen { id, ids }: CoverChosen,
) -> AppResult<Response> {
    let [image] = ids.as_slice() else {
        return Err(AppError::BadRequest("one image is the cover".into()));
    };
    set_cover(&state, &session, &id, image).await?;
    Ok(askama_datastar::events([done().into()]))
}

/// Asked for in the page's question, so answered there: the browser sent to
/// the albums, or why it failed, in the question.
pub(in crate::web) async fn delete(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Delete { id }: Delete,
) -> AppResult<Response> {
    let images = match state.db.delete_album(&session.username, &id).await {
        Ok(Some(images)) => images,
        // Not this person's: as not found as everywhere else, though their
        // page would never ask.
        Ok(None) => return Err(AppError::NotFound),
        Err(e) => {
            tracing::warn!(album = %id, error = %e, "deleting an album failed");
            return Ok(refused(None));
        }
    };
    let count = images.len();
    state.uploads.jobs.forget(&images).await;
    crate::store::discard(&state.store, &state.db, images).await;
    tracing::info!(album = %id, images = count, "album deleted");
    // The page it was asked on is gone with it.
    Ok(askama_datastar::events([askama_datastar::go(
        &Albums::at().to_string(),
    )
    .into()]))
}

#[derive(serde::Deserialize)]
pub(in crate::web) struct Effect {
    effect: dither_effects::Effect,
    dot_size: Option<u8>,
    tweaks: Option<dither_effects::Tweaks>,
}

pub(in crate::web) async fn effect(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    body: Result<Json<Effect>, JsonRejection>,
) -> AppResult<StatusCode> {
    // An unknown name is the caller's mistake to read about.
    let Json(body) = body.map_err(|e| AppError::BadRequest(e.body_text()))?;
    if body
        .dot_size
        .is_some_and(|size| !dither_effects::DOT_SIZES.contains(&size))
    {
        return Err(AppError::BadRequest(
            "dot size must be between 2 and 16".into(),
        ));
    }
    if body.tweaks.is_some_and(|t| !t.valid()) {
        return Err(AppError::BadRequest(
            "strength runs from 0 to 100, and brightness, contrast and colour from -100 to 100"
                .into(),
        ));
    }
    if state
        .db
        .set_effect(
            &session.username,
            &id,
            body.effect,
            body.dot_size,
            body.tweaks,
        )
        .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[derive(serde::Deserialize)]
pub(in crate::web) struct Caption {
    caption: String,
}

/// Saved as it is typed, and as the viewer moves on.
pub(in crate::web) async fn caption(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(body): Json<Caption>,
) -> AppResult<StatusCode> {
    if state
        .db
        .set_caption(&session.username, &id, &cut(&body.caption, TEXT_MAX))
        .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

/// What tells the page that an action on the images chosen was made, so its
/// script closes the viewer and ends the choice: a cancel or a failed request
/// does neither.
#[derive(Template)]
#[template(path = "album/done.html")]
struct Done;

/// [`Done`], as an event that appends it to the page.
pub(in crate::web) fn done() -> askama_datastar::PatchElements {
    Done.draw()
        .patch()
        .selector("body")
        .mode(askama_datastar::ElementPatchMode::Append)
}

/// The images named in `ids`, comma-separated, as the move sheet's address and
/// form carry them.
fn listed(ids: &str) -> Vec<String> {
    ids.split(',')
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

pub(in crate::web) async fn delete_image(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    DeleteImage { id }: DeleteImage,
) -> Response {
    delete_images(&state, &session, vec![id]).await
}

pub(in crate::web) async fn delete_chosen(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    DeleteChosen { ids }: DeleteChosen,
) -> Response {
    delete_images(&state, &session, ids).await
}

/// Asked for in the page's question, so answered there: the question closed,
/// or why it failed, in the question. The page is drawn again without
/// them, and the page's script follows: a choice whose images are gone ends,
/// and a viewer showing one moves on.
async fn delete_images(state: &AppState, session: &Session, ids: Vec<String>) -> Response {
    let asked = ids.len() as u64;
    let deleted = match state.db.delete_images(&session.username, ids).await {
        Ok(deleted) => deleted,
        Err(e) => {
            tracing::warn!(error = %e, "deleting images failed");
            return refused(Some(asked));
        }
    };
    state.uploads.jobs.forget(&deleted).await;
    crate::store::discard(&state.store, &state.db, deleted).await;
    askama_datastar::events([kit::Confirm::close().into()])
}
