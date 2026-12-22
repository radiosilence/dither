//! What an app waits on rather than polling: the signed-in account's albums
//! and images changing, and its videos' progress, as server-sent events.
//!
//! ```text
//! GET /api/changes?seen=<seen> → event: change, data: {seen, mine, progress: {id: thousandths}}
//! ```
//!
//! It waits on what the web UI's pages wait on (`changes::Sources`), paced
//! the same way: at most one event a quarter second, and ended after a minute
//! for the app to open another. The first event comes at once, `mine` when
//! the account's changes have moved since `seen`, the `seen` of the last
//! event the app read; an app that holds none reads everything once. An
//! event is a reason to read again (`GET /api/albums/{id}`), never a value:
//! `progress` alone is carried, since a video's progress is not stored.
//! The stream also ends when the server begins to stop or the account
//! changes, so the next request is authenticated as things stand.

use askama_datastar::{Pace, paced};
use axum::extract::{Extension, Query, State};
use axum::response::IntoResponse;
use axum::response::sse::Event;
use futures_util::StreamExt as _;

use super::answers::Change;
use crate::auth::session::Session;
use crate::web::AppState;
use crate::web::changes::Sources;

#[derive(serde::Deserialize)]
pub struct Since {
    seen: Option<String>,
}

pub async fn changes(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Query(since): Query<Since>,
) -> impl IntoResponse {
    let sources = Sources::open(&state, &session, true, since.seen.as_deref());
    let changes = futures_util::stream::unfold(sources, |mut sources| async move {
        let changed = sources.next().await?;
        Some((changed, sources))
    });
    let events = paced(changes, Pace::default()).map(|c| {
        let data = Change {
            seen: c.seen,
            mine: c.mine,
            progress: c.progress,
        };
        Event::default()
            .event("change")
            .json_data(data)
            .expect("a change is plain data")
    });
    askama_datastar::stream(events)
}
