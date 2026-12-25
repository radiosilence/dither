use super::*;
use image::{ImageEncoder, ImageReader};

fn jpeg(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
    });
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
        .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgb8)
        .unwrap();
    out
}

fn with_segment(jpeg: &[u8], marker: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8, 0xFF, marker];
    out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(&jpeg[2..]);
    out
}

fn dims(webp: &[u8]) -> (u32, u32) {
    let img = image::load_from_memory_with_format(webp, image::ImageFormat::WebP).unwrap();
    (img.width(), img.height())
}

#[test]
fn sizes_keep_their_shape() {
    assert_eq!(fit(4000, 3000, 2048), (2048, 1536));
    assert_eq!(fit(3000, 4000, 2048), (1536, 2048));
    assert_eq!(fit(100, 50, 2048), (100, 50));
    assert_eq!(fit(100_000, 10, 2048), (2048, 1));
    assert_eq!(thumb_size(4032, 3024), (640, 480));
    assert_eq!(thumb_size(3024, 4032), (480, 640));
    assert_eq!(thumb_size(300, 200), (300, 200));
    // A panorama: the long side caps before the short side reaches 480.
    assert_eq!(thumb_size(16000, 2000), (1440, 180));
}

#[test]
fn a_large_photo_gets_a_display_copy_and_a_thumbnail() {
    let p = process(&jpeg(3000, 2000), 100_000_000, None).unwrap();
    assert_eq!((p.width, p.height), (3000, 2000));
    assert!(!p.animated);
    assert_eq!(
        dims(p.display.as_ref().expect("a display copy")),
        (2048, 1365)
    );
    assert_eq!(dims(&p.thumb), (720, 480));
    let preview = image::load_from_memory(&p.preview).unwrap();
    assert_eq!((preview.width(), preview.height()), (1200, 800));
}

#[test]
fn a_wash_made_later_is_the_one_made_at_once() {
    let made = process(&jpeg(900, 600), 100_000_000, None).unwrap();
    let at_once = made.wash.expect("every picture has one");
    let later = wash_of(&made.thumb).expect("its thumbnail is read");
    // The thumbnail is lossy, so nearly.
    for (a, b) in at_once.as_bytes().iter().zip(later.as_bytes()) {
        assert!(a.abs_diff(*b) < 12, "{a} and {b}");
    }
    assert!(wash_of(b"not a picture").is_none());
}

#[test]
fn a_small_picture_is_its_own_display_copy() {
    let p = process(&jpeg(800, 600), 100_000_000, None).unwrap();
    assert!(p.display.is_none());
    assert_eq!(dims(&p.thumb), (640, 480));
}

#[test]
fn orientation_turns_the_reported_size_and_the_copies() {
    // EXIF orientation 6: stored landscape, shown portrait.
    let mut exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01".to_vec();
    exif.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]);
    let input = with_segment(&jpeg(3000, 2000), 0xE1, &exif);
    let p = process(&input, 100_000_000, None).unwrap();
    assert_eq!((p.width, p.height), (2000, 3000));
    assert_eq!(dims(p.display.as_ref().unwrap()), (1365, 2048));
    assert_eq!(dims(&p.thumb), (480, 720));
}

#[test]
fn an_rgb_profile_travels_into_the_copies_and_a_cmyk_one_does_not() {
    let mut rgb = vec![0u8; 128];
    rgb[16..20].copy_from_slice(b"RGB ");
    let mut payload = b"ICC_PROFILE\0\x01\x01".to_vec();
    payload.extend_from_slice(&rgb);
    let p = process(
        &with_segment(&jpeg(64, 64), 0xE2, &payload),
        100_000_000,
        None,
    )
    .unwrap();
    let chunks = sanitize::riff_chunks(&p.thumb).unwrap();
    assert_eq!(chunks[0].0, *b"VP8X");
    assert_eq!(chunks[0].1[0] & 0x20, 0x20);
    assert_eq!(chunks[1], (*b"ICCP", &rgb[..]));
    let mut decoder = ImageReader::new(Cursor::new(&p.thumb))
        .with_guessed_format()
        .unwrap()
        .into_decoder()
        .unwrap();
    assert_eq!(decoder.icc_profile().unwrap(), Some(rgb.clone()));

    let mut cmyk = rgb.clone();
    cmyk[16..20].copy_from_slice(b"CMYK");
    let mut payload = b"ICC_PROFILE\0\x01\x01".to_vec();
    payload.extend_from_slice(&cmyk);
    let p = process(
        &with_segment(&jpeg(64, 64), 0xE2, &payload),
        100_000_000,
        None,
    )
    .unwrap();
    assert!(
        sanitize::riff_chunks(&p.thumb)
            .unwrap()
            .iter()
            .all(|(c, _)| c != b"ICCP")
    );
}

#[test]
fn transparency_is_kept_and_an_unused_alpha_channel_dropped() {
    let mut png = Vec::new();
    let img = image::RgbaImage::from_fn(32, 32, |x, _| {
        image::Rgba([255, 0, 0, if x < 16 { 0 } else { 255 }])
    });
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(img.as_raw(), 32, 32, image::ExtendedColorType::Rgba8)
        .unwrap();
    let p = process(&png, 100_000_000, None).unwrap();
    let thumb = image::load_from_memory(&p.thumb).unwrap();
    assert!(thumb.color().has_alpha());

    let mut png = Vec::new();
    let img = image::RgbaImage::from_pixel(32, 32, image::Rgba([0, 0, 255, 255]));
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(img.as_raw(), 32, 32, image::ExtendedColorType::Rgba8)
        .unwrap();
    let p = process(&png, 100_000_000, None).unwrap();
    assert!(
        !image::load_from_memory(&p.thumb)
            .unwrap()
            .color()
            .has_alpha()
    );
}

#[test]
fn an_animated_gif_is_kept_whole_with_a_still_thumbnail() {
    let mut gif = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
        for shade in [0u8, 255] {
            let frame = image::RgbaImage::from_pixel(2400, 40, image::Rgba([shade, 0, 0, 255]));
            encoder.encode_frame(image::Frame::new(frame)).unwrap();
        }
    }
    let p = process(&gif, 100_000_000, None).unwrap();
    assert!(p.animated);
    assert!(
        p.display.is_none(),
        "a display copy would stop the animation"
    );
    assert_eq!(dims(&p.thumb), (1440, 24));
    let still = image::load_from_memory(&p.preview).unwrap();
    assert_eq!((still.width(), still.height()), (1200, 20));
}

#[test]
fn a_preview_is_a_small_jpeg_from_any_stored_copy() {
    assert_eq!(preview_size(3000, 2000, false), (1200, 800));
    assert_eq!(preview_size(800, 600, false), (800, 600));
    // Animated: from the thumbnail, a still no larger than it.
    assert_eq!(preview_size(2400, 40, true), (1200, 20));

    // A busy photo's display copy, which would not fit at full quality.
    let noisy = image::RgbImage::from_fn(3000, 2000, |x, y| {
        let n = x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503);
        image::Rgb([n as u8, (n >> 8) as u8, (n >> 16) as u8])
    });
    let mut source = Vec::new();
    image::codecs::png::PngEncoder::new(&mut source)
        .write_image(noisy.as_raw(), 3000, 2000, image::ExtendedColorType::Rgb8)
        .unwrap();
    let jpeg = process(&source, 100_000_000, None).unwrap().preview;
    assert_eq!(&jpeg[..3], &[0xFF, 0xD8, 0xFF]);
    assert!(jpeg.len() <= PREVIEW_BYTES, "{} bytes", jpeg.len());
    let img = image::load_from_memory(&jpeg).unwrap();
    assert_eq!((img.width(), img.height()), (1200, 800));
}

#[test]
fn a_preview_lays_transparency_over_white_and_turns_upright() {
    let mut png = Vec::new();
    let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([0, 0, 0, 0]));
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(img.as_raw(), 40, 20, image::ExtendedColorType::Rgba8)
        .unwrap();
    let p = process(&png, 1_000_000, None).unwrap().preview;
    let shown = image::load_from_memory(&p).unwrap().into_rgb8();
    assert!(shown.pixels().all(|px| px.0.iter().all(|&c| c > 250)));

    let mut exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01".to_vec();
    exif.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]);
    let turned = process(&with_segment(&jpeg(300, 200), 0xE1, &exif), 1_000_000, None).unwrap();
    assert_eq!((turned.width, turned.height), (200, 300));
    let shown = image::load_from_memory(&turned.preview).unwrap();
    assert_eq!((shown.width(), shown.height()), (200, 300));
}

#[test]
fn too_many_pixels_is_refused_before_decoding() {
    let err = process(&jpeg(2000, 1000), 1_000_000, None).err().unwrap();
    assert!(matches!(err, Reject::TooBig(_)), "{err}");
    assert!(matches!(
        cost(&jpeg(2000, 1000), 0, 1_000_000),
        Err(Reject::TooBig(_))
    ));
}

#[test]
fn a_photo_is_sized_from_its_first_bytes() {
    let photo = jpeg(3000, 2000);
    let size = photo.len() as u64;
    assert_eq!(
        cost(&photo[..16 << 10], size, 100_000_000).unwrap(),
        cost(&photo, size, 100_000_000).unwrap()
    );
}

fn png(w: u32, h: u32, color: image::ExtendedColorType) -> Vec<u8> {
    let channels = match color {
        image::ExtendedColorType::Rgb8 => 3,
        image::ExtendedColorType::Rgba16 => 8,
        _ => unreachable!(),
    };
    let raw = vec![u8::MAX; (w * h) as usize * channels];
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&raw, w, h, color)
        .unwrap();
    out
}

#[test]
fn sixteen_bits_cost_more_and_come_out_as_eight() {
    let deep = png(600, 400, image::ExtendedColorType::Rgba16);
    let shallow = png(600, 400, image::ExtendedColorType::Rgb8);
    // Eight bytes a pixel decoded where the eight-bit copy takes four; RGB
    // at three is held to the four its copy takes.
    assert_eq!(
        cost(&deep, 0, 100_000_000).unwrap() - cost(&shallow, 0, 100_000_000).unwrap(),
        4 * 600 * 400
    );
    let p = process(&deep, 100_000_000, None).unwrap();
    // Opaque, so the alpha channel is dropped too.
    assert_eq!(
        image::load_from_memory(&p.thumb).unwrap().color(),
        image::ColorType::Rgb8
    );
    assert_eq!((p.width, p.height), (600, 400));
}

#[test]
fn garbage_is_refused_with_a_reason() {
    assert!(matches!(
        process(b"hello", 1_000_000, None),
        Err(Reject::Unsupported(_))
    ));
    let mut truncated = jpeg(64, 64);
    truncated.truncate(200);
    assert!(matches!(
        process(&truncated, 1_000_000, None),
        Err(Reject::Broken(_))
    ));
}
