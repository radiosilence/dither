//! The pictures a camera puts in its raws: JPEGs, which are what is shown of one. Developing the raw itself is left to
//! the editors that do it well.

use std::borrow::Cow;

/// A JPEG in a raw, from where it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Embedded {
    pub start: usize,
    pub width: u32,
    pub height: u32,
}

impl Embedded {
    /// It, and what follows it, in the `raw` it was found in. Minolta and Epson write another byte over its first.
    pub fn of(self, raw: &[u8]) -> Cow<'_, [u8]> {
        let jpeg = &raw[self.start..];
        if jpeg[0] == 0xff {
            return Cow::Borrowed(jpeg);
        }
        let mut whole = jpeg.to_vec();
        whole[0] = 0xff;
        Cow::Owned(whole)
    }
}

/// The most of them there are. A maker puts in two or three.
const MOST: usize = 64;

/// The JPEGs in `raw`, the largest first. Every maker keeps them somewhere else, so they are found by how they begin
/// and by a header that makes sense, which bytes that happen to look like one do not have.
pub fn pictures(raw: &[u8]) -> Vec<Embedded> {
    let mut found = Vec::new();
    let mut at = 1;
    // By its second byte on, since its first may have been written over.
    while let Some(next) = raw
        .get(at..)
        .and_then(|rest| rest.windows(2).position(|w| w == [0xd8, 0xff]))
    {
        let start = at + next - 1;
        at = start + 3;
        if raw[start] != 0xff && raw.get(start + 3) != Some(&0xdb) {
            continue;
        }
        found.extend(size(&raw[start..]).map(|(width, height)| Embedded {
            start,
            width,
            height,
        }));
        if found.len() == MOST {
            break;
        }
    }
    found.sort_by_key(|p| std::cmp::Reverse(u64::from(p.width) * u64::from(p.height)));
    found
}

/// The size of the picture that `jpeg` begins, if it is one to look at: three colours, of eight bits. A raw's own data
/// can be a JPEG too, a lossless one.
fn size(jpeg: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    // A picture's header comes within a few segments.
    for _ in 0..100 {
        let &[0xff, kind, high, low] = jpeg.get(at..at + 4)? else {
            return None;
        };
        let length = usize::from(u16::from_be_bytes([high, low]));
        let two = |i: usize| {
            Some(u32::from(u16::from_be_bytes([
                *jpeg.get(i)?,
                *jpeg.get(i + 1)?,
            ])))
        };
        match kind {
            0xff => {
                at += 1;
                continue;
            }
            0xc0..=0xc2 => {
                let fits = *jpeg.get(at + 4)? == 8 && *jpeg.get(at + 9)? == 3;
                let (height, width) = (two(at + 5)?, two(at + 7)?);
                return (fits && width > 0 && height > 0).then_some((width, height));
            }
            0xc4 | 0xdb | 0xdd | 0xe0..=0xef | 0xfe if length >= 2 => at += 2 + length,
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut out)
            .encode_image(&image::RgbImage::new(width, height))
            .unwrap();
        out
    }

    #[test]
    fn the_largest_picture_in_a_raw_comes_first() {
        let (small, large) = (jpeg(16, 12), jpeg(64, 48));
        let mut raw = b"II*\0 and the raw's own directories \xff\xd8\xff nothing".to_vec();
        raw.extend(&small);
        // The raw's own data, a lossless JPEG.
        raw.extend(b"\xff\xd8\xff\xc3\x00\x11\x0e\x10\x00\x10\x00\x02");
        let start = raw.len();
        raw.extend(&large);
        raw.extend(b"and what follows it");
        let found = pictures(&raw);
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0],
            Embedded {
                start,
                width: 64,
                height: 48
            }
        );
        assert_eq!((found[1].width, found[1].height), (16, 12));
    }

    #[test]
    fn a_picture_whose_first_byte_was_written_over_is_found_and_mended() {
        let picture = jpeg(16, 12);
        // One that begins with its tables, as those do, rather than with a JFIF header.
        let at = picture.windows(2).position(|w| w == [0xff, 0xdb]).unwrap();
        let tables = &picture[at..at + 2 + usize::from(picture[at + 3])];
        let picture = [b"\xff\xd8", tables, &picture[2..]].concat();
        let mut raw = b"\0MRM and the rest".to_vec();
        let start = raw.len();
        raw.extend(&picture);
        raw[start] = 0x02;
        let found = pictures(&raw);
        assert_eq!((found.len(), found[0].start), (1, start));
        assert_eq!(found[0].of(&raw)[..], picture[..]);
    }

    #[test]
    fn a_raw_without_a_picture_has_none() {
        assert!(pictures(b"").is_empty());
        assert!(pictures(b"\xff\xd8").is_empty());
        assert!(pictures(&[0xff; 4096]).is_empty());
        assert!(pictures(b"\xff\xd8\xff\xe0\x00\x00\xff\xd8\xff").is_empty());
    }
}
