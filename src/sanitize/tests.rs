use super::*;
use image::{ImageDecoder, ImageEncoder, ImageReader};
use std::io::Cursor;

fn decode(bytes: &[u8]) -> image::DynamicImage {
    image::load_from_memory(bytes).expect("decodes")
}

fn orientation(bytes: &[u8]) -> image::metadata::Orientation {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .unwrap()
        .into_decoder()
        .unwrap();
    decoder.orientation().unwrap()
}

fn gradient(w: u32, h: u32) -> image::RgbImage {
    image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x * 16) as u8, (y * 16) as u8, 128])
    })
}

/// EXIF in the shape a phone writes it: little-endian, IFD0 holding the
/// orientation and a description standing in for GPS coordinates.
fn phone_exif(orientation: u16, secret: &str) -> Vec<u8> {
    let mut t = Vec::new();
    t.extend_from_slice(b"II*\0");
    t.extend_from_slice(&8u32.to_le_bytes());
    t.extend_from_slice(&2u16.to_le_bytes());
    // ImageDescription, ASCII, pointing past the IFD.
    let text_at = 8 + 2 + 2 * 12 + 4;
    t.extend_from_slice(&0x010Eu16.to_le_bytes());
    t.extend_from_slice(&2u16.to_le_bytes());
    t.extend_from_slice(&((secret.len() + 1) as u32).to_le_bytes());
    t.extend_from_slice(&(text_at as u32).to_le_bytes());
    t.extend_from_slice(&0x0112u16.to_le_bytes());
    t.extend_from_slice(&3u16.to_le_bytes());
    t.extend_from_slice(&1u32.to_le_bytes());
    t.extend_from_slice(&orientation.to_le_bytes());
    t.extend_from_slice(&[0, 0]);
    t.extend_from_slice(&0u32.to_le_bytes());
    t.extend_from_slice(secret.as_bytes());
    t.push(0);
    t
}

fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
    let mut s = vec![0xFF, marker];
    s.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    s.extend_from_slice(payload);
    s
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn plain_jpeg() -> Vec<u8> {
    let mut jpeg = Vec::new();
    let img = gradient(16, 8);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
        .write_image(img.as_raw(), 16, 8, image::ExtendedColorType::Rgb8)
        .unwrap();
    jpeg
}

/// A JPEG dressed as a phone's: EXIF with a location and the orientation,
/// XMP, IPTC, a comment, an ICC profile, and a second image after the end.
fn phone_jpeg(orientation: u16) -> Vec<u8> {
    let plain = plain_jpeg();
    let mut exif = b"Exif\0\0".to_vec();
    exif.extend(phone_exif(orientation, "GPS 51.5072N 0.1276W secret"));
    let mut out = vec![0xFF, 0xD8];
    out.extend(segment(0xE1, &exif));
    out.extend(segment(
        0xE1,
        b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta>secret</x:xmpmeta>",
    ));
    out.extend(segment(0xED, b"Photoshop 3.0\0secret IPTC"));
    out.extend(segment(0xFE, b"a secret comment"));
    out.extend(segment(0xE2, b"MPF\0secret multi-picture index"));
    out.extend(segment(0xE2, b"ICC_PROFILE\0\x01\x01not really a profile"));
    // The encoder's own segments, after its SOI.
    out.extend_from_slice(&plain[2..]);
    out.extend_from_slice(b"\xFF\xD8secret second image\xFF\xD9");
    out
}

#[test]
fn sniffs_by_signature_and_says_why_it_refuses() {
    assert_eq!(sniff(&plain_jpeg()), Ok(Source::Jpeg));
    assert_eq!(sniff(b"\x89PNG\r\n\x1a\nrest"), Ok(Source::Png));
    assert_eq!(sniff(b"GIF89a......"), Ok(Source::Gif));
    assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Ok(Source::Webp));
    for magic in [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"] {
        assert_eq!(sniff(magic), Ok(Source::Tiff), "{magic:?}");
    }
    assert!(
        sniff(b"\0\0\0\x18ftypheic\0\0\0\0")
            .unwrap_err()
            .contains("HEIC")
    );
    assert!(
        sniff(b"\0\0\0\x18ftypavif\0\0\0\0")
            .unwrap_err()
            .contains("AVIF")
    );
    assert!(
        sniff(b"\0\0\0\x18ftypisom\0\0\0\0")
            .unwrap_err()
            .contains("video")
    );
    assert!(
        sniff(b"\x1A\x45\xDF\xA3\x01")
            .unwrap_err()
            .contains("video")
    );
}

#[test]
fn videos_are_told_from_images_in_the_same_containers() {
    let ftyp = |brand: &[u8; 4]| [b"\0\0\0\x18ftyp".as_slice(), brand, b"\0\0\0\0"].concat();
    for brand in [b"isom", b"mp42", b"qt  ", b"M4V ", b"3gp5"] {
        assert_eq!(sniff_video(&ftyp(brand)), Some(Container::Mp4), "{brand:?}");
    }
    for brand in [b"heic", b"avif", b"mif1"] {
        assert_eq!(sniff_video(&ftyp(brand)), None, "{brand:?}");
    }
    assert_eq!(sniff_video(b"\0\0\0\x08wide\0\0"), Some(Container::Mp4));
    assert_eq!(
        sniff_video(b"\x1A\x45\xDF\xA3\x9F\x42\x86"),
        Some(Container::Matroska)
    );
    assert_eq!(sniff_video(&plain_jpeg()), None);
    assert_eq!(sniff_video(b"\0\0"), None);
    assert!(
        sniff(b"  <svg onload=alert(1)>")
            .unwrap_err()
            .contains("SVG")
    );
    assert!(sniff(b"\xEF\xBB\xBF<?xml").unwrap_err().contains("SVG"));
    assert!(sniff(b"BM....").is_err());
    assert!(sniff(b"").is_err());
}

#[test]
fn a_jpeg_keeps_its_picture_profile_and_orientation_and_nothing_else() {
    let input = phone_jpeg(6);
    let cleaned = clean(Kind::Jpeg, &input, 6).unwrap().bytes;
    for leak in [&b"secret"[..], b"GPS", b"xmpmeta", b"Photoshop", b"MPF"] {
        assert!(
            !contains(&cleaned, leak),
            "{} survived",
            String::from_utf8_lossy(leak)
        );
    }
    assert!(contains(&cleaned, b"ICC_PROFILE\0"));
    assert_eq!(
        orientation(&cleaned),
        image::metadata::Orientation::Rotate90
    );
    assert_eq!(decode(&cleaned).to_rgb8(), decode(&plain_jpeg()).to_rgb8());
    assert!(cleaned.ends_with(&[0xFF, 0xD9]));
}

#[test]
fn a_jpeg_segment_nobody_recognises_is_dropped() {
    let plain = plain_jpeg();
    let mut input = vec![0xFF, 0xD8];
    // JPG7 (reserved for extensions) and RES 0x30, both before the frame.
    input.extend(segment(0xF7, b"secret in an extension marker"));
    input.extend(segment(0x30, b"secret in a reserved marker"));
    input.extend_from_slice(&plain[2..]);
    let cleaned = clean(Kind::Jpeg, &input, 1).unwrap().bytes;
    assert!(!contains(&cleaned, b"secret"));
    assert_eq!(decode(&cleaned).to_rgb8(), decode(&plain).to_rgb8());
}

#[test]
fn an_upright_jpeg_gets_no_exif_at_all() {
    let cleaned = clean(Kind::Jpeg, &phone_jpeg(1), 1).unwrap().bytes;
    assert!(!contains(&cleaned, b"Exif"));
    assert_eq!(
        orientation(&cleaned),
        image::metadata::Orientation::NoTransforms
    );
}

#[test]
fn a_jfif_thumbnail_is_dropped_and_its_density_kept() {
    let plain = plain_jpeg();
    let mut jfif = b"JFIF\0\x01\x02\x01\x00\x48\x00\x48\x02\x02".to_vec();
    jfif.extend_from_slice(&[0xAA; 12]);
    let mut input = vec![0xFF, 0xD8];
    input.extend(segment(0xE0, &jfif));
    input.extend_from_slice(&plain[2..]);
    let cleaned = clean(Kind::Jpeg, &input, 1).unwrap().bytes;
    assert!(!contains(&cleaned, &[0xAA; 12]));
    assert!(contains(
        &cleaned,
        b"JFIF\0\x01\x02\x01\x00\x48\x00\x48\x00\x00"
    ));
    decode(&cleaned);
}

#[test]
fn fill_bytes_before_a_marker_are_tolerated() {
    let plain = plain_jpeg();
    let mut input = vec![0xFF, 0xD8, 0xFF, 0xFF];
    input.extend_from_slice(&plain[2..]);
    let cleaned = clean(Kind::Jpeg, &input, 1).unwrap().bytes;
    assert_eq!(decode(&cleaned).to_rgb8(), decode(&plain).to_rgb8());
}

#[test]
fn a_truncated_jpeg_is_refused() {
    let plain = plain_jpeg();
    assert!(clean(Kind::Jpeg, &plain[..plain.len() / 2], 1).is_err());
    assert!(clean(Kind::Jpeg, &[0xFF, 0xD8, 0xFF, 0xE1, 0x00], 1).is_err());
    assert!(clean(Kind::Jpeg, &[0xFF, 0xD8, 0x00], 1).is_err());
}

fn plain_png() -> Vec<u8> {
    let mut png = Vec::new();
    let img = gradient(16, 8);
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(img.as_raw(), 16, 8, image::ExtendedColorType::Rgb8)
        .unwrap();
    png
}

#[test]
fn a_png_loses_its_text_and_exif_and_keeps_its_orientation() {
    let plain = plain_png();
    // After IHDR: the signature is 8 bytes and IHDR's chunk 25.
    let mut input = plain[..33].to_vec();
    input.extend(png_chunk(b"tEXt", b"Comment\0secret"));
    input.extend(png_chunk(b"iTXt", b"XML:com.adobe.xmp\0\0\0\0\0secret"));
    input.extend(png_chunk(b"eXIf", &phone_exif(3, "secret location")));
    input.extend(png_chunk(b"tIME", &[7, 234, 11, 22, 12, 0, 0]));
    input.extend(png_chunk(b"prVt", b"secret private chunk"));
    input.extend_from_slice(&plain[33..]);
    input.extend_from_slice(b"secret trailer");
    let cleaned = clean(Kind::Png, &input, 3).unwrap();
    assert!(!contains(&cleaned.bytes, b"secret"));
    assert!(!contains(&cleaned.bytes, b"tIME"));
    assert!(!cleaned.animated);
    assert_eq!(
        orientation(&cleaned.bytes),
        image::metadata::Orientation::Rotate180
    );
    assert_eq!(decode(&cleaned.bytes).to_rgb8(), decode(&plain).to_rgb8());
}

#[test]
fn a_png_with_a_bad_chunk_length_is_refused() {
    let mut input = plain_png();
    input[33..37].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(clean(Kind::Png, &input, 1).is_err());
}

fn two_frame_gif() -> Vec<u8> {
    let mut gif = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
        encoder
            .set_repeat(image::codecs::gif::Repeat::Infinite)
            .unwrap();
        for shade in [0u8, 255] {
            let frame = image::RgbaImage::from_pixel(8, 8, image::Rgba([shade, 0, 0, 255]));
            encoder.encode_frame(image::Frame::new(frame)).unwrap();
        }
    }
    gif
}

#[test]
fn a_gif_keeps_its_frames_and_loop_and_drops_comments_text_and_xmp() {
    let plain = two_frame_gif();
    // Extensions go straight after the screen descriptor and palette.
    let packed = plain[10];
    let palette = if packed & 0x80 != 0 {
        3 << ((packed & 7) + 1)
    } else {
        0
    };
    let at = 13 + palette;
    let mut input = plain[..at].to_vec();
    input.extend_from_slice(b"\x21\xFE\x0Da secret note\0");
    // Plain text: a 12-byte grid header, then the text, which no
    // browser draws.
    input.extend_from_slice(b"\x21\x01\x0C\0\0\0\0\x08\0\x08\0\x08\x08\x01\0\x06secret\0");
    input.extend_from_slice(b"\x21\xFF\x0BXMP DataXMP\x06secret\0");
    input.extend_from_slice(&plain[at..]);
    let cleaned = clean(Kind::Gif, &input, 1).unwrap();
    assert!(!contains(&cleaned.bytes, b"secret"));
    assert!(contains(&cleaned.bytes, b"NETSCAPE2.0"));
    assert!(cleaned.animated);
    decode(&cleaned.bytes);
}

#[test]
fn a_gif_missing_its_trailer_is_finished_for_it() {
    let mut input = two_frame_gif();
    assert_eq!(input.pop(), Some(0x3B));
    let cleaned = clean(Kind::Gif, &input, 1).unwrap();
    assert_eq!(cleaned.bytes.last(), Some(&0x3B));
    decode(&cleaned.bytes);
}

fn lossy_webp() -> Vec<u8> {
    let img = gradient(16, 8);
    webp::Encoder::from_rgb(img.as_raw(), 16, 8)
        .encode(80.0)
        .to_vec()
}

#[test]
fn a_webp_loses_exif_and_xmp_and_its_flags_say_so() {
    let plain = lossy_webp();
    let chunks = riff_chunks(&plain).unwrap();
    let mut vp8x = vec![0x0C, 0, 0, 0];
    vp8x.extend_from_slice(&15u32.to_le_bytes()[..3]);
    vp8x.extend_from_slice(&7u32.to_le_bytes()[..3]);
    let exif = phone_exif(1, "secret location");
    let mut all: Vec<([u8; 4], &[u8])> = vec![(*b"VP8X", &vp8x)];
    all.extend(chunks.iter().copied());
    all.push((*b"EXIF", &exif));
    all.push((*b"XMP ", b"<x:xmpmeta>secret</x:xmpmeta>"));
    let input = riff_write(&all);

    let cleaned = clean(Kind::Webp, &input, 1).unwrap();
    assert!(!contains(&cleaned.bytes, b"secret"));
    let out = riff_chunks(&cleaned.bytes).unwrap();
    assert_eq!(out[0].0, *b"VP8X");
    assert_eq!(out[0].1[0] & 0x0C, 0, "EXIF and XMP flags cleared");
    assert!(!cleaned.animated);
    assert_eq!(decode(&cleaned.bytes).to_rgb8(), decode(&plain).to_rgb8());
}

#[test]
fn a_webp_keeps_an_orientation_as_its_only_exif() {
    let plain = lossy_webp();
    let chunks = riff_chunks(&plain).unwrap();
    let mut vp8x = vec![0x08, 0, 0, 0];
    vp8x.extend_from_slice(&15u32.to_le_bytes()[..3]);
    vp8x.extend_from_slice(&7u32.to_le_bytes()[..3]);
    let exif = phone_exif(8, "secret location");
    let mut all: Vec<([u8; 4], &[u8])> = vec![(*b"VP8X", &vp8x)];
    all.extend(chunks.iter().copied());
    all.push((*b"EXIF", &exif));
    let cleaned = clean(Kind::Webp, &riff_write(&all), 8).unwrap();
    assert!(!contains(&cleaned.bytes, b"secret"));
    assert_eq!(
        orientation(&cleaned.bytes),
        image::metadata::Orientation::Rotate270
    );
}

#[test]
fn the_minimal_exif_reads_back_as_every_orientation() {
    for o in 1..=8u8 {
        assert_eq!(
            image::metadata::Orientation::from_exif_chunk(&tiff_orientation(o))
                .map(|o| o.to_exif()),
            Some(o)
        );
    }
}
