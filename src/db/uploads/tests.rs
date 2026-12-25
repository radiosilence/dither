use super::*;
use crate::db::tests::*;

fn known(photo: &str) -> Recorded {
    Recorded::Known {
        photo: photo.into(),
    }
}

#[tokio::test]
async fn uploads_keep_the_order_they_were_picked_in_whatever_order_they_finish() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let trip = album(&db, &ann, "").await;
    let uploads = begin(&db, &ann, Some(&trip.id), &["a.jpg", "b.jpg", "c.jpg"]).await;
    for upload in uploads.iter().rev() {
        added(&db, &ann, upload).await;
    }
    let photos = db.album_photos(ann.id, &trip.id).await.unwrap();
    let names: Vec<_> = photos.into_iter().map(|p| p.name).collect();
    assert_eq!(names, ["a.jpg", "b.jpg", "c.jpg"]);
}

/// A raw, its JPEG and its sidecar are one photo of three files, whichever is in first.
#[tokio::test]
async fn files_of_one_name_are_one_photo() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let names = ["DSCF1.RAF", "DSCF1.JPG", "dscf1.xmp", "DSCF2.JPG"];
    let uploads = begin(&db, &ann, None, &names).await;
    let mut ids = Vec::new();
    for at in [2, 1, 0, 3] {
        ids.push(added(&db, &ann, &uploads[at]).await);
    }
    assert!(ids[0] == ids[1] && ids[1] == ids[2] && ids[2] != ids[3]);
    let photo = db.photo(ann.id, &ids[0]).await.unwrap().unwrap();
    assert_eq!(photo.bytes, 3 * 1234);
    let files = db.files(ann.id, &ids[0]).await.unwrap();
    let mut names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
    names.sort();
    assert_eq!(names, ["DSCF1.JPG", "DSCF1.RAF", "dscf1.xmp"]);
    // The camera numbers from one again: the same name another day, or in another folder, is another photo.
    let later = begin(&db, &ann, None, &["DSCF1.JPG"]).await;
    assert_ne!(added(&db, &ann, &later[0]).await, ids[0]);
    let file = |folder: &str, name: &str| Declared {
        name: name.into(),
        folder: folder.into(),
        size: 1,
        ..Declared::default()
    };
    let batch = Batch {
        files: vec![
            file("100", "a.jpg"),
            file("101", "a.jpg"),
            file("101", "a.jpg"),
        ],
        ..Batch::default()
    };
    let begun = db.begin_uploads(ann.id, &ann.library, batch).await;
    let photos: HashSet<_> = begun
        .unwrap()
        .unwrap()
        .into_iter()
        .map(|u| u.photo)
        .collect();
    assert_eq!(photos.len(), 3);
}

#[tokio::test]
async fn bytes_the_library_has_are_the_photo_it_has() {
    let db = Db::temp().await;
    let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
    let first = begin(&db, &ann, None, &["a.jpg"]).await;
    let recorded = arrive(&db, &ann, &first[0], b"one").await;
    let Recorded::Added { photo } = recorded else {
        panic!("{recorded:?}");
    };
    // Again under another name and to an album, which lists the photo there is.
    let trip = album(&db, &ann, "").await;
    let again = begin(&db, &ann, Some(&trip.id), &["b.jpg", "b.xmp"]).await;
    assert_eq!(arrive(&db, &ann, &again[0], b"one").await, known(&photo));
    assert_eq!(
        order(&db, &ann, &trip.id).await,
        std::slice::from_ref(&photo)
    );
    // What was to join it joins the photo there is.
    let sidecar = arrive(&db, &ann, &again[1], b"xmp").await;
    assert_eq!(
        sidecar,
        Recorded::Added {
            photo: photo.clone()
        }
    );
    // Another library is told nothing of it.
    let hash: [u8; 32] = <sha2::Sha256 as sha2::Digest>::digest(b"one").into();
    let asked = async |who: &Person| db.known(who.id, &who.library, vec![hash]).await.unwrap();
    assert_eq!(asked(&ann).await, [(hash, photo.clone())]);
    assert!(asked(&bob).await.is_empty());
    let peeked = db.known(bob.id, &ann.library, vec![hash]).await;
    assert!(peeked.unwrap().is_empty());
    let bobs = begin(&db, &bob, None, &["a.jpg"]).await;
    let bobs = arrive(&db, &bob, &bobs[0], b"one").await;
    assert!(matches!(bobs, Recorded::Added { photo: p } if p != photo));
}

/// The sidecar can be in before the raw turns out to be one the library has, and goes to the photo that is.
#[tokio::test]
async fn a_sidecar_ahead_of_a_raw_the_library_has_joins_its_photo() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let first = begin(&db, &ann, None, &["a.raf", "a.xmp"]).await;
    let recorded = arrive(&db, &ann, &first[0], b"raw").await;
    let Recorded::Added { photo } = recorded else {
        panic!("{recorded:?}");
    };
    arrive(&db, &ann, &first[1], b"one").await;
    make_all(&db).await;

    let trip = album(&db, &ann, "").await;
    for (sidecar, versions) in [(&b"one"[..], 1), (b"two", 2)] {
        let dropped = begin(&db, &ann, Some(&trip.id), &["b.raf", "b.xmp"]).await;
        let ahead = arrive(&db, &ann, &dropped[1], sidecar).await;
        let Recorded::Added { photo: ahead } = ahead else {
            panic!("{ahead:?}");
        };
        assert_ne!(ahead, photo);
        let raw = arrive(&db, &ann, &dropped[0], b"raw").await;
        assert_eq!(raw, known(&photo));
        assert!(db.photo(ann.id, &ahead).await.unwrap().is_none());
        assert_eq!(
            order(&db, &ann, &trip.id).await,
            std::slice::from_ref(&photo)
        );
        let files = db.files(ann.id, &photo).await.unwrap();
        assert_eq!(files.len(), 1 + versions);
        let replaced = files.iter().filter(|f| f.replaces.is_some()).count();
        assert_eq!(replaced, versions - 1);
        let there = db.photo(ann.id, &photo).await.unwrap().unwrap();
        assert_eq!(there.bytes, 1234 * files.len() as u64);
        // Read again only for a sidecar it had not got.
        assert_eq!(claim(&db, Task::Picture).await.is_some(), versions == 2);
    }
}

/// What a photo is shown by, and so what it takes to make, is told by its files and not by the order they came in.
#[tokio::test]
async fn a_photo_is_shown_by_the_same_file_whichever_came_first() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let names = ["a.mp4", "a.nef", "a.jpg", "a.xmp"];
    for (of, task, shown) in [
        (&names[..], Task::Picture, "a.jpg"),
        (&names[..2], Task::Picture, "a.nef"),
        (&["a.mp4", "a.heic"], Task::Heif, "a.heic"),
        (&["a.mp4", "a.xmp"], Task::Video, "a.mp4"),
    ] {
        for backwards in [false, true] {
            let mut uploads = begin(&db, &ann, None, of).await;
            if backwards {
                uploads.reverse();
            }
            for upload in &uploads {
                added(&db, &ann, upload).await;
            }
            let job = claim(&db, task).await.unwrap();
            let file = job.files.iter().find(|f| f.id == job.file).unwrap();
            assert_eq!(file.name, shown, "{of:?} {backwards}");
            let photo = db.photo(ann.id, &job.photo).await.unwrap().unwrap();
            assert_eq!(photo.name, shown);
            assert_eq!(photo.is_video(), task == Task::Video);
        }
    }
}

/// The moving part of a phone's photo sent again, converted since, is a version of that part, not what the photo shows.
#[tokio::test]
async fn a_new_version_of_a_video_is_shown_only_where_there_is_no_picture() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    for (names, shown) in [(&["a.mp4", "a.jpg"][..], "a.jpg"), (&["a.mp4"], "a.mp4")] {
        let uploads = begin(&db, &ann, None, names).await;
        let photo = added(&db, &ann, &uploads[0]).await;
        for upload in &uploads[1..] {
            added(&db, &ann, upload).await;
        }
        let again = begin_for(&db, &ann, &photo, &["a.mp4"], false).await;
        added(&db, &ann, &again[0]).await;
        let files = db.files(ann.id, &photo).await.unwrap();
        let edit = files.iter().find(|f| f.role == FileRole::Edit).unwrap();
        let is = files::shown(&files).unwrap();
        assert_eq!(is.name, shown);
        assert_eq!(is.id == edit.id, names.len() == 1);
    }
}

/// A sidecar for a video that was made has it read again by a worker that makes videos.
#[tokio::test]
async fn a_sidecar_for_a_made_video_is_a_video_job() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let uploads = begin(&db, &ann, None, &["a.mp4", "a.xmp"]).await;
    added(&db, &ann, &uploads[0]).await;
    db.fail_upload(ann.id, &uploads[1].id, "cancelled")
        .await
        .unwrap();
    let job = claim(&db, Task::Video).await.unwrap();
    assert!(db.finish_job("w", &job.id, Made::default()).await.unwrap());
    let beside = Batch {
        files: vec![Declared {
            name: "a.xmp".into(),
            size: 1,
            photo: Some(job.photo.clone()),
            ..Declared::default()
        }],
        ..Batch::default()
    };
    let begun = db.begin_uploads(ann.id, &ann.library, beside).await;
    added(&db, &ann, &begun.unwrap().unwrap()[0]).await;
    assert!(claim(&db, Task::Picture).await.is_none());
    assert_eq!(claim(&db, Task::Video).await.unwrap().photo, job.photo);
}

/// A file is only ever added: a sidecar written again names the one before it.
#[tokio::test]
async fn a_sidecar_sent_again_is_a_new_version_of_it() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let uploads = begin(&db, &ann, None, &["a.raf", "a.xmp"]).await;
    let photo = added(&db, &ann, &uploads[0]).await;
    added(&db, &ann, &uploads[1]).await;
    let beside = |name: &str| Batch {
        files: vec![Declared {
            name: name.into(),
            size: 1,
            photo: Some(photo.clone()),
            ..Declared::default()
        }],
        ..Batch::default()
    };
    for name in ["a.xmp", "a.jpg"] {
        let begun = db.begin_uploads(ann.id, &ann.library, beside(name)).await;
        added(&db, &ann, &begun.unwrap().unwrap()[0]).await;
    }
    let files = db.files(ann.id, &photo).await.unwrap();
    let of = |role| files.iter().filter(move |f| f.role == role);
    let sidecars: Vec<_> = of(FileRole::Sidecar).collect();
    assert_eq!(sidecars.len(), 2);
    let replaced: Vec<_> = sidecars.iter().filter_map(|f| f.replaces.clone()).collect();
    assert_eq!(replaced.len(), 1);
    assert!(sidecars.iter().any(|f| f.id == replaced[0]));
    assert!(
        of(FileRole::Original).count() == 2 && of(FileRole::Original).all(|f| f.replaces.is_none())
    );
    let job = claim(&db, Task::Picture).await.unwrap();
    assert_eq!(job.files.len(), 3, "without the version before");
}

#[tokio::test]
async fn a_sidecar_alone_is_refused_and_one_ahead_of_its_photo_is_not() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let alone = begin(&db, &ann, None, &["a.xmp"]).await;
    let alone = arrive(&db, &ann, &alone[0], b"xmp").await;
    assert_eq!(alone, Recorded::Alone { photos: 0 });
    let both = begin(&db, &ann, None, &["a.xmp", "a.nef"]).await;
    added(&db, &ann, &both[0]).await;
}

#[tokio::test]
async fn nobody_uploads_to_a_library_they_are_not_in() {
    let db = Db::temp().await;
    let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
    let (trip, ids) = album_with(&db, &ann, 1).await;
    let file = |photo: Option<&str>| Declared {
        name: "a.jpg".into(),
        size: 1,
        photo: photo.map(Into::into),
        ..Declared::default()
    };
    let to = |album: Option<&str>, photo: Option<&str>| Batch {
        album: album.map(Into::into),
        files: vec![file(photo)],
        ..Batch::default()
    };
    let begun = async |library: &str, batch: Batch| {
        db.begin_uploads(bob.id, library, batch)
            .await
            .unwrap()
            .err()
    };
    let refused = begun(&ann.library, to(None, None)).await;
    assert_eq!(refused, Some(Refused::NotFound));
    let refused = begun(&bob.library, to(Some(&trip.id), None)).await;
    assert_eq!(refused, Some(Refused::NotFound));
    let refused = begun(&bob.library, to(None, Some(&ids[0]))).await;
    assert_eq!(refused, Some(Refused::BadPhoto));
    let refused = begun(&bob.library, to(None, Some("../../etc"))).await;
    assert_eq!(refused, Some(Refused::BadPhoto));
    // An upload is its sender's alone, before it ends and as it does.
    let anns = begin(&db, &ann, None, &["b.jpg"]).await;
    assert!(db.upload(bob.id, &anns[0].id).await.unwrap().is_none());
    let taken = arrive(&db, &bob, &anns[0], b"mine").await;
    assert_eq!(taken, Recorded::Ended);
}

/// A photo's id is its maker's to choose, and one taken by another library meanwhile is refused as the file arrives.
#[tokio::test]
async fn an_id_taken_meanwhile_is_refused() {
    let db = Db::temp().await;
    let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
    let id = crate::id::new();
    let named = || Batch {
        files: vec![Declared {
            name: "a.jpg".into(),
            size: 1,
            photo: Some(id.clone()),
            ..Declared::default()
        }],
        ..Batch::default()
    };
    let anns = db.begin_uploads(ann.id, &ann.library, named()).await;
    let bobs = db.begin_uploads(bob.id, &bob.library, named()).await;
    assert_eq!(added(&db, &ann, &anns.unwrap().unwrap()[0]).await, id);
    let late = arrive(&db, &bob, &bobs.unwrap().unwrap()[0], b"late").await;
    assert_eq!(late, Recorded::Ended);
    assert!(db.photo(bob.id, &id).await.unwrap().is_none());
}

/// Files of one name each, sent for photo `photo`, begun by whoever `of` is.
async fn begin_for(db: &Db, of: &Person, photo: &str, names: &[&str], edited: bool) -> Vec<Upload> {
    let batch = Batch {
        files: names
            .iter()
            .map(|name| Declared {
                name: name.to_string(),
                size: 1,
                photo: Some(photo.into()),
                edited,
                ..Declared::default()
            })
            .collect(),
        ..Batch::default()
    };
    let begun = db.begin_uploads(of.id, &of.library, batch).await;
    begun.unwrap().unwrap()
}

/// An editor's folder has sidecars whose raws were sent long before.
#[tokio::test]
async fn a_sidecar_alone_goes_to_the_one_photo_of_its_name() {
    let db = Db::temp().await;
    let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
    let raws = begin(&db, &ann, None, &["DSCF1.RAF", "DSCF1_2.RAF"]).await;
    let photo = added(&db, &ann, &raws[0]).await;
    added(&db, &ann, &raws[1]).await;
    for name in ["dscf1.xmp", "DSCF1.RAF.xmp"] {
        let alone = begin(&db, &ann, None, &[name]).await;
        assert_eq!(added(&db, &ann, &alone[0]).await, photo, "{name}");
    }
    let files = db.files(ann.id, &photo).await.unwrap();
    assert_eq!(files.len(), 3);
    // Nobody else's photo is found by its name.
    let theirs = begin(&db, &bob, None, &["DSCF1.xmp"]).await;
    let theirs = arrive(&db, &bob, &theirs[0], b"xmp").await;
    assert_eq!(theirs, Recorded::Alone { photos: 0 });

    // Of two by the name, that in the album it is sent to, and neither where there is nothing to tell them by.
    let trip = album(&db, &ann, "trip").await;
    let again = begin(&db, &ann, Some(&trip.id), &["DSCF1.RAF"]).await;
    let again = added(&db, &ann, &again[0]).await;
    assert_ne!(again, photo);
    let there = begin(&db, &ann, Some(&trip.id), &["DSCF1.xmp"]).await;
    assert_eq!(added(&db, &ann, &there[0]).await, again);
    let either = begin(&db, &ann, None, &["DSCF1.xmp"]).await;
    let either = arrive(&db, &ann, &either[0], b"which").await;
    assert_eq!(either, Recorded::Alone { photos: 2 });
    // One in the trash is no longer in the way.
    db.trash(ann.id, vec![again], true).await.unwrap();
    let left = begin(&db, &ann, None, &["DSCF1.xmp"]).await;
    assert_eq!(added(&db, &ann, &left[0]).await, photo);
}

#[tokio::test]
async fn a_new_version_is_what_is_shown_and_an_earlier_one_can_come_back() {
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let camera = begin(&db, &ann, None, &["a.raf", "a.jpg"]).await;
    let photo = added(&db, &ann, &camera[0]).await;
    added(&db, &ann, &camera[1]).await;
    let send = async |name: &str, edited: bool, bytes: &[u8]| {
        let begun = begin_for(&db, &ann, &photo, &[name], edited).await;
        arrive(&db, &ann, &begun[0], bytes).await
    };
    let new = Recorded::Added {
        photo: photo.clone(),
    };
    assert_eq!(send("finished.jpg", true, b"one").await, new);
    let shown = db.photo(ann.id, &photo).await.unwrap().unwrap();
    assert_eq!(shown.name, "finished.jpg");
    assert_eq!(send("finished.jpg", true, b"two").await, new);
    assert_eq!(send("finished.jpg", true, b"two").await, known(&photo));
    assert_eq!(send("finished.jpg", true, b"one").await, new);
    // By the name of one the camera made, whoever does not say so.
    assert_eq!(send("A.JPG", false, b"three").await, new);

    let files = db.files(ann.id, &photo).await.unwrap();
    let of = |role| files.iter().filter(move |f| f.role == role);
    assert_eq!(of(FileRole::Original).count(), 2);
    let edits: Vec<_> = of(FileRole::Edit).collect();
    assert_eq!(edits.len(), 4);
    let replaced = edits.iter().filter(|f| f.replaces.is_some()).count();
    assert_eq!(
        replaced, 2,
        "each by the name of the last, and none of the camera's"
    );
}

/// What a sender has the hash of is not sent again, and what comes with it is of the same photo, whichever is declared
/// first.
#[tokio::test]
async fn a_file_declared_by_its_hash_is_there_already() {
    use sha2::Digest as _;
    let db = Db::temp().await;
    let ann = person(&db, "ann").await;
    let raw = begin(&db, &ann, None, &["a.raf"]).await;
    let Recorded::Added { photo } = arrive(&db, &ann, &raw[0], b"raw").await else {
        panic!("not taken");
    };
    for names in [["a.raf", "a.xmp"], ["a.xmp", "a.raf"]] {
        let trip = album(&db, &ann, "trip").await;
        let batch = Batch {
            album: Some(trip.id.clone()),
            files: names
                .iter()
                .map(|name| Declared {
                    name: name.to_string(),
                    size: 1,
                    sha256: name
                        .ends_with("raf")
                        .then(|| sha2::Sha256::digest(b"raw").into()),
                    ..Declared::default()
                })
                .collect(),
            ..Batch::default()
        };
        let begun = db.begin_uploads(ann.id, &ann.library, batch).await;
        let begun = begun.unwrap().unwrap();
        assert!(begun.iter().all(|u| u.photo == photo), "{names:?}");
        for upload in &begun {
            assert_eq!(upload.file.is_some(), upload.name == "a.raf");
            let sent = arrive(&db, &ann, upload, trip.id.as_bytes()).await;
            match upload.file {
                Some(_) => assert_eq!(sent, Recorded::Ended),
                None => assert!(matches!(sent, Recorded::Added { .. })),
            }
        }
        assert_eq!(
            order(&db, &ann, &trip.id).await,
            std::slice::from_ref(&photo)
        );
    }
    let files = db.files(ann.id, &photo).await.unwrap();
    assert_eq!(files.len(), 3, "the raw once, and two sidecars");
}
