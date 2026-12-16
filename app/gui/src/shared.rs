//! What "Share → dither" left for the app on iOS. The share extension
//! (`app/ios/Share`) copies what it is handed into the app group: each share
//! into a folder of its own under `Staging/`, named by a UUID, while the
//! person says what it is for: a new album (its title, and a description
//! when there are several things) or one of their albums, which it lists
//! with the session the app hands it ([`hand_over`]), and a caption when
//! there is one thing. That goes beside the files as `.intent.json`
//! ([`Intent`]), and the folder is moved whole into `Inbox/`. The extension
//! then opens `dither://shared/<name>` ([`share_named`]), and tells a running
//! app with a Darwin notification too, in case the open is refused.
//!
//! The app, once in front and signed in to an account that writes, moves
//! each share from `Inbox/` to `Sending/` and sends it, as its own copies
//! (`Files::owned`), which the uploader deletes as each is sent. A share
//! stays in `Sending/` until every file has gone, with `.album` naming the
//! album it goes into once that is made, so a share iOS stopped the app
//! halfway through is finished into the same album at the next launch, and
//! one whose album could not be made is tried again. The share the app was
//! opened for is shown: its album at once, and its picture or video once
//! sent, when it is the only one. A share without an intent, from an earlier
//! extension, goes into a new untitled album, as it always did.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

/// What marks the album a share goes into: its id, then its uploads address.
const MARK: &str = ".album";

/// What the person asked of a share in the extension.
const INTENT: &str = ".intent.json";

/// The session the extension lists albums with, in the group's top folder.
const SESSION: &str = "session.json";

/// More than any intent the extension writes: anything larger is not one.
const INTENT_MAX: u64 = 256 * 1024;

/// How old an unfinished copy in `Staging/` is before it counts as one the
/// extension will never finish.
pub const STALE: Duration = Duration::from_secs(60 * 60);

/// The album a share goes into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marked {
    pub id: String,
    pub uploads: String,
}

/// What the person asked of a share: where it goes, and the words for it.
/// `caption` is the one picture or video's, and is empty when several were
/// shared; `description` is a new album's.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Intent {
    /// A new album, titled `title` (the server's own title when empty).
    New {
        #[serde(default)]
        title: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        caption: String,
    },
    /// The account's album `id`, whose uploads go to `uploads`, as its
    /// listing named them.
    Album {
        id: String,
        uploads: String,
        #[serde(default)]
        caption: String,
    },
}

impl Intent {
    /// The intent written as `text`, when it is one: an album named by an
    /// id the server could have made and an address on the server.
    pub fn parse(text: &str) -> Option<Intent> {
        let intent: Intent = serde_json::from_str(text).ok()?;
        if let Intent::Album { id, uploads, .. } = &intent {
            let id_ok =
                id.len() <= 64 && !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric());
            let uploads_ok = uploads.starts_with('/') && !uploads.starts_with("//");
            if !id_ok || !uploads_ok {
                return None;
            }
        }
        Some(intent)
    }

    pub fn title(&self) -> &str {
        match self {
            Intent::New { title, .. } => title,
            Intent::Album { .. } => "",
        }
    }

    pub fn description(&self) -> &str {
        match self {
            Intent::New { description, .. } => description,
            Intent::Album { .. } => "",
        }
    }

    pub fn caption(&self) -> &str {
        match self {
            Intent::New { caption, .. } | Intent::Album { caption, .. } => caption,
        }
    }

    /// The album it names, when it names one.
    pub fn album(&self) -> Option<Marked> {
        match self {
            Intent::Album { id, uploads, .. } => Some(Marked {
                id: id.clone(),
                uploads: uploads.clone(),
            }),
            Intent::New { .. } => None,
        }
    }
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

/// What the extension lists the account's albums with: the server, the
/// session's token, and the albums' address there.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Handover<'a> {
    pub server: &'a str,
    pub token: &'a str,
    pub albums: &'a str,
}

/// Hands the session to the extension in `group`, or takes it back with
/// `None`. Written beside and moved into place, so the extension never
/// reads half of one, and readable by this user alone.
pub fn hand_over(group: &Path, session: Option<&Handover>) -> std::io::Result<()> {
    let path = group.join(SESSION);
    let Some(session) = session else {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    };
    let next = group.join(format!(".{SESSION}.next"));
    let _ = std::fs::remove_file(&next);
    let mut file = {
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        open.open(&next)?
    };
    let written = serde_json::to_vec(session)
        .map_err(std::io::Error::other)
        .and_then(|json| file.write_all(&json))
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::rename(&next, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&next);
    }
    written
}

/// One share to send: its folder under `Sending/`, its files in name order,
/// its album once made, and what the person asked of it.
#[derive(Debug)]
pub struct Waiting {
    pub folder: PathBuf,
    pub files: Vec<PathBuf>,
    pub album: Option<Marked>,
    pub intent: Option<Intent>,
}

impl Waiting {
    /// The folder's name, which the extension's link names it by.
    pub fn name(&self) -> String {
        self.folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// The album it goes into: the one made for it, or the one asked for.
    pub fn destination(&self) -> Option<Marked> {
        self.album.clone().or_else(|| self.intent.as_ref()?.album())
    }

    /// The caption for its one picture or video, when it is one and has one.
    pub fn caption(&self) -> Option<String> {
        let caption = self.intent.as_ref()?.caption().trim();
        (self.files.len() == 1 && !caption.is_empty()).then(|| caption.to_string())
    }
}

/// Moves what the extension finished into `Sending/` and lists the shares
/// there that `busy` does not already hold. A share whose files have all
/// gone is removed, and so is a copy in `Staging/` older than `stale`.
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
        let mut files: Vec<PathBuf> = std::fs::read_dir(&folder)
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
        if files.is_empty() {
            let _ = std::fs::remove_dir_all(&folder);
            continue;
        }
        if busy(&folder) {
            continue;
        }
        files.sort();
        let album = read_mark(&folder);
        let intent = read_intent(&folder);
        waiting.push(Waiting {
            folder,
            files,
            album,
            intent,
        });
    }
    waiting.sort_by(|a, b| a.folder.cmp(&b.folder));
    waiting
}

/// Records the album the share in `folder` goes into.
pub fn mark(folder: &Path, album: &Marked) -> std::io::Result<()> {
    std::fs::write(
        folder.join(MARK),
        format!("{}\n{}\n", album.id, album.uploads),
    )
}

fn read_mark(folder: &Path) -> Option<Marked> {
    let text = std::fs::read_to_string(folder.join(MARK)).ok()?;
    let mut lines = text.lines();
    let (id, uploads) = (lines.next()?.trim(), lines.next()?.trim());
    (!id.is_empty() && !uploads.is_empty()).then(|| Marked {
        id: id.into(),
        uploads: uploads.into(),
    })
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

/// Watches for shares: when the app comes to the front, when it signs in,
/// when the extension says one arrived, and when it opens the app for one.
#[cfg(target_os = "ios")]
pub fn install(cx: &mut koan_kit::app::App) {
    ios::install(cx);
}

/// Called by the Swift `main` when the extension posts that a share arrived,
/// on whatever thread the notification came on.
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub extern "C" fn dither_share_arrived() {
    ios::arrived();
}

/// The links the app was opened with: the share the extension names, if it
/// names one, is the one to show once sent. Called before the app has
/// started as well as after.
#[cfg(target_os = "ios")]
pub fn opened(urls: Vec<String>) {
    ios::opened(urls);
}

/// Hands `session` to the share extension, or takes it back with `None`,
/// so it can list the account's albums. Only the iOS app has an extension.
pub fn keep_session(session: Option<&crate::library::Session>) {
    #[cfg(target_os = "ios")]
    ios::keep_session(session);
    #[cfg(not(target_os = "ios"))]
    let _ = session;
}

#[cfg(target_os = "ios")]
mod ios {
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard};

    use dither_client::api::{Album, AlbumEdit, Image};
    use dither_client::upload::{Files, Phase};
    use futures::StreamExt as _;
    use futures::channel::mpsc;
    use koan_kit::app::App;
    use koan_kit::app::platform::AppLifecyclePhase;

    use super::{Handover, Marked, STALE, Waiting, hand_over, mark, share_named, waiting};
    use crate::library::{Session, library};
    use crate::shell::{Route, go, showing};
    use crate::work::blocking;

    /// The shares this run has handed to the uploader or is making an album
    /// for, so a second look does not send them twice.
    static BUSY: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

    /// Where `arrived` tells the app.
    static ARRIVED: Mutex<Option<mpsc::UnboundedSender<()>>> = Mutex::new(None);

    /// The share the extension last opened the app for, until it is shown.
    static WANTED: Mutex<Option<String>> = Mutex::new(None);

    /// The shares this run has started sending, followed until their files
    /// are on the server: to show the album of one the extension opens the
    /// app for after it was started, and to caption and show a lone picture
    /// or video once sent.
    static FOLLOWED: Mutex<Vec<Followed>> = Mutex::new(Vec::new());

    struct Followed {
        /// The share's folder name.
        name: String,
        album: String,
        /// Its uploads' items.
        items: Vec<u64>,
        /// The caption for its one picture or video.
        caption: Option<String>,
        /// Whether its album was opened for it, so it is shown once sent.
        shown: bool,
    }

    fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn busy() -> MutexGuard<'static, Option<HashSet<PathBuf>>> {
        lock(&BUSY)
    }

    pub fn arrived() {
        let tx = lock(&ARRIVED).clone();
        if let Some(tx) = tx {
            tx.unbounded_send(()).ok();
        }
    }

    pub fn opened(urls: Vec<String>) {
        let Some(name) = urls.iter().rev().find_map(|url| share_named(url)) else {
            return;
        };
        *lock(&WANTED) = Some(name);
        arrived();
    }

    /// The app group's container, which the Swift `main` finds and passes
    /// on, since only the system knows where it is.
    fn group() -> Option<PathBuf> {
        std::env::var_os("DITHER_SHARE_GROUP").map(PathBuf::from)
    }

    pub fn keep_session(session: Option<&Session>) {
        let Some(group) = group() else { return };
        let server = session.map(|s| s.client.server().as_str().trim_end_matches('/').to_string());
        let handover = session.zip(server.as_deref()).and_then(|(s, server)| {
            Some(Handover {
                server,
                token: s.client.token()?,
                albums: &s.me.links.albums,
            })
        });
        if let Err(e) = hand_over(&group, handover.as_ref()) {
            eprintln!("dither: handing the session to the share extension: {e}");
        }
    }

    /// Whether shares can be sent now: signed in to an account that writes.
    fn ready(cx: &App) -> bool {
        let lib = library(cx).read(cx);
        !lib.demo && lib.session.is_some() && lib.writes()
    }

    pub fn install(cx: &mut App) {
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
        let library = library(cx);
        cx.observe(&library, move |_, cx| {
            let now = ready(cx);
            if now && !was_ready {
                collect(cx);
            } else if !now && was_ready {
                // Signing out drops the uploads, which delete the copies they
                // held; whatever is still in `Sending/` goes at the next
                // sign-in.
                busy().take();
                lock(&FOLLOWED).clear();
            }
            was_ready = now;
            cx.defer(follow);
        })
        .detach();
        collect(cx);
    }

    /// Sends what is waiting. Nothing is sent while signed out: it waits in
    /// the app group.
    fn collect(cx: &mut App) {
        if !ready(cx) {
            return;
        }
        let Some(group) = group() else { return };
        let held = busy().clone().unwrap_or_default();
        cx.spawn(async move |cx| {
            let shares = blocking(move || waiting(&group, |f| held.contains(f), STALE))
                .await
                .unwrap_or_default();
            cx.update(|cx| send(shares, cx));
        })
        .detach();
    }

    /// Each share into its album: the one made for it, the one asked for,
    /// or a new one. The share the extension opened the app for is shown;
    /// without one, the last share new this time, as before there was one.
    fn send(shares: Vec<Waiting>, cx: &mut App) {
        let wanted = lock(&WANTED).clone();
        let last_new = shares.iter().rposition(|s| s.album.is_none());
        for (n, share) in shares.into_iter().enumerate() {
            if !busy().get_or_insert_default().insert(share.folder.clone()) {
                continue;
            }
            let show = match &wanted {
                Some(name) => *name == share.name(),
                None => Some(n) == last_new,
            };
            match share.destination() {
                Some(album) => start(share, album, show, cx),
                None => make_album(share, show, cx),
            }
        }
    }

    /// A new album for `share`, titled as asked and described, marked on
    /// the share so it is not made twice, and then sent to.
    fn make_album(share: Waiting, show: bool, cx: &mut App) {
        let title = share
            .intent
            .as_ref()
            .map(|i| i.title().trim().to_string())
            .unwrap_or_default();
        let description = share
            .intent
            .as_ref()
            .map(|i| i.description().trim().to_string())
            .unwrap_or_default();
        let again = share.folder.clone();
        library(cx).update(cx, |lib, cx| {
            lib.create_album_or(
                title,
                Files::default(),
                cx,
                move |album, cx| {
                    let marked = Marked {
                        id: album.id.clone(),
                        uploads: album.uploads.clone(),
                    };
                    let folder = share.folder.clone();
                    let kept = marked.clone();
                    cx.spawn(async move |_| {
                        blocking(move || mark(&folder, &kept)).await;
                    })
                    .detach();
                    if !description.is_empty() {
                        describe(album, description, cx);
                    }
                    start(share, marked, show, cx);
                },
                move |_| {
                    busy().get_or_insert_default().remove(&again);
                },
            )
        });
    }

    fn describe(album: Album, description: String, cx: &mut App) {
        let edit = AlbumEdit {
            description: Some(description),
            ..AlbumEdit::default()
        };
        let href = album.href.clone();
        library(cx).update(cx, |lib, cx| {
            lib.call(
                cx,
                move |s| s.client.edit_album(&album, &edit),
                move |lib, (), cx| lib.read_album(&href, cx),
            );
        });
    }

    /// Sends `share` into `album`, opening the album when it is to be shown,
    /// and follows a share of one picture or video to caption and show it.
    fn start(share: Waiting, album: Marked, show: bool, cx: &mut App) {
        let name = share.name();
        let caption = share.caption();
        let files = Files {
            paths: share.files,
            as_recorded: None,
            owned: true,
        };
        let lib = library(cx);
        let Some(uploads) = lib.read(cx).uploads().cloned() else {
            busy().get_or_insert_default().remove(&share.folder);
            return;
        };
        let to = Album {
            id: album.id.clone(),
            uploads: album.uploads,
            ..Album::default()
        };
        let items = uploads.add(&to, files);
        let show = take_wanted(&name) || show;
        if show {
            go(Route::Album(album.id.clone()), cx);
        }
        lock(&FOLLOWED).push(Followed {
            name,
            album: album.id,
            items,
            caption,
            shown: show,
        });
    }

    /// Whether `name` is the share the extension opened the app for, which
    /// is then no longer waited for.
    fn take_wanted(name: &str) -> bool {
        let mut wanted = lock(&WANTED);
        let is = wanted.as_deref() == Some(name);
        if is {
            wanted.take();
        }
        is
    }

    /// The extension opened the app for a share already being sent: its
    /// album is shown now.
    fn show_wanted(cx: &mut App) {
        let Some(wanted) = lock(&WANTED).clone() else {
            return;
        };
        let album = {
            let mut followed = lock(&FOLLOWED);
            let Some(share) = followed.iter_mut().find(|f| f.name == wanted) else {
                return;
            };
            share.shown = true;
            share.album.clone()
        };
        take_wanted(&wanted);
        go(Route::Album(album), cx);
    }

    /// Captions and shows each followed share's picture or video once it is
    /// on the server, and stops following one that failed or was put away.
    fn follow(cx: &mut App) {
        let lib = library(cx);
        let items = lib
            .read(cx)
            .uploads()
            .map(|u| u.items())
            .unwrap_or_default();
        let mut sent = Vec::new();
        lock(&FOLLOWED).retain(|f| {
            let phases: Vec<&Phase> = f
                .items
                .iter()
                .filter_map(|id| items.iter().find(|i| i.id == *id))
                .map(|i| &i.phase)
                .collect();
            if let ([Phase::Done { image }], [_]) = (phases.as_slice(), f.items.as_slice()) {
                sent.push((f.album.clone(), image.clone(), f.caption.clone(), f.shown));
                return false;
            }
            phases.iter().any(|phase| !phase.ended())
        });
        for (album, image, caption, shown) in sent {
            let route = Route::Image {
                album,
                image: image.clone(),
            };
            let Some(caption) = caption else {
                if shown {
                    show_sent(route, cx);
                }
                continue;
            };
            // A picture just sent has not been read, so its address is the
            // one every picture has, as `image_page` reads one by.
            let image = Image {
                href: format!("/api/images/{image}"),
                ..Image::default()
            };
            let (after, failed) = (route.clone(), route);
            lib.update(cx, |lib, cx| {
                lib.call_or(
                    cx,
                    move |s| s.client.set_caption(&image, &caption),
                    move |_, (), cx| {
                        if shown {
                            cx.defer(move |cx| show_sent(after, cx));
                        }
                    },
                    move |cx| {
                        if shown {
                            show_sent(failed, cx);
                        }
                    },
                );
            });
        }
    }

    /// Shows a share's picture or video, sent, if its album is still what
    /// shows: someone who has moved on is not taken back.
    fn show_sent(route: Route, cx: &mut App) {
        let Route::Image { album, .. } = &route else {
            return;
        };
        if showing(cx) == Some(Route::Album(album.clone())) {
            go(route, cx);
        }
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

    #[test]
    fn a_finished_share_is_moved_to_sending_and_listed_in_order() {
        let group = tempfile::tempdir().unwrap();
        share(&group.path().join("Inbox"), "b", &["2.jpg", "1.jpg"]);
        share(&group.path().join("Inbox"), "a", &["3.mov"]);
        let shares = waiting(group.path(), |_| false, STALE);
        assert_eq!(shares.len(), 2);
        assert!(shares[0].folder.ends_with("Sending/a"));
        assert!(shares[1].files[0].ends_with("1.jpg"));
        assert!(shares.iter().all(|s| s.album.is_none()));
        assert_eq!(fs::read_dir(group.path().join("Inbox")).unwrap().count(), 0);
    }

    #[test]
    fn a_share_being_sent_is_not_listed_again() {
        let group = tempfile::tempdir().unwrap();
        let folder = share(&group.path().join("Sending"), "a", &["1.jpg"]);
        assert!(waiting(group.path(), |f| f == folder, STALE).is_empty());
        assert!(folder.exists(), "kept while it is sent");
    }

    #[test]
    fn a_marked_share_goes_on_into_its_album() {
        let group = tempfile::tempdir().unwrap();
        let folder = share(&group.path().join("Sending"), "a", &["2.jpg"]);
        let album = Marked {
            id: "w1xn5c".into(),
            uploads: "/api/albums/w1xn5c/uploads".into(),
        };
        mark(&folder, &album).unwrap();
        let shares = waiting(group.path(), |_| false, STALE);
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].album.as_ref(), Some(&album));
        assert_eq!(shares[0].files.len(), 1, "the mark is not a file to send");
    }

    #[test]
    fn a_share_with_nothing_left_to_send_is_removed() {
        let group = tempfile::tempdir().unwrap();
        let folder = share(&group.path().join("Sending"), "a", &[]);
        mark(
            &folder,
            &Marked {
                id: "a".into(),
                uploads: "/u".into(),
            },
        )
        .unwrap();
        assert!(waiting(group.path(), |_| true, STALE).is_empty());
        assert!(!folder.exists());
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
    fn an_intent_for_a_new_album_reads_with_its_words() {
        let intent = Intent::parse(
            r#"{"kind":"new","title":"the sea","description":"*waves*","caption":""}"#,
        )
        .unwrap();
        assert_eq!(intent.title(), "the sea");
        assert_eq!(intent.description(), "*waves*");
        assert_eq!(intent.album(), None);
        let bare = Intent::parse(r#"{"kind":"new"}"#).unwrap();
        assert_eq!((bare.title(), bare.caption()), ("", ""));
    }

    #[test]
    fn an_intent_for_an_album_names_it() {
        let intent = Intent::parse(
            r#"{"kind":"album","id":"w1xn5c","uploads":"/api/albums/w1xn5c/uploads","caption":"hi"}"#,
        )
        .unwrap();
        assert_eq!(
            intent.album(),
            Some(Marked {
                id: "w1xn5c".into(),
                uploads: "/api/albums/w1xn5c/uploads".into(),
            })
        );
        assert_eq!(intent.caption(), "hi");
        assert_eq!(intent.title(), "");
    }

    #[test]
    fn an_intent_naming_an_unlikely_album_or_address_is_none() {
        for text in [
            r#"{"kind":"album","id":"../x","uploads":"/api/albums/x/uploads"}"#,
            r#"{"kind":"album","id":"","uploads":"/api/albums/x/uploads"}"#,
            r#"{"kind":"album","id":"w1xn5c","uploads":"//elsewhere.test/u"}"#,
            r#"{"kind":"album","id":"w1xn5c","uploads":"https://elsewhere.test/u"}"#,
            r#"{"kind":"album","id":"w1xn5c"}"#,
            r#"{"kind":"delete"}"#,
            "not json",
        ] {
            assert_eq!(Intent::parse(text), None, "{text}");
        }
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

    #[test]
    fn a_share_reads_its_intent_and_captions_only_one_thing() {
        let group = tempfile::tempdir().unwrap();
        let one = share(&group.path().join("Inbox"), "a", &["1.jpg"]);
        fs::write(one.join(INTENT), r#"{"kind":"new","caption":" a gull "}"#).unwrap();
        let two = share(&group.path().join("Inbox"), "b", &["1.jpg", "2.jpg"]);
        fs::write(two.join(INTENT), r#"{"kind":"new","caption":"two"}"#).unwrap();
        let shares = waiting(group.path(), |_| false, STALE);
        assert_eq!(shares[0].files.len(), 1, "the intent is not a file to send");
        assert_eq!(shares[0].caption().as_deref(), Some("a gull"));
        assert_eq!(shares[0].name(), "a");
        assert_eq!(shares[1].caption(), None);
    }

    #[test]
    fn a_share_goes_into_the_album_made_for_it_before_the_one_asked_for() {
        let group = tempfile::tempdir().unwrap();
        let folder = share(&group.path().join("Sending"), "a", &["1.jpg"]);
        fs::write(
            folder.join(INTENT),
            r#"{"kind":"album","id":"asked","uploads":"/api/albums/asked/uploads"}"#,
        )
        .unwrap();
        let asked = &waiting(group.path(), |_| false, STALE)[0];
        assert_eq!(asked.destination().unwrap().id, "asked");
        let made = Marked {
            id: "made".into(),
            uploads: "/api/albums/made/uploads".into(),
        };
        mark(&folder, &made).unwrap();
        let marked = &waiting(group.path(), |_| false, STALE)[0];
        assert_eq!(marked.destination(), Some(made));
    }

    #[test]
    fn the_session_is_handed_over_for_this_user_alone_and_taken_back() {
        let group = tempfile::tempdir().unwrap();
        let path = group.path().join(SESSION);
        let session = Handover {
            server: "https://dither.test",
            token: "secret",
            albums: "/api/albums",
        };
        hand_over(group.path(), Some(&session)).unwrap();
        hand_over(group.path(), Some(&session)).unwrap();
        let read: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(read["token"], "secret");
        assert_eq!(read["albums"], "/api/albums");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(
            fs::read_dir(group.path()).unwrap().count(),
            1,
            "nothing left beside it"
        );
        hand_over(group.path(), None).unwrap();
        assert!(!path.exists());
        hand_over(group.path(), None).unwrap();
    }
}
