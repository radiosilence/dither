//! What "Share → dither" left for the app on iOS. The share extension
//! (`app/ios/Share`) gets a sliver of memory and no session, so it only
//! copies what it is handed into the app group's inbox, one folder per share.
//! The app takes each folder the next time it is in front and signed in, and
//! makes an album of it, as kōan's GUI takes its shares. An extension cannot
//! open its app, so the extension says to.
//!
//! A taken share is moved into the temporary directory first, so it is taken
//! once however often the app comes to the front; its files are then the
//! uploader's (`Files::owned`), which deletes each once sent and the folder
//! with the last. What an earlier run took and never sent is swept at launch.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// What a taken share's folder in the temporary directory is called.
const TAKEN_PREFIX: &str = "shared-";

/// Shares taken so far by this process.
static TAKEN: AtomicU64 = AtomicU64::new(0);

fn own_prefix() -> String {
    format!("{TAKEN_PREFIX}{}-", std::process::id())
}

/// What the share extension left in `inbox`, one list of files per share,
/// each share's folder moved into `temp` first so it is taken exactly once.
/// `None` when there is no inbox.
pub fn take_shares(inbox: &Path, temp: &Path) -> Option<Vec<Vec<PathBuf>>> {
    let mut taken = Vec::new();
    for share in std::fs::read_dir(inbox).ok()?.flatten() {
        let n = TAKEN.fetch_add(1, Ordering::Relaxed);
        let to = temp.join(format!("{}{n}", own_prefix()));
        if std::fs::rename(share.path(), &to).is_err() {
            continue;
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(&to)
            .into_iter()
            .flatten()
            .flatten()
            .map(|file| file.path())
            .filter(|path| path.is_file())
            .collect();
        files.sort();
        if files.is_empty() {
            let _ = std::fs::remove_dir_all(&to);
        } else {
            taken.push(files);
        }
    }
    Some(taken)
}

/// Deletes the shares earlier runs took. This run's are still being sent.
pub fn sweep_taken(temp: &Path) {
    let own = own_prefix();
    for entry in std::fs::read_dir(temp).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(TAKEN_PREFIX) && !name.starts_with(&own) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Watches for shares: when the app comes to the front and when it signs in.
#[cfg(target_os = "ios")]
pub fn install(cx: &mut koan_kit::app::App) {
    ios::install(cx);
}

#[cfg(target_os = "ios")]
mod ios {
    use std::path::PathBuf;

    use dither_client::upload::Files;
    use koan_kit::app::App;
    use koan_kit::app::platform::AppLifecyclePhase;

    use super::{sweep_taken, take_shares};
    use crate::library::library;
    use crate::shell::{Route, go};

    /// The app group's inbox, which the Swift `main` finds and passes on,
    /// since only the system knows where an app group's container is.
    fn inbox() -> Option<PathBuf> {
        std::env::var_os("DITHER_SHARE_INBOX").map(PathBuf::from)
    }

    /// Whether shares can be sent now: signed in to an account that writes.
    fn ready(cx: &App) -> bool {
        let lib = library(cx).read(cx);
        !lib.demo && lib.session.is_some() && lib.writes()
    }

    pub fn install(cx: &mut App) {
        cx.background_executor()
            .spawn(async { sweep_taken(&std::env::temp_dir()) })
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
            }
            was_ready = now;
        })
        .detach();
        collect(cx);
    }

    /// Takes what is waiting and makes an album of each share, opening the
    /// last. Nothing is taken while signed out: it waits in the inbox.
    fn collect(cx: &mut App) {
        if !ready(cx) {
            return;
        }
        let Some(inbox) = inbox() else { return };
        cx.spawn(async move |cx| {
            let shares = cx
                .background_executor()
                .spawn(async move { take_shares(&inbox, &std::env::temp_dir()) })
                .await
                .unwrap_or_default();
            if shares.is_empty() {
                return;
            }
            cx.update(|cx| {
                let lib = library(cx);
                for paths in shares {
                    let files = Files {
                        paths,
                        as_recorded: None,
                        owned: true,
                    };
                    lib.update(cx, |lib, cx| {
                        lib.create_album(String::new(), files, cx, |id, cx| {
                            go(Route::Album(id), cx)
                        })
                    });
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn share(inbox: &Path, name: &str, file: &str) {
        fs::create_dir_all(inbox.join(name)).unwrap();
        fs::write(inbox.join(name).join(file), "picture").unwrap();
    }

    #[test]
    fn each_share_is_taken_once_and_its_files_kept() {
        let (inbox, temp) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        share(inbox.path(), "a", "one.jpg");
        let first = take_shares(inbox.path(), temp.path()).unwrap();
        assert_eq!(first.len(), 1);
        assert!(first[0][0].exists(), "kept for the upload");

        share(inbox.path(), "b", "two.jpg");
        let second = take_shares(inbox.path(), temp.path()).unwrap();
        assert_eq!(second.len(), 1);
        assert!(second[0][0].ends_with("two.jpg"));
        assert_eq!(fs::read_dir(inbox.path()).unwrap().count(), 0);
        assert!(take_shares(inbox.path(), temp.path()).unwrap().is_empty());
    }

    #[test]
    fn an_empty_share_is_dropped() {
        let (inbox, temp) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::create_dir_all(inbox.path().join("empty")).unwrap();
        assert!(take_shares(inbox.path(), temp.path()).unwrap().is_empty());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn no_inbox_is_nothing_to_take() {
        let temp = tempfile::tempdir().unwrap();
        assert!(take_shares(&temp.path().join("absent"), temp.path()).is_none());
    }

    #[test]
    fn an_earlier_runs_shares_are_swept_and_this_ones_kept() {
        let temp = tempfile::tempdir().unwrap();
        share(temp.path(), "shared-1-0", "old.jpg");
        let own = format!("{}0", own_prefix());
        share(temp.path(), &own, "sending.jpg");
        fs::create_dir_all(temp.path().join("unrelated")).unwrap();
        sweep_taken(temp.path());
        assert!(!temp.path().join("shared-1-0").exists());
        assert!(temp.path().join(own).exists());
        assert!(temp.path().join("unrelated").exists());
    }
}
