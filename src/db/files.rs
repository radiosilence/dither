//! The files a photo is: each kept as it arrived, and only ever added.

use super::*;
use crate::format::Format;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileRole {
    /// What the camera made: a raw, and the JPEG taken with it.
    Original,
    /// What an editor knows of the photo, beside it.
    Sidecar,
    /// A version someone edited.
    Edit,
    /// A finished picture made of it.
    Export,
}

impl rusqlite::types::FromSql for FileRole {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        Ok(match value.as_str()? {
            "original" => Self::Original,
            "sidecar" => Self::Sidecar,
            "edit" => Self::Edit,
            "export" => Self::Export,
            other => {
                return Err(rusqlite::types::FromSqlError::Other(
                    format!("unknown role {other}").into(),
                ));
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub id: String,
    pub photo: String,
    pub role: FileRole,
    pub format: Format,
    pub name: String,
    pub folder: String,
    pub bytes: u64,
    pub sha256: [u8; 32],
    /// The file it is a new version of.
    pub replaces: Option<String>,
    pub added_at: i64,
}

impl File {
    pub(super) fn from_row(r: &Row) -> Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            photo: r.get("photo")?,
            role: r.get("role")?,
            format: r.get("format")?,
            name: r.get("name")?,
            folder: r.get("folder")?,
            bytes: r.get::<_, i64>("bytes")? as u64,
            sha256: r.get("sha256")?,
            replaces: r.get("replaces")?,
            added_at: r.get("added_at")?,
        })
    }

    /// The extension it is given in an address.
    pub fn ext(&self) -> String {
        let ext = crate::format::extension(&self.name);
        if ext.is_empty() {
            self.format.name().into()
        } else {
            ext
        }
    }

    pub fn etag(&self) -> String {
        format!("\"{}\"", crate::hex::encode(&self.sha256[..12]))
    }
}

/// Which of a photo's current files its pictures are made of: the newest finished one, or else a picture the camera
/// made, before the raw beside it, whose own picture is often smaller, and either before a video, such as the moving
/// part of a phone's photo.
pub fn shown(files: &[File]) -> Option<&File> {
    let rank = |f: &&File| {
        let made = matches!(f.role, FileRole::Edit | FileRole::Export);
        let place = match (made, f.format) {
            (true, Format::Raw) => 2,
            (true, _) => 4,
            (false, Format::Raw) => 1,
            (false, format) if format.is_video() => 0,
            (false, _) => 3,
        };
        // Of the camera's own the first to come stays, and of the finished ones the last.
        let time = if made { f.added_at } else { -f.added_at };
        (place, time, std::cmp::Reverse(f.id.clone()))
    };
    files
        .iter()
        .filter(|f| f.format.kind().is_some())
        .max_by_key(rank)
}

/// Photo `photo`'s files that no other replaces, oldest first.
pub(super) fn current(c: &Connection, photo: &str) -> Result<Vec<File>> {
    c.prepare_cached(
        "SELECT * FROM files f WHERE photo = ?1 \
         AND NOT EXISTS (SELECT 1 FROM files WHERE replaces = f.id) ORDER BY added_at, id",
    )?
    .query_map([photo], File::from_row)?
    .collect()
}

/// The latest of photo `photo`'s sidecars, which one that comes is a new version of.
pub(super) fn sidecar(c: &Connection, photo: &str) -> Result<Option<String>> {
    c.prepare_cached(
        "SELECT id FROM files f WHERE photo = ?1 AND role = 'sidecar' \
         AND NOT EXISTS (SELECT 1 FROM files WHERE replaces = f.id AND photo = f.photo) \
         ORDER BY added_at DESC, id LIMIT 1",
    )?
    .query_row([photo], |r| r.get(0))
    .optional()
}

/// The file, and its photo, that one of these bytes for photo `photo` would be again: one of that photo's as they are
/// now, or, until it has one the camera made, an original of any photo out of the trash.
pub(super) fn same(
    c: &Connection,
    library: &str,
    photo: &str,
    sha256: &[u8; 32],
) -> Result<Option<(String, String)>> {
    c.prepare_cached(
        "SELECT f.id, p.id FROM files f JOIN photos p ON p.id = f.photo \
         WHERE f.library = ?1 AND f.sha256 = ?3 AND p.trashed_at IS NULL \
           AND (p.id = ?2 AND NOT EXISTS (SELECT 1 FROM files WHERE replaces = f.id) \
             OR f.role = 'original' \
               AND NOT EXISTS (SELECT 1 FROM files WHERE photo = ?2 AND role = 'original')) \
         ORDER BY p.id <> ?2, f.added_at LIMIT 1",
    )?
    .query_row(params![library, photo, sha256], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .optional()
}

/// Whether one of the files the camera made of photo `photo` is called `name`.
pub(super) fn made_as(c: &Connection, photo: &str, name: &str) -> Result<bool> {
    c.prepare_cached(
        "SELECT 1 FROM files WHERE photo = ?1 AND role = 'original' AND name = ?2 COLLATE NOCASE",
    )?
    .exists([photo, name])
}

/// The latest of the versions of photo `photo` that someone edited and called `name`.
pub(super) fn edit(c: &Connection, photo: &str, name: &str) -> Result<Option<String>> {
    c.prepare_cached(
        "SELECT id FROM files f WHERE photo = ?1 AND role = 'edit' AND name = ?2 COLLATE NOCASE \
         AND NOT EXISTS (SELECT 1 FROM files WHERE replaces = f.id) \
         ORDER BY added_at DESC, id LIMIT 1",
    )?
    .query_row([photo, name], |r| r.get(0))
    .optional()
}

/// The one photo that a file called `name` is of, by the name of what the camera made: among those `album` lists, if
/// any there has it, or else in all of `library`. None where several do, since cameras use the same names again.
pub(super) fn named(
    c: &Connection,
    library: &str,
    album: Option<&str>,
    name: &str,
) -> Result<Option<String>> {
    let stem = crate::format::stem(name);
    let found: Vec<(String, String, bool)> = c
        .prepare_cached(
            "SELECT f.name, f.photo, \
               EXISTS (SELECT 1 FROM album_photos WHERE album = ?4 AND photo = f.photo) \
             FROM files f JOIN photos p ON p.id = f.photo \
             WHERE f.library = ?1 AND f.role = 'original' AND p.trashed_at IS NULL \
               AND f.name >= ?2 COLLATE NOCASE AND f.name < ?3 COLLATE NOCASE",
        )?
        // What begins with the name and a dot: `/` is the character after one.
        .query_map(
            params![library, format!("{stem}."), format!("{stem}/"), album],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?
        .collect::<Result<_>>()?;
    let of = |listed: bool| {
        let photos: std::collections::HashSet<&String> = found
            .iter()
            .filter(|(name, _, here)| {
                (*here || !listed) && crate::format::stem(name).eq_ignore_ascii_case(stem)
            })
            .map(|(_, photo, _)| photo)
            .collect();
        photos
    };
    let mut photos = of(true);
    if photos.is_empty() {
        photos = of(false);
    }
    Ok(photos
        .iter()
        .next()
        .filter(|_| photos.len() == 1)
        .map(|photo| (*photo).clone()))
}

impl Db {
    /// Every file of photo `photo`, oldest first, replaced ones among them, if `who` is in its library.
    pub async fn files(&self, who: i64, photo: &str) -> Result<Vec<File>> {
        let photo = photo.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "SELECT * FROM files WHERE photo = ?2 AND library IN ({READS}) ORDER BY added_at, id"
            ))?
            .query_map(params![who, photo], File::from_row)?
            .collect()
        })
        .await
    }

    /// File `id`, if `who` is in its library.
    pub async fn file(&self, who: i64, id: &str) -> Result<Option<File>> {
        let id = id.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "SELECT * FROM files WHERE id = ?2 AND library IN ({READS})"
            ))?
            .query_row(params![who, id], File::from_row)
            .optional()
        })
        .await
    }

    /// Which photo of `library` each of `hashes` is a file of, for those it has, if `who` is in it: what a client
    /// asks before it sends files that may be there. It answers for this library alone.
    pub async fn known(
        &self,
        who: i64,
        library: &str,
        hashes: Vec<[u8; 32]>,
    ) -> Result<Vec<([u8; 32], String)>> {
        let library = library.to_string();
        self.run(move |c| {
            let mut find = c.prepare_cached(&format!(
                "SELECT f.photo FROM files f JOIN photos p ON p.id = f.photo \
                 WHERE f.library = ?2 AND f.library IN ({READS}) AND f.sha256 = ?3 \
                   AND p.trashed_at IS NULL ORDER BY f.added_at LIMIT 1"
            ))?;
            let mut out = Vec::new();
            for hash in hashes {
                let photo = find
                    .query_row(params![who, library, hash], |r| r.get(0))
                    .optional()?;
                out.extend(photo.map(|photo| (hash, photo)));
            }
            Ok(out)
        })
        .await
    }
}
