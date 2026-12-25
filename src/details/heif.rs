//! Boxes in boxes: finding the Exif in a HEIC or an AVIF, and the parts of a CR3.

use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

use super::{bytes, take};

/// Where the contents of the first box of a kind are, between `at` and `end`.
pub fn find(
    file: &mut (impl Read + Seek),
    mut at: u64,
    end: u64,
    kind: [u8; 4],
) -> Option<Range<u64>> {
    while at + 8 <= end {
        let [a, b, c, d, name @ ..] = take::<8>(file, at)?;
        let (header, length) = match u32::from_be_bytes([a, b, c, d]) {
            0 => (8, end - at),
            1 => (16, u64::from_be_bytes(take(file, at + 8)?)),
            length => (8, length.into()),
        };
        if length < header || length > end - at {
            return None;
        }
        if name == kind {
            return Some(at + header..at + length);
        }
        at += length;
    }
    None
}

/// A big-endian number of up to eight bytes, taken off the front.
fn number(from: &mut &[u8], width: usize) -> Option<u64> {
    let (n, rest) = from.split_at_checked(width)?;
    *from = rest;
    Some(n.iter().fold(0, |n, b| n << 8 | u64::from(*b)))
}

/// The most a picture's lists of its items take. A tiled one from a phone has under a hundred items.
const LISTS: u64 = 1 << 20;

/// Where the TIFF in a HEIF's Exif item starts.
pub fn exif(file: &mut (impl Read + Seek)) -> Option<u64> {
    let end = file.seek(SeekFrom::End(0)).ok()?;
    let meta = find(file, 0, end, *b"meta")?;
    // `meta` has a version and flags before what is in it.
    let mut list = |kind| {
        let at = find(file, meta.start + 4, meta.end, kind)?;
        bytes(file, at.start, (at.end - at.start).min(LISTS))
    };
    let item = item(&list(*b"iinf")?)?;
    let at = location(&list(*b"iloc")?, item)?;
    // The item begins with how far in the TIFF is, past "Exif\0\0" as a rule.
    let skipped = u32::from_be_bytes(take(file, at)?);
    Some(at + 4 + u64::from(skipped))
}

/// The Exif item's id, from the list of items.
fn item(iinf: &[u8]) -> Option<u64> {
    let version = *iinf.first()?;
    let mut rest = iinf.get(4..)?;
    let count = number(&mut rest, if version == 0 { 2 } else { 4 })?;
    for _ in 0..count {
        let length = usize::try_from(number(&mut &*rest, 4)?).ok()?;
        let entry = rest.get(..length)?;
        rest = &rest[length..];
        // `infe`, whose second version on names a type.
        let mut fields = entry.get(12..)?;
        let id = number(&mut fields, if entry[8] < 3 { 2 } else { 4 })?;
        if entry[8] >= 2 && fields.get(2..6) == Some(b"Exif") {
            return Some(id);
        }
    }
    None
}

/// Where item `wanted` is in the file, from the list of their places.
fn location(iloc: &[u8], wanted: u64) -> Option<u64> {
    let version = *iloc.first()?;
    let mut rest = iloc.get(4..)?;
    let widths = number(&mut rest, 2)?;
    let width = |shift: u32| (widths >> shift & 0xf) as usize;
    let (offset, length, base) = (width(12), width(8), width(4));
    let index = if version == 0 { 0 } else { width(0) };
    let count = number(&mut rest, if version < 2 { 2 } else { 4 })?;
    for _ in 0..count {
        let id = number(&mut rest, if version < 2 { 2 } else { 4 })?;
        // 0 is from the start of the file: the only way an Exif item is kept in practice.
        let method = if version == 0 {
            0
        } else {
            number(&mut rest, 2)? & 0xf
        };
        number(&mut rest, 2)?;
        let base = number(&mut rest, base)?;
        let extents = number(&mut rest, 2)?;
        for extent in 0..extents {
            number(&mut rest, index)?;
            let at = number(&mut rest, offset)?;
            number(&mut rest, length)?;
            if id == wanted && extent == 0 {
                return (method == 0).then(|| base.checked_add(at)).flatten();
            }
        }
    }
    None
}
