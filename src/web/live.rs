//! One unlisted broadcast per server. MediaMTX handles the media, dïther the
//! publishing key and the separate capability carried by the viewing link.
use std::time::{Duration, Instant};

use askama::Template;
use axum::Json;
use axum::extract::{Extension, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use koan_kit_web as kit;
use parking_lot::Mutex;
use serde::Deserialize;

use super::AppState;
use super::layout::Helpers as _;
use crate::auth::session::Session;

pub struct Relay {
    pub ingest: String,
    pub player: String,
    current: Mutex<Option<Broadcast>>,
    control: String,
}

pub struct Broadcast {
    owner: i64,
    id: String,
    key: String,
    expires: Instant,
}

fn token() -> String {
    (0..4).map(|_| crate::id::new()).collect()
}

impl Relay {
    pub fn new(ingest: String, player: String) -> Self {
        Self {
            ingest,
            player,
            current: Mutex::default(),
            control: token(),
        }
    }

    fn active(&self) -> parking_lot::MutexGuard<'_, Option<Broadcast>> {
        let mut slot = self.current.lock();
        if slot.as_ref().is_some_and(|b| b.expires <= Instant::now()) {
            *slot = None;
        }
        slot
    }
}

#[derive(Template, serde::Serialize)]
#[template(path = "live.html")]
struct Studio {
    server: String,
    stream: Option<Links>,
    busy: bool,
}

#[derive(serde::Serialize)]
struct Links {
    id: String,
    key: String,
    watch: String,
}

crate::i18n::translated!(Studio);

fn snapshot(relay: &Relay, user: &Session) -> Studio {
    let slot = relay.active();
    let stream = slot
        .as_ref()
        .filter(|b| b.owner == user.user_id)
        .map(|b| Links {
            id: b.id.clone(),
            key: format!("{}?key={}", b.id, b.key),
            watch: format!("{}/live/{}/", relay.player, b.id),
        });
    Studio {
        server: format!("{}/live", relay.ingest),
        busy: slot.is_some() && stream.is_none(),
        stream,
    }
}

pub async fn details(
    State(state): State<AppState>,
    Extension(user): Extension<Session>,
) -> Response {
    let Some(relay) = &state.config.live else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(snapshot(relay, &user)),
    )
        .into_response()
}

pub async fn studio(
    State(state): State<AppState>,
    Extension(user): Extension<Session>,
) -> Response {
    let Some(relay) = &state.config.live else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let page = snapshot(relay, &user);
    match page.render() {
        Ok(html) => (
            [
                (header::CACHE_CONTROL, "private, no-store"),
                (header::REFERRER_POLICY, "no-referrer"),
            ],
            Html(html),
        )
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
pub struct Change {
    end: Option<String>,
}

pub async fn change(
    State(state): State<AppState>,
    Extension(user): Extension<Session>,
    Json(change): Json<Change>,
) -> StatusCode {
    let Some(relay) = &state.config.live else {
        return StatusCode::NOT_FOUND;
    };
    let mut slot = relay.active();
    if let Some(id) = change.end {
        if !slot
            .as_ref()
            .is_some_and(|b| b.owner == user.user_id && b.id == id)
        {
            return StatusCode::NOT_FOUND;
        }
        *slot = None;
    } else {
        if slot.is_some() {
            return StatusCode::CONFLICT;
        }

        *slot = Some(Broadcast {
            owner: user.user_id,
            id: token(),
            key: token(),
            expires: Instant::now() + Duration::from_secs(7200),
        });
    }
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
pub struct Access {
    action: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    protocol: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    query: String,
}

pub async fn authorize(State(state): State<AppState>, Json(req): Json<Access>) -> StatusCode {
    let Some(relay) = &state.config.live else {
        return StatusCode::NOT_FOUND;
    };
    if req.action == "api" && req.user == "dither" && req.password == relay.control {
        return StatusCode::NO_CONTENT;
    }
    let slot = relay.active();
    let Some(stream) = slot.as_ref() else {
        return StatusCode::FORBIDDEN;
    };
    if req.path.strip_prefix("live/") != Some(&stream.id) {
        return StatusCode::FORBIDDEN;
    }
    match (req.action.as_str(), req.protocol.as_str()) {
        ("read", "hls") => StatusCode::NO_CONTENT,
        ("publish", "rtmp") if req.query.strip_prefix("key=") == Some(&stream.key) => {
            StatusCode::NO_CONTENT
        }
        _ => StatusCode::FORBIDDEN,
    }
}

// HLS authorisation lasts for a session. Close the source so an existing
// player cannot keep reading new media after expiry or an app restart.
#[derive(Deserialize)]
struct Connections {
    items: Vec<Connection>,
}

#[derive(Deserialize)]
struct Connection {
    id: String,
    path: String,
}

impl Relay {
    async fn disconnect_ended(&self, client: &reqwest::Client) -> anyhow::Result<()> {
        const API: &str = "http://127.0.0.1:9997/v3/rtmp/conns";
        let connections = client
            .get(format!("{API}/list"))
            .basic_auth("dither", Some(&self.control))
            .send()
            .await?
            .error_for_status()?
            .json::<Connections>()
            .await?;
        for conn in connections.items {
            let Some(path) = conn.path.strip_prefix("live/") else {
                continue;
            };
            if self
                .active()
                .as_ref()
                .is_some_and(|stream| stream.id == path)
            {
                continue;
            }
            if !conn.id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
                continue;
            }
            client
                .post(format!("{API}/kick/{}", conn.id))
                .basic_auth("dither", Some(&self.control))
                .send()
                .await?
                .error_for_status()?;
        }
        Ok(())
    }
}

pub async fn supervise(state: AppState) {
    let Some(relay) = &state.config.live else {
        return;
    };
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(4))
        .build()
        .expect("loopback HTTP client");
    loop {
        let delay = if let Err(error) = relay.disconnect_ended(&client).await {
            tracing::warn!(%error, "cannot disconnect ended broadcasts");
            10
        } else {
            2
        };
        tokio::time::sleep(Duration::from_secs(delay)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        fixture::{App, app_with},
        paths,
    };
    use super::*;
    use serde_json::json;

    async fn studio_app() -> App {
        app_with(|c| {
            c.live = Some(Relay::new(
                "rtmps://ingest.test".into(),
                "https://watch.test".into(),
            ));
        })
        .await
    }

    #[tokio::test]
    async fn broadcast_permissions_expiry_and_revocation() {
        let app = studio_app().await;
        let ann = app.session("ann").await;
        assert_eq!(
            app.get_as(paths::BROADCAST, &ann).await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            app.write("POST", paths::BROADCAST, json!({}), Some(&ann))
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            app.post(paths::BROADCAST, json!({})).await.status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.post(paths::BROADCAST, json!({})).await.status,
            StatusCode::CONFLICT
        );
        let relay = app.state.config.live.as_ref().unwrap();
        let (id, key) = {
            let current = relay.active();
            let b = current.as_ref().unwrap();
            (b.id.clone(), b.key.clone())
        };
        assert_eq!(
            app.get_as(paths::API_BROADCAST, &ann).await.status,
            StatusCode::FORBIDDEN
        );
        let native = app.get(paths::API_BROADCAST).await;
        assert!(native.header("cache-control").contains("no-store"));
        assert_eq!(native.json()["stream"]["key"], format!("{id}?key={key}"));
        assert_eq!(
            native.json()["stream"]["watch"],
            format!("https://watch.test/live/{id}/")
        );
        let studio = app.get(paths::BROADCAST).await;
        assert!(studio.header("cache-control").contains("no-store"));
        assert!(studio.text().contains(&format!("{id}?key={key}")));
        assert!(
            studio
                .text()
                .contains(&format!("https://watch.test/live/{id}/"))
        );
        let read = json!({"action":"read","protocol":"hls","path":format!("live/{id}")});
        let mut publish = json!({"action":"publish","protocol":"rtmp","path":format!("live/{id}"),"query":"key=wrong"});
        assert_eq!(
            app.post(paths::RELAY_AUTH, publish.clone()).await.status,
            StatusCode::FORBIDDEN
        );
        publish["query"] = json!(format!("key={key}"));
        assert_eq!(
            app.post(paths::RELAY_AUTH, publish.clone()).await.status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.post(paths::RELAY_AUTH, read.clone()).await.status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.post(paths::BROADCAST, json!({"end":"stale"}))
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            app.post(paths::BROADCAST, json!({"end":id})).await.status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.post(paths::RELAY_AUTH, read).await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            app.post(paths::RELAY_AUTH, publish).await.status,
            StatusCode::FORBIDDEN
        );
        app.post(paths::BROADCAST, json!({})).await;
        relay.active().as_mut().unwrap().expires = Instant::now();
        assert!(relay.active().is_none());
    }
}
