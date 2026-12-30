//! Behind sign-in, on the app's own domain: a page or an action in
//! `_signed-in/` is answered only with a session, and a write only if a page of
//! the app sent it.

use axum::Router;
use axum::middleware::{from_fn, from_fn_with_state};

use crate::auth::extract::require_session;
use crate::web::AppState;
use crate::web::layers::{account_unkept, app_host_only, marked_writes};

pub fn layer(router: Router<AppState>, state: &AppState) -> Router<AppState> {
    router
        .layer(from_fn(marked_writes))
        .layer(from_fn(account_unkept))
        .layer(from_fn_with_state(state.clone(), require_session))
        .layer(from_fn_with_state(state.clone(), app_host_only))
}
