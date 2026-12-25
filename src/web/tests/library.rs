//! The library: every photo by date, those shared by themselves, and the
//! trash.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::State;

use super::*;

#[tokio::test]
async fn a_photo_needs_no_album_and_no_one_else_sees_it() {
    let app = app().await;
    let done = app.send_files(None, &[&located_jpeg()], true).await;
    let id = photo_id(&done[0]);
    assert!(done[0].json()["photo"]["page"].is_null(), "not shared");
    let library = app.get("/library").await.text();
    // Under the day it was taken.
    let (_, day) = library.split_once("id=\"day-2026-05-01\"").unwrap();
    assert!(day.contains(&format!("data-id=\"{id}\"")), "{library}");
    let viewer = app.get(&format!("/photos/{id}/view")).await.text();
    assert!(viewer.contains("Not shared: only you can see it."));
    for fact in ["2026-05-01 12:34", "X-T5", "51.50722", "ISO 400"] {
        assert!(viewer.contains(fact), "{fact} in {viewer}");
    }
    let bob = app.session("bob").await;
    let theirs = app.get_as("/library", &bob).await.text();
    assert!(!theirs.contains(&id), "{theirs}");
    for uri in [
        format!("/photos/{id}/view"),
        format!("/photos/{id}/clean.jpg"),
        format!("/photos/{id}/thumb.webp"),
        format!("/photos/{id}/wash.png"),
    ] {
        let theirs = app.get_as(&uri, &bob).await;
        assert_eq!(theirs.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(app.get(&uri).await.status, StatusCode::OK, "{uri}");
    }
}

/// Whoever draws the maps learns roughly where the photos were taken, so nothing is asked of them until someone in the
/// library says to.
#[tokio::test]
async fn a_photo_is_on_a_map_once_its_library_asks_for_those() {
    let piece = |State(asked): State<Arc<AtomicUsize>>| async move {
        asked.fetch_add(1, Ordering::Relaxed);
        b"\x89PNG\r\n\x1a\nmap".to_vec()
    };
    let asked = Arc::new(AtomicUsize::new(0));
    let server = axum::Router::new()
        .fallback(axum::routing::get(piece))
        .with_state(asked.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, server).await });
    let app = app_with(|c| c.maps_url = format!("http://{address}")).await;
    let done = app
        .send_files(None, &[&located_jpeg(), &jpeg(40, 30)], true)
        .await;
    let (id, nowhere) = (photo_id(&done[0]), photo_id(&done[1]));
    let place = app.photo(&id).await.unwrap().said.place.unwrap();
    let piece = paths::map_piece(&crate::maps::pieces(place)[0]);

    let viewer = app.get(&format!("/photos/{id}/view")).await.text();
    assert!(viewer.contains("show maps") && !viewer.contains("<svg class=\"map\""));
    assert!(viewer.contains("https://www.openstreetmap.org/?mlat=51.507222"));
    let elsewhere = app.get(&format!("/photos/{nowhere}/view")).await.text();
    assert!(!elsewhere.contains("show maps"), "{elsewhere}");
    assert_eq!(app.get(&piece).await.status, StatusCode::NOT_FOUND);
    let read = app.get(&format!("/api/photos/{id}")).await.json();
    assert!(read["map"].is_null());

    let shown = app.post(&format!("/photos/{id}/map"), json!({})).await;
    assert_eq!(shown.status, StatusCode::OK);
    let shown = shown.text();
    assert!(
        shown.contains(&piece) && shown.contains("OpenStreetMap contributors"),
        "{shown}"
    );
    assert_eq!(asked.load(Ordering::Relaxed), 0, "until a browser asks");
    let drawn = app.get(&piece).await;
    assert_eq!(drawn.status, StatusCode::OK);
    assert_eq!(drawn.header("content-type"), "image/png");
    assert!(drawn.header("cache-control").starts_with("private,"));
    let read = app.get(&format!("/api/photos/{id}")).await.json();
    assert_eq!(read["map"]["pieces"][0]["href"], piece);
    // Another library has its own say, and nobody else any.
    let bob = app.session("bob").await;
    let theirs = app.get_as(&piece, &bob).await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND);
    assert_ne!(app.get_anonymous(&piece).await.status, StatusCode::OK);

    let off = json!({ "on": false });
    let off = app.write("PUT", paths::API_MAPS, off, None).await;
    assert_eq!(off.status, StatusCode::NO_CONTENT);
    assert_eq!(app.get(&piece).await.status, StatusCode::NOT_FOUND);
    assert_eq!(asked.load(Ordering::Relaxed), 1);
}

/// Every address that names something of a library's answers someone who is
/// not in it as if there were no such thing.
#[tokio::test]
async fn ids_from_another_library_find_nothing() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = photo_id(&done[0]);
    let share = app.link(&id).await;
    let file = app
        .state
        .db
        .files(app.dev.id, &id)
        .await
        .unwrap()
        .remove(0)
        .id;
    let begun = json!({ "files": [{ "name": "a.jpg", "size": 9 }] });
    let begun = app.post("/api/uploads", begun).await.json();
    let upload = begun["uploads"][0]["id"].as_str().unwrap();
    let (dev, db) = (&app.dev, &app.state.db);
    assert!(
        db.pair_camera(dev.id, &dev.library, [1; 32], "X-H2")
            .await
            .unwrap()
    );
    let camera = db.camera_by_key([1; 32]).await.unwrap().unwrap().0.id;
    let before = db.change(dev.id, &dev.library).await;
    let bob = app.session("bob").await;
    let ids = json!({ "ids": [id] });
    for (method, uri, body) in [
        ("GET", format!("/api/photos/{id}"), json!({})),
        (
            "PATCH",
            format!("/api/photos/{id}"),
            json!({ "caption": "x" }),
        ),
        ("POST", format!("/api/photos/{id}/shares"), json!({})),
        ("GET", format!("/api/albums/{album}"), json!({})),
        (
            "PATCH",
            format!("/api/albums/{album}"),
            json!({ "title": "x" }),
        ),
        ("PUT", format!("/api/albums/{album}/order"), ids.clone()),
        (
            "PUT",
            format!("/api/albums/{album}/cover"),
            json!({ "photo": id }),
        ),
        ("POST", format!("/api/albums/{album}/photos"), ids.clone()),
        (
            "POST",
            format!("/api/albums/{album}/photos/remove"),
            ids.clone(),
        ),
        ("POST", format!("/api/albums/{album}/shares"), json!({})),
        ("DELETE", format!("/api/albums/{album}"), json!({})),
        (
            "PATCH",
            format!("/api/shares/{share}"),
            json!({ "metadata": true }),
        ),
        ("DELETE", format!("/api/shares/{share}"), json!({})),
        ("GET", format!("/api/uploads/{upload}"), json!({})),
        ("POST", format!("/api/uploads/{upload}/finish"), json!({})),
        ("GET", format!("/files/{file}"), json!({})),
        (
            "POST",
            format!("/photos/{id}/caption"),
            json!({ "caption": "x" }),
        ),
        (
            "POST",
            format!("/photos/{id}/effect"),
            json!({ "effect": "st" }),
        ),
        ("POST", format!("/photos/{id}/again"), json!({})),
        ("POST", format!("/photos/{id}/shares"), json!({})),
        ("POST", format!("/photos/{id}/map"), json!({})),
        ("POST", format!("/photos/{id}/map/hide"), json!({})),
        ("POST", format!("/cameras/{camera}/unpair"), json!({})),
    ] {
        let reply = app.write(method, &uri, body, Some(&bob)).await;
        let text = reply.text();
        assert_eq!(
            reply.status,
            StatusCode::NOT_FOUND,
            "{method} {uri}: {text}"
        );
    }
    // Those that take several do nothing to what is not theirs.
    for uri in ["trash", "restore", "purge"] {
        let uri = format!("/api/photos/{uri}");
        let reply = app.write("POST", &uri, ids.clone(), Some(&bob)).await;
        assert_eq!(reply.json()["ids"], json!([]), "{uri}");
    }
    let hash = app.state.db.files(app.dev.id, &id).await.unwrap().remove(0);
    let hash = crate::hex::encode(&hash.sha256);
    let known = json!({ "sha256": [hash] });
    let theirs = app
        .write("POST", "/api/photos/known", known.clone(), Some(&bob))
        .await;
    assert_eq!(theirs.json()["known"], json!({}));
    let mine = app.post("/api/photos/known", known).await.json();
    assert_eq!(mine["known"][&hash], json!(id));
    let after = app.state.db.change(app.dev.id, &app.dev.library).await;
    assert_eq!(after.unwrap(), before.unwrap(), "nothing was written");
}

#[tokio::test]
async fn the_trash_gives_back_or_deletes_for_good() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30), &jpeg(30, 40)]).await;
    let ids: Vec<String> = done.iter().map(photo_id).collect();
    let share = app.share(&album).await;
    let file = |id: &str| format!("/a/{share}/{id}.jpg");
    for id in &ids {
        let gone = app.post(&format!("/photos/{id}/trash"), json!({})).await;
        assert!(gone.text().contains("dither-gone"), "{}", gone.text());
        let answer = app.get_anonymous(&file(id)).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND);
    }
    let library = app.get("/library").await.text();
    assert!(library.contains("Nothing here yet."), "{library}");
    let trash = app.get("/trash").await.text();
    assert_eq!(trash.matches("id=\"tile-").count(), 2, "{trash}");

    let back = [("ids", ids[0].as_str())];
    let back = app.submit("/trash/restore", &back, None).await;
    assert!(back.text().contains("dither-done"), "{}", back.text());
    let answer = app.get_anonymous(&file(&ids[0])).await;
    assert_eq!(answer.status, StatusCode::OK);

    // Only what is in the trash is deleted, with all the store holds of it.
    let objects = async || app.state.store.older("", i64::MAX).await.unwrap().len();
    let held = objects().await;
    let both = [("ids", ids[0].as_str()), ("ids", ids[1].as_str())];
    let purged = app.submit("/trash/delete", &both, None).await;
    assert!(purged.text().contains("dither-done"), "{}", purged.text());
    assert!(app.photo(&ids[0]).await.is_some());
    assert!(app.photo(&ids[1]).await.is_none());
    assert_eq!(objects().await, held - 4, "the file and three copies");
}
