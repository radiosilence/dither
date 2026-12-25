//! Sending files, as the browser's uploader sends them.
//!
//! Each file is prepared ([`crate::encode`]) and declared to the server one
//! at a time, in the order it was picked, since the server places a file
//! where it was declared. Files of one folder that differ only in what
//! follows the last dot of their names are one photo's, so a raw, its JPEG
//! and their `.xmp` arrive as one. A file is declared with its hash, and one
//! that the library has already is not sent: what else is dropped with it
//! joins the photo it is of, so an exported folder dropped back sends what
//! an editor changed in it. A sidecar by itself is that of the raw beside it
//! on the disk, or else the server finds its photo by its name. Prepared
//! files are then sent by three
//! senders in chunks of the size the server names; a chunk that fails for a reason
//! worth trying again (the network, 408, 429, a 5xx other than 507) is sent
//! again after a wait that doubles from a second, six times, and the server
//! is asked where it got to first, so nothing is sent twice. Finishing a
//! file the server has too little of carries on from where it says.
//!
//! The state is a list of [`Item`]s, read whole with [`Uploads::items`]; the
//! `changed` callback says when to read it again. Nothing here blocks the
//! caller: the work is on the uploader's own threads.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::Stop;
use crate::api::{Begun, Client, Declared, Error, Finished, Into as To, Me, Sent};
use crate::config::Encoding;
use crate::encode::{self, Container, Sniffed, Tools};

/// Files sent at once.
const SENDERS: usize = 3;
/// Tries of one request before it is given up on.
const RETRIES: u32 = 6;
/// The chunk size when the server names none: the browser's.
const CHUNK: u64 = 4 << 20;

/// Where one file has got to.
#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    /// Waiting for the files before it.
    Waiting,
    /// Being converted here: the share done, 0 to 1.
    Converting(f32),
    /// Being sent: [`Item::sent`] of [`Item::size`] bytes.
    Sending,
    /// All sent; the server is checking it.
    Finishing,
    /// On the server, as a file of the photo with this id (which may still
    /// be processing there).
    Done {
        photo: String,
    },
    /// Given up on, and why. It can be tried again.
    Failed(String),
    Cancelled,
}

impl Phase {
    /// Whether it is over, one way or another.
    pub fn ended(&self) -> bool {
        matches!(
            self,
            Phase::Done { .. } | Phase::Failed(_) | Phase::Cancelled
        )
    }
}

/// One file being sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: u64,
    /// The album it is going to, or that the photo it is a new version of
    /// was looked at in.
    pub album: Option<String>,
    /// The photo it is a new version of.
    pub version_of: Option<String>,
    /// The name it is sent under: its own, or with the extension of what it
    /// was converted to.
    pub name: String,
    /// The bytes sent, of `size`, once it is prepared.
    pub sent: u64,
    pub size: u64,
    pub phase: Phase,
    /// What was done to it here, or why not: "converted here", "sent as it
    /// is: ffmpeg isn't installed".
    pub note: Option<String>,
}

/// Files to send, and how.
#[derive(Debug, Default, Clone)]
pub struct Files {
    pub paths: Vec<PathBuf>,
    /// Whether videos are shown as recorded, when that was settled as they
    /// were chosen. `None` takes the setting as it is when they are added.
    pub as_recorded: Option<bool>,
    /// The files are copies made to be sent, which the uploader deletes once
    /// each is sent, cancelled or put away.
    pub owned: bool,
    /// The photo they are new versions of, in whatever albums it is; `None`
    /// for photos of their own.
    pub version_of: Option<String>,
}

impl From<Vec<PathBuf>> for Files {
    fn from(paths: Vec<PathBuf>) -> Self {
        Files {
            paths,
            ..Files::default()
        }
    }
}

/// What a file beside a sidecar is known by, since a name can have dots of its
/// own: the server's own list (`format::ACCEPT`), but for the sidecar.
pub(crate) const EXTENSIONS: &[&str] = &[
    "3fr", "3gp", "arw", "avif", "cr2", "cr3", "crw", "dng", "erf", "fff", "gif", "gpr", "heic",
    "heif", "hif", "iiq", "jpeg", "jpg", "m4v", "mkv", "mov", "mp4", "mrw", "nef", "nrw", "orf",
    "ori", "pef", "png", "raf", "rw2", "rwl", "sr2", "srf", "srw", "tif", "tiff", "webm", "webp",
];

/// Whether `path` has the name of a file that dither takes, or of a sidecar.
fn taken(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        e.eq_ignore_ascii_case("xmp") || EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x))
    })
}

/// The files of `paths`, each folder among them standing for those in it that
/// dither takes, by name, and in the folders in that. What is hidden is left.
pub fn within(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for path in paths {
        if !path.is_dir() {
            files.extend(path.is_file().then_some(path));
            continue;
        }
        let mut held: Vec<PathBuf> = std::fs::read_dir(&path)
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|p| {
                let hidden = p
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'));
                // A link to a folder above would have no end.
                !hidden && !p.is_symlink() && (p.is_dir() || taken(p))
            })
            .collect();
        held.sort();
        files.extend(within(held));
    }
    files
}

/// `path`'s name, and what of it the names of its photo's other files begin
/// with, both in lower case.
fn named(path: &Path) -> (String, String) {
    let lower = |p: Option<&std::ffi::OsStr>| {
        p.map(|p| p.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    let name = lower(path.file_name());
    // As the server reads them: the `.xmp` of `a.raf` is `a.xmp` or
    // `a.raf.xmp`, and that of `2024.05.01.raf` is not `2024.05.xmp`'s.
    let beside = name.strip_suffix(".xmp").map(Path::new);
    let stem = match beside {
        Some(of)
            if !of
                .extension()
                .is_some_and(|e| EXTENSIONS.iter().any(|x| e == *x)) =>
        {
            of.as_os_str().to_string_lossy().into_owned()
        }
        of => lower(of.unwrap_or(Path::new(&name)).file_stem()),
    };
    (name, stem)
}

fn is_sidecar(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("xmp"))
}

/// When a file goes among its photo's: what no editor writes to first, since
/// the library has that whatever became of the rest, and what goes with a
/// photo once there is one.
fn turn(path: &Path) -> u8 {
    const WRITTEN: &[&str] = &[
        "avif", "gif", "heic", "heif", "hif", "jpeg", "jpg", "png", "tif", "tiff", "webp",
    ];
    let ext = path.extension().unwrap_or_default().to_ascii_lowercase();
    if ext == "xmp" {
        2
    } else {
        u8::from(WRITTEN.iter().any(|w| ext == *w))
    }
}

/// The files beside the sidecar at `path` that it may be of.
fn beside(path: &Path) -> Vec<PathBuf> {
    let (_, stem) = named(path);
    let folder = path.parent().and_then(|p| std::fs::read_dir(p).ok());
    folder
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|p| {
            let known = p
                .extension()
                .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)));
            known && named(p).1 == stem
        })
        .collect()
}

/// The SHA-256 of the file at `path`, in hex; `None` when stopped first.
fn hash(path: &Path, stop: &Stop) -> std::io::Result<Option<String>> {
    let mut file = std::fs::File::open(path)?;
    let mut sum = Sha256::new();
    let mut piece = vec![0; 256 << 10];
    loop {
        if stop.stopped() {
            return Ok(None);
        }
        match file.read(&mut piece)? {
            0 => break,
            n => sum.update(&piece[..n]),
        }
    }
    Ok(Some(
        sum.finalize().iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

/// The photo each of `paths` is a file of, by an id made here: files of one
/// folder whose names differ only after the last dot share one. A second file
/// of the very same name is another photo's.
fn photos(paths: &[PathBuf]) -> Vec<String> {
    let mut groups: HashMap<PathBuf, (String, HashSet<String>)> = HashMap::new();
    paths
        .iter()
        .map(|path| {
            let (name, stem) = named(path);
            let (photo, names) = groups.entry(path.with_file_name(stem)).or_default();
            if photo.is_empty() || !names.insert(name.clone()) {
                *photo = (0..10).map(|_| fastrand::alphanumeric()).collect();
                *names = HashSet::from([name]);
            }
            photo.clone()
        })
        .collect()
}

/// Deletes an owned file, and its folder when that leaves it empty: the
/// iOS picker gives each copy a folder of its own.
fn discard(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let Some(folder) = path.parent() {
        let _ = std::fs::remove_dir(folder);
    }
}

/// A file made here, removed when it is no longer wanted.
#[derive(Debug)]
struct Prepared {
    path: PathBuf,
    made_here: bool,
    name: String,
    mime: String,
    size: u64,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if self.made_here {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

struct Job {
    path: PathBuf,
    /// `path` is the uploader's to delete (`Files::owned`).
    owned: bool,
    /// The album that is to list it; `None` for a new version of a photo.
    album: Option<String>,
    /// The photo it is a file of, as it is declared, and as the server
    /// answered of the first of its files.
    photo: Option<String>,
    said: Arc<Mutex<Option<String>>>,
    edited: bool,
    /// The import it came with, once the first of it is declared.
    import: Arc<OnceLock<String>>,
    as_recorded: bool,
    prepared: Option<Arc<Prepared>>,
    begun: Option<Begun>,
    chunk: u64,
    stop: Stop,
}

impl Drop for Job {
    fn drop(&mut self) {
        if self.owned {
            discard(&self.path);
        }
    }
}

struct State {
    client: Client,
    me: Me,
    encoding: Encoding,
    /// ffmpeg, once looked for: why not, when it can't be used.
    tools: Option<Result<Tools, String>>,
    items: Vec<Item>,
    jobs: HashMap<u64, Job>,
    prepare: VecDeque<u64>,
    send: VecDeque<u64>,
    next: u64,
    closed: bool,
}

struct Shared {
    state: Mutex<State>,
    /// Rung when a queue gains a file or the uploader closes.
    work: Condvar,
    changed: Box<dyn Fn() + Send + Sync>,
    scratch: PathBuf,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Change item `id`, and say so.
    fn update(&self, id: u64, f: impl FnOnce(&mut Item)) {
        {
            let mut state = self.lock();
            let Some(item) = state.items.iter_mut().find(|i| i.id == id) else {
                return;
            };
            // A cancelled file stays cancelled whatever its thread finds.
            if item.phase == Phase::Cancelled {
                return;
            }
            f(item);
        }
        (self.changed)();
    }

    /// The next file in a queue, waiting for one; `None` once closed.
    fn next(&self, queue: fn(&mut State) -> &mut VecDeque<u64>) -> Option<u64> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            if let Some(id) = queue(&mut state).pop_front() {
                return Some(id);
            }
            state = self.work.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// The uploader. Dropping it stops what it is doing.
pub struct Uploads {
    shared: Arc<Shared>,
}

impl Drop for Uploads {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.closed = true;
        for job in state.jobs.values() {
            job.stop.stop();
        }
        drop(state);
        self.shared.work.notify_all();
    }
}

impl Uploads {
    /// An uploader sending as `client`, keeping made files in `scratch`,
    /// calling `changed` whenever [`Uploads::items`] would answer otherwise.
    pub fn new(
        client: Client,
        me: Me,
        encoding: Encoding,
        scratch: PathBuf,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                client,
                me,
                encoding,
                tools: None,
                items: Vec::new(),
                jobs: HashMap::new(),
                prepare: VecDeque::new(),
                send: VecDeque::new(),
                next: 1,
                closed: false,
            }),
            work: Condvar::new(),
            changed: Box::new(changed),
            scratch,
        });
        {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("dither-prepare".into())
                .spawn(move || preparer(&shared))
                .expect("a thread");
        }
        for n in 0..SENDERS {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name(format!("dither-send-{n}"))
                .spawn(move || sender(&shared))
                .expect("a thread");
        }
        Self { shared }
    }

    /// Every file, in the order added.
    pub fn items(&self) -> Vec<Item> {
        self.shared.lock().items.clone()
    }

    /// Send `files` to the album `album`, or into the library alone, in this
    /// order, as one import. The items' ids, in the same order, for following
    /// how each goes.
    pub fn add(&self, album: Option<&str>, files: impl Into<Files>) -> Vec<u64> {
        let files = files.into();
        if files.paths.is_empty() {
            return Vec::new();
        }
        let mut ids = Vec::with_capacity(files.paths.len());
        let photos = match &files.version_of {
            Some(photo) => vec![photo.clone(); files.paths.len()],
            None => photos(&files.paths),
        };
        // Those of one photo together, where the first of them is.
        let mut first = HashMap::new();
        for (at, photo) in photos.iter().enumerate() {
            first.entry(photo.clone()).or_insert(at);
        }
        let mut turns: Vec<usize> = (0..files.paths.len()).collect();
        turns.sort_by_key(|at| (first[&photos[*at]], turn(&files.paths[*at])));
        // A sidecar with none of its photo's files beside it here has no
        // photo that this end can name.
        let whole: HashSet<String> = files
            .paths
            .iter()
            .zip(&photos)
            .filter(|(path, _)| files.version_of.is_some() || !is_sidecar(path))
            .map(|(_, photo)| photo.clone())
            .collect();
        let mut said: HashMap<String, Arc<Mutex<Option<String>>>> = HashMap::new();
        let import = Arc::new(OnceLock::new());
        {
            let mut state = self.shared.lock();
            let as_recorded = files.as_recorded.unwrap_or(state.encoding.keep_as_recorded);
            for (path, photo) in files.paths.into_iter().zip(photos) {
                let id = state.next;
                state.next += 1;
                ids.push(id);
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "file".into());
                state.items.push(Item {
                    id,
                    album: album.map(str::to_string),
                    version_of: files.version_of.clone(),
                    name,
                    sent: 0,
                    size: 0,
                    phase: Phase::Waiting,
                    note: None,
                });
                state.jobs.insert(
                    id,
                    Job {
                        edited: files.version_of.is_some() && !is_sidecar(&path),
                        path,
                        owned: files.owned,
                        album: album
                            .filter(|_| files.version_of.is_none())
                            .map(str::to_string),
                        said: said.entry(photo.clone()).or_default().clone(),
                        photo: whole.contains(&photo).then_some(photo),
                        import: import.clone(),
                        as_recorded,
                        prepared: None,
                        begun: None,
                        chunk: CHUNK,
                        stop: Stop::new(),
                    },
                );
            }
            state.prepare.extend(turns.into_iter().map(|at| ids[at]));
        }
        self.shared.work.notify_all();
        (self.shared.changed)();
        ids
    }

    /// Stop sending `id`, and have the server forget what it has of it.
    pub fn cancel(&self, id: u64) {
        let job = {
            let mut state = self.shared.lock();
            let Some(item) = state.items.iter_mut().find(|i| i.id == id) else {
                return;
            };
            if matches!(item.phase, Phase::Done { .. } | Phase::Cancelled) {
                return;
            }
            item.phase = Phase::Cancelled;
            state.prepare.retain(|q| *q != id);
            state.send.retain(|q| *q != id);
            let client = state.client.clone();
            state.jobs.remove(&id).map(|job| (job, client))
        };
        if let Some((mut job, client)) = job {
            job.stop.stop();
            if let Some(begun) = job.begun.take() {
                // Best effort: an upload left unfinished lapses on its own.
                std::thread::spawn(move || {
                    let _ = client.cancel(&begun.url);
                });
            }
        }
        (self.shared.changed)();
    }

    /// Try a failed file again: from where the server got to, when it was
    /// declared and its prepared file is still here.
    pub fn retry(&self, id: u64) {
        {
            let mut state = self.shared.lock();
            let Some(item) = state.items.iter_mut().find(|i| i.id == id) else {
                return;
            };
            if !matches!(item.phase, Phase::Failed(_)) {
                return;
            }
            item.phase = Phase::Waiting;
            let Some(job) = state.jobs.get_mut(&id) else {
                return;
            };
            job.stop = Stop::new();
            let kept = job.prepared.as_ref().is_some_and(|p| p.path.is_file());
            if kept && job.begun.is_some() {
                // Sent in part: on from where the server got to.
                state.send.push_back(id);
            } else if kept {
                // Converted, but never declared: the preparer declares it
                // without converting it again.
                job.begun = None;
                state.prepare.push_back(id);
            } else {
                job.begun = None;
                job.prepared = None;
                state.prepare.push_back(id);
            }
        }
        self.shared.work.notify_all();
        (self.shared.changed)();
    }

    /// Take away the files that have ended, cancelling none.
    pub fn clear_ended(&self) {
        {
            let mut state = self.shared.lock();
            let ended: Vec<u64> = state
                .items
                .iter()
                .filter(|i| i.phase.ended())
                .map(|i| i.id)
                .collect();
            state.items.retain(|i| !i.phase.ended());
            for id in ended {
                state.jobs.remove(&id);
            }
        }
        (self.shared.changed)();
    }

    /// Send as `client` from now on: after signing in again.
    pub fn set_session(&self, client: Client, me: Me) {
        let mut state = self.shared.lock();
        state.client = client;
        state.me = me;
    }

    /// What files added from now on have done to them.
    pub fn set_encoding(&self, encoding: Encoding) {
        let mut state = self.shared.lock();
        if state.encoding.ffmpeg != encoding.ffmpeg || state.encoding.ffprobe != encoding.ffprobe {
            state.tools = None;
        }
        state.encoding = encoding;
    }
}

/// `n` bytes in the words dither uses.
pub fn human(n: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut unit = "B";
    for u in UNITS {
        if v < 1024.0 {
            break;
        }
        v /= 1024.0;
        unit = u;
    }
    if v < 10.0 {
        format!("{v:.1} {unit}")
    } else {
        format!("{v:.0} {unit}")
    }
}

/// How long to wait before try `tries` (from 1): a second, doubling, with
/// up to a quarter again at random so many clients do not ask at once.
fn backoff(tries: u32) -> Duration {
    // A millisecond under test, so a test of giving up does not take a minute.
    let unit = if cfg!(test) { 1 } else { 1000 };
    let base = Duration::from_millis(unit << (tries.saturating_sub(1)).min(6));
    base + base.mul_f64(fastrand::f64() * 0.25)
}

/// Do `f` until it succeeds, fails for good, or has been tried
/// [`RETRIES`] times; `None` when stopped.
fn with_retries<T>(
    stop: &Stop,
    mut f: impl FnMut() -> Result<T, Error>,
) -> Option<Result<T, Error>> {
    let mut tries = 0;
    loop {
        if stop.stopped() {
            return None;
        }
        match f() {
            Err(e) if e.retry() && tries < RETRIES => {
                tries += 1;
                if stop.wait(backoff(tries)) {
                    return None;
                }
            }
            done => return Some(done),
        }
    }
}

/// The server has the file of `id`: what was made of it here is no longer
/// needed, nor an owned copy. Both go before it is said to be done, so done
/// means gone.
fn sent(shared: &Shared, id: u64) {
    if let Some(job) = shared.lock().jobs.get_mut(&id) {
        job.prepared = None;
        if job.owned {
            discard(&job.path);
        }
    }
}

/// Prepares and declares files, one at a time, in the order added.
fn preparer(shared: &Shared) {
    while let Some(id) = shared.next(|s| &mut s.prepare) {
        let (path, album, photo, said, edited, import, as_recorded, stop, kept) = {
            let state = shared.lock();
            let Some(job) = state.jobs.get(&id) else {
                continue;
            };
            (
                job.path.clone(),
                job.album.clone(),
                job.photo.clone(),
                job.said.clone(),
                job.edited,
                job.import.clone(),
                job.as_recorded,
                job.stop.clone(),
                job.prepared.clone().filter(|p| p.path.is_file()),
            )
        };
        // A conversion kept from a declaration that failed is declared as
        // it is; anything else is prepared now.
        let prepared = match kept {
            Some(prepared) => prepared,
            None => match prepare(shared, id, &path, as_recorded, &stop) {
                Ok(prepared) => Arc::new(prepared),
                Err(why) => {
                    if !stop.stopped() {
                        shared.update(id, |i| i.phase = Phase::Failed(why));
                    }
                    continue;
                }
            },
        };
        shared.update(id, |i| {
            i.name = prepared.name.clone();
            i.size = prepared.size;
            i.sent = 0;
            i.phase = Phase::Waiting;
        });
        // What was made here is nowhere else.
        let sha256 = if prepared.made_here {
            None
        } else {
            match hash(&prepared.path, &stop) {
                Ok(Some(sha256)) => Some(sha256),
                Ok(None) => continue,
                Err(e) => {
                    shared.update(id, |i| {
                        i.phase = Phase::Failed(format!("it can't be read: {e}"))
                    });
                    continue;
                }
            }
        };
        let to = To {
            album,
            import: import.get().cloned(),
            as_recorded,
        };
        // The session as it is now: a conversion can outlast the one it
        // started under, and a sign-in since replaces it.
        let (client, me) = {
            let state = shared.lock();
            (state.client.clone(), state.me.clone())
        };
        // The server's latest answer is of a photo it may have had already, to
        // which it moved those of this one's files still on their way.
        let answered = said.lock().unwrap().clone();
        let photo = answered.or(photo).or_else(|| {
            let sums: Vec<String> = beside(&path)
                .iter()
                .filter_map(|p| hash(p, &stop).ok()?)
                .collect();
            if sums.is_empty() {
                return None;
            }
            let known = with_retries(&stop, || client.known(&me, &sums))?.ok()?;
            sums.iter().find_map(|sum| known.get(sum).cloned())
        });
        let declared = Declared {
            name: prepared.name.clone(),
            size: prepared.size,
            mime: prepared.mime.clone(),
            photo,
            edited,
            sha256,
        };
        let begun = with_retries(&stop, || {
            client.begin(&me, &to, std::slice::from_ref(&declared))
        });
        let begun = match begun {
            None => continue,
            Some(Err(e)) => {
                shared.update(id, |i| i.phase = Phase::Failed(e.to_string()));
                // Kept for a retry.
                if let Some(job) = shared.lock().jobs.get_mut(&id) {
                    job.prepared = Some(prepared);
                }
                continue;
            }
            Some(Ok(batch)) => match batch.uploads.into_iter().next() {
                Some(begun) => {
                    let _ = import.set(batch.import);
                    if !begun.photo.is_empty() {
                        *said.lock().unwrap() = Some(begun.photo.clone());
                    }
                    (begun, batch.chunk)
                }
                None => {
                    shared.update(id, |i| {
                        i.phase = Phase::Failed("the server declared nothing".into())
                    });
                    continue;
                }
            },
        };
        if begun.0.known {
            sent(shared, id);
            shared.update(id, |i| {
                i.sent = i.size;
                i.note = Some("in the library already".into());
                i.phase = Phase::Done {
                    photo: begun.0.photo,
                };
            });
            continue;
        }
        {
            let mut state = shared.lock();
            let Some(job) = state.jobs.get_mut(&id) else {
                continue;
            };
            job.prepared = Some(prepared);
            job.chunk = if begun.1 > 0 { begun.1 } else { CHUNK };
            job.begun = Some(begun.0);
            state.send.push_back(id);
        }
        shared.work.notify_one();
    }
}

/// The MIME type of what was sniffed, which the server limits by.
fn mime(sniffed: Sniffed, head: &[u8], path: &Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match sniffed {
        Sniffed::Picture if head.starts_with(&[0xFF, 0xD8]) => "image/jpeg",
        Sniffed::Picture if head.starts_with(b"\x89PNG") => "image/png",
        Sniffed::Picture if head.starts_with(b"GIF") => "image/gif",
        Sniffed::Picture => "image/webp",
        Sniffed::Heif => "image/heic",
        Sniffed::Video(Container::Matroska) if ext == "webm" => "video/webm",
        Sniffed::Video(Container::Matroska) => "video/x-matroska",
        Sniffed::Video(Container::Mp4) if ext == "mov" => "video/quicktime",
        Sniffed::Video(Container::Mp4) => "video/mp4",
        Sniffed::Other => "",
    }
    .into()
}

fn renamed(name: &str, ext: &str) -> String {
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    format!("{stem}.{ext}")
}

/// ffmpeg, looked for once (and again when its settings change). It is run
/// to be found, so the lock is not held meanwhile: the window reads the
/// items through the same lock.
fn tools(shared: &Shared) -> Result<Tools, String> {
    let (ffmpeg, ffprobe) = {
        let state = shared.lock();
        if let Some(tools) = &state.tools {
            return tools.clone();
        }
        (
            state.encoding.ffmpeg.clone(),
            state.encoding.ffprobe.clone(),
        )
    };
    let found = Tools::find(ffmpeg.as_deref(), ffprobe.as_deref());
    let mut state = shared.lock();
    // Settings that changed while it looked are looked for next time.
    if state.encoding.ffmpeg == ffmpeg && state.encoding.ffprobe == ffprobe {
        state.tools = Some(found.clone());
    }
    found
}

/// `path` as it is to be sent: a video converted here when that is asked
/// for and can be done, anything else as it is. Refused here, in the server's
/// words, when the server would refuse it.
fn prepare(
    shared: &Shared,
    id: u64,
    path: &Path,
    as_recorded: bool,
    stop: &Stop,
) -> Result<Prepared, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let head = encode::head(path).map_err(|e| format!("it can't be read: {e}"))?;
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    let sniffed = encode::sniff(&head);
    let (encoding, limits) = {
        let state = shared.lock();
        (state.encoding.clone(), state.me.limits.clone())
    };
    let as_is = |note: Option<String>| {
        shared.update(id, |i| i.note = note);
        Prepared {
            path: path.to_path_buf(),
            made_here: false,
            name: name.clone(),
            mime: mime(sniffed, &head, path),
            size,
        }
    };
    let made = |ext: &str| {
        std::fs::create_dir_all(&shared.scratch).map_err(|e| format!("here: {e}"))?;
        Ok::<_, String>(
            shared
                .scratch
                .join(format!("{:016x}.{ext}", fastrand::u64(..))),
        )
    };
    let limit = |prepared: Prepared, max: u64| {
        if prepared.size > max {
            Err(format!(
                "{} is {}; the limit is {}",
                prepared.name,
                human(prepared.size),
                human(max)
            ))
        } else {
            Ok(prepared)
        }
    };
    match sniffed {
        Sniffed::Video(container) => {
            let Some(max) = limits.video_bytes else {
                return Err("this server doesn't take videos".into());
            };
            if as_recorded {
                return limit(as_is(Some("shown as recorded".into())), max);
            }
            // A phone runs no ffmpeg; Photos made it H.264 if it was to be.
            if !encoding.convert_videos || cfg!(target_os = "ios") {
                return limit(as_is(None), max);
            }
            let tools = match tools(shared) {
                Ok(tools) => tools,
                Err(why) => {
                    return limit(
                        as_is(Some(format!("sent to be converted there: {why}"))),
                        max,
                    );
                }
            };
            let probe = match tools.probe(container, path) {
                Ok(probe) => probe,
                // The server says what is wrong with it.
                Err(_) => return limit(as_is(None), max),
            };
            if probe.compatible() {
                return limit(as_is(None), max);
            }
            // One the library has as recorded would be another file converted.
            let (client, me) = {
                let state = shared.lock();
                (state.client.clone(), state.me.clone())
            };
            let sum = hash(path, stop).map_err(|e| format!("it can't be read: {e}"))?;
            if let Some(sum) = sum
                && let Some(Ok(known)) =
                    with_retries(stop, || client.known(&me, std::slice::from_ref(&sum)))
                && known.contains_key(&sum)
            {
                return limit(as_is(None), max);
            }
            if let Some(seconds) = limits.video_seconds
                && probe.duration > seconds as f64
            {
                return Err(format!(
                    "it's {}; videos up to {} are taken",
                    clock(probe.duration),
                    clock(seconds as f64)
                ));
            }
            shared.update(id, |i| i.phase = Phase::Converting(0.0));
            let to = made("mp4")?;
            let mut last = 0.0_f32;
            let converted = tools.transcode(container, &probe, path, &to, stop, &mut |share| {
                let share = share as f32;
                // A redraw every half a percent is plenty.
                if share - last >= 0.005 {
                    last = share;
                    shared.update(id, |i| i.phase = Phase::Converting(share));
                }
            });
            if stop.stopped() {
                return Err("stopped".into());
            }
            match converted.and_then(|()| std::fs::metadata(&to).map_err(|e| e.to_string())) {
                Ok(meta) => {
                    shared.update(id, |i| i.note = Some("converted here".into()));
                    limit(
                        Prepared {
                            path: to,
                            made_here: true,
                            name: renamed(&name, "mp4"),
                            mime: "video/mp4".into(),
                            size: meta.len(),
                        },
                        max,
                    )
                }
                Err(why) => {
                    let _ = std::fs::remove_file(&to);
                    limit(
                        as_is(Some(format!(
                            "converting here failed, so it's sent to be converted there: {why}"
                        ))),
                        max,
                    )
                }
            }
        }
        // What is none of these the server knows by its bytes or refuses.
        Sniffed::Picture | Sniffed::Heif | Sniffed::Other => {
            limit(as_is(None), limits.picture_bytes)
        }
    }
}

/// Seconds as a clock reads them: `0:42`, `1:02:03`.
pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Sends declared files.
fn sender(shared: &Shared) {
    while let Some(id) = shared.next(|s| &mut s.send) {
        let found = {
            let state = shared.lock();
            state.jobs.get(&id).and_then(|job| {
                Some((
                    job.prepared.clone()?,
                    job.begun.clone()?,
                    job.chunk,
                    job.stop.clone(),
                    state.client.clone(),
                ))
            })
        };
        let Some((prepared, begun, chunk, stop, client)) = found else {
            continue;
        };
        shared.update(id, |i| i.phase = Phase::Sending);
        match send(shared, id, &client, &prepared, &begun, chunk, &stop) {
            Ok(photo) => {
                sent(shared, id);
                shared.update(id, |i| {
                    i.sent = i.size;
                    i.phase = Phase::Done { photo };
                });
            }
            Err(None) => {}
            Err(Some(why)) => shared.update(id, |i| i.phase = Phase::Failed(why)),
        }
    }
}

/// Send `prepared` from where the server has got to, and finish it: its
/// photo's id, or why not (`None` when stopped).
fn send(
    shared: &Shared,
    id: u64,
    client: &Client,
    prepared: &Prepared,
    begun: &Begun,
    chunk: u64,
    stop: &Stop,
) -> Result<String, Option<String>> {
    let mut file =
        std::fs::File::open(&prepared.path).map_err(|e| Some(format!("it can't be read: {e}")))?;
    let size = prepared.size;
    // Where the server got to: nothing for a new upload, more after a retry.
    let mut at = match with_retries(stop, || client.upload_state(&begun.url)) {
        None => return Err(None),
        Some(Ok(state)) => state.received.min(size),
        Some(Err(e)) => return Err(Some(e.to_string())),
    };
    let mut tries = 0;
    loop {
        if stop.stopped() {
            return Err(None);
        }
        shared.update(id, |i| i.sent = at);
        let result = if at >= size {
            shared.update(id, |i| i.phase = Phase::Finishing);
            match client.finish(&begun.finish) {
                Ok(Finished::Photo(id)) => return Ok(id),
                // The server says it has every byte and still cannot
                // finish: sent again after a while, as long as a refusal.
                Ok(Finished::Incomplete { received }) if received >= size => Err(Error::Refused {
                    status: 409,
                    message: "the server has the whole file but would not finish it".into(),
                    retry: true,
                }),
                Ok(Finished::Incomplete { received }) => {
                    shared.update(id, |i| i.phase = Phase::Sending);
                    at = received;
                    continue;
                }
                Err(e) => Err(e),
            }
        } else {
            let len = chunk.min(size - at);
            let mut bytes = vec![0; len as usize];
            file.seek(SeekFrom::Start(at))
                .and_then(|_| file.read_exact(&mut bytes))
                .map_err(|e| Some(format!("it can't be read: {e}")))?;
            client
                .chunk(&begun.url, at, bytes, size)
                .map(|Sent::Received(r)| {
                    at = r.min(size);
                })
        };
        match result {
            Ok(()) => tries = 0,
            Err(e) if e.retry() && tries < RETRIES => {
                tries += 1;
                if stop.wait(backoff(tries)) {
                    return Err(None);
                }
                // Carry on from where the server says it got to.
                if let Ok(state) = client.upload_state(&begun.url) {
                    at = state.received.min(size);
                }
            }
            Err(e) => return Err(Some(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests;
