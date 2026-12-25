//! What the data layer's tests share, and the tests of the pool itself.

use super::*;
use crate::format::Format;

/// Someone a test acts as, and the library they have.
pub struct Person {
    pub id: i64,
    pub library: String,
}

pub async fn person(db: &Db, name: &str) -> Person {
    let id = db.account_named(name).await.unwrap().unwrap().id;
    let library = db.run(move |c| libraries::own(c, id)).await.unwrap();
    Person {
        id,
        library: library.unwrap(),
    }
}

pub async fn album(db: &Db, of: &Person, title: &str) -> Album {
    let made = db.create_album(of.id, &of.library, None, title).await;
    made.unwrap().unwrap()
}

/// Uploads begun of files of these names, to `album` if there is one.
pub async fn begin(db: &Db, of: &Person, album: Option<&str>, names: &[&str]) -> Vec<Upload> {
    let declared = |name: &&str| Declared {
        name: name.to_string(),
        size: 1234,
        ..Declared::default()
    };
    let batch = Batch {
        album: album.map(Into::into),
        source: "a test".into(),
        files: names.iter().map(declared).collect(),
        ..Batch::default()
    };
    let begun = db.begin_uploads(of.id, &of.library, batch).await;
    begun.unwrap().unwrap()
}

/// `bytes` in as what `upload` brought, as the service records it.
pub async fn arrive(db: &Db, of: &Person, upload: &Upload, bytes: &[u8]) -> Recorded {
    use sha2::Digest as _;
    let format = match crate::format::extension(&upload.name).as_str() {
        "raf" | "nef" => Format::Raw,
        "xmp" => Format::Xmp,
        "mp4" => Format::Mp4,
        "png" => Format::Png,
        "heic" => Format::Heif,
        _ => Format::Jpeg,
    };
    let arrived = Arrived {
        id: crate::id::new(),
        format,
        bytes: 1234,
        sha256: sha2::Sha256::digest(bytes).into(),
    };
    db.record_file(of.id, &upload.id, arrived).await.unwrap()
}

/// [`arrive`] with bytes like no other's: the photo they are a file of.
pub async fn added(db: &Db, of: &Person, upload: &Upload) -> String {
    let recorded = arrive(db, of, upload, crate::id::new().as_bytes()).await;
    let Recorded::Added { photo } = recorded else {
        panic!("{recorded:?}");
    };
    photo
}

/// The next job of a kind, claimed by the worker `w`.
pub async fn claim(db: &Db, task: Task) -> Option<Claimed> {
    let until = now() + 60_000;
    db.claim("w", &[task], until, &[]).await.unwrap()
}

/// Make every picture that is waiting.
pub async fn make_all(db: &Db) {
    while let Some(job) = claim(db, Task::Picture).await {
        let made = Made {
            width: 400,
            height: 300,
            ..Made::default()
        };
        assert!(db.finish_job("w", &job.id, made).await.unwrap());
    }
}

/// `n` photos in the library, made, the first of them first.
pub async fn photos(db: &Db, of: &Person, album: Option<&str>, n: usize) -> Vec<String> {
    let names: Vec<String> = (0..n).map(|i| format!("{i}.jpg")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut ids = Vec::new();
    for upload in begin(db, of, album, &names).await {
        ids.push(added(db, of, &upload).await);
    }
    make_all(db).await;
    ids
}

/// An album holding `n` photos.
pub async fn album_with(db: &Db, of: &Person, n: usize) -> (Album, Vec<String>) {
    let album = album(db, of, "trip").await;
    let ids = photos(db, of, Some(&album.id), n).await;
    (album, ids)
}

pub async fn order(db: &Db, of: &Person, album: &str) -> Vec<String> {
    let photos = db.album_photos(of.id, album).await.unwrap();
    photos.into_iter().map(|p| p.id).collect()
}

/// A picture and a video of ann's whose jobs are queued.
pub async fn queued(db: &Db) -> (String, String) {
    let ann = person(db, "ann").await;
    let uploads = begin(db, &ann, None, &["a.jpg", "b.mp4"]).await;
    (
        added(db, &ann, &uploads[0]).await,
        added(db, &ann, &uploads[1]).await,
    )
}

#[tokio::test]
async fn writes_are_announced_and_reads_are_not() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let rx = db.writes();
    let before = *rx.borrow();
    db.cards(ann.id, &ann.library).await.unwrap();
    assert_eq!(*rx.borrow(), before);
    album(&db, &ann, "").await;
    assert!(*rx.borrow() > before);
}

#[tokio::test]
async fn a_change_wakes_only_the_library_it_is_in() {
    let db = Db::temp().await;
    let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
    let mut rx = db.changes();
    let album = album(&db, &ann, "").await;
    assert_eq!(*rx.try_recv().unwrap(), *ann.library);
    // A refused edit changes nothing anyone's pages show.
    let edit = AlbumEdit {
        title: Some("mine".into()),
        ..AlbumEdit::default()
    };
    assert!(!db.edit_album(bob.id, &album.id, edit).await.unwrap());
    assert!(rx.try_recv().is_err());
}
