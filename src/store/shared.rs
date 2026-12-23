//! Reading an object whole: from memory, or by one request for all those that
//! ask for it at once.

use std::sync::Arc;

use bytes::Bytes;
use object_store::ObjectStoreExt as _;
use object_store::path::Path;

use super::kept::{cacheable, file_range};
use super::{Body, CACHE_ITEM_MAX, Store};

pub(super) type Reading = tokio::sync::watch::Receiver<Option<Fetched>>;

/// What the one read of a key not in memory came to, for the requests that
/// waited on it.
#[derive(Clone)]
pub(super) enum Fetched {
    Kept(Bytes),
    Missing,
    /// Too large to keep: each waiter reads it for itself.
    Large,
    Failed(Arc<str>),
}

/// The request reading a key for the rest. The key is free again when it
/// is dropped, finished or not, unless a write freed it first.
struct Leading<'a> {
    reading: &'a parking_lot::Mutex<std::collections::HashMap<Path, Reading>>,
    key: Path,
    tell: tokio::sync::watch::Sender<Option<Fetched>>,
}

impl Leading<'_> {
    fn tell(&self, fetched: Fetched) {
        self.tell.send_replace(Some(fetched));
    }

    /// Whether no write to the key has happened since this read began: a
    /// write frees the key, so what this read found is not kept.
    fn current(&self) -> bool {
        self.reading
            .lock()
            .get(&self.key)
            .is_some_and(|r| r.same_channel(&self.tell.subscribe()))
    }
}

impl Drop for Leading<'_> {
    fn drop(&mut self) {
        let mut reading = self.reading.lock();
        if reading
            .get(&self.key)
            .is_some_and(|r| r.same_channel(&self.tell.subscribe()))
        {
            reading.remove(&self.key);
        }
    }
}

impl Store {
    /// `key` is being written: gone from memory, and free for a new read
    /// rather than one begun before the write.
    pub(super) fn forget(&self, key: &Path) {
        self.reading.lock().remove(key);
        self.cache.remove(key);
    }

    /// The object, or `None` when there is none.
    ///
    /// Of the requests for a key in neither cache, one reads the store and
    /// the rest wait for it, then share its outcome: the object, its absence
    /// or the error. If that request goes away first, a waiter reads in its
    /// place. An object too large to keep is read by each waiter once the
    /// first finds it so. A write to the key frees it, so a request after the
    /// write reads afresh.
    pub async fn get(&self, key: &Path) -> object_store::Result<Option<Body>> {
        if let Some(hit) = self.cache.get(key) {
            crate::metrics::cache(true);
            return Ok(Some(Body::Bytes(hit)));
        }
        let kept = self
            .read_kept(key, async |path, size| {
                if size <= CACHE_ITEM_MAX {
                    let bytes = Bytes::from(tokio::fs::read(path).await?);
                    if bytes.len() as u64 != size {
                        return Err(std::io::Error::other("its length changed"));
                    }
                    self.cache.insert(key.clone(), bytes.clone());
                    return Ok(Body::Bytes(bytes));
                }
                file_range(path, 0..size).await
            })
            .await;
        if let Some(body) = kept {
            return Ok(Some(body));
        }
        loop {
            let waiting = {
                let mut reading = self.reading.lock();
                match reading.get(key) {
                    Some(waiting) => Err(waiting.clone()),
                    None => {
                        let (tell, waiting) = tokio::sync::watch::channel(None);
                        reading.insert(key.clone(), waiting);
                        Ok(Leading {
                            reading: &self.reading,
                            key: key.clone(),
                            tell,
                        })
                    }
                }
            };
            let mut waiting = match waiting {
                Ok(leading) => return self.fetch(key, Some(leading)).await,
                Err(waiting) => waiting,
            };
            // `None` when the request reading it went away: one of those
            // waiting takes its place.
            let fetched = waiting
                .wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|f| f.clone());
            return match fetched {
                Some(Fetched::Kept(bytes)) => {
                    crate::metrics::cache(true);
                    Ok(Some(Body::Bytes(bytes)))
                }
                Some(Fetched::Missing) => Ok(None),
                Some(Fetched::Failed(e)) => Err(object_store::Error::Generic {
                    store: "dither",
                    source: e.to_string().into(),
                }),
                Some(Fetched::Large) => self.fetch(key, None).await,
                None => continue,
            };
        }
    }

    /// `key` read from the store, kept in memory when it is small enough,
    /// and told to the requests waiting on `leading`.
    async fn fetch(
        &self,
        key: &Path,
        leading: Option<Leading<'_>>,
    ) -> object_store::Result<Option<Body>> {
        let tell = |fetched| {
            if let Some(leading) = &leading {
                leading.tell(fetched);
            }
        };
        if cacheable(key) {
            crate::metrics::cache(false);
        }
        let fetching = self.claim(key);
        let result = match self.inner.get(key).await {
            Ok(r) => r,
            Err(object_store::Error::NotFound { .. }) => {
                tell(Fetched::Missing);
                return Ok(None);
            }
            Err(e) => {
                tell(Fetched::Failed(e.to_string().into()));
                return Err(e);
            }
        };
        let size = result.meta.size;
        if size <= CACHE_ITEM_MAX {
            let bytes = match result.bytes().await {
                Ok(bytes) => bytes,
                Err(e) => {
                    tell(Fetched::Failed(e.to_string().into()));
                    return Err(e);
                }
            };
            // What a write overtook is served to those who asked before it,
            // and not kept for those after.
            if leading.as_ref().is_none_or(Leading::current) {
                self.cache.insert(key.clone(), bytes.clone());
            }
            tell(Fetched::Kept(bytes.clone()));
            if let Some(fetching) = fetching {
                self.fill(fetching, key, size, Some(bytes.clone()));
            }
            Ok(Some(Body::Bytes(bytes)))
        } else {
            tell(Fetched::Large);
            if let Some(fetching) = fetching {
                self.fill(fetching, key, size, None);
            }
            Ok(Some(Body::Stream {
                size,
                stream: result.into_stream(),
            }))
        }
    }
}
