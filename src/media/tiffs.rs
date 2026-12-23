//! TIFFs: what one may hold, and the PNG made of it.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder};

use super::{Reject, check_size, decoder};
use crate::sanitize::Source;

pub(super) const TIFF_KIND: &str =
    "this kind of TIFF isn't supported: save it as RGB, without JPEG compression";

/// The longest TIFF colour profile kept.
pub(super) const TIFF_PROFILE: u64 = 4 << 20;

/// The longest row held whole to drop a TIFF's extra channels from it.
pub(super) const TIFF_ROW: u64 = 16 << 20;

/// The most strips or tiles a TIFF may be in: 100 megapixels in the smallest
/// tiles there are take fewer.
pub(super) const TIFF_CHUNKS: u64 = 1 << 19;

/// How many times the bytes of its picture a TIFF may unpack to, once that is
/// more than `TIFF_PADDING`.
const TIFF_WASTE: u128 = 8;

/// What any TIFF may unpack to, however small its picture.
const TIFF_PADDING: u128 = 256 << 20;

/// The most tags a TIFF's directory may hold.
pub(super) const TIFF_TAGS: u64 = 4096;

/// The tags of a TIFF's first directory, each with how many values it says it
/// has, without reading any. It refuses a directory that runs past `bytes`,
/// is too long, or that the decoder would read differently.
pub(super) fn tiff_tags(bytes: &[u8]) -> Result<Vec<(u16, u64)>, Reject> {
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
pub(super) fn open_tiff(bytes: &[u8]) -> Result<tiff::decoder::Decoder<Cursor<&[u8]>>, Reject> {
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
pub(super) fn tiff_profile(bytes: &[u8]) -> u64 {
    let profile = tiff::tags::Tag::IccProfile.to_u16();
    tiff_tags(bytes)
        .into_iter()
        .flatten()
        .find(|&(tag, len)| tag == profile && len <= TIFF_PROFILE)
        .map_or(0, |(_, len)| len)
}

/// The strips or tiles a TIFF says it is in.
pub(super) fn tiff_chunks(bytes: &[u8]) -> u64 {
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

/// A TIFF's first image as a PNG, at its own depth up to the 16 bits a
/// channel PNG holds, with its colour profile when that still describes the
/// pixels: CMYK ones have been converted to RGB. Colours multiplied by their
/// alpha, which a TIFF may hold and a PNG may not, are divided by it again.
pub(super) fn tiff_to_png(bytes: &[u8], max_pixels: u64) -> Result<Vec<u8>, Reject> {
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

#[cfg(test)]
mod tests;
