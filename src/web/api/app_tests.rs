//! The app's JSON as an app uses it: signed in with a bearer token, never a
//! cookie.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use dither_effects::Effect;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::answers::{
    AlbumAnswer, Albums, ApiError, LibraryAnswer, Me, PhotoAnswer, Photos, ShareOut, SignedIn,
};
use crate::web::fixture::*;

/// A request as the app sends one: its token, the marker header every write
/// needs, and JSON.
fn request(method: &str, uri: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "app.test")
        .header("x-dither", "1");
    if let Some(token) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    match body {
        Some(body) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => req.body(Body::empty()).unwrap(),
    }
}

async fn signed_in(app: &App, username: &str) -> String {
    let reply = app
        .send(request(
            "POST",
            "/api/session",
            None,
            Some(json!({ "username": username, "password": "a test password" })),
        ))
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.answer::<SignedIn>().token
}

#[tokio::test]
async fn an_app_signs_in_with_a_password_and_out_with_its_token() {
    let app = app().await;
    let wrong = app
        .send(request(
            "POST",
            "/api/session",
            None,
            Some(json!({ "username": "ann", "password": "nope" })),
        ))
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert!(!wrong.answer::<ApiError>().error.is_empty());

    let token = signed_in(&app, "ann").await;
    let me = app
        .send(request("GET", "/api/me", Some(&token), None))
        .await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.text());
    let me: Me = me.answer();
    assert_eq!(me.account.username, "ann");
    assert_eq!(me.account.role, "user");
    assert_eq!(me.limits.chunk, crate::upload::CHUNK);
    assert_eq!(me.public_url, "http://app.test");
    assert_eq!(me.links.changes, "/api/changes");

    let out = app
        .send(request("DELETE", "/api/session", Some(&token), None))
        .await;
    assert_eq!(out.status, StatusCode::NO_CONTENT);
    let after = app
        .send(request("GET", "/api/me", Some(&token), None))
        .await;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_token_is_never_redirected_to_sign_in() {
    let app = app().await;
    let lapsed = app
        .send(request("GET", "/api/albums", Some("not-a-session"), None))
        .await;
    assert_eq!(lapsed.status, StatusCode::UNAUTHORIZED);
}

/// The app signed in as someone, sending what an app does.
struct Client<'a> {
    app: &'a App,
    token: String,
}

impl Client<'_> {
    async fn new<'a>(app: &'a App, username: &str) -> Client<'a> {
        let token = signed_in(app, username).await;
        Client { app, token }
    }

    async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> Reply {
        let request = request(method, uri, Some(&self.token), body);
        self.app.send(request).await
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, uri: &str) -> T {
        let reply = self.send("GET", uri, None).await;
        assert_eq!(reply.status, StatusCode::OK, "{uri}: {}", reply.text());
        reply.answer()
    }

    async fn post<T: serde::de::DeserializeOwned>(&self, uri: &str, body: Value) -> T {
        let reply = self.send("POST", uri, Some(body)).await;
        assert_eq!(reply.status, StatusCode::OK, "{uri}: {}", reply.text());
        reply.answer()
    }
}

#[tokio::test]
async fn an_app_reads_its_albums_and_their_photos() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(3000, 2000), &jpeg(40, 30)]).await;
    let ids: Vec<String> = done.iter().map(photo_id).collect();
    let link = app.share(&album).await;
    let client = Client::new(&app, "dev").await;

    let albums: Albums = client.get("/api/albums").await;
    let listed = &albums.albums[0];
    assert_eq!(
        (listed.id.as_str(), listed.title.as_str()),
        (&*album, "trip")
    );
    assert_eq!((listed.count, albums.usage.photos), (2, 2));
    assert_eq!(listed.href, format!("/api/albums/{album}"));
    let share = format!("http://app.test/a/{link}");
    assert_eq!(listed.share.as_ref(), Some(&share));

    let one: AlbumAnswer = client.get(&listed.href).await;
    assert_eq!((one.views.all.views, one.shares.len()), (0, 1));
    assert_eq!(one.shares[0].url, share);
    let first = &one.photos[0];
    assert_eq!((&first.id, first.kind.as_str()), (&ids[0], "picture"));
    assert_eq!((first.effect, first.dot_size), (Effect::Original, 4));
    let url = first.set_effect.as_ref().unwrap();
    for preset in [Effect::Ham, Effect::Original] {
        let effect = Some(json!({ "effect": preset }));
        let saved = client.send("POST", url, effect).await;
        assert_eq!(saved.status, StatusCode::NO_CONTENT);
        let read: PhotoAnswer = client.get(&first.href).await;
        assert_eq!(read.photo.effect, preset);
    }
    assert_eq!((first.status.as_str(), first.width), ("ready", 3000));
    // Every address it is told of is there for the asking.
    let small = &one.photos[1];
    for (uri, kind) in [
        (&first.thumb, "image/webp"),
        (&first.display, "image/webp"),
        (&first.clean, "image/jpeg"),
        // A picture with no display copy is shown by itself.
        (&small.display, "image/jpeg"),
        (&listed.thumb, "image/webp"),
    ] {
        let reply = client.send("GET", uri.as_ref().unwrap(), None).await;
        assert_eq!(reply.header("content-type"), kind, "{uri:?}");
    }
    let links = first.links.as_ref().unwrap();
    assert_eq!(links.page, format!("{share}/{}", ids[0]));
    let snippet = format!("[img]{share}/{}.jpg[/img]", ids[0]);
    assert_eq!(links.bbcode.trim(), snippet);

    let photo: PhotoAnswer = client.get(&small.href).await;
    assert_eq!(photo.albums, std::slice::from_ref(&album));
    assert_eq!(photo.files.len(), 1);
    let file = client.send("GET", &photo.files[0].href, None).await;
    assert_eq!(file.body[..], jpeg(40, 30)[..]);
}

/// An app that keeps a copy of the library reads it whole once, and after
/// that only what has changed.
#[tokio::test]
async fn an_app_follows_its_library() {
    let app = app().await;
    let (album, done) = app.upload(&[&located_jpeg(), &jpeg(40, 30)]).await;
    let ids: Vec<String> = done.iter().map(photo_id).collect();
    let client = Client::new(&app, "dev").await;
    let whole: LibraryAnswer = client.get("/api/library").await;
    assert!(!whole.more && whole.gone.is_empty());
    assert_eq!((whole.photos.len(), whole.shares.len()), (2, 1));
    assert_eq!(whole.albums[0].photos, ids);
    let first = whole.photos.iter().find(|p| p.photo.id == ids[0]).unwrap();
    assert_eq!(first.photo.details.iso, Some(400));
    assert_eq!(first.files.len(), 1);

    let since = async |change: i64| -> LibraryAnswer {
        client.get(&format!("/api/library?since={change}")).await
    };
    let same = since(whole.change).await;
    assert_eq!(same.change, whole.change);
    assert!(same.photos.is_empty() && same.albums.is_empty() && same.shares.is_empty());

    let caption = Some(json!({ "caption": "a cat" }));
    client.send("PATCH", &first.photo.href, caption).await;
    let next = since(whole.change).await;
    assert!(next.change > whole.change && next.albums.is_empty());
    let changed: Vec<_> = next.photos.iter().map(|p| &p.photo.id).collect();
    assert_eq!(changed, [&ids[0]]);
    assert_eq!(next.photos[0].photo.caption, "a cat");

    client
        .send("DELETE", &format!("/api/albums/{album}"), None)
        .await;
    let last = since(next.change).await;
    let mut gone: Vec<_> = last.gone.iter().map(|g| g.kind.as_str()).collect();
    gone.sort_unstable();
    assert_eq!(gone, ["album", "share"]);
}

/// Its photos are read a page at a time, the newest first.
#[tokio::test]
async fn an_app_reads_its_photos_by_pages() {
    let app = app().await;
    let ids = crate::db::tests::photos(&app.state.db, &app.dev, None, 201).await;
    let client = Client::new(&app, "dev").await;
    let first: Photos = client.get("/api/photos").await;
    assert_eq!(first.photos.len(), 200);
    let second: Photos = client.get(&first.next.unwrap()).await;
    assert_eq!((second.photos.len(), second.next), (1, None));
    let mut all: Vec<_> = first
        .photos
        .into_iter()
        .chain(second.photos)
        .map(|p| p.id)
        .collect();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), ids.len());
    let bad = client.send("GET", "/api/photos?after=soon", None).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
}

/// Sending a file again is saved by asking first whether the library has it.
#[tokio::test]
async fn an_app_asks_which_files_are_there_already() {
    use sha2::{Digest as _, Sha256};
    let app = app().await;
    let file = jpeg(40, 30);
    let id = photo_id(&app.send_files(None, &[&file], true).await[0]);
    let client = Client::new(&app, "dev").await;
    let (there, not) = (
        crate::hex::encode(&Sha256::digest(&file)),
        crate::hex::encode(&Sha256::digest(b"another")),
    );
    let asked = json!({ "sha256": [there, not] });
    let known: Value = client.post("/api/photos/known", asked).await;
    assert_eq!(known, json!({ "known": { there: id } }));
    let odd = Some(json!({ "sha256": ["nonsense"] }));
    let odd = client.send("POST", "/api/photos/known", odd).await;
    assert_eq!(odd.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn an_app_edits_reorders_shares_and_deletes() {
    let app = app().await;
    let files = [&jpeg(40, 30)[..], &jpeg(30, 40), &jpeg(20, 20)];
    let (album, done) = app.upload(&files).await;
    let ids: Vec<String> = done.iter().map(photo_id).collect();
    let client = Client::new(&app, "dev").await;
    let uri = format!("/api/albums/{album}");
    let read = async || -> AlbumAnswer { client.get(&uri).await };
    for (method, uri, body) in [
        (
            "PATCH",
            uri.clone(),
            json!({ "title": "  renamed ", "description": "*hello*" }),
        ),
        (
            "PUT",
            format!("{uri}/order"),
            json!({ "ids": [ids[2], ids[0]] }),
        ),
        ("PUT", format!("{uri}/cover"), json!({ "photo": ids[1] })),
        (
            "PATCH",
            format!("/api/photos/{}", ids[0]),
            json!({ "caption": "a cat" }),
        ),
    ] {
        let reply = client.send(method, &uri, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{uri}");
    }
    let now = read().await;
    let said = (now.album.title.as_str(), now.album.description.as_str());
    assert_eq!(said, ("renamed", "*hello*"));
    assert_eq!(now.album.cover.as_ref(), Some(&ids[1]));
    let order: Vec<_> = now.photos.iter().map(|p| &p.id).collect();
    assert_eq!(order, [&ids[2], &ids[0], &ids[1]]);
    let markdown = &now.photos[1].links.as_ref().unwrap().markdown;
    assert!(markdown.starts_with("![a cat]("), "{markdown}");

    // To another album: as well as this one, then instead of it.
    let other = client.post::<Value>("/api/albums", json!({})).await;
    let to = format!("{}/photos", other["api"].as_str().unwrap());
    let added = json!({ "ids": [ids[1]] });
    assert_eq!(client.post::<Value>(&to, added).await["count"], 1);
    assert_eq!(read().await.photos.len(), 3);
    let moved = json!({ "ids": [ids[2]], "from": album });
    assert_eq!(client.post::<Value>(&to, moved).await["count"], 1);
    let removed = json!({ "ids": [ids[1]] });
    let out = format!("{uri}/photos/remove");
    assert_eq!(client.post::<Value>(&out, removed).await["count"], 1);
    let now = read().await;
    assert_eq!(now.photos.len(), 1);
    // The cover left with it.
    assert_eq!(now.album.cover, None);

    // A link of its own, that gives more, then nothing.
    let shares = format!("/api/photos/{}/shares", ids[0]);
    let share: ShareOut = client.post(&shares, json!({})).await;
    assert!(!share.metadata && !share.originals);
    let page = share.url.strip_prefix("http://app.test").unwrap();
    assert_eq!(app.get_anonymous(page).await.status, StatusCode::OK);
    let gives = Some(json!({ "originals": true }));
    let given = client.send("PATCH", &share.href, gives).await;
    let given: ShareOut = given.answer();
    assert!(given.metadata && given.originals);
    let ended = client.send("DELETE", &share.href, None).await;
    assert_eq!(ended.status, StatusCode::NO_CONTENT);
    let page = app.get_anonymous(page).await;
    assert_eq!(page.status, StatusCode::NOT_FOUND);

    let gone = client.send("DELETE", &uri, None).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);
    let all: Photos = client.get("/api/photos").await;
    assert_eq!(all.photos.len(), 3, "deleting an album deletes no photo");
    let one = json!({ "ids": [ids[0]] });
    for (what, left) in [("trash", 2), ("restore", 3), ("trash", 2), ("purge", 2)] {
        let done: Value = client
            .post(&format!("/api/photos/{what}"), one.clone())
            .await;
        assert_eq!(done, one, "{what}");
        let all: Photos = client.get("/api/photos").await;
        assert_eq!(all.photos.len(), left, "{what}");
    }
}

#[tokio::test]
async fn a_new_album_names_its_api_address_beside_its_page() {
    let app = app().await;
    let token = signed_in(&app, "dev").await;
    let made = app
        .send(request(
            "POST",
            "/api/albums",
            Some(&token),
            Some(json!({"title": "new"})),
        ))
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text());
    let made = made.json();
    let id = made["id"].as_str().unwrap();
    assert_eq!(made["href"], format!("/albums/{id}"));
    assert_eq!(made["api"], format!("/api/albums/{id}"));
    let read = app
        .send(request(
            "GET",
            made["api"].as_str().unwrap(),
            Some(&token),
            None,
        ))
        .await;
    assert_eq!(read.status, StatusCode::OK, "{}", read.text());
    assert_eq!(read.json()["album"]["title"], "new");
}

#[tokio::test]
async fn an_apps_write_still_needs_the_marker_header() {
    let app = app().await;
    let token = signed_in(&app, "dev").await;
    let mut unmarked = request("POST", "/api/albums", Some(&token), Some(json!({})));
    unmarked.headers_mut().remove("x-dither");
    assert_eq!(app.send(unmarked).await.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_readonly_app_reads_and_signs_out_but_writes_nothing() {
    let app = app().await;
    let token = signed_in(&app, "ann").await;
    let id = app.state.db.account_named("ann").await.unwrap().unwrap().id;
    app.state
        .db
        .set_role(id, koan_auth::Role::Readonly)
        .await
        .unwrap();
    let albums = app
        .send(request("GET", "/api/albums", Some(&token), None))
        .await;
    assert_eq!(albums.status, StatusCode::OK);
    let write = app
        .send(request(
            "POST",
            "/api/albums",
            Some(&token),
            Some(json!({})),
        ))
        .await;
    assert_eq!(write.status, StatusCode::FORBIDDEN);
    let out = app
        .send(request("DELETE", "/api/session", Some(&token), None))
        .await;
    assert_eq!(out.status, StatusCode::NO_CONTENT);
}

/// What the change feed sends first, read for a moment, since it runs for a
/// minute.
async fn opening(app: &App, token: &str, seen: Option<&str>) -> Vec<Value> {
    let uri = match seen {
        Some(seen) => format!("/api/changes?seen={seen}"),
        None => "/api/changes".into(),
    };
    let res = app
        .router
        .clone()
        .oneshot(request("GET", &uri, Some(token), None))
        .await
        .unwrap();
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    assert_eq!(res.headers()["cache-control"], "no-store");
    let mut body = res.into_body();
    let mut text = Vec::new();
    let ends = tokio::time::Instant::now() + std::time::Duration::from_millis(400);
    while let Ok(Some(Ok(frame))) = tokio::time::timeout_at(ends, body.frame()).await {
        if let Ok(data) = frame.into_data() {
            text.extend_from_slice(&data);
        }
    }
    String::from_utf8_lossy(&text)
        .split("\n\n")
        .filter(|e| e.contains("event: change"))
        .filter_map(|e| e.lines().find_map(|l| l.strip_prefix("data: ")))
        .map(|d| serde_json::from_str(d).unwrap())
        .collect()
}

#[tokio::test]
async fn the_change_feed_says_at_once_whether_anything_moved() {
    let app = app().await;
    app.upload(&[&jpeg(40, 30)]).await;
    let token = signed_in(&app, "dev").await;
    let fresh = opening(&app, &token, None).await;
    assert_eq!(fresh.len(), 1, "{fresh:?}");
    assert_eq!(fresh[0]["changed"], true);
    let latest = app.state.db.change(app.dev.id, &app.dev.library).await;
    let latest = latest.unwrap().unwrap();
    assert_eq!(fresh[0]["change"], latest);
    let held = opening(&app, &token, Some(&latest.to_string())).await;
    assert_eq!(held[0]["changed"], false, "{held:?}");
}

#[tokio::test]
async fn a_video_is_shown_by_its_poster_and_played_by_its_file() {
    if crate::video::tests::tools().await.is_none() {
        return;
    }
    let app = app().await;
    let dir = tempfile::tempdir().unwrap();
    let phone = std::fs::read(crate::video::tests::phone_clip(dir.path())).unwrap();
    let (album, done) = app.upload(&[&phone, &jpeg(40, 30)]).await;
    let id = photo_id(&done[0]);
    assert!(made(&app, &id).await.ready());
    let token = signed_in(&app, "dev").await;

    let one = app
        .send(request(
            "GET",
            &format!("/api/albums/{album}"),
            Some(&token),
            None,
        ))
        .await
        .json();
    let video = &one["photos"][0];
    assert_eq!(video["kind"], "video");
    let file = app.get(video["clean"].as_str().unwrap()).await;
    assert_eq!(file.header("content-type"), "video/mp4");
    // What a window can draw, since it cannot draw the file.
    let poster = app.get(video["poster"].as_str().unwrap()).await;
    assert_eq!(poster.header("content-type"), "image/jpeg");
    assert!(one["photos"][1]["poster"].is_null(), "a picture has none");
}

#[tokio::test]
async fn a_video_converted_though_kept_as_recorded_says_so() {
    let Some(_) = crate::video::tests::tools().await else {
        return;
    };
    let app = app().await;
    let dir = tempfile::tempdir().unwrap();
    let clean = crate::video::tests::clip(
        dir.path(),
        "clean.mp4",
        2,
        "320x240",
        &["-c:v", "libx264", "-c:a", "aac"],
    );
    let spoiled = std::fs::read(crate::video::tests::spoiled(
        &clean,
        &dir.path().join("bad.mp4"),
    ))
    .unwrap();
    let (album, _) = app.upload_video(&spoiled, true).await;
    let token = signed_in(&app, "dev").await;
    let one = app
        .send(request(
            "GET",
            &format!("/api/albums/{album}"),
            Some(&token),
            None,
        ))
        .await
        .json();
    let video = &one["photos"][0];
    assert_eq!(video["status"], "ready");
    assert_eq!(video["as_recorded"], true);
    assert_eq!(video["converted_from_recorded"], true);
}

#[tokio::test]
async fn an_app_renews_its_session_only_in_its_last_week() {
    let app = app().await;
    let token = signed_in(&app, "ann").await;
    let renew = |token: &str| request("POST", "/api/session/renew", Some(token), None);

    // Weeks to run: the same session back, so asking often makes nothing.
    let same = app.send(renew(&token)).await;
    assert_eq!(same.status, StatusCode::OK, "{}", same.text());
    assert_eq!(same.answer::<SignedIn>().token, token);

    // In its last week: a new one of thirty days, and the old one left to
    // run out rather than ended, so a lost answer signs nobody out.
    let ann = app.state.db.account_named("ann").await.unwrap().unwrap().id;
    let ending = app
        .state
        .db
        .open_session(ann, std::time::Duration::from_secs(3 * 24 * 3600))
        .await
        .unwrap();
    let renewed = app.send(renew(&ending)).await;
    assert_eq!(renewed.status, StatusCode::OK, "{}", renewed.text());
    let renewed: SignedIn = renewed.answer();
    assert_ne!(renewed.token, ending);
    assert_eq!(renewed.account.username, "ann");
    let month = crate::db::now() / 1000 + 29 * 24 * 3600;
    assert!(
        renewed.expires > month,
        "{} is not a month away",
        renewed.expires
    );
    for token in [&renewed.token, &ending] {
        let me = app.send(request("GET", "/api/me", Some(token), None)).await;
        assert_eq!(me.status, StatusCode::OK);
    }

    // A browser's cookie is not traded for a token.
    let cookie = app
        .send(
            Request::builder()
                .method("POST")
                .uri("/api/session/renew")
                .header(header::HOST, "app.test")
                .header("x-dither", "1")
                .header(
                    header::COOKIE,
                    format!("{}={}", crate::auth::cookie::SESSION_COOKIE, app.cookie),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(cookie.status, StatusCode::BAD_REQUEST);

    // Nor is one sent beside a token: the session would be the cookie's.
    let both = app
        .send(
            Request::builder()
                .method("POST")
                .uri("/api/session/renew")
                .header(header::HOST, "app.test")
                .header("x-dither", "1")
                .header(header::AUTHORIZATION, format!("Bearer {ending}"))
                .header(
                    header::COOKIE,
                    format!("{}={}", crate::auth::cookie::SESSION_COOKIE, app.cookie),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(both.status, StatusCode::BAD_REQUEST);
}
