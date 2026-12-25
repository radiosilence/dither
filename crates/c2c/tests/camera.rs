//! A camera's whole visit, as Frame.io's guides have a device make it: over TLS, with only the root to go on.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use c2c::{Digest, Error, File, Host, Paired, Receiver, Step, Wanted, certificate, tls};
use futures_util::{SinkExt as _, StreamExt as _};
use reqwest::{Certificate, Client, StatusCode, multipart::Form};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt as _;

#[derive(Default)]
struct Kept {
    paired: Mutex<HashSet<Digest>>,
    files: Mutex<HashMap<String, Vec<u8>>>,
    steps: Mutex<Vec<Step>>,
    /// Fail to take this many files first.
    failing: Mutex<u32>,
    /// How long taking one lasts.
    slow: Mutex<Duration>,
}

impl Host for Kept {
    async fn paired(&self, key: Digest) -> Result<Option<Paired>, Error> {
        Ok(
            (self.paired.lock().unwrap().contains(&key)).then(|| Paired {
                id: "x-h2".into(),
                project: "holidays".into(),
                person: "sam".into(),
            }),
        )
    }

    async fn unpair(&self, key: Digest) -> Result<(), Error> {
        self.paired.lock().unwrap().remove(&key);
        Ok(())
    }

    async fn wants(&self, _: &Paired, file: &File) -> Wanted {
        match file.name.as_str() {
            "never.mov" => Wanted::Never("no videos".into()),
            "later.jpg" => Wanted::Later("the disk is full".into()),
            _ => Wanted::Yes,
        }
    }

    async fn take(&self, _: &Paired, file: &File, path: &Path) -> Result<(), Error> {
        let slow = *self.slow.lock().unwrap();
        tokio::time::sleep(slow).await;
        let mut failing = self.failing.lock().unwrap();
        if *failing > 0 {
            *failing -= 1;
            return Err("the store is away".into());
        }
        let was = (self.files.lock().unwrap()).insert(file.name.clone(), std::fs::read(path)?);
        assert_eq!(was, None, "{} was taken twice", file.name);
        Ok(())
    }

    fn saw(&self, _: IpAddr, step: Step) {
        self.steps.lock().unwrap().push(step);
    }
}

struct Server {
    receiver: Arc<Receiver<Kept>>,
    at: SocketAddr,
    root: String,
    unlimited_root: String,
    _dir: tempfile::TempDir,
}

async fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let receiver = Arc::new(Receiver::new(Kept::default(), dir.path().join("in")).unwrap());
    let made = certificate::make().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    {
        let receiver = receiver.clone();
        tokio::spawn(async move {
            tls::serve(receiver, listener, false, &made.certificate, &made.key).await
        });
    }
    Server {
        receiver,
        at,
        root: made.root,
        unlimited_root: made.unlimited_root,
        _dir: dir,
    }
}

/// A client that knows no root but `root`, and finds the server where the name server would send it.
fn camera(server: &Server, root: &str) -> Client {
    Client::builder()
        .tls_certs_only([Certificate::from_pem(root.as_bytes()).unwrap()])
        .resolve("api.frame.io", server.at)
        .resolve("app.frame.io", server.at)
        .build()
        .unwrap()
}

fn url(server: &Server, path: &str) -> String {
    format!("https://api.frame.io:{}{path}", server.at.port())
}

/// An address the server gave, which leaves the port out as a camera's would be 443.
fn given(server: &Server, address: &Value) -> String {
    let address = address.as_str().unwrap();
    url(
        server,
        address.strip_prefix("https://api.frame.io").unwrap(),
    )
}

fn form(fields: &[(&'static str, &str)]) -> Form {
    (fields.iter()).fold(Form::new(), |form, (name, value)| {
        form.text(*name, value.to_string())
    })
}

/// Ask for a code, have it typed, and come away with a key.
async fn pair(server: &Server, client: &Client) -> String {
    let ask = form(&[
        ("client_id", "X-H2 1234"),
        ("client_secret", "secret"),
        ("scope", "asset_create offline"),
    ]);
    let asked = client
        .post(url(server, "/v2/auth/device/code"))
        .multipart(ask);
    let codes: Value = asked.send().await.unwrap().json().await.unwrap();
    let (code, device) = (
        codes["user_code"].as_str().unwrap(),
        codes["device_code"].as_str().unwrap(),
    );
    assert!(code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()));

    let poll = async || {
        let fields = [
            ("client_id", "X-H2 1234"),
            ("device_code", device),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ];
        let asked = client.post(url(server, "/v2/auth/token")).form(&fields);
        let answer = asked.send().await.unwrap();
        (answer.status(), answer.json::<Value>().await.unwrap())
    };
    assert_eq!(
        poll().await,
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "authorization_pending" })
        )
    );
    assert_eq!(server.receiver.claim("nobody's"), None);
    let waiting = server.receiver.claim(code).unwrap();
    assert_eq!(waiting.client, "X-H2 1234");
    // Nobody else can type it, and until this one is recorded the camera waits.
    assert_eq!(server.receiver.claim(code), None);
    assert_eq!(poll().await.1, json!({ "error": "authorization_pending" }));
    (server.receiver.host().paired.lock().unwrap()).insert(waiting.key);

    let (status, tokens) = poll().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tokens["token_type"], "bearer");
    tokens["access_token"].as_str().unwrap().into()
}

async fn offer(server: &Server, client: &Client, key: &str, file: Value) -> reqwest::Response {
    client
        .post(url(server, "/v2/devices/assets"))
        .bearer_auth(key)
        .json(&file)
        .send()
        .await
        .unwrap()
}

async fn put(server: &Server, client: &Client, address: &Value, part: Vec<u8>) -> StatusCode {
    let put = client.put(given(server, address)).body(part);
    let put = put.header("x-amz-acl", "private");
    put.send().await.unwrap().status()
}

#[tokio::test]
async fn a_camera_pairs_and_its_files_arrive_byte_for_byte() {
    let server = server().await;
    let client = camera(&server, &server.root);
    let health: Value = client
        .get(url(&server, "/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health, json!({ "ok": true }));
    let key = pair(&server, &client).await;

    let me = client.get(url(&server, "/v2/devices/me")).bearer_auth(&key);
    let me: Value = me.send().await.unwrap().json().await.unwrap();
    assert_eq!(me["project"]["name"], "holidays");
    assert_eq!(me["authorization"]["creator"]["name"], "sam");
    assert_eq!(me["id"].as_str().unwrap().len(), 36);

    let bytes: Vec<u8> = (0..1_000_003u32)
        .map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    let file = json!({
        "name": "DSCF0001.RAF", "filetype": "image/x-fuji-raf", "filesize": bytes.len(), "parts": 3,
    });
    let asset: Value = offer(&server, &client, &key, file)
        .await
        .json()
        .await
        .unwrap();
    let addresses = asset["upload_urls"].as_array().unwrap();
    let parts: Vec<Vec<u8>> = bytes
        .chunks(bytes.len().div_ceil(3))
        .map(<[u8]>::to_vec)
        .collect();
    assert_eq!((addresses.len(), parts.len()), (3, 3));
    // Out of order, one of them broken off and sent again, and the last two at once.
    assert_eq!(
        put(&server, &client, &addresses[2], parts[2][..9].to_vec()).await,
        StatusCode::OK
    );
    assert_eq!(
        put(&server, &client, &addresses[2], parts[2].clone()).await,
        StatusCode::OK
    );
    let last = tokio::join!(
        put(&server, &client, &addresses[0], parts[0].clone()),
        put(&server, &client, &addresses[1], parts[1].clone()),
    );
    assert_eq!(last, (StatusCode::OK, StatusCode::OK));
    let host = server.receiver.host();
    assert_eq!(host.files.lock().unwrap()["DSCF0001.RAF"], bytes);
    // Its answer lost, a part comes again, and the file is not taken twice.
    assert_eq!(
        put(&server, &client, &addresses[1], parts[1].clone()).await,
        StatusCode::OK
    );

    let steps = host.steps.lock().unwrap();
    let taken = |s: &&Step| matches!(s, Step::Taken { name, size } if name == "DSCF0001.RAF" && *size == bytes.len() as u64);
    assert_eq!(steps.iter().filter(taken).count(), 1);
    assert!(steps.contains(&Step::Trusted { named: true }));
}

#[tokio::test]
async fn a_file_the_host_could_not_take_is_sent_again() {
    let server = server().await;
    let client = camera(&server, &server.root);
    let key = pair(&server, &client).await;
    *server.receiver.host().failing.lock().unwrap() = 1;
    let file = json!({ "name": "a.jpg", "filetype": "image/jpeg", "filesize": "5" });
    let asset: Value = offer(&server, &client, &key, file)
        .await
        .json()
        .await
        .unwrap();
    let address = &asset["upload_urls"][0];
    assert_eq!(
        put(&server, &client, address, b"abc".to_vec()).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        put(&server, &client, address, b"abcdefg".to_vec()).await,
        StatusCode::BAD_REQUEST
    );
    let whole = || put(&server, &client, address, b"abcde".to_vec());
    assert_eq!(whole().await, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(whole().await, StatusCode::OK);
    assert_eq!(
        server.receiver.host().files.lock().unwrap()["a.jpg"],
        b"abcde"
    );
}

#[tokio::test]
async fn files_are_refused_for_good_or_for_now() {
    let server = server().await;
    let client = camera(&server, &server.root);
    let key = pair(&server, &client).await;
    for (name, status, message) in [
        ("never.mov", StatusCode::CONFLICT, "Channel Paused"),
        (
            "later.jpg",
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong",
        ),
    ] {
        let answer = offer(
            &server,
            &client,
            &key,
            json!({ "name": name, "filesize": 5 }),
        )
        .await;
        assert_eq!(answer.status(), status);
        assert_eq!(answer.json::<Value>().await.unwrap()["message"], message);
    }
    let nameless = offer(&server, &client, &key, json!({ "filesize": 5 })).await;
    assert_eq!(nameless.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_camera_no_longer_paired_is_let_no_further() {
    let server = server().await;
    let client = camera(&server, &server.root);
    let file = json!({ "name": "a.jpg", "filesize": 5 });
    let strange = offer(&server, &client, "made up", file.clone()).await;
    assert_eq!(strange.status(), StatusCode::UNAUTHORIZED);

    let key = pair(&server, &client).await;
    let renew = [
        ("grant_type", "refresh_token"),
        ("refresh_token", key.as_str()),
    ];
    let renew = || {
        client
            .post(url(&server, "/v2/auth/token"))
            .form(&renew)
            .send()
    };
    let renewed = renew().await.unwrap();
    assert_eq!(
        renewed.json::<Value>().await.unwrap()["access_token"],
        key.as_str()
    );
    let asset: Value = offer(&server, &client, &key, file.clone())
        .await
        .json()
        .await
        .unwrap();

    let revoke = client.post(url(&server, "/v2/auth/revoke"));
    let revoke = revoke.multipart(form(&[("token", &key)]));
    assert_eq!(revoke.send().await.unwrap().status(), StatusCode::OK);
    assert_eq!(renew().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    let address = &asset["upload_urls"][0];
    assert_eq!(
        put(&server, &client, address, b"abcde".to_vec()).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        offer(&server, &client, &key, file).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_socket_is_answered() {
    let server = server().await;
    let client = camera(&server, &server.root);
    let key = pair(&server, &client).await;
    let connect = async |key: &str| {
        let address = format!(
            "wss://api.frame.io:{}/devices/websocket?Authorization=Bearer%20{key}",
            server.at.port()
        );
        let mut roots = tokio_rustls::rustls::RootCertStore::empty();
        let root =
            tokio_rustls::rustls::pki_types::pem::PemObject::from_pem_slice(server.root.as_bytes());
        roots.add(root.unwrap()).unwrap();
        let provider = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider();
        let config = tokio_rustls::rustls::ClientConfig::builder_with_provider(provider.into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let tcp = tokio::net::TcpStream::connect(server.at).await.unwrap();
        let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect("api.frame.io".try_into().unwrap(), tcp)
            .await
            .unwrap();
        tokio_tungstenite::client_async(address, stream).await
    };
    assert!(connect("made up").await.is_err());
    let (mut socket, _) = connect(&key).await.unwrap();
    for (topic, event) in [("devices:1", "phx_join"), ("phoenix", "heartbeat")] {
        let say = json!({ "topic": topic, "event": event, "payload": "", "ref": "7" });
        socket.send(say.to_string().into()).await.unwrap();
        let heard = tokio::time::timeout(Duration::from_secs(5), socket.next()).await;
        let heard: Value =
            serde_json::from_str(heard.unwrap().unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(
            heard,
            json!({
                "topic": topic, "event": "phx_reply", "ref": "7",
                "payload": { "status": "ok", "response": {} },
            })
        );
    }
}

#[tokio::test]
async fn either_root_vouches_for_the_one_name_and_a_strange_root_does_not() {
    let server = server().await;
    let health = url(&server, "/health");
    let limited = camera(&server, &server.root);
    assert!(limited.get(&health).send().await.is_ok());
    assert!(
        limited
            .get(health.replace("api.", "app."))
            .send()
            .await
            .is_err()
    );
    assert!(
        camera(&server, &server.unlimited_root)
            .get(&health)
            .send()
            .await
            .is_ok()
    );

    let strange = certificate::make().unwrap().root;
    assert!(camera(&server, &strange).get(&health).send().await.is_err());
    let refused = || {
        let steps = server.receiver.host().steps.lock().unwrap();
        let refused = |s: &&Step| matches!(s, Step::Refused { .. });
        steps.iter().filter(refused).count()
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    // What only knocks is not taken for a camera that refused.
    let before = refused();
    let mut knock = tokio::net::TcpStream::connect(server.at).await.unwrap();
    knock.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
    drop(tokio::net::TcpStream::connect(server.at).await.unwrap());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(refused(), before);
    let steps = server.receiver.host().steps.lock().unwrap();
    assert!(
        steps
            .iter()
            .any(|s| matches!(s, Step::Refused { why, named: true } if why.contains("UnknownCA"))),
        "{steps:?}"
    );
}

#[tokio::test]
async fn files_left_half_sent_are_forgotten_in_time() {
    let server = server().await;
    let client = camera(&server, &server.root);
    let key = pair(&server, &client).await;
    let file = json!({ "name": "a.jpg", "filesize": 5 });
    let asset: Value = offer(&server, &client, &key, file)
        .await
        .json()
        .await
        .unwrap();
    let address = &asset["upload_urls"][0];
    server
        .receiver
        .sweep(Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(
        put(&server, &client, address, b"abc".to_vec()).await,
        StatusCode::BAD_REQUEST
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
    server.receiver.sweep(Duration::ZERO).await.unwrap();
    assert_eq!(
        put(&server, &client, address, b"abcde".to_vec()).await,
        StatusCode::NOT_FOUND
    );
}

/// Offers a file of five bytes, and gives the address of its one part.
async fn five(server: &Server, client: &Client, key: &str) -> Value {
    let file = json!({ "name": "a.jpg", "filesize": 5 });
    let asset = offer(server, client, key, file).await;
    asset.json::<Value>().await.unwrap()["upload_urls"][0].clone()
}

#[tokio::test]
async fn a_file_is_taken_once_though_the_camera_hangs_up() {
    let server = server().await;
    let client = camera(&server, &server.root);
    let key = pair(&server, &client).await;
    let host = server.receiver.host();
    *host.slow.lock().unwrap() = Duration::from_millis(600);
    let address = five(&server, &client, &key).await;
    let sent = client
        .put(given(&server, &address))
        .body(b"abcde".to_vec())
        .timeout(Duration::from_millis(200));
    assert!(sent.send().await.unwrap_err().is_timeout());
    // Sent again while the first is being taken, and shorter: it changes nothing.
    let again = put(&server, &client, &address, b"abc".to_vec()).await;
    assert_eq!(again, StatusCode::OK);
    assert_eq!(host.files.lock().unwrap()["a.jpg"], b"abcde");
    let taken = |s: &&Step| matches!(s, Step::Taken { .. });
    assert_eq!(host.steps.lock().unwrap().iter().filter(taken).count(), 1);
}

#[tokio::test]
async fn a_file_being_taken_is_not_swept_away() {
    let server = server().await;
    let client = camera(&server, &server.root);
    let key = pair(&server, &client).await;
    *server.receiver.host().slow.lock().unwrap() = Duration::from_millis(600);
    let address = five(&server, &client, &key).await;
    let (sent, ()) = tokio::join!(put(&server, &client, &address, b"abcde".to_vec()), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        server.receiver.sweep(Duration::ZERO).await.unwrap();
    });
    assert_eq!(sent, StatusCode::OK);
}

#[tokio::test]
async fn a_camera_that_gave_up_its_key_cannot_be_paired_by_its_code() {
    let server = server().await;
    let client = camera(&server, &server.root);
    let ask = || {
        let ask = form(&[("client_id", "X-H2 1234")]);
        client
            .post(url(&server, "/v2/auth/device/code"))
            .multipart(ask)
            .send()
    };
    let codes: Value = ask().await.unwrap().json().await.unwrap();
    let key = codes["device_code"].as_str().unwrap();
    let revoke = client.post(url(&server, "/v2/auth/revoke"));
    revoke
        .multipart(form(&[("token", key)]))
        .send()
        .await
        .unwrap();
    assert_eq!(
        server.receiver.claim(codes["user_code"].as_str().unwrap()),
        None
    );

    // Asking over and over leaves only the last few codes in use.
    let mut shown = Vec::new();
    for _ in 0..7 {
        let codes: Value = ask().await.unwrap().json().await.unwrap();
        shown.push(codes["user_code"].as_str().unwrap().to_string());
    }
    let works = shown
        .iter()
        .map(|code| server.receiver.claim(code).is_some());
    assert_eq!(
        works.collect::<Vec<_>>(),
        [false, false, true, true, true, true, true]
    );
    let long = "x".repeat(100_000);
    let long = client
        .post(url(&server, "/v2/auth/device/code"))
        .multipart(form(&[("client_id", &long)]));
    assert!(long.send().await.unwrap().status().is_client_error());
}

#[tokio::test]
async fn the_host_is_not_told_a_key() {
    let server = server().await;
    let client = camera(&server, &server.root);
    let key = pair(&server, &client).await;
    let lost = client.post(url(&server, "/v2/auth/token/"));
    let lost = lost.form(&[("refresh_token", key.as_str()), ("client_id", "X-H2")]);
    assert_eq!(lost.send().await.unwrap().status(), StatusCode::NOT_FOUND);
    let steps = server.receiver.host().steps.lock().unwrap();
    let body = steps.iter().find_map(|s| match s {
        Step::Unknown { body, .. } => Some(body.as_str()),
        _ => None,
    });
    assert_eq!(body, Some("refresh_token=[key]&client_id=X-H2"));
}
