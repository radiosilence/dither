//! HTTP: the app behind sign-in, the public pages, photos' files, and the
//! JSON the uploader and the app speak.
//!
//! [`router`] declares every route, in one place. The app's pages are modules
//! of [`page`], named as the header and the title name them, and an action is
//! a handler in its page's module; the address of either is a type there, which
//! the router reads its path from. Every other path is formatted by [`paths`].
//!
//! One router serves both hosts. While the public pages share the app's
//! hostname that is the whole story; once they have a domain of their own,
//! requests for that domain reach the public routes only, and it never sets
//! or receives a cookie. Every route behind sign-in sits under one session
//! layer, so a route added there later is protected by where it is added.

pub mod api;
pub mod assets;
pub mod client;
mod files;
mod layers;
pub mod layout;
pub mod live;
mod page;
pub mod paths;
pub mod public;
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
    use page::{account, accounts, album, albums, library, mover, photo, share, trash};

    let mut stopping = state.stopping.clone();
    let stopping = async move { drop(stopping.wait_for(|stopping| *stopping).await) };

    // Behind sign-in: the pages and their actions. Albums and an album are
    // outside the session layer, below, since each reads the session itself.
    let actions = Router::new()
        .handle(albums::create)
        // An album
        .route(paths::ALBUM_META, post(album::actions::meta))
        .route(paths::ALBUM_ORDER, post(album::actions::order))
        .handle(album::actions::cover)
        .handle(album::actions::cover_chosen)
        .handle(album::actions::remove_one)
        .handle(album::actions::remove_chosen)
        .handle(album::actions::delete)
        // Photos, wherever they are looked at
        .page::<library::Library>()
        .handle(photo::view)
        .handle(photo::again)
        .route(paths::EFFECT, post(photo::effect))
        .route(paths::CAPTION, post(photo::caption))
        .handle(photo::trash_one)
        .handle(photo::trash_chosen)
        .handle(mover::mover)
        .handle(mover::move_photos)
        .page::<trash::Trash>()
        .handle(trash::restore)
        .handle(trash::purge)
        // What they are shared by
        .handle(share::share_album)
        .handle(share::share_photo)
        .route(paths::SHARE_GIVES, post(share::gives))
        .handle(share::end)
        // Their copies, and the files they came as
        .route(paths::COPY, get(files::library_copy))
        .route(paths::FILE, get(files::library_file))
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
        .route(paths::API_ALBUM_PHOTOS, post(api::library::add))
        .route(paths::API_ALBUM_REMOVE, post(api::library::remove))
        .route(paths::API_ALBUM_SHARES, post(api::library::share_album))
        .route(paths::API_PHOTOS, get(api::library::photos))
        .route(paths::API_PHOTOS_KNOWN, post(api::library::known))
        .route(paths::API_PHOTOS_TRASH, post(api::library::trash))
        .route(paths::API_PHOTOS_RESTORE, post(api::library::restore))
        .route(paths::API_PHOTOS_PURGE, post(api::library::purge))
        .route(
            paths::API_PHOTO,
            get(api::library::photo).patch(api::library::caption),
        )
        .route(paths::API_PHOTO_SHARES, post(api::library::share_photo))
        .route(
            paths::API_SHARE,
            axum::routing::patch(api::library::edit_share).delete(api::library::end_share),
        )
        .route(paths::API_LIBRARY, get(api::library::library))
        .route(paths::API_CHANGES, get(api::changes::changes));
    // Accounts: the admins' page and its actions.
    let admin = Router::new()
        .route(paths::API_BROADCAST, get(live::details).post(live::change))
        .route(paths::BROADCAST, get(live::studio).post(live::change))
        .page::<accounts::Accounts>()
        .handle(accounts::create)
        .handle(accounts::invite)
        .handle(accounts::reset)
        .handle(accounts::set_role)
        .handle(accounts::delete)
        .route(
            "/users",
            get(|| async { Redirect::permanent(&accounts::Accounts::at().to_string()) }),
        )
        .layer(middleware::from_fn(crate::auth::extract::require_admin));
    // Account: its own password is a readonly account's one write, and
    // signing an app out is another.
    let own = Router::new()
        .page::<account::Account>()
        .handle(account::change_password)
        .route(
            paths::API_SESSION,
            axum::routing::delete(api::session::sign_out),
        )
        .route(paths::API_SESSION_RENEW, post(api::session::renew));
    let protected = Router::new()
        .merge(actions)
        .merge(admin)
        .layer(middleware::from_fn(crate::auth::extract::require_writer))
        .merge(own)
        .layer(middleware::from_fn(layers::marked_writes))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::auth::extract::require_session,
        ));
    let app_only = Router::new()
        .route(paths::RELAY_AUTH, post(live::authorize))
        .page::<album::Album>()
        .merge(protected)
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
        .page::<albums::Albums>()
        .merge(app_only)
        .route(
            paths::HEART,
            post(public::pages::heart).layer(middleware::from_fn(layers::marked_writes)),
        )
        .route(paths::SHARED_ALBUM, get(public::pages::album))
        .route(paths::SHARED_IN_ALBUM, get(files::in_album))
        .route(paths::SHARED_THUMB, get(files::thumb))
        .route(paths::SHARED_DISPLAY, get(files::display))
        .route(paths::SHARED_PREVIEW, get(files::preview))
        .route(paths::SHARED_WASH, get(files::wash))
        .route(paths::SHARED_FILE, get(files::shared_file))
        .route(paths::SHARED_PHOTO, get(files::alone))
        .route("/healthz", get(|| async { "ok" }))
        .route("/robots.txt", get(files::robots))
        .route(
            paths::APPLE_APP_SITE_ASSOCIATION,
            get(files::apple_app_site_association),
        )
        .route("/favicon.ico", get(assets::favicon))
        .datastar()
        .route("/assets/geist-mono.woff2", get(koan_kit_web::font::serve))
        .route(paths::WASH_JS, get(koan_kit_web::wash::serve))
        .route("/assets/{name}", get(assets::serve))
        .fallback(files::not_found)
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
