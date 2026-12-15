//! What the data layer's tests share, and the tests of the pool itself.

use super::*;

/// Finish an upload as the service does: queued, its copies recorded,
/// then made.
pub async fn finish(db: &Db, owner: &str, upload: &str, image: &str) -> bool {
    let job = NewJob {
        id: image.to_string(),
        kind: Kind::Jpeg,
        bytes: 1234,
        tiff: false,
    };
    if !db.begin_job(owner, upload, job).await.unwrap() {
        return false;
    }
    db.add_stray(image).await.unwrap();
    let made = Made {
        width: 400,
        height: 300,
        bytes: 1234,
        sha256: vec![1; 32],
        ..Made::default()
    };
    let claimed = db
        .claim("w", false, now() + 60_000, &[])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.image.id, image);
    db.finish_job(owner, "w", image, made).await.unwrap()
}

/// An album of `owner` holding `n` images, added through uploads as
/// the service adds them.
pub async fn album_with(db: &Db, owner: &str, n: usize) -> (Album, Vec<String>) {
    let album = db.create_album(owner, "trip").await.unwrap();
    let files = (0..n).map(|i| (format!("{i}.jpg"), 10)).collect();
    let uploads = db
        .begin_uploads(owner, &album.id, files, false)
        .await
        .unwrap()
        .unwrap();
    let mut ids = Vec::new();
    for u in uploads {
        let id = crate::id::new();
        assert!(finish(db, owner, &u.id, &id).await);
        ids.push(id);
    }
    (album, ids)
}

pub async fn order(db: &Db, album: &str) -> Vec<String> {
    db.images(album)
        .await
        .unwrap()
        .into_iter()
        .map(|i| i.id)
        .collect()
}

#[tokio::test]
async fn writes_are_announced_and_reads_are_not() {
    let db = Db::temp().await;
    let rx = db.writes();
    let before = *rx.borrow();
    db.cards("ann").await.unwrap();
    assert_eq!(*rx.borrow(), before);
    db.create_album("ann", "").await.unwrap();
    assert!(*rx.borrow() > before);
}

#[tokio::test]
async fn a_change_wakes_only_the_pages_of_whoever_owns_it() {
    let db = Db::temp().await;
    let mut rx = db.changes();
    let album = db.create_album("ann", "").await.unwrap();
    assert_eq!(&*rx.try_recv().unwrap(), "ann");
    // A refused edit changes nothing anyone's pages show.
    let edit = AlbumEdit {
        title: Some("mine".into()),
        ..Default::default()
    };
    assert!(!db.edit_album("bob", &album.id, edit).await.unwrap());
    assert!(rx.try_recv().is_err());
}

/// An album of ann's with a job of each kind queued.
pub(crate) async fn queued(db: &Db) -> (String, String) {
    let album = db.create_album("ann", "").await.unwrap();
    let uploads = db
        .begin_uploads(
            "ann",
            &album.id,
            vec![("a.jpg".into(), 1), ("b.mp4".into(), 1)],
            false,
        )
        .await
        .unwrap()
        .unwrap();
    for (upload, id, kind) in [
        (&uploads[0], "PICTURE000", Kind::Jpeg),
        (&uploads[1], "VIDEO00000", Kind::Mp4),
    ] {
        let job = NewJob {
            id: id.into(),
            kind,
            bytes: 1,
            tiff: false,
        };
        assert!(db.begin_job("ann", &upload.id, job).await.unwrap());
    }
    ("PICTURE000".into(), "VIDEO00000".into())
}
