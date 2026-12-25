//! Files on their way in, each in a directory of its own: what the camera said of it, and the parts so far.
//!
//! A camera cuts a file into as many equal parts as it was given addresses, and sends them in any order, at once or
//! again. Nobody says when the last is in, so each part that arrives looks whether it was that one.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::body::{Body, BodyDataStream, Bytes};
use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;

use crate::{Digest, Error, Host, Paired, QUIET, Receiver, Step, hex};

/// How large a part is when the camera does not say how many it wants, as Frame.io's are.
const PART: u64 = 25 << 20;
/// The most parts one file comes in, which is S3's limit and so what cameras expect.
const PARTS: u64 = 10_000;

/// A file as the camera described it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub name: String,
    /// Its MIME type, by the camera's account.
    pub kind: String,
    pub size: u64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Asset {
    /// The camera's key, which its parts are let in by for as long as it is paired.
    pub camera: Digest,
    pub file: File,
    pub parts: usize,
    /// The host has it. Kept for a while, so that a part sent again because its answer was lost is not a new file.
    pub taken: bool,
}

/// Why a part was not kept.
pub(crate) enum Refused {
    /// There is no such file or part.
    Unknown,
    /// It broke off, or is longer than its file.
    Broken(String),
    Failed(Error),
}

impl<T: Into<Error>> From<T> for Refused {
    fn from(e: T) -> Self {
        Self::Failed(e.into())
    }
}

/// The next of a body, which is broken off when nothing comes for [`QUIET`].
async fn next(body: &mut BodyDataStream) -> Result<Option<Bytes>, Refused> {
    match tokio::time::timeout(QUIET, body.next()).await {
        Ok(None) => Ok(None),
        Ok(Some(Ok(frame))) => Ok(Some(frame)),
        Ok(Some(Err(e))) => Err(Refused::Broken(e.to_string())),
        Err(_) => Err(Refused::Broken("nothing more of it came".into())),
    }
}

/// Write down what is known of an asset, whole or not at all, since it is read at any time.
async fn save(dir: &Path, asset: &Asset) -> Result<(), Error> {
    let new = dir.join(format!("asset.{}", hex(&rand::random::<[u8; 8]>())));
    let mut to = tokio::fs::File::create(&new).await?;
    to.write_all(&serde_json::to_vec(asset)?).await?;
    to.sync_all().await?;
    tokio::fs::rename(new, dir.join("asset.json")).await?;
    Ok(())
}

/// When anything in `dir` last changed.
async fn changed(dir: &Path) -> std::io::Result<SystemTime> {
    let mut last = tokio::fs::metadata(dir).await?.modified()?;
    let mut entries = tokio::fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        // One that has gone since it was listed says nothing.
        if let Ok(modified) = entry.metadata().await.and_then(|m| m.modified()) {
            last = last.max(modified);
        }
    }
    Ok(last)
}

impl<H: Host> Receiver<H> {
    /// The directory of the asset `id`, if it can be one.
    fn asset_dir(&self, id: &str) -> Option<PathBuf> {
        let valid = id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        valid.then(|| self.dir.join(id))
    }

    /// Expect `file` in as many parts as the camera wants, or as many as Frame.io would ask for.
    pub(crate) async fn begin(
        &self,
        camera: Digest,
        file: File,
        parts: Option<u64>,
    ) -> Result<(String, usize), Error> {
        let parts = parts
            .unwrap_or_else(|| file.size.div_ceil(PART))
            .clamp(1, PARTS) as usize;
        let id = hex(&rand::random::<[u8; 16]>());
        let dir = self.dir.join(&id);
        tokio::fs::create_dir(&dir).await?;
        let asset = Asset {
            camera,
            file,
            parts,
            taken: false,
        };
        save(&dir, &asset).await?;
        Ok((id, parts))
    }

    pub(crate) async fn asset(&self, id: &str) -> Option<Asset> {
        let json = tokio::fs::read(self.asset_dir(id)?.join("asset.json"))
            .await
            .ok()?;
        serde_json::from_slice(&json).ok()
    }

    /// Keep part `part` of an asset, and hand the file over once it is whole.
    pub(crate) async fn part(
        self: &Arc<Self>,
        id: &str,
        part: usize,
        camera: Paired,
        from: IpAddr,
        body: Body,
    ) -> Result<(), Refused> {
        let (Some(dir), Some(asset)) = (self.asset_dir(id), self.asset(id).await) else {
            return Err(Refused::Unknown);
        };
        if part >= asset.parts {
            return Err(Refused::Unknown);
        }
        let mut body = body.into_data_stream();
        if asset.taken {
            // Read all the same: a camera cut off while it is sending takes that for a failure.
            while next(&mut body).await?.is_some() {}
            return Ok(());
        }
        let coming = dir.join(format!("{part}.{}", hex(&rand::random::<[u8; 8]>())));
        let received = async {
            let mut to = tokio::io::BufWriter::new(tokio::fs::File::create(&coming).await?);
            let mut length = 0;
            while let Some(frame) = next(&mut body).await? {
                length += frame.len() as u64;
                if length > asset.file.size {
                    return Err(Refused::Broken("it is longer than its file".into()));
                }
                to.write_all(&frame).await?;
            }
            to.flush().await?;
            // The camera does not send it again once it is told that it arrived.
            to.get_ref().sync_all().await?;
            Ok(())
        };
        if let Err(e) = received.await {
            let _ = tokio::fs::remove_file(&coming).await;
            return Err(e);
        }
        // In a task of its own, which a camera that hangs up does not end.
        let (this, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            let joined = this.join(&id, &dir, part, &coming, &camera, from).await;
            let _ = tokio::fs::remove_file(&coming).await;
            joined
        })
        .await?
    }

    /// Put the part at `coming` in its place, and hand the file over if that was the last. One at a time for each
    /// file: of two parts that end together one hands it over and the other hears how that went, and none changes
    /// while the host reads it.
    async fn join(
        &self,
        id: &str,
        dir: &Path,
        part: usize,
        coming: &Path,
        camera: &Paired,
        from: IpAddr,
    ) -> Result<(), Refused> {
        let lock = self.joining.lock().entry(id.into()).or_default().clone();
        let _held = lock.lock().await;
        let Some(mut asset) = self.asset(id).await else {
            return Err(Refused::Unknown);
        };
        // The host had the whole file before this came.
        if asset.taken {
            return Ok(());
        }
        tokio::fs::rename(coming, dir.join(part.to_string())).await?;
        let name = || asset.file.name.clone();
        let step = Step::Part {
            name: name(),
            part: part + 1,
            of: asset.parts,
        };
        self.host.saw(from, step);
        let parts: Vec<PathBuf> = (0..asset.parts).map(|n| dir.join(n.to_string())).collect();
        let mut length = 0;
        for part in &parts {
            match tokio::fs::metadata(part).await {
                Ok(m) => length += m.len(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e.into()),
            }
        }
        if length != asset.file.size {
            return Err(Refused::Broken(format!(
                "its parts come to {length} bytes of {}",
                asset.file.size
            )));
        }
        let whole = match &parts[..] {
            [only] => only.clone(),
            _ => {
                let path = dir.join("whole");
                let mut whole = tokio::fs::File::create(&path).await?;
                for part in &parts {
                    let mut part = tokio::fs::File::open(part).await?;
                    tokio::io::copy(&mut part, &mut whole).await?;
                }
                whole.flush().await?;
                path
            }
        };
        self.host
            .take(camera, &asset.file, &whole)
            .await
            .map_err(Refused::Failed)?;
        let step = Step::Taken {
            name: name(),
            size: asset.file.size,
        };
        self.host.saw(from, step);
        asset.taken = true;
        save(dir, &asset).await?;
        for path in parts.iter().chain([&whole]) {
            let _ = tokio::fs::remove_file(path).await;
        }
        self.joining.lock().remove(id);
        Ok(())
    }

    /// Forget files that nothing has arrived of for `age`, and those the host has had for as long. Not one the host is
    /// taking, however long that lasts.
    pub async fn sweep(&self, age: Duration) -> std::io::Result<()> {
        let mut entries = tokio::fs::read_dir(&self.dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let id = entry.file_name().to_string_lossy().into_owned();
            let lock = self.joining.lock().get(&id).cloned();
            let _held = match lock.as_ref().map(|lock| lock.try_lock()) {
                Some(Err(_)) => continue,
                held => held,
            };
            let last = changed(&entry.path()).await?;
            if last.elapsed().is_ok_and(|since| since > age) {
                tokio::fs::remove_dir_all(entry.path()).await?;
                self.joining.lock().remove(&id);
            }
        }
        Ok(())
    }
}
