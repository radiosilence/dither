//! Uploads: chunks into a file in the state directory, then a job for a
//! worker to make into an image or a video.
//!
//! A file arrives in chunks of at most [`CHUNK`], each a request of its own,
//! so a large photo on a phone's connection never holds one request open past
//! a proxy's timeout, and a dropped connection resumes from what arrived. Once
//! every byte is in, `finish` checks what can be checked from the file's
//! first bytes (what it is, how large, and for a picture how many pixels and
//! how much memory it needs), so a file that will be refused is refused while
//! its sender waits. Then its image's row is added as processing and its file
//! handed to the queue (`jobs`), which a worker takes it from: the web
//! process decodes nothing.
//!
//! The worker records the copies as strays before it writes them (see the
//! `strays` table), and marking the image ready claims them. Copies a failure
//! or a crash strands are ones the database knows were made, which the sweep
//! removes once no row names them; it never deletes a copy merely because no
//! row names it, so a database restored from an older copy leaves newer
//! images alone.
//!
//! Finishing runs in a task of its own that the request only waits on, so a
//! client that disconnects mid-way does not stop it, and asking again joins
//! the run already going or reads how it ended.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{FutureExt as _, Stream, StreamExt};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, OwnedMutexGuard, watch};

use crate::db::{Db, NewJob, Upload};
use crate::jobs::{self, Hub};
use crate::media;
use crate::sanitize::{Kind, Source};
use crate::store::{self, Store};

use crate::media::HEAD;

/// The largest chunk a client sends. Traefik reads a request's body within
/// 60 seconds by default, so a chunk this size arrives in time on anything
/// faster than about 0.6 Mbit/s, which a phone on a poor signal still
/// manages.
pub const CHUNK: u64 = 4 << 20;
const DAY: i64 = 24 * 3600 * 1000;

/// How processing an upload ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The image, by id.
    Done(String),
    /// The file is not something dither can host; sending it again won't help.
    Rejected(String),
    /// Something on this side failed; finishing again may work.
    Failed(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ChunkError {
    /// The chunk does not start where the upload has reached.
    Conflict(u64),
    /// More bytes than the upload declared, or than the chunk said.
    TooLong,
    /// The disk is nearly full.
    Full,
    /// The upload has already finished, failed or been cancelled.
    Ended,
    /// The body stopped short or broke off; sending the chunk again works.
    Broken(String),
    /// Saving it here failed.
    Io(String),
}

type Locks = parking_lot::Mutex<HashMap<String, Arc<Mutex<()>>>>;

pub struct Uploads {
    db: Db,
    store: Store,
    dir: PathBuf,
    /// The memory a worker may take processing: a picture that needs more
    /// is refused here.
    budget_bytes: u64,
    max_pixels: u64,
    /// The largest image: a file whose bytes are not a video is held to this
    /// whatever type it was declared as.
    max_image_bytes: u64,
    /// The largest video, when videos are taken.
    max_video_bytes: Option<u64>,
    /// Free space kept on the disks uploads write to; `None` keeps a share of
    /// each disk instead ([`store::DEFAULT_FREE_SHARE`]).
    min_free: Option<u64>,
    locks: Locks,
    running: parking_lot::Mutex<HashMap<String, watch::Receiver<Option<Outcome>>>>,
    pub jobs: Arc<Hub>,
}

/// An upload's lock, held until this drops. A lock lives in the map only
/// while someone holds or waits for it.
struct Held<'a> {
    guard: Option<OwnedMutexGuard<()>>,
    lock: Arc<Mutex<()>>,
    id: &'a str,
    locks: &'a Locks,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.guard.take();
        let mut locks = self.locks.lock();
        // The map's reference and this one: nobody else holds or waits.
        if Arc::strong_count(&self.lock) == 2 {
            locks.remove(self.id);
        }
    }
}

impl Uploads {
    /// Uploads as `config` sets them, handing jobs to `jobs`.
    pub fn new(
        db: Db,
        store: Store,
        config: &crate::config::Config,
        jobs: Arc<Hub>,
    ) -> std::io::Result<Self> {
        let dir = config.state_dir.join("incoming");
        std::fs::create_dir_all(&dir)?;
        Ok(Self {
            db,
            store,
            dir,
            jobs,
            budget_bytes: config.process_memory,
            max_pixels: config.max_pixels,
            max_image_bytes: config.max_upload_bytes,
            max_video_bytes: config.max_video_bytes(),
            min_free: config.min_free_bytes,
            locks: Default::default(),
            running: Default::default(),
        })
    }

    /// The largest video taken now: `None` when the configuration takes
    /// none, or the worker cannot make them.
    pub fn max_video_bytes(&self) -> Option<u64> {
        self.max_video_bytes.filter(|_| self.jobs.takes_videos())
    }

    /// Where an upload's bytes collect. Callers pass ids checked by
    /// [`crate::id::valid`], so this cannot name anything outside the
    /// directory.
    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    async fn lock<'a>(&'a self, id: &'a str) -> Held<'a> {
        let lock = self.locks.lock().entry(id.to_string()).or_default().clone();
        Held {
            guard: Some(lock.clone().lock_owned().await),
            lock,
            id,
            locks: &self.locks,
        }
    }

    /// Whether `needed` more bytes fit with room to spare on the disk the
    /// chunks land on. It keeps `min_free`, or by default a share of its
    /// size: the kubelet starts evicting at 10% free, and the machine's
    /// other services share the disk.
    pub fn room_for(&self, needed: u64) -> bool {
        let fits = || store::room(&self.dir, self.min_free).is_none_or(|room| room >= needed);
        // A disk cache beside the uploads gives back what it must first:
        // rare, so done here, on the caller's thread.
        fits() || {
            self.store.yield_room(needed, self.min_free);
            fits()
        }
    }

    /// Append a chunk that starts at `start` and is `len` bytes long. Returns
    /// how much of the file has arrived.
    pub async fn append<S, E>(
        &self,
        upload: &Upload,
        start: u64,
        len: u64,
        body: S,
    ) -> Result<u64, ChunkError>
    where
        S: Stream<Item = Result<Bytes, E>> + Unpin,
        E: std::fmt::Display,
    {
        let _held = self.lock(&upload.id).await;
        // Read again under the lock: a retry, or a cancel, may have landed
        // meanwhile.
        let current = self
            .db
            .upload(&upload.id)
            .await
            .map_err(|e| ChunkError::Io(e.to_string()))?
            .ok_or(ChunkError::Ended)?;
        if current.image.is_some() || current.error.is_some() {
            return Err(ChunkError::Ended);
        }
        if start != current.received {
            return Err(ChunkError::Conflict(current.received));
        }
        if start + len > current.size || len > CHUNK {
            return Err(ChunkError::TooLong);
        }
        if !self.room_for(current.size - start) {
            return Err(ChunkError::Full);
        }
        let path = self.file(&upload.id);
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .await
            .map_err(|e| ChunkError::Io(e.to_string()))?;
        // The database counts what arrived and the file holds it. A file short
        // of the count (a disk restored without it, or a crash before the
        // bytes reached it) resumes from what it holds, rather than the gap
        // being filled with zeros.
        let held = file
            .metadata()
            .await
            .map_err(|e| ChunkError::Io(e.to_string()))?
            .len();
        if held < start {
            self.db
                .set_received(&upload.owner, &upload.id, held)
                .await
                .map_err(|e| ChunkError::Io(e.to_string()))?;
            return Err(ChunkError::Conflict(held));
        }
        // Whatever a broken earlier attempt left past the recorded length goes.
        file.set_len(start)
            .await
            .map_err(|e| ChunkError::Io(e.to_string()))?;
        let mut file = tokio::io::BufWriter::new({
            let mut f = file;
            tokio::io::AsyncSeekExt::seek(&mut f, std::io::SeekFrom::Start(start))
                .await
                .map_err(|e| ChunkError::Io(e.to_string()))?;
            f
        });
        let mut written = 0u64;
        let mut body = body;
        while let Some(frame) = body.next().await {
            let frame = frame.map_err(|e| ChunkError::Broken(e.to_string()))?;
            written += frame.len() as u64;
            if written > len {
                return Err(ChunkError::TooLong);
            }
            file.write_all(&frame)
                .await
                .map_err(|e| ChunkError::Io(e.to_string()))?;
        }
        if written != len {
            return Err(ChunkError::Broken(format!(
                "the chunk ended after {written} of {len} bytes"
            )));
        }
        file.flush()
            .await
            .map_err(|e| ChunkError::Io(e.to_string()))?;
        let received = start + written;
        let recorded = self
            .db
            .set_received(&upload.owner, &upload.id, received)
            .await
            .map_err(|e| ChunkError::Io(e.to_string()))?;
        if !recorded {
            return Err(ChunkError::Ended);
        }
        Ok(received)
    }

    /// Process a complete upload, or join the run already going, or read how
    /// it ended.
    pub async fn finish(self: &Arc<Self>, upload: Upload) -> Outcome {
        if let Some(image) = upload.image {
            return Outcome::Done(image);
        }
        if let Some(error) = upload.error {
            return Outcome::Rejected(error);
        }
        let mut rx = {
            let mut running = self.running.lock();
            match running.get(&upload.id) {
                Some(rx) => rx.clone(),
                None => {
                    let (tx, rx) = watch::channel(None);
                    running.insert(upload.id.clone(), rx.clone());
                    let this = self.clone();
                    tokio::spawn(async move {
                        let id = upload.id.clone();
                        // A panic still ends the run: left in `running`, the
                        // upload could never be finished again, and every
                        // shutdown would wait out the drain for it.
                        let outcome = std::panic::AssertUnwindSafe(this.process(upload))
                            .catch_unwind()
                            .await
                            .unwrap_or_else(|_| {
                                tracing::error!(upload = %id, "processing panicked");
                                Outcome::Failed(
                                    "the image could not be processed; try again".into(),
                                )
                            });
                        this.running.lock().remove(&id);
                        let _ = tx.send(Some(outcome));
                    });
                    rx
                }
            }
        };
        match rx.wait_for(Option::is_some).await {
            Ok(outcome) => outcome.clone().expect("waited for an outcome"),
            Err(_) => Outcome::Failed("processing stopped; try again".into()),
        }
    }

    async fn reject(&self, upload: &Upload, why: String) -> Outcome {
        crate::metrics::rejected();
        let _ = tokio::fs::remove_file(self.file(&upload.id)).await;
        if let Err(e) = self.db.fail_upload(&upload.owner, &upload.id, &why).await {
            tracing::warn!(error = %e, "could not record a rejected upload");
        }
        tracing::info!(upload = %upload.id, reason = %why, "upload refused");
        Outcome::Rejected(why)
    }

    /// The file is not what the database counts: count again from the file,
    /// so the client sends the rest.
    async fn recount(&self, upload: &Upload) -> Outcome {
        let _held = self.lock(&upload.id).await;
        let held = tokio::fs::metadata(self.file(&upload.id))
            .await
            .map_or(0, |m| m.len())
            .min(upload.size);
        if let Err(e) = self.db.set_received(&upload.owner, &upload.id, held).await {
            tracing::warn!(upload = %upload.id, error = %e, "recounting an upload failed");
        }
        Outcome::Failed("the upload is incomplete; send it again".into())
    }

    async fn process(&self, upload: Upload) -> Outcome {
        // Read again: a run that finished first, or a cancel, may have ended
        // it since this request read it.
        match self.db.upload(&upload.id).await {
            Ok(Some(u)) => {
                if let Some(image) = u.image {
                    return Outcome::Done(image);
                }
                if let Some(error) = u.error {
                    return Outcome::Rejected(error);
                }
            }
            Ok(None) => return Outcome::Rejected("its album was deleted while it uploaded".into()),
            Err(_) => return Outcome::Failed("the image could not be saved; try again".into()),
        }
        let path = self.file(&upload.id);
        // What can be judged from the first bytes is judged before the
        // sender is told it worked.
        let head = match media::read_head(&path, HEAD).await {
            Ok(head) if (head.len() as u64) >= upload.size.min(HEAD) => head,
            _ => return self.recount(&upload).await,
        };
        // Whole, as the database counts it: a tail that never reached the
        // disk is sent again rather than queued short.
        match tokio::fs::metadata(&path).await {
            Ok(m) if m.len() == upload.size => {}
            _ => return self.recount(&upload).await,
        }
        let video = crate::sanitize::sniff_video(&head).is_some();
        let (kind, tiff) = if video {
            let Some(max) = self.max_video_bytes() else {
                return self
                    .reject(&upload, "this server doesn't take videos".into())
                    .await;
            };
            if upload.size > max {
                let why = format!(
                    "{} is over the {} limit for a video",
                    crate::web::human(upload.size),
                    crate::web::human(max)
                );
                return self.reject(&upload, why).await;
            }
            (Kind::Mp4, false)
        } else {
            // Begun as a video, perhaps, but not one: held to the image limit.
            if upload.size > self.max_image_bytes {
                let why = format!(
                    "{} is over the {} limit for an image",
                    crate::web::human(upload.size),
                    crate::web::human(self.max_image_bytes)
                );
                return self.reject(&upload, why).await;
            }
            // A header that runs past the first bytes is the worker's to size
            // from the whole file: the web process reads no more than this.
            let cost = match media::cost(&head, upload.size, self.max_pixels) {
                Ok(cost) => cost,
                Err(media::Reject::Broken(_)) if (head.len() as u64) < upload.size => 0,
                Err(reject) => return self.reject(&upload, reject.to_string()).await,
            };
            if cost > self.budget_bytes {
                let why = format!(
                    "the image needs about {} of memory to process, and this server allows {}",
                    crate::web::human(cost),
                    crate::web::human(self.budget_bytes)
                );
                return self.reject(&upload, why).await;
            }
            match crate::sanitize::sniff(&head) {
                Ok(source) => (source.kind(), source == Source::Tiff),
                Err(why) => return self.reject(&upload, why.into()).await,
            }
        };
        // The upload goes to the store, where whichever worker takes it
        // fetches it: nothing is made of it on this machine.
        let id = crate::id::new();
        let queued = jobs::queued(&id, tiff);
        // A TIFF waits where it is kept, which only the record of a stray
        // clears should this stop before its image is recorded.
        if tiff && let Err(e) = self.db.add_stray(&id).await {
            tracing::error!(upload = %upload.id, error = %e, "queueing an upload failed");
            return Outcome::Failed("the upload could not be saved; try again".into());
        }
        if let Err(e) = self.store.put_file(&queued, &path).await {
            tracing::error!(upload = %upload.id, error = %e, "queueing an upload failed");
            return Outcome::Failed("the upload could not be saved; try again".into());
        }
        let job = NewJob {
            id: id.clone(),
            kind,
            bytes: upload.size,
            tiff,
        };
        // Not recorded: the stored copy goes, and the file stays to try again.
        let put_back = || async {
            let _ = self.store.delete(&queued).await;
        };
        // Heard from before the job can end.
        let ends = self.jobs.ends();
        match self.db.begin_job(&upload.owner, &upload.id, job).await {
            Ok(true) => {
                let _ = tokio::fs::remove_file(&path).await;
                tracing::info!(job = %id, bytes = upload.size, video, "queued");
                self.jobs.wake();
                // A picture takes seconds: its sender hears how it went, as
                // they would were it made here. A video is processing.
                if !video && self.jobs.takes_pictures() {
                    return self.picture_ended(&upload, id, ends).await;
                }
                Outcome::Done(id)
            }
            // Ended another way first: cancelled, or its album deleted.
            Ok(false) => {
                let _ = self.store.delete(&queued).await;
                let _ = tokio::fs::remove_file(&path).await;
                let why = match self.db.upload(&upload.id).await {
                    Ok(Some(u)) => u.error.unwrap_or_else(|| "it ended another way".into()),
                    _ => "its album was deleted while it uploaded".into(),
                };
                Outcome::Rejected(why)
            }
            Err(e) => {
                tracing::error!(upload = %upload.id, error = %e, "recording an upload failed");
                put_back().await;
                Outcome::Failed("the upload could not be saved; try again".into())
            }
        }
    }

    /// How a queued picture ended, waiting a while for the worker: made, or
    /// refused with why, in which case it leaves the album as a refused
    /// upload always has. Still being made when the wait is up, it is done
    /// as far as its sender is concerned, and its album shows the rest.
    async fn picture_ended(
        &self,
        upload: &Upload,
        id: String,
        ends: tokio::sync::broadcast::Receiver<(String, bool)>,
    ) -> Outcome {
        if Hub::ended(ends, &id, Duration::from_secs(30)).await != Some(false) {
            return Outcome::Done(id);
        }
        let why = match self.db.image(&id).await {
            Ok(Some((image, _))) => image
                .failure
                .unwrap_or(jobs::Failure::Other)
                .reason()
                .to_string(),
            _ => return Outcome::Done(id),
        };
        if let Ok(gone) = self.db.delete_images(&upload.owner, vec![id.clone()]).await {
            store::discard(&self.store, &self.db, gone).await;
        }
        if let Err(e) = self.db.refuse_upload(&upload.owner, &upload.id, &why).await {
            tracing::warn!(upload = %upload.id, error = %e, "recording a refused upload failed");
        }
        Outcome::Rejected(why)
    }

    /// Wait, up to `limit`, for processing in progress to finish.
    pub async fn drain(&self, limit: Duration) {
        let deadline = Instant::now() + limit;
        while !self.running.lock().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Give up on an upload that has not finished.
    pub async fn cancel(&self, upload: &Upload) -> crate::db::Result<()> {
        let _held = self.lock(&upload.id).await;
        let _ = tokio::fs::remove_file(self.file(&upload.id)).await;
        self.db
            .fail_upload(&upload.owner, &upload.id, "cancelled")
            .await
    }

    /// Tidy up: uploads abandoned for a day, files no upload names, and
    /// stored copies recorded as strays an hour ago that no image claimed (a
    /// crash between storing and recording, or a delete whose copies
    /// outlived it).
    pub async fn sweep(&self) {
        self.sweep_older_than(Duration::from_secs(3600)).await;
    }

    /// [`sweep`](Self::sweep), taking strays older than `age`: younger ones
    /// may belong to an upload about to record them.
    async fn sweep_older_than(&self, age: Duration) {
        match self.db.sweep_uploads(crate::db::now() - DAY).await {
            Ok(ids) => {
                for id in &ids {
                    let _ = tokio::fs::remove_file(self.file(id)).await;
                }
                if !ids.is_empty() {
                    tracing::info!(count = ids.len(), "swept abandoned uploads");
                }
            }
            Err(e) => tracing::warn!(error = %e, "sweeping uploads failed"),
        }
        if let Ok(mut entries) = tokio::fs::read_dir(&self.dir).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let name = entry.file_name().to_string_lossy().into_owned();
                let stale = entry
                    .metadata()
                    .await
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > Duration::from_secs(24 * 3600));
                if stale && matches!(self.db.upload(&name).await, Ok(None)) {
                    let _ = tokio::fs::remove_file(entry.path()).await;
                }
            }
        }
        match self
            .db
            .claim_strays(crate::db::now() - age.as_millis() as i64)
            .await
        {
            Ok(ids) => {
                if !ids.is_empty() {
                    tracing::info!(count = ids.len(), "removing stored copies no image claimed");
                }
                for id in ids {
                    // Claimed, so the record is gone: one the store would not
                    // delete is recorded again for the next sweep.
                    if !self.store.delete_image(&id).await
                        && let Err(e) = self.db.add_stray(&id).await
                    {
                        tracing::warn!(image = %id, error = %e, "recording stored copies again failed");
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "sweeping stored copies failed"),
        }
        self.jobs.sweep().await;
    }
}

#[cfg(test)]
mod tests;
