//! What ffprobe says of a video.

use std::collections::HashMap;
use std::ffi::OsString;

use super::{decodable, shrink};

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
    /// What the container says of the video: when, where and with what it was
    /// recorded.
    pub tags: HashMap<String, String>,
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
    #[serde(default)]
    tags: HashMap<String, String>,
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
    pub(super) fn parse(json: &[u8]) -> Result<Self, String> {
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
            tags: raw.format.tags,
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
    pub(super) fn length(&self) -> [OsString; 2] {
        ["-t".into(), format!("{:.3}", self.duration + 1.0).into()]
    }

    /// The `-map`s for the streams kept.
    pub(super) fn maps(&self) -> Vec<OsString> {
        let mut maps = vec!["-map".into(), format!("0:{}", self.video.index).into()];
        if let Some(a) = &self.audio {
            maps.extend(["-map".into(), format!("0:{}", a.index).into()]);
        }
        maps
    }
}
