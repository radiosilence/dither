//! Finding ffmpeg and ffprobe, and running either: confined, with none of the
//! environment, and stopped at a time limit.

use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt as _;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context as _;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _};
use tokio::sync::watch;

use super::{LOCAL, Tools};
use crate::sandbox::Sandbox;

impl Tools {
    /// The tools `video` names, if they run and can convert a video: `None`
    /// when they do not, and an error when videos are required. With videos
    /// off they are for HEIC and AVIF alone. `min_free` is what uploads keep
    /// free.
    pub async fn find(
        video: &crate::config::Video,
        min_free: Option<u64>,
    ) -> anyhow::Result<Option<Self>> {
        use crate::config::VideoMode;
        match Self::check(video, min_free).await {
            Ok(tools) => {
                let landlock = crate::sandbox::landlock_abi();
                tracing::info!(
                    ffmpeg = %tools.ffmpeg.display(),
                    tonemap = tools.zscale,
                    confined = crate::sandbox::confines(),
                    landlock = ?landlock,
                    videos = video.mode != VideoMode::Off,
                    "ffmpeg found"
                );
                if landlock.is_none() && crate::sandbox::confines() {
                    tracing::warn!(
                        "this kernel has no Landlock: ffmpeg runs under seccomp and limits, \
                         but can read whatever the worker can"
                    );
                }
                Ok(Some(tools))
            }
            Err(e) if video.mode == VideoMode::On => {
                Err(e.context("VIDEO=on, but ffmpeg cannot be used"))
            }
            Err(e) => {
                tracing::info!(reason = %e, "no ffmpeg: no videos, HEIC or AVIF");
                Ok(None)
            }
        }
    }

    /// Each tool found, and run in the sandbox every run gets, so one the
    /// sandbox would break is found out here rather than on an upload.
    async fn check(video: &crate::config::Video, min_free: Option<u64>) -> anyhow::Result<Self> {
        let ffprobe = crate::sandbox::locate(&video.ffprobe)
            .with_context(|| format!("finding {}", video.ffprobe.display()))?;
        let ffmpeg = crate::sandbox::locate(&video.ffmpeg)
            .with_context(|| format!("finding {}", video.ffmpeg.display()))?;
        output(&ffprobe, &["-hide_banner", "-version"]).await?;
        let encoders = output(&ffmpeg, &["-hide_banner", "-encoders"]).await?;
        for needed in ["libx264", "aac"] {
            anyhow::ensure!(
                encoders.split_whitespace().any(|w| w == needed),
                "ffmpeg has no {needed} encoder"
            );
        }
        // What strips metadata from inside a video's stream (`sei_filter`).
        let bsfs = output(&ffmpeg, &["-hide_banner", "-bsfs"]).await?;
        anyhow::ensure!(
            bsfs.lines().any(|l| l.trim() == "filter_units"),
            "ffmpeg has no filter_units bitstream filter"
        );
        let filters = output(&ffmpeg, &["-hide_banner", "-filters"]).await?;
        let has = |name: &str| {
            filters
                .lines()
                .any(|l| l.split_whitespace().nth(1) == Some(name))
        };
        Ok(Self {
            ffmpeg,
            ffprobe,
            zscale: has("zscale") && has("tonemap"),
            threads: video.threads,
            min_free,
        })
    }

    /// Run `program`, confined by `sandbox`, and return what it wrote, or
    /// why it failed. With `each`, its standard output is read a line at a
    /// time as it comes and handed over, and nothing is returned. What it
    /// writes past what is kept is read and dropped, so it never blocks on a
    /// full pipe. Stopped at `limit`, or when `stop` turns true. Trouble on
    /// this side (it would not start, its output could not be read, the disk
    /// had no room for what it wrote) says so: [`LOCAL`].
    pub(super) async fn run(
        &self,
        program: &Path,
        args: Vec<OsString>,
        sandbox: &Sandbox,
        limit: Duration,
        stop: watch::Receiver<bool>,
        each: Option<&mut (dyn FnMut(&str) + Send)>,
    ) -> Result<Vec<u8>, String> {
        self.run_logged(program, args, sandbox, limit, stop, each)
            .await
            .map(|(out, _)| out)
    }

    /// [`Self::run`], with what the program wrote to its error output
    /// (the first 64 KiB, trimmed) when it succeeded as well.
    pub(super) async fn run_logged(
        &self,
        program: &Path,
        args: Vec<OsString>,
        sandbox: &Sandbox,
        limit: Duration,
        mut stop: watch::Receiver<bool>,
        mut each: Option<&mut (dyn FnMut(&str) + Send)>,
    ) -> Result<(Vec<u8>, String), String> {
        let mut cmd = command(program, sandbox)
            .map_err(|e| format!("{LOCAL}confining {}: {e}", program.display()))?;
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("{LOCAL}starting {}: {e}", program.display()))?;
        let mut stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let errors = tokio::spawn(async move {
            let mut all = Vec::new();
            let _ = (&mut stderr).take(64 << 10).read_to_end(&mut all).await;
            // Whatever is left is read and dropped, so ffmpeg never blocks on it.
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            String::from_utf8_lossy(&all).trim().to_string()
        });
        let work = async {
            let mut out = Vec::new();
            let unread = |e: std::io::Error| format!("{LOCAL}reading its output: {e}");
            match each.as_deref_mut() {
                Some(each) => {
                    let mut lines = tokio::io::BufReader::new(&mut stdout).lines();
                    while let Some(line) = lines.next_line().await.map_err(unread)? {
                        each(&line);
                    }
                }
                // A poster frame or ffprobe's JSON: small, and capped.
                None => {
                    (&mut stdout)
                        .take(64 << 20)
                        .read_to_end(&mut out)
                        .await
                        .map_err(unread)?;
                    tokio::io::copy(&mut stdout, &mut tokio::io::sink())
                        .await
                        .map_err(unread)?;
                }
            }
            child
                .wait()
                .await
                .map(|status| (status, out))
                .map_err(|e| format!("{LOCAL}waiting for it: {e}"))
        };
        // A sender dropped without asking for a stop never will.
        let stopped = async {
            if stop.wait_for(|s| *s).await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        let outcome = tokio::select! {
            r = tokio::time::timeout(limit, work) => r,
            () = stopped => Ok(Err("stopped".to_string())),
        };
        // Out of time or stopped, it is killed before its error output is
        // read, which ends only when it does.
        if !matches!(outcome, Ok(Ok(_))) {
            let _ = child.start_kill();
        }
        let errors = errors.await.unwrap_or_default();
        match outcome {
            Err(_) => Err(format!("timed out after {}s", limit.as_secs())),
            Ok(Err(e)) => Err(e),
            // The file it wrote grew past the room its sandbox allowed: the
            // disk's doing, not the upload's, so tried again later.
            Ok(Ok((status, _))) if status.signal() == Some(libc::SIGXFSZ) => Err(format!(
                "{LOCAL}the disk had no room for what {} was writing",
                program.display()
            )),
            Ok(Ok((status, _))) if !status.success() => Err(if errors.is_empty() {
                status.to_string()
            } else {
                errors
            }),
            Ok(Ok((_, out))) => Ok((out, errors)),
        }
    }
}

/// `program` to run confined by `sandbox`, at a lower priority, and with
/// none of this process's environment but where to find programs: ffmpeg is
/// what parses untrusted files, and the worker's environment holds the
/// bucket's keys. Clearing it is not what keeps them from a run, though: a
/// process can read its parent's environment from `/proc` unless the parent
/// says otherwise, which the worker does, and the sandbox has no `/proc`.
pub(super) fn command(
    program: &Path,
    sandbox: &Sandbox,
) -> std::io::Result<tokio::process::Command> {
    let confine = sandbox.prepare(program)?;
    let mut cmd = tokio::process::Command::new(program);
    cmd.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        cmd.env("PATH", path);
    }
    // Serving comes first: the priority is lowered in the child before it
    // runs ffmpeg, so every thread ffmpeg starts has it too. Then the
    // sandbox, last, since it refuses what came before it.
    // SAFETY: the closure runs between fork and exec, where only
    // async-signal-safe calls are allowed: setpriority and everything
    // `apply` does are system calls, and nothing allocates.
    unsafe {
        cmd.pre_exec(move || {
            rustix::process::setpriority_process(None, 10).map_err(std::io::Error::from)?;
            confine.apply()
        });
    }
    Ok(cmd)
}

/// What `program` writes to standard output given `args`, for the checks at
/// startup: run in a sandbox that reads nothing, as every run's is at least.
async fn output(program: &Path, args: &[&str]) -> anyhow::Result<String> {
    let mut cmd = command(program, &Sandbox::reading(&[]))
        .with_context(|| format!("confining {}", program.display()))?;
    cmd.args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(20), cmd.output())
        .await
        .context("timed out")?
        .with_context(|| format!("running {}", program.display()))?;
    anyhow::ensure!(out.status.success(), "{} failed", program.display());
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
