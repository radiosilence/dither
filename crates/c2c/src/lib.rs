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

pub use api::router;
pub use assets::File;

/// The one name cameras speak to.
pub const NAME: &str = "api.frame.io";

/// How long a code can be typed for.
const CODE: Duration = Duration::from_secs(300);

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// The SHA-256 of a camera's key: all the host keeps of it.
pub type Digest = [u8; 32];

/// What this is built into.
pub trait Host: Send + Sync + 'static {
    /// The camera whose key has this digest, while it is paired. Recording the digest a [`Waiting`] carries is what
    /// pairs a camera.
    fn paired(&self, key: Digest) -> impl Future<Output = Result<Option<Paired>, Error>> + Send;

    /// The camera gave up its key.
    fn unpair(&self, key: Digest) -> impl Future<Output = Result<(), Error>> + Send;

    /// Whether a file will be taken, asked before any of it is sent.
    fn wants(&self, camera: &Paired, file: &File) -> impl Future<Output = Wanted> + Send;

    /// Take a whole file. The camera is told that it arrived only once this has succeeded, and sends it again if not.
    /// What is left at `path` afterwards is deleted.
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
    /// What the camera calls itself, which stays the same from one pairing to the next.
    pub client: String,
    /// Its firmware's version, if it said.
    pub version: String,
}

/// Something a camera did, or what was made of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// It asked the name server for a name.
    Asked { name: String, answered: bool },
    /// It ended the connection rather than trust the certificate, or could not agree on how to speak.
    Refused { why: String },
    /// It accepted the certificate.
    Trusted,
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

/// The server's state: codes on cameras' screens, and files on their way in.
pub struct Receiver<H> {
    host: H,
    /// Where files are put together. Its contents outlive the process, so a camera carries on where it was.
    dir: PathBuf,
    codes: parking_lot::Mutex<HashMap<String, (Waiting, Instant)>>,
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

    /// The camera showing `code`.
    pub fn waiting(&self, code: &str) -> Option<Waiting> {
        let codes = self.codes.lock();
        let (waiting, until) = codes.get(code)?;
        (*until > Instant::now()).then(|| waiting.clone())
    }

    /// A code for a camera to show, and its key.
    fn code(&self, client: String, version: String) -> (String, String) {
        let key = hex(&rand::random::<[u8; 32]>());
        let waiting = Waiting {
            key: digest(&key),
            client,
            version,
        };
        let mut codes = self.codes.lock();
        let now = Instant::now();
        codes.retain(|_, (_, until)| *until > now);
        let code = loop {
            let code = format!("{:06}", rand::random_range(0..1_000_000));
            if !codes.contains_key(&code) {
                break code;
            }
        };
        codes.insert(code.clone(), (waiting, now + CODE));
        (code, key)
    }

    /// Whether the camera with this key is still showing its code.
    fn shows(&self, key: Digest) -> bool {
        let now = Instant::now();
        (self.codes.lock().values()).any(|(w, until)| w.key == key && *until > now)
    }
}

fn digest(key: &str) -> Digest {
    Sha256::digest(key.as_bytes()).into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
