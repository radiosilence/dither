//! What every route is asked with. Who may ask is said by the folder that a
//! route is in: `_signed-in/`, `_signed-in/_writer/` and
//! `_signed-in/_writer/_admin/`, each with its layer in the file of that name.

use axum::Extension;
use axum::extract::{FromRequestParts, State};
use axum::http::StatusCode;
use axum::http::request::Parts;

use crate::auth::session::Session;
use crate::web::AppState;

pub type Context = AppState;

/// What a page behind the session layer needs of its request.
pub type SignedIn = (State<AppState>, Extension<Session>);

/// Who a page is drawn for: what its parts are read with as they change.
#[derive(Clone)]
pub struct Who {
    pub state: AppState,
    pub session: Session,
}

/// Behind the session layer.
impl FromRequestParts<AppState> for Who {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, StatusCode> {
        let session = parts.extensions.get::<Session>().cloned();
        Ok(Self {
            state: state.clone(),
            session: session.ok_or(StatusCode::UNAUTHORIZED)?,
        })
    }
}
