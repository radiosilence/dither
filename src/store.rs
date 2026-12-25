//! Where photos live: one S3 bucket (Garage or MinIO in the cluster,
//! Cloudflare R2, Hetzner), chosen by `STORAGE`, or memory, in development
//! and tests.
//!
//! The database's copies, every file as it arrived ([`file`]) and what is
//! made of them ([`key`]) go through the same store, so moving between
//! buckets is a copy of one tree (`dither copy-store`) and a changed setting.
//! A bucket signs URLs, so a worker fetches a file and puts what it makes
//! without the web process carrying the bytes and without holding the
//! bucket's keys. Keys are sharded by the id's first two characters.
//!
//! What is made of a photo is a clean copy of it, a thumbnail, a display copy
//! when it is large, and a link preview. A video's clean copy is the one that
//! plays; its thumbnail and preview are of a frame. They can all be made
//! again, and are named for the file they are of and the recipe they were
//! made with, so the bytes under a key are always the same picture. Videos
//! are written from files and read in ranges, never held whole.
//!
//! Reads go through an in-memory cache weighted by size. Thumbnails are what a
//! grid asks for a hundred at a time; originals are cached up to
//! [`CACHE_ITEM_MAX`] and streamed past it, so one popular large GIF cannot
//! take the memory every reader shares. Requests for an object not in memory
//! wait for the first to fetch it rather than each fetching it, so a link
//! shared widely costs the store one read. A store on another machine can also
//! have a cache on this one's disk ([`crate::disk`]): what was read or
//! written recently, kept whole, which spares the round trip and serves
//! while the store is unreachable.

use std::path::Path as FsPath;
use std::sync::Arc;

use anyhow::{Context, Result};
use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use object_store::path::Path;
use object_store::{GetOptions, GetRange, ObjectStore, ObjectStoreExt, PutPayload};

mod kept;
mod shared;

use kept::{cacheable, file_range};
use shared::Reading;

/// Objects larger than this are streamed rather than cached.
pub const CACHE_ITEM_MAX: u64 = 8 << 20;

/// The version of how copies are made: a change to what a worker makes of a
/// file takes the next, and with it new keys and new addresses.
pub const RECIPE: u32 = 1;

/// What is made of a photo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// The picture at its own size, or the video that plays, with nothing in
    /// it that says where or with what it was taken.
    Clean,
    Thumb,
    Display,
    /// A link preview: a small JPEG.
    Preview,
}

pub const VARIANTS: [Variant; 4] = [
    Variant::Clean,
    Variant::Thumb,
    Variant::Display,
    Variant::Preview,
];

impl Variant {
    /// What the worker API calls it.
    pub fn name(self) -> &'static str {
        match self {
            Variant::Clean => "clean",
            Variant::Thumb => "thumb",
            Variant::Display => "display",
            Variant::Preview => "preview",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        VARIANTS.into_iter().find(|v| v.name() == name)
    }

    fn prefix(self) -> &'static str {
        match self {
            Variant::Clean => "c",
            Variant::Thumb => "t",
            Variant::Display => "d",
            Variant::Preview => "p",
        }
    }
}

/// Where the copy of `variant` that `recipe` made of file `file` is kept.
pub fn key(variant: Variant, file: &str, recipe: u32) -> Path {
    let shard = file.get(..2).unwrap_or(file);
    Path::from(format!("{}/{shard}/{file}.{recipe}", variant.prefix()))
}

/// Where file `id` is kept, as it arrived: whatever it says of where and with
/// what it was taken is still in it, so it is no [`Variant`], which a worker
/// may put.
pub fn file(id: &str) -> Path {
    let shard = id.get(..2).unwrap_or(id);
    Path::from(format!("f/{shard}/{id}"))
}

#[derive(Clone)]
struct Weigh;

impl quick_cache::Weighter<Path, Bytes> for Weigh {
    fn weight(&self, _: &Path, value: &Bytes) -> u64 {
        value.len() as u64
    }
}

#[derive(Clone)]
pub struct Store {
    inner: Arc<dyn ObjectStore>,
    cache: Arc<quick_cache::sync::Cache<Path, Bytes, Weigh>>,
    disk: Option<Arc<crate::disk::Disk>>,
    /// Fetches into the disk cache at once: a cold page of thumbnails
    /// starts no more than this, alongside the reads it serves.
    fetches: Arc<tokio::sync::Semaphore>,
    /// The bucket, to sign URLs for, and the prefix its keys sit under.
    signer: Option<(Arc<dyn object_store::signer::Signer>, String)>,
    /// What the store is, for logs, with no credential in it.
    label: String,
    /// Keys being read into memory, each by one request, with what came of
    /// it for the requests waiting.
    reading: Arc<parking_lot::Mutex<std::collections::HashMap<Path, Reading>>>,
}

/// What a read returns: whole bytes, or a stream for an object too large to
/// hold.
pub enum Body {
    Bytes(Bytes),
    Stream {
        size: u64,
        stream: BoxStream<'static, object_store::Result<Bytes>>,
    },
}

impl Store {
    /// `s3://bucket[/prefix]`, or `memory:///`. An S3 store reads its
    /// endpoint, region and keys from the `AWS_*` variables (`AWS_ENDPOINT`,
    /// `AWS_REGION`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`). A debug
    /// build also takes a directory, `file:///abs/path`, whose images outlast
    /// the restarts of `sdo dev`.
    pub fn open(url: &str, cache_bytes: u64) -> Result<Self> {
        let parsed =
            url::Url::parse(url).with_context(|| format!("STORAGE is not a URL: {url}"))?;
        let (inner, signer): (Arc<dyn ObjectStore>, _) = match parsed.scheme() {
            "s3" => {
                let s3 = Arc::new(
                    object_store::aws::AmazonS3Builder::from_env()
                        .with_url(url)
                        .build()
                        .context("configuring the S3 store")?,
                );
                // The builder takes the bucket from the URL and ignores its
                // path, which is how one bucket holds more than one dither.
                let prefix = parsed.path().trim_matches('/').to_string();
                let store: Arc<dyn ObjectStore> = if prefix.is_empty() {
                    s3.clone()
                } else {
                    Arc::new(object_store::prefix::PrefixStore::new(
                        s3.clone(),
                        prefix.as_str(),
                    ))
                };
                let signer: Arc<dyn object_store::signer::Signer> = s3;
                (store, Some((signer, prefix)))
            }
            "memory" => (Arc::new(object_store::memory::InMemory::new()) as _, None),
            "file" if cfg!(debug_assertions) => (directory(&parsed)?, None),
            other => anyhow::bail!("STORAGE must be s3:// or memory://, not {other}://"),
        };
        let mut store = Self::with(inner, cache_bytes, redact(&parsed));
        store.signer = signer;
        Ok(store)
    }

    fn with(inner: Arc<dyn ObjectStore>, cache_bytes: u64, label: String) -> Self {
        // quick_cache wants an estimate of how many entries; thumbnails are
        // the common case at around 40 KB.
        let estimate = (cache_bytes / 40_000).clamp(64, 1 << 20) as usize;
        Self {
            inner,
            cache: Arc::new(quick_cache::sync::Cache::with_weighter(
                estimate,
                cache_bytes,
                Weigh,
            )),
            disk: None,
            fetches: Arc::new(tokio::sync::Semaphore::new(4)),
            signer: None,
            label,
            reading: Arc::default(),
        }
    }

    /// With a cache on this machine's disk, for a store on another.
    pub fn with_disk(mut self, disk: crate::disk::Disk) -> Self {
        self.disk = Some(Arc::new(disk));
        self
    }

    /// Room for `needed` bytes more above `min_free`, given back by the disk
    /// cache if it must be: what an upload asks for before it is refused.
    pub fn yield_room(&self, needed: u64, min_free: Option<u64>) {
        if let Some(disk) = &self.disk {
            disk.yield_room(needed, min_free);
        }
    }

    /// An empty store in memory, for tests.
    #[cfg(test)]
    pub fn memory() -> Self {
        Self::with(
            Arc::new(object_store::memory::InMemory::new()),
            64 << 20,
            "memory://".into(),
        )
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn inner(&self) -> &Arc<dyn ObjectStore> {
        &self.inner
    }

    #[cfg(test)]
    pub async fn put(&self, key: &Path, bytes: impl Into<Bytes>) -> object_store::Result<()> {
        let bytes: Bytes = bytes.into();
        self.inner.put(key, PutPayload::from(bytes.clone())).await?;
        // Thumbnails and display copies are what pages ask for next. An
        // original just stored is not, and a batch of them would push those
        // out.
        let original = key.prefix_matches(&Path::from(Variant::Clean.prefix()));
        self.reading.lock().remove(key);
        if !original && (bytes.len() as u64) <= CACHE_ITEM_MAX {
            self.cache.insert(key.clone(), bytes);
        } else {
            self.cache.remove(key);
        }
        Ok(())
    }

    /// Store what `body` yields under `key`, streamed rather than held whole
    /// (a video can be larger than the memory processing may take), and say
    /// its length and SHA-256, taken in the same pass.
    pub async fn put_stream<E>(
        &self,
        key: &Path,
        mut body: impl futures_util::Stream<Item = std::result::Result<Bytes, E>> + Unpin,
    ) -> Result<(u64, [u8; 32])>
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        use sha2::Digest as _;
        use tokio::io::AsyncWriteExt as _;
        self.forget(key);
        let gone = key.to_string();
        self.on_cache(move |disk| disk.forget(&gone)).await;
        let mut writer = object_store::buffered::BufWriter::new(self.inner.clone(), key.clone());
        let mut hash = sha2::Sha256::new();
        let mut len = 0u64;
        // A copy goes to the disk cache as it is stored: what was just
        // uploaded is what its owner looks at next.
        let mut copy = match self.disk.as_ref().filter(|_| cacheable(key)) {
            Some(disk) => {
                let aside = disk.aside();
                tokio::fs::File::create(&aside)
                    .await
                    .ok()
                    .map(|file| (aside, file))
            }
            None => None,
        };
        let copied = async {
            while let Some(chunk) = body.next().await {
                let chunk = chunk.map_err(anyhow::Error::from)?;
                hash.update(&chunk);
                len += chunk.len() as u64;
                writer.write_all(&chunk).await?;
                let fits = self.disk.as_ref().is_some_and(|d| d.admits(len));
                if let Some((aside, file)) = &mut copy
                    && (!fits || file.write_all(&chunk).await.is_err())
                {
                    let _ = tokio::fs::remove_file(&*aside).await;
                    copy = None;
                }
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(e) = copied {
            let _ = writer.abort().await;
            if let Some((aside, _)) = copy {
                let _ = tokio::fs::remove_file(aside).await;
            }
            return Err(e).with_context(|| format!("storing {key}"));
        }
        if let Err(e) = writer.shutdown().await {
            if let Some((aside, _)) = copy {
                let _ = tokio::fs::remove_file(aside).await;
            }
            return Err(e).with_context(|| format!("storing {key}"));
        }
        if let Some((aside, mut file)) = copy {
            let synced = async {
                file.flush().await?;
                file.sync_all().await
            }
            .await;
            drop(file);
            if synced.is_err() {
                let _ = tokio::fs::remove_file(&aside).await;
            } else {
                let at = key.to_string();
                let kept = self
                    .on_cache(move |disk| disk.keep(&at, &aside, len, false))
                    .await;
                if let Some(Err(e)) = kept {
                    tracing::warn!(%key, error = %e, "keeping a copy on disk failed");
                }
                return Ok((len, hash.finalize().into()));
            }
        }
        // No copy kept: a fetch that began while this was stored is stale.
        let stored = key.to_string();
        self.on_cache(move |disk| disk.forget(&stored)).await;
        Ok((len, hash.finalize().into()))
    }

    /// Part of the object, as `range` asks: what of it there is, or that
    /// none of it is in the object; `None` when there is no object. One read
    /// when the range is in the object, as nearly every request's is.
    pub async fn get_range(
        &self,
        key: &Path,
        range: GetRange,
    ) -> object_store::Result<Option<Part>> {
        if let Some(hit) = self.cache.get(key) {
            crate::metrics::cache(true);
            let total = hit.len() as u64;
            return Ok(Some(match bounds(&range, total) {
                Some(r) => Part::Within {
                    body: Body::Bytes(hit.slice(r.start as usize..r.end as usize)),
                    range: r,
                    total,
                },
                None => Part::Outside { total },
            }));
        }
        let kept = self
            .read_kept(key, async |path, total| {
                Ok(match bounds(&range, total) {
                    Some(r) => Part::Within {
                        body: file_range(path, r.clone()).await?,
                        range: r,
                        total,
                    },
                    None => Part::Outside { total },
                })
            })
            .await;
        if let Some(part) = kept {
            return Ok(Some(part));
        }
        // A worker's read of an upload is no reader missing the cache.
        if cacheable(key) {
            crate::metrics::cache(false);
        }
        let options = GetOptions {
            range: Some(range.clone()),
            ..GetOptions::default()
        };
        let fetching = self.claim(key);
        match self.inner.get_opts(key, options).await {
            Ok(result) => {
                let (r, total) = (result.range.clone(), result.meta.size);
                if let Some(fetching) = fetching {
                    self.fill(fetching, key, total, None);
                }
                Ok(Some(Part::Within {
                    body: Body::Stream {
                        size: r.end - r.start,
                        stream: result.into_stream(),
                    },
                    range: r,
                    total,
                }))
            }
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            // Each store words a range outside the object differently, so
            // its length decides whether that is what this was.
            Err(e) => match self.inner.head(key).await {
                Ok(meta) if bounds(&range, meta.size).is_none() => {
                    Ok(Some(Part::Outside { total: meta.size }))
                }
                _ => Err(e),
            },
        }
    }

    /// The whole object, however large: for the snapshot and for copying.
    pub async fn read(&self, key: &Path) -> object_store::Result<Option<Bytes>> {
        match self.inner.get(key).await {
            Ok(r) => r.bytes().await.map(Some),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Gone, whether or not it was there.
    pub async fn delete(&self, key: &Path) -> object_store::Result<()> {
        self.forget(key);
        let gone = key.to_string();
        self.on_cache({
            let gone = gone.clone();
            move |disk| disk.forget(&gone)
        })
        .await;
        let deleted = match self.inner.delete(key).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(e) => Err(e),
        };
        // And again: a read between the two may have started a fetch.
        self.on_cache(move |disk| disk.forget(&gone)).await;
        deleted
    }

    /// Move what is stored at `from` to `to`, replacing it.
    pub async fn rename(&self, from: &Path, to: &Path) -> object_store::Result<()> {
        // What was at `to` is gone from both caches first, so no read in
        // between brings it back.
        self.forget(to);
        let replaced = to.to_string();
        self.on_cache(move |disk| disk.forget(&replaced)).await;
        self.inner.rename(from, to).await?;
        let (from, to) = (from.to_string(), to.to_string());
        self.on_cache(move |disk| disk.rename(&from, &to)).await;
        Ok(())
    }

    /// A URL that lets whoever holds it `method` (GET or PUT) `key` for
    /// `expires`, with none of the bucket's keys: `None` for a store that
    /// does not sign (memory).
    pub async fn sign(
        &self,
        method: axum::http::Method,
        key: &Path,
        expires: std::time::Duration,
    ) -> Option<url::Url> {
        let (signer, prefix) = self.signer.as_ref()?;
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            Path::from(format!("{prefix}/{key}"))
        };
        match signer.signed_url(method, &path, expires).await {
            Ok(url) => Some(url),
            Err(e) => {
                tracing::warn!(%key, error = %e, "signing a URL failed");
                None
            }
        }
    }

    /// What `copy-store` copies from or to: a store, or a directory
    /// (`file:///abs/path`) an earlier version kept its images in, to move
    /// them into a bucket.
    pub fn open_any(url: &str) -> Result<Self> {
        let parsed = url::Url::parse(url).with_context(|| format!("not a URL: {url}"))?;
        if parsed.scheme() != "file" {
            return Self::open(url, 0);
        }
        Ok(Self::with(directory(&parsed)?, 0, redact(&parsed)))
    }

    /// Whether it is a bucket, which signs URLs, rather than memory.
    pub fn signs(&self) -> bool {
        self.signer.is_some()
    }

    /// The object's length, or `None` when there is none.
    pub async fn size(&self, key: &Path) -> object_store::Result<Option<u64>> {
        match self.inner.head(key).await {
            Ok(meta) => Ok(Some(meta.size)),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Store the file at `path` under `key`, streamed.
    pub async fn put_file(&self, key: &Path, path: &FsPath) -> Result<(u64, [u8; 32])> {
        let file = tokio::fs::File::open(path)
            .await
            .with_context(|| format!("opening {}", path.display()))?;
        self.put_stream(key, Box::pin(chunks(file))).await
    }

    /// Keys under `prefix` last written before `before`, in milliseconds
    /// since the epoch.
    pub async fn older(&self, prefix: &str, before: i64) -> object_store::Result<Vec<Path>> {
        let mut found = Vec::new();
        let mut listing = self.inner.list(Some(&Path::from(prefix)));
        while let Some(meta) = listing.next().await {
            let meta = meta?;
            if meta.last_modified.timestamp_millis() < before {
                found.push(meta.location);
            }
        }
        Ok(found)
    }
}

/// The directory a `file:///abs/path` names, as a store.
fn directory(url: &url::Url) -> Result<Arc<dyn ObjectStore>> {
    let dir = url
        .to_file_path()
        .map_err(|()| anyhow::anyhow!("{url} must be an absolute file:// path"))?;
    let fs = object_store::local::LocalFileSystem::new_with_prefix(&dir)
        .with_context(|| format!("opening {}", dir.display()))?;
    Ok(Arc::new(fs))
}

/// What a ranged read found.
pub enum Part {
    Within {
        body: Body,
        range: std::ops::Range<u64>,
        total: u64,
    },
    /// None of the range is in an object of `total` bytes.
    Outside { total: u64 },
}

/// The bytes `range` names in an object of `len`, or `None` when it names
/// none of them.
pub fn bounds(range: &GetRange, len: u64) -> Option<std::ops::Range<u64>> {
    let r = match range {
        GetRange::Bounded(r) => r.start..r.end.min(len),
        GetRange::Offset(start) => *start..len,
        GetRange::Suffix(n) => len.saturating_sub(*n)..len,
    };
    (r.start < r.end).then_some(r)
}

/// The share of a disk uploads, and what is made of them, leave free when no
/// floor is set: the kubelet starts evicting pods at 10% free, and the
/// machine's other services share the disk.
pub const DEFAULT_FREE_SHARE: f64 = 0.15;

/// What can still be written to the filesystem holding `dir` before it falls
/// to `min_free`, or by default [`DEFAULT_FREE_SHARE`] of its size. `None`
/// when the filesystem cannot be asked.
pub fn room(dir: &FsPath, min_free: Option<u64>) -> Option<u64> {
    let (free, total) = disk(dir)?;
    let keep = min_free.unwrap_or((total as f64 * DEFAULT_FREE_SHARE) as u64);
    Some(free.saturating_sub(keep))
}

/// Bytes free to an unprivileged writer, and the size, of the filesystem
/// holding `dir`.
pub fn disk(dir: &FsPath) -> Option<(u64, u64)> {
    let stat = rustix::fs::statvfs(dir).ok()?;
    Some((
        stat.f_bavail.saturating_mul(stat.f_frsize),
        stat.f_blocks.saturating_mul(stat.f_frsize),
    ))
}

/// Delete `keys`, which the database has recorded as strays, and forget the
/// record of each that is gone. The sweep tries the others again.
pub async fn discard(store: &Store, db: &crate::db::Db, keys: Vec<String>) {
    let gone = futures_util::stream::iter(keys)
        .map(|key| async move {
            match store.delete(&Path::from(key.as_str())).await {
                Ok(()) => Some(key),
                Err(e) => {
                    tracing::warn!(key, error = %e, "could not delete from the store; the sweep will retry");
                    None
                }
            }
        })
        .buffer_unordered(8)
        .filter_map(std::future::ready)
        .collect()
        .await;
    if let Err(e) = db.settle_strays(gone).await {
        tracing::warn!(error = %e, "forgetting deleted copies failed; the sweep will find them gone");
    }
}

/// `file` read in chunks of a mebibyte.
pub fn chunks(
    file: tokio::fs::File,
) -> impl futures_util::Stream<Item = std::io::Result<Bytes>> + Send + 'static {
    futures_util::stream::unfold(file, |mut file| async move {
        use tokio::io::AsyncReadExt as _;
        let mut buf = vec![0u8; 1 << 20];
        match file.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok(Bytes::from(buf)), file))
            }
            Err(e) => Some((Err(e), file)),
        }
    })
}

/// `url` with any password removed, for logs.
fn redact(url: &url::Url) -> String {
    let mut url = url.clone();
    let _ = url.set_password(None);
    url.to_string()
}

/// Copy every object from one store to another: how a file store moves to a
/// bucket. Objects already at the destination with the same size are skipped,
/// so an interrupted copy resumes.
pub async fn copy(from: &Store, to: &Store) -> Result<(u64, u64)> {
    let mut listing = from.inner.list(None);
    let (mut copied, mut skipped) = (0u64, 0u64);
    while let Some(meta) = listing.next().await {
        let meta = meta?;
        if let Ok(existing) = to.inner.head(&meta.location).await
            && existing.size == meta.size
        {
            skipped += 1;
            continue;
        }
        let bytes = from
            .read(&meta.location)
            .await?
            .with_context(|| format!("{} vanished while copying", meta.location))?;
        to.inner
            .put(&meta.location, PutPayload::from(bytes))
            .await?;
        copied += 1;
        if copied.is_multiple_of(500) {
            tracing::info!(copied, skipped, "copying");
        }
    }
    Ok((copied, skipped))
}

#[cfg(test)]
mod tests;
