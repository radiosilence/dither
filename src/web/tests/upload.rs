//! What is taken, resumed and refused.

use super::*;

#[tokio::test]
async fn a_chunked_upload_resumes_where_the_server_got_to() {
    let app = app().await;
    let file = jpeg(400, 300);
    let album = app.post("/api/albums", json!({})).await.json()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let begun = app
        .post(
            &format!("/api/albums/{album}/uploads"),
            json!({ "files": [{ "name": "a.jpg", "size": file.len() }] }),
        )
        .await;
    let id = begun.json()["uploads"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let half = file.len() / 2;
    assert_eq!(
        app.chunk(&id, &file[..half], 0, file.len()).await.json()["received"],
        half
    );
    // The same chunk again, as a client that lost the answer sends it.
    let again = app.chunk(&id, &file[..half], 0, file.len()).await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(again.json()["received"], half);
    // Finishing early says how far it got.
    let early = app
        .post(&format!("/api/uploads/{id}/finish"), json!({}))
        .await;
    assert_eq!(early.status, StatusCode::CONFLICT);
    app.chunk(&id, &file[half..], half, file.len()).await;
    let status = app.get(&format!("/api/uploads/{id}")).await;
    assert_eq!(status.json()["received"], file.len());
    image_id(
        &app.post(&format!("/api/uploads/{id}/finish"), json!({}))
            .await,
    );
}

#[tokio::test]
async fn what_is_not_an_image_is_refused_with_a_reason() {
    let app = app().await;
    let (_, done) = app.upload(&[b"<svg onload=alert(1)>"]).await;
    assert_eq!(done[0].status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(done[0].json()["error"].as_str().unwrap().contains("SVG"));

    let album = app.post("/api/albums", json!({})).await.json()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let big = app
        .post(
            &format!("/api/albums/{album}/uploads"),
            json!({ "files": [{ "name": "huge.jpg", "size": 1u64 << 40 }] }),
        )
        .await;
    assert_eq!(big.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn an_image_declared_a_video_is_still_held_to_the_image_limit() {
    let app = app_with(|c| c.max_upload_bytes = 1000).await;
    let album = app.post("/api/albums", json!({})).await.json()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let file = jpeg(400, 300);
    assert!(file.len() > 1000);
    let begun = app
        .post(
            &format!("/api/albums/{album}/uploads"),
            json!({ "files": [{ "name": "a.mp4", "size": file.len(), "type": "video/mp4" }] }),
        )
        .await;
    if app.state.config.video.mode == crate::config::VideoMode::Off {
        assert_eq!(begun.status, StatusCode::PAYLOAD_TOO_LARGE);
        return;
    }
    let id = begun.json()["uploads"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    app.chunk(&id, &file, 0, file.len()).await;
    let done = app
        .post(&format!("/api/uploads/{id}/finish"), json!({}))
        .await;
    assert_eq!(done.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        done.json()["error"]
            .as_str()
            .unwrap()
            .contains("limit for an image")
    );
}

#[tokio::test]
async fn a_picture_that_cannot_be_made_is_refused_to_its_sender_and_leaves_nothing() {
    let app = app().await;
    // Its header reads, so finishing queues it; its data does not.
    let mut broken = jpeg(300, 200);
    broken.truncate(broken.len() / 3);
    let (album, done) = app.upload(&[&broken]).await;
    assert_eq!(
        done[0].status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        done[0].text()
    );
    assert!(
        done[0].json()["error"]
            .as_str()
            .unwrap()
            .contains("can't be read")
    );
    let images = app.state.db.images(&album).await.unwrap();
    assert!(images.is_empty(), "{images:?}");
}

#[tokio::test]
async fn a_video_dither_does_not_take_is_refused_before_it_is_sent() {
    let app = app().await;
    let album = app.post("/api/albums", json!({})).await.json()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let begun = app
        .post(
            &format!("/api/albums/{album}/uploads"),
            json!({ "files": [{ "name": "camcorder.mts", "size": 500_000_000u64, "type": "video/mp2t" }] }),
        )
        .await;
    assert_eq!(begun.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(begun.json()["error"].as_str().unwrap().contains("MP4"));
}
