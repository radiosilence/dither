//! The signed-in pages, one module per page, named as the header and the
//! title name them. Each is an `askamastar::Page`: its address is a type,
//! which links, forms and handlers are written with, and one drawing of it
//! answers a browser loading the address, a link followed in place, and an
//! open page of which something has changed. Beside them is what several
//! show: photos as [`tile`]s, one of them large ([`photo`]), what it or an
//! album is shared by ([`share`]), and the albums to put photos in
//! ([`mover`]).

use axum::Extension;
use axum::extract::{FromRequestParts, State};
use axum::http::StatusCode;
use axum::http::request::Parts;

use super::AppState;
use crate::auth::session::Session;

pub(super) mod account;
pub(super) mod accounts;
pub(super) mod album;
pub(super) mod albums;
pub(super) mod library;
pub(super) mod mover;
pub(super) mod photo;
pub(super) mod share;
pub(super) mod tile;
pub(super) mod trash;

/// What a page behind the session layer needs of its request.
pub(super) type SignedIn = (State<AppState>, Extension<Session>);

/// Who a page is drawn for: what its parts are read with as they change.
#[derive(Clone)]
pub(super) struct Who {
    pub(super) state: AppState,
    pub(super) session: Session,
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
