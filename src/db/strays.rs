//! Strays, the store's copies no row names any more, and the generation
//! each copy of the database is stamped with.

use super::*;

impl Db {
    /// Record copies of image `id` about to be stored, before any is: should
    /// recording the image fail, or the process stop, the sweep knows to
    /// remove them. Quiet, as a restored database without the record only
    /// leaves the copies in place.
    pub async fn add_stray(&self, id: &str) -> Result<()> {
        let id = id.to_string();
        self.run_quiet(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO strays (id, since) VALUES (?1, ?2)",
                params![id, now()],
            )
            .map(drop)
        })
        .await
    }

    /// Forget the records of copies the store confirmed gone.
    pub async fn settle_strays(&self, ids: Vec<String>) -> Result<()> {
        self.run_quiet(move |c| {
            let mut delete = c.prepare_cached("DELETE FROM strays WHERE id = ?1")?;
            for id in &ids {
                delete.execute([id])?;
            }
            Ok(())
        })
        .await
    }

    /// Take the records of copies recorded before `before` that no image
    /// claims, for the sweep to delete. Taken, so an upload finishing after
    /// this can no longer claim them.
    pub async fn claim_strays(&self, before: i64) -> Result<Vec<String>> {
        self.run_quiet(move |c| {
            c.prepare(
                "DELETE FROM strays WHERE since < ?1 \
                 AND NOT EXISTS (SELECT 1 FROM images WHERE images.id = strays.id) RETURNING id",
            )?
            .query_map([before], |r| r.get(0))?
            .collect()
        })
        .await
    }

    /// Count one more copy of the database taken, and say which this is.
    /// Quiet, or taking a copy would ask for another.
    pub async fn next_generation(&self) -> Result<i64> {
        self.run_quiet(|c| {
            c.query_row("UPDATE generation SET n = n + 1 RETURNING n", [], |r| {
                r.get(0)
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::*;

    #[tokio::test]
    async fn deleted_images_stay_recorded_until_their_copies_are_gone() {
        let db = Db::temp().await;
        let (album, ids) = album_with(&db, "ann", 3).await;
        let gone = db.delete_images("ann", vec![ids[0].clone()]).await.unwrap();
        let rest = db.delete_album("ann", &album.id).await.unwrap().unwrap();
        // Too recent to claim; then everything deleted, and nothing else.
        assert!(db.claim_strays(now() - 3_600_000).await.unwrap().is_empty());
        let mut claimed = db.claim_strays(now() + 1).await.unwrap();
        claimed.sort();
        let mut all = [gone, rest].concat();
        all.sort();
        assert_eq!(claimed, all);
        // Claimed once: the next sweep finds nothing.
        assert!(db.claim_strays(now() + 1).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn each_copy_of_the_database_has_a_later_generation() {
        let db = Db::temp().await;
        assert_eq!(db.next_generation().await.unwrap(), 1);
        assert_eq!(db.next_generation().await.unwrap(), 2);
    }
}
