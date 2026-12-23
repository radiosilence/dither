use super::*;

#[tokio::test]
async fn a_copy_put_straight_into_the_store_is_checked_and_placed() {
    use sha2::Digest as _;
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
        pictures: true,
        videos: false,
        makes_pictures: true,
        makes_videos: false,
        making: vec![],
    };
    let job = hub
        .claim("w1", want, Duration::ZERO)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(job.id, picture);
    assert_eq!(job.source, None, "memory signs nothing");
    // Memory signs nothing, so a worker is told to send it through the API.
    assert_eq!(
        hub.put_url("w1", &picture, store::Variant::Original)
            .await
            .unwrap(),
        Ok(None)
    );
    let bytes = bytes::Bytes::from_static(b"cleaned picture");
    let sha256: [u8; 32] = sha2::Sha256::digest(&bytes).into();
    store
        .put(
            &aside(&picture, "w1", store::Variant::Original),
            bytes.clone(),
        )
        .await
        .unwrap();
    // A length the store does not hold is refused.
    assert_eq!(
        hub.put_done("w1", &picture, store::Variant::Original, 3, sha256)
            .await
            .unwrap(),
        Placed::Short(Some(bytes.len() as u64))
    );
    assert_eq!(
        hub.put_done(
            "w1",
            &picture,
            store::Variant::Original,
            bytes.len() as u64,
            sha256
        )
        .await
        .unwrap(),
        Placed::Yes
    );
    assert_eq!(
        store
            .read(&store::key(store::Variant::Original, &picture))
            .await
            .unwrap()
            .as_deref(),
        Some(&bytes[..])
    );
    let (image, _) = db.image(&picture).await.unwrap().unwrap();
    assert_eq!(
        (image.bytes, image.sha256),
        (bytes.len() as u64, sha256.to_vec())
    );
    // Another worker's copy, whole, is not placed: the job is not its.
    store
        .put(&aside(&picture, "w2", store::Variant::Thumb), bytes.clone())
        .await
        .unwrap();
    assert_eq!(
        hub.put_done(
            "w2",
            &picture,
            store::Variant::Thumb,
            bytes.len() as u64,
            sha256
        )
        .await
        .unwrap(),
        Placed::NotYours
    );
    assert!(
        store
            .read(&store::key(store::Variant::Thumb, &picture))
            .await
            .unwrap()
            .is_none()
    );
}

#[test]
fn outcomes_are_tagged_json() {
    let refused = Outcome::Refused {
        key: FAILED_TOO_LONG.into(),
        detail: "31:00 long".into(),
    };
    let json = serde_json::to_string(&refused).unwrap();
    assert_eq!(
        json,
        r#"{"outcome":"refused","key":"too-long","detail":"31:00 long"}"#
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
