//! Cameras that upload by themselves, over Wi-Fi, taken in Frame.io's place.
//!
//! The `c2c` crate speaks the cameras' protocol and puts their files together. This is its host: whose a camera is,
//! which files are wanted, and what becomes of one, which is what becomes of any upload. It also keeps the root
//! certificate a camera is given and the server's own, both made as it first starts, and the last few things that
//! cameras being set up did, for the Cameras page.
//!
//! The certificates are files in the state directory and not in the database, whose copies in the store must not be
//! enough to speak as this server. A state directory that is lost takes them with it: cameras then need the new root.

use std::collections::VecDeque;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context as _;
use c2c::{Digest, Error, File, Paired, Receiver, Step, Waiting, Wanted};

use crate::config;
use crate::db::{Db, cut, now};
use crate::topics::Topic;
use crate::upload::{Outcome, Uploads};

/// How many steps are kept.
const STEPS: usize = 12;
/// How long what has arrived of a file waits for the rest. A camera that is switched off carries on when it is next
/// used.
const PARTS_KEPT: Duration = Duration::from_secs(7 * 24 * 3600);
/// The longest name of a file kept, in characters.
const NAME_MAX: usize = 300;

/// How far a camera has got with finding this server and being paired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// It asked where Frame.io is, and was sent here.
    Asked,
    /// It ended the connection once it was shown the certificate.
    Refused(String),
    /// It accepted the certificate.
    Trusted,
    /// It shows a code.
    Code,
    /// It has its key.
    Paired,
}

/// The last time that something at an address did one of those.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub from: IpAddr,
    pub stage: Stage,
    pub at: i64,
}

pub struct Cameras {
    receiver: Arc<Receiver<Host>>,
    certificates: Certificates,
    /// The address cameras are to ask for names.
    pub ip: Ipv4Addr,
}

struct Host {
    db: Db,
    uploads: Arc<Uploads>,
    /// The last first.
    steps: parking_lot::Mutex<VecDeque<Seen>>,
    /// Whether the server is stopping, so that no more files are taken.
    stopping: AtomicBool,
    /// Held to read while a file is taken.
    taking: tokio::sync::RwLock<()>,
}

/// All of them PEM.
struct Certificates {
    root: String,
    unlimited_root: String,
    certificate: String,
    key: String,
}

impl Certificates {
    /// Those in `dir`, made if they are not there.
    fn open(dir: &Path) -> anyhow::Result<Self> {
        let names = ["root.pem", "unlimited-root.pem", "server.key", "server.pem"];
        let read = |name: &str| std::fs::read_to_string(dir.join(name));
        // The last to be written says that the others were.
        if !dir.join(names[3]).try_exists()? {
            let made = c2c::certificate::make()?;
            let texts = [made.root, made.unlimited_root, made.key, made.certificate];
            for (name, text) in names.iter().zip(texts) {
                let new = dir.join(format!("{name}.new"));
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&new)?;
                file.write_all(text.as_bytes())?;
                file.sync_all()?;
                std::fs::rename(new, dir.join(name))?;
            }
            tracing::info!("made the certificates for cameras");
        }
        Ok(Self {
            root: read(names[0])?,
            unlimited_root: read(names[1])?,
            key: read(names[2])?,
            certificate: read(names[3])?,
        })
    }
}

impl Cameras {
    /// With its files under `state`, where uploads' are too, so that a file is handed over by a rename.
    pub fn open(ip: Ipv4Addr, state: &Path, db: Db, uploads: Arc<Uploads>) -> anyhow::Result<Self> {
        let dir = state.join("cameras");
        std::fs::create_dir_all(&dir)?;
        let host = Host {
            db,
            uploads,
            steps: Default::default(),
            stopping: Default::default(),
            taking: Default::default(),
        };
        Ok(Self {
            receiver: Arc::new(Receiver::new(host, dir.join("incoming"))?),
            certificates: Certificates::open(&dir).context("the certificates")?,
            ip,
        })
    }

    /// Listen as `config` says, and answer cameras from then on.
    pub async fn serve(&self, config: &config::Cameras) -> anyhow::Result<()> {
        let binding = |addr: &str| format!("binding {addr} for cameras");
        let udp = tokio::net::UdpSocket::bind(&config.dns_addr).await;
        let udp = udp.with_context(|| binding(&config.dns_addr))?;
        let tcp = tokio::net::TcpListener::bind(&config.dns_addr).await;
        let tcp = tcp.with_context(|| binding(&config.dns_addr))?;
        let listener = tokio::net::TcpListener::bind(&config.addr).await;
        let listener = listener.with_context(|| binding(&config.addr))?;
        tracing::info!(ip = %self.ip, dns = %config.dns_addr, addr = %config.addr, "answering cameras");
        let (receiver, ip) = (self.receiver.clone(), self.ip);
        tokio::spawn(async move {
            if let Err(e) = c2c::names::serve(receiver, udp, tcp, ip).await {
                tracing::error!(error = %e, "the name server for cameras stopped");
            }
        });
        self.answer(listener, config.proxied);
        let receiver = self.receiver.clone();
        tokio::spawn(async move {
            loop {
                if let Err(e) = receiver.sweep(PARTS_KEPT).await {
                    tracing::warn!(error = %e, "sweeping what cameras left unfinished failed");
                }
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        });
        Ok(())
    }

    /// Answer cameras on `listener`.
    pub fn answer(&self, listener: tokio::net::TcpListener, proxied: bool) {
        let receiver = self.receiver.clone();
        let Certificates {
            certificate, key, ..
        } = &self.certificates;
        let (certificate, key) = (certificate.clone(), key.clone());
        tokio::spawn(async move {
            let served = c2c::tls::serve(receiver, listener, proxied, &certificate, &key).await;
            if let Err(e) = served {
                tracing::error!(error = %e, "the server for cameras stopped");
            }
        });
    }

    /// Take no more files, and wait for those being taken: what a camera is told has arrived has to be in the last copy
    /// of the database. It sends the others again.
    pub async fn stop(&self) {
        let host = self.receiver.host();
        host.stopping.store(true, Ordering::SeqCst);
        drop(host.taking.write().await);
    }

    /// The root for a camera's memory card. The `unlimited` one is for a camera that refuses the other, which can
    /// vouch for Frame.io's names alone.
    pub fn root(&self, unlimited: bool) -> &str {
        match unlimited {
            true => &self.certificates.unlimited_root,
            false => &self.certificates.root,
        }
    }

    /// The camera showing `code`.
    pub fn claim(&self, code: &str) -> Option<Waiting> {
        self.receiver.claim(code)
    }

    /// The last things that cameras being set up did, the last first.
    pub fn steps(&self) -> Vec<Seen> {
        self.receiver.host().steps.lock().iter().cloned().collect()
    }
}

/// The folder and the name of a file, which a camera may give as one path.
fn named(file: &File) -> (String, String) {
    let path = file.name.as_str();
    let (folder, name) = path.rsplit_once(['/', '\\']).unwrap_or(("", path));
    (cut(folder, NAME_MAX), cut(name, NAME_MAX))
}

impl Host {
    /// Note what became of a file that `camera` offered: why it was not kept, or nothing.
    async fn sent(&self, camera: &Paired, file: &File, refused: &str) {
        let (_, name) = named(file);
        if let Err(e) = self.db.camera_sent(&camera.id, &name, refused).await {
            tracing::warn!(error = %e, "noting what a camera sent failed");
        }
    }
}

impl c2c::Host for Host {
    async fn paired(&self, key: Digest) -> Result<Option<Paired>, Error> {
        let found = self.db.camera_by_key(key).await?;
        Ok(found.map(|(camera, person)| Paired {
            id: camera.id,
            // On a camera's screen, whose letters may be few.
            project: "dither".into(),
            person,
        }))
    }

    async fn unpair(&self, key: Digest) -> Result<(), Error> {
        Ok(self.db.camera_left(key).await?)
    }

    async fn wants(&self, camera: &Paired, file: &File) -> Wanted {
        if let Err(why) = self.uploads.may_adopt(&named(file).1, file.size) {
            self.sent(camera, file, &why).await;
            return Wanted::Never(why);
        }
        // Its parts, and the whole that is made of them.
        if !self.uploads.room_for(file.size.saturating_mul(2)) {
            let why = "the disk is nearly full, so nothing more can be stored";
            self.sent(camera, file, why).await;
            return Wanted::Later(why.into());
        }
        Wanted::Yes
    }

    async fn take(&self, camera: &Paired, file: &File, path: &Path) -> Result<(), Error> {
        let _taking = self.taking.read().await;
        if self.stopping.load(Ordering::SeqCst) {
            return Err("the server is stopping".into());
        }
        let (folder, name) = named(file);
        let upload = self
            .db
            .begin_from_camera(&camera.id, &folder, &name, file.size)
            .await?
            .ok_or("the camera is no longer paired")?;
        match self.uploads.adopt(upload.clone(), path).await {
            Outcome::Done(_) => self.sent(camera, file, "").await,
            // Sending it again would not help, so the camera is told that it arrived, and its owner that it was not
            // kept.
            Outcome::Rejected(why) => self.sent(camera, file, &why).await,
            Outcome::Failed(why) => {
                self.sent(camera, file, &why).await;
                self.uploads.cancel(&upload).await?;
                return Err(why.into());
            }
        }
        Ok(())
    }

    fn saw(&self, from: IpAddr, step: Step) {
        // Anything may connect to an open port. A camera asked where it is first, or says whom it came for.
        let a_camera =
            |named: bool| named || self.steps.lock().iter().any(|seen| seen.from == from);
        let stage = match step {
            Step::Asked { answered: true, .. } => Stage::Asked,
            Step::Refused { why, named } if a_camera(named) => Stage::Refused(why),
            Step::Trusted { named } if a_camera(named) => Stage::Trusted,
            Step::Code { .. } => Stage::Code,
            Step::Paired { .. } => Stage::Paired,
            Step::Taken { name, size } => {
                tracing::info!(%from, name, size, "a camera's file is in");
                return;
            }
            Step::Failed { name, why } => {
                tracing::warn!(%from, name, why, "a camera's file is not in");
                return;
            }
            // What a camera does that is not known here is what there is to go on when one does not work.
            Step::Unknown { what, body } => {
                tracing::info!(%from, what, body, "a camera did something unknown");
                return;
            }
            Step::Asked { .. }
            | Step::Refused { .. }
            | Step::Trusted { .. }
            | Step::Offered { .. }
            | Step::Part { .. }
            | Step::Called { .. } => return,
        };
        // Each connection a paired camera opens is another of these.
        tracing::debug!(%from, ?stage, "a camera");
        {
            let mut steps = self.steps.lock();
            steps.retain(|seen| (seen.from, &seen.stage) != (from, &stage));
            let at = now();
            steps.push_front(Seen { from, stage, at });
            steps.truncate(STEPS);
        }
        self.db.topics().changed([Topic::CameraSteps]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_certificates_are_made_once() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let first = Certificates::open(dir.path()).unwrap();
        let again = Certificates::open(dir.path()).unwrap();
        assert_eq!((first.root, first.key), (again.root, again.key));
        let mode = |name| {
            std::fs::metadata(dir.path().join(name))
                .unwrap()
                .permissions()
                .mode()
        };
        assert_eq!(mode("server.key") & 0o777, 0o600);
        // One that stopped part way is made again whole.
        std::fs::remove_file(dir.path().join("server.pem")).unwrap();
        let made = Certificates::open(dir.path()).unwrap();
        assert_ne!(made.root, again.unlimited_root);
        assert_ne!(made.certificate, again.certificate);
    }

    #[test]
    fn a_file_is_named_apart_from_its_folder() {
        let named = |name: &str| {
            named(&File {
                name: name.into(),
                kind: String::new(),
                size: 1,
            })
        };
        for (path, folder) in [
            ("DCIM/101_FUJI/DSCF0001.RAF", "DCIM/101_FUJI"),
            ("DCIM\\DSCF0001.RAF", "DCIM"),
            ("DSCF0001.RAF", ""),
        ] {
            assert_eq!(named(path), (folder.into(), "DSCF0001.RAF".into()));
        }
    }
}
