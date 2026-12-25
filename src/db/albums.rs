//! Albums: making, editing and deleting them, and which photos they list.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Album {
    pub id: String,
    pub library: String,
    pub title: String,
    pub description: String,
    pub cover: Option<String>,
    /// Its shares answer nobody while it is.
    pub private: bool,
    pub accepts_hearts: bool,
    pub hearts: i64,
    pub created_at: i64,
    pub updated_at: i64,
    /// The first of its shares: the address given for it. `None` once all of them have been ended.
    pub share: Option<String>,
}

/// What an [`Album`] is read with, from albums `a`.
pub(super) const ALBUM: &str = "SELECT a.*, (SELECT id FROM shares WHERE album = a.id \
     ORDER BY created_at, id LIMIT 1) AS share FROM albums a";

impl Album {
    pub(super) fn from_row(r: &Row) -> Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            library: r.get("library")?,
            title: r.get("title")?,
            description: r.get("description")?,
            cover: r.get("cover")?,
            private: r.get("private")?,
            accepts_hearts: r.get("accepts_hearts")?,
            hearts: r.get("hearts")?,
            created_at: r.get("created_at")?,
            updated_at: r.get("updated_at")?,
            share: r.get("share")?,
        })
    }

    /// Its public address's id, while anyone can open it.
    pub fn open(&self) -> Option<&str> {
        self.share.as_deref().filter(|_| !self.private)
    }
}

/// An album as the list of a library's albums shows it.
#[derive(Debug, Clone)]
pub struct Card {
    pub album: Album,
    pub count: u64,
    pub bytes: u64,
    pub cover: Option<Photo>,
}

/// Fields of an album a person can change, each only when given.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct AlbumEdit {
    pub title: Option<String>,
    pub description: Option<String>,
    pub private: Option<bool>,
    pub accepts_hearts: Option<bool>,
}

/// The photos album `a` shows, in its order.
const LISTED: &str = "FROM album_photos l JOIN photos p ON p.id = l.photo \
     WHERE l.album = a.id AND p.trashed_at IS NULL";

/// The photo an album `a` is shown by: the one chosen, or the first there is to show.
fn cover() -> String {
    format!(
        "COALESCE((SELECT p.id {LISTED} AND p.id = a.cover), \
           (SELECT p.id {LISTED} AND p.state = 'ready' ORDER BY l.position, l.photo LIMIT 1))"
    )
}

/// The albums `a` that `which` picks, newest first, each with its count, size and cover.
fn cards(c: &Connection, which: &str, params: impl rusqlite::Params) -> Result<Vec<Card>> {
    let sql = format!(
        "SELECT a.*, (SELECT id FROM shares WHERE album = a.id ORDER BY created_at, id LIMIT 1) AS share, \
           (SELECT COUNT(*) {LISTED}) AS count, \
           (SELECT COALESCE(SUM(p.bytes), 0) {LISTED}) AS total, \
           {} AS cover_id \
         FROM albums a WHERE {which} ORDER BY a.created_at DESC, a.rowid",
        cover()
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
    let covers = photos_by_id(c, &ids)?;
    let cards = cards.into_iter();
    let cards = cards.map(|(album, count, bytes, cover)| Card {
        album,
        count,
        bytes,
        cover: cover.and_then(|id| covers.iter().find(|p| p.id == id).cloned()),
    });
    Ok(cards.collect())
}

/// Whether `photo` is the one album `album` is shown by.
pub(super) fn covers(c: &Connection, album: &str, photo: &str) -> Result<bool> {
    c.prepare_cached(&format!(
        "SELECT {} IS ?2 FROM albums a WHERE a.id = ?1",
        cover()
    ))?
    .query_row([album, photo], |r| r.get(0))
}

/// What has changed of an album that photos came to or went from.
pub(super) fn contents(album: &str) -> [Topic; 3] {
    [
        Topic::Photos(album.to_string()),
        Topic::Holds(album.to_string()),
        Topic::Album(album.to_string()),
    ]
}

/// List `photos` at the end of `album`, in that order, leaving out those it lists: how many were added. Both are
/// known to be `library`'s.
pub(super) fn list(
    w: &mut Write,
    library: &str,
    album: &str,
    photos: &[String],
    at: Option<i64>,
) -> Result<usize> {
    let n = w.change(library)?;
    let start = match at {
        Some(at) => at,
        None => reserve(w, library, album, photos.len())?,
    };
    let mut added = 0;
    for (i, photo) in photos.iter().enumerate() {
        added += w
            .prepare_cached(
                "INSERT INTO album_photos (album, photo, position) \
                 SELECT ?1, id, ?3 FROM photos WHERE id = ?2 AND library = ?4 AND trashed_at IS NULL \
                 ON CONFLICT DO NOTHING",
            )?
            .execute(params![album, photo, start + i as i64, library])?;
    }
    if added > 0 {
        w.execute(
            "UPDATE albums SET change = ?1, updated_at = ?2 WHERE id = ?3",
            params![n, now(), album],
        )?;
        w.tell(contents(album));
        w.tell(photos.iter().cloned().map(Topic::Photo));
    }
    Ok(added)
}

/// Positions reserved at the end of `library`'s album `album`.
pub(super) fn reserve(w: &mut Write, library: &str, album: &str, n: usize) -> Result<i64> {
    w.query_row(
        "UPDATE albums SET next_position = next_position + ?1 WHERE id = ?2 AND library = ?3 \
         RETURNING next_position - ?1",
        params![n as i64, album, library],
        |r| r.get(0),
    )
}

/// Take `photos` out of `library`'s album `album`: how many were in it.
fn unlist(w: &mut Write, library: &str, album: &str, photos: &[String]) -> Result<usize> {
    let n = w.change(library)?;
    let ids = listed(photos);
    let gone = w.execute(
        "DELETE FROM album_photos WHERE album = ?1 AND photo IN (SELECT value FROM json_each(?2))",
        params![album, ids],
    )?;
    if gone > 0 {
        // A cover that has left its album no longer covers it.
        w.execute(
            "UPDATE albums SET change = ?1, updated_at = ?2, \
               cover = CASE WHEN cover IN (SELECT value FROM json_each(?4)) THEN NULL ELSE cover END \
             WHERE id = ?3",
            params![n, now(), album, ids],
        )?;
        w.tell(contents(album));
        w.tell(photos.iter().cloned().map(Topic::Photo));
    }
    Ok(gone)
}

impl Db {
    /// Make an album in `library`, public at the address it is given. `id` is its maker's choice, if they made one.
    /// `None` when `who` may not, or the id is taken.
    pub async fn create_album(
        &self,
        who: i64,
        library: &str,
        id: Option<String>,
        title: &str,
    ) -> Result<Option<Album>> {
        let (library, title) = (library.to_string(), title.trim().to_string());
        self.write(move |w| {
            let Some(id) = id_or_new(id) else {
                return Ok(None);
            };
            if !w.may(who, &library)? {
                return Ok(None);
            }
            let n = w.change(&library)?;
            let made = w.execute(
                "INSERT INTO albums (id, library, account, title, created_at, updated_at, change) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6) ON CONFLICT DO NOTHING",
                params![id, library, who, title, now(), n],
            )?;
            if made == 0 {
                return Ok(None);
            }
            shares::make(w, who, &library, Target::Album(id.clone()), false, false)?;
            w.tell([Topic::Albums(library)]);
            w.query_row(&format!("{ALBUM} WHERE a.id = ?1"), [&id], Album::from_row)
                .optional()
        })
        .await
    }

    /// `library`'s albums, newest first, each with its count, size and cover, if `who` is in it.
    pub async fn cards(&self, who: i64, library: &str) -> Result<Vec<Card>> {
        let library = library.to_string();
        let which = format!("a.library = ?2 AND a.library IN ({READS})");
        self.run(move |c| cards(c, &which, params![who, library]))
            .await
    }

    /// The first `n` of [`cards`](Self::cards).
    pub async fn first_cards(&self, who: i64, library: &str, n: u32) -> Result<Vec<Card>> {
        let library = library.to_string();
        let which = format!(
            "a.id IN (SELECT id FROM albums WHERE library = ?2 AND library IN ({READS}) \
               ORDER BY created_at DESC, rowid LIMIT ?3)"
        );
        self.run(move |c| cards(c, &which, params![who, library, n]))
            .await
    }

    /// Album `id` as the list of its library's albums shows it, if `who` is in it.
    pub async fn card(&self, who: i64, id: &str) -> Result<Option<Card>> {
        let id = id.to_string();
        let which = format!("a.id = ?2 AND a.library IN ({READS})");
        self.run(move |c| Ok(cards(c, &which, params![who, id])?.pop()))
            .await
    }

    /// Album `id`, if `who` is in its library.
    pub async fn album(&self, who: i64, id: &str) -> Result<Option<Album>> {
        let id = id.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "{ALBUM} WHERE a.id = ?2 AND a.library IN ({READS})"
            ))?
            .query_row(params![who, id], Album::from_row)
            .optional()
        })
        .await
    }

    /// Whether anything changed: false when `who` may not change the album.
    pub async fn edit_album(&self, who: i64, id: &str, edit: AlbumEdit) -> Result<bool> {
        let id = id.to_string();
        self.write(move |w| {
            let Some((_, n)) = w.edits(who, Of::Album, &id)? else {
                return Ok(false);
            };
            w.execute(
                "UPDATE albums SET title = COALESCE(?1, title), description = COALESCE(?2, description), \
                   private = COALESCE(?3, private), accepts_hearts = COALESCE(?4, accepts_hearts), \
                   updated_at = ?5, change = ?6 WHERE id = ?7",
                params![
                    edit.title.as_deref().map(str::trim),
                    edit.description.as_deref().map(str::trim_end),
                    edit.private,
                    edit.accepts_hearts,
                    now(),
                    n,
                    id
                ],
            )?;
            w.tell([Topic::Album(id)]);
            Ok(true)
        })
        .await
    }

    /// Delete an album and its shares, and none of its photos. False when `who` may not.
    pub async fn delete_album(&self, who: i64, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.write(move |w| {
            let Some((library, _)) = w.edits(who, Of::Album, &id)? else {
                return Ok(false);
            };
            let ids = |w: &Write, sql: &str| -> Result<Vec<String>> {
                w.prepare(sql)?.query_map([&id], |r| r.get(0))?.collect()
            };
            let shares = ids(w, "SELECT id FROM shares WHERE album = ?1")?;
            let photos = ids(w, "SELECT photo FROM album_photos WHERE album = ?1")?;
            w.execute("DELETE FROM albums WHERE id = ?1", [&id])?;
            for share in &shares {
                w.gone(&library, "share", share)?;
            }
            w.gone(&library, "album", &id)?;
            w.tell(photos.into_iter().map(Topic::Photo));
            w.tell([Topic::Albums(library), Topic::Album(id)]);
            Ok(true)
        })
        .await
    }

    /// `photo` as the album's cover, when it is one of those it lists that there is something to show of.
    pub async fn set_cover(&self, who: i64, album: &str, photo: &str) -> Result<bool> {
        let (album, photo) = (album.to_string(), photo.to_string());
        self.write(move |w| {
            let Some((_, n)) = w.edits(who, Of::Album, &album)? else {
                return Ok(false);
            };
            let set = w.execute(
                "UPDATE albums SET cover = ?1, updated_at = ?2, change = ?3 WHERE id = ?4 \
                 AND EXISTS (SELECT 1 FROM album_photos l JOIN photos p ON p.id = l.photo \
                   WHERE l.album = ?4 AND l.photo = ?1 AND p.state = 'ready' AND p.trashed_at IS NULL)",
                params![photo, now(), n, album],
            )? == 1;
            if set {
                w.tell([Topic::Album(album.clone()), Topic::Photos(album)]);
            }
            Ok(set)
        })
        .await
    }

    /// Count a heart for the album that share `share` is of, checked to be public and to take them in the statement
    /// that counts it.
    pub async fn heart(&self, share: &str) -> Result<Option<i64>> {
        let share = share.to_owned();
        self.write(move |w| {
            let counted = w
                .query_row(
                    "UPDATE albums SET hearts = hearts + 1 \
                     WHERE id = (SELECT album FROM shares WHERE id = ?1) \
                       AND private = 0 AND accepts_hearts = 1 RETURNING hearts, id, library",
                    [&share],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()?;
            let Some((hearts, album, library)) = counted else {
                return Ok(None);
            };
            let n = w.change(&library)?;
            w.execute(
                "UPDATE albums SET change = ?1 WHERE id = ?2",
                params![n, album],
            )?;
            w.tell([Topic::Holds(album)]);
            Ok(Some(hearts))
        })
        .await
    }

    /// List `photos` at the end of `album`, in that order, and with `from`, take them out of that album. Only photos
    /// of the album's own library are; the count says how many. A photo it lists already stays where it is.
    pub async fn add_to_album(
        &self,
        who: i64,
        album: &str,
        photos: Vec<String>,
        from: Option<String>,
    ) -> Result<usize> {
        let album = album.to_string();
        self.write(move |w| {
            let Some((library, _)) = w.edits(who, Of::Album, &album)? else {
                return Ok(0);
            };
            let from = match from {
                Some(from) if from != album => match w.edits(who, Of::Album, &from)? {
                    // Moved within a library, or not at all.
                    Some((of, _)) if of == library => Some(from),
                    _ => return Ok(0),
                },
                Some(_) => return Ok(0),
                None => None,
            };
            let added = list(w, &library, &album, &photos, None)?;
            match from {
                Some(from) => unlist(w, &library, &from, &photos),
                None => Ok(added),
            }
        })
        .await
    }

    /// Take `photos` out of `album`, which leaves them in the library: how many were in it.
    pub async fn remove_from_album(
        &self,
        who: i64,
        album: &str,
        photos: Vec<String>,
    ) -> Result<usize> {
        let album = album.to_string();
        self.write(move |w| {
            let Some((library, _)) = w.edits(who, Of::Album, &album)? else {
                return Ok(0);
            };
            unlist(w, &library, &album, &photos)
        })
        .await
    }

    /// Put `ids` first, in that order, and the album's other photos after them as they were. Ids it does not list
    /// are ignored, so a list drawn before an upload landed still applies.
    pub async fn reorder(&self, who: i64, album: &str, ids: Vec<String>) -> Result<bool> {
        let album = album.to_string();
        self.write(move |w| {
            let Some((_, n)) = w.edits(who, Of::Album, &album)? else {
                return Ok(false);
            };
            let current = w
                .prepare("SELECT photo FROM album_photos WHERE album = ?1 ORDER BY position, photo")?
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
            for (position, id) in order.iter().enumerate() {
                w.prepare_cached(
                    "UPDATE album_photos SET position = ?1 WHERE album = ?2 AND photo = ?3",
                )?
                .execute(params![position as i64, album, id])?;
            }
            w.execute(
                "UPDATE albums SET next_position = MAX(next_position, ?1), updated_at = ?2, change = ?3 \
                 WHERE id = ?4",
                params![order.len() as i64, now(), n, album],
            )?;
            w.tell([Topic::Photos(album.clone()), Topic::Album(album)]);
            Ok(true)
        })
        .await
    }
}

#[cfg(test)]
mod tests;
