//! The signed-in pages, one module per page, named as the header and the
//! title name them. Each is an `askamastar::Page`: its address is a type,
//! which links, forms and handlers are written with, and one drawing of it
//! answers a browser loading the address, a link followed in place, and an
//! open page whose albums have changed.

use axum::Extension;
use axum::extract::State;

use super::AppState;
use crate::auth::session::Session;

pub(super) mod account;
pub(super) mod accounts;
pub(super) mod album;
pub(super) mod albums;

/// What a page behind the session layer needs of its request.
pub(super) type SignedIn = (State<AppState>, Extension<Session>);
