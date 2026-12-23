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
