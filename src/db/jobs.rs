//! The job queue: an image row in state `processing`, claimed by a worker
//! with a lease, and finished or failed by it.
//!
//! Every statement here that a person can cause takes the owner and checks it
//! in the same statement, so a request naming someone else's image changes
//! nothing and reads as not found.

use koan_kit_web::wash::Field;

use super::albums::COVER;
use super::*;

/// An upload that finished and waits to be processed: what is known of it
/// before a worker reads it whole.
#[derive(Debug, Clone)]
pub struct NewJob {
    pub id: String,
    pub kind: Kind,
    pub bytes: u64,
    pub tiff: bool,
}

/// What a worker made of a job: what its row records once it is ready.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Made {
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub animated: bool,
    pub display: bool,
    pub sha256: Vec<u8>,
    pub duration_ms: Option<u64>,
    pub audio: bool,
    /// A video asked to be kept as recorded and converted after all, since
    /// MP4 cannot hold it or what was kept did not decode cleanly. Absent
    /// from an older worker's report, which never says so.
    #[serde(default)]
    pub converted_from_recorded: bool,
    /// The colours of its wash (`wash::Field`'s bytes). Absent from an older
    /// worker's report, and made later by one that knows of them.
    #[serde(default)]
    pub wash: Vec<u8>,
}

/// A job a worker has claimed: the image to make and whose it is.
#[derive(Debug, Clone)]
pub struct Claimed {
    pub image: Image,
    pub owner: String,
}

impl Db {
    /// The upload's image, added as processing where its upload reserved:
    /// the job a worker takes up. False when the upload is gone (its album
    /// was deleted while the file was on its way), is not `owner`'s, or
    /// ended another way first (it was cancelled).
    pub async fn begin_job(&self, owner: &str, upload: &str, job: NewJob) -> Result<bool> {
        let (o, upload) = (owner.to_string(), upload.to_string());
        self.write_as(owner, move |tx, changed| {
            let Some((album, position, name, as_recorded)) = tx
                .query_row(
                    "SELECT album, position, name, as_recorded FROM uploads \
                     WHERE id = ?1 AND owner = ?2 AND image IS NULL AND error IS NULL",
                    params![upload, o],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, bool>(3)?,
                        ))
                    },
                )
                .optional()?
            else {
                return Ok(false);
            };
            tx.execute(
                "INSERT INTO images (id, album, position, kind, width, height, bytes, sha256, name, created_at, state, as_recorded, tiff_bytes) \
                 VALUES (?1, ?2, ?3, ?4, 0, 0, ?5, X'', ?6, ?7, 'processing', ?8, ?9)",
                params![
                    job.id,
                    album,
                    position,
                    job.kind.as_str(),
                    job.bytes as i64,
                    name,
                    now(),
                    as_recorded,
                    if job.tiff { job.bytes as i64 } else { 0 },
                ],
            )?;
            tx.execute(
                "UPDATE uploads SET image = ?1 WHERE id = ?2 AND owner = ?3",
                params![job.id, upload, o],
            )?;
            tx.execute(
                "UPDATE albums SET updated_at = ?1 WHERE id = ?2 AND owner = ?3",
                params![now(), album, o],
            )?;
            changed.extend([
                Topic::Images(album.clone()),
                Topic::Holds(album),
                Topic::Usage(o),
            ]);
            Ok(true)
        })
        .await
    }

    /// Claim the oldest job no worker holds, of videos or of images, for
    /// `worker` until `until`, other than those it is `making`: one it held
    /// and lost track of (its end never heard) it takes up again once the
    /// lease lapses. Quiet: a claim changes nothing anyone sees.
    pub async fn claim(
        &self,
        worker: &str,
        video: bool,
        until: i64,
        making: &[String],
    ) -> Result<Option<Claimed>> {
        let worker = worker.to_string();
        let making = serde_json::to_string(making).expect("serialisable");
        self.run_quiet(move |c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let image = tx
                .query_row(
                    "UPDATE images SET lease_until = ?1, claimed_by = ?2, attempts = attempts + 1 \
                     WHERE id = (SELECT id FROM images WHERE state = 'processing' \
                       AND (lease_until IS NULL OR lease_until < ?3) AND (kind = 'mp4') = ?4 \
                       AND id NOT IN (SELECT value FROM json_each(?5)) \
                       ORDER BY created_at LIMIT 1) \
                     RETURNING *",
                    params![until, worker, now(), video, making],
                    Image::from_row,
                )
                .optional()?;
            let claimed = match image {
                Some(image) => {
                    // Copies a worker stores for it are found and removed
                    // should the job go before it is made.
                    tx.execute(
                        "INSERT OR REPLACE INTO strays (id, since) VALUES (?1, ?2)",
                        params![image.id, now()],
                    )?;
                    let owner = tx.query_row(
                        "SELECT owner FROM albums WHERE id = ?1",
                        [&image.album],
                        |r| r.get(0),
                    )?;
                    Some(Claimed { image, owner })
                }
                None => None,
            };
            tx.commit()?;
            Ok(claimed)
        })
        .await
    }

    /// Keep `worker`'s claim on job `id` until `until`. False when it no
    /// longer holds it: the job was deleted, or its lease lapsed and another
    /// took it.
    pub async fn renew(&self, worker: &str, id: &str, until: i64) -> Result<bool> {
        let (worker, id) = (worker.to_string(), id.to_string());
        self.run_quiet(move |c| {
            c.execute(
                "UPDATE images SET lease_until = ?1 \
                 WHERE id = ?2 AND claimed_by = ?3 AND state = 'processing'",
                params![until, id, worker],
            )
            .map(|n| n == 1)
        })
        .await
    }

    /// Give job `id` back, for any worker to take after `after`. False when
    /// `worker` did not hold it.
    pub async fn release(&self, worker: &str, id: &str, after: i64) -> Result<bool> {
        let (worker, id) = (worker.to_string(), id.to_string());
        self.run_quiet(move |c| {
            c.execute(
                "UPDATE images SET lease_until = ?1, claimed_by = NULL \
                 WHERE id = ?2 AND claimed_by = ?3 AND state = 'processing'",
                params![after, id, worker],
            )
            .map(|n| n == 1)
        })
        .await
    }

    /// Record the original `worker` stored for job `id`: its length and
    /// SHA-256, which the row keeps once the job is made. False when `worker`
    /// does not hold the job.
    pub async fn record_original(
        &self,
        worker: &str,
        id: &str,
        bytes: u64,
        sha256: [u8; 32],
    ) -> Result<bool> {
        let (worker, id) = (worker.to_string(), id.to_string());
        self.run_quiet(move |c| {
            c.execute(
                "UPDATE images SET bytes = ?1, sha256 = ?2 \
                 WHERE id = ?3 AND claimed_by = ?4 AND state = 'processing'",
                params![bytes as i64, sha256.to_vec(), id, worker],
            )
            .map(|n| n == 1)
        })
        .await
    }

    /// Give back every job `worker` holds, refunding their attempts: a worker
    /// stopping.
    pub async fn release_all(&self, worker: &str) -> Result<()> {
        let worker = worker.to_string();
        self.run_quiet(move |c| {
            c.execute(
                "UPDATE images SET lease_until = 0, claimed_by = NULL, attempts = MAX(0, attempts - 1) \
                 WHERE claimed_by = ?1 AND state = 'processing'",
                [worker],
            )
            .map(drop)
        })
        .await
    }

    /// Mark job `id`, which `worker` holds, ready with what its copies came
    /// to, claiming the copies [`add_stray`](Self::add_stray) recorded.
    /// False when `worker` no longer holds it: deleted while its copies were
    /// made, or its lease lapsed and another took it.
    pub async fn finish_job(
        &self,
        owner: &str,
        worker: &str,
        id: &str,
        made: Made,
    ) -> Result<bool> {
        let (o, worker, id) = (owner.to_string(), worker.to_string(), id.to_string());
        self.write_as(owner, move |tx, changed| {
            let album = tx.query_row(
                "UPDATE images SET state = 'ready', width = ?1, height = ?2, bytes = ?3, animated = ?4, \
                   display = ?5, sha256 = ?6, duration_ms = ?7, audio = ?8, converted_from_recorded = ?12, wash = ?13, \
                   lease_until = NULL, claimed_by = NULL \
                 WHERE id = ?9 AND state = 'processing' AND claimed_by = ?11 \
                   AND album IN (SELECT id FROM albums WHERE owner = ?10) \
                 RETURNING album",
                params![
                    made.width,
                    made.height,
                    made.bytes as i64,
                    made.animated,
                    made.display,
                    made.sha256,
                    made.duration_ms.map(|d| d as i64),
                    made.audio,
                    id,
                    o,
                    worker,
                    made.converted_from_recorded,
                    Field::from_bytes(&made.wash).map(|_| made.wash),
                ],
                |r| r.get::<_, String>(0),
            );
            let Some(album) = album.optional()? else {
                return Ok(false);
            };
            tx.execute("DELETE FROM strays WHERE id = ?1", [&id])?;
            let covers: bool = tx.query_row(
                &format!("SELECT {COVER} = ?1 FROM albums a WHERE a.id = ?2"),
                [&id, &album],
                |r| r.get(0),
            )?;
            changed.extend(covers.then(|| Topic::Album(album.clone())));
            changed.extend([Topic::Image(id), Topic::Holds(album), Topic::Usage(o)]);
            Ok(true)
        })
        .await
    }

    /// Images whose wash no worker has made: those from before there was one,
    /// and those an older worker made. The newest first, `limit` at most.
    pub async fn unwashed(&self, limit: u32) -> Result<Vec<String>> {
        self.run_quiet(move |c| {
            c.prepare_cached(
                "SELECT id FROM images WHERE wash IS NULL AND state = 'ready' \
                 ORDER BY created_at DESC LIMIT ?1",
            )?
            .query_map([limit], |r| r.get(0))?
            .collect()
        })
        .await
    }

    /// Keep image `id`'s wash, or that there is none to be had of it. False
    /// when it is not waiting for one.
    pub async fn record_wash(&self, id: &str, wash: Option<Field>) -> Result<bool> {
        let id = id.to_string();
        self.run_quiet(move |c| {
            let wash = wash.as_ref().map_or(&[][..], Field::as_bytes);
            c.execute(
                "UPDATE images SET wash = ?1 \
                 WHERE id = ?2 AND wash IS NULL AND state = 'ready'",
                params![wash, id],
            )
            .map(|n| n == 1)
        })
        .await
    }

    /// Jobs, of videos or of images, queued by `before` that no worker holds,
    /// and whose each is.
    pub async fn waiting(&self, video: bool, before: i64) -> Result<Vec<(String, String)>> {
        self.run_quiet(move |c| {
            c.prepare_cached(
                "SELECT images.id, albums.owner FROM images JOIN albums ON albums.id = images.album \
                 WHERE state = 'processing' AND (lease_until IS NULL OR lease_until < ?1) \
                   AND (kind = 'mp4') = ?2 AND images.created_at <= ?3",
            )?
            .query_map(params![now(), video, before], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
        })
        .await
    }

    /// Mark job `id`, which no worker holds, failed, saying why. False when
    /// one does, or it ended.
    pub async fn fail_waiting(
        &self,
        owner: &str,
        id: &str,
        why: crate::jobs::Failure,
    ) -> Result<bool> {
        let (o, id) = (owner.to_string(), id.to_string());
        self.run_as(owner, move |c, changed| {
            let album = c.query_row(
                "UPDATE images SET state = 'failed', failure = ?1, bytes = 0, tiff_bytes = 0, lease_until = NULL, claimed_by = NULL \
                 WHERE id = ?2 AND state = 'processing' AND (lease_until IS NULL OR lease_until < ?4) \
                   AND album IN (SELECT id FROM albums WHERE owner = ?3) \
                 RETURNING album",
                params![why, id, o, now()],
                |r| r.get(0),
            );
            let Some(album) = album.optional()? else {
                return Ok(false);
            };
            changed.extend([Topic::Image(id), Topic::Holds(album), Topic::Usage(o)]);
            Ok(true)
        })
        .await
    }

    /// Mark job `id`, which `worker` holds, failed, saying why. False when
    /// `worker` no longer holds it.
    pub async fn fail_job(
        &self,
        owner: &str,
        worker: &str,
        id: &str,
        why: crate::jobs::Failure,
    ) -> Result<bool> {
        let (o, worker, id) = (owner.to_string(), worker.to_string(), id.to_string());
        self.run_as(owner, move |c, changed| {
            let album = c.query_row(
                "UPDATE images SET state = 'failed', failure = ?1, bytes = 0, tiff_bytes = 0, lease_until = NULL, claimed_by = NULL \
                 WHERE id = ?2 AND state = 'processing' AND claimed_by = ?4 \
                   AND album IN (SELECT id FROM albums WHERE owner = ?3) \
                 RETURNING album",
                params![why, id, o, worker],
                |r| r.get(0),
            );
            let Some(album) = album.optional()? else {
                return Ok(false);
            };
            changed.extend([Topic::Image(id), Topic::Holds(album), Topic::Usage(o)]);
            Ok(true)
        })
        .await
    }
}

#[cfg(test)]
mod tests;
