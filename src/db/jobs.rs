//! The job queue: an image row in state `processing`, claimed by a worker
//! with a lease, and finished or failed by it.
//!
//! Every statement here that a person can cause takes the owner and checks it
//! in the same statement, so a request naming someone else's image changes
//! nothing and reads as not found.

use koan_kit_web::wash::Field;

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
        self.write_as(owner, move |tx| {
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
        self.write_as(owner, move |tx| {
            let n = tx.execute(
                "UPDATE images SET state = 'ready', width = ?1, height = ?2, bytes = ?3, animated = ?4, \
                   display = ?5, sha256 = ?6, duration_ms = ?7, audio = ?8, converted_from_recorded = ?12, wash = ?13, \
                   lease_until = NULL, claimed_by = NULL \
                 WHERE id = ?9 AND state = 'processing' AND claimed_by = ?11 \
                   AND album IN (SELECT id FROM albums WHERE owner = ?10)",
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
            )?;
            if n == 0 {
                return Ok(false);
            }
            tx.execute("DELETE FROM strays WHERE id = ?1", [&id])?;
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
        self.run_as(owner, move |c| {
            c.execute(
                "UPDATE images SET state = 'failed', failure = ?1, bytes = 0, tiff_bytes = 0, lease_until = NULL, claimed_by = NULL \
                 WHERE id = ?2 AND state = 'processing' AND (lease_until IS NULL OR lease_until < ?4) \
                   AND album IN (SELECT id FROM albums WHERE owner = ?3)",
                params![why, id, o, now()],
            )
            .map(|n| n == 1)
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
        self.run_as(owner, move |c| {
            c.execute(
                "UPDATE images SET state = 'failed', failure = ?1, bytes = 0, tiff_bytes = 0, lease_until = NULL, claimed_by = NULL \
                 WHERE id = ?2 AND state = 'processing' AND claimed_by = ?4 \
                   AND album IN (SELECT id FROM albums WHERE owner = ?3)",
                params![why, id, o, worker],
            )
            .map(|n| n == 1)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::*;
    use crate::jobs::Failure;

    #[tokio::test]
    async fn a_failed_tiff_counts_for_nothing() {
        let db = Db::temp().await;
        let album = db.create_album("ann", "").await.unwrap();
        let files = vec![("a.tiff".into(), 9), ("b.tiff".into(), 9)];
        let uploads = db
            .begin_uploads("ann", &album.id, files, false)
            .await
            .unwrap()
            .unwrap();
        for (upload, id) in uploads.iter().zip(["HELD000000", "WAITING000"]) {
            let job = NewJob {
                id: id.into(),
                kind: Kind::Png,
                bytes: 9,
                tiff: true,
            };
            assert!(db.begin_job("ann", &upload.id, job).await.unwrap());
        }
        let held = db.claim("w", false, now() + 60_000, &[]).await.unwrap();
        let held = held.unwrap().image.id;
        let waiting = db.waiting(false, now()).await.unwrap();
        let [(waiting, owner)] = &waiting[..] else {
            panic!("one waits: {waiting:?}");
        };
        assert_eq!(owner, "ann");
        let why = Failure::Unattended;
        assert!(!db.fail_waiting("ann", &held, why).await.unwrap(), "held");
        assert!(!db.fail_waiting("bob", waiting, why).await.unwrap());
        assert!(db.fail_waiting("ann", waiting, why).await.unwrap());
        assert!(db.fail_job("ann", "w", &held, why).await.unwrap());
        for id in [&held, waiting] {
            assert_eq!(db.image(id).await.unwrap().unwrap().0.stored(), 0);
        }
    }

    #[tokio::test]
    async fn a_jobs_copies_are_never_swept_while_it_is_made() {
        let db = Db::temp().await;
        let album = db.create_album("ann", "").await.unwrap();
        let uploads = db
            .begin_uploads("ann", &album.id, vec![("a".into(), 1)], false)
            .await
            .unwrap()
            .unwrap();
        let job = NewJob {
            id: "MAKING0000".into(),
            kind: Kind::Jpeg,
            bytes: 1,
            tiff: false,
        };
        assert!(db.begin_job("ann", &uploads[0].id, job).await.unwrap());
        // Recorded before they are written, and the row stands: the sweep
        // leaves them.
        db.add_stray("MAKING0000").await.unwrap();
        assert!(db.claim_strays(now() + 1).await.unwrap().is_empty());
        // Deleted meanwhile: the worker's finish fails and the sweep has them.
        db.delete_images("ann", vec!["MAKING0000".into()])
            .await
            .unwrap();
        assert!(
            !db.finish_job("ann", "w", "MAKING0000", Made::default())
                .await
                .unwrap()
        );
        assert_eq!(db.claim_strays(now() + 1).await.unwrap(), ["MAKING0000"]);
    }

    #[tokio::test]
    async fn a_job_is_claimed_once_until_its_lease_lapses() {
        let db = Db::temp().await;
        let (picture, video) = queued(&db).await;
        let later = now() + 60_000;
        let claimed = db.claim("w1", false, later, &[]).await.unwrap().unwrap();
        assert_eq!(
            (claimed.image.id.as_str(), claimed.owner.as_str()),
            (picture.as_str(), "ann")
        );
        assert_eq!(claimed.image.status, Status::Processing);
        // Pictures and videos are claimed apart, and a held one is not offered.
        assert!(db.claim("w2", false, later, &[]).await.unwrap().is_none());
        assert_eq!(
            db.claim("w2", true, later, &[])
                .await
                .unwrap()
                .unwrap()
                .image
                .id,
            video
        );
        assert!(db.renew("w1", &picture, later).await.unwrap());
        assert!(
            !db.renew("w2", &picture, later).await.unwrap(),
            "only its holder renews it"
        );
        // A lapsed lease is anyone's.
        assert!(db.renew("w1", &picture, now() - 1).await.unwrap());
        let again = db.claim("w3", false, later, &[]).await.unwrap().unwrap();
        assert_eq!(
            (again.image.id.as_str(), again.image.status),
            (picture.as_str(), Status::Processing)
        );
        assert!(
            !db.renew("w1", &picture, later).await.unwrap(),
            "w1 lost it"
        );
        // Put back to wait a while, then taken up again.
        db.release("w3", &picture, now() + 60_000).await.unwrap();
        assert!(db.claim("w4", false, later, &[]).await.unwrap().is_none());
        db.release("w3", &picture, 0).await.unwrap();
        assert!(
            db.claim("w4", false, later, &[]).await.unwrap().is_none(),
            "w3 no longer held it"
        );
        // A worker takes up a lapsed job of its own it is not making, as
        // when its end was never heard, but not one it is.
        assert!(db.renew("w2", &video, now() - 1).await.unwrap());
        assert!(
            db.claim("w2", true, later, std::slice::from_ref(&video))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            db.claim("w2", true, later, &[])
                .await
                .unwrap()
                .unwrap()
                .image
                .id,
            video
        );
    }

    /// An image made before its worker kept a wash is waiting for one until
    /// it has it, or is known to have none.
    #[tokio::test]
    async fn an_image_without_a_wash_waits_for_one() {
        let db = Db::temp().await;
        let (picture, video) = queued(&db).await;
        for video in [true, false] {
            db.claim("w", video, now() + 60_000, &[])
                .await
                .unwrap()
                .unwrap();
        }
        assert!(db.unwashed(9).await.unwrap().is_empty(), "nothing is made");
        let field = Field::of_rgba(&[9, 99, 199, 255], 1, 1).unwrap();
        let washed = Made {
            wash: field.as_bytes().to_vec(),
            ..Made::default()
        };
        assert!(db.finish_job("ann", "w", &video, washed).await.unwrap());
        let older = Made::default();
        assert!(db.finish_job("ann", "w", &picture, older).await.unwrap());
        assert_eq!(
            db.unwashed(9).await.unwrap(),
            std::slice::from_ref(&picture)
        );
        let (image, _) = db.image(&video).await.unwrap().unwrap();
        assert_eq!(image.wash.as_ref(), Some(&field));

        assert!(db.record_wash(&picture, None).await.unwrap());
        assert!(db.unwashed(9).await.unwrap().is_empty());
        assert!(
            !db.record_wash(&picture, Some(field)).await.unwrap(),
            "settled once"
        );
    }

    /// A video converted though it was asked to be kept as recorded says so
    /// on its row, and one kept as asked does not; an older worker's report,
    /// which has no such field, reads as kept.
    #[tokio::test]
    async fn a_finished_job_records_whether_it_was_converted_after_all() {
        let db = Db::temp().await;
        let (picture, video) = queued(&db).await;
        for video in [true, false] {
            db.claim("w", video, now() + 60_000, &[])
                .await
                .unwrap()
                .unwrap();
        }
        let converted = Made {
            converted_from_recorded: true,
            ..Made::default()
        };
        assert!(db.finish_job("ann", "w", &video, converted).await.unwrap());
        assert!(
            db.finish_job("ann", "w", &picture, Made::default())
                .await
                .unwrap()
        );
        let (v, _) = db.image(&video).await.unwrap().unwrap();
        let (p, _) = db.image(&picture).await.unwrap().unwrap();
        assert!(v.converted_from_recorded);
        assert!(!p.converted_from_recorded);

        let older: Made = serde_json::from_str(
            r#"{"width":1,"height":1,"bytes":0,"animated":false,"display":false,"sha256":[],"duration_ms":null,"audio":false}"#,
        )
        .unwrap();
        assert!(!older.converted_from_recorded);
    }

    #[tokio::test]
    async fn a_made_job_is_ready_and_a_failed_one_says_why() {
        let db = Db::temp().await;
        let (picture, video) = queued(&db).await;
        let made = Made {
            width: 640,
            height: 360,
            bytes: 99,
            sha256: vec![7; 32],
            duration_ms: Some(4200),
            audio: true,
            display: true,
            ..Made::default()
        };
        db.claim("w", true, now() + 60_000, &[])
            .await
            .unwrap()
            .unwrap();
        db.claim("w", false, now() + 60_000, &[])
            .await
            .unwrap()
            .unwrap();
        assert!(
            !db.finish_job("ann", "other", &video, made.clone())
                .await
                .unwrap(),
            "only its holder finishes it"
        );
        assert!(db.finish_job("ann", "w", &video, made).await.unwrap());
        let (v, _) = db.image(&video).await.unwrap().unwrap();
        assert_eq!(
            (v.status, v.width, v.duration_ms, v.audio, v.display),
            (Status::Ready, 640, Some(4200), true, true)
        );
        assert!(
            !db.finish_job("bob", "w", &picture, Made::default())
                .await
                .unwrap(),
            "not bob's"
        );
        assert!(
            !db.fail_job("ann", "other", &picture, Failure::Unreadable)
                .await
                .unwrap()
        );
        assert!(
            db.fail_job("ann", "w", &picture, Failure::Unreadable)
                .await
                .unwrap()
        );
        let (p, _) = db.image(&picture).await.unwrap().unwrap();
        assert_eq!(
            (p.status, p.failure),
            (Status::Failed, Some(Failure::Unreadable))
        );
        assert!(
            db.claim("w", false, now() + 1000, &[])
                .await
                .unwrap()
                .is_none()
        );
    }
}
