use super::*;

#[tokio::test]
async fn a_copy_put_straight_into_the_store_is_checked_and_placed() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::temp().await;
    let store = Store::memory();
    let hub = Hub::new(
        db.clone(),
        store.clone(),
        &crate::config::Config::test(dir.path().to_path_buf()),
    )
    .unwrap();
    let (picture, _) = crate::db::tests::queued(&db).await;
    let want = Want {
        now: vec![Task::Picture],
        makes: vec![Task::Picture],
        making: vec![],
    };
    let job = hub.claim("w1", want, Duration::ZERO).await;
    let job = job.unwrap().unwrap();
    let file = job.shown.clone();
    assert_eq!(job.files.len(), 1);
    assert_eq!((&job.files[0].id, &job.files[0].url), (&file, &None));
    // Memory signs nothing, so a worker is told to send it through the API.
    let thumb = store::Variant::Thumb;
    assert_eq!(hub.put_url("w1", &job.id, thumb).await.unwrap(), Ok(None));
    let bytes = bytes::Bytes::from_static(b"a small picture");
    let size = bytes.len() as u64;
    let sent = aside(&job.id, "w1", thumb);
    store.put(&sent, bytes.clone()).await.unwrap();
    // A length the store does not hold is refused.
    let placed = hub.put_done("w1", &job.id, thumb, 3).await.unwrap();
    assert_eq!(placed, Placed::Short(Some(size)));
    let placed = hub.put_done("w1", &job.id, thumb, size).await.unwrap();
    assert_eq!(placed, Placed::Yes);
    let read = async |variant| {
        let key = store::key(variant, &file, RECIPE);
        store.read(&key).await.unwrap()
    };
    assert_eq!(read(thumb).await, Some(bytes.clone()));
    // Another worker's copy, whole, is not placed: the job is not its.
    let preview = store::Variant::Preview;
    let sent = aside(&job.id, "w2", preview);
    store.put(&sent, bytes.clone()).await.unwrap();
    let placed = hub.put_done("w2", &job.id, preview, size).await.unwrap();
    assert_eq!(placed, Placed::NotYours);
    assert_eq!(read(preview).await, None);
    // Said to be made with a copy missing, it is tried again rather than shown.
    let made = Outcome::Made {
        made: Box::default(),
    };
    hub.end("w1", &job.id, made, 1).await.unwrap();
    let ann = crate::db::tests::person(&db, "ann").await;
    let photo = db.photo(ann.id, &picture).await.unwrap().unwrap();
    assert_eq!(photo.status, crate::db::Status::Processing);
}

/// A worker names what it made by its job and what it is, so it cannot put anything where the files as they came are.
#[test]
fn nothing_a_worker_sends_is_kept_as_a_file_that_came() {
    for name in [
        "clean", "thumb", "display", "preview", "file", "original", "f",
    ] {
        let Some(variant) = store::Variant::named(name) else {
            continue;
        };
        let key = store::key(variant, "abcdefghij", RECIPE);
        assert!(!key.as_ref().starts_with("f/"), "{key}");
    }
    assert!(store::Variant::named("original").is_none());
}

#[tokio::test]
async fn jobs_fail_only_once_no_worker_makes_their_kind() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::temp().await;
    let hub = Hub::new(
        db.clone(),
        Store::memory(),
        &crate::config::Config::test(dir.path().to_path_buf()),
    )
    .unwrap();
    let (picture, video) = crate::db::tests::queued(&db).await;
    let ann = crate::db::tests::person(&db, "ann").await;
    let failure = async |id: &str| {
        let photo = db.photo(ann.id, id).await.unwrap();
        photo.unwrap().failure
    };

    // Just started: a worker may yet ask.
    hub.fail_unattended(UNATTENDED).await.unwrap();
    assert_eq!(failure(&picture).await, None);
    assert_eq!(failure(&video).await, None);

    // A worker that makes pictures alone is there, so only the video has
    // nothing coming for it.
    let limit = Duration::from_millis(200);
    tokio::time::sleep(limit * 2).await;
    hub.heard("w", Some(vec![Task::Picture]));
    let mut ends = hub.ends();
    hub.fail_unattended(limit).await.unwrap();
    assert_eq!(failure(&picture).await, None);
    assert_eq!(failure(&video).await, Some(Failure::Unattended));
    assert_eq!(ends.try_recv().unwrap(), (video, false));

    // One a worker holds is its own to end, however long it was silent.
    let held = db
        .claim("w", &[Task::Picture], until(), &[])
        .await
        .unwrap()
        .unwrap();
    tokio::time::sleep(limit * 2).await;
    hub.fail_unattended(limit).await.unwrap();
    assert_eq!(failure(&picture).await, None);
    db.release("w", &held.id, 0).await.unwrap();
    hub.fail_unattended(limit).await.unwrap();
    assert_eq!(failure(&picture).await, Some(Failure::Unattended));
}

/// A HEIC goes to a worker with ffmpeg and to no other, and with none there it fails, saying so, rather than wait.
#[tokio::test]
async fn a_heic_waits_for_a_worker_that_can_read_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::temp().await;
    let config = crate::config::Config::test(dir.path().to_path_buf());
    let hub = Hub::new(db.clone(), Store::memory(), &config).unwrap();
    let ann = crate::db::tests::person(&db, "ann").await;
    let uploads = crate::db::tests::begin(&db, &ann, None, &["a.heic", "b.heic"]).await;
    let first = crate::db::tests::added(&db, &ann, &uploads[0]).await;
    let of = |makes: &[Task]| Want {
        now: makes.to_vec(),
        makes: makes.to_vec(),
        making: vec![],
    };
    let without = hub.claim("w1", of(&[Task::Picture]), Duration::ZERO).await;
    assert_eq!(without.unwrap(), None);
    assert!(hub.takes(Task::Picture) && !hub.takes(Task::Heif));
    let with = of(&[Task::Picture, Task::Heif]);
    let job = hub.claim("w2", with, Duration::ZERO).await.unwrap();
    assert!(job.is_some() && hub.takes(Task::Heif));

    let second = crate::db::tests::added(&db, &ann, &uploads[1]).await;
    let limit = Duration::from_millis(200);
    tokio::time::sleep(limit * 2).await;
    hub.heard("w1", None);
    hub.fail_unattended(limit).await.unwrap();
    let failure = async |id: &str| db.photo(ann.id, id).await.unwrap().unwrap().failure;
    assert_eq!(failure(&second).await, Some(Failure::Unattended));
    assert_eq!(failure(&first).await, None, "a worker has it");
}

#[test]
fn outcomes_are_tagged_json() {
    let refused = Outcome::Refused {
        key: FAILED_TOO_LONG.into(),
        detail: "31:00 long".into(),
        details: Box::default(),
    };
    let json = serde_json::to_string(&refused).unwrap();
    assert_eq!(
        json,
        r#"{"outcome":"refused","key":"too-long","detail":"31:00 long","details":{}}"#
    );
    assert_eq!(serde_json::from_str::<Outcome>(&json).unwrap(), refused);
    assert_eq!(
        serde_json::from_str::<Outcome>(r#"{"outcome":"stopped"}"#).unwrap(),
        Outcome::Stopped
    );
}

#[test]
fn a_workers_key_is_held_to_the_known_ones() {
    assert_eq!(Failure::of(FAILED_TOO_LARGE), Failure::TooLarge);
    assert_eq!(Failure::of(FAILED_TOO_LARGE).key(), FAILED_TOO_LARGE);
    assert_eq!(Failure::of("<script>"), Failure::Other);
    assert_eq!(Failure::of("<script>").key(), FAILED);
}
