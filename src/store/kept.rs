//! The cache on this machine's disk, as the store fills and reads it.

use std::path::Path as FsPath;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::StreamExt as _;
use object_store::ObjectStoreExt as _;
use object_store::path::Path;

use super::{Body, Store};

impl Store {
    /// The disk cache's file for `key`, its length and the mark of this
    /// use, when it holds one.
    fn on_disk(&self, key: &Path) -> Option<(std::path::PathBuf, u64, u64)> {
        self.disk.as_ref()?.get(key.as_ref())
    }

    /// Mark `key` as being fetched into the disk cache, before the read
    /// from the store that would fetch it, so a change to it meanwhile makes
    /// what is read stale. `None` without a cache, or when it is already
    /// being fetched.
    pub(super) fn claim(&self, key: &Path) -> Option<Fetching> {
        if !cacheable(key) {
            return None;
        }
        let disk = self.disk.clone()?;
        disk.start(key.as_ref())
            .then(|| Fetching(disk, key.to_string()))
    }

    /// Run `f` on the disk cache, on the blocking threads: it touches the
    /// filesystem.
    pub(super) async fn on_cache<T: Send + 'static>(
        &self,
        f: impl FnOnce(&crate::disk::Disk) -> T + Send + 'static,
    ) -> Option<T> {
        let disk = self.disk.clone()?;
        tokio::task::spawn_blocking(move || f(&disk)).await.ok()
    }

    /// `key` read from the disk cache as `body` would make of it; a file
    /// that has gone is forgotten, and the caller reads from the store.
    pub(super) async fn read_kept<T>(
        &self,
        key: &Path,
        body: impl AsyncFnOnce(&FsPath, u64) -> std::io::Result<T>,
    ) -> Option<T> {
        let (path, size, used) = self.on_disk(key)?;
        match body(&path, size).await {
            Ok(read) => {
                crate::metrics::cache(true);
                Some(read)
            }
            Err(e) => {
                tracing::warn!(%key, error = %e, "a copy kept on disk could not be read");
                let gone = key.to_string();
                self.on_cache(move |disk| disk.forget_if(&gone, used)).await;
                None
            }
        }
    }

    /// Keep `key`, `size` bytes, in the disk cache, as `fetching` claimed
    /// it: `bytes` when the caller has them, or fetched in the background.
    /// Nothing is fetched when it is too large, the disk has no room above
    /// the cache's floor, or too many fetches are under way; a later miss
    /// tries again.
    pub(super) fn fill(&self, fetching: Fetching, key: &Path, size: u64, bytes: Option<Bytes>) {
        let disk = fetching.0.clone();
        if !disk.admits(size) || !disk.has_room(size) {
            return;
        }
        let permit = match bytes {
            Some(_) => None,
            None => match self.fetches.clone().try_acquire_owned() {
                Ok(permit) => Some(permit),
                Err(_) => return,
            },
        };
        let (inner, key) = (self.inner.clone(), key.clone());
        tokio::spawn(async move {
            let _permit = permit;
            let _fetching = fetching;
            let aside = disk.aside();
            let written = async {
                use tokio::io::AsyncWriteExt as _;
                let mut file = tokio::fs::File::create(&aside).await?;
                let len = match bytes {
                    Some(bytes) => {
                        file.write_all(&bytes).await?;
                        bytes.len() as u64
                    }
                    None => {
                        let mut stream = inner.get(&key).await?.into_stream();
                        let mut len = 0u64;
                        while let Some(chunk) = stream.next().await {
                            let chunk = chunk?;
                            len += chunk.len() as u64;
                            file.write_all(&chunk).await?;
                        }
                        len
                    }
                };
                file.flush().await?;
                file.sync_all().await?;
                Ok::<_, anyhow::Error>(len)
            }
            .await;
            match written {
                Ok(len) => {
                    let (disk, at) = (disk.clone(), key.to_string());
                    let kept =
                        tokio::task::spawn_blocking(move || disk.keep(&at, &aside, len, true))
                            .await;
                    if let Ok(Err(e)) = kept {
                        tracing::warn!(%key, error = %e, "keeping a copy on disk failed");
                    }
                }
                Err(e) => {
                    let _ = tokio::fs::remove_file(&aside).await;
                    tracing::warn!(%key, error = %e, "fetching a copy to keep on disk failed");
                }
            }
        });
    }

    /// Warm the disk cache with `key`, `size` bytes, in the background: a
    /// copy a worker put straight into the bucket, which its owner looks at
    /// next.
    pub fn warm(&self, key: &Path, size: u64) {
        if let Some(fetching) = self.claim(key) {
            self.fill(fetching, key, size, None);
        }
    }
}

/// Whether `key` is worth keeping on disk: not a file as it arrived, which is
/// read about once, nor a copy on its way into place.
pub(super) fn cacheable(key: &Path) -> bool {
    !["f/", "work/"]
        .iter()
        .any(|prefix| key.as_ref().starts_with(prefix))
}

/// A fetch into the disk cache, claimed: ended however what holds it ends,
/// a panic included.
pub(super) struct Fetching(Arc<crate::disk::Disk>, String);

impl Drop for Fetching {
    fn drop(&mut self) {
        self.0.done(&self.1);
    }
}

fn io_error(e: std::io::Error) -> object_store::Error {
    object_store::Error::Generic {
        store: "disk cache",
        source: Box::new(e),
    }
}

/// `range` of the file at `path`, streamed.
pub(super) async fn file_range(
    path: &FsPath,
    range: std::ops::Range<u64>,
) -> std::io::Result<Body> {
    use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};
    let mut file = tokio::fs::File::open(path).await?;
    if file.metadata().await?.len() < range.end {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "shorter than it was kept as",
        ));
    }
    file.seek(std::io::SeekFrom::Start(range.start)).await?;
    let size = range.end - range.start;
    let stream = futures_util::stream::unfold((file, size), |(mut file, left)| async move {
        if left == 0 {
            return None;
        }
        let mut buf = vec![0u8; (1 << 20).min(left as usize)];
        match file.read(&mut buf).await {
            Ok(0) => Some((
                Err(io_error(std::io::Error::from(
                    std::io::ErrorKind::UnexpectedEof,
                ))),
                (file, 0),
            )),
            Ok(n) => {
                buf.truncate(n);
                Some((Ok(Bytes::from(buf)), (file, left - n as u64)))
            }
            Err(e) => Some((Err(io_error(e)), (file, 0))),
        }
    });
    Ok(Body::Stream {
        size,
        stream: stream.boxed(),
    })
}
