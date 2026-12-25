//! The dialog that puts photos in an album: the library's albums, or a new
//! one. From an album's page they are moved out of it, unless they are to
//! stay in it as well. Its body is read into the dialog as it opens, with the
//! photos in its form; the answer is a flash leading to the album they went
//! to, and the page they were chosen on follows.

use askama::Template;
use askamastar::{get, post};
use axum::Extension;
use axum::extract::State;
use axum::response::Response;
use koan_kit_web as kit;

use super::album::Album;
use super::albums::CardView;
use super::photo::done;
use crate::auth::session::Session;
use crate::db::{TITLE_MAX, cut};
use crate::error::{AppError, AppResult};
use crate::web::AppState;
use crate::web::layout::{Draw, Helpers as _};

/// The albums to put the photos named in `ids` in, comma-separated.
#[get("/photos/mover")]
pub(in crate::web) struct Choose {
    ids: String,
    /// The album they are chosen in, or nothing for the library.
    from: String,
}

/// The dialog's body: the form of albums to choose from.
#[derive(Template)]
#[template(path = "photo/mover.html")]
struct Mover {
    /// The photos, comma-separated, as the form sends them.
    ids: String,
    from: String,
    albums: Vec<CardView>,
}

impl Mover {
    /// An album to put photos in: its cover, its title or `untitled`, and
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

/// The flash that answers, leading to where the photos went.
#[derive(Template)]
#[template(path = "photo/moved.html")]
struct Moved {
    count: u64,
    to: String,
    /// They left the album they were in.
    moved: bool,
}

crate::i18n::translated!(Mover, Moved);

/// The photos named in `ids`, comma-separated, as the sheet's address and
/// form carry them.
fn listed(ids: &str) -> Vec<String> {
    ids.split(',')
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

/// Every album of the library's but the one they are chosen in.
pub(in crate::web) async fn mover(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Choose { ids, from }: Choose,
) -> AppResult<Response> {
    let ids = listed(&ids);
    if ids.is_empty() || !ids.iter().all(|i| crate::id::valid(i)) {
        return Err(AppError::NotFound);
    }
    let cards = state.db.cards(session.user_id, &session.library).await?;
    let mover = Mover {
        ids: ids.join(","),
        albums: cards
            .into_iter()
            .filter(|c| c.album.id != from)
            .map(CardView::new)
            .collect(),
        from,
    };
    Ok(askama_datastar::events([kit::Sheet::fill(
        "mover",
        mover.markup(),
    )
    .into()]))
}

#[post("/photos/move")]
pub(in crate::web) struct Move {
    /// Comma-separated.
    ids: String,
    /// The album to put them in, or empty for a new one called `title`.
    to: String,
    #[default(String::new())]
    title: String,
    /// The album to take them out of, or empty.
    #[default(String::new())]
    from: String,
    /// They stay in it all the same.
    #[default(false)]
    keep: bool,
}

pub(in crate::web) async fn move_photos(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Move {
        ids,
        to,
        title,
        from,
        keep,
    }: Move,
) -> AppResult<Response> {
    let who = session.user_id;
    let to = if to.is_empty() {
        let title = cut(&title, TITLE_MAX);
        let made = state
            .db
            .create_album(who, &session.library, None, &title)
            .await?;
        made.ok_or(AppError::NotFound)?.id
    } else {
        to
    };
    let from = (!from.is_empty() && !keep).then_some(from);
    let moved = from.is_some();
    // The count says if some did not go: deleted meanwhile, or not theirs.
    let count = state.db.add_to_album(who, &to, listed(&ids), from).await?;
    let moved = Moved {
        count: count as u64,
        to: Album::at(&to).to_string(),
        moved,
    };
    Ok(askama_datastar::events([
        kit::Sheet::dismiss("mover").into(),
        moved.draw().patch().into(),
        done().into(),
    ]))
}
