use super::*;
use crate::store::Variant;
use image::ImageEncoder;

pub fn jpeg(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 0]));
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut out)
        .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgb8)
        .unwrap();
    out
}

async fn setup() -> (Arc<Uploads>, Db, Store, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::temp().await;
    let store = Store::memory();
    let uploads = Arc::new(
        Uploads::new(
            db.clone(),
            store.clone(),
            &crate::config::Config::test(dir.path().to_path_buf()),
            Arc::new(
                Hub::new(
                    db.clone(),
                    store.clone(),
                    &crate::config::Config::test(dir.path().to_path_buf()),
                )
                .unwrap(),
            ),
        )
        .unwrap(),
    );
    (uploads, db, store, dir)
}

fn chunks(bytes: &[u8]) -> impl Stream<Item = Result<Bytes, std::convert::Infallible>> + Unpin {
    futures_util::stream::iter(
        bytes
            .chunks(1000)
            .map(|c| Ok(Bytes::copy_from_slice(c)))
            .collect::<Vec<_>>(),
    )
}

async fn begin(db: &Db, size: u64) -> Upload {
    let album = db.create_album("ann", "").await.unwrap();
    db.begin_uploads("ann", &album.id, vec![("a.jpg".into(), size)], false)
        .await
        .unwrap()
        .unwrap()
        .remove(0)
}

#[tokio::test]
async fn chunks_resume_and_a_complete_file_becomes_a_job() {
    let (uploads, db, _, _dir) = setup().await;
    let file = jpeg(300, 200);
    let upload = begin(&db, file.len() as u64).await;
    let half = file.len() / 2;
    assert_eq!(
        uploads
            .append(&upload, 0, half as u64, chunks(&file[..half]))
            .await,
        Ok(half as u64)
    );
    // A retry of the first chunk is told where to resume.
    assert_eq!(
        uploads
            .append(&upload, 0, half as u64, chunks(&file[..half]))
            .await,
        Err(ChunkError::Conflict(half as u64))
    );
    let rest = (file.len() - half) as u64;
    assert_eq!(
        uploads
            .append(&upload, half as u64, rest, chunks(&file[half..]))
            .await,
        Ok(file.len() as u64)
    );
    let upload = db.upload(&upload.id).await.unwrap().unwrap();
    let Outcome::Done(id) = uploads.finish(upload.clone()).await else {
        panic!("expected an image");
    };
    // Queued for a worker, its file with it.
    let (image, _) = db.image(&id).await.unwrap().unwrap();
    assert_eq!(
        (image.status, image.kind),
        (crate::db::Status::Processing, Kind::Jpeg)
    );
    assert_eq!(
        uploads
            .store
            .read(&jobs::upload(&id))
            .await
            .unwrap()
            .as_deref(),
        Some(&file[..])
    );
    // Finishing again reads the outcome rather than queueing it twice.
    let again = db.upload(&upload.id).await.unwrap().unwrap();
    assert_eq!(uploads.finish(again).await, Outcome::Done(id));
    assert!(!uploads.file(&upload.id).exists());
}

#[tokio::test]
async fn a_chunk_longer_than_it_said_is_refused() {
    let (uploads, db, _, _dir) = setup().await;
    let upload = begin(&db, 10).await;
    assert_eq!(
        uploads.append(&upload, 0, 4, chunks(b"0123456789")).await,
        Err(ChunkError::TooLong)
    );
    assert_eq!(
        uploads.append(&upload, 0, 11, chunks(b"01234567890")).await,
        Err(ChunkError::TooLong)
    );
}

#[tokio::test]
async fn a_file_that_is_not_an_image_is_rejected_for_good() {
    let (uploads, db, _, _dir) = setup().await;
    let body = b"<svg onload=alert(1)>";
    let upload = begin(&db, body.len() as u64).await;
    uploads
        .append(&upload, 0, body.len() as u64, chunks(body))
        .await
        .unwrap();
    let upload = db.upload(&upload.id).await.unwrap().unwrap();
    let Outcome::Rejected(why) = uploads.finish(upload.clone()).await else {
        panic!("expected a rejection");
    };
    assert!(why.contains("SVG"));
    let upload = db.upload(&upload.id).await.unwrap().unwrap();
    assert_eq!(uploads.finish(upload).await, Outcome::Rejected(why));
}

#[tokio::test]
async fn concurrent_finishes_store_one_image() {
    let (uploads, db, _, _dir) = setup().await;
    let file = jpeg(64, 64);
    let upload = begin(&db, file.len() as u64).await;
    uploads
        .append(&upload, 0, file.len() as u64, chunks(&file))
        .await
        .unwrap();
    let upload = db.upload(&upload.id).await.unwrap().unwrap();
    let (a, b) = tokio::join!(
        uploads.finish(upload.clone()),
        uploads.finish(upload.clone())
    );
    assert_eq!(a, b);
    assert_eq!(db.images(&upload.album).await.unwrap().len(), 1);
}

async fn stored(store: &Store, id: &str) -> bool {
    store
        .read(&store::key(Variant::Original, id))
        .await
        .unwrap()
        .is_some()
}

#[tokio::test]
async fn the_sweep_removes_recorded_strays_and_nothing_it_does_not_know() {
    let (uploads, db, store, _dir) = setup().await;
    let (_, ids) = crate::db::tests::album_with(&db, "ann", 1).await;
    // Copies a crash left between storing and recording, which the
    // database recorded first; and copies it never heard of, as a
    // database restored from an older copy would not have.
    db.add_stray("strayXXXXX").await.unwrap();
    for id in ["strayXXXXX", "unknownXXX", &ids[0]] {
        store
            .put(&store::key(Variant::Original, id), Bytes::from_static(b"x"))
            .await
            .unwrap();
    }
    // Too new to sweep: an upload may be about to record it.
    uploads.sweep().await;
    assert!(stored(&store, "strayXXXXX").await);
    tokio::time::sleep(Duration::from_millis(5)).await;
    uploads.sweep_older_than(Duration::ZERO).await;
    assert!(!stored(&store, "strayXXXXX").await);
    assert!(stored(&store, "unknownXXX").await);
    assert!(stored(&store, &ids[0]).await);
}

#[tokio::test]
async fn an_image_too_big_for_the_memory_budget_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::temp().await;
    let uploads = Arc::new(
        Uploads::new(
            db.clone(),
            Store::memory(),
            &crate::config::Config {
                process_memory: 8 << 20,
                ..crate::config::Config::test(dir.path().to_path_buf())
            },
            Arc::new(
                Hub::new(
                    db.clone(),
                    Store::memory(),
                    &crate::config::Config::test(dir.path().to_path_buf()),
                )
                .unwrap(),
            ),
        )
        .unwrap(),
    );
    let file = jpeg(1500, 1500);
    let upload = begin(&db, file.len() as u64).await;
    uploads
        .append(&upload, 0, file.len() as u64, chunks(&file))
        .await
        .unwrap();
    let upload = db.upload(&upload.id).await.unwrap().unwrap();
    let Outcome::Rejected(why) = uploads.finish(upload).await else {
        panic!("expected a rejection");
    };
    assert!(why.contains("memory"), "{why}");
}

#[tokio::test]
async fn locks_go_once_nobody_holds_them() {
    let (uploads, db, _, _dir) = setup().await;
    let file = jpeg(64, 64);
    let upload = begin(&db, file.len() as u64).await;
    let half = (file.len() / 2) as u64;
    uploads
        .append(&upload, 0, half, chunks(&file[..half as usize]))
        .await
        .unwrap();
    assert!(uploads.locks.lock().is_empty());
    // Held while another waits: it stays until both are done.
    let held = uploads.lock(&upload.id).await;
    let waiting = uploads.cancel(&upload);
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut waiting)
            .await
            .is_err()
    );
    assert_eq!(uploads.locks.lock().len(), 1);
    drop(held);
    waiting.await.unwrap();
    assert!(uploads.locks.lock().is_empty());
}

#[tokio::test]
async fn a_lost_file_resumes_from_what_it_holds_rather_than_zeros() {
    let (uploads, db, _, _dir) = setup().await;
    let file = jpeg(300, 200);
    let upload = begin(&db, file.len() as u64).await;
    let half = file.len() / 2;
    uploads
        .append(&upload, 0, half as u64, chunks(&file[..half]))
        .await
        .unwrap();
    // The disk lost it, while the database still counts half.
    std::fs::remove_file(uploads.file(&upload.id)).unwrap();
    let rest = (file.len() - half) as u64;
    assert_eq!(
        uploads
            .append(&upload, half as u64, rest, chunks(&file[half..]))
            .await,
        Err(ChunkError::Conflict(0))
    );
    assert_eq!(db.upload(&upload.id).await.unwrap().unwrap().received, 0);
}

#[tokio::test]
async fn a_file_short_of_its_count_is_counted_again_and_sent_again() {
    let (uploads, db, _, _dir) = setup().await;
    let file = jpeg(300, 200);
    let size = file.len() as u64;
    let upload = begin(&db, size).await;
    uploads
        .append(&upload, 0, size, chunks(&file))
        .await
        .unwrap();
    // The tail never reached the disk.
    let half = size / 2;
    std::fs::OpenOptions::new()
        .write(true)
        .open(uploads.file(&upload.id))
        .unwrap()
        .set_len(half)
        .unwrap();
    let stale = db.upload(&upload.id).await.unwrap().unwrap();
    assert!(matches!(uploads.finish(stale).await, Outcome::Failed(_)));
    let upload = db.upload(&upload.id).await.unwrap().unwrap();
    assert_eq!(upload.received, half);
    uploads
        .append(&upload, half, size - half, chunks(&file[half as usize..]))
        .await
        .unwrap();
    let upload = db.upload(&upload.id).await.unwrap().unwrap();
    assert!(matches!(uploads.finish(upload).await, Outcome::Done(_)));
}

#[tokio::test]
async fn a_large_file_short_of_its_count_is_sent_again_not_queued() {
    let (uploads, db, _, _dir) = setup().await;
    // Past the first bytes finishing reads, so only its length shows the
    // tail is missing.
    let mut file = jpeg(64, 64);
    file.resize(6 << 20, 0);
    let size = file.len() as u64;
    let upload = begin(&db, size).await;
    for start in (0..file.len()).step_by(CHUNK as usize) {
        let end = (start + CHUNK as usize).min(file.len());
        uploads
            .append(
                &upload,
                start as u64,
                (end - start) as u64,
                chunks(&file[start..end]),
            )
            .await
            .unwrap();
    }
    let short = size - 1000;
    std::fs::OpenOptions::new()
        .write(true)
        .open(uploads.file(&upload.id))
        .unwrap()
        .set_len(short)
        .unwrap();
    let stale = db.upload(&upload.id).await.unwrap().unwrap();
    assert!(matches!(uploads.finish(stale).await, Outcome::Failed(_)));
    assert_eq!(
        db.upload(&upload.id).await.unwrap().unwrap().received,
        short
    );
}

#[tokio::test]
async fn a_finish_read_before_another_run_ended_reads_how_it_ended() {
    let (uploads, db, _, _dir) = setup().await;
    let file = jpeg(64, 64);
    let upload = begin(&db, file.len() as u64).await;
    uploads
        .append(&upload, 0, file.len() as u64, chunks(&file))
        .await
        .unwrap();
    let stale = db.upload(&upload.id).await.unwrap().unwrap();
    let Outcome::Done(id) = uploads.finish(stale.clone()).await else {
        panic!("expected an image");
    };
    // Read while the first run was going, asked after it ended.
    assert_eq!(uploads.finish(stale).await, Outcome::Done(id));
}
