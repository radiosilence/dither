//! Making an album.

use askamastar::{Address as _, post};
use axum::Extension;
use axum::extract::State;
use axum::response::{Redirect, Result};

use crate::auth::session::Session;
use crate::error::AppError;
use crate::web::AppState;
use crate::web::routes::albums::id::Album;

/// Making an album.
#[post("/albums")]
pub struct New {}

/// Leads to the album made, untitled and empty.
pub async fn create(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    _: New,
) -> Result<Redirect> {
    let album = state.db.create_album(&session.username, "").await;
    Ok(Album::at(&album.map_err(AppError::from)?.id).redirect())
}
