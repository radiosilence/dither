//! Videos: ffmpeg and ffprobe, and what a video is made into. The worker
//! (`worker.rs`) runs them.
//!
//! One copy of a video is kept, and it is what plays and what downloads. By
//! default it is H.264 at the video's own size (up to [`FULL_MAX`]), 8-bit
//! SDR, tone-mapped from HDR, with AAC sound: what every browser plays, and
//! what a person converting a phone's video wants back. A video that is that
//! already is not re-encoded. Asked for, it is kept as recorded instead,
//! which may not play everywhere.
//!
//! Either way it goes into MP4 with only its first video and sound streams
//! and none of the container's or streams' metadata: a phone writes where a
//! video was taken there, as it does in a photo's EXIF, and in timed metadata
//! tracks beside the picture. The rotation a phone records is part of the
//! video track and survives. A frame of what is kept becomes the thumbnail
//! and the link preview through the same code as an image's.
//!
//! ffmpeg parses untrusted files with a great deal of code, so it runs as a
//! process of its own with none of the environment, told which container it
//! reads rather than left to guess, limited to the file protocol and to the
//! decoders a phone or camera needs, on a fixed number of threads at a lower
//! priority, and with a time limit.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context as _;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _};
use tokio::sync::watch;

use crate::sandbox::Sandbox;
use crate::sanitize::Container;

/// The longer side of a video's display copy, which a video stored with one
/// plays from.
pub const PLAY_MAX: u32 = 1920;
/// The longest side H.264 is kept at: beyond 4K, browsers' decoders give up.
pub const FULL_MAX: u32 = 4096;
/// H.264 level 5.2's limits, beyond which hardware decoders refuse a video:
/// 16×16 macroblocks in a frame (4096×2304), which a 4:3 or square frame
/// reaches before its longer side reaches [`FULL_MAX`], and in a second
/// (4096×2160 at 60 frames).
const MAX_MACROBLOCKS: f64 = 36_864.0;
const MAX_MACROBLOCK_RATE: f64 = 2_073_600.0;

fn macroblocks(w: f64, h: f64) -> f64 {
    (w / 16.0).ceil() * (h / 16.0).ceil()
}

/// What a video `w`×`h` at `fps` is scaled by when converted: 1 when it
/// fits within [`FULL_MAX`] and level 5.2, otherwise as large as fits.
pub fn shrink(w: u32, h: u32, fps: f64) -> f64 {
    let (w, h) = (f64::from(w.max(1)), f64::from(h.max(1)));
    let frame = MAX_MACROBLOCKS.min(MAX_MACROBLOCK_RATE / fps.clamp(1.0, 60.0));
    let mut f = (f64::from(FULL_MAX) / w.max(h))
        .min((frame * 256.0 / (w * h)).sqrt())
        .min(1.0);
    while macroblocks(w * f, h * f) > frame {
        f *= 0.995;
    }
    f
}
/// The x264 quality of a converted video: visually lossless for almost
/// anything.
const CRF: &str = "18";
/// Decoders ffmpeg may open: what phones, cameras and screen recorders write.
const DECODERS: &str = "h264,hevc,vp8,vp9,av1,libdav1d,prores,mpeg4,aac,mp3,mp3float,opus,libopus,\
     vorbis,flac,alac,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_f32le,ac3,eac3";
/// The most pixels a video's frame may have: 8K. ffmpeg's memory is outside
/// the processing budget, and a frame larger than this would need more than
/// a worker has to decode with its references.
pub const MAX_PIXELS: u64 = 8192 * 4320;

/// How an error from a run begins when the trouble was on this side: it
/// would not start, or its output could not be read. Anything else is
/// ffmpeg's word on the file.
pub const LOCAL: &str = "here: ";

/// Whether ffmpeg may decode `codec` here.
pub fn decodable(codec: &str) -> bool {
    DECODERS.split(',').any(|d| d == codec)
}

/// The bitstream filter that drops SEI messages from a video of `codec` as
/// it is copied: the NAL units that draw nothing and carry what the encoder
/// or camera chose to say, which can be its settings, the time, or (some
/// Sony cameras) where it was. H.264's are type 6; HEVC's prefix and suffix
/// SEI are 39 and 40, HDR's mastering metadata among them, which the
/// stream's own colour description survives without. Only these two codecs:
/// phones and cameras record them, and the others carry no such messages.
/// HEVC can also carry SEI in its decoder configuration, which the filter
/// does not reach: [`crate::mp4::strip_sei`] takes those out afterwards.
fn sei_filter(codec: &str) -> Option<&'static str> {
    match codec {
        "h264" => Some("filter_units=remove_types=6"),
        "hevc" => Some("filter_units=remove_types=39|40"),
        _ => None,
    }
}

/// Whether MP4 holds a video of `codec`, so it can be kept as recorded. One
/// that does not (VP8, Theora, ProRes) is converted even when asked to be
/// kept.
pub fn fits_mp4(codec: &str) -> bool {
    matches!(codec, "h264" | "hevc" | "av1" | "vp9" | "mpeg4")
}

/// Tone mapping from PQ or HLG to SDR, before a converted video's or a
/// frame's own format: to linear light, to BT.709 primaries, Hable's curve, back to BT.709.
const TONEMAP: &str = "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,\
     tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv";

/// ffmpeg and ffprobe, found and checked at startup.
#[derive(Debug, Clone)]
pub struct Tools {
    /// Where each is, resolved from `PATH` if need be: a run's sandbox lets
    /// it execute that and the system's library directories only.
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    /// Whether the build has zimg's `zscale`, which tone mapping needs.
    zscale: bool,
    threads: u32,
    /// What uploads keep free on a disk (`MIN_FREE_BYTES`), which no file a
    /// run writes may eat into.
    min_free: Option<u64>,
}

impl Tools {
    /// The tools `video` names, if they run and can convert a video.
    /// `None` with videos off, or not found under `auto`; an error when they
    /// are required and missing. `min_free` is what uploads keep free.
    pub async fn find(
        video: &crate::config::Video,
        min_free: Option<u64>,
    ) -> anyhow::Result<Option<Self>> {
        use crate::config::VideoMode;
        if video.mode == VideoMode::Off {
            return Ok(None);
        }
        match Self::check(video, min_free).await {
            Ok(tools) => {
                let landlock = crate::sandbox::landlock_abi();
                tracing::info!(
                    ffmpeg = %tools.ffmpeg.display(),
                    tonemap = tools.zscale,
                    confined = crate::sandbox::confines(),
                    landlock = ?landlock,
                    "videos on"
                );
                if landlock.is_none() && crate::sandbox::confines() {
                    tracing::warn!(
                        "this kernel has no Landlock: ffmpeg runs under seccomp and limits, \
                         but can read whatever the worker can"
                    );
                }
                Ok(Some(tools))
            }
            Err(e) if video.mode == VideoMode::Auto => {
                tracing::info!(reason = %e, "videos off");
                Ok(None)
            }
            Err(e) => Err(e.context("VIDEO=on, but ffmpeg cannot be used")),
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

    /// The largest file a run may write into `dir`: the room its disk has
    /// above what uploads keep free, or `None` when the disk cannot be asked.
    fn room(&self, dir: &Path) -> Option<u64> {
        crate::store::room(dir, self.min_free)
    }

    /// What every run reading `container` is limited to: the file protocol,
    /// that container's demuxer, the decoders in [`DECODERS`], and ffmpeg
    /// told the format rather than probing for one.
    fn input(container: Container) -> [&'static str; 8] {
        let format = match container {
            Container::Mp4 => "mov",
            Container::Matroska => "matroska",
        };
        [
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            format,
            "-codec_whitelist",
            DECODERS,
            "-f",
            format,
        ]
    }

    /// Run `program`, confined by `sandbox`, and return what it wrote, or
    /// why it failed. With `each`, its standard output is read a line at a
    /// time as it comes and handed over, and nothing is returned. What it
    /// writes past what is kept is read and dropped, so it never blocks on a
    /// full pipe. Stopped at `limit`, or when `stop` turns true. Trouble on
    /// this side (it would not start, its output could not be read, the disk
    /// had no room for what it wrote) says so: [`LOCAL`].
    async fn run(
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
    async fn run_logged(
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

    /// What `path`, a `container`, holds.
    pub async fn probe(&self, container: Container, path: &Path) -> Result<Probe, String> {
        let mut args: Vec<OsString> = ["-hide_banner", "-v", "error"]
            .iter()
            .map(Into::into)
            .collect();
        args.extend(Self::input(container).iter().map(Into::into));
        args.extend(
            ["-show_format", "-show_streams", "-of", "json"]
                .iter()
                .map(Into::into),
        );
        args.push(file(path));
        let out = self
            .run(
                &self.ffprobe,
                args,
                &Sandbox::reading(&[path]),
                Duration::from_secs(60),
                watch::channel(false).1,
                None,
            )
            .await?;
        let mut probe = Probe::parse(&out)?;
        // Matroska from a browser's MediaRecorder states no length: the last
        // packet's time is it.
        if probe.duration <= 0.0 {
            probe.duration = self.last_packet(container, path).await?;
        }
        if probe.duration <= 0.0 {
            return Err("its length can't be read".into());
        }
        Ok(probe)
    }

    /// When the video's last packet ends, in seconds, read from every
    /// packet's time: slower than the container's word, but a file's whole
    /// is read without decoding it.
    async fn last_packet(&self, container: Container, path: &Path) -> Result<f64, String> {
        let mut args: Vec<OsString> = ["-hide_banner", "-v", "error"]
            .iter()
            .map(Into::into)
            .collect();
        args.extend(Self::input(container).iter().map(Into::into));
        args.extend(
            [
                "-select_streams",
                "v:0",
                "-show_entries",
                "packet=pts_time,duration_time",
                "-of",
                "csv=p=0",
            ]
            .iter()
            .map(Into::into),
        );
        args.push(file(path));
        // One line a packet: read as they come, not held.
        let mut end = 0.0_f64;
        let mut each = |line: &str| {
            let mut parts = line.split(',').map(|v| v.trim().parse::<f64>().ok());
            if let Some(pts) = parts.next().flatten() {
                end = end.max(pts + parts.next().flatten().unwrap_or(0.0));
            }
        };
        self.run(
            &self.ffprobe,
            args,
            &Sandbox::reading(&[path]),
            Duration::from_secs(300),
            watch::channel(false).1,
            Some(&mut each),
        )
        .await?;
        Ok(end)
    }

    /// The sandbox of a run reading `from` and writing `to`: it may write in
    /// `to`'s directory, no file larger than the room left there.
    fn writes(&self, from: &Path, to: &Path) -> Result<Sandbox, String> {
        let dir = to
            .parent()
            .ok_or_else(|| format!("{LOCAL}{} is in no directory", to.display()))?;
        Ok(Sandbox::writing(&[from], dir, self.room(dir)))
    }

    /// What every ffmpeg run starts with: no questions, errors only, and its
    /// filters held to its thread count, which is otherwise the machine's
    /// (a pod's CPU limit is not what ffmpeg counts).
    fn ffmpeg_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = ["-nostdin", "-hide_banner", "-v", "error", "-y"]
            .iter()
            .map(Into::into)
            .collect();
        args.extend(["-filter_threads".into(), self.threads.to_string().into()]);
        args
    }

    /// An input's decoding held to the thread count.
    fn threads(&self) -> [OsString; 2] {
        ["-threads".into(), self.threads.to_string().into()]
    }

    /// The original as MP4, without metadata: streams copied, less the SEI
    /// messages in the video's own stream ([`sei_filter`]), or failing that
    /// (audio MP4 cannot hold, such as Vorbis) with the audio as AAC. The
    /// video's codec is one MP4 holds ([`fits_mp4`]); `size` is the file's,
    /// which the time limit allows for at a slow disk's pace.
    pub async fn remux(
        &self,
        container: Container,
        probe: &Probe,
        from: &Path,
        to: &Path,
        size: u64,
        stop: &watch::Receiver<bool>,
    ) -> Result<(), String> {
        let limit = Duration::from_secs(600) + Duration::from_secs(size / (2 << 20));
        let mut failure = String::new();
        for audio_copy in [true, false] {
            if !audio_copy && probe.audio.is_none() {
                break;
            }
            let mut args = self.ffmpeg_args();
            args.extend(Self::input(container).iter().map(Into::into));
            args.extend(["-i".into(), file(from)]);
            args.extend(probe.maps());
            args.extend(["-c:v", "copy"].iter().map(Into::into));
            if let Some(filter) = sei_filter(&probe.video.codec) {
                args.extend(["-bsf:v", filter].iter().map(Into::into));
            }
            if probe.audio.is_some() {
                let audio: &[&str] = if audio_copy {
                    &["-c:a", "copy"]
                } else {
                    &["-c:a", "aac", "-b:a", "192k"]
                };
                args.extend(audio.iter().map(Into::into));
            }
            // Safari plays HEVC in MP4 only under this tag.
            if probe.video.codec == "hevc" {
                args.extend(["-tag:v", "hvc1"].iter().map(Into::into));
            }
            args.extend(probe.length());
            args.extend(clean_output().iter().map(Into::into));
            args.push(file(to));
            let sandbox = self.writes(from, to)?;
            match self
                .run(&self.ffmpeg, args, &sandbox, limit, stop.clone(), None)
                .await
            {
                // Only HEVC's decoder configuration holds SEI the filter
                // misses.
                Ok(_) if probe.video.codec != "hevc" => return Ok(()),
                Ok(_) => {
                    let to = to.to_path_buf();
                    return match tokio::task::spawn_blocking(move || crate::mp4::strip_sei(&to))
                        .await
                    {
                        Ok(Ok(_)) => Ok(()),
                        // A configuration that cannot be read came with the
                        // upload, and another try reads it the same.
                        Ok(Err(e)) if e.kind() == std::io::ErrorKind::InvalidData => {
                            Err(format!("its decoder configuration: {e}"))
                        }
                        Ok(Err(e)) => Err(format!("{LOCAL}taking SEI out of the original: {e}")),
                        Err(e) => Err(format!("{LOCAL}taking SEI out of the original: {e}")),
                    };
                }
                // Out of time, another try would only run out again, and
                // trouble on this side is not the audio's.
                Err(e) if e == "stopped" || e.starts_with("timed out") || e.starts_with(LOCAL) => {
                    return Err(e);
                }
                Err(e) => {
                    tracing::info!(error = %e, audio_copy, "remuxing into MP4 failed");
                    failure = e;
                }
            }
        }
        Err(failure)
    }

    /// A copy every browser plays: H.264 at its own size, at most
    /// [`FULL_MAX`] long, 8-bit 4:2:0 SDR, at most 60 frames a second, with
    /// stereo AAC.
    pub async fn transcode(
        &self,
        container: Container,
        probe: &Probe,
        from: &Path,
        to: &Path,
        stop: &watch::Receiver<bool>,
        progress: &mut (dyn FnMut(f64) + Send),
    ) -> Result<(), String> {
        let mut args = self.ffmpeg_args();
        args.extend(self.threads());
        args.extend(Self::input(container).iter().map(Into::into));
        args.extend(["-i".into(), file(from)]);
        args.extend(probe.maps());
        let hdr = probe.hdr();
        let tonemap = hdr && self.zscale;
        // Without zimg, HDR is at least converted to BT.709's matrix and
        // labelled as SDR, rather than an 8-bit copy claiming to be HDR.
        let matrix = if hdr && !tonemap {
            ":out_color_matrix=bt709:out_range=tv"
        } else {
            ""
        };
        let (w, h) = probe.shown();
        // The frame rate is the file's word, held to what is made.
        let fps = probe.video.fps.clamp(1.0, 60.0);
        let f = shrink(w, h, fps);
        let mut chain = vec![format!(
            "scale=w='trunc(iw*{f:.6}/2)*2':h='trunc(ih*{f:.6}/2)*2'{matrix}"
        )];
        if tonemap {
            chain.push(TONEMAP.into());
        }
        chain.push("format=yuv420p".into());
        args.extend(["-vf".into(), chain.join(",").into()]);
        args.extend(
            [
                "-c:v",
                "libx264",
                "-preset",
                "medium",
                "-crf",
                CRF,
                // Half the preset's lookahead: at 4K the default holds
                // about 1.75 GB, this about 1.35, for no visible loss.
                "-rc-lookahead",
                "20",
                "-profile:v",
                "high",
                "-fpsmax",
                "60",
            ]
            .iter()
            .map(Into::into),
        );
        if hdr {
            args.extend(
                [
                    "-colorspace",
                    "bt709",
                    "-color_primaries",
                    "bt709",
                    "-color_trc",
                    "bt709",
                ]
                .iter()
                .map(Into::into),
            );
        }
        if let Some(audio) = &probe.audio {
            let copy = audio.codec == "aac" && audio.channels <= 2;
            let a: &[&str] = if copy {
                &["-c:a", "copy"]
            } else {
                &["-c:a", "aac", "-b:a", "160k", "-ac", "2"]
            };
            args.extend(a.iter().map(Into::into));
        }
        args.extend(self.threads());
        args.extend(["-progress", "pipe:1", "-nostats"].iter().map(Into::into));
        args.extend(probe.length());
        args.extend(clean_output().iter().map(Into::into));
        args.push(file(to));
        // Generous: twenty times the length for 1080p30 on two threads, as
        // tone mapping in floating point and decoding a fast frame rate run
        // well below real time; more for the pixels a second made (4K60 is
        // up to nine times as many) and for fewer threads.
        let made = f64::from(w) * f64::from(h) * f * f;
        let load = (made * fps / (1920.0 * 1080.0 * 30.0)).max(1.0)
            * (2.0 / f64::from(self.threads.max(1))).max(1.0);
        let limit =
            Duration::from_secs(600) + Duration::from_secs_f64(probe.duration * 20.0 * load);
        let mut each = |line: &str| {
            if let Some(us) = line
                .strip_prefix("out_time_us=")
                .and_then(|v| v.trim().parse::<i64>().ok())
            {
                progress(us.max(0) as f64 / 1e6);
            }
        };
        let sandbox = self.writes(from, to)?;
        self.run(
            &self.ffmpeg,
            args,
            &sandbox,
            limit,
            stop.clone(),
            Some(&mut each),
        )
        .await
        .map(drop)
    }

    /// Whether every frame of `path`, an MP4 this made, decodes: the video
    /// and its sound read to their end, with what a decoder would otherwise
    /// conceal treated as a failure. A remux keeps the upload's coded
    /// pictures as they came, and a probe reads only what its headers claim;
    /// this is what shows the pictures under them are pictures, at a small
    /// share of what converting them costs. `duration` is the video's, which
    /// the time limit allows for.
    ///
    /// ffmpeg's exit status is not enough: when a decoder thread fails
    /// part way, ffmpeg logs the error and still exits 0, whatever
    /// `-xerror` asks. So anything it says at `-v error` counts as a
    /// failure. A false alarm costs only a conversion, never the upload.
    pub async fn decodes(
        &self,
        path: &Path,
        duration: f64,
        stop: &watch::Receiver<bool>,
    ) -> Result<(), String> {
        let mut args = self.ffmpeg_args();
        args.extend(self.threads());
        args.extend(["-err_detect".into(), "explode".into()]);
        args.extend(Self::input(Container::Mp4).iter().map(Into::into));
        args.extend(["-i".into(), file(path)]);
        args.extend(
            [
                "-map", "0:v:0", "-map", "0:a?", "-xerror", "-f", "null", "-",
            ]
            .iter()
            .map(Into::into),
        );
        let limit = Duration::from_secs(300) + Duration::from_secs_f64(duration.max(0.0) * 4.0);
        let (_, errors) = self
            .run_logged(
                &self.ffmpeg,
                args,
                &Sandbox::reading(&[path]),
                limit,
                stop.clone(),
                None,
            )
            .await?;
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// A frame of `path`, an MP4 this made, as PNG: upright, since ffmpeg
    /// applies a video's rotation as it decodes.
    pub async fn frame(
        &self,
        path: &Path,
        at: f64,
        hdr: bool,
        stop: &watch::Receiver<bool>,
    ) -> Result<Vec<u8>, String> {
        let mut args = self.ffmpeg_args();
        args.extend(self.threads());
        args.extend(["-ss".into(), format!("{at:.3}").into()]);
        args.extend(Self::input(Container::Mp4).iter().map(Into::into));
        args.extend(["-i".into(), file(path)]);
        // A video kept in HDR gives pictures in SDR, as its converted copy
        // would, rather than ones that look washed out: brought down to the
        // largest picture made of it first, since tone mapping works in
        // floating point.
        if hdr && self.zscale {
            let max = crate::media::DISPLAY_MAX;
            args.extend([
                "-vf".into(),
                format!(
                    "scale=w='min({max},iw)':h='min({max},ih)':force_original_aspect_ratio=decrease,{TONEMAP},format=rgb24"
                )
                .into(),
            ]);
        }
        args.extend(
            [
                "-frames:v",
                "1",
                "-an",
                "-sn",
                "-dn",
                "-f",
                "image2pipe",
                "-c:v",
                "png",
                "pipe:1",
            ]
            .iter()
            .map(Into::into),
        );
        let png = self
            .run(
                &self.ffmpeg,
                args,
                &Sandbox::reading(&[path]),
                Duration::from_secs(120),
                stop.clone(),
                None,
            )
            .await?;
        if png.is_empty() {
            return Err("no frame came out".into());
        }
        Ok(png)
    }
}

/// `program` to run confined by `sandbox`, at a lower priority, and with
/// none of this process's environment but where to find programs: ffmpeg is
/// what parses untrusted files, and the worker's environment holds the
/// bucket's keys. Clearing it is not what keeps them from a run, though: a
/// process can read its parent's environment from `/proc` unless the parent
/// says otherwise, which the worker does, and the sandbox has no `/proc`.
fn command(program: &Path, sandbox: &Sandbox) -> std::io::Result<tokio::process::Command> {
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

/// `path` as ffmpeg's file protocol names it, so nothing in it reads as
/// another protocol.
fn file(path: &Path) -> OsString {
    let mut s = OsString::from("file:");
    s.push(path);
    s
}

/// An MP4 output without the source's metadata or chapters, its index at the
/// front so playback starts before the whole file arrives, and the same bytes
/// for the same input.
fn clean_output() -> [&'static str; 12] {
    [
        "-map_metadata",
        "-1",
        "-map_chapters",
        "-1",
        "-sn",
        "-dn",
        "-fflags",
        "+bitexact",
        "-movflags",
        "+faststart",
        "-f",
        "mp4",
    ]
}

/// A stream, as ffprobe reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub index: u32,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    /// Degrees the picture is turned for display, from the track's matrix.
    pub rotation: i32,
    pub pix_fmt: String,
    pub transfer: String,
    pub fps: f64,
    pub bitrate: u64,
    pub channels: u32,
}

/// What a video file holds: the streams dither keeps.
#[derive(Debug, Clone, PartialEq)]
pub struct Probe {
    pub duration: f64,
    pub bitrate: u64,
    pub video: Stream,
    pub audio: Option<Stream>,
}

#[derive(serde::Deserialize)]
struct RawProbe {
    #[serde(default)]
    streams: Vec<RawStream>,
    #[serde(default)]
    format: RawFormat,
}

#[derive(serde::Deserialize, Default)]
struct RawFormat {
    duration: Option<String>,
    bit_rate: Option<String>,
}

#[derive(serde::Deserialize)]
struct RawStream {
    index: u32,
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    pix_fmt: Option<String>,
    color_transfer: Option<String>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    bit_rate: Option<String>,
    channels: Option<u32>,
    duration: Option<String>,
    #[serde(default)]
    disposition: HashMap<String, i64>,
    #[serde(default)]
    side_data_list: Vec<HashMap<String, serde_json::Value>>,
}

/// `30000/1001` as a number; zero when it is not one.
fn rate(r: Option<&str>) -> f64 {
    let Some((n, d)) = r.and_then(|r| r.split_once('/')) else {
        return 0.0;
    };
    match (n.parse::<f64>(), d.parse::<f64>()) {
        (Ok(n), Ok(d)) if d > 0.0 => n / d,
        _ => 0.0,
    }
}

impl Probe {
    fn parse(json: &[u8]) -> Result<Self, String> {
        let raw: RawProbe =
            serde_json::from_slice(json).map_err(|e| format!("reading ffprobe's report: {e}"))?;
        let number = |s: &Option<String>| s.as_deref().and_then(|v| v.parse::<f64>().ok());
        let stream = |s: &RawStream| Stream {
            index: s.index,
            codec: s.codec_name.clone().unwrap_or_default(),
            width: s.width.unwrap_or_default(),
            height: s.height.unwrap_or_default(),
            rotation: s
                .side_data_list
                .iter()
                .find_map(|d| d.get("rotation").and_then(serde_json::Value::as_f64))
                .map_or(0, |r| r.round() as i32),
            pix_fmt: s.pix_fmt.clone().unwrap_or_default(),
            transfer: s.color_transfer.clone().unwrap_or_default(),
            fps: match rate(s.avg_frame_rate.as_deref()) {
                0.0 => rate(s.r_frame_rate.as_deref()),
                fps => fps,
            },
            bitrate: number(&s.bit_rate).unwrap_or_default() as u64,
            channels: s.channels.unwrap_or_default(),
        };
        // A cover picture in an MP4 is a video stream of one frame.
        let video = raw
            .streams
            .iter()
            .find(|s| {
                s.codec_type.as_deref() == Some("video")
                    && s.codec_name.is_some()
                    && s.disposition.get("attached_pic").copied().unwrap_or(0) == 0
                    && s.width.unwrap_or(0) > 0
            })
            .ok_or("it has no video in it")?;
        // The first sound ffmpeg may decode here: a track in a codec it may
        // not (spatial audio beside a stereo one) is passed over.
        let audio = raw.streams.iter().find(|s| {
            s.codec_type.as_deref() == Some("audio")
                && s.codec_name.as_deref().is_some_and(decodable)
        });
        let duration = number(&raw.format.duration)
            .or_else(|| number(&video.duration))
            .filter(|d| d.is_finite() && *d > 0.0)
            .unwrap_or(0.0);
        Ok(Self {
            duration,
            bitrate: number(&raw.format.bit_rate).unwrap_or_default() as u64,
            video: stream(video),
            audio: audio.map(stream),
        })
    }

    /// Width and height as shown, once the rotation is applied.
    pub fn shown(&self) -> (u32, u32) {
        let v = &self.video;
        if v.rotation.rem_euclid(180) == 90 {
            (v.height, v.width)
        } else {
            (v.width, v.height)
        }
    }

    /// PQ (HDR10, Dolby Vision's base layer) or HLG, as iPhones record.
    pub fn hdr(&self) -> bool {
        matches!(self.video.transfer.as_str(), "smpte2084" | "arib-std-b67")
    }

    /// Whether it is what a conversion would make: H.264, 8-bit 4:2:0, SDR,
    /// within [`FULL_MAX`] and level 5.2's frame and 60 frames a second, with
    /// stereo AAC or MP3 sound or none. Its bitrate is kept, however high.
    pub fn compatible(&self) -> bool {
        let v = &self.video;
        let (w, h) = self.shown();
        v.codec == "h264"
            && matches!(v.pix_fmt.as_str(), "yuv420p" | "yuvj420p")
            && !self.hdr()
            && v.fps <= 61.0
            && shrink(w, h, v.fps) >= 1.0
            && self
                .audio
                .as_ref()
                .is_none_or(|a| matches!(a.codec.as_str(), "aac" | "mp3") && a.channels <= 2)
    }

    /// Output held to the length the file declared, which the length limit
    /// and the time limit were judged by: a file whose index says ten
    /// seconds and whose samples run for hours is cut at ten.
    fn length(&self) -> [OsString; 2] {
        ["-t".into(), format!("{:.3}", self.duration + 1.0).into()]
    }

    /// The `-map`s for the streams kept.
    fn maps(&self) -> Vec<OsString> {
        let mut maps = vec!["-map".into(), format!("0:{}", self.video.index).into()];
        if let Some(a) = &self.audio {
            maps.extend(["-map".into(), format!("0:{}", a.index).into()]);
        }
        maps
    }
}

/// Seconds as a clock reads them: `0:42`, `1:02:03`.
pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::time::Instant;

    /// The tools, or `None` where ffmpeg is not installed, and the test
    /// returns early. CI sets `DITHER_REQUIRE_FFMPEG`, where a missing
    /// ffmpeg fails instead.
    pub async fn tools() -> Option<Tools> {
        let video = crate::config::Config::test(PathBuf::new()).video;
        let found = Tools::find(&video, None).await.expect("auto never fails");
        let required = std::env::var_os("DITHER_REQUIRE_FFMPEG").is_some();
        match &found {
            None => {
                assert!(!required, "ffmpeg and ffprobe are required here");
                eprintln!("skipped: no ffmpeg");
            }
            // The build the image ships must tone-map, or HDR plays grey.
            Some(tools) => assert!(
                !required || tools.zscale,
                "the shipped ffmpeg has no zscale"
            ),
        }
        found
    }

    /// A clip ffmpeg makes from its test sources: `args` between the inputs
    /// and the output.
    pub fn clip(dir: &Path, name: &str, seconds: u32, size: &str, args: &[&str]) -> PathBuf {
        let out = dir.join(name);
        let status = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size={size}:rate=30:duration={seconds}"))
            .args(["-f", "lavfi", "-i"])
            .arg(format!("sine=frequency=440:duration={seconds}"))
            .args(args)
            .arg(&out)
            .status()
            .expect("ffmpeg runs");
        assert!(status.success(), "making {name}");
        out
    }

    /// `path`, an MP4, written to `to` with pictures in the middle of it
    /// that are not pictures: its headers, and so its probe, as they were.
    pub fn spoiled(path: &Path, to: &Path) -> PathBuf {
        let mut bytes = std::fs::read(path).unwrap();
        let mdat = bytes.windows(4).position(|w| w == b"mdat").unwrap();
        let middle = mdat + (bytes.len() - mdat) / 2;
        bytes[middle..middle + 4096].fill(0xFF);
        std::fs::write(to, &bytes).unwrap();
        to.to_path_buf()
    }

    /// What ffprobe reports of `path`, whole: every tag, wherever it is.
    fn report(path: &Path) -> String {
        let out = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_format",
                "-show_streams",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .expect("ffprobe runs");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// An HEVC MOV as an iPhone records one: turned for portrait, with sound,
    /// a timecode track, and where it was taken in the container's metadata.
    pub fn phone_clip(dir: &Path) -> PathBuf {
        let raw = clip(
            dir,
            "raw.mov",
            2,
            "640x360",
            &[
                "-c:v",
                "libx265",
                "-x265-params",
                "log-level=error",
                "-tag:v",
                "hvc1",
                "-c:a",
                "aac",
            ],
        );
        let out = dir.join("phone.mov");
        let status = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-display_rotation:v:0", "90", "-i"])
            .arg(&raw)
            .args([
                "-c",
                "copy",
                "-metadata",
                "location=+51.5072-000.1276/",
                "-metadata",
                "com.apple.quicktime.location.ISO6709=+51.5072-000.1276+011.000/",
                "-metadata",
                "com.apple.quicktime.make=Apple",
                "-movflags",
                "use_metadata_tags",
                "-timecode",
                "01:00:00:00",
            ])
            .arg(&out)
            .status()
            .expect("ffmpeg runs");
        assert!(status.success());
        out
    }

    fn never() -> watch::Receiver<bool> {
        watch::channel(false).1
    }

    #[tokio::test]
    async fn a_probe_reads_the_shown_size_the_length_and_the_sound() {
        let Some(tools) = tools().await else { return };
        let dir = tempfile::tempdir().unwrap();
        let phone = phone_clip(dir.path());
        let probe = tools.probe(Container::Mp4, &phone).await.unwrap();
        assert_eq!(probe.video.codec, "hevc");
        assert_eq!(probe.video.rotation.rem_euclid(180), 90);
        assert_eq!(probe.shown(), (360, 640));
        assert!((probe.duration - 2.0).abs() < 0.2, "{}", probe.duration);
        assert_eq!(probe.audio.as_ref().map(|a| a.codec.as_str()), Some("aac"));
        assert!(!probe.compatible(), "HEVC plays in too few browsers");

        let plain = clip(
            dir.path(),
            "plain.mp4",
            1,
            "640x360",
            &["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"],
        );
        let probe = tools.probe(Container::Mp4, &plain).await.unwrap();
        assert!(probe.compatible(), "{probe:?}");

        // Told it is Matroska, ffmpeg does not go looking for what it is.
        assert!(tools.probe(Container::Matroska, &plain).await.is_err());
    }

    #[tokio::test]
    async fn the_original_keeps_its_streams_and_rotation_and_loses_where_it_was_taken() {
        let Some(tools) = tools().await else { return };
        let dir = tempfile::tempdir().unwrap();
        let phone = phone_clip(dir.path());
        assert!(
            report(&phone).contains("51.5072"),
            "the test clip carries a location"
        );
        let probe = tools.probe(Container::Mp4, &phone).await.unwrap();
        let out = dir.path().join("original.mp4");
        tools
            .remux(Container::Mp4, &probe, &phone, &out, 0, &never())
            .await
            .unwrap();
        let after = report(&out);
        for gone in ["51.5072", "ISO6709", "Apple", "timecode", "tmcd"] {
            assert!(!after.contains(gone), "{gone} survived: {after}");
        }
        let kept = tools.probe(Container::Mp4, &out).await.unwrap();
        assert_eq!(kept.shown(), (360, 640));
        assert_eq!(kept.video.codec, "hevc");
        assert!(kept.audio.is_some());
        // Safari plays HEVC in MP4 only tagged hvc1.
        assert!(after.contains("\"codec_tag_string\": \"hvc1\""), "{after}");
        // Inside the stream too: the encoder's SEI message, where a camera
        // writes its own, is gone with the rest.
        let contains = |path: &Path, what: &[u8]| {
            std::fs::read(path)
                .unwrap()
                .windows(what.len())
                .any(|w| w == what)
        };
        assert!(
            contains(&phone, b"x265 (build"),
            "the clip carries an SEI message"
        );
        assert!(!contains(&out, b"x265 (build"), "the SEI message survived");
        // And what is left still decodes.
        let png = tools.frame(&out, 1.0, false, &never()).await.unwrap();
        assert!(png.starts_with(b"\x89PNG"));
    }

    #[tokio::test]
    async fn an_h264_original_loses_its_sei_messages_and_still_plays() {
        let Some(tools) = tools().await else { return };
        let dir = tempfile::tempdir().unwrap();
        let raw = clip(
            dir.path(),
            "raw.mp4",
            2,
            "320x240",
            &["-c:v", "libx264", "-c:a", "aac"],
        );
        let bytes = std::fs::read(&raw).unwrap();
        assert!(
            bytes.windows(11).any(|w| w == b"x264 - core"),
            "x264 writes one"
        );
        let probe = tools.probe(Container::Mp4, &raw).await.unwrap();
        let out = dir.path().join("original.mp4");
        tools
            .remux(Container::Mp4, &probe, &raw, &out, 0, &never())
            .await
            .unwrap();
        let bytes = std::fs::read(&out).unwrap();
        assert!(
            !bytes.windows(11).any(|w| w == b"x264 - core"),
            "it survived"
        );
        // Still a video that decodes to its end.
        let png = tools.frame(&out, 1.5, false, &never()).await.unwrap();
        assert!(png.starts_with(b"\x89PNG"));
    }

    #[tokio::test]
    async fn a_kept_stream_that_does_not_decode_is_caught() {
        let Some(tools) = tools().await else { return };
        let dir = tempfile::tempdir().unwrap();
        let raw = clip(
            dir.path(),
            "raw.mp4",
            2,
            "320x240",
            &["-c:v", "libx264", "-c:a", "aac"],
        );
        let probe = tools.probe(Container::Mp4, &raw).await.unwrap();
        let out = dir.path().join("kept.mp4");
        tools
            .remux(Container::Mp4, &probe, &raw, &out, 0, &never())
            .await
            .unwrap();
        tools.decodes(&out, probe.duration, &never()).await.unwrap();

        // The same file with pictures that are not pictures: its headers,
        // and so its probe, as they were.
        let bad = spoiled(&out, &dir.path().join("bad.mp4"));
        assert!(
            tools
                .probe(Container::Mp4, &bad)
                .await
                .unwrap()
                .compatible()
        );
        let err = tools
            .decodes(&bad, probe.duration, &never())
            .await
            .unwrap_err();
        assert!(!err.starts_with(LOCAL), "the file's fault, not ours: {err}");
    }

    #[tokio::test]
    async fn a_run_reaches_neither_the_network_nor_other_files() {
        let Some(tools) = tools().await else { return };
        if !crate::sandbox::confines() {
            return;
        }
        let run = |args: &[&str]| {
            let args: Vec<OsString> = args.iter().map(Into::into).collect();
            let tools = tools.clone();
            async move {
                tools
                    .run(
                        &tools.ffprobe,
                        args,
                        &Sandbox::reading(&[]),
                        Duration::from_secs(30),
                        never(),
                        None,
                    )
                    .await
            }
        };
        // Its own whitelists aside: the kernel refuses the socket.
        let err = run(&["-v", "error", "http://127.0.0.1:9/"])
            .await
            .unwrap_err();
        assert!(err.contains("Operation not permitted"), "{err}");
        if crate::sandbox::landlock_abi().is_some() {
            let dir = tempfile::tempdir().unwrap();
            let other = clip(dir.path(), "other.mp4", 1, "64x64", &[]);
            let named = format!("file:{}", other.display());
            let err = run(&["-v", "error", &named]).await.unwrap_err();
            assert!(err.contains("Permission denied"), "{err}");
        }
    }

    #[tokio::test]
    async fn a_file_past_the_room_left_stops_the_run_as_this_sides_trouble() {
        let Some(tools) = tools().await else { return };
        if !crate::sandbox::confines() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = clip(dir.path(), "source.mp4", 2, "320x240", &[]);
        let out = dir.path().join("out.mkv");
        let args: Vec<OsString> = ["-v", "error", "-y", "-i"]
            .iter()
            .map(Into::into)
            .chain([file(&source), "-c".into(), "copy".into(), file(&out)])
            .collect();
        let err = tools
            .run(
                &tools.ffmpeg,
                args,
                &Sandbox::writing(&[&source], dir.path(), Some(1000)),
                Duration::from_secs(30),
                never(),
                None,
            )
            .await
            .unwrap_err();
        assert!(err.starts_with(LOCAL) && err.contains("no room"), "{err}");
    }

    #[tokio::test]
    async fn a_converted_copy_is_upright_h264_at_its_own_size() {
        let Some(tools) = tools().await else { return };
        let dir = tempfile::tempdir().unwrap();
        let phone = phone_clip(dir.path());
        let probe = tools.probe(Container::Mp4, &phone).await.unwrap();
        let out = dir.path().join("play.mp4");
        let mut seen = Vec::new();
        let mut report = |secs: f64| seen.push(secs);
        tools
            .transcode(Container::Mp4, &probe, &phone, &out, &never(), &mut report)
            .await
            .unwrap();
        assert!(seen.iter().any(|s| *s > 1.0), "{seen:?}");
        let play = tools.probe(Container::Mp4, &out).await.unwrap();
        assert_eq!(play.video.codec, "h264");
        assert_eq!(play.video.pix_fmt, "yuv420p");
        // Turned as it was made, so it needs no turning to show.
        assert_eq!((play.video.width, play.video.height), (360, 640));
        assert_eq!(play.video.rotation, 0);
        assert!(play.compatible(), "{play:?}");
        let png = tools.frame(&out, 0.5, false, &never()).await.unwrap();
        let frame = image::load_from_memory(&png).unwrap();
        assert_eq!((frame.width(), frame.height()), (360, 640));
    }

    #[tokio::test]
    async fn a_webm_is_converted_at_its_own_size() {
        let Some(tools) = tools().await else { return };
        let dir = tempfile::tempdir().unwrap();
        let webm = clip(
            dir.path(),
            "big.webm",
            1,
            "2560x1440",
            &[
                "-c:v",
                "libvpx-vp9",
                "-deadline",
                "realtime",
                "-cpu-used",
                "8",
                "-c:a",
                "libopus",
            ],
        );
        let probe = tools.probe(Container::Matroska, &webm).await.unwrap();
        assert!(!probe.compatible());
        let original = dir.path().join("original.mp4");
        assert!(fits_mp4(&probe.video.codec));
        tools
            .remux(Container::Matroska, &probe, &webm, &original, 0, &never())
            .await
            .expect("VP9 and Opus fit in MP4");
        let out = dir.path().join("play.mp4");
        tools
            .transcode(
                Container::Matroska,
                &probe,
                &webm,
                &out,
                &never(),
                &mut |_| {},
            )
            .await
            .unwrap();
        let play = tools.probe(Container::Mp4, &out).await.unwrap();
        // Converted at its own size: 1440p stays 1440p.
        assert_eq!((play.video.width, play.video.height), (2560, 1440));
        assert_eq!(play.audio.as_ref().unwrap().codec, "aac");
    }

    #[tokio::test]
    async fn hdr_is_tone_mapped_to_sdr_where_the_build_can() {
        let Some(tools) = tools().await else { return };
        if !tools.zscale {
            eprintln!("skipped: this ffmpeg has no zscale");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // HLG in BT.2020, 10-bit HEVC, as an iPhone records HDR.
        let hlg = clip(
            dir.path(),
            "hlg.mov",
            1,
            "640x360",
            &[
                "-c:v",
                "libx265",
                // Tagged in the stream itself: some builds' x265 ignores
                // ffmpeg's own colour options.
                "-x265-params",
                "log-level=error:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc",
                "-pix_fmt",
                "yuv420p10le",
                "-c:a",
                "aac",
            ],
        );
        let probe = tools.probe(Container::Mp4, &hlg).await.unwrap();
        assert!(probe.hdr(), "{probe:?}");
        let out = dir.path().join("play.mp4");
        tools
            .transcode(Container::Mp4, &probe, &hlg, &out, &never(), &mut |_| {})
            .await
            .unwrap();
        let play = tools.probe(Container::Mp4, &out).await.unwrap();
        assert_eq!(play.video.pix_fmt, "yuv420p");
        assert_eq!(play.video.transfer, "bt709");
        assert!(play.compatible(), "{play:?}");
    }

    #[tokio::test]
    async fn a_recording_that_states_no_length_is_measured_from_its_packets() {
        let Some(tools) = tools().await else { return };
        let dir = tempfile::tempdir().unwrap();
        // As a browser's MediaRecorder writes it: no duration in the header.
        let live = clip(
            dir.path(),
            "recorded.webm",
            3,
            "320x240",
            &[
                "-c:v",
                "libvpx",
                "-deadline",
                "realtime",
                "-c:a",
                "libopus",
                "-live",
                "1",
                "-f",
                "webm",
            ],
        );
        let probe = tools.probe(Container::Matroska, &live).await.unwrap();
        assert!((probe.duration - 3.0).abs() < 0.5, "{}", probe.duration);
    }

    #[tokio::test]
    async fn a_stop_ends_ffmpeg() {
        let Some(tools) = tools().await else { return };
        let dir = tempfile::tempdir().unwrap();
        let long = clip(
            dir.path(),
            "long.mp4",
            30,
            "1920x1080",
            &["-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac"],
        );
        let probe = tools.probe(Container::Mp4, &long).await.unwrap();
        let (stop, stopped) = watch::channel(false);
        let out = dir.path().join("play.mp4");
        let started = Instant::now();
        let mut report = |_| {
            let _ = stop.send(true);
        };
        let result = tools
            .transcode(Container::Mp4, &probe, &long, &out, &stopped, &mut report)
            .await;
        assert_eq!(result, Err("stopped".to_string()));
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn ffprobe_reports_parse_into_what_is_kept() {
        let json = br#"{
            "streams": [
                {"index": 0, "codec_type": "video", "codec_name": "mjpeg", "width": 300, "height": 300,
                 "disposition": {"attached_pic": 1}},
                {"index": 1, "codec_type": "video", "codec_name": "h264", "width": 1920, "height": 1080,
                 "pix_fmt": "yuv420p", "avg_frame_rate": "30000/1001", "bit_rate": "8000000",
                 "side_data_list": [{"side_data_type": "Display Matrix", "rotation": -90}]},
                {"index": 2, "codec_type": "data", "codec_name": "bin_data"},
                {"index": 3, "codec_type": "audio", "codec_name": "aac", "channels": 2}
            ],
            "format": {"duration": "12.5", "bit_rate": "8200000"}
        }"#;
        let p = Probe::parse(json).unwrap();
        assert_eq!(p.video.index, 1, "a cover picture is not the video");
        assert_eq!(p.shown(), (1080, 1920));
        assert!((p.video.fps - 29.97).abs() < 0.01);
        assert_eq!(p.audio.as_ref().unwrap().index, 3);
        assert!(p.compatible());
        let hdr = Probe {
            video: Stream {
                transfer: "arib-std-b67".into(),
                ..p.video.clone()
            },
            ..p.clone()
        };
        assert!(hdr.hdr() && !hdr.compatible());
        let fast = Probe {
            video: Stream {
                bitrate: 40_000_000,
                ..p.video.clone()
            },
            ..p.clone()
        };
        assert!(fast.compatible(), "a camera's bitrate is kept as it is");
        let huge = Probe {
            video: Stream {
                width: 7680,
                height: 4320,
                ..p.video.clone()
            },
            ..p.clone()
        };
        assert!(!huge.compatible(), "8K H.264 plays almost nowhere");
        let square = Probe {
            video: Stream {
                width: 4000,
                height: 3000,
                ..p.video.clone()
            },
            ..p.clone()
        };
        assert!(!square.compatible(), "4000×3000 is beyond level 5.2");
    }

    #[test]
    fn a_conversion_fits_level_5_2() {
        assert_eq!(shrink(1920, 1080, 60.0), 1.0);
        assert_eq!(shrink(3840, 2160, 60.0), 1.0);
        assert_eq!(shrink(4096, 2160, 60.0), 1.0);
        assert_eq!(shrink(2160, 3840, 30.0), 1.0, "4K, upright");
        assert_eq!(shrink(4096, 2304, 30.0), 1.0);
        for (w, h, fps) in [
            (7680, 4320, 30.0),
            (4000, 3000, 30.0),
            (4000, 3000, 60.0),
            (4096, 2304, 60.0),
            (4096, 4096, 30.0),
            (8192, 1080, 30.0),
        ] {
            let f = shrink(w, h, fps);
            assert!(f < 1.0, "{w}×{h}@{fps}");
            let (tw, th) = (
                (f64::from(w) * f / 2.0).trunc() * 2.0,
                (f64::from(h) * f / 2.0).trunc() * 2.0,
            );
            let frame = MAX_MACROBLOCKS.min(MAX_MACROBLOCK_RATE / fps);
            assert!(tw.max(th) <= f64::from(FULL_MAX), "{w}×{h} → {tw}×{th}");
            assert!(macroblocks(tw, th) <= frame, "{w}×{h}@{fps} → {tw}×{th}");
            assert!(
                macroblocks(tw, th) > frame * 0.9 || tw.max(th) > 3900.0,
                "{w}×{h}@{fps} → {tw}×{th} is needlessly small"
            );
        }
        assert_eq!(
            Probe::parse(br#"{"streams": [{"index": 0, "codec_type": "audio", "codec_name": "aac"}], "format": {"duration": "3"}}"#),
            Err("it has no video in it".into())
        );
        // No length stated: left for the packets to tell.
        let unstated = Probe::parse(br#"{"streams": [{"index": 0, "codec_type": "video", "codec_name": "vp9", "width": 8, "height": 8}], "format": {}}"#).unwrap();
        assert_eq!(unstated.duration, 0.0);
    }

    #[tokio::test]
    async fn ffmpeg_sees_none_of_the_environment() {
        // Cargo gives a test this; it stands in for the secrets a pod has.
        assert!(std::env::var_os("CARGO_PKG_NAME").is_some());
        let env = crate::sandbox::locate(Path::new("env")).unwrap();
        let out = command(&env, &Sandbox::reading(&[]))
            .unwrap()
            .output()
            .await
            .unwrap();
        let seen = String::from_utf8_lossy(&out.stdout);
        assert!(!seen.contains("CARGO_PKG_NAME"), "{seen}");
        assert!(seen.contains("PATH="), "{seen}");
    }

    #[test]
    fn lengths_read_as_a_clock() {
        assert_eq!(clock(0.4), "0:00");
        assert_eq!(clock(42.0), "0:42");
        assert_eq!(clock(62.6), "1:03");
        assert_eq!(clock(3723.0), "1:02:03");
    }
}
