//! What an account's open pages and apps wait on: its albums and images
//! changing, its videos' progress, and what ends the wait. Nothing is polled.
//!
//! The pages take it as [`pages`], their `askamastar::Changes`, and the app's
//! feed (`api::changes`) as [`Sources`], which says what changed. Either ends
//! when the server begins to stop, or when the account changes (a new role or
//! password, its deletion): the next request is then authenticated as things
//! stand.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::StreamExt as _;
use futures_util::stream::unfold;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::{broadcast, watch};

use super::AppState;
use crate::auth::session::Session;

/// Whether what `shown` says was drawn is behind `now`. A count from another
/// boot, or none, never matches.
fn stale(shown: Option<&str>, now: &str) -> bool {
    shown != Some(now)
}

/// What changed since the last look.
pub(super) struct Changed {
    /// The owner's albums or images.
    pub(super) mine: bool,
    /// Videos' progress, in thousandths, by image.
    pub(super) progress: HashMap<String, u16>,
    /// How far the owner's changes have gone: read once whatever came in is
    /// gathered, and before anything is drawn.
    pub(super) seen: String,
}

pub(super) struct Sources {
    state: AppState,
    owner: Arc<str>,
    changes: broadcast::Receiver<Arc<str>>,
    ticks: Option<broadcast::Receiver<crate::jobs::Tick>>,
    stopping: watch::Receiver<bool>,
    /// Ends when the account changes.
    account: Pin<Box<dyn Future<Output = ()> + Send>>,
    first: Option<Changed>,
}

/// When `session`'s pages may show something else: its albums or images
/// changed, or one of its videos moved on, when `progress`.
pub(super) fn pages(s: &AppState, session: &Session, progress: bool) -> askamastar::Changes {
    let mut sources = Sources::open(s, session, progress, None);
    // The page is drawn as it opens.
    sources.first = None;
    unfold(sources, |mut sources| async move {
        sources.next().await?;
        Some(((), sources))
    })
    .boxed()
}

impl Sources {
    /// What changes `session`'s albums, and its videos' progress when
    /// `progress`. The first change is at once, and is the owner's when
    /// their changes have moved since `holds` (a `Db::seen`).
    pub(super) fn open(
        s: &AppState,
        session: &Session,
        progress: bool,
        holds: Option<&str>,
    ) -> Self {
        let owner: Arc<str> = session.username.as_str().into();
        let changes = s.db.changes();
        let ticks = progress.then(|| s.uploads.jobs.ticks());
        // Read after subscribing, so a change landing between is seen twice
        // rather than missed.
        let seen = s.db.seen(&owner);
        let first = Changed {
            mine: stale(holds, &seen),
            progress: HashMap::new(),
            seen,
        };
        Sources {
            owner,
            changes,
            ticks,
            stopping: s.stopping.clone(),
            account: Box::pin(koan_auth::changes::account_changed_since(
                session.user_id,
                session.mark,
            )),
            first: Some(first),
            state: s.clone(),
        }
    }

    /// The next change, gathering whatever else came in with it; `None` once
    /// the stream should end.
    pub(super) async fn next(&mut self) -> Option<Changed> {
        if let Some(first) = self.first.take() {
            return Some(first);
        }
        let mut changed = Changed {
            mine: false,
            progress: HashMap::new(),
            seen: String::new(),
        };
        loop {
            tokio::select! {
                change = self.changes.recv() => match change {
                    Ok(owner) if owner == self.owner => changed.mine = true,
                    Ok(_) => continue,
                    // Missed some, which may have been theirs.
                    Err(RecvError::Lagged(_)) => changed.mine = true,
                    Err(RecvError::Closed) => return None,
                },
                Some(tick) = async {
                    match self.ticks.as_mut() {
                        Some(rx) => Some(rx.recv().await),
                        None => std::future::pending().await,
                    }
                } => match tick {
                    Ok(t) if t.owner == self.owner => {
                        changed.progress.insert(t.id, t.done);
                    }
                    _ => continue,
                },
                _ = self.stopping.wait_for(|s| *s) => return None,
                () = &mut self.account => return None,
            }
            break;
        }
        // Whatever else came in meanwhile is drawn in the same pass.
        loop {
            match self.changes.try_recv() {
                Ok(owner) if owner == self.owner => changed.mine = true,
                Ok(_) => {}
                Err(TryRecvError::Lagged(_)) => changed.mine = true,
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            }
        }
        if let Some(rx) = self.ticks.as_mut() {
            while let Ok(t) = rx.try_recv() {
                if t.owner == self.owner {
                    changed.progress.insert(t.id, t.done);
                }
            }
        }
        changed.seen = self.state.db.seen(&self.owner);
        Some(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::stale;

    #[test]
    fn what_was_drawn_before_a_change_or_a_restart_is_stale() {
        assert!(!stale(Some("00ab.5"), "00ab.5"));
        // A change since.
        assert!(stale(Some("00ab.4"), "00ab.5"));
        // The same count from another boot: the counts restart with it.
        assert!(stale(Some("00cd.5"), "00ab.5"));
        // One that does not say.
        assert!(stale(None, "00ab.5"));
    }
}
