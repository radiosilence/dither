//! Refused to a read-only account, but for what only reads.

use axum::Router;
use axum::middleware::from_fn;

use crate::auth::extract::require_writer;
use crate::web::AppState;

pub fn layer(router: Router<AppState>) -> Router<AppState> {
    router.layer(from_fn(require_writer))
}
