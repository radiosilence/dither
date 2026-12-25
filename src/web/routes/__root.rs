//! What every route is asked with. Who may ask is said by the folder that a
//! route is in: `_signed-in/`, `_signed-in/_writer/` and
//! `_signed-in/_writer/_admin/`, each with its layer in the file of that name.

use axum::Extension;
use axum::extract::State;

use crate::auth::session::Session;
use crate::web::AppState;

pub type Context = AppState;

/// What a page behind the session layer needs of its request.
pub type SignedIn = (State<AppState>, Extension<Session>);
