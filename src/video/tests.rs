use super::probe::Stream;
use super::run::command;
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

/// A phone's HEIC is a grid of tiles and is turned by its container, neither
/// of which every ffmpeg undoes. This one is stored as red and green over blue
/// and white, to be shown a quarter turn clockwise.
#[tokio::test]
async fn a_tiled_heic_comes_out_whole_and_upright() {
    let Some(tools) = tools().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tiles.heic");
    std::fs::write(&path, include_bytes!("tests/tiles.heic")).unwrap();
    let png = dir.path().join("still.png");
    tools.still(&path, &png, &never()).await.unwrap();
    let shown = image::open(&png).unwrap().to_rgb8();
    assert_eq!(shown.dimensions(), (1280, 1024));
    // A corner's channels, each as whether it is bright.
    let corner = |x: u32, y: u32| shown.get_pixel(x, y).0.map(|c| c > 127);
    assert_eq!(corner(100, 100), [false, false, true], "blue");
    assert_eq!(corner(1180, 100), [true, false, false], "red");
    assert_eq!(corner(100, 924), [true, true, true], "white");
    assert_eq!(corner(1180, 924), [false, true, false], "green");
}

/// A camera's HEIC can come to more as a PNG than what ffmpeg says to a pipe is
/// held to.
#[tokio::test]
async fn a_large_still_comes_out_whole() {
    let Some(tools) = tools().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let noise = "noise=alls=100,format=yuv422p10le";
    let one = ["-an", "-frames:v", "1", "-vf", noise, "-c:v", "prores_ks"];
    let path = clip(dir.path(), "large.mov", 1, "4096x4096", &one);
    let png = dir.path().join("still.png");
    tools.still(&path, &png, &never()).await.unwrap();
    assert!(std::fs::metadata(&png).unwrap().len() > 64 << 20);
    let bytes = std::fs::read(&png).unwrap();
    assert!(bytes.ends_with(b"IEND\xae\x42\x60\x82"));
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
