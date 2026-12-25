//! A camera that sends photos by itself: paired on the page, and what it sends arriving in the library.

use std::net::{Ipv4Addr, SocketAddr};

use reqwest::{Certificate, Client};
use serde_json::Value;

use super::*;

/// A service that answers cameras.
pub(in crate::web) async fn app_for_cameras() -> App {
    app_with(|config| {
        config.cameras = Some(crate::config::Cameras {
            ip: Ipv4Addr::new(192, 0, 2, 1),
            dns_addr: "127.0.0.1:0".into(),
            addr: "127.0.0.1:0".into(),
            proxied: false,
        });
    })
    .await
}

/// A camera with the root it was given, which finds the server where its name server would send it.
pub(in crate::web) struct Camera {
    http: Client,
    at: SocketAddr,
    key: String,
}

impl Camera {
    pub(in crate::web) async fn new(app: &App) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        app.state.cameras.as_ref().unwrap().answer(listener, false);
        let root = app.get(paths::CAMERA_ROOT).await;
        assert_eq!(root.status, StatusCode::OK);
        assert_eq!(
            root.header("content-disposition"),
            "attachment; filename=\"ca.crt\""
        );
        let http = Client::builder()
            .tls_certs_only([Certificate::from_pem(&root.body).unwrap()])
            .resolve(c2c::NAME, at)
            .build()
            .unwrap();
        Self {
            http,
            at,
            key: String::new(),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("https://{}:{}{path}", c2c::NAME, self.at.port())
    }

    /// Ask for a code to show.
    pub(in crate::web) async fn code(&mut self, name: &str) -> String {
        let asked = self.http.post(self.url("/v2/auth/device/code"));
        let asked = asked.form(&[("client_id", name)]).send().await.unwrap();
        let answer: Value = asked.json().await.unwrap();
        self.key = answer["device_code"].as_str().unwrap().to_string();
        answer["user_code"].as_str().unwrap().to_string()
    }

    /// Whether it has been paired.
    async fn paired(&self) -> bool {
        let fields = [
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("device_code", &self.key),
        ];
        let asked = self.http.post(self.url("/v2/auth/token")).form(&fields);
        asked.send().await.unwrap().status().is_success()
    }

    /// Offer a file and send it whole, in two parts if it is let.
    async fn send(&self, name: &str, bytes: &[u8]) -> reqwest::StatusCode {
        let about =
            json!({ "name": name, "filetype": "image/jpeg", "filesize": bytes.len(), "parts": 2 });
        let offer = self.http.post(self.url("/v2/devices/assets"));
        let offered = offer
            .bearer_auth(&self.key)
            .json(&about)
            .send()
            .await
            .unwrap();
        if !offered.status().is_success() {
            return offered.status();
        }
        let answer: Value = offered.json().await.unwrap();
        let urls = answer["upload_urls"].as_array().unwrap();
        let mut last = reqwest::StatusCode::OK;
        for (url, part) in urls.iter().zip(bytes.chunks(bytes.len().div_ceil(2))) {
            let path = url.as_str().unwrap().strip_prefix("https://api.frame.io");
            let put = self.http.put(self.url(path.unwrap())).body(part.to_vec());
            last = put.send().await.unwrap().status();
        }
        last
    }
}

#[tokio::test]
async fn a_camera_is_paired_and_sends_photos() {
    let app = app_for_cameras().await;
    let mut camera = Camera::new(&app).await;
    let code = camera.code("X-H2 1234").await;
    assert!(!camera.paired().await);
    let typed = format!("{} {}", &code[..3], &code[3..]);
    let paired = app.submit("/cameras", &[("code", &typed)], None).await;
    assert!(
        paired.text().contains("Paired with X-H2 1234."),
        "{}",
        paired.text()
    );
    assert!(camera.paired().await);

    // A raw and its JPEG, sent one after the other, are one photo.
    let jpeg = located_jpeg();
    let mut raw = b"FUJIFILMCCD-RAW ".to_vec();
    raw.resize(84, 0);
    raw.extend(200u32.to_be_bytes());
    raw.resize(200, 0);
    raw.extend(&jpeg);
    assert_eq!(camera.send("DSCF0001.RAF", &raw).await, 200);
    assert_eq!(camera.send("DSCF0001.JPG", &jpeg).await, 200);
    let who = app.dev.id;
    let library = &app.dev.library;
    let photos = app
        .state
        .db
        .library_photos(who, library, None, 9)
        .await
        .unwrap();
    assert_eq!(photos.len(), 1);
    let files = app.state.db.files(who, &photos[0].id).await.unwrap();
    let mut names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    names.sort();
    assert_eq!(names, ["DSCF0001.JPG", "DSCF0001.RAF"]);
    let kept = files.iter().find(|f| f.name == "DSCF0001.RAF").unwrap();
    assert_eq!(app.get(&paths::file(&kept.id)).await.body, raw);
    assert_eq!(
        made(&app, &photos[0].id).await.status,
        crate::db::Status::Ready
    );
    let page = app.get("/cameras").await.text();
    assert!(page.contains("last sent DSCF0001.JPG"), "{page}");
    assert!(page.contains("192.0.2.1") && page.contains("It is paired."));

    // What is not wanted is refused before it is sent, and what turns out not to be a photo afterwards. The page says
    // so of either.
    assert_eq!(camera.send("DSCF0002.TXT", b"text").await, 409);
    let page = app.get("/cameras").await.text();
    assert!(page.contains("DSCF0002.TXT was not kept"), "{page}");
    assert_eq!(
        camera.send("DSCF0003.JPG", b"not a photo at all").await,
        200
    );
    assert_eq!(camera.send("DSCF0001.JPG", &jpeg).await, 200);
    let page = app.get("/cameras").await.text();
    assert!(page.contains("DSCF0003.JPG was not kept"), "{page}");
    assert!(page.contains("last sent DSCF0001.JPG"), "{page}");
    let photos = app
        .state
        .db
        .library_photos(who, library, None, 9)
        .await
        .unwrap();
    assert_eq!(photos.len(), 1);

    // A server that is stopping says that nothing more arrived.
    app.state.cameras.as_ref().unwrap().stop().await;
    assert_eq!(camera.send("DSCF0005.JPG", &jpeg).await, 500);

    // Unpaired, it is let do nothing more.
    let id = &app.state.db.paired_cameras(who, library).await.unwrap()[0].id;
    let unpair = format!("/cameras/{id}/unpair");
    assert!(app.submit(&unpair, &[], None).await.status.is_success());
    assert_eq!(camera.send("DSCF0004.JPG", &jpeg).await, 401);
}

#[tokio::test]
async fn a_code_is_typed_by_someone_who_may_and_only_a_few_times_wrong() {
    let app = app_for_cameras().await;
    let mut camera = Camera::new(&app).await;
    let code = camera.code("X-H2").await;
    let bob = app.session("bob").await;
    let wrong = if code == "000000" { "000001" } else { "000000" };
    let pair = async |code: &str| {
        let answer = app.submit("/cameras", &[("code", code)], Some(&bob)).await;
        answer.text()
    };
    for _ in 0..5 {
        assert!(
            pair(wrong)
                .await
                .contains("No camera is showing that code.")
        );
    }
    assert!(pair(&code).await.contains("Too many wrong codes."));
    assert!(!camera.paired().await);

    let reader = app
        .state
        .db
        .create_account("reader", koan_auth::Role::Readonly);
    let reader = reader.await.unwrap().id;
    let session = app
        .state
        .db
        .open_session(reader, std::time::Duration::from_secs(60));
    let session = session.await.unwrap();
    let refused = app
        .submit("/cameras", &[("code", &code)], Some(&session))
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(!camera.paired().await);

    // Someone else's cameras, and how far one being set up has got, are not on the page.
    let mine = app.submit("/cameras", &[("code", &code)], None).await;
    assert!(mine.text().contains("Paired with"), "{}", mine.text());
    let theirs = app.get_as("/cameras", &bob).await.text();
    assert!(!theirs.contains("X-H2</span>") && !theirs.contains("It is paired."));
    assert!(app.get("/cameras").await.text().contains("X-H2</span>"));
}

#[tokio::test]
async fn there_is_no_page_where_cameras_are_not_answered() {
    let app = app().await;
    for uri in ["/cameras", paths::CAMERA_ROOT] {
        assert_eq!(app.get(uri).await.status, StatusCode::NOT_FOUND, "{uri}");
    }
    assert!(
        !app.get("/library")
            .await
            .text()
            .contains("href=\"/cameras\"")
    );
    let answer = app.submit("/cameras", &[("code", "123456")], None).await;
    assert!(!answer.text().contains("outcome"), "{}", answer.text());
}
