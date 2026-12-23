//! The images of albums: captioning, ordering, moving and deleting them.
//!
//! Each edit to an image takes the owner and checks it in the same statement,
//! so a request naming someone else's changes nothing and reads as not found.

use dither_effects::{Effect, Look, Tweaks};
use koan_kit_web::wash::Field;

use super::*;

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

pub(super) fn images_by_id(c: &Connection, ids: &[String]) -> Result<Vec<Image>> {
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
    /// An album's images in order.
    pub async fn images(&self, album: &str) -> Result<Vec<Image>> {
        self.first_images(album, u32::MAX).await
    }

    /// The first `n` of [`images`](Self::images).
    pub async fn first_images(&self, album: &str, n: u32) -> Result<Vec<Image>> {
        let album = album.to_string();
        self.run(move |c| {
            c.prepare_cached(
                "SELECT * FROM images WHERE album = ?1 ORDER BY position, created_at LIMIT ?2",
            )?
            .query_map(params![album, n], Image::from_row)?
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
}

#[cfg(test)]
mod tests;
