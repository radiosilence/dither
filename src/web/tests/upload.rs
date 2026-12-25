//! What is taken, resumed and refused.

use super::*;

#[tokio::test]
async fn a_chunked_upload_resumes_where_the_server_got_to() {
    let app = app().await;
    let file = jpeg(400, 300);
    let begun = app
        .post(
            "/api/uploads",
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
    photo_id(
        &app.post(&format!("/api/uploads/{id}/finish"), json!({}))
            .await,
    );
}

#[tokio::test]
async fn what_is_no_photo_is_refused_with_a_reason() {
    let app = app().await;
    let (_, done) = app.upload(&[b"<svg onload=alert(1)>"]).await;
    assert_eq!(done[0].status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(done[0].json()["error"].as_str().unwrap().contains("SVG"));

    let big = app
        .post(
            "/api/uploads",
            json!({ "files": [{ "name": "huge.jpg", "size": 1u64 << 40 }] }),
        )
        .await;
    assert_eq!(big.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn a_photo_declared_a_video_is_still_held_to_the_photo_limit() {
    let app = app_with(|c| c.max_upload_bytes = 1000).await;
    let file = jpeg(400, 300);
    assert!(file.len() > 1000);
    let begun = app
        .post(
            "/api/uploads",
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
            .contains("limit for a photo")
    );
}

/// What nothing can be shown of is kept all the same: it may be the only copy
/// there is.
#[tokio::test]
async fn a_photo_no_picture_can_be_made_of_is_kept_and_says_so() {
    let app = app().await;
    // Its header reads, so finishing queues it; its data does not.
    let mut broken = jpeg(300, 200);
    broken.truncate(broken.len() / 3);
    let (album, done) = app.upload(&[&broken]).await;
    let id = photo_id(&done[0]);
    let photo = app.photo(&id).await.unwrap();
    assert_eq!(photo.failure, Some(crate::jobs::Failure::Unreadable));
    assert_eq!(done[0].json()["photo"]["failure"], "unreadable");
    let file = app.state.db.files(app.dev.id, &id).await.unwrap().remove(0);
    let kept = app.get(&paths::file(&file.id)).await;
    assert_eq!(kept.body[..], broken[..]);
    let viewer = app.get(&format!("/photos/{id}/view")).await.text();
    assert!(
        viewer.contains("The files are kept as they came."),
        "{viewer}"
    );
    // Nobody with the album's link is shown that there is one.
    let share = app.share(&album).await;
    let public = app.get_anonymous(&format!("/a/{share}")).await.text();
    assert!(!public.contains(&id), "{public}");
}

#[tokio::test]
async fn a_video_dither_does_not_take_is_refused_before_it_is_sent() {
    let app = app().await;
    let begun = app
        .post(
            "/api/uploads",
            json!({ "files": [{ "name": "camcorder.mts", "size": 500_000_000u64, "type": "video/mp2t" }] }),
        )
        .await;
    assert_eq!(begun.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(begun.json()["error"].as_str().unwrap().contains("MP4"));
}

/// A raw, its JPEG and the sidecar an editor wrote beside them, sent together,
/// are one photo, each file of which comes back as it went.
#[tokio::test]
async fn the_files_of_one_photo_are_one_photo() {
    let app = app().await;
    let photo = located_jpeg();
    let raw = [b"II*\0\x08\0\0\0\0\0\0\0\0\0".as_slice(), &jpeg(80, 60)].concat();
    let xmp = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF
        xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description
        xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="4"/></rdf:RDF></x:xmpmeta>"#;
    let sent: [(&str, &[u8]); 3] = [
        ("DSC_1.xmp", xmp),
        ("DSC_1.NEF", &raw),
        ("DSC_1.JPG", &photo),
    ];
    let done = app.send_named(None, &sent, true).await;
    let id = photo_id(&done[0]);
    assert!(done.iter().all(|d| photo_id(d) == id));
    let made = app.photo(&id).await.unwrap();
    assert!(made.ready(), "{:?}", made.failure);
    assert_eq!(made.name, "DSC_1.JPG", "named for the file it is shown by");
    // Shown by the JPEG, which is what the camera made of it, and said of by
    // all three.
    assert_eq!((made.width, made.height), (64, 48));
    assert_eq!(made.said.rating, Some(4));
    assert_eq!(made.said.model.as_deref(), Some("X-T5"));
    let files = app.state.db.files(app.dev.id, &id).await.unwrap();
    assert_eq!(files.len(), 3);
    for (name, bytes) in sent {
        let file = files.iter().find(|f| f.name == name).unwrap();
        let kept = app.get(&paths::file(&file.id)).await;
        assert_eq!(kept.body[..], *bytes, "{name}");
        let how = kept.header("content-disposition");
        assert!(
            how.starts_with("attachment;") && how.contains(name),
            "{how}"
        );
    }
}

/// The app hashes what it is given first, so an exported folder dropped back sends only what an editor changed.
#[tokio::test]
async fn a_file_the_library_has_is_known_and_a_changed_one_is_a_version_of_it() {
    use sha2::Digest as _;
    let app = app().await;
    let first = jpeg(80, 60);
    let done = app.send_named(None, &[("a.jpg", &first)], true).await;
    let id = photo_id(&done[0]);
    let hash = crate::hex::encode(&sha2::Sha256::digest(&first));
    let declare = json!({ "files": [{ "name": "a.jpg", "size": first.len(), "sha256": hash }] });
    let begun = app.post("/api/uploads", declare).await.json();
    assert_eq!(begun["uploads"][0]["known"], true);
    assert_eq!(begun["uploads"][0]["photo"], id);
    let odd = json!({ "files": [{ "name": "a.jpg", "size": 9, "sha256": "nonsense" }] });
    let odd = app.post("/api/uploads", odd).await;
    assert_eq!(odd.status, StatusCode::BAD_REQUEST);

    let edited = jpeg(60, 80);
    let declare = json!({ "files": [
        { "name": "better.jpg", "size": edited.len(), "photo": id, "edited": true },
    ] });
    let begun = app.post("/api/uploads", declare).await.json();
    let upload = &begun["uploads"][0];
    assert_eq!(upload["known"], false);
    let upload = upload["id"].as_str().unwrap();
    app.chunk(upload, &edited, 0, edited.len()).await;
    let finish = format!("/api/uploads/{upload}/finish");
    assert_eq!(photo_id(&app.post(&finish, json!({})).await), id);
    // The page draws itself again until what is shown is made of it.
    let viewer = format!("/photos/{id}/view");
    let mut page = app.get(&viewer).await.text();
    for _ in 0..200 {
        if !page.contains("data-on-interval") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        page = app.get(&viewer).await.text();
    }
    assert!(!page.contains("data-on-interval"), "{page}");
    assert!(page.contains("better.jpg") && page.contains("a.jpg"));
    let photo = app.photo(&id).await.unwrap();
    assert_eq!((photo.width, photo.height), (60, 80));
}
