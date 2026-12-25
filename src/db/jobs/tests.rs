use super::*;
use crate::db::tests::*;
use crate::jobs::Failure;

#[tokio::test]
async fn a_photos_copies_are_never_swept_while_they_are_made() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let (picture, _) = queued(&db).await;
    // Recorded as the job is taken up, and the job stands: the sweep leaves them.
    let job = claim(&db, Task::Picture).await.unwrap();
    assert!(db.claim_strays(now() + 1).await.unwrap().is_empty());
    // Deleted meanwhile: the worker's finish fails and the sweep has them, the file with them.
    let ids = vec![picture];
    db.trash(ann.id, ids.clone(), true).await.unwrap();
    let (gone, keys) = db.purge(ann.id, ids.clone()).await.unwrap();
    assert_eq!(gone, ids);
    let made = db.finish_job("w", &job.id, Made::default()).await;
    assert!(!made.unwrap());
    let swept = db.claim_strays(now() + 1).await.unwrap();
    let mut swept: Vec<_> = swept.into_iter().map(|(key, _)| key).collect();
    let mut keys = keys;
    swept.sort();
    keys.sort();
    assert_eq!(swept, keys);
    assert_eq!(keys.len(), 5, "its file and four copies: {keys:?}");
}

#[tokio::test]
async fn a_job_is_claimed_once_until_its_lease_lapses() {
    let db = Db::temp().await;
    let (picture, video) = queued(&db).await;
    let later = now() + 60_000;
    let by = async |worker: &str, video: bool, making: &[String]| {
        let task = if video { Task::Video } else { Task::Picture };
        db.claim(worker, &[task], later, making).await.unwrap()
    };
    let job = by("w1", false, &[]).await.unwrap();
    assert_eq!(job.photo, picture);
    // Pictures and videos are claimed apart, and a held one is not offered.
    assert!(by("w2", false, &[]).await.is_none());
    let other = by("w2", true, &[]).await.unwrap();
    assert_eq!(other.photo, video);
    let id = job.id.as_str();
    assert!(db.renew("w1", id, later).await.unwrap().is_some());
    let renewed = db.renew("w2", id, later).await.unwrap();
    assert_eq!(renewed, None, "only its holder renews it");
    // A lapsed lease is anyone's.
    assert!(db.renew("w1", id, now() - 1).await.unwrap().is_some());
    let again = by("w3", false, &[]).await.unwrap();
    assert_eq!((again.id.as_str(), again.attempts), (id, 2));
    assert!(
        db.renew("w1", id, later).await.unwrap().is_none(),
        "w1 lost it"
    );
    // Put back to wait a while, then taken up again.
    assert!(db.release("w3", id, now() + 60_000).await.unwrap());
    assert!(by("w4", false, &[]).await.is_none());
    assert!(
        !db.release("w3", id, 0).await.unwrap(),
        "w3 no longer held it"
    );
    // A worker takes up a lapsed job of its own it is not making, as when its end was never heard, but not one it is.
    let held = other.id.clone();
    assert!(db.renew("w2", &held, now() - 1).await.unwrap().is_some());
    assert!(by("w2", true, std::slice::from_ref(&held)).await.is_none());
    assert_eq!(by("w2", true, &[]).await.unwrap().id, held);
}

/// A card's worth of photos in one library does not hold up another's one.
#[tokio::test]
async fn jobs_are_handed_to_libraries_in_turn() {
    let db = Db::temp().await;
    let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
    for upload in begin(&db, &ann, None, &["1.jpg", "2.jpg", "3.jpg"]).await {
        added(&db, &ann, &upload).await;
    }
    let bobs = begin(&db, &bob, None, &["1.jpg"]).await;
    added(&db, &bob, &bobs[0]).await;
    let mut served = Vec::new();
    while let Some(job) = claim(&db, Task::Picture).await {
        served.push(job.library);
        // The turn is told by the time, in milliseconds.
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    let bobs = served.iter().position(|l| *l == bob.library).unwrap();
    assert!(bobs <= 1, "after {bobs} of ann's");
    assert_eq!(served.len(), 4);
}

/// The raw and the JPEG of one photo are one job, which waits for the second of them.
#[tokio::test]
async fn a_photo_is_made_once_all_of_its_files_are_in() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let uploads = begin(&db, &ann, None, &["a.raf", "a.jpg"]).await;
    let photo = added(&db, &ann, &uploads[0]).await;
    assert!(claim(&db, Task::Picture).await.is_none());
    assert_eq!(added(&db, &ann, &uploads[1]).await, photo);
    let job = claim(&db, Task::Picture).await.unwrap();
    assert_eq!(job.files.len(), 2);
    let shown = job.files.iter().find(|f| f.id == job.file).unwrap();
    assert_eq!(shown.name, "a.jpg", "a finished picture before a raw's own");
    // A third while it is made has it made again, of all three.
    let third = Declared {
        name: "a.xmp".into(),
        size: 1,
        photo: Some(photo.clone()),
        ..Declared::default()
    };
    let batch = Batch {
        files: vec![third],
        ..Batch::default()
    };
    let begun = db.begin_uploads(ann.id, &ann.library, batch).await;
    added(&db, &ann, &begun.unwrap().unwrap()[0]).await;
    let made = db.finish_job("w", &job.id, Made::default()).await;
    assert!(made.unwrap());
    let again = claim(&db, Task::Picture).await.unwrap();
    assert_eq!((again.photo, again.files.len()), (photo, 3));
}

/// A photo made before its worker kept a wash is waiting for one until it has it, or is known to have none.
#[tokio::test]
async fn a_photo_without_a_wash_waits_for_one() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let (picture, video) = queued(&db).await;
    let (p, v) = (
        claim(&db, Task::Picture).await.unwrap(),
        claim(&db, Task::Video).await.unwrap(),
    );
    assert!(db.unwashed(9).await.unwrap().is_empty(), "nothing is made");
    let field = Field::of_rgba(&[9, 99, 199, 255], 1, 1).unwrap();
    let washed = Made {
        wash: field.as_bytes().to_vec(),
        ..Made::default()
    };
    assert!(db.finish_job("w", &v.id, washed).await.unwrap());
    assert!(db.finish_job("w", &p.id, Made::default()).await.unwrap());
    assert_eq!(
        db.unwashed(9).await.unwrap(),
        std::slice::from_ref(&picture)
    );
    let video = db.photo(ann.id, &video).await.unwrap().unwrap();
    assert_eq!(video.wash.as_ref(), Some(&field));

    assert!(db.record_wash(&picture, None).await.unwrap());
    assert!(db.unwashed(9).await.unwrap().is_empty());
    let settled = db.record_wash(&picture, Some(field)).await;
    assert!(!settled.unwrap(), "settled once");
}

#[tokio::test]
async fn a_made_job_is_ready_and_a_failed_one_says_why() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let (picture, video) = queued(&db).await;
    let (p, v) = (
        claim(&db, Task::Picture).await.unwrap(),
        claim(&db, Task::Video).await.unwrap(),
    );
    let made = Made {
        width: 640,
        height: 360,
        duration_ms: Some(4200),
        audio: true,
        converted_from_recorded: true,
        details: Details {
            taken: Some("2026-05-01T12:34:56".into()),
            model: Some("X-H2".into()),
            ..Details::default()
        },
        ..Made::default()
    };
    let other = db.finish_job("other", &v.id, made.clone()).await;
    assert!(!other.unwrap(), "only its holder finishes it");
    assert!(db.finish_job("w", &v.id, made.clone()).await.unwrap());
    let v = db.photo(ann.id, &video).await.unwrap().unwrap();
    assert_eq!(
        (v.status, v.width, v.duration_ms),
        (Status::Ready, 640, Some(4200))
    );
    assert!(v.audio && v.converted_from_recorded);
    assert_eq!(v.said, made.details);
    assert_eq!(crate::details::date(v.at), "2026-05-01");

    let why = Failure::Unreadable;
    let other = db.fail_job("other", &p.id, why, None).await;
    assert!(!other.unwrap());
    // What its files say is known, though there is nothing to show of them.
    let said = Some(made.details.clone());
    assert!(db.fail_job("w", &p.id, why, said).await.unwrap());
    let p = db.photo(ann.id, &picture).await.unwrap().unwrap();
    assert_eq!((p.status, p.failure), (Status::Failed, Some(why)));
    assert_eq!(p.said, made.details);
    assert!(claim(&db, Task::Picture).await.is_none());
    // Until it is asked for again.
    assert!(db.try_again(ann.id, &picture).await.unwrap());
    let bob = person(&db, "bob").await;
    assert!(!db.try_again(bob.id, &picture).await.unwrap());
    assert_eq!(claim(&db, Task::Picture).await.unwrap().photo, picture);
}

/// A photo that was made is not lost by its pictures failing to be made anew.
#[tokio::test]
async fn a_failure_leaves_what_was_made_before() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let ids = photos(&db, &ann, None, 1).await;
    let again = Declared {
        name: "0.xmp".into(),
        size: 1,
        photo: Some(ids[0].clone()),
        ..Declared::default()
    };
    let batch = Batch {
        files: vec![again],
        ..Batch::default()
    };
    let begun = db.begin_uploads(ann.id, &ann.library, batch).await;
    added(&db, &ann, &begun.unwrap().unwrap()[0]).await;
    let job = claim(&db, Task::Picture).await.unwrap();
    let failed = db.fail_job("w", &job.id, Failure::Other, None).await;
    assert!(failed.unwrap());
    let photo = db.photo(ann.id, &ids[0]).await.unwrap().unwrap();
    assert_eq!((photo.status, photo.width), (Status::Ready, 400));
}

#[tokio::test]
async fn only_a_job_nobody_holds_fails_for_want_of_a_worker() {
    let db = Db::temp().await;
    let (picture, _) = queued(&db).await;
    let waiting = db.waiting(Task::Picture, now()).await.unwrap();
    let [job] = &waiting[..] else {
        panic!("one waits: {waiting:?}");
    };
    let why = Failure::Unattended;
    claim(&db, Task::Picture).await.unwrap();
    assert_eq!(db.fail_waiting(job, why).await.unwrap(), None, "held");
    assert!(db.release("w", job, 0).await.unwrap());
    assert_eq!(db.fail_waiting(job, why).await.unwrap(), Some(picture));
    assert_eq!(db.fail_waiting(job, why).await.unwrap(), None, "ended");
}
