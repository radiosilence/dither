//! Cameras that send photos by themselves (`crate::cameras`), each paired by someone who typed the code it showed.
//!
//! What a camera sends, it sends as whoever paired it, and only while they may still write to the library.

use super::*;
use crate::format::stem;

/// How long a camera sends nothing before what comes next is another import.
const IMPORT: i64 = 12 * 3600 * 1000;
/// How often it is written down that a camera is there: it says so every few seconds.
const SEEN: i64 = 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedCamera {
    pub id: String,
    pub library: String,
    /// What it calls itself.
    pub name: String,
    /// The last file it offered; empty before the first.
    pub file: String,
    /// Why that one was not kept; empty if it was.
    pub refused: String,
    pub paired_at: i64,
    pub seen_at: i64,
}

impl PairedCamera {
    fn from_row(r: &Row) -> Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            library: r.get("library")?,
            name: r.get("name")?,
            file: r.get("file")?,
            refused: r.get("refused")?,
            paired_at: r.get("paired_at")?,
            seen_at: r.get("seen_at")?,
        })
    }
}

/// The photo that `name` is another file of: the last in `import` whose name differs from it only in the extension.
/// Not one with a file of that very name, since cameras use their names again.
fn beside(w: &Write, import: &str, name: &str) -> Result<Option<String>> {
    let name = name.to_lowercase();
    let files: Vec<(String, String)> = w
        .prepare_cached(
            "SELECT photo, name FROM uploads WHERE import = ?1 AND error IS NULL \
             ORDER BY created_at DESC, rowid DESC",
        )?
        .query_map([import], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_>>()?;
    let names = || {
        files
            .iter()
            .map(|(photo, name)| (photo, name.to_lowercase()))
    };
    let photo = names().find(|(_, other)| stem(other) == stem(&name));
    let Some((photo, _)) = photo else {
        return Ok(None);
    };
    let again = names().any(|(of, other)| of == photo && other == name);
    Ok((!again).then(|| photo.clone()))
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
            c.prepare_cached(&format!(
                "SELECT * FROM paired_cameras WHERE library = ?2 AND library IN ({READS}) \
                 ORDER BY paired_at DESC, id"
            ))?
            .query_map(params![who, library], PairedCamera::from_row)?
            .collect()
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

    /// An upload for a file that camera `id` has sent, or `None` when it is no longer paired. A raw and its JPEG come
    /// one after the other and are one photo.
    pub async fn begin_from_camera(
        &self,
        id: &str,
        name: &str,
        size: u64,
    ) -> Result<Option<Upload>> {
        let (id, name) = (id.to_string(), name.to_string());
        self.write(move |w| {
            let camera: Option<(String, i64, String, Option<String>)> = w
                .query_row(
                    "SELECT c.library, c.account, c.name, \
                       (SELECT id FROM imports WHERE id = c.import AND COALESCE(ended_at, began_at) > ?2) \
                     FROM paired_cameras c WHERE c.id = ?1",
                    params![id, now() - IMPORT],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((library, who, source, import)) = camera else {
                return Ok(None);
            };
            let photo = match &import {
                Some(import) => beside(w, import, &name)?,
                None => None,
            };
            let batch = Batch {
                import,
                source,
                files: vec![Declared {
                    name,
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

    /// What became of the last file that camera `id` offered: `refused` says why it was not kept, or nothing.
    pub async fn camera_sent(&self, id: &str, file: &str, refused: &str) -> Result<()> {
        let (id, file, refused) = (id.to_string(), file.to_string(), refused.to_string());
        self.write(move |w| {
            let library: Option<String> = w
                .query_row(
                    "UPDATE paired_cameras SET file = ?1, refused = ?2, seen_at = ?3 WHERE id = ?4 \
                     RETURNING library",
                    params![file, refused, now(), id],
                    |r| r.get(0),
                )
                .optional()?;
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
            let begun = db.begin_from_camera(&camera, name, 10).await;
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
    }

    #[tokio::test]
    async fn a_file_sent_twice_is_one_file() {
        let db = Db::temp().await;
        let ann = person(&db, "ann").await;
        let camera = paired(&db, &ann, 1).await;
        let mut photos = Vec::new();
        for _ in 0..2 {
            let upload = db.begin_from_camera(&camera, "DSCF0001.RAF", 10).await;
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
            let begun = db.begin_from_camera(&camera, "DSCF0001.RAF", 10).await;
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
            db.begin_from_camera(&camera.id, "a.jpg", 1)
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
