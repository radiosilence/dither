//! Albums and their images: making, editing, ordering, moving and deleting
//! them, and what an album holds.
//!
//! Each edit to album content or settings takes the owner and checks it
//! in the same statement, so a request naming someone else's album or image changes
//! nothing and reads as not found.

use dither_effects::{Effect, Look, Tweaks};
use koan_kit_web::wash::Field;

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Album {
    pub id: String,
    pub owner: String,
    pub title: String,
    pub description: String,
    pub cover: Option<String>,
    pub private: bool,
    pub accepts_hearts: bool,
    pub hearts: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Album {
    pub(super) fn from_row(r: &Row) -> Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            owner: r.get("owner")?,
            title: r.get("title")?,
            description: r.get("description")?,
            cover: r.get("cover")?,
            private: r.get("private")?,
            accepts_hearts: r.get("accepts_hearts")?,
            hearts: r.get("hearts")?,
            created_at: r.get("created_at")?,
            updated_at: r.get("updated_at")?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub id: String,
    pub album: String,
    pub position: i64,
    pub caption: String,
    /// How its shared pages draw it.
    pub look: Look,
    pub kind: Kind,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub animated: bool,
    pub display: bool,
    pub sha256: Vec<u8>,
    pub name: String,
    pub created_at: i64,
    /// A video's length; `None` for a picture.
    pub duration_ms: Option<u64>,
    /// A video with sound.
    pub audio: bool,
    pub status: Status,
    /// Why its processing failed, when it did.
    pub failure: Option<crate::jobs::Failure>,
    /// How many times a worker has claimed it.
    pub attempts: u32,
    /// A video kept as recorded, rather than converted to H.264.
    pub as_recorded: bool,
    /// The length of the TIFF it was uploaded as, kept for its owner beside
    /// the PNG made of it; 0 for any other.
    pub tiff_bytes: u64,
    /// A video asked to be kept as recorded that was converted instead,
    /// since MP4 cannot hold it or what was kept did not decode cleanly.
    pub converted_from_recorded: bool,
    /// The colours of its wash, once a worker has made them.
    pub wash: Option<Field>,
}

/// Whether an image's copies are there to serve. A picture is ready when its
/// row is added; a video is processing until its copies are made.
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

impl Image {
    pub fn is_video(&self) -> bool {
        self.kind.is_video()
    }

    /// Uploaded as a TIFF, which is kept.
    pub fn tiff(&self) -> bool {
        self.tiff_bytes > 0
    }

    /// What its original takes, with its TIFF's.
    pub fn stored(&self) -> u64 {
        self.bytes + self.tiff_bytes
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
            album: r.get("album")?,
            position: r.get("position")?,
            caption: r.get("caption")?,
            // What a newer version saved and this one does not know draws as
            // it was uploaded.
            look: Look {
                effect: Effect::named(&r.get::<_, String>("effect")?).unwrap_or_default(),
                dot_size: r.get("dot_size")?,
                tweaks: serde_json::from_str(&r.get::<_, String>("tweaks")?).unwrap_or_default(),
            },
            kind: Kind::parse(&kind).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    format!("unknown kind {kind}").into(),
                )
            })?,
            width: r.get("width")?,
            height: r.get("height")?,
            bytes: r.get::<_, i64>("bytes")? as u64,
            animated: r.get("animated")?,
            display: r.get("display")?,
            sha256: r.get("sha256")?,
            name: r.get("name")?,
            created_at: r.get("created_at")?,
            duration_ms: r.get::<_, Option<i64>>("duration_ms")?.map(|d| d as u64),
            audio: r.get("audio")?,
            status,
            failure: (status == Status::Failed)
                .then(|| r.get("failure"))
                .transpose()?,
            attempts: r.get("attempts")?,
            as_recorded: r.get("as_recorded")?,
            tiff_bytes: r.get::<_, i64>("tiff_bytes")? as u64,
            converted_from_recorded: r.get("converted_from_recorded")?,
            wash: r
                .get::<_, Option<Vec<u8>>>("wash")?
                .and_then(|bytes| Field::from_bytes(&bytes)),
        })
    }

    /// The entity tag every copy of it is served under, with the variant's
    /// letter so the copies differ.
    pub fn etag(&self, variant: char) -> String {
        let hex = crate::hex::encode(&self.sha256[..self.sha256.len().min(12)]);
        format!("\"{hex}{variant}\"")
    }
}

/// An album as its owner's list shows it.
#[derive(Debug, Clone)]
pub struct Card {
    pub album: Album,
    pub count: u64,
    pub bytes: u64,
    pub cover: Option<Image>,
}

/// How many albums and images a person has, and the bytes their originals
/// take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub albums: u64,
    pub images: u64,
    pub bytes: u64,
}

/// Where an image falls in its album.
#[derive(Debug, PartialEq, Eq)]
pub struct Place {
    /// From 1.
    pub at: u64,
    pub total: u64,
    pub prev: Option<String>,
    pub next: Option<String>,
    /// The album's first image.
    pub first: String,
}

/// Fields of an album a person can change, each only when given.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct AlbumEdit {
    pub title: Option<String>,
    pub description: Option<String>,
    pub private: Option<bool>,
    pub accepts_hearts: Option<bool>,
}

/// The image an album `a` is shown by: the one chosen, or the first there is
/// to show.
pub(super) const COVER: &str = "COALESCE(a.cover, (SELECT id FROM images WHERE album = a.id \
     AND state = 'ready' ORDER BY position, created_at LIMIT 1))";

/// What has changed of an album that images came to or went from.
fn contents(album: &str) -> [Topic; 3] {
    [
        Topic::Images(album.to_string()),
        Topic::Holds(album.to_string()),
        Topic::Album(album.to_string()),
    ]
}

/// Which of `owner`'s albums images `ids` are in.
fn albums_of(tx: &rusqlite::Transaction, owner: &str, ids: &[String]) -> Result<Vec<String>> {
    let ids = serde_json::to_string(ids).expect("serialisable");
    tx.prepare_cached(
        "SELECT DISTINCT album FROM images WHERE id IN (SELECT value FROM json_each(?1)) \
         AND album IN (SELECT id FROM albums WHERE owner = ?2)",
    )?
    .query_map([ids.as_str(), owner], |r| r.get(0))?
    .collect()
}

/// The albums `a` that `which` picks, newest first, each with its count, size
/// and cover.
fn cards(c: &Connection, which: &str, params: impl rusqlite::Params) -> Result<Vec<Card>> {
    let sql = format!(
        "SELECT a.*, \
           (SELECT COUNT(*) FROM images WHERE album = a.id) AS count, \
           (SELECT COALESCE(SUM(bytes + tiff_bytes), 0) FROM images WHERE album = a.id) AS total, \
           {COVER} AS cover_id \
         FROM albums a WHERE {which} ORDER BY a.created_at DESC"
    );
    let cards = c
        .prepare_cached(&sql)?
        .query_map(params, |r| {
            Ok((
                Album::from_row(r)?,
                r.get::<_, i64>("count")? as u64,
                r.get::<_, i64>("total")? as u64,
                r.get::<_, Option<String>>("cover_id")?,
            ))
        })?
        .collect::<Result<Vec<_>>>()?;
    let ids: Vec<String> = cards.iter().filter_map(|c| c.3.clone()).collect();
    let covers = images_by_id(c, &ids)?;
    let cards = cards.into_iter();
    let cards = cards.map(|(album, count, bytes, cover)| Card {
        album,
        count,
        bytes,
        cover: cover.and_then(|id| covers.iter().find(|i| i.id == id).cloned()),
    });
    Ok(cards.collect())
}

fn images_by_id(c: &Connection, ids: &[String]) -> Result<Vec<Image>> {
    let mut out = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(500) {
        let sql = format!(
            "SELECT * FROM images WHERE id IN ({})",
            placeholders(1, chunk.len())
        );
        let mut stmt = c.prepare(&sql)?;
        for image in stmt.query_map(rusqlite::params_from_iter(chunk), Image::from_row)? {
            out.push(image?);
        }
    }
    Ok(out)
}

impl Db {
    pub async fn create_album(&self, owner: &str, title: &str) -> Result<Album> {
        let album = Album {
            id: crate::id::new(),
            owner: owner.to_string(),
            title: title.trim().to_string(),
            description: String::new(),
            cover: None,
            private: false,
            accepts_hearts: false,
            hearts: 0,
            created_at: now(),
            updated_at: now(),
        };
        let a = album.clone();
        self.run_as(owner, move |c, changed| {
            changed.push(Topic::Albums(a.owner.clone()));
            c.execute(
                "INSERT INTO albums (id, owner, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
                params![a.id, a.owner, a.title, a.created_at],
            )
        })
        .await?;
        Ok(album)
    }

    /// `owner`'s albums, newest first, each with its count, size and cover.
    pub async fn cards(&self, owner: &str) -> Result<Vec<Card>> {
        let owner = owner.to_string();
        self.run(move |c| cards(c, "a.owner = ?1", [owner])).await
    }

    /// Album `id` as its owner's list shows it, if it is `owner`'s.
    pub async fn card(&self, owner: &str, id: &str) -> Result<Option<Card>> {
        let key = [id.to_string(), owner.to_string()];
        self.run(move |c| Ok(cards(c, "a.id = ?1 AND a.owner = ?2", key)?.pop()))
            .await
    }

    /// Where image `id` falls in `album`, if it is in it.
    pub async fn place(&self, album: &str, id: &str) -> Result<Option<Place>> {
        let key = [album.to_string(), id.to_string()];
        self.run(move |c| {
            c.prepare_cached(
                "SELECT at, total, prev, next, first FROM ( \
                   SELECT id, ROW_NUMBER() OVER shown AS at, COUNT(*) OVER () AS total, \
                     LAG(id) OVER shown AS prev, LEAD(id) OVER shown AS next, \
                     FIRST_VALUE(id) OVER shown AS first \
                   FROM images WHERE album = ?1 WINDOW shown AS (ORDER BY position, created_at) \
                 ) WHERE id = ?2",
            )?
            .query_row(key, |r| {
                Ok(Place {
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

    pub async fn album(&self, id: &str) -> Result<Option<Album>> {
        let id = id.to_string();
        self.run(move |c| {
            c.prepare_cached("SELECT * FROM albums WHERE id = ?1")?
                .query_row([id], Album::from_row)
                .optional()
        })
        .await
    }

    /// An album's images in order.
    pub async fn images(&self, album: &str) -> Result<Vec<Image>> {
        let album = album.to_string();
        self.run(move |c| {
            c.prepare_cached("SELECT * FROM images WHERE album = ?1 ORDER BY position, created_at")?
                .query_map([album], Image::from_row)?
                .collect()
        })
        .await
    }

    /// An image and the album it is in: everything serving it needs.
    pub async fn image(&self, id: &str) -> Result<Option<(Image, Album)>> {
        let id = id.to_string();
        self.run(move |c| {
            let Some(image) = c
                .prepare_cached("SELECT * FROM images WHERE id = ?1")?
                .query_row([&id], Image::from_row)
                .optional()?
            else {
                return Ok(None);
            };
            let album = c
                .prepare_cached("SELECT * FROM albums WHERE id = ?1")?
                .query_row([&image.album], Album::from_row)?;
            Ok(Some((image, album)))
        })
        .await
    }

    /// Whether anything changed: false when `owner` does not own the album.
    pub async fn edit_album(&self, owner: &str, id: &str, edit: AlbumEdit) -> Result<bool> {
        let (o, id) = (owner.to_string(), id.to_string());
        self.run_as(owner, move |c, changed| {
            let edited = c.execute(
                "UPDATE albums SET title = COALESCE(?1, title), \
                   description = COALESCE(?2, description), \
                   private = COALESCE(?3, private), updated_at = ?4, accepts_hearts = COALESCE(?7, accepts_hearts) \
                 WHERE id = ?5 AND owner = ?6",
                params![
                    edit.title.as_deref().map(str::trim),
                    edit.description.as_deref().map(str::trim_end),
                    edit.private,
                    now(),
                    id,
                    o,
                    edit.accepts_hearts
                ],
            )? == 1;
            changed.extend(edited.then_some(Topic::Album(id)));
            Ok(edited)
        })
        .await
    }

    /// The ids of the images that went with it, for their files to follow;
    /// `None` when `owner` does not own it. Their copies are recorded as
    /// strays until the store confirms them gone.
    pub async fn delete_album(&self, owner: &str, id: &str) -> Result<Option<Vec<String>>> {
        let (o, id) = (owner.to_string(), id.to_string());
        self.write_as(owner, move |tx, changed| {
            let images = tx
                .prepare(
                    "SELECT i.id FROM images i JOIN albums a ON a.id = i.album \
                     WHERE a.id = ?1 AND a.owner = ?2",
                )?
                .query_map(params![id, o], |r| r.get(0))?
                .collect::<Result<Vec<String>>>()?;
            if tx.execute(
                "DELETE FROM albums WHERE id = ?1 AND owner = ?2",
                params![id, o],
            )? == 0
            {
                return Ok(None);
            }
            strays(tx, &images)?;
            forget_views(tx, &images)?;
            forget_views(tx, std::slice::from_ref(&id))?;
            changed.extend([Topic::Albums(o), Topic::Album(id)]);
            Ok(Some(images))
        })
        .await
    }

    /// `image` as the album's cover, when it is one of the album's made
    /// images.
    pub async fn set_cover(&self, owner: &str, album: &str, image: &str) -> Result<bool> {
        let (o, album, image) = (owner.to_string(), album.to_string(), image.to_string());
        self.run_as(owner, move |c, changed| {
            let set = c.execute(
                "UPDATE albums SET cover = ?1, updated_at = ?2 WHERE id = ?3 AND owner = ?4 \
                 AND EXISTS (SELECT 1 FROM images WHERE id = ?1 AND album = ?3 AND state = 'ready')",
                params![image, now(), album, o],
            )? == 1;
            if set {
                changed.extend([Topic::Album(album.clone()), Topic::Images(album)]);
            }
            Ok(set)
        })
        .await
    }

    /// Check publication and the owner's opt-in at the moment the counter changes.
    pub async fn heart(&self, id: &str) -> Result<Option<i64>> {
        let id = id.to_owned();
        let pool = self.0.clone();
        self.run(move |c| {
            let result = c
                .query_row(
                    "UPDATE albums SET hearts = hearts + 1
                 WHERE id = ?1 AND private = 0 AND accepts_hearts = 1 RETURNING hearts, owner",
                    [&id],
                    |row| Ok((row.get(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?;
            Ok(result.map(|(count, owner)| {
                pool.topics.changed([Topic::Holds(id)]);
                pool.changed(owner.into());
                count
            }))
        })
        .await
    }

    /// No page that is open shows an image's effect but the one it is chosen
    /// on, so none is told.
    pub async fn set_effect(
        &self,
        owner: &str,
        image: &str,
        effect: Effect,
        dot_size: Option<u8>,
        tweaks: Option<Tweaks>,
    ) -> Result<bool> {
        let (o, image) = (owner.to_owned(), image.to_owned());
        let tweaks = tweaks.map(|t| serde_json::to_string(&t).expect("tweaks are plain values"));
        self.run_as(owner, move |c, _| {
            c.execute(
                "UPDATE images SET effect = ?1, dot_size = COALESCE(?4, dot_size),
                 tweaks = COALESCE(?5, tweaks) WHERE id = ?2 AND animated = 0
                 AND duration_ms IS NULL AND state = 'ready'
                 AND album IN (SELECT id FROM albums WHERE owner = ?3)",
                params![effect.name(), image, o, dot_size, tweaks],
            )
            .map(|n| n == 1)
        })
        .await
    }

    pub async fn set_caption(&self, owner: &str, image: &str, caption: &str) -> Result<bool> {
        let (o, image, caption) = (
            owner.to_string(),
            image.to_string(),
            caption.trim_end().to_string(),
        );
        self.run_as(owner, move |c, changed| {
            let set = c.execute(
                "UPDATE images SET caption = ?1 WHERE id = ?2 \
                 AND album IN (SELECT id FROM albums WHERE owner = ?3)",
                params![caption, image, o],
            )? == 1;
            changed.extend(set.then_some(Topic::Image(image)));
            Ok(set)
        })
        .await
    }

    /// Put `ids` first, in that order, and the album's other images after
    /// them as they were. Ids not in the album are ignored, so a list drawn
    /// before an upload landed still applies.
    pub async fn reorder(&self, owner: &str, album: &str, ids: Vec<String>) -> Result<bool> {
        let (o, album) = (owner.to_string(), album.to_string());
        self.write_as(owner, move |tx, changed| {
            if tx.execute(
                "UPDATE albums SET updated_at = ?1 WHERE id = ?2 AND owner = ?3",
                params![now(), album, o],
            )? == 0
            {
                return Ok(false);
            }
            let current = tx
                .prepare("SELECT id FROM images WHERE album = ?1 ORDER BY position, created_at")?
                .query_map([&album], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>>>()?;
            let present: HashSet<&String> = current.iter().collect();
            let mut placed = HashSet::new();
            let first: Vec<&String> = ids
                .iter()
                .filter(|id| present.contains(id) && placed.insert(id.as_str()))
                .collect();
            let order: Vec<&String> = first
                .into_iter()
                .chain(current.iter().filter(|id| !placed.contains(id.as_str())))
                .collect();
            let mut set = tx.prepare(
                "UPDATE images SET position = ?1 WHERE id = ?2 \
                 AND album IN (SELECT id FROM albums WHERE id = ?3 AND owner = ?4)",
            )?;
            for (position, id) in order.iter().enumerate() {
                set.execute(params![position as i64, id, album, o])?;
            }
            tx.execute(
                "UPDATE albums SET next_position = MAX(next_position, ?1) WHERE id = ?2 AND owner = ?3",
                params![order.len() as i64, album, o],
            )?;
            changed.extend([Topic::Images(album.clone()), Topic::Album(album)]);
            Ok(true)
        })
        .await
    }

    /// Move `ids` to the end of album `to`, in that order. Only images in
    /// `owner`'s albums move; the count says how many did.
    pub async fn move_images(&self, owner: &str, ids: Vec<String>, to: &str) -> Result<usize> {
        let (o, to) = (owner.to_string(), to.to_string());
        self.write_as(owner, move |tx, changed| {
            let Some(start) = reserve(tx, &o, &to, ids.len())? else {
                return Ok(0);
            };
            let from = albums_of(tx, &o, &ids)?;
            let mut moved = 0;
            for (i, id) in ids.iter().enumerate() {
                let n = tx.execute(
                    "UPDATE images SET album = ?1, position = ?2 WHERE id = ?3 AND album != ?1 \
                     AND album IN (SELECT id FROM albums WHERE owner = ?4)",
                    params![to, start + i as i64, id, o],
                )?;
                if n == 1 {
                    // A cover that left its album no longer covers it.
                    tx.execute(
                        "UPDATE albums SET cover = NULL WHERE cover = ?1 AND id != ?2 AND owner = ?3",
                        params![id, to, o],
                    )?;
                    moved += 1;
                }
            }
            if moved > 0 {
                changed.extend(from.iter().chain([&to]).flat_map(|album| contents(album)));
            }
            Ok(moved)
        })
        .await
    }

    /// The ids actually deleted, for their files to follow. Their copies are
    /// recorded as strays until the store confirms them gone.
    pub async fn delete_images(&self, owner: &str, ids: Vec<String>) -> Result<Vec<String>> {
        let o = owner.to_string();
        self.write_as(owner, move |tx, changed| {
            let from = albums_of(tx, &o, &ids)?;
            let mut deleted = Vec::new();
            for id in &ids {
                let n = tx.execute(
                    "DELETE FROM images WHERE id = ?1 AND album IN (SELECT id FROM albums WHERE owner = ?2)",
                    params![id, o],
                )?;
                if n == 1 {
                    tx.execute(
                        "UPDATE albums SET cover = NULL WHERE cover = ?1 AND owner = ?2",
                        params![id, o],
                    )?;
                    deleted.push(id.clone());
                }
            }
            strays(tx, &deleted)?;
            forget_views(tx, &deleted)?;
            changed.extend(from.iter().flat_map(|album| contents(album)));
            changed.push(Topic::Usage(o));
            Ok(deleted)
        })
        .await
    }

    /// How many images an album shows to anyone with its link.
    pub async fn count(&self, album: &str) -> Result<u64> {
        let album = album.to_string();
        self.run(move |c| {
            c.prepare_cached("SELECT COUNT(*) FROM images WHERE album = ?1 AND state = 'ready'")?
                .query_row([album], |r| r.get::<_, i64>(0))
                .map(|n| n as u64)
        })
        .await
    }

    /// What `owner`'s albums come to.
    pub async fn usage(&self, owner: &str) -> Result<Usage> {
        let owner = owner.to_string();
        self.run(move |c| {
            c.query_row(
                "SELECT (SELECT COUNT(*) FROM albums WHERE owner = ?1), COUNT(*), \
                   COALESCE(SUM(i.bytes + i.tiff_bytes), 0) \
                 FROM images i JOIN albums a ON a.id = i.album WHERE a.owner = ?1",
                [owner],
                |r| {
                    Ok(Usage {
                        albums: r.get::<_, i64>(0)? as u64,
                        images: r.get::<_, i64>(1)? as u64,
                        bytes: r.get::<_, i64>(2)? as u64,
                    })
                },
            )
        })
        .await
    }

    /// Images and albums in all, for the metrics.
    pub async fn totals(&self) -> Result<(u64, u64, u64)> {
        self.run(|c| {
            c.query_row(
                "SELECT (SELECT COUNT(*) FROM albums), (SELECT COUNT(*) FROM images), (SELECT COALESCE(SUM(bytes + tiff_bytes), 0) FROM images)",
                [],
                |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)? as u64)),
            )
        })
        .await
    }
}

#[cfg(test)]
mod tests;
