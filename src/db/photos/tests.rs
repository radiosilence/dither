use super::*;
use crate::db::tests::*;

#[tokio::test]
async fn nobody_touches_a_photo_of_a_library_they_are_not_in() {
    let db = Db::temp().await;
    let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
    let ids = photos(&db, &ann, None, 1).await;
    let id = ids[0].as_str();
    assert!(db.photo(bob.id, id).await.unwrap().is_none());
    assert!(db.files(bob.id, id).await.unwrap().is_empty());
    let file = db.files(ann.id, id).await.unwrap().remove(0);
    assert!(db.file(bob.id, &file.id).await.unwrap().is_none());
    assert!(!db.set_caption(bob.id, id, "hi").await.unwrap());
    let effect = db
        .set_effect(bob.id, id, Effect::Paper, Some(6), None)
        .await;
    assert!(!effect.unwrap());
    assert!(
        db.trash(bob.id, ids.clone(), true)
            .await
            .unwrap()
            .is_empty()
    );
    let listed = db.library_photos(bob.id, &ann.library, None, 9).await;
    assert!(listed.unwrap().is_empty());
    let within = Within::Library(ann.library.clone());
    assert_eq!(db.position(bob.id, within, id).await.unwrap(), None);
    // In the trash it is no more theirs.
    db.trash(ann.id, ids.clone(), true).await.unwrap();
    assert!(
        db.trashed(bob.id, &ann.library, 9)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        db.trash(bob.id, ids.clone(), false)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        db.purge(bob.id, ids.clone()).await.unwrap(),
        Default::default()
    );
    assert_eq!(db.trashed(ann.id, &ann.library, 9).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_photo_in_the_trash_is_nowhere_until_it_comes_back() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let (trip, ids) = album_with(&db, &ann, 2).await;
    let id = vec![ids[0].clone()];
    // Not from anywhere but the trash.
    assert!(db.purge(ann.id, id.clone()).await.unwrap().0.is_empty());
    assert_eq!(db.trash(ann.id, id.clone(), true).await.unwrap(), id);
    assert_eq!(order(&db, &ann, &trip.id).await, [ids[1].clone()]);
    let left = db.library_photos(ann.id, &ann.library, None, 9).await;
    assert_eq!(left.unwrap().len(), 1);
    let share = trip.share.as_deref().unwrap();
    let shared = db.shared_photo(share, &ids[0]).await.unwrap();
    assert!(shared.is_none());
    // It still takes room, and comes back to where it was.
    let usage = db.usage(ann.id, &ann.library).await.unwrap();
    assert_eq!((usage.photos, usage.bytes), (1, 2 * 1234));
    assert_eq!(db.trash(ann.id, id.clone(), false).await.unwrap(), id);
    assert_eq!(order(&db, &ann, &trip.id).await, ids);
}

#[tokio::test]
async fn the_trash_empties_of_what_has_been_in_it_long_enough() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let ids = photos(&db, &ann, None, 2).await;
    db.trash(ann.id, vec![ids[0].clone()], true).await.unwrap();
    assert!(db.empty_trash(now() - 1000).await.unwrap().is_empty());
    let keys = db.empty_trash(now() + 1).await.unwrap();
    assert_eq!(keys.len(), 5, "its file and four copies: {keys:?}");
    assert!(db.photo(ann.id, &ids[0]).await.unwrap().is_none());
    assert!(db.photo(ann.id, &ids[1]).await.unwrap().is_some());
}

/// What a file said stays, whatever is set after.
#[tokio::test]
async fn an_edit_is_kept_beside_what_the_files_said() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let ids = photos(&db, &ann, None, 1).await;
    let before = db.photo(ann.id, &ids[0]).await.unwrap().unwrap();
    for caption in ["first", "a caption  "] {
        assert!(db.set_caption(ann.id, &ids[0], caption).await.unwrap());
    }
    let effect = db.set_effect(ann.id, &ids[0], Effect::Paper, Some(6), None);
    assert!(effect.await.unwrap());
    let after = db.photo(ann.id, &ids[0]).await.unwrap().unwrap();
    assert_eq!(after.caption, "a caption");
    assert_eq!((after.look.effect, after.look.dot_size), (Effect::Paper, 6));
    assert_eq!(after.said, before.said);
    let edits: Vec<(String, String, i64)> = db
        .run(|c| {
            c.prepare(
                "SELECT field, value, account FROM edits WHERE program IS NULL ORDER BY field",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
        })
        .await
        .unwrap();
    let fields: Vec<_> = edits.iter().map(|(field, ..)| field.as_str()).collect();
    assert_eq!(fields, ["caption", "dot_size", "effect"]);
    assert!(edits[0].1.contains("a caption") && edits.iter().all(|e| e.2 == ann.id));
}

#[tokio::test]
async fn photos_come_by_date_and_have_their_place_among_the_others() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let trip = album(&db, &ann, "").await;
    let uploads = begin(
        &db,
        &ann,
        Some(&trip.id),
        &["a.jpg", "b.jpg", "c.jpg", "d.jpg"],
    )
    .await;
    let mut ids = Vec::new();
    // Two of them within one second.
    for (upload, second) in uploads.iter().zip([2, 9, 5, 5]) {
        ids.push(added(&db, &ann, upload).await);
        let job = claim(&db, Task::Picture).await.unwrap();
        let made = Made {
            details: crate::details::Details {
                taken: Some(format!("2026-05-01T12:00:0{second}")),
                ..Default::default()
            },
            ..Made::default()
        };
        assert!(db.finish_job("w", &job.id, made).await.unwrap());
    }
    let mut same = [ids[2].clone(), ids[3].clone()];
    same.sort();
    let expected = [&ids[1], &same[0], &same[1], &ids[0]].map(Clone::clone);
    let mut paged = Vec::new();
    let mut after = None;
    loop {
        let page = db.library_photos(ann.id, &ann.library, after, 1).await;
        let Some(photo) = page.unwrap().pop() else {
            break;
        };
        after = Some((photo.at, photo.id.clone()));
        paged.push(photo.id);
    }
    assert_eq!(paged, expected);
    for (at, id) in expected.iter().enumerate() {
        let within = Within::Library(ann.library.clone());
        let place = db.position(ann.id, within, id).await.unwrap().unwrap();
        assert_eq!((place.at, place.total), (at as u64 + 1, 4));
        assert_eq!(place.prev.as_ref(), at.checked_sub(1).map(|n| &expected[n]));
        assert_eq!(place.next.as_ref(), expected.get(at + 1));
        assert_eq!(place.first, expected[0]);
        // In the album they are as they were added.
        let within = Within::Album(trip.id.clone());
        let place = db.position(ann.id, within, id).await.unwrap().unwrap();
        assert_eq!(ids[place.at as usize - 1], *id);
    }
    let elsewhere = Within::Album(album(&db, &ann, "").await.id);
    let place = db.position(ann.id, elsewhere, &ids[0]).await;
    assert_eq!(place.unwrap(), None);
}
