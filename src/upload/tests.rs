use super::*;
use crate::db::tests::{self as shared, Person};
use image::ImageEncoder;

pub fn jpeg(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 0]));
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut out)
        .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgb8)
        .unwrap();
    out
}

/// The service against a store in memory, and ann, who sends it files.
struct Sending {
    uploads: Arc<Uploads>,
    db: Db,
    store: Store,
    ann: Person,
    _dir: tempfile::TempDir,
}

impl Sending {
    async fn begin(&self, size: usize) -> Upload {
        self.begin_named(&[("a.jpg", size)]).await.remove(0)
    }

    async fn begin_named(&self, files: &[(&str, usize)]) -> Vec<Upload> {
        let declared = |(name, size): &(&str, usize)| crate::db::Declared {
            name: name.to_string(),
            size: *size as u64,
            ..Default::default()
        };
        let batch = crate::db::Batch {
            files: files.iter().map(declared).collect(),
            ..Default::default()
        };
        let begun = self
            .db
            .begin_uploads(self.ann.id, &self.ann.library, batch)
            .await;
        begun.unwrap().unwrap()
    }

    async fn read(&self, upload: &Upload) -> Upload {
        let upload = self.db.upload(self.ann.id, &upload.id).await;
        upload.unwrap().unwrap()
    }

    async fn send(&self, upload: &Upload, file: &[u8]) -> Outcome {
        for (n, chunk) in file.chunks(CHUNK as usize).enumerate() {
            let start = n as u64 * CHUNK;
            let sent = self
                .uploads
                .append(upload, start, chunk.len() as u64, chunks(chunk));
            sent.await.unwrap();
        }
        self.uploads.finish(self.read(upload).await).await
    }
}

async fn setup() -> Sending {
    setup_with(|_| {}).await
}

async fn setup_with(edit: impl FnOnce(&mut crate::config::Config)) -> Sending {
    let dir = tempfile::tempdir().unwrap();
    let mut config = crate::config::Config::test(dir.path().to_path_buf());
    edit(&mut config);
    let db = Db::temp().await;
    let store = Store::memory();
    let hub = Arc::new(Hub::new(db.clone(), store.clone(), &config).unwrap());
    let uploads = Uploads::new(db.clone(), store.clone(), &config, hub);
    Sending {
        uploads: Arc::new(uploads.unwrap()),
        ann: shared::person(&db, "ann").await,
        db,
        store,
        _dir: dir,
    }
}

fn chunks(bytes: &[u8]) -> impl Stream<Item = Result<Bytes, std::convert::Infallible>> + Unpin {
    futures_util::stream::iter(
        bytes
            .chunks(1000)
            .map(|c| Ok(Bytes::copy_from_slice(c)))
            .collect::<Vec<_>>(),
    )
}

/// Whether the store holds the file `id`, as it came.
async fn stored(store: &Store, id: &str) -> bool {
    store.read(&store::file(id)).await.unwrap().is_some()
}

#[tokio::test]
async fn chunks_resume_and_a_complete_file_is_kept_and_queued() {
    let s = setup().await;
    let file = jpeg(300, 200);
    let upload = s.begin(file.len()).await;
    let half = file.len() / 2;
    let first = || {
        s.uploads
            .append(&upload, 0, half as u64, chunks(&file[..half]))
    };
    assert_eq!(first().await, Ok(half as u64));
    // A retry of the first chunk is told where to resume.
    assert_eq!(first().await, Err(ChunkError::Conflict(half as u64)));
    let rest = (file.len() - half) as u64;
    let sent = s
        .uploads
        .append(&upload, half as u64, rest, chunks(&file[half..]));
    assert_eq!(sent.await, Ok(file.len() as u64));
    let Outcome::Done(id) = s.uploads.finish(s.read(&upload).await).await else {
        panic!("expected a photo");
    };
    // In the library as it came, and queued for a worker.
    let photo = s.db.photo(s.ann.id, &id).await.unwrap().unwrap();
    assert_eq!(photo.status, crate::db::Status::Processing);
    let kept = s.db.files(s.ann.id, &id).await.unwrap();
    assert_eq!((kept.len(), kept[0].name.as_str()), (1, "a.jpg"));
    let held = s.store.read(&store::file(&kept[0].id)).await.unwrap();
    assert_eq!(held.as_deref(), Some(&file[..]));
    // Finishing again reads the outcome rather than keeping it twice.
    let again = s.read(&upload).await;
    assert_eq!(s.uploads.finish(again).await, Outcome::Done(id));
    assert!(!s.uploads.file(&upload.id).exists());
}

/// What a library holds already is the photo it has, and the second copy leaves nothing in the store.
#[tokio::test]
async fn a_file_sent_again_is_the_photo_there_is() {
    let s = setup().await;
    let file = jpeg(64, 64);
    let first = s.begin(file.len()).await;
    let Outcome::Done(id) = s.send(&first, &file).await else {
        panic!("expected a photo");
    };
    let second = s.begin(file.len()).await;
    assert_eq!(s.send(&second, &file).await, Outcome::Done(id));
    let held = s.store.older("f", i64::MAX).await.unwrap();
    assert_eq!(held.len(), 1, "{held:?}");
}

#[tokio::test]
async fn a_chunk_longer_than_it_said_is_refused() {
    let s = setup().await;
    let upload = s.begin(10).await;
    let long = s.uploads.append(&upload, 0, 4, chunks(b"0123456789")).await;
    assert_eq!(long, Err(ChunkError::TooLong));
    let long = s
        .uploads
        .append(&upload, 0, 11, chunks(b"01234567890"))
        .await;
    assert_eq!(long, Err(ChunkError::TooLong));
}

#[tokio::test]
async fn a_file_that_is_no_photo_is_rejected_for_good() {
    let s = setup().await;
    let svg = b"<svg onload=alert(1)>".as_slice();
    // Told by what is in it, whatever it is called.
    for (name, file, says) in [
        ("a.jpg", svg, "SVG"),
        ("a.raf", b"not what a camera writes", ""),
        ("a.xmp", b"<x:xmpmeta xmlns:x='adobe:ns:meta/'/>", "sidecar"),
    ] {
        let upload = s.begin_named(&[(name, file.len())]).await.remove(0);
        let Outcome::Rejected(why) = s.send(&upload, file).await else {
            panic!("expected a rejection of {name}");
        };
        assert!(why.contains(says), "{why}");
        let again = s.read(&upload).await;
        assert_eq!(s.uploads.finish(again).await, Outcome::Rejected(why));
    }
    assert!(s.store.older("f", i64::MAX).await.unwrap().is_empty());
}

#[tokio::test]
async fn concurrent_finishes_keep_one_photo() {
    let s = setup().await;
    let file = jpeg(64, 64);
    let upload = s.begin(file.len()).await;
    let sent = s
        .uploads
        .append(&upload, 0, file.len() as u64, chunks(&file));
    sent.await.unwrap();
    let upload = s.read(&upload).await;
    let finish = || s.uploads.finish(upload.clone());
    let (a, b) = tokio::join!(finish(), finish());
    assert_eq!(a, b);
    let usage = s.db.usage(s.ann.id, &s.ann.library).await.unwrap();
    assert_eq!(usage.photos, 1);
}

#[tokio::test]
async fn the_sweep_removes_recorded_strays_and_nothing_it_does_not_know() {
    let s = setup().await;
    let ids = shared::photos(&s.db, &s.ann, None, 1).await;
    let kept = s.db.files(s.ann.id, &ids[0]).await.unwrap().remove(0).id;
    // Files a crash left between storing and recording, which the database recorded first; and one it never heard of,
    // as a database restored from an older copy would not have.
    let key = store::file("strayXXXXX").to_string();
    s.db.add_strays("strayXXXXX", vec![key]).await.unwrap();
    for id in ["strayXXXXX", "unknownXXX", &kept] {
        let key = store::file(id);
        s.store.put(&key, Bytes::from_static(b"x")).await.unwrap();
    }
    // Too new to sweep: an upload may be about to record it.
    s.uploads.sweep().await;
    assert!(stored(&s.store, "strayXXXXX").await);
    tokio::time::sleep(Duration::from_millis(5)).await;
    s.uploads.sweep_older_than(Duration::ZERO).await;
    assert!(!stored(&s.store, "strayXXXXX").await);
    assert!(stored(&s.store, "unknownXXX").await);
    assert!(stored(&s.store, &kept).await);
}

#[tokio::test]
async fn a_picture_too_big_for_the_memory_budget_is_refused() {
    let s = setup_with(|config| config.process_memory = 8 << 20).await;
    let file = jpeg(1500, 1500);
    let upload = s.begin(file.len()).await;
    let Outcome::Rejected(why) = s.send(&upload, &file).await else {
        panic!("expected a rejection");
    };
    assert!(why.contains("memory"), "{why}");
}

#[tokio::test]
async fn locks_go_once_nobody_holds_them() {
    let s = setup().await;
    let file = jpeg(64, 64);
    let upload = s.begin(file.len()).await;
    let half = file.len() / 2;
    let sent = s
        .uploads
        .append(&upload, 0, half as u64, chunks(&file[..half]));
    sent.await.unwrap();
    assert!(s.uploads.locks.lock().is_empty());
    // Held while another waits: it stays until both are done.
    let held = s.uploads.lock(&upload.id).await;
    let waiting = s.uploads.cancel(&upload);
    tokio::pin!(waiting);
    let early = tokio::time::timeout(Duration::from_millis(20), &mut waiting);
    assert!(early.await.is_err());
    assert_eq!(s.uploads.locks.lock().len(), 1);
    drop(held);
    waiting.await.unwrap();
    assert!(s.uploads.locks.lock().is_empty());
}

#[tokio::test]
async fn a_lost_file_resumes_from_what_it_holds_rather_than_zeros() {
    let s = setup().await;
    let file = jpeg(300, 200);
    let upload = s.begin(file.len()).await;
    let half = file.len() / 2;
    let sent = s
        .uploads
        .append(&upload, 0, half as u64, chunks(&file[..half]));
    sent.await.unwrap();
    // The disk lost it, while the database still counts half.
    std::fs::remove_file(s.uploads.file(&upload.id)).unwrap();
    let rest = (file.len() - half) as u64;
    let sent = s
        .uploads
        .append(&upload, half as u64, rest, chunks(&file[half..]));
    assert_eq!(sent.await, Err(ChunkError::Conflict(0)));
    assert_eq!(s.read(&upload).await.received, 0);
}

/// Cut upload `id`'s file to `length`, as when its tail never reached the disk.
fn cut(s: &Sending, id: &str, length: u64) {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(s.uploads.file(id));
    file.unwrap().set_len(length).unwrap();
}

#[tokio::test]
async fn a_file_short_of_its_count_is_counted_again_and_sent_again() {
    let s = setup().await;
    let file = jpeg(300, 200);
    let size = file.len() as u64;
    let upload = s.begin(file.len()).await;
    let sent = s.uploads.append(&upload, 0, size, chunks(&file));
    sent.await.unwrap();
    let half = size / 2;
    cut(&s, &upload.id, half);
    let stale = s.read(&upload).await;
    assert!(matches!(s.uploads.finish(stale).await, Outcome::Failed(_)));
    let upload = s.read(&upload).await;
    assert_eq!(upload.received, half);
    let sent = s
        .uploads
        .append(&upload, half, size - half, chunks(&file[half as usize..]));
    sent.await.unwrap();
    let whole = s.read(&upload).await;
    assert!(matches!(s.uploads.finish(whole).await, Outcome::Done(_)));
}

#[tokio::test]
async fn a_large_file_short_of_its_count_is_sent_again_not_queued() {
    let s = setup().await;
    // Past the first bytes finishing reads, so only its length shows the tail is missing.
    let mut file = jpeg(64, 64);
    file.resize(6 << 20, 0);
    let upload = s.begin(file.len()).await;
    for (n, chunk) in file.chunks(CHUNK as usize).enumerate() {
        let start = n as u64 * CHUNK;
        let sent = s
            .uploads
            .append(&upload, start, chunk.len() as u64, chunks(chunk));
        sent.await.unwrap();
    }
    let short = file.len() as u64 - 1000;
    cut(&s, &upload.id, short);
    let stale = s.read(&upload).await;
    assert!(matches!(s.uploads.finish(stale).await, Outcome::Failed(_)));
    assert_eq!(s.read(&upload).await.received, short);
}

#[tokio::test]
async fn a_finish_read_before_another_run_ended_reads_how_it_ended() {
    let s = setup().await;
    let file = jpeg(64, 64);
    let upload = s.begin(file.len()).await;
    let sent = s
        .uploads
        .append(&upload, 0, file.len() as u64, chunks(&file));
    sent.await.unwrap();
    let stale = s.read(&upload).await;
    let Outcome::Done(id) = s.uploads.finish(stale.clone()).await else {
        panic!("expected a photo");
    };
    // Read while the first run was going, asked after it ended.
    assert_eq!(s.uploads.finish(stale).await, Outcome::Done(id));
}
