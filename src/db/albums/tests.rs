use super::*;
use crate::db::tests::*;

#[tokio::test]
async fn uploads_keep_the_order_they_were_picked_in_whatever_order_they_finish() {
    let db = Db::temp().await;
    let album = db.create_album("ann", "").await.unwrap();
    let files = vec![("a".into(), 1), ("b".into(), 1), ("c".into(), 1)];
    let uploads = db
        .begin_uploads("ann", &album.id, files, false)
        .await
        .unwrap()
        .unwrap();
    for (u, id) in uploads.iter().rev().zip(["C", "B", "A"]) {
        finish(&db, "ann", &u.id, id).await;
    }
    assert_eq!(order(&db, &album.id).await, ["A", "B", "C"]);
    let names: Vec<_> = db
        .images(&album.id)
        .await
        .unwrap()
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert_eq!(names, ["a", "b", "c"]);
}

#[tokio::test]
async fn nobody_touches_an_album_they_do_not_own() {
    let db = Db::temp().await;
    let (album, ids) = album_with(&db, "ann", 2).await;
    let theirs = db.create_album("bob", "").await.unwrap();
    let edit = AlbumEdit {
        title: Some("mine now".into()),
        ..Default::default()
    };
    assert!(!db.edit_album("bob", &album.id, edit).await.unwrap());
    assert!(!db.set_caption("bob", &ids[0], "hi").await.unwrap());
    assert!(!db.reorder("bob", &album.id, ids.clone()).await.unwrap());
    assert!(!db.set_cover("bob", &album.id, &ids[1]).await.unwrap());
    assert_eq!(
        db.move_images("bob", ids.clone(), &theirs.id)
            .await
            .unwrap(),
        0
    );
    assert!(
        db.delete_images("bob", ids.clone())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(db.delete_album("bob", &album.id).await.unwrap().is_none());
    assert!(
        db.begin_uploads("bob", &album.id, vec![("x".into(), 1)], false)
            .await
            .unwrap()
            .is_none()
    );
    // And not by moving their own images into it either.
    let (_, bobs) = album_with(&db, "bob", 1).await;
    assert_eq!(db.move_images("bob", bobs, &album.id).await.unwrap(), 0);

    assert_eq!(db.album(&album.id).await.unwrap().unwrap().title, "trip");
    assert_eq!(order(&db, &album.id).await, ids);
}

#[tokio::test]
async fn reorder_puts_the_named_first_and_keeps_the_rest() {
    let db = Db::temp().await;
    let (album, ids) = album_with(&db, "ann", 4).await;
    let wanted = vec![
        ids[2].clone(),
        "not-there".into(),
        ids[0].clone(),
        ids[2].clone(),
    ];
    assert!(db.reorder("ann", &album.id, wanted).await.unwrap());
    assert_eq!(
        order(&db, &album.id).await,
        [
            ids[2].clone(),
            ids[0].clone(),
            ids[1].clone(),
            ids[3].clone()
        ]
    );
    // Images added after a reorder still go at the end.
    let uploads = db
        .begin_uploads("ann", &album.id, vec![("e".into(), 1)], false)
        .await
        .unwrap()
        .unwrap();
    finish(&db, "ann", &uploads[0].id, "EEEEEEEEEE").await;
    assert_eq!(order(&db, &album.id).await.last().unwrap(), "EEEEEEEEEE");
}

#[tokio::test]
async fn moving_images_appends_them_and_clears_a_cover_they_left() {
    let db = Db::temp().await;
    let (from, ids) = album_with(&db, "ann", 3).await;
    let (to, theirs) = album_with(&db, "ann", 1).await;
    assert!(db.set_cover("ann", &from.id, &ids[1]).await.unwrap());
    assert_eq!(
        db.move_images("ann", vec![ids[1].clone(), ids[0].clone()], &to.id)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        order(&db, &to.id).await,
        [theirs[0].clone(), ids[1].clone(), ids[0].clone()]
    );
    assert_eq!(order(&db, &from.id).await, [ids[2].clone()]);
    assert_eq!(db.album(&from.id).await.unwrap().unwrap().cover, None);
}

#[tokio::test]
async fn deleting_an_album_takes_its_images_and_uploads() {
    let db = Db::temp().await;
    let (album, ids) = album_with(&db, "ann", 2).await;
    let pending = db
        .begin_uploads("ann", &album.id, vec![("p".into(), 1)], false)
        .await
        .unwrap()
        .unwrap();
    let mut gone = db.delete_album("ann", &album.id).await.unwrap().unwrap();
    gone.sort();
    let mut ids = ids;
    ids.sort();
    assert_eq!(gone, ids);
    assert!(db.image(&ids[0]).await.unwrap().is_none());
    assert!(db.upload(&pending[0].id).await.unwrap().is_none());
    // A file that finishes after its album went is not added anywhere.
    assert!(!finish(&db, "ann", &pending[0].id, "LATELATE00").await);
}

#[tokio::test]
async fn cards_show_counts_and_the_cover_or_the_first_image() {
    let db = Db::temp().await;
    let (album, ids) = album_with(&db, "ann", 3).await;
    db.create_album("ann", "empty").await.unwrap();
    db.create_album("bob", "not mine").await.unwrap();
    let cards = db.cards("ann").await.unwrap();
    assert_eq!(cards.len(), 2);
    let card = cards.iter().find(|c| c.album.id == album.id).unwrap();
    assert_eq!((card.count, card.bytes), (3, 3 * 1234));
    assert_eq!(card.cover.as_ref().unwrap().id, ids[0]);
    db.set_cover("ann", &album.id, &ids[2]).await.unwrap();
    let cards = db.cards("ann").await.unwrap();
    let card = cards.iter().find(|c| c.album.id == album.id).unwrap();
    assert_eq!(card.cover.as_ref().unwrap().id, ids[2]);
    assert!(cards.iter().any(|c| c.count == 0 && c.cover.is_none()));
    // One by itself is as the list has it, and its owner's alone.
    let alone = db.card("ann", &album.id).await.unwrap().unwrap();
    assert_eq!(alone.count, card.count);
    assert_eq!(alone.bytes, card.bytes);
    assert_eq!(alone.cover.unwrap().id, ids[2]);
    assert!(db.card("bob", &album.id).await.unwrap().is_none());
}

#[tokio::test]
async fn an_image_has_its_place_in_its_album() {
    let db = Db::temp().await;
    let (album, ids) = album_with(&db, "ann", 3).await;
    let place = db.place(&album.id, &ids[1]).await.unwrap().unwrap();
    assert_eq!((place.at, place.total), (2, 3));
    assert_eq!(place.prev.as_ref(), Some(&ids[0]));
    assert_eq!(place.next.as_ref(), Some(&ids[2]));
    let first = db.place(&album.id, &ids[0]).await.unwrap().unwrap();
    assert_eq!((first.at, first.prev), (1, None));
    assert_eq!(first.first, ids[0]);
    let elsewhere = db.create_album("ann", "").await.unwrap();
    assert_eq!(db.place(&elsewhere.id, &ids[0]).await.unwrap(), None);
}
