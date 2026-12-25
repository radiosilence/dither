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

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::watch;

use crate::sandbox::Sandbox;
use crate::sanitize::Container;

mod probe;
mod run;

pub use probe::Probe;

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

impl Tools {
    /// The picture in `from`, a HEIC or an AVIF, as the PNG `to`: put together
    /// from its tiles, upright, and with its colour profile, all of which
    /// ffmpeg does of itself. A file, since a large one's runs to hundreds of
    /// megabytes.
    pub async fn still(
        &self,
        from: &Path,
        to: &Path,
        stop: &watch::Receiver<bool>,
    ) -> Result<(), String> {
        let mut args = self.ffmpeg_args();
        args.extend(self.threads());
        args.extend(Self::input(Container::Mp4).iter().map(Into::into));
        args.extend(["-i".into(), file(from)]);
        // `image2pipe` writes one file as it is named, where `image2` reads
        // its name as a pattern.
        args.extend(
            [
                "-map_metadata",
                "-1",
                "-frames:v",
                "1",
                "-f",
                "image2pipe",
                "-c:v",
                "png",
            ]
            .iter()
            .map(Into::into),
        );
        args.push(file(to));
        let limit = Duration::from_secs(120);
        let sandbox = self.writes(from, to)?;
        self.run(&self.ffmpeg, args, &sandbox, limit, stop.clone(), None)
            .await?;
        match tokio::fs::metadata(to).await {
            Ok(png) if png.len() > 0 => Ok(()),
            _ => Err("no picture came out".into()),
        }
    }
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
pub mod tests;
