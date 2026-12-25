use std::collections::BTreeMap;

use super::*;
use crate::db::tests::*;
use dither_effects::Effect;

/// What an app that keeps a copy of the library has: each thing as last heard, by kind and id.
#[derive(Debug, Default, PartialEq)]
struct Copy(BTreeMap<(&'static str, String), String>);

impl Copy {
    /// Bring it up to date from the number it is at, a page at a time.
    async fn follow(&mut self, db: &Db, of: &Person, mut at: i64, page: i64) -> i64 {
        loop {
            let since = db.since_by(of.id, &of.library, at, page).await;
            let since = since.unwrap().unwrap();
            for gone in &since.gone {
                let kind = ["photo", "album", "share"]
                    .into_iter()
                    .find(|k| gone.kind == *k);
                self.0.remove(&(kind.unwrap(), gone.id.clone()));
            }
            for photo in &since.photos {
                let files: Vec<_> = since.files.iter().filter(|f| f.photo == photo.id).collect();
                let said = format!("{photo:?} {files:?}");
                self.0.insert(("photo", photo.id.clone()), said);
            }
            for (album, photos) in &since.albums {
                let said = format!("{album:?} {photos:?}");
                self.0.insert(("album", album.id.clone()), said);
            }
            for share in &since.shares {
                self.0
                    .insert(("share", share.id.clone()), format!("{share:?}"));
            }
            assert!(since.change >= at && (since.change > at || !since.more));
            at = since.change;
            if !since.more {
                return at;
            }
        }
    }
}

/// Whoever applies what has changed since any number they were at has what whoever reads all of it has.
#[tokio::test]
async fn following_the_changes_from_any_number_ends_with_the_library_as_it_is() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    // Copies that stopped listening after each step, and the number each is at.
    let mut copies: Vec<(Copy, i64)> = vec![(Copy::default(), 0)];
    macro_rules! step {
        ($change:expr) => {{
            let out = $change;
            let mut copy = Copy::default();
            let at = copy.follow(&db, &ann, 0, PAGE).await;
            copies.push((copy, at));
            out
        }};
    }
    let (trip, ids) = step!(album_with(&db, &ann, 3).await);
    let alone = step!(photos(&db, &ann, None, 2).await);
    step!(db.set_caption(ann.id, &ids[0], "a caption").await.unwrap());
    let paper = db.set_effect(ann.id, &ids[1], Effect::Paper, None, None);
    step!(assert!(paper.await.unwrap()));
    step!(
        db.reorder(ann.id, &trip.id, vec![ids[2].clone()])
            .await
            .unwrap()
    );
    step!(db.set_cover(ann.id, &trip.id, &ids[1]).await.unwrap());
    let other = step!(album(&db, &ann, "other").await);
    let add = db.add_to_album(ann.id, &other.id, alone.clone(), None);
    step!(add.await.unwrap());
    let moving = db.add_to_album(
        ann.id,
        &other.id,
        vec![ids[0].clone()],
        Some(trip.id.clone()),
    );
    step!(assert_eq!(moving.await.unwrap(), 1));
    let of_photo = Target::Photo(alone[0].clone());
    let share = db.create_share(ann.id, of_photo, false, false).await;
    let share = step!(share.unwrap().unwrap());
    step!(
        db.edit_share(ann.id, &share.id, Some(true), None)
            .await
            .unwrap()
    );
    step!(
        db.trash(ann.id, vec![alone[0].clone()], true)
            .await
            .unwrap()
    );
    step!(db.end_share(ann.id, &share.id).await.unwrap());
    step!(db.purge(ann.id, vec![alone[0].clone()]).await.unwrap());
    let hearts = AlbumEdit {
        accepts_hearts: Some(true),
        ..AlbumEdit::default()
    };
    step!(db.edit_album(ann.id, &trip.id, hearts).await.unwrap());
    let link = trip.share.clone().unwrap();
    step!(assert_eq!(db.heart(&link).await.unwrap(), Some(1)));
    step!(db.delete_album(ann.id, &other.id).await.unwrap());
    let sidecar = Batch {
        files: vec![Declared {
            name: "1.xmp".into(),
            size: 1,
            photo: Some(ids[1].clone()),
            ..Declared::default()
        }],
        ..Batch::default()
    };
    let begun = db.begin_uploads(ann.id, &ann.library, sidecar).await;
    step!(added(&db, &ann, &begun.unwrap().unwrap()[0]).await);
    step!(make_all(&db).await);

    let (whole, latest) = copies.pop().unwrap();
    assert_eq!(db.change(ann.id, &ann.library).await.unwrap(), Some(latest));
    assert!(whole.0.len() == 4 + 1 + 1, "{whole:#?}");
    for (n, (mut copy, at)) in copies.into_iter().enumerate() {
        // By pages of any size, down to one photo at a time.
        let page = [PAGE, 1, 2][n % 3];
        assert_eq!(copy.follow(&db, &ann, at, page).await, latest);
        assert_eq!(copy, whole, "from {at}, after step {n}");
    }
}

#[tokio::test]
async fn a_library_is_its_members_alone() {
    let db = Db::temp().await;
    let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
    album_with(&db, &ann, 2).await;
    assert!(db.since(bob.id, &ann.library, 0).await.unwrap().is_none());
    assert_eq!(db.change(bob.id, &ann.library).await.unwrap(), None);
    let usage = db.usage(bob.id, &ann.library).await.unwrap();
    assert_eq!((usage.albums, usage.photos, usage.bytes), (0, 0, 0));
    let usage = db.usage(ann.id, &ann.library).await.unwrap();
    assert_eq!((usage.albums, usage.photos, usage.bytes), (1, 2, 2 * 1234));
    assert_eq!(db.totals().await.unwrap(), (1, 2, 2 * 1234));
}

/// Someone who may look at a library changes nothing in it.
#[tokio::test]
async fn a_viewer_reads_and_does_not_write() {
    let db = Db::temp().await;
    let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
    let (trip, ids) = album_with(&db, &ann, 1).await;
    let (library, viewer) = (ann.library.clone(), bob.id);
    let joined = db.run(move |c| {
        c.execute(
            "INSERT INTO members (library, account, role) VALUES (?1, ?2, 'viewer')",
            params![library, viewer],
        )
    });
    joined.await.unwrap();
    assert!(db.photo(bob.id, &ids[0]).await.unwrap().is_some());
    assert_eq!(order(&db, &bob, &trip.id).await, ids);
    assert!(!db.set_caption(bob.id, &ids[0], "hi").await.unwrap());
    assert!(
        db.trash(bob.id, ids.clone(), true)
            .await
            .unwrap()
            .is_empty()
    );
    let made = db.create_album(bob.id, &ann.library, None, "").await;
    assert!(made.unwrap().is_none());
    let share = Target::Photo(ids[0].clone());
    let shared = db.create_share(bob.id, share, false, false).await;
    assert!(shared.unwrap().is_none());
    // Their own library is still the one they have.
    assert_eq!(person(&db, "bob").await.library, bob.library);
}
