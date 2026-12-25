//! What the app keeps between launches, so it opens on what it last showed
//! and draws a picture it has seen without asking for it again: the account
//! as the server described it, its albums, each album read, and the pictures
//! fetched, as files under the cache directory. Each account on each server
//! has a directory of its own, deleted when it signs out, so nothing of one
//! account is ever drawn for another.
//!
//! The server stays the truth: what is kept is drawn at once and read again
//! behind it. A picture is kept by its path, whose bytes never change (a copy
//! made again is at another), so a kept one never goes
//! stale; pictures are let go oldest-read first once they pass a budget
//! ([`Cache::trim`]). A private album's pictures are kept too: the server
//! tells browsers not to store them, but this is their owner's own device.
//! Nothing here is worth an error: a file that cannot be read or written is
//! a cache miss.

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::api::{AlbumDetail, Albums, Me, Photos};

/// How much the kept pictures may take before the oldest-read are let go:
/// some thousands of thumbnails and the display copies last looked at.
pub const PICTURES_BUDGET: u64 = 256 * 1024 * 1024;

/// How many of the library's photos are kept, the newest: as many as the
/// server answers with at a time.
const PHOTOS_KEPT: usize = 200;

/// One account's kept library.
#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    /// The cache for `username` on `server`, under `root`.
    pub fn new(root: &Path, server: &str, username: &str) -> Self {
        let server = server.trim_end_matches('/');
        Self {
            dir: root.join(format!("{:016x}", fnv(&format!("{server}\n{username}")))),
        }
    }

    /// The account as last kept, unless a server too old for this app said
    /// it.
    pub fn me(&self) -> Option<Me> {
        read(&self.dir.join("me.json")).filter(Me::current)
    }

    pub fn keep_me(&self, me: &Me) {
        write_json(&self.dir.join("me.json"), me);
    }

    pub fn albums(&self) -> Option<Albums> {
        read(&self.dir.join("albums.json"))
    }

    pub fn keep_albums(&self, albums: &Albums) {
        write_json(&self.dir.join("albums.json"), albums);
    }

    pub fn photos(&self) -> Option<Photos> {
        read(&self.dir.join("photos.json"))
    }

    /// Keeps the newest [`PHOTOS_KEPT`] of `photos`. Where the rest are is
    /// asked of the server again.
    pub fn keep_photos(&self, photos: &Photos) {
        let kept = Photos {
            photos: photos.photos.iter().take(PHOTOS_KEPT).cloned().collect(),
            next: None,
        };
        write_json(&self.dir.join("photos.json"), &kept);
    }

    /// Every album kept, by id.
    pub fn details(&self) -> HashMap<String, AlbumDetail> {
        let Ok(entries) = fs::read_dir(self.dir.join("albums")) else {
            return HashMap::new();
        };
        entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| read::<AlbumDetail>(&e.path()))
            .map(|d| (d.album.id.clone(), d))
            .collect()
    }

    pub fn keep_album(&self, detail: &AlbumDetail) {
        write_json(&self.album_file(&detail.album.id), detail);
    }

    /// An album deleted, here or elsewhere.
    pub fn forget_album(&self, id: &str) {
        let _ = fs::remove_file(self.album_file(id));
    }

    fn album_file(&self, id: &str) -> PathBuf {
        self.dir.join("albums").join(format!("{}.json", name(id)))
    }

    /// The picture at `path` as it was fetched, if it was kept. Reading it
    /// counts as using it, for [`Cache::trim`].
    pub fn picture(&self, path: &str) -> Option<Vec<u8>> {
        let file = self.picture_file(path);
        let bytes = fs::read(&file).ok()?;
        if let Ok(f) = fs::File::options().append(true).open(&file) {
            let _ = f.set_modified(SystemTime::now());
        }
        Some(bytes)
    }

    /// Keeps a picture, unless the account's directory is gone: a fetch
    /// that lands after the account signed out leaves nothing behind. The
    /// directory is made by the account's other writes, which a session's
    /// start begins with.
    pub fn keep_picture(&self, path: &str, bytes: &[u8]) {
        let pictures = self.dir.join("pictures");
        if !self.dir.is_dir() {
            return;
        }
        match fs::create_dir(&pictures) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return,
        }
        write_in(&pictures, &self.picture_file(path), bytes);
    }

    fn picture_file(&self, path: &str) -> PathBuf {
        self.dir.join("pictures").join(name(path))
    }

    /// Lets go of the pictures read longest ago until those kept take under
    /// three quarters of `budget`, once they take more than it, so a trim is
    /// not needed again after the next picture.
    pub fn trim(&self, budget: u64) {
        let Ok(entries) = fs::read_dir(self.dir.join("pictures")) else {
            return;
        };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                meta.is_file().then(|| {
                    (
                        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        meta.len(),
                        e.path(),
                    )
                })
            })
            .collect();
        let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
        if total <= budget {
            return;
        }
        files.sort_unstable_by_key(|(used, _, _)| *used);
        for (_, len, path) in files {
            if total <= budget / 4 * 3 {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total -= len;
            }
        }
    }

    /// Everything kept for this account, gone: it signed out.
    pub fn clear(&self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// `key` as one file name, every byte that is not a letter, a digit, `.` or
/// `-` written as `_` and its hex, so no two keys share a name and none
/// leaves the directory.
fn name(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for b in key.bytes() {
        if b.is_ascii_alphanumeric() || b == b'.' || b == b'-' {
            out.push(b as char);
        } else {
            out.push_str(&format!("_{b:02x}"));
        }
    }
    if out.starts_with('.') {
        out.insert(0, '_');
    }
    out
}

/// FNV-1a: a hash that is the same on every build, which std's is not
/// promised to be, so an account finds its directory after an update.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn read<T: DeserializeOwned>(file: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}

fn write_json(file: &Path, value: &impl Serialize) {
    if let Ok(bytes) = serde_json::to_vec(value) {
        write(file, &bytes);
    }
}

/// `bytes` at `file`, whole or not at all: written beside it, then moved
/// over it, so a reader never finds half a file.
fn write(file: &Path, bytes: &[u8]) {
    let Some(dir) = file.parent() else { return };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    write_in(dir, file, bytes);
}

/// `write`, in `dir`, which must already be there.
fn write_in(dir: &Path, file: &Path, bytes: &[u8]) {
    let partial = dir.join(format!(".partial-{:016x}", fastrand::u64(..)));
    let written = fs::File::create(&partial)
        .and_then(|mut f| f.write_all(bytes))
        .and_then(|()| fs::rename(&partial, file));
    if written.is_err() {
        let _ = fs::remove_file(&partial);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Album, Photo};

    fn cache(root: &Path) -> Cache {
        Cache::new(root, "https://dither.example/", "ada")
    }

    #[test]
    fn keeps_and_reads_the_library() {
        let root = tempfile::tempdir().unwrap();
        let cache = cache(root.path());
        assert!(cache.albums().is_none());
        let album = Album {
            id: "abc".into(),
            title: "meteor day".into(),
            ..Album::default()
        };
        let albums = Albums {
            albums: vec![album.clone()],
            ..Albums::default()
        };
        cache.keep_albums(&albums);
        assert_eq!(cache.albums(), Some(albums));
        let detail = AlbumDetail {
            album,
            ..AlbumDetail::default()
        };
        cache.keep_album(&detail);
        assert_eq!(cache.details().get("abc"), Some(&detail));
        cache.forget_album("abc");
        assert!(cache.details().is_empty());
    }

    #[test]
    fn keeps_the_newest_photos() {
        let root = tempfile::tempdir().unwrap();
        let cache = cache(root.path());
        assert!(cache.photos().is_none());
        let photos: Vec<Photo> = (0..PHOTOS_KEPT + 1)
            .map(|n| Photo {
                id: n.to_string(),
                ..Photo::default()
            })
            .collect();
        cache.keep_photos(&Photos {
            photos: photos.clone(),
            next: Some("/api/photos?after=1.x".into()),
        });
        let kept = cache.photos().unwrap();
        assert_eq!(kept.photos, photos[..PHOTOS_KEPT]);
        assert_eq!(kept.next, None);
    }

    #[test]
    fn keeps_no_picture_once_cleared() {
        let root = tempfile::tempdir().unwrap();
        let cache = cache(root.path());
        cache.keep_me(&Me::default());
        cache.clear();
        cache.keep_picture("/t/abc.webp", b"webp");
        assert!(!cache.dir.exists(), "a late fetch made the directory again");
    }

    #[test]
    fn keeps_pictures_by_path() {
        let root = tempfile::tempdir().unwrap();
        let cache = cache(root.path());
        cache.keep_me(&Me::default());
        assert!(cache.picture("/t/abc.webp").is_none());
        cache.keep_picture("/t/abc.webp", b"webp");
        assert_eq!(cache.picture("/t/abc.webp").as_deref(), Some(&b"webp"[..]));
        assert!(cache.picture("/d/abc.webp").is_none());
    }

    #[test]
    fn names_stay_in_their_directory_and_apart() {
        assert_eq!(name("/t/abc.webp"), "_2ft_2fabc.webp");
        assert_eq!(name(".."), "_..");
        assert_ne!(name("a/b"), name("a_2fb"));
    }

    #[test]
    fn accounts_keep_apart() {
        let root = tempfile::tempdir().unwrap();
        let ada = cache(root.path());
        let bob = Cache::new(root.path(), "https://dither.example", "bob");
        ada.keep_me(&Me::default());
        bob.keep_me(&Me::default());
        ada.keep_picture("/t/abc.webp", b"ada's");
        assert!(bob.picture("/t/abc.webp").is_none());
        // The same server written with or without its slash.
        let again = Cache::new(root.path(), "https://dither.example", "ada");
        assert!(again.picture("/t/abc.webp").is_some());
        ada.clear();
        assert!(again.picture("/t/abc.webp").is_none());
    }

    #[test]
    fn trims_the_oldest_read_first() {
        let root = tempfile::tempdir().unwrap();
        let cache = cache(root.path());
        cache.keep_me(&Me::default());
        let day = std::time::Duration::from_secs(86_400);
        for (i, path) in ["/t/a", "/t/b", "/t/c", "/t/d"].iter().enumerate() {
            cache.keep_picture(path, &[0; 100]);
            let file = fs::File::options()
                .append(true)
                .open(cache.picture_file(path))
                .unwrap();
            file.set_modified(SystemTime::now() - day * (10 - i as u32))
                .unwrap();
        }
        // Read now: the newest, though kept first.
        cache.picture("/t/a").unwrap();
        let kept = |path| cache.picture_file(path).exists();
        cache.trim(400);
        assert!(kept("/t/b"), "within the budget");
        cache.trim(300);
        assert!(kept("/t/a"));
        assert!(!kept("/t/b"));
        assert!(!kept("/t/c"));
        assert!(kept("/t/d"));
    }
}
