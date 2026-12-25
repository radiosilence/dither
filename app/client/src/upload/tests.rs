//! The uploader against a fake dither that refuses some chunks after
//! keeping them, as a server whose answer is lost does.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Instant;

use super::*;

#[derive(Default)]
struct Upload {
    name: String,
    size: u64,
    photo: String,
    import: Option<String>,
    album: Option<String>,
    edited: bool,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct Fake {
    uploads: Vec<Upload>,
    /// Chunks to keep and then answer 503 to.
    lose: u32,
    chunks: u32,
    /// Finishes to answer with a proxy's page.
    proxy_pages: u32,
    /// Answer every finish as though bytes were missing, though none are.
    never_finish: bool,
    finishes: u32,
    /// The chunk size it names; five bytes when none.
    chunk: u64,
    /// The photos of the files it has already, by their hashes.
    has: HashMap<String, String>,
}

fn proxy_page(stream: &mut std::net::TcpStream) {
    let body = "<html><body>502 Bad Gateway</body></html>";
    let _ = write!(
        stream,
        "HTTP/1.1 502 X\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn answer(stream: &mut std::net::TcpStream, status: u16, body: serde_json::Value) {
    let body = body.to_string();
    let _ = write!(
        stream,
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn serve(fake: Arc<Mutex<Fake>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut parts = line.split_whitespace();
            let (method, path) = (
                parts.next().unwrap().to_string(),
                parts.next().unwrap().to_string(),
            );
            let mut length = 0;
            let mut range = String::new();
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).unwrap();
                let h = h.trim_end();
                if h.is_empty() {
                    break;
                }
                let (k, v) = h.split_once(':').unwrap();
                match k.to_ascii_lowercase().as_str() {
                    "content-length" => length = v.trim().parse().unwrap(),
                    "content-range" => range = v.trim().to_string(),
                    _ => {}
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let mut fake = fake.lock().unwrap();
            let id = |p: &str| -> usize { p.trim_start_matches("/api/uploads/u").parse().unwrap() };
            match (method.as_str(), path.as_str()) {
                ("POST", "/api/uploads") => {
                    let batch: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    let file = &batch["files"][0];
                    let known = file["sha256"].as_str().and_then(|sum| fake.has.get(sum));
                    // Left out, it is found by its name.
                    let photo = known.map_or(file["photo"].as_str().unwrap_or("by name"), |p| p);
                    let (photo, known) = (photo.to_string(), known.is_some());
                    fake.uploads.push(Upload {
                        name: file["name"].as_str().unwrap().into(),
                        size: file["size"].as_u64().unwrap(),
                        photo: photo.clone(),
                        import: batch["import"].as_str().map(str::to_string),
                        album: batch["album"].as_str().map(str::to_string),
                        edited: file["edited"] == true,
                        bytes: Vec::new(),
                    });
                    let n = fake.uploads.len() - 1;
                    let chunk = if fake.chunk == 0 { 5 } else { fake.chunk };
                    answer(
                        &mut stream,
                        200,
                        serde_json::json!({"import": "n", "uploads": [{"id": format!("u{n}"),
                            "photo": photo, "known": known,
                            "url": format!("/api/uploads/u{n}"),
                            "finish": format!("/api/uploads/u{n}/finish")}], "chunk": chunk}),
                    );
                }
                ("POST", "/api/photos/known") => {
                    let asked: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    let asked = asked["sha256"].as_array().unwrap();
                    let known: HashMap<&str, &String> = asked
                        .iter()
                        .filter_map(|sum| Some((sum.as_str()?, fake.has.get(sum.as_str()?)?)))
                        .collect();
                    answer(&mut stream, 200, serde_json::json!({ "known": known }));
                }
                ("PUT", p) => {
                    let n = id(p);
                    let start: usize = range
                        .trim_start_matches("bytes ")
                        .split('-')
                        .next()
                        .unwrap()
                        .parse()
                        .unwrap();
                    fake.chunks += 1;
                    let upload = &mut fake.uploads[n];
                    assert_eq!(
                        start,
                        upload.bytes.len(),
                        "a chunk from where the server got to"
                    );
                    upload.bytes.extend_from_slice(&body);
                    let received = upload.bytes.len();
                    if fake.lose > 0 {
                        fake.lose -= 1;
                        answer(&mut stream, 503, serde_json::json!({"error": "busy"}));
                    } else {
                        answer(&mut stream, 200, serde_json::json!({"received": received}));
                    }
                }
                ("GET", p) => {
                    let upload = &fake.uploads[id(p)];
                    answer(
                        &mut stream,
                        200,
                        serde_json::json!({"received": upload.bytes.len(), "size": upload.size}),
                    );
                }
                ("POST", p) => {
                    let n = id(p.trim_end_matches("/finish"));
                    fake.finishes += 1;
                    if fake.proxy_pages > 0 {
                        fake.proxy_pages -= 1;
                        proxy_page(&mut stream);
                        continue;
                    }
                    let upload = &fake.uploads[n];
                    if fake.never_finish || (upload.bytes.len() as u64) < upload.size {
                        answer(
                            &mut stream,
                            409,
                            serde_json::json!({"received": upload.bytes.len()}),
                        );
                    } else {
                        answer(
                            &mut stream,
                            200,
                            serde_json::json!({"photo": {"id": upload.photo}}),
                        );
                    }
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    });
    format!("http://{addr}")
}

fn me(picture_bytes: u64) -> Me {
    serde_json::from_value(serde_json::json!({
        "links": {"uploads": "/api/uploads", "known": "/api/photos/known"},
        "limits": {"picture_bytes": picture_bytes, "pixels": 1_000_000, "chunk": 5}
    }))
    .unwrap()
}

/// Wait until every item has ended.
fn settle(uploads: &Uploads, changed: &mpsc::Receiver<()>) -> Vec<Item> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let items = uploads.items();
        if items.iter().all(|i| i.phase.ended()) {
            return items;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "never settled: {items:?}");
        let _ = changed.recv_timeout(left);
    }
}

#[test]
fn files_arrive_whole_in_the_order_picked_through_lost_answers() {
    let dir = tempfile::tempdir().unwrap();
    let png = [b"\x89PNG\r\n\x1a\n".as_slice(), &[7; 15]].concat();
    let gif = [b"GIF89a".as_slice(), &[9; 3]].concat();
    let big = [&[0xFF, 0xD8, 0xFF][..], &[1; 100]].concat();
    let paths: Vec<PathBuf> = [("a.png", &png), ("b.gif", &gif), ("c.jpg", &big)]
        .iter()
        .map(|(name, bytes)| {
            let p = dir.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        })
        .collect();

    let fake = Arc::new(Mutex::new(Fake {
        lose: 2,
        ..Default::default()
    }));
    let client = Client::new(&serve(fake.clone()), Some("token".into())).unwrap();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let uploads = Uploads::new(
        client,
        me(64),
        Encoding::default(),
        dir.path().join("scratch"),
        move || {
            let _ = tx.lock().unwrap().send(());
        },
    );
    uploads.add(Some("a"), paths);
    let items = settle(&uploads, &rx);

    assert!(matches!(items[0].phase, Phase::Done { .. }));
    assert!(matches!(items[1].phase, Phase::Done { .. }));
    // Over the picture limit: refused here, never declared.
    assert_eq!(
        items[2].phase,
        Phase::Failed("c.jpg is 103 B; the limit is 64 B".into())
    );
    let fake = fake.lock().unwrap();
    let names: Vec<&str> = fake.uploads.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(names, ["a.png", "b.gif"]);
    // Two photos of one import.
    assert_ne!(fake.uploads[0].photo, fake.uploads[1].photo);
    assert_eq!(fake.uploads[0].import, None);
    assert_eq!(fake.uploads[1].import.as_deref(), Some("n"));
    assert_eq!(fake.uploads[0].album.as_deref(), Some("a"));
    assert_eq!(fake.uploads[0].bytes, png);
    assert_eq!(fake.uploads[1].bytes, gif);
    // 23 bytes in fives and 9 in fives; the lost answers cost nothing more.
    assert_eq!(fake.chunks, 5 + 2);

    // Cleared away, and a failure tried again fails the same way.
    uploads.retry(items[2].id);
    let items = settle(&uploads, &rx);
    assert!(matches!(items[2].phase, Phase::Failed(_)));
    uploads.clear_ended();
    assert!(uploads.items().is_empty());
}

/// One small picture sent to a fake set up by `fake`, to its end.
fn send_one(fake: Fake) -> (Item, Arc<Mutex<Fake>>) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.png");
    std::fs::write(&p, [b"\x89PNG\r\n\x1a\n".as_slice(), &[7; 7]].concat()).unwrap();
    let fake = Arc::new(Mutex::new(fake));
    let client = Client::new(&serve(fake.clone()), Some("token".into())).unwrap();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let uploads = Uploads::new(
        client,
        me(64),
        Encoding::default(),
        dir.path().join("scratch"),
        move || {
            let _ = tx.lock().unwrap().send(());
        },
    );
    uploads.add(None, vec![p]);
    let item = settle(&uploads, &rx).remove(0);
    (item, fake)
}

#[test]
fn a_proxy_page_at_the_finish_is_finished_again() {
    let (item, fake) = send_one(Fake {
        proxy_pages: 2,
        ..Default::default()
    });
    let fake = fake.lock().unwrap();
    assert_eq!(
        item.phase,
        Phase::Done {
            photo: fake.uploads[0].photo.clone()
        }
    );
    assert_eq!(fake.finishes, 3);
    // Sent into the library alone.
    assert_eq!(fake.uploads[0].album, None);
}

#[test]
fn a_finish_the_server_never_takes_ends_in_a_failure() {
    let (item, fake) = send_one(Fake {
        never_finish: true,
        ..Default::default()
    });
    assert_eq!(
        item.phase,
        Phase::Failed("the server has the whole file but would not finish it".into())
    );
    // The first try and each retry, and nothing sent again meanwhile.
    let fake = fake.lock().unwrap();
    assert_eq!(fake.finishes, RETRIES + 1);
    assert_eq!(fake.chunks, 3);
}

#[test]
fn an_owned_copy_goes_once_sent_or_cancelled_and_anyone_elses_stays() {
    let dir = tempfile::tempdir().unwrap();
    let png = [b"\x89PNG\r\n\x1a\n".as_slice(), &[7; 7]].concat();
    let file = |name: &str| {
        let folder = dir.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let p = folder.join("a.png");
        std::fs::write(&p, &png).unwrap();
        p
    };
    let (sent, cancelled, theirs) = (file("sent"), file("cancelled"), file("theirs"));
    let fake = Arc::new(Mutex::new(Fake::default()));
    let client = Client::new(&serve(fake), Some("token".into())).unwrap();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let uploads = Uploads::new(
        client,
        me(64),
        Encoding::default(),
        dir.path().join("scratch"),
        move || {
            let _ = tx.lock().unwrap().send(());
        },
    );
    let owned = |paths| Files {
        paths,
        owned: true,
        ..Files::default()
    };
    uploads.add(Some("a"), owned(vec![sent.clone()]));
    uploads.add(Some("a"), vec![theirs.clone()]);
    let items = settle(&uploads, &rx);
    assert!(items.iter().all(|i| matches!(i.phase, Phase::Done { .. })));
    // The copy and the folder made for it, and nothing that wasn't ours.
    assert!(!sent.exists() && !sent.parent().unwrap().exists());
    assert!(theirs.exists());

    // A server that is never reached: the copy waits on its retries.
    let client = Client::new("http://127.0.0.1:9", Some("token".into())).unwrap();
    let uploads = Uploads::new(
        client,
        me(64),
        Encoding::default(),
        dir.path().join("s"),
        || {},
    );
    uploads.add(Some("a"), owned(vec![cancelled.clone()]));
    uploads.cancel(uploads.items()[0].id);
    assert!(!cancelled.exists());
}

#[test]
fn a_raw_its_jpeg_and_their_sidecars_are_one_photo() {
    let of = |names: &[&str]| photos(&names.iter().map(PathBuf::from).collect::<Vec<_>>());
    let ids = of(&[
        "/a/DSCF1.RAF",
        "/a/DSCF1.jpg",
        "/a/dscf1.xmp",
        "/a/DSCF1.RAF.xmp",
        "/a/DSCF2.RAF",
        "/b/DSCF1.RAF",
    ]);
    assert!(ids[0].len() == 10 && ids[0].bytes().all(|b| b.is_ascii_alphanumeric()));
    assert!(ids[..4].iter().all(|id| *id == ids[0]), "{ids:?}");
    assert_ne!(ids[4], ids[0]);
    assert_ne!(ids[5], ids[0]);
    // A dot in the name itself begins no extension.
    let ids = of(&["/a/2024.05.01.jpg", "/a/2024.05.01.xmp", "/a/2024.05.xmp"]);
    assert_eq!(ids[0], ids[1]);
    assert_ne!(ids[0], ids[2]);
    // Two of the very same name are two photos.
    let ids = of(&["/a/1.jpg", "/a/1.jpg"]);
    assert_ne!(ids[0], ids[1]);
}

/// Every file of `files` by name, sent to a server that has those of `has`: what it was told of each, in order, and how
/// each ended.
fn sent_with(has: &[&str], files: &[&str], version_of: Option<&str>) -> (Vec<Upload>, Vec<Item>) {
    let dir = tempfile::tempdir().unwrap();
    // Each file holds its own name.
    let write = |name: &&str| {
        let p = dir.path().join(name);
        std::fs::write(&p, name).unwrap();
        p
    };
    let paths: Vec<PathBuf> = files.iter().map(write).collect();
    let has = has.iter().map(|name| {
        let sum = hash(&write(name), &Stop::new()).unwrap().unwrap();
        (sum, format!("photo of {name}"))
    });
    let fake = Arc::new(Mutex::new(Fake {
        has: has.collect(),
        ..Fake::default()
    }));
    let client = Client::new(&serve(fake.clone()), Some("token".into())).unwrap();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let uploads = Uploads::new(
        client,
        me(64),
        Encoding::default(),
        dir.path().join("scratch"),
        move || {
            let _ = tx.lock().unwrap().send(());
        },
    );
    let files = Files {
        version_of: version_of.map(Into::into),
        ..paths.into()
    };
    uploads.add(Some("a"), files);
    let items = settle(&uploads, &rx);
    drop(uploads);
    let told = std::mem::take(&mut fake.lock().unwrap().uploads);
    (told, items)
}

#[test]
fn an_exported_folder_dropped_back_sends_what_changed_in_it() {
    let (told, items) = sent_with(&["1.raf"], &["1.jpg", "1.xmp", "2.jpg", "1.raf"], None);
    let names: Vec<&str> = told.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(names, ["1.raf", "1.jpg", "1.xmp", "2.jpg"]);
    assert!(told[0].bytes.is_empty(), "there already");
    for u in &told[1..3] {
        assert_eq!(u.photo, "photo of 1.raf");
        assert_eq!(u.bytes, u.name.as_bytes());
    }
    assert_eq!(told[3].photo.len(), 10, "one of its own");
    // The items stay in the order they were picked in.
    assert_eq!(items[3].name, "1.raf");
    assert_eq!(items[3].note.as_deref(), Some("in the library already"));
    assert!(items.iter().all(|i| matches!(i.phase, Phase::Done { .. })));
}

#[test]
fn what_follows_one_the_library_has_joins_its_photo_whatever_came_before_it() {
    let (told, _) = sent_with(&["1.jpg"], &["1.raf", "1.jpg", "1.xmp"], None);
    let names: Vec<&str> = told.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(names, ["1.raf", "1.jpg", "1.xmp"]);
    assert_eq!(told[2].photo, "photo of 1.jpg");
}

#[test]
fn a_sidecar_alone_is_that_of_the_raw_beside_it_or_of_its_name() {
    let (told, _) = sent_with(&["1.raf"], &["1.xmp"], None);
    assert_eq!(told[0].photo, "photo of 1.raf");
    let (told, _) = sent_with(&[], &["1.xmp"], None);
    assert_eq!(told[0].photo, "by name");
}

#[test]
fn a_new_version_goes_to_its_photo_and_no_album() {
    let (told, _) = sent_with(&[], &["better.jpg", "better.xmp"], Some("p"));
    assert!(told.iter().all(|u| u.photo == "p" && u.album.is_none()));
    assert_eq!([told[0].edited, told[1].edited], [true, false]);
}

#[test]
fn a_folder_stands_for_what_dither_takes_in_it() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str| {
        let p = dir.path().join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"x").unwrap();
        p
    };
    let taken = ["export/2/b.jpg", "export/a.RAF", "export/a.xmp"].map(write);
    for left in ["export/notes.txt", "export/.a.jpg", "export/.thumbs/a.jpg"] {
        write(left);
    }
    // One picked by itself is for the server to judge.
    let picked = write("odd.bin");
    let gone = dir.path().join("gone.jpg");
    let within = within(vec![dir.path().join("export"), picked.clone(), gone]);
    assert_eq!(within, [&taken[..], &[picked]].concat());
}

#[test]
fn a_cancelled_file_stays_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.png");
    std::fs::write(&p, b"\x89PNG\r\n\x1a\n").unwrap();
    // A server that is never reached: the file waits on its retries.
    let client = Client::new("http://127.0.0.1:9", Some("token".into())).unwrap();
    let uploads = Uploads::new(
        client,
        me(64),
        Encoding::default(),
        dir.path().join("s"),
        || {},
    );
    uploads.add(Some("a"), vec![p]);
    let id = uploads.items()[0].id;
    uploads.cancel(id);
    assert_eq!(uploads.items()[0].phase, Phase::Cancelled);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(uploads.items()[0].phase, Phase::Cancelled);
}

#[test]
fn sizes_and_lengths_read_as_dither_writes_them() {
    assert_eq!(human(512), "512 B");
    assert_eq!(human(1536), "1.5 KB");
    assert_eq!(human(250 << 20), "250 MB");
    assert_eq!(clock(42.0), "0:42");
    assert_eq!(clock(3723.0), "1:02:03");
}

/// A clip the server would convert (H.264 in 4:4:4, in Matroska), made by
/// this machine's ffmpeg; `None` where it has none that can.
fn unplayable_clip(dir: &Path) -> Option<PathBuf> {
    let tools = encode::Tools::find(None, None).ok()?;
    let path = dir.join("clip.mkv");
    let made = std::process::Command::new(&tools.ffmpeg)
        .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"])
        .arg("testsrc2=size=160x120:rate=10:duration=1")
        .args(["-c:v", "libx264", "-pix_fmt", "yuv444p"])
        .arg(&path)
        .status();
    made.is_ok_and(|s| s.success()).then_some(path)
}

/// `clip` sent with videos converted here when `convert_videos`: what the
/// server got, and the item's end.
fn send_video(clip: &Path, convert_videos: bool) -> (Item, Upload) {
    let fake = Arc::new(Mutex::new(Fake {
        chunk: 1 << 20,
        ..Default::default()
    }));
    let client = Client::new(&serve(fake.clone()), Some("token".into())).unwrap();
    let me: Me = serde_json::from_value(serde_json::json!({
        "links": {"uploads": "/api/uploads"},
        "limits": {"picture_bytes": 1 << 20, "pixels": 1_000_000,
                   "video_bytes": 1 << 30, "video_seconds": 60, "chunk": 1 << 20}
    }))
    .unwrap();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let scratch = tempfile::tempdir().unwrap();
    let uploads = Uploads::new(
        client,
        me,
        Encoding {
            convert_videos,
            ..Encoding::default()
        },
        scratch.path().to_path_buf(),
        move || {
            let _ = tx.lock().unwrap().send(());
        },
    );
    uploads.add(Some("a"), vec![clip.to_path_buf()]);
    let item = settle(&uploads, &rx).remove(0);
    let upload = fake.lock().unwrap().uploads.remove(0);
    (item, upload)
}

#[test]
fn a_video_is_converted_here_only_while_the_setting_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let Some(clip) = unplayable_clip(dir.path()) else {
        eprintln!("no usable ffmpeg here: skipped");
        return;
    };
    let original = std::fs::read(&clip).unwrap();

    let (item, upload) = send_video(&clip, true);
    assert!(matches!(item.phase, Phase::Done { .. }), "{item:?}");
    assert_eq!(item.note.as_deref(), Some("converted here"));
    assert_eq!(upload.name, "clip.mp4");
    assert_ne!(upload.bytes, original);

    let (item, upload) = send_video(&clip, false);
    assert!(matches!(item.phase, Phase::Done { .. }), "{item:?}");
    assert_eq!(item.note, None);
    assert_eq!(upload.name, "clip.mkv");
    assert_eq!(
        upload.bytes, original,
        "sent as it is, for the server to convert"
    );
}
