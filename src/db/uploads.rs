//! Uploads in progress: a batch begun, each file's bytes received, the photo each becomes a file of, and those
//! refused, failed or left behind.

use std::collections::{HashMap, HashSet};

use super::*;
use crate::format::{Format, stem};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    pub id: String,
    pub library: String,
    /// Who sends it.
    pub account: i64,
    pub import: String,
    /// The photo it will be a file of.
    pub photo: String,
    /// The album that is to list it.
    pub album: Option<String>,
    pub position: i64,
    pub name: String,
    pub folder: String,
    pub size: u64,
    pub received: u64,
    /// What it became, once it is in.
    pub file: Option<String>,
    pub error: Option<String>,
    pub created_at: i64,
    /// Its videos are kept as recorded rather than converted.
    pub as_recorded: bool,
}

impl Upload {
    fn from_row(r: &Row) -> Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            library: r.get("library")?,
            account: r.get("account")?,
            import: r.get("import")?,
            photo: r.get("photo")?,
            album: r.get("album")?,
            position: r.get("position")?,
            name: r.get("name")?,
            folder: r.get("folder")?,
            size: r.get::<_, i64>("size")? as u64,
            received: r.get::<_, i64>("received")? as u64,
            file: r.get("file")?,
            error: r.get("error")?,
            created_at: r.get("created_at")?,
            as_recorded: r.get("as_recorded")?,
        })
    }
}

/// A batch of files someone is about to send.
#[derive(Debug, Clone, Default)]
pub struct Batch {
    /// The album that is to list them.
    pub album: Option<String>,
    /// The import they are more of, or a new one.
    pub import: Option<String>,
    /// What sends them, for the import.
    pub source: String,
    pub as_recorded: bool,
    pub files: Vec<Declared>,
}

/// A file of a [`Batch`].
#[derive(Debug, Clone, Default)]
pub struct Declared {
    pub name: String,
    /// The folder it is in, within what is sent.
    pub folder: String,
    pub size: u64,
    /// The photo it is a file of: one there is, or an id its sender made for it. Left out, files of one folder whose
    /// names differ only in their extensions are one photo.
    pub photo: Option<String>,
}

/// Why a batch could not begin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// There is no such library, album or import that its sender may change.
    NotFound,
    /// A photo's id is not one, or is another library's.
    BadPhoto,
}

/// A file that is in the store and is to be recorded.
#[derive(Debug, Clone)]
pub struct Arrived {
    pub id: String,
    pub format: Format,
    pub bytes: u64,
    pub sha256: [u8; 32],
}

/// What became of a file as it was recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    /// It is a file of this photo.
    Added { photo: String },
    /// The library has these bytes as this photo, which the album now lists. The stored copy is not needed.
    Known { photo: String },
    /// The upload ended another way first: cancelled, or its album deleted.
    Ended,
    /// It is a sidecar, and there is no photo for it to be beside, nor one on its way.
    Alone,
}

impl Db {
    /// One upload per file, to be listed at the end of the album, if there is one, in the order given.
    pub async fn begin_uploads(
        &self,
        who: i64,
        library: &str,
        batch: Batch,
    ) -> Result<std::result::Result<Vec<Upload>, Refused>> {
        let library = library.to_string();
        self.write(move |w| {
            if !w.may(who, &library)? {
                return Ok(Err(Refused::NotFound));
            }
            let start = match &batch.album {
                Some(album) => {
                    let there = w
                        .prepare_cached("SELECT 1 FROM albums WHERE id = ?1 AND library = ?2")?
                        .exists([album, &library])?;
                    if !there {
                        return Ok(Err(Refused::NotFound));
                    }
                    albums::reserve(w, &library, album, batch.files.len())?
                }
                None => 0,
            };
            let import = match &batch.import {
                Some(id) => {
                    let there = w
                        .prepare_cached(
                            "SELECT 1 FROM imports WHERE id = ?1 AND library = ?2 AND account = ?3",
                        )?
                        .exists(params![id, library, who])?;
                    if !there {
                        return Ok(Err(Refused::NotFound));
                    }
                    id.clone()
                }
                None => {
                    let id = crate::id::new();
                    let n = w.change(&library)?;
                    w.execute(
                        "INSERT INTO imports (id, library, account, source, began_at, change) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![id, library, who, batch.source, now(), n],
                    )?;
                    id
                }
            };
            // Cameras use the same names again, so only files of one folder belong together by theirs, and two of the
            // very same name do not.
            let mut groups: HashMap<(String, String), (String, HashSet<String>)> = HashMap::new();
            let created_at = now();
            let mut uploads = Vec::with_capacity(batch.files.len());
            for (i, file) in batch.files.into_iter().enumerate() {
                let photo = match file.photo {
                    Some(id) => {
                        let elsewhere = w
                            .prepare_cached("SELECT 1 FROM photos WHERE id = ?1 AND library <> ?2")?
                            .exists([&id, &library])?;
                        if elsewhere || !crate::id::valid(&id) {
                            return Ok(Err(Refused::BadPhoto));
                        }
                        id
                    }
                    None => {
                        let name = file.name.to_lowercase();
                        let group = (file.folder.clone(), stem(&name).to_string());
                        let (photo, names) = groups.entry(group).or_default();
                        if photo.is_empty() || names.contains(&name) {
                            *photo = crate::id::new();
                            names.clear();
                        }
                        names.insert(name);
                        photo.clone()
                    }
                };
                let upload = Upload {
                    id: crate::id::new(),
                    library: library.clone(),
                    account: who,
                    import: import.clone(),
                    photo,
                    album: batch.album.clone(),
                    position: start + i as i64,
                    name: file.name,
                    folder: file.folder,
                    size: file.size,
                    received: 0,
                    file: None,
                    error: None,
                    created_at,
                    as_recorded: batch.as_recorded,
                };
                w.prepare_cached(
                    "INSERT INTO uploads (id, library, account, import, photo, album, position, name, folder, \
                       size, as_recorded, created_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                )?
                .execute(params![
                    upload.id,
                    upload.library,
                    who,
                    upload.import,
                    upload.photo,
                    upload.album,
                    upload.position,
                    upload.name,
                    upload.folder,
                    upload.size as i64,
                    upload.as_recorded,
                    created_at
                ])?;
                uploads.push(upload);
            }
            Ok(Ok(uploads))
        })
        .await
    }

    /// Upload `id`, if it is `who`'s.
    pub async fn upload(&self, who: i64, id: &str) -> Result<Option<Upload>> {
        let id = id.to_string();
        self.run(move |c| {
            c.prepare_cached("SELECT * FROM uploads WHERE id = ?1 AND account = ?2")?
                .query_row(params![id, who], Upload::from_row)
                .optional()
        })
        .await
    }

    /// Whether there is an upload `id`, for the sweep of the files they arrive in.
    pub async fn has_upload(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.run(move |c| {
            c.prepare_cached("SELECT 1 FROM uploads WHERE id = ?1")?
                .exists([id])
        })
        .await
    }

    /// Whether more files of photo `photo` are on their way.
    pub async fn gathering(&self, photo: &str) -> Result<bool> {
        let photo = photo.to_string();
        self.run_quiet(move |c| {
            c.prepare_cached(
                "SELECT 1 FROM uploads WHERE photo = ?1 AND file IS NULL AND error IS NULL",
            )?
            .exists([photo])
        })
        .await
    }

    /// False when the upload is not `who`'s or has ended.
    pub async fn set_received(&self, who: i64, id: &str, received: u64) -> Result<bool> {
        let id = id.to_string();
        self.run_quiet(move |c| {
            c.execute(
                "UPDATE uploads SET received = ?1 \
                 WHERE id = ?2 AND account = ?3 AND file IS NULL AND error IS NULL",
                params![received as i64, id, who],
            )
            .map(|n| n == 1)
        })
        .await
    }

    /// End an upload that has not ended, recording why.
    pub async fn fail_upload(&self, who: i64, id: &str, error: &str) -> Result<()> {
        let (id, error) = (id.to_string(), error.to_string());
        self.run(move |c| {
            c.execute(
                "UPDATE uploads SET error = ?1 \
                 WHERE id = ?2 AND account = ?3 AND file IS NULL AND error IS NULL",
                params![error, id, who],
            )
            .map(drop)
        })
        .await
    }

    /// Record what upload `id` of `who`'s brought: a file of its photo, which is made with the first of them, and a
    /// job to make its pictures.
    ///
    /// Bytes the library already has as a photo's are that photo, not a second one, and the files that were to join
    /// this one join it.
    pub async fn record_file(&self, who: i64, id: &str, arrived: Arrived) -> Result<Recorded> {
        let id = id.to_string();
        self.write(move |w| {
            let upload = w
                .query_row(
                    "SELECT * FROM uploads WHERE id = ?1 AND account = ?2 AND file IS NULL AND error IS NULL",
                    params![id, who],
                    Upload::from_row,
                )
                .optional()?;
            let Some(upload) = upload.filter(|u| w.may(who, &u.library).unwrap_or(false)) else {
                return Ok(Recorded::Ended);
            };
            let library = &upload.library;
            let there: Option<(String, bool)> = w
                .query_row(
                    "SELECT library, state = 'processing' FROM photos WHERE id = ?1",
                    [&upload.photo],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if there.as_ref().is_some_and(|(of, _)| of != library) {
                return Ok(Recorded::Ended);
            }
            let known: Option<String> = w
                .query_row(
                    "SELECT p.id FROM files f JOIN photos p ON p.id = f.photo \
                     WHERE f.library = ?1 AND f.sha256 = ?2 AND p.trashed_at IS NULL \
                       AND (p.id = ?3 OR (?4 AND f.role = 'original')) \
                     ORDER BY p.id <> ?3, f.added_at LIMIT 1",
                    params![library, arrived.sha256, upload.photo, there.is_none()],
                    |r| r.get(0),
                )
                .optional()?;
            let sidecar = arrived.format == Format::Xmp;
            if sidecar && there.is_none() && known.is_none() {
                let coming = w
                    .prepare_cached(
                        "SELECT 1 FROM uploads WHERE photo = ?1 AND id <> ?2 AND file IS NULL AND error IS NULL",
                    )?
                    .exists([&upload.photo, &id])?;
                if !coming {
                    return Ok(Recorded::Alone);
                }
            }
            let n = w.change(library)?;
            let listed_in = |w: &mut Write, photo: &str| -> Result<()> {
                if let Some(album) = &upload.album {
                    let photo = [photo.to_string()];
                    albums::list(w, library, album, &photo, Some(upload.position))?;
                }
                w.execute(
                    "UPDATE imports SET ended_at = ?1, change = ?2 WHERE id = ?3",
                    params![now(), n, upload.import],
                )?;
                Ok(())
            };
            if let Some(photo) = known {
                listed_in(w, &photo)?;
                w.execute(
                    "UPDATE uploads SET photo = ?1 WHERE photo = ?2",
                    [&photo, &upload.photo],
                )?;
                w.execute(
                    "UPDATE uploads SET file = (SELECT id FROM files WHERE photo = ?1 AND sha256 = ?2 LIMIT 1) \
                     WHERE id = ?3",
                    params![photo, arrived.sha256, id],
                )?;
                return Ok(Recorded::Known { photo });
            }
            // A sidecar shows nothing, so what its photo is is told by the files on their way.
            let kind = arrived.format.kind().unwrap_or(Kind::Jpeg);
            if there.is_none() {
                w.execute(
                    "INSERT INTO photos (id, library, account, import, name, bytes, state, kind, file, \
                       as_recorded, at, added_at, change) \
                     VALUES (?1, ?2, ?3, ?4, ?5, 0, 'processing', ?6, ?7, ?8, ?9, ?9, ?10)",
                    params![
                        upload.photo,
                        library,
                        who,
                        upload.import,
                        upload.name,
                        kind.as_str(),
                        arrived.id,
                        upload.as_recorded,
                        now(),
                        n
                    ],
                )?;
            }
            let shown = w
                .prepare_cached("SELECT 1 FROM files WHERE photo = ?1 AND role = 'original'")?
                .exists([&upload.photo])?;
            // The camera's files stand side by side. A sidecar is written again and again, each a new version of
            // the last.
            let replaces: Option<String> = match sidecar {
                true => w
                    .query_row(
                        "SELECT id FROM files f WHERE photo = ?1 AND role = 'sidecar' \
                         AND NOT EXISTS (SELECT 1 FROM files WHERE replaces = f.id) \
                         ORDER BY added_at DESC, id LIMIT 1",
                        [&upload.photo],
                        |r| r.get(0),
                    )
                    .optional()?,
                false => None,
            };
            w.execute(
                "INSERT INTO files (id, library, photo, role, format, name, folder, bytes, sha256, replaces, \
                   added_at, change) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    arrived.id,
                    library,
                    upload.photo,
                    if sidecar { "sidecar" } else { "original" },
                    arrived.format.name(),
                    upload.name,
                    upload.folder,
                    arrived.bytes as i64,
                    arrived.sha256,
                    replaces,
                    now(),
                    n
                ],
            )?;
            // It is there to stay.
            w.execute("DELETE FROM strays WHERE file = ?1", [&arrived.id])?;
            // Named for the camera's own file rather than what was written beside it, whichever came first.
            w.execute(
                "UPDATE photos SET bytes = bytes + ?1, change = ?2, name = CASE WHEN ?3 THEN name ELSE ?4 END, \
                   kind = CASE WHEN recipe = 0 AND NOT ?3 THEN ?5 ELSE kind END, \
                   state = CASE WHEN state = 'failed' THEN 'processing' ELSE state END \
                 WHERE id = ?6",
                params![
                    arrived.bytes as i64,
                    n,
                    sidecar || shown,
                    upload.name,
                    kind.as_str(),
                    upload.photo
                ],
            )?;
            w.execute(
                "UPDATE uploads SET file = ?1 WHERE id = ?2",
                [&arrived.id, &id],
            )?;
            w.execute(
                "INSERT INTO jobs (id, library, photo, kind, video, queued_at) \
                 VALUES (?1, ?2, ?3, 'screen', ?4, ?5) \
                 ON CONFLICT (photo, kind) DO UPDATE SET stale = claimed_by IS NOT NULL, \
                   video = MAX(video, excluded.video), attempts = 0",
                params![
                    crate::id::new(),
                    library,
                    upload.photo,
                    arrived.format.is_video(),
                    now()
                ],
            )?;
            listed_in(w, &upload.photo)?;
            w.tell([Topic::Usage(library.clone()), Topic::Photo(upload.photo.clone())]);
            if there.is_none() {
                w.tell([Topic::Library(library.clone())]);
            }
            let albums = photos::albums_of(w, std::slice::from_ref(&upload.photo))?;
            w.tell(albums.into_iter().map(Topic::Holds));
            Ok(Recorded::Added {
                photo: upload.photo.clone(),
            })
        })
        .await
    }

    /// Uploads started before `before`, finished or not: their records and partial files are swept.
    pub async fn sweep_uploads(&self, before: i64) -> Result<Vec<String>> {
        self.run(move |c| {
            c.prepare("DELETE FROM uploads WHERE created_at < ?1 RETURNING id")?
                .query_map([before], |r| r.get(0))?
                .collect()
        })
        .await
    }
}

#[cfg(test)]
mod tests;
