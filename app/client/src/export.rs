//! Photos' files written to a folder as they arrived, for an editor to open.
//!
//! Every file of a photo goes, in its latest version: a raw, the JPEG beside
//! it and the sidecar with its adjustments. Files of one photo keep names
//! that differ only in their extensions, since that is how editors know they
//! belong together: where something else has the name, whatever its extension,
//! the whole photo is numbered (`DSCF0001 2.RAF`, `DSCF0001 2.xmp`).
//!
//! What an editor has written to in the folder since an export is left, except
//! that a sidecar gives way to the library's where the settings say so
//! ([`Exporting`]). One still as an earlier export wrote it always gives way
//! to a later version. Sidecars are written before the
//! files they are for, and each file takes its name only once it is whole, so
//! an editor watching the folder never reads half a photo.

use std::collections::HashSet;
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::Stop;
use crate::api::{Client, Error, Photo, PhotoFile};
use crate::config::Exporting;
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
    /// Files changed in the folder since they were exported, and left.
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
    settings: Exporting,
    stop: &Stop,
    progress: impl Fn(Progress) + Sync,
) -> Exported {
    let run = Run {
        client,
        folder,
        settings,
        stop,
        before: (std::fs::read_dir(folder).into_iter().flatten().flatten())
            .map(|entry| stem(&entry.file_name().to_string_lossy()))
            .collect(),
        given: Mutex::default(),
        run: fastrand::u64(..),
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
    settings: Exporting,
    stop: &'a Stop,
    /// The names in the folder as the export began, and those it has given
    /// to photos, as [`stem`] has them.
    before: HashSet<String>,
    given: Mutex<HashSet<String>>,
    /// Keeps the files on their way here apart from another export's.
    run: u64,
    state: Mutex<(Progress, Exported)>,
    progress: &'a P,
}

impl<P: Fn(Progress) + Sync> Run<'_, P> {
    /// Writes one photo's files. How many were left as they were.
    fn photo(&self, photo: &Photo) -> Result<usize, Error> {
        let detail = self.tried(|| self.client.photo(&photo.href))?;
        let mut files: Vec<PhotoFile> = detail.latest().cloned().collect();
        files.sort_by_key(|f| f.role != "sidecar");
        let earlier: Vec<&PhotoFile> = (detail.files.iter())
            .filter(|f| f.role == "sidecar" && !files.contains(f))
            .collect();
        let mut left = 0;
        for (file, (to, there)) in files.iter().zip(self.place(&files, &earlier)) {
            match there {
                There::Same => self.wrote(file.bytes),
                There::Other if file.role == "sidecar" && self.settings.overwrite_xmp => {
                    self.tried(|| self.fetch(file, &to, |_| true))?;
                }
                There::Other => {
                    left += 1;
                    self.wrote(file.bytes);
                }
                There::Earlier => {
                    // Read again: an editor may have written to it meanwhile.
                    let still = |to: &Path| which(to, &earlier).is_ok_and(|f| f.is_some());
                    self.tried(|| self.fetch(file, &to, still))?;
                }
                There::Nothing => self.tried(|| self.fetch(file, &to, |_| false))?,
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

    /// Writes `file` at `to`: over what is there if `over` says so of it once
    /// the file has come, and otherwise only where nothing is.
    fn fetch(
        &self,
        file: &PhotoFile,
        to: &Path,
        over: impl Fn(&Path) -> bool,
    ) -> Result<(), Error> {
        // Beside where it goes, so that taking its name is one step.
        let coming = format!(".dither-{}-{:x}.part", file.id, self.run);
        let coming = self.folder.join(coming);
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
            .and_then(|()| {
                if !holds(&coming, file) {
                    return Err(Error::Network("it arrived damaged".into()));
                }
                if over(to) {
                    return std::fs::rename(&coming, to).map_err(failed);
                }
                match put(&coming, to) {
                    // Another export of it was first.
                    Err(e) if e.kind() == ErrorKind::AlreadyExists && holds(to, file) => Ok(()),
                    put => put.map_err(failed),
                }
            });
        let _ = std::fs::remove_file(&coming);
        match fetched {
            Ok(()) => self.wrote(file.bytes - told),
            Err(_) => lock(&self.state).0.bytes -= told,
        }
        fetched
    }

    /// Where each of a photo's files goes, and what is there. `earlier` are
    /// the sidecars these replace.
    fn place(&self, files: &[PhotoFile], earlier: &[&PhotoFile]) -> Vec<(PathBuf, There)> {
        let plain = plain(files);
        let mut given = lock(&self.given);
        for n in 1.. {
            let named: Vec<String> = plain.iter().map(|name| numbered(name, n)).collect();
            let stems: Vec<String> = named.iter().map(|name| stem(name)).collect();
            if stems.iter().any(|stem| given.contains(stem)) {
                continue;
            }
            let placed: Vec<(PathBuf, There)> = (named.iter().zip(files))
                .map(|(name, file)| {
                    let to = self.folder.join(name);
                    let there = there(&to, file, earlier);
                    (to, there)
                })
                .collect();
            let originals = || {
                (placed.iter().zip(files))
                    .filter(|(_, f)| f.role != "sidecar")
                    .map(|((_, there), _)| *there)
            };
            // This photo, exported before: one of its originals is there, or
            // its sidecar alone where that export stopped.
            let ours = originals().any(|t| t == There::Same)
                || originals().all(|t| t == There::Nothing)
                    && (placed.iter()).any(|(_, t)| matches!(t, There::Same | There::Earlier));
            let taken = !ours
                && (stems.iter().any(|stem| self.before.contains(stem))
                    || placed.iter().any(|(_, t)| *t != There::Nothing));
            if !taken {
                given.extend(stems);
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
    /// The bytes of a version it replaces.
    Earlier,
    Other,
}

fn there(at: &Path, file: &PhotoFile, earlier: &[&PhotoFile]) -> There {
    if std::fs::symlink_metadata(at).is_err() {
        return There::Nothing;
    }
    let mut versions = vec![file];
    if file.role == "sidecar" {
        versions.extend(earlier);
    }
    match which(at, &versions) {
        Ok(Some(found)) if found.id == file.id => There::Same,
        Ok(Some(_)) => There::Earlier,
        _ => There::Other,
    }
}

/// Whether the file at `path` holds `file`'s bytes.
fn holds(path: &Path, file: &PhotoFile) -> bool {
    which(path, &[file]).is_ok_and(|f| f.is_some())
}

/// The first of `files` whose bytes the file at `path` holds.
fn which<'a>(path: &Path, files: &[&'a PhotoFile]) -> std::io::Result<Option<&'a PhotoFile>> {
    let mut at = std::fs::File::open(path)?;
    let bytes = at.metadata()?.len();
    if files.iter().all(|f| f.bytes != bytes) {
        return Ok(None);
    }
    let mut sum = Sha256::new();
    let mut piece = vec![0; 256 << 10];
    loop {
        match at.read(&mut piece)? {
            0 => break,
            n => sum.update(&piece[..n]),
        }
    }
    let sum: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(files.iter().find(|f| f.sha256 == sum).copied())
}

/// Gives the file at `from` the name `to`, unless something has taken it
/// since it was looked for.
fn put(from: &Path, to: &Path) -> std::io::Result<()> {
    // A second name for the file, which fails where a rename would replace.
    match std::fs::hard_link(from, to) {
        Ok(()) => std::fs::remove_file(from),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(e),
        // A disk without them, as memory cards' are.
        Err(_) if to.exists() => Err(ErrorKind::AlreadyExists.into()),
        Err(_) => std::fs::rename(from, to),
    }
}

/// The names of a photo's files, each one a name alone and unlike the
/// others. Its originals and sidecars are all named as its first original is:
/// a sidecar edited beside `DSCF0001 2.RAF` arrives as `DSCF0001 2.xmp`, for
/// a photo the library has as `DSCF0001.RAF`.
fn plain(files: &[PhotoFile]) -> Vec<String> {
    let names: Vec<String> = (files.iter())
        .map(|file| {
            let name: String = (file.name.chars())
                .map(|c| match c {
                    '/' | '\\' | ':' => '_',
                    c if c.is_control() => '_',
                    c => c,
                })
                .collect();
            // Hidden files, `.` and `..` among them.
            match name.trim_start_matches('.') {
                "" => file.id.clone(),
                name => name.to_string(),
            }
        })
        .collect();
    let first = files.iter().position(|f| f.role == "original");
    let shared = first.map(|n| names[n].split_at(extensions(&names[n])).0);
    let mut seen = HashSet::new();
    (names.iter().zip(files))
        .map(|(name, file)| {
            let name = match (shared, file.role.as_str()) {
                (Some(stem), "original" | "sidecar") => {
                    format!("{stem}{}", &name[extensions(name)..])
                }
                _ => name.clone(),
            };
            (1..)
                .map(|n| numbered(&name, n))
                .find(|name| seen.insert(name.to_lowercase()))
                .expect("there is always another number")
        })
        .collect()
}

/// Where what follows a photo's own name begins in `name`, which for
/// `DSCF0001.RAF.xmp` is both extensions.
fn extensions(name: &str) -> usize {
    let known = |name: &str| {
        let extension = name.rsplit_once('.').map(|(_, e)| e.to_lowercase());
        extension.is_some_and(|e| EXTENSIONS.contains(&e.as_str()))
    };
    match name.rfind('.') {
        Some(last) if name[last..].eq_ignore_ascii_case(".xmp") && known(&name[..last]) => {
            name[..last].rfind('.').unwrap_or(last)
        }
        Some(last) => last,
        None => name.len(),
    }
}

/// The name a photo's files share, in lower case, as a Mac's disk compares
/// them.
fn stem(name: &str) -> String {
    name[..extensions(name)].to_lowercase()
}

/// `name` as the `n`th of that name.
fn numbered(name: &str, n: usize) -> String {
    if n == 1 {
        return name.into();
    }
    let (stem, extensions) = name.split_at(extensions(name));
    format!("{stem} {n}{extensions}")
}

#[cfg(test)]
mod tests;
