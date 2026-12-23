use super::*;
use crate::db::tests::*;
use crate::jobs::Failure;

#[tokio::test]
async fn a_failed_tiff_counts_for_nothing() {
    let db = Db::temp().await;
    let album = db.create_album("ann", "").await.unwrap();
    let files = vec![("a.tiff".into(), 9), ("b.tiff".into(), 9)];
    let uploads = db
        .begin_uploads("ann", &album.id, files, false)
        .await
        .unwrap()
        .unwrap();
    for (upload, id) in uploads.iter().zip(["HELD000000", "WAITING000"]) {
        let job = NewJob {
            id: id.into(),
            kind: Kind::Png,
            bytes: 9,
            tiff: true,
        };
        assert!(db.begin_job("ann", &upload.id, job).await.unwrap());
    }
    let held = db.claim("w", false, now() + 60_000, &[]).await.unwrap();
    let held = held.unwrap().image.id;
    let waiting = db.waiting(false, now()).await.unwrap();
    let [(waiting, owner)] = &waiting[..] else {
        panic!("one waits: {waiting:?}");
    };
    assert_eq!(owner, "ann");
    let why = Failure::Unattended;
    assert!(!db.fail_waiting("ann", &held, why).await.unwrap(), "held");
    assert!(!db.fail_waiting("bob", waiting, why).await.unwrap());
    assert!(db.fail_waiting("ann", waiting, why).await.unwrap());
    assert!(db.fail_job("ann", "w", &held, why).await.unwrap());
    for id in [&held, waiting] {
        assert_eq!(db.image(id).await.unwrap().unwrap().0.stored(), 0);
    }
}

#[tokio::test]
async fn a_jobs_copies_are_never_swept_while_it_is_made() {
    let db = Db::temp().await;
    let album = db.create_album("ann", "").await.unwrap();
    let uploads = db
        .begin_uploads("ann", &album.id, vec![("a".into(), 1)], false)
        .await
        .unwrap()
        .unwrap();
    let job = NewJob {
        id: "MAKING0000".into(),
        kind: Kind::Jpeg,
        bytes: 1,
        tiff: false,
    };
    assert!(db.begin_job("ann", &uploads[0].id, job).await.unwrap());
    // Recorded before they are written, and the row stands: the sweep
    // leaves them.
    db.add_stray("MAKING0000").await.unwrap();
    assert!(db.claim_strays(now() + 1).await.unwrap().is_empty());
    // Deleted meanwhile: the worker's finish fails and the sweep has them.
    db.delete_images("ann", vec!["MAKING0000".into()])
        .await
        .unwrap();
    assert!(
        !db.finish_job("ann", "w", "MAKING0000", Made::default())
            .await
            .unwrap()
    );
    assert_eq!(db.claim_strays(now() + 1).await.unwrap(), ["MAKING0000"]);
}

#[tokio::test]
async fn a_job_is_claimed_once_until_its_lease_lapses() {
    let db = Db::temp().await;
    let (picture, video) = queued(&db).await;
    let later = now() + 60_000;
    let claimed = db.claim("w1", false, later, &[]).await.unwrap().unwrap();
    assert_eq!(
        (claimed.image.id.as_str(), claimed.owner.as_str()),
        (picture.as_str(), "ann")
    );
    assert_eq!(claimed.image.status, Status::Processing);
    // Pictures and videos are claimed apart, and a held one is not offered.
    assert!(db.claim("w2", false, later, &[]).await.unwrap().is_none());
    assert_eq!(
        db.claim("w2", true, later, &[])
            .await
            .unwrap()
            .unwrap()
            .image
            .id,
        video
    );
    assert!(db.renew("w1", &picture, later).await.unwrap());
    assert!(
        !db.renew("w2", &picture, later).await.unwrap(),
        "only its holder renews it"
    );
    // A lapsed lease is anyone's.
    assert!(db.renew("w1", &picture, now() - 1).await.unwrap());
    let again = db.claim("w3", false, later, &[]).await.unwrap().unwrap();
    assert_eq!(
        (again.image.id.as_str(), again.image.status),
        (picture.as_str(), Status::Processing)
    );
    assert!(
        !db.renew("w1", &picture, later).await.unwrap(),
        "w1 lost it"
    );
    // Put back to wait a while, then taken up again.
    db.release("w3", &picture, now() + 60_000).await.unwrap();
    assert!(db.claim("w4", false, later, &[]).await.unwrap().is_none());
    db.release("w3", &picture, 0).await.unwrap();
    assert!(
        db.claim("w4", false, later, &[]).await.unwrap().is_none(),
        "w3 no longer held it"
    );
    // A worker takes up a lapsed job of its own it is not making, as
    // when its end was never heard, but not one it is.
    assert!(db.renew("w2", &video, now() - 1).await.unwrap());
    assert!(
        db.claim("w2", true, later, std::slice::from_ref(&video))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        db.claim("w2", true, later, &[])
            .await
            .unwrap()
            .unwrap()
            .image
            .id,
        video
    );
}

/// An image made before its worker kept a wash is waiting for one until
/// it has it, or is known to have none.
#[tokio::test]
async fn an_image_without_a_wash_waits_for_one() {
    let db = Db::temp().await;
    let (picture, video) = queued(&db).await;
    for video in [true, false] {
        db.claim("w", video, now() + 60_000, &[])
            .await
            .unwrap()
            .unwrap();
    }
    assert!(db.unwashed(9).await.unwrap().is_empty(), "nothing is made");
    let field = Field::of_rgba(&[9, 99, 199, 255], 1, 1).unwrap();
    let washed = Made {
        wash: field.as_bytes().to_vec(),
        ..Made::default()
    };
    assert!(db.finish_job("ann", "w", &video, washed).await.unwrap());
    let older = Made::default();
    assert!(db.finish_job("ann", "w", &picture, older).await.unwrap());
    assert_eq!(
        db.unwashed(9).await.unwrap(),
        std::slice::from_ref(&picture)
    );
    let (image, _) = db.image(&video).await.unwrap().unwrap();
    assert_eq!(image.wash.as_ref(), Some(&field));

    assert!(db.record_wash(&picture, None).await.unwrap());
    assert!(db.unwashed(9).await.unwrap().is_empty());
    assert!(
        !db.record_wash(&picture, Some(field)).await.unwrap(),
        "settled once"
    );
}

/// A video converted though it was asked to be kept as recorded says so
/// on its row, and one kept as asked does not; an older worker's report,
/// which has no such field, reads as kept.
#[tokio::test]
async fn a_finished_job_records_whether_it_was_converted_after_all() {
    let db = Db::temp().await;
    let (picture, video) = queued(&db).await;
    for video in [true, false] {
        db.claim("w", video, now() + 60_000, &[])
            .await
            .unwrap()
            .unwrap();
    }
    let converted = Made {
        converted_from_recorded: true,
        ..Made::default()
    };
    assert!(db.finish_job("ann", "w", &video, converted).await.unwrap());
    assert!(
        db.finish_job("ann", "w", &picture, Made::default())
            .await
            .unwrap()
    );
    let (v, _) = db.image(&video).await.unwrap().unwrap();
    let (p, _) = db.image(&picture).await.unwrap().unwrap();
    assert!(v.converted_from_recorded);
    assert!(!p.converted_from_recorded);

    let older: Made = serde_json::from_str(
        r#"{"width":1,"height":1,"bytes":0,"animated":false,"display":false,"sha256":[],"duration_ms":null,"audio":false}"#,
    )
    .unwrap();
    assert!(!older.converted_from_recorded);
}

#[tokio::test]
async fn a_made_job_is_ready_and_a_failed_one_says_why() {
    let db = Db::temp().await;
    let (picture, video) = queued(&db).await;
    let made = Made {
        width: 640,
        height: 360,
        bytes: 99,
        sha256: vec![7; 32],
        duration_ms: Some(4200),
        audio: true,
        display: true,
        ..Made::default()
    };
    db.claim("w", true, now() + 60_000, &[])
        .await
        .unwrap()
        .unwrap();
    db.claim("w", false, now() + 60_000, &[])
        .await
        .unwrap()
        .unwrap();
    assert!(
        !db.finish_job("ann", "other", &video, made.clone())
            .await
            .unwrap(),
        "only its holder finishes it"
    );
    assert!(db.finish_job("ann", "w", &video, made).await.unwrap());
    let (v, _) = db.image(&video).await.unwrap().unwrap();
    assert_eq!(
        (v.status, v.width, v.duration_ms, v.audio, v.display),
        (Status::Ready, 640, Some(4200), true, true)
    );
    assert!(
        !db.finish_job("bob", "w", &picture, Made::default())
            .await
            .unwrap(),
        "not bob's"
    );
    assert!(
        !db.fail_job("ann", "other", &picture, Failure::Unreadable)
            .await
            .unwrap()
    );
    assert!(
        db.fail_job("ann", "w", &picture, Failure::Unreadable)
            .await
            .unwrap()
    );
    let (p, _) = db.image(&picture).await.unwrap().unwrap();
    assert_eq!(
        (p.status, p.failure),
        (Status::Failed, Some(Failure::Unreadable))
    );
    assert!(
        db.claim("w", false, now() + 1000, &[])
            .await
            .unwrap()
            .is_none()
    );
}
