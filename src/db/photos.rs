//! Photos and videos: what is known of each, what has been set on it since, and the trash.

use dither_effects::{Effect, Look, Tweaks};
use koan_kit_web::wash::Field;

use super::*;
use crate::details::Details;
use crate::store;

#[derive(Debug, Clone, PartialEq)]
pub struct Photo {
    pub id: String,
    pub library: String,
    /// Who took it.
    pub account: i64,
    pub import: Option<String>,
    pub name: String,
    /// What its files take between them.
    pub bytes: u64,
    pub status: Status,
    /// Why there is nothing to show of it, when a worker could make nothing.
    pub failure: Option<crate::jobs::Failure>,
    /// The format of its clean copy.
    pub kind: Kind,
    /// The file its pictures are made of.
    pub file: String,
    /// How they were made ([`RECIPE`]); 0 before they are.
    pub recipe: u32,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    pub display: bool,
    /// A video's length; `None` for a picture.
    pub duration_ms: Option<u64>,
    /// A video with sound.
    pub audio: bool,
    /// A video whose playing copy is kept as recorded, rather than converted to H.264.
    pub as_recorded: bool,
    /// A video asked for as recorded that was converted instead, since MP4 cannot hold it or what was kept did not
    /// decode cleanly.
    pub converted_from_recorded: bool,
    /// The colours of its wash, once a worker has made them.
    pub wash: Option<Field>,
    /// What its files say of it.
    pub said: Details,
    /// When it was taken by the camera's clock, or else added: what it is sorted by.
    pub at: i64,
    pub caption: String,
    /// How shared pages draw it.
    pub look: Look,
    pub added_at: i64,
    pub trashed_at: Option<i64>,
}

/// Whether there is anything to show of a photo yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ready,
    Processing,
    Failed,
}

impl rusqlite::types::FromSql for Status {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        Ok(match value.as_str()? {
            "ready" => Status::Ready,
            "processing" => Status::Processing,
            "failed" => Status::Failed,
            other => {
                return Err(rusqlite::types::FromSqlError::Other(
                    format!("unknown state {other}").into(),
                ));
            }
        })
    }
}

/// What a [`Photo`] is read with.
pub(super) const PHOTO: &str = "SELECT p.* FROM photos p";

impl Photo {
    pub fn is_video(&self) -> bool {
        self.kind.is_video()
    }

    pub fn ready(&self) -> bool {
        self.status == Status::Ready
    }

    /// How long a video runs, in seconds.
    pub fn seconds(&self) -> f64 {
        self.duration_ms.unwrap_or_default() as f64 / 1000.0
    }

    pub(super) fn from_row(r: &Row) -> Result<Self> {
        let kind: String = r.get("kind")?;
        let status: Status = r.get("state")?;
        Ok(Self {
            id: r.get("id")?,
            library: r.get("library")?,
            account: r.get("account")?,
            import: r.get("import")?,
            name: r.get("name")?,
            bytes: r.get::<_, i64>("bytes")? as u64,
            status,
            failure: (status == Status::Failed)
                .then(|| r.get("failure"))
                .transpose()?,
            kind: Kind::parse(&kind).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    format!("unknown kind {kind}").into(),
                )
            })?,
            file: r.get("file")?,
            recipe: r.get("recipe")?,
            width: r.get("width")?,
            height: r.get("height")?,
            animated: r.get("animated")?,
            display: r.get("display")?,
            duration_ms: r.get::<_, Option<i64>>("duration_ms")?.map(|d| d as u64),
            audio: r.get("audio")?,
            as_recorded: r.get("as_recorded")?,
            converted_from_recorded: r.get("converted_from_recorded")?,
            wash: r
                .get::<_, Option<Vec<u8>>>("wash")?
                .and_then(|bytes| Field::from_bytes(&bytes)),
            said: serde_json::from_str(&r.get::<_, String>("said")?).unwrap_or_default(),
            at: r.get("at")?,
            caption: r.get("caption")?,
            // What a newer version saved and this one does not know draws as it was uploaded.
            look: Look {
                effect: Effect::named(&r.get::<_, String>("effect")?).unwrap_or_default(),
                dot_size: r.get("dot_size")?,
                tweaks: serde_json::from_str(&r.get::<_, String>("tweaks")?).unwrap_or_default(),
            },
            added_at: r.get("added_at")?,
            trashed_at: r.get("trashed_at")?,
        })
    }

    /// What tells its pictures from those made of another file, or another way: part of their addresses, so that the
    /// bytes at one never change.
    pub fn version(&self) -> String {
        format!("{}.{}", self.file, self.recipe)
    }

    /// The entity tag a copy of it is served under, with the variant's letter so the copies differ.
    pub fn etag(&self, variant: char) -> String {
        format!("\"{}{variant}\"", self.version())
    }

    /// Where its copy of `variant` is kept.
    pub fn key(&self, variant: store::Variant) -> object_store::path::Path {
        store::key(variant, &self.file, self.recipe)
    }
}

/// Where photos are looked through in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Within {
    /// The newest first.
    Library(String),
    /// As the album has them.
    Album(String),
}

/// Where a photo falls among those it is looked through with.
#[derive(Debug, PartialEq, Eq)]
pub struct Position {
    /// From 1.
    pub at: u64,
    pub total: u64,
    pub prev: Option<String>,
    pub next: Option<String>,
    pub first: String,
}

pub(super) fn photos_by_id(c: &Connection, ids: &[String]) -> Result<Vec<Photo>> {
    c.prepare_cached(&format!(
        "{PHOTO} WHERE p.id IN (SELECT value FROM json_each(?1))"
    ))?
    .query_map([listed(ids)], Photo::from_row)?
    .collect()
}

/// Which of `ids` are photos `who` may change, by library.
fn editable(w: &Write, who: i64, ids: &[String]) -> Result<Vec<(String, Vec<String>)>> {
    let rows = w
        .prepare_cached(
            "SELECT p.library, p.id FROM photos p JOIN members m ON m.library = p.library \
             WHERE p.id IN (SELECT value FROM json_each(?1)) AND m.account = ?2 AND m.role <> 'viewer' \
             ORDER BY p.library",
        )?
        .query_map(params![listed(ids), who], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<Vec<(String, String)>>>()?;
    let mut by: Vec<(String, Vec<String>)> = Vec::new();
    for (library, id) in rows {
        match by.last_mut() {
            Some((l, ids)) if *l == library => ids.push(id),
            _ => by.push((library, vec![id])),
        }
    }
    Ok(by)
}

/// The albums that list any of `ids`.
pub(super) fn albums_of(c: &Connection, ids: &[String]) -> Result<Vec<String>> {
    c.prepare_cached(
        "SELECT DISTINCT album FROM album_photos WHERE photo IN (SELECT value FROM json_each(?1))",
    )?
    .query_map([listed(ids)], |r| r.get(0))?
    .collect()
}

/// Say that photos `ids` of `library` came or went, wherever they are shown.
fn came_or_went(w: &mut Write, library: &str, ids: &[String]) -> Result<()> {
    let albums = albums_of(w, ids)?;
    w.tell(albums.iter().flat_map(|a| albums::contents(a)));
    w.tell(ids.iter().cloned().map(Topic::Photo));
    w.tell([
        Topic::Library(library.to_string()),
        Topic::Usage(library.to_string()),
    ]);
    Ok(())
}

/// Photo `photo` has a file more, of `bytes`: its pictures are to be made again, and it is named for the file they are
/// made of, whichever of its files came first.
pub(super) fn grown(w: &mut Write, library: &str, photo: &str, bytes: i64, n: i64) -> Result<()> {
    let files = files::current(w, photo)?;
    let shown = shown(&files);
    w.execute(
        "UPDATE photos SET bytes = bytes + ?1, change = ?2, name = COALESCE(?3, name), \
           kind = CASE WHEN recipe = 0 THEN COALESCE(?4, kind) ELSE kind END, \
           state = CASE WHEN state = 'failed' THEN 'processing' ELSE state END \
         WHERE id = ?5",
        params![
            bytes,
            n,
            shown.map(|f| &f.name),
            shown.and_then(|f| f.format.kind()).map(Kind::as_str),
            photo
        ],
    )?;
    jobs::queue(w, library, photo)?;
    w.tell([
        Topic::Usage(library.to_string()),
        Topic::Photo(photo.to_string()),
    ]);
    let albums = albums_of(w, &[photo.to_string()])?;
    w.tell(albums.into_iter().map(Topic::Holds));
    Ok(())
}

/// Photo `from` of `library`, which has only sidecars so far, turned out to be `into`: they join it, but for what it
/// has, and `from` goes, whatever it leaves in the store recorded as strays.
pub(super) fn absorb(w: &mut Write, library: &str, from: &str, into: &str) -> Result<()> {
    let n = w.change(library)?;
    let sidecars: Vec<(String, i64)> = w
        .prepare(
            "SELECT id, bytes FROM files f WHERE photo = ?1 \
             AND NOT EXISTS (SELECT 1 FROM files WHERE photo = ?2 AND sha256 = f.sha256) \
             ORDER BY added_at, id",
        )?
        .query_map([from, into], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_>>()?;
    for (id, bytes) in sidecars {
        let replaces = files::sidecar(w, into)?;
        w.execute(
            "UPDATE files SET photo = ?1, replaces = ?2, change = ?3 WHERE id = ?4",
            params![into, replaces, n, id],
        )?;
        grown(w, library, into, bytes, n)?;
    }
    purge(w, library, &[from.to_string()])?;
    Ok(())
}

/// Delete photos `ids` of `library`, every file with them: what the store is to let go of, which is recorded as
/// strays until it says it has.
fn purge(w: &mut Write, library: &str, ids: &[String]) -> Result<Vec<String>> {
    let n = w.change(library)?;
    came_or_went(w, library, ids)?;
    let listed = listed(ids);
    w.execute(
        "UPDATE albums SET change = ?1 WHERE id IN (SELECT album FROM album_photos \
           WHERE photo IN (SELECT value FROM json_each(?2)))",
        params![n, listed],
    )?;
    let shares: Vec<String> = w
        .prepare("SELECT id FROM shares WHERE photo IN (SELECT value FROM json_each(?1))")?
        .query_map([&listed], |r| r.get(0))?
        .collect::<Result<_>>()?;
    let keys = strays::of_photos(w, ids)?;
    w.execute(
        "DELETE FROM photos WHERE id IN (SELECT value FROM json_each(?1))",
        [&listed],
    )?;
    for share in &shares {
        w.gone(library, "share", share)?;
    }
    for id in ids {
        w.gone(library, "photo", id)?;
    }
    Ok(keys)
}

impl Db {
    /// An album's photos in order, if `who` is in its library, of whatever there is to show or not.
    pub async fn album_photos(&self, who: i64, album: &str) -> Result<Vec<Photo>> {
        self.first_album_photos(who, album, u32::MAX).await
    }

    /// The first `n` of [`album_photos`](Self::album_photos).
    pub async fn first_album_photos(&self, who: i64, album: &str, n: u32) -> Result<Vec<Photo>> {
        let album = album.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "{PHOTO} JOIN album_photos l ON l.photo = p.id \
                 WHERE l.album = ?2 AND p.library IN ({READS}) AND p.trashed_at IS NULL \
                 ORDER BY l.position, l.photo LIMIT ?3"
            ))?
            .query_map(params![who, album, n], Photo::from_row)?
            .collect()
        })
        .await
    }

    /// `n` of `library`'s photos, the newest first, after the photo `after` when there is one, if `who` is in it.
    pub async fn library_photos(
        &self,
        who: i64,
        library: &str,
        after: Option<(i64, String)>,
        n: u32,
    ) -> Result<Vec<Photo>> {
        let library = library.to_string();
        // Past every time there is.
        let (at, id) = after.unwrap_or((i64::MAX, String::new()));
        self.run(move |c| {
            c.prepare_cached(&format!(
                "{PHOTO} WHERE p.library = ?2 AND p.library IN ({READS}) AND p.trashed_at IS NULL \
                   AND (p.at < ?3 OR (p.at = ?3 AND p.id > ?4)) \
                 ORDER BY p.at DESC, p.id LIMIT ?5"
            ))?
            .query_map(params![who, library, at, id, n], Photo::from_row)?
            .collect()
        })
        .await
    }

    /// `library`'s photos in the trash, the last put there first, if `who` is in it.
    pub async fn trashed(&self, who: i64, library: &str, n: u32) -> Result<Vec<Photo>> {
        let library = library.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "{PHOTO} WHERE p.library = ?2 AND p.library IN ({READS}) AND p.trashed_at IS NOT NULL \
                 ORDER BY p.trashed_at DESC, p.id LIMIT ?3"
            ))?
            .query_map(params![who, library, n], Photo::from_row)?
            .collect()
        })
        .await
    }

    /// Photo `id`, in the trash or not, if `who` is in its library.
    pub async fn photo(&self, who: i64, id: &str) -> Result<Option<Photo>> {
        let id = id.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "{PHOTO} WHERE p.id = ?2 AND p.library IN ({READS})"
            ))?
            .query_row(params![who, id], Photo::from_row)
            .optional()
        })
        .await
    }

    /// The albums that list photo `id`, by title, if `who` is in its library.
    pub async fn albums_with(&self, who: i64, id: &str) -> Result<Vec<Album>> {
        let id = id.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "{ALBUM} WHERE a.id IN (SELECT album FROM album_photos WHERE photo = ?2) \
                 AND a.library IN ({READS}) ORDER BY a.title, a.id"
            ))?
            .query_map(params![who, id], Album::from_row)?
            .collect()
        })
        .await
    }

    /// Where photo `id` falls `within` what it is looked through in, if it is there and `who` is in its library.
    pub async fn position(&self, who: i64, within: Within, id: &str) -> Result<Option<Position>> {
        let id = id.to_string();
        let (of, order, within) = match within {
            Within::Library(id) => ("p.library = ?2", "p.at DESC, p.id", id),
            Within::Album(id) => ("l.album = ?2", "l.position, l.photo", id),
        };
        let from = if of.starts_with('l') {
            "album_photos l JOIN photos p ON p.id = l.photo"
        } else {
            "photos p"
        };
        self.run(move |c| {
            c.prepare_cached(&format!(
                "SELECT at, total, prev, next, first FROM ( \
                   SELECT p.id, ROW_NUMBER() OVER shown AS at, COUNT(*) OVER () AS total, \
                     LAG(p.id) OVER shown AS prev, LEAD(p.id) OVER shown AS next, \
                     FIRST_VALUE(p.id) OVER shown AS first \
                   FROM {from} WHERE {of} AND p.trashed_at IS NULL AND p.library IN ({READS}) \
                   WINDOW shown AS (ORDER BY {order}) \
                 ) WHERE id = ?3"
            ))?
            .query_row(params![who, within, id], |r| {
                Ok(Position {
                    at: r.get::<_, i64>("at")? as u64,
                    total: r.get::<_, i64>("total")? as u64,
                    prev: r.get("prev")?,
                    next: r.get("next")?,
                    first: r.get("first")?,
                })
            })
            .optional()
        })
        .await
    }

    /// Set `fields` of photo `id` as `who`: each is an edit, kept beside what the photo's files say, and its outcome
    /// is what is shown. False when `who` may not, or the photo is not one that `only` picks.
    async fn set(
        &self,
        who: i64,
        id: &str,
        only: &'static str,
        fields: Vec<(&'static str, rusqlite::types::Value)>,
    ) -> Result<bool> {
        let id = id.to_string();
        self.write(move |w| {
            let picked = w
                .prepare_cached(&format!("SELECT 1 FROM photos WHERE id = ?1 AND {only}"))?
                .exists([&id])?;
            if !picked {
                return Ok(false);
            }
            let Some((_, n)) = w.edits(who, Of::Photo, &id)? else {
                return Ok(false);
            };
            for (field, value) in fields {
                w.execute(
                    &format!("UPDATE photos SET {field} = ?1, change = ?2 WHERE id = ?3"),
                    params![value, n, id],
                )?;
                w.execute(
                    "INSERT OR REPLACE INTO edits (photo, field, value, account, set_at) \
                     VALUES (?1, ?2, CAST(?3 AS TEXT), ?4, ?5)",
                    params![id, field, value, who, now()],
                )?;
            }
            w.tell([Topic::Photo(id)]);
            Ok(true)
        })
        .await
    }

    pub async fn set_caption(&self, who: i64, id: &str, caption: &str) -> Result<bool> {
        let caption = caption.trim_end().to_string();
        self.set(who, id, "TRUE", vec![("caption", caption.into())])
            .await
    }

    /// A still picture's effect, which shared pages draw it with.
    pub async fn set_effect(
        &self,
        who: i64,
        id: &str,
        effect: Effect,
        dot_size: Option<u8>,
        tweaks: Option<Tweaks>,
    ) -> Result<bool> {
        let mut fields = vec![("effect", effect.name().to_string().into())];
        fields.extend(dot_size.map(|size| ("dot_size", i64::from(size).into())));
        fields.extend(tweaks.map(|t| {
            let tweaks = serde_json::to_string(&t).expect("tweaks are plain values");
            ("tweaks", tweaks.into())
        }));
        let still = "animated = 0 AND duration_ms IS NULL AND state = 'ready'";
        self.set(who, id, still, fields).await
    }

    /// Put photos in the trash, or take them out of it: which were moved. In it they are in no album or share, and
    /// out of it they are in those they were.
    pub async fn trash(&self, who: i64, ids: Vec<String>, trashed: bool) -> Result<Vec<String>> {
        self.write(move |w| {
            let mut all = Vec::new();
            for (library, ids) in editable(w, who, &ids)? {
                let n = w.change(&library)?;
                let moved: Vec<String> = w
                    .prepare(
                        "UPDATE photos SET trashed_at = ?1, change = ?2 \
                         WHERE id IN (SELECT value FROM json_each(?3)) AND (trashed_at IS NULL) = ?4 \
                         RETURNING id",
                    )?
                    .query_map(
                        params![trashed.then(now), n, listed(&ids), trashed],
                        |r| r.get(0),
                    )?
                    .collect::<Result<_>>()?;
                if !moved.is_empty() {
                    came_or_went(w, &library, &moved)?;
                }
                all.extend(moved);
            }
            Ok(all)
        })
        .await
    }

    /// Delete photos that are in the trash, now: which went, and what the store is to let go of.
    pub async fn purge(&self, who: i64, ids: Vec<String>) -> Result<(Vec<String>, Vec<String>)> {
        self.write(move |w| {
            let (mut gone, mut keys) = (Vec::new(), Vec::new());
            for (library, ids) in editable(w, who, &ids)? {
                let ids: Vec<String> = w
                    .prepare(
                        "SELECT id FROM photos WHERE id IN (SELECT value FROM json_each(?1)) \
                         AND trashed_at IS NOT NULL",
                    )?
                    .query_map([listed(&ids)], |r| r.get(0))?
                    .collect::<Result<_>>()?;
                if !ids.is_empty() {
                    keys.extend(purge(w, &library, &ids)?);
                }
                gone.extend(ids);
            }
            Ok((gone, keys))
        })
        .await
    }

    /// Delete the photos put in the trash before `before`, some at a time: what the store is to let go of, or
    /// nothing once there are none.
    pub async fn empty_trash(&self, before: i64) -> Result<Vec<String>> {
        self.write(move |w| {
            let rows: Vec<(String, String)> = w
                .prepare(
                    "SELECT library, id FROM photos WHERE trashed_at < ?1 ORDER BY library LIMIT 500",
                )?
                .query_map([before], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_>>()?;
            let mut keys = Vec::new();
            for of_one in rows.chunk_by(|a, b| a.0 == b.0) {
                let ids: Vec<String> = of_one.iter().map(|(_, id)| id.clone()).collect();
                keys.extend(purge(w, &of_one[0].0, &ids)?);
            }
            Ok(keys)
        })
        .await
    }

    /// Photos whose wash no worker has made. The newest first, `limit` at most.
    pub async fn unwashed(&self, limit: u32) -> Result<Vec<String>> {
        self.run_quiet(move |c| {
            c.prepare_cached(
                "SELECT id FROM photos WHERE wash IS NULL AND state = 'ready' \
                 ORDER BY added_at DESC LIMIT ?1",
            )?
            .query_map([limit], |r| r.get(0))?
            .collect()
        })
        .await
    }

    /// Photo `id`, if a worker is to make its wash.
    pub async fn to_wash(&self, id: &str) -> Result<Option<Photo>> {
        let id = id.to_string();
        self.run_quiet(move |c| {
            c.prepare_cached(&format!(
                "{PHOTO} WHERE p.id = ?1 AND p.wash IS NULL AND p.state = 'ready'"
            ))?
            .query_row([id], Photo::from_row)
            .optional()
        })
        .await
    }

    /// Keep photo `id`'s wash, or that there is none to be had of it. False when it is not waiting for one.
    pub async fn record_wash(&self, id: &str, wash: Option<Field>) -> Result<bool> {
        let id = id.to_string();
        self.run_quiet(move |c| {
            let wash = wash.as_ref().map_or(&[][..], Field::as_bytes);
            c.execute(
                "UPDATE photos SET wash = ?1 WHERE id = ?2 AND wash IS NULL AND state = 'ready'",
                params![wash, id],
            )
            .map(|n| n == 1)
        })
        .await
    }
}

#[cfg(test)]
mod tests;
