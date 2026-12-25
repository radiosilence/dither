//! View counts, gathered in memory and written in batches, and what is read
//! back of them.

use super::*;

impl Db {
    /// Tell the snapshotter the database changed, for writes made quietly.
    pub fn announce(&self) {
        self.0.writes.send_modify(|n| *n += 1);
    }

    /// Add counts gathered in memory, in one transaction, quietly: the
    /// caller decides when the snapshotter hears of them
    /// ([`Self::announce`]). Counts for a share ended meanwhile are dropped. `p` stays the caller's, to take back on any failure.
    pub async fn add_views(&self, p: Arc<parking_lot::Mutex<crate::views::Pending>>) -> Result<()> {
        // A share that still exists: counts never outlive what they count.
        const EXISTS: &str = "WHERE EXISTS (SELECT 1 FROM shares WHERE id = ?1)";
        let add = |c: &mut Connection, p: &crate::views::Pending| -> Result<()> {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            {
                let mut hits = tx.prepare(&format!(
                    "INSERT INTO views (share, photo, day, kind, hits, views, bytes) \
                     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7 {EXISTS} \
                     ON CONFLICT (share, photo, day, kind) DO UPDATE SET hits = hits + excluded.hits, \
                     views = views + excluded.views, bytes = bytes + excluded.bytes"
                ))?;
                for ((target, day, kind), t) in &p.hits {
                    hits.execute(params![
                        target.share,
                        target.photo,
                        day,
                        kind,
                        t.hits as i64,
                        t.views as i64,
                        t.bytes as i64
                    ])?;
                }
                let mut visitors = tx.prepare(&format!(
                    "INSERT INTO visitors (share, photo, day, visitors) SELECT ?1, ?2, ?3, ?4 {EXISTS} \
                     ON CONFLICT (share, photo, day) DO UPDATE SET visitors = visitors + excluded.visitors"
                ))?;
                for ((target, day), n) in &p.visitors {
                    visitors.execute(params![target.share, target.photo, day, *n as i64])?;
                }
                for (table, column, rows) in [
                    (
                        "referrers",
                        "host",
                        p.referrers
                            .iter()
                            .map(|((t, d, h), n)| (t, *d, h.as_str(), *n))
                            .collect::<Vec<_>>(),
                    ),
                    (
                        "fetchers",
                        "fetcher",
                        p.fetchers
                            .iter()
                            .map(|((t, d, f), n)| (t, *d, *f, *n))
                            .collect(),
                    ),
                ] {
                    let mut add = tx.prepare(&format!(
                        "INSERT INTO {table} (share, photo, day, {column}, hits) SELECT ?1, ?2, ?3, ?4, ?5 {EXISTS} \
                         ON CONFLICT (share, photo, day, {column}) DO UPDATE SET hits = hits + excluded.hits"
                    ))?;
                    for (target, day, name, n) in rows {
                        add.execute(params![target.share, target.photo, day, name, n as i64])?;
                    }
                }
            }
            tx.commit()
        };
        self.run_quiet(move |c| add(c, &p.lock())).await
    }

    /// The counts of an album's shares, or of a photo's in every share that
    /// gave it, since day `since` and in all, if `who` is in the library. An
    /// album's are its page's and those of the photos in it; its visitors were
    /// counted across the album as they came.
    pub async fn view_stats(
        &self,
        who: i64,
        of: Target,
        since: i64,
    ) -> Result<crate::views::Stats> {
        use crate::views::{Stats, Totals};
        self.run(move |c| {
            // What was served, and whose visitors: a page's own.
            let (id, served, visited) = match &of {
                Target::Album(id) => (id, "s.album = ?2", "s.album = ?2 AND t.photo = ''"),
                Target::Photo(id) => (
                    id,
                    "(t.photo = ?2 OR s.photo = ?2)",
                    "(t.photo = ?2 OR (s.photo = ?2 AND t.photo = ''))",
                ),
            };
            let from = |table: &str, which: &str| {
                format!(
                    "FROM {table} t JOIN shares s ON s.id = t.share \
                     WHERE {which} AND s.library IN ({READS})"
                )
            };
            let (views, bytes, recent_views, recent_bytes) = c.query_row(
                &format!(
                    "SELECT COALESCE(SUM(views), 0), COALESCE(SUM(bytes), 0), \
                     COALESCE(SUM(CASE WHEN day >= ?3 THEN views END), 0), \
                     COALESCE(SUM(CASE WHEN day >= ?3 THEN bytes END), 0) {}",
                    from("views", served)
                ),
                params![who, id, since],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?)),
            )?;
            let (visitors, recent_visitors) = c.query_row(
                &format!(
                    "SELECT COALESCE(SUM(visitors), 0), COALESCE(SUM(CASE WHEN day >= ?3 THEN visitors END), 0) {}",
                    from("visitors", visited)
                ),
                params![who, id, since],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )?;
            let top = |sql: &str| -> Result<Vec<(String, u64)>> {
                c.prepare(sql)?
                    .query_map(params![who, id], |r| {
                        Ok((r.get(0)?, r.get::<_, i64>(1)? as u64))
                    })?
                    .collect()
            };
            Ok(Stats {
                recent: Totals {
                    views: recent_views as u64,
                    visitors: recent_visitors as u64,
                    bytes: recent_bytes as u64,
                },
                all: Totals {
                    views: views as u64,
                    visitors: visitors as u64,
                    bytes: bytes as u64,
                },
                shared: top(&format!(
                    "SELECT fetcher, SUM(hits) {} GROUP BY fetcher ORDER BY 2 DESC, 1",
                    from("fetchers", served)
                ))?,
                referrers: top(&format!(
                    "SELECT host, SUM(hits) {} GROUP BY host ORDER BY 2 DESC, 1 LIMIT 5",
                    from("referrers", served)
                ))?,
            })
        })
        .await
    }
}
