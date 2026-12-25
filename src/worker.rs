//! `dither worker`: the process that reads photos' files and makes the
//! pictures shown of them. It runs wherever
//! it reaches the web process's worker API (`web::work`), as many as there
//! are machines to spare. It holds none of the web process's secrets, and
//! neither the database nor the store's keys: it asks for a job, fetches the
//! photo's files, makes it, sends what it made and says how it ended.
//!
//! When the store signs URLs (a bucket), a file is fetched from it, and
//! what is made put into it, directly, with URLs the web process signs for
//! that job alone: a worker beside the store moves nothing across the
//! network to the web process. Otherwise (memory, in development) the worker
//! API carries the bytes.
//!
//! A job is held with a lease, renewed while the job is made; a renewal that
//! is refused means the job was deleted or taken by another worker, and this
//! one stops. Pictures are made several at a time under the memory budget,
//! sized from each one's header; videos one at a time by default, since
//! ffmpeg's memory is its own.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::{Semaphore, watch};

use crate::config::Config;
use crate::db::Made;
use crate::details::Details;
use crate::format::{Format, Task};
use crate::jobs::{self, Job, LEASE, Outcome, Source, Want};
use crate::sanitize::Container;
use crate::store::Variant;
use crate::video::{self, Tools};

/// How often a job's claim is renewed when there is no progress to report.
const RENEW: Duration = Duration::from_secs(20);
/// How often progress is reported, at most.
const REPORT: Duration = Duration::from_secs(1);
/// How long between looks for photos with no wash, once there are none: those
/// an older worker makes while this one runs.
const UNWASHED: Duration = Duration::from_secs(3600);
/// The processing budget's unit.
const MIB: u64 = 1 << 20;

/// Why a job was not made.
#[derive(Debug)]
enum Problem {
    /// The file is at fault: failed at once, with a key for why
    /// (`jobs::FAILED_*`) and what to log.
    Rejected(&'static str, String),
    /// Something on this side failed: tried again later.
    Failed(String),
    /// Deleted while it was made, or no longer this worker's.
    Stopped,
}

pub struct Worker {
    http: reqwest::Client,
    /// The web process's worker API.
    queue: String,
    token: Option<String>,
    tools: Option<Tools>,
    state_dir: PathBuf,
    /// Who holds a claim: this run of this process.
    name: String,
    budget: Arc<Semaphore>,
    budget_mib: u32,
    pictures: Arc<Semaphore>,
    videos: Arc<Semaphore>,
    /// What it makes: what it has slots for, and ffmpeg if it takes that.
    makes: Vec<Task>,
    /// The jobs being made now.
    making: parking_lot::Mutex<std::collections::HashSet<String>>,
}

/// A job being made: whether to stop, and how far along it is.
struct Making {
    stop: watch::Receiver<bool>,
    done: watch::Sender<u16>,
}

impl Making {
    /// `done` thousandths made. Never backwards: ffmpeg's time out wavers as
    /// it interleaves sound and picture.
    fn report(&self, done: u16) {
        self.done.send_if_modified(|d| {
            let ahead = done > *d;
            if ahead {
                *d = done;
            }
            ahead
        });
    }

    fn stopped(&self) -> bool {
        *self.stop.borrow()
    }
}

/// The largest JPEG in a raw that reads as one, and the memory making pictures
/// of it takes. A raw with none may be a TIFF whose first picture is one to look
/// at, as Phase One's are.
fn embedded(raw: &Bytes, max_pixels: u64) -> Option<(Bytes, u64)> {
    use crate::media;
    let jpeg = crate::raw::pictures(raw).into_iter().find_map(|picture| {
        // It ends where a JPEG says it does, wherever that is in the raw.
        let jpeg = picture.of(raw);
        media::cost(&jpeg, jpeg.len() as u64, max_pixels).ok()?;
        let jpeg = crate::sanitize::clean(crate::sanitize::Kind::Jpeg, &jpeg, 1).ok()?;
        Some(jpeg.bytes)
    });
    let jpeg = jpeg.or_else(|| media::developed_tiff(raw, max_pixels).ok())?;
    let cost = media::cost(&jpeg, jpeg.len() as u64, max_pixels).ok()?;
    Some((Bytes::from(jpeg), cost))
}

/// A wash's colours as a report carries them: none is empty.
fn colours(wash: Option<koan_kit_web::wash::Field>) -> Vec<u8> {
    wash.map_or_else(Vec::new, |field| field.as_bytes().to_vec())
}

/// What a worker sends of a job: bytes it holds, or a file it made.
enum Copy {
    Bytes(Bytes),
    File(PathBuf),
}

/// Run until a signal to stop, when the claims held are given back.
pub async fn run(config: &Config) -> anyhow::Result<()> {
    // The environment holds the worker API's token, and a process running
    // as the same user can otherwise read it from /proc: ffmpeg, the
    // worker's own child, parses untrusted files. Not dumpable, /proc keeps
    // it from them.
    #[cfg(target_os = "linux")]
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
        .map_err(|e| {
            anyhow::anyhow!("keeping the worker's memory and environment from other processes: {e}")
        })?;
    let tools = Tools::find(&config.video, config.min_free_bytes).await?;
    std::fs::create_dir_all(jobs::dir(&config.state_dir))?;
    let mib = (config.process_memory / MIB).clamp(1, u64::from(u32::MAX)) as u32;
    let worker = Arc::new(Worker {
        http: reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            // Longer than a claim is held waiting, so only a connection gone
            // quiet mid-transfer trips it.
            .read_timeout(jobs::POLL + Duration::from_secs(30))
            .tcp_keepalive(Duration::from_secs(30))
            .build()?,
        queue: config.queue_url.trim_end_matches('/').to_string(),
        token: config.worker_token.clone(),
        state_dir: config.state_dir.clone(),
        name: crate::id::new(),
        budget: Arc::new(Semaphore::new(mib as usize)),
        budget_mib: mib,
        pictures: Arc::new(Semaphore::new(config.workers.pictures)),
        videos: Arc::new(Semaphore::new(config.workers.videos)),
        makes: Task::ALL
            .into_iter()
            .filter(|task| match task {
                Task::Picture => config.workers.pictures > 0,
                Task::Heif => config.workers.pictures > 0 && tools.is_some(),
                Task::Video => {
                    let on = config.video.mode != crate::config::VideoMode::Off;
                    config.workers.videos > 0 && tools.is_some() && on
                }
            })
            .collect(),
        tools,
        making: Default::default(),
    });
    worker.tidy().await;
    tracing::info!(
        worker = %worker.name,
        queue = %worker.queue,
        pictures = config.workers.pictures,
        videos = if worker.makes(Task::Video) { config.workers.videos } else { 0 },
        "working"
    );
    let videos = async {
        if worker.makes(Task::Video) {
            worker.clone().claim_forever(true).await;
        }
        std::future::pending::<()>().await;
    };
    tokio::select! {
        () = worker.clone().claim_forever(false) => unreachable!("claims until stopped"),
        () = videos => unreachable!("claims until stopped"),
        () = worker.wash_forever() => unreachable!("looks until stopped"),
        () = crate::signal() => {}
    }
    worker.let_go().await;
    Ok(())
}

impl Worker {
    fn makes(&self, task: Task) -> bool {
        self.makes.contains(&task)
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let request = self
            .http
            .request(method, format!("{}{path}", self.queue))
            .header("x-worker", &self.name);
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    /// Give back every claim, for the next worker to take up at once.
    async fn let_go(&self) {
        let given = self
            .request(reqwest::Method::POST, "/work/release")
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status);
        if let Err(e) = given {
            tracing::warn!(error = %e, "giving back claims failed; their leases will lapse");
        }
    }

    /// Ask for jobs of one kind, `video` or pictures, whenever there is a
    /// slot for one, and make each.
    async fn claim_forever(self: Arc<Self>, video: bool) {
        let slots = if video { &self.videos } else { &self.pictures };
        let (videos, pictures): (Vec<_>, Vec<_>) =
            self.makes.iter().partition(|task| **task == Task::Video);
        let now = if video { videos } else { pictures };
        let mut unreachable = false;
        loop {
            let Ok(slot) = slots.clone().acquire_owned().await else {
                return;
            };
            let want = Want {
                now: now.clone(),
                makes: self.makes.clone(),
                making: self.making.lock().iter().cloned().collect(),
            };
            let asked = self.ask(&want).await;
            if asked.is_ok() && unreachable {
                tracing::info!(queue = %self.queue, "the queue is reachable again");
                unreachable = false;
            }
            match asked {
                Ok(Some(job)) => {
                    let this = self.clone();
                    tokio::spawn(async move {
                        this.make(job).await;
                        drop(slot);
                    });
                }
                Ok(None) => {}
                Err(e) => {
                    if !unreachable {
                        tracing::warn!(queue = %self.queue, error = %e, "the queue cannot be reached; trying again");
                        unreachable = true;
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    }

    /// Make the wash of every photo that has none, one at a time behind the
    /// jobs, from its thumbnail. Two workers making the same one waste a
    /// moment and agree, so nothing is claimed.
    async fn wash_forever(&self) {
        if !self.makes(Task::Picture) {
            return std::future::pending().await;
        }
        loop {
            match self.unwashed().await {
                Ok(0) => tokio::time::sleep(UNWASHED).await,
                Ok(made) => tracing::info!(made, "made washes"),
                // A web process from before there were washes has no such
                // route, and one that is restarting none at all.
                Err(e) => {
                    tracing::debug!(error = %e, "making washes");
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            }
        }
    }

    /// Make the washes of the next few photos without one: how many.
    async fn unwashed(&self) -> anyhow::Result<usize> {
        let get = |path: String| async move {
            let response = self
                .request(reqwest::Method::GET, &path)
                .timeout(Duration::from_secs(60))
                .send()
                .await?;
            anyhow::Ok(response.error_for_status()?)
        };
        let ids: Vec<String> = get("/work/unwashed".into()).await?.json().await?;
        for id in &ids {
            // Made by another worker since: its thumbnail is no longer given.
            let Ok(thumb) = get(format!("/work/{id}/thumb")).await else {
                continue;
            };
            let thumb = thumb.bytes().await?;
            let wash = tokio::task::spawn_blocking(move || crate::media::wash_of(&thumb)).await?;
            self.request(reqwest::Method::PUT, &format!("/work/{id}/wash"))
                .body(colours(wash))
                .timeout(Duration::from_secs(60))
                .send()
                .await?
                .error_for_status()?;
        }
        Ok(ids.len())
    }

    async fn ask(&self, want: &Want) -> anyhow::Result<Option<Job>> {
        let response = self
            .request(reqwest::Method::POST, "/work/claim")
            .json(want)
            .timeout(jobs::POLL + Duration::from_secs(15))
            .send()
            .await?;
        match response.status() {
            reqwest::StatusCode::OK => Ok(Some(response.json().await?)),
            reqwest::StatusCode::NO_CONTENT => Ok(None),
            status => anyhow::bail!("the queue answered {status}"),
        }
    }

    /// Renew job `id`'s claim, saying it is `done` thousandths made: whether
    /// it is still this worker's.
    async fn renew(&self, id: &str, done: Option<u16>) -> anyhow::Result<bool> {
        let response = self
            .request(reqwest::Method::POST, &format!("/work/{id}/renew"))
            .json(&serde_json::json!({ "done": done }))
            .timeout(Duration::from_secs(15))
            .send()
            .await?;
        match response.status() {
            reqwest::StatusCode::NO_CONTENT => Ok(true),
            reqwest::StatusCode::GONE => Ok(false),
            status => anyhow::bail!("the queue answered {status}"),
        }
    }

    /// Send job `id`'s copy of `variant`: straight into the store when it
    /// signs a URL for it, otherwise through the worker API.
    async fn put(&self, id: &str, variant: Variant, copy: Copy) -> Result<(), Problem> {
        let name = variant.name();
        let fail = |e: String| Problem::Failed(format!("sending its {name}: {e}"));
        let asked = self
            .request(
                reqwest::Method::POST,
                &format!("/work/{id}/files/{name}/url"),
            )
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| fail(e.to_string()))?;
        match asked.status() {
            reqwest::StatusCode::OK => {
                #[derive(serde::Deserialize)]
                struct Signed {
                    url: String,
                }
                let Signed { url } = asked.json().await.map_err(|e| fail(e.to_string()))?;
                match self.put_signed(&url, &copy).await {
                    Ok(bytes) => match self.put_done(id, name, bytes).await {
                        Err(Problem::Failed(e)) => {
                            tracing::warn!(job = %id, error = %e, "placing what was put into the store failed; sending through the queue")
                        }
                        done => return done,
                    },
                    // A store this worker cannot reach, or that refuses the
                    // URL: the worker API takes it instead.
                    Err(e) => {
                        tracing::warn!(job = %id, error = %e, "putting into the store failed; sending through the queue")
                    }
                }
            }
            // The store does not sign: the worker API carries it.
            reqwest::StatusCode::NOT_FOUND => {}
            reqwest::StatusCode::GONE => return Err(Problem::Stopped),
            status => return Err(fail(format!("the queue answered {status}"))),
        }
        self.put_through(id, name, copy).await
    }

    /// Tell the queue job `id`'s copy `name` is in the store, `bytes` long.
    async fn put_done(&self, id: &str, name: &str, bytes: u64) -> Result<(), Problem> {
        let fail = |e: String| Problem::Failed(format!("sending its {name}: {e}"));
        let done = self
            .request(
                reqwest::Method::POST,
                &format!("/work/{id}/files/{name}/done"),
            )
            .json(&serde_json::json!({ "bytes": bytes }))
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .map_err(|e| fail(e.to_string()))?;
        match done.status() {
            reqwest::StatusCode::NO_CONTENT => Ok(()),
            reqwest::StatusCode::GONE => Err(Problem::Stopped),
            status => Err(fail(format!("the queue answered {status}"))),
        }
    }

    /// Send job `id`'s copy `name` through the worker API.
    async fn put_through(&self, id: &str, name: &str, copy: Copy) -> Result<(), Problem> {
        let fail = |e: String| Problem::Failed(format!("sending its {name}: {e}"));
        let body = match copy {
            Copy::Bytes(bytes) => reqwest::Body::from(bytes),
            Copy::File(path) => tokio::fs::File::open(&path)
                .await
                .map_err(|e| fail(e.to_string()))?
                .into(),
        };
        let response = self
            .request(reqwest::Method::PUT, &format!("/work/{id}/files/{name}"))
            .body(body)
            .send()
            .await
            .map_err(|e| fail(e.to_string()))?;
        match response.status() {
            reqwest::StatusCode::NO_CONTENT => Ok(()),
            reqwest::StatusCode::GONE => Err(Problem::Stopped),
            status => Err(fail(format!("the queue answered {status}"))),
        }
    }

    /// Put `copy` at a signed URL: its length, for the web process to check.
    async fn put_signed(&self, url: &str, copy: &Copy) -> Result<u64, String> {
        let (len, body) = match copy {
            Copy::Bytes(bytes) => (bytes.len() as u64, reqwest::Body::from(bytes.clone())),
            Copy::File(path) => {
                let file = tokio::fs::File::open(path)
                    .await
                    .map_err(|e| e.to_string())?;
                let len = file.metadata().await.map_err(|e| e.to_string())?.len();
                (len, file.into())
            }
        };
        let response = self
            .http
            .put(url)
            .header(reqwest::header::CONTENT_LENGTH, len)
            .body(body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("the store answered {}", response.status()));
        }
        Ok(len)
    }

    /// Say how job `id` ended, until the web process hears it: it may be
    /// restarting. Unheard, the job's lease lapses and another worker makes
    /// it again.
    async fn end(&self, id: &str, outcome: Outcome, ms: u64) {
        let mut body = serde_json::to_value(&outcome).expect("serialisable");
        body["ms"] = ms.into();
        for attempt in 1..=5u32 {
            let said = self
                .request(reqwest::Method::POST, &format!("/work/{id}/end"))
                .json(&body)
                .timeout(Duration::from_secs(30))
                .send()
                .await
                .and_then(reqwest::Response::error_for_status);
            match said {
                Ok(_) => return,
                Err(e) => {
                    tracing::warn!(job = %id, attempt, error = %e, "saying how a job ended failed");
                    tokio::time::sleep(Duration::from_secs(2) * attempt).await;
                }
            }
        }
    }

    /// Make a claimed job, and say how it ended.
    async fn make(self: Arc<Self>, job: Job) {
        let id = job.id.clone();
        self.making.lock().insert(id.clone());
        let started = Instant::now();
        let (stop, stopped) = watch::channel(false);
        let (done, mut reported) = watch::channel(0u16);
        // The claim is kept while the job is made: progress is reported as
        // it moves, and the lease renewed in between. One that cannot be
        // was deleted, or lapsed and taken by another, and this stops.
        let keeper = {
            let this = self.clone();
            let id = id.clone();
            tokio::spawn(async move {
                let mut renewed = Instant::now();
                loop {
                    tokio::time::sleep(REPORT).await;
                    let moved = reported.has_changed().unwrap_or(false);
                    if !moved && renewed.elapsed() < RENEW {
                        continue;
                    }
                    let done = moved.then(|| *reported.borrow_and_update());
                    match this.renew(&id, done).await {
                        Ok(true) => renewed = Instant::now(),
                        Ok(false) => break,
                        // Unrenewed for a lease's length, it may be
                        // another's by now.
                        Err(_) if renewed.elapsed() >= LEASE => break,
                        Err(e) => {
                            tracing::warn!(job = %id, error = %e, "renewing a claim failed")
                        }
                    }
                }
                let _ = stop.send(true);
            })
        };
        let making = Making {
            stop: stopped,
            done,
        };
        // A task of its own, so that a panic ends the job rather than leave
        // the claim kept and nothing made.
        let photo = {
            let this = self.clone();
            tokio::spawn(async move {
                let mut said = Details::default();
                let outcome = this.photo(&job, &making, &mut said).await;
                (outcome, said)
            })
        };
        let (outcome, said) = photo.await.unwrap_or_else(|e| {
            let failed = Problem::Failed(format!("making it: {e}"));
            (Err(failed), Details::default())
        });
        keeper.abort();
        let _ = tokio::fs::remove_dir_all(self.work(&id)).await;
        let outcome = match outcome {
            Ok(made) => Outcome::Made {
                made: Box::new(made),
            },
            Err(Problem::Rejected(key, detail)) => Outcome::Refused {
                key: key.into(),
                detail,
                details: Box::new(said),
            },
            Err(Problem::Failed(why)) => Outcome::Failed { why },
            Err(Problem::Stopped) => Outcome::Stopped,
        };
        self.end(&id, outcome, started.elapsed().as_millis() as u64)
            .await;
        self.making.lock().remove(&id);
    }

    /// Remove what a run before this one left in its scratch: it stopped
    /// mid-job, killed or out of memory, and its name died with it. Only
    /// what nothing has written to in a while, in case another worker shares
    /// the directory.
    async fn tidy(&self) {
        let Ok(mut entries) = tokio::fs::read_dir(jobs::dir(&self.state_dir)).await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if !path.extension().is_some_and(|e| e == "work") {
                continue;
            }
            let mut newest = entry.metadata().await.ok().and_then(|m| m.modified().ok());
            if let Ok(mut inside) = tokio::fs::read_dir(&path).await {
                while let Ok(Some(file)) = inside.next_entry().await {
                    let modified = file.metadata().await.ok().and_then(|m| m.modified().ok());
                    newest = newest.max(modified);
                }
            }
            let idle = newest
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > Duration::from_secs(3600));
            if idle {
                let _ = tokio::fs::remove_dir_all(&path).await;
            }
        }
    }

    /// A photo: each of its files read for what it says, which goes in
    /// `details` whatever comes of the rest, and pictures made of the one to
    /// show.
    async fn photo(
        &self,
        job: &Job,
        making: &Making,
        details: &mut Details,
    ) -> Result<Made, Problem> {
        let work = self.work(&job.id);
        let _ = tokio::fs::remove_dir_all(&work).await;
        tokio::fs::create_dir_all(&work)
            .await
            .map_err(|e| Problem::Failed(e.to_string()))?;
        let mut shown = None;
        let mut said: Vec<(u8, Details)> = Vec::new();
        for source in &job.files {
            let path = self.fetch(&job.id, source, making).await?;
            let (of, format) = (path.clone(), source.format);
            let details = tokio::task::spawn_blocking(move || Details::of(&of, format))
                .await
                .map_err(|e| Problem::Failed(e.to_string()))?;
            // An editor's word before the camera's, and the raw's before that
            // of the pictures beside it, which can have been through anything.
            let rank = match format {
                Format::Xmp => 0,
                Format::Raw => 1,
                _ => 2,
            };
            said.push((rank, details));
            if source.id == job.shown {
                shown = Some((source, path));
            }
        }
        let (source, path) =
            shown.ok_or_else(|| Problem::Failed("the job names no file to show".into()))?;
        said.sort_by_key(|(rank, _)| *rank);
        *details = said
            .into_iter()
            .map(|(_, details)| details)
            .reduce(Details::or)
            .unwrap_or_default();
        let mut made = match source.format.container() {
            Some(container) => self.video(job, container, &path, making).await?,
            None => self.picture(job, source, &path, details, making).await?,
        };
        made.details = details.clone().or(made.details);
        Ok(made)
    }

    /// One of a photo's files, fetched from the store at the URL signed for
    /// it, or through the worker API when there is none or the store cannot be
    /// reached from here, carrying on from where a fetch cut short stopped.
    async fn fetch(&self, id: &str, source: &Source, making: &Making) -> Result<PathBuf, Problem> {
        use tokio::io::AsyncWriteExt as _;
        let path = self.work(id).join(&source.id);
        let mut file = tokio::fs::File::create(&path)
            .await
            .map_err(|e| Problem::Failed(e.to_string()))?;
        let mut have = 0u64;
        let mut last = String::new();
        // A store this worker cannot reach, or that refuses the URL, is left
        // for the worker API, which always serves the file.
        let mut signed = source.url.as_deref();
        for _ in 0..5 {
            let request = match signed {
                Some(url) => self.http.get(url),
                None => self.request(
                    reqwest::Method::GET,
                    &format!("/work/{id}/source/{}", source.id),
                ),
            };
            let response = request
                .header(reqwest::header::RANGE, format!("bytes={have}-"))
                .send()
                .await;
            let mut response = match response {
                Ok(r) if r.status() == reqwest::StatusCode::GONE => return Err(Problem::Stopped),
                // Only the queue's word says the file is lost: a store
                // that has not got it may be one this worker reaches wrongly.
                Ok(r) if r.status() == reqwest::StatusCode::NOT_FOUND && signed.is_none() => {
                    return Err(Problem::Rejected(
                        jobs::FAILED,
                        "one of its files is missing from the store".into(),
                    ));
                }
                Ok(r) if r.status().is_success() => r,
                Ok(r) => {
                    last = format!(
                        "{} answered {}",
                        if signed.is_some() {
                            "the store"
                        } else {
                            "the queue"
                        },
                        r.status()
                    );
                    if signed.take().is_some() {
                        tracing::warn!(job = %id, error = %last, "fetching from the store failed; asking the queue");
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
                Err(e) => {
                    last = e.to_string();
                    if signed.take().is_some() {
                        tracing::warn!(job = %id, error = %last, "fetching from the store failed; asking the queue");
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
            };
            loop {
                if making.stopped() {
                    return Err(Problem::Stopped);
                }
                match response.chunk().await {
                    Ok(Some(chunk)) => {
                        file.write_all(&chunk)
                            .await
                            .map_err(|e| Problem::Failed(format!("keeping its file: {e}")))?;
                        have += chunk.len() as u64;
                    }
                    Ok(None) => break,
                    Err(e) => {
                        last = e.to_string();
                        break;
                    }
                }
            }
            if have >= source.bytes {
                break;
            }
        }
        file.flush()
            .await
            .map_err(|e| Problem::Failed(e.to_string()))?;
        if have != source.bytes {
            return Err(Problem::Failed(format!(
                "fetched {have} of its {} bytes: {last}",
                source.bytes
            )));
        }
        Ok(path)
    }

    /// Where this worker works on job `id`: its own, so a worker that lost
    /// the job and one that took it never share one.
    fn work(&self, id: &str) -> PathBuf {
        jobs::work(&self.state_dir, &format!("{id}.{}", self.name))
    }

    /// `cost` bytes of the processing budget, until what is returned drops.
    async fn hold(&self, cost: u64) -> Result<tokio::sync::SemaphorePermit<'_>, Problem> {
        let permits = u32::try_from(cost.div_ceil(MIB)).unwrap_or(u32::MAX).max(1);
        if permits > self.budget_mib {
            return Err(Problem::Rejected(
                jobs::FAILED_TOO_LARGE,
                format!("it needs {cost} bytes to process"),
            ));
        }
        self.budget
            .acquire_many(permits)
            .await
            .map_err(|_| Problem::Failed("stopping".into()))
    }

    /// A picture: cleaned and resized under the memory budget, as sized
    /// from its header.
    async fn picture(
        &self,
        job: &Job,
        source: &Source,
        path: &Path,
        details: &Details,
        making: &Making,
    ) -> Result<Made, Problem> {
        use crate::media::{self, Reject};
        let id = job.id.as_str();
        let max = job.max_pixels;
        let refused = |r: Reject| match r {
            Reject::TooBig(why) => Problem::Rejected(jobs::FAILED_TOO_LARGE, why),
            Reject::Unsupported(why) => Problem::Rejected(jobs::FAILED_UNREADABLE, why.into()),
            Reject::Broken(why) => Problem::Rejected(jobs::FAILED_UNREADABLE, why),
        };
        let panicked = |e| Problem::Failed(format!("processing panicked: {e}"));
        let read = async |path: &Path| {
            tokio::fs::read(path)
                .await
                .map(Bytes::from)
                .map_err(|e| Problem::Failed(e.to_string()))
        };
        let sized = async |path: &Path, bytes| match media::cost_of(path, bytes, max).await {
            Ok(cost) => Ok(cost),
            Err(media::Unsized::Refused(r)) => Err(refused(r)),
            Err(media::Unsized::Unread(e)) => Err(Problem::Failed(e.to_string())),
        };
        let (bytes, turned, held) = match source.format {
            Format::Raw => {
                // Searched whole, so held whole, with the picture found in it.
                let held = self.hold(source.bytes).await?;
                let raw = read(path).await?;
                let turned = details.orientation;
                let found = tokio::task::spawn_blocking(move || embedded(&raw, max))
                    .await
                    .map_err(panicked)?;
                let (jpeg, cost) = found.ok_or_else(|| {
                    Problem::Rejected(
                        jobs::FAILED_UNREADABLE,
                        "no picture this server can show was found in the raw".into(),
                    )
                })?;
                drop(held);
                // Its own Exif, when it has any, says how it is turned.
                let own = Details::read(std::io::Cursor::new(&jpeg), Format::Jpeg).orientation;
                (jpeg, own.or(turned), self.hold(cost).await?)
            }
            Format::Heif => {
                let tools = self
                    .tools
                    .as_ref()
                    .ok_or_else(|| Problem::Failed("this worker has no ffmpeg".into()))?;
                let still = self.work(id).join("still.png");
                tools.still(path, &still, &making.stop).await.map_err(|e| {
                    if e == "stopped" {
                        Problem::Stopped
                    } else if e.starts_with(video::LOCAL) || e.contains("No space left on device") {
                        Problem::Failed(e)
                    } else {
                        Problem::Rejected(jobs::FAILED_UNREADABLE, e)
                    }
                })?;
                let bytes = tokio::fs::metadata(&still)
                    .await
                    .map_err(|e| Problem::Failed(e.to_string()))?
                    .len();
                let held = self.hold(sized(&still, bytes).await?).await?;
                let png = read(&still).await?;
                let jpeg = tokio::task::spawn_blocking(move || media::developed(&png, max))
                    .await
                    .map_err(panicked)?
                    .map_err(refused)?;
                (Bytes::from(jpeg), Some(1), held)
            }
            _ => {
                let held = self.hold(sized(path, source.bytes).await?).await?;
                (read(path).await?, None, held)
            }
        };
        if making.stopped() {
            return Err(Problem::Stopped);
        }
        let processed = tokio::task::spawn_blocking(move || media::process(&bytes, max, turned))
            .await
            .map_err(panicked)?
            .map_err(refused)?;
        drop(held);
        if making.stopped() {
            return Err(Problem::Stopped);
        }
        let made = Made {
            width: processed.width,
            height: processed.height,
            animated: processed.animated,
            display: processed.display.is_some(),
            wash: colours(processed.wash),
            ..Made::default()
        };
        let mut puts = vec![
            (Variant::Clean, Bytes::from(processed.clean)),
            (Variant::Thumb, Bytes::from(processed.thumb)),
            (Variant::Preview, Bytes::from(processed.preview)),
        ];
        if let Some(d) = processed.display {
            puts.push((Variant::Display, Bytes::from(d)));
        }
        for (variant, bytes) in puts {
            self.put(id, variant, Copy::Bytes(bytes)).await?;
        }
        Ok(made)
    }

    /// A video: probed, kept as recorded or converted to H.264 (either way
    /// without metadata), and a frame of it taken for its pictures.
    async fn video(
        &self,
        job: &Job,
        container: Container,
        source: &Path,
        making: &Making,
    ) -> Result<Made, Problem> {
        // ffmpeg failing on a file it probed, or running past a limit
        // generous to the slowest machine, is the file's doing: retrying
        // would hold the video slot for hours to the same end. Not starting
        // at all is this side's.
        let failed = |what: &'static str| {
            move |e: String| {
                if e == "stopped" {
                    Problem::Stopped
                } else if e.starts_with(video::LOCAL) || e.contains("No space left on device") {
                    Problem::Failed(format!("{what}: {e}"))
                } else {
                    Problem::Rejected(jobs::FAILED_UNREADABLE, format!("{what}: {e}"))
                }
            }
        };
        let tools = self
            .tools
            .as_ref()
            .ok_or_else(|| Problem::Failed("this worker has no ffmpeg".into()))?;
        let id = job.id.as_str();
        let stop = &making.stop;
        let probe = tools.probe(container, source).await.map_err(|e| {
            // Out of time, or trouble running ffprobe: this side's.
            if e.starts_with("timed out") || e.starts_with(video::LOCAL) {
                Problem::Failed(format!("probing: {e}"))
            } else {
                Problem::Rejected(jobs::FAILED_UNREADABLE, e)
            }
        })?;
        if probe.duration > job.max_seconds as f64 {
            return Err(Problem::Rejected(
                jobs::FAILED_TOO_LONG,
                format!("{} long", video::clock(probe.duration)),
            ));
        }
        let (width, height) = probe.shown();
        let pixels = u64::from(width) * u64::from(height);
        if pixels == 0 || pixels > video::MAX_PIXELS.min(job.max_pixels) {
            return Err(Problem::Rejected(
                jobs::FAILED_TOO_LARGE,
                format!("{width}×{height}"),
            ));
        }
        if !video::decodable(&probe.video.codec) {
            return Err(Problem::Rejected(
                jobs::FAILED_UNREADABLE,
                format!("its video is {}", probe.video.codec),
            ));
        }
        let size = tokio::fs::metadata(source)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        // One copy is kept: as recorded, when asked for and MP4 holds it, or
        // H.264 at its own size, which plays everywhere. A video already
        // H.264, 8-bit and SDR is that as it stands, and is not re-encoded.
        let fits = video::fits_mp4(&probe.video.codec);
        let mut kept = fits && (job.as_recorded || probe.compatible());
        // Kept, and then found not to decode: converted instead.
        let mut unclean = false;
        let made = self.work(id).join("video.mp4");
        if kept {
            tools
                .remux(container, &probe, source, &made, size, stop)
                .await
                .map_err(failed("remuxing"))?;
            // A remux keeps the upload's pictures as they came: kept only
            // once every one of them decodes, and otherwise converted, so
            // what is served is ffmpeg's own encoding of what it could read.
            match tools.decodes(&made, probe.duration, stop).await {
                Ok(()) => making.report(900),
                Err(e)
                    if e == "stopped"
                        || e.starts_with(video::LOCAL)
                        || e.starts_with("timed out") =>
                {
                    return Err(failed("checking what was kept")(e));
                }
                Err(e) => {
                    tracing::warn!(id, error = %e, "what was kept does not decode; converting it");
                    kept = false;
                    unclean = true;
                }
            }
        }
        if !kept {
            let duration = probe.duration;
            let mut report = |secs: f64| {
                let share = (secs / duration).clamp(0.0, 1.0);
                making.report((share * 950.0) as u16);
            };
            tools
                .transcode(container, &probe, source, &made, stop, &mut report)
                .await
                .map_err(failed("transcoding"))?;
        }
        // What was made is what is stored, plays and downloads: its own size
        // and length, read back, or failing that the upload's, scaled as a
        // conversion scales it.
        let stored = match tools.probe(Container::Mp4, &made).await {
            Ok(stored) => stored,
            Err(e) => {
                tracing::warn!(id, error = %e, "reading back what was made");
                let mut guess = probe.clone();
                if !kept {
                    let (w, h) = (guess.video.width, guess.video.height);
                    let f = video::shrink(w, h, guess.video.fps.clamp(1.0, 60.0));
                    let even = |n: u32| ((f64::from(n) * f / 2.0).trunc() * 2.0) as u32;
                    (guess.video.width, guess.video.height) = (even(w), even(h));
                }
                guess
            }
        };
        // Kept in HDR, its frame is tone-mapped where the build can; should
        // that fail, a frame as it is beats no picture at all.
        let hdr = kept && stored.hdr();
        let at = (stored.duration / 3.0).min(1.0);
        let png = match tools.frame(&made, at, hdr, stop).await {
            Err(e) if hdr && !making.stopped() => {
                tracing::warn!(id, error = %e, "tone-mapping a frame");
                tools.frame(&made, at, false, stop).await
            }
            done => done,
        }
        .map_err(failed("taking a frame"))?;
        let cost = crate::media::cost(&png, png.len() as u64, job.max_pixels)
            .map_err(|e| Problem::Failed(format!("the frame: {e}")))?;
        let still = {
            let _held = self.hold(cost).await?;
            let max = job.max_pixels;
            tokio::task::spawn_blocking(move || crate::media::stills(&png, max))
                .await
                .map_err(|e| Problem::Failed(e.to_string()))?
                .map_err(|e| Problem::Failed(format!("the frame: {e}")))?
        };
        making.report(960);

        self.put(id, Variant::Clean, Copy::File(made.clone()))
            .await?;
        self.put(id, Variant::Thumb, Copy::Bytes(Bytes::from(still.thumb)))
            .await?;
        self.put(
            id,
            Variant::Preview,
            Copy::Bytes(Bytes::from(still.preview)),
        )
        .await?;
        making.report(1000);
        let (width, height) = stored.shown();
        Ok(Made {
            width,
            height,
            animated: false,
            display: false,
            duration_ms: Some((stored.duration * 1000.0).round() as u64),
            audio: stored.audio.is_some(),
            // Its owner asked for it as recorded, and is told why not.
            // Asked to be kept as recorded and not: MP4 cannot hold it, or
            // it did not decode.
            converted_from_recorded: job.as_recorded && (!fits || unclean),
            wash: colours(still.wash),
            details: crate::details::of_tags(&probe.tags),
        })
    }
}
