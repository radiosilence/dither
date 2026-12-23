//! What an open page is sent as things change.

use std::time::{Duration, Instant};

use super::*;
use crate::db::{Made, NewJob};
use crate::sanitize::Kind;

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
        app.get_with(&format!("/a/{album}"), &[(header::USER_AGENT, "a browser")])
            .await;
        app.state.views.flush(&app.state.db, true).await;
        assert_ne!(
            app.state.db.view_stats(&album, 0).await.unwrap().all.views,
            0
        );
        let same = stream(&app, uri, version(&behind), async {}).await;
        assert!(!same.contains("datastar-patch-elements"), "{same}");
    }
}

/// An image that lands is sent by itself, without the tiles already there.
#[tokio::test]
async fn an_image_that_lands_is_sent_alone() {
    let app = app().await;
    let (album, first) = app.upload(&[&jpeg(40, 30)]).await;
    let uri = format!("/albums/{album}");
    let whole = stream(&app, &uri, "another", async {}).await;
    let mut second = String::new();
    let sent = stream(&app, &uri, version(&whole), async {
        second = image_id(&app.upload_to(&album, &[&jpeg(30, 40)]).await[0]);
    })
    .await;
    assert!(sent.contains(&format!("id=\"tile-{second}\"")), "{sent}");
    let there = format!("<div id=\"tile-{}\"", image_id(&first[0]));
    assert!(!sent.contains(&there), "{sent}");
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

/// `n` jobs of an album of dev's, each held by the worker `w`.
async fn held(app: &App, album: &str, kind: Kind, n: usize) -> Vec<String> {
    let db = &app.state.db;
    let files = vec![("a photo.jpg".to_string(), 1); n];
    let begun = db.begin_uploads("dev", album, files, false).await.unwrap();
    let mut held = Vec::new();
    for upload in begun.unwrap() {
        let id = crate::id::new();
        let job = NewJob {
            id: id.clone(),
            kind,
            bytes: 4_000_000,
            tiff: false,
        };
        assert!(db.begin_job("dev", &upload.id, job).await.unwrap());
        let until = crate::db::now() + 600_000;
        let claimed = db.claim("w", kind.is_video(), until, &[]).await.unwrap();
        assert_eq!(claimed.unwrap().image.id, id);
        held.push(id);
    }
    held
}

/// What it costs an open page that one of 200 images is added, that one is made and that a video's progress moves:
/// `cargo test --release costs -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "a measurement, which asserts nothing"]
async fn what_a_change_costs() {
    const TIMES: usize = 40;
    let app = app().await;
    let (db, jobs) = (&app.state.db, &app.state.uploads.jobs);
    let album = db.create_album("dev", "Three weeks in the hills").await;
    let album = album.unwrap().id;
    let make = async |id: &str| {
        let made = Made {
            width: 4032,
            height: 3024,
            bytes: 4_000_000,
            display: true,
            sha256: vec![7; 32],
            wash: vec![7; 768],
            ..Made::default()
        };
        assert!(db.finish_job("dev", "w", id, made).await.unwrap());
    };
    for id in held(&app, &album, Kind::Jpeg, 200 - TIMES).await {
        make(&id).await;
    }
    let waiting = held(&app, &album, Kind::Jpeg, TIMES).await;
    let video = held(&app, &album, Kind::Mp4, 1).await.remove(0);
    for uri in [format!("/albums/{album}"), "/".to_string()] {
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
    for id in &waiting {
        costs.push(cost(&mut Box::pin(make(id))).await);
    }
    median("an image made", costs);
    let mut costs = Vec::new();
    for done in 1..=TIMES as u16 {
        let renewed = async { assert!(jobs.renew("w", &video, Some(done)).await.unwrap()) };
        costs.push(cost(&mut Box::pin(renewed)).await);
    }
    median("a video's progress", costs);
    let mut costs = Vec::new();
    for _ in 0..TIMES {
        let added = async { drop(held(&app, &album, Kind::Jpeg, 1).await) };
        costs.push(cost(&mut Box::pin(added)).await);
    }
    median("an image added", costs);
}
