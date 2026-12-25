//! The files photos are served as.

use super::*;
use crate::details::Details;
use crate::format::Format;

/// What `file` says of where, when and with what it was taken.
fn said(file: &[u8], format: Format) -> Details {
    Details::read(std::io::Cursor::new(file), format)
}

/// The colours behind a page: on the page as it opens, at an address of their
/// own for the pages whose picture changes, and only for who may see it.
#[tokio::test]
async fn a_picture_is_behind_its_pages() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(300, 200), &jpeg(200, 300)]).await;
    let (first, second) = (photo_id(&done[0]), photo_id(&done[1]));
    let link = app.share(&album).await;
    let share = app.state.db.share(&link).await.unwrap().unwrap();
    let to = paths::Copies::Share(&share);
    let (first, second) = (
        app.photo(&first).await.unwrap(),
        app.photo(&second).await.unwrap(),
    );

    let wash = app.get_anonymous(&to.wash(&first)).await;
    assert_eq!(wash.status, StatusCode::OK);
    assert_eq!(wash.header("content-type"), "image/png");
    assert!(wash.header("cache-control").contains("immutable"));
    assert!(image::load_from_memory(&wash.body).is_ok());

    // One picture needs no script, and may run none.
    let page = app.get(&to.page(&first)).await;
    let html = page.text();
    assert!(html.contains("class=\"wash bright\""), "{html}");
    assert!(html.contains("<img src=\"data:image/png;base64,"), "{html}");
    assert!(!html.contains("<script"), "{html}");
    let policy = page.header("content-security-policy");
    assert!(policy.contains("script-src 'none'"), "{policy}");
    assert!(policy.contains("data:"), "{policy}");

    // Several do, from here.
    let page = app.get(&paths::shared_album(&link)).await;
    let html = page.text();
    for photo in [&first, &second] {
        let item = format!("data-wash-item=\"{}\"", to.wash(photo));
        assert!(html.contains(&item), "{html}");
    }
    let whole = format!("data-wash=\"{}\"", to.wash(&first));
    assert!(html.contains(&whole), "{html}");
    assert_eq!(html.matches("<script").count(), 1, "{html}");
    let policy = page.header("content-security-policy");
    assert!(policy.contains("script-src 'self'"), "{policy}");
    let script = html
        .split("src=\"")
        .find_map(|s| s.split('"').next().filter(|s| s.contains("wash.js")))
        .unwrap();
    assert_eq!(app.get(script).await.status, StatusCode::OK);

    let private = json!({ "private": true });
    app.post(&paths::album_meta(&album), private).await;
    let hidden = app.get_anonymous(&to.wash(&first)).await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    let mine = app.get(&paths::Copies::Library.wash(&first)).await;
    assert_eq!(mine.status, StatusCode::OK);
    assert!(mine.header("cache-control").starts_with("private,"));
}

#[tokio::test]
async fn a_tiff_is_shown_as_a_png_and_kept_as_it_came() {
    let app = app().await;
    let mut tiff = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(30, 20, image::Rgb([10, 20, 30]))
        .write_to(&mut tiff, image::ImageFormat::Tiff)
        .unwrap();
    let tiff = tiff.into_inner();
    let (album, done) = app.upload(&[&tiff]).await;
    let id = photo_id(&done[0]);
    let share = app.share(&album).await;
    let shown = app.get_anonymous(&format!("/a/{share}/{id}.png")).await;
    assert_eq!(shown.status, StatusCode::OK);
    assert_eq!(shown.header("content-type"), "image/png");
    assert!(shown.body.starts_with(b"\x89PNG"));

    let files = app.state.db.files(app.dev.id, &id).await.unwrap();
    let uri = paths::file(&files[0].id);
    let kept = app.get(&uri).await;
    assert_eq!(kept.header("content-type"), "image/tiff");
    assert!(kept.header("cache-control").starts_with("private,"));
    let how = kept.header("content-disposition");
    assert!(how.starts_with("attachment;"), "{how}");
    assert!(kept.body[..] == tiff[..]);
    let viewer = app.get(&format!("/photos/{id}/view")).await.text();
    assert!(viewer.contains(&uri), "{viewer}");
}

/// What a photo says of where, when and with what it was taken is in the file
/// its library keeps, and in nothing anyone else is given until its link says
/// so.
#[tokio::test]
async fn what_a_photo_says_reaches_a_visitor_only_where_its_link_gives_it() {
    let app = app().await;
    let input = located_jpeg();
    let has = said(&input, Format::Jpeg);
    assert!(has.place.is_some() && has.serial.is_some() && has.taken.is_some());
    let (album, done) = app.upload(&[&input]).await;
    let id = photo_id(&done[0]);
    let photo = app.photo(&id).await.unwrap();
    assert_eq!(photo.said, has);
    let (in_album, alone) = (app.share(&album).await, app.link(&id).await);
    let file = app.state.db.files(app.dev.id, &id).await.unwrap().remove(0);

    // Nobody but its library is given the file, or told of it.
    let uri = paths::file(&file.id);
    assert_eq!(app.get(&uri).await.body[..], input[..]);
    let bob = app.session("bob").await;
    let theirs = app.get_as(&uri, &bob).await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND);
    let copy = paths::Copies::Library.clean(&photo);
    let theirs = app.get_as(&copy, &bob).await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND);
    for uri in [&uri, &copy] {
        assert_ne!(app.get_anonymous(uri).await.status, StatusCode::OK);
    }

    for link in [in_album, alone] {
        let share = app.state.db.share(&link).await.unwrap().unwrap();
        let to = paths::Copies::Share(&share);
        let as_it_came = paths::shared_file(&link, &file.id, "jpg");
        let bare = async || {
            for uri in [
                to.clean(&photo),
                to.full(&photo),
                to.shown(&photo),
                to.preview(&photo),
            ] {
                let copy = app.get_anonymous(&uri).await;
                assert_eq!(copy.status, StatusCode::OK, "{uri}");
                assert_eq!(said(&copy.body, Format::Jpeg), Details::default(), "{uri}");
                for secret in [&b"Exif"[..], b"SERIAL-0042", b"X-T5"] {
                    assert!(!contains(&copy.body, secret), "{uri}");
                }
            }
            let page = app.get_anonymous(&to.page(&photo)).await.text();
            for secret in ["SERIAL-0042", "X-T5", "51.5", "0.jpg\"", &file.id] {
                assert!(!page.contains(secret), "{secret} in {page}");
            }
            app.get_anonymous(&as_it_came).await.status
        };
        assert_eq!(bare().await, StatusCode::NOT_FOUND);
        // Given with its metadata, there is one more file, as it came.
        let gives = paths::share_gives(&link);
        app.post(&gives, json!({ "metadata": true })).await;
        let given = app.get_anonymous(&as_it_came).await;
        assert_eq!(given.body[..], input[..]);
        let page = app.get_anonymous(&to.page(&photo)).await.text();
        assert!(page.contains(&as_it_came), "{page}");
        // And no longer given, no address of it answers.
        app.post(&gives, json!({ "metadata": false })).await;
        assert_eq!(bare().await, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn an_ended_link_answers_nothing_and_leaves_the_others() {
    let app = app().await;
    let (_, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = photo_id(&done[0]);
    let (first, second) = (app.link(&id).await, app.link(&id).await);
    let ended = app.post(&format!("/shares/{first}/end"), json!({})).await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.text());
    for (link, status) in [(&first, StatusCode::NOT_FOUND), (&second, StatusCode::OK)] {
        for uri in [
            format!("/{link}"),
            format!("/{link}.jpg"),
            format!("/t/{link}/{id}.webp"),
            format!("/p/{link}/{id}.jpg"),
        ] {
            assert_eq!(app.get_anonymous(&uri).await.status, status, "{uri}");
        }
    }
}

#[tokio::test]
async fn an_unchanged_photo_is_answered_not_modified() {
    let app = app().await;
    let (_, done) = app.upload(&[&jpeg(40, 30)]).await;
    let link = app.link(&photo_id(&done[0])).await;
    let uri = format!("/{link}.jpg");
    let etag = app.get(&uri).await.header("etag").to_string();
    let again = app.get_with(&uri, &[(header::IF_NONE_MATCH, &etag)]).await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    assert!(again.body.is_empty());
}

#[tokio::test]
async fn the_wrong_extension_is_sent_to_the_right_one_and_nonsense_is_not_found() {
    let app = app().await;
    let (_, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = photo_id(&done[0]);
    let link = app.link(&id).await;
    let wrong = app.get(&format!("/{link}.png")).await;
    assert_eq!(wrong.status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(wrong.header("location"), format!("/{link}.jpg"));
    let jpeg = app.get(&format!("/{link}.jpeg")).await;
    assert_eq!(jpeg.status, StatusCode::OK);
    // A photo's own id is no address, and a link gives only its own photo.
    for nonsense in [
        "/nonexistent",
        "/aaaaaaaaaa",
        "/aaaaaaaaaa.jpg",
        "/a/aaaaaaaaaa",
        "/a/aaaaaaaaaa/aaaaaaaaaa.jpg",
        "/t/x.webp",
        "/../etc/passwd",
        &format!("/{id}"),
        &format!("/{id}.jpg"),
        &format!("/t/{id}/{id}.webp"),
        &format!("/t/{link}/aaaaaaaaaa.webp"),
        &format!("/o/{link}/{id}.jpg"),
        &format!("/a/{link}"),
    ] {
        let reply = app.get(nonsense).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{nonsense}");
    }
}
