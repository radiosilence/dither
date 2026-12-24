//! SQLite: accounts and sessions (koan-auth's tables), albums, images and
//! uploads in progress.
//!
//! One file in the state directory, reached through a small pool of rusqlite
//! connections as slsk-mcp reaches its own. rusqlite blocks, so every
//! statement runs on tokio's blocking pool through [`Db::run`] and never holds
//! an async worker. WAL lets reads run beside a write; a transaction that
//! writes opens with `BEGIN IMMEDIATE`, so it waits for the lock up front
//! rather than failing when it upgrades a read.
//!
//! Each edit to album content or settings takes the owner and checks it, so
//! a handler cannot forget to: a request naming someone else's album changes
//! nothing and reads as not found.
//!
//! Timestamps are milliseconds since the epoch. Each write bumps a counter
//! ([`Db::writes`]) that the snapshotter watches. A write to someone's albums
//! says what of them it changed to the open pages that show it
//! ([`Db::topics`]), and whose they are to the app's feed ([`Db::changes`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use koan_auth::Role;
use koan_auth::accounts::AccountError;
use koan_auth::users::UserRow;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use tokio::sync::{broadcast, watch};

use crate::sanitize::Kind;
use crate::topics::{Topic, Topics};

pub use rusqlite::Result;

mod accounts;
mod albums;
mod images;
mod jobs;
mod strays;
#[cfg(test)]
pub mod tests;
mod uploads;
mod views;

pub use albums::*;
pub use images::*;
pub use jobs::*;
pub use uploads::*;

const MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/0001_init.sql"),
    include_str!("../../migrations/0002_processing.sql"),
    include_str!("../../migrations/0003_as_recorded.sql"),
    include_str!("../../migrations/0004_sessions.sql"),
    include_str!("../../migrations/0005_views.sql"),
    include_str!("../../migrations/0006_accounts.sql"),
    include_str!("../../migrations/0007_tiff.sql"),
    include_str!("../../migrations/0008_converted_from_recorded.sql"),
    include_str!("../../migrations/0009_wash.sql"),
    include_str!("../../migrations/0010_effect.sql"),
    include_str!("../../migrations/0011_hearts.sql"),
    include_str!("../../migrations/0012_dot_size.sql"),
    include_str!("../../migrations/0013_looks.sql"),
];

/// Idle connections kept: more than the service's usual concurrency, so the
/// steady state never opens one.
const KEEP_IDLE: usize = 8;

/// The longest album title kept, in characters.
pub const TITLE_MAX: usize = 300;
/// The longest album description or caption kept, in characters.
pub const TEXT_MAX: usize = 20_000;

/// `text` cut to `max` characters.
pub fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

#[derive(Clone)]
pub struct Db(Arc<Pool>);

impl Pool {
    fn changed(&self, owner: Arc<str>) {
        *self.counts.lock().entry(owner.clone()).or_default() += 1;
        let _ = self.changes.send(owner);
    }
}

struct Pool {
    path: PathBuf,
    idle: parking_lot::Mutex<Vec<Connection>>,
    writes: watch::Sender<u64>,
    topics: Topics,
    changes: broadcast::Sender<Arc<str>>,
    /// How many calls have changed each owner's albums or images since the
    /// process started.
    counts: parking_lot::Mutex<std::collections::HashMap<Arc<str>, u64>>,
    /// Drawn at random as the process starts, so a count from before a
    /// restart, which a page may still hold, never matches one from after.
    boot: u64,
}

/// Who hears that a call changed something.
enum Announce {
    /// Nobody: upload progress, and the database's own bookkeeping.
    Quiet,
    /// The snapshotter.
    Writes,
    /// The snapshotter, the app's feed of this person's changes, and what
    /// shows a list of their albums.
    Owner(Arc<str>),
}

fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(())
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let applied = conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? as usize;
    for (n, sql) in MIGRATIONS.iter().enumerate().skip(applied) {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (n + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

impl Db {
    pub async fn open(path: &Path) -> anyhow::Result<Self> {
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || -> anyhow::Result<Self> {
            let mut conn = Connection::open(&path)?;
            configure(&conn)?;
            conn.pragma_update(None, "journal_mode", "WAL")?;
            migrate(&mut conn)?;
            // After dither's own, the last of which drops the tables
            // these replace.
            koan_auth::schema::migrate(&conn)?;
            Ok(Self(Arc::new(Pool {
                path,
                idle: parking_lot::Mutex::new(vec![conn]),
                writes: watch::channel(0).0,
                topics: Topics::default(),
                changes: broadcast::channel(1024).0,
                counts: Default::default(),
                boot: rand::random(),
            })))
        })
        .await?
    }

    /// A fresh database in a temporary directory, for tests: a file rather
    /// than `:memory:` so every pooled connection sees the same data.
    ///
    /// It has the accounts tests act as: `ann`, `bob` and `cat`, and `dev`,
    /// an admin.
    #[cfg(test)]
    pub async fn temp() -> Self {
        let dir = tempfile::tempdir().expect("temp dir").keep();
        let db = Self::open(&dir.join("dither.db"))
            .await
            .expect("test database");
        db.test_accounts().await;
        db
    }

    /// The accounts tests act as, made once.
    #[cfg(test)]
    pub async fn test_accounts(&self) {
        self.run(|c| {
            for (name, role) in [
                ("dev", Role::Admin),
                ("ann", Role::User),
                ("bob", Role::User),
                ("cat", Role::User),
            ] {
                if koan_auth::users::get_user_by_username(c, name)?.is_none() {
                    koan_auth::users::create_user(c, name, "a test password", role)?;
                }
            }
            Ok(())
        })
        .await
        .expect("test accounts")
    }

    pub fn path(&self) -> &Path {
        &self.0.path
    }

    /// Bumped after every call that changed a row.
    pub fn writes(&self) -> watch::Receiver<u64> {
        self.0.writes.subscribe()
    }

    /// What the open pages show and follow.
    pub fn topics(&self) -> &Topics {
        &self.0.topics
    }

    /// The owner of each album or image a call changed, once per call, for
    /// the app's feed. A receiver that falls behind is told it lagged, and
    /// takes it that something changed.
    pub fn changes(&self) -> broadcast::Receiver<Arc<str>> {
        self.0.changes.subscribe()
    }

    /// How far `owner`'s albums and images have changed: this process's boot
    /// and how many calls have changed them since. The app keeps the last it
    /// read, as a page does of a long list, and reads again only once it
    /// moves, so one kept from before a restart always differs.
    pub fn seen(&self, owner: &str) -> String {
        let count = self.0.counts.lock().get(owner).copied().unwrap_or(0);
        format!("{:016x}.{count}", self.0.boot)
    }

    /// Run `f` on a pooled connection, on the blocking pool.
    pub async fn run<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        self.exec(Announce::Writes, |c, _| f(c)).await
    }

    /// [`run`](Self::run) for a write nothing watches: an upload's progress,
    /// which arrives a chunk at a time and which no page draws and no snapshot
    /// needs (a restored database has none of the partial files it counts).
    pub async fn run_quiet<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        self.exec(Announce::Quiet, |c, _| f(c)).await
    }

    /// [`run`](Self::run) for a change to `owner`'s albums or images. `f`
    /// adds what of them it changed, which is told once `f` has ended well.
    async fn run_as<T, F>(&self, owner: &str, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection, &mut Vec<Topic>) -> Result<T> + Send + 'static,
    {
        self.exec(Announce::Owner(owner.into()), f).await
    }

    /// [`run_as`](Self::run_as) in a transaction that takes the write lock up
    /// front.
    async fn write_as<T, F>(&self, owner: &str, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&rusqlite::Transaction, &mut Vec<Topic>) -> Result<T> + Send + 'static,
    {
        self.run_as(owner, move |c, changed| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let out = f(&tx, changed)?;
            tx.commit()?;
            Ok(out)
        })
        .await
    }

    async fn exec<T, F>(&self, announce: Announce, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection, &mut Vec<Topic>) -> Result<T> + Send + 'static,
    {
        let pool = self.0.clone();
        match tokio::task::spawn_blocking(move || {
            let mut conn = match pool.idle.lock().pop() {
                Some(c) => c,
                None => {
                    let c = Connection::open(&pool.path)?;
                    configure(&c)?;
                    c
                }
            };
            let before = conn.total_changes();
            let mut changed = Vec::new();
            let out = f(&mut conn, &mut changed);
            if let Announce::Owner(owner) = &announce
                && changed.iter().any(Topic::is_on_a_card)
            {
                changed.push(Topic::Cards(owner.to_string()));
            }
            if conn.total_changes() != before {
                match announce {
                    Announce::Quiet => {}
                    Announce::Writes => pool.writes.send_modify(|n| *n += 1),
                    Announce::Owner(owner) => {
                        pool.writes.send_modify(|n| *n += 1);
                        pool.changed(owner);
                    }
                }
            }
            // After the count of changes, which a page that is told reads.
            if out.is_ok() {
                pool.topics.changed(changed);
            }
            let mut idle = pool.idle.lock();
            if idle.len() < KEEP_IDLE {
                idle.push(conn);
            }
            out
        })
        .await
        {
            Ok(r) => r,
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        }
    }
}

/// Record copies of images `ids` as no row's, for the sweep, should the store
/// not confirm them gone.
fn strays(tx: &rusqlite::Transaction, ids: &[String]) -> Result<()> {
    let mut insert =
        tx.prepare_cached("INSERT OR REPLACE INTO strays (id, since) VALUES (?1, ?2)")?;
    for id in ids {
        insert.execute(params![id, now()])?;
    }
    Ok(())
}

/// Forget the view counts of images or albums `ids`.
fn forget_views(tx: &rusqlite::Transaction, ids: &[String]) -> Result<()> {
    for table in ["views", "visitors", "referrers", "fetchers"] {
        let mut delete = tx.prepare_cached(&format!("DELETE FROM {table} WHERE target = ?1"))?;
        for id in ids {
            delete.execute([id])?;
        }
    }
    Ok(())
}

/// Positions reserved at the end of an album, or `None` if `owner` does not
/// own it.
fn reserve(tx: &rusqlite::Transaction, owner: &str, album: &str, n: usize) -> Result<Option<i64>> {
    tx.query_row(
        "UPDATE albums SET next_position = next_position + ?1, updated_at = ?2 \
         WHERE id = ?3 AND owner = ?4 RETURNING next_position - ?1",
        params![n as i64, now(), album, owner],
        |r| r.get(0),
    )
    .optional()
}

/// `?`-list placeholders for an `IN` over `ids`, numbered from `from`.
fn placeholders(from: usize, n: usize) -> String {
    (from..from + n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",")
}
