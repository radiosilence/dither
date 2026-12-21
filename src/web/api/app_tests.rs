//! The app's JSON as an app uses it: signed in with a bearer token, never a
//! cookie.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use dither_effects::Effect;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::answers::{AlbumAnswer, Albums, ApiError, ImageAnswer, Me, SignedIn};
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

#[tokio::test]
async fn an_app_reads_its_albums_and_their_images() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(3000, 2000), &jpeg(40, 30)]).await;
    let ids: Vec<String> = done
        .iter()
        .map(|r| r.json()["image"]["id"].as_str().unwrap().to_string())
        .collect();
    let token = signed_in(&app, "dev").await;

    let albums = app
        .send(request("GET", "/api/albums", Some(&token), None))
        .await;
    assert_eq!(albums.status, StatusCode::OK, "{}", albums.text());
    let albums: Albums = albums.answer();
    let listed = &albums.albums[0];
    assert_eq!(listed.id, album);
    assert_eq!(listed.title, "trip");
    assert_eq!(listed.count, 2);
    assert_eq!(
        listed.thumb.as_deref(),
        Some(format!("/t/{}.webp", ids[0]).as_str())
    );
    assert_eq!(listed.href, format!("/api/albums/{album}"));
    assert_eq!(listed.uploads, format!("/api/albums/{album}/uploads"));
    assert_eq!(listed.reorder, format!("/api/albums/{album}/order"));
    assert_eq!(listed.share, format!("http://app.test/a/{album}"));
    assert_eq!(albums.usage.images, 2);

    let one = app
        .send(request(
            "GET",
            &format!("/api/albums/{album}"),
            Some(&token),
            None,
        ))
        .await;
    assert_eq!(one.status, StatusCode::OK, "{}", one.text());
    let one: AlbumAnswer = one.answer();
    let first = &one.images[0];
    assert_eq!(first.id, ids[0]);
    assert_eq!(first.kind, "picture");
    assert_eq!(first.effect, Effect::Original);
    assert_eq!(first.dot_size, 4);
    let url = first.set_effect.as_ref().unwrap();
    for preset in [Effect::Ham, Effect::Original] {
        let saved = app
            .send(request(
                "POST",
                url,
                Some(&token),
                Some(json!({"effect":preset})),
            ))
            .await;
        assert_eq!(saved.status, StatusCode::NO_CONTENT);
        let read = app
            .send(request("GET", &first.href, Some(&token), None))
            .await;
        assert_eq!(read.answer::<ImageAnswer>().image.effect, preset);
    }
    assert_eq!(first.status, "ready");
    assert_eq!(first.width, 3000);
    assert_eq!(first.display, format!("/d/{}.webp", ids[0]));
    assert_eq!(first.file, format!("/{}.jpg", ids[0]));
    assert_eq!(first.share.page, format!("http://app.test/{}", ids[0]));
    assert_eq!(
        first.share.bbcode.trim(),
        format!("[img]http://app.test/{}.jpg[/img]", ids[0])
    );
    // A picture with no display copy is shown by its file.
    assert_eq!(one.images[1].display, format!("/{}.jpg", ids[1]));
    assert_eq!(one.views.all.views, 0);

    let image = app
        .send(request(
            "GET",
            &format!("/api/images/{}", ids[1]),
            Some(&token),
            None,
        ))
        .await;
    assert_eq!(image.answer::<ImageAnswer>().image.album, album);
}

#[tokio::test]
async fn a_token_reaches_its_private_albums_files() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = done[0].json()["image"]["id"].as_str().unwrap().to_string();
    let token = signed_in(&app, "dev").await;
    let private = app
        .send(request(
            "PATCH",
            &format!("/api/albums/{album}"),
            Some(&token),
            Some(json!({ "private": true })),
        ))
        .await;
    assert_eq!(private.status, StatusCode::NO_CONTENT);
    let thumb = app
        .send(request("GET", &format!("/t/{id}.webp"), Some(&token), None))
        .await;
    assert_eq!(thumb.status, StatusCode::OK);
    let bob = signed_in(&app, "bob").await;
    let theirs = app
        .send(request("GET", &format!("/t/{id}.webp"), Some(&bob), None))
        .await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn nobody_reaches_someone_elses_album_through_the_api() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = done[0].json()["image"]["id"].as_str().unwrap().to_string();
    let bob = signed_in(&app, "bob").await;
    let tries = [
        ("GET", format!("/api/albums/{album}"), None),
        (
            "PATCH",
            format!("/api/albums/{album}"),
            Some(json!({ "title": "mine" })),
        ),
        (
            "PUT",
            format!("/api/albums/{album}/order"),
            Some(json!({ "ids": [id] })),
        ),
        (
            "PUT",
            format!("/api/albums/{album}/cover"),
            Some(json!({ "image": id })),
        ),
        ("DELETE", format!("/api/albums/{album}"), None),
        ("GET", format!("/api/images/{id}"), None),
        (
            "PATCH",
            format!("/api/images/{id}"),
            Some(json!({ "caption": "mine" })),
        ),
        (
            "POST",
            "/api/images/move".into(),
            Some(json!({ "ids": [id], "to": album })),
        ),
    ];
    for (method, uri, body) in tries {
        let reply = app.send(request(method, &uri, Some(&bob), body)).await;
        assert_eq!(
            reply.status,
            StatusCode::NOT_FOUND,
            "{method} {uri}: {}",
            reply.text()
        );
    }
    let stolen = app
        .send(request(
            "POST",
            "/api/images/move",
            Some(&bob),
            Some(json!({ "ids": [id] })),
        ))
        .await;
    assert_eq!(stolen.json()["moved"], 0);
    let deleted = app
        .send(request(
            "POST",
            "/api/images/delete",
            Some(&bob),
            Some(json!({ "ids": [id] })),
        ))
        .await;
    assert_eq!(deleted.json()["deleted"], json!([]));
    let bobs = app
        .send(request("GET", "/api/albums", Some(&bob), None))
        .await;
    assert_eq!(
        bobs.json()["albums"].as_array().unwrap().len(),
        1,
        "the new, empty album"
    );
    // Everything of the owner's is where it was.
    assert_eq!(app.state.db.images(&album).await.unwrap().len(), 1);
    assert_eq!(
        app.state.db.album(&album).await.unwrap().unwrap().title,
        "trip"
    );
}

#[tokio::test]
async fn an_app_edits_reorders_moves_and_deletes() {
    let app = app().await;
    let (album, done) = app
        .upload(&[&jpeg(40, 30), &jpeg(30, 40), &jpeg(20, 20)])
        .await;
    let ids: Vec<String> = done
        .iter()
        .map(|r| r.json()["image"]["id"].as_str().unwrap().to_string())
        .collect();
    let token = signed_in(&app, "dev").await;
    let send = |method: &'static str, uri: String, body: Option<Value>| {
        let (app, token) = (&app, token.clone());
        async move { app.send(request(method, &uri, Some(&token), body)).await }
    };

    let edited = send(
        "PATCH",
        format!("/api/albums/{album}"),
        Some(json!({ "title": "  renamed ", "description": "*hello*" })),
    )
    .await;
    assert_eq!(edited.status, StatusCode::NO_CONTENT);
    let a = app.state.db.album(&album).await.unwrap().unwrap();
    assert_eq!(
        (a.title.as_str(), a.description.as_str()),
        ("renamed", "*hello*")
    );

    let ordered = send(
        "PUT",
        format!("/api/albums/{album}/order"),
        Some(json!({ "ids": [ids[2], ids[0]] })),
    )
    .await;
    assert_eq!(ordered.status, StatusCode::NO_CONTENT);
    let now: Vec<String> = app
        .state
        .db
        .images(&album)
        .await
        .unwrap()
        .into_iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(now, [ids[2].clone(), ids[0].clone(), ids[1].clone()]);

    let cover = send(
        "PUT",
        format!("/api/albums/{album}/cover"),
        Some(json!({ "image": ids[1] })),
    )
    .await;
    assert_eq!(cover.status, StatusCode::NO_CONTENT);
    assert_eq!(
        app.state.db.album(&album).await.unwrap().unwrap().cover,
        Some(ids[1].clone())
    );

    let captioned = send(
        "PATCH",
        format!("/api/images/{}", ids[0]),
        Some(json!({ "caption": "a cat" })),
    )
    .await;
    assert_eq!(captioned.status, StatusCode::NO_CONTENT);
    let read = send("GET", format!("/api/images/{}", ids[0]), None)
        .await
        .json();
    assert_eq!(read["image"]["caption"], "a cat");
    assert!(
        read["image"]["share"]["markdown"]
            .as_str()
            .unwrap()
            .starts_with("![a cat](")
    );

    let moved = send(
        "POST",
        "/api/images/move".into(),
        Some(json!({ "ids": [ids[1]], "title": "elsewhere" })),
    )
    .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.text());
    let moved = moved.json();
    assert_eq!(moved["moved"], 1);
    let to = moved["album"].as_str().unwrap();
    assert_eq!(
        app.state.db.album(to).await.unwrap().unwrap().title,
        "elsewhere"
    );
    // The cover left with it.
    assert_eq!(
        app.state.db.album(&album).await.unwrap().unwrap().cover,
        None
    );

    let deleted = send(
        "POST",
        "/api/images/delete".into(),
        Some(json!({ "ids": [ids[0]] })),
    )
    .await;
    assert_eq!(deleted.json()["deleted"], json!([ids[0]]));
    assert_eq!(app.state.db.images(&album).await.unwrap().len(), 1);

    let gone = send("DELETE", format!("/api/albums/{album}"), None).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);
    assert!(app.state.db.album(&album).await.unwrap().is_none());
    assert_eq!(
        app.get(&format!("/{}.jpg", ids[2])).await.status,
        StatusCode::NOT_FOUND
    );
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
    assert_eq!(fresh[0]["mine"], true);
    let seen = fresh[0]["seen"].as_str().unwrap().to_string();
    assert_eq!(seen, app.state.db.seen("dev"));
    let held = opening(&app, &token, Some(&seen)).await;
    assert_eq!(held[0]["mine"], false, "{held:?}");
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
    let id = done[0].json()["image"]["id"].as_str().unwrap().to_string();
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
    let video = &one["images"][0];
    assert_eq!(video["kind"], "video");
    assert_eq!(video["file"], format!("/{id}.mp4"));
    // What a window can draw, since it cannot draw the file.
    assert_eq!(video["poster"], format!("/p/{id}.jpg"));
    assert_eq!(
        app.get(&format!("/p/{id}.jpg")).await.status,
        StatusCode::OK
    );
    assert!(one["images"][1]["poster"].is_null(), "a picture has none");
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
    let video = &one["images"][0];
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
