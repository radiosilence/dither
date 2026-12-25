//! What an album or a photo is shared by: its links, what each gives, making
//! another and ending one, on the album's page and in the viewer. An action
//! on them answers with them drawn again.
//!
//! What was served through them is beside them ([`ViewCounts`]).

use askamastar::{Action, post, view};
use axum::extract::{Path, State};
use axum::response::Result;
use axum::{Extension, Json};
use koan_kit_web as kit;

use super::photo::{self, Links};
use crate::auth::session::Session;
use crate::db::Target;
use crate::error::{AppError, AppResult};
use crate::web::layout::human;
use crate::web::{AppState, paths};

/// Making another link to an album.
#[post("/albums/{id}/shares")]
pub(in crate::web) struct ShareAlbum {
    id: String,
}

/// Making a link to one photo by itself.
#[post("/photos/{id}/shares")]
pub(in crate::web) struct SharePhoto {
    id: String,
}

#[post("/shares/{id}/end")]
pub(in crate::web) struct End {
    id: String,
}

#[view("share/list.html")]
pub(in crate::web) struct Shares {
    /// The album or photo they are of.
    of: String,
    kind: Of,
    shares: Vec<Shared>,
}

enum Of {
    Album {
        private: bool,
    },
    Photo {
        /// The ways to share it, once there is something to show.
        links: Option<Links>,
        /// The public album those are of, when it has no link of its own.
        through: Option<String>,
        /// Whether anyone can open it at all.
        shared: bool,
    },
}

struct Shared {
    id: String,
    url: String,
    metadata: bool,
    originals: bool,
    /// The photo's links are this one's, which show its address already.
    shown: bool,
}

impl Shared {
    fn gives(&self) -> String {
        paths::share_gives(&self.id)
    }

    fn end(&self) -> Action {
        End::at(&self.id)
    }
}

impl Shares {
    /// Another link, to whichever they are of.
    fn another(&self) -> Action {
        match self.kind {
            Of::Album { .. } => ShareAlbum::at(&self.of),
            Of::Photo { .. } => SharePhoto::at(&self.of),
        }
    }

    pub(super) async fn of_album(state: &AppState, session: &Session, id: &str) -> AppResult<Self> {
        let who = session.user_id;
        let album = state.db.album(who, id).await?.ok_or(AppError::NotFound)?;
        let shares = state.db.shares(who, Target::Album(id.to_string())).await?;
        let address =
            |id: &str| paths::absolute(&state.config.public_url, &paths::shared_album(id));
        Ok(Self {
            of: album.id,
            kind: Of::Album {
                private: album.private,
            },
            shares: shares
                .into_iter()
                .map(|s| Shared {
                    url: address(&s.id),
                    metadata: s.metadata,
                    originals: s.originals,
                    shown: false,
                    id: s.id,
                })
                .collect(),
        })
    }

    /// Photo `id`'s, with the links it has through `album` when it is looked
    /// at there and that is public.
    pub(super) async fn of_photo(
        state: &AppState,
        session: &Session,
        id: &str,
        album: Option<&str>,
    ) -> AppResult<Self> {
        let who = session.user_id;
        let photo = state.db.photo(who, id).await?.ok_or(AppError::NotFound)?;
        let address = photo::address(state, session, &photo, album).await?;
        let through = match address.as_ref().and_then(|share| share.album()) {
            Some(album) => state.db.album(who, album).await?.map(|a| a.title),
            None => None,
        };
        let shares = state.db.shares(who, Target::Photo(id.to_string())).await?;
        let public = &state.config.public_url;
        Ok(Self {
            kind: Of::Photo {
                links: address
                    .as_ref()
                    .filter(|_| photo.ready())
                    .map(|share| photo::links(public, share, &photo)),
                through,
                shared: address.is_some(),
            },
            shares: shares
                .into_iter()
                .map(|s| Shared {
                    url: paths::absolute(public, &paths::shared_photo(&s.id)),
                    metadata: s.metadata,
                    originals: s.originals,
                    shown: address.as_ref().is_some_and(|a| a.id == s.id) && photo.ready(),
                    id: s.id,
                })
                .collect(),
            of: photo.id,
        })
    }

    async fn of(state: &AppState, session: &Session, target: Target) -> AppResult<Self> {
        match target {
            Target::Album(id) => Self::of_album(state, session, &id).await,
            Target::Photo(id) => Self::of_photo(state, session, &id, None).await,
        }
    }
}

async fn share(state: &AppState, session: &Session, target: Target) -> AppResult<Shares> {
    let share = state
        .db
        .create_share(session.user_id, target, false, false)
        .await?
        .ok_or(AppError::NotFound)?;
    Shares::of(state, session, share.target).await
}

pub(in crate::web) async fn share_album(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    ShareAlbum { id }: ShareAlbum,
) -> AppResult<Shares> {
    share(&state, &session, Target::Album(id)).await
}

pub(in crate::web) async fn share_photo(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    SharePhoto { id }: SharePhoto,
) -> AppResult<Shares> {
    share(&state, &session, Target::Photo(id)).await
}

/// Which of what a share gives was ticked or unticked.
#[derive(serde::Deserialize)]
pub(in crate::web) struct Gives {
    metadata: Option<bool>,
    originals: Option<bool>,
}

pub(in crate::web) async fn gives(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Path(id): Path<String>,
    Json(gives): Json<Gives>,
) -> AppResult<Shares> {
    let share = state
        .db
        .edit_share(session.user_id, &id, gives.metadata, gives.originals)
        .await?
        .ok_or(AppError::NotFound)?;
    Shares::of(&state, &session, share.target).await
}

/// One that is gone already leaves what it was of unknown, and the page to
/// say that it did not work.
pub(in crate::web) async fn end(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    End { id }: End,
) -> Result<Shares> {
    let ended = state.db.end_share(session.user_id, &id).await;
    let share = ended.map_err(AppError::from)?.ok_or(AppError::NotFound)?;
    Ok(Shares::of(&state, &session, share.target).await?)
}

/// A photo's or album's view counts, as its library sees them.
#[view("share/views.html")]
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

crate::i18n::translated!(Shares, ViewCounts);

pub(super) async fn view_counts(
    state: &AppState,
    session: &Session,
    of: Target,
) -> AppResult<ViewCounts> {
    let since = crate::views::today() - crate::views::RECENT_DAYS + 1;
    let stats = state.db.view_stats(session.user_id, of, since).await?;
    Ok(ViewCounts {
        recent: Line::new(stats.recent),
        all: Line::new(stats.all),
        shared: stats.shared,
        referrers: stats.referrers,
    })
}
