//! What a photo's files say of it: when, where and with what it was taken, and what an editor wrote of it.
//!
//! A JPEG and nearly every raw hold the same thing, a small TIFF, and differ in where it starts, so it is found and its
//! few values are sought out, without reading the picture. Read by a worker, from files of strangers: whatever makes no
//! sense is left out, and nothing here fails.

use std::io::{Read, Seek, SeekFrom};

use crate::format::Format;

mod heif;
mod xmp;

/// All of it optional: a file says what it says. This is what `photos.said` holds, never edited.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Details {
    /// By the camera's clock: `2026-05-01T12:34:56`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub taken: Option<String>,
    /// The time zone that clock was set to, if it recorded one: `+01:00`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub make: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lens: Option<String>,
    /// In millimetres.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focal_length: Option<f64>,
    /// The f-number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aperture: Option<f64>,
    /// In seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exposure: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iso: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    /// How the picture is turned, as Exif numbers it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orientation: Option<u8>,
    /// From an editor: 0 to 5, or -1 for a reject.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<i8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Place {
    /// Degrees, north and east positive.
    pub latitude: f64,
    pub longitude: f64,
    /// Metres above the sea.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude: Option<f64>,
}

impl Place {
    fn valid(self) -> Option<Self> {
        let fits = self.latitude.abs() <= 90.0 && self.longitude.abs() <= 180.0;
        // Nowhere on earth takes photos there, and cameras without a fix write it.
        (fits && (self.latitude, self.longitude) != (0.0, 0.0)).then_some(self)
    }
}

/// The longest name kept, in characters.
const NAME_MAX: usize = 200;
const KEYWORDS_MAX: usize = 500;

impl Details {
    /// What `path` says, being a `format`.
    pub fn of(path: &std::path::Path, format: Format) -> Self {
        let Ok(file) = std::fs::File::open(path) else {
            return Self::default();
        };
        Self::read(std::io::BufReader::new(file), format)
    }

    pub fn read(mut file: impl Read + Seek, format: Format) -> Self {
        let file = &mut file;
        match format {
            Format::Jpeg => jpeg(file, 0),
            Format::Tiff => tiff(file, 0),
            Format::Png => png(file),
            Format::Webp => webp(file),
            Format::Heif => heif::exif(file).and_then(|at| tiff(file, at)),
            Format::Raw => raw(file),
            Format::Xmp => {
                let mut text = Vec::new();
                let read = file.take(xmp::MAX).read_to_end(&mut text);
                read.ok().map(|_| xmp::read(&text))
            }
            Format::Gif | Format::Mp4 | Format::Matroska => None,
        }
        .unwrap_or_default()
        .sane()
    }

    /// These, and of `other` what these leave out.
    pub fn or(self, other: Self) -> Self {
        Self {
            taken: self.taken.or(other.taken),
            zone: self.zone.or(other.zone),
            make: self.make.or(other.make),
            model: self.model.or(other.model),
            serial: self.serial.or(other.serial),
            lens: self.lens.or(other.lens),
            focal_length: self.focal_length.or(other.focal_length),
            aperture: self.aperture.or(other.aperture),
            exposure: self.exposure.or(other.exposure),
            iso: self.iso.or(other.iso),
            place: self.place.or(other.place),
            orientation: self.orientation.or(other.orientation),
            rating: self.rating.or(other.rating),
            label: self.label.or(other.label),
            keywords: if self.keywords.is_empty() {
                other.keywords
            } else {
                self.keywords
            },
            title: self.title.or(other.title),
            caption: self.caption.or(other.caption),
        }
    }

    /// Only what could be true, at no more than a length worth keeping: a worker's word is checked by this too.
    pub fn sane(mut self) -> Self {
        let name = |text: Option<String>, max: usize| {
            text.map(|t| {
                let t: String = t
                    .chars()
                    .filter(|c| !c.is_control() || *c == '\n')
                    .take(max)
                    .collect();
                t.trim().to_string()
            })
            .filter(|t| !t.is_empty())
        };
        let above = |n: Option<f64>| n.filter(|n| n.is_finite() && *n > 0.0);
        self.taken = self.taken.filter(|t| millis(t).is_some());
        self.zone = self.zone.and_then(|z| zone(&z));
        self.make = name(self.make, NAME_MAX);
        self.model = name(self.model, NAME_MAX);
        self.serial = name(self.serial, NAME_MAX);
        self.lens = name(self.lens, NAME_MAX);
        self.focal_length = above(self.focal_length);
        self.aperture = above(self.aperture);
        self.exposure = above(self.exposure);
        self.iso = self.iso.filter(|n| *n > 0);
        self.place = self.place.and_then(Place::valid);
        self.orientation = self.orientation.filter(|o| (1..=8).contains(o));
        self.rating = self.rating.filter(|r| (-1..=5).contains(r));
        self.label = name(self.label, NAME_MAX);
        self.title = name(self.title, crate::db::TITLE_MAX);
        self.caption = name(self.caption, crate::db::TEXT_MAX);
        self.keywords = std::mem::take(&mut self.keywords)
            .into_iter()
            .filter_map(|k| name(Some(k), NAME_MAX))
            .take(KEYWORDS_MAX)
            .collect();
        self
    }

    /// When it was taken by the camera's clock, in milliseconds as though that were UTC.
    pub fn at(&self) -> Option<i64> {
        self.taken.as_deref().and_then(millis)
    }
}

/// Days from 1970-01-01 to a date, after Howard Hinnant's `days_from_civil`.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// The date a time in milliseconds falls on, as `2026-05-01`.
pub fn date(ms: i64) -> String {
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// `2026-05-01T12:34:56` in milliseconds, as though it were UTC. `None` when there is no such time.
fn millis(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() != 19 || b[10] != b'T' || [b[4], b[7]] != *b"--" || [b[13], b[16]] != *b"::" {
        return None;
    }
    let n = |at: std::ops::Range<usize>| -> Option<i64> {
        let digits = &b[at];
        digits
            .iter()
            .all(u8::is_ascii_digit)
            .then(|| digits.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0')))
    };
    let (year, month, day) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hour, minute, second) = (n(11..13)?, n(14..16)?, n(17..19)?);
    let real = (1826..=9999).contains(&year)
        && (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour < 24
        && minute < 60
        && second < 61;
    let ms = (days(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second) * 1000;
    // The 31st of a month of thirty is a day of the next.
    (real && date(ms).as_bytes()[8..10] == b[8..10] || second == 60).then_some(ms)
}

/// Exif's `2026:05:01 12:34:56`, or XMP's and ffprobe's `2026-05-01T12:34:56.78+01:00`, as [`Details::taken`] has it.
fn time(text: &str) -> Option<String> {
    let b = text.trim().as_bytes().get(..19)?;
    let mut time = b.to_vec();
    (time[4], time[7], time[10]) = (b'-', b'-', b'T');
    let time = String::from_utf8(time).ok()?;
    millis(&time)?;
    Some(time)
}

/// A time zone, as `+01:00`: from that, `+0100`, or the end of a time that has one.
fn zone(text: &str) -> Option<String> {
    let text = text.trim();
    if text.ends_with('Z') {
        return Some("+00:00".into());
    }
    let at = text.rfind(['+', '-'])?;
    let digits: String = text[at + 1..]
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    let (hours, minutes) = (digits.get(..2)?, digits.get(2..4)?);
    let real = digits.len() == 4 && hours <= "14" && minutes < "60";
    real.then(|| format!("{}{hours}:{minutes}", &text[at..=at]))
}

/// A video's, from the tags ffprobe finds in its container.
pub fn of_tags(tags: &std::collections::HashMap<String, String>) -> Details {
    let tag = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| tags.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)))
            .map(|(_, value)| value.as_str())
    };
    // An iPhone's own tag has the clock on the wall and its zone; the container's is in UTC.
    let taken = tag(&["com.apple.quicktime.creationdate", "creation_time", "date"]);
    let place = tag(&[
        "com.apple.quicktime.location.ISO6709",
        "location",
        "location-eng",
    ]);
    Details {
        taken: taken.and_then(time),
        zone: taken.filter(|t| t.len() > 19).and_then(|t| zone(&t[19..])),
        make: tag(&["com.apple.quicktime.make", "make"]).map(Into::into),
        model: tag(&["com.apple.quicktime.model", "model"]).map(Into::into),
        place: place.and_then(iso6709),
        ..Details::default()
    }
    .sane()
}

/// `+51.5074-000.1278+035.000/`.
fn iso6709(text: &str) -> Option<Place> {
    let text = text.trim_end_matches('/');
    let mut starts: Vec<usize> = text.match_indices(['+', '-']).map(|(at, _)| at).collect();
    starts.push(text.len());
    let numbers: Vec<f64> = starts
        .windows(2)
        .map_while(|w| text[w[0]..w[1]].parse().ok())
        .collect();
    Place {
        latitude: *numbers.first()?,
        longitude: *numbers.get(1)?,
        altitude: numbers.get(2).copied(),
    }
    .valid()
}

fn take<const N: usize>(file: &mut (impl Read + Seek), at: u64) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    file.seek(SeekFrom::Start(at)).ok()?;
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

/// Up to `length` bytes at `at`.
fn bytes(file: &mut (impl Read + Seek), at: u64, length: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(at)).ok()?;
    file.take(length).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The segments before a JPEG's picture. More than any has is a file made to be slow to read.
const SEGMENTS: usize = 1000;

fn jpeg(file: &mut (impl Read + Seek), start: u64) -> Option<Details> {
    const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
    if take(file, start)? != [0xff, 0xd8] {
        return None;
    }
    let mut at = start + 2;
    let (mut exif, mut packet) = (None, None);
    for _ in 0..SEGMENTS {
        match take::<4>(file, at) {
            Some([0xff, 0xff, ..]) => at += 1,
            Some([0xff, 0xe1, high, low]) => {
                let length = u64::from(u16::from_be_bytes([high, low]));
                let body = bytes(file, at + 4, length.saturating_sub(2))?;
                if body.starts_with(b"Exif\0") && exif.is_none() {
                    exif = tiff(file, at + 10);
                } else if let Some(text) = body.strip_prefix(XMP) {
                    packet = Some(xmp::read(text));
                }
                at += 2 + length;
            }
            Some([0xff, kind, high, low]) if kind != 0xda => {
                at += 2 + u64::from(u16::from_be_bytes([high, low]));
            }
            // The picture.
            _ => break,
        }
    }
    Some(exif.unwrap_or_default().or(packet.unwrap_or_default()))
}

fn raw(file: &mut (impl Read + Seek)) -> Option<Details> {
    let head = bytes(file, 0, 100)?;
    if head.starts_with(b"FUJIFILM") {
        // A RAF says where the JPEG inside it is.
        let at = u32::from_be_bytes(take(file, 84)?);
        return jpeg(file, at.into());
    }
    if head.get(4..12) == Some(b"ftypcrx ") {
        return cr3(file);
    }
    if head.starts_with(b"\0MRM") {
        return minolta(file);
    }
    let details = tiff(file, 0)?;
    if !head.starts_with(b"IIU\0") {
        return Some(details);
    }
    // Panasonic's and Leica's own place for it.
    let block = Block::open(file, 0)?;
    let first = block.first(file)?;
    Some(details.or(Details {
        iso: block.whole(&first, PANASONIC_ISO),
        ..Details::default()
    }))
}

/// An MRW is blocks one after another, each a name and a length, and one of them is a TIFF.
fn minolta(file: &mut (impl Read + Seek)) -> Option<Details> {
    let mut at = 8;
    for _ in 0..SEGMENTS {
        let [a, b, c, d, length @ ..] = take::<8>(file, at)?;
        if [a, b, c, d] == *b"\0TTW" {
            return tiff(file, at + 8);
        }
        at += 8 + u64::from(u32::from_be_bytes(length));
    }
    None
}

/// A CR3 is boxes in boxes, one of which is Canon's and holds a TIFF for each directory.
fn cr3(file: &mut (impl Read + Seek)) -> Option<Details> {
    const CANON: [u8; 16] = *b"\x85\xc0\xb6\x87\x82\x0f\x11\xe0\x81\x11\xf4\xce\x46\x2b\x6a\x48";
    let end = file.seek(SeekFrom::End(0)).ok()?;
    let moov = heif::find(file, 0, end, *b"moov")?;
    let canon = heif::find(file, moov.start, moov.end, *b"uuid")?;
    if take(file, canon.start)? != CANON {
        return None;
    }
    let mut details = Details::default();
    for (name, read) in [
        (
            *b"CMT1",
            Block::camera as fn(&Block, &mut _, &[Entry]) -> Details,
        ),
        (*b"CMT2", Block::exposure),
        (*b"CMT4", Block::located),
    ] {
        let found = heif::find(file, canon.start + 16, canon.end, name)
            .and_then(|at| Block::open(file, at.start))
            .and_then(|block| {
                let first = block.first(file)?;
                Some(read(&block, file, &first))
            });
        details = details.or(found.unwrap_or_default());
    }
    Some(details)
}

/// A PNG's `eXIf` chunk.
fn png(file: &mut (impl Read + Seek)) -> Option<Details> {
    let mut at = 8;
    for _ in 0..SEGMENTS {
        let [a, b, c, d, name @ ..] = take::<8>(file, at)?;
        if name == *b"eXIf" {
            return tiff(file, at + 8);
        }
        at += 12 + u64::from(u32::from_be_bytes([a, b, c, d]));
    }
    None
}

/// A WebP's `EXIF` chunk, which some writers begin as a JPEG's does.
fn webp(file: &mut (impl Read + Seek)) -> Option<Details> {
    let mut at = 12;
    for _ in 0..SEGMENTS {
        let [a, b, c, d, length @ ..] = take::<8>(file, at)?;
        if [a, b, c, d] == *b"EXIF" {
            let prefixed = take::<6>(file, at + 8)? == *b"Exif\0\0";
            return tiff(file, at + if prefixed { 14 } else { 8 });
        }
        let length = u64::from(u32::from_le_bytes(length));
        at += 8 + length + length % 2;
    }
    None
}

fn tiff(file: &mut (impl Read + Seek), base: u64) -> Option<Details> {
    let block = Block::open(file, base)?;
    let first = block.first(file)?;
    let mut below = |tag: u16| {
        block
            .entry(&first, tag)
            .and_then(|e| block.directory(file, block.four(e, 8)))
            .unwrap_or_default()
    };
    let (exif, gps) = (below(EXIF), below(GPS));
    let mut details = block
        .exposure(file, &exif)
        .or(block.camera(file, &first))
        // Some old raws keep these in the first directory.
        .or(block.exposure(file, &first))
        .or(block.located(file, &gps));
    if let Some(entry) = block.entry(&first, XMP) {
        let length = u64::from(block.four(entry, 4)).min(self::xmp::MAX);
        let at = block.base + u64::from(block.four(entry, 8));
        details = details.or(xmp::read(&bytes(file, at, length).unwrap_or_default()));
    }
    Some(details)
}

const MAKE: u16 = 0x010f;
const MODEL: u16 = 0x0110;
const ORIENTATION: u16 = 0x0112;
const XMP: u16 = 0x02bc;
const EXPOSURE: u16 = 0x829a;
const F_NUMBER: u16 = 0x829d;
const EXIF: u16 = 0x8769;
const GPS: u16 = 0x8825;
const ISO: u16 = 0x8827;
const EXPOSURE_INDEX: u16 = 0x8832;
const ISO_SPEED: u16 = 0x8833;
const TAKEN: u16 = 0x9003;
const ZONE: u16 = 0x9010;
const ZONE_TAKEN: u16 = 0x9011;
const FOCAL_LENGTH: u16 = 0x920a;
const SERIAL: u16 = 0xa431;
const LENS: u16 = 0xa434;
const DNG_SERIAL: u16 = 0xc62f;
const PANASONIC_ISO: u16 = 0x0017;

type Entry = [u8; 12];

/// A TIFF somewhere in a file. Positions inside it count from its start.
struct Block {
    base: u64,
    little: bool,
}

impl Block {
    fn open(file: &mut (impl Read + Seek), base: u64) -> Option<Self> {
        let little = match &take::<2>(file, base)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        Some(Self { base, little })
    }

    fn two(&self, from: &[u8], at: usize) -> u16 {
        let bytes = [from[at], from[at + 1]];
        if self.little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        }
    }

    fn four(&self, from: &[u8], at: usize) -> u32 {
        let bytes = [from[at], from[at + 1], from[at + 2], from[at + 3]];
        if self.little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        }
    }

    fn first(&self, file: &mut (impl Read + Seek)) -> Option<Vec<Entry>> {
        let start = self.four(&take::<4>(file, self.base + 4)?, 0);
        self.directory(file, start)
    }

    fn directory(&self, file: &mut (impl Read + Seek), at: u32) -> Option<Vec<Entry>> {
        let count = self.two(&take::<2>(file, self.base + u64::from(at))?, 0);
        let mut entries = vec![[0; 12]; usize::from(count)];
        file.read_exact(entries.as_flattened_mut()).ok()?;
        Some(entries)
    }

    fn entry<'a>(&self, directory: &'a [Entry], tag: u16) -> Option<&'a Entry> {
        directory.iter().find(|e| self.two(*e, 0) == tag)
    }

    fn text(&self, file: &mut (impl Read + Seek), directory: &[Entry], tag: u16) -> Option<String> {
        let entry = self.entry(directory, tag)?;
        let length = self.four(entry, 4).min(256);
        let bytes = if length <= 4 {
            entry[8..8 + length as usize].to_vec()
        } else {
            let at = self.base + u64::from(self.four(entry, 8));
            bytes(file, at, length.into())?
        };
        // What follows the first NUL is left over from something else.
        let text = bytes.split(|b| *b == 0).next()?;
        let text = String::from_utf8_lossy(text).trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    /// The whole number an entry holds in itself.
    fn whole(&self, directory: &[Entry], tag: u16) -> Option<u32> {
        let entry = self.entry(directory, tag)?;
        match self.two(entry, 2) {
            1 => Some(entry[8].into()),
            3 => Some(self.two(entry, 8).into()),
            4 => Some(self.four(entry, 8)),
            _ => None,
        }
    }

    /// The fractions an entry points to, `N` of them.
    fn fractions<const N: usize>(
        &self,
        file: &mut (impl Read + Seek),
        directory: &[Entry],
        tag: u16,
    ) -> Option<[f64; N]> {
        let entry = self.entry(directory, tag)?;
        if !matches!(self.two(entry, 2), 5 | 10) || self.four(entry, 4) < N as u32 {
            return None;
        }
        let at = self.base + u64::from(self.four(entry, 8));
        let mut out = [0.0; N];
        for (i, out) in out.iter_mut().enumerate() {
            let pair = take::<8>(file, at + 8 * i as u64)?;
            let (over, under) = (self.four(&pair, 0), self.four(&pair, 4));
            // Nothing over nothing is a camera with no fix, and no lens.
            if under == 0 {
                return None;
            }
            *out = f64::from(over) / f64::from(under);
        }
        Some(out)
    }

    fn camera(&self, file: &mut (impl Read + Seek), first: &[Entry]) -> Details {
        Details {
            make: self.text(file, first, MAKE),
            model: self.text(file, first, MODEL),
            serial: self.text(file, first, DNG_SERIAL),
            orientation: self
                .whole(first, ORIENTATION)
                .and_then(|o| u8::try_from(o).ok()),
            ..Details::default()
        }
    }

    fn exposure(&self, file: &mut (impl Read + Seek), exif: &[Entry]) -> Details {
        let mut one = |tag| self.fractions::<1>(file, exif, tag).map(|[n]| n);
        let (exposure, aperture, focal_length) = (one(EXPOSURE), one(F_NUMBER), one(FOCAL_LENGTH));
        // What does not fit the old tag is 65535 there, and in the newer ones.
        let iso = self.whole(exif, ISO).filter(|n| *n != 65_535);
        Details {
            taken: self.text(file, exif, TAKEN).and_then(|t| time(&t)),
            zone: self
                .text(file, exif, ZONE_TAKEN)
                .or_else(|| self.text(file, exif, ZONE)),
            serial: self.text(file, exif, SERIAL),
            lens: self
                .text(file, exif, LENS)
                .filter(|l| !l.starts_with("---")),
            exposure,
            aperture,
            focal_length,
            iso: iso
                .or_else(|| self.whole(exif, ISO_SPEED))
                .or_else(|| self.whole(exif, EXPOSURE_INDEX)),
            ..Details::default()
        }
    }

    fn located(&self, file: &mut (impl Read + Seek), gps: &[Entry]) -> Details {
        let mut degrees = |tag, negative: &str| {
            let [d, m, s] = self.fractions::<3>(file, gps, tag)?;
            let sign = self.text(file, gps, tag - 1)?;
            let degrees = d + m / 60.0 + s / 3600.0;
            Some(if sign == negative { -degrees } else { degrees })
        };
        let (latitude, longitude) = (degrees(2, "S"), degrees(4, "W"));
        let below = self.whole(gps, 5) == Some(1);
        let altitude = self
            .fractions::<1>(file, gps, 6)
            .map(|[a]| if below { -a } else { a });
        Details {
            place: latitude.zip(longitude).and_then(|(latitude, longitude)| {
                Place {
                    latitude,
                    longitude,
                    altitude,
                }
                .valid()
            }),
            ..Details::default()
        }
    }
}

#[cfg(test)]
pub mod tests;
