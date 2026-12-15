//! The window: the toolbar with back and Settings, the page the route names,
//! a problem's banner over it, and the sheet and question over everything.
//! Files dropped on the window go to the album showing, or to a new album
//! from the albums page.

use std::path::PathBuf;

use koan_kit::app::*;
use koan_kit::components::sheet::{self, Layer};
use koan_kit::components::{
    Banner, Clear, DropTarget as _, KoanInsets as _, Toolbar, ToolbarButton, ToolbarTitle,
    draws_decorations, landed, moves_window, window_buttons,
};
use koan_kit::theme::{Icon, Look, Tone};

use crate::album::AlbumPage;
use crate::albums::AlbumsPage;
use crate::image_page::ImagePage;
use crate::library::{Library, library};
use crate::pictures::pictures;
use crate::settings::SettingsPage;
use crate::sign_in::SignInPage;

/// Where the window is.
#[derive(Clone, Debug, PartialEq)]
pub enum Route {
    Albums,
    Album(String),
    Image { album: String, image: String },
    Settings,
}

impl Route {
    fn title(&self) -> &'static str {
        match self {
            Route::Albums => "albums",
            Route::Album(_) => "album",
            Route::Image { .. } => "picture",
            Route::Settings => "settings",
        }
    }

    /// A route named on the command line or for a screenshot:
    /// `albums`, `settings`, `album:<id>`, `image:<album>:<id>`.
    pub fn named(name: &str) -> Option<Route> {
        let mut parts = name.split(':');
        match (parts.next()?, parts.next(), parts.next()) {
            ("albums", None, None) => Some(Route::Albums),
            ("settings", None, None) => Some(Route::Settings),
            ("album", Some(id), None) => Some(Route::Album(id.into())),
            ("image", Some(album), Some(image)) => Some(Route::Image {
                album: album.into(),
                image: image.into(),
            }),
            _ => None,
        }
    }
}

enum Showing {
    Albums,
    Album(Entity<AlbumPage>),
    Image(Entity<ImagePage>),
    Settings,
}

pub struct Shell {
    history: Vec<Route>,
    showing: Showing,
    library: Entity<Library>,
    sign_in: Entity<SignInPage>,
    albums: Entity<AlbumsPage>,
    settings: Entity<SettingsPage>,
    _watch: Vec<Subscription>,
}

/// The shell, for pages to move the window with ([`go`], [`back`]).
struct Handle(WeakEntity<Shell>);
impl Global for Handle {}

/// Shows `route`, after what shows now.
pub fn go(route: Route, cx: &mut App) {
    if let Some(shell) = cx.try_global::<Handle>().and_then(|h| h.0.upgrade()) {
        shell.update(cx, |shell, cx| shell.show(route, cx));
    }
}

/// Shows `route` in place of what shows now: stepping between an album's
/// pictures, which back leaves together.
pub fn step(route: Route, cx: &mut App) {
    if let Some(shell) = cx.try_global::<Handle>().and_then(|h| h.0.upgrade()) {
        shell.update(cx, |shell, cx| {
            if shell.history.last() != Some(&route) {
                shell.history.pop();
                shell.history.push(route);
                shell.arrive(cx);
            }
        });
    }
}

/// Back to what showed before.
pub fn back(cx: &mut App) {
    if let Some(shell) = cx.try_global::<Handle>().and_then(|h| h.0.upgrade()) {
        shell.update(cx, |shell, cx| shell.back(cx));
    }
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let sign_in = cx.new(|cx| SignInPage::new(window, cx));
        let albums = cx.new(AlbumsPage::new);
        let settings = cx.new(SettingsPage::new);
        let asking = sheet::asking(cx);
        let mut watch = vec![
            cx.observe(&asking, |_, _, cx| cx.notify()),
            cx.observe(&library, |shell: &mut Shell, library, cx| {
                let signed_in = library.read(cx).signed_in();
                let session = library.read(cx).session.clone();
                pictures(cx).update(cx, |p, _| p.set_session(session));
                // Signed out: the next session starts at its albums.
                if !signed_in && shell.history.len() > 1 {
                    shell.history.truncate(1);
                    shell.history[0] = Route::Albums;
                    shell.showing = Showing::Albums;
                }
                cx.notify();
            }),
        ];
        watch.shrink_to_fit();
        cx.set_global(Handle(cx.entity().downgrade()));
        Self {
            history: vec![Route::Albums],
            showing: Showing::Albums,
            library,
            sign_in,
            albums,
            settings,
            _watch: watch,
        }
    }

    pub fn show(&mut self, route: Route, cx: &mut Context<Self>) {
        if self.history.last() == Some(&route) {
            return;
        }
        // Somewhere already in the history is gone back to, not stacked.
        if let Some(at) = self.history.iter().position(|r| *r == route) {
            self.history.truncate(at + 1);
        } else {
            self.history.push(route);
        }
        self.arrive(cx);
    }

    pub fn back(&mut self, cx: &mut Context<Self>) {
        if self.history.len() > 1 {
            self.history.pop();
            self.arrive(cx);
        }
    }

    fn arrive(&mut self, cx: &mut Context<Self>) {
        let route = self.history.last().cloned().unwrap_or(Route::Albums);
        self.showing = match route {
            Route::Albums => {
                self.library.update(cx, |lib, cx| lib.read_albums(cx));
                Showing::Albums
            }
            Route::Album(id) => Showing::Album(cx.new(|cx| AlbumPage::new(id, cx))),
            Route::Image { album, image } => {
                Showing::Image(cx.new(|cx| ImagePage::new(album, image, cx)))
            }
            Route::Settings => {
                self.library.update(cx, |lib, cx| lib.look_for_tools(cx));
                Showing::Settings
            }
        };
        cx.notify();
    }

    /// Files dropped on the window: to the album showing, or to a new album
    /// opened for them.
    fn dropped(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let files: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_file()).collect();
        if files.is_empty() || !self.library.read(cx).writes() {
            return;
        }
        landed(cx);
        match self.history.last() {
            Some(Route::Album(id)) | Some(Route::Image { album: id, .. }) => {
                let id = id.clone();
                self.library
                    .update(cx, |lib, cx| lib.upload(&id, files, cx));
            }
            _ => self.library.update(cx, |lib, cx| {
                lib.create_album(String::new(), files, cx, |id, cx| go(Route::Album(id), cx))
            }),
        }
    }

    fn toolbar(&self, window: &mut Window, cx: &mut Context<Self>) -> Toolbar {
        let route = self.history.last().cloned().unwrap_or(Route::Albums);
        let signed_in = self.library.read(cx).signed_in();
        let title = if signed_in { route.title() } else { "sign in" };
        let strip = moves_window(
            div()
                .id("title")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(ToolbarTitle::new(title)),
            window,
            cx,
        );
        let mut toolbar = Toolbar::new().under_window_buttons(true).principal(strip);
        if signed_in && self.history.len() > 1 {
            toolbar = toolbar.leading(
                ToolbarButton::new("back", Icon::Back, "back")
                    .help("back")
                    .on_click(cx.listener(|shell, _, _, cx| shell.back(cx))),
            );
        }
        if signed_in {
            toolbar = toolbar.trailing(
                ToolbarButton::new("settings", Icon::Settings, "settings")
                    .selected(route == Route::Settings)
                    .help("settings")
                    .on_click(|_, _, cx| go(Route::Settings, cx)),
            );
        }
        if draws_decorations(window) {
            toolbar = window_buttons(|_, _| {})
                .into_iter()
                .fold(toolbar, Toolbar::trailing);
        }
        toolbar
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        let library = self.library.read(cx);
        let page: AnyView = if !library.signed_in() {
            self.sign_in.clone().into()
        } else {
            match &self.showing {
                Showing::Albums => self.albums.clone().into(),
                Showing::Album(page) => page.clone().into(),
                Showing::Image(page) => page.clone().into(),
                Showing::Settings => self.settings.clone().into(),
            }
        };
        let writes = library.signed_in() && library.writes();
        let problem = library
            .signed_in()
            .then(|| library.problem.clone())
            .flatten()
            .map(|problem| {
                let library = self.library.clone();
                Banner::new(Icon::Warning, problem, Tone::Bad).action("dismiss", move |_, _, cx| {
                    library.update(cx, |lib, cx| lib.dismiss_problem(cx))
                })
            });
        div()
            .id("shell")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(look.palette.bg.hsla())
            // On a phone: clear of the status bar, the home indicator and
            // the keyboard. Nothing on the desktop.
            .clear_of_system(Clear::Keyboard, window)
            .child(self.toolbar(window, cx))
            .children(problem)
            .child(
                // Files dragged from outside light the page they would land
                // in, only while they can: signed in, with writes allowed.
                div()
                    .id("page")
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(writes, |page| {
                        page.drop_highlight::<ExternalPaths>(&look)
                            .on_drop(cx.listener(|shell, paths: &ExternalPaths, _, cx| {
                                shell.dropped(paths.paths().to_vec(), cx)
                            }))
                    })
                    .child(page),
            )
            .children(sheet::presented(window, cx).map(|s| sheet::layered(Layer::Sheet, s)))
            .children(sheet::overlay(window, cx).map(|q| sheet::layered(Layer::Question, q)))
    }
}
