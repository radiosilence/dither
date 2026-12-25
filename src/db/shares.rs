//! Shares: the addresses anyone can open, each for one album or one photo.
//!
//! These are the only reads that take no account. Each checks, in the statement that finds what it gives, that the
//! share is there, that its album is public, and that whoever made it may publish the photo: it is theirs, or the
//! library is.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Album(String),
    Photo(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    /// Its address, made by the server, since it has to be impossible to guess.
    pub id: String,
    pub library: String,
    pub target: Target,
    /// Who made it.
    pub account: i64,
    /// Photos are given as they arrived, with all that their files say.
    pub metadata: bool,
    /// Every file of a photo can be downloaded, raws among them.
    pub originals: bool,
    pub created_at: i64,
}

impl Share {
    pub(super) fn from_row(r: &Row) -> Result<Self> {
        let album: Option<String> = r.get("album")?;
        Ok(Self {
            id: r.get("id")?,
            library: r.get("library")?,
            target: match album {
                Some(album) => Target::Album(album),
                None => Target::Photo(r.get("photo")?),
            },
            account: r.get("account")?,
            metadata: r.get("metadata")?,
            originals: r.get("originals")?,
            created_at: r.get("created_at")?,
        })
    }

    pub fn album(&self) -> Option<&str> {
        match &self.target {
            Target::Album(id) => Some(id),
            Target::Photo(_) => None,
        }
    }
}

/// That share `s` answers.
const OPEN: &str =
    "(s.album IS NULL OR EXISTS (SELECT 1 FROM albums WHERE id = s.album AND private = 0))";

/// That photo `p` is given by share `s`.
const GIVEN: &str = "p.trashed_at IS NULL \
     AND (s.photo = p.id OR EXISTS (SELECT 1 FROM album_photos WHERE album = s.album AND photo = p.id)) \
     AND (p.account = s.account OR EXISTS (SELECT 1 FROM members WHERE library = s.library \
       AND account = s.account AND role = 'owner'))";

/// That share `s` gives file `f` of photo `p` as it arrived: every file where its originals can be downloaded, and the
/// one the photo's pictures are made of where it only includes metadata, unless that is a raw.
const AS_IT_CAME: &str = "FROM files f JOIN photos p ON p.id = f.photo JOIN shares s ON s.id = ?1 \
     WHERE (s.originals = 1 OR (s.metadata = 1 AND f.id = p.file AND f.format <> 'raw'))";

/// A share of `target`, which is `library`'s.
pub(super) fn make(
    w: &mut Write,
    who: i64,
    library: &str,
    target: Target,
    metadata: bool,
    originals: bool,
) -> Result<Share> {
    let n = w.change(library)?;
    let share = Share {
        id: crate::id::new(),
        library: library.to_string(),
        target,
        account: who,
        metadata: metadata || originals,
        originals,
        created_at: now(),
    };
    let (album, photo) = match &share.target {
        Target::Album(id) => (Some(id), None),
        Target::Photo(id) => (None, Some(id)),
    };
    w.execute(
        "INSERT INTO shares (id, library, album, photo, account, metadata, originals, created_at, change) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            share.id,
            share.library,
            album,
            photo,
            who,
            share.metadata,
            share.originals,
            share.created_at,
            n
        ],
    )?;
    tell(w, &share.target);
    Ok(share)
}

fn tell(w: &mut Write, target: &Target) {
    w.tell([match target {
        Target::Album(id) => Topic::Album(id.clone()),
        Target::Photo(id) => Topic::Photo(id.clone()),
    }]);
}

impl Db {
    /// Share `target`. `None` when `who` may not change it, or it is a photo in the trash.
    pub async fn create_share(
        &self,
        who: i64,
        target: Target,
        metadata: bool,
        originals: bool,
    ) -> Result<Option<Share>> {
        self.write(move |w| {
            let (of, id) = match &target {
                Target::Album(id) => (Of::Album, id),
                Target::Photo(id) => (Of::Photo, id),
            };
            if let Target::Photo(id) = &target {
                let sql = "SELECT 1 FROM photos WHERE id = ?1 AND trashed_at IS NULL";
                if !w.prepare_cached(sql)?.exists([id])? {
                    return Ok(None);
                }
            }
            let Some((library, _)) = w.edits(who, of, id)? else {
                return Ok(None);
            };
            make(w, who, &library, target, metadata, originals).map(Some)
        })
        .await
    }

    /// Change what share `id` gives, whichever is given: the share as it is then, or `None` when `who` may not.
    /// Originals have their metadata in them, so giving them gives that, and no longer giving that ends both.
    pub async fn edit_share(
        &self,
        who: i64,
        id: &str,
        metadata: Option<bool>,
        originals: Option<bool>,
    ) -> Result<Option<Share>> {
        let id = id.to_string();
        self.write(move |w| {
            let Some((_, n)) = w.edits(who, Of::Share, &id)? else {
                return Ok(None);
            };
            let share = w.query_row(
                "UPDATE shares SET originals = COALESCE(?2, originals AND COALESCE(?1, 1)), \
                   metadata = COALESCE(?1, metadata) OR COALESCE(?2, originals AND COALESCE(?1, 1)), change = ?3 \
                 WHERE id = ?4 RETURNING *",
                params![metadata, originals, n, id],
                Share::from_row,
            )?;
            tell(w, &share.target);
            Ok(Some(share))
        })
        .await
    }

    /// End share `id`: its page and every file under it stop answering. What it was, or `None` when `who` may not.
    pub async fn end_share(&self, who: i64, id: &str) -> Result<Option<Share>> {
        let id = id.to_string();
        self.write(move |w| {
            let Some((library, _)) = w.edits(who, Of::Share, &id)? else {
                return Ok(None);
            };
            let share = w.query_row(
                "DELETE FROM shares WHERE id = ?1 RETURNING *",
                [&id],
                Share::from_row,
            )?;
            w.gone(&library, "share", &id)?;
            tell(w, &share.target);
            Ok(Some(share))
        })
        .await
    }

    /// The shares of `target`, oldest first, if `who` is in its library.
    pub async fn shares(&self, who: i64, target: Target) -> Result<Vec<Share>> {
        self.run(move |c| {
            let (column, id) = match &target {
                Target::Album(id) => ("album", id),
                Target::Photo(id) => ("photo", id),
            };
            c.prepare_cached(&format!(
                "SELECT * FROM shares WHERE {column} = ?2 AND library IN ({READS}) ORDER BY created_at, id"
            ))?
            .query_map(params![who, id], Share::from_row)?
            .collect()
        })
        .await
    }

    /// Share `id`, if it answers.
    pub async fn share(&self, id: &str) -> Result<Option<Share>> {
        let id = id.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "SELECT s.* FROM shares s WHERE s.id = ?1 AND {OPEN}"
            ))?
            .query_row([id], Share::from_row)
            .optional()
        })
        .await
    }

    /// The album that share `id` is of, if it is of one and it answers.
    pub async fn shared_album(&self, id: &str) -> Result<Option<(Share, Album)>> {
        let id = id.to_string();
        self.run(move |c| {
            let share = c
                .prepare_cached(&format!(
                    "SELECT s.* FROM shares s WHERE s.id = ?1 AND s.album IS NOT NULL AND {OPEN}"
                ))?
                .query_row([id], Share::from_row)
                .optional()?;
            let Some(share) = share else {
                return Ok(None);
            };
            let album = c
                .prepare_cached(&format!("{ALBUM} WHERE a.id = ?1"))?
                .query_row([share.album()], Album::from_row)
                .optional()?;
            Ok(album.map(|album| (share, album)))
        })
        .await
    }

    /// The first address album `album` has, while it is public: where its own address sends someone who is not in its
    /// library.
    pub async fn address(&self, album: &str) -> Result<Option<String>> {
        let album = album.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "SELECT s.id FROM shares s WHERE s.album = ?1 AND {OPEN} ORDER BY s.created_at, s.id LIMIT 1"
            ))?
            .query_row([album], |r| r.get(0))
            .optional()
        })
        .await
    }

    /// The photos that album share `id` gives that there is something to show of, in the album's order.
    pub async fn shared_photos(&self, id: &str) -> Result<Vec<Photo>> {
        let id = id.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "{PHOTO} JOIN shares s ON s.id = ?1 JOIN album_photos l ON l.album = s.album AND l.photo = p.id \
                 WHERE p.state = 'ready' AND {OPEN} AND {GIVEN} ORDER BY l.position, l.photo"
            ))?
            .query_map([id], Photo::from_row)?
            .collect()
        })
        .await
    }

    /// Photo `photo` as share `id` gives it, and with what the share says.
    pub async fn shared_photo(&self, id: &str, photo: &str) -> Result<Option<(Share, Photo)>> {
        let key = [id.to_string(), photo.to_string()];
        self.run(move |c| {
            let photo = c
                .prepare_cached(&format!(
                    "{PHOTO} JOIN shares s ON s.id = ?1 WHERE p.id = ?2 AND {OPEN} AND {GIVEN}"
                ))?
                .query_row([&key[0], &key[1]], Photo::from_row)
                .optional()?;
            let Some(photo) = photo else {
                return Ok(None);
            };
            let share = c
                .prepare_cached("SELECT * FROM shares WHERE id = ?1")?
                .query_row([&key[0]], Share::from_row)?;
            Ok(Some((share, photo)))
        })
        .await
    }

    /// The files of photo `photo` that share `id` gives as they arrived, which are none unless it says so.
    pub async fn shared_files(&self, id: &str, photo: &str) -> Result<Vec<File>> {
        let key = [id.to_string(), photo.to_string()];
        self.run(move |c| {
            c.prepare_cached(&format!(
                "SELECT f.* {AS_IT_CAME} AND p.id = ?2 AND {OPEN} AND {GIVEN} ORDER BY f.added_at, f.id"
            ))?
            .query_map(key, File::from_row)?
            .collect()
        })
        .await
    }

    /// File `file`, if share `id` gives it as it arrived, and what the share says.
    pub async fn shared_file(&self, id: &str, file: &str) -> Result<Option<(Share, File)>> {
        let key = [id.to_string(), file.to_string()];
        self.run(move |c| {
            let file = c
                .prepare_cached(&format!(
                    "SELECT f.* {AS_IT_CAME} AND f.id = ?2 AND {OPEN} AND {GIVEN}"
                ))?
                .query_row([&key[0], &key[1]], File::from_row)
                .optional()?;
            let Some(file) = file else {
                return Ok(None);
            };
            let share = c
                .prepare_cached("SELECT * FROM shares WHERE id = ?1")?
                .query_row([&key[0]], Share::from_row)?;
            Ok(Some((share, file)))
        })
        .await
    }

    /// How many photos album share `id` gives that there is something to show of.
    pub async fn shared_count(&self, id: &str) -> Result<u64> {
        let id = id.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "SELECT COUNT(*) FROM photos p JOIN shares s ON s.id = ?1 \
                   JOIN album_photos l ON l.album = s.album AND l.photo = p.id \
                 WHERE p.state = 'ready' AND {OPEN} AND {GIVEN}"
            ))?
            .query_row([id], |r| r.get::<_, i64>(0))
            .map(|n| n as u64)
        })
        .await
    }
}

#[cfg(test)]
mod tests;
