//! The dialog that puts photos in an album: the library's albums, or a new
//! one. From an album's page they are moved out of it, unless they are to
//! stay in it as well. Its body is read into the dialog as it opens, with the
//! photos in its form.

use askama::Template;
use askamastar::get;
use axum::Extension;
use axum::extract::State;
use axum::response::Response;
use koan_kit_web as kit;

use crate::auth::session::Session;
use crate::error::{AppError, AppResult};
use crate::web::AppState;
use crate::web::layout::{Draw, Helpers as _};
use crate::web::routes::_signed_in::_writer::photos::listed;
use crate::web::routes::index::CardView;

/// The albums to put the photos named in `ids` in, comma-separated.
#[get("/photos/mover")]
pub struct Choose {
    ids: String,
    /// The album they are chosen in, or nothing for the library.
    from: String,
}

/// The dialog's body: the form of albums to choose from.
#[derive(Template)]
#[template(path = "_signed-in/_writer/photos/mover.html")]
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

crate::i18n::translated!(Mover);

/// Every album of the library's but the one they are chosen in.
pub async fn mover(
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
