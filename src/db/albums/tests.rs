use super::*;
use crate::db::tests::*;

fn titled(title: &str) -> AlbumEdit {
    AlbumEdit {
        title: Some(title.into()),
        ..AlbumEdit::default()
    }
}

#[tokio::test]
async fn nobody_touches_an_album_of_a_library_they_are_not_in() {
    let db = Db::temp().await;
    let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
    let (trip, ids) = album_with(&db, &ann, 2).await;
    let theirs = album(&db, &bob, "").await;
    assert!(
        !db.edit_album(bob.id, &trip.id, titled("mine now"))
            .await
            .unwrap()
    );
    assert!(!db.reorder(bob.id, &trip.id, ids.clone()).await.unwrap());
    assert!(!db.set_cover(bob.id, &trip.id, &ids[1]).await.unwrap());
    let taken = db.add_to_album(bob.id, &theirs.id, ids.clone(), Some(trip.id.clone()));
    assert_eq!(taken.await.unwrap(), 0);
    // Nor by naming the photos alone, which are no part of their library.
    let taken = db.add_to_album(bob.id, &theirs.id, ids.clone(), None);
    assert_eq!(taken.await.unwrap(), 0);
    let removed = db.remove_from_album(bob.id, &trip.id, ids.clone());
    assert_eq!(removed.await.unwrap(), 0);
    assert!(!db.delete_album(bob.id, &trip.id).await.unwrap());
    assert!(db.album(bob.id, &trip.id).await.unwrap().is_none());
    assert!(db.card(bob.id, &trip.id).await.unwrap().is_none());
    assert!(db.album_photos(bob.id, &trip.id).await.unwrap().is_empty());
    assert!(db.cards(bob.id, &ann.library).await.unwrap().is_empty());
    let made = db.create_album(bob.id, &ann.library, None, "in").await;
    assert!(made.unwrap().is_none());
    // And not by adding their own photos to it either.
    let bobs = photos(&db, &bob, None, 1).await;
    let added = db.add_to_album(bob.id, &trip.id, bobs, None);
    assert_eq!(added.await.unwrap(), 0);

    let trip = db.album(ann.id, &trip.id).await.unwrap().unwrap();
    assert_eq!(trip.title, "trip");
    assert_eq!(order(&db, &ann, &trip.id).await, ids);
}

#[tokio::test]
async fn deleting_an_album_leaves_its_photos_in_the_library() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let (trip, ids) = album_with(&db, &ann, 2).await;
    let pending = begin(&db, &ann, Some(&trip.id), &["late.jpg"]).await;
    assert!(db.delete_album(ann.id, &trip.id).await.unwrap());
    assert!(db.album(ann.id, &trip.id).await.unwrap().is_none());
    for id in &ids {
        assert!(db.photo(ann.id, id).await.unwrap().is_some());
    }
    assert_eq!(db.usage(ann.id, &ann.library).await.unwrap().photos, 2);
    // What was on its way to it is not added anywhere.
    let late = arrive(&db, &ann, &pending[0], b"late").await;
    assert_eq!(late, Recorded::Ended);
}

#[tokio::test]
async fn a_photo_in_two_albums_is_one_photo() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let (first, ids) = album_with(&db, &ann, 2).await;
    let second = album(&db, &ann, "best").await;
    let added = db.add_to_album(ann.id, &second.id, vec![ids[1].clone()], None);
    assert_eq!(added.await.unwrap(), 1);
    assert_eq!(db.usage(ann.id, &ann.library).await.unwrap().photos, 2);
    let albums = db.albums_with(ann.id, &ids[1]).await.unwrap();
    assert_eq!(albums.len(), 2);
    assert!(db.delete_album(ann.id, &first.id).await.unwrap());
    assert_eq!(order(&db, &ann, &second.id).await, [ids[1].clone()]);
}

#[tokio::test]
async fn an_album_takes_the_id_its_maker_gives_it_once() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let make = |id: &str| db.create_album(ann.id, &ann.library, Some(id.into()), "");
    let id = crate::id::new();
    assert_eq!(make(&id).await.unwrap().unwrap().id, id);
    assert!(make(&id).await.unwrap().is_none(), "taken");
    assert!(make("../etc").await.unwrap().is_none(), "not an id");
}

#[tokio::test]
async fn the_first_of_the_albums_are_the_newest() {
    let db = Db::temp().await;
    let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
    for n in 0..5 {
        album(&db, &ann, &format!("album {n}")).await;
        album(&db, &bob, "not mine").await;
    }
    let titles = |cards: Vec<Card>| cards.into_iter().map(|c| c.album.title);
    let all: Vec<_> = titles(db.cards(ann.id, &ann.library).await.unwrap()).collect();
    assert_eq!(all.len(), 5);
    for n in [0, 2, 5, 9] {
        let first = db.first_cards(ann.id, &ann.library, n).await.unwrap();
        let first: Vec<_> = titles(first).collect();
        assert_eq!(first, all[..all.len().min(n as usize)]);
    }
}

#[tokio::test]
async fn cards_show_counts_and_the_cover_or_the_first_photo() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let (trip, ids) = album_with(&db, &ann, 3).await;
    album(&db, &ann, "empty").await;
    let card = async || {
        let cards = db.cards(ann.id, &ann.library).await.unwrap();
        assert!(cards.iter().any(|c| c.count == 0 && c.cover.is_none()));
        let card = cards.into_iter().find(|c| c.album.id == trip.id).unwrap();
        // One by itself is as the list has it.
        let alone = db.card(ann.id, &trip.id).await.unwrap().unwrap();
        assert_eq!((alone.count, alone.bytes), (card.count, card.bytes));
        assert_eq!(alone.cover, card.cover);
        (card.count, card.bytes, card.cover.unwrap().id)
    };
    assert_eq!(card().await, (3, 3 * 1234, ids[0].clone()));
    assert!(db.set_cover(ann.id, &trip.id, &ids[2]).await.unwrap());
    assert_eq!(card().await, (3, 3 * 1234, ids[2].clone()));
    // In the trash it is neither counted nor shown.
    db.trash(ann.id, vec![ids[2].clone()], true).await.unwrap();
    assert_eq!(card().await, (2, 2 * 1234, ids[0].clone()));
}

#[tokio::test]
async fn reorder_puts_the_named_first_and_keeps_the_rest() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let (trip, ids) = album_with(&db, &ann, 4).await;
    let [a, b, c, d] = &ids[..] else { panic!() };
    let wanted = [c, "not-there", a, c].map(ToString::to_string).to_vec();
    assert!(db.reorder(ann.id, &trip.id, wanted).await.unwrap());
    assert_eq!(
        order(&db, &ann, &trip.id).await,
        [c, a, b, d].map(Clone::clone)
    );
    // Photos added after a reorder still go at the end.
    let last = photos(&db, &ann, Some(&trip.id), 1).await;
    assert_eq!(order(&db, &ann, &trip.id).await.last(), last.first());
}

#[tokio::test]
async fn moving_photos_appends_them_and_leaves_a_cover_behind() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let (from, ids) = album_with(&db, &ann, 3).await;
    let (to, there) = album_with(&db, &ann, 1).await;
    assert!(db.set_cover(ann.id, &from.id, &ids[1]).await.unwrap());
    let moving = vec![ids[1].clone(), ids[0].clone()];
    let moved = db.add_to_album(ann.id, &to.id, moving, Some(from.id.clone()));
    assert_eq!(moved.await.unwrap(), 2);
    let expected = [&there[0], &ids[1], &ids[0]].map(Clone::clone);
    assert_eq!(order(&db, &ann, &to.id).await, expected);
    assert_eq!(order(&db, &ann, &from.id).await, [ids[2].clone()]);
    let from = db.card(ann.id, &from.id).await.unwrap().unwrap();
    assert_eq!(from.cover.unwrap().id, ids[2]);
}

#[tokio::test]
async fn a_heart_is_counted_only_for_a_public_album_that_takes_them() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let trip = album(&db, &ann, "").await;
    let first = trip.share.clone().unwrap();
    let set = async |private: bool, accepts_hearts: bool| {
        let edit = AlbumEdit {
            private: Some(private),
            accepts_hearts: Some(accepts_hearts),
            ..AlbumEdit::default()
        };
        assert!(db.edit_album(ann.id, &trip.id, edit).await.unwrap());
    };
    assert_eq!(db.heart(&first).await.unwrap(), None);
    set(false, true).await;
    assert_eq!(db.heart(&first).await.unwrap(), Some(1));
    // They are the album's, whichever of its links they came by.
    let of = Target::Album(trip.id.clone());
    let second = db.create_share(ann.id, of, false, false).await.unwrap();
    assert_eq!(db.heart(&second.unwrap().id).await.unwrap(), Some(2));
    set(true, true).await;
    assert_eq!(db.heart(&first).await.unwrap(), None);
    // An album's own id is not one of its links.
    set(false, true).await;
    assert_eq!(db.heart(&trip.id).await.unwrap(), None);
}
