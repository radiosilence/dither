//! Uploads in progress: a batch begun, each file's bytes received, and those
//! refused, failed or left behind.
//!
//! Every statement here that a person can cause takes the owner and checks it
//! in the same statement, so a request naming someone else's upload changes
//! nothing and reads as not found.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    pub id: String,
    pub owner: String,
    pub album: String,
    pub position: i64,
    pub name: String,
    pub size: u64,
    pub received: u64,
    pub image: Option<String>,
    pub error: Option<String>,
    pub created_at: i64,
    /// Its videos are kept as recorded rather than converted.
    pub as_recorded: bool,
}

impl Upload {
    pub(super) fn from_row(r: &Row) -> Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            owner: r.get("owner")?,
            album: r.get("album")?,
            position: r.get("position")?,
            name: r.get("name")?,
            size: r.get::<_, i64>("size")? as u64,
            received: r.get::<_, i64>("received")? as u64,
            image: r.get("image")?,
            error: r.get("error")?,
            created_at: r.get("created_at")?,
            as_recorded: r.get("as_recorded")?,
        })
    }
}

impl Db {
    /// One upload per file, at the end of `album` in the order given, or
    /// `None` when `owner` does not own it. `as_recorded` keeps its videos as
    /// they were recorded rather than converting them.
    pub async fn begin_uploads(
        &self,
        owner: &str,
        album: &str,
        files: Vec<(String, u64)>,
        as_recorded: bool,
    ) -> Result<Option<Vec<Upload>>> {
        let (o, album) = (owner.to_string(), album.to_string());
        self.write_as(owner, move |tx, _| {
            let Some(start) = reserve(tx, &o, &album, files.len())? else {
                return Ok(None);
            };
            let created_at = now();
            let mut uploads = Vec::with_capacity(files.len());
            let mut insert = tx.prepare(
                "INSERT INTO uploads (id, owner, album, position, name, size, created_at, as_recorded) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for (i, (name, size)) in files.into_iter().enumerate() {
                let upload = Upload {
                    id: crate::id::new(),
                    owner: o.clone(),
                    album: album.clone(),
                    position: start + i as i64,
                    name,
                    size,
                    received: 0,
                    image: None,
                    error: None,
                    created_at,
                    as_recorded,
                };
                insert.execute(params![
                    upload.id,
                    upload.owner,
                    upload.album,
                    upload.position,
                    upload.name,
                    upload.size as i64,
                    upload.created_at,
                    as_recorded
                ])?;
                uploads.push(upload);
            }
            Ok(Some(uploads))
        })
        .await
    }

    pub async fn upload(&self, id: &str) -> Result<Option<Upload>> {
        let id = id.to_string();
        self.run(move |c| {
            c.prepare_cached("SELECT * FROM uploads WHERE id = ?1")?
                .query_row([id], Upload::from_row)
                .optional()
        })
        .await
    }

    /// False when the upload is not `owner`'s or has ended.
    pub async fn set_received(&self, owner: &str, id: &str, received: u64) -> Result<bool> {
        let (owner, id) = (owner.to_string(), id.to_string());
        self.run_quiet(move |c| {
            c.execute(
                "UPDATE uploads SET received = ?1 \
                 WHERE id = ?2 AND owner = ?3 AND image IS NULL AND error IS NULL",
                params![received as i64, id, owner],
            )
            .map(|n| n == 1)
        })
        .await
    }

    /// Record that a finished upload's image was refused once made: the
    /// upload ends with why, naming no image.
    pub async fn refuse_upload(&self, owner: &str, id: &str, error: &str) -> Result<()> {
        let (owner, id, error) = (owner.to_string(), id.to_string(), error.to_string());
        self.run(move |c| {
            c.execute(
                "UPDATE uploads SET image = NULL, error = ?1 WHERE id = ?2 AND owner = ?3",
                params![error, id, owner],
            )
            .map(drop)
        })
        .await
    }

    /// End an upload that has not ended, recording why.
    pub async fn fail_upload(&self, owner: &str, id: &str, error: &str) -> Result<()> {
        let (owner, id, error) = (owner.to_string(), id.to_string(), error.to_string());
        self.run(move |c| {
            c.execute(
                "UPDATE uploads SET error = ?1 \
                 WHERE id = ?2 AND owner = ?3 AND image IS NULL AND error IS NULL",
                params![error, id, owner],
            )
            .map(drop)
        })
        .await
    }

    /// Uploads started before `before`, finished or not: their records and
    /// partial files are swept.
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
mod tests {
    use super::*;
    use crate::db::tests::*;

    #[tokio::test]
    async fn an_ended_upload_takes_no_more_and_never_becomes_an_image() {
        let db = Db::temp().await;
        let album = db.create_album("ann", "").await.unwrap();
        let uploads = db
            .begin_uploads(
                "ann",
                &album.id,
                vec![("a".into(), 10), ("b".into(), 10)],
                false,
            )
            .await
            .unwrap()
            .unwrap();
        // Someone else's upload is not theirs to finish or fail.
        assert!(!finish(&db, "bob", &uploads[0].id, "BOBBOBBOB0").await);
        assert!(!db.set_received("bob", &uploads[0].id, 5).await.unwrap());
        db.fail_upload("bob", &uploads[0].id, "cancelled")
            .await
            .unwrap();
        assert_eq!(
            db.upload(&uploads[0].id).await.unwrap().unwrap().error,
            None
        );
        // Cancelled: no more chunks, and no image even if processing finishes.
        db.fail_upload("ann", &uploads[1].id, "cancelled")
            .await
            .unwrap();
        assert!(!db.set_received("ann", &uploads[1].id, 5).await.unwrap());
        assert!(!finish(&db, "ann", &uploads[1].id, "LATELATE01").await);
        assert!(db.images(&album.id).await.unwrap().is_empty());
        // The first still finishes, once.
        assert!(finish(&db, "ann", &uploads[0].id, "ANNANNANN0").await);
        assert!(!finish(&db, "ann", &uploads[0].id, "ANNANNANN1").await);
        assert_eq!(db.images(&album.id).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn upload_progress_is_not_announced() {
        let db = Db::temp().await;
        let album = db.create_album("ann", "").await.unwrap();
        let upload = db
            .begin_uploads("ann", &album.id, vec![("a".into(), 10)], false)
            .await
            .unwrap()
            .unwrap()
            .remove(0);
        let rx = db.writes();
        let before = *rx.borrow();
        assert!(db.set_received("ann", &upload.id, 5).await.unwrap());
        assert_eq!(*rx.borrow(), before);
    }
}
