//! An album as its owner edits it.

use super::*;

#[tokio::test]
async fn nobody_reaches_someone_elses_album() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = image_id(&done[0]);
    let bob = app.session("bob").await;
    // Its editor is not bob's: he is sent to the page anyone with its link sees.
    let editor = app.get_as(&format!("/albums/{album}"), &bob).await;
    assert_eq!(editor.status, StatusCode::SEE_OTHER);
    assert_eq!(
        editor.header("location"),
        format!("http://app.test/a/{album}")
    );
    assert_eq!(
        app.get_as(&format!("/images/{id}/view"), &bob).await.status,
        StatusCode::NOT_FOUND
    );
    let edits = [
        (
            "POST",
            format!("/albums/{album}/meta"),
            json!({ "title": "mine" }),
        ),
        (
            "POST",
            format!("/albums/{album}/order"),
            json!({ "ids": [id] }),
        ),
        ("POST", format!("/albums/{album}/delete"), json!({})),
        (
            "POST",
            format!("/images/{id}/caption"),
            json!({ "caption": "mine" }),
        ),
        (
            "POST",
            format!("/api/albums/{album}/uploads"),
            json!({ "files": [{ "name": "x", "size": 1 }] }),
        ),
    ];
    for (method, uri, body) in edits {
        let reply = app.write(method, &uri, body, Some(&bob)).await;
        assert_eq!(
            reply.status,
            StatusCode::NOT_FOUND,
            "{uri}: {}",
            reply.text()
        );
    }
    let moved = app
        .submit(
            "/images/move",
            &[("ids", id.as_str()), ("to", ""), ("title", "stolen")],
            Some(&bob),
        )
        .await;
    assert!(moved.text().contains("Moved 0 images."), "{}", moved.text());
    assert_eq!(app.state.db.images(&album).await.unwrap().len(), 1);
    let deleted = app
        .write(
            "POST",
            &format!("/images/{id}/delete"),
            json!({}),
            Some(&bob),
        )
        .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    // Everything is still where it was.
    assert_eq!(app.get(&format!("/{id}.jpg")).await.status, StatusCode::OK);
    assert_eq!(
        app.state.db.album(&album).await.unwrap().unwrap().title,
        "trip"
    );
}

#[tokio::test]
async fn a_new_album_names_where_its_uploads_go() {
    let app = app().await;
    let made = app.write("POST", "/api/albums", json!({}), None).await;
    assert_eq!(made.status, StatusCode::OK);
    let answer = made.json();
    let id = answer["id"].as_str().unwrap();
    assert_eq!(answer["uploads"], format!("/api/albums/{id}/uploads"));
}

#[tokio::test]
async fn making_an_album_leads_to_it() {
    let app = app().await;
    let made = app.post("/albums", json!({})).await;
    assert_eq!(made.status, StatusCode::SEE_OTHER);
    let page = app.get(made.header("location")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.text().contains("Nothing here yet."));
}

#[tokio::test]
async fn deleting_an_album_deletes_its_files() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30), &jpeg(30, 40)]).await;
    let ids: Vec<String> = done.iter().map(image_id).collect();
    assert_eq!(
        app.get(&format!("/p/{}.jpg", ids[0])).await.status,
        StatusCode::OK
    );
    let deleted = app
        .post(&format!("/albums/{album}/delete"), json!({}))
        .await;
    // The page it was asked on is gone, so the browser goes to the albums.
    assert_eq!(deleted.status, StatusCode::SEE_OTHER);
    assert_eq!(deleted.header("location"), "/");
    for id in &ids {
        assert_eq!(
            app.get(&format!("/{id}.jpg")).await.status,
            StatusCode::NOT_FOUND
        );
        for v in [Variant::Original, Variant::Thumb, Variant::Preview] {
            assert!(
                app.state
                    .store
                    .read(&store::key(v, id))
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }
}

#[tokio::test]
async fn images_reorder_move_and_take_captions() {
    let app = app().await;
    let (album, done) = app
        .upload(&[&jpeg(40, 30), &jpeg(30, 40), &jpeg(20, 20)])
        .await;
    let ids: Vec<String> = done.iter().map(image_id).collect();
    let order = app
        .post(
            &format!("/albums/{album}/order"),
            json!({ "ids": [ids[2], ids[0]] }),
        )
        .await;
    assert_eq!(order.status, StatusCode::NO_CONTENT);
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

    app.post(
        &format!("/images/{}/caption", ids[0]),
        json!({ "caption": "the first one\nwith a second line" }),
    )
    .await;
    let page = app.get(&format!("/a/{album}")).await.text();
    assert!(page.contains("the first one\nwith a second line"));
    assert!(
        page.contains("<meta property=\"og:description\" content=\"the first one\">"),
        "{page}"
    );

    let moved = app
        .submit(
            "/images/move",
            &[("ids", ids[1].as_str()), ("to", ""), ("title", "elsewhere")],
            None,
        )
        .await;
    assert!(moved.text().contains("Moved 1 image."), "{}", moved.text());
    let to = moved_to(&moved);
    assert_eq!(
        app.state.db.album(&to).await.unwrap().unwrap().title,
        "elsewhere"
    );
    assert_eq!(app.state.db.images(&album).await.unwrap().len(), 2);
}

#[tokio::test]
async fn the_app_pages_draw_and_carry_their_policy() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = image_id(&done[0]);
    let library = app.get("/").await;
    assert_eq!(library.status, StatusCode::OK);
    assert!(
        library
            .text()
            .contains(&format!("href=\"/albums/{album}\""))
    );
    let csp = library.header("content-security-policy");
    assert!(
        csp.contains("frame-ancestors 'none'") && !csp.contains("unsafe-inline"),
        "{csp}"
    );
    assert_eq!(library.header("x-frame-options"), "DENY");

    let page = app.get(&format!("/albums/{album}")).await;
    assert!(page.text().contains(&format!("data-id=\"{id}\"")));
    // The signed-in pages say what they run; the public ones do not.
    let version = format!("dïther {}", env!("CARGO_PKG_VERSION"));
    assert!(page.text().contains(&version));
    assert!(
        !app.get(&format!("/a/{album}"))
            .await
            .text()
            .contains(&version)
    );
    assert!(page.text().contains(&format!("http://app.test/a/{album}")));

    let viewer = app.get(&format!("/images/{id}/view")).await;
    let html = viewer.text();
    assert!(html.contains("id=\"viewer-body\""));
    // Each image's caption is its own element, so the next image's does not
    // inherit what was typed into this one's.
    assert!(html.contains(&format!("id=\"caption-{id}\"")), "{html}");
    assert!(
        html.contains(&format!("[img]http://app.test/{id}.jpg[/img]")),
        "{html}"
    );
}

#[tokio::test]
async fn an_albums_app_address_sends_anyone_but_its_owner_to_its_link() {
    let app = app().await;
    let (album, _) = app.upload(&[&jpeg(64, 48)]).await;
    // Its owner gets the editor.
    let own = app.get(&format!("/albums/{album}")).await;
    assert_eq!(own.status, StatusCode::OK);
    assert!(own.text().contains("data-album"));
    // Anyone else, a link preview's fetcher included, the page it shares.
    let bob = app.session("bob").await;
    let other = app.get_as(&format!("/albums/{album}"), &bob).await;
    assert_eq!(other.status, StatusCode::SEE_OTHER);
    assert_eq!(
        other.header("location"),
        format!("http://app.test/a/{album}")
    );
    // Not the app's own requests, which a redirect would swap a page into.
    let fetched = app
        .write("GET", &format!("/albums/{album}"), json!({}), Some(&bob))
        .await;
    assert_eq!(fetched.status, StatusCode::NOT_FOUND);
    // Unless it is private, when it is as if there were none.
    app.post(&format!("/albums/{album}/meta"), json!({ "private": true }))
        .await;
    let hidden = app.get_as(&format!("/albums/{album}"), &bob).await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    let none = app.get_as("/albums/AAAAAAAAAA", &bob).await;
    assert_eq!(none.status, StatusCode::NOT_FOUND);
    // A browser whose session has lapsed is likely its owner's: sign-in,
    // coming back to the address as it was.
    app.post(
        &format!("/albums/{album}/meta"),
        json!({ "private": false }),
    )
    .await;
    let lapsed = app.get_as(&format!("/albums/{album}?x=1"), "expired").await;
    assert_eq!(lapsed.status, StatusCode::SEE_OTHER);
    let to = lapsed.header("location");
    assert!(
        to.starts_with("/login?next=") && to.contains("x%3D1"),
        "{to}"
    );
    let fetched = app
        .write(
            "GET",
            &format!("/albums/{album}"),
            json!({}),
            Some("expired"),
        )
        .await;
    assert_eq!(
        fetched.status,
        StatusCode::UNAUTHORIZED,
        "the app's own request"
    );
}

/// The album page's selection sends the boxes ticked as its form's `ids`
/// fields: the cover takes one, and delete every one.
#[tokio::test]
async fn the_selection_sends_the_images_ticked() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30), &jpeg(30, 40)]).await;
    let (a, b) = (image_id(&done[0]), image_id(&done[1]));
    // A reload restores no ticks behind the script's back.
    let page = app.get(&format!("/albums/{album}")).await.text();
    let at = page.find("data-kit-selection").unwrap();
    let form = &page[page[..at].rfind("<form").unwrap()..];
    let form = &form[..form.find('>').unwrap()];
    assert!(form.contains("autocomplete=\"off\""), "{form}");
    let cover = format!("/albums/{album}/cover");
    let two = app
        .submit(&cover, &[("ids", a.as_str()), ("ids", b.as_str())], None)
        .await;
    assert!(two.text().contains("data: status 400"), "{}", two.text());
    let one = app.submit(&cover, &[("ids", b.as_str())], None).await;
    assert_eq!(one.status, StatusCode::OK, "{}", one.text());
    assert!(one.text().contains("dither-done"), "the choice ends");
    assert_eq!(
        app.state.db.album(&album).await.unwrap().unwrap().cover,
        Some(b.clone())
    );
    let deleted = app
        .submit(
            "/images/delete",
            &[("ids", a.as_str()), ("ids", b.as_str())],
            None,
        )
        .await;
    assert_eq!(deleted.status, StatusCode::OK);
    assert!(deleted.text().contains("dither-done"), "the choice ends");
    assert!(app.state.db.images(&album).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_picture_effect_is_reversible_and_leaves_the_file_alone() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(60, 40)]).await;
    let id = image_id(&done[0]);
    let url = paths::effect(&id);
    let file = paths::original(&id, "jpg");
    let original = app.get_anonymous(&file).await;
    assert_eq!(original.status, StatusCode::OK);
    assert_eq!(
        app.post(&url, json!({"effect":"unknown"})).await.status,
        StatusCode::BAD_REQUEST
    );
    assert!(
        !app.state
            .db
            .set_effect("bob", &id, Effect::Paper, Some(6), None)
            .await
            .unwrap()
    );
    for size in [1, 17] {
        assert_eq!(
            app.post(&url, json!({"effect":"st","dot_size":size}))
                .await
                .status,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        app.post(&url, json!({"effect":"st","dot_size":12}))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    for tweaks in [
        json!({"strength":101}),
        json!({"colour":-101}),
        json!({"pattern":"plaid"}),
    ] {
        assert_eq!(
            app.post(&url, json!({"effect":"st","tweaks":tweaks}))
                .await
                .status,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        app.post(&url, json!({"effect":"st","tweaks":{"screen":"tv"}}))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    let viewer = app.get(&format!("/images/{id}/view")).await.text();
    for &preset in Effect::ALL.iter().rev() {
        assert_eq!(
            app.post(&url, json!({"effect":preset})).await.status,
            StatusCode::NO_CONTENT
        );
        // Every effect has a button to choose it.
        assert!(
            viewer.contains(&format!("data-preset=\"{preset}\"")),
            "{preset}"
        );
        let filtered = preset != Effect::Original;
        for page in [paths::public_album(&album), paths::image_page(&id)] {
            let shown = app.get_anonymous(&page).await;
            assert_eq!(
                shown
                    .header("content-security-policy")
                    .contains("'wasm-unsafe-eval'"),
                filtered
            );
            // What a save leaves out stays as it was.
            let look = format!(
                r#"{{"effect":"{preset}","dot_size":12,"tweaks":{{"pattern":"own","strength":100,"brightness":0,"contrast":0,"colour":0,"screen":"tv"}}}}"#
            );
            assert!(
                shown.text().contains(&look.replace('"', "&#34;")),
                "{}",
                shown.text()
            );
            assert_eq!(shown.text().contains("/assets/effects.js"), filtered);
        }
        assert_eq!(app.get_anonymous(&file).await.body, original.body);
    }
}
