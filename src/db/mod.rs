//! SQLite: accounts and sessions (koan-auth's tables), libraries with their
//! photos, albums and shares, and uploads in progress.
//!
//! One file in the state directory, reached through a small pool of rusqlite
//! connections as slsk-mcp reaches its own. rusqlite blocks, so every
//! statement runs on tokio's blocking pool through [`Db::run`] and never holds
//! an async worker. WAL lets reads run beside a write; a transaction that
//! writes opens with `BEGIN IMMEDIATE`, so it waits for the lock up front
//! rather than failing when it upgrades a read.
//!
//! Every row belongs to a library, and every call that is made for someone
//! takes their account: a read joins `members` ([`READS`]), and a write asks
//! [`Write::edits`] first, in its own transaction, which gives the library
//! only to those who may change it. So a handler cannot forget to check, and
//! an id from another library changes nothing and reads as not found.
//!
//! Timestamps are milliseconds since the epoch. A write to a library takes
//! the next of its change numbers ([`Write::change`]) and marks the rows it
//! touched, which is how a client asks for what it missed ([`Db::since`]). It
//! also says what it changed to the open pages that show it ([`Db::topics`]),
//! to the app's feed ([`Db::changes`]) and to the snapshotter
//! ([`Db::writes`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use koan_auth::Role;
use koan_auth::accounts::AccountError;
use koan_auth::users::UserRow;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use tokio::sync::{broadcast, watch};

use crate::format::Task;
use crate::sanitize::Kind;
use crate::topics::{Topic, Topics};

pub use rusqlite::Result;

mod accounts;
mod albums;
mod cameras;
mod factors;
mod files;
mod jobs;
mod libraries;
mod photos;
mod shares;
mod strays;
#[cfg(test)]
pub mod tests;
mod uploads;
mod views;

pub use albums::*;
pub use cameras::*;
pub use factors::*;
pub use files::*;
pub use jobs::*;
pub use libraries::*;
pub use photos::*;
pub use shares::*;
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
    include_str!("../../migrations/0014_library.sql"),
    include_str!("../../migrations/0015_paired_cameras.sql"),
    include_str!("../../migrations/0016_versions.sql"),
    include_str!("../../migrations/0017_maps.sql"),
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

struct Pool {
    path: PathBuf,
    idle: parking_lot::Mutex<Vec<Connection>>,
    writes: watch::Sender<u64>,
    topics: Topics,
    changes: broadcast::Sender<Arc<str>>,
}

/// The libraries account `?1` is in.
const READS: &str = "SELECT library FROM members WHERE account = ?1";

/// What a call may change, by its id.
#[derive(Clone, Copy)]
enum Of {
    Album,
    Photo,
    Share,
}

/// A write to libraries, on its way: its transaction, and what it has changed.
struct Write<'c> {
    tx: rusqlite::Transaction<'c>,
    /// The number of this change to each library it has touched.
    numbers: std::collections::HashMap<String, i64>,
    topics: Vec<Topic>,
}

impl std::ops::Deref for Write<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.tx
    }
}

impl Write<'_> {
    /// The number of this change to `library`, which every row it touches
    /// there is marked with.
    fn change(&mut self, library: &str) -> Result<i64> {
        if let Some(n) = self.numbers.get(library) {
            return Ok(*n);
        }
        let n = self.tx.query_row(
            "UPDATE libraries SET change = change + 1 WHERE id = ?1 RETURNING change",
            [library],
            |r| r.get(0),
        )?;
        self.numbers.insert(library.to_string(), n);
        Ok(n)
    }

    /// Whether `who` may change `library`.
    fn may(&self, who: i64, library: &str) -> Result<bool> {
        self.tx
            .prepare_cached(
                "SELECT 1 FROM members WHERE account = ?1 AND library = ?2 AND role <> 'viewer'",
            )?
            .exists(params![who, library])
    }

    /// The library that `id` is in and the number of this change to it, if
    /// `who` may change it. Everything someone writes asks this first.
    fn edits(&mut self, who: i64, of: Of, id: &str) -> Result<Option<(String, i64)>> {
        let table = match of {
            Of::Album => "albums",
            Of::Photo => "photos",
            Of::Share => "shares",
        };
        let library: Option<String> = self
            .tx
            .prepare_cached(&format!(
                "SELECT t.library FROM {table} t JOIN members m ON m.library = t.library \
                 WHERE t.id = ?1 AND m.account = ?2 AND m.role <> 'viewer'"
            ))?
            .query_row(params![id, who], |r| r.get(0))
            .optional()?;
        library
            .map(|library| self.change(&library).map(|n| (library, n)))
            .transpose()
    }

    /// Record that `id` has gone from `library`, for whoever was away.
    fn gone(&mut self, library: &str, kind: &str, id: &str) -> Result<()> {
        let n = self.change(library)?;
        self.tx
            .prepare_cached(
                "INSERT INTO deletions (library, change, kind, id) VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![library, n, kind, id])
            .map(drop)
    }

    fn tell(&mut self, topics: impl IntoIterator<Item = Topic>) {
        self.topics.extend(topics);
    }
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
            libraries::furnish(&conn)?;
            Ok(Self(Arc::new(Pool {
                path,
                idle: parking_lot::Mutex::new(vec![conn]),
                writes: watch::channel(0).0,
                topics: Topics::default(),
                changes: broadcast::channel(1024).0,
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
            libraries::furnish(c)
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

    /// Each library a call changed, once per call, for the app's feed. A
    /// receiver that falls behind is told it lagged, and takes it that
    /// something changed.
    pub fn changes(&self) -> broadcast::Receiver<Arc<str>> {
        self.0.changes.subscribe()
    }

    /// Run `f` on a pooled connection, on the blocking pool.
    pub async fn run<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let pool = self.0.clone();
        self.run_quiet(move |c| {
            let before = c.total_changes();
            let out = f(c);
            if c.total_changes() != before {
                pool.writes.send_modify(|n| *n += 1);
            }
            out
        })
        .await
    }

    /// Run `f` in a transaction that takes the write lock up front, and once
    /// it is committed say what it changed.
    async fn write<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Write) -> Result<T> + Send + 'static,
    {
        let pool = self.0.clone();
        self.run(move |c| {
            let mut w = Write {
                tx: c.transaction_with_behavior(TransactionBehavior::Immediate)?,
                numbers: Default::default(),
                topics: Vec::new(),
            };
            let out = f(&mut w)?;
            let Write {
                tx,
                numbers,
                mut topics,
            } = w;
            tx.commit()?;
            if topics.iter().any(Topic::is_on_a_card) {
                topics.extend(numbers.keys().cloned().map(Topic::Cards));
            }
            for library in numbers.keys() {
                let _ = pool.changes.send(library.as_str().into());
            }
            pool.topics.changed(topics);
            Ok(out)
        })
        .await
    }

    /// [`run`](Self::run) for a write nothing watches: an upload's progress,
    /// which arrives a chunk at a time and which no page draws and no snapshot
    /// needs (a restored database has none of the partial files it counts).
    pub async fn run_quiet<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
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
            let out = f(&mut conn);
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

/// `ids` as JSON, for `json_each` to list in a statement.
fn listed(ids: &[String]) -> String {
    serde_json::to_string(ids).expect("serialisable")
}

/// An id someone made for a thing of their own, or a new one: `None` when
/// theirs is no id.
fn id_or_new(id: Option<String>) -> Option<String> {
    match id {
        Some(id) => crate::id::valid(&id).then_some(id),
        None => Some(crate::id::new()),
    }
}
