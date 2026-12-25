//! Photos' files written to a folder as they arrived, for an editor to open.
//!
//! Every file of a photo goes, in its latest version: a raw, the JPEG beside
//! it and the sidecar with its adjustments. Files of one photo keep names
//! that differ only in their extensions, since that is how editors know they
//! belong together: where a name is taken by something else, the whole photo
//! is numbered (`DSCF0001 2.RAF`, `DSCF0001 2.xmp`).
//!
//! Nothing in the folder is ever replaced. A file that is there already is
//! left, and so is a sidecar that an editor has since written to beside its
//! photo. Sidecars are written before the files they are for, and each file
//! takes its name only once it is whole, so an editor watching the folder
//! never reads half a photo.

use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::Stop;
use crate::api::{Client, Error, Photo, PhotoFile};
use crate::upload::EXTENSIONS;

/// Photos fetched at once.
const AT_ONCE: usize = 3;
/// Tries of one request before its photo is given up on.
const TRIES: u32 = 4;

/// How far an export has got.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    /// Photos done, of `photos`.
    pub done: usize,
    pub photos: usize,
    /// Bytes written or found there, of about `size`.
    pub bytes: u64,
    pub size: u64,
}

/// What an export did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Exported {
    /// Photos whose files are all in the folder.
    pub photos: usize,
    /// Sidecars that differ from the library's and were left as they were.
    pub left: usize,
    /// Photos not exported, by name, and why.
    pub failed: Vec<(String, String)>,
}

/// Writes the files of `photos` into `folder`, telling `progress` as it goes.
/// Set `stop` and it ends after the piece being read, leaving whole files
/// only.
pub fn export(
    client: &Client,
    photos: &[Photo],
    folder: &Path,
    stop: &Stop,
    progress: impl Fn(Progress) + Sync,
) -> Exported {
    let run = Run {
        client,
        folder,
        stop,
        names: Mutex::default(),
        state: Mutex::new((
            Progress {
                photos: photos.len(),
                size: photos.iter().map(|p| p.bytes).sum(),
                ..Progress::default()
            },
            Exported::default(),
        )),
        progress: &progress,
    };
    let next = AtomicUsize::new(0);
    std::thread::scope(|threads| {
        for _ in 0..AT_ONCE.min(photos.len()) {
            threads.spawn(|| {
                while let Some(photo) = photos.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if stop.stopped() {
                        break;
                    }
                    let done = run.photo(photo);
                    let mut state = lock(&run.state);
                    state.0.done += 1;
                    match done {
                        Ok(left) => {
                            state.1.photos += 1;
                            state.1.left += left;
                        }
                        Err(_) if stop.stopped() => {}
                        Err(e) => {
                            // Every other photo would be refused as well.
                            if matches!(e, Error::SignedOut) {
                                stop.stop();
                            }
                            state.1.failed.push((photo.name.clone(), e.to_string()));
                        }
                    }
                    progress(state.0);
                }
            });
        }
    });
    run.state.into_inner().unwrap_or_else(|e| e.into_inner()).1
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|e| e.into_inner())
}

struct Run<'a, P> {
    client: &'a Client,
    folder: &'a Path,
    stop: &'a Stop,
    /// The names this export has given out, in lower case, as a Mac's disk
    /// compares them.
    names: Mutex<HashSet<String>>,
    state: Mutex<(Progress, Exported)>,
    progress: &'a P,
}

impl<P: Fn(Progress) + Sync> Run<'_, P> {
    /// Writes one photo's files. How many sidecars were left alone.
    fn photo(&self, photo: &Photo) -> Result<usize, Error> {
        let detail = self.tried(|| self.client.photo(&photo.href))?;
        let mut files: Vec<PhotoFile> = detail.latest().cloned().collect();
        files.sort_by_key(|f| f.role != "sidecar");
        let mut left = 0;
        for (file, (to, there)) in files.iter().zip(self.place(&files)) {
            match there {
                There::Same => self.wrote(file.bytes),
                There::Other => {
                    left += 1;
                    self.wrote(file.bytes);
                }
                There::Nothing => self.tried(|| self.fetch(file, &to))?,
            }
        }
        Ok(left)
    }

    fn wrote(&self, bytes: u64) {
        let mut state = lock(&self.state);
        state.0.bytes += bytes;
        (self.progress)(state.0);
    }

    /// `ask`, again after a wait when what went wrong may pass.
    fn tried<T>(&self, ask: impl Fn() -> Result<T, Error>) -> Result<T, Error> {
        let mut wait = Duration::from_secs(1);
        for _ in 1..TRIES {
            match ask() {
                Err(e) if e.retry() && !self.stop.wait(wait) => wait *= 2,
                answer => return answer,
            }
        }
        ask()
    }

    fn fetch(&self, file: &PhotoFile, to: &Path) -> Result<(), Error> {
        // Beside where it goes, so that taking its name is one step.
        let coming = self.folder.join(format!(".dither-{}.part", file.id));
        let failed = |e: std::io::Error| Error::Answer(e.to_string());
        // As long as a poor connection needs.
        let time = Duration::from_secs(120 + file.bytes / 50_000);
        let mut told = 0;
        let fetched = self
            .client
            .download(
                &file.href,
                &coming,
                file.bytes,
                time,
                self.stop,
                |got, _| {
                    // Every piece would be many thousand a second.
                    if got - told >= 1 << 20 {
                        self.wrote(got - told);
                        told = got;
                    }
                },
            )
            .and_then(|()| match same(&coming, file).map_err(failed)? {
                true => put(&coming, to).map_err(failed),
                false => Err(Error::Network("it arrived damaged".into())),
            });
        match fetched {
            Ok(()) => self.wrote(file.bytes - told),
            Err(_) => {
                let _ = std::fs::remove_file(&coming);
                lock(&self.state).0.bytes -= told;
            }
        }
        fetched
    }

    /// Where each of a photo's files goes, and what is there.
    fn place(&self, files: &[PhotoFile]) -> Vec<(PathBuf, There)> {
        let plain = plain(files);
        let mut names = lock(&self.names);
        for n in 1.. {
            let named: Vec<String> = plain.iter().map(|name| numbered(name, n)).collect();
            if named.iter().any(|n| names.contains(&n.to_lowercase())) {
                continue;
            }
            let placed: Vec<(PathBuf, There)> = (named.iter().zip(files))
                .map(|(name, file)| {
                    let to = self.folder.join(name);
                    let there = there(&to, file);
                    (to, there)
                })
                .collect();
            let mut originals = (placed.iter().zip(files)).filter(|(_, f)| f.role != "sidecar");
            // A sidecar that differs is this photo's own when the photo is
            // there beside it, and another's when it is not.
            let beside = originals.clone().any(|((_, t), _)| *t == There::Same);
            let taken = originals.any(|((_, t), _)| *t == There::Other)
                || !beside && placed.iter().any(|(_, t)| *t == There::Other);
            if !taken {
                names.extend(named.iter().map(|n| n.to_lowercase()));
                return placed;
            }
        }
        unreachable!("there is always another number")
    }
}

/// What is at a file's place already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum There {
    Nothing,
    /// The very same bytes.
    Same,
    Other,
}

fn there(at: &Path, file: &PhotoFile) -> There {
    match std::fs::symlink_metadata(at) {
        Err(_) => There::Nothing,
        Ok(_) if same(at, file).unwrap_or(false) => There::Same,
        Ok(_) => There::Other,
    }
}

/// Whether the file at `path` holds `file`'s bytes.
fn same(path: &Path, file: &PhotoFile) -> std::io::Result<bool> {
    let mut at = std::fs::File::open(path)?;
    if at.metadata()?.len() != file.bytes {
        return Ok(false);
    }
    let mut sum = Sha256::new();
    let mut piece = vec![0; 256 << 10];
    loop {
        match at.read(&mut piece)? {
            0 => {
                let sum = sum.finalize();
                let hex: String = sum.iter().map(|b| format!("{b:02x}")).collect();
                return Ok(hex == file.sha256);
            }
            n => sum.update(&piece[..n]),
        }
    }
}

/// Gives the file at `from` the name `to`, unless something has taken it
/// since it was looked for.
fn put(from: &Path, to: &Path) -> std::io::Result<()> {
    // A second name for the file, which fails where a rename would replace.
    match std::fs::hard_link(from, to) {
        Ok(()) => std::fs::remove_file(from),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        // A disk without them, as memory cards' are.
        Err(_) if to.exists() => Err(std::io::ErrorKind::AlreadyExists.into()),
        Err(_) => std::fs::rename(from, to),
    }
}

/// The names of a photo's files, each one a name alone and unlike the
/// others.
fn plain(files: &[PhotoFile]) -> Vec<String> {
    let mut seen = HashSet::new();
    files
        .iter()
        .map(|file| {
            let name: String = (file.name.chars())
                .map(|c| match c {
                    '/' | '\\' | ':' => '_',
                    c if c.is_control() => '_',
                    c => c,
                })
                .collect();
            // Hidden files, `.` and `..` among them.
            let name = match name.trim_start_matches('.') {
                "" => file.id.clone(),
                name => name.to_string(),
            };
            (1..)
                .map(|n| numbered(&name, n))
                .find(|name| seen.insert(name.to_lowercase()))
                .expect("there is always another number")
        })
        .collect()
}

/// `name` as the `n`th of that name: the number goes before what follows the
/// photo's own name, which for `DSCF0001.RAF.xmp` is both extensions.
fn numbered(name: &str, n: usize) -> String {
    if n == 1 {
        return name.into();
    }
    let known = |name: &str| {
        let extension = name.rsplit_once('.').map(|(_, e)| e.to_lowercase());
        extension.is_some_and(|e| EXTENSIONS.contains(&e.as_str()))
    };
    let at = match name.rfind('.') {
        Some(last) if name[last..].eq_ignore_ascii_case(".xmp") && known(&name[..last]) => {
            name[..last].rfind('.').unwrap_or(last)
        }
        Some(last) => last,
        None => name.len(),
    };
    format!("{} {n}{}", &name[..at], &name[at..])
}

#[cfg(test)]
mod tests;
