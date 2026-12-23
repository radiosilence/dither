//! The public pages and the files behind them.

use super::*;

#[tokio::test]
async fn an_upload_is_served_as_a_file_a_page_and_an_album() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(3000, 2000)]).await;
    let id = image_id(&done[0]);

    let file = app.get(&format!("/{id}.jpg")).await;
    assert_eq!(file.status, StatusCode::OK);
    assert_eq!(file.header("content-type"), "image/jpeg");
    assert_eq!(
        file.header("cache-control"),
        "public, max-age=31536000, s-maxage=600, immutable"
    );
    assert_eq!(file.header("x-content-type-options"), "nosniff");
    assert_eq!(file.header("cross-origin-resource-policy"), "cross-origin");
    assert!(file.header("content-security-policy").contains("sandbox"));
    assert!(image::load_from_memory(&file.body).is_ok());

    let thumb = app.get(&format!("/t/{id}.webp")).await;
    assert_eq!(thumb.header("content-type"), "image/webp");
    let display = app.get(&format!("/d/{id}.webp")).await;
    let shown = image::load_from_memory(&display.body).unwrap();
    assert_eq!((shown.width(), shown.height()), (2048, 1365));

    let page = app.get(&format!("/{id}")).await;
    assert_eq!(page.status, StatusCode::OK);
    let html = page.text();
    assert!(
        html.contains(&format!(
            "<meta property=\"og:image\" content=\"http://app.test/p/{id}.jpg\">"
        )),
        "{html}"
    );
    assert!(html.contains("<meta name=\"twitter:card\" content=\"summary_large_image\">"));
    assert!(html.contains("<meta property=\"og:image:type\" content=\"image/jpeg\">"));
    assert!(html.contains("<meta property=\"og:image:width\" content=\"1200\">"));
    assert!(html.contains("<meta property=\"og:image:height\" content=\"800\">"));

    let preview = app.get(&format!("/p/{id}.jpg")).await;
    assert_eq!(preview.status, StatusCode::OK);
    assert_eq!(preview.header("content-type"), "image/jpeg");
    assert!(preview.body.len() <= crate::media::PREVIEW_BYTES);
    let shown = image::load_from_memory(&preview.body).unwrap();
    assert_eq!((shown.width(), shown.height()), (1200, 800));
    assert_eq!(
        app.state
            .store
            .read(&store::key(Variant::Preview, &id))
            .await
            .unwrap()
            .as_deref(),
        Some(&preview.body[..])
    );
    assert_eq!(
        app.get(&format!("/p/{id}.webp")).await.status,
        StatusCode::NOT_FOUND
    );
    assert!(html.contains("<meta name=\"robots\" content=\"noindex, nofollow\">"));
    assert!(!html.contains("<script"), "public pages carry no script");
    assert!(
        page.header("content-security-policy")
            .contains("script-src 'none'"),
        "nor may they load any"
    );
    assert_eq!(page.header("x-robots-tag"), "noindex");

    let album_page = app.get(&format!("/a/{album}")).await;
    let html = album_page.text();
    assert!(
        html.contains("<h1 class=\"normal-case\">trip</h1>"),
        "{html}"
    );
    assert!(
        html.contains(&format!("srcset=\"/d/{id}.webp 2048w, /{id}.jpg 3000w\"")),
        "{html}"
    );
    assert!(html.contains("<meta property=\"og:title\" content=\"trip\">"));
}

#[tokio::test]
async fn a_private_album_is_its_owners_alone() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = image_id(&done[0]);
    let set = app
        .post(&format!("/albums/{album}/meta"), json!({ "private": true }))
        .await;
    assert_eq!(set.status, StatusCode::NO_CONTENT);

    let stranger = app.session("bob").await;
    for uri in [
        format!("/a/{album}"),
        format!("/{id}"),
        format!("/{id}.jpg"),
        format!("/t/{id}.webp"),
    ] {
        let missing = app.get_as(&uri, &stranger).await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND, "{uri}");
        // A shared cache keeping it would show the owner the same.
        assert_eq!(missing.header("cache-control"), "no-store", "{uri}");
    }
    // The owner sees it, uncached.
    let mine = app.get(&format!("/{id}.jpg")).await;
    assert_eq!(mine.status, StatusCode::OK);
    assert_eq!(mine.header("cache-control"), "private, no-store");
}

#[tokio::test]
async fn a_public_domain_of_its_own_serves_nothing_but_public_pages() {
    let app = app_with(|c| c.public_url = "https://pics.test".into()).await;
    let (album, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = image_id(&done[0]);
    assert_eq!(
        done[0].json()["image"]["page"],
        format!("https://pics.test/{id}")
    );
    let on_public = |uri: String| {
        Request::get(uri)
            .header(header::HOST, "pics.test")
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        app.send(on_public(format!("/a/{album}"))).await.status,
        StatusCode::OK
    );
    assert_eq!(
        app.send(on_public(format!("/{id}.jpg"))).await.status,
        StatusCode::OK
    );
    for hidden in [
        format!("/albums/{album}"),
        "/login".into(),
        "/api/uploads/aaaaaaaaaa".into(),
    ] {
        assert_eq!(
            app.send(on_public(hidden.clone())).await.status,
            StatusCode::NOT_FOUND,
            "{hidden}"
        );
    }
    let front = app.send(on_public("/".into())).await;
    assert_eq!(front.status, StatusCode::OK);
    assert!(
        !["dither", "dïther"]
            .iter()
            .any(|name| front.text().contains(name)),
        "the public front page names nothing"
    );
    // A private album is never shown there, even to its owner.
    app.post(&format!("/albums/{album}/meta"), json!({ "private": true }))
        .await;
    assert_eq!(
        app.send(on_public(format!("/a/{album}"))).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn crawlers_are_welcome_and_the_probe_answers() {
    let app = app().await;
    assert!(app.get("/robots.txt").await.text().contains("Allow: /"));
    assert_eq!(app.get("/healthz").await.text(), "ok");
    // The app's sign-in is offered this site's saved passwords.
    let association = app.get(crate::web::paths::APPLE_APP_SITE_ASSOCIATION).await;
    assert_eq!(association.header("content-type"), "application/json");
    let body: serde_json::Value = serde_json::from_str(&association.text()).unwrap();
    assert_eq!(
        body["webcredentials"]["apps"][0],
        crate::web::public::files::APPLE_APP
    );
    let css = app.get(&crate::web::assets::css_url()).await;
    assert_eq!(
        css.header("cache-control"),
        "public, max-age=31536000, immutable"
    );
}

#[tokio::test]
async fn a_cdn_in_front_names_the_visitor() {
    let app = app_with(|c| {
        c.trusted_proxies = vec!["198.51.100.0/24".parse().unwrap()];
        c.address_header = Some(header::HeaderName::from_static("cf-connecting-ip"));
    })
    .await;
    let (_, done) = app.upload(&[&jpeg(300, 200)]).await;
    let id = image_id(&done[0]);
    let page = format!("/{id}");
    let forwarded = header::HeaderName::from_static("x-forwarded-for");
    let client = header::HeaderName::from_static("cf-connecting-ip");
    // One visitor through two of the CDN's edges, by its header and by its
    // `X-Forwarded-For` (once forging an earlier entry); another through the
    // first edge; and one that skipped the CDN, claiming other addresses.
    for (chain, claimed) in [
        ("198.51.100.1", Some("192.0.2.1")),
        ("198.51.100.2", Some("192.0.2.1")),
        ("192.0.2.9, 192.0.2.1, 198.51.100.2", None),
        ("198.51.100.1", Some("192.0.2.2")),
        ("203.0.113.7", Some("192.0.2.3")),
        ("192.0.2.4, 203.0.113.7", Some("192.0.2.5")),
    ] {
        let mut headers = vec![
            (header::USER_AGENT, "a browser"),
            (forwarded.clone(), chain),
        ];
        if let Some(address) = claimed {
            headers.push((client.clone(), address));
        }
        app.get_with(&page, &headers).await;
    }
    app.state.views.flush(&app.state.db, true).await;
    let stats = app.state.db.view_stats(&id, 0).await.unwrap();
    assert_eq!(stats.all.views, 6);
    assert_eq!(stats.all.visitors, 3);
}

#[tokio::test]
async fn views_are_counted_anonymously_and_go_with_their_image() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(300, 200)]).await;
    let id = image_id(&done[0]);
    let page = format!("/{id}");
    let forwarded = header::HeaderName::from_static("x-forwarded-for");
    let from = |address| {
        [
            (header::USER_AGENT, "a browser"),
            (forwarded.clone(), address),
            (header::REFERER, "https://forum.example/t/1?page=2"),
        ]
    };
    // One visitor twice, behind a proxy that appends their address; another
    // once; a link preview; and the owner, who is not counted.
    app.get_with(&page, &from("10.0.0.9, 192.0.2.1")).await;
    // The last of several header lines is the proxy's.
    app.get_with(
        &page,
        &[
            (header::USER_AGENT, "a browser"),
            (forwarded.clone(), "192.0.2.9"),
            (forwarded.clone(), "192.0.2.1"),
            (header::REFERER, "https://forum.example/t/1?page=2"),
        ],
    )
    .await;
    // A HEAD carries nothing and counts for nothing.
    app.send(
        Request::head(&page)
            .header(header::HOST, "app.test")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    app.get_with(&page, &from("192.0.2.2")).await;
    // A link preview: the page once, as a share, and its picture.
    let whatsapp = [(header::USER_AGENT, "WhatsApp/2.24")];
    app.get_with(&page, &whatsapp).await;
    app.get_with(&format!("/p/{id}.jpg"), &whatsapp).await;
    let owner = app.session("dev").await;
    app.get_as(&page, &owner).await;
    let part = app
        .get_with(
            &format!("/{id}.jpg"),
            &[
                (header::RANGE, "bytes=0-99"),
                (forwarded.clone(), "192.0.2.1"),
            ],
        )
        .await;
    assert_eq!(part.status, StatusCode::PARTIAL_CONTENT);
    // The rest of that file, and the file as one of dither's pages asks for
    // it: neither is a view of its own.
    app.get_with(
        &format!("/{id}.jpg"),
        &[
            (header::RANGE, "bytes=100-"),
            (forwarded.clone(), "192.0.2.1"),
        ],
    )
    .await;
    app.get_with(
        &format!("/{id}.jpg"),
        &[
            (header::REFERER, "http://app.test/a/x"),
            (forwarded.clone(), "192.0.2.1"),
        ],
    )
    .await;
    // Safari's probe before it plays, and a revalidation: neither a view,
    // and a revalidation not even a hit.
    app.get_with(
        &format!("/{id}.jpg"),
        &[
            (header::RANGE, "bytes=0-1"),
            (forwarded.clone(), "192.0.2.1"),
        ],
    )
    .await;
    let unchanged = app
        .get_with(
            &format!("/{id}.jpg"),
            &[(header::IF_NONE_MATCH, part.header("etag"))],
        )
        .await;
    assert_eq!(unchanged.status, StatusCode::NOT_MODIFIED);
    app.state.views.flush(&app.state.db, true).await;

    let stats = app.state.db.view_stats(&id, 0).await.unwrap();
    // Three page views and the file asked for on its own.
    assert_eq!(stats.all.views, 4);
    // The range request carried no user agent: a visitor of its own.
    assert_eq!(stats.all.visitors, 3);
    assert_eq!(stats.recent, stats.all);
    assert_eq!(stats.shared, vec![("WhatsApp".to_string(), 1)]);
    assert_eq!(stats.referrers, vec![("forum.example".to_string(), 3)]);
    let album_stats = app.state.db.view_stats(&album, 0).await.unwrap();
    assert_eq!(album_stats.all, stats.all);
    let (image, _) = app.state.db.image(&id).await.unwrap().unwrap();
    let original: (i64, i64) = app
        .state
        .db
        .run({
            let id = id.clone();
            move |c| {
                c.query_row(
                    "SELECT hits, bytes FROM views WHERE target = ?1 AND kind = 'original'",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            }
        })
        .await
        .unwrap();
    // Two ranges that make the file once, the file whole, and the probe.
    assert_eq!(
        original,
        (4, 2 * image.bytes as i64 + 2),
        "ranges count their own lengths"
    );

    let viewer = app.get(&format!("/images/{id}/view")).await.text();
    assert!(viewer.contains("4 views"), "{viewer}");
    assert!(viewer.contains("forum.example 3"), "{viewer}");

    // An album's totals are its images' as they are now.
    let moved = app
        .submit(
            "/images/move",
            &[("ids", id.as_str()), ("to", ""), ("title", "elsewhere")],
            None,
        )
        .await;
    let to = moved_to(&moved);
    assert_eq!(
        app.state.db.view_stats(&album, 0).await.unwrap().all.views,
        0
    );
    assert_eq!(app.state.db.view_stats(&to, 0).await.unwrap().all.views, 4);

    // Counts gathered before a delete and written after it are dropped.
    app.get_with(&page, &from("192.0.2.3")).await;
    let gone = app.post(&format!("/images/{id}/delete"), json!({})).await;
    assert!(gone.status.is_success(), "{}", gone.text());
    app.state.views.flush(&app.state.db, true).await;
    let stats = app.state.db.view_stats(&id, 0).await.unwrap();
    assert_eq!(stats, crate::views::Stats::default());
}

#[tokio::test]
async fn hearts_require_an_opted_in_public_album_and_a_marked_same_origin_post() {
    let app = app_with(|c| c.public_url = "https://pics.test".into()).await;
    let (album, _) = app.upload(&[&jpeg(40, 30)]).await;
    let uri = paths::heart(&album);
    let meta = paths::album_meta(&album);
    let request = |origin: &str| {
        Request::post(&uri)
            .header(header::HOST, "pics.test")
            .header(header::ORIGIN, origin)
            .header("x-dither", "1")
            .body(Body::empty())
            .unwrap()
    };
    let send = || app.send(request("https://pics.test"));
    assert_eq!(send().await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.post(&meta, json!({"accepts_hearts":true})).await.status,
        StatusCode::NO_CONTENT
    );
    let mut unmarked = request("https://pics.test");
    unmarked.headers_mut().remove("x-dither");
    assert_eq!(app.send(unmarked).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        app.send(request("https://elsewhere.test")).await.status,
        StatusCode::NOT_FOUND
    );
    let before = app.state.db.seen("dev");
    assert_eq!(send().await.json(), json!(1));
    assert_ne!(app.state.db.seen("dev"), before);
    let detail = app.get(&paths::api_album(&album)).await.json();
    assert_eq!(detail["album"]["hearts"], 1);
    assert_eq!(detail["album"]["accepts_hearts"], true);
    let page = app.get_anonymous(&paths::public_album(&album)).await;
    assert!(page.text().contains("data-heart="));
    assert!(page.header("cache-control").contains("no-store"));
    assert!(
        page.header("content-security-policy")
            .contains("connect-src 'self'")
    );
    app.post(&meta, json!({"private":true})).await;
    assert_eq!(send().await.status, StatusCode::NOT_FOUND);
    app.post(&meta, json!({"private":false,"accepts_hearts":false}))
        .await;
    assert_eq!(send().await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.state.db.album(&album).await.unwrap().unwrap().hearts, 1);
}
