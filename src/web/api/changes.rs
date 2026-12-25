//! What an app waits on rather than polling: its library changing, and how
//! far along photos being made are, as server-sent events.
//!
//! ```text
//! GET /api/changes?seen=N → event: change, data: {change, changed, progress: {id: thousandths}}
//! ```
//!
//! It is paced as an open page's stream is: at most one event a quarter
//! second, and ended after a minute for the app to open another. The first
//! event comes at once, `changed` when the library has moved past `seen`, the
//! number the app has read up to; an app that holds none reads everything
//! once. An event is a reason to read again (`GET /api/library?since=N`),
//! never a value: `progress` alone is carried, since it is not stored.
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
use crate::error::{AppError, AppResult};
use crate::jobs::Tick;
use crate::web::AppState;

#[derive(serde::Deserialize)]
pub struct Since {
    seen: Option<i64>,
}

pub async fn changes(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Query(since): Query<Since>,
) -> AppResult<impl IntoResponse> {
    let sources = Sources::open(&state, &session, since.seen).await?;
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
    Ok(askama_datastar::stream(events))
}

/// What the feed waits on: the library changing, its photos' progress, and
/// what ends the wait.
struct Sources {
    state: AppState,
    who: i64,
    library: Arc<str>,
    changes: broadcast::Receiver<Arc<str>>,
    ticks: broadcast::Receiver<Tick>,
    stopping: watch::Receiver<bool>,
    /// Done once the account changes.
    account: Pin<Box<dyn Future<Output = ()> + Send>>,
    /// The first change, taken as the wait begins.
    first: Option<Change>,
}

impl Sources {
    /// The first change is at once, and says the library has changed when it
    /// has moved past `seen`.
    async fn open(s: &AppState, session: &Session, seen: Option<i64>) -> AppResult<Self> {
        let changes = s.db.changes();
        let ticks = s.uploads.jobs.ticks();
        // Read after subscribing, so a change landing between is seen twice
        // rather than missed.
        let change = s.db.change(session.user_id, &session.library).await?;
        let change = change.ok_or(AppError::NotFound)?;
        Ok(Sources {
            who: session.user_id,
            library: session.library.as_str().into(),
            changes,
            ticks,
            stopping: s.stopping.clone(),
            account: Box::pin(koan_auth::changes::account_changed_since(
                session.user_id,
                session.mark,
            )),
            first: Some(Change {
                changed: seen != Some(change),
                progress: HashMap::new(),
                change,
            }),
            state: s.clone(),
        })
    }

    /// The next change, gathering whatever else came in with it; `None` once
    /// the stream should end.
    async fn next(&mut self) -> Option<Change> {
        if let Some(first) = self.first.take() {
            return Some(first);
        }
        let mut changed = false;
        let mut progress = HashMap::new();
        loop {
            tokio::select! {
                change = self.changes.recv() => match change {
                    Ok(library) if library == self.library => changed = true,
                    Ok(_) => continue,
                    // Missed some, which may have been this one's.
                    Err(RecvError::Lagged(_)) => changed = true,
                    Err(RecvError::Closed) => return None,
                },
                tick = self.ticks.recv() => match tick {
                    Ok(t) if *t.library == *self.library => {
                        progress.insert(t.photo, t.done);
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
                Ok(library) if library == self.library => changed = true,
                Ok(_) => {}
                Err(TryRecvError::Lagged(_)) => changed = true,
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            }
        }
        while let Ok(t) = self.ticks.try_recv() {
            if *t.library == *self.library {
                progress.insert(t.photo, t.done);
            }
        }
        let change = self.state.db.change(self.who, &self.library).await;
        Some(Change {
            change: change.ok().flatten()?,
            changed,
            progress,
        })
    }
}
