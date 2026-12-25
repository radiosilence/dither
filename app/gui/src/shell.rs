//! The window: the toolbar with back, the photos and the albums to go to and
//! Settings, the page the route names, a problem's banner over it, and the
//! sheet and question over everything. Files dropped on the window go to the
//! album showing, into the library from its photos, or to a new album from
//! the albums page.
//!
//! On a touch screen the pages are a navigation stack (koan-kit's
//! `PageStack`): a page opened slides in over the one it left, back slides it
//! away, and a swipe from the leading edge takes it back under the finger.
//! Every page in the history is kept, so the one under is there to show.
//!
//! The window's ground is a wash of the picture in front: an album's cover,
//! the picture leading the album as it scrolls, or the picture open.

use std::path::PathBuf;
use std::time::Duration;

use dither_client::upload::within;
use koan_kit::app::*;
use koan_kit::components::sheet::{self, Layer};
use koan_kit::components::{
    Banner, BlurHeader, Clear, DropTarget as _, Elastic, PageBehind, PageStack, Refresh, Segmented,
    Stacked, Toolbar, ToolbarButton, ToolbarTitle, bar_inset, draws_decorations, landed,
    moves_window, page_shown, system_insets, window_buttons,
};
use koan_kit::theme::wash::{Wash, WindowWash};
use koan_kit::theme::{Icon, KoanTheme, Look, Tone};

use crate::album::AlbumPage;
use crate::albums::AlbumsPage;
use crate::compose::ComposePage;
use crate::image_page::ImagePage;
use crate::library::{Library, library};
use crate::pictures::pictures;
use crate::settings::SettingsPage;
use crate::sign_in::SignInPage;
use crate::timeline::PhotosPage;
use crate::work::blocking;

/// Where the window is.
#[derive(Clone, Debug, PartialEq)]
pub enum Route {
    /// Every photo of the library.
    Photos,
    Albums,
    Album(String),
    /// A photo, in an album or in the library.
    Image {
        album: Option<String>,
        image: String,
    },
    Settings,
    Broadcast,
    /// A share from another app, to post (`crate::compose`).
    Compose(String),
}

impl Route {
    fn title(&self) -> &'static str {
        match self {
            // Their own headers say which they are.
            Route::Photos | Route::Albums => "dïther",
            Route::Album(_) => "album",
            Route::Image { .. } => "photo",
            Route::Settings => "settings",
            Route::Broadcast => "live broadcast",
            Route::Compose(_) => "new post",
        }
    }

    /// A route named on the command line or for a screenshot:
    /// `photos`, `albums`, `settings`, `album:<id>`, `photo:<id>`,
    /// `image:<album>:<id>`.
    pub fn named(name: &str) -> Option<Route> {
        let mut parts = name.split(':');
        match (parts.next()?, parts.next(), parts.next()) {
            ("photos", None, None) => Some(Route::Photos),
            ("albums", None, None) => Some(Route::Albums),
            ("settings", None, None) => Some(Route::Settings),
            ("album", Some(id), None) => Some(Route::Album(id.into())),
            ("photo", Some(image), None) => Some(Route::Image {
                album: None,
                image: image.into(),
            }),
            ("image", Some(album), Some(image)) => Some(Route::Image {
                album: Some(album.into()),
                image: image.into(),
            }),
            _ => None,
        }
    }

    /// Which of [`PLACES`] it is in; past the last for one that is in neither.
    fn place(&self) -> usize {
        match self {
            Route::Photos | Route::Image { album: None, .. } => 0,
            Route::Albums | Route::Album(_) | Route::Image { .. } => 1,
            Route::Settings | Route::Broadcast | Route::Compose(_) => PLACES.len(),
        }
    }
}

/// Where the toolbar goes: the library's photos and its albums.
const PLACES: [(&str, Route); 2] = [("photos", Route::Photos), ("albums", Route::Albums)];

/// How long one picture's wash dissolves into the next: shorter than
/// kōan's between records, since pictures pass as fast as a finger moves.
const DISSOLVE: Duration = Duration::from_millis(1200);

#[derive(Clone)]
enum Showing {
    Photos,
    Albums,
    Album(Entity<AlbumPage>),
    Image(Entity<ImagePage>),
    Compose(Entity<ComposePage>),
    Settings,
    Broadcast(Entity<crate::broadcast::Page>),
}

pub struct Shell {
    /// Where the window has been, and the page drawn for each: the last is
    /// the one showing.
    history: Vec<(Route, Showing)>,
    /// The pages' motion on a touch screen.
    stack: PageStack,
    /// The page's ends giving under a finger or a trackpad, as iOS's do,
    /// and an album or the albums pulled down read again.
    elastic: Elastic,
    /// Whether the window is a touch screen's, as it last drew: there the
    /// pages slide.
    touch: bool,
    wash: Entity<Wash>,
    /// The path of the picture the wash is painted from.
    washed: Option<String>,
    library: Entity<Library>,
    sign_in: Entity<SignInPage>,
    photos: Entity<PhotosPage>,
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

/// The route showing, once the window is open.
pub fn showing(cx: &App) -> Option<Route> {
    let shell = cx.try_global::<Handle>()?.0.upgrade()?;
    Some(shell.read(cx).route())
}

/// Shows `route` in place of what shows now: stepping between photos, which
/// back leaves together.
pub fn step(route: Route, cx: &mut App) {
    if let Some(shell) = cx.try_global::<Handle>().and_then(|h| h.0.upgrade()) {
        shell.update(cx, |shell, cx| {
            if shell.route() != route {
                let page = shell.page(&route, cx);
                shell.history.pop();
                shell.history.push((route, page));
                shell.follow_picture(cx);
                cx.notify();
            }
        });
    }
}

/// The picture in front has changed: the wash follows it.
pub fn follow_picture(cx: &mut App) {
    if let Some(shell) = cx.try_global::<Handle>().and_then(|h| h.0.upgrade()) {
        shell.update(cx, |shell, cx| shell.follow_picture(cx));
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
        let photos = cx.new(PhotosPage::new);
        let albums = cx.new(AlbumsPage::new);
        let settings = cx.new(SettingsPage::new);
        let asking = sheet::asking(cx);
        let active = window.is_window_active();
        let wash = cx.new(|cx| {
            let mut wash = Wash::new().dissolving_over(DISSOLVE);
            wash.drift(active, cx);
            wash
        });
        let mut watch = vec![
            koan_kit::theme::follow_appearance(window, cx),
            // Still while another window is in front, presenting nothing.
            cx.observe_window_activation(window, |shell: &mut Shell, window, cx| {
                let active = window.is_window_active();
                shell.wash.update(cx, |wash, cx| wash.drift(active, cx));
            }),
            cx.observe_global::<KoanTheme>(|_, cx| cx.notify()),
            // A picture arriving may be the one the wash waits for.
            cx.observe(&pictures(cx), |shell: &mut Shell, _, cx| {
                shell.follow_picture(cx)
            }),
            cx.observe(&asking, |_, _, cx| cx.notify()),
            cx.observe(&library, |shell: &mut Shell, library, cx| {
                let signed_in = library.read(cx).signed_in();
                let session = library.read(cx).session.clone();
                pictures(cx).update(cx, |p, _| p.set_session(session));
                // Signed out: the next session starts at its albums.
                if !signed_in && (shell.history.len() > 1 || shell.route() != Route::Albums) {
                    shell.history = vec![(Route::Albums, Showing::Albums)];
                    shell.stack = PageStack::new();
                }
                shell.follow_picture(cx);
                cx.notify();
            }),
        ];
        watch.shrink_to_fit();
        cx.set_global(Handle(cx.entity().downgrade()));
        Self {
            history: vec![(Route::Albums, Showing::Albums)],
            stack: PageStack::new(),
            elastic: Elastic::new(),
            touch: false,
            wash,
            washed: None,
            library,
            sign_in,
            photos,
            albums,
            settings,
            _watch: watch,
        }
    }

    /// The route showing.
    fn route(&self) -> Route {
        self.history
            .last()
            .map(|(route, _)| route.clone())
            .unwrap_or(Route::Albums)
    }

    pub fn show(&mut self, route: Route, cx: &mut Context<Self>) {
        if self.route() == route {
            return;
        }
        // Somewhere already in the history is gone back to, not stacked.
        if let Some(at) = self.history.iter().position(|(r, _)| *r == route) {
            self.history.truncate(at + 1);
            self.returned(cx);
            return;
        }
        let page = self.page(&route, cx);
        self.history.push((route, page));
        if self.touch {
            PageStack::enter(self, cx);
        }
        self.arrived_at(cx);
    }

    /// Shows `route`, one of [`PLACES`], with nothing before it to go back to.
    fn start_at(&mut self, route: Route, cx: &mut Context<Self>) {
        if self.route() == route {
            return;
        }
        let page = self.page(&route, cx);
        self.history = vec![(route, page)];
        self.stack = PageStack::new();
        self.arrived_at(cx);
    }

    /// Back to the page before: on a touch screen the page slides away
    /// first.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        if self.touch {
            PageStack::back(self, cx);
        } else if self.can_go_back(cx) {
            self.went_back(cx);
        }
    }

    /// The page drawn for `route`, made for it.
    fn page(&mut self, route: &Route, cx: &mut Context<Self>) -> Showing {
        match route {
            Route::Photos => Showing::Photos,
            Route::Albums => Showing::Albums,
            Route::Album(id) => {
                let id = id.clone();
                Showing::Album(cx.new(|cx| AlbumPage::new(id, cx)))
            }
            Route::Image { album, image } => {
                let (album, image) = (album.clone(), image.clone());
                Showing::Image(cx.new(|cx| ImagePage::new(album, image, cx)))
            }
            Route::Compose(name) => {
                let name = name.clone();
                Showing::Compose(cx.new(|cx| ComposePage::new(name, cx)))
            }
            Route::Settings => Showing::Settings,
            Route::Broadcast => Showing::Broadcast(cx.new(crate::broadcast::Page::new)),
        }
    }

    /// A page kept in the history is showing again: what it shows is read
    /// again, as it may have changed while it was underneath (a picture
    /// deleted, a caption written).
    fn returned(&mut self, cx: &mut Context<Self>) {
        match self.history.last().map(|(_, page)| page.clone()) {
            Some(Showing::Album(page)) => page.update(cx, |page, cx| page.reload(cx)),
            Some(Showing::Broadcast(page)) => page.update(cx, |page, cx| page.reload(cx)),
            Some(Showing::Image(page)) => page.update(cx, |page, cx| page.reload(cx)),
            _ => {}
        }
        self.arrived_at(cx);
    }

    /// The page showing has come to the front, opened or gone back to: the
    /// photos or the albums are read again and Settings looks for the tools.
    fn arrived_at(&mut self, cx: &mut Context<Self>) {
        match self.route() {
            Route::Photos => self.library.update(cx, |lib, cx| lib.read_timeline(cx)),
            Route::Albums => self.library.update(cx, |lib, cx| lib.read_albums(cx)),
            Route::Settings => self.library.update(cx, |lib, cx| lib.look_for_tools(cx)),
            Route::Album(_) | Route::Image { .. } | Route::Compose(_) | Route::Broadcast => {}
        }
        self.follow_picture(cx);
        cx.notify();
    }

    /// The path of the picture in front: the one open, or the photos' or an
    /// album's leading as it scrolls, an album's cover at its top. `None` on a
    /// page of no picture.
    fn picture(&self, cx: &App) -> Option<String> {
        let library = self.library.read(cx);
        if !library.signed_in() {
            return None;
        }
        let path = match &self.history.last()?.1 {
            Showing::Album(page) => {
                let page = page.read(cx);
                page.leading(cx)
                    .or_else(|| library.album(page.id())?.thumb.clone())
            }
            Showing::Image(page) => page.read(cx).thumb(cx),
            Showing::Photos => self.photos.read(cx).leading(cx),
            Showing::Albums | Showing::Compose(_) | Showing::Settings | Showing::Broadcast(_) => {
                None
            }
        };
        path.filter(|path| !path.is_empty())
    }

    /// Paints the wash from the picture in front, once it is here: until
    /// then the wash stays as it was.
    fn follow_picture(&mut self, cx: &mut Context<Self>) {
        let path = self.picture(cx);
        if path == self.washed {
            return;
        }
        let sleeve = match &path {
            None => None,
            Some(path) => {
                let sleeve = pictures(cx).update(cx, |pictures, cx| pictures.sleeve(path, cx));
                if sleeve.is_none() {
                    return;
                }
                sleeve
            }
        };
        self.washed = path;
        self.wash.update(cx, |wash, cx| wash.set_sleeve(sleeve, cx));
    }

    /// Files dropped on the window, and those in folders dropped on it: to the
    /// album showing, into the library from its photos, or to a new album
    /// opened for them.
    fn dropped(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.library.read(cx).writes() {
            return;
        }
        landed(cx);
        let route = self.route();
        cx.spawn(async move |this, cx| {
            let files = blocking(move || within(paths)).await.unwrap_or_default();
            if !files.is_empty() {
                this.update(cx, |shell, cx| shell.take(route, files, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn take(&mut self, route: Route, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        match route {
            Route::Album(id)
            | Route::Image {
                album: Some(id), ..
            } => {
                self.library
                    .update(cx, |lib, cx| lib.upload(Some(&id), files, cx));
            }
            Route::Photos | Route::Image { album: None, .. } => {
                self.library
                    .update(cx, |lib, cx| lib.upload(None, files, cx));
            }
            _ => self.library.update(cx, |lib, cx| {
                lib.create_album(String::new(), files, cx, |id, cx| go(Route::Album(id), cx))
            }),
        }
    }

    fn toolbar(&self, window: &mut Window, cx: &mut Context<Self>) -> Toolbar {
        let route = self.route();
        let signed_in = self.library.read(cx).signed_in();
        let stands = match self.history.last() {
            Some((_, Showing::Image(page))) if signed_in => page.read(cx).stands(cx),
            _ => None,
        };
        let title = match stands {
            Some(stands) => stands,
            None if signed_in => route.title().to_string(),
            None => "sign in".to_string(),
        };
        let place = route.place();
        let mut places = signed_in.then(|| {
            Segmented::new("places", PLACES.iter().map(|(name, _)| name), place)
                .named("go to")
                .on_change(cx.listener(|shell, at: &usize, _, cx| {
                    if let Some((_, route)) = PLACES.get(*at) {
                        shell.start_at(route.clone(), cx);
                    }
                }))
        });
        // A phone has room for them only in the title's place, on the pages
        // they go to.
        let compact = Look::of(window, cx).compact;
        let middle = match places.take_if(|_| compact) {
            Some(places) if matches!(route, Route::Photos | Route::Albums) => {
                places.into_any_element()
            }
            _ => ToolbarTitle::new(title).into_any_element(),
        };
        let strip = moves_window(
            div()
                .id("title")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(middle),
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
        if let Some(places) = places {
            toolbar = toolbar.trailing(places);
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

impl Stacked for Shell {
    fn page_stack(&mut self) -> &mut PageStack {
        &mut self.stack
    }

    fn can_go_back(&self, cx: &App) -> bool {
        self.history.len() > 1 && self.library.read(cx).signed_in()
    }

    fn went_back(&mut self, cx: &mut Context<Self>) {
        if self.history.len() > 1 {
            self.history.pop();
            self.returned(cx);
        }
    }
}

/// The page showing, read again from the server: what a pull from its top
/// asks.
fn read_again(cx: &mut App) {
    if let Some(shell) = cx.try_global::<Handle>().and_then(|h| h.0.upgrade()) {
        shell.update(cx, |shell, cx| shell.returned(cx));
    }
}

/// A key for the page `route` shows, which `Elastic` keeps a pull by.
fn key(route: &Route) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{route:?}").hash(&mut hasher);
    hasher.finish()
}

/// A page as the window draws it.
fn view(showing: &Showing, shell: &Shell) -> AnyView {
    match showing {
        Showing::Photos => shell.photos.clone().into(),
        Showing::Albums => shell.albums.clone().into(),
        Showing::Album(page) => page.clone().into(),
        Showing::Image(page) => page.clone().into(),
        Showing::Compose(page) => page.clone().into(),
        Showing::Settings => shell.settings.clone().into(),
        Showing::Broadcast(page) => page.clone().into(),
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        self.touch = look.touch;
        // The photos, the albums and an album are read again when pulled down
        // from the top.
        let route = self.route();
        let pull = {
            let library = self.library.read(cx);
            let reads = matches!(route, Route::Photos | Route::Albums | Route::Album(_));
            (library.signed_in() && reads).then(|| Refresh {
                top: bar_inset(window, cx),
                busy: library.reading > 0,
                color: look.palette.muted.hsla(),
                start: std::rc::Rc::new(|_, cx| read_again(cx)),
            })
        };
        page_shown(key(&route), window, cx);
        self.elastic.refresh(key(&route), pull, window, cx);
        let library = self.library.read(cx);
        let page: AnyView = match self.history.last() {
            Some((_, showing)) if library.signed_in() => view(showing, self),
            _ => self.sign_in.clone().into(),
        };
        // The page under the one in front, while it slides.
        let under = (library.signed_in() && self.stack.shows_under())
            .then(|| self.history.iter().rev().nth(1))
            .flatten()
            .map(|(route, showing)| {
                PageBehind::new(key(route), view(showing, self)).into_any_element()
            });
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
        let notice = library.notice.clone().map(|notice| {
            let library = self.library.clone();
            Banner::new(Icon::Info, notice, Tone::Muted).action("dismiss", move |_, _, cx| {
                library.update(cx, |lib, cx| lib.dismiss_notice(cx))
            })
        });
        let insets = system_insets(Clear::Keyboard, window);
        // Less transparency asked for: the bare ground.
        let wash = (!look.opaque).then_some(&self.wash);
        WindowWash::set(window, wash, cx);
        let wash = wash.map(|wash| {
            div()
                .absolute()
                .inset_0()
                .child(AnyView::from(wash.clone()).cached(StyleRefinement::default().size_full()))
        });
        div()
            .id("shell")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(look.palette.bg.hsla())
            // On a phone: clear of the notch, the home indicator and the
            // keyboard, with the page running up under the status bar.
            // Nothing on the desktop.
            .pl(insets.left)
            .pr(insets.right)
            .pb(insets.bottom)
            .children(wash)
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
                    // The swipe from the leading edge, on a touch screen.
                    .on_back_gesture(cx.listener(|shell, event, window, cx| {
                        PageStack::gesture(shell, event, window, cx)
                    }))
                    .child(
                        self.elastic
                            .wrap(self.stack.draw(page, under, &look), window, cx),
                    ),
            )
            // Over the page, which scrolls under it, up under the status bar,
            // with the banners below it.
            .child(
                BlurHeader::new("bar")
                    .toolbar(self.toolbar(window, cx))
                    .notices(div().children(problem).children(notice))
                    .clear_of(insets),
            )
            .children(sheet::presented(window, cx).map(|s| sheet::layered(Layer::Sheet, s)))
            .children(sheet::overlay(window, cx).map(|q| sheet::layered(Layer::Question, q)))
    }
}
