//! The public pages and the files behind them.

use super::*;
use crate::db::Target;

#[tokio::test]
async fn a_photo_is_shared_as_a_file_a_page_and_in_its_album() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(3000, 2000), &jpeg(40, 30)]).await;
    let id = photo_id(&done[0]);
    let photo = app.photo(&id).await.unwrap();
    let link = app.link(&id).await;
    let share = app.state.db.share(&link).await.unwrap().unwrap();
    let to = paths::Copies::Share(&share);

    let file = app.get(&format!("/{link}.jpg")).await;
    assert_eq!(file.status, StatusCode::OK);
    assert_eq!(file.header("content-type"), "image/jpeg");
    // The address people copy names no version, so it may come to give another.
    assert_eq!(file.header("cache-control"), "public, max-age=600");
    assert_eq!(file.header("x-content-type-options"), "nosniff");
    assert_eq!(file.header("cross-origin-resource-policy"), "cross-origin");
    assert!(file.header("content-security-policy").contains("sandbox"));
    assert!(image::load_from_memory(&file.body).is_ok());

    let thumb = app.get(&to.thumb(&photo)).await;
    assert_eq!(thumb.header("content-type"), "image/webp");
    let kept = "public, max-age=31536000, s-maxage=600, immutable";
    assert_eq!(thumb.header("cache-control"), kept);
    let display = app.get(&to.shown(&photo)).await;
    let shown = image::load_from_memory(&display.body).unwrap();
    assert_eq!((shown.width(), shown.height()), (2048, 1365));

    let page = app.get(&format!("/{link}")).await;
    assert_eq!(page.status, StatusCode::OK);
    let html = page.text();
    let image = format!(
        "<meta property=\"og:image\" content=\"http://app.test{}\">",
        to.preview(&photo)
    );
    assert!(html.contains(&image), "{html}");
    assert!(html.contains("<meta name=\"twitter:card\" content=\"summary_large_image\">"));
    assert!(html.contains("<meta property=\"og:image:type\" content=\"image/jpeg\">"));
    assert!(html.contains("<meta property=\"og:image:width\" content=\"1200\">"));
    assert!(html.contains("<meta property=\"og:image:height\" content=\"800\">"));

    let preview = app.get(&to.preview(&photo)).await;
    assert_eq!(preview.status, StatusCode::OK);
    assert_eq!(preview.header("content-type"), "image/jpeg");
    assert!(preview.body.len() <= crate::media::PREVIEW_BYTES);
    let shown = image::load_from_memory(&preview.body).unwrap();
    assert_eq!((shown.width(), shown.height()), (1200, 800));
    let other = app.get(&format!("/p/{link}/{id}.webp")).await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
    assert!(html.contains("<meta name=\"robots\" content=\"noindex, nofollow\">"));
    assert!(!html.contains("<script"), "public pages carry no script");
    let policy = page.header("content-security-policy");
    assert!(
        policy.contains("script-src 'none'"),
        "nor may they load any"
    );
    assert_eq!(page.header("x-robots-tag"), "noindex");

    let link = app.share(&album).await;
    let share = app.state.db.share(&link).await.unwrap().unwrap();
    let to = paths::Copies::Share(&share);
    let html = app.get(&format!("/a/{link}")).await.text();
    assert!(
        html.contains("<h1 class=\"normal-case\">trip</h1>"),
        "{html}"
    );
    let srcset = format!(
        "srcset=\"{} 2048w, {} 3000w\"",
        to.shown(&photo),
        to.full(&photo)
    );
    assert!(html.contains(&srcset), "{html}");
    assert!(html.contains("<meta property=\"og:title\" content=\"trip\">"));
    let page = app.get(&to.page(&photo)).await.text();
    let back = format!("href=\"{}\"", paths::shared_album_at(&link, &id));
    assert!(page.contains(&back), "{page}");
}

/// Private, an album's links answer nobody, whoever made it among them, and
/// public again they answer at the same addresses.
#[tokio::test]
async fn a_private_albums_links_answer_nobody() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = photo_id(&done[0]);
    let share = app.share(&album).await;
    let alone = app.link(&id).await;
    let uris = [
        format!("/a/{share}"),
        format!("/a/{share}/{id}"),
        format!("/a/{share}/{id}.jpg"),
        format!("/t/{share}/{id}.webp"),
        format!("/p/{share}/{id}.jpg"),
        format!("/w/{share}/{id}.png"),
    ];
    for (private, status) in [
        (false, StatusCode::OK),
        (true, StatusCode::NOT_FOUND),
        (false, StatusCode::OK),
    ] {
        let set = json!({ "private": private });
        let set = app.post(&format!("/albums/{album}/meta"), set).await;
        assert_eq!(set.status, StatusCode::NO_CONTENT);
        for uri in &uris {
            for reply in [app.get_anonymous(uri).await, app.get(uri).await] {
                assert_eq!(reply.status, status, "{uri}, private: {private}");
                if private {
                    // Nothing keeps it, or it would outlast the album's being
                    // private.
                    assert_eq!(reply.header("cache-control"), "no-store", "{uri}");
                }
            }
        }
        // One of its photos shared by itself is shared all the same.
        let own = app.get_anonymous(&format!("/{alone}.jpg")).await;
        assert_eq!(own.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn a_public_domain_of_its_own_serves_nothing_but_public_pages() {
    let app = app_with(|c| c.public_url = "https://pics.test".into()).await;
    let (album, done) = app.upload(&[&jpeg(40, 30)]).await;
    let id = photo_id(&done[0]);
    let share = app.share(&album).await;
    let page = format!("https://pics.test/a/{share}/{id}");
    assert_eq!(done[0].json()["photo"]["page"], page);
    let on_public = async |uri: &str| {
        let request = Request::get(uri).header(header::HOST, "pics.test");
        let cookie = format!("{SESSION_COOKIE}={}", app.cookie);
        let request = request.header(header::COOKIE, cookie);
        app.send(request.body(Body::empty()).unwrap()).await
    };
    for shown in [format!("/a/{share}"), format!("/a/{share}/{id}.jpg")] {
        assert_eq!(on_public(&shown).await.status, StatusCode::OK, "{shown}");
    }
    let file = app.state.db.files(app.dev.id, &id).await.unwrap().remove(0);
    for hidden in [
        format!("/albums/{album}"),
        format!("/photos/{id}/clean.jpg"),
        format!("/files/{}", file.id),
        "/library".into(),
        "/trash".into(),
        "/login".into(),
        "/api/library".into(),
        "/api/uploads/aaaaaaaaaa".into(),
    ] {
        let reply = on_public(&hidden).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{hidden}");
    }
    let front = on_public("/").await;
    assert_eq!(front.status, StatusCode::OK);
    let named = ["dither", "dïther"]
        .iter()
        .any(|n| front.text().contains(n));
    assert!(!named, "the public front page names nothing");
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
        crate::web::files::APPLE_APP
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
    let id = photo_id(&done[0]);
    let link = app.link(&id).await;
    let page = format!("/{link}");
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
    let stats = stats(&app, Target::Photo(id)).await;
    assert_eq!(stats.all.views, 6);
    assert_eq!(stats.all.visitors, 3);
}

#[tokio::test]
async fn views_are_counted_anonymously_and_go_with_their_photo() {
    let app = app().await;
    let (album, done) = app.upload(&[&jpeg(300, 200)]).await;
    let id = photo_id(&done[0]);
    let link = app.link(&id).await;
    let page = format!("/{link}");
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
    app.get_with(&format!("/p/{link}/{id}.jpg"), &whatsapp)
        .await;
    let owner = app.session("dev").await;
    app.get_as(&page, &owner).await;
    let part = app
        .get_with(
            &format!("/{link}.jpg"),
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
        &format!("/{link}.jpg"),
        &[
            (header::RANGE, "bytes=100-"),
            (forwarded.clone(), "192.0.2.1"),
        ],
    )
    .await;
    app.get_with(
        &format!("/{link}.jpg"),
        &[
            (header::REFERER, "http://app.test/a/x"),
            (forwarded.clone(), "192.0.2.1"),
        ],
    )
    .await;
    // Safari's probe before it plays, and a revalidation: neither a view,
    // and a revalidation not even a hit.
    app.get_with(
        &format!("/{link}.jpg"),
        &[
            (header::RANGE, "bytes=0-1"),
            (forwarded.clone(), "192.0.2.1"),
        ],
    )
    .await;
    let unchanged = app
        .get_with(
            &format!("/{link}.jpg"),
            &[(header::IF_NONE_MATCH, part.header("etag"))],
        )
        .await;
    assert_eq!(unchanged.status, StatusCode::NOT_MODIFIED);
    app.state.views.flush(&app.state.db, true).await;

    let of = Target::Photo(id.clone());
    let counted = stats(&app, of.clone()).await;
    // Three page views and the file asked for on its own.
    assert_eq!(counted.all.views, 4);
    // The range request carried no user agent: a visitor of its own.
    assert_eq!(counted.all.visitors, 3);
    assert_eq!(counted.recent, counted.all);
    assert_eq!(counted.shared, vec![("WhatsApp".to_string(), 1)]);
    assert_eq!(counted.referrers, vec![("forum.example".to_string(), 3)]);
    let whole = app.get(&format!("/{link}.jpg")).await.body.len() as i64;
    let original: (i64, i64) = app
        .state
        .db
        .run(|c| {
            let sql = "SELECT hits, bytes FROM views WHERE kind = 'original'";
            c.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?)))
        })
        .await
        .unwrap();
    // Two ranges that make the file once, the file whole, and the probe.
    assert_eq!(
        original,
        (4, 2 * whole + 2),
        "ranges count their own lengths"
    );

    let viewer = app.get(&format!("/photos/{id}/view")).await.text();
    assert!(viewer.contains("4 views"), "{viewer}");
    assert!(viewer.contains("forum.example 3"), "{viewer}");

    // Its album's link is counted for the album, and for the photo as well
    // where that is what was looked at.
    let share = app.share(&album).await;
    app.get_with(&format!("/a/{share}"), &from("192.0.2.1"))
        .await;
    let in_album = format!("/a/{share}/{id}");
    app.get_with(&in_album, &from("192.0.2.1")).await;
    app.state.views.flush(&app.state.db, true).await;
    let of_album = stats(&app, Target::Album(album.clone())).await;
    assert_eq!((of_album.all.views, of_album.all.visitors), (2, 1));
    assert_eq!(stats(&app, of.clone()).await.all.views, 5);

    // Counts gathered before a photo is deleted and written after it are
    // dropped, and what its own link counted goes with it.
    app.get_with(&page, &from("192.0.2.3")).await;
    let ids = json!({ "ids": [id] });
    for what in ["trash", "purge"] {
        let gone = app.post(&format!("/api/photos/{what}"), ids.clone()).await;
        assert_eq!(gone.json()["ids"], ids["ids"], "{}", gone.text());
    }
    app.state.views.flush(&app.state.db, true).await;
    let left = stats(&app, of).await;
    assert!(left.shared.is_empty(), "{left:?}");
    assert_eq!(left.all.views, 1, "what its album's link counted");
}

/// Everything counted of `of`, as its owner is told.
async fn stats(app: &App, of: Target) -> crate::views::Stats {
    app.state.db.view_stats(app.dev.id, of, 0).await.unwrap()
}

#[tokio::test]
async fn hearts_require_an_opted_in_public_album_and_a_marked_same_origin_post() {
    let app = app_with(|c| c.public_url = "https://pics.test".into()).await;
    let (album, _) = app.upload(&[&jpeg(40, 30)]).await;
    let share = app.share(&album).await;
    let uri = paths::heart(&share);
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
    let change = || app.state.db.change(app.dev.id, &app.dev.library);
    let before = change().await.unwrap();
    assert_eq!(send().await.json(), json!(1));
    assert_ne!(change().await.unwrap(), before);
    let detail = app.get(&paths::api_album(&album)).await.json();
    assert_eq!(detail["album"]["hearts"], 1);
    assert_eq!(detail["album"]["accepts_hearts"], true);
    let page = app.get_anonymous(&paths::shared_album(&share)).await;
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
    let album = app.state.db.album(app.dev.id, &album).await.unwrap();
    assert_eq!(album.unwrap().hearts, 1);
}
