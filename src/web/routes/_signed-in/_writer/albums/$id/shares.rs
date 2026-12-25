//! Making another link to an album.

use askamastar::post;
use axum::Extension;
use axum::extract::State;

use crate::auth::session::Session;
use crate::db::Target;
use crate::error::AppResult;
use crate::web::AppState;
use crate::web::routes::_signed_in::_writer::shares::id::{Shares, share};

#[post("/albums/{id}/shares")]
pub struct ShareAlbum {
    id: String,
}

pub async fn share_album(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    ShareAlbum { id }: ShareAlbum,
) -> AppResult<Shares> {
    share(&state, &session, Target::Album(id)).await
}
