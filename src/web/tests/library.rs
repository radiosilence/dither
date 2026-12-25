//! The library: every photo by date, those shared by themselves, and the
//! trash.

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
