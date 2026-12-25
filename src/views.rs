//! Anonymous counts of what the public routes serve, for an owner to see how
//! far something they shared travelled.
//!
//! Per share, and per photo in an album's, per UTC day: hits, views and bytes by what was
//! served, distinct visitors, the sites that linked to it (the Referer's host
//! alone) and the link previews' fetchers that asked for it. Nothing that
//! identifies a visitor is kept. A visitor is the SHA-256 of a salt, their
//! address and their user agent; the salt is random, held only here, and
//! replaced at UTC midnight, so a hash means nothing the next day and nothing
//! at all outside this process. The day's hashes stay in memory only to tell
//! a new visitor from one already counted; the database gets how many there
//! were. A restart draws a new salt, so someone seen before and after it
//! counts twice that day.
//!
//! A response is counted as its body is sent ([`Views::counting`]), so its
//! bytes are what went out, and a download abandoned part way counts what was
//! sent. Counts gather in memory and are added to the database every minute
//! in one transaction ([`Views::flush`]), and once more as the server stops.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::body::Body;
use futures_util::StreamExt as _;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

use crate::db::Db;
use crate::metrics::Served;

const DAY_MS: i64 = 86_400_000;

/// Visitors remembered in a day, across every target. Past it a day's new
/// visitors go uncounted rather than memory growing with whatever addresses
/// and user agents clients send.
const SEEN_MAX: usize = 500_000;

/// Referring hosts counted by name per target and day; the rest are counted
/// together under an empty host, which the pages call other sites.
const HOSTS_MAX: usize = 50;

/// Days since the epoch, in UTC.
pub fn today() -> i64 {
    crate::db::now().div_euclid(DAY_MS)
}

/// What a response served, set by its handler for the counting layer.
#[derive(Clone, Debug)]
pub struct Counted {
    pub on: On,
    /// Who made the share, whose own requests are not counted.
    pub account: i64,
    pub kind: Served,
    /// Whether it may be a view, as its handler sees it: a page, or an
    /// original or display file asked for from its start. Whether a file is
    /// one is then down to who asked ([`Visit::opened_alone`]).
    pub view: bool,
}

/// What was served: a share, or a photo of an album's.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct On {
    pub share: String,
    /// Empty for an album's page, and for everything under the share of one
    /// photo.
    pub photo: String,
}

/// Who asked, as far as counting goes. Dropped once the response is sent.
pub struct Visit {
    pub address: String,
    pub agent: String,
    pub from: Source,
    /// The link preview's fetcher that asked, by name.
    pub fetcher: Option<&'static str>,
    /// The request's `Sec-Fetch-Dest`, which browsers send.
    pub dest: Option<String>,
}

/// User agents of media frameworks, which fetch a page's video on its
/// behalf (iOS's AppleCoreMedia, with no Referer): never a view of their own.
const MEDIA_AGENTS: [&str; 4] = ["AppleCoreMedia", "stagefright", "ExoPlayer", "Lavf"];

impl Visit {
    /// Whether a file was opened on its own, rather than fetched for a page
    /// that counted the view: navigated to, or asked for by a client that
    /// says nothing of why and is not a page's media player.
    fn opened_alone(&self) -> bool {
        match self.dest.as_deref() {
            Some(dest) => dest == "document",
            None => !MEDIA_AGENTS.iter().any(|m| self.agent.contains(m)),
        }
    }
}

/// Where a request came from, by its `Referer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// No referrer, or one that is not a URL.
    Unknown,
    /// One of dither's own pages.
    Here,
    /// Another site, by its host alone.
    Site(String),
}

pub fn kind_name(kind: Served) -> &'static str {
    match kind {
        Served::Page => "page",
        Served::Original => "original",
        Served::Display => "display",
        Served::Thumb => "thumb",
        Served::Preview => "preview",
    }
}

/// Hits, views and bytes of one kind.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tally {
    pub hits: u64,
    pub views: u64,
    pub bytes: u64,
}

/// Counts not yet in the database, each by target and day.
#[derive(Default, Debug)]
pub struct Pending {
    /// By kind.
    pub hits: HashMap<(On, i64, &'static str), Tally>,
    /// Visitors new since the last flush.
    pub visitors: HashMap<(On, i64), u64>,
    /// By host; an empty host is the hosts past [`HOSTS_MAX`].
    pub referrers: HashMap<(On, i64, String), u64>,
    pub fetchers: HashMap<(On, i64, &'static str), u64>,
}

impl Pending {
    pub fn is_empty(&self) -> bool {
        self.hits.is_empty()
            && self.visitors.is_empty()
            && self.referrers.is_empty()
            && self.fetchers.is_empty()
    }

    fn merge(&mut self, other: Pending) {
        for (k, t) in other.hits {
            let e = self.hits.entry(k).or_default();
            e.hits += t.hits;
            e.views += t.views;
            e.bytes += t.bytes;
        }
        for (k, n) in other.visitors {
            *self.visitors.entry(k).or_default() += n;
        }
        for (k, n) in other.referrers {
            *self.referrers.entry(k).or_default() += n;
        }
        for (k, n) in other.fetchers {
            *self.fetchers.entry(k).or_default() += n;
        }
    }
}

struct Inner {
    day: i64,
    salt: [u8; 32],
    /// Today's visitors of each target, as a hash of the visitor and the
    /// target.
    seen: HashSet<[u8; 16]>,
    /// Today's referring hosts by target, up to [`HOSTS_MAX`] each.
    hosts: HashMap<On, HashSet<String>>,
    pending: Pending,
}

struct Shared {
    inner: Mutex<Inner>,
    /// Held through a flush, so one that is under way finishes before the
    /// next begins: the last, as the server stops, waits for it.
    flushing: tokio::sync::Mutex<Announced>,
}

/// When the snapshotter was last told of counts, and whether counts have
/// been written since.
struct Announced {
    at: std::time::Instant,
    since: bool,
}

/// How often counts alone wake the snapshotter, which copies the whole
/// database: other writes wake it at once, and carry the counts with them.
const ANNOUNCE_EVERY: std::time::Duration = std::time::Duration::from_secs(15 * 60);

#[derive(Clone)]
pub struct Views(Arc<Shared>);

impl Default for Views {
    fn default() -> Self {
        Self(Arc::new(Shared {
            inner: Mutex::new(Inner {
                day: today(),
                salt: rand::random(),
                seen: HashSet::new(),
                hosts: HashMap::new(),
                pending: Pending::default(),
            }),
            flushing: tokio::sync::Mutex::new(Announced {
                at: std::time::Instant::now(),
                since: false,
            }),
        }))
    }
}

impl Views {
    /// `body`, counted as it is sent: once it ends, or is dropped part way,
    /// the bytes that went out are recorded with the rest.
    pub fn counting(&self, body: Body, counted: Counted, visit: Visit) -> Body {
        struct Sending {
            views: Views,
            counted: Counted,
            visit: Visit,
            bytes: u64,
        }
        impl Sending {
            // A method, so the closure below takes the whole of it, and its
            // drop with it, rather than a copy of the count.
            fn sent(&mut self, n: usize) {
                self.bytes += n as u64;
            }
        }
        impl Drop for Sending {
            fn drop(&mut self) {
                self.views
                    .record_on(today(), &self.counted, &self.visit, self.bytes);
            }
        }
        let mut sending = Sending {
            views: self.clone(),
            counted,
            visit,
            bytes: 0,
        };
        Body::from_stream(body.into_data_stream().map(move |chunk| {
            if let Ok(chunk) = &chunk {
                sending.sent(chunk.len());
            }
            chunk
        }))
    }

    fn record_on(&self, day: i64, c: &Counted, v: &Visit, bytes: u64) {
        let mut guard = self.0.inner.lock();
        let s = &mut *guard;
        // Only forward: a request begun before midnight and ending after it
        // must not take the day back.
        if day > s.day {
            s.day = day;
            s.salt = rand::random();
            s.seen.clear();
            s.hosts.clear();
        }
        let day = s.day;
        let kind = kind_name(c.kind);
        // A photo's traffic is its own; an album's rows are its page's.
        // The album is told of a photo's visitors, though, so its visitors
        // are distinct across the album.
        let target = &c.on;
        let whole = On {
            photo: String::new(),
            ..c.on.clone()
        };
        if let Some(fetcher) = v.fetcher {
            // A share is the page fetched once, not the files it names.
            if c.kind == Served::Page {
                *s.pending
                    .fetchers
                    .entry((target.clone(), day, fetcher))
                    .or_default() += 1;
            }
            s.pending
                .hits
                .entry((target.clone(), day, kind))
                .or_default()
                .bytes += bytes;
            return;
        }
        let view = c.view
            && match (&v.from, c.kind) {
                (_, Served::Page) => true,
                (Source::Here, _) => false,
                (Source::Site(_), _) => true,
                (Source::Unknown, _) => v.opened_alone(),
            };
        let e = s
            .pending
            .hits
            .entry((target.clone(), day, kind))
            .or_default();
        e.hits += 1;
        e.views += u64::from(view);
        e.bytes += bytes;
        if let Source::Site(host) = &v.from {
            let hosts = s.hosts.entry(target.clone()).or_default();
            let host = if hosts.contains(host) || hosts.len() < HOSTS_MAX {
                hosts.insert(host.clone());
                host.clone()
            } else {
                String::new()
            };
            *s.pending
                .referrers
                .entry((target.clone(), day, host))
                .or_default() += 1;
        }
        let visitor = Sha256::new()
            .chain_update(s.salt)
            .chain_update(v.address.as_bytes())
            .chain_update([0])
            .chain_update(v.agent.as_bytes());
        let targets = std::iter::once(&whole).chain(Some(target).filter(|on| **on != whole));
        for t in targets {
            let seen: [u8; 32] = visitor
                .clone()
                .chain_update([0])
                .chain_update(t.share.as_bytes())
                .chain_update(t.photo.as_bytes())
                .finalize()
                .into();
            let seen: [u8; 16] = seen[..16].try_into().expect("sixteen bytes");
            if s.seen.len() < SEEN_MAX && s.seen.insert(seen) {
                *s.pending.visitors.entry((t.clone(), day)).or_default() += 1;
            }
        }
    }

    /// Add what has gathered to the database. What could not be written is
    /// kept for the next flush, whatever failed. The snapshotter is told at
    /// most every [`ANNOUNCE_EVERY`], and on the `last` flush as the server
    /// stops.
    pub async fn flush(&self, db: &Db, last: bool) {
        let mut announced = self.0.flushing.lock().await;
        let pending = std::mem::take(&mut self.0.inner.lock().pending);
        if !pending.is_empty() {
            let pending = Arc::new(Mutex::new(pending));
            match db.add_views(pending.clone()).await {
                Ok(()) => announced.since = true,
                Err(e) => {
                    tracing::warn!(error = %e, "writing view counts failed; kept for the next try");
                    let pending = std::mem::take(&mut *pending.lock());
                    self.0.inner.lock().pending.merge(pending);
                }
            }
        }
        if announced.since && (last || announced.at.elapsed() >= ANNOUNCE_EVERY) {
            db.announce();
            *announced = Announced {
                at: std::time::Instant::now(),
                since: false,
            };
        }
    }
}

/// A photo's or album's counts, as its library sees them.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    pub recent: Totals,
    pub all: Totals,
    /// Link previews' fetchers by name, most first.
    pub shared: Vec<(String, u64)>,
    /// The sites that linked here most; an empty host is other sites.
    pub referrers: Vec<(String, u64)>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    /// Pages, and files asked for on their own.
    pub views: u64,
    /// Distinct visitors, summed over days.
    pub visitors: u64,
    pub bytes: u64,
}

/// How many days "recent" covers, today included.
pub const RECENT_DAYS: i64 = 30;

/// A configured host without its port.
pub fn host_only(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    }
}

/// Where a `referer` says a request came from, `own` being dither's hosts.
pub fn source(referer: &str, own: &[&str]) -> Source {
    let Some(host) = url::Url::parse(referer)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
    else {
        return Source::Unknown;
    };
    if own.iter().any(|o| o.eq_ignore_ascii_case(&host)) {
        Source::Here
    } else {
        Source::Site(host)
    }
}

#[cfg(test)]
mod tests;
