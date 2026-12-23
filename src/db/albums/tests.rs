use super::*;
use crate::db::tests::*;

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
async fn the_first_of_the_albums_are_the_newest() {
    let db = Db::temp().await;
    for n in 0..5 {
        db.create_album("ann", &format!("album {n}")).await.unwrap();
        db.create_album("bob", "not mine").await.unwrap();
    }
    let titles = |cards: Vec<Card>| cards.into_iter().map(|c| c.album.title);
    let all: Vec<_> = titles(db.cards("ann").await.unwrap()).collect();
    assert_eq!(all.len(), 5);
    for n in [0, 2, 5, 9] {
        let first: Vec<_> = titles(db.first_cards("ann", n).await.unwrap()).collect();
        assert_eq!(first, all[..all.len().min(n as usize)]);
    }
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
