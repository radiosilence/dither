//! What an app waits on rather than polling: the signed-in account's albums
//! and images changing, and its videos' progress, as server-sent events.
//!
//! ```text
//! GET /api/changes?seen=<seen> → event: change, data: {seen, mine, progress: {id: thousandths}}
//! ```
//!
//! It is paced as an open page's stream is: at most one event a quarter
//! second, and ended after a minute for the app to open another. The first
//! event comes at once, `mine` when the account's changes have moved since
//! `seen`, the `seen` of the last event the app read; an app that holds none
//! reads everything once. An event is a reason to read again
//! (`GET /api/albums/{id}`), never a value: `progress` alone is carried,
//! since a video's progress is not stored.
//! The stream also ends when the server begins to stop or the account
//! changes, so the next request is authenticated as things stand.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

use askama_datastar::{Pace, paced};
use axum::extract::{Extension, Query, State};
use axum::response::IntoResponse;
use axum::response::sse::Event;
use futures_util::StreamExt as _;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::{broadcast, watch};

use super::answers::Change;
use crate::auth::session::Session;
use crate::jobs::Tick;
use crate::web::AppState;

#[derive(serde::Deserialize)]
pub struct Since {
    seen: Option<String>,
}

pub async fn changes(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Query(since): Query<Since>,
) -> impl IntoResponse {
    let sources = Sources::open(&state, &session, since.seen.as_deref());
    let changes = futures_util::stream::unfold(sources, |mut sources| async move {
        let changed = sources.next().await?;
        Some((changed, sources))
    });
    let events = paced(changes, Pace::default()).map(|change| {
        Event::default()
            .event("change")
            .json_data(change)
            .expect("a change is plain data")
    });
    askama_datastar::stream(events)
}

/// What the feed waits on: the account's albums and images changing, its
/// videos' progress, and what ends the wait.
struct Sources {
    state: AppState,
    owner: Arc<str>,
    changes: broadcast::Receiver<Arc<str>>,
    ticks: broadcast::Receiver<Tick>,
    stopping: watch::Receiver<bool>,
    /// Done once the account changes.
    account: Pin<Box<dyn Future<Output = ()> + Send>>,
    /// The first change, taken as the wait begins.
    first: Option<Change>,
}

impl Sources {
    /// The first change is at once, and is the owner's when their changes
    /// have moved since `holds` (a `Db::seen`).
    fn open(s: &AppState, session: &Session, holds: Option<&str>) -> Self {
        let owner: Arc<str> = session.username.as_str().into();
        let changes = s.db.changes();
        let ticks = s.uploads.jobs.ticks();
        // Read after subscribing, so a change landing between is seen twice
        // rather than missed.
        let seen = s.db.seen(&owner);
        let first = Change {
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
    async fn next(&mut self) -> Option<Change> {
        if let Some(first) = self.first.take() {
            return Some(first);
        }
        let mut changed = Change {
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
                tick = self.ticks.recv() => match tick {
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
        // Whatever else came in meanwhile goes in the same event.
        loop {
            match self.changes.try_recv() {
                Ok(owner) if owner == self.owner => changed.mine = true,
                Ok(_) => {}
                Err(TryRecvError::Lagged(_)) => changed.mine = true,
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            }
        }
        while let Ok(t) = self.ticks.try_recv() {
            if t.owner == self.owner {
                changed.progress.insert(t.id, t.done);
            }
        }
        changed.seen = self.state.db.seen(&self.owner);
        Some(changed)
    }
}

/// Whether what `shown` says was read is behind `now`. A count from another
/// boot, or none, never matches.
fn stale(shown: Option<&str>, now: &str) -> bool {
    shown != Some(now)
}

#[cfg(test)]
mod tests {
    use super::stale;

    #[test]
    fn what_was_read_before_a_change_or_a_restart_is_stale() {
        assert!(!stale(Some("00ab.5"), "00ab.5"));
        // A change since.
        assert!(stale(Some("00ab.4"), "00ab.5"));
        // The same count from another boot: the counts restart with it.
        assert!(stale(Some("00cd.5"), "00ab.5"));
        // One that does not say.
        assert!(stale(None, "00ab.5"));
    }
}
