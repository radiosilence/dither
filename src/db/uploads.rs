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
    /// It is a new version of its photo.
    pub edited: bool,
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
            edited: r.get("edited")?,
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
    /// names differ only in their extensions are one photo, and a sidecar with none of its photo's own files beside it
    /// is that of the one photo there is by its name.
    pub photo: Option<String>,
    /// It is a new version of that photo, and is what is shown of it, rather than another file the camera made. One by
    /// the name of a file the camera made, but other bytes, is that whatever is said here.
    pub edited: bool,
    /// What its bytes come to, when its sender has worked it out: a file that is there already is not to be sent.
    pub sha256: Option<[u8; 32]>,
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
    /// It is a sidecar, and there is no one photo for it to be beside, nor one on its way: this many have its name.
    Alone { photos: usize },
}

/// [`Db::begin_uploads`], as part of a write.
pub(super) fn begin_batch(
    w: &mut Write,
    who: i64,
    library: &str,
    batch: Batch,
) -> Result<std::result::Result<Vec<Upload>, Refused>> {
    if !w.may(who, library)? {
        return Ok(Err(Refused::NotFound));
    }
    let start = match &batch.album {
        Some(album) => {
            let there = w
                .prepare_cached("SELECT 1 FROM albums WHERE id = ?1 AND library = ?2")?
                .exists([album, library])?;
            if !there {
                return Ok(Err(Refused::NotFound));
            }
            albums::reserve(w, library, album, batch.files.len())?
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
            let n = w.change(library)?;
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
    let group = |file: &Declared| {
        let name = file.name.to_lowercase();
        (file.folder.clone(), stem(&name).to_string())
    };
    let is_sidecar = |file: &Declared| crate::format::extension(&file.name) == "xmp";
    let whole: HashSet<(String, String)> = batch
        .files
        .iter()
        .filter(|file| file.photo.is_none() && !is_sidecar(file))
        .map(group)
        .collect();
    let created_at = now();
    let mut uploads = Vec::with_capacity(batch.files.len());
    for (i, file) in batch.files.into_iter().enumerate() {
        let photo = match file.photo {
            Some(id) => {
                let elsewhere = w
                    .prepare_cached("SELECT 1 FROM photos WHERE id = ?1 AND library <> ?2")?
                    .exists([id.as_str(), library])?;
                if elsewhere || !crate::id::valid(&id) {
                    return Ok(Err(Refused::BadPhoto));
                }
                id
            }
            None => {
                let group = group(&file);
                let there = match is_sidecar(&file) && !whole.contains(&group) {
                    true => {
                        let photos = files::named(w, library, batch.album.as_deref(), &file.name)?;
                        let one = photos.len() == 1;
                        photos.into_iter().next().filter(|_| one)
                    }
                    false => None,
                };
                match there {
                    Some(photo) => photo,
                    None => {
                        let name = file.name.to_lowercase();
                        let (photo, names) = groups.entry(group).or_default();
                        if photo.is_empty() || names.contains(&name) {
                            *photo = crate::id::new();
                            names.clear();
                        }
                        names.insert(name);
                        photo.clone()
                    }
                }
            }
        };
        let upload = Upload {
            id: crate::id::new(),
            library: library.to_string(),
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
            edited: file.edited,
        };
        w.prepare_cached(
            "INSERT INTO uploads (id, library, account, import, photo, album, position, name, folder, \
               size, as_recorded, edited, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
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
            upload.edited,
            created_at
        ])?;
        uploads.push(upload);
        let same = match file.sha256 {
            Some(sha256) => files::same(w, library, &uploads[i].photo, &sha256)?,
            None => None,
        };
        if let Some((file, photo)) = same {
            let from = std::mem::replace(&mut uploads[i].photo, photo.clone());
            uploads[i].file = Some(file.clone());
            is_there(w, &uploads[i], &from, &file)?;
            // The others of it, declared before this one or after.
            for upload in uploads.iter_mut().filter(|u| u.photo == from) {
                upload.photo.clone_from(&photo);
            }
            for (group, _) in groups.values_mut().filter(|(group, _)| *group == from) {
                group.clone_from(&photo);
            }
        }
    }
    Ok(Ok(uploads))
}

/// What `upload` brings, or would, is the library's `file` already, one of the photo it now names: that is listed where
/// it was going, and what else was to be `from`'s, the photo it named before, joins it.
fn is_there(w: &mut Write, upload: &Upload, from: &str, file: &str) -> Result<()> {
    let photo = &upload.photo;
    if from != photo {
        let begun = w
            .prepare_cached("SELECT 1 FROM photos WHERE id = ?1")?
            .exists([from])?;
        if begun {
            photos::absorb(w, &upload.library, from, photo)?;
        }
        w.execute(
            "UPDATE uploads SET photo = ?1 WHERE photo = ?2",
            [photo, from],
        )?;
    }
    listed_in(w, upload)?;
    w.execute(
        "UPDATE uploads SET file = ?1 WHERE id = ?2",
        [file, &upload.id],
    )
    .map(drop)
}

/// The photo `upload` names is listed in the album it is for, and its import has got this far.
fn listed_in(w: &mut Write, upload: &Upload) -> Result<()> {
    let n = w.change(&upload.library)?;
    if let Some(album) = &upload.album {
        let photo = [upload.photo.clone()];
        albums::list(w, &upload.library, album, &photo, Some(upload.position))?;
    }
    w.execute(
        "UPDATE imports SET ended_at = ?1, change = ?2 WHERE id = ?3",
        params![now(), n, upload.import],
    )
    .map(drop)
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
        self.write(move |w| begin_batch(w, who, &library, batch))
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
    /// this one join it. Those of a version since replaced are that version come back, as a new one.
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
            let Some(mut upload) = upload.filter(|u| w.may(who, &u.library).unwrap_or(false)) else {
                return Ok(Recorded::Ended);
            };
            let library = &upload.library.clone();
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
            // Until the camera's own file is in, the photo is only what was written beside it.
            let begun = w
                .prepare_cached("SELECT 1 FROM files WHERE photo = ?1 AND role = 'original'")?
                .exists([&upload.photo])?;
            let known = files::same(w, library, &upload.photo, &arrived.sha256)?;
            let sidecar = arrived.format == Format::Xmp;
            if sidecar && there.is_none() && known.is_none() {
                let coming = w
                    .prepare_cached(
                        "SELECT 1 FROM uploads WHERE photo = ?1 AND id <> ?2 AND file IS NULL AND error IS NULL",
                    )?
                    .exists([&upload.photo, &id])?;
                if !coming {
                    let album = upload.album.as_deref();
                    let photos = files::named(w, library, album, &upload.name)?.len();
                    return Ok(Recorded::Alone { photos });
                }
            }
            let n = w.change(library)?;
            if let Some((file, photo)) = known {
                let from = std::mem::replace(&mut upload.photo, photo.clone());
                is_there(w, &upload, &from, &file)?;
                return Ok(Recorded::Known { photo });
            }
            // A sidecar shows nothing, so what its photo is is told by the files on their way.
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
                        arrived.format.kind().unwrap_or(Kind::Jpeg).as_str(),
                        arrived.id,
                        upload.as_recorded,
                        now(),
                        n
                    ],
                )?;
            }
            // The camera's files stand side by side, no two by one name. A sidecar is written again and again, each a
            // new version of the last, as is an edit by the same name.
            let (role, replaces) = if sidecar {
                ("sidecar", files::sidecar(w, &upload.photo)?)
            } else if begun
                && (upload.edited || files::made_as(w, &upload.photo, &upload.name)?)
            {
                ("edit", files::edit(w, &upload.photo, &upload.name)?)
            } else {
                ("original", None)
            };
            w.execute(
                "INSERT INTO files (id, library, photo, role, format, name, folder, bytes, sha256, replaces, \
                   added_at, change) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    arrived.id,
                    library,
                    upload.photo,
                    role,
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
            photos::grown(w, library, &upload.photo, arrived.bytes as i64, n)?;
            w.execute(
                "UPDATE uploads SET file = ?1 WHERE id = ?2",
                [&arrived.id, &id],
            )?;
            listed_in(w, &upload)?;
            if there.is_none() {
                w.tell([Topic::Library(library.clone())]);
            }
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
