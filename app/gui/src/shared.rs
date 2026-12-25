//! What "Share → dither" leaves for the app on iOS, and posting it. The share
//! extension (`app/ios/Share`) copies what it is handed into the app group,
//! each share into a folder of its own under `Staging/`, named by a UUID,
//! moves the folder whole into `Inbox/` and opens the app at
//! `dither://shared/<name>` ([`share_named`]). It tells a running app with
//! a Darwin notification too, in case the open is refused.
//!
//! The app, once signed in to an account that writes, moves each share from
//! `Inbox/` to `Sending/` ([`waiting`]), makes it an untitled album at once
//! and starts sending its files there, as its own copies (`Files::owned`),
//! which the uploader deletes as each is sent. `.album` beside the files
//! names that album ([`mark`]). Meanwhile the compose screen
//! (`crate::compose`) shows what is being sent, and the person titles and
//! captions it, takes things out, or chooses one of their albums instead;
//! "post" writes what they chose as `.intent.json` ([`Intent`]). Once every
//! file is sent, a new album takes its title, description and caption, or
//! what was sent moves into the album chosen and the temporary one is
//! deleted; the folder goes, and the page posted to is shown, a video's
//! while the server is still making it.
//!
//! A share stays in `Sending/` until then, so one iOS stopped the app
//! halfway through goes on at the next launch: into its album, posted as it
//! was asked, or back on the compose screen if it was not posted yet. Shares
//! that arrive while signed out wait for the next sign-in, and one from an
//! earlier extension, which named nothing, is composed like any other.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use dither_client::api::{Album, AlbumEdit, Error};
use dither_client::upload::{Files, Item, Phase};
use futures::StreamExt as _;
use futures::channel::mpsc;
use koan_kit::app::platform::AppLifecyclePhase;
use koan_kit::app::*;
use serde::{Deserialize, Serialize};

use crate::library::{Session, library};
use crate::shell::{Route, go, showing, step};
use crate::work::blocking;

/// What marks the album a share goes into: its id, on the first line.
const MARK: &str = ".album";

/// What the share was posted as. Its being there is what posted means.
const INTENT: &str = ".intent.json";

/// More than any intent the app writes: anything larger is not one.
const INTENT_MAX: u64 = 256 * 1024;

/// How old an unfinished copy in `Staging/` is before it counts as one the
/// extension will never finish.
pub const STALE: Duration = Duration::from_secs(60 * 60);

/// The album a share goes into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marked {
    pub id: String,
}

/// What a share was posted as: a new album, or one of the account's.
/// `caption` is the one picture or video's, and is empty when several were
/// shared; `description` is a new album's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Intent {
    /// The album the share went into, titled `title` (left untitled when
    /// empty).
    New {
        #[serde(default)]
        title: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        caption: String,
    },
    /// The account's album `id`, which what was sent moves into.
    Album {
        id: String,
        #[serde(default)]
        caption: String,
    },
}

impl Intent {
    /// The intent written as `text`, when it is one: an album named by an
    /// id the server could have made.
    pub fn parse(text: &str) -> Option<Intent> {
        let intent: Intent = serde_json::from_str(text).ok()?;
        match &intent {
            Intent::Album { id, .. } if !album_id(id) => None,
            _ => Some(intent),
        }
    }

    pub fn caption(&self) -> &str {
        match self {
            Intent::New { caption, .. } | Intent::Album { caption, .. } => caption,
        }
    }

    /// A new album's title and description, as an edit: `None` when it
    /// changes nothing.
    pub fn edit(&self) -> Option<AlbumEdit> {
        let Intent::New {
            title, description, ..
        } = self
        else {
            return None;
        };
        let words = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
        let edit = AlbumEdit {
            title: words(title),
            description: words(description),
            ..AlbumEdit::default()
        };
        (edit.title.is_some() || edit.description.is_some()).then_some(edit)
    }
}

/// Whether `id` could be one of the server's album ids, which go into an
/// address.
fn album_id(id: &str) -> bool {
    id.len() <= 64 && !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The share named by a link the extension opened the app with,
/// `dither://shared/<name>`, where the name is the folder's: a UUID as
/// Foundation writes one. Anything else names nothing.
pub fn share_named(url: &str) -> Option<String> {
    let name = url.strip_prefix("dither://shared/")?;
    let uuid = name.len() == 36
        && name.bytes().enumerate().all(|(n, b)| match n {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        });
    uuid.then(|| name.to_string())
}

/// One share in `Sending/`: its folder, the files it has still to send in
/// name order, its album once made, and what it was posted as once it was.
#[derive(Debug)]
pub struct Waiting {
    pub folder: PathBuf,
    pub files: Vec<PathBuf>,
    pub album: Option<Marked>,
    pub posted: Option<Intent>,
}

impl Waiting {
    /// The folder's name, which the extension's link names it by.
    pub fn name(&self) -> String {
        self.folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// Moves what the extension finished into `Sending/` and lists the shares
/// there that `busy` does not already hold. A share with no files and no
/// album is removed, and so is a copy in `Staging/` older than `stale`. One
/// whose files have all been sent stays while it has an album, to be posted.
pub fn waiting(group: &Path, busy: impl Fn(&Path) -> bool, stale: Duration) -> Vec<Waiting> {
    let sending = group.join("Sending");
    let _ = std::fs::create_dir_all(&sending);
    for share in folders(&group.join("Inbox")) {
        if let Some(name) = share.file_name() {
            let _ = std::fs::rename(&share, sending.join(name));
        }
    }
    let now = SystemTime::now();
    for copy in folders(&group.join("Staging")) {
        let made = std::fs::metadata(&copy)
            .and_then(|m| m.modified())
            .unwrap_or(now);
        if now.duration_since(made).unwrap_or_default() > stale {
            let _ = std::fs::remove_dir_all(&copy);
        }
    }
    let mut waiting = Vec::new();
    for folder in folders(&sending) {
        if busy(&folder) {
            continue;
        }
        let files = files_in(&folder);
        let album = read_mark(&folder);
        if files.is_empty() && album.is_none() {
            let _ = std::fs::remove_dir_all(&folder);
            continue;
        }
        let posted = read_intent(&folder);
        waiting.push(Waiting {
            folder,
            files,
            album,
            posted,
        });
    }
    waiting.sort_by(|a, b| a.folder.cmp(&b.folder));
    waiting
}

/// The files a share's folder still holds, in name order: what the app
/// writes beside them starts with a dot.
fn files_in(folder: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && !path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect();
    files.sort();
    files
}

/// `text` as `folder/name`, written beside and moved into place, so it is
/// never read half written.
fn write_whole(folder: &Path, name: &str, text: &[u8]) -> std::io::Result<()> {
    let next = folder.join(format!("{name}.next"));
    std::fs::write(&next, text)?;
    std::fs::rename(&next, folder.join(name)).inspect_err(|_| {
        let _ = std::fs::remove_file(&next);
    })
}

/// Records the album the share in `folder` goes into.
pub fn mark(folder: &Path, album: &Marked) -> std::io::Result<()> {
    write_whole(folder, MARK, format!("{}\n", album.id).as_bytes())
}

/// Records that the share in `folder` was posted, as `intent`.
pub fn write_intent(folder: &Path, intent: &Intent) -> std::io::Result<()> {
    let json = serde_json::to_vec(intent).map_err(std::io::Error::other)?;
    write_whole(folder, INTENT, &json)
}

/// Removes the share in `folder`: it was posted, or put away.
pub fn remove(folder: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn read_mark(folder: &Path) -> Option<Marked> {
    let text = std::fs::read_to_string(folder.join(MARK)).ok()?;
    let id = text.lines().next()?.trim();
    album_id(id).then(|| Marked { id: id.into() })
}

fn read_intent(folder: &Path) -> Option<Intent> {
    let path = folder.join(INTENT);
    if std::fs::metadata(&path).ok()?.len() > INTENT_MAX {
        return None;
    }
    Intent::parse(&std::fs::read_to_string(path).ok()?)
}

fn folders(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

/// A share the app has taken this run.
#[derive(Debug, Clone)]
pub struct Share {
    pub name: String,
    pub folder: PathBuf,
    /// Its album, untitled until posted, once made.
    pub album: Option<Marked>,
    /// The uploads of its files this run, by the uploader's ids.
    pub items: Vec<u64>,
    /// What it was posted as, once it was.
    pub posted: Option<Intent>,
    /// Why it is stuck: its album could not be made, or posting it could
    /// not be finished. It waits to be tried again.
    pub problem: Option<String>,
    /// How many of its uploads were sent when last looked, so its album is
    /// read again as each arrives.
    sent: usize,
    /// Its posting is being finished.
    finishing: bool,
    /// Its compose screen has been opened, so it is not opened again by
    /// itself; the album it makes says it waits to be posted.
    shown: bool,
}

/// The shares taken this run, for the compose screen to show.
#[derive(Default)]
pub struct Shares {
    list: Vec<Share>,
    /// The folders of shares posted or put away this run, which are not
    /// taken again while their folders are being removed.
    gone: HashSet<PathBuf>,
}

impl Shares {
    pub fn get(&self, name: &str) -> Option<&Share> {
        self.list.iter().find(|s| s.name == name)
    }

    fn get_mut(&mut self, name: &str) -> Option<&mut Share> {
        self.list.iter_mut().find(|s| s.name == name)
    }

    /// Image `image`, which share `name` sent, was taken out of it: its
    /// upload is no longer one of the share's, so the share is not left
    /// waiting for the image to be listed in its album.
    pub fn take_out(&mut self, name: &str, image: &str, uploads: &[Item]) {
        if let Some(s) = self.get_mut(name) {
            s.items.retain(|id| {
                !uploads.iter().any(|i| {
                    i.id == *id && matches!(&i.phase, Phase::Done { photo: done } if done == image)
                })
            });
        }
    }

    /// Share `name`'s compose screen is open.
    pub fn shown(&mut self, name: &str) {
        if let Some(s) = self.get_mut(name) {
            s.shown = true;
        }
    }

    /// The share not posted yet whose album is `album`.
    pub fn unposted(&self, album: &str) -> Option<&Share> {
        self.list
            .iter()
            .find(|s| s.posted.is_none() && s.album.as_ref().is_some_and(|a| a.id == album))
    }

    /// Whether `album` is a share's own, until it is posted: not one to
    /// post another share to.
    pub fn holds(&self, album: &str) -> bool {
        self.list
            .iter()
            .any(|s| s.album.as_ref().is_some_and(|a| a.id == album))
    }
}

struct Handle(Entity<Shares>);
impl Global for Handle {}

/// Sets up the shares, before anything asks for them.
pub fn install(cx: &mut App) {
    let shares = cx.new(|_| Shares::default());
    cx.set_global(Handle(shares));
}

pub fn shares(cx: &App) -> Entity<Shares> {
    cx.global::<Handle>().0.clone()
}

/// Where `arrived` tells the app.
static ARRIVED: Mutex<Option<mpsc::UnboundedSender<()>>> = Mutex::new(None);

/// How many of `share`'s uploads are still to arrive in its album: those
/// not cancelled, failed ones included since they wait to be tried again,
/// and those sent whose image `listed` does not hold yet.
pub fn still_sending(share: &Share, uploads: &[Item], listed: impl Fn(&str) -> bool) -> usize {
    uploads
        .iter()
        .filter(|item| share.items.contains(&item.id))
        .filter(|item| match &item.phase {
            Phase::Done { photo } => !listed(photo),
            Phase::Cancelled => false,
            _ => true,
        })
        .count()
}

/// The share the extension last opened the app for, until it is shown.
static WANTED: Mutex<Option<String>> = Mutex::new(None);

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Called by the Swift `main` when the extension posts that a share arrived,
/// on whatever thread the notification came on.
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub extern "C" fn dither_share_arrived() {
    arrived();
}

fn arrived() {
    let tx = lock(&ARRIVED).clone();
    if let Some(tx) = tx {
        tx.unbounded_send(()).ok();
    }
}

/// The links the app was opened with: the share the extension names, if it
/// names one, is the one to compose. Called before the app has started as
/// well as after.
pub fn opened(urls: Vec<String>) {
    let Some(name) = urls.iter().rev().find_map(|url| share_named(url)) else {
        return;
    };
    *lock(&WANTED) = Some(name);
    arrived();
}

/// The app group's container, which the Swift `main` finds and passes on,
/// since only the system knows where it is. Only the iOS app has one.
fn group() -> Option<PathBuf> {
    std::env::var_os("DITHER_SHARE_GROUP").map(PathBuf::from)
}

/// Whether shares can be sent now: signed in to an account that writes.
fn ready(cx: &App) -> bool {
    let lib = library(cx).read(cx);
    !lib.demo && lib.session.is_some() && lib.writes()
}

/// Takes shares as they come: when the app comes to the front, when it
/// signs in, when the extension says one arrived, and when it opens the app
/// for one; and follows each until it is posted.
pub fn watch(cx: &mut App) {
    let (tx, mut rx) = mpsc::unbounded();
    *lock(&ARRIVED) = Some(tx);
    cx.spawn(async move |cx| {
        while rx.next().await.is_some() {
            cx.update(|cx| {
                show_wanted(cx);
                collect(cx);
            });
        }
    })
    .detach();
    cx.on_app_lifecycle(|phase, cx| {
        if matches!(
            phase,
            AppLifecyclePhase::Foreground | AppLifecyclePhase::Active
        ) {
            collect(cx);
        }
    })
    .detach();
    let mut was_ready = false;
    let lib = library(cx);
    cx.observe(&lib, move |_, cx| {
        let now = ready(cx);
        if now && !was_ready {
            collect(cx);
        } else if !now && was_ready {
            // Signing out drops the uploads; the shares are taken again at
            // the next sign-in, from what is left in `Sending/`.
            shares(cx).update(cx, |s, cx| {
                s.list.clear();
                cx.notify();
            });
        }
        was_ready = now;
        cx.defer(follow);
    })
    .detach();
    collect(cx);
}

/// Takes what is waiting. Nothing is taken while signed out: it waits in the
/// app group.
fn collect(cx: &mut App) {
    if !ready(cx) {
        return;
    }
    let Some(group) = group() else { return };
    let held: HashSet<PathBuf> = {
        let s = shares(cx).read(cx);
        s.list
            .iter()
            .map(|share| share.folder.clone())
            .chain(s.gone.iter().cloned())
            .collect()
    };
    cx.spawn(async move |cx| {
        let found = blocking(move || waiting(&group, |f| held.contains(f), STALE))
            .await
            .unwrap_or_default();
        cx.update(|cx| take(found, cx));
    })
    .detach();
}

/// Each share found into its album, made for it now when it has none; and
/// the compose screen opened on the share the extension opened the app for,
/// or else on one not posted whose screen has not been opened yet: one the
/// app was not opened for, from the extension or an earlier run.
fn take(found: Vec<Waiting>, cx: &mut App) {
    if !ready(cx) {
        return;
    }
    let entity = shares(cx);
    let mut fresh = Vec::new();
    entity.update(cx, |s, cx| {
        for w in found {
            if s.list.iter().any(|x| x.folder == w.folder) || s.gone.contains(&w.folder) {
                continue;
            }
            let name = w.name();
            fresh.push((name.clone(), w.files, w.album.is_some()));
            s.list.push(Share {
                name,
                folder: w.folder,
                album: w.album,
                items: Vec::new(),
                posted: w.posted,
                problem: None,
                sent: 0,
                finishing: false,
                shown: false,
            });
        }
        cx.notify();
    });
    for (name, files, marked) in fresh {
        if marked {
            start(&name, files, cx);
        } else {
            make_album(&name, files, cx);
        }
    }
    if !show_wanted(cx) && !matches!(showing(cx), Some(Route::Compose(_))) {
        let next = entity
            .read(cx)
            .list
            .iter()
            .find(|s| s.posted.is_none() && !s.shown)
            .map(|s| s.name.clone());
        if let Some(name) = next {
            go(Route::Compose(name), cx);
        }
    }
    follow(cx);
}

/// The compose screen on the share the extension opened the app for, once
/// it has been taken. False while it has not.
fn show_wanted(cx: &mut App) -> bool {
    let Some(wanted) = lock(&WANTED).clone() else {
        return false;
    };
    if shares(cx).read(cx).get(&wanted).is_none() {
        return false;
    }
    lock(&WANTED).take();
    go(Route::Compose(wanted), cx);
    true
}

/// An untitled album for share `name`, marked on its folder so it is not
/// made twice, and then sent `files`.
fn make_album(name: &str, files: Vec<PathBuf>, cx: &mut App) {
    let (made, failed) = (name.to_string(), name.to_string());
    library(cx).update(cx, |lib, cx| {
        lib.create_album_or(
            String::new(),
            Files::default(),
            cx,
            move |album, cx| {
                let marked = Marked { id: album.id };
                let Some(folder) = shares(cx).read(cx).get(&made).map(|s| s.folder.clone()) else {
                    // Put away while its album was made.
                    delete_album(marked.id, cx);
                    return;
                };
                let kept = marked.clone();
                cx.spawn(async move |cx| {
                    if let Some(Err(e)) = blocking(move || mark(&folder, &kept)).await {
                        eprintln!("dither: marking a share's album: {e}");
                    }
                    cx.update(|cx| {
                        let taken = shares(cx).update(cx, |s, cx| {
                            let share = s.get_mut(&made)?;
                            share.album = Some(marked.clone());
                            cx.notify();
                            Some(())
                        });
                        match taken {
                            Some(()) => start(&made, files, cx),
                            None => delete_album(marked.id, cx),
                        }
                    });
                })
                .detach();
            },
            move |cx| {
                shares(cx).update(cx, |s, cx| {
                    if let Some(share) = s.get_mut(&failed) {
                        share.problem = Some("its album couldn't be made".into());
                        cx.notify();
                    }
                });
            },
        )
    });
}

/// Sends `files` into share `name`'s album, and reads the album for the
/// compose screen.
fn start(name: &str, files: Vec<PathBuf>, cx: &mut App) {
    let entity = shares(cx);
    let Some(album) = entity.read(cx).get(name).and_then(|s| s.album.clone()) else {
        return;
    };
    let Some(uploads) = library(cx).read(cx).uploads().cloned() else {
        return;
    };
    let items = uploads.add(
        Some(&album.id),
        Files {
            paths: files,
            owned: true,
            ..Files::default()
        },
    );
    entity.update(cx, |s, cx| {
        if let Some(share) = s.get_mut(name) {
            share.items.extend(items);
            cx.notify();
        }
    });
    read_album(&album.id, cx);
}

fn read_album(id: &str, cx: &mut App) {
    library(cx).update(cx, |lib, cx| {
        let href = lib
            .album(id)
            .map(|a| a.href.clone())
            .unwrap_or_else(|| album_at(id).href);
        lib.read_album(&href, cx);
    });
}

fn delete_album(id: String, cx: &mut App) {
    library(cx).update(cx, |lib, cx| lib.delete_album(&id, cx, |_| {}, |_| {}));
}

/// Album `id` as far as asking the server about it goes: its address is
/// the one every album has, as the album page reads one by.
fn album_at(id: &str) -> Album {
    Album {
        id: id.to_string(),
        href: format!("/api/albums/{id}"),
        ..Album::default()
    }
}

fn gone_is_fine(done: Result<(), Error>) -> Result<(), Error> {
    match done {
        Err(Error::NotFound) => Ok(()),
        done => done,
    }
}

/// Posts share `name` as `intent`: a new album's title and description are
/// set at once, and the rest is done once every file is sent.
pub fn post(name: &str, intent: Intent, cx: &mut App) {
    let entity = shares(cx);
    let Some(share) = entity.read(cx).get(name).cloned() else {
        return;
    };
    let Some(album) = share.album else { return };
    if let Some(edit) = intent.edit() {
        library(cx).update(cx, |lib, cx| lib.edit_album(&album.id, edit, cx));
    }
    entity.update(cx, |s, cx| {
        if let Some(share) = s.get_mut(name) {
            share.posted = Some(intent.clone());
            share.problem = None;
            cx.notify();
        }
    });
    let folder = share.folder;
    cx.spawn(async move |cx| {
        if let Some(Err(e)) = blocking(move || write_intent(&folder, &intent)).await {
            eprintln!("dither: keeping what a share was posted as: {e}");
        }
        cx.update(follow);
    })
    .detach();
}

/// Puts share `name` away: its uploads stopped, what it brought to the
/// library put in the trash, its album deleted, and its folder removed.
pub fn discard(name: &str, cx: &mut App) {
    let entity = shares(cx);
    let Some(share) = entity.read(cx).get(name).cloned() else {
        return;
    };
    entity.update(cx, |s, cx| {
        s.list.retain(|x| x.name != share.name);
        s.gone.insert(share.folder.clone());
        cx.notify();
    });
    let lib = library(cx);
    if let Some(uploads) = lib.read(cx).uploads().cloned() {
        for id in &share.items {
            uploads.cancel(*id);
        }
    }
    let (folder, album) = (share.folder, share.album);
    lib.update(cx, |lib, cx| {
        lib.write(
            cx,
            move |s| {
                if let Some(album) = album {
                    match s.client.album(&album_at(&album.id).href) {
                        Ok(detail) => {
                            let ids: Vec<String> = detail.brought().map(|p| p.id.clone()).collect();
                            if !ids.is_empty() {
                                s.client.trash(&s.me, &ids)?;
                            }
                            gone_is_fine(s.client.delete_album(&detail.album))?;
                        }
                        other => gone_is_fine(other.map(drop))?,
                    }
                }
                // Left when it could not be removed: it comes back at the
                // next launch, to be put away again.
                remove(&folder).map_err(|e| Error::Answer(e.to_string()))?;
                Ok(((), Vec::new()))
            },
            |_, (), _| {},
            |_| {},
        );
    });
}

/// Tries share `name` again after what stopped it: its album made, or its
/// posting finished.
pub fn retry(name: &str, cx: &mut App) {
    let entity = shares(cx);
    let Some(share) = entity.read(cx).get(name).cloned() else {
        return;
    };
    entity.update(cx, |s, cx| {
        if let Some(share) = s.get_mut(name) {
            share.problem = None;
            cx.notify();
        }
    });
    if share.album.is_some() {
        follow(cx);
        return;
    }
    let (name, folder) = (share.name, share.folder);
    cx.spawn(async move |cx| {
        let files = blocking(move || files_in(&folder))
            .await
            .unwrap_or_default();
        cx.update(|cx| make_album(&name, files, cx));
    })
    .detach();
}

/// Reads each share's album again as its files arrive, and finishes posting
/// each posted share once every file is sent.
fn follow(cx: &mut App) {
    let Some(items) = library(cx).read(cx).uploads().map(|u| u.items()) else {
        return;
    };
    let mut reread = Vec::new();
    let mut done = Vec::new();
    shares(cx).update(cx, |s, cx| {
        let mut changed = false;
        for share in &mut s.list {
            let Some(album) = &share.album else { continue };
            // An upload no longer listed ended and was put away.
            let phases: Vec<&Phase> = share
                .items
                .iter()
                .filter_map(|id| items.iter().find(|i| i.id == *id))
                .map(|i| &i.phase)
                .collect();
            let sent = phases
                .iter()
                .filter(|p| matches!(p, Phase::Done { .. }))
                .count();
            if sent != share.sent {
                share.sent = sent;
                reread.push(album.id.clone());
                changed = true;
            }
            let over = phases.iter().all(|p| p.ended());
            let failed = phases.iter().any(|p| matches!(p, Phase::Failed(_)));
            if share.posted.is_some()
                && over
                && !failed
                && !share.finishing
                && share.problem.is_none()
            {
                share.finishing = true;
                done.push(share.clone());
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    });
    for id in reread {
        read_album(&id, cx);
    }
    for share in done {
        finish(share, cx);
    }
}

/// Finishes posting `share`, every file of which is sent, then shows what
/// it was posted to if its compose screen still shows.
fn finish(share: Share, cx: &mut App) {
    let (Some(album), Some(intent)) = (share.album, share.posted) else {
        return;
    };
    let (name, stuck) = (share.name.clone(), share.name);
    let folder = share.folder;
    library(cx).update(cx, |lib, cx| {
        lib.write(
            cx,
            move |s| {
                let route = posted(s, &album.id, &intent)?;
                remove(&folder).map_err(|e| Error::Answer(e.to_string()))?;
                // What it was posted to is read back before it shows.
                let touched = match &route {
                    Some(
                        Route::Album(id)
                        | Route::Image {
                            album: Some(id), ..
                        },
                    ) => vec![album_at(id).href],
                    _ => Vec::new(),
                };
                Ok((route, touched))
            },
            move |_, route, cx| cx.defer(move |cx| finished(&name, route, cx)),
            move |cx| {
                shares(cx).update(cx, |s, cx| {
                    if let Some(share) = s.get_mut(&stuck) {
                        share.finishing = false;
                        share.problem = Some("posting it couldn't be finished".into());
                        cx.notify();
                    }
                });
            },
        );
    });
}

/// What posting the share whose album is `album` as `intent` leaves to do
/// once its files are on the server, and the page to show for it: the one
/// picture or video posted into a new album, the new album with several,
/// or the album they were moved to.
fn posted(s: &Session, album: &str, intent: &Intent) -> Result<Option<Route>, Error> {
    let detail = match s.client.album(&album_at(album).href) {
        Ok(detail) => detail,
        // Deleted meanwhile, elsewhere: nothing is left to post.
        Err(Error::NotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    let caption = intent.caption().trim();
    if let ([one], false) = (detail.photos.as_slice(), caption.is_empty()) {
        s.client.set_caption(one, caption)?;
    }
    match intent {
        Intent::New { .. } => {
            if let Some(edit) = intent.edit() {
                s.client.edit_album(&detail.album, &edit)?;
            }
            Ok(Some(match detail.photos.as_slice() {
                [one] => Route::Image {
                    album: Some(detail.album.id.clone()),
                    image: one.id.clone(),
                },
                _ => Route::Album(detail.album.id.clone()),
            }))
        }
        Intent::Album { id, .. } => {
            let ids: Vec<String> = detail.photos.iter().map(|i| i.id.clone()).collect();
            if !ids.is_empty() {
                let to = s.client.album(&album_at(id).href)?.album;
                s.client.move_photos(&to, &ids, Some(&detail.album.id))?;
            }
            gone_is_fine(s.client.delete_album(&detail.album))?;
            Ok(Some(Route::Album(id.clone())))
        }
    }
}

/// Share `name` is posted and its folder gone: it is let go, and what it
/// was posted to shown in place of its compose screen, or of its new album,
/// if that still shows.
fn finished(name: &str, route: Option<Route>, cx: &mut App) {
    shares(cx).update(cx, |s, cx| {
        if let Some(folder) = s.get(name).map(|share| share.folder.clone()) {
            s.gone.insert(folder);
        }
        s.list.retain(|x| x.name != name);
        cx.notify();
    });
    let Some(route) = route else { return };
    let here = showing(cx);
    // A new album was shown as soon as it was posted: its one picture or
    // video takes its place once there.
    let posted_into = match &route {
        Route::Image {
            album: Some(album), ..
        } => here == Some(Route::Album(album.clone())),
        _ => false,
    };
    if here == Some(Route::Compose(name.to_string())) || posted_into {
        step(route, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn share(dir: &Path, name: &str, files: &[&str]) -> PathBuf {
        let folder = dir.join(name);
        fs::create_dir_all(&folder).unwrap();
        for file in files {
            fs::write(folder.join(file), "picture").unwrap();
        }
        folder
    }

    fn marked(id: &str) -> Marked {
        Marked { id: id.into() }
    }

    #[test]
    fn a_finished_share_is_moved_to_sending_and_listed_in_order() {
        let group = tempfile::tempdir().unwrap();
        share(&group.path().join("Inbox"), "b", &["2.jpg", "1.jpg"]);
        share(&group.path().join("Inbox"), "a", &["3.mov"]);
        let shares = waiting(group.path(), |_| false, STALE);
        assert_eq!(shares.len(), 2);
        assert!(shares[0].folder.ends_with("Sending/a"));
        assert_eq!(shares[0].name(), "a");
        assert!(shares[1].files[0].ends_with("1.jpg"));
        assert!(
            shares
                .iter()
                .all(|s| s.album.is_none() && s.posted.is_none())
        );
        assert_eq!(fs::read_dir(group.path().join("Inbox")).unwrap().count(), 0);
    }

    #[test]
    fn a_share_being_sent_is_not_listed_again_nor_removed() {
        let group = tempfile::tempdir().unwrap();
        let folder = share(&group.path().join("Sending"), "a", &[]);
        assert!(waiting(group.path(), |f| f == folder, STALE).is_empty());
        assert!(folder.exists(), "kept while it is being posted");
    }

    #[test]
    fn a_marked_share_goes_on_into_its_album() {
        let group = tempfile::tempdir().unwrap();
        let folder = share(&group.path().join("Sending"), "a", &["2.jpg"]);
        mark(&folder, &marked("w1xn5c")).unwrap();
        let shares = waiting(group.path(), |_| false, STALE);
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].album, Some(marked("w1xn5c")));
        assert_eq!(shares[0].files.len(), 1, "the mark is not a file to send");
    }

    #[test]
    fn a_share_sent_whole_but_not_posted_stays_to_be_posted() {
        let group = tempfile::tempdir().unwrap();
        let folder = share(&group.path().join("Sending"), "a", &[]);
        mark(&folder, &marked("w1xn5c")).unwrap();
        let shares = waiting(group.path(), |_| false, STALE);
        assert_eq!(shares.len(), 1);
        assert!(shares[0].files.is_empty());
        assert!(folder.exists());
    }

    #[test]
    fn a_share_with_nothing_to_send_and_no_album_is_removed() {
        let group = tempfile::tempdir().unwrap();
        let folder = share(&group.path().join("Sending"), "a", &[]);
        assert!(waiting(group.path(), |_| false, STALE).is_empty());
        assert!(!folder.exists());
    }

    #[test]
    fn a_mark_naming_an_unlikely_album_is_none() {
        let group = tempfile::tempdir().unwrap();
        let folder = share(&group.path().join("Sending"), "a", &["1.jpg"]);
        for text in ["../x\n", "\n", ""] {
            fs::write(folder.join(MARK), text).unwrap();
            assert_eq!(read_mark(&folder), None, "{text}");
        }
    }

    #[test]
    fn only_a_stale_unfinished_copy_is_removed() {
        let group = tempfile::tempdir().unwrap();
        let copy = share(&group.path().join("Staging"), "a", &["1.jpg"]);
        waiting(group.path(), |_| false, STALE);
        assert!(copy.exists(), "the extension may still be copying");
        std::thread::sleep(Duration::from_millis(5));
        waiting(group.path(), |_| false, Duration::ZERO);
        assert!(!copy.exists());
    }

    #[test]
    fn no_group_folders_is_nothing_waiting() {
        let group = tempfile::tempdir().unwrap();
        assert!(waiting(group.path(), |_| false, STALE).is_empty());
    }

    #[test]
    fn a_posted_share_reads_back_as_posted_and_nothing_is_left_beside_it() {
        let group = tempfile::tempdir().unwrap();
        let folder = share(&group.path().join("Sending"), "a", &["1.jpg"]);
        mark(&folder, &marked("w1xn5c")).unwrap();
        let intent = Intent::New {
            title: "the sea".into(),
            description: String::new(),
            caption: "a gull".into(),
        };
        write_intent(&folder, &intent).unwrap();
        write_intent(&folder, &intent).unwrap();
        let shares = waiting(group.path(), |_| false, STALE);
        assert_eq!(shares[0].posted.as_ref(), Some(&intent));
        assert_eq!(shares[0].files.len(), 1, "the intent is not a file to send");
        let names: Vec<String> = fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 3, "{names:?}");
        remove(&folder).unwrap();
        remove(&folder).unwrap();
        assert!(!folder.exists());
    }

    #[test]
    fn an_intent_for_a_new_album_reads_with_its_words() {
        let intent = Intent::parse(
            r#"{"kind":"new","title":" the sea ","description":"*waves*","caption":""}"#,
        )
        .unwrap();
        let edit = intent.edit().unwrap();
        assert_eq!(edit.title.as_deref(), Some("the sea"));
        assert_eq!(edit.description.as_deref(), Some("*waves*"));
        let bare = Intent::parse(r#"{"kind":"new"}"#).unwrap();
        assert_eq!(bare.caption(), "");
        assert!(bare.edit().is_none(), "an untitled album stays as it is");
    }

    #[test]
    fn an_intent_for_an_album_names_it_and_edits_nothing() {
        let intent = Intent::parse(r#"{"kind":"album","id":"w1xn5c","caption":"hi"}"#).unwrap();
        assert_eq!(
            intent,
            Intent::Album {
                id: "w1xn5c".into(),
                caption: "hi".into()
            }
        );
        assert!(intent.edit().is_none());
    }

    #[test]
    fn an_intent_naming_an_unlikely_album_is_none() {
        for text in [
            r#"{"kind":"album","id":"../x"}"#,
            r#"{"kind":"album","id":""}"#,
            r#"{"kind":"album","id":"a/b"}"#,
            r#"{"kind":"album"}"#,
            r#"{"kind":"delete"}"#,
            "not json",
        ] {
            assert_eq!(Intent::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_picture_taken_out_is_no_longer_waited_for() {
        let item = |id: u64, phase: Phase| Item {
            version_of: None,
            id,
            album: Some("w1xn5c".into()),
            name: format!("{id}.jpg"),
            sent: 0,
            size: 0,
            phase,
            note: None,
        };
        let uploads = vec![
            item(1, Phase::Done { photo: "a".into() }),
            item(2, Phase::Done { photo: "b".into() }),
            item(3, Phase::Sending),
            item(4, Phase::Cancelled),
        ];
        let mut shares = Shares::default();
        shares.list.push(Share {
            name: "s".into(),
            folder: PathBuf::from("s"),
            album: Some(marked("w1xn5c")),
            items: vec![1, 2, 3, 4],
            posted: None,
            problem: None,
            sent: 0,
            finishing: false,
            shown: false,
        });
        // "a" is listed in the album, "b" not yet, 3 is still going.
        let listed = |id: &str| id == "a";
        assert_eq!(still_sending(shares.get("s").unwrap(), &uploads, listed), 2);
        // "b" is taken out: only 3 is waited for.
        shares.take_out("s", "b", &uploads);
        assert_eq!(shares.get("s").unwrap().items, vec![1, 3, 4]);
        assert_eq!(still_sending(shares.get("s").unwrap(), &uploads, listed), 1);
    }

    #[test]
    fn only_a_share_link_naming_a_uuid_names_a_share() {
        let name = "6F9619FF-8B86-D011-B42D-00C04FC964FF";
        assert_eq!(
            share_named(&format!("dither://shared/{name}")).as_deref(),
            Some(name)
        );
        for url in [
            "dither://shared/".to_string(),
            "dither://shared/../Sending".to_string(),
            format!("dither://shared/{name}/"),
            format!("dither://shared/{name}?x=1"),
            format!("dither://shared/{}", name.replace('-', "_")),
            format!("dither://shared/{}", &name[1..]),
            format!("https://dither.win/shared/{name}"),
            format!("dither://other/{name}"),
            format!("DITHER://shared/{name}"),
        ] {
            assert_eq!(share_named(&url), None, "{url}");
        }
    }
}
