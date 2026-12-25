//! Frame.io's API for devices, as far as cameras use it.
//!
//! <https://developer.frame.io/camera-to-cloud>. One difference: a camera has one key, which is its device code while
//! it waits and both its tokens from then on. Frame.io replaces the pair at each renewal, and a device that misses the
//! answer has to be paired again, which over a phone's connection would be often. The key lets files in and nothing
//! out, and stops working when the camera is unpaired.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, FromRequest as _, Multipart, Path, Query, Request, State,
};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post, put};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::assets::Refused;
use crate::tls::Peer;
use crate::{CODE, Digest, File, Host, NAME, Paired, QUIET, Receiver, Step, Wanted, digest, hex};

/// The most a request that is not part of a file may hold.
const BODY: usize = 64 << 10;
/// The most of what a camera calls itself that is kept.
const CLIENT: usize = 200;
/// The most of something unknown that the host is told.
const TOLD: usize = 2000;

pub(crate) fn router<H: Host>(receiver: Arc<Receiver<H>>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v2/auth/device/code", post(code::<H>))
        .route("/v2/auth/token", post(token::<H>))
        .route("/v2/auth/revoke", post(revoke::<H>))
        .route("/v2/devices/me", get(device::<H>))
        .route("/v2/me", get(person::<H>))
        .route("/v2/devices/heartbeat", post(heartbeat::<H>))
        .route("/v2/devices/assets", post(create::<H>))
        .route("/v2/assets", post(create::<H>))
        .route("/parts/{id}/{part}", put(part::<H>))
        .route("/devices/websocket", any(socket::<H>))
        .fallback(unknown::<H>)
        .method_not_allowed_fallback(unknown::<H>)
        .layer(DefaultBodyLimit::max(BODY))
        .layer(middleware::from_fn_with_state(
            receiver.clone(),
            called::<H>,
        ))
        .with_state(receiver)
}

type Shared<H> = State<Arc<Receiver<H>>>;
type From = ConnectInfo<Peer>;

/// Tell the host of each request, but not of its query, which is where a socket's key is.
async fn called<H: Host>(
    State(receiver): Shared<H>,
    ConnectInfo(Peer(from)): From,
    request: Request,
    next: Next,
) -> Response {
    let agent = request.headers().get(USER_AGENT);
    let agent = agent.map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
    let (method, path) = (
        request.method().to_string(),
        request.uri().path().to_string(),
    );
    let response = next.run(request).await;
    let step = Step::Called {
        method,
        path,
        agent: agent.unwrap_or_default(),
        status: response.status().as_u16(),
    };
    receiver.host.saw(from.ip(), step);
    response
}

/// An error in the form the sign-in endpoints give one.
fn simple(why: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": why }))).into_response()
}

/// An error in the form every other endpoint gives one.
fn detailed(status: StatusCode, title: &str, detail: &str) -> Response {
    let code = status.as_u16();
    let error = json!({ "code": code, "status": code, "title": title, "detail": detail });
    let body = json!({ "code": code, "errors": [error], "message": title });
    (status, Json(body)).into_response()
}

fn not_authorized() -> Response {
    let detail = "You are not allowed to access that resource";
    detailed(StatusCode::UNAUTHORIZED, "Not Authorized", detail)
}

fn failed(e: &crate::Error) -> Response {
    tracing::error!(error = %e, "answering a camera failed");
    let title = "Something went wrong";
    let detail = "There was a problem with your request";
    detailed(StatusCode::INTERNAL_SERVER_ERROR, title, detail)
}

/// The camera a bearer token is of.
async fn bearer<H: Host>(
    receiver: &Receiver<H>,
    token: Option<&str>,
) -> Result<(Digest, Paired), Response> {
    let key = token.and_then(|t| t.strip_prefix("Bearer ").or(t.strip_prefix("bearer ")));
    let Some(key) = key.map(digest) else {
        return Err(not_authorized());
    };
    match receiver.host.paired(key).await {
        Ok(Some(camera)) => Ok((key, camera)),
        Ok(None) => Err(not_authorized()),
        Err(e) => Err(failed(&e)),
    }
}

async fn signed_in<H: Host>(
    receiver: &Receiver<H>,
    headers: &HeaderMap,
) -> Result<(Digest, Paired), Response> {
    let token = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok());
    bearer(receiver, token).await
}

/// The fields of a request, in any of the three forms devices send.
async fn fields(request: Request) -> Result<HashMap<String, Value>, Response> {
    let kind = request.headers().get(CONTENT_TYPE);
    let kind = kind.and_then(|v| v.to_str().ok()).unwrap_or_default();
    if kind.starts_with("multipart/form-data") {
        let mut form = Multipart::from_request(request, &())
            .await
            .map_err(IntoResponse::into_response)?;
        let mut fields = HashMap::new();
        while let Some(field) = form
            .next_field()
            .await
            .map_err(IntoResponse::into_response)?
        {
            let name = field.name().unwrap_or_default().to_string();
            let value = field.text().await.map_err(IntoResponse::into_response)?;
            fields.insert(name, value.into());
        }
        return Ok(fields);
    }
    let json = kind.starts_with("application/json");
    let body = to_bytes(request.into_body(), BODY)
        .await
        .map_err(|_| simple("invalid_request"))?;
    // By what it is rather than what it is said to be: some clients say neither.
    if json || body.first() == Some(&b'{') {
        return serde_json::from_slice(&body).map_err(|_| simple("invalid_request"));
    }
    Ok(url::form_urlencoded::parse(&body)
        .map(|(name, value)| (name.into_owned(), value.into_owned().into()))
        .collect())
}

fn text(fields: &HashMap<String, Value>, name: &str) -> String {
    let text = fields.get(name).and_then(Value::as_str);
    text.unwrap_or_default().to_string()
}

/// A number, which may be sent as text.
fn number(fields: &HashMap<String, Value>, name: &str) -> Option<u64> {
    match fields.get(name)? {
        Value::String(text) => text.trim().parse().ok(),
        value => value.as_u64(),
    }
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn code<H: Host>(
    State(receiver): Shared<H>,
    ConnectInfo(Peer(from)): From,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<Value>, Response> {
    let client = text(&fields(request).await?, "client_id");
    if client.is_empty() || client.len() > CLIENT {
        return Err(simple("invalid_request"));
    }
    let version = headers.get("x-client-version");
    let version = version.and_then(|v| v.to_str().ok()).unwrap_or_default();
    let version = version.chars().take(CLIENT).collect();
    let Some((code, key)) = receiver.code(from.ip(), client.clone(), version) else {
        let detail = "Too many devices are waiting to be paired";
        let status = StatusCode::SERVICE_UNAVAILABLE;
        return Err(detailed(status, "Service Unavailable", detail));
    };
    let answer = json!({
        "device_code": key,
        "user_code": code,
        "verification_uri": format!("https://{NAME}/pair"),
        "verification_uri_complete": format!("https://{NAME}/pair/{code}"),
        "expires_in": CODE.as_secs(),
        "interval": 5,
        "name": client,
    });
    receiver.host.saw(from.ip(), Step::Code { code, client });
    Ok(Json(answer))
}

async fn token<H: Host>(
    State(receiver): Shared<H>,
    ConnectInfo(Peer(from)): From,
    request: Request,
) -> Result<Json<Value>, Response> {
    let fields = fields(request).await?;
    let renewal = text(&fields, "grant_type") == "refresh_token";
    let key = text(
        &fields,
        if renewal {
            "refresh_token"
        } else {
            "device_code"
        },
    );
    match receiver.host.paired(digest(&key)).await {
        Ok(Some(_)) => {}
        Ok(None) if renewal => return Err(not_authorized()),
        Ok(None) if receiver.shows(digest(&key)) => return Err(simple("authorization_pending")),
        Ok(None) => return Err(simple("expired_token")),
        Err(e) => return Err(failed(&e)),
    }
    if !renewal {
        let client = text(&fields, "client_id");
        receiver.host.saw(from.ip(), Step::Paired { client });
    }
    Ok(Json(json!({
        "access_token": key,
        "refresh_token": key,
        "token_type": "bearer",
        "expires_in": 28_800,
        "scope": "asset_create offline",
    })))
}

async fn revoke<H: Host>(State(receiver): Shared<H>, request: Request) -> Result<(), Response> {
    let key = text(&fields(request).await?, "token");
    receiver.withdraw(digest(&key));
    receiver
        .host
        .unpair(digest(&key))
        .await
        .map_err(|e| failed(&e))
}

/// The identifiers Frame.io would give a camera's connection, its project and its user: made from its key's digest,
/// so they are the same each time.
fn ids(key: &Digest) -> [String; 3] {
    [0, 5, 10].map(|at| {
        let h = hex(&key[at..at + 16]);
        let (a, b, c, d, e) = (&h[..8], &h[8..12], &h[13..16], &h[17..20], &h[20..]);
        format!("{a}-{b}-4{c}-8{d}-{e}")
    })
}

/// A time that means nothing, where the format wants one.
const SOME_TIME: &str = "2024-01-01T00:00:00.000000Z";

async fn device<H: Host>(
    State(receiver): Shared<H>,
    headers: HeaderMap,
) -> Result<Json<Value>, Response> {
    let (key, camera) = signed_in(&receiver, &headers).await?;
    let [id, project, person] = ids(&key);
    Ok(Json(json!({
        "_type": "project_device",
        "id": id,
        "name": camera.id,
        "asset_type": "video",
        "status": "online",
        "device_id": id,
        "creator_id": person,
        "project_id": project,
        "inserted_at": SOME_TIME,
        "updated_at": SOME_TIME,
        "deleted_at": null,
        "project": { "_type": "project", "id": project, "name": camera.project },
        "authorization": {
            "_type": "project_device_authorization",
            "id": id,
            "project_device_id": id,
            "creator_id": person,
            "creator": { "_type": "user", "id": person, "name": camera.person },
            "expires_at": null,
            "inserted_at": SOME_TIME,
            "scopes": { "id": id, "asset_create": true, "offline": true },
        },
        "channels": [],
        "channel_count": 0,
    })))
}

async fn person<H: Host>(
    State(receiver): Shared<H>,
    headers: HeaderMap,
) -> Result<Json<Value>, Response> {
    let (key, camera) = signed_in(&receiver, &headers).await?;
    let [account, _, person] = ids(&key);
    Ok(Json(json!({
        "_type": "user",
        "id": person,
        "account_id": account,
        "name": camera.person,
    })))
}

async fn heartbeat<H: Host>(
    State(receiver): Shared<H>,
    headers: HeaderMap,
) -> Result<StatusCode, Response> {
    signed_in(&receiver, &headers).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn create<H: Host>(
    State(receiver): Shared<H>,
    ConnectInfo(Peer(from)): From,
    request: Request,
) -> Result<Json<Value>, Response> {
    let (key, camera) = signed_in(&receiver, request.headers()).await?;
    let fields = fields(request).await?;
    let file = File {
        name: text(&fields, "name"),
        kind: text(&fields, "filetype"),
        size: number(&fields, "filesize").unwrap_or_default(),
    };
    // A file sent while it is still being recorded has no size yet, and comes another way, which is not made here.
    if file.name.is_empty() || file.size == 0 {
        let body = serde_json::to_string(&fields).unwrap_or_default();
        let what = "a file without a name or a size".into();
        receiver.host.saw(from.ip(), Step::Unknown { what, body });
        return Err(detailed(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Argument",
            "A file needs a name and a size",
        ));
    }
    let name = file.name.clone();
    let no = |why: String| {
        let name = name.clone();
        receiver.host.saw(from.ip(), Step::Failed { name, why });
    };
    match receiver.host.wants(&camera, &file).await {
        Wanted::Yes => {}
        // How Frame.io says that a file is not to be offered again.
        Wanted::Never(why) => {
            no(why);
            let detail = "The channel you're uploading from is currently paused.";
            return Err(detailed(StatusCode::CONFLICT, "Channel Paused", detail));
        }
        Wanted::Later(why) => {
            no(why.clone());
            return Err(failed(&why.into()));
        }
    }
    let size = file.size;
    let (id, parts) = receiver
        .begin(key, file.clone(), number(&fields, "parts"))
        .await
        .map_err(|e| failed(&e))?;
    receiver.host.saw(from.ip(), Step::Offered { name, size });
    let [_, project, person] = ids(&key);
    let urls: Vec<String> = (0..parts)
        .map(|part| format!("https://{NAME}/parts/{id}/{part}"))
        .collect();
    Ok(Json(json!({
        "_type": "file",
        "type": "file",
        "id": format!("{}-{}-{}-{}-{}", &id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..]),
        "name": file.name,
        "filetype": file.kind,
        "filesize": file.size,
        "is_realtime_upload": false,
        "project_id": project,
        "creator_id": person,
        "inserted_at": SOME_TIME,
        "updated_at": SOME_TIME,
        "uploaded_at": null,
        "upload_urls": urls,
    })))
}

/// A part of a file, at an address only the camera was given. It carries no token, as one sent to S3 would not.
async fn part<H: Host>(
    State(receiver): Shared<H>,
    ConnectInfo(Peer(from)): From,
    Path((id, part)): Path<(String, usize)>,
    body: Body,
) -> Response {
    let Some(asset) = receiver.asset(&id).await else {
        return (StatusCode::NOT_FOUND, "there is no such file").into_response();
    };
    let camera = match receiver.host.paired(asset.camera).await {
        Ok(Some(camera)) => camera,
        Ok(None) => {
            return (StatusCode::FORBIDDEN, "the camera is not paired").into_response();
        }
        Err(e) => return failed(&e),
    };
    let name = asset.file.name;
    let saw = |step| receiver.host.saw(from.ip(), step);
    match receiver.part(&id, part, camera, from.ip(), body).await {
        Ok(()) => {}
        Err(Refused::Unknown) => {
            return (StatusCode::NOT_FOUND, "there is no such part").into_response();
        }
        Err(Refused::Broken(why)) => {
            saw(Step::Failed { name, why });
            return (StatusCode::BAD_REQUEST, "the part is not whole").into_response();
        }
        Err(Refused::Failed(e)) => {
            let why = e.to_string();
            saw(Step::Failed { name, why });
            return failed(&e);
        }
    }
    StatusCode::OK.into_response()
}

/// The connection that keeps a camera shown as online. It says which channel it joins and that it is still there, and
/// each is answered as Phoenix would.
async fn socket<H: Host>(
    State(receiver): Shared<H>,
    ConnectInfo(Peer(from)): From,
    Query(query): Query<HashMap<String, String>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let token = query.get("Authorization").map(String::as_str);
    match bearer(&receiver, token).await {
        Ok(_) => upgrade.on_upgrade(async move |mut socket| {
            while let Some(message) = heard(&mut socket).await {
                let Ok(said) = serde_json::from_str::<Value>(&message) else {
                    continue;
                };
                if !matches!(said["event"].as_str(), Some("phx_join" | "heartbeat")) {
                    let step = Step::Unknown {
                        what: "a message on its socket".into(),
                        body: told(&message),
                    };
                    receiver.host.saw(from.ip(), step);
                }
                let reply = json!({
                    "topic": said["topic"],
                    "event": "phx_reply",
                    "payload": { "status": "ok", "response": {} },
                    "ref": said["ref"],
                });
                if socket.send(Message::text(reply.to_string())).await.is_err() {
                    return;
                }
            }
        }),
        Err(_) => StatusCode::FORBIDDEN.into_response(),
    }
}

/// The next thing said on a socket, until it closes or is silent for [`QUIET`].
async fn heard(socket: &mut WebSocket) -> Option<String> {
    loop {
        match tokio::time::timeout(QUIET, socket.recv()).await {
            Ok(Some(Ok(Message::Text(text)))) => return Some(text.to_string()),
            Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) | Err(_) => return None,
            Ok(Some(Ok(_))) => {}
        }
    }
}

/// The beginning of something unknown, for the host to be told, without the keys in it: a host may write it down.
fn told(body: &str) -> String {
    let mut told = String::new();
    let mut rest = body;
    while let Some(c) = rest.chars().next() {
        let digits = rest.bytes().take_while(u8::is_ascii_hexdigit).count();
        // A key is 64 of them.
        if digits >= 32 {
            told.push_str("[key]");
        } else if digits > 0 {
            told.push_str(&rest[..digits]);
        } else {
            told.push(c);
        }
        rest = &rest[if digits > 0 { digits } else { c.len_utf8() }..];
    }
    told.chars().take(TOLD).collect()
}

async fn unknown<H: Host>(
    State(receiver): Shared<H>,
    ConnectInfo(Peer(from)): From,
    request: Request,
) -> Response {
    let what = format!("{} {}", request.method(), request.uri().path());
    let body = to_bytes(request.into_body(), BODY)
        .await
        .unwrap_or_else(|_| Bytes::new());
    let body = told(&String::from_utf8_lossy(&body));
    receiver.host.saw(from.ip(), Step::Unknown { what, body });
    detailed(StatusCode::NOT_FOUND, "Not Found", "There is no such thing")
}
