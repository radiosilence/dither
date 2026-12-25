//! Finds out whether a camera can be brought here, with nothing else set up.
//!
//! ```sh
//! cargo run -p c2c --example receive -- <folder> [<this machine's address> [<port>]]
//! ```
//!
//! Everything is in the folder: `card` holds the root for the camera's memory card, `photos` what the camera sends.
//! Any camera that shows a code is paired a few seconds later, so this is for a network of one's own and for as long
//! as the test takes. It answers for `api.frame.io` on port 53 and serves it on port 443, and says each thing a camera
//! does. A camera comes to no port but 443; another is for trying this without one.

use std::collections::HashSet;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context as _;
use c2c::{Digest, Error, File, Host, Paired, Receiver, Step, Wanted, tls};

struct Folder {
    dir: PathBuf,
    paired: Mutex<HashSet<Digest>>,
    codes: tokio::sync::mpsc::UnboundedSender<String>,
}

impl Folder {
    fn pair(&self, key: Digest) -> std::io::Result<()> {
        let mut paired = self.paired.lock().unwrap();
        paired.insert(key);
        std::fs::write(
            self.dir.join("cameras.json"),
            serde_json::to_vec(&*paired).unwrap(),
        )
    }
}

impl Host for Folder {
    async fn paired(&self, key: Digest) -> Result<Option<Paired>, Error> {
        Ok(
            (self.paired.lock().unwrap().contains(&key)).then(|| Paired {
                id: "camera".into(),
                project: "test".into(),
                person: "test".into(),
            }),
        )
    }

    async fn unpair(&self, key: Digest) -> Result<(), Error> {
        self.paired.lock().unwrap().remove(&key);
        Ok(())
    }

    async fn wants(&self, _: &Paired, _: &File) -> Wanted {
        Wanted::Yes
    }

    async fn take(&self, _: &Paired, file: &File, path: &Path) -> Result<(), Error> {
        let name = Path::new(&file.name)
            .file_name()
            .ok_or("the file's name is not one")?;
        let photos = self.dir.join("photos");
        let mut to = photos.join(name);
        for n in 2.. {
            if !to.exists() {
                break;
            }
            to = photos.join(format!("{n} {}", name.to_string_lossy()));
        }
        std::fs::rename(path, to)?;
        Ok(())
    }

    fn saw(&self, from: IpAddr, step: Step) {
        say(&format!("{from}  {}", words(&step)));
        if let Step::Code { code, .. } = step {
            let _ = self.codes.send(code);
        }
    }
}

fn words(step: &Step) -> String {
    match step {
        Step::Asked {
            name,
            answered: true,
        } => format!("asked where {name} is, and was sent here"),
        Step::Asked { name, .. } => format!("asked where {name} is, and was told nothing"),
        Step::Refused { why, .. } => format!("DID NOT CONNECT: {why}"),
        Step::Trusted { named: true } => "accepted the certificate".into(),
        Step::Trusted { .. } => {
            "accepted the certificate, without saying which name it came for".into()
        }
        Step::Code { code, client } => {
            format!("shows the code {code} (it calls itself {client:?})")
        }
        Step::Paired { .. } => "PAIRED".into(),
        Step::Offered { name, size } => format!("is sending {name}, {size} bytes"),
        Step::Part { name, part, of } => format!("sent part {part} of {of} of {name}"),
        Step::Taken { name, .. } => format!("SENT {name}, whole"),
        Step::Failed { name, why } => format!("could not send {name}: {why}"),
        Step::Called {
            method,
            path,
            agent,
            status,
        } => format!("  {method} {path} -> {status} ({agent})"),
        Step::Unknown { what, body } => format!("UNKNOWN: {what} {body}"),
    }
}

fn say(what: &str) {
    let now = time::OffsetDateTime::now_utc();
    let (h, m, s) = (now.hour(), now.minute(), now.second());
    println!("{h:02}:{m:02}:{s:02}Z  {what}");
    let _ = std::io::stdout().flush();
}

/// This machine's address on the network it reaches others by. Nothing is sent.
fn address() -> anyhow::Result<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.connect("192.0.2.1:9")?;
    match socket.local_addr()?.ip() {
        IpAddr::V4(at) => Ok(at),
        IpAddr::V6(_) => anyhow::bail!("this machine has no IPv4 address"),
    }
}

/// The server's certificate and key, made the first time with the files for the card.
fn certificate(dir: &Path) -> anyhow::Result<(String, String)> {
    let (certificate, key) = (dir.join("server.pem"), dir.join("server.key"));
    if !certificate.exists() {
        let made = c2c::certificate::make()?;
        for (folder, root) in [
            ("card", &made.root),
            ("card/second try", &made.unlimited_root),
        ] {
            let folder = dir.join(folder);
            std::fs::create_dir_all(&folder)?;
            // Cameras differ in which ending they look for.
            for name in ["ca.crt", "ca.pem"] {
                std::fs::write(folder.join(name), root)?;
            }
        }
        std::fs::write(&key, &made.key)?;
        std::fs::write(&certificate, &made.certificate)?;
    }
    Ok((
        std::fs::read_to_string(certificate)?,
        std::fs::read_to_string(key)?,
    ))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(
        args.next()
            .context("usage: receive <folder> [<address> [<port>]]")?,
    );
    let at = match args.next() {
        Some(at) => at.parse().context("the address is not an IPv4 one")?,
        None => address()?,
    };
    let port: u16 = match args.next() {
        Some(port) => port.parse().context("the port is not a number")?,
        None => 443,
    };
    std::fs::create_dir_all(dir.join("photos"))?;
    let (certificate, key) = certificate(&dir)?;
    let paired = match std::fs::read(dir.join("cameras.json")) {
        Ok(json) => serde_json::from_slice(&json)?,
        Err(_) => HashSet::new(),
    };

    let (codes, mut shown) = tokio::sync::mpsc::unbounded_channel();
    let host = Folder {
        dir: dir.clone(),
        paired: Mutex::new(paired),
        codes,
    };
    let receiver = Arc::new(Receiver::new(host, dir.join("incoming"))?);
    {
        let receiver = receiver.clone();
        tokio::spawn(async move {
            while let Some(code) = shown.recv().await {
                tokio::time::sleep(Duration::from_secs(4)).await;
                if let Some(waiting) = receiver.claim(&code) {
                    receiver
                        .host()
                        .pair(waiting.key)
                        .expect("saving the camera");
                }
            }
        });
    }

    let any = Ipv4Addr::UNSPECIFIED;
    let names = c2c::names::serve(
        receiver.clone(),
        tokio::net::UdpSocket::bind((any, 53))
            .await
            .context("port 53")?,
        tokio::net::TcpListener::bind((any, 53))
            .await
            .context("port 53")?,
        at,
    );
    let listener = tokio::net::TcpListener::bind((any, port))
        .await
        .with_context(|| format!("port {port}"))?;
    say(&format!("ready: the camera's DNS server is {at}"));
    tokio::select! {
        ended = names => ended.context("the name server stopped"),
        ended = tls::serve(receiver, listener, false, &certificate, &key) => {
            ended.map_err(anyhow::Error::from_boxed).context("the server stopped")
        }
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}
