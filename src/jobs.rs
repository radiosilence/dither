//! The processing queue, as the web process keeps it, and what it and a
//! worker say to each other.
//!
//! A file that arrives is kept, and its photo has a job: a row in `jobs`, to
//! read what the photo's files say and make the pictures shown of it.
//! Workers (`dither worker`, `worker.rs`) may run anywhere: beside the web
//! process, or on other machines. They reach the web process over its worker
//! API (`web::work`) and nothing else, so the database and the store have one
//! owner, and any number of workers pull from one queue.
//!
//! A worker asks for a job and is held until one is waiting. Its claim is a
//! lease on the row, renewed while it works; a worker that stops renewing
//! loses the job to the next to ask. It fetches the files, reports its
//! progress (each report renews the lease, and is answered with whether to
//! carry on), sends what it made, and says how the job ended, which the web
//! process records: made, refused, failed for good, or put back for later.
//! The database is the record: whatever is lost in between, the rows still
//! say what is waiting, being made, made or failed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{Notify, broadcast};

use crate::db::{Db, Held, Made};
use crate::details::Details;
use crate::store::{self, RECIPE, Store};
use crate::topics::Topic;

/// Why a job failed, as its row records it: keys the pages word.
pub const FAILED_UNREADABLE: &str = "unreadable";
pub const FAILED_TOO_LONG: &str = "too-long";
pub const FAILED_TOO_LARGE: &str = "too-large";
/// A video, and no worker that can make videos.
pub const FAILED_UNSUPPORTED: &str = "unsupported";
/// No worker was there to make it.
pub const FAILED_UNATTENDED: &str = "unattended";
pub const FAILED: &str = "failed";

/// Why a job failed, as its row holds it (by its key) and the pages word it.
/// A worker sends the key; one this side does not know reads as `Other`, so
/// what a worker sends never reaches a page or the API as it came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Unreadable,
    TooLong,
    TooLarge,
    Unsupported,
    /// No worker that makes its kind came for it.
    Unattended,
    /// Anything else: the worker failed, not the file.
    Other,
}

impl Failure {
    /// The failure `key` records.
    pub fn of(key: &str) -> Self {
        match key {
            FAILED_UNREADABLE => Failure::Unreadable,
            FAILED_TOO_LONG => Failure::TooLong,
            FAILED_TOO_LARGE => Failure::TooLarge,
            FAILED_UNSUPPORTED => Failure::Unsupported,
            FAILED_UNATTENDED => Failure::Unattended,
            _ => Failure::Other,
        }
    }

    /// Its key, as the row and the app's JSON name it: one of the `FAILED_*`.
    pub fn key(self) -> &'static str {
        match self {
            Failure::Unreadable => FAILED_UNREADABLE,
            Failure::TooLong => FAILED_TOO_LONG,
            Failure::TooLarge => FAILED_TOO_LARGE,
            Failure::Unsupported => FAILED_UNSUPPORTED,
            Failure::Unattended => FAILED_UNATTENDED,
            Failure::Other => FAILED,
        }
    }

    /// The file was at fault, rather than this side.
    pub fn refused(self) -> bool {
        !matches!(self, Failure::Other | Failure::Unattended)
    }
}

impl rusqlite::types::ToSql for Failure {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok(self.key().into())
    }
}

impl rusqlite::types::FromSql for Failure {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        value.as_str().map(Failure::of)
    }
}

/// How long a claim lasts unrenewed. A worker renews it well within this.
pub const LEASE: Duration = Duration::from_secs(60);
/// How long a worker's request for a job is held when none is waiting.
pub const POLL: Duration = Duration::from_secs(25);
/// Claims before a job that keeps failing on this side is marked failed.
const ATTEMPTS: u32 = 3;
/// How long a worker counts as there since it last asked for anything:
/// longer than it is ever held waiting for a job.
const ALIVE: Duration = Duration::from_secs(60);
/// How long jobs wait with no worker there to make them before they fail:
/// longer than a worker takes to restart, or its machine to.
pub const UNATTENDED: Duration = Duration::from_secs(600);
/// How long a job's progress stands with no word of it: longer than any step
/// of a transcode between reports.
const STALE: Duration = Duration::from_secs(300);

/// Where a worker works on its jobs.
pub fn dir(state_dir: &Path) -> PathBuf {
    state_dir.join("jobs")
}

/// Where a worker works on job `id`.
pub fn work(state_dir: &Path, id: &str) -> PathBuf {
    dir(state_dir).join(format!("{id}.work"))
}

/// Where worker `name` puts job `id`'s copy of `variant` before it is moved
/// into place.
fn aside(id: &str, name: &str, variant: store::Variant) -> object_store::path::Path {
    object_store::path::Path::from(format!("work/{id}/{name}/{}", variant.name()))
}

/// How long a signed URL a worker is given lasts: longer than any one fetch
/// or put of a job's files takes.
const SIGNED: Duration = Duration::from_secs(3600);

/// A job, as a worker is given it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Job {
    pub id: String,
    pub video: bool,
    /// A video to keep as recorded rather than convert.
    pub as_recorded: bool,
    /// The web process's limits, which a worker holds the job to.
    pub max_pixels: u64,
    pub max_seconds: u64,
    /// The file to make the photo's pictures of.
    pub shown: String,
    /// All of the photo's, each read for what it says.
    pub files: Vec<Source>,
}

/// A file a worker reads.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Source {
    pub id: String,
    pub format: crate::format::Format,
    pub bytes: u64,
    /// A signed URL to fetch it from the store directly; without one, the
    /// worker API serves it.
    #[serde(default)]
    pub url: Option<String>,
}

/// How a job ended, as its worker says.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    /// Made, and its copies sent.
    Made { made: Made },
    /// The file is at fault: failed at once, with a `FAILED_*` key and what
    /// to log. What its files say of it may be known all the same.
    Refused {
        key: String,
        detail: String,
        #[serde(default)]
        details: Box<Details>,
    },
    /// Something on the worker's side failed: tried again later, up to a
    /// point.
    Failed { why: String },
    /// Stopped: deleted while it was made, or the claim was lost.
    Stopped,
}

/// What a worker can take now, when it asks for a job.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Want {
    pub pictures: bool,
    pub videos: bool,
    /// What it makes at all, whether or not it has room now.
    pub makes_pictures: bool,
    pub makes_videos: bool,
    /// The jobs it is making now, which it is not offered again.
    #[serde(default)]
    pub making: Vec<String>,
}

/// What became of a copy a worker said it put in the store.
#[derive(Debug, PartialEq, Eq)]
pub enum Placed {
    Yes,
    /// The job is not the worker's.
    NotYours,
    /// The store holds this many bytes of it (none at all with `None`), not
    /// what the worker said.
    Short(Option<u64>),
}

/// A job's progress, for the app's feed.
#[derive(Debug, Clone)]
pub struct Tick {
    pub library: Arc<str>,
    pub photo: String,
    /// Thousandths.
    pub done: u16,
}

/// A worker as last heard from.
#[derive(Clone, Copy)]
struct Seen {
    at: Instant,
    pictures: bool,
    videos: bool,
}

/// The last word of a photo's progress: how far along, and when it came.
struct Report {
    done: u16,
    at: Instant,
}

/// The web process's side of the queue.
pub struct Hub {
    db: Db,
    store: Store,
    max_pixels: u64,
    max_seconds: u64,
    /// The last word of each photo's progress.
    progress: parking_lot::Mutex<HashMap<String, Report>>,
    ticks: broadcast::Sender<Tick>,
    /// Each photo as its job ends, and whether it was made.
    ended: broadcast::Sender<(String, bool)>,
    /// Workers waiting for a job hear one may be.
    waiting: Notify,
    /// Each worker heard from: when, and what it makes.
    workers: parking_lot::Mutex<HashMap<String, Seen>>,
    /// When a worker that makes pictures, and one that makes videos, was last
    /// heard from, or this process started.
    attended: parking_lot::Mutex<[Instant; 2]>,
}

fn now() -> i64 {
    crate::db::now()
}

fn until() -> i64 {
    now() + LEASE.as_millis() as i64
}

impl Hub {
    pub fn new(db: Db, store: Store, config: &crate::config::Config) -> std::io::Result<Self> {
        Ok(Self {
            db,
            store,
            max_pixels: config.max_pixels,
            max_seconds: config.video.max_seconds,
            progress: Default::default(),
            ticks: broadcast::channel(1024).0,
            ended: broadcast::channel(1024).0,
            waiting: Notify::new(),
            workers: Default::default(),
            attended: parking_lot::Mutex::new([Instant::now(); 2]),
        })
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    /// Worker `name` was heard from, saying what it makes when it asks for
    /// a job.
    fn heard(&self, name: &str, makes: Option<(bool, bool)>) {
        let mut workers = self.workers.lock();
        workers.retain(|_, seen| seen.at.elapsed() < ALIVE);
        // One not heard asking since this process started (busy since) is
        // counted once it asks, rather than as making nothing.
        let Some((pictures, videos)) =
            makes.or_else(|| workers.get(name).map(|s| (s.pictures, s.videos)))
        else {
            // What it makes is not known, so nothing is failed for want of it.
            *self.attended.lock() = [Instant::now(); 2];
            return;
        };
        for (at, makes) in self.attended.lock().iter_mut().zip([pictures, videos]) {
            if makes {
                *at = Instant::now();
            }
        }
        workers.insert(
            name.to_string(),
            Seen {
                at: Instant::now(),
                pictures,
                videos,
            },
        );
    }

    fn alive(&self) -> Vec<Seen> {
        self.workers
            .lock()
            .values()
            .filter(|seen| seen.at.elapsed() < ALIVE)
            .copied()
            .collect()
    }

    /// Whether a worker that makes pictures is there to take them now.
    pub fn takes_pictures(&self) -> bool {
        self.alive().iter().any(|seen| seen.pictures)
    }

    /// Whether videos can be made: taken on the configuration's word until a
    /// worker is heard from, then whether any that is makes them.
    pub fn takes_videos(&self) -> bool {
        let alive = self.alive();
        alive.is_empty() || alive.iter().any(|seen| seen.videos)
    }

    /// Wait up to `limit` for photo `id`'s job to end: whether it was made, or
    /// `None` when it has not ended by then. Ask before the job can end, as
    /// [`ends`](Self::ends) does.
    pub async fn ended(
        mut ends: broadcast::Receiver<(String, bool)>,
        id: &str,
        limit: Duration,
    ) -> Option<bool> {
        let wait = async {
            loop {
                match ends.recv().await {
                    Ok((ended, made)) if ended == id => return Some(made),
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        };
        tokio::time::timeout(limit, wait).await.ok().flatten()
    }

    /// Jobs' ends, from now.
    pub fn ends(&self) -> broadcast::Receiver<(String, bool)> {
        self.ended.subscribe()
    }

    /// A job is waiting.
    pub fn wake(&self) {
        self.waiting.notify_waiters();
    }

    /// A job for worker `name`, of a kind it wants, held up to `limit` for
    /// one to be waiting.
    pub async fn claim(
        &self,
        name: &str,
        want: Want,
        limit: Duration,
    ) -> crate::db::Result<Option<Job>> {
        self.heard(name, Some((want.makes_pictures, want.makes_videos)));
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            // Listening before looking, so a job queued in between is heard.
            let waiting = self.waiting.notified();
            tokio::pin!(waiting);
            waiting.as_mut().enable();
            // A job failed here for having killed workers leaves the next
            // to be looked for at once.
            let mut again = false;
            for video in [false, true] {
                if !(if video { want.videos } else { want.pictures }) {
                    continue;
                }
                let Some(claimed) = self.db.claim(name, video, until(), &want.making).await? else {
                    continue;
                };
                // One that has killed workers before is not tried again, and
                // one with nothing but a sidecar shows nothing.
                let refused = if claimed.attempts > ATTEMPTS {
                    let detail = format!("claimed {} times without ending", claimed.attempts - 1);
                    Some((FAILED, detail))
                } else if claimed.file.is_empty() {
                    Some((FAILED_UNREADABLE, "none of its files is a picture".into()))
                } else {
                    None
                };
                if let Some((key, detail)) = refused {
                    again = true;
                    let refused = Outcome::Refused {
                        key: key.into(),
                        detail,
                        details: Box::default(),
                    };
                    self.end(name, &claimed.id, refused, 0).await?;
                    continue;
                }
                self.moved(&claimed.library, &claimed.photo, 0);
                let mut files = Vec::with_capacity(claimed.files.len());
                for file in claimed.files {
                    let url = self
                        .store
                        .sign(axum::http::Method::GET, &store::file(&file.id), SIGNED)
                        .await
                        .map(String::from);
                    files.push(Source {
                        id: file.id,
                        format: file.format,
                        bytes: file.bytes,
                        url,
                    });
                }
                return Ok(Some(Job {
                    id: claimed.id,
                    video,
                    as_recorded: claimed.as_recorded,
                    max_pixels: self.max_pixels,
                    max_seconds: self.max_seconds,
                    shown: claimed.file,
                    files,
                }));
            }
            if again {
                continue;
            }
            tokio::select! {
                () = waiting => {}
                () = tokio::time::sleep_until(deadline) => return Ok(None),
            }
            self.heard(name, None);
        }
    }

    /// Photo `photo` of `library` is `done` thousandths made: tells the pages
    /// that show it, and the app's feed.
    fn moved(&self, library: &str, photo: &str, done: u16) {
        {
            let mut progress = self.progress.lock();
            // What no word has come of for a while (a worker stopped
            // mid-job) goes.
            progress.retain(|_, r| r.at.elapsed() < STALE);
            let at = Instant::now();
            progress.insert(photo.to_string(), Report { done, at });
        }
        self.say(library, photo, done);
    }

    fn say(&self, library: &str, photo: &str, done: u16) {
        self.db
            .topics()
            .changed([Topic::Progress(photo.to_string())]);
        let _ = self.ticks.send(Tick {
            library: library.into(),
            photo: photo.into(),
            done,
        });
    }

    /// Worker `name` still makes job `id`: its lease renewed, and `done`
    /// thousandths of it made, if it says. `None` when the job is no longer
    /// its own (deleted, or taken by another after its lease lapsed), and it
    /// should stop.
    pub async fn renew(
        &self,
        name: &str,
        id: &str,
        done: Option<u16>,
    ) -> crate::db::Result<Option<Held>> {
        self.heard(name, None);
        let held = self.db.renew(name, id, until()).await?;
        if let (Some(held), Some(done)) = (&held, done) {
            self.moved(&held.library, &held.photo, done);
        }
        Ok(held)
    }

    /// Job `id`'s copy of `variant`, from worker `name`, sent through the
    /// worker API: stored aside, then placed. False when the job is not the
    /// worker's.
    pub async fn put<E>(
        &self,
        name: &str,
        id: &str,
        variant: store::Variant,
        body: impl futures_util::Stream<Item = Result<bytes::Bytes, E>> + Unpin,
    ) -> anyhow::Result<bool>
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        if self.renew(name, id, None).await?.is_none() {
            return Ok(false);
        }
        let aside = aside(id, name, variant);
        let (bytes, _) = self.store.put_stream(&aside, body).await?;
        // Already on this machine's disk, if it caches: written as it came.
        self.place(name, id, variant, bytes, false).await
    }

    /// A signed URL for worker `name` to put job `id`'s copy of `variant`
    /// straight into the store, aside: `Ok(None)` when the store does not
    /// sign, and `Err` when the job is not the worker's.
    pub async fn put_url(
        &self,
        name: &str,
        id: &str,
        variant: store::Variant,
    ) -> anyhow::Result<Result<Option<String>, ()>> {
        if self.renew(name, id, None).await?.is_none() {
            return Ok(Err(()));
        }
        let url = self
            .store
            .sign(axum::http::Method::PUT, &aside(id, name, variant), SIGNED)
            .await;
        Ok(Ok(url.map(String::from)))
    }

    /// Worker `name` put job `id`'s copy of `variant` straight into the
    /// store, `bytes` long: placed, once the store holds that length.
    pub async fn put_done(
        &self,
        name: &str,
        id: &str,
        variant: store::Variant,
        bytes: u64,
    ) -> anyhow::Result<Placed> {
        if self.renew(name, id, None).await?.is_none() {
            return Ok(Placed::NotYours);
        }
        let held = self.store.size(&aside(id, name, variant)).await?;
        if held != Some(bytes) {
            return Ok(Placed::Short(held));
        }
        Ok(if self.place(name, id, variant, bytes, true).await? {
            Placed::Yes
        } else {
            Placed::NotYours
        })
    }

    /// Move job `id`'s copy of `variant` from where worker `name` put it
    /// into place, only if the job is still the worker's once it has
    /// arrived, so a worker that lost the job cannot replace what the one
    /// that took it stored.
    async fn place(
        &self,
        name: &str,
        id: &str,
        variant: store::Variant,
        bytes: u64,
        warm: bool,
    ) -> anyhow::Result<bool> {
        let aside = aside(id, name, variant);
        let file = self.renew(name, id, None).await?.and_then(|h| h.file);
        let Some(file) = file else {
            let _ = self.store.delete(&aside).await;
            return Ok(false);
        };
        let key = store::key(variant, &file, RECIPE);
        self.store.rename(&aside, &key).await?;
        // On this machine's disk too, if it caches and the copy did not pass
        // through it: its owner looks next.
        if warm {
            self.store.warm(&key, bytes);
        }
        Ok(true)
    }

    /// What the store holds of the copies `made` says were sent of `file`:
    /// how long the clean one is, or which is missing.
    async fn arrived(&self, file: &str, made: &Made) -> Result<u64, String> {
        let mut clean = 0;
        for variant in store::VARIANTS {
            if variant == store::Variant::Display && !made.display {
                continue;
            }
            match self.store.size(&store::key(variant, file, RECIPE)).await {
                Ok(Some(bytes)) if variant == store::Variant::Clean => clean = bytes,
                Ok(Some(_)) => {}
                Ok(None) => {
                    return Err(format!("made, but its {} never arrived", variant.name()));
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(clean)
    }

    /// Record how worker `name`'s job `id` ended, after `ms`: made, refused,
    /// put back for later, or not its to record. The photo's files stay
    /// whichever it was.
    pub async fn end(
        &self,
        name: &str,
        id: &str,
        outcome: Outcome,
        ms: u64,
    ) -> crate::db::Result<()> {
        self.heard(name, None);
        let Some(job) = self.db.renew(name, id, until()).await? else {
            // Deleted, or another worker's since this one's lease lapsed: the
            // copies are that worker's now, or strays that the sweep removes.
            self.wake();
            return Ok(());
        };
        let file = job.file.clone().unwrap_or_default();
        let arrived = match &outcome {
            Outcome::Made { made } => self.arrived(&file, made).await,
            _ => Ok(0),
        };
        let outcome = match &arrived {
            Err(why) => Outcome::Failed { why: why.clone() },
            Ok(_) => outcome,
        };
        let (recorded, failure) = match outcome {
            Outcome::Made { made } => {
                let recorded = self.db.finish_job(name, id, made).await?;
                if recorded {
                    tracing::info!(job = %id, video = job.video, ms, "made");
                }
                (recorded, None)
            }
            // Stopped while still this worker's, or tried again later, and
            // later with each attempt: it waits, rather than being shown
            // stuck part way.
            Outcome::Stopped => {
                self.back(name, id, &job, Duration::ZERO).await?;
                return Ok(());
            }
            Outcome::Failed { why } if job.attempts < ATTEMPTS => {
                tracing::warn!(job = %id, worker = %name, attempt = job.attempts, error = %why, "a job failed; it will be tried again");
                let wait = Duration::from_secs(30) * job.attempts.max(1);
                self.back(name, id, &job, wait).await?;
                return Ok(());
            }
            Outcome::Failed { why } => {
                tracing::error!(job = %id, worker = %name, error = %why, "a job failed for good");
                let failed = self.db.fail_job(name, id, Failure::Other, None).await?;
                (failed, Some(Failure::Other))
            }
            Outcome::Refused {
                key,
                detail,
                details,
            } => {
                let failure = Failure::of(&key);
                tracing::info!(job = %id, worker = %name, reason = %detail, "nothing can be made of a file");
                // None were read when the files could not be.
                let details = Some(*details).filter(|d| *d != Details::default());
                let failed = self.db.fail_job(name, id, failure, details).await?;
                (failed, Some(failure))
            }
        };
        if recorded {
            self.progress.lock().remove(&job.photo);
            // A refusal is the file's; a failure on this side is not.
            crate::metrics::processed(
                failure.is_none(),
                failure.is_some_and(Failure::refused),
                job.video,
                Duration::from_millis(ms),
                arrived.unwrap_or(0),
            );
            let _ = self.ended.send((job.photo, failure.is_none()));
        }
        // A file that came while it was made has it queued again.
        self.wake();
        Ok(())
    }

    /// Put job `id` back, to be tried again after `wait`.
    async fn back(
        &self,
        name: &str,
        id: &str,
        job: &Held,
        wait: Duration,
    ) -> crate::db::Result<()> {
        let after = now() + wait.as_millis() as i64;
        if self.db.release(name, id, after).await? {
            self.progress.lock().remove(&job.photo);
            self.say(&job.library, &job.photo, 0);
        }
        self.wake();
        Ok(())
    }

    /// Fail the jobs that have waited `limit` with no worker heard from in that
    /// time that makes their kind, so their owner is told rather than left
    /// watching them wait. A job behind others in a working queue is not one.
    pub async fn fail_unattended(&self, limit: Duration) -> crate::db::Result<()> {
        let before = now() - limit.as_millis() as i64;
        for video in [false, true] {
            let attended = || self.attended.lock()[usize::from(video)].elapsed() < limit;
            if attended() {
                continue;
            }
            for id in self.db.waiting(video, before).await? {
                // A worker that came back since makes the rest.
                if attended() {
                    break;
                }
                // Or it has come for this one already.
                let Some(photo) = self.db.fail_waiting(&id, Failure::Unattended).await? else {
                    continue;
                };
                tracing::error!(job = %id, video, "a job failed: no worker came for it");
                self.progress.lock().remove(&photo);
                crate::metrics::processed(false, false, video, Duration::ZERO, 0);
                let _ = self.ended.send((photo, false));
            }
        }
        Ok(())
    }

    /// Give back every claim worker `name` holds, for the next to take up at
    /// once: it is stopping.
    pub async fn release_all(&self, name: &str) -> crate::db::Result<()> {
        self.db.release_all(name).await?;
        self.workers.lock().remove(name);
        self.wake();
        Ok(())
    }

    /// Thousandths done of photo `id`, while a worker reports on it.
    pub fn progress(&self, id: &str) -> Option<u16> {
        self.progress
            .lock()
            .get(id)
            .filter(|r| r.at.elapsed() < STALE)
            .map(|r| r.done)
    }

    /// Every photo's progress as it moves, for the app's feed.
    pub fn ticks(&self) -> broadcast::Receiver<Tick> {
        self.ticks.subscribe()
    }

    /// Remove copies a worker put aside a day ago and never had placed.
    pub async fn sweep(&self) {
        let before = now() - 24 * 3600 * 1000;
        if let Ok(aside) = self.store.older("work/", before).await {
            for key in aside {
                let _ = self.store.delete(&key).await;
            }
        }
    }
}

#[cfg(test)]
mod tests;
