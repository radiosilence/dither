//! Cameras that send photos by themselves (`crate::cameras`), each paired by someone who typed the code it showed.
//!
//! What a camera sends, it sends as whoever paired it, and only while they may still write to the library.

use super::*;
use crate::format::stem;

/// How long a camera sends nothing before what comes next is another import.
const IMPORT: i64 = 12 * 3600 * 1000;
/// How often it is written down that a camera is there: it says so every few seconds.
const SEEN: i64 = 60 * 1000;
/// How many files that were not kept are remembered of a camera.
const REFUSED: i64 = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedCamera {
    pub id: String,
    pub library: String,
    /// What it calls itself.
    pub name: String,
    /// The last of its files that was kept; empty before the first.
    pub file: String,
    /// Those that were not, the last first.
    pub refused: Vec<RefusedFile>,
    pub paired_at: i64,
    pub seen_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedFile {
    pub name: String,
    pub why: String,
    pub at: i64,
}

impl PairedCamera {
    fn from_row(r: &Row) -> Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            library: r.get("library")?,
            name: r.get("name")?,
            file: r.get("file")?,
            refused: Vec::new(),
            paired_at: r.get("paired_at")?,
            seen_at: r.get("seen_at")?,
        })
    }
}

/// The photo that a file called `name` is of: that of the last file from `folder` in `import` whose name differs from it
/// only in the extension. Not one that has a file of that very name, since cameras use their names again, nor one that
/// has been put in the trash or deleted.
fn beside(w: &Write, import: &str, folder: &str, name: &str) -> Result<Option<String>> {
    let name = name.to_lowercase();
    let mut files: Vec<(String, String, bool)> = w
        .prepare_cached(
            "SELECT photo, name, file IS NOT NULL FROM uploads \
             WHERE import = ?1 AND folder = ?2 AND error IS NULL ORDER BY created_at DESC, rowid DESC",
        )?
        .query_map([import, folder], |r| {
            Ok((r.get(0)?, r.get::<_, String>(1)?.to_lowercase(), r.get(2)?))
        })?
        .collect::<Result<_>>()?;
    let Some(photo) = files
        .iter()
        .find(|(_, other, _)| stem(other) == stem(&name))
        .map(|(photo, ..)| photo.clone())
    else {
        return Ok(None);
    };
    // Those it has. One that never got here, as when the server stopped, is what is being sent again.
    files.retain(|(of, _, kept)| *of == photo && *kept);
    let there: Option<bool> = w
        .prepare_cached("SELECT trashed_at IS NOT NULL FROM photos WHERE id = ?1")?
        .query_row([&photo], |r| r.get(0))
        .optional()?;
    let gone = there.unwrap_or(!files.is_empty());
    let again = files.iter().any(|(_, other, _)| *other == name);
    Ok((!gone && !again).then_some(photo))
}

impl Db {
    /// Pair the camera whose key has the digest `key` with `library`, as `who`, in place of what it was paired with
    /// there before. False when `who` may not write to it.
    pub async fn pair_camera(
        &self,
        who: i64,
        library: &str,
        key: [u8; 32],
        name: &str,
    ) -> Result<bool> {
        let (library, name) = (library.to_string(), name.to_string());
        self.write(move |w| {
            if !w.may(who, &library)? {
                return Ok(false);
            }
            w.execute(
                "DELETE FROM paired_cameras WHERE library = ?1 AND account = ?2 AND name = ?3",
                params![library, who, name],
            )?;
            w.execute(
                "INSERT INTO paired_cameras (id, library, account, key, name, paired_at, seen_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                params![crate::id::new(), library, who, key, name, now()],
            )?;
            w.tell([Topic::Cameras(library)]);
            Ok(true)
        })
        .await
    }

    /// The cameras paired with `library`, the last paired first, if `who` is in it.
    pub async fn paired_cameras(&self, who: i64, library: &str) -> Result<Vec<PairedCamera>> {
        let library = library.to_string();
        self.run(move |c| {
            let mut cameras: Vec<PairedCamera> = c
                .prepare_cached(&format!(
                    "SELECT * FROM paired_cameras WHERE library = ?2 AND library IN ({READS}) \
                     ORDER BY paired_at DESC, id"
                ))?
                .query_map(params![who, library], PairedCamera::from_row)?
                .collect::<Result<_>>()?;
            for camera in &mut cameras {
                camera.refused = c
                    .prepare_cached(
                        "SELECT name, why, at FROM refused_files WHERE camera = ?1 ORDER BY at DESC, name",
                    )?
                    .query_map([&camera.id], |r| {
                        Ok(RefusedFile {
                            name: r.get(0)?,
                            why: r.get(1)?,
                            at: r.get(2)?,
                        })
                    })?
                    .collect::<Result<_>>()?;
            }
            Ok(cameras)
        })
        .await
    }

    /// The camera whose key has the digest `key`, and the name of whoever paired it, while they may write to its
    /// library.
    pub async fn camera_by_key(&self, key: [u8; 32]) -> Result<Option<(PairedCamera, String)>> {
        let found = self
            .run_quiet(move |c| {
                c.prepare_cached(
                    "SELECT c.*, u.username FROM paired_cameras c \
                     JOIN users u ON u.id = c.account AND u.role <> ?2 \
                     JOIN members m ON m.library = c.library AND m.account = c.account AND m.role <> 'viewer' \
                     WHERE c.key = ?1",
                )?
                .query_row(params![key, Role::Readonly.as_str()], |r| {
                    Ok((PairedCamera::from_row(r)?, r.get("username")?))
                })
                .optional()
            })
            .await?;
        if let Some((camera, _)) = &found
            && now() - camera.seen_at >= SEEN
        {
            let id = camera.id.clone();
            self.run_quiet(move |c| {
                c.execute(
                    "UPDATE paired_cameras SET seen_at = ?1 WHERE id = ?2",
                    params![now(), id],
                )
            })
            .await?;
            self.topics()
                .changed([Topic::Cameras(camera.library.clone())]);
        }
        Ok(found)
    }

    /// Unpair camera `id`, if `who` may write to its library.
    pub async fn unpair_camera(&self, who: i64, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.write(move |w| {
            let library: Option<String> = w
                .query_row(
                    "DELETE FROM paired_cameras WHERE id = ?2 AND library IN \
                       (SELECT library FROM members WHERE account = ?1 AND role <> 'viewer') \
                     RETURNING library",
                    params![who, id],
                    |r| r.get(0),
                )
                .optional()?;
            let gone = library.is_some();
            w.tell(library.map(Topic::Cameras));
            Ok(gone)
        })
        .await
    }

    /// The camera whose key has the digest `key` gave it up.
    pub async fn camera_left(&self, key: [u8; 32]) -> Result<()> {
        self.write(move |w| {
            let library: Option<String> = w
                .query_row(
                    "DELETE FROM paired_cameras WHERE key = ?1 RETURNING library",
                    [key],
                    |r| r.get(0),
                )
                .optional()?;
            w.tell(library.map(Topic::Cameras));
            Ok(())
        })
        .await
    }

    /// An upload for a file that camera `id` has sent, from a `folder` of its own, or `None` when it is no longer
    /// paired or whoever paired it may no longer write. A raw and its JPEG come one after the other and are one photo.
    pub async fn begin_from_camera(
        &self,
        id: &str,
        folder: &str,
        name: &str,
        size: u64,
    ) -> Result<Option<Upload>> {
        let (id, folder, name) = (id.to_string(), folder.to_string(), name.to_string());
        self.write(move |w| {
            let camera: Option<(String, i64, String, Option<String>)> = w
                .query_row(
                    "SELECT c.library, c.account, c.name, \
                       (SELECT id FROM imports WHERE id = c.import AND COALESCE(ended_at, began_at) > ?2) \
                     FROM paired_cameras c JOIN users u ON u.id = c.account AND u.role <> ?3 WHERE c.id = ?1",
                    params![id, now() - IMPORT, Role::Readonly.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((library, who, source, import)) = camera else {
                return Ok(None);
            };
            let photo = match &import {
                Some(import) => beside(w, import, &folder, &name)?,
                None => None,
            };
            let batch = Batch {
                import,
                source,
                files: vec![Declared {
                    name,
                    folder,
                    size,
                    photo,
                    ..Declared::default()
                }],
                ..Batch::default()
            };
            let Ok(begun) = uploads::begin_batch(w, who, &library, batch)? else {
                return Ok(None);
            };
            let upload = begun.into_iter().next();
            w.execute(
                "UPDATE paired_cameras SET import = ?1 WHERE id = ?2",
                params![upload.as_ref().map(|u| &u.import), id],
            )?;
            Ok(upload)
        })
        .await
    }

    /// What became of a `file` that camera `id` offered: `refused` says why it was not kept, or nothing.
    pub async fn camera_sent(&self, id: &str, file: &str, refused: &str) -> Result<()> {
        let (id, file, refused) = (id.to_string(), file.to_string(), refused.to_string());
        self.write(move |w| {
            let library: Option<String> = w
                .query_row(
                    "UPDATE paired_cameras SET seen_at = ?1, file = CASE ?3 WHEN '' THEN ?2 ELSE file END \
                     WHERE id = ?4 RETURNING library",
                    params![now(), file, refused, id],
                    |r| r.get(0),
                )
                .optional()?;
            if library.is_none() {
                return Ok(());
            }
            w.execute(
                "DELETE FROM refused_files WHERE camera = ?1 AND name = ?2",
                [&id, &file],
            )?;
            if !refused.is_empty() {
                w.execute(
                    "INSERT INTO refused_files (camera, name, why, at) VALUES (?1, ?2, ?3, ?4)",
                    params![id, file, refused, now()],
                )?;
                w.execute(
                    "DELETE FROM refused_files WHERE camera = ?1 AND name NOT IN \
                       (SELECT name FROM refused_files WHERE camera = ?1 ORDER BY at DESC LIMIT ?2)",
                    params![id, REFUSED],
                )?;
            }
            w.tell(library.map(Topic::Cameras));
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{added, arrive, person};
    use super::*;

    /// A camera paired as `of`: its id.
    async fn paired(db: &Db, of: &super::super::tests::Person, key: u8) -> String {
        assert!(
            db.pair_camera(of.id, &of.library, [key; 32], &format!("camera {key}"))
                .await
                .unwrap()
        );
        db.camera_by_key([key; 32]).await.unwrap().unwrap().0.id
    }

    #[tokio::test]
    async fn a_raw_and_its_jpeg_that_come_apart_are_one_photo() {
        let db = Db::temp().await;
        let ann = person(&db, "ann").await;
        let camera = paired(&db, &ann, 1).await;
        let begin = async |name: &str| {
            let begun = db.begin_from_camera(&camera, "", name, 10).await;
            begun.unwrap().unwrap()
        };
        let raw = begin("DSCF0001.RAF").await;
        // On its way or in, the raw is what the JPEG joins.
        let jpeg = begin("DSCF0001.JPG").await;
        assert_eq!(raw.photo, jpeg.photo);
        assert_eq!(raw.import, jpeg.import);
        added(&db, &ann, &raw).await;
        added(&db, &ann, &jpeg).await;
        assert_eq!(db.files(ann.id, &raw.photo).await.unwrap().len(), 2);
        assert_ne!(begin("DSCF0002.RAF").await.photo, raw.photo);
        // The camera began its names again.
        let again = begin("DSCF0001.RAF").await;
        assert_ne!(again.photo, raw.photo);
        assert_eq!(begin("DSCF0001.JPG").await.photo, again.photo);
        // In another folder it is another photo, whatever else is there.
        let other = db.begin_from_camera(&camera, "101_FUJI", "DSCF0002.JPG", 10);
        let other = other.await.unwrap().unwrap();
        assert_ne!(other.photo, begin("DSCF0002.JPG").await.photo);
    }

    #[tokio::test]
    async fn a_file_the_server_stopped_on_joins_its_photo_when_it_comes_again() {
        let db = Db::temp().await;
        let ann = person(&db, "ann").await;
        let camera = paired(&db, &ann, 1).await;
        let begin = async |name: &str| {
            let begun = db.begin_from_camera(&camera, "", name, 10).await;
            begun.unwrap().unwrap()
        };
        let jpeg = begin("DSCF0001.JPG").await;
        added(&db, &ann, &jpeg).await;
        assert_eq!(begin("DSCF0001.RAF").await.photo, jpeg.photo);
        assert_eq!(begin("DSCF0001.RAF").await.photo, jpeg.photo);
    }

    #[tokio::test]
    async fn a_photo_thrown_away_takes_no_more_files() {
        let db = Db::temp().await;
        let ann = person(&db, "ann").await;
        let camera = paired(&db, &ann, 1).await;
        let begin = async |name: &str| {
            let begun = db.begin_from_camera(&camera, "", name, 10).await;
            begun.unwrap().unwrap()
        };
        let binned = begin("DSCF0001.RAF").await;
        added(&db, &ann, &binned).await;
        let photo = vec![binned.photo.clone()];
        db.trash(ann.id, photo.clone(), true).await.unwrap();
        assert_ne!(begin("DSCF0001.JPG").await.photo, binned.photo);
        // For good, and with another of its files left on its way.
        let gone = begin("DSCF0002.RAF").await;
        added(&db, &ann, &gone).await;
        assert_eq!(begin("DSCF0002.JPG").await.photo, gone.photo);
        db.trash(ann.id, vec![gone.photo.clone()], true)
            .await
            .unwrap();
        db.purge(ann.id, vec![gone.photo.clone()]).await.unwrap();
        assert_ne!(begin("DSCF0002.JPG").await.photo, gone.photo);
    }

    #[tokio::test]
    async fn why_a_file_was_not_kept_stays_until_it_is() {
        let db = Db::temp().await;
        let ann = person(&db, "ann").await;
        let camera = paired(&db, &ann, 1).await;
        let now = async || {
            let cameras = db.paired_cameras(ann.id, &ann.library).await.unwrap();
            let refused = cameras[0].refused.iter().map(|r| r.name.clone());
            (cameras[0].file.clone(), refused.collect::<Vec<_>>())
        };
        for (file, refused) in [("1.JPG", "it is cut short"), ("2.JPG", ""), ("3.TXT", "no")] {
            db.camera_sent(&camera, file, refused).await.unwrap();
        }
        let (kept, mut refused) = now().await;
        refused.sort();
        assert_eq!(
            (kept.as_str(), refused),
            ("2.JPG", vec!["1.JPG".into(), "3.TXT".into()])
        );
        db.camera_sent(&camera, "1.JPG", "").await.unwrap();
        assert_eq!(now().await, ("1.JPG".into(), vec!["3.TXT".into()]));
        for n in 0..REFUSED + 5 {
            db.camera_sent(&camera, &n.to_string(), "no").await.unwrap();
        }
        assert_eq!(now().await.1.len(), REFUSED as usize);
    }

    #[tokio::test]
    async fn a_file_sent_twice_is_one_file() {
        let db = Db::temp().await;
        let ann = person(&db, "ann").await;
        let camera = paired(&db, &ann, 1).await;
        let mut photos = Vec::new();
        for _ in 0..2 {
            let upload = db.begin_from_camera(&camera, "", "DSCF0001.RAF", 10).await;
            let upload = upload.unwrap().unwrap();
            match arrive(&db, &ann, &upload, b"the same").await {
                Recorded::Added { photo } | Recorded::Known { photo } => photos.push(photo),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(photos[0], photos[1]);
    }

    #[tokio::test]
    async fn what_comes_after_a_long_while_is_another_import() {
        let db = Db::temp().await;
        let ann = person(&db, "ann").await;
        let camera = paired(&db, &ann, 1).await;
        let begin = async || {
            let begun = db.begin_from_camera(&camera, "", "DSCF0001.RAF", 10).await;
            begun.unwrap().unwrap().import
        };
        let first = begin().await;
        assert_eq!(begin().await, first);
        db.run(|c| c.execute("UPDATE imports SET began_at = began_at - ?1", [IMPORT + 1]))
            .await
            .unwrap();
        assert_ne!(begin().await, first);
    }

    #[tokio::test]
    async fn a_camera_is_its_librarys_and_sends_while_its_owner_may() {
        let db = Db::temp().await;
        let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
        assert!(
            !db.pair_camera(bob.id, &ann.library, [9; 32], "x")
                .await
                .unwrap()
        );
        let camera = paired(&db, &ann, 1).await;
        let of = async |who: i64| db.paired_cameras(who, &ann.library).await.unwrap().len();
        assert_eq!((of(ann.id).await, of(bob.id).await), (1, 0));
        assert!(!db.unpair_camera(bob.id, &camera).await.unwrap());
        assert!(db.camera_by_key([2; 32]).await.unwrap().is_none());

        // Paired again, it is the same camera with another key.
        assert!(
            db.pair_camera(ann.id, &ann.library, [3; 32], "camera 1")
                .await
                .unwrap()
        );
        assert_eq!(of(ann.id).await, 1);
        assert!(db.camera_by_key([1; 32]).await.unwrap().is_none());

        db.set_role(ann.id, Role::Readonly).await.unwrap();
        assert!(db.camera_by_key([3; 32]).await.unwrap().is_none());
        db.set_role(ann.id, Role::User).await.unwrap();
        let (camera, person) = db.camera_by_key([3; 32]).await.unwrap().unwrap();
        assert_eq!(person, "ann");
        assert!(db.unpair_camera(ann.id, &camera.id).await.unwrap());
        assert!(db.camera_by_key([3; 32]).await.unwrap().is_none());
        assert!(
            db.begin_from_camera(&camera.id, "", "a.jpg", 1)
                .await
                .unwrap()
                .is_none()
        );
        // With one paired, the account can still be deleted.
        paired(&db, &ann, 4).await;
        db.delete_account(ann.id).await.unwrap();
        assert!(db.camera_by_key([4; 32]).await.unwrap().is_none());
    }
}
