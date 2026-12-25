//! An album as its owner edits it.

use super::*;

#[tokio::test]
async fn nobody_reaches_someone_elses_album() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = photo_id(&done[0]);
    let share = app.share(&album).await;
    let bob = app.session("bob").await;
    // Its editor is not bob's: he is sent to the page anyone with its link sees.
    let editor = app.get_as(&format!("/albums/{album}"), &bob).await;
    assert_eq!(editor.status, StatusCode::SEE_OTHER);
    let public = format!("http://app.test/a/{share}");
    assert_eq!(editor.header("location"), public);
    for (uri, body) in [
        (format!("/albums/{album}/meta"), json!({ "title": "mine" })),
        (format!("/albums/{album}/order"), json!({ "ids": [id] })),
        (format!("/albums/{album}/cover/{id}"), json!({})),
        (format!("/albums/{album}/delete"), json!({})),
        (format!("/albums/{album}/shares"), json!({})),
        (
            format!("/shares/{share}/gives"),
            json!({ "originals": true }),
        ),
        (format!("/shares/{share}/end"), json!({})),
        (
            "/api/uploads".into(),
            json!({ "album": album, "files": [{ "name": "x", "size": 1 }] }),
        ),
    ] {
        let reply = app.write("POST", &uri, body, Some(&bob)).await;
        let text = reply.text();
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{uri}: {text}");
    }
    let taken = [("ids", id.as_str()), ("to", ""), ("title", "stolen")];
    let taken = app.submit("/photos/move", &taken, Some(&bob)).await;
    assert!(taken.text().contains("Added 0 photos."), "{}", taken.text());
    for uri in [
        format!("/albums/{album}/remove/{id}"),
        format!("/photos/{id}/trash"),
    ] {
        let reply = app.write("POST", &uri, json!({}), Some(&bob)).await;
        assert_eq!(reply.status, StatusCode::OK, "{uri}");
    }
    // Everything is still where it was.
    assert_eq!(app.listed(&album).await, std::slice::from_ref(&id));
    let file = app.get_anonymous(&format!("/a/{share}/{id}.jpg")).await;
    assert_eq!(file.status, StatusCode::OK);
    let kept = app.state.db.album(app.dev.id, &album).await.unwrap();
    assert_eq!(kept.unwrap().title, "trip");
    let share = app.state.db.share(&share).await.unwrap().unwrap();
    assert!(!share.metadata && !share.originals);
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
async fn deleting_an_album_leaves_its_photos_in_the_library() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30), &jpeg(30, 40)]).await;
    let ids: Vec<String> = done.iter().map(photo_id).collect();
    let share = app.share(&album).await;
    let file = format!("/a/{share}/{}.jpg", ids[0]);
    assert_eq!(app.get_anonymous(&file).await.status, StatusCode::OK);
    let deleted = app
        .post(&format!("/albums/{album}/delete"), json!({}))
        .await;
    // The page it was asked on is gone, so the browser goes to the albums.
    assert_eq!(deleted.status, StatusCode::SEE_OTHER);
    assert_eq!(deleted.header("location"), "/");
    // Its links open for nobody, and its photos are where they were.
    for uri in [&file, &format!("/a/{share}")] {
        assert_eq!(app.get(uri).await.status, StatusCode::NOT_FOUND);
    }
    let library = app.get("/library").await.text();
    for id in &ids {
        assert!(library.contains(&format!("data-id=\"{id}\"")), "{library}");
        let mine = app.get(&format!("/photos/{id}/clean.jpg")).await;
        assert_eq!(mine.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn photos_reorder_move_and_take_captions() {
    let app = app().await;
    let files = [&jpeg(40, 30)[..], &jpeg(30, 40), &jpeg(20, 20)];
    let (album, done) = app.upload(&files).await;
    let ids: Vec<String> = done.iter().map(photo_id).collect();
    let order = json!({ "ids": [ids[2], ids[0]] });
    let order = app.post(&format!("/albums/{album}/order"), order).await;
    assert_eq!(order.status, StatusCode::NO_CONTENT);
    let expected = [&ids[2], &ids[0], &ids[1]].map(Clone::clone);
    assert_eq!(app.listed(&album).await, expected);

    let caption = json!({ "caption": "the first one\nwith a second line" });
    app.post(&format!("/photos/{}/caption", ids[0]), caption)
        .await;
    let share = app.share(&album).await;
    let page = app.get(&format!("/a/{share}")).await.text();
    assert!(page.contains("the first one\nwith a second line"));
    let said = "<meta property=\"og:description\" content=\"the first one\">";
    assert!(page.contains(said), "{page}");

    let to = |album: &str, more: &[(&'static str, &'static str)]| {
        let mut form = vec![
            ("ids", ids[1].clone()),
            ("to", String::new()),
            ("from", album.to_string()),
        ];
        form.extend(more.iter().map(|(k, v)| (*k, v.to_string())));
        form
    };
    // Kept where it is as well, then moved.
    for (more, says, left) in [
        (
            &[("title", "best"), ("keep", "true")][..],
            "Added 1 photo.",
            3,
        ),
        (&[("title", "elsewhere")][..], "Moved 1 photo.", 2),
    ] {
        let form = to(&album, more);
        let form: Vec<_> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let moved = app.submit("/photos/move", &form, None).await;
        assert!(moved.text().contains(says), "{}", moved.text());
        let made = moved_to(&moved);
        assert_eq!(app.listed(&made).await, [ids[1].clone()]);
        let made = app.state.db.album(app.dev.id, &made).await.unwrap();
        assert_eq!(made.unwrap().title, more[0].1);
        assert_eq!(app.listed(&album).await.len(), left);
    }
    // Taken out of an album, it is in the library and the other albums still.
    let remove = format!("/albums/{album}/remove/{}", ids[0]);
    let removed = app.post(&remove, json!({})).await;
    assert!(removed.text().contains("dither-gone"), "{}", removed.text());
    assert_eq!(app.listed(&album).await, [ids[2].clone()]);
    assert!(app.photo(&ids[0]).await.unwrap().trashed_at.is_none());
}

#[tokio::test]
async fn the_app_pages_draw_and_carry_their_policy() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = photo_id(&done[0]);
    let share = app.share(&album).await;
    let albums = app.get("/").await;
    assert_eq!(albums.status, StatusCode::OK);
    let link = format!("href=\"/albums/{album}\"");
    assert!(albums.text().contains(&link));
    let csp = albums.header("content-security-policy");
    assert!(
        csp.contains("frame-ancestors 'none'") && !csp.contains("unsafe-inline"),
        "{csp}"
    );
    assert_eq!(albums.header("x-frame-options"), "DENY");

    let page = app.get(&format!("/albums/{album}")).await.text();
    assert!(page.contains(&format!("data-id=\"{id}\"")));
    assert!(page.contains(&format!("http://app.test/a/{share}")));
    // The signed-in pages say what they run; the public ones do not.
    let version = format!("dïther {}", env!("CARGO_PKG_VERSION"));
    assert!(page.contains(&version));
    let public = app.get(&format!("/a/{share}")).await.text();
    assert!(!public.contains(&version));

    let viewer = format!("/photos/{id}/view?album={album}");
    let html = app.get(&viewer).await.text();
    assert!(html.contains("id=\"viewer-body\""));
    // Each photo's caption is its own element, so the next one's does not
    // inherit what was typed into this one's.
    assert!(html.contains(&format!("id=\"caption-{id}\"")), "{html}");
    let snippet = format!("[img]http://app.test/a/{share}/{id}.jpg[/img]");
    assert!(html.contains(&snippet), "{html}");
}

#[tokio::test]
async fn an_albums_app_address_sends_anyone_but_its_owner_to_its_link() {
    let app = app().await;
    let (album, _) = app.upload(&[&jpeg(64, 48)]).await;
    let share = app.share(&album).await;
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
        format!("http://app.test/a/{share}")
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
async fn the_selection_sends_the_photos_ticked() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30), &jpeg(30, 40)]).await;
    let (a, b) = (photo_id(&done[0]), photo_id(&done[1]));
    // A reload restores no ticks behind the script's back.
    let page = app.get(&format!("/albums/{album}")).await.text();
    let at = page.find("data-kit-selection").unwrap();
    let form = &page[page[..at].rfind("<form").unwrap()..];
    let form = &form[..form.find('>').unwrap()];
    assert!(form.contains("autocomplete=\"off\""), "{form}");
    let cover = format!("/albums/{album}/cover");
    let both = [("ids", a.as_str()), ("ids", b.as_str())];
    let two = app.submit(&cover, &both, None).await;
    assert!(two.text().contains("data: status 400"), "{}", two.text());
    let one = app.submit(&cover, &both[1..], None).await;
    assert_eq!(one.status, StatusCode::OK, "{}", one.text());
    assert!(one.text().contains("dither-done"), "the choice ends");
    let now = app.state.db.album(app.dev.id, &album).await.unwrap();
    assert_eq!(now.unwrap().cover, Some(b.clone()));
    let removed = format!("/albums/{album}/remove");
    let removed = app.submit(&removed, &both[..1], None).await;
    assert!(removed.text().contains("dither-done"), "the choice ends");
    assert_eq!(app.listed(&album).await, std::slice::from_ref(&b));
    let deleted = app.submit("/photos/trash", &both, None).await;
    assert!(deleted.text().contains("dither-done"), "the choice ends");
    assert!(app.listed(&album).await.is_empty());
    let trash = app.get("/trash").await.text();
    assert!(trash.contains(&a) && trash.contains(&b), "{trash}");
}

#[tokio::test]
async fn a_picture_effect_is_reversible_and_leaves_the_file_alone() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(60, 40)]).await;
    let id = photo_id(&done[0]);
    let url = paths::effect(&id);
    let share = app.share(&album).await;
    let file = format!("/a/{share}/{id}.jpg");
    let original = app.get_anonymous(&file).await;
    assert_eq!(original.status, StatusCode::OK);
    assert_eq!(
        app.post(&url, json!({"effect":"unknown"})).await.status,
        StatusCode::BAD_REQUEST
    );
    let bob = app.session("bob").await;
    let theirs = app.write("POST", &url, json!({"effect":"st"}), Some(&bob));
    assert_eq!(theirs.await.status, StatusCode::NOT_FOUND);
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
    let viewer = app.get(&format!("/photos/{id}/view")).await.text();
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
        for page in [
            paths::shared_album(&share),
            paths::shared_in_album(&share, &id),
        ] {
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
