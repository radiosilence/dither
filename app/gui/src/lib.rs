//! dither's app: the library's photos, its albums and share links, and uploads
//! that convert videos and HEIC here before sending them, drawn with
//! kōan's koan-kit. The work is `dither-client`'s; this is its window.
//!
//! `DITHER_APP_DEMO=1` runs it on made-up albums, asking no server.
//! `DITHER_APP_ROUTE` opens it at a page: `photos`, `albums`, `settings`,
//! `album:<id>`, `photo:<id>`, `image:<album>:<id>`.

pub mod album;
pub mod albums;
mod broadcast;
mod browser;
pub mod compose;
pub mod demo;
pub mod export;
pub mod image_page;
pub mod library;
pub mod photos;
pub mod pictures;
mod place;
pub mod sending;
pub mod settings;
pub mod share_out;
pub mod shared;
pub mod shell;
pub mod sign_in;
mod timeline;
#[cfg(not(target_os = "ios"))]
pub mod updates;
pub mod work;
pub mod writes;

use dither_client::config::{self, Config};
use koan_kit::app::*;
use koan_kit::components::{MainWindow, ToolbarMetrics};
use koan_kit::theme;

/// This build's version: the workspace's, or `X.Y.Z-main.N` for a build from
/// main (`build.rs`).
pub const VERSION: &str = env!("DITHER_APP_VERSION");

/// Sets up the app's globals: the library and the pictures, from the
/// configuration in `config::dir()`.
pub fn install(cx: &mut App) {
    // The pages are pictures, so the window takes more of their colour.
    cx.global_mut::<theme::KoanTheme>().wash_level = theme::wash::Level::Bright;
    let config = match Config::load(&config::dir()) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("dither: {e}; starting from the defaults");
            Config {
                dir: config::dir(),
                settings: Default::default(),
            }
        }
    };
    let library = cx.new(|cx| library::Library::new(config, cx));
    let demo = library.read(cx).demo;
    cx.set_global(library::Shared(library));
    let pictures = cx.new(|_| pictures::Pictures::new(demo));
    cx.set_global(pictures::Shared(pictures));
    shared::install(cx);
    share_out::install(cx);
}

/// The iOS app's entry point, called from its Swift `main`
/// (`app/ios/Sources/main.swift`). Does not return.
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub extern "C" fn dither_gui_main() {
    run();
}

/// Runs the app until its window closes.
pub fn run() {
    // First: a process started to finish an update does that and exits here.
    // The server keeps the albums, so there is no data to copy or put back.
    #[cfg(not(target_os = "ios"))]
    let entered = koan_kit::update::enter(None);
    let application = koan_kit::app::platform::application().with_assets(theme::icons::Assets);
    photos::sweep();
    share_out::sweep();
    // The share extension opens the app with the share it left, before the
    // app has started as well as after.
    #[cfg(target_os = "ios")]
    application.on_open_urls(shared::opened);
    application.run(move |cx: &mut App| {
        theme::init(cx);
        install(cx);
        #[cfg(target_os = "ios")]
        {
            shared::watch(cx);
            sending::keep_running(cx);
        }
        #[cfg(target_os = "macos")]
        koan_kit::menu_bar::MenuBar::new("dïther")
            .version(VERSION)
            .updates()
            .install(cx);
        #[cfg(not(target_os = "ios"))]
        updates::install(entered, cx);
        let opening = MainWindow::new("dïther", "cc.blit.dither")
            .size(1100.0, 760.0)
            .buttons_at(ToolbarMetrics::WINDOW_BUTTONS_ORIGIN)
            .open(cx, |window, cx| {
                let shell = cx.new(|cx| shell::Shell::new(window, cx));
                if let Some(route) = std::env::var("DITHER_APP_ROUTE")
                    .ok()
                    .and_then(|r| shell::Route::named(&r))
                {
                    shell.update(cx, |shell, cx| shell.show(route, cx));
                }
                shell
            });
        cx.spawn(async move |_| {
            if let Err(e) = opening.await {
                eprintln!("dither: the window did not open: {e}");
            }
        })
        .detach();
    });
}
