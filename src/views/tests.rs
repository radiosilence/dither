use super::*;

fn hit(image: Option<&str>, kind: Served) -> Counted {
    Counted {
        album: "ALBUM00000".into(),
        image: image.map(str::to_string),
        owner: "ann".into(),
        kind,
        view: kind != Served::Preview,
    }
}

fn visit(address: &str, agent: &str) -> Visit {
    Visit {
        address: address.into(),
        agent: agent.into(),
        from: Source::Unknown,
        fetcher: None,
        dest: None,
    }
}

fn tally(hits: u64, views: u64, bytes: u64) -> Tally {
    Tally { hits, views, bytes }
}

#[test]
fn the_same_visitor_is_one_a_day_and_a_new_day_starts_afresh() {
    let views = Views::default();
    let page = hit(Some("IMAGE00000"), Served::Page);
    let day = today();
    views.record_on(day, &page, &visit("192.0.2.1", "a browser"), 100);
    views.record_on(day, &page, &visit("192.0.2.1", "a browser"), 100);
    views.record_on(day, &page, &visit("192.0.2.2", "a browser"), 100);
    views.record_on(day + 1, &page, &visit("192.0.2.1", "a browser"), 100);
    // A request that began before midnight counts in the new day.
    views.record_on(day, &page, &visit("192.0.2.1", "a browser"), 100);
    let p = &views.0.inner.lock().pending;
    assert_eq!(p.visitors[&("IMAGE00000".to_string(), day)], 2);
    assert_eq!(p.visitors[&("ALBUM00000".to_string(), day)], 2);
    assert_eq!(p.visitors[&("IMAGE00000".to_string(), day + 1)], 1);
    assert_eq!(
        p.hits[&("IMAGE00000".to_string(), day, "page")],
        tally(3, 3, 300)
    );
    assert_eq!(
        p.hits[&("IMAGE00000".to_string(), day + 1, "page")],
        tally(2, 2, 200)
    );
}

#[test]
fn a_fetcher_is_counted_once_a_share_and_never_as_a_view() {
    let views = Views::default();
    let v = Visit {
        fetcher: Some("WhatsApp"),
        ..visit("192.0.2.1", "WhatsApp/2")
    };
    let day = today();
    views.record_on(day, &hit(Some("IMAGE00000"), Served::Page), &v, 900);
    views.record_on(day, &hit(Some("IMAGE00000"), Served::Preview), &v, 50);
    let p = &views.0.inner.lock().pending;
    assert!(p.visitors.is_empty());
    assert_eq!(
        p.hits[&("IMAGE00000".to_string(), day, "preview")],
        tally(0, 0, 50)
    );
    assert_eq!(p.fetchers.len(), 1);
    assert_eq!(p.fetchers[&("IMAGE00000".to_string(), day, "WhatsApp")], 1);
}

#[test]
fn a_file_is_a_view_on_its_own_but_not_as_part_of_a_page() {
    let views = Views::default();
    let file = hit(Some("IMAGE00000"), Served::Original);
    let day = today();
    let opened = |dest: Option<&str>, agent: &str, from: Source| Visit {
        dest: dest.map(str::to_string),
        from,
        ..visit("192.0.2.1", agent)
    };
    // Views: opened in a tab, fetched by a client that says nothing,
    // and embedded in another site.
    views.record_on(
        day,
        &file,
        &opened(Some("document"), "a browser", Source::Unknown),
        10,
    );
    views.record_on(day, &file, &opened(None, "curl/8", Source::Unknown), 10);
    let forum = Source::Site("forum.example".into());
    views.record_on(day, &file, &opened(Some("image"), "a browser", forum), 10);
    // Not: one of dither's pages asking, iOS playing a page's video,
    // and an image fetched for a page that withheld its referrer.
    views.record_on(
        day,
        &file,
        &opened(Some("image"), "a browser", Source::Here),
        10,
    );
    views.record_on(
        day,
        &file,
        &opened(None, "AppleCoreMedia/1.0", Source::Unknown),
        10,
    );
    views.record_on(
        day,
        &file,
        &opened(Some("image"), "a browser", Source::Unknown),
        10,
    );
    let p = &views.0.inner.lock().pending;
    assert_eq!(
        p.hits[&("IMAGE00000".to_string(), day, "original")],
        tally(6, 3, 60)
    );
    assert!(
        !p.hits
            .contains_key(&("ALBUM00000".to_string(), day, "original"))
    );
}

#[test]
fn referring_hosts_past_the_limit_are_counted_together() {
    let views = Views::default();
    let page = hit(None, Served::Page);
    let day = today();
    for n in 0..=HOSTS_MAX {
        let v = Visit {
            from: Source::Site(format!("site{n}.example")),
            ..visit("192.0.2.1", "a browser")
        };
        views.record_on(day, &page, &v, 0);
    }
    let again = Visit {
        from: Source::Site("site0.example".into()),
        ..visit("192.0.2.1", "a browser")
    };
    views.record_on(day, &page, &again, 0);
    let p = &views.0.inner.lock().pending;
    let album = |host: &str| p.referrers[&("ALBUM00000".to_string(), day, host.to_string())];
    assert_eq!(album("site0.example"), 2);
    assert_eq!(album(""), 1);
    assert_eq!(p.referrers.len(), HOSTS_MAX + 1);
}

#[tokio::test]
async fn a_body_abandoned_part_way_counts_what_was_sent() {
    let views = Views::default();
    let chunks = futures_util::stream::iter([
        Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"12345")),
        Ok(bytes::Bytes::from_static(b"67890")),
    ]);
    let body = views.counting(
        Body::from_stream(chunks),
        hit(Some("IMAGE00000"), Served::Original),
        visit("192.0.2.1", "a browser"),
    );
    let mut sent = body.into_data_stream();
    sent.next().await.unwrap().unwrap();
    drop(sent);
    let day = views.0.inner.lock().day;
    let p = &views.0.inner.lock().pending;
    assert_eq!(
        p.hits[&("IMAGE00000".to_string(), day, "original")],
        tally(1, 1, 5)
    );
}

#[test]
fn a_referrer_is_its_host_and_never_dithers_own() {
    let own = ["app.test", "img.test"];
    assert_eq!(
        source("https://Forum.example/t/123?page=2#p4", &own),
        Source::Site("forum.example".into())
    );
    assert_eq!(source("https://img.test/a/x", &own), Source::Here);
    assert_eq!(source("not a url", &own), Source::Unknown);
}
