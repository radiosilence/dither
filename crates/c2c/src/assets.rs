//! Files on their way in, each in a directory of its own: what the camera said of it, and the parts so far.
//!
//! A camera cuts a file into as many equal parts as it was given addresses, and sends them in any order, at once or
//! again. Nobody says when the last is in, so each part that arrives looks whether it was that one.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use axum::body::Body;
use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;

use crate::{Digest, Error, Host, Paired, Receiver, hex};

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

/// What a part that arrived led to.
pub(crate) enum Arrived {
    /// More are to come.
    Part,
    /// The host has the whole file.
    Whole,
    /// The host had the whole file before this came.
    Again,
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
        tokio::fs::write(dir.join("asset.json"), serde_json::to_vec(&asset)?).await?;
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
        &self,
        id: &str,
        part: usize,
        camera: &Paired,
        body: Body,
    ) -> Result<Arrived, Refused> {
        let (Some(dir), Some(asset)) = (self.asset_dir(id), self.asset(id).await) else {
            return Err(Refused::Unknown);
        };
        if part >= asset.parts {
            return Err(Refused::Unknown);
        }
        let mut body = body.into_data_stream();
        if asset.taken {
            // Read all the same: a camera cut off while it is sending takes that for a failure.
            while body.next().await.is_some_and(|frame| frame.is_ok()) {}
            return Ok(Arrived::Again);
        }
        let coming = dir.join(format!("{part}.{}", hex(&rand::random::<[u8; 8]>())));
        let received = async {
            let mut to = tokio::io::BufWriter::new(tokio::fs::File::create(&coming).await?);
            let mut length = 0;
            while let Some(frame) = body.next().await {
                let frame = frame.map_err(|e| Refused::Broken(e.to_string()))?;
                length += frame.len() as u64;
                if length > asset.file.size {
                    return Err(Refused::Broken("it is longer than its file".into()));
                }
                to.write_all(&frame).await?;
            }
            to.flush().await?;
            tokio::fs::rename(&coming, dir.join(part.to_string())).await?;
            Ok(())
        };
        if let Err(e) = received.await {
            let _ = tokio::fs::remove_file(&coming).await;
            return Err(e);
        }
        self.join(id, dir, camera).await
    }

    /// Hand the file over if every part is in. One at a time for each file, so that of two parts that end together one
    /// hands it over and the other hears how that went.
    async fn join(&self, id: &str, dir: PathBuf, camera: &Paired) -> Result<Arrived, Refused> {
        let lock = self.joining.lock().entry(id.into()).or_default().clone();
        let _held = lock.lock().await;
        let Some(mut asset) = self.asset(id).await else {
            return Err(Refused::Unknown);
        };
        if asset.taken {
            return Ok(Arrived::Again);
        }
        let parts: Vec<PathBuf> = (0..asset.parts).map(|n| dir.join(n.to_string())).collect();
        let mut length = 0;
        for part in &parts {
            match tokio::fs::metadata(part).await {
                Ok(m) => length += m.len(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Arrived::Part),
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
        asset.taken = true;
        tokio::fs::write(dir.join("asset.json"), serde_json::to_vec(&asset)?).await?;
        for path in parts.iter().chain([&whole]) {
            let _ = tokio::fs::remove_file(path).await;
        }
        self.joining.lock().remove(id);
        Ok(Arrived::Whole)
    }

    /// Forget files that nothing has arrived of for `age`, and those the host has had for as long.
    pub async fn sweep(&self, age: Duration) -> std::io::Result<()> {
        let mut entries = tokio::fs::read_dir(&self.dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let quiet = |m: SystemTime| m.elapsed().is_ok_and(|since| since > age);
            if entry.metadata().await?.modified().is_ok_and(quiet) {
                self.joining
                    .lock()
                    .remove(&*entry.file_name().to_string_lossy());
                tokio::fs::remove_dir_all(entry.path()).await?;
            }
        }
        Ok(())
    }
}
