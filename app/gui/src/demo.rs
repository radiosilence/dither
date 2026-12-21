//! Made-up albums for screenshots and for trying the window without a
//! server (`DITHER_APP_DEMO=1`). Their pictures are drawn here.

use std::io::Cursor;

use dither_client::api::{Album, AlbumDetail, Albums, Image, ImageDetail, Share, Status, Usage};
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
        "brixton, from the back",
        4,
        false,
    ),
    ("b9tt0e", "", "", 3, true),
    ("h2ve6s", "cat", "", 12, false),
];

pub fn fill(lib: &mut Library) {
    let mut albums = Vec::new();
    for (n, (id, title, description, count, private)) in ALBUMS.into_iter().enumerate() {
        let images: Vec<Image> = (0..count)
            .map(|i| {
                let image = format!("{id}{i:02}");
                let video = n == 2 && i % 2 == 1;
                Image {
                    id: image.clone(),
                    album: id.into(),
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
                    href: format!("/api/images/{image}"),
                    dot_size: 4,
                    set_effect: (!video).then(|| format!("/images/{image}/effect")),
                    thumb: format!("/demo/{image}"),
                    display: format!("/demo/{image}"),
                    poster: video.then(|| format!("/demo/{image}")),
                    file: format!("/demo/{image}"),
                    share: Share {
                        page: format!("https://dither.example/i/{image}"),
                        file: format!("https://dither.example/f/{image}.jpg"),
                        markdown: format!("![](https://dither.example/f/{image}.jpg)"),
                        bbcode: format!("[img]https://dither.example/f/{image}.jpg[/img]"),
                        html: format!("<img src=\"https://dither.example/f/{image}.jpg\">"),
                    },
                    ..Image::default()
                }
            })
            .collect();
        let album = Album {
            id: id.into(),
            title: title.into(),
            description: description.into(),
            private,
            thumb: Some(format!("/demo/{id}00")),
            count: count as u64,
            bytes: images.iter().map(|i| i.bytes).sum(),
            href: format!("/api/albums/{id}"),
            share: format!("https://dither.example/a/{id}"),
            ..Album::default()
        };
        for image in &images {
            lib.images.insert(
                image.id.clone(),
                ImageDetail {
                    image: image.clone(),
                    ..Default::default()
                },
            );
        }
        lib.details.insert(
            id.into(),
            AlbumDetail {
                album: album.clone(),
                images,
                ..Default::default()
            },
        );
        albums.push(album);
    }
    lib.albums = Some(Albums {
        usage: Usage {
            images: albums.iter().map(|a| a.count).sum(),
            bytes: albums.iter().map(|a| a.bytes).sum(),
        },
        albums,
    });
    lib.sending = vec![
        Item {
            id: 1,
            album: "w1xn5c".into(),
            name: "IMG_4190.mp4".into(),
            sent: 0,
            size: 0,
            phase: Phase::Converting(0.37),
            note: None,
        },
        Item {
            id: 2,
            album: "w1xn5c".into(),
            name: "IMG_4191.jpg".into(),
            sent: 3_100_000,
            size: 5_200_000,
            phase: Phase::Sending,
            note: Some("converted here".into()),
        },
    ];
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
