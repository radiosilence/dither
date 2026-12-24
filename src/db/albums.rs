//! Albums: making, editing and deleting them, and what they hold.
//!
//! Each edit to an album takes the owner and checks it in the same statement,
//! so a request naming someone else's changes nothing and reads as not found.

use super::images::images_by_id;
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

/// The albums `a` that `which` picks, newest first, each with its count, size
/// and cover.
fn cards(c: &Connection, which: &str, params: impl rusqlite::Params) -> Result<Vec<Card>> {
    let sql = format!(
        "SELECT a.*, \
           (SELECT COUNT(*) FROM images WHERE album = a.id) AS count, \
           (SELECT COALESCE(SUM(bytes + tiff_bytes), 0) FROM images WHERE album = a.id) AS total, \
           {COVER} AS cover_id \
         FROM albums a WHERE {which} ORDER BY a.created_at DESC, a.rowid"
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

    /// The first `n` of [`cards`](Self::cards).
    pub async fn first_cards(&self, owner: &str, n: u32) -> Result<Vec<Card>> {
        let owner = owner.to_string();
        let first = "a.id IN (SELECT id FROM albums WHERE owner = ?1 ORDER BY created_at DESC, rowid LIMIT ?2)";
        self.run(move |c| cards(c, first, params![owner, n])).await
    }

    /// Album `id` as its owner's list shows it, if it is `owner`'s.
    pub async fn card(&self, owner: &str, id: &str) -> Result<Option<Card>> {
        let key = [id.to_string(), owner.to_string()];
        self.run(move |c| Ok(cards(c, "a.id = ?1 AND a.owner = ?2", key)?.pop()))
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
                pool.changed(owner.as_str().into());
                pool.topics.changed([Topic::Holds(id), Topic::Cards(owner)]);
                count
            }))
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
