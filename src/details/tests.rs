use std::io::Cursor;

use super::*;

/// What an entry of a TIFF's directory holds.
pub enum Value<'a> {
    Text(&'a str),
    Byte(u8),
    Short(u16),
    Long(u32),
    Fractions(&'a [(u32, u32)]),
}

use Value::{Byte, Fractions, Long, Short, Text};

/// A TIFF, in either order of bytes, of the directory a camera begins one with and the two that leads to.
pub fn block(
    little: bool,
    camera: &[(u16, Value)],
    exposure: &[(u16, Value)],
    gps: &[(u16, Value)],
) -> Vec<u8> {
    let two = |n: u16| {
        if little {
            n.to_le_bytes()
        } else {
            n.to_be_bytes()
        }
    };
    let four = |n: u32| {
        if little {
            n.to_le_bytes()
        } else {
            n.to_be_bytes()
        }
    };
    let mut out = if little { b"II" } else { b"MM" }.to_vec();
    out.extend(two(42));
    out.extend(four(0));
    let mut directory = |entries: &[&(u16, Value)], below: &[(u16, u32)]| {
        let start = out.len();
        let mut aside = start + 2 + 12 * (entries.len() + below.len()) + 4;
        let mut data = Vec::new();
        out.extend(two((entries.len() + below.len()) as u16));
        for (tag, value) in entries {
            let (kind, count, mut bytes) = match value {
                Text(text) => (2, text.len() + 1, [text.as_bytes(), b"\0"].concat()),
                Byte(n) => (1, 1, vec![*n]),
                Short(n) => (3, 1, two(*n).to_vec()),
                Long(n) => (4, 1, four(*n).to_vec()),
                Fractions(all) => {
                    let pairs = all
                        .iter()
                        .flat_map(|(over, under)| [four(*over), four(*under)]);
                    (5, all.len(), pairs.flatten().collect())
                }
            };
            out.extend(two(*tag));
            out.extend(two(kind));
            out.extend(four(count as u32));
            if bytes.len() <= 4 {
                bytes.resize(4, 0);
                out.extend(bytes);
            } else {
                out.extend(four(aside as u32));
                aside += bytes.len();
                data.extend(bytes);
            }
        }
        for (tag, at) in below {
            out.extend(two(*tag));
            out.extend(two(4));
            out.extend(four(1));
            out.extend(four(*at));
        }
        out.extend(four(0));
        out.extend(data);
        start as u32
    };
    let exposure = directory(&exposure.iter().collect::<Vec<_>>(), &[]);
    let gps = directory(&gps.iter().collect::<Vec<_>>(), &[]);
    let camera = directory(
        &camera.iter().collect::<Vec<_>>(),
        &[(EXIF, exposure), (GPS, gps)],
    );
    out[4..8].copy_from_slice(&four(camera));
    out
}

/// What a camera with a fix writes of a photo.
pub fn exif() -> Vec<u8> {
    exif_of(true)
}

fn exif_of(little: bool) -> Vec<u8> {
    block(
        little,
        &[
            (MAKE, Text("FUJIFILM")),
            (MODEL, Text("X-T5")),
            (ORIENTATION, Short(1)),
        ],
        &[
            (EXPOSURE, Fractions(&[(1, 250)])),
            (F_NUMBER, Fractions(&[(28, 10)])),
            (ISO, Short(400)),
            (TAKEN, Text("2026:05:01 12:34:56")),
            (ZONE_TAKEN, Text("+01:00")),
            (FOCAL_LENGTH, Fractions(&[(23, 1)])),
            (SERIAL, Text("SERIAL-0042")),
            (LENS, Text("XF23mmF1.4 R LM WR")),
        ],
        &[
            (1, Text("N")),
            (2, Fractions(&[(51, 1), (30, 1), (26, 1)])),
            (3, Text("W")),
            (4, Fractions(&[(0, 1), (7, 1), (39, 1)])),
            (5, Byte(0)),
            (6, Fractions(&[(35, 1)])),
        ],
    )
}

fn expected() -> Details {
    Details {
        taken: Some("2026-05-01T12:34:56".into()),
        zone: Some("+01:00".into()),
        make: Some("FUJIFILM".into()),
        model: Some("X-T5".into()),
        serial: Some("SERIAL-0042".into()),
        lens: Some("XF23mmF1.4 R LM WR".into()),
        focal_length: Some(23.0),
        aperture: Some(2.8),
        exposure: Some(0.004),
        iso: Some(400),
        place: Some(Place {
            latitude: 51.0 + 30.0 / 60.0 + 26.0 / 3600.0,
            longitude: -(7.0 / 60.0 + 39.0 / 3600.0),
            altitude: Some(35.0),
        }),
        orientation: Some(1),
        ..Details::default()
    }
}

fn read(file: &[u8], format: Format) -> Details {
    Details::read(Cursor::new(file), format)
}

/// `body` as a box named `kind`, as HEIF and CR3 are made of.
fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let length = (body.len() as u32 + 8).to_be_bytes();
    [&length[..], kind, body].concat()
}

fn jpeg(segments: &[&[u8]]) -> Vec<u8> {
    let mut out = b"\xff\xd8".to_vec();
    for body in segments {
        out.extend(b"\xff\xe1");
        out.extend((body.len() as u16 + 2).to_be_bytes());
        out.extend(*body);
    }
    out.extend(b"\xff\xda\0\x02 the picture");
    out
}

#[test]
fn every_format_says_the_same_of_the_same_photo() {
    let exif = exif();
    let marked = [b"Exif\0\0", exif.as_slice()].concat();
    let photo = jpeg(&[&marked]);
    let mut raf = b"FUJIFILMCCD-RAW ".to_vec();
    raf.resize(84, 0);
    raf.extend(200u32.to_be_bytes());
    raf.resize(200, 0);
    raf.extend(&photo);
    let chunk = |name: &[u8; 4], body: &[u8]| {
        let length = (body.len() as u32).to_be_bytes();
        [&length[..], name, body, b"\0\0\0\0"].concat()
    };
    let png = [
        b"\x89PNG\r\n\x1a\n",
        &chunk(b"IHDR", &[0; 13])[..],
        &chunk(b"eXIf", &exif),
    ]
    .concat();
    let part = |name: &[u8; 4], body: &[u8]| {
        let length = (body.len() as u32).to_le_bytes();
        [&name[..], &length, body, &b"\0"[..body.len() % 2]].concat()
    };
    let webp = |exif: &[u8]| {
        [
            b"RIFF\0\0\0\0WEBP",
            &part(b"VP8 ", b"odd")[..],
            &part(b"EXIF", exif),
        ]
        .concat()
    };
    let mrw = |body: &[u8]| {
        let length = (body.len() as u32).to_be_bytes();
        let before = [b"\0PRD", &4u32.to_be_bytes()[..], b"size"].concat();
        [b"\0MRM\0\0\0\0", &before[..], b"\0TTW", &length, body].concat()
    };
    for (what, file, format) in [
        ("a JPEG", photo.clone(), Format::Jpeg),
        ("a TIFF", exif.clone(), Format::Tiff),
        ("a big-endian TIFF", exif_of(false), Format::Tiff),
        ("a raw that is one", exif.clone(), Format::Raw),
        ("a RAF", raf, Format::Raw),
        ("an MRW", mrw(&exif), Format::Raw),
        ("a PNG", png, Format::Png),
        ("a WebP", webp(&exif), Format::Webp),
        ("a WebP begun as a JPEG's is", webp(&marked), Format::Webp),
        ("a HEIC", heic(&exif), Format::Heif),
    ] {
        assert_eq!(read(&file, format), expected(), "{what}");
    }
}

/// A HEIC whose Exif is its third item, after the picture's own.
fn heic(exif: &[u8]) -> Vec<u8> {
    let item = |id: u16, kind: &[u8; 4]| {
        let body = [&[2, 0, 0, 0][..], &id.to_be_bytes(), &[0, 0], kind, &[0]].concat();
        boxed(b"infe", &body)
    };
    let items = [item(1, b"hvc1"), item(2, b"hvc1"), item(3, b"Exif")].concat();
    let iinf = boxed(b"iinf", &[&[0, 0, 0, 0, 0, 3][..], &items].concat());
    let payload = [&6u32.to_be_bytes()[..], b"Exif\0\0", exif].concat();
    // Offsets and lengths of four bytes, no base and no index.
    let iloc = |at: u32| {
        let mut body = vec![0, 0, 0, 0, 0x44, 0, 0, 2];
        for (id, at, length) in [(1u16, 9, 9), (3, at, payload.len() as u32)] {
            body.extend(id.to_be_bytes());
            body.extend([0, 0, 0, 1]);
            body.extend(at.to_be_bytes());
            body.extend(length.to_be_bytes());
        }
        boxed(b"iloc", &body)
    };
    let meta = |at: u32| boxed(b"meta", &[&[0, 0, 0, 0][..], &iinf, &iloc(at)].concat());
    let head = boxed(b"ftyp", b"heic\0\0\0\0mif1heic");
    let at = head.len() + meta(0).len() + 8;
    [head, meta(at as u32), boxed(b"mdat", &payload)].concat()
}

#[test]
fn a_cr3_keeps_each_part_in_a_box_of_its_own() {
    let camera = block(
        true,
        &[(MAKE, Text("Canon")), (MODEL, Text("Canon EOS R6"))],
        &[],
        &[],
    );
    // Its parts are whole TIFFs, whose first directory is what a JPEG's second is.
    let exposure = block(
        true,
        &[(ISO, Short(100)), (LENS, Text("RF50mm F1.8 STM"))],
        &[],
        &[],
    );
    let gps = [
        (1, Text("S")),
        (2, Fractions(&[(33, 1), (0, 1), (0, 1)])),
        (3, Text("E")),
        (4, Fractions(&[(151, 1), (0, 1), (0, 1)])),
    ];
    let canon = [
        b"\x85\xc0\xb6\x87\x82\x0f\x11\xe0\x81\x11\xf4\xce\x46\x2b\x6a\x48",
        &boxed(b"CNCV", b"CanonCR3")[..],
        &boxed(b"CMT1", &camera),
        &boxed(b"CMT2", &exposure),
        &boxed(b"CMT4", &block(true, &gps, &[], &[])),
    ];
    let moov = boxed(b"moov", &boxed(b"uuid", &canon.concat()));
    let file = [boxed(b"ftyp", b"crx \0\0\0\x01crx isom"), moov].concat();
    let said = read(&file, Format::Raw);
    assert_eq!(said.model.as_deref(), Some("Canon EOS R6"));
    assert_eq!(
        (said.iso, said.lens.as_deref()),
        (Some(100), Some("RF50mm F1.8 STM"))
    );
    let place = said.place.unwrap();
    assert_eq!((place.latitude, place.longitude), (-33.0, 151.0));
}

const SIDECAR: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:exif="http://ns.adobe.com/exif/1.0/"
    xmp:Rating="4" xmp:Label="Red" exif:DateTimeOriginal="2026-05-02T08:00:00.12"
    exif:GPSLatitude="51,30.4452N" exif:GPSLongitude="0,7,39W">
   <dc:subject><rdf:Bag><rdf:li>hills</rdf:li><rdf:li> rain </rdf:li></rdf:Bag></dc:subject>
   <dc:title><rdf:Alt><rdf:li xml:lang="x-default">The long way up</rdf:li></rdf:Alt></dc:title>
   <dc:description><rdf:Alt><rdf:li xml:lang="x-default">Wet &amp; cold</rdf:li></rdf:Alt></dc:description>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;

#[test]
fn an_editors_sidecar_says_what_was_made_of_a_photo() {
    let said = read(SIDECAR.as_bytes(), Format::Xmp);
    assert_eq!((said.rating, said.label.as_deref()), (Some(4), Some("Red")));
    assert_eq!(said.keywords, ["hills", "rain"]);
    assert_eq!(said.title.as_deref(), Some("The long way up"));
    assert_eq!(said.caption.as_deref(), Some("Wet & cold"));
    assert_eq!(said.taken.as_deref(), Some("2026-05-02T08:00:00"));
    let place = said.place.unwrap();
    assert!((place.latitude - 51.507_42).abs() < 1e-9 && (place.longitude + 0.1275).abs() < 1e-9);
    // Beside the raw it is for, what it says comes first and the raw says the rest.
    let both = said.or(expected());
    assert_eq!(both.taken.as_deref(), Some("2026-05-02T08:00:00"));
    assert_eq!(both.model.as_deref(), Some("X-T5"));
    // In a JPEG, the camera's own word is what is believed of the time and place.
    let xmp = [b"http://ns.adobe.com/xap/1.0/\0", SIDECAR.as_bytes()].concat();
    let marked = [b"Exif\0\0", exif().as_slice()].concat();
    let inside = read(&jpeg(&[&marked, &xmp]), Format::Jpeg);
    assert_eq!((inside.taken, inside.rating), (expected().taken, Some(4)));
}

/// A file cut anywhere, or with any one byte changed, is read without failing, and says nothing that could not be.
#[test]
fn a_damaged_file_says_less_and_never_fails() {
    let marked = [b"Exif\0\0", exif().as_slice()].concat();
    for (file, format) in [
        (jpeg(&[&marked]), Format::Jpeg),
        (exif(), Format::Tiff),
        (heic(&exif()), Format::Heif),
        (SIDECAR.as_bytes().to_vec(), Format::Xmp),
    ] {
        for at in 0..file.len() {
            read(&file[..at], format);
            for byte in [0x00, 0x7f, 0xff] {
                let mut file = file.clone();
                file[at] = byte;
                let said = read(&file, format);
                assert_eq!(said.clone().sane(), said);
            }
        }
    }
    // A camera without a fix, and one with no lens on it.
    let gps = [
        (1, Text("N")),
        (2, Fractions(&[(0, 0), (0, 0), (0, 0)])),
        (3, Text("E")),
        (4, Fractions(&[(0, 0), (0, 0), (0, 0)])),
    ];
    let nothing = [(F_NUMBER, Fractions(&[(0, 0)])), (LENS, Text("----"))];
    let said = read(&block(true, &[], &nothing, &gps), Format::Tiff);
    assert_eq!(said, Details::default());
}

#[test]
fn a_number_too_big_for_the_old_tag_is_read_from_the_new_one() {
    let exposure = [(ISO, Short(65_535)), (ISO_SPEED, Long(102_400))];
    let said = read(&block(false, &[], &exposure, &[]), Format::Tiff);
    assert_eq!(said.iso, Some(102_400));
}

#[test]
fn a_video_says_where_and_when_by_its_tags() {
    let said = |tags: &[(&str, &str)]| {
        let owned = tags.iter().map(|(k, v)| (k.to_string(), v.to_string()));
        of_tags(&owned.collect())
    };
    let phone = said(&[
        ("creation_time", "2026-05-01T11:34:56.000000Z"),
        (
            "com.apple.quicktime.creationdate",
            "2026-05-01T12:34:56+0100",
        ),
        (
            "com.apple.quicktime.location.ISO6709",
            "+51.5074-000.1278+035.000/",
        ),
        ("com.apple.quicktime.model", "iPhone 15"),
    ]);
    // By the clock on the wall, not the container's.
    assert_eq!(phone.taken.as_deref(), Some("2026-05-01T12:34:56"));
    assert_eq!(phone.zone.as_deref(), Some("+01:00"));
    let place = phone.place.unwrap();
    assert_eq!(
        (place.latitude, place.longitude, place.altitude),
        (51.5074, -0.1278, Some(35.0))
    );
    // Anything can follow the time, or be in place of it.
    let odd = said(&[("creation_time", "2026-05-01T11:34:5\u{e9}\u{e9}+0100")]);
    assert_eq!((odd.taken, odd.zone), (None, None));
    let camera = said(&[("creation_time", "2026-05-01T11:34:56.000000Z")]);
    assert_eq!(camera.taken.as_deref(), Some("2026-05-01T11:34:56"));
    assert_eq!(
        said(&[
            ("creation_time", "1904-01-01T00:00:00Z"),
            ("location", "+/")
        ])
        .place,
        None
    );
}

#[test]
fn times_are_ones_there_are() {
    assert_eq!(
        time("2026:05:01 12:34:56").as_deref(),
        Some("2026-05-01T12:34:56")
    );
    for none in [
        "0000:00:00 00:00:00",
        "2026:02:30 12:00:00",
        "2026:13:01 12:00:00",
        "    :  :     :  :  ",
        "é026:05:01 12:34:5",
    ] {
        assert_eq!(time(none), None, "{none}");
    }
    assert_eq!(millis("1970-01-02T00:00:01"), Some(86_401_000));
    for day in [
        "1899-12-31",
        "1970-01-01",
        "2000-02-29",
        "2024-02-29",
        "2026-12-25",
    ] {
        let ms = millis(&format!("{day}T23:59:59")).unwrap();
        assert_eq!(date(ms), day);
    }
    assert_eq!(zone("+0100").as_deref(), Some("+01:00"));
    assert_eq!(zone("-03:30").as_deref(), Some("-03:30"));
    assert_eq!(zone("Z").as_deref(), Some("+00:00"));
    assert_eq!(zone("+99:00"), None);
}

/// A worker's word is held to this too, so text made to fill a page is cut.
#[test]
fn only_what_could_be_true_is_kept() {
    let said = Details {
        make: Some("x".repeat(5000)),
        model: Some(" \0\u{7} ".into()),
        taken: Some("yesterday".into()),
        exposure: Some(f64::INFINITY),
        aperture: Some(-1.0),
        iso: Some(0),
        orientation: Some(9),
        rating: Some(100),
        place: Some(Place {
            latitude: 91.0,
            longitude: 0.0,
            altitude: None,
        }),
        keywords: vec!["a".into(); 5000],
        ..Details::default()
    }
    .sane();
    assert_eq!(said.make.unwrap().len(), NAME_MAX);
    assert_eq!(said.keywords.len(), KEYWORDS_MAX);
    assert_eq!(
        (said.model, said.taken, said.exposure, said.aperture),
        (None, None, None, None)
    );
    assert_eq!(
        (said.iso, said.orientation, said.rating, said.place),
        (None, None, None, None)
    );
}
