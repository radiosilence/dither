//! The album page's move dialog: the person's other albums, or a new one, to
//! move the chosen images to. Its body is read into the dialog as it opens,
//! with the images it moves in its form; the move answers with a flash
//! leading to the album they went to, and the page they left follows.

use askama::Template;
use askamastar::{get, post};
use axum::Extension;
use axum::extract::State;
use axum::response::Response;
use koan_kit_web as kit;

use super::Album;
use super::actions::done;
use crate::auth::session::Session;
use crate::db::{TITLE_MAX, cut};
use crate::error::{AppError, AppResult};
use crate::web::AppState;
use crate::web::layout::{Draw, Helpers as _};
use crate::web::page::albums::CardView;

/// The albums to move the images named in `ids` to, comma-separated.
#[get("/albums/{id}/mover")]
pub(in crate::web) struct Choose {
    id: String,
    ids: String,
}

/// The dialog's body: the form of albums to choose from.
#[derive(Template)]
#[template(path = "album/mover.html")]
struct Mover {
    /// The images to move, comma-separated, as the form sends them.
    ids: String,
    albums: Vec<CardView>,
}

impl Mover {
    /// An album to move images to: its cover, its title or `untitled`, and
    /// `detail` under it.
    fn choice<'a>(
        &self,
        a: &'a CardView,
        untitled: impl Into<kit::Text<'a>>,
        detail: impl Into<kit::Text<'a>>,
    ) -> kit::Check<'a> {
        let title = if a.title.is_empty() {
            untitled.into()
        } else {
            a.title.as_str().into()
        };
        kit::Check::radio("to", a.id.as_str(), title)
            .picture(a.cover.as_deref().unwrap_or_default())
            .detail(detail)
    }
}

/// The flash answering a move, leading to where the images went.
#[derive(Template)]
#[template(path = "album/moved.html")]
struct Moved {
    count: u64,
    to: String,
}

crate::i18n::translated!(Mover, Moved);

/// The images named in `ids`, comma-separated, as the sheet's address and form
/// carry them.
fn listed(ids: &str) -> Vec<String> {
    ids.split(',')
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

/// Every other album of the person's.
pub(in crate::web) async fn mover(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Choose { id, ids }: Choose,
) -> AppResult<Response> {
    let ids = listed(&ids);
    if ids.is_empty() || !ids.iter().all(|i| crate::id::valid(i)) {
        return Err(AppError::NotFound);
    }
    let cards = state.db.cards(&session.username).await?;
    let mover = Mover {
        ids: ids.join(","),
        albums: cards
            .into_iter()
            .filter(|c| c.album.id != id)
            .map(CardView::new)
            .collect(),
    };
    Ok(askama_datastar::events([kit::Sheet::fill(
        "mover",
        mover.markup(),
    )
    .into()]))
}

#[post("/images/move")]
pub(in crate::web) struct Move {
    /// Comma-separated.
    ids: String,
    /// An album to move to, or empty for a new one called `title`.
    to: String,
    #[default(String::new())]
    title: String,
}

pub(in crate::web) async fn move_images(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Move { ids, to, title }: Move,
) -> AppResult<Response> {
    let ids = listed(&ids);
    let to = if to.is_empty() {
        state
            .db
            .create_album(&session.username, &cut(&title, TITLE_MAX))
            .await?
            .id
    } else {
        to
    };
    // The count says if some did not move: gone meanwhile, or not theirs.
    let count = state.db.move_images(&session.username, ids, &to).await?;
    let moved = Moved {
        count: count as u64,
        to: Album::at(&to).to_string(),
    };
    Ok(askama_datastar::events([
        kit::Sheet::dismiss("mover").into(),
        moved.draw().patch().into(),
        done().into(),
    ]))
}
