//! The server's change feed (`/api/changes`): what the app waits on rather
//! than asking on a timer. Each event says how far the account's changes
//! have gone (`seen`), whether they moved since the last one (`mine`), and
//! videos' progress. An event is a reason to read again, never the data.
//!
//! The server ends a feed after a minute, and [`follow`] opens the next at
//! once, handing it the last `seen` so it says nothing it already said. A
//! feed that fails is opened again after a wait that doubles to a minute,
//! with jitter, so a server that is down is not asked in lockstep.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::Stop;
use crate::api::{Client, Error, Me};

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(default)]
pub struct Change {
    pub seen: String,
    /// The account's albums or images changed: read them again.
    pub mine: bool,
    /// Videos' progress, in thousandths, by image.
    pub progress: HashMap<String, u16>,
}

/// Read one feed until it ends, handing each change to `each`. The last
/// `seen` is kept in `seen`.
fn read_feed(
    client: &Client,
    me: &Me,
    seen: &mut Option<String>,
    stop: &Stop,
    each: &mut dyn FnMut(Change),
) -> Result<(), Error> {
    let res = client.open_changes(me, seen.as_deref())?;
    let mut event = String::new();
    let mut data = String::new();
    for line in BufReader::new(res).lines() {
        if stop.stopped() {
            return Ok(());
        }
        let line = line.map_err(|e| Error::Network(e.to_string()))?;
        if line.is_empty() {
            if event == "change" {
                let change: Change =
                    serde_json::from_str(&data).map_err(|e| Error::Answer(e.to_string()))?;
                *seen = Some(change.seen.clone());
                each(change);
            }
            event.clear();
            data.clear();
        } else if let Some(name) = line.strip_prefix("event:") {
            event = name.trim().to_string();
        } else if let Some(d) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(d.strip_prefix(' ').unwrap_or(d));
        }
    }
    Ok(())
}

/// The least wait before a feed is opened again.
const FIRST: Duration = Duration::from_secs(1);

/// How long a feed has to have lasted for its end to be the server's
/// ordinary one (after a minute) rather than a refusal in all but name.
const RAN: Duration = Duration::from_secs(10);

/// Follow the feed until `stop` is set or the session ends, handing every
/// change to `each`. Returns why it stopped: `Ok` when asked to, or the
/// error that ends it (signed out). Run it on a thread of its own; a feed
/// being read sees `stop` at its next line, within the server's 15 seconds
/// between heartbeats.
pub fn follow(
    client: &Client,
    me: &Me,
    stop: &Stop,
    mut each: impl FnMut(Change),
) -> Result<(), Error> {
    let mut seen = None;
    let mut wait = FIRST;
    while !stop.stopped() {
        let opened = Instant::now();
        match read_feed(client, me, &mut seen, stop, &mut each) {
            Err(Error::SignedOut) => return Err(Error::SignedOut),
            Err(Error::Forbidden) => return Err(Error::Forbidden),
            // A feed that ran its course: the next is opened after a moment.
            // One that ended at once, as a stopping server's does, waits
            // longer each time, as a failed one does.
            ended => {
                let ran = ended.is_ok() && opened.elapsed() >= RAN;
                if ran {
                    wait = FIRST;
                }
                let jitter = wait.mul_f64(fastrand::f64() * 0.5);
                stop.wait(wait + jitter);
                if !ran {
                    wait = (wait * 2).min(Duration::from_secs(60));
                }
            }
        }
    }
    Ok(())
}
