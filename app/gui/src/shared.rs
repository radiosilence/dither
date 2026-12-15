//! What "Share → dither" left for the app on iOS. The share extension
//! (`app/ios/Share`) gets a sliver of memory and no session, so it only
//! copies what it is handed into the app group: each share into a folder of
//! its own under `Staging/`, moved whole into `Inbox/` once copied. An
//! extension cannot open its app, so it says to, and tells a running app
//! with a Darwin notification.
//!
//! The app, once in front and signed in to an account that writes, moves
//! each share from `Inbox/` to `Sending/` and sends it, as its own copies
//! (`Files::owned`), which the uploader deletes as each is sent. A share
//! stays in `Sending/` until every file has gone, with `.album` naming the
//! album it goes into once that is made, so a share iOS stopped the app
//! halfway through is finished into the same album at the next launch, and
//! one whose album could not be made is tried again.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// What marks the album a share goes into: its id, then its uploads address.
const MARK: &str = ".album";

/// How old an unfinished copy in `Staging/` is before it counts as one the
/// extension will never finish.
pub const STALE: Duration = Duration::from_secs(60 * 60);

/// The album a share goes into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marked {
    pub id: String,
    pub uploads: String,
}

/// One share to send: its folder under `Sending/`, its files in name order,
/// and its album once made.
#[derive(Debug)]
pub struct Waiting {
    pub folder: PathBuf,
    pub files: Vec<PathBuf>,
    pub album: Option<Marked>,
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
        waiting.push(Waiting {
            folder,
            files,
            album,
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
/// and when the extension says one arrived.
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

#[cfg(target_os = "ios")]
mod ios {
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard};

    use dither_client::api::Album;
    use dither_client::upload::Files;
    use futures::StreamExt as _;
    use futures::channel::mpsc;
    use koan_kit::app::App;
    use koan_kit::app::platform::AppLifecyclePhase;

    use super::{Marked, STALE, Waiting, mark, waiting};
    use crate::library::library;
    use crate::shell::{Route, go};
    use crate::work::blocking;

    /// The shares this run has handed to the uploader or is making an album
    /// for, so a second look does not send them twice.
    static BUSY: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

    /// Where `arrived` tells the app.
    static ARRIVED: Mutex<Option<mpsc::UnboundedSender<()>>> = Mutex::new(None);

    fn busy() -> MutexGuard<'static, Option<HashSet<PathBuf>>> {
        BUSY.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn arrived() {
        let tx = ARRIVED.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(tx) = tx {
            tx.unbounded_send(()).ok();
        }
    }

    /// The app group's container, which the Swift `main` finds and passes
    /// on, since only the system knows where it is.
    fn group() -> Option<PathBuf> {
        std::env::var_os("DITHER_SHARE_GROUP").map(PathBuf::from)
    }

    /// Whether shares can be sent now: signed in to an account that writes.
    fn ready(cx: &App) -> bool {
        let lib = library(cx).read(cx);
        !lib.demo && lib.session.is_some() && lib.writes()
    }

    pub fn install(cx: &mut App) {
        let (tx, mut rx) = mpsc::unbounded();
        *ARRIVED.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        cx.spawn(async move |cx| {
            while rx.next().await.is_some() {
                cx.update(collect);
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
            }
            was_ready = now;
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

    /// Each share into its album when one was made for it, or into a new
    /// album, opening the last new one.
    fn send(shares: Vec<Waiting>, cx: &mut App) {
        let last_new = shares.iter().rposition(|s| s.album.is_none());
        let lib = library(cx);
        for (n, share) in shares.into_iter().enumerate() {
            if !busy().get_or_insert_default().insert(share.folder.clone()) {
                continue;
            }
            let files = Files {
                paths: share.files,
                as_recorded: None,
                owned: true,
            };
            let folder = share.folder;
            match share.album {
                Some(Marked { id, uploads }) => lib.update(cx, |lib, cx| {
                    let album = Album {
                        id,
                        uploads,
                        ..Album::default()
                    };
                    match lib.uploads() {
                        Some(sender) => sender.add(&album, files),
                        None => {
                            busy().get_or_insert_default().remove(&folder);
                        }
                    }
                    cx.notify();
                }),
                None => {
                    let open = Some(n) == last_new;
                    let again = folder.clone();
                    lib.update(cx, |lib, cx| {
                        lib.create_album_or(
                            String::new(),
                            files,
                            cx,
                            move |album, cx| {
                                let marked = Marked {
                                    id: album.id.clone(),
                                    uploads: album.uploads.clone(),
                                };
                                cx.spawn(async move |_| {
                                    blocking(move || mark(&folder, &marked)).await;
                                })
                                .detach();
                                if open {
                                    go(Route::Album(album.id), cx);
                                }
                            },
                            move |_| {
                                busy().get_or_insert_default().remove(&again);
                            },
                        )
                    });
                }
            }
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
}
