//! Refused to all but an admin.

use axum::Router;
use axum::middleware::from_fn;

use crate::auth::extract::require_admin;
use crate::web::AppState;

pub fn layer(router: Router<AppState>) -> Router<AppState> {
    router.layer(from_fn(require_admin))
}
