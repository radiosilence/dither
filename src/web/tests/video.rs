//! Videos, made in the background.

use super::*;

#[tokio::test]
async fn a_video_is_made_in_the_background_then_played_in_ranges_and_previewed() {
    if crate::video::tests::tools().await.is_none() {
        return;
    }
    let app = app().await;
    let dir = tempfile::tempdir().unwrap();
    let phone = std::fs::read(crate::video::tests::phone_clip(dir.path())).unwrap();
    let (album, done) = app.upload(&[&phone]).await;
    let id = image_id(&done[0]);
    assert_eq!(done[0].json()["image"]["processing"], true);

    let image = made(&app, &id).await;
    assert!(image.ready(), "{:?}", image.failure);
    assert_eq!((image.width, image.height), (360, 640));
    assert!(!image.display, "one copy is kept");
    assert!(image.audio);
    assert!(app.state.uploads.jobs.progress(&id).is_none());

    let whole = app
        .get_with(
            &format!("/{id}.mp4"),
            &[(header::ACCEPT_ENCODING, "gzip, br")],
        )
        .await;
    assert_eq!(whole.status, StatusCode::OK);
    assert_eq!(whole.header("content-type"), "video/mp4");
    assert_eq!(whole.header("accept-ranges"), "bytes");
    // Opened on its own, the browser's player loads it: no sandbox, whose
    // opaque origin `'self'` would not match.
    let policy = whole.header("content-security-policy");
    assert!(
        policy.contains("media-src 'self'") && !policy.contains("sandbox"),
        "{policy}"
    );
    assert_eq!(
        whole.header("content-encoding"),
        "",
        "video is never compressed again"
    );
    assert_eq!(whole.body.len() as u64, image.bytes);
    let text = String::from_utf8_lossy(&whole.body);
    assert!(!text.contains("51.5072") && !text.contains("ISO6709"));
    let len = whole.body.len();

    let part = app
        .get_with(&format!("/{id}.mp4"), &[(header::RANGE, "bytes=0-99")])
        .await;
    assert_eq!(part.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.header("content-range"), format!("bytes 0-99/{len}"));
    assert_eq!(part.body, whole.body.slice(0..100));
    let tail = app
        .get_with(&format!("/{id}.mp4"), &[(header::RANGE, "bytes=-10")])
        .await;
    assert_eq!(tail.body, whole.body.slice(len - 10..));
    let beyond = app
        .get_with(
            &format!("/{id}.mp4"),
            &[(header::RANGE, &format!("bytes={len}-"))],
        )
        .await;
    assert_eq!(beyond.status, StatusCode::RANGE_NOT_SATISFIABLE);
    let none = app
        .get_with(&format!("/{id}.mp4"), &[(header::RANGE, "bytes=-0")])
        .await;
    assert_eq!(none.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(beyond.header("content-range"), format!("bytes */{len}"));
    // A range of a version that is not this one is answered whole.
    let stale = app
        .get_with(
            &format!("/{id}.mp4"),
            &[(header::RANGE, "bytes=0-9"), (header::IF_RANGE, "\"old\"")],
        )
        .await;
    assert_eq!((stale.status, stale.body.len()), (StatusCode::OK, len));

    // HEVC, converted: the one copy is H.264 at the video's own size.
    let kept = dir.path().join("kept.mp4");
    std::fs::write(&kept, &whole.body).unwrap();
    let tools = crate::video::tests::tools().await.unwrap();
    let probe = tools
        .probe(crate::sanitize::Container::Mp4, &kept)
        .await
        .unwrap();
    assert_eq!(probe.video.codec, "h264");
    assert_eq!(probe.shown(), (360, 640));
    // A display address names it too.
    let play = app.get(&format!("/d/{id}.mp4")).await;
    assert_eq!(play.status, StatusCode::OK);
    assert_eq!(play.body, whole.body);
    assert_eq!(
        app.get(&format!("/d/{id}.webp")).await.status,
        StatusCode::NOT_FOUND
    );
    let thumb = app.get(&format!("/t/{id}.webp")).await;
    assert_eq!(thumb.header("content-type"), "image/webp");
    let frame = image::load_from_memory(&thumb.body).unwrap();
    assert!(frame.height() > frame.width(), "the frame is upright");
    let preview = app.get(&format!("/p/{id}.jpg")).await;
    assert_eq!(preview.header("content-type"), "image/jpeg");

    let page = app.get(&format!("/{id}")).await.text();
    assert!(page.contains("<video"), "{page}");
    assert!(
        page.contains("/assets/player.js?v="),
        "a video page loads the player"
    );
    let csp = app.get(&format!("/{id}")).await;
    let csp = csp.header("content-security-policy");
    assert!(
        csp.contains("script-src 'self'") && csp.contains("media-src 'self'"),
        "{csp}"
    );
    assert!(page.contains("data-player"));
    assert!(page.contains("<meta property=\"og:type\" content=\"video.other\">"));
    assert!(page.contains(&format!(
        "<meta property=\"og:video\" content=\"http://app.test/{id}.mp4\">"
    )));
    assert!(page.contains(&format!(
        "<meta property=\"og:image\" content=\"http://app.test/p/{id}.jpg\">"
    )));
    assert!(page.contains("· 0:02 ·"), "{page}");
    let public = app.get(&format!("/a/{album}")).await.text();
    assert!(public.contains(&format!("src=\"/{id}.mp4\"")), "{public}");
    // The name it was uploaded under is its owner's alone.
    for html in [&public, &page] {
        // Not `0.jpg` alone: a preview's address ends so when its id ends in 0.
        assert!(
            !html.contains("\"0.jpg") && !html.contains(">0.jpg"),
            "{html}"
        );
        assert!(html.contains("data-title=\"a video\""), "{html}");
    }
}

#[tokio::test]
async fn a_video_kept_as_recorded_is_its_one_copy() {
    let Some(tools) = crate::video::tests::tools().await else {
        return;
    };
    let app = app().await;
    let dir = tempfile::tempdir().unwrap();
    let phone = std::fs::read(crate::video::tests::phone_clip(dir.path())).unwrap();
    let album = app.post("/api/albums", json!({})).await.json()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let begun = app
        .post(
            &format!("/api/albums/{album}/uploads"),
            json!({ "files": [{ "name": "phone.mov", "size": phone.len(), "type": "video/quicktime" }], "as_recorded": true }),
        )
        .await;
    let upload = begun.json()["uploads"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    app.chunk(&upload, &phone, 0, phone.len()).await;
    let id = image_id(
        &app.post(&format!("/api/uploads/{upload}/finish"), json!({}))
            .await,
    );
    let image = made(&app, &id).await;
    assert!(image.ready() && image.as_recorded && !image.display);
    let kept = dir.path().join("kept.mp4");
    std::fs::write(&kept, &app.get(&format!("/{id}.mp4")).await.body).unwrap();
    let probe = tools
        .probe(crate::sanitize::Container::Mp4, &kept)
        .await
        .unwrap();
    assert_eq!(probe.video.codec, "hevc", "as recorded");
    assert_eq!(probe.shown(), (360, 640));
    // Kept as recorded, and still without the encoder's SEI message, where
    // a camera writes its own.
    let body = std::fs::read(&kept).unwrap();
    assert!(
        !body.windows(11).any(|w| w == b"x265 (build"),
        "SEI survived"
    );
}

/// A video that does not decode cleanly is converted, kept as recorded or
/// not; its owner is told only when they asked for it as recorded. So is one
/// whose codec MP4 cannot hold.
#[tokio::test]
async fn a_video_that_will_not_decode_is_converted_and_its_owner_told() {
    if crate::video::tests::tools().await.is_none() {
        return;
    }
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
    let notice = "Converted: this video";
    for as_recorded in [true, false] {
        let (_, id) = app.upload_video(&spoiled, as_recorded).await;
        let image = made(&app, &id).await;
        assert!(image.ready(), "converted, not failed");
        assert_eq!(image.converted_from_recorded, as_recorded);
        let viewer = app.get(&format!("/images/{id}/view")).await.text();
        assert_eq!(viewer.contains(notice), as_recorded, "{viewer}");
    }
    // Kept as recorded and decoding cleanly, it says nothing.
    let (_, id) = app
        .upload_video(&std::fs::read(&clean).unwrap(), true)
        .await;
    assert!(!made(&app, &id).await.converted_from_recorded);
    let viewer = app.get(&format!("/images/{id}/view")).await.text();
    assert!(!viewer.contains(notice), "{viewer}");
    // VP8, which MP4 cannot hold, sent as recorded: converted, and said so.
    let vp8 = crate::video::tests::clip(
        dir.path(),
        "vp8.webm",
        1,
        "320x240",
        &["-c:v", "libvpx", "-deadline", "realtime", "-c:a", "libopus"],
    );
    let (_, id) = app.upload_video(&std::fs::read(&vp8).unwrap(), true).await;
    let image = made(&app, &id).await;
    assert!(image.ready() && image.converted_from_recorded);
    let viewer = app.get(&format!("/images/{id}/view")).await.text();
    assert!(viewer.contains(notice), "{viewer}");
}

#[tokio::test]
async fn a_video_deleted_while_it_is_made_stops_and_leaves_nothing() {
    if crate::video::tests::tools().await.is_none() {
        return;
    }
    let app = app().await;
    let dir = tempfile::tempdir().unwrap();
    // MPEG-4 Part 2, which no browser plays, so it is transcoded: long
    // enough to be deleted part way.
    let path = crate::video::tests::clip(
        dir.path(),
        "old.mp4",
        30,
        "1280x720",
        &["-c:v", "mpeg4", "-q:v", "20", "-c:a", "aac"],
    );
    let file = std::fs::read(path).unwrap();
    let (album, done) = app.upload_queued(&[&file]).await;
    let id = image_id(&done[0]);
    // Grids and pages show its progress to its owner, and nothing to anyone
    // else, in a way nothing keeps: its link works once it is made.
    let early = app.get(&format!("/{id}")).await;
    assert_eq!(early.status, StatusCode::NOT_FOUND);
    assert_eq!(early.header("cache-control"), "no-store");
    assert!(!app.get(&format!("/a/{album}")).await.text().contains(&id));
    let videos = &app.state.uploads.jobs;
    for _ in 0..3000 {
        if videos.progress(&id).is_some_and(|p| p > 110) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        videos.progress(&id).is_some_and(|p| p < 950),
        "transcoding, and not yet done"
    );
    let gone = app.post(&format!("/images/{id}/delete"), json!({})).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.text());
    assert!(videos.progress(&id).is_none());
    // The worker stops, and tidies what it was working in, and the upload
    // goes from the store.
    let jobs = crate::jobs::dir(&app._dir.path().join("worker"));
    let left = || std::fs::read_dir(&jobs).unwrap().count();
    for _ in 0..1000 {
        if left() == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(left(), 0, "the worker let it go and tidied up");
    assert!(
        app.state
            .store
            .read(&crate::jobs::upload(&id))
            .await
            .unwrap()
            .is_none()
    );
    for v in [
        Variant::Original,
        Variant::Display,
        Variant::Thumb,
        Variant::Preview,
    ] {
        assert!(
            app.state
                .store
                .read(&store::key(v, &id))
                .await
                .unwrap()
                .is_none(),
            "{v:?} was left behind"
        );
    }
}
