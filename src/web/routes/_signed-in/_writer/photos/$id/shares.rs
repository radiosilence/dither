//! Making a link to one photo by itself.

use askamastar::post;
use axum::Extension;
use axum::extract::State;

use crate::auth::session::Session;
use crate::db::Target;
use crate::error::AppResult;
use crate::web::AppState;
use crate::web::routes::_signed_in::_writer::shares::id::{Shares, share};

#[post("/photos/{id}/shares")]
pub struct SharePhoto {
    id: String,
}

pub async fn share_photo(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    SharePhoto { id }: SharePhoto,
) -> AppResult<Shares> {
    share(&state, &session, Target::Photo(id)).await
}
