//! HTTP: the app behind sign-in, the public pages and image files, and the
//! JSON the uploader speaks.
//!
//! A page's address, and an action's, is a type in the file of [`routes`] named
//! for it, and `sdo` writes the router of those. [`router`] puts beside it every
//! other route, whose path is formatted by [`paths`].
//!
//! One router serves both hosts. While the public pages share the app's
//! hostname that is the whole story; once they have a domain of their own,
//! requests for that domain reach the public routes only, and it never sets
//! or receives a cookie. Every route behind sign-in sits under one session
//! layer, so a route added there later is protected by where it is added.

pub mod api;
pub mod assets;
pub mod client;
mod layers;
pub mod layout;
pub mod live;
pub mod paths;
pub mod public;
mod routes;
mod sign;
mod state;
pub mod work;

#[cfg(test)]
mod escaping;
#[cfg(test)]
mod fixture;
#[cfg(test)]
mod tests;

use askama_datastar::{Csp, SecurityHeaders};
use askamastar::RouterExt as _;
use axum::Router;
use axum::middleware;
use axum::response::Redirect;
use axum::routing::{get, post, put};

pub use layout::human;
pub use state::{AppState, Inner};

/// Pages and fragments of the app: scripts from here only (Datastar needs
/// `unsafe-eval` for its expressions), no inline script or style, images from
/// here and from previews of files about to be uploaded. A route with a
/// stricter policy, as the public pages and the files have, sets its own.
fn app_policy() -> Csp {
    Csp::new().datastar().allow("img-src", "blob:")
}

pub fn router(state: AppState) -> Router {
    use routes::_signed_in::{self, _writer as writer};
    use writer::_admin::accounts::Accounts;

    let mut stopping = state.stopping.clone();
    let stopping = async move { drop(stopping.wait_for(|stopping| *stopping).await) };

    // What the script posts, and the JSON, are not typed routes: they are
    // behind the same layers as those are.
    let writer = Router::new()
        .route(paths::ALBUM_META, post(writer::albums::id::meta))
        .route(paths::ALBUM_ORDER, post(writer::albums::id::order))
        .route(paths::EFFECT, post(writer::images::id::effect))
        .route(paths::CAPTION, post(writer::images::id::caption))
        // The uploader's JSON
        .route(paths::API_UPLOADS, post(api::begin))
        .route(
            paths::API_UPLOAD,
            put(api::chunk).get(api::status).delete(api::cancel),
        )
        .route(paths::API_FINISH, post(api::finish))
        // The app's JSON
        .route(paths::API_ME, get(api::session::me))
        .route(
            paths::API_ALBUMS,
            get(api::library::albums).post(api::create_album),
        )
        .route(
            paths::API_ALBUM,
            get(api::library::album)
                .patch(api::library::edit_album)
                .delete(api::library::delete_album),
        )
        .route(paths::API_ALBUM_ORDER, put(api::library::order))
        .route(paths::API_ALBUM_COVER, put(api::library::cover))
        .route(
            paths::API_IMAGE,
            get(api::library::image).patch(api::library::caption),
        )
        .route(paths::API_IMAGES_MOVE, post(api::library::move_images))
        .route(paths::API_IMAGES_DELETE, post(api::library::delete_images))
        .route(paths::API_CHANGES, get(api::changes::changes));
    let admin = Router::new()
        .route(paths::API_BROADCAST, get(live::details).post(live::change))
        .route(paths::BROADCAST, get(live::studio).post(live::change))
        .route(
            "/users",
            get(|| async { Redirect::permanent(&Accounts::at().to_string()) }),
        );
    // Signing an app out is a read-only account's to do.
    let own = Router::new()
        .route(
            paths::API_SESSION,
            axum::routing::delete(api::session::sign_out),
        )
        .route(paths::API_SESSION_RENEW, post(api::session::renew));
    let writer = writer::layer(writer.merge(writer::_admin::layer(admin)));
    let signed_in = _signed_in::layer(own.merge(writer), &state);
    let app_only = Router::new()
        .route(paths::RELAY_AUTH, post(live::authorize))
        .route(paths::LOGIN, get(sign::login_form).post(sign::login))
        .route(paths::API_SESSION, post(api::session::sign_in))
        .route(paths::SETUP, get(sign::setup_form).post(sign::setup))
        .route(paths::JOIN, get(sign::join_form).post(sign::join))
        .route(paths::LOGOUT, get(sign::logout))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            layers::app_host_only,
        ));
    Router::new()
        .merge(routes::router(&state))
        .merge(signed_in)
        .merge(app_only)
        .route(
            paths::HEART,
            post(public::pages::heart).layer(middleware::from_fn(layers::marked_writes)),
        )
        .route(paths::PUBLIC_ALBUM, get(public::pages::album))
        .route(paths::THUMB, get(public::files::thumb))
        .route(paths::DISPLAY, get(public::files::display))
        .route(paths::PREVIEW, get(public::files::preview))
        .route(paths::WASH, get(public::files::wash))
        .route(paths::IMAGE, get(public::pages::image))
        .route("/healthz", get(|| async { "ok" }))
        .route("/robots.txt", get(public::files::robots))
        .route(
            paths::APPLE_APP_SITE_ASSOCIATION,
            get(public::files::apple_app_site_association),
        )
        .route("/favicon.ico", get(assets::favicon))
        .datastar()
        .route("/assets/geist-mono.woff2", get(koan_kit_web::font::serve))
        .route(paths::WASH_JS, get(koan_kit_web::wash::serve))
        .route("/assets/{name}", get(assets::serve))
        .fallback(public::files::not_found)
        .layer(SecurityHeaders::new(&app_policy()))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            layers::hardening,
        ))
        .layer(middleware::from_fn(layers::preview_log))
        // Video is compressed already, and a compressed range would not be
        // the range asked for.
        .layer(
            tower_http::compression::CompressionLayer::new().compress_when(
                tower_http::compression::Predicate::and(
                    tower_http::compression::DefaultPredicate::new(),
                    tower_http::compression::predicate::NotForContentType::const_new("video/"),
                ),
            ),
        )
        .layer(middleware::from_fn_with_state(state.clone(), layers::count))
        .open_until(stopping)
        .with_state(state)
}
