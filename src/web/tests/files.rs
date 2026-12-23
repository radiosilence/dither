//! The files images are served as.

use super::*;

/// The colours behind a page: on the page as it opens, at an address of their
/// own for the pages whose picture changes, and only for who may see it.
#[tokio::test]
async fn a_picture_is_behind_its_pages() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(300, 200), &jpeg(200, 300)]).await;
    let (first, second) = (image_id(&done[0]), image_id(&done[1]));

    let wash = app.get(&paths::wash(&first)).await;
    assert_eq!(wash.status, StatusCode::OK);
    assert_eq!(wash.header("content-type"), "image/png");
    assert!(wash.header("cache-control").contains("immutable"));
    assert!(image::load_from_memory(&wash.body).is_ok());

    // One picture needs no script, and may run none.
    let page = app.get(&format!("/{first}")).await;
    let html = page.text();
    assert!(html.contains("class=\"wash bright\""), "{html}");
    assert!(html.contains("<img src=\"data:image/png;base64,"), "{html}");
    assert!(!html.contains("<script"), "{html}");
    let policy = page.header("content-security-policy");
    assert!(policy.contains("script-src 'none'"), "{policy}");
    assert!(policy.contains("data:"), "{policy}");

    // Several do, from here.
    let page = app.get(&paths::public_album(&album)).await;
    let html = page.text();
    for id in [&first, &second] {
        assert!(
            html.contains(&format!("data-wash-item=\"/w/{id}.png\"")),
            "{html}"
        );
    }
    assert!(
        html.contains(&format!("data-wash=\"/w/{first}.png\"")),
        "{html}"
    );
    assert_eq!(html.matches("<script").count(), 1, "{html}");
    let policy = page.header("content-security-policy");
    assert!(policy.contains("script-src 'self'"), "{policy}");
    let script = html
        .split("src=\"")
        .find_map(|s| s.split('"').next().filter(|s| s.contains("wash.js")))
        .unwrap();
    assert_eq!(app.get(script).await.status, StatusCode::OK);

    app.state
        .db
        .run(move |c| c.execute("UPDATE albums SET private = 1", []).map(drop))
        .await
        .unwrap();
    let hidden = app.get_anonymous(&paths::wash(&first)).await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    let mine = app.get(&paths::wash(&first)).await;
    assert_eq!(mine.header("cache-control"), "private, no-store");
}

#[tokio::test]
async fn a_tiff_is_served_as_a_png() {
    let app = app().await;
    let mut tiff = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(30, 20, image::Rgb([10, 20, 30]))
        .write_to(&mut tiff, image::ImageFormat::Tiff)
        .unwrap();
    let (_, done) = app.upload(&[tiff.get_ref()]).await;
    let id = image_id(&done[0]);
    let file = app.get(&format!("/{id}.png")).await;
    assert_eq!(file.status, StatusCode::OK);
    assert_eq!(file.header("content-type"), "image/png");
    assert!(file.body.starts_with(b"\x89PNG"));
}

#[tokio::test]
async fn a_tiff_is_kept_as_it_came_for_its_owner_alone() {
    let app = app().await;
    let mut tiff = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(30, 20, image::Rgb([10, 20, 30]))
        .write_to(&mut tiff, image::ImageFormat::Tiff)
        .unwrap();
    let tiff = tiff.into_inner();
    let (_, done) = app.upload(&[&tiff, &jpeg(40, 30)]).await;
    let (id, photo) = (image_id(&done[0]), image_id(&done[1]));
    let uri = format!("/images/{id}/tiff");

    let kept = app.get(&uri).await;
    assert_eq!(kept.status, StatusCode::OK);
    assert_eq!(kept.header("content-type"), "image/tiff");
    assert_eq!(kept.header("cache-control"), "private, no-store");
    assert!(
        kept.header("content-disposition")
            .starts_with("attachment;")
    );
    assert!(kept.body[..] == tiff[..]);
    assert!(
        app.get(&format!("/images/{id}/view"))
            .await
            .text()
            .contains(&uri)
    );

    // The album is not private, and still nobody else reaches it.
    let stranger = app.session("bob").await;
    assert_eq!(
        app.get_as(&uri, &stranger).await.status,
        StatusCode::NOT_FOUND
    );
    assert_ne!(app.get_anonymous(&uri).await.status, StatusCode::OK);
    let page = app.get_anonymous(&format!("/{id}")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.text().contains(&uri));

    // Only a TIFF has one.
    let none = format!("/images/{photo}/tiff");
    assert_eq!(app.get(&none).await.status, StatusCode::NOT_FOUND);
    assert!(
        !app.get(&format!("/images/{photo}/view"))
            .await
            .text()
            .contains(&none)
    );

    let (image, _) = app.state.db.image(&id).await.unwrap().unwrap();
    let (other, _) = app.state.db.image(&photo).await.unwrap().unwrap();
    assert_eq!(image.tiff_bytes, tiff.len() as u64);
    assert_eq!(
        app.state.db.totals().await.unwrap().2,
        image.bytes + image.tiff_bytes + other.bytes
    );

    let store = &app.state.store;
    let key = store::tiff(&id);
    assert!(
        store
            .size(&crate::jobs::upload(&id))
            .await
            .unwrap()
            .is_none()
    );
    assert!(store.size(&key).await.unwrap().is_some());
    app.post(&format!("/images/{id}/delete"), json!({})).await;
    assert!(store.size(&key).await.unwrap().is_none());
}

#[tokio::test]
async fn a_location_in_a_photo_never_reaches_a_visitor() {
    let app = app().await;
    let input = located_jpeg();
    assert!(contains(&input, b"51.5072N"));
    let (_, done) = app.upload(&[&input]).await;
    let id = image_id(&done[0]);
    let file = app.get(&format!("/{id}.jpg")).await;
    assert!(!contains(&file.body, b"51.5072N"));
    assert!(!contains(&file.body, b"GPS"));
}

#[tokio::test]
async fn an_unchanged_image_is_answered_not_modified() {
    let app = app().await;
    let (_, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = image_id(&done[0]);
    let first = app.get(&format!("/{id}.jpg")).await;
    let etag = first.header("etag").to_string();
    let again = app
        .send(
            Request::get(format!("/{id}.jpg"))
                .header(header::HOST, "app.test")
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    assert!(again.body.is_empty());
}

#[tokio::test]
async fn the_wrong_extension_is_sent_to_the_right_one_and_nonsense_is_not_found() {
    let app = app().await;
    let (_, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = image_id(&done[0]);
    let wrong = app.get(&format!("/{id}.png")).await;
    assert_eq!(wrong.status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(wrong.header("location"), format!("/{id}.jpg"));
    assert_eq!(app.get(&format!("/{id}.jpeg")).await.status, StatusCode::OK);
    for nonsense in [
        "/nonexistent",
        "/aaaaaaaaaa",
        "/aaaaaaaaaa.jpg",
        "/a/aaaaaaaaaa",
        "/t/x.webp",
        "/../etc/passwd",
    ] {
        assert_eq!(
            app.get(nonsense).await.status,
            StatusCode::NOT_FOUND,
            "{nonsense}"
        );
    }
}
