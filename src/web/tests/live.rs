//! What an open page is sent as things change.

use std::time::{Duration, Instant};

use super::*;
use crate::db::{Made, Target, tests as shared};

/// The stream the page at `uri` opens, having last been sent the version `seen`.
async fn open(app: &App, uri: &str, seen: &str) -> Body {
    let request = Request::get(uri)
        .header(header::HOST, "app.test")
        .header(header::COOKIE, format!("{SESSION_COOKIE}={}", app.cookie))
        .header("datastar-request", "true")
        .header("last-event-id", seen)
        .body(Body::empty())
        .unwrap();
    let answer = app.router.clone().oneshot(request).await.unwrap();
    assert_eq!(answer.headers()["content-type"], "text/event-stream");
    answer.into_body()
}

/// What is sent next: all the events of one change, the last of which has the version. None once the stream has ended.
async fn sent(stream: &mut Body) -> Option<String> {
    let mut text = String::new();
    while !text.contains("\nid: ") {
        let frame = stream.frame().await?.unwrap();
        text.push_str(std::str::from_utf8(&frame.into_data().unwrap()).unwrap());
    }
    Some(text)
}

/// What the page at `uri` is sent when it opens its stream having last been
/// sent the version `seen`, read for a moment, since a stream never ends by
/// itself, while `meanwhile` happens.
async fn stream(app: &App, uri: &str, seen: &str, meanwhile: impl Future<Output = ()>) -> String {
    let mut stream = open(app, uri, seen).await;
    meanwhile.await;
    let mut all = String::new();
    let ends = tokio::time::Instant::now() + Duration::from_millis(900);
    while let Ok(Some(text)) = tokio::time::timeout_at(ends, sent(&mut stream)).await {
        all.push_str(&text);
    }
    all
}

/// The version of a page its first event was marked with.
fn version(sent: &str) -> &str {
    let id = sent.lines().find_map(|line| line.strip_prefix("id: "));
    id.unwrap_or_else(|| panic!("no id in {sent}"))
}

/// A stream reopens often: a page that is as it was is sent nothing, and one
/// that has missed something is sent whole.
#[tokio::test]
async fn an_open_page_is_sent_only_what_it_lacks() {
    let app = app().await;
    let (album, _) = app.upload(&[&jpeg(40, 30)]).await;
    for uri in ["/", &format!("/albums/{album}")] {
        let behind = stream(&app, uri, "another", async {}).await;
        assert!(behind.contains(&album), "{behind}");
        // Somebody looking at the album is no change to its owner's page.
        let share = app.share(&album).await;
        app.get_with(&format!("/a/{share}"), &[(header::USER_AGENT, "a browser")])
            .await;
        app.state.views.flush(&app.state.db, true).await;
        let of = Target::Album(album.clone());
        let stats = app.state.db.view_stats(app.dev.id, of, 0).await;
        assert_ne!(stats.unwrap().all.views, 0);
        let same = stream(&app, uri, version(&behind), async {}).await;
        assert!(!same.contains("datastar-patch-elements"), "{same}");
    }
}

/// A photo that lands is sent by itself, without the tiles already there.
#[tokio::test]
async fn a_photo_that_lands_is_sent_alone() {
    let app = app().await;
    let (album, first) = app.upload(&[&jpeg(40, 30)]).await;
    let uri = format!("/albums/{album}");
    let whole = stream(&app, &uri, "another", async {}).await;
    let mut second = String::new();
    let sent = stream(&app, &uri, version(&whole), async {
        second = photo_id(&app.upload_to(&album, &[&jpeg(30, 40)]).await[0]);
    })
    .await;
    assert!(sent.contains(&format!("id=\"tile-{second}\"")), "{sent}");
    let there = format!("data-id=\"{}\"", photo_id(&first[0]));
    assert!(!sent.contains(&there), "{sent}");
}

/// Of an album's photos, the one that changed is the one read and sent, and a
/// video's progress is sent by itself. What else has changed was not told of,
/// so it would show only if it were read.
#[tokio::test]
async fn a_change_to_one_photo_reads_and_sends_that_one() {
    let app = app().await;
    let (album, images) = app
        .upload(&[&jpeg(40, 30), &jpeg(30, 40), &jpeg(40, 40)])
        .await;
    let (video, job) = held(&app, &album, "a.mp4", 1).await.remove(0);
    let mut stream = open(&app, &format!("/albums/{album}"), "another").await;
    sent(&mut stream).await.unwrap();
    let path = app.state.config.state_dir.join("dither.db");
    let database = rusqlite::Connection::open(path).unwrap();
    database
        .execute_batch("UPDATE photos SET name = 'unread'; UPDATE albums SET hearts = 9")
        .unwrap();

    let second = photo_id(&images[1]);
    let caption = json!({ "caption": "a caption" });
    app.post(&format!("/photos/{second}/caption"), caption)
        .await;
    let change = sent(&mut stream).await.unwrap();
    assert!(change.contains("a caption"), "{change}");
    assert_eq!(change.matches("id=\"tile-").count(), 1, "{change}");
    assert!(
        !change.contains("unread") && !change.contains('♥'),
        "{change}"
    );

    let jobs = &app.state.uploads.jobs;
    let held = jobs.renew("w", &job, Some(400)).await.unwrap();
    assert!(held.is_some());
    let change = sent(&mut stream).await.unwrap();
    assert!(change.contains(&format!("id=\"vp-{video}\"")), "{change}");
    assert!(change.contains("value=\"400\""), "{change}");
    assert!(!change.contains("tile"), "{change}");
}

/// A page has the first of a long list, says how long the whole is, and leads to more of it.
#[tokio::test]
async fn a_long_list_is_drawn_from_its_start() {
    let app = app().await;
    let album = app.new_album().await;
    let photos = held(&app, &album, "a.jpg", 120).await;
    let drawn = async |uri: &str, each: &str| {
        let page = app.get(uri).await.text();
        let more = page.split_once("\" data-visit=\"more\"").map(|(to, _)| {
            let (_, href) = to.rsplit_once("href=\"").unwrap();
            href.to_owned()
        });
        (page.matches(each).count(), more, page)
    };
    let uri = format!("/albums/{album}");
    let tile = "id=\"tile-";
    let (tiles, more, _) = drawn(&uri, tile).await;
    assert_eq!((tiles, more), (120, None));
    // One that comes after the last drawn has the page lead to it.
    let mut stream = open(&app, &uri, "another").await;
    sent(&mut stream).await.unwrap();
    let (last, _) = held(&app, &album, "a.jpg", 1).await.remove(0);
    let mut change = String::new();
    while !change.contains("more-photos") {
        change.push_str(&sent(&mut stream).await.unwrap());
    }
    assert!(
        !change.contains(&last) && !change.contains(&photos[0].0),
        "{change}"
    );
    let further = format!("{uri}?shown=240");
    let (tiles, more, _) = drawn(&uri, tile).await;
    assert_eq!((tiles, more.as_ref()), (120, Some(&further)));
    let (tiles, more, page) = drawn(&further, tile).await;
    assert_eq!((tiles, more), (121, None));
    assert!(page.contains(&last));
}

/// Albums opens on the first of them and brings the rest by itself. What is
/// in the rest follows nothing, so the link to it is sent whenever any album
/// changes, and is another once it is.
#[tokio::test]
async fn the_rest_of_the_albums_comes_by_itself() {
    let app = app().await;
    let db = &app.state.db;
    for _ in 0..61 {
        shared::album(db, &app.dev, "").await;
    }
    let page = app.get("/").await.text();
    assert_eq!(page.matches("id=\"album-").count(), 60);
    assert!(page.contains("href=\"/?whole=true\""), "{page}");
    assert!(page.contains("all 61 albums"), "{page}");

    let whole = app.get("/?whole=true").await.text();
    assert_eq!(whole.matches("id=\"album-").count(), 61);
    assert!(!whole.contains("all-albums"), "{whole}");
    let (_, rest) = whole.split_once("id=\"rest\"").unwrap();
    let mut cards = rest.split("id=\"album-").skip(1);
    let (last, _) = cards.next().unwrap().split_once('"').unwrap();
    assert!(cards.next().is_none(), "{rest}");
    assert!(!page.contains(last), "{page}");

    let mut stream = open(&app, "/", "another").await;
    sent(&mut stream).await.unwrap();
    let title = json!({ "title": "renamed" });
    app.post(&format!("/albums/{last}/meta"), title).await;
    let change = sent(&mut stream).await.unwrap();
    assert!(change.contains("id=\"all-albums\""), "{change}");
    let latest = db.change(app.dev.id, &app.dev.library).await;
    let latest = latest.unwrap().unwrap().to_string();
    assert!(change.contains(&latest), "{change}");
    assert!(!change.contains("id=\"album-"), "{change}");
}

/// Of a library's albums, the one that changed is the one read and sent.
#[tokio::test]
async fn a_change_to_one_album_reads_and_sends_that_one() {
    let app = app().await;
    let db = &app.state.db;
    let first = shared::album(db, &app.dev, "first").await.id;
    shared::album(db, &app.dev, "second").await;
    let mut stream = open(&app, "/", "another").await;
    sent(&mut stream).await.unwrap();
    let database = rusqlite::Connection::open(app.state.config.state_dir.join("dither.db"));
    database
        .unwrap()
        .execute(
            "UPDATE albums SET title = 'unread' WHERE id != ?1",
            [&first],
        )
        .unwrap();
    let title = json!({ "title": "renamed" });
    app.post(&format!("/albums/{first}/meta"), title).await;
    let change = sent(&mut stream).await.unwrap();
    assert!(change.contains("renamed"), "{change}");
    assert_eq!(change.matches("id=\"album-").count(), 1, "{change}");
    assert!(!change.contains("unread"), "{change}");
}

/// Whatever changes an album or a photo is seen on the pages that show it, of
/// which each follows only what it shows.
#[tokio::test]
async fn an_open_page_is_told_of_every_change() {
    let app = app().await;
    let db = &app.state.db;
    let files = [&jpeg(40, 30)[..], &jpeg(30, 40), &jpeg(40, 40)];
    let (album, photos) = app.upload(&files).await;
    let ids: Vec<String> = photos.iter().map(photo_id).collect();
    let share = app.share(&album).await;
    let other = shared::album(db, &app.dev, "").await.id;
    let page = format!("/albums/{album}");
    let hearts = json!({ "private": false, "accepts_hearts": true });
    app.post(&format!("{page}/meta"), hearts).await;
    let mut edited = open(&app, &page, "another").await;
    let mut listed = open(&app, "/", "another").await;
    let mut library = open(&app, "/library", "another").await;
    let mut trash = open(&app, "/trash", "another").await;
    for stream in [&mut edited, &mut listed, &mut library, &mut trash] {
        sent(stream).await.unwrap();
    }
    let told = async |stream: &mut Body, of: &[&str]| {
        let next = tokio::time::timeout(Duration::from_secs(5), sent(stream)).await;
        let change = next
            .unwrap_or_else(|_| panic!("not told of {of:?}"))
            .unwrap();
        for words in of {
            assert!(change.contains(words), "{words:?} in {change}");
        }
    };
    let tile = |id: &str| format!("id=\"tile-{id}\"");

    let cover = format!("{page}/cover/{}", ids[1]);
    assert_eq!(app.post(&cover, json!({})).await.status, StatusCode::OK);
    told(&mut edited, &[&tile(&ids[0]), &tile(&ids[1])]).await;
    let thumb = paths::Copies::Library.thumb(&app.photo(&ids[1]).await.unwrap());
    told(&mut listed, &[&thumb]).await;

    let order = json!({ "ids": [ids[2]] });
    app.post(&format!("{page}/order"), order).await;
    told(&mut edited, &[&ids[2]]).await;

    assert_eq!(db.heart(&share).await.unwrap(), Some(1));
    told(&mut edited, &["♥ 1"]).await;

    let title = json!({ "title": "renamed" });
    app.post(&format!("{page}/meta"), title).await;
    told(&mut edited, &["renamed"]).await;
    told(&mut listed, &["renamed"]).await;

    // What it is shared by is on its page alone.
    let another = app.post(&format!("{page}/shares"), json!({})).await;
    assert_eq!(another.status, StatusCode::OK);
    told(&mut edited, &["id=\"share-"]).await;

    let first = vec![ids[0].clone()];
    let moved = db.add_to_album(app.dev.id, &other, first, Some(album.clone()));
    assert_eq!(moved.await.unwrap(), 1);
    told(&mut edited, &["2 photos", &ids[0]]).await;
    told(&mut listed, &["2 photos", &format!("id=\"album-{other}\"")]).await;

    // None of that was of the library's own, but this is.
    let uri = format!("/photos/{}/trash", ids[1]);
    let deleted = app.post(&uri, json!({})).await.text();
    assert!(deleted.contains("dither-gone") && deleted.contains(&ids[1]));
    told(&mut edited, &["1 photo", &ids[1]]).await;
    told(&mut listed, &["1 photo", "id=\"usage\""]).await;
    told(&mut library, &[&ids[1]]).await;
    told(&mut trash, &[&tile(&ids[1])]).await;

    let caption = json!({ "caption": "a caption" });
    let uri = format!("/photos/{}/caption", ids[2]);
    app.post(&uri, caption).await;
    told(&mut edited, &[&tile(&ids[2]), "a caption"]).await;
    told(&mut library, &[&tile(&ids[2]), "a caption"]).await;

    let (video, job) = held(&app, &album, "a.mp4", 1).await.remove(0);
    let progress = format!("id=\"vp-{video}\"");
    told(&mut edited, &["2 photos", &progress]).await;
    told(&mut listed, &["2 photos"]).await;
    told(&mut library, &[&progress]).await;
    let why = crate::jobs::Failure::TooLong;
    assert!(db.fail_job("w", &job, why, None).await.unwrap());
    let says = ["couldn", "longer than this server converts"];
    told(&mut edited, &says).await;
    told(&mut library, &says).await;

    let (waiting, job) = held(&app, &album, "a.mp4", 1).await.remove(0);
    let progress = format!("id=\"vp-{waiting}\"");
    told(&mut edited, &["3 photos", &progress]).await;
    told(&mut listed, &["3 photos"]).await;
    assert!(db.release("w", &job, 0).await.unwrap());
    let why = crate::jobs::Failure::Unattended;
    assert_eq!(db.fail_waiting(&job, why).await.unwrap(), Some(waiting));
    told(&mut edited, &["nothing running to process it"]).await;

    let made = shared::album(db, &app.dev, "made").await.id;
    told(&mut listed, &[&format!("id=\"album-{made}\""), "3 albums"]).await;

    app.post(&format!("{page}/delete"), json!({})).await;
    told(&mut edited, &["This album has been deleted."]).await;
    told(&mut listed, &["2 albums", &format!("album-{album}")]).await;
}

/// A page is ended as its account changes, rather than when its stream would
/// have been, and is then answered as things stand.
#[tokio::test]
async fn an_account_that_changes_ends_its_pages_at_once() {
    let mut app = app().await;
    let admin = app.cookie.clone();
    app.cookie = app.session("bob").await;
    let person = shared::person(&app.state.db, "bob").await;
    let album = shared::album(&app.state.db, &person, "").await.id;
    let album = format!("/albums/{album}");
    let bob = app.state.db.account_named("bob").await.unwrap().unwrap().id;
    let changes = [
        (format!("/accounts/{bob}/role"), &[("role", "readonly")][..]),
        (format!("/accounts/{bob}/delete"), &[]),
    ];
    for (change, form) in changes {
        let mut streams = Vec::new();
        for uri in ["/", &album] {
            let mut stream = open(&app, uri, "another").await;
            sent(&mut stream).await.unwrap();
            streams.push(stream);
        }
        let changed = app.submit(&change, form, Some(&admin)).await;
        assert!(
            changed.status.as_u16() < 400,
            "{change}: {}",
            changed.status
        );
        for mut stream in streams {
            let next = tokio::time::timeout(Duration::from_secs(5), sent(&mut stream)).await;
            assert_eq!(next.expect("the stream ends"), None, "{change}");
        }
    }
    let refused = app.get("/").await;
    assert_eq!(refused.status, StatusCode::SEE_OTHER);
}

/// A page's stream does not hold the service open as it stops.
#[tokio::test]
async fn the_streams_of_pages_end_as_the_service_stops() {
    let app = app().await;
    let mut stream = open(&app, "/", "another").await;
    sent(&mut stream).await.unwrap();
    app.stop.send(true).unwrap();
    let next = tokio::time::timeout(Duration::from_secs(5), sent(&mut stream)).await;
    assert_eq!(next.expect("the stream ends"), None);
}

/// An album deleted elsewhere leaves its page saying so, whether its stream
/// was open or opens again after.
#[tokio::test]
async fn a_page_says_its_album_was_deleted() {
    let app = app().await;
    let (album, _) = app.upload(&[&jpeg(40, 30)]).await;
    let uri = format!("/albums/{album}");
    let whole = stream(&app, &uri, "another", async {}).await;
    let sent = stream(&app, &uri, version(&whole), async {
        let gone = app.post(&format!("{uri}/delete"), json!({})).await;
        assert_eq!(gone.status, StatusCode::SEE_OTHER);
    })
    .await;
    assert!(sent.contains("This album has been deleted."), "{sent}");
    let again = stream(&app, &uri, version(&whole), async {}).await;
    assert!(again.contains("This album has been deleted."), "{again}");
    // Loading it is another matter.
    assert_eq!(app.get(&uri).await.status, StatusCode::NOT_FOUND);
}

/// `n` photos of an album of dev's, each with its job, which the worker `w`
/// holds.
async fn held(app: &App, album: &str, name: &str, n: usize) -> Vec<(String, String)> {
    let db = &app.state.db;
    let mut held = Vec::new();
    for upload in shared::begin(db, &app.dev, Some(album), &vec![name; n]).await {
        let photo = shared::added(db, &app.dev, &upload).await;
        let video = name.ends_with("mp4");
        let until = crate::db::now() + 600_000;
        let claimed = db.claim("w", video, until, &[]).await.unwrap().unwrap();
        assert_eq!(claimed.photo, photo);
        held.push((photo, claimed.id));
    }
    held
}

/// What it costs an open page that one of 200 photos is added, that one is made and that a video's progress moves:
/// `cargo test --release costs -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "a measurement, which asserts nothing"]
async fn what_a_change_costs() {
    const TIMES: usize = 40;
    let app = app().await;
    let (db, jobs) = (&app.state.db, &app.state.uploads.jobs);
    let album = app.new_album().await;
    let make = async |job: &str| {
        let made = Made {
            width: 4032,
            height: 3024,
            display: true,
            wash: vec![7; 768],
            ..Made::default()
        };
        assert!(db.finish_job("w", job, made).await.unwrap());
    };
    for (_, job) in held(&app, &album, "a.jpg", 200 - TIMES).await {
        make(&job).await;
    }
    let waiting = held(&app, &album, "a.jpg", TIMES).await;
    let (_, video) = held(&app, &album, "a.mp4", 1).await.remove(0);
    for uri in [format!("/albums/{album}"), "/".into(), "/library".into()] {
        let began = Instant::now();
        let mut stream = open(&app, &uri, "another").await;
        let page = sent(&mut stream).await.unwrap();
        println!("{uri}: page {} B in {:?}", page.len(), began.elapsed());
    }
    let mut stream = open(&app, &format!("/albums/{album}"), "another").await;
    sent(&mut stream).await.unwrap();
    // Longer than changes are held together for, so each is sent as it comes.
    let apart = Duration::from_millis(300);
    let mut cost = async |change: &mut (dyn Future<Output = ()> + Unpin)| {
        tokio::time::sleep(apart).await;
        change.await;
        let began = Instant::now();
        let sent = sent(&mut stream).await.unwrap();
        (began.elapsed(), sent.len())
    };
    let median = |what: &str, mut costs: Vec<(Duration, usize)>| {
        costs.sort_unstable();
        let (took, bytes) = costs[costs.len() / 2];
        println!("{what}: {bytes} B in {took:?}");
    };
    let mut costs = Vec::new();
    for (_, job) in &waiting {
        costs.push(cost(&mut Box::pin(make(job))).await);
    }
    median("a photo made", costs);
    let mut costs = Vec::new();
    for done in 1..=TIMES as u16 {
        let renewed = async {
            let held = jobs.renew("w", &video, Some(done)).await.unwrap();
            assert!(held.is_some());
        };
        costs.push(cost(&mut Box::pin(renewed)).await);
    }
    median("a video's progress", costs);
    let mut costs = Vec::new();
    for _ in 0..TIMES {
        let added = async { drop(held(&app, &album, "a.jpg", 1).await) };
        costs.push(cost(&mut Box::pin(added)).await);
    }
    median("a photo added", costs);
}
