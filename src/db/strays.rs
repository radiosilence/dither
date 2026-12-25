//! Strays, the store's objects no row names any more, and the generation each copy of the database is stamped with.

use super::*;
use crate::store::{self, RECIPE, VARIANTS};

/// Record `keys`, each of file `file`, as strays from now.
pub(super) fn add(c: &Connection, file: &str, keys: &[String]) -> Result<()> {
    let mut insert =
        c.prepare_cached("INSERT OR REPLACE INTO strays (key, file, since) VALUES (?1, ?2, ?3)")?;
    for key in keys {
        insert.execute(params![key, file, now()])?;
    }
    Ok(())
}

/// Where the copies made of `file` by `recipe` are kept.
pub(super) fn copies(file: &str, recipe: u32) -> Vec<String> {
    VARIANTS
        .iter()
        .map(|v| store::key(*v, file, recipe).to_string())
        .collect()
}

/// Record everything kept of photos `ids` as strays: their keys.
pub(super) fn of_photos(c: &Connection, ids: &[String]) -> Result<Vec<String>> {
    let ids = listed(ids);
    let mut all = Vec::new();
    let files: Vec<String> = c
        .prepare_cached("SELECT id FROM files WHERE photo IN (SELECT value FROM json_each(?1))")?
        .query_map([&ids], |r| r.get(0))?
        .collect::<Result<_>>()?;
    for file in files {
        let key = store::file(&file).to_string();
        add(c, &file, std::slice::from_ref(&key))?;
        all.push(key);
    }
    let made: Vec<(String, u32)> = c
        .prepare_cached(
            "SELECT file, recipe FROM photos WHERE id IN (SELECT value FROM json_each(?1)) AND recipe > 0 \
             UNION SELECT file, ?2 FROM jobs WHERE photo IN (SELECT value FROM json_each(?1)) AND file IS NOT NULL",
        )?
        .query_map(params![ids, RECIPE], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_>>()?;
    for (file, recipe) in made {
        let keys = copies(&file, recipe);
        add(c, &file, &keys)?;
        all.extend(keys);
    }
    Ok(all)
}

impl Db {
    /// Record `keys`, of file `file`, before they are stored: should what they are for fail, or the process stop, the
    /// sweep knows to remove them. Quiet, as a restored database without the record only leaves them in place.
    pub async fn add_strays(&self, file: &str, keys: Vec<String>) -> Result<()> {
        let file = file.to_string();
        self.run_quiet(move |c| add(c, &file, &keys)).await
    }

    /// Forget the records of what the store confirmed gone.
    pub async fn settle_strays(&self, keys: Vec<String>) -> Result<()> {
        self.run_quiet(move |c| {
            c.execute(
                "DELETE FROM strays WHERE key IN (SELECT value FROM json_each(?1))",
                [listed(&keys)],
            )
            .map(drop)
        })
        .await
    }

    /// Take the records of objects recorded before `before` that no row names, for the sweep to delete, each with
    /// its file. Taken, so what finishes after this can no longer claim them.
    pub async fn claim_strays(&self, before: i64) -> Result<Vec<(String, String)>> {
        self.run_quiet(move |c| {
            c.prepare(
                "DELETE FROM strays WHERE since < ?1 \
                   AND NOT EXISTS (SELECT 1 FROM files WHERE id = strays.file AND strays.key LIKE 'f/%') \
                   AND NOT EXISTS (SELECT 1 FROM photos WHERE file = strays.file AND recipe > 0 \
                     AND strays.key LIKE '%.' || recipe) \
                   AND NOT EXISTS (SELECT 1 FROM jobs WHERE file = strays.file AND strays.key NOT LIKE 'f/%') \
                 RETURNING key, file",
            )?
            .query_map([before], |r| Ok((r.get(0)?, r.get(1)?)))?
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

    #[tokio::test]
    async fn each_copy_of_the_database_has_a_later_generation() {
        let db = Db::temp().await;
        assert_eq!(db.next_generation().await.unwrap(), 1);
        assert_eq!(db.next_generation().await.unwrap(), 2);
    }
}
