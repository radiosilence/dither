use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::sync::Arc;

use super::*;

/// A library of photos, each its files as (role, name, contents), served on
/// loopback.
struct Library {
    client: Client,
    photos: Vec<Photo>,
    /// What each path answers. Taken away, it is a 404.
    answers: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}

fn sum(bytes: &[u8]) -> String {
    let sum = Sha256::digest(bytes);
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

fn library(photos: &[&[(&str, &str, &str)]]) -> Library {
    let mut answers = HashMap::new();
    let mut listed = Vec::new();
    for (p, files) in photos.iter().enumerate() {
        let href = format!("/api/photos/p{p}");
        let files: Vec<PhotoFile> = (files.iter().enumerate())
            .map(|(f, (role, name, contents))| {
                let file = PhotoFile {
                    id: format!("p{p}f{f}"),
                    role: role.trim_end_matches('*').to_string(),
                    name: name.to_string(),
                    bytes: contents.len() as u64,
                    sha256: sum(contents.as_bytes()),
                    // A starred role is a new version of the file before it.
                    replaces: role.ends_with('*').then(|| format!("p{p}f{}", f - 1)),
                    href: format!("/files/p{p}f{f}"),
                };
                answers.insert(file.href.clone(), contents.as_bytes().to_vec());
                file
            })
            .collect();
        let photo = Photo {
            id: format!("p{p}"),
            name: files[0].name.clone(),
            bytes: files.iter().map(|f| f.bytes).sum(),
            href: href.clone(),
            ..Photo::default()
        };
        let detail = serde_json::json!({ "photo": photo, "files": files, "views": {} });
        answers.insert(href, serde_json::to_vec(&detail).unwrap());
        listed.push(photo);
    }
    let answers = Arc::new(Mutex::new(answers));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let served = answers.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, served) = (stream.unwrap(), served.clone());
            std::thread::spawn(move || {
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let first = lines.next().unwrap().unwrap();
                while lines.next().unwrap().unwrap() != "" {}
                let path = first.split(' ').nth(1).unwrap();
                let body = lock(&served).get(path).cloned();
                let status = if body.is_some() {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let body = body.unwrap_or_default();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            });
        }
    });
    Library {
        client: Client::new(&address, Some("token".into())).unwrap(),
        photos: listed,
        answers,
    }
}

impl Library {
    fn export(&self, to: &Path) -> Exported {
        export(
            &self.client,
            &self.photos,
            to,
            Exporting::default(),
            &Stop::new(),
            |_| {},
        )
    }
}

/// Every file in `folder` and what it holds, by name.
fn held(folder: &Path) -> Vec<(String, String)> {
    let mut held: Vec<(String, String)> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            (name, std::fs::read_to_string(entry.path()).unwrap())
        })
        .collect();
    held.sort();
    held
}

fn pairs(files: &[(&str, &str)]) -> Vec<(String, String)> {
    (files.iter())
        .map(|(name, contents)| (name.to_string(), contents.to_string()))
        .collect()
}

#[test]
fn a_photo_is_written_with_its_latest_sidecar() {
    let to = tempfile::tempdir().unwrap();
    let library = library(&[
        &[
            ("original", "DSCF0001.RAF", "raw one"),
            ("original", "DSCF0001.JPG", "jpeg one"),
            ("sidecar", "DSCF0001.xmp", "first edit"),
            ("sidecar*", "DSCF0001.xmp", "second edit"),
        ],
        &[("original", "IMG_2.HEIC", "phone")],
    ]);
    let last = Mutex::new(Progress::default());
    let done = export(
        &library.client,
        &library.photos,
        to.path(),
        Exporting::default(),
        &Stop::new(),
        |p| {
            *lock(&last) = p;
        },
    );
    assert_eq!((done.photos, done.left, done.failed), (2, 0, vec![]));
    let files = [
        ("DSCF0001.JPG", "jpeg one"),
        ("DSCF0001.RAF", "raw one"),
        ("DSCF0001.xmp", "second edit"),
        ("IMG_2.HEIC", "phone"),
    ];
    assert_eq!(held(to.path()), pairs(&files));
    let last = *lock(&last);
    assert_eq!((last.done, last.photos), (2, 2));
    assert_eq!(last.bytes, last.size - "first edit".len() as u64);
}

#[test]
fn photos_of_the_same_name_are_numbered_whole() {
    let to = tempfile::tempdir().unwrap();
    // Another camera's, which has nothing to do with the library.
    std::fs::write(to.path().join("dscf0001.raf"), "someone else's").unwrap();
    let library = library(&[
        &[
            ("original", "DSCF0001.RAF", "one"),
            ("sidecar", "DSCF0001.RAF.xmp", "edit of one"),
        ],
        &[
            ("original", "DSCF0001.RAF", "two"),
            ("sidecar", "DSCF0001.xmp", "edit of two"),
        ],
    ]);
    // One at a time, for the order.
    for photo in &library.photos {
        let photo = std::slice::from_ref(photo);
        let done = export(
            &library.client,
            photo,
            to.path(),
            Exporting::default(),
            &Stop::new(),
            |_| {},
        );
        assert_eq!((done.photos, done.failed), (1, vec![]));
    }
    let files = [
        ("DSCF0001 2.RAF", "one"),
        ("DSCF0001 2.RAF.xmp", "edit of one"),
        ("DSCF0001 3.RAF", "two"),
        ("DSCF0001 3.xmp", "edit of two"),
        ("dscf0001.raf", "someone else's"),
    ];
    assert_eq!(held(to.path()), pairs(&files));
}

/// Side by side under one name, an editor would take them for one photo.
#[test]
fn a_jpeg_is_not_put_beside_another_photos_raw() {
    let to = tempfile::tempdir().unwrap();
    let library = library(&[
        &[("original", "DSCF0001.RAF", "a raw")],
        &[("original", "DSCF0001.JPG", "another camera's")],
    ]);
    let done = library.export(to.path());
    assert_eq!((done.photos, done.failed), (2, vec![]));
    let names: HashSet<String> = held(to.path()).iter().map(|(name, _)| stem(name)).collect();
    assert_eq!(
        names,
        HashSet::from(["dscf0001".into(), "dscf0001 2".into()])
    );
    // Again, each is known for its own.
    let done = library.export(to.path());
    assert_eq!((done.photos, held(to.path()).len()), (2, 2));
}

#[test]
fn an_export_again_writes_what_is_missing_and_leaves_an_editors_work() {
    let to = tempfile::tempdir().unwrap();
    let library = library(&[
        &[
            ("original", "a.RAF", "raw"),
            ("original", "a.JPG", "jpeg"),
            ("sidecar", "a.xmp", "as sent"),
        ],
        &[
            ("original", "b.RAF", "another raw"),
            ("sidecar", "b.xmp", "another edit"),
        ],
    ]);
    library.export(to.path());
    std::fs::write(to.path().join("a.xmp"), "edited in lightroom").unwrap();
    std::fs::remove_file(to.path().join("a.JPG")).unwrap();
    // Without its photo, a sidecar of the same name is another photo's.
    std::fs::remove_file(to.path().join("b.RAF")).unwrap();
    std::fs::write(to.path().join("b.xmp"), "another's").unwrap();
    let done = library.export(to.path());
    assert_eq!((done.photos, done.left, done.failed), (2, 1, vec![]));
    let files = [
        ("a.JPG", "jpeg"),
        ("a.RAF", "raw"),
        ("a.xmp", "edited in lightroom"),
        ("b 2.RAF", "another raw"),
        ("b 2.xmp", "another edit"),
        ("b.xmp", "another's"),
    ];
    assert_eq!(held(to.path()), pairs(&files));
}

#[test]
fn an_edit_of_a_numbered_photo_stays_with_it() {
    let to = tempfile::tempdir().unwrap();
    let library = library(&[&[
        ("original", "a.RAF", "raw"),
        ("sidecar", "a.xmp", "as sent"),
        ("sidecar*", "a 2.xmp", "edited beside a 2.RAF"),
    ]]);
    library.export(to.path());
    let files = [("a.RAF", "raw"), ("a.xmp", "edited beside a 2.RAF")];
    assert_eq!(held(to.path()), pairs(&files));
}

#[test]
fn a_sidecar_nobody_changed_gives_way_to_a_later_one() {
    let to = tempfile::tempdir().unwrap();
    let library = library(&[&[
        ("original", "a.RAF", "raw"),
        ("sidecar", "a.xmp", "as sent"),
        ("sidecar*", "a.xmp", "edited elsewhere"),
    ]]);
    // As an export before the edit left them.
    std::fs::write(to.path().join("a.RAF"), "raw").unwrap();
    std::fs::write(to.path().join("a.xmp"), "as sent").unwrap();
    let done = library.export(to.path());
    assert_eq!((done.photos, done.left, done.failed), (1, 0, vec![]));
    let files = [("a.RAF", "raw"), ("a.xmp", "edited elsewhere")];
    assert_eq!(held(to.path()), pairs(&files));
}

#[test]
fn a_sidecar_changed_in_the_folder_is_overwritten_when_asked() {
    let to = tempfile::tempdir().unwrap();
    let library = library(&[&[
        ("original", "a.RAF", "raw"),
        ("original", "a.JPG", "jpeg"),
        ("sidecar", "a.xmp", "the library's"),
    ]]);
    library.export(to.path());
    std::fs::write(to.path().join("a.xmp"), "edited in lightroom").unwrap();
    std::fs::write(to.path().join("a.JPG"), "jpeg, rated").unwrap();
    let overwrite = Exporting {
        overwrite_xmp: true,
    };
    let done = export(
        &library.client,
        &library.photos,
        to.path(),
        overwrite,
        &Stop::new(),
        |_| {},
    );
    // Only the sidecar: the JPEG is left as ever.
    assert_eq!((done.photos, done.left, done.failed), (1, 1, vec![]));
    let files = [
        ("a.JPG", "jpeg, rated"),
        ("a.RAF", "raw"),
        ("a.xmp", "the library's"),
    ];
    assert_eq!(held(to.path()), pairs(&files));
}

#[test]
fn a_jpeg_an_editor_wrote_to_does_not_bring_its_raw_again() {
    let to = tempfile::tempdir().unwrap();
    let library = library(&[&[("original", "a.RAF", "raw"), ("original", "a.JPG", "jpeg")]]);
    library.export(to.path());
    std::fs::write(to.path().join("a.JPG"), "jpeg, rated").unwrap();
    let done = library.export(to.path());
    assert_eq!((done.photos, done.left), (1, 1));
    let files = [("a.JPG", "jpeg, rated"), ("a.RAF", "raw")];
    assert_eq!(held(to.path()), pairs(&files));
}

#[test]
fn exports_of_a_photo_to_one_folder_at_once_write_it_once() {
    let to = tempfile::tempdir().unwrap();
    let raw = "raw".repeat(1 << 20);
    let library = library(&[&[("original", "a.RAF", &raw), ("sidecar", "a.xmp", "edit")]]);
    let done: Vec<Exported> = std::thread::scope(|threads| {
        let exports = [(); 4].map(|()| threads.spawn(|| library.export(to.path())));
        exports.map(|e| e.join().unwrap()).into()
    });
    assert!(
        done.iter().all(|d| d.photos == 1 && d.failed.is_empty()),
        "{done:?}"
    );
    assert_eq!(
        held(to.path()),
        pairs(&[("a.RAF", &raw), ("a.xmp", "edit")])
    );
}

#[test]
fn a_photo_that_cannot_be_had_is_named_and_the_rest_are_written() {
    let to = tempfile::tempdir().unwrap();
    let library = library(&[
        &[("original", "gone.RAF", "gone")],
        &[("original", "here.RAF", "here")],
    ]);
    lock(&library.answers).remove("/files/p0f0");
    let done = library.export(to.path());
    assert_eq!(done.photos, 1);
    let failed = [("gone.RAF".to_string(), Error::NotFound.to_string())];
    assert_eq!(done.failed, failed);
    assert_eq!(held(to.path()), pairs(&[("here.RAF", "here")]));
}

#[test]
fn a_file_that_arrives_damaged_is_not_kept() {
    let to = tempfile::tempdir().unwrap();
    let library = library(&[&[("original", "a.RAF", "raw")]]);
    lock(&library.answers).insert("/files/p0f0".into(), b"RAW".to_vec());
    let stop = Stop::new();
    let done = std::thread::scope(|threads| {
        let export = threads.spawn(|| {
            export(
                &library.client,
                &library.photos,
                to.path(),
                Exporting::default(),
                &stop,
                |_| {},
            )
        });
        // It is asked for again: mended meanwhile, it is written.
        std::thread::sleep(Duration::from_millis(300));
        lock(&library.answers).insert("/files/p0f0".into(), b"raw".to_vec());
        export.join().unwrap()
    });
    assert_eq!((done.photos, done.failed), (1, vec![]));
    assert_eq!(held(to.path()), pairs(&[("a.RAF", "raw")]));
}

#[test]
fn a_stopped_export_leaves_nothing_half_written() {
    let to = tempfile::tempdir().unwrap();
    let library = library(&[&[("original", "a.RAF", "raw")]]);
    let stop = Stop::new();
    stop.stop();
    let done = export(
        &library.client,
        &library.photos,
        to.path(),
        Exporting::default(),
        &stop,
        |_| {},
    );
    assert_eq!(done, Exported::default());
    assert_eq!(held(to.path()), []);
}

#[test]
fn a_name_stays_inside_the_folder_and_apart_from_the_others() {
    // Files of no original, which keep the names they have.
    let named = |name: &str| PhotoFile {
        id: "f1".into(),
        role: "export".into(),
        name: name.into(),
        ..PhotoFile::default()
    };
    let files = [
        "../up.RAF",
        ".hidden.jpg",
        "..",
        "a:b.jpg",
        "x.jpg",
        "X.JPG",
    ]
    .map(named);
    assert_eq!(
        plain(&files),
        ["_up.RAF", "hidden.jpg", "f1", "a_b.jpg", "x.jpg", "X 2.JPG"]
    );
    assert_eq!(numbered("2024.05.01.xmp", 2), "2024.05.01 2.xmp");
    assert_eq!(numbered("DSCF0001.raf.XMP", 3), "DSCF0001 3.raf.XMP");
    assert_eq!(numbered("none", 2), "none 2");
}
