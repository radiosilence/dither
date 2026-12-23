use super::*;

#[tokio::test]
async fn a_bucket_signs_urls_under_its_prefix() {
    let s3: Arc<dyn object_store::signer::Signer> = Arc::new(
        object_store::aws::AmazonS3Builder::new()
            .with_bucket_name("dither")
            .with_endpoint("http://garage:3900")
            .with_region("garage")
            .with_access_key_id("GK0123456789abcdef")
            .with_secret_access_key("secret")
            .with_allow_http(true)
            .build()
            .unwrap(),
    );
    let mut store = Store::memory();
    store.signer = Some((s3, "pre".into()));
    let k = key(Variant::Original, "abcdefghij");
    let url = store
        .sign(
            axum::http::Method::PUT,
            &k,
            std::time::Duration::from_secs(60),
        )
        .await
        .unwrap();
    assert_eq!(url.host_str(), Some("garage"));
    assert_eq!(url.path(), "/dither/pre/o/ab/abcdefghij");
    assert!(url.query().unwrap().contains("X-Amz-Signature="), "{url}");
    assert!(!url.as_str().contains("secret"));
    assert!(
        Store::memory()
            .sign(
                axum::http::Method::GET,
                &k,
                std::time::Duration::from_secs(60)
            )
            .await
            .is_none()
    );
}

#[test]
fn keys_are_sharded_by_the_id() {
    assert_eq!(
        key(Variant::Original, "abcdefghij").as_ref(),
        "o/ab/abcdefghij"
    );
    assert_eq!(key(Variant::Thumb, "Zx9").as_ref(), "t/Zx/Zx9");
    assert_eq!(key(Variant::Display, "q").as_ref(), "d/q/q");
    assert_eq!(key(Variant::Preview, "q").as_ref(), "p/q/q");
}

#[tokio::test]
async fn a_put_object_reads_back_and_a_deleted_one_does_not() {
    let store = Store::memory();
    let k = key(Variant::Thumb, "abcdefghij");
    store.put(&k, Bytes::from_static(b"webp")).await.unwrap();
    let Some(Body::Bytes(b)) = store.get(&k).await.unwrap() else {
        panic!("expected bytes");
    };
    assert_eq!(&b[..], b"webp");
    store.delete(&k).await.unwrap();
    assert!(store.get(&k).await.unwrap().is_none());
    // Deleting what is not there is not an error.
    store.delete(&k).await.unwrap();
}

/// A store in memory that counts its reads and takes a while over each,
/// as a bucket across a network does.
#[derive(Debug)]
struct Counting {
    inner: object_store::memory::InMemory,
    gets: std::sync::atomic::AtomicUsize,
    down: std::sync::atomic::AtomicBool,
}

impl Counting {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: object_store::memory::InMemory::new(),
            gets: 0.into(),
            down: false.into(),
        })
    }

    fn gets(&self) -> usize {
        self.gets.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl std::fmt::Display for Counting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("counting")
    }
}

#[async_trait::async_trait]
impl ObjectStore for Counting {
    async fn put_opts(
        &self,
        location: &Path,
        payload: PutPayload,
        opts: object_store::PutOptions,
    ) -> object_store::Result<object_store::PutResult> {
        self.inner.put_opts(location, payload, opts).await
    }

    async fn put_multipart_opts(
        &self,
        location: &Path,
        opts: object_store::PutMultipartOptions,
    ) -> object_store::Result<Box<dyn object_store::MultipartUpload>> {
        self.inner.put_multipart_opts(location, opts).await
    }

    async fn get_opts(
        &self,
        location: &Path,
        options: GetOptions,
    ) -> object_store::Result<object_store::GetResult> {
        self.gets.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // What is there when asked, answered a while later.
        let answer = if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            Err(object_store::Error::Generic {
                store: "counting",
                source: "unreachable".into(),
            })
        } else {
            self.inner.get_opts(location, options).await
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        answer
    }

    fn delete_stream(
        &self,
        locations: BoxStream<'static, object_store::Result<Path>>,
    ) -> BoxStream<'static, object_store::Result<Path>> {
        self.inner.delete_stream(locations)
    }

    fn list(
        &self,
        prefix: Option<&Path>,
    ) -> BoxStream<'static, object_store::Result<object_store::ObjectMeta>> {
        self.inner.list(prefix)
    }

    async fn list_with_delimiter(
        &self,
        prefix: Option<&Path>,
    ) -> object_store::Result<object_store::ListResult> {
        self.inner.list_with_delimiter(prefix).await
    }

    async fn copy_opts(
        &self,
        from: &Path,
        to: &Path,
        options: object_store::CopyOptions,
    ) -> object_store::Result<()> {
        self.inner.copy_opts(from, to, options).await
    }
}

#[tokio::test]
async fn readers_of_an_object_not_in_memory_share_one_read() {
    let counting = Counting::new();
    let store = Store::with(counting.clone(), 1 << 20, "counting".into());
    let k = key(Variant::Thumb, "abcdefghij");
    counting
        .inner
        .put(&k, Bytes::from_static(b"webp").into())
        .await
        .unwrap();
    let reads = futures_util::future::join_all((0..50).map(|_| store.get(&k))).await;
    for read in reads {
        let Some(Body::Bytes(b)) = read.unwrap() else {
            panic!("expected bytes");
        };
        assert_eq!(&b[..], b"webp");
    }
    assert_eq!(counting.gets(), 1);
    assert!(store.reading.lock().is_empty());
}

#[tokio::test]
async fn readers_share_an_objects_absence_and_a_failure_without_keeping_either() {
    let counting = Counting::new();
    let store = Store::with(counting.clone(), 1 << 20, "counting".into());
    let gone = key(Variant::Thumb, "klmnopqrst");
    let reads = futures_util::future::join_all((0..20).map(|_| store.get(&gone))).await;
    assert!(reads.iter().all(|r| matches!(r, Ok(None))));
    assert_eq!(counting.gets(), 1);
    // Asked again later, it is read again.
    assert!(store.get(&gone).await.unwrap().is_none());
    assert_eq!(counting.gets(), 2);

    counting
        .down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let started = std::time::Instant::now();
    let reads = futures_util::future::join_all((0..20).map(|_| store.get(&gone))).await;
    assert!(reads.iter().all(Result::is_err));
    assert_eq!(counting.gets(), 3);
    // Together, rather than one after another.
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
}

#[tokio::test]
async fn a_waiter_reads_in_place_of_a_reader_that_went_away() {
    let counting = Counting::new();
    let store = Store::with(counting.clone(), 1 << 20, "counting".into());
    let k = key(Variant::Thumb, "abcdefghij");
    counting
        .inner
        .put(&k, Bytes::from_static(b"webp").into())
        .await
        .unwrap();
    let gone = tokio::time::timeout(std::time::Duration::from_millis(10), store.get(&k));
    let waiting = futures_util::future::join_all((0..20).map(|_| store.get(&k)));
    let (gone, waiting) = tokio::join!(gone, waiting);
    assert!(gone.is_err());
    assert!(
        waiting
            .iter()
            .all(|r| matches!(r, Ok(Some(Body::Bytes(b))) if &b[..] == b"webp"))
    );
    assert_eq!(counting.gets(), 2);
}

#[tokio::test]
async fn a_read_after_a_write_does_not_wait_on_one_from_before_it() {
    let counting = Counting::new();
    let store = Store::with(counting.clone(), 1 << 20, "counting".into());
    let k = key(Variant::Thumb, "abcdefghij");
    let aside = Path::from("work/abcdefghij/w1/thumb");
    store
        .put(&aside, Bytes::from_static(b"webp"))
        .await
        .unwrap();
    // A worker's copy moves into place while a read of the key is out.
    let before = store.get(&k);
    let after = async {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        store.rename(&aside, &k).await.unwrap();
        store.get(&k).await
    };
    let (before, after) = tokio::join!(before, after);
    // The read begun before the write found nothing, and keeps nothing.
    assert!(before.unwrap().is_none());
    let Some(Body::Bytes(b)) = after.unwrap() else {
        panic!("expected bytes");
    };
    assert_eq!(&b[..], b"webp");
    let Some(Body::Bytes(b)) = store.get(&k).await.unwrap() else {
        panic!("expected bytes");
    };
    assert_eq!(&b[..], b"webp");
}

#[tokio::test]
async fn readers_of_an_object_too_large_to_keep_each_read_it_at_once() {
    let counting = Counting::new();
    let store = Store::with(counting.clone(), 64 << 20, "counting".into());
    let k = key(Variant::Original, "abcdefghij");
    let big = vec![7u8; (CACHE_ITEM_MAX + 1) as usize];
    counting.inner.put(&k, big.into()).await.unwrap();
    let started = std::time::Instant::now();
    let reads = futures_util::future::join_all((0..10).map(|_| store.get(&k))).await;
    assert!(
        reads.iter().all(
            |r| matches!(r, Ok(Some(Body::Stream { size, .. })) if *size == CACHE_ITEM_MAX + 1)
        )
    );
    assert_eq!(counting.gets(), 10);
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
}

#[tokio::test]
async fn a_large_object_streams_rather_than_filling_the_cache() {
    let store = Store::memory();
    let k = key(Variant::Original, "abcdefghij");
    let big = vec![7u8; (CACHE_ITEM_MAX + 1) as usize];
    store.put(&k, big.clone()).await.unwrap();
    match store.get(&k).await.unwrap() {
        Some(Body::Stream { size, stream }) => {
            assert_eq!(size, CACHE_ITEM_MAX + 1);
            let got: Vec<u8> = stream
                .map(|c| c.unwrap().to_vec())
                .collect::<Vec<_>>()
                .await
                .concat();
            assert_eq!(got, big);
        }
        _ => panic!("expected a stream"),
    }
}

#[tokio::test]
async fn copy_moves_every_object_and_resumes() {
    let (a, b) = (Store::memory(), Store::memory());
    for id in ["aaaaaaaaaa", "bbbbbbbbbb"] {
        a.put(&key(Variant::Original, id), Bytes::from_static(b"x"))
            .await
            .unwrap();
    }
    assert_eq!(copy(&a, &b).await.unwrap(), (2, 0));
    assert_eq!(copy(&a, &b).await.unwrap(), (0, 2));
    assert!(
        b.read(&key(Variant::Original, "bbbbbbbbbb"))
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn a_store_elsewhere_is_kept_on_disk_as_it_is_read_and_written() {
    let dir = tempfile::tempdir().unwrap();
    let inner = object_store::memory::InMemory::new();
    let k = key(Variant::Original, "abcdefghij");
    let bytes: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    inner
        .put(&k, PutPayload::from(bytes.clone()))
        .await
        .unwrap();
    let disk = crate::disk::Disk::open(dir.path(), 4 << 20, 0).unwrap();
    let store = Store::with(Arc::new(inner), 0, "test".into()).with_disk(disk);
    // A miss is served from the store and fetched to disk behind it.
    let first = store
        .get_range(&k, GetRange::Bounded(10..20))
        .await
        .unwrap();
    assert!(matches!(first, Some(Part::Within { .. })));
    let disk = store.disk.clone().unwrap();
    for _ in 0..200 {
        if !disk.filling() && disk.get(k.as_ref()).is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let (path, size, _) = disk.get(k.as_ref()).expect("kept on disk");
    assert_eq!(size, bytes.len() as u64);
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    // Then served from there: the store's copy can go and it still reads.
    store.inner.delete(&k).await.unwrap();
    let Some(Part::Within {
        body: Body::Stream { stream, .. },
        range,
        total,
    }) = store
        .get_range(&k, GetRange::Bounded(100..110))
        .await
        .unwrap()
    else {
        panic!("served from disk");
    };
    assert_eq!((range, total), (100..110, bytes.len() as u64));
    let read: Vec<u8> = stream
        .map(|c| c.unwrap().to_vec())
        .collect::<Vec<_>>()
        .await
        .concat();
    assert_eq!(read, &bytes[100..110]);
    // A write goes to disk as it is stored, and a delete takes it away.
    let other = key(Variant::Thumb, "abcdefghij");
    store
        .put_stream(
            &other,
            futures_util::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"thumb"))]),
        )
        .await
        .unwrap();
    assert_eq!(disk.get(other.as_ref()).unwrap().1, 5);
    store.delete(&other).await.unwrap();
    assert!(disk.get(other.as_ref()).is_none());
}

#[tokio::test]
async fn a_file_is_stored_whole_and_read_back_in_ranges() {
    let bytes: Vec<u8> = (0..(3 << 20)).map(|i| (i % 251) as u8).collect();
    let chunks = bytes
        .chunks(700_000)
        .map(|c| Ok::<_, std::io::Error>(Bytes::copy_from_slice(c)))
        .collect::<Vec<_>>();
    let store = Store::memory();
    let k = key(Variant::Original, "abcdefghij");
    let (len, sha) = store
        .put_stream(&k, futures_util::stream::iter(chunks))
        .await
        .unwrap();
    assert_eq!(len, bytes.len() as u64);
    assert_eq!(
        sha,
        <[u8; 32]>::from(<sha2::Sha256 as sha2::Digest>::digest(&bytes))
    );
    assert_eq!(store.read(&k).await.unwrap().as_deref(), Some(&bytes[..]));
    let read = |body: Body| async {
        match body {
            Body::Bytes(b) => b.to_vec(),
            Body::Stream { stream, .. } => stream
                .map(|c| c.unwrap().to_vec())
                .collect::<Vec<_>>()
                .await
                .concat(),
        }
    };
    let within = |part: Option<Part>| match part {
        Some(Part::Within { body, range, total }) => (body, range, total),
        _ => panic!("expected part of the object"),
    };
    let (body, range, total) = within(
        store
            .get_range(&k, GetRange::Bounded(1000..2000))
            .await
            .unwrap(),
    );
    assert_eq!((range, total), (1000..2000, bytes.len() as u64));
    assert_eq!(read(body).await, &bytes[1000..2000]);
    let (body, range, _) = within(store.get_range(&k, GetRange::Suffix(10)).await.unwrap());
    assert_eq!(range.start, bytes.len() as u64 - 10);
    assert_eq!(read(body).await, &bytes[bytes.len() - 10..]);
    let past = bytes.len() as u64 + 5;
    assert!(matches!(
        store.get_range(&k, GetRange::Offset(past)).await.unwrap(),
        Some(Part::Outside { total }) if total == bytes.len() as u64
    ));
    // A cached object is sliced from memory.
    let t = key(Variant::Thumb, "abcdefghij");
    store
        .put(&t, Bytes::from_static(b"0123456789"))
        .await
        .unwrap();
    let (body, range, total) = within(store.get_range(&t, GetRange::Bounded(2..5)).await.unwrap());
    assert_eq!(
        (read(body).await, range, total),
        (b"234".to_vec(), 2..5, 10)
    );
    assert!(matches!(
        store.get_range(&t, GetRange::Offset(10)).await.unwrap(),
        Some(Part::Outside { total: 10 })
    ));
    assert!(
        store
            .get_range(&key(Variant::Original, "nothing"), GetRange::Offset(0))
            .await
            .unwrap()
            .is_none()
    );
}

#[test]
fn ranges_fall_within_the_object_or_outside_it() {
    assert_eq!(bounds(&GetRange::Bounded(0..100), 50), Some(0..50));
    assert_eq!(bounds(&GetRange::Offset(10), 50), Some(10..50));
    assert_eq!(bounds(&GetRange::Offset(50), 50), None);
    assert_eq!(bounds(&GetRange::Suffix(500), 50), Some(0..50));
    assert_eq!(bounds(&GetRange::Suffix(0), 50), None);
    assert_eq!(bounds(&GetRange::Bounded(49..1000), 50), Some(49..50));
}

#[test]
fn a_password_never_reaches_the_label() {
    let url = url::Url::parse("s3://key:secret@bucket/prefix").unwrap();
    assert!(!redact(&url).contains("secret"));
}
