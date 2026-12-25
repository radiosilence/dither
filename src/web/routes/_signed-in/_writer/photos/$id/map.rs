//! Where a photo was taken: on a small map, unless someone in the library has
//! hidden those, and by links to larger ones. Hiding them, and showing them
//! again, answer with it drawn again.

use askamastar::{post, view};
use axum::Extension;
use axum::extract::State;
use koan_kit_web as kit;

use crate::auth::session::Session;
use crate::db::Photo;
use crate::details::Place;
use crate::error::{AppError, AppResult};
use crate::maps::{self, HEIGHT, PIECE, Piece, WIDTH};
use crate::web::{AppState, paths};

/// Showing the library's photos on maps, from the viewer of one.
#[post("/photos/{id}/map")]
pub struct ShowMaps {
    id: String,
}

#[post("/photos/{id}/map/hide")]
pub struct HideMaps {
    id: String,
}

#[view("_signed-in/_writer/photos/$id/-map.html")]
pub struct Where {
    id: String,
    place: Place,
    /// What the map is made of, when the library has them.
    map: Option<Vec<Piece>>,
}

crate::i18n::translated!(Where);

impl Where {
    /// Where `photo` was taken, if its files say.
    pub async fn of(state: &AppState, session: &Session, photo: &Photo) -> AppResult<Option<Self>> {
        let Some(place) = photo.said.place else {
            return Ok(None);
        };
        let on = state.db.maps(session.user_id, &photo.library).await?;
        Ok(Some(Self {
            id: photo.id.clone(),
            place,
            map: on.then(|| maps::pieces(place)),
        }))
    }

    /// As maps and their searches take it, and how high it is when that is
    /// known.
    fn reading(&self) -> String {
        let Place {
            latitude,
            longitude,
            altitude,
        } = self.place;
        let height = altitude.map(|metres| format!(" · {metres:.0} m"));
        format!(
            "{latitude:.5}, {longitude:.5}{}",
            height.unwrap_or_default()
        )
    }

    fn elsewhere(&self) -> kit::Menu<'_> {
        maps::elsewhere(self.place).into_iter().fold(
            kit::Menu::new("elsewhere", self.reading()),
            |menu, (name, url)| {
                menu.item(
                    kit::Button::standard(name)
                        .icon(kit::icon::OPEN_EXTERNAL)
                        .href(url)
                        .attr("rel", "external noreferrer")
                        .attr("target", "_blank")
                        .class("normal-case"),
                )
            },
        )
    }
}

async fn set(state: &AppState, session: &Session, id: &str, on: bool) -> AppResult<Where> {
    let who = session.user_id;
    let photo = state.db.photo(who, id).await?.ok_or(AppError::NotFound)?;
    if !state.db.set_maps(who, &photo.library, on).await? {
        return Err(AppError::NotFound);
    }
    Where::of(state, session, &photo)
        .await?
        .ok_or(AppError::NotFound)
}

pub async fn show_maps(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    ShowMaps { id }: ShowMaps,
) -> AppResult<Where> {
    set(&state, &session, &id, true).await
}

pub async fn hide_maps(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    HideMaps { id }: HideMaps,
) -> AppResult<Where> {
    set(&state, &session, &id, false).await
}
