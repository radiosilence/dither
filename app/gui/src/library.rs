//! What the window shows, held whether or not a page shows it: the session,
//! the albums, each album and picture once read, the uploads, and what went
//! wrong last. Pages read it and ask it to act; it does the asking on
//! threads of its own ([`crate::work`]) and notifies them when an answer
//! lands. The server's change feed says when to read again, so nothing
//! here asks on a timer.
//!
//! What was read is kept between launches ([`dither_client::cache`]): the
//! app opens on the albums as it last saw them, with the session started on
//! the account as the server last described it, and reads everything again
//! behind that. Once the albums are read, each album whose kept copy is older
//! than the list says is read too, a few at a time, so opening one draws it
//! at once rather than waiting on the server.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use dither_client::api::{
    Album, AlbumDetail, AlbumEdit, Albums, Me, Photo, PhotoDetail, Photos, Status,
};
use dither_client::cache::Cache;
use dither_client::changes::{self, Change};
use dither_client::config::{self, Account, Config, Encoding};
use dither_client::effects::Look;
use dither_client::encode::Tools;
use dither_client::upload::{Files, Item, Uploads};
use dither_client::{Client, Error, Stop};
use futures::StreamExt as _;
use futures::channel::mpsc;
use futures::stream;
use koan_kit::app::*;

use crate::browser::{self, Signed};
use crate::export::Exporting;
use crate::work::blocking;
use crate::writes::Writes;

/// The account signed in to: a client holding its token, and what the
/// server said of the account and itself.
#[derive(Clone)]
pub struct Session {
    pub client: Client,
    pub me: Me,
}

impl Session {
    /// Whether `other` is a session of the same account on the same server,
    /// whatever its token: an answer asked for with one is the other's.
    pub fn same_account(&self, other: &Session) -> bool {
        self.client.server() == other.client.server()
            && self.me.account.username == other.me.account.username
    }

    /// What is kept between launches for this account on this server.
    pub fn cache(&self) -> Cache {
        Cache::new(
            &config::library(),
            self.client.server().as_str(),
            &self.me.account.username,
        )
    }
}

/// A write to the kept library, done in order on the writer's thread.
type Keep = Box<dyn FnOnce(&Cache) + Send>;

/// How many albums are read at once behind the albums' list.
const READ_AHEAD: usize = 4;

pub struct Library {
    pub config: Config,
    pub session: Option<Session>,
    /// Reading the account kept from last time, or signing in.
    pub opening: bool,
    /// The sign-in someone is asked to approve in the browser, to put it away.
    asking: Option<Stop>,
    /// Why the last thing asked for did not happen, until put away.
    pub problem: Option<String>,
    /// Something worth saying that is not a problem: the app was updated.
    pub notice: Option<String>,
    pub albums: Option<Albums>,
    /// Each album as last read, by id: here or, kept, at an earlier launch.
    pub details: HashMap<String, AlbumDetail>,
    /// The albums whose pages were opened this run: read again on every
    /// change, where the rest are read again once the list says they moved.
    opened: HashSet<String>,
    /// The albums being read behind the list, so none is asked for twice.
    reading_ahead: HashSet<String>,
    /// Writes to the kept library, in order, on a thread of its own.
    keeping: Option<std::sync::mpsc::Sender<Keep>>,
    /// The server has answered for the kept session since it was started
    /// on what was kept: until it has, a refresh asks it again.
    confirmed: bool,
    /// The whole library's photos, the newest first, as far as they have been
    /// read: here or, kept, at an earlier launch.
    pub timeline: Option<Photos>,
    /// The timeline is being read, and whether it is to be read once more
    /// after: a burst of changes reads it twice rather than once for each.
    timeline_read: Option<bool>,
    /// A page has asked for the timeline, so it is read again on every change,
    /// a first read that came to nothing included.
    timeline_asked: bool,
    /// Where the timeline's next photos are being read from.
    timeline_next: Option<String>,
    /// Each photo as last read, by id.
    pub photos: HashMap<String, PhotoDetail>,
    /// Videos' progress on the server, in thousandths, by image.
    pub progress: HashMap<String, u16>,
    uploads: Option<Arc<Uploads>>,
    /// The uploads as last told: what the pages draw.
    pub sending: Vec<Item>,
    /// The exports under way.
    pub exporting: Vec<Exporting>,
    /// How many things chosen from Photos it is still handing over, which
    /// may be coming from iCloud (`photos`).
    pub fetching: usize,
    /// How many requests to the server are in flight: a page pulled to
    /// refresh is held open while any is.
    pub reading: usize,
    /// The writes under way ([`Library::write`]), and what they mean for the
    /// answers that land around them.
    writing: Writes,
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
        for stop in self.feed.iter().chain(&self.asking) {
            stop.stop();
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
            opened: HashSet::new(),
            reading_ahead: HashSet::new(),
            keeping: None,
            confirmed: false,
            timeline: None,
            timeline_read: None,
            timeline_asked: false,
            timeline_next: None,
            photos: HashMap::new(),
            progress: HashMap::new(),
            uploads: None,
            sending: Vec::new(),
            exporting: Vec::new(),
            tools: None,
            fetching: 0,
            reading: 0,
            writing: Writes::default(),
            feed: None,
            asking: None,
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

    /// The photos of album `album`, in its order, or of the whole library as
    /// far as it has been read, the newest first.
    pub fn photos_of(&self, album: Option<&str>) -> Option<&[Photo]> {
        match album {
            Some(id) => self.details.get(id).map(|d| d.photos.as_slice()),
            None => self.timeline.as_ref().map(|t| t.photos.as_slice()),
        }
    }

    /// How many photos album `album` has, or the whole library: more than have
    /// been read of it, perhaps.
    pub fn count_of(&self, album: Option<&str>) -> usize {
        let read = self.photos_of(album).map_or(0, <[Photo]>::len);
        let whole = match (album, &self.timeline, &self.albums) {
            (None, Some(Photos { next: Some(_), .. }), Some(albums)) => albums.usage.photos,
            _ => 0,
        };
        read.max(whole as usize)
    }

    /// Whether a read asked for at `mark` is still worth drawing. One that is
    /// not would draw what was before a write; everything is read again in
    /// its place, at once or when the last write ends.
    fn current(&mut self, mark: u64, cx: &mut Context<Self>) -> bool {
        let current = self.writing.current(mark);
        self.catch_up(cx);
        current
    }

    /// Reads everything again if an answer was let go and no write is left
    /// to wait for.
    fn catch_up(&mut self, cx: &mut Context<Self>) {
        if self.writing.due() {
            self.refresh(cx);
        }
    }

    /// The account kept from last time: what was kept of it drawn at once,
    /// and the session started on it, then confirmed with the server.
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
        let cache = Cache::new(&config::library(), &account.server, &account.username);
        cx.spawn(async move |this, cx| {
            let kept =
                blocking(move || (cache.me(), cache.albums(), cache.details(), cache.photos()))
                    .await;
            this.update(cx, |lib, cx| {
                if !lib.still(&account) {
                    return;
                }
                // What could not be read is as if nothing was kept.
                let (me, albums, details, timeline) = kept.unwrap_or_default();
                if lib.albums.is_none() {
                    lib.albums = albums;
                }
                if lib.timeline.is_none() {
                    lib.timeline = timeline;
                }
                for (id, detail) in details {
                    lib.details.entry(id).or_insert(detail);
                }
                // The server described this account before: start on that,
                // so the albums are drawn now rather than after a round trip.
                if let (Some(me), None) = (me, &lib.session) {
                    lib.start(
                        Session {
                            client: client.clone(),
                            me,
                        },
                        cx,
                    );
                }
                lib.confirm(account, client, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether `account` is still the one kept, whatever its token became:
    /// nothing signed it out, or in another, while the server was asked.
    fn still(&self, account: &Account) -> bool {
        self.config
            .settings
            .account
            .as_ref()
            .is_some_and(|a| a.server == account.server && a.username == account.username)
    }

    /// Asks the server whether the kept session for `account` still holds,
    /// renewing it in its last week, and starts it if it has not started
    /// on what was kept.
    fn confirm(&mut self, account: Account, client: Client, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let opened = blocking(move || {
                let mut client = client;
                let me = client.me()?;
                let old = client.token().map(str::to_string);
                let renewed = client.renew(&me).ok().flatten().and(old);
                Ok::<_, Error>((client, me, renewed))
            })
            .await;
            this.update(cx, |lib, cx| {
                if !lib.still(&account) {
                    return;
                }
                lib.opening = false;
                lib.confirmed = matches!(opened, Some(Ok(_)));
                match opened {
                    Some(Ok((client, me, renewed))) => match lib.session.clone() {
                        // Started on what was kept: the old token may be in
                        // use by an upload or the feed, so it is left to run
                        // out rather than ended.
                        Some(mut session) => {
                            if let Some(old) = renewed {
                                let token = client.token().unwrap_or_default().to_string();
                                // The renewal loop `start` began watches the
                                // old token, and ends when it sees it gone.
                                if lib.take_renewed(&old, client, cx) {
                                    lib.keep_renewed(token, cx);
                                }
                                session = lib.session.clone().unwrap_or(session);
                            }
                            if session.me != me {
                                session.me = me;
                                if let Some(uploads) = &lib.uploads {
                                    uploads.set_session(session.client.clone(), session.me.clone());
                                }
                                lib.keep(session.me.clone(), |cache, me| cache.keep_me(&me));
                                lib.session = Some(session);
                            }
                        }
                        // Nothing holds the client yet, so the session it
                        // replaced can be ended once the new one is kept.
                        None => {
                            if let Some(old) = renewed {
                                lib.renewed(&account, &client, old, cx);
                            }
                            lib.start(Session { client, me }, cx)
                        }
                    },
                    Some(Err(Error::SignedOut)) => lib.ended(cx),
                    // The server is down or this device is offline: the
                    // account stays, the kept albums are drawn if there are
                    // any, and the banner (or Sign In) says why it waits.
                    // Refreshing asks again.
                    Some(Err(e)) => lib.problem = Some(e.to_string()),
                    None => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `job` with the kept library of `session`'s account, on the writer's
    /// thread, after every write asked for before it.
    fn keep<T: Send + 'static>(&mut self, value: T, job: impl FnOnce(&Cache, T) + Send + 'static) {
        let Some(session) = self.session.as_ref().filter(|_| !self.demo) else {
            return;
        };
        let keeping = self.keeping.get_or_insert_with(|| {
            let cache = session.cache();
            let (tx, rx) = std::sync::mpsc::channel::<Keep>();
            std::thread::Builder::new()
                .name("dither-keep".into())
                .spawn(move || {
                    for job in rx {
                        job(&cache);
                    }
                })
                .expect("a thread");
            tx
        });
        let _ = keeping.send(Box::new(move |cache| job(cache, value)));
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

    /// Signs in to `server` through the browser ([`crate::browser`]).
    pub fn sign_in(&mut self, server: String, cx: &mut Context<Self>) {
        let client = match Client::new(&server, None) {
            Ok(client) => client,
            Err(e) => {
                self.problem = Some(e);
                cx.notify();
                return;
            }
        };
        let stop = Stop::new();
        self.asking = Some(stop.clone());
        self.opening = true;
        self.problem = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let signed = browser::sign_in(client, &stop, cx).await;
            this.update(cx, |lib, cx| {
                // Put away while the server was being asked: what it opened
                // is not wanted, and another may have been started since.
                if stop.stopped() {
                    if let Ok(Some(signed)) = signed {
                        end_session(signed.client, cx);
                    }
                    return;
                }
                lib.asking = None;
                lib.opening = false;
                match signed {
                    Ok(Some(Signed {
                        client,
                        me,
                        username,
                    })) => {
                        let account = Account {
                            server: client.server().as_str().trim_end_matches('/').to_string(),
                            username,
                            token: client.token().unwrap_or_default().to_string(),
                        };
                        if let Err(e) = lib.config.set_account(Some(account)) {
                            lib.problem = Some(format!("signed in, but {e}"));
                        }
                        lib.confirmed = true;
                        lib.start(Session { client, me }, cx);
                    }
                    Ok(None) => {}
                    Err(e) => lib.problem = Some(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether a sign-in is waiting to be approved in the browser.
    pub fn asking(&self) -> bool {
        self.asking.is_some()
    }

    /// Puts away the sign-in waiting in the browser.
    pub fn stop_signing_in(&mut self, cx: &mut Context<Self>) {
        if let Some(asking) = self.asking.take() {
            asking.stop();
            self.opening = false;
            cx.notify();
        }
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
        // What was kept of the account goes with it: the next to sign in
        // here may be someone else. The writer clears it after any write
        // still waiting, and then ends.
        self.keep((), |cache, ()| cache.clear());
        self.keeping = None;
        if let (None, Some(account)) = (&self.session, &self.config.settings.account) {
            let cache = Cache::new(&config::library(), &account.server, &account.username);
            std::thread::spawn(move || cache.clear());
        }
        self.opening = false;
        self.confirmed = false;
        self.opened.clear();
        self.reading_ahead.clear();
        self.session = None;
        self.uploads = None;
        self.sending.clear();
        self.exporting.clear();
        self.albums = None;
        self.details.clear();
        self.timeline = None;
        self.timeline_read = None;
        self.timeline_asked = false;
        self.timeline_next = None;
        self.photos.clear();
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
        self.keep(session.me.clone(), |cache, me| cache.keep_me(&me));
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
        if change.changed {
            let making: HashSet<&str> = self
                .details
                .values()
                .flat_map(|d| d.photos.iter())
                .chain(self.timeline.iter().flat_map(|t| t.photos.iter()))
                .filter(|i| i.status == Status::Processing)
                .map(|i| i.id.as_str())
                .collect();
            self.progress.retain(|id, _| making.contains(id.as_str()));
        }
        self.progress.extend(change.progress);
        if change.changed {
            self.refresh(cx);
        }
        cx.notify();
    }

    /// Reads again everything a page shows: the albums (and behind them
    /// each album the list says moved), each album opened or holding a
    /// picture still being made (a job ending moves neither the album's
    /// `updated_at` nor its count), the library's photos and each photo read.
    /// Signed in but not yet confirmed, as when the server could not be
    /// reached at launch, it asks the server about the session again.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.writing.refreshed();
        if !self.opening
            && !self.confirmed
            && let (Some(account), Some(session)) =
                (self.config.settings.account.clone(), &self.session)
        {
            self.opening = true;
            self.confirm(account, session.client.clone(), cx);
        }
        self.read_albums(cx);
        let albums: Vec<String> = self
            .details
            .values()
            .filter(|d| {
                self.opened.contains(&d.album.id)
                    || d.photos
                        .iter()
                        .any(|i| !matches!(i.status, Status::Ready | Status::Failed))
            })
            .map(|d| d.album.href.clone())
            .collect();
        for href in albums {
            self.fetch_album(&href, cx);
        }
        if self.timeline_asked {
            self.read_timeline(cx);
        }
        let photos: Vec<String> = self.photos.values().map(|d| d.photo.href.clone()).collect();
        for href in photos {
            self.read_photo(&href, cx);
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
            let asked = session.clone();
            let answer = blocking(move || job(&session)).await;
            this.update(cx, |lib, cx| {
                lib.reading = lib.reading.saturating_sub(1);
                // Asked for an account signed out since: its answer is not
                // this library's, nor its refusal.
                if !lib.session.as_ref().is_some_and(|s| s.same_account(&asked)) {
                    cx.defer(failed);
                    return;
                }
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
        let mark = self.writing.mark();
        self.call(
            cx,
            |s| s.client.albums(&s.me),
            move |lib, albums, cx| {
                if lib.current(mark, cx) {
                    lib.listed(albums, cx);
                }
            },
        );
    }

    /// The albums' list as read: held, kept, and the albums it says moved
    /// read behind it.
    fn listed(&mut self, albums: Albums, cx: &mut Context<Self>) {
        self.keep(albums.clone(), |cache, albums| cache.keep_albums(&albums));
        self.albums = Some(albums);
        self.read_ahead(cx);
    }

    /// Reads, a few at a time, every album whose copy here is older than
    /// the list says, or that has none, so its page draws at once. An album
    /// gone from the list is let go.
    fn read_ahead(&mut self, cx: &mut Context<Self>) {
        let (Some(albums), Some(session)) = (&self.albums, self.session.clone()) else {
            return;
        };
        let listed: HashSet<&str> = albums.albums.iter().map(|a| a.id.as_str()).collect();
        let gone: Vec<String> = self
            .details
            .keys()
            .filter(|id| !listed.contains(id.as_str()))
            .cloned()
            .collect();
        let stale: Vec<(String, String)> = albums
            .albums
            .iter()
            .filter(|a| {
                self.details
                    .get(&a.id)
                    .is_none_or(|d| d.album.updated_at != a.updated_at || d.album.count != a.count)
            })
            .filter(|a| !self.reading_ahead.contains(&a.id))
            .map(|a| (a.id.clone(), a.href.clone()))
            .collect();
        for id in gone {
            self.details.remove(&id);
            self.keep(id, |cache, id| cache.forget_album(&id));
        }
        if stale.is_empty() {
            return;
        }
        self.reading_ahead
            .extend(stale.iter().map(|(id, _)| id.clone()));
        let asked = session.clone();
        let mark = self.writing.mark();
        cx.spawn(async move |this, cx| {
            let mut read = stream::iter(stale)
                .map(|(id, href)| {
                    let client = session.client.clone();
                    async move { (id, blocking(move || client.album(&href)).await) }
                })
                .buffer_unordered(READ_AHEAD);
            while let Some((id, detail)) = read.next().await {
                let alive = this.update(cx, |lib, cx| {
                    if !lib.session.as_ref().is_some_and(|s| s.same_account(&asked)) {
                        return false;
                    }
                    lib.reading_ahead.remove(&id);
                    // An error here is left for the page, which reads the
                    // album itself when it opens.
                    if let Some(Ok(detail)) = detail
                        && lib.current(mark, cx)
                    {
                        lib.landed(detail);
                        cx.notify();
                    }
                    true
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// An album as read: held, and kept for next time.
    fn landed(&mut self, detail: AlbumDetail) {
        self.keep(detail.clone(), |cache, detail| cache.keep_album(&detail));
        self.details.insert(detail.album.id.clone(), detail);
    }

    /// An album deleted, here or elsewhere: its page says so.
    fn gone(&mut self, id: &str) {
        self.details.remove(id);
        self.keep(id.to_string(), |cache, id| cache.forget_album(&id));
    }

    /// Reads album `href` for its page, and again on every change while the
    /// app runs.
    pub fn read_album(&mut self, href: &str, cx: &mut Context<Self>) {
        let id = href.rsplit('/').next().unwrap_or_default().to_string();
        self.opened.insert(id);
        self.fetch_album(href, cx);
    }

    fn fetch_album(&mut self, href: &str, cx: &mut Context<Self>) {
        let href = href.to_string();
        let id = href.rsplit('/').next().unwrap_or_default().to_string();
        let mark = self.writing.mark();
        self.call(
            cx,
            move |s| match s.client.album(&href) {
                Err(Error::NotFound) => Ok(None),
                read => read.map(Some),
            },
            move |lib, detail, cx| match detail {
                _ if !lib.current(mark, cx) => {}
                Some(detail) => lib.landed(detail),
                None => lib.gone(&id),
            },
        );
    }

    /// Reads the whole library's photos, as many of them as are held, and
    /// again on every change while the app runs.
    pub fn read_timeline(&mut self, cx: &mut Context<Self>) {
        self.timeline_asked = true;
        if let Some(again) = &mut self.timeline_read {
            *again = true;
            return;
        }
        self.timeline_read = Some(false);
        let least = self.timeline.as_ref().map_or(0, |t| t.photos.len());
        let mark = self.writing.mark();
        self.call_or(
            cx,
            move |s| s.client.photos(&s.me, least),
            move |lib, timeline, cx| {
                let mut again = lib.timeline_read.take() == Some(true);
                // Read on meanwhile, it holds photos that this answer lacks.
                let held = lib.timeline.as_ref().map_or(0, |t| t.photos.len());
                if held > least.max(timeline.photos.len()) {
                    again = true;
                } else if lib.current(mark, cx) {
                    lib.timeline_next = None;
                    lib.keep(timeline.clone(), |cache, photos| cache.keep_photos(&photos));
                    lib.timeline = Some(timeline);
                }
                if again {
                    lib.read_timeline(cx);
                }
            },
            |cx| library(cx).update(cx, |lib, _| lib.timeline_read = None),
        );
    }

    /// Reads the photos after the last the timeline holds, if there are any.
    pub fn read_on(&mut self, cx: &mut Context<Self>) {
        let Some(next) = self.timeline.as_ref().and_then(|t| t.next.clone()) else {
            return;
        };
        if self.timeline_next.as_ref() == Some(&next) {
            return;
        }
        self.timeline_next = Some(next.clone());
        let asked = next.clone();
        self.call_or(
            cx,
            move |s| s.client.more_photos(&next),
            move |lib, more, _| {
                // Read again from the start meanwhile, it may end elsewhere.
                if let Some(timeline) = &mut lib.timeline
                    && timeline.next.as_ref() == Some(&asked)
                {
                    timeline.photos.extend(more.photos);
                    timeline.next = more.next;
                }
            },
            // To be asked for again.
            |cx| library(cx).update(cx, |lib, _| lib.timeline_next = None),
        );
    }

    pub fn read_photo(&mut self, href: &str, cx: &mut Context<Self>) {
        let href = href.to_string();
        let id = href.rsplit('/').next().unwrap_or_default().to_string();
        self.call(
            cx,
            move |s| match s.client.photo(&href) {
                Err(Error::NotFound) => Ok(None),
                read => read.map(Some),
            },
            move |lib, detail, _| match detail {
                Some(detail) => {
                    lib.photos.insert(detail.photo.id.clone(), detail);
                }
                None => {
                    lib.photos.remove(&id);
                }
            },
        );
    }

    /// Runs `job` on the server, then reads back what it changed: the
    /// albums' list, and each album at the hrefs it gives (its own and any
    /// it moved pictures to or from). All of it lands in one step, and only
    /// then is `done` run, so a page that moves on in `done` arrives at
    /// what is, and nothing drawn changes twice. `failed` when the job did
    /// not happen, after the library is read again to undo anything drawn
    /// ahead of it. `done` runs whatever became of the read back, so it
    /// takes out itself what the write removed.
    pub fn write<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        job: impl FnOnce(&Session) -> Result<(T, Vec<String>), Error> + Send + 'static,
        done: impl FnOnce(&mut Library, T, &mut Context<Library>) + 'static,
        failed: impl FnOnce(&mut App) + 'static,
    ) {
        let mark = self.writing.begin();
        self.call_or(
            cx,
            move |s| {
                let (value, mut touched) = job(s)?;
                touched.sort();
                touched.dedup();
                // The write happened whatever the read back says: the page
                // moves on, and a read back that failed is asked again.
                Ok((value, read_back(s, &touched)))
            },
            move |lib, (value, back), cx| {
                let alone = lib.writing.end(mark);
                let ended = matches!(back, Err(Error::SignedOut));
                match back {
                    Ok(back) if alone => {
                        for (id, detail) in back.details {
                            match detail {
                                Some(detail) => lib.landed(detail),
                                None => lib.gone(&id),
                            }
                        }
                        lib.listed(back.albums, cx);
                    }
                    _ => lib.writing.miss(),
                }
                done(lib, value, cx);
                if ended {
                    lib.ended(cx);
                } else {
                    lib.catch_up(cx);
                }
            },
            move |cx| {
                if let Some(shared) = cx.try_global::<Shared>() {
                    shared.0.clone().update(cx, |lib, cx| {
                        lib.writing.end(mark);
                        lib.writing.miss();
                        lib.catch_up(cx);
                    });
                }
                failed(cx);
            },
        );
    }

    /// The hrefs of the albums holding any of `ids`, as last read.
    fn holding(&self, ids: &[String]) -> Vec<String> {
        self.details
            .values()
            .filter(|d| d.photos.iter().any(|i| ids.contains(&i.id)))
            .map(|d| d.album.href.clone())
            .collect()
    }

    /// A new album titled `title` (the server's default when empty), sent
    /// `files`, and handed to `opened` once made and read.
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
        self.write(
            cx,
            move |s| {
                let made = s.client.create_album(&s.me, &title)?;
                let href = made.href.clone();
                Ok((made, vec![href]))
            },
            move |lib, new, cx| {
                let album = lib.album(&new.id).cloned().unwrap_or_else(|| Album {
                    id: new.id.clone(),
                    href: new.href.clone(),
                    ..Album::default()
                });
                if let (Some(uploads), false) = (&lib.uploads, files.paths.is_empty()) {
                    uploads.add(Some(&album.id), files);
                }
                lib.opened.insert(album.id.clone());
                // Not read back: its page opens on it empty, not as gone.
                lib.details
                    .entry(album.id.clone())
                    .or_insert_with(|| AlbumDetail {
                        album: album.clone(),
                        ..AlbumDetail::default()
                    });
                cx.defer(move |cx| made(album, cx));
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
            if let Some(accepts) = edit.accepts_hearts {
                detail.album.accepts_hearts = accepts;
            }
        }
        self.write(
            cx,
            move |s| {
                s.client.edit_album(&album, &edit)?;
                Ok(((), vec![album.href]))
            },
            |_, (), _| {},
            |_| {},
        );
        cx.notify();
    }

    /// Puts the album's pictures in the order of `ids`.
    pub fn reorder(&mut self, album: &str, ids: Vec<String>, cx: &mut Context<Self>) {
        let Some(detail) = self.details.get_mut(album) else {
            return;
        };
        // Drawn in the new order at once.
        detail.photos.sort_by_key(|image| {
            ids.iter()
                .position(|id| *id == image.id)
                .unwrap_or(usize::MAX)
        });
        let album = detail.album.clone();
        self.write(
            cx,
            move |s| {
                s.client.reorder(&album, &ids)?;
                Ok(((), vec![album.href]))
            },
            |_, (), _| {},
            |_| {},
        );
        cx.notify();
    }

    /// Deletes album `id`, whose photos stay in the library, then `then`
    /// once the albums' list is read without it; `failed` when it was not
    /// deleted. One already gone is as good as deleted.
    pub fn delete_album(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut App) + 'static,
        failed: impl FnOnce(&mut App) + 'static,
    ) {
        let album = self.album(id).cloned().unwrap_or_else(|| Album {
            id: id.to_string(),
            href: format!("/api/albums/{id}"),
            ..Album::default()
        });
        let id = id.to_string();
        self.write(
            cx,
            move |s| match s.client.delete_album(&album) {
                Ok(()) | Err(Error::NotFound) => Ok(((), Vec::new())),
                Err(e) => Err(e),
            },
            move |lib, (), cx| {
                lib.take_out_album(&id);
                cx.defer(then);
            },
            failed,
        );
    }

    /// Takes a deleted album out of what is held and kept, for when the list
    /// could not be read back without it.
    fn take_out_album(&mut self, id: &str) {
        self.gone(id);
        if let Some(albums) = &mut self.albums
            && let Some(at) = albums.albums.iter().position(|a| a.id == id)
        {
            albums.albums.remove(at);
            let albums = albums.clone();
            self.keep(albums, |cache, albums| cache.keep_albums(&albums));
        }
    }

    /// As [`Library::take_out_album`], for photos put in the trash.
    fn drop_photos(&mut self, ids: &[String]) {
        self.photos.retain(|id, _| !ids.contains(id));
        if let Some(timeline) = &mut self.timeline {
            timeline.photos.retain(|p| !ids.contains(&p.id));
        }
        let holding: Vec<AlbumDetail> = self
            .details
            .values()
            .filter(|d| d.photos.iter().any(|i| ids.contains(&i.id)))
            .cloned()
            .collect();
        for mut detail in holding {
            let had = detail.photos.len();
            detail.photos.retain(|i| !ids.contains(&i.id));
            let taken = (had - detail.photos.len()) as u64;
            detail.album.count = detail.album.count.saturating_sub(taken);
            self.landed(detail);
        }
    }

    pub fn set_cover(&mut self, album: &str, image: String, cx: &mut Context<Self>) {
        let Some(album) = self.album(album).cloned() else {
            return;
        };
        self.write(
            cx,
            move |s| {
                s.client.set_cover(&album, &image)?;
                Ok(((), vec![album.href]))
            },
            |_, (), _| {},
            |_| {},
        );
    }

    pub fn set_caption(&mut self, image: &str, caption: String, cx: &mut Context<Self>) {
        let Some(detail) = self.photos.get_mut(image) else {
            return;
        };
        if detail.photo.caption == caption {
            return;
        }
        detail.photo.caption = caption.clone();
        let image = detail.photo.clone();
        self.call(
            cx,
            move |s| s.client.set_caption(&image, &caption),
            |_, (), _| {},
        );
    }

    /// Puts `ids` in album `to`, or in a new album titled `title`, and takes
    /// them out of album `here` where that is where they are moved from, then
    /// `then` once the albums are read again.
    pub fn move_photos(
        &mut self,
        here: Option<String>,
        ids: Vec<String>,
        to: Option<String>,
        title: String,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut App) + 'static,
    ) {
        let from = here
            .as_deref()
            .and_then(|here| self.album(here))
            .map(|a| a.href.clone());
        let to = match to {
            Some(to) => match self.album(&to).cloned() {
                Some(to) => Some(to),
                None => return,
            },
            None => None,
        };
        self.write(
            cx,
            move |s| {
                let to = match to {
                    Some(to) => to,
                    None => {
                        let made = s.client.create_album(&s.me, &title)?;
                        s.client.album(&made.href)?.album
                    }
                };
                s.client.move_photos(&to, &ids, here.as_deref())?;
                Ok(((), from.into_iter().chain([to.href]).collect()))
            },
            |_, (), cx| cx.defer(then),
            |_| {},
        );
    }

    /// Makes a link to photo `id` alone.
    pub fn share_photo(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(photo) = self.photos.get(id).map(|d| d.photo.clone()) else {
            return;
        };
        self.call(
            cx,
            move |s| s.client.share(&photo).map(|_| photo.href),
            |lib, href, cx| lib.read_photo(&href, cx),
        );
    }

    /// Takes photo `id`, sent into `album`, back out: into the trash, unless
    /// the library had it already.
    pub fn take_back(&mut self, album: &str, id: String, cx: &mut Context<Self>) {
        let Some(detail) = self.details.get(album) else {
            return;
        };
        if detail.brought().any(|p| p.id == id) {
            self.trash_photos(vec![id], cx, |_| {}, |_| {});
            return;
        }
        self.take_out(album, vec![id], cx, |_| {});
    }

    /// Takes `ids` out of album `album`, then `then` once it is read again.
    /// They stay in the library.
    pub fn take_out(
        &mut self,
        album: &str,
        ids: Vec<String>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut App) + 'static,
    ) {
        let Some(album) = self.album(album).cloned() else {
            return;
        };
        self.write(
            cx,
            move |s| {
                s.client.take_out(&album, &ids)?;
                Ok(((), vec![album.href]))
            },
            |_, (), cx| cx.defer(then),
            |_| {},
        );
    }

    /// Puts `ids` in the trash, then `then` once the albums they were in are
    /// read again without them; `failed` when they were not.
    pub fn trash_photos(
        &mut self,
        ids: Vec<String>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut App) + 'static,
        failed: impl FnOnce(&mut App) + 'static,
    ) {
        let from = self.holding(&ids);
        self.write(
            cx,
            move |s| Ok((s.client.trash(&s.me, &ids)?, from)),
            |lib, gone, cx| {
                lib.drop_photos(&gone);
                cx.defer(then);
            },
            failed,
        );
    }

    /// Sends `files` to album `album`, in this order, or to the library and no
    /// album.
    pub fn upload(&mut self, album: Option<&str>, files: impl Into<Files>, cx: &mut Context<Self>) {
        let Some(uploads) = &self.uploads else {
            return;
        };
        if album.is_some_and(|id| self.album(id).is_none()) {
            return;
        }
        uploads.add(album, files);
        cx.notify();
    }

    /// Sends `files` as new versions of photo `photo`, looked at in `album`.
    pub fn new_versions(
        &mut self,
        album: Option<&str>,
        photo: &str,
        files: Files,
        cx: &mut Context<Self>,
    ) {
        let Some(uploads) = &self.uploads else {
            return;
        };
        let version_of = Some(photo.to_string());
        uploads.add(
            album,
            Files {
                version_of,
                ..files
            },
        );
        cx.notify();
    }

    /// Photo `id` is drawn with `look` from now on, wherever it is held.
    pub fn set_look(&mut self, id: &str, look: Look) {
        self.photos
            .values_mut()
            .map(|d| &mut d.photo)
            .chain(self.details.values_mut().flat_map(|d| &mut d.photos))
            .chain(self.timeline.iter_mut().flat_map(|t| &mut t.photos))
            .filter(|p| p.id == id)
            .for_each(|p| p.set_look(look));
    }

    /// Shows the library's photos on maps, or no longer, and reads the one at
    /// `href` again for its own.
    pub fn set_maps(&mut self, on: bool, href: String, cx: &mut Context<Self>) {
        self.call(
            cx,
            move |s| s.client.set_maps(&s.me, on),
            move |lib, (), cx| lib.read_photo(&href, cx),
        );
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

    /// Keeps the export settings, for the exports begun from now on.
    pub fn set_exporting(&mut self, exporting: config::Exporting, cx: &mut Context<Self>) {
        if let Err(e) = self.config.set_exporting(exporting) {
            self.problem = Some(e);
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

/// What a write changed, read back before anything draws it: the albums'
/// list, and each album it touched, `None` for one it removed.
struct ReadBack {
    albums: Albums,
    details: Vec<(String, Option<AlbumDetail>)>,
}

/// The albums' list and the albums at `hrefs`, asked for at once, so a
/// write's read back costs one round trip more than the write.
fn read_back(s: &Session, hrefs: &[String]) -> Result<ReadBack, Error> {
    fn joined<T>(handle: std::thread::ScopedJoinHandle<'_, T>) -> T {
        handle
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }
    std::thread::scope(|scope| {
        let list = scope.spawn(|| s.client.albums(&s.me));
        let reads: Vec<_> = hrefs
            .iter()
            .map(|href| {
                scope.spawn(move || {
                    let id = href.rsplit('/').next().unwrap_or_default().to_string();
                    match s.client.album(href) {
                        Ok(detail) => Ok((id, Some(detail))),
                        Err(Error::NotFound) => Ok((id, None)),
                        Err(e) => Err(e),
                    }
                })
            })
            .collect();
        let albums = joined(list)?;
        let details = reads
            .into_iter()
            .map(joined)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ReadBack { albums, details })
    })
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
