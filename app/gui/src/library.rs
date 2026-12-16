//! What the window shows, held whether or not a page shows it: the session,
//! the albums, each album and picture once read, the uploads, and what went
//! wrong last. Pages read it and ask it to act; it does the asking on
//! threads of its own ([`crate::work`]) and notifies them when an answer
//! lands. The server's change feed says when to read again, so nothing
//! here asks on a timer.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use dither_client::api::{Album, AlbumDetail, AlbumEdit, Albums, ImageDetail, Me, Status};
use dither_client::changes::{self, Change};
use dither_client::config::{self, Account, Config, Encoding};
use dither_client::encode::Tools;
use dither_client::upload::{Files, Item, Uploads};
use dither_client::{Client, Error, Stop};
use futures::StreamExt as _;
use futures::channel::mpsc;
use koan_kit::app::*;

use crate::work::blocking;

/// The account signed in to: a client holding its token, and what the
/// server said of the account and itself.
#[derive(Clone)]
pub struct Session {
    pub client: Client,
    pub me: Me,
}

pub struct Library {
    pub config: Config,
    pub session: Option<Session>,
    /// Reading the account kept from last time, or signing in.
    pub opening: bool,
    /// Why the last thing asked for did not happen, until put away.
    pub problem: Option<String>,
    /// Something worth saying that is not a problem: the app was updated.
    pub notice: Option<String>,
    pub albums: Option<Albums>,
    /// Each album as last read, by id.
    pub details: HashMap<String, AlbumDetail>,
    /// Each picture as last read, by id.
    pub images: HashMap<String, ImageDetail>,
    /// Videos' progress on the server, in thousandths, by image.
    pub progress: HashMap<String, u16>,
    uploads: Option<Arc<Uploads>>,
    /// The uploads as last told: what the pages draw.
    pub sending: Vec<Item>,
    /// How many things chosen from Photos it is still handing over, which
    /// it may be converting first (`photos`).
    pub fetching: usize,
    /// How many requests to the server are in flight: a page pulled to
    /// refresh is held open while any is.
    pub reading: usize,
    /// ffmpeg, as last looked for: what Settings says of encoding here.
    pub tools: Option<Result<Tools, String>>,
    feed: Option<Stop>,
    /// Made-up albums, for screenshots: nothing is asked of a server.
    pub demo: bool,
}

/// How often a running app asks whether its session is in its last week.
/// The server renews only then, so asking twice a day loses nothing and
/// costs a request.
const RENEW_EVERY: Duration = Duration::from_secs(12 * 60 * 60);

/// The library, as the app's global.
pub struct Shared(pub Entity<Library>);
impl Global for Shared {}

pub fn library(cx: &App) -> Entity<Library> {
    cx.global::<Shared>().0.clone()
}

impl Drop for Library {
    fn drop(&mut self) {
        if let Some(feed) = &self.feed {
            feed.stop();
        }
    }
}

impl Library {
    pub fn new(config: Config, cx: &mut Context<Self>) -> Self {
        let demo = std::env::var_os("DITHER_APP_DEMO").is_some();
        let mut library = Self {
            config,
            session: None,
            opening: false,
            problem: None,
            notice: None,
            albums: None,
            details: HashMap::new(),
            images: HashMap::new(),
            progress: HashMap::new(),
            uploads: None,
            sending: Vec::new(),
            tools: None,
            fetching: 0,
            reading: 0,
            feed: None,
            demo,
        };
        if demo {
            crate::demo::fill(&mut library);
        } else {
            library.resume(cx);
        }
        library
    }

    pub fn signed_in(&self) -> bool {
        self.demo || self.session.is_some()
    }

    /// Whether the account may change anything: readonly accounts look.
    pub fn writes(&self) -> bool {
        self.demo || self.session.as_ref().is_some_and(|s| s.me.account.writes())
    }

    pub fn album(&self, id: &str) -> Option<&Album> {
        self.details
            .get(id)
            .map(|d| &d.album)
            .or_else(|| self.albums.as_ref()?.albums.iter().find(|a| a.id == id))
    }

    /// The account kept from last time, if its session still holds.
    fn resume(&mut self, cx: &mut Context<Self>) {
        let Some(account) = self.config.settings.account.clone() else {
            return;
        };
        let client = match Client::new(&account.server, Some(account.token.clone())) {
            Ok(client) => client,
            Err(e) => {
                self.problem = Some(e);
                return;
            }
        };
        self.opening = true;
        cx.spawn(async move |this, cx| {
            // The session is renewed here, before anything else holds the
            // client, so the old one can be ended once the new is kept
            // without cutting off a request in flight. A renewal that fails
            // leaves the session as it was: it is asked for again next time.
            let opened = blocking(move || {
                let mut client = client;
                let me = client.me()?;
                let old = client.token().map(str::to_string);
                let renewed = client.renew(&me).ok().flatten().and(old);
                Ok::<_, Error>((client, me, renewed))
            })
            .await;
            this.update(cx, |lib, cx| {
                lib.opening = false;
                match opened {
                    Some(Ok((client, me, renewed))) => {
                        if let Some(old) = renewed {
                            lib.renewed(&account, &client, old, cx);
                        }
                        lib.start(Session { client, me }, cx)
                    }
                    Some(Err(Error::SignedOut)) => lib.ended(cx),
                    // The server is down or this machine is offline: the
                    // account stays, and Sign In says why it waits.
                    Some(Err(e)) => lib.problem = Some(e.to_string()),
                    None => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Keep a renewed session's token, then end the session it replaced. The
    /// old one is ended only once the new one is kept, so a token that could
    /// not be written leaves both running, and the old one runs out on its
    /// own within the week.
    fn renewed(&mut self, account: &Account, client: &Client, old: String, cx: &mut Context<Self>) {
        let kept = Account {
            token: client.token().unwrap_or_default().to_string(),
            ..account.clone()
        };
        if let Err(e) = self.config.set_account(Some(kept)) {
            eprintln!("dither: keeping the renewed session: {e}");
            return;
        }
        if let Ok(old) = Client::new(&account.server, Some(old)) {
            end_session(old, cx);
        }
    }

    pub fn sign_in(
        &mut self,
        server: String,
        username: String,
        password: String,
        cx: &mut Context<Self>,
    ) {
        let mut client = match Client::new(&server, None) {
            Ok(client) => client,
            Err(e) => {
                self.problem = Some(e);
                cx.notify();
                return;
            }
        };
        self.opening = true;
        self.problem = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let signed = blocking(move || {
                let signed = client.sign_in(&username, &password)?;
                let me = client.me()?;
                Ok::<_, Error>((client, me, signed.account.username))
            })
            .await;
            this.update(cx, |lib, cx| {
                lib.opening = false;
                match signed {
                    Some(Ok((client, me, username))) => {
                        let account = Account {
                            server: client.server().as_str().trim_end_matches('/').to_string(),
                            username,
                            token: client.token().unwrap_or_default().to_string(),
                        };
                        if let Err(e) = lib.config.set_account(Some(account)) {
                            lib.problem = Some(format!("signed in, but {e}"));
                        }
                        lib.start(Session { client, me }, cx);
                    }
                    Some(Err(e)) => lib.problem = Some(e.to_string()),
                    None => lib.problem = Some("signing in failed here".into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Ends the session here and on the server.
    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        if let Some(mut session) = self.session.clone() {
            std::thread::spawn(move || {
                let _ = session.client.sign_out();
            });
        }
        self.forget(None, cx);
    }

    /// The server ended the session: its token lapsed or was signed out
    /// elsewhere.
    fn ended(&mut self, cx: &mut Context<Self>) {
        self.forget(Some("the session ended: sign in again".into()), cx);
    }

    fn forget(&mut self, problem: Option<String>, cx: &mut Context<Self>) {
        if let Some(feed) = self.feed.take() {
            feed.stop();
        }
        self.session = None;
        self.uploads = None;
        self.sending.clear();
        self.albums = None;
        self.details.clear();
        self.images.clear();
        self.problem = problem;
        if let Err(e) = self.config.set_account(None) {
            self.problem = Some(e);
        }
        cx.notify();
    }

    /// A session begun: its uploader, its change feed, its albums.
    fn start(&mut self, session: Session, cx: &mut Context<Self>) {
        self.problem = None;
        self.session = Some(session.clone());
        self.follow(&session, cx);
        self.keep_renewed(session.client.token().unwrap_or_default().to_string(), cx);
        let (tx, mut rx) = mpsc::unbounded::<()>();
        let uploads = Arc::new(Uploads::new(
            session.client.clone(),
            session.me.clone(),
            self.config.settings.encoding.clone(),
            config::scratch(),
            move || {
                let _ = tx.unbounded_send(());
            },
        ));
        self.uploads = Some(uploads.clone());
        let weak = Arc::downgrade(&uploads);
        cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                // A burst of changes is drawn once.
                while rx.try_recv().is_ok() {}
                let Some(uploads) = weak.upgrade() else { break };
                let items = uploads.items();
                if this.update(cx, |lib, cx| lib.sent(items, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        self.refresh(cx);
    }

    /// Ask every [`RENEW_EVERY`] whether the session, whose token is
    /// `token`, is in its last week, and take the new one the server gives
    /// then, so an app left running is not signed out when its session runs
    /// out. Ends once the session is no longer this one: signed out, or
    /// another signed in.
    fn keep_renewed(&mut self, token: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut token = token;
            loop {
                cx.background_executor().timer(RENEW_EVERY).await;
                let Ok(Some(session)) = this.read_with(cx, |lib, _| {
                    lib.session
                        .clone()
                        .filter(|s| s.client.token() == Some(token.as_str()))
                }) else {
                    break;
                };
                // A renewal that fails leaves the session as it was, to be
                // asked for again next time.
                let renewed = blocking(move || {
                    let mut client = session.client;
                    match client.renew(&session.me) {
                        Ok(Some(_)) => Some(client),
                        _ => None,
                    }
                })
                .await
                .flatten();
                let Some(client) = renewed else { continue };
                let next = client.token().unwrap_or_default().to_string();
                match this.update(cx, |lib, cx| lib.take_renewed(&token, client, cx)) {
                    Ok(true) => token = next,
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        })
        .detach();
    }

    /// Hold the session `client` renewed from the one whose token is `old`:
    /// kept for next time, and handed to everything that asks the server. The
    /// old session is left to run out on its own within the week, so nothing
    /// already asking with it, an upload's chunk or the change feed, is cut
    /// off. False when the new token was not taken: the session changed
    /// meanwhile, or the new token could not be kept, and the new session is
    /// ended.
    fn take_renewed(&mut self, old: &str, client: Client, cx: &mut Context<Self>) -> bool {
        let kept = match (&self.session, &self.config.settings.account) {
            (Some(session), Some(account)) if session.client.token() == Some(old) => Account {
                token: client.token().unwrap_or_default().to_string(),
                ..account.clone()
            },
            _ => {
                end_session(client, cx);
                return false;
            }
        };
        if let Err(e) = self.config.set_account(Some(kept)) {
            eprintln!("dither: keeping the renewed session: {e}");
            end_session(client, cx);
            return false;
        }
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        session.client = client;
        let session = session.clone();
        if let Some(uploads) = &self.uploads {
            uploads.set_session(session.client.clone(), session.me.clone());
        }
        if let Some(feed) = self.feed.take() {
            feed.stop();
        }
        self.follow(&session, cx);
        cx.notify();
        true
    }

    fn sent(&mut self, items: Vec<Item>, cx: &mut Context<Self>) {
        self.sending = items;
        cx.notify();
    }

    /// The change feed, on a thread of its own, until the session ends.
    fn follow(&mut self, session: &Session, cx: &mut Context<Self>) {
        enum Heard {
            Change(Change),
            Ended,
        }
        let stop = Stop::new();
        self.feed = Some(stop.clone());
        let (tx, mut rx) = mpsc::unbounded::<Heard>();
        let session = session.clone();
        std::thread::Builder::new()
            .name("dither-changes".into())
            .spawn(move || {
                let each = |change| {
                    let _ = tx.unbounded_send(Heard::Change(change));
                };
                if changes::follow(&session.client, &session.me, &stop, each).is_err() {
                    let _ = tx.unbounded_send(Heard::Ended);
                }
            })
            .expect("a thread");
        cx.spawn(async move |this, cx| {
            while let Some(heard) = rx.next().await {
                let alive = this.update(cx, |lib, cx| match heard {
                    Heard::Change(change) => lib.changed(change, cx),
                    Heard::Ended => lib.ended(cx),
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn changed(&mut self, change: Change, cx: &mut Context<Self>) {
        // An event carries the videos that moved since the last one; the
        // rest keep their figures until they are made.
        if change.mine {
            let making: HashSet<&str> = self
                .details
                .values()
                .flat_map(|d| d.images.iter())
                .filter(|i| i.status == Status::Processing)
                .map(|i| i.id.as_str())
                .collect();
            self.progress.retain(|id, _| making.contains(id.as_str()));
        }
        self.progress.extend(change.progress);
        if change.mine {
            self.refresh(cx);
        }
        cx.notify();
    }

    /// Reads again everything a page shows: the albums, and each album
    /// and picture already read.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.read_albums(cx);
        let albums: Vec<String> = self
            .details
            .values()
            .map(|d| d.album.href.clone())
            .collect();
        for href in albums {
            self.read_album(&href, cx);
        }
        let images: Vec<String> = self.images.values().map(|d| d.image.href.clone()).collect();
        for href in images {
            self.read_image(&href, cx);
        }
    }

    /// Runs `job` with the session on a thread of its own, then `done` with
    /// its answer here. A refusal becomes the problem shown; a session the
    /// server ended signs out.
    pub fn call<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        job: impl FnOnce(&Session) -> Result<T, Error> + Send + 'static,
        done: impl FnOnce(&mut Library, T, &mut Context<Library>) + 'static,
    ) {
        self.call_or(cx, job, done, |_| {});
    }

    /// `call`, with `failed` run when the job did not happen: signed out,
    /// in the demo, or the job's error (which `problem` says).
    pub fn call_or<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        job: impl FnOnce(&Session) -> Result<T, Error> + Send + 'static,
        done: impl FnOnce(&mut Library, T, &mut Context<Library>) + 'static,
        failed: impl FnOnce(&mut App) + 'static,
    ) {
        let Some(session) = self.session.clone().filter(|_| !self.demo) else {
            cx.defer(failed);
            return;
        };
        self.reading += 1;
        cx.spawn(async move |this, cx| {
            let answer = blocking(move || job(&session)).await;
            this.update(cx, |lib, cx| {
                lib.reading = lib.reading.saturating_sub(1);
                match answer {
                    Some(Ok(value)) => done(lib, value, cx),
                    failure => {
                        match failure {
                            Some(Err(Error::SignedOut)) => lib.ended(cx),
                            Some(Err(e)) => lib.problem = Some(e.to_string()),
                            _ => lib.problem = Some("that failed here".into()),
                        }
                        cx.defer(failed);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn read_albums(&mut self, cx: &mut Context<Self>) {
        self.call(
            cx,
            |s| s.client.albums(&s.me),
            |lib, albums, _| lib.albums = Some(albums),
        );
    }

    pub fn read_album(&mut self, href: &str, cx: &mut Context<Self>) {
        let href = href.to_string();
        let id = href.rsplit('/').next().unwrap_or_default().to_string();
        self.call(
            cx,
            move |s| match s.client.album(&href) {
                Err(Error::NotFound) => Ok(None),
                read => read.map(Some),
            },
            move |lib, detail, _| match detail {
                Some(detail) => {
                    lib.details.insert(detail.album.id.clone(), detail);
                }
                // Deleted elsewhere: its page says so.
                None => {
                    lib.details.remove(&id);
                }
            },
        );
    }

    pub fn read_image(&mut self, href: &str, cx: &mut Context<Self>) {
        let href = href.to_string();
        let id = href.rsplit('/').next().unwrap_or_default().to_string();
        self.call(
            cx,
            move |s| match s.client.image(&href) {
                Err(Error::NotFound) => Ok(None),
                read => read.map(Some),
            },
            move |lib, detail, _| match detail {
                Some(detail) => {
                    lib.images.insert(detail.image.id.clone(), detail);
                }
                None => {
                    lib.images.remove(&id);
                }
            },
        );
    }

    /// A new album titled `title` (the server's default when empty), sent
    /// `files`, and handed to `opened` once made.
    pub fn create_album(
        &mut self,
        title: String,
        files: impl Into<Files>,
        cx: &mut Context<Self>,
        opened: impl FnOnce(String, &mut App) + 'static,
    ) {
        self.create_album_or(title, files, cx, |made, cx| opened(made.id, cx), |_| {});
    }

    /// `create_album`, handing `made` the album as made, or running `failed`
    /// when it was not.
    pub fn create_album_or(
        &mut self,
        title: String,
        files: impl Into<Files>,
        cx: &mut Context<Self>,
        made: impl FnOnce(Album, &mut App) + 'static,
        failed: impl FnOnce(&mut App) + 'static,
    ) {
        let files = files.into();
        let opened = made;
        self.call_or(
            cx,
            move |s| s.client.create_album(&s.me, &title),
            move |lib, made, cx| {
                if let (Some(uploads), false) = (&lib.uploads, files.paths.is_empty()) {
                    let album = Album {
                        id: made.id.clone(),
                        uploads: made.uploads.clone(),
                        ..Album::default()
                    };
                    uploads.add(&album, files);
                }
                lib.read_albums(cx);
                lib.read_album(&made.href, cx);
                let album = Album {
                    id: made.id,
                    href: made.href,
                    uploads: made.uploads,
                    ..Album::default()
                };
                cx.defer(move |cx| opened(album, cx));
            },
            failed,
        );
    }

    pub fn edit_album(&mut self, id: &str, edit: AlbumEdit, cx: &mut Context<Self>) {
        let Some(album) = self.album(id).cloned() else {
            return;
        };
        // Drawn at once; the server's answer is read back after.
        if let Some(detail) = self.details.get_mut(id) {
            if let Some(title) = &edit.title {
                detail.album.title = title.clone();
            }
            if let Some(description) = &edit.description {
                detail.album.description = description.clone();
            }
            if let Some(private) = edit.private {
                detail.album.private = private;
            }
        }
        let href = album.href.clone();
        self.call(
            cx,
            move |s| s.client.edit_album(&album, &edit),
            move |lib, (), cx| {
                lib.read_album(&href, cx);
                lib.read_albums(cx);
            },
        );
        cx.notify();
    }

    /// Puts the album's pictures in the order of `ids`.
    pub fn reorder(&mut self, album: &str, ids: Vec<String>, cx: &mut Context<Self>) {
        let Some(detail) = self.details.get_mut(album) else {
            return;
        };
        // Drawn in the new order at once.
        detail.images.sort_by_key(|image| {
            ids.iter()
                .position(|id| *id == image.id)
                .unwrap_or(usize::MAX)
        });
        let album = detail.album.clone();
        self.call(
            cx,
            move |s| s.client.reorder(&album, &ids).map(|()| album.href),
            |lib, href, cx| lib.read_album(&href, cx),
        );
        cx.notify();
    }

    pub fn delete_album(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(album) = self.album(id).cloned() else {
            return;
        };
        let id = id.to_string();
        self.call(
            cx,
            move |s| s.client.delete_album(&album),
            move |lib, (), cx| {
                lib.details.remove(&id);
                lib.read_albums(cx);
            },
        );
    }

    pub fn set_cover(&mut self, album: &str, image: String, cx: &mut Context<Self>) {
        let Some(album) = self.album(album).cloned() else {
            return;
        };
        self.call(
            cx,
            move |s| s.client.set_cover(&album, &image).map(|()| album.href),
            |lib, href, cx| {
                lib.read_album(&href, cx);
                lib.read_albums(cx);
            },
        );
    }

    pub fn set_caption(&mut self, image: &str, caption: String, cx: &mut Context<Self>) {
        let Some(detail) = self.images.get_mut(image) else {
            return;
        };
        if detail.image.caption == caption {
            return;
        }
        detail.image.caption = caption.clone();
        let image = detail.image.clone();
        self.call(
            cx,
            move |s| s.client.set_caption(&image, &caption),
            |_, (), _| {},
        );
    }

    /// Moves `ids` to album `to`, or to a new album titled `title`.
    pub fn move_images(
        &mut self,
        ids: Vec<String>,
        to: Option<String>,
        title: String,
        cx: &mut Context<Self>,
    ) {
        self.call(
            cx,
            move |s| s.client.move_images(&s.me, &ids, to.as_deref(), &title),
            |lib, _, cx| lib.refresh(cx),
        );
    }

    pub fn delete_images(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        self.call(
            cx,
            move |s| s.client.delete_images(&s.me, &ids),
            |lib, gone, cx| {
                for id in gone {
                    lib.images.remove(&id);
                }
                lib.refresh(cx);
            },
        );
    }

    /// Sends `files` to album `album`, in this order.
    pub fn upload(&mut self, album: &str, files: impl Into<Files>, cx: &mut Context<Self>) {
        let (Some(uploads), Some(album)) = (&self.uploads, self.album(album)) else {
            return;
        };
        uploads.add(album, files);
        cx.notify();
    }

    pub fn uploads(&self) -> Option<&Arc<Uploads>> {
        self.uploads.as_ref()
    }

    pub fn set_encoding(&mut self, encoding: Encoding, cx: &mut Context<Self>) {
        if let Some(uploads) = &self.uploads {
            uploads.set_encoding(encoding.clone());
        }
        let paths_moved = encoding.ffmpeg != self.config.settings.encoding.ffmpeg
            || encoding.ffprobe != self.config.settings.encoding.ffprobe;
        if let Err(e) = self.config.set_encoding(encoding) {
            self.problem = Some(e);
        }
        if paths_moved {
            self.look_for_tools(cx);
        }
        cx.notify();
    }

    /// Keeps the update settings, and has the updater follow them.
    #[cfg(not(target_os = "ios"))]
    pub fn set_updates(&mut self, updates: dither_client::config::Updates, cx: &mut Context<Self>) {
        if let Err(e) = self.config.set_updates(updates) {
            self.problem = Some(e);
        }
        crate::updates::follow(&self.config.settings.updates, cx);
        cx.notify();
    }

    /// Looks for ffmpeg, for Settings to say whether encoding here can be
    /// done.
    pub fn look_for_tools(&mut self, cx: &mut Context<Self>) {
        let encoding = self.config.settings.encoding.clone();
        cx.spawn(async move |this, cx| {
            let found = blocking(move || {
                Tools::find(encoding.ffmpeg.as_deref(), encoding.ffprobe.as_deref())
            })
            .await;
            this.update(cx, |lib, cx| {
                lib.tools = found;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        cx.notify();
    }

    pub fn dismiss_problem(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        cx.notify();
    }
}

/// End `client`'s session on the server, off the UI thread, minding nothing
/// that goes wrong: one left running runs out on its own.
fn end_session(mut client: Client, cx: &mut Context<Library>) {
    cx.spawn(async move |_, _| {
        blocking(move || {
            client.sign_out().ok();
        })
        .await;
    })
    .detach();
}
