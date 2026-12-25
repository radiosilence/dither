//! Receives what a camera uploads by itself, in place of Frame.io's Camera to Cloud.
//!
//! A camera with Camera to Cloud built in speaks to `api.frame.io` and nothing else. It comes here because its network
//! settings name a server that answers for that name ([`names`]), and it accepts what it finds because its owner
//! loaded the root that this server's certificate is signed with ([`certificate`]). From there on it is Frame.io's
//! published API for devices: a code shown on the camera and typed by someone signed in, then files in parts.
//!
//! This crate knows the protocol and puts files back together. Who a camera belongs to, and what becomes of a file, is
//! the [`Host`]'s.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};

mod api;
mod assets;
pub mod certificate;
pub mod names;
pub mod tls;

use api::router;
pub use assets::File;

/// The one name cameras speak to.
pub const NAME: &str = "api.frame.io";

/// How long a code can be typed for.
const CODE: Duration = Duration::from_secs(300);

/// Codes shown at once, in all and to one address. Anyone can ask for one.
const CODES: usize = 1000;
const CODES_EACH: usize = 5;

/// How long the other end of a connection may say nothing while it is its turn. A camera that is switched off says no
/// more than that.
#[cfg(not(test))]
const QUIET: Duration = Duration::from_secs(60);
#[cfg(test)]
const QUIET: Duration = Duration::from_millis(300);

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// The SHA-256 of a camera's key: all the host keeps of it.
pub type Digest = [u8; 32];

/// What this is built into.
pub trait Host: Send + Sync + 'static {
    /// The camera whose key has this digest, while it is paired. Recording the digest that [`Receiver::claim`] gives
    /// is what pairs a camera.
    fn paired(&self, key: Digest) -> impl Future<Output = Result<Option<Paired>, Error>> + Send;

    /// The camera gave up its key.
    fn unpair(&self, key: Digest) -> impl Future<Output = Result<(), Error>> + Send;

    /// Whether a file will be taken, asked before any of it is sent.
    fn wants(&self, camera: &Paired, file: &File) -> impl Future<Output = Wanted> + Send;

    /// Take a whole file. The camera is told that it arrived only once this has succeeded, and sends it again if not.
    /// What is left at `path` afterwards is deleted. This runs to its end even if the camera goes away meanwhile. A
    /// file already taken may come again, where the note that it was could not be written.
    fn take(
        &self,
        camera: &Paired,
        file: &File,
        path: &Path,
    ) -> impl Future<Output = Result<(), Error>> + Send;

    /// How far a camera has got.
    fn saw(&self, from: IpAddr, step: Step);
}

/// A camera someone has paired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    /// The host's name for it.
    pub id: String,
    /// What the camera shows as its project.
    pub project: String,
    /// What the camera shows as its user.
    pub person: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    Yes,
    /// Not this file, and the camera is not to offer it again.
    Never(String),
    /// Not now. The camera tries again.
    Later(String),
}

/// A camera showing a code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub key: Digest,
    /// What the camera calls itself, which stays the same from one pairing to the next and is no other camera's:
    /// Frame.io asks its makers for something like a serial number.
    pub client: String,
    /// Its firmware's version, if it said.
    pub version: String,
}

/// Something a camera did, or what was made of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// It asked the name server for a name.
    Asked { name: String, answered: bool },
    /// It ended the connection once it was shown the certificate. Whether it said that it came for [`NAME`]: anything
    /// may connect to an open port, and little else says so.
    Refused { why: String, named: bool },
    /// It accepted the certificate. A proxy that sorts connections by the name they come for needs a camera that is
    /// `named`.
    Trusted { named: bool },
    /// It asked for a code to show.
    Code { code: String, client: String },
    /// It has its key.
    Paired { client: String },
    /// It is about to send a file.
    Offered { name: String, size: u64 },
    /// A part of a file is in.
    Part {
        name: String,
        part: usize,
        of: usize,
    },
    /// The host has the file.
    Taken { name: String, size: u64 },
    /// The host did not take the file, or could not.
    Failed { name: String, why: String },
    /// Any request, once it is answered.
    Called {
        method: String,
        path: String,
        agent: String,
        status: u16,
    },
    /// Something this does not know, with the beginning of what came with it.
    Unknown { what: String, body: String },
}

/// A code on a camera's screen.
struct Shown {
    waiting: Waiting,
    from: IpAddr,
    until: Instant,
    /// Someone has typed it, so nobody else can.
    claimed: bool,
}

/// The server's state: codes on cameras' screens, and files on their way in.
pub struct Receiver<H> {
    host: H,
    /// Where files are put together. Its contents outlive the process, so a camera carries on where it was.
    dir: PathBuf,
    codes: parking_lot::Mutex<HashMap<String, Shown>>,
    joining: parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl<H: Host> Receiver<H> {
    pub fn new(host: H, dir: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        Ok(Self {
            host,
            dir,
            codes: Default::default(),
            joining: Default::default(),
        })
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    /// The camera showing `code`, for whoever typed it to pair. A code works once. There are a million, so hold each
    /// person to a few wrong ones.
    pub fn claim(&self, code: &str) -> Option<Waiting> {
        let mut codes = self.codes.lock();
        let shown = codes.get_mut(code)?;
        if shown.claimed || shown.until <= Instant::now() {
            return None;
        }
        shown.claimed = true;
        Some(shown.waiting.clone())
    }

    /// A code for a camera to show, and its key. None while too many are shown.
    fn code(&self, from: IpAddr, client: String, version: String) -> Option<(String, String)> {
        let key = hex(&rand::random::<[u8; 32]>());
        let waiting = Waiting {
            key: digest(&key),
            client,
            version,
        };
        let mut codes = self.codes.lock();
        let now = Instant::now();
        codes.retain(|_, shown| shown.until > now);
        // A camera asks anew each time its owner tries again, and shows only the last.
        let theirs = codes.iter().filter(|(_, shown)| shown.from == from);
        if theirs.clone().count() >= CODES_EACH {
            let oldest = theirs.min_by_key(|(_, shown)| shown.until);
            let oldest = oldest.map(|(code, _)| code.clone())?;
            codes.remove(&oldest);
        }
        if codes.len() >= CODES {
            return None;
        }
        let code = loop {
            let code = format!("{:06}", rand::random_range(0..1_000_000));
            if !codes.contains_key(&code) {
                break code;
            }
        };
        let shown = Shown {
            waiting,
            from,
            until: now + CODE,
            claimed: false,
        };
        codes.insert(code.clone(), shown);
        Some((code, key))
    }

    /// Whether the camera with this key is waiting to be paired.
    fn shows(&self, key: Digest) -> bool {
        let now = Instant::now();
        (self.codes.lock().values()).any(|shown| shown.waiting.key == key && shown.until > now)
    }

    /// Take the code of the camera with this key out of use.
    fn withdraw(&self, key: Digest) {
        (self.codes.lock()).retain(|_, shown| shown.waiting.key != key);
    }
}

fn digest(key: &str) -> Digest {
    Sha256::digest(key.as_bytes()).into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
