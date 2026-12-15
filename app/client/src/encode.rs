//! What is done to a file here before it is sent.
//!
//! dither's worker converts any video that is not already H.264, 8-bit and
//! SDR within level 5.2, and refuses HEIC and AVIF photos outright. A
//! machine with ffmpeg can do both here instead: a video is converted with
//! the worker's own recipe (`src/video.rs` on the server: x264 at CRF 18,
//! scaled by the same rule, HDR tone-mapped the same way), so the worker
//! finds it compatible and only remuxes it; a HEIC or AVIF photo becomes a
//! JPEG. What the server keeps is then what it would have made itself, from
//! a faster machine.
//!
//! Nothing here is trusted by the server: it still probes, strips and checks
//! every file as it would one from a browser.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use serde::Deserialize;

use crate::Stop;

/// What a file is, from its first bytes. Its name is not asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sniffed {
    /// JPEG, PNG, GIF or WebP: dither takes these as they are.
    Picture,
    /// HEIC or AVIF: dither refuses these, so they are converted here.
    Heif,
    /// A video in MP4, QuickTime or Matroska (WebM).
    Video(Container),
    /// Anything else: sent as it is, for the server to say why it refuses.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    Mp4,
    Matroska,
}

impl Container {
    fn format(self) -> &'static str {
        match self {
            Self::Mp4 => "mov",
            Self::Matroska => "matroska",
        }
    }
}

const HEIF_BRANDS: [&[u8; 4]; 9] = [
    b"avif", b"avis", b"heic", b"heix", b"hevc", b"heim", b"heis", b"mif1", b"msf1",
];

/// What `head`, a file's first bytes, is: dither's own `sanitize::sniff` and
/// `sniff_video`, the same signatures in the same order.
pub fn sniff(head: &[u8]) -> Sniffed {
    if head.starts_with(&[0xFF, 0xD8, 0xFF])
        || head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || (head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP")
    {
        return Sniffed::Picture;
    }
    if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Sniffed::Video(Container::Matroska);
    }
    let Some(atom) = head.get(4..8) else {
        return Sniffed::Other;
    };
    if atom == b"ftyp" {
        return match head.get(8..12) {
            Some(brand) if HEIF_BRANDS.iter().any(|b| b.as_slice() == brand) => Sniffed::Heif,
            Some(_) => Sniffed::Video(Container::Mp4),
            None => Sniffed::Other,
        };
    }
    if matches!(
        atom,
        b"moov" | b"mdat" | b"wide" | b"free" | b"skip" | b"pnot"
    ) {
        return Sniffed::Video(Container::Mp4);
    }
    Sniffed::Other
}

/// The first bytes of `path`, enough to sniff.
pub fn head(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(32);
    std::fs::File::open(path)?.take(32).read_to_end(&mut head)?;
    Ok(head)
}

// The worker's recipe, value for value (`src/video.rs`).

/// The longest side H.264 is kept at.
const FULL_MAX: u32 = 4096;
/// H.264 level 5.2: macroblocks in a frame, and in a second.
const MAX_MACROBLOCKS: f64 = 36_864.0;
const MAX_MACROBLOCK_RATE: f64 = 2_073_600.0;
const CRF: &str = "18";
const TONEMAP: &str = "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,\
     tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv";
/// The audio codecs the worker keeps a stream of: the rest it skips over.
const DECODABLE_AUDIO: &str = "aac,mp3,mp3float,opus,libopus,vorbis,flac,alac,pcm_s16le,\
     pcm_s16be,pcm_s24le,pcm_s24be,pcm_f32le,ac3,eac3";

fn macroblocks(w: f64, h: f64) -> f64 {
    (w / 16.0).ceil() * (h / 16.0).ceil()
}

/// What a video `w`×`h` at `fps` is scaled by: 1 when it fits within
/// [`FULL_MAX`] and level 5.2, otherwise as large as fits.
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

/// A stream, as ffprobe reports it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stream {
    pub index: u32,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub rotation: i32,
    pub pix_fmt: String,
    pub transfer: String,
    pub fps: f64,
    pub channels: u32,
}

/// What a video holds: the streams the worker keeps.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Probe {
    pub duration: f64,
    pub video: Stream,
    pub audio: Option<Stream>,
}

#[derive(Deserialize)]
struct RawProbe {
    #[serde(default)]
    streams: Vec<RawStream>,
    #[serde(default)]
    format: RawFormat,
}

#[derive(Deserialize, Default)]
struct RawFormat {
    duration: Option<String>,
}

#[derive(Deserialize)]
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
    channels: Option<u32>,
    duration: Option<String>,
    #[serde(default)]
    disposition: HashMap<String, i64>,
    #[serde(default)]
    side_data_list: Vec<HashMap<String, serde_json::Value>>,
}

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
    /// ffprobe's JSON, read as the worker reads it: the first video stream
    /// that is not a cover picture, the first audio it may decode.
    pub fn parse(json: &[u8]) -> Result<Self, String> {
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
            channels: s.channels.unwrap_or_default(),
        };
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
        let audio = raw.streams.iter().find(|s| {
            s.codec_type.as_deref() == Some("audio")
                && s.codec_name
                    .as_deref()
                    .is_some_and(|c| DECODABLE_AUDIO.split(',').any(|d| d == c))
        });
        let duration = number(&raw.format.duration)
            .or_else(|| number(&video.duration))
            .filter(|d| d.is_finite() && *d > 0.0)
            .unwrap_or(0.0);
        Ok(Self {
            duration,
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

    pub fn hdr(&self) -> bool {
        matches!(self.video.transfer.as_str(), "smpte2084" | "arib-std-b67")
    }

    /// Whether the worker would keep it as it is: the worker's own test.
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
}

/// ffmpeg and ffprobe, found once.
#[derive(Debug, Clone)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    /// Whether this ffmpeg can tone-map HDR (zimg's `zscale`, `tonemap`).
    pub tonemap: bool,
}

/// Where a program called `name` is: `given` when it names a file, else
/// the first on `PATH` or where Homebrew and MacPorts put them, since an app
/// opened from the Dock or Finder is not given a shell's `PATH`.
pub fn locate(name: &str, given: Option<&Path>) -> Option<PathBuf> {
    if let Some(given) = given {
        return given.is_file().then(|| given.to_path_buf());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(
            [
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/opt/local/bin",
                "/usr/bin",
            ]
            .map(PathBuf::from),
        )
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// A program's output, or why it could not be run.
fn output(program: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("running {}: {e}", program.display()))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(last_line(&said, &out.status.to_string()));
    }
    Ok(out.stdout)
}

fn last_line(said: &str, otherwise: &str) -> String {
    said.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(otherwise)
        .to_string()
}

impl Tools {
    /// ffmpeg and ffprobe at the paths given, or found ([`locate`]), and
    /// able to encode as the worker does; why not otherwise.
    pub fn find(ffmpeg: Option<&Path>, ffprobe: Option<&Path>) -> Result<Self, String> {
        let ffmpeg = locate("ffmpeg", ffmpeg).ok_or("ffmpeg isn't installed")?;
        let ffprobe = locate("ffprobe", ffprobe).ok_or("ffprobe isn't installed")?;
        let encoders =
            String::from_utf8_lossy(&output(&ffmpeg, &["-hide_banner", "-encoders"])?).into_owned();
        for needed in ["libx264", "aac"] {
            if !encoders.split_whitespace().any(|w| w == needed) {
                return Err(format!("this ffmpeg has no {needed} encoder"));
            }
        }
        let filters =
            String::from_utf8_lossy(&output(&ffmpeg, &["-hide_banner", "-filters"])?).into_owned();
        let has = |name: &str| {
            filters
                .lines()
                .any(|l| l.split_whitespace().nth(1) == Some(name))
        };
        Ok(Self {
            tonemap: has("zscale") && has("tonemap"),
            ffmpeg,
            ffprobe,
        })
    }

    pub fn probe(&self, container: Container, path: &Path) -> Result<Probe, String> {
        let path = path
            .to_str()
            .ok_or("its path isn't text ffmpeg can be given")?;
        let out = output(
            &self.ffprobe,
            &[
                "-hide_banner",
                "-v",
                "error",
                "-f",
                container.format(),
                "-show_format",
                "-show_streams",
                "-of",
                "json",
                path,
            ],
        )?;
        Probe::parse(&out)
    }

    /// The arguments converting `from` to `to` as the worker would.
    pub fn transcode_args(
        &self,
        container: Container,
        probe: &Probe,
        from: &Path,
        to: &Path,
    ) -> Vec<OsString> {
        let mut args: Vec<OsString> = ["-nostdin", "-hide_banner", "-v", "error", "-y", "-f"]
            .iter()
            .map(Into::into)
            .collect();
        args.push(container.format().into());
        args.extend(["-i".into(), from.as_os_str().to_owned()]);
        args.extend(["-map".into(), format!("0:{}", probe.video.index).into()]);
        if let Some(a) = &probe.audio {
            args.extend(["-map".into(), format!("0:{}", a.index).into()]);
        }
        let hdr = probe.hdr();
        let tonemap = hdr && self.tonemap;
        let matrix = if hdr && !tonemap {
            ":out_color_matrix=bt709:out_range=tv"
        } else {
            ""
        };
        let (w, h) = probe.shown();
        let f = shrink(w, h, probe.video.fps.clamp(1.0, 60.0));
        let mut chain = vec![format!(
            "scale=w='trunc(iw*{f:.6}/2)*2':h='trunc(ih*{f:.6}/2)*2'{matrix}"
        )];
        if tonemap {
            chain.push(TONEMAP.into());
        }
        chain.push("format=yuv420p".into());
        args.extend(["-vf".into(), chain.join(",").into()]);
        let encode = [
            "-c:v",
            "libx264",
            "-preset",
            "medium",
            "-crf",
            CRF,
            "-rc-lookahead",
            "20",
            "-profile:v",
            "high",
            "-fpsmax",
            "60",
        ];
        args.extend(encode.iter().map(Into::into));
        if hdr {
            let sdr = [
                "-colorspace",
                "bt709",
                "-color_primaries",
                "bt709",
                "-color_trc",
                "bt709",
            ];
            args.extend(sdr.iter().map(Into::into));
        }
        if let Some(audio) = &probe.audio {
            let a: &[&str] = if audio.codec == "aac" && audio.channels <= 2 {
                &["-c:a", "copy"]
            } else {
                &["-c:a", "aac", "-b:a", "160k", "-ac", "2"]
            };
            args.extend(a.iter().map(Into::into));
        }
        args.extend(["-progress", "pipe:1", "-nostats"].iter().map(Into::into));
        if probe.duration > 0.0 {
            args.extend(["-t".into(), format!("{:.3}", probe.duration + 1.0).into()]);
        }
        // The server strips all of this again; it need not cross the network.
        let clean = [
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-sn",
            "-dn",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ];
        args.extend(clean.iter().map(Into::into));
        args.push(to.as_os_str().to_owned());
        args
    }

    /// Convert `from` to `to`, telling `progress` the share done (0 to 1)
    /// as ffmpeg reports it. A stop kills ffmpeg and leaves no file.
    pub fn transcode(
        &self,
        container: Container,
        probe: &Probe,
        from: &Path,
        to: &Path,
        stop: &Stop,
        progress: &mut dyn FnMut(f64),
    ) -> Result<(), String> {
        let args = self.transcode_args(container, probe, from, to);
        let result = run(&self.ffmpeg, &args, stop, &mut |line| {
            if let Some(us) = line
                .strip_prefix("out_time_us=")
                .and_then(|v| v.trim().parse::<i64>().ok())
                && probe.duration > 0.0
            {
                progress((us.max(0) as f64 / 1e6 / probe.duration).clamp(0.0, 1.0));
            }
        });
        if result.is_err() {
            let _ = std::fs::remove_file(to);
        }
        result
    }
}

/// Run `program`, handing each line of its output to `each`, until it ends
/// or `stop` kills it. Its error output is kept for the reason it failed.
fn run(
    program: &Path,
    args: &[OsString],
    stop: &Stop,
    each: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("running {}: {e}", program.display()))?;
    let stdout = child.stdout.take().ok_or("ffmpeg's output went nowhere")?;
    let mut stderr = child.stderr.take().ok_or("ffmpeg's errors went nowhere")?;
    // Read apart from the output, so neither pipe fills and blocks it.
    let said = std::thread::spawn(move || {
        let mut said = String::new();
        let _ = stderr.read_to_string(&mut said);
        said
    });
    let child = Arc::new(Mutex::new(child));
    let _kill = {
        let child = child.clone();
        stop.on_stop(move || {
            let _ = child.lock().unwrap_or_else(|e| e.into_inner()).kill();
        })
    };
    // Read without holding the child, so a stop can kill it meanwhile; the
    // output ends when the process does.
    for line in BufReader::new(stdout).lines() {
        match line {
            Ok(line) => each(&line),
            Err(_) => break,
        }
    }
    let status = child
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .wait()
        .map_err(|e| e.to_string())?;
    let said = said.join().unwrap_or_default();
    if stop.stopped() {
        return Err("stopped".into());
    }
    if !status.success() {
        return Err(last_line(&said, &format!("ffmpeg {status}")));
    }
    Ok(())
}

/// A HEIC or AVIF photo as a JPEG at `to`: with the system's own converter
/// on macOS (`sips`, which reads every HEIC an iPhone writes), else
/// libheif's `heif-convert`, else ffmpeg's. Its orientation and the rest of
/// its metadata travel with it, for the server to apply and strip.
pub fn heif_to_jpeg(from: &Path, to: &Path, tools: Option<&Tools>) -> Result<(), String> {
    let (from_s, to_s) = (
        from.to_str().ok_or("its path isn't text")?,
        to.to_str().ok_or("its path isn't text")?,
    );
    let mut tried = Vec::new();
    #[cfg(target_os = "ios")]
    match crate::imageio::to_jpeg(from, to) {
        Ok(()) => return Ok(()),
        Err(e) => tried.push(e),
    }
    if let Some(sips) = locate("sips", None) {
        match output(
            &sips,
            &[
                "-s",
                "format",
                "jpeg",
                "-s",
                "formatOptions",
                "92",
                from_s,
                "--out",
                to_s,
            ],
        ) {
            Ok(_) if to.is_file() => return Ok(()),
            Ok(_) => tried.push("sips wrote nothing".to_string()),
            Err(e) => tried.push(e),
        }
    }
    if let Some(convert) = locate("heif-convert", None) {
        match output(&convert, &["-q", "92", from_s, to_s]) {
            Ok(_) if to.is_file() => return Ok(()),
            Ok(_) => tried.push("heif-convert wrote nothing".to_string()),
            Err(e) => tried.push(e),
        }
    }
    if let Some(tools) = tools {
        match output(
            &tools.ffmpeg,
            &[
                "-nostdin",
                "-hide_banner",
                "-v",
                "error",
                "-y",
                "-i",
                from_s,
                "-frames:v",
                "1",
                "-q:v",
                "2",
                "-f",
                "image2",
                "-c:v",
                "mjpeg",
                to_s,
            ],
        ) {
            Ok(_) if to.is_file() => return Ok(()),
            Ok(_) => tried.push("ffmpeg wrote nothing".to_string()),
            Err(e) => tried.push(e),
        }
    }
    let _ = std::fs::remove_file(to);
    Err(match tried.last() {
        Some(why) => format!("it couldn't be made a JPEG here: {why}"),
        None => "nothing here converts HEIC: install ffmpeg or libheif".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ftyp(brand: &[u8; 4]) -> Vec<u8> {
        [b"\0\0\0\x18ftyp".as_slice(), brand, b"\0\0\0\0"].concat()
    }

    #[test]
    fn files_are_sniffed_as_dither_sniffs_them() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Sniffed::Picture);
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n...."), Sniffed::Picture);
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Sniffed::Picture);
        for brand in [b"heic", b"avif", b"mif1"] {
            assert_eq!(sniff(&ftyp(brand)), Sniffed::Heif, "{brand:?}");
        }
        for brand in [b"isom", b"qt  ", b"mp42"] {
            assert_eq!(
                sniff(&ftyp(brand)),
                Sniffed::Video(Container::Mp4),
                "{brand:?}"
            );
        }
        assert_eq!(
            sniff(&[0x1A, 0x45, 0xDF, 0xA3, 1]),
            Sniffed::Video(Container::Matroska)
        );
        assert_eq!(sniff(b"\0\0\0\x08wide...."), Sniffed::Video(Container::Mp4));
        assert_eq!(sniff(b"<svg"), Sniffed::Other);
        assert_eq!(sniff(b""), Sniffed::Other);
    }

    #[test]
    fn a_conversion_fits_level_5_2_as_the_workers_do() {
        assert_eq!(shrink(1920, 1080, 30.0), 1.0);
        assert_eq!(shrink(3840, 2160, 60.0), 1.0);
        let f = shrink(5760, 3240, 30.0);
        assert!(f < 1.0 && 5760.0 * f <= 4096.0);
        let f = shrink(4032, 3024, 30.0);
        assert!(macroblocks(4032.0 * f, 3024.0 * f) <= MAX_MACROBLOCKS);
    }

    fn iphone() -> Probe {
        Probe::parse(
            br#"{"streams":[
                {"index":0,"codec_type":"video","codec_name":"hevc","width":3840,"height":2160,
                 "pix_fmt":"yuv420p10le","color_transfer":"arib-std-b67","avg_frame_rate":"30/1",
                 "side_data_list":[{"rotation":-90}]},
                {"index":1,"codec_type":"audio","codec_name":"aac","channels":2},
                {"index":2,"codec_type":"video","codec_name":"mjpeg","width":320,"height":240,
                 "disposition":{"attached_pic":1}}],
              "format":{"duration":"12.5"}}"#,
        )
        .unwrap()
    }

    #[test]
    fn a_probe_reads_as_the_workers_does() {
        let p = iphone();
        assert_eq!(p.duration, 12.5);
        assert_eq!(p.shown(), (2160, 3840));
        assert!(p.hdr() && !p.compatible());
        assert_eq!(p.audio.as_ref().unwrap().index, 1);
        let plain = Probe::parse(
            br#"{"streams":[{"index":0,"codec_type":"video","codec_name":"h264","width":1920,
                "height":1080,"pix_fmt":"yuv420p","avg_frame_rate":"30000/1001"}],
              "format":{}}"#,
        )
        .unwrap();
        assert!(plain.compatible() && plain.audio.is_none() && plain.duration == 0.0);
        assert!(Probe::parse(br#"{"streams":[]}"#).is_err());
    }

    #[test]
    fn a_conversion_is_the_workers_recipe() {
        let tools = Tools {
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
            tonemap: true,
        };
        let args: Vec<String> = tools
            .transcode_args(
                Container::Mp4,
                &iphone(),
                Path::new("in.mov"),
                Path::new("out.mp4"),
            )
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        let line = args.join(" ");
        assert!(line.contains("-map 0:0 -map 0:1"));
        assert!(line.contains("scale=w='trunc(iw*1.000000/2)*2'"));
        assert!(line.contains(TONEMAP));
        assert!(line.contains("-c:v libx264 -preset medium -crf 18"));
        assert!(line.contains("-color_trc bt709"));
        assert!(line.contains("-c:a copy"));
        assert!(line.contains("-t 13.500"));
        assert!(line.ends_with("-f mp4 out.mp4"));
    }

    /// Converts a generated clip when this machine has ffmpeg with x264.
    #[test]
    fn a_converted_video_is_one_the_worker_keeps() {
        let Ok(tools) = Tools::find(None, None) else {
            eprintln!("no usable ffmpeg here: skipped");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("in.mkv");
        let made = Command::new(&tools.ffmpeg)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x240:rate=25:duration=2",
            ])
            .args(["-f", "lavfi", "-i", "sine=duration=2", "-ac", "6"])
            .args([
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv444p",
                "-c:a",
                "flac",
                "-shortest",
            ])
            .arg(&from)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("couldn't make a clip here: skipped");
            return;
        }
        let probe = tools.probe(Container::Matroska, &from).unwrap();
        assert!(!probe.compatible());
        let to = dir.path().join("out.mp4");
        let mut last = 0.0;
        tools
            .transcode(
                Container::Matroska,
                &probe,
                &from,
                &to,
                &Stop::new(),
                &mut |p| last = p,
            )
            .unwrap();
        assert!(last > 0.5);
        let out = tools.probe(Container::Mp4, &to).unwrap();
        assert!(out.compatible(), "{out:?}");

        // A stop ends it and leaves nothing behind.
        let stop = Stop::new();
        stop.stop();
        let again = dir.path().join("again.mp4");
        assert!(
            tools
                .transcode(
                    Container::Matroska,
                    &probe,
                    &from,
                    &again,
                    &stop,
                    &mut |_| {}
                )
                .is_err()
        );
        assert!(!again.exists());
    }
}
