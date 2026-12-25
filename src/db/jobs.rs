//! The job queue: what the workers have to do, each claimed with a lease, and finished or failed by whoever holds it.
//! Libraries are served in turn, so that a card's worth of photos from one does not hold up another's single one.

use koan_kit_web::wash::Field;

use super::*;
use crate::details::Details;
use crate::store::RECIPE;

/// What a worker made of a photo.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Made {
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    pub display: bool,
    pub duration_ms: Option<u64>,
    pub audio: bool,
    /// A video asked to be kept as recorded and converted after all, since MP4 cannot hold it or what was kept did
    /// not decode cleanly.
    #[serde(default)]
    pub converted_from_recorded: bool,
    /// The colours of its wash (`wash::Field`'s bytes).
    #[serde(default)]
    pub wash: Vec<u8>,
    /// What its files say of it.
    #[serde(default)]
    pub details: Details,
}

/// A job a worker has claimed.
#[derive(Debug, Clone)]
pub struct Claimed {
    pub id: String,
    pub library: String,
    pub photo: String,
    pub as_recorded: bool,
    pub attempts: u32,
    /// The photo's files that no other replaces.
    pub files: Vec<File>,
    /// The one its pictures are to be made of.
    pub file: String,
}

/// A job as it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub library: String,
    pub photo: String,
    pub task: Task,
    pub attempts: u32,
    /// The file whose copies are being made.
    pub file: Option<String>,
}

/// How long a photo's job waits for its other files that are on their way, so that a raw and its JPEG are one job.
const GATHER: i64 = 120_000;

/// Queue the making of `photo`'s pictures, again if a worker is at it, for one that can read the file they are to be
/// made of.
pub(super) fn queue(w: &Write, library: &str, photo: &str) -> Result<()> {
    let files = files::current(w, photo)?;
    w.execute(
        "INSERT INTO jobs (id, library, photo, kind, task, queued_at) VALUES (?1, ?2, ?3, 'screen', ?4, ?5) \
         ON CONFLICT (photo, kind) DO UPDATE SET stale = claimed_by IS NOT NULL, task = excluded.task, attempts = 0",
        params![
            crate::id::new(),
            library,
            photo,
            shown(&files).map_or(Task::Picture, |f| f.format.task()),
            now()
        ],
    )
    .map(drop)
}

impl Db {
    /// Whether what is shown of photo `photo` is still to be made of the files it has, if `who` may look at it.
    pub async fn making(&self, who: i64, photo: &str) -> Result<bool> {
        let photo = photo.to_string();
        self.run(move |c| {
            c.prepare_cached(&format!(
                "SELECT 1 FROM jobs WHERE photo = ?2 AND library IN ({READS})"
            ))?
            .exists(params![who, photo])
        })
        .await
    }

    /// Claim a job no worker holds, of one of `tasks`, for `worker` until `until`: the oldest of the library that has
    /// waited longest to be served, other than those `making` lists. One a worker held and lost track of
    /// (its end never heard) it takes up again once the lease lapses. Quiet: a claim changes nothing anyone sees.
    pub async fn claim(
        &self,
        worker: &str,
        tasks: &[Task],
        until: i64,
        making: &[String],
    ) -> Result<Option<Claimed>> {
        let (worker, making) = (worker.to_string(), listed(making));
        let tasks = serde_json::to_string(tasks).expect("serialisable");
        self.run_quiet(move |c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let job = tx
                .query_row(
                    "SELECT j.id, j.library, j.photo, j.attempts, p.as_recorded \
                     FROM jobs j JOIN libraries l ON l.id = j.library JOIN photos p ON p.id = j.photo \
                     WHERE (j.lease_until IS NULL OR j.lease_until < ?1) \
                       AND j.task IN (SELECT value FROM json_each(?2)) AND j.id NOT IN (SELECT value FROM json_each(?3)) \
                       AND (j.queued_at < ?1 - ?4 OR NOT EXISTS (SELECT 1 FROM uploads \
                         WHERE photo = j.photo AND file IS NULL AND error IS NULL)) \
                     ORDER BY l.served_at, j.queued_at, j.rowid LIMIT 1",
                    params![now(), tasks, making, GATHER],
                    |r| {
                        Ok(Claimed {
                            id: r.get(0)?,
                            library: r.get(1)?,
                            photo: r.get(2)?,
                            attempts: r.get::<_, u32>(3)? + 1,
                            as_recorded: r.get(4)?,
                            files: Vec::new(),
                            file: String::new(),
                        })
                    },
                )
                .optional()?;
            let Some(mut job) = job else {
                return Ok(None);
            };
            job.files = files::current(&tx, &job.photo)?;
            job.file = shown(&job.files).map_or_else(String::new, |f| f.id.clone());
            tx.execute(
                "UPDATE jobs SET lease_until = ?1, claimed_by = ?2, attempts = ?3, stale = 0, file = ?4 \
                 WHERE id = ?5",
                params![until, worker, job.attempts, job.file, job.id],
            )?;
            tx.execute(
                "UPDATE libraries SET served_at = ?1 WHERE id = ?2",
                params![now(), job.library],
            )?;
            // Copies a worker stores for it are found and removed should the photo go before they are recorded.
            strays::add(&tx, &job.file, &strays::copies(&job.file, RECIPE))?;
            tx.commit()?;
            Ok(Some(job))
        })
        .await
    }

    /// Keep `worker`'s claim on job `id` until `until`: the job, while it is still that worker's. `None` once it was
    /// deleted, or its lease lapsed and another took it.
    pub async fn renew(&self, worker: &str, id: &str, until: i64) -> Result<Option<Held>> {
        let (worker, id) = (worker.to_string(), id.to_string());
        self.run_quiet(move |c| {
            c.prepare_cached(
                "UPDATE jobs SET lease_until = ?1 WHERE id = ?2 AND claimed_by = ?3 \
                 RETURNING library, photo, task, attempts, file",
            )?
            .query_row(params![until, id, worker], |r| {
                Ok(Held {
                    library: r.get(0)?,
                    photo: r.get(1)?,
                    task: r.get(2)?,
                    attempts: r.get(3)?,
                    file: r.get(4)?,
                })
            })
            .optional()
        })
        .await
    }

    /// The file `file` of the photo that job `id` is for, while the job is `worker`'s: what it may read.
    pub async fn job_file(&self, worker: &str, id: &str, file: &str) -> Result<Option<File>> {
        let key = [id.to_string(), worker.to_string(), file.to_string()];
        self.run_quiet(move |c| {
            c.prepare_cached(
                "SELECT f.* FROM jobs j JOIN files f ON f.photo = j.photo \
                 WHERE j.id = ?1 AND j.claimed_by = ?2 AND f.id = ?3",
            )?
            .query_row(key, File::from_row)
            .optional()
        })
        .await
    }

    /// Give job `id` back, for any worker to take after `after`. False when `worker` did not hold it.
    pub async fn release(&self, worker: &str, id: &str, after: i64) -> Result<bool> {
        let (worker, id) = (worker.to_string(), id.to_string());
        self.run_quiet(move |c| {
            c.execute(
                "UPDATE jobs SET lease_until = ?1, claimed_by = NULL WHERE id = ?2 AND claimed_by = ?3",
                params![after, id, worker],
            )
            .map(|n| n == 1)
        })
        .await
    }

    /// Give back every job `worker` holds, refunding their attempts: a worker stopping.
    pub async fn release_all(&self, worker: &str) -> Result<()> {
        let worker = worker.to_string();
        self.run_quiet(move |c| {
            c.execute(
                "UPDATE jobs SET lease_until = NULL, claimed_by = NULL, attempts = MAX(0, attempts - 1) \
                 WHERE claimed_by = ?1",
                [worker],
            )
            .map(drop)
        })
        .await
    }

    /// Record what `worker` made of job `id`, whose copies are in place. False when it no longer holds it. A file
    /// that came for the photo meanwhile has the job done again.
    pub async fn finish_job(&self, worker: &str, id: &str, made: Made) -> Result<bool> {
        let (worker, id) = (worker.to_string(), id.to_string());
        self.write(move |w| {
            let Some((library, photo, file)) = ended(w, &worker, &id)? else {
                return Ok(false);
            };
            let n = w.change(&library)?;
            let (old_file, old_recipe): (String, u32) = w.query_row(
                "SELECT file, recipe FROM photos WHERE id = ?1",
                [&photo],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let moved = say(w, &library, &photo, made.details, n)?;
            let format: crate::format::Format =
                w.query_row("SELECT format FROM files WHERE id = ?1", [&file], |r| r.get(0))?;
            w.execute(
                "UPDATE photos SET state = 'ready', failure = '', kind = ?1, file = ?2, recipe = ?3, width = ?4, \
                   height = ?5, animated = ?6, display = ?7, duration_ms = ?8, audio = ?9, \
                   converted_from_recorded = ?10, wash = ?11, change = ?12 WHERE id = ?13",
                params![
                    format.kind().unwrap_or(Kind::Jpeg).as_str(),
                    file,
                    RECIPE,
                    made.width,
                    made.height,
                    made.animated,
                    made.display,
                    made.duration_ms.map(|d| d as i64),
                    made.audio,
                    made.converted_from_recorded,
                    Field::from_bytes(&made.wash).map(|_| made.wash),
                    n,
                    photo
                ],
            )?;
            w.execute(
                "DELETE FROM strays WHERE file = ?1 AND key LIKE '%.' || ?2",
                params![file, RECIPE],
            )?;
            if old_recipe > 0 && (&old_file, old_recipe) != (&file, RECIPE) {
                strays::add(w, &old_file, &strays::copies(&old_file, old_recipe))?;
            }
            tell(w, &library, &photo, moved)?;
            Ok(true)
        })
        .await
    }

    /// Mark the photo of job `id`, which `worker` holds, as one there is nothing to show of, saying why, unless its
    /// pictures were made before. Its files stay, and `details` is what they say of it, if they were read. False when
    /// `worker` no longer holds it.
    pub async fn fail_job(
        &self,
        worker: &str,
        id: &str,
        why: crate::jobs::Failure,
        details: Option<Details>,
    ) -> Result<bool> {
        let (worker, id) = (worker.to_string(), id.to_string());
        self.write(move |w| {
            let Some((library, photo, _)) = ended(w, &worker, &id)? else {
                return Ok(false);
            };
            fail(w, &library, &photo, why, details)?;
            Ok(true)
        })
        .await
    }

    /// Jobs of `task` queued by `before` that no worker holds.
    pub async fn waiting(&self, task: Task, before: i64) -> Result<Vec<String>> {
        self.run_quiet(move |c| {
            c.prepare_cached(
                "SELECT id FROM jobs WHERE (lease_until IS NULL OR lease_until < ?1) AND task = ?2 \
                 AND queued_at <= ?3",
            )?
            .query_map(params![now(), task, before], |r| r.get(0))?
            .collect()
        })
        .await
    }

    /// End job `id`, which no worker holds, as failed, saying why: the photo it was for. `None` when one does, or it
    /// ended.
    pub async fn fail_waiting(
        &self,
        id: &str,
        why: crate::jobs::Failure,
    ) -> Result<Option<String>> {
        let id = id.to_string();
        self.write(move |w| {
            let job: Option<(String, String)> = w
                .query_row(
                    "DELETE FROM jobs WHERE id = ?1 AND (lease_until IS NULL OR lease_until < ?2) \
                     RETURNING library, photo",
                    params![id, now()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((library, photo)) = job else {
                return Ok(None);
            };
            fail(w, &library, &photo, why, None)?;
            Ok(Some(photo))
        })
        .await
    }

    /// Have the pictures of photo `id` made, there being none after a failure. False when `who` may not, or there is
    /// nothing to do.
    pub async fn try_again(&self, who: i64, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.write(move |w| {
            let Some((library, n)) = w.edits(who, Of::Photo, &id)? else {
                return Ok(false);
            };
            let again = w.execute(
                "UPDATE photos SET state = 'processing', failure = '', change = ?1 WHERE id = ?2 AND state = 'failed'",
                params![n, id],
            )? == 1;
            if again {
                queue(w, &library, &id)?;
                tell(w, &library, &id, false)?;
            }
            Ok(again)
        })
        .await
    }
}

/// End job `id`, if `worker` holds it: its library, its photo and the file it made the copies of. It is queued again
/// when a file has come since it was claimed.
fn ended(w: &Write, worker: &str, id: &str) -> Result<Option<(String, String, String)>> {
    let job: Option<(String, String, String, bool)> = w
        .query_row(
            "SELECT library, photo, file, stale FROM jobs WHERE id = ?1 AND claimed_by = ?2",
            [id, worker],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((library, photo, file, stale)) = job else {
        return Ok(None);
    };
    w.execute(
        if stale {
            "UPDATE jobs SET lease_until = NULL, claimed_by = NULL, attempts = 0, stale = 0 WHERE id = ?1"
        } else {
            "DELETE FROM jobs WHERE id = ?1"
        },
        [id],
    )?;
    Ok(Some((library, photo, file)))
}

/// Record what the files of `photo` say of it, and whether that moved it among the library's others.
fn say(w: &Write, library: &str, photo: &str, details: Details, n: i64) -> Result<bool> {
    let details = details.sane();
    let (account, added_at, old): (i64, i64, i64) = w.query_row(
        "SELECT account, added_at, at FROM photos WHERE id = ?1",
        [photo],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let at = details.at().unwrap_or(added_at);
    let camera = camera(w, library, account, &details, n)?;
    w.execute(
        "UPDATE photos SET said = ?1, at = ?2, camera = ?3, change = ?4 WHERE id = ?5",
        params![
            serde_json::to_string(&details).expect("serialisable"),
            at,
            camera,
            n,
            photo
        ],
    )?;
    Ok(at != old)
}

fn fail(
    w: &mut Write,
    library: &str,
    photo: &str,
    why: crate::jobs::Failure,
    details: Option<Details>,
) -> Result<()> {
    let n = w.change(library)?;
    let moved = match details {
        Some(details) => say(w, library, photo, details, n)?,
        None => false,
    };
    w.execute(
        "UPDATE photos SET state = 'failed', failure = ?1, change = ?2 WHERE id = ?3 AND recipe = 0",
        params![why, n, photo],
    )?;
    tell(w, library, photo, moved)
}

/// Say what came of making `photo`, and whether that moved it among the library's others.
fn tell(w: &mut Write, library: &str, photo: &str, moved: bool) -> Result<()> {
    for album in photos::albums_of(w, &[photo.to_string()])? {
        if albums::covers(w, &album, photo)? {
            w.tell([Topic::Album(album.clone())]);
        }
        w.tell([Topic::Holds(album)]);
    }
    w.tell([Topic::Photo(photo.to_string())]);
    w.tell(moved.then(|| Topic::Library(library.to_string())));
    Ok(())
}

/// The camera `details` name, as one of `account`'s in `library`.
fn camera(
    w: &Write,
    library: &str,
    account: i64,
    details: &Details,
    n: i64,
) -> Result<Option<String>> {
    let Some(model) = &details.model else {
        return Ok(None);
    };
    let (make, serial) = (
        details.make.clone().unwrap_or_default(),
        details.serial.clone().unwrap_or_default(),
    );
    w.execute(
        "INSERT INTO cameras (id, library, account, make, model, serial, change) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT DO NOTHING",
        params![crate::id::new(), library, account, make, model, serial, n],
    )?;
    w.query_row(
        "SELECT id FROM cameras WHERE library = ?1 AND account = ?2 AND make = ?3 AND model = ?4 AND serial = ?5",
        params![library, account, make, model, serial],
        |r| r.get(0),
    )
    .optional()
}

#[cfg(test)]
mod tests;
