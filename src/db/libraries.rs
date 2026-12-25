//! Libraries, who is in them, and what has changed in one since any number.

use super::*;

/// What a library comes to: what is in the trash is not counted among its photos, and takes room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub albums: u64,
    pub photos: u64,
    pub bytes: u64,
}

/// What has changed in a library since a number: each thing as it is now, and what has gone. Applied in order, page
/// after page, it leaves whoever asked with the library as it is.
#[derive(Debug, Clone, Default)]
pub struct Since {
    /// The number this goes up to, to ask from next.
    pub change: i64,
    /// There is more after it.
    pub more: bool,
    pub photos: Vec<Photo>,
    /// Every file of `photos`.
    pub files: Vec<File>,
    /// Each with the photos it lists, in order.
    pub albums: Vec<(Album, Vec<String>)>,
    pub shares: Vec<Share>,
    pub gone: Vec<Gone>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Gone {
    /// `photo`, `album` or `share`.
    pub kind: String,
    pub id: String,
}

/// Photos in one answer to what has changed, or a few more: those one change touched stay together.
const PAGE: i64 = 1000;

/// A library for every account that has none of its own.
pub(super) fn furnish(c: &Connection) -> Result<()> {
    let without: Vec<(i64, String)> = c
        .prepare(
            "SELECT id, username FROM users u WHERE NOT EXISTS \
               (SELECT 1 FROM members WHERE account = u.id AND role = 'owner')",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_>>()?;
    for (account, name) in without {
        let id = crate::id::new();
        c.execute(
            "INSERT INTO libraries (id, name, created_at) VALUES (?1, ?2, ?3)",
            params![id, name, now()],
        )?;
        c.execute(
            "INSERT INTO members (library, account, role) VALUES (?1, ?2, 'owner')",
            params![id, account],
        )?;
    }
    Ok(())
}

/// The library of its own that `account` has.
pub(super) fn own(c: &Connection, account: i64) -> Result<Option<String>> {
    c.prepare_cached(
        "SELECT m.library FROM members m JOIN libraries l ON l.id = m.library \
         WHERE m.account = ?1 AND m.role = 'owner' ORDER BY l.created_at, l.id LIMIT 1",
    )?
    .query_row([account], |r| r.get(0))
    .optional()
}

impl Db {
    /// What `library` comes to, if `who` is in it.
    pub async fn usage(&self, who: i64, library: &str) -> Result<Usage> {
        let library = library.to_string();
        self.run(move |c| {
            c.query_row(
                &format!(
                    "SELECT (SELECT COUNT(*) FROM albums WHERE library = ?2 AND library IN ({READS})), \
                       COUNT(*) FILTER (WHERE trashed_at IS NULL), COALESCE(SUM(bytes), 0) \
                     FROM photos WHERE library = ?2 AND library IN ({READS})"
                ),
                params![who, library],
                |r| {
                    Ok(Usage {
                        albums: r.get::<_, i64>(0)? as u64,
                        photos: r.get::<_, i64>(1)? as u64,
                        bytes: r.get::<_, i64>(2)? as u64,
                    })
                },
            )
        })
        .await
    }

    /// Whether `library`'s photos are shown on maps, if `who` is in it.
    pub async fn maps(&self, who: i64, library: &str) -> Result<bool> {
        let library = library.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "SELECT 1 FROM libraries WHERE id = ?2 AND maps AND id IN ({READS})"
            ))?
            .exists(params![who, library])
        })
        .await
    }

    /// Show `library`'s photos on maps, or no longer. False when that is not `who`'s to say.
    pub async fn set_maps(&self, who: i64, library: &str, on: bool) -> Result<bool> {
        let library = library.to_string();
        self.write(move |w| {
            if !w.may(who, &library)? {
                return Ok(false);
            }
            w.change(&library)?;
            w.execute(
                "UPDATE libraries SET maps = ?1 WHERE id = ?2",
                params![on, library],
            )?;
            Ok(true)
        })
        .await
    }

    /// Albums, photos and the bytes kept, in all, for the metrics.
    pub async fn totals(&self) -> Result<(u64, u64, u64)> {
        self.run(|c| {
            c.query_row(
                "SELECT (SELECT COUNT(*) FROM albums), COUNT(*), COALESCE(SUM(bytes), 0) FROM photos",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)? as u64,
                        r.get::<_, i64>(1)? as u64,
                        r.get::<_, i64>(2)? as u64,
                    ))
                },
            )
        })
        .await
    }

    /// The number of `library`'s latest change, if `who` is in it.
    pub async fn change(&self, who: i64, library: &str) -> Result<Option<i64>> {
        let library = library.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "SELECT change FROM libraries WHERE id = ?2 AND id IN ({READS})"
            ))?
            .query_row(params![who, library], |r| r.get(0))
            .optional()
        })
        .await
    }

    /// What has changed in `library` after change `since`, if `who` is in it. From 0 it is the whole library.
    pub async fn since(&self, who: i64, library: &str, since: i64) -> Result<Option<Since>> {
        self.since_by(who, library, since, PAGE).await
    }

    async fn since_by(
        &self,
        who: i64,
        library: &str,
        since: i64,
        page: i64,
    ) -> Result<Option<Since>> {
        let library = library.to_string();
        self.run(move |c| {
            // One transaction, so that all of it is as of one moment.
            let tx = c.transaction()?;
            let latest: Option<i64> = tx
                .query_row(
                    &format!("SELECT change FROM libraries WHERE id = ?2 AND id IN ({READS})"),
                    params![who, library],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(latest) = latest else {
                return Ok(None);
            };
            let full: Option<i64> = tx
                .query_row(
                    "SELECT change FROM photos WHERE library = ?1 AND change > ?2 \
                     ORDER BY change LIMIT 1 OFFSET ?3",
                    params![library, since, page - 1],
                    |r| r.get(0),
                )
                .optional()?;
            let change = full.unwrap_or(latest);
            let span = params![library, since, change];
            let photos = tx
                .prepare_cached(&format!(
                    "{PHOTO} WHERE p.library = ?1 AND p.change > ?2 AND p.change <= ?3 \
                     ORDER BY p.change, p.id"
                ))?
                .query_map(span, Photo::from_row)?
                .collect::<Result<Vec<_>>>()?;
            let files = tx
                .prepare_cached(
                    "SELECT f.* FROM photos p JOIN files f ON f.photo = p.id \
                     WHERE p.library = ?1 AND p.change > ?2 AND p.change <= ?3 \
                     ORDER BY f.added_at, f.id",
                )?
                .query_map(span, File::from_row)?
                .collect::<Result<_>>()?;
            let albums = tx
                .prepare_cached(&format!(
                    "{ALBUM} WHERE a.library = ?1 AND a.change > ?2 AND a.change <= ?3 \
                     ORDER BY a.change, a.id"
                ))?
                .query_map(span, Album::from_row)?
                .collect::<Result<Vec<_>>>()?;
            let mut lists = Vec::with_capacity(albums.len());
            for album in albums {
                let ids = tx
                    .prepare_cached(
                        "SELECT photo FROM album_photos WHERE album = ?1 ORDER BY position, photo",
                    )?
                    .query_map([&album.id], |r| r.get(0))?
                    .collect::<Result<_>>()?;
                lists.push((album, ids));
            }
            let shares = tx
                .prepare_cached(
                    "SELECT * FROM shares WHERE library = ?1 AND change > ?2 AND change <= ?3 \
                     ORDER BY change, id",
                )?
                .query_map(span, Share::from_row)?
                .collect::<Result<_>>()?;
            let gone = tx
                .prepare_cached(
                    "SELECT kind, id FROM deletions WHERE library = ?1 AND change > ?2 AND change <= ?3 \
                     ORDER BY change",
                )?
                .query_map(span, |r| {
                    Ok(Gone {
                        kind: r.get(0)?,
                        id: r.get(1)?,
                    })
                })?
                .collect::<Result<_>>()?;
            Ok(Some(Since {
                change,
                more: change < latest,
                photos,
                files,
                albums: lists,
                shares,
                gone,
            }))
        })
        .await
    }
}

#[cfg(test)]
mod tests;
