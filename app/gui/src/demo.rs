//! Made-up albums for screenshots and for trying the window without a
//! server (`DITHER_APP_DEMO=1`). Their pictures are drawn here.

use std::io::Cursor;

use dither_client::api::{
    Album, AlbumDetail, Albums, Details, Map, MapPiece, Photo, PhotoDetail, PhotoFile, Photos,
    Place, ShareLinks, Status, Usage,
};
use dither_client::upload::{Item, Phase};

use crate::library::Library;

const ALBUMS: [(&str, &str, &str, usize, bool); 5] = [
    (
        "k7qd2m",
        "lisbon, october",
        "trams, the river and too many pastéis",
        9,
        false,
    ),
    ("p4zr8a", "allotment", "", 6, true),
    (
        "w1xn5c",
        "gig at the windmill",
        "brixton, from the back. four bands and one of them had brought their own fog, so most of these are of a shape that may be a drummer. the last one is the taxi queue, which was the best lit thing all night, and somebody has already asked for a copy of it",
        4,
        false,
    ),
    ("b9tt0e", "", "", 3, true),
    ("h2ve6s", "cat", "", 12, false),
];

/// The first of the days the photos were taken on, in milliseconds: 2026-05-01.
const FIRST_DAY: i64 = 1_777_593_600_000;

pub fn fill(lib: &mut Library) {
    let mut albums = Vec::new();
    let mut timeline = Vec::new();
    for (n, (id, title, description, count, private)) in ALBUMS.into_iter().enumerate() {
        let photos: Vec<Photo> = (0..count)
            .map(|i| {
                let image = format!("{id}{i:02}");
                let video = n == 2 && i % 2 == 1;
                Photo {
                    id: image.clone(),
                    kind: if video { "video" } else { "picture" }.into(),
                    ext: if video { "mp4" } else { "jpg" }.into(),
                    // One name longer than a phone's tile, as a camera's
                    // panorama is, for the tile to cut.
                    name: if i == 1 {
                        format!(
                            "DSCF2058-Pano-Rendered-and-Exported.{}",
                            if video { "MOV" } else { "HEIC" }
                        )
                    } else {
                        format!(
                            "IMG_{:04}.{}",
                            4100 + n * 40 + i,
                            if video { "MOV" } else { "HEIC" }
                        )
                    },
                    caption: if i == 0 {
                        "the first one".into()
                    } else {
                        String::new()
                    },
                    width: if i % 3 == 2 { 3024 } else { 4032 },
                    height: if i % 3 == 2 { 4032 } else { 3024 },
                    bytes: 2_400_000 + (i as u64 * 311_000),
                    duration_ms: video.then_some(14_000 + i as u64 * 9_000),
                    audio: video,
                    status: if n == 2 && i == 3 {
                        Status::Processing
                    } else {
                        Status::Ready
                    },
                    progress: (n == 2 && i == 3).then_some(420),
                    href: format!("/api/photos/{image}"),
                    dot_size: 4,
                    set_effect: (!video).then(|| format!("/photos/{image}/effect")),
                    thumb: Some(format!("/demo/{image}")),
                    display: Some(format!("/demo/{image}")),
                    poster: video.then(|| format!("/demo/{image}")),
                    links: (!private).then(|| ShareLinks {
                        page: format!("https://dither.example/i/{image}"),
                        file: format!("https://dither.example/f/{image}.jpg"),
                        markdown: format!("![](https://dither.example/f/{image}.jpg)"),
                        bbcode: format!("[img]https://dither.example/f/{image}.jpg[/img]"),
                        html: format!("<img src=\"https://dither.example/f/{image}.jpg\">"),
                    }),
                    details: details(i),
                    // Each album's over a day or two, one after another.
                    at: FIRST_DAY + (n * 2 + i / 7) as i64 * 86_400_000 + i as i64 * 60_000,
                    ..Photo::default()
                }
            })
            .collect();
        let album = Album {
            id: id.into(),
            title: title.into(),
            description: description.into(),
            private,
            cover: Some(format!("{id}00")),
            thumb: Some(format!("/demo/{id}00")),
            count: count as u64,
            bytes: photos.iter().map(|i| i.bytes).sum(),
            href: format!("/api/albums/{id}"),
            share: (!private).then(|| format!("https://dither.example/a/{id}")),
            ..Album::default()
        };
        for (i, image) in photos.iter().enumerate() {
            let detail = PhotoDetail {
                albums: vec![id.into()],
                ..detail(image, i)
            };
            lib.photos.insert(image.id.clone(), detail);
        }
        // A list of the library's names no links.
        timeline.extend(photos.iter().map(|photo| Photo {
            links: None,
            ..photo.clone()
        }));
        lib.details.insert(
            id.into(),
            AlbumDetail {
                album: album.clone(),
                photos,
                ..Default::default()
            },
        );
        albums.push(album);
    }
    timeline.sort_by_key(|photo| std::cmp::Reverse(photo.at));
    lib.timeline = Some(Photos {
        photos: timeline,
        next: None,
    });
    lib.albums = Some(Albums {
        usage: Usage {
            photos: albums.iter().map(|a| a.count).sum(),
            bytes: albums.iter().map(|a| a.bytes).sum(),
        },
        albums,
    });
    lib.sending = vec![
        Item {
            id: 1,
            album: Some("w1xn5c".into()),
            version_of: None,
            name: "IMG_4190.mp4".into(),
            sent: 0,
            size: 0,
            phase: Phase::Converting(0.37),
            note: None,
        },
        Item {
            id: 2,
            album: Some("w1xn5c".into()),
            version_of: None,
            name: "IMG_4191.jpg".into(),
            sent: 3_100_000,
            size: 5_200_000,
            phase: Phase::Sending,
            note: Some("converted here".into()),
        },
    ];
}

/// What the files of the `i`th photo of an album say of it: every fourth says nothing, and one in two of the rest
/// where it was taken.
fn details(i: usize) -> Details {
    if i % 4 == 3 {
        return Details::default();
    }
    Details {
        taken: Some(format!("2026-05-{:02}T12:{:02}:00", 1 + i, 7 * i % 60)),
        make: Some("FUJIFILM".into()),
        model: Some("X-H2".into()),
        lens: Some("XF33mmF1.4 R LM WR".into()),
        focal_length: Some(33.0),
        aperture: Some(2.8),
        exposure: Some(0.004),
        iso: Some(400),
        rating: Some(4),
        label: Some("Green".into()),
        keywords: vec!["sea".into(), "wales".into()],
        place: i.is_multiple_of(2).then_some(Place {
            latitude: 52.41585,
            longitude: -4.08773,
            altitude: Some(12.0),
        }),
        ..Details::default()
    }
}

/// Photo `image`, the `i`th of its album: a raw with a sidecar written twice, and on a map where it says its place.
fn detail(image: &Photo, i: usize) -> PhotoDetail {
    let file = |name: &str, role: &str, replaces: Option<&str>| PhotoFile {
        id: format!("{}{name}", image.id),
        role: role.into(),
        name: name.into(),
        bytes: if role == "sidecar" { 4_800 } else { 42_000_000 },
        replaces: replaces.map(|name| format!("{}{name}", image.id)),
        ..PhotoFile::default()
    };
    let piece = |x: i32, y: i32| MapPiece {
        href: format!("/demo/map/{x}/{y}"),
        left: -40 + x * 128,
        top: -60 + y * 128,
    };
    PhotoDetail {
        photo: image.clone(),
        files: vec![
            file("DSCF2058.RAF", "original", None),
            file("DSCF2058.xmp", "sidecar", None),
            PhotoFile {
                id: format!("{}again", image.id),
                ..file("DSCF2058.xmp", "sidecar", Some("DSCF2058.xmp"))
            },
        ],
        map: (image.details.place.is_some() && i.is_multiple_of(4)).then(|| Map {
            width: 320,
            height: 200,
            side: 128,
            pieces: (0..3)
                .flat_map(|y| (0..3).map(move |x| piece(x, y)))
                .collect(),
            credit: "© OpenStreetMap contributors".into(),
        }),
        ..PhotoDetail::default()
    }
}

/// A picture for `path`: a soft gradient in colours its name picks.
pub fn picture(path: &str) -> Option<Vec<u8>> {
    let seed = path
        .bytes()
        .fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    let hue = |shift: u32| ((seed >> shift) & 0xff) as f32 / 255.0;
    let (a, b) = (hue(0), hue(8));
    let (w, h) = (320, 240);
    let picture = image::RgbImage::from_fn(w, h, |x, y| {
        let t = (x as f32 / w as f32 + y as f32 / h as f32) / 2.0;
        let mix = |p: f32, q: f32| ((p * (1.0 - t) + q * t) * 200.0 + 30.0) as u8;
        image::Rgb([mix(a, b), mix(b, hue(16)), mix(hue(24), a)])
    });
    let mut bytes = Vec::new();
    picture
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .ok()?;
    Some(bytes)
}
