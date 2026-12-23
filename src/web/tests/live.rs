//! What an open page is sent as things change.

use super::*;

/// What the page at `uri` is sent when it opens its stream having last been
/// sent the version `seen`, read for a moment, since a stream never ends by
/// itself, while `meanwhile` happens.
async fn stream(app: &App, uri: &str, seen: &str, meanwhile: impl Future<Output = ()>) -> String {
    let res = app
        .router
        .clone()
        .oneshot(
            Request::get(uri)
                .header(header::HOST, "app.test")
                .header(header::COOKIE, format!("{SESSION_COOKIE}={}", app.cookie))
                .header("datastar-request", "true")
                .header("last-event-id", seen)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    meanwhile.await;
    let mut body = res.into_body();
    let mut text = Vec::new();
    let ends = tokio::time::Instant::now() + std::time::Duration::from_millis(900);
    while let Ok(Some(Ok(frame))) = tokio::time::timeout_at(ends, body.frame()).await {
        if let Ok(data) = frame.into_data() {
            text.extend_from_slice(&data);
        }
    }
    String::from_utf8_lossy(&text).into_owned()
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
