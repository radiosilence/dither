//! What an uploaded file is. Whatever it is, it is kept as it came; its format says what a worker shows of it.

use crate::sanitize::{Container, Kind, Source, sniff, sniff_video};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Jpeg,
    Png,
    Gif,
    Webp,
    Tiff,
    /// HEIC, and AVIF, which is the same container.
    Heif,
    /// A camera's own, of any maker. Shown by the JPEG the camera put in it.
    Raw,
    /// What an editor knows of the photo beside it.
    Xmp,
    /// MP4, MOV, M4V and 3GP.
    Mp4,
    Matroska,
}

/// What making a file's pictures takes of a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Task {
    /// Nothing but itself.
    Picture,
    /// ffmpeg, for one picture.
    Heif,
    /// ffmpeg, for as long as a conversion takes.
    Video,
}

impl Task {
    pub const ALL: [Self; 3] = [Self::Picture, Self::Heif, Self::Video];

    /// How the database names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Picture => "picture",
            Self::Heif => "heif",
            Self::Video => "video",
        }
    }
}

impl rusqlite::types::ToSql for Task {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok(self.name().into())
    }
}

impl rusqlite::types::FromSql for Task {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        let name = value.as_str()?;
        Self::ALL
            .into_iter()
            .find(|task| task.name() == name)
            .ok_or_else(|| {
                rusqlite::types::FromSqlError::Other(format!("unknown task {name}").into())
            })
    }
}

/// The extensions of raws that are TIFFs by their first bytes, so that only the name tells one from a scan. DNG and
/// GoPro's GPR are among them.
const TIFF_RAWS: [&str; 14] = [
    "3fr", "arw", "cr2", "dng", "erf", "fff", "gpr", "iiq", "nef", "nrw", "pef", "sr2", "srf",
    "srw",
];

/// How the other raws begin: Fujifilm's, Olympus's three, Panasonic's and Leica's, Minolta's, and Canon's from before
/// CR2.
const RAWS: [&[u8]; 7] = [
    b"FUJIFILMCCD-RAW",
    b"IIRO",
    b"IIRS",
    b"MMOR",
    b"IIU\0",
    b"\0MRM",
    b"II\x1a\0\0\0HEAPCCDR",
];

/// What a file picker offers for photos, by type where browsers know one and by name where they know none: every raw
/// above and the others there are, and the sidecar editors write. What a file is is told by its bytes once it is sent.
pub const ACCEPT: &str = "image/*,image/heic,image/heif,image/avif,image/tiff,.heic,.heif,.hif,.3fr,.arw,.cr2,.cr3,\
    .crw,.dng,.erf,.fff,.gpr,.iiq,.mrw,.nef,.nrw,.orf,.ori,.pef,.raf,.rw2,.rwl,.sr2,.srf,.srw,.xmp";
/// The extensions of the pictures [`ACCEPT`] offers by type alone.
const DRAWN: [&str; 8] = ["jpg", "jpeg", "png", "gif", "webp", "avif", "tif", "tiff"];
pub const ACCEPT_VIDEO: &str = "video/*,.mp4,.mov,.m4v,.3gp,.webm,.mkv";

/// The brands of a still picture in an ISO base media file.
const STILLS: [&[u8]; 9] = [
    b"heic", b"heix", b"heim", b"heis", b"hevc", b"mif1", b"msf1", b"avif", b"avis",
];

/// `name`'s extension, in lower case; empty when it has none.
pub fn extension(name: &str) -> String {
    let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
    if ext.len() > 8 || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return String::new();
    }
    ext.to_ascii_lowercase()
}

/// `name` without its extension: what a raw, its JPEG and its sidecar share. A sidecar can be named for the whole of
/// the file it is beside (`a.nef.xmp`), and that name's extension goes too. What else follows a dot in it
/// (`2024.05.01.xmp`) is the name.
pub fn stem(name: &str) -> &str {
    let less = |name: &'_ str| -> usize {
        match name.rsplit_once('.') {
            Some((stem, _)) if !stem.is_empty() && !extension(name).is_empty() => stem.len(),
            _ => name.len(),
        }
    };
    let stem = &name[..less(name)];
    let of = extension(stem);
    let offered = |accept: &str| accept.split(',').any(|a| a.strip_prefix('.') == Some(&of));
    let known = DRAWN.contains(&of.as_str()) || offered(ACCEPT) || offered(ACCEPT_VIDEO);
    if extension(name) == "xmp" && known {
        &stem[..less(stem)]
    } else {
        stem
    }
}

impl Format {
    /// What a file is, from its first bytes: its name decides only between things that begin alike. A refusal says
    /// why in words a person can act on.
    pub fn of(name: &str, head: &[u8]) -> Result<Self, &'static str> {
        let ext = extension(name);
        if ext == "xmp" {
            let packet = |needle: &[u8]| head.windows(needle.len()).any(|w| w == needle);
            return if packet(b"adobe:ns:meta/") || packet(b"22-rdf-syntax-ns#") {
                Ok(Self::Xmp)
            } else {
                Err("that isn't an XMP sidecar")
            };
        }
        if RAWS.iter().any(|magic| head.starts_with(magic)) {
            return Ok(Self::Raw);
        }
        if head.get(4..8) == Some(b"ftyp") {
            let brand = head.get(8..12).unwrap_or_default();
            if brand == b"crx " {
                return Ok(Self::Raw);
            }
            if STILLS.contains(&brand) {
                return Ok(Self::Heif);
            }
        }
        if let Some(container) = sniff_video(head) {
            return Ok(match container {
                Container::Mp4 => Self::Mp4,
                Container::Matroska => Self::Matroska,
            });
        }
        Ok(match sniff(head)? {
            Source::Jpeg => Self::Jpeg,
            Source::Png => Self::Png,
            Source::Gif => Self::Gif,
            Source::Webp => Self::Webp,
            Source::Tiff if TIFF_RAWS.contains(&ext.as_str()) => Self::Raw,
            Source::Tiff => Self::Tiff,
        })
    }

    /// What a file is likely to be by its name alone, before any of it is here; `None` for what is not taken.
    pub fn expected(name: &str) -> Option<Self> {
        let ext = extension(name);
        let offered = |accept: &str| accept.split(',').any(|a| a.strip_prefix('.') == Some(&ext));
        match ext.as_str() {
            "xmp" => Some(Self::Xmp),
            _ if offered(ACCEPT_VIDEO) => Some(Self::Mp4),
            _ if DRAWN.contains(&ext.as_str()) => Some(Self::Jpeg),
            _ if offered(ACCEPT) => Some(Self::Raw),
            _ => None,
        }
    }

    /// How the database and a worker's job name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Jpeg => "jpeg",
            Self::Png => "png",
            Self::Gif => "gif",
            Self::Webp => "webp",
            Self::Tiff => "tiff",
            Self::Heif => "heif",
            Self::Raw => "raw",
            Self::Xmp => "xmp",
            Self::Mp4 => "mp4",
            Self::Matroska => "matroska",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        [
            Self::Jpeg,
            Self::Png,
            Self::Gif,
            Self::Webp,
            Self::Tiff,
            Self::Heif,
            Self::Raw,
            Self::Xmp,
            Self::Mp4,
            Self::Matroska,
        ]
        .into_iter()
        .find(|f| f.name() == name)
    }

    /// The format of the clean copy made of it; `None` for a file that shows nothing.
    pub fn kind(self) -> Option<Kind> {
        Some(match self {
            Self::Jpeg | Self::Heif | Self::Raw => Kind::Jpeg,
            Self::Png | Self::Tiff => Kind::Png,
            Self::Gif => Kind::Gif,
            Self::Webp => Kind::Webp,
            Self::Mp4 | Self::Matroska => Kind::Mp4,
            Self::Xmp => return None,
        })
    }

    pub fn is_video(self) -> bool {
        self.container().is_some()
    }

    pub fn task(self) -> Task {
        match self {
            Self::Heif => Task::Heif,
            _ if self.is_video() => Task::Video,
            _ => Task::Picture,
        }
    }

    /// What ffmpeg reads a video as.
    pub fn container(self) -> Option<Container> {
        match self {
            Self::Mp4 => Some(Container::Mp4),
            Self::Matroska => Some(Container::Matroska),
            _ => None,
        }
    }

    /// What the media maker reads a picture as, when it reads it itself.
    pub fn source(self) -> Option<Source> {
        Some(match self {
            Self::Jpeg => Source::Jpeg,
            Self::Png => Source::Png,
            Self::Gif => Source::Gif,
            Self::Webp => Source::Webp,
            Self::Tiff => Source::Tiff,
            Self::Heif | Self::Raw | Self::Xmp | Self::Mp4 | Self::Matroska => return None,
        })
    }

    /// Whether browsers draw or play it as it is, so that a link to it shows it. Any other is downloaded.
    pub fn shows(self) -> bool {
        matches!(self, Self::Jpeg | Self::Png | Self::Gif | Self::Webp)
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Tiff => "image/tiff",
            Self::Heif => "image/heif",
            Self::Mp4 => "video/mp4",
            Self::Matroska => "video/x-matroska",
            Self::Raw | Self::Xmp => "application/octet-stream",
        }
    }
}

impl rusqlite::types::FromSql for Format {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        let name = value.as_str()?;
        Self::named(name).ok_or_else(|| {
            rusqlite::types::FromSqlError::Other(format!("unknown format {name}").into())
        })
    }
}

impl serde::Serialize for Format {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(self.name())
    }
}

impl<'de> serde::Deserialize<'de> for Format {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let name = String::deserialize(from)?;
        Self::named(&name).ok_or_else(|| serde::de::Error::custom(format!("unknown format {name}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_raw_is_told_from_a_scan_by_its_name_and_from_anything_else_by_its_bytes() {
        let tiff = b"II*\0\x08\0\0\0";
        assert_eq!(Format::of("DSC_1.NEF", tiff), Ok(Format::Raw));
        assert_eq!(Format::of("scan.tif", tiff), Ok(Format::Tiff));
        assert_eq!(
            Format::of("a", b"\0\0\0\x18ftypcrx \0\0\0\x01"),
            Ok(Format::Raw)
        );
        assert_eq!(Format::of("a", b"FUJIFILMCCD-RAW 0201"), Ok(Format::Raw));
        assert_eq!(
            Format::of("a.heic", b"\0\0\0\x18ftypheic"),
            Ok(Format::Heif)
        );
        assert_eq!(Format::of("a.jpg", b"\0\0\0\x18ftypisom"), Ok(Format::Mp4));
        // Named a raw, and not one.
        assert_eq!(
            Format::of("a.nef", &[0xFF, 0xD8, 0xFF, 0xE0]),
            Ok(Format::Jpeg)
        );
        assert!(Format::of("a.nef", b"hello").is_err());
    }

    #[test]
    fn a_sidecar_is_xmp_in_a_file_named_so() {
        let xmp = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/">"#;
        assert_eq!(Format::of("a.XMP", xmp), Ok(Format::Xmp));
        assert!(Format::of("a.svg", xmp).is_err());
        assert!(Format::of("a.xmp", b"<svg/>").is_err());
    }

    #[test]
    fn files_of_one_photo_share_a_stem() {
        assert_eq!(stem("DSC_1.NEF"), "DSC_1");
        assert_eq!(stem("DSC_1.xmp"), "DSC_1");
        assert_eq!(stem("DSC_1.NEF.xmp"), "DSC_1");
        assert_eq!(stem("a.b.jpg"), "a.b");
        assert_eq!(stem("a.jpeg.xmp"), "a");
        assert_eq!(stem("a.MOV.xmp"), "a");
        // A dot in the name itself begins no extension.
        assert_eq!(stem("2024.05.01.xmp"), stem("2024.05.01.jpg"));
        let pixel = "PXL_1.RAW-02.ORIGINAL";
        for ext in ["dng", "xmp", "dng.xmp"] {
            assert_eq!(stem(&format!("{pixel}.{ext}")), pixel);
        }
        assert_eq!(stem(".jpg"), ".jpg");
        assert_eq!(stem("jpg"), "jpg");
    }

    #[test]
    fn every_format_reads_back_from_its_name() {
        for name in [
            "jpeg", "png", "gif", "webp", "tiff", "heif", "raw", "xmp", "mp4", "matroska",
        ] {
            assert_eq!(Format::named(name).unwrap().name(), name);
        }
    }
}
