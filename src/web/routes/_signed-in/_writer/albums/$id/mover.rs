//! The album page's move dialog: the person's other albums, or a new one, to
//! move the chosen images to. Its body is read into the dialog as it opens,
//! with the images it moves in its form.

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
use crate::web::routes::_signed_in::_writer::images::listed;
use crate::web::routes::index::CardView;

/// The albums to move the images named in `ids` to, comma-separated.
#[get("/albums/{id}/mover")]
pub struct Choose {
    id: String,
    ids: String,
}

/// The dialog's body: the form of albums to choose from.
#[derive(Template)]
#[template(path = "_signed-in/_writer/albums/$id/mover.html")]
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

crate::i18n::translated!(Mover);

/// Every other album of the person's.
pub async fn mover(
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
