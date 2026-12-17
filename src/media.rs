//! From uploaded bytes to what is stored: the original with its metadata
//! removed, a thumbnail for grids, a display copy for pictures too large to
//! send whole to a phone, and a JPEG for link previews.
//!
//! A TIFF becomes a PNG of the same pixels first, since most browsers cannot
//! draw one, and is a PNG from there on. The TIFF itself is kept too, as it
//! came, for its owner alone (`store::tiff`).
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
use sha2::{Digest, Sha256};

use crate::sanitize::{self, Source};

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
    pub original: Vec<u8>,
    pub thumb: Vec<u8>,
    pub display: Option<Vec<u8>>,
    pub preview: Vec<u8>,
    pub sha256: [u8; 32],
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

const TIFF_KIND: &str =
    "this kind of TIFF isn't supported: save it as RGB, without JPEG compression";

/// The longest TIFF colour profile kept.
const TIFF_PROFILE: u64 = 4 << 20;
/// The longest row held whole to drop a TIFF's extra channels from it.
const TIFF_ROW: u64 = 16 << 20;

/// The most strips or tiles a TIFF may be in: 100 megapixels in the smallest
/// tiles there are take fewer.
const TIFF_CHUNKS: u64 = 1 << 19;
/// How many times the bytes of its picture a TIFF may unpack to, once that is
/// more than `TIFF_PADDING`.
const TIFF_WASTE: u128 = 8;
/// What any TIFF may unpack to, however small its picture.
const TIFF_PADDING: u128 = 256 << 20;
/// The most tags a TIFF's directory may hold.
const TIFF_TAGS: u64 = 4096;

/// The tags of a TIFF's first directory, each with how many values it says it
/// has, without reading any. It refuses a directory that runs past `bytes`,
/// is too long, or that the decoder would read differently.
fn tiff_tags(bytes: &[u8]) -> Result<Vec<(u16, u64)>, Reject> {
    let short = || Reject::Broken("the image can't be read: it ends early".into());
    let little = bytes.starts_with(b"II");
    let uint = |at: u64, len: u64| {
        let at = usize::try_from(at).ok()?;
        let raw = bytes.get(at..at.checked_add(len as usize)?)?;
        let join = |n: u64, b: &u8| n << 8 | u64::from(*b);
        Some(if little {
            raw.iter().rev().fold(0, join)
        } else {
            raw.iter().fold(0, join)
        })
    };
    // BigTIFF widens every offset and count to eight bytes.
    let big = uint(2, 2).ok_or_else(short)? == 43;
    let (pointer, counted, entry, wide) = if big { (8, 8, 20, 8) } else { (4, 2, 12, 4) };
    let directory = uint(pointer, wide).ok_or_else(short)?;
    let entries = uint(directory, counted).ok_or_else(short)?;
    if entries > TIFF_TAGS {
        return Err(Reject::Broken(
            "the image can't be read: it has too many tags".into(),
        ));
    }
    (0..entries)
        .map(|n| {
            let at = directory
                .checked_add(counted + n * entry)
                .ok_or_else(short)?;
            let field = |skip, len| uint(at.checked_add(skip)?, len);
            let (Some(tag), Some(kind), Some(count)) = (field(0, 2), field(2, 2), field(4, wide))
            else {
                return Err(short());
            };
            // The decoder skips a tag of a type it does not know by the length
            // of a classic entry, and so loses its place in a BigTIFF.
            if big && tiff::tags::Type::from_u16(kind as u16).is_none() {
                return Err(Reject::Broken(
                    "the image can't be read: one of its tags is of an unknown type".into(),
                ));
            }
            Ok((tag as u16, count))
        })
        .collect()
}

/// Refuses a TIFF with more values in a tag than any picture needs. The
/// decoder reads a tag into a list that takes many times the file's bytes,
/// the first of them before it can be given a limit.
fn check_tiff_tags(bytes: &[u8]) -> Result<Vec<(u16, u64)>, Reject> {
    use tiff::tags::Tag;
    let tags = tiff_tags(bytes)?;
    for &(tag, count) in &tags {
        let most = match Tag::from_u16_exhaustive(tag) {
            Tag::StripOffsets | Tag::StripByteCounts | Tag::TileOffsets | Tag::TileByteCounts => {
                if count > TIFF_CHUNKS {
                    return Err(Reject::Unsupported(
                        "this TIFF is in too many strips or tiles: save it with larger ones",
                    ));
                }
                continue;
            }
            Tag::NewSubfileType
            | Tag::ImageWidth
            | Tag::ImageLength
            | Tag::BitsPerSample
            | Tag::Compression
            | Tag::PhotometricInterpretation
            | Tag::FillOrder
            | Tag::Orientation
            | Tag::SamplesPerPixel
            | Tag::RowsPerStrip
            | Tag::PlanarConfiguration
            | Tag::Predictor
            | Tag::TileWidth
            | Tag::TileLength
            | Tag::ExtraSamples
            | Tag::SampleFormat
            | Tag::ChromaSubsampling => 64,
            Tag::JPEGTables => 1 << 16,
            // Never read, or as bytes.
            _ => continue,
        };
        if count > most {
            return Err(Reject::Broken(
                "the image can't be read: one of its tags is too long".into(),
            ));
        }
    }
    Ok(tags)
}

/// A TIFF opened at its first image, once it is one `image` decodes rightly
/// and within its limits.
fn open_tiff(bytes: &[u8]) -> Result<tiff::decoder::Decoder<Cursor<&[u8]>>, Reject> {
    use tiff::tags::{CompressionMethod, Predictor, SampleFormat, Tag};
    const DNG_VERSION: u16 = 50706;
    let tags = check_tiff_tags(bytes)?;
    let refused = |e| match e {
        tiff::TiffError::UnsupportedError(_) => Reject::Unsupported(TIFF_KIND),
        e => Reject::Broken(format!("the image can't be read: {e}")),
    };
    let mut tiff = tiff::decoder::Decoder::new(Cursor::new(bytes)).map_err(refused)?;

    // A camera's raw file is mostly a TIFF whose first image is a small
    // preview, marked by bit 0 as a reduced copy of another in the file.
    let reduced = tiff
        .find_tag_unsigned::<u32>(Tag::NewSubfileType)
        .map_err(refused)?
        .is_some_and(|t| t & 1 == 1);
    if reduced || tags.iter().any(|(tag, _)| *tag == DNG_VERSION) {
        return Err(Reject::Unsupported(
            "camera raw files aren't supported: export it as JPEG or TIFF",
        ));
    }

    // Each JPEG strip has a size of its own, which the decoder allocates
    // whatever the limits say.
    let compression = tiff
        .find_tag_unsigned::<u16>(Tag::Compression)
        .map_err(refused)?;
    if compression == Some(CompressionMethod::ModernJPEG.to_u16()) {
        return Err(Reject::Unsupported(TIFF_KIND));
    }
    // The decoder takes bits in the usual order whatever the file says.
    let reversed = tiff
        .find_tag_unsigned::<u16>(Tag::FillOrder)
        .map_err(refused)?
        == Some(2);
    // 32-bit channels are read as floating point, though a file that names no
    // format means integers.
    let colour = tiff.colortype().map_err(refused)?;
    let float = tiff
        .find_tag_unsigned_vec::<u16>(Tag::SampleFormat)
        .map_err(refused)?
        .is_some_and(|f| f.first() == Some(&SampleFormat::IEEEFP.to_u16()));
    if reversed || (colour.bit_depth() == 32 && !float) {
        return Err(Reject::Unsupported(TIFF_KIND));
    }
    // The decoder drops channels it has no use for before it undoes the
    // predictor, which counts them.
    let predicted = tiff
        .find_tag_unsigned::<u16>(Tag::Predictor)
        .map_err(refused)?
        .is_some_and(|p| p != Predictor::None.to_u16());
    let samples = tiff
        .find_tag_unsigned::<u16>(Tag::SamplesPerPixel)
        .map_err(refused)?
        .unwrap_or(1);
    // And it holds a row with all its channels to do so.
    let row = u64::from(tiff.chunk_dimensions().0)
        * u64::from(samples)
        * u64::from(colour.bit_depth()).div_ceil(8);
    if samples > colour.num_samples() && (predicted || row > TIFF_ROW) {
        return Err(Reject::Unsupported(
            "this TIFF has extra channels dïther can't read: save it without them",
        ));
    }
    // A tile may be wider than the image, and its rows are allocated whole.
    let (width, height) = tiff.dimensions().map_err(refused)?;
    if tiff.chunk_dimensions().0 > width.max(1 << 16) {
        return Err(Reject::Broken("the image's tiles are too wide".into()));
    }
    // The decoder unpacks the whole of each row, padding and extra channels
    // included, and any number of tiles or strips may share one small piece
    // of the file.
    let chunk = tiff.chunk_dimensions().0.max(1);
    let deep = u128::from(height) * u128::from(colour.bit_depth()).div_ceil(8);
    let unpacked =
        deep * u128::from(width.div_ceil(chunk)) * u128::from(chunk) * u128::from(samples);
    let picture = deep * u128::from(width) * u128::from(colour.num_samples());
    if unpacked > TIFF_PADDING.max(TIFF_WASTE * picture) {
        return Err(Reject::Unsupported(
            "this TIFF is mostly padding or extra channels: save it without them",
        ));
    }
    Ok(tiff)
}

/// The length of a TIFF's colour profile, 0 for none or one too long to keep.
fn tiff_profile(bytes: &[u8]) -> u64 {
    let profile = tiff::tags::Tag::IccProfile.to_u16();
    tiff_tags(bytes)
        .into_iter()
        .flatten()
        .find(|&(tag, len)| tag == profile && len <= TIFF_PROFILE)
        .map_or(0, |(_, len)| len)
}

/// The strips or tiles a TIFF says it is in.
fn tiff_chunks(bytes: &[u8]) -> u64 {
    use tiff::tags::Tag;
    let tables = [Tag::StripOffsets, Tag::TileOffsets].map(|t| t.to_u16());
    tiff_tags(bytes)
        .into_iter()
        .flatten()
        .filter(|(tag, _)| tables.contains(tag))
        .map(|(_, count)| count)
        .max()
        .unwrap_or(0)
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

pub fn process(bytes: &[u8], max_pixels: u64) -> Result<Processed, Reject> {
    let mut source = sanitize::sniff(bytes).map_err(Reject::Unsupported)?;
    let orientation = decoder(bytes, source)?
        .orientation()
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
        sha256: Sha256::digest(&clean.bytes).into(),
        original: clean.bytes,
        wash: wash(&thumb),
        thumb: webp(&thumb, THUMB_QUALITY, icc.as_deref()),
        display: display.map(|d| webp(&d, DISPLAY_QUALITY, icc.as_deref())),
    })
}

/// A TIFF's first image as a PNG, at its own depth up to the 16 bits a
/// channel PNG holds, with its colour profile when that still describes the
/// pixels: CMYK ones have been converted to RGB. Colours multiplied by their
/// alpha, which a TIFF may hold and a PNG may not, are divided by it again.
fn tiff_to_png(bytes: &[u8], max_pixels: u64) -> Result<Vec<u8>, Reject> {
    use tiff::tags::{ExtraSamples, Tag};
    let mut tags = open_tiff(bytes)?;
    let premultiplied = tags
        .find_tag_unsigned_vec::<u16>(Tag::ExtraSamples)
        .ok()
        .flatten()
        .is_some_and(|e| e.first() == Some(&ExtraSamples::AssociatedAlpha.to_u16()));
    let decoder = decoder(bytes, Source::Tiff)?;
    let (w, h) = decoder.dimensions();
    check_size(w, h, max_pixels)?;
    let model: &[u8] = if decoder.color_type().has_color() {
        b"RGB "
    } else {
        b"GRAY"
    };
    // Not from `decoder`, which holds a profile to the size of the pixels and
    // so loses a small picture's.
    let mut icc = vec![0; tiff_profile(bytes) as usize];
    let read = tags
        .image_ifd()
        .find_tag_bytes(Tag::IccProfile, &mut icc, 0)
        .is_ok_and(|n| n == Some(icc.len()));
    let icc = (read && icc.get(16..20) == Some(model)).then_some(icc);
    let img = DynamicImage::from_decoder(decoder)
        .map_err(|e| Reject::Broken(format!("the image can't be decoded: {e}")))?;
    let img = if premultiplied { straight(img) } else { img };
    let img = match img {
        DynamicImage::ImageRgb32F(_) => DynamicImage::ImageRgb16(img.into_rgb16()),
        DynamicImage::ImageRgba32F(_) => DynamicImage::ImageRgba16(img.into_rgba16()),
        other => other,
    };
    let mut out = Vec::new();
    let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
    if let Some(profile) = icc {
        let _ = image::ImageEncoder::set_icc_profile(&mut encoder, profile);
    }
    img.write_with_encoder(encoder)
        .map_err(|e| Reject::Broken(format!("the image can't be converted: {e}")))?;
    Ok(out)
}

/// `img` with its colours divided by the alpha they were multiplied by.
fn straight(mut img: DynamicImage) -> DynamicImage {
    fn divide(c: u32, a: u32, max: u32) -> u32 {
        (c * max + a / 2).checked_div(a).unwrap_or(0).min(max)
    }
    match &mut img {
        DynamicImage::ImageRgba8(b) => b.pixels_mut().for_each(|p| {
            let [colour @ .., a] = &mut p.0;
            for c in colour {
                *c = divide((*c).into(), (*a).into(), u8::MAX.into()) as u8;
            }
        }),
        DynamicImage::ImageRgba16(b) => b.pixels_mut().for_each(|p| {
            let [colour @ .., a] = &mut p.0;
            for c in colour {
                *c = divide((*c).into(), (*a).into(), u16::MAX.into()) as u16;
            }
        }),
        DynamicImage::ImageRgba32F(b) => b.pixels_mut().for_each(|p| {
            let [colour @ .., a] = &mut p.0;
            for c in colour {
                *c = if *a > 0.0 { *c / *a } else { 0.0 };
            }
        }),
        _ => {}
    }
    img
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
    let rgb = match resize(img, size) {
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
    };
    let mut out = Vec::new();
    for quality in PREVIEW_QUALITIES {
        out.clear();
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
mod tests {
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
        let p = process(&jpeg(3000, 2000), 100_000_000).unwrap();
        assert_eq!((p.width, p.height), (3000, 2000));
        assert!(!p.animated);
        assert_eq!(
            dims(p.display.as_ref().expect("a display copy")),
            (2048, 1365)
        );
        assert_eq!(dims(&p.thumb), (720, 480));
        let preview = image::load_from_memory(&p.preview).unwrap();
        assert_eq!((preview.width(), preview.height()), (1200, 800));
        assert_eq!(p.sha256, <[u8; 32]>::from(Sha256::digest(&p.original)));
    }

    #[test]
    fn a_wash_made_later_is_the_one_made_at_once() {
        let made = process(&jpeg(900, 600), 100_000_000).unwrap();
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
        let p = process(&jpeg(800, 600), 100_000_000).unwrap();
        assert!(p.display.is_none());
        assert_eq!(dims(&p.thumb), (640, 480));
    }

    #[test]
    fn orientation_turns_the_reported_size_and_the_copies() {
        // EXIF orientation 6: stored landscape, shown portrait.
        let mut exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01".to_vec();
        exif.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]);
        let input = with_segment(&jpeg(3000, 2000), 0xE1, &exif);
        let p = process(&input, 100_000_000).unwrap();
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
        let p = process(&with_segment(&jpeg(64, 64), 0xE2, &payload), 100_000_000).unwrap();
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
        let p = process(&with_segment(&jpeg(64, 64), 0xE2, &payload), 100_000_000).unwrap();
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
        let p = process(&png, 100_000_000).unwrap();
        let thumb = image::load_from_memory(&p.thumb).unwrap();
        assert!(thumb.color().has_alpha());

        let mut png = Vec::new();
        let img = image::RgbaImage::from_pixel(32, 32, image::Rgba([0, 0, 255, 255]));
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(img.as_raw(), 32, 32, image::ExtendedColorType::Rgba8)
            .unwrap();
        let p = process(&png, 100_000_000).unwrap();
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
        let p = process(&gif, 100_000_000).unwrap();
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
        let jpeg = process(&source, 100_000_000).unwrap().preview;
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
        let p = process(&png, 1_000_000).unwrap().preview;
        let shown = image::load_from_memory(&p).unwrap().into_rgb8();
        assert!(shown.pixels().all(|px| px.0.iter().all(|&c| c > 250)));

        let mut exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01".to_vec();
        exif.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]);
        let turned = process(&with_segment(&jpeg(300, 200), 0xE1, &exif), 1_000_000).unwrap();
        assert_eq!((turned.width, turned.height), (200, 300));
        let shown = image::load_from_memory(&turned.preview).unwrap();
        assert_eq!((shown.width(), shown.height()), (200, 300));
    }

    #[test]
    fn too_many_pixels_is_refused_before_decoding() {
        let err = process(&jpeg(2000, 1000), 1_000_000).err().unwrap();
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
        let p = process(&deep, 100_000_000).unwrap();
        // Opaque, so the alpha channel is dropped too.
        assert_eq!(
            image::load_from_memory(&p.thumb).unwrap().color(),
            image::ColorType::Rgb8
        );
        assert_eq!((p.width, p.height), (600, 400));
    }

    /// A 16-bit TIFF of `w`×`h`, with `tags` added to its directory.
    fn tiff(w: u32, h: u32, tags: &[(u16, &[u8])], orientation: u16, subfile: u32) -> Vec<u8> {
        use tiff::tags::Tag;
        let pixels: Vec<u16> = (0..w * h * 3).map(|n| (n * 257 % 65_521) as u16).collect();
        let mut out = Cursor::new(Vec::new());
        let mut encoder = tiff::encoder::TiffEncoder::new(&mut out).unwrap();
        let mut image = encoder
            .new_image::<tiff::encoder::colortype::RGB16>(w, h)
            .unwrap();
        let directory = image.encoder();
        directory.write_tag(Tag::Orientation, orientation).unwrap();
        directory.write_tag(Tag::NewSubfileType, subfile).unwrap();
        for (tag, value) in tags {
            directory.write_tag(Tag::Unknown(*tag), *value).unwrap();
        }
        image.write_data(&pixels).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_tiff_is_stored_as_a_png_of_its_pixels_without_its_metadata() {
        let mut profile = vec![0u8; 128];
        profile[16..20].copy_from_slice(b"RGB ");
        let tags: [(u16, &[u8]); 3] = [
            (700, b"<x:xmpmeta>secret</x:xmpmeta>"),
            (33723, b"secret IPTC"),
            (34675, &profile),
        ];
        let input = tiff(60, 40, &tags, 6, 0);
        let p = process(&input, 1_000_000).unwrap();
        assert_eq!((p.width, p.height), (40, 60), "turned upright");
        assert_eq!(sanitize::sniff(&p.original), Ok(Source::Png));
        assert!(!p.original.windows(6).any(|w| w == b"secret"));

        let stored = image::load_from_memory(&p.original).unwrap();
        assert_eq!(stored.color(), image::ColorType::Rgb16);
        assert_eq!(stored, image::load_from_memory(&input).unwrap());
        let mut decoder = decoder(&p.original, Source::Png).unwrap();
        assert_eq!(decoder.icc_profile().unwrap(), Some(profile));
        assert_eq!(decoder.orientation().unwrap(), Orientation::Rotate90);
    }

    #[test]
    fn a_tiff_profile_for_other_colours_is_left_off() {
        let mut profile = vec![0u8; 128];
        profile[16..20].copy_from_slice(b"CMYK");
        let p = process(&tiff(8, 8, &[(34675, &profile)], 1, 0), 1_000_000).unwrap();
        let mut decoder = decoder(&p.original, Source::Png).unwrap();
        assert_eq!(decoder.icc_profile().unwrap(), None);
    }

    #[test]
    fn a_small_tiff_keeps_a_profile_larger_than_its_pixels() {
        let mut profile = vec![0u8; 3000];
        profile[16..20].copy_from_slice(b"RGB ");
        let p = process(&tiff(8, 8, &[(34675, &profile)], 1, 0), 1_000_000).unwrap();
        let mut decoder = decoder(&p.original, Source::Png).unwrap();
        assert_eq!(decoder.icc_profile().unwrap(), Some(profile));
    }

    /// An 8×8 TIFF of one colour in four channels, with `tags` set over the
    /// encoder's own.
    fn four_channels(colour: [u8; 4], tags: &[(tiff::tags::Tag, u16)]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let mut encoder = tiff::encoder::TiffEncoder::new(&mut out).unwrap();
        let mut image = encoder
            .new_image::<tiff::encoder::colortype::RGBA8>(8, 8)
            .unwrap();
        for (tag, value) in tags {
            image.encoder().write_tag(*tag, *value).unwrap();
        }
        image.write_data(&colour.repeat(64)).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_tiff_premultiplied_by_its_alpha_is_stored_straight() {
        use tiff::tags::Tag;
        for (extra, colour) in [(1, [255, 128, 0, 128]), (2, [128, 64, 0, 128])] {
            let input = four_channels([128, 64, 0, 128], &[(Tag::ExtraSamples, extra)]);
            let p = process(&input, 1_000_000).unwrap();
            let stored = image::load_from_memory(&p.original).unwrap().into_rgba8();
            assert_eq!(stored.get_pixel(3, 3).0, colour, "ExtraSamples {extra}");
        }
        let clear = four_channels([0; 4], &[(Tag::ExtraSamples, 1)]);
        assert!(process(&clear, 1_000_000).is_ok());
    }

    #[test]
    fn a_tiff_tag_too_long_is_refused_unread() {
        // Orientation, which takes one value; and strip offsets, which take
        // one a strip.
        for (tag, len) in [(274, 65), (273, TIFF_CHUNKS as usize + 1)] {
            let long = vec![0u8; len];
            let mut input = tiff(8, 8, &[(700, &long)], 1, 0);
            let at = input
                .windows(8)
                .position(|w| w[..4] == [0xBC, 0x02, 1, 0] && w[4..] == (len as u32).to_le_bytes())
                .unwrap();
            input[at..at + 2].copy_from_slice(&(tag as u16).to_le_bytes());
            let err = process(&input, 1_000_000).err().unwrap();
            assert!(err.to_string().contains("too "), "{tag}: {err}");
        }
        assert!(tiff_tags(b"II*\0\x08\0\0\0\x01\0").is_err());
        assert!(tiff_tags(b"MM\0*\xFF\xFF\xFF\xFF").is_err());
    }

    #[test]
    fn a_bigtiff_directory_is_read_as_the_decoder_reads_it_or_refused() {
        let entry = b"\x01\x12\0\x03\0\0\0\0\0\0\0\x07\0\0\0\0\0\0\0\0";
        let big = |entries: u64| {
            let mut bytes = b"MM\0+\0\x08\0\0\0\0\0\0\0\0\0\x10".to_vec();
            bytes.extend(entries.to_be_bytes());
            bytes.extend(entry.repeat(entries as usize));
            bytes
        };
        assert_eq!(tiff_tags(&big(1)).unwrap(), [(274, 7)]);
        assert!(tiff_tags(&big(TIFF_TAGS)).is_ok());
        assert!(tiff_tags(&big(TIFF_TAGS + 1)).is_err());
        let mut unknown = big(2);
        unknown[27] = 0;
        let err = tiff_tags(&unknown).unwrap_err();
        assert!(err.to_string().contains("unknown type"), "{err}");
        let mut endless = big(1);
        endless[8..16].fill(0xFF);
        assert!(tiff_tags(&endless).is_err());
    }

    #[test]
    fn a_tiff_in_many_strips_is_read_and_they_count_towards_its_cost() {
        let strips = |rows: u32| {
            let mut out = Cursor::new(Vec::new());
            let mut encoder = tiff::encoder::TiffEncoder::new(&mut out).unwrap();
            let mut image = encoder
                .new_image::<tiff::encoder::colortype::Gray8>(1, 140_000)
                .unwrap();
            image.rows_per_strip(rows).unwrap();
            image.write_data(&vec![9; 140_000]).unwrap();
            cost(&out.into_inner(), 0, 1_000_000).unwrap()
        };
        assert_eq!(strips(1) - strips(140_000), 64 * 139_999);
    }

    #[test]
    fn a_tiff_row_of_extra_channels_too_long_to_hold_is_refused() {
        let wide = |width: u32| {
            let mut out = Cursor::new(Vec::new());
            let mut encoder = tiff::encoder::TiffEncoder::new(&mut out).unwrap();
            let mut image = encoder
                .new_image::<tiff::encoder::colortype::RGB8>(width, 1)
                .unwrap();
            image
                .extra_samples(&[tiff::tags::ExtraSamples::Unspecified; 37])
                .unwrap();
            image.write_data(&vec![9; width as usize * 40]).unwrap();
            out.into_inner()
        };
        assert!(process(&wide(1000), 1_000_000).is_ok());
        let long = wide((TIFF_ROW / 40 + 1) as u32);
        assert!(matches!(
            cost(&long, long.len() as u64, 1_000_000),
            Err(Reject::Unsupported(_))
        ));
    }

    #[test]
    fn a_tiff_that_unpacks_to_far_more_than_its_picture_is_refused() {
        use tiff::tags::Tag;
        // Every tile is the same few bytes of the file.
        let tiled = |width: u32, height: u32, tile: u32, samples: u16| {
            let mut out = Cursor::new(Vec::new());
            let mut encoder = tiff::encoder::TiffEncoder::new(&mut out).unwrap();
            let mut dir = encoder.image_directory().unwrap();
            let tiles = (width.div_ceil(tile) * height.div_ceil(16)) as usize;
            dir.write_tag(Tag::ImageWidth, width).unwrap();
            dir.write_tag(Tag::ImageLength, height).unwrap();
            dir.write_tag(Tag::BitsPerSample, &vec![8u16; samples.into()][..])
                .unwrap();
            dir.write_tag(Tag::Compression, 8u16).unwrap();
            dir.write_tag(Tag::PhotometricInterpretation, 2u16).unwrap();
            dir.write_tag(Tag::SamplesPerPixel, samples).unwrap();
            if samples > 3 {
                dir.write_tag(Tag::ExtraSamples, &vec![0u16; samples as usize - 3][..])
                    .unwrap();
            }
            dir.write_tag(Tag::TileWidth, tile).unwrap();
            dir.write_tag(Tag::TileLength, 16u32).unwrap();
            dir.write_tag(Tag::TileOffsets, &vec![8u32; tiles][..])
                .unwrap();
            dir.write_tag(Tag::TileByteCounts, &vec![8u32; tiles][..])
                .unwrap();
            dir.finish().unwrap();
            cost(&out.into_inner(), 0, 100_000_000)
        };
        for (width, height, tile, samples) in [(1, 5000, 65_536, 3), (4096, 4096, 256, 40)] {
            let err = tiled(width, height, tile, samples).unwrap_err();
            assert!(err.to_string().contains("padding"), "{err}");
        }
        // A small picture in one tile, a large one, and one with a few masks.
        for (width, height, tile, samples) in
            [(10, 10, 256, 3), (9001, 9001, 512, 3), (4096, 4096, 256, 8)]
        {
            tiled(width, height, tile, samples).unwrap();
        }
    }

    #[test]
    fn a_tiff_profile_counts_towards_its_cost_and_one_too_long_is_left_off() {
        let mut profile = vec![0u8; 1 << 20];
        profile[16..20].copy_from_slice(b"RGB ");
        let cost_with = |profile: &[u8]| {
            let input = tiff(8, 8, &[(34675, profile)], 1, 0);
            cost(&input, 0, 1_000_000).unwrap()
        };
        assert_eq!(cost_with(&profile) - cost_with(&[0]), 8 * ((1 << 20) - 1));
        profile.resize(TIFF_PROFILE as usize + 1, 0);
        let input = tiff(8, 8, &[(34675, &profile)], 1, 0);
        let p = process(&input, 1_000_000).unwrap();
        let mut decoder = decoder(&p.original, Source::Png).unwrap();
        assert_eq!(decoder.icc_profile().unwrap(), None);
    }

    #[test]
    fn thirty_two_bit_integers_are_not_taken_for_floating_point() {
        let mut out = Cursor::new(Vec::new());
        tiff::encoder::TiffEncoder::new(&mut out)
            .unwrap()
            .write_image::<tiff::encoder::colortype::RGB32>(8, 8, &[1 << 30; 192])
            .unwrap();
        let mut input = out.into_inner();
        // SampleFormat (339), as a tag nobody reads.
        let at = input
            .windows(8)
            .position(|w| w == [0x53, 0x01, 3, 0, 3, 0, 0, 0])
            .unwrap();
        input[at..at + 2].copy_from_slice(&340u16.to_le_bytes());
        let err = process(&input, 1_000_000).err().unwrap();
        assert!(matches!(err, Reject::Unsupported(_)), "{err}");
    }

    #[test]
    fn a_tiff_the_decoder_would_misread_is_refused_as_unsupported() {
        use tiff::tags::Tag;
        let refused: [&[(Tag, u16)]; 4] = [
            // Bits in reverse.
            &[(Tag::FillOrder, 2)],
            // A channel that is no alpha, under a predictor.
            &[(Tag::ExtraSamples, 0), (Tag::Predictor, 2)],
            // JPEG strips, then YCbCr.
            &[(Tag::Compression, 7)],
            &[(Tag::ExtraSamples, 0), (Tag::PhotometricInterpretation, 6)],
        ];
        for tags in refused {
            let err = process(&four_channels([9; 4], tags), 1_000_000)
                .err()
                .unwrap();
            assert!(matches!(err, Reject::Unsupported(_)), "{tags:?}: {err}");
        }
        // The same channel with no predictor is only left out.
        let plain = four_channels([9, 8, 7, 6], &[(Tag::ExtraSamples, 0)]);
        let p = process(&plain, 1_000_000).unwrap();
        let stored = image::load_from_memory(&p.original).unwrap().into_rgb8();
        assert_eq!(stored.get_pixel(3, 3).0, [9, 8, 7]);
    }

    #[test]
    fn a_floating_point_tiff_is_stored_at_sixteen_bits() {
        let img = image::Rgb32FImage::from_pixel(8, 8, image::Rgb([0.0, 0.5, 1.0]));
        let mut input = Cursor::new(Vec::new());
        DynamicImage::ImageRgb32F(img)
            .write_to(&mut input, image::ImageFormat::Tiff)
            .unwrap();
        let p = process(input.get_ref(), 1_000_000).unwrap();
        let stored = image::load_from_memory(&p.original).unwrap();
        assert_eq!(stored.color(), image::ColorType::Rgb16);
        assert_eq!(stored.into_rgb16().get_pixel(0, 0).0, [0, 32768, 65535]);
    }

    #[test]
    fn a_camera_raw_file_is_refused_rather_than_shown_as_its_preview() {
        for raw in [
            tiff(16, 12, &[], 1, 1),
            tiff(16, 12, &[(50706, &[1, 4, 0, 0])], 1, 0),
        ] {
            let err = process(&raw, 1_000_000).err().unwrap();
            assert!(matches!(err, Reject::Unsupported(_)), "{err}");
            assert!(matches!(
                cost(&raw, raw.len() as u64, 1_000_000),
                Err(Reject::Unsupported(_))
            ));
        }
    }

    #[tokio::test]
    async fn a_tiff_whose_header_follows_its_pixels_is_sized_from_the_whole_file() {
        let input = tiff(1200, 800, &[], 1, 0);
        let size = input.len() as u64;
        assert!(size > HEAD);
        assert!(matches!(
            cost(&input[..HEAD as usize], size, 100_000_000),
            Err(Reject::Broken(_))
        ));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scan");
        std::fs::write(&path, &input).unwrap();
        let cost = cost_of(&path, size, 100_000_000).await.unwrap();
        // The file, its PNG and that PNG cleaned, and the pixels.
        assert!(cost > 4 * size);
    }

    #[test]
    fn garbage_is_refused_with_a_reason() {
        assert!(matches!(
            process(b"hello", 1_000_000),
            Err(Reject::Unsupported(_))
        ));
        let mut truncated = jpeg(64, 64);
        truncated.truncate(200);
        assert!(matches!(
            process(&truncated, 1_000_000),
            Err(Reject::Broken(_))
        ));
    }
}
