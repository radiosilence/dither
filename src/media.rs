//! From a picture to what is shown of it: a copy with its metadata removed, a
//! thumbnail for grids, a display copy for pictures too large to send whole to
//! a phone, and a JPEG for link previews.
//!
//! A TIFF becomes a PNG of the same pixels first, since most browsers cannot
//! draw one, and is a PNG from there on. A HEIC comes as the PNG ffmpeg makes
//! of it, and becomes a JPEG, which is nearer its size. A raw comes as a JPEG
//! the camera put in it (`raw`).
//!
//! Derived copies are lossy WebP: a third smaller than JPEG at the same
//! quality, and they keep transparency. They carry the original's colour
//! profile, so a wide-gamut photo looks the same in its thumbnail as in the
//! original; a profile for some other colour model (CMYK) is left off, since
//! the pixels have been converted to RGB by then.

use std::io::Cursor;

use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader};
use koan_kit_web::wash::Field;

use crate::sanitize::{self, Source};

mod tiffs;

use tiffs::{TIFF_KIND, TIFF_ROW, open_tiff, tiff_chunks, tiff_profile, tiff_to_png};

/// A thumbnail's shorter side: sharp in a grid tile on a 3× phone screen.
pub const THUMB_SHORT: u32 = 480;
/// A thumbnail's longer side at most, so a panorama's stays small.
pub const THUMB_LONG: u32 = 1440;
/// A picture longer than this on either side gets a display copy this long.
pub const DISPLAY_MAX: u32 = 2048;
const THUMB_QUALITY: f32 = 74.0;
const DISPLAY_QUALITY: f32 = 82.0;
/// A link preview's longer side: the width Facebook, Reddit and WhatsApp draw
/// a large card at.
pub const PREVIEW_MAX: u32 = 1200;
/// What a link preview is held to. WhatsApp shows no picture for an
/// `og:image` much larger than this, and says so nowhere.
pub const PREVIEW_BYTES: usize = 300_000;
/// Qualities tried in turn until a preview fits [`PREVIEW_BYTES`].
const PREVIEW_QUALITIES: [u8; 6] = [82, 72, 62, 50, 40, 30];

pub struct Processed {
    /// As shown: after the orientation is applied.
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    /// The picture at its own size, with nothing else in it.
    pub clean: Vec<u8>,
    pub thumb: Vec<u8>,
    pub display: Option<Vec<u8>>,
    pub preview: Vec<u8>,
    pub wash: Option<Field>,
}

/// Why an upload was refused, in words for the person who sent it.
#[derive(Debug, thiserror::Error)]
pub enum Reject {
    #[error("{0}")]
    Unsupported(&'static str),
    #[error("{0}")]
    TooBig(String),
    #[error("{0}")]
    Broken(String),
}

fn decoder(bytes: &[u8], source: Source) -> Result<impl ImageDecoder + '_, Reject> {
    if source == Source::Tiff {
        open_tiff(bytes)?;
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), source.image_format());
    let mut limits = image::Limits::default();
    // A 100-megapixel picture at 16 bits a channel, and a little over.
    limits.max_alloc = Some(1 << 30);
    reader.limits(limits);
    reader.into_decoder().map_err(|e| match e {
        image::ImageError::Unsupported(_) if source == Source::Tiff => {
            Reject::Unsupported(TIFF_KIND)
        }
        e => Reject::Broken(format!("the image can't be read: {e}")),
    })
}

fn check_size(w: u32, h: u32, max_pixels: u64) -> Result<(), Reject> {
    if w == 0 || h == 0 {
        return Err(Reject::Broken("the image has no pixels".into()));
    }
    let pixels = u64::from(w) * u64::from(h);
    if pixels > max_pixels {
        return Err(Reject::TooBig(format!(
            "{w}×{h} is {} megapixels; the limit is {}",
            pixels.div_ceil(1_000_000),
            max_pixels / 1_000_000
        )));
    }
    Ok(())
}

/// The most memory [`process`] takes for a file of `size` bytes, read from
/// its `head` (the first bytes, or all of them) so the budget can be held
/// before the file is: the file and its cleaned copy, the decoded pixels
/// (16-bit ones take twice the room) beside the eight-bit copy made from
/// them, as much again while a photo turns upright, the display copy with
/// the resizer's and encoder's working rows, and the preview with its
/// flattened copy. A TIFF's cleaned copy is made from a PNG, held beside it,
/// and either may be as large as its pixels; with them go a row of its extra
/// channels, its profile, which every copy carries, and the places of its
/// strips or tiles, 32 bytes each as they are read and 16 in each decoder. A header that runs past `head`
/// reads as broken.
pub fn cost(head: &[u8], size: u64, max_pixels: u64) -> Result<u64, Reject> {
    let source = sanitize::sniff(head).map_err(Reject::Unsupported)?;
    let decoder = decoder(head, source)?;
    let (w, h) = decoder.dimensions();
    check_size(w, h, max_pixels)?;
    let eight = 4 * u64::from(w) * u64::from(h);
    let copies = 4 * u64::from(DISPLAY_MAX) * (u64::from(w.max(h)) + u64::from(DISPLAY_MAX));
    let preview = 8 * u64::from(PREVIEW_MAX) * u64::from(PREVIEW_MAX);
    let decoded = decoder.total_bytes();
    let files = match source {
        // Pixels that do not compress, a filter byte a row and the chunks
        // around them.
        Source::Tiff => {
            size + 2 * (decoded + decoded / 64 + u64::from(h) + 4096)
                + TIFF_ROW
                + 8 * tiff_profile(head)
                + 64 * tiff_chunks(head)
        }
        _ => 2 * size,
    };
    Ok(files + decoded.max(eight) + eight + copies + preview)
}

/// What sizing a picture reads before anything else: every header dither
/// takes ends well within it but a TIFF's, which may follow the pixels.
pub const HEAD: u64 = 4 << 20;

/// The first `n` bytes of the file at `path`, or all of a shorter one.
pub async fn read_head(path: &std::path::Path, n: u64) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt as _;
    let mut head = Vec::new();
    tokio::fs::File::open(path)
        .await?
        .take(n)
        .read_to_end(&mut head)
        .await?;
    Ok(head)
}

/// Why a file could not be sized.
#[derive(Debug)]
pub enum Unsized {
    /// The file is not one dither takes, or is too large to.
    Refused(Reject),
    /// It could not be read whole, or is shorter than `size`.
    Unread(std::io::Error),
}

/// [`cost`] for the `size`-byte file at `path`: from its first [`HEAD`]
/// bytes, so a file waiting for the budget is not held in memory, or from
/// the whole file when its header runs past them.
pub async fn cost_of(path: &std::path::Path, size: u64, max_pixels: u64) -> Result<u64, Unsized> {
    let head = read_head(path, HEAD).await.map_err(Unsized::Unread)?;
    if (head.len() as u64) < size.min(HEAD) {
        return Err(Unsized::Unread(std::io::ErrorKind::UnexpectedEof.into()));
    }
    match cost(&head, size, max_pixels) {
        Err(Reject::Broken(_)) if (head.len() as u64) < size => {
            let all = tokio::fs::read(path).await.map_err(Unsized::Unread)?;
            cost(&all, size, max_pixels).map_err(Unsized::Refused)
        }
        other => other.map_err(Unsized::Refused),
    }
}

/// A video's thumbnail and link preview, from a frame of it: what
/// [`process`] makes of a picture, without the original or a display copy,
/// which a video has of its own.
pub struct Stills {
    pub thumb: Vec<u8>,
    pub preview: Vec<u8>,
    pub wash: Option<Field>,
}

/// The colours of a picture's wash, from its thumbnail.
fn wash(thumb: &DynamicImage) -> Option<Field> {
    Field::of_rgba(&thumb.to_rgba8(), thumb.width(), thumb.height())
}

/// The colours of a stored thumbnail's wash, for an image made before its
/// worker kept them. `None` when it cannot be read.
pub fn wash_of(thumb: &[u8]) -> Option<Field> {
    let mut reader = ImageReader::with_format(Cursor::new(thumb), image::ImageFormat::WebP);
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(4096), Some(4096));
    reader.limits(limits);
    wash(&reader.decode().ok()?)
}

pub fn stills(frame: &[u8], max_pixels: u64) -> Result<Stills, Reject> {
    let source = sanitize::sniff(frame).map_err(Reject::Unsupported)?;
    let (img, icc) = decoded(frame, source, max_pixels, None)?;
    let (width, height) = (img.width(), img.height());
    let thumb = resize(&img, thumb_size(width, height));
    Ok(Stills {
        preview: jpeg_preview(&img, preview_size(width, height, false), icc.as_deref()),
        wash: wash(&thumb),
        thumb: webp(&thumb, THUMB_QUALITY, icc.as_deref()),
    })
}

/// The quality of a HEIC's JPEG: what is lost does not show.
const DEVELOPED_QUALITY: u8 = 93;

/// A JPEG of `png`, which is upright, for [`process`] to take from there.
pub fn developed(png: &[u8], max_pixels: u64) -> Result<Vec<u8>, Reject> {
    let upright = Some(Orientation::NoTransforms);
    let (img, icc) = decoded(png, Source::Png, max_pixels, upright)?;
    Ok(jpeg(&on_white(img), DEVELOPED_QUALITY, icc.as_deref()))
}

/// A JPEG of `tiff`'s first picture, turned as it was.
pub fn developed_tiff(tiff: &[u8], max_pixels: u64) -> Result<Vec<u8>, Reject> {
    developed(&tiff_to_png(tiff, max_pixels)?, max_pixels)
}

/// What is made of a picture. `turned` is how it is turned, as Exif numbers it,
/// where its own bytes do not say.
pub fn process(bytes: &[u8], max_pixels: u64, turned: Option<u8>) -> Result<Processed, Reject> {
    let mut source = sanitize::sniff(bytes).map_err(Reject::Unsupported)?;
    let orientation = turned
        .and_then(Orientation::from_exif)
        .or_else(|| decoder(bytes, source).ok()?.orientation().ok())
        .unwrap_or(Orientation::NoTransforms);
    let png;
    let bytes = if source == Source::Tiff {
        png = tiff_to_png(bytes, max_pixels)?;
        source = Source::Png;
        &png
    } else {
        bytes
    };
    let clean = sanitize::clean(source.kind(), bytes, orientation.to_exif())
        .map_err(|e| Reject::Broken(format!("the file is damaged: {e}")))?;

    // Everything from here reads the cleaned file, so what is stored is
    // proven to decode.
    let (img, icc) = decoded(&clean.bytes, source, max_pixels, Some(orientation))?;
    let (width, height) = (img.width(), img.height());

    let display = (!clean.animated && width.max(height) > DISPLAY_MAX)
        .then(|| resize(&img, fit(width, height, DISPLAY_MAX)));
    let thumb = resize(display.as_ref().unwrap_or(&img), thumb_size(width, height));
    // An animated picture's preview is a still, as its thumbnail is.
    let still = if clean.animated {
        &thumb
    } else {
        display.as_ref().unwrap_or(&img)
    };
    let preview = jpeg_preview(
        still,
        preview_size(width, height, clean.animated),
        icc.as_deref(),
    );
    Ok(Processed {
        preview,
        width,
        height,
        animated: clean.animated,
        clean: clean.bytes,
        wash: wash(&thumb),
        thumb: webp(&thumb, THUMB_QUALITY, icc.as_deref()),
        display: display.map(|d| webp(&d, DISPLAY_QUALITY, icc.as_deref())),
    })
}

/// A link preview's size for a `w`×`h` image. An animated one's is made from
/// its thumbnail (a still), so it is no larger than that.
pub fn preview_size(w: u32, h: u32, animated: bool) -> (u32, u32) {
    let (w, h) = if animated { thumb_size(w, h) } else { (w, h) };
    fit(w, h, PREVIEW_MAX)
}

/// `bytes` decoded at eight bits a channel and turned upright, by
/// `orientation` or else by the file's own, with its colour profile when that
/// is an RGB one.
fn decoded(
    bytes: &[u8],
    source: Source,
    max_pixels: u64,
    orientation: Option<Orientation>,
) -> Result<(DynamicImage, Option<Vec<u8>>), Reject> {
    let mut decoder = decoder(bytes, source)?;
    let (w, h) = decoder.dimensions();
    check_size(w, h, max_pixels)?;
    let orientation = orientation
        .or_else(|| decoder.orientation().ok())
        .unwrap_or(Orientation::NoTransforms);
    let icc = decoder
        .icc_profile()
        .ok()
        .flatten()
        .filter(|p| p.get(16..20) == Some(b"RGB "));
    let img = DynamicImage::from_decoder(decoder)
        .map_err(|e| Reject::Broken(format!("the image can't be decoded: {e}")))?;
    // Eight bits first, so the decoded buffer is freed before turning makes
    // a copy.
    let mut img = eight_bit(img);
    img.apply_orientation(orientation);
    Ok((img, icc))
}

fn jpeg_preview(img: &DynamicImage, size: (u32, u32), icc: Option<&[u8]>) -> Vec<u8> {
    let rgb = on_white(resize(img, size));
    let mut out = Vec::new();
    for quality in PREVIEW_QUALITIES {
        out = jpeg(&rgb, quality, icc);
        if out.len() <= PREVIEW_BYTES {
            return out;
        }
    }
    tracing::warn!(
        bytes = out.len(),
        "a link preview is over its size at the lowest quality"
    );
    out
}

/// `img` as a JPEG can hold it: what is transparent shows white behind it.
fn on_white(img: DynamicImage) -> image::RgbImage {
    match img {
        DynamicImage::ImageRgba8(b) => {
            let mut flat = image::RgbImage::new(b.width(), b.height());
            for (to, from) in flat.pixels_mut().zip(b.pixels()) {
                let a = u16::from(from.0[3]);
                for c in 0..3 {
                    to.0[c] = ((u16::from(from.0[c]) * a + 255 * (255 - a) + 127) / 255) as u8;
                }
            }
            flat
        }
        DynamicImage::ImageRgb8(b) => b,
        _ => unreachable!("eight_bit makes every image RGB or RGBA"),
    }
}

fn jpeg(rgb: &image::RgbImage, quality: u8, icc: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
    if let Some(profile) = icc {
        let _ = image::ImageEncoder::set_icc_profile(&mut encoder, profile.to_vec());
    }
    image::ImageEncoder::write_image(
        encoder,
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        image::ExtendedColorType::Rgb8,
    )
    .expect("an RGB buffer of its own size encodes");
    out
}

/// RGB or RGBA at eight bits a channel, which the resizer and the encoder
/// take, converted in one step so no more than the source and the result are
/// held at once. An alpha channel nothing uses is dropped: screenshots arrive
/// as RGBA with every pixel opaque, and the channel would cost bytes in every
/// copy.
fn eight_bit(img: DynamicImage) -> DynamicImage {
    let alpha = !opaque(&img);
    match img {
        DynamicImage::ImageRgb8(_) => img,
        DynamicImage::ImageRgba8(_) if alpha => img,
        other if alpha => DynamicImage::ImageRgba8(other.into_rgba8()),
        other => DynamicImage::ImageRgb8(other.into_rgb8()),
    }
}

/// Whether every pixel is fully opaque, as an image with no alpha is.
fn opaque(img: &DynamicImage) -> bool {
    match img {
        DynamicImage::ImageRgba8(b) => b.pixels().all(|p| p.0[3] == u8::MAX),
        DynamicImage::ImageLumaA8(b) => b.pixels().all(|p| p.0[1] == u8::MAX),
        DynamicImage::ImageRgba16(b) => b.pixels().all(|p| p.0[3] == u16::MAX),
        DynamicImage::ImageLumaA16(b) => b.pixels().all(|p| p.0[1] == u16::MAX),
        DynamicImage::ImageRgba32F(b) => b.pixels().all(|p| p.0[3] >= 1.0),
        other => !other.color().has_alpha(),
    }
}

/// `w`×`h` scaled down, keeping its shape, until neither side passes `max`.
pub fn fit(w: u32, h: u32, max: u32) -> (u32, u32) {
    if w.max(h) <= max {
        return (w, h);
    }
    let scale = |a: u32, b: u32| {
        ((u64::from(a) * u64::from(max) + u64::from(b) / 2) / u64::from(b)).max(1) as u32
    };
    if w >= h {
        (max, scale(h, w))
    } else {
        (scale(w, h), max)
    }
}

/// A thumbnail's size: the shorter side `THUMB_SHORT`, so a square crop of it
/// fills a tile, with the longer side held to `THUMB_LONG`.
pub fn thumb_size(w: u32, h: u32) -> (u32, u32) {
    let short = w.min(h);
    let (tw, th) = if short > THUMB_SHORT {
        let scale = |a: u32| {
            ((u64::from(a) * u64::from(THUMB_SHORT) + u64::from(short) / 2) / u64::from(short))
                .max(1) as u32
        };
        (scale(w), scale(h))
    } else {
        (w, h)
    };
    fit(tw, th, THUMB_LONG)
}

fn resize(src: &DynamicImage, (w, h): (u32, u32)) -> DynamicImage {
    if (w, h) == (src.width(), src.height()) {
        return src.clone();
    }
    let alpha = src.color().has_alpha();
    let pixel_type = if alpha {
        PixelType::U8x4
    } else {
        PixelType::U8x3
    };
    let mut dst = fast_image_resize::images::Image::new(w, h, pixel_type);
    Resizer::new()
        .resize(
            src,
            &mut dst,
            &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3)),
        )
        .expect("an RGB or RGBA source resizes into a buffer of its own pixel type");
    let buf = dst.into_vec();
    if alpha {
        DynamicImage::ImageRgba8(image::RgbaImage::from_raw(w, h, buf).expect("w×h×4 bytes"))
    } else {
        DynamicImage::ImageRgb8(image::RgbImage::from_raw(w, h, buf).expect("w×h×3 bytes"))
    }
}

fn webp(img: &DynamicImage, quality: f32, icc: Option<&[u8]>) -> Vec<u8> {
    let encoded = match img {
        DynamicImage::ImageRgba8(b) => {
            webp::Encoder::from_rgba(b.as_raw(), b.width(), b.height()).encode(quality)
        }
        DynamicImage::ImageRgb8(b) => {
            webp::Encoder::from_rgb(b.as_raw(), b.width(), b.height()).encode(quality)
        }
        _ => unreachable!("eight_bit makes every image RGB or RGBA"),
    };
    match icc {
        Some(profile) => with_icc(
            &encoded,
            profile,
            img.width(),
            img.height(),
            img.color().has_alpha(),
        ),
        None => encoded.to_vec(),
    }
}

/// `webp` with an ICC profile: the extended header, flagged as carrying one,
/// then the profile, then the image. libwebp's simple encoder writes neither.
fn with_icc(webp: &[u8], icc: &[u8], w: u32, h: u32, alpha: bool) -> Vec<u8> {
    let Ok(chunks) = sanitize::riff_chunks(webp) else {
        return webp.to_vec();
    };
    let (mut header, rest) = match chunks.split_first() {
        Some((([b'V', b'P', b'8', b'X'], data), rest)) => (data.to_vec(), rest),
        _ => {
            let mut x = vec![if alpha { 0x10 } else { 0 }, 0, 0, 0];
            x.extend_from_slice(&(w - 1).to_le_bytes()[..3]);
            x.extend_from_slice(&(h - 1).to_le_bytes()[..3]);
            (x, &chunks[..])
        }
    };
    header[0] |= 0x20;
    let mut all = vec![(*b"VP8X", &header[..]), (*b"ICCP", icc)];
    all.extend(rest.iter().copied());
    sanitize::riff_write(&all)
}

#[cfg(test)]
mod tests;
