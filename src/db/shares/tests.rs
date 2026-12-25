use super::*;
use crate::db::tests::*;

async fn private(db: &Db, who: &Person, album: &str, private: bool) {
    let edit = AlbumEdit {
        private: Some(private),
        ..AlbumEdit::default()
    };
    assert!(db.edit_album(who.id, album, edit).await.unwrap());
}

#[tokio::test]
async fn an_album_is_public_by_its_shares_until_it_is_private() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let (trip, ids) = album_with(&db, &ann, 2).await;
    let first = trip.share.clone().unwrap();
    let target = Target::Album(trip.id.clone());
    let second = db.create_share(ann.id, target, true, true).await;
    let second = second.unwrap().unwrap();
    for share in [&first, &second.id] {
        let (_, album) = db.shared_album(share).await.unwrap().unwrap();
        assert_eq!(album.id, trip.id);
        assert_eq!(db.shared_photos(share).await.unwrap().len(), 2);
        assert!(db.shared_photo(share, &ids[0]).await.unwrap().is_some());
    }
    // Private, none of them answers, and public again they do at the same addresses.
    private(&db, &ann, &trip.id, true).await;
    for share in [&first, &second.id] {
        assert!(db.share(share).await.unwrap().is_none());
        assert!(db.shared_album(share).await.unwrap().is_none());
        assert!(db.shared_photos(share).await.unwrap().is_empty());
        assert!(db.shared_photo(share, &ids[0]).await.unwrap().is_none());
    }
    private(&db, &ann, &trip.id, false).await;
    assert!(db.share(&first).await.unwrap().is_some());
    // Ending one leaves the other.
    assert!(db.end_share(ann.id, &first).await.unwrap().is_some());
    assert!(db.share(&first).await.unwrap().is_none());
    assert!(db.share(&second.id).await.unwrap().is_some());
}

/// Neither the id of an album nor of a photo opens it.
#[tokio::test]
async fn only_a_share_is_an_address() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let (trip, ids) = album_with(&db, &ann, 1).await;
    let alone = photos(&db, &ann, None, 1).await;
    for id in [&trip.id, &ids[0]] {
        assert!(db.share(id).await.unwrap().is_none());
        assert!(db.shared_photo(id, &ids[0]).await.unwrap().is_none());
    }
    // A share gives what it is of, and nothing beside it.
    let share = trip.share.unwrap();
    assert!(db.shared_photo(&share, &alone[0]).await.unwrap().is_none());
    let file = db.files(ann.id, &alone[0]).await.unwrap().remove(0);
    let target = Target::Photo(ids[0].clone());
    let of_one = db.create_share(ann.id, target, true, true).await;
    let of_one = of_one.unwrap().unwrap().id;
    assert!(db.shared_photo(&of_one, &ids[0]).await.unwrap().is_some());
    assert!(db.shared_photo(&of_one, &alone[0]).await.unwrap().is_none());
    assert!(db.shared_file(&of_one, &file.id).await.unwrap().is_none());
}

/// A raw says where and when it was taken, so it is given only with the originals; a JPEG as it came with either.
#[tokio::test]
async fn a_share_gives_files_only_as_it_says() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let uploads = begin(&db, &ann, None, &["a.raf", "a.jpg", "a.xmp"]).await;
    let photo = added(&db, &ann, &uploads[0]).await;
    for upload in &uploads[1..] {
        added(&db, &ann, upload).await;
    }
    make_all(&db).await;
    let target = Target::Photo(photo.clone());
    let share = db.create_share(ann.id, target, false, false).await;
    let share = share.unwrap().unwrap().id;
    let files = db.files(ann.id, &photo).await.unwrap();
    let given = async || {
        let mut given = Vec::new();
        for file in &files {
            if db.shared_file(&share, &file.id).await.unwrap().is_some() {
                given.push(file.name.as_str());
            }
        }
        given.sort_unstable();
        let listed = db.shared_files(&share, &photo).await.unwrap();
        let mut listed: Vec<_> = listed.into_iter().map(|f| f.name).collect();
        listed.sort_unstable();
        assert_eq!(listed, given);
        given
    };
    let set = async |metadata, originals| {
        let set = db.edit_share(ann.id, &share, metadata, originals).await;
        let set = set.unwrap().unwrap();
        (set.metadata, set.originals)
    };
    assert_eq!(given().await, [""; 0]);
    assert_eq!(set(Some(true), None).await, (true, false));
    assert_eq!(given().await, ["a.jpg"]);
    assert_eq!(set(None, Some(true)).await, (true, true));
    assert_eq!(given().await, ["a.jpg", "a.raf", "a.xmp"]);
    // Without metadata there are no originals to give either.
    assert_eq!(set(Some(false), None).await, (false, false));
    assert_eq!(given().await, [""; 0]);
    // And the originals bring it back.
    assert_eq!(set(None, Some(true)).await, (true, true));
    assert_eq!(set(None, Some(false)).await, (true, false));
}

#[tokio::test]
async fn nobody_shares_what_is_in_a_library_they_are_not_in() {
    let db = Db::temp().await;
    let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
    let (trip, ids) = album_with(&db, &ann, 1).await;
    let share = trip.share.clone().unwrap();
    for target in [
        Target::Album(trip.id.clone()),
        Target::Photo(ids[0].clone()),
    ] {
        let made = db.create_share(bob.id, target.clone(), false, false).await;
        assert!(made.unwrap().is_none());
        assert!(db.shares(bob.id, target).await.unwrap().is_empty());
    }
    let edited = db.edit_share(bob.id, &share, Some(true), Some(true)).await;
    assert!(edited.unwrap().is_none());
    assert!(db.end_share(bob.id, &share).await.unwrap().is_none());
    let left = db.share(&share).await.unwrap().unwrap();
    assert!(!left.metadata && !left.originals);
}

/// A photo in the trash is given by none of its shares, and cannot be shared.
#[tokio::test]
async fn the_trash_is_not_shared() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let ids = photos(&db, &ann, None, 1).await;
    let target = || Target::Photo(ids[0].clone());
    let share = db.create_share(ann.id, target(), false, false).await;
    let share = share.unwrap().unwrap().id;
    db.trash(ann.id, ids.clone(), true).await.unwrap();
    assert!(db.shared_photo(&share, &ids[0]).await.unwrap().is_none());
    let made = db.create_share(ann.id, target(), false, false).await;
    assert!(made.unwrap().is_none());
    db.trash(ann.id, ids.clone(), false).await.unwrap();
    assert!(db.shared_photo(&share, &ids[0]).await.unwrap().is_some());
}
