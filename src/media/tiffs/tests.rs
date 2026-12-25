use image::metadata::Orientation;

use super::*;
use crate::media::{HEAD, cost, cost_of, process};
use crate::sanitize;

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
    let p = process(&input, 1_000_000, None).unwrap();
    assert_eq!((p.width, p.height), (40, 60), "turned upright");
    assert_eq!(sanitize::sniff(&p.clean), Ok(Source::Png));
    assert!(!p.clean.windows(6).any(|w| w == b"secret"));

    let stored = image::load_from_memory(&p.clean).unwrap();
    assert_eq!(stored.color(), image::ColorType::Rgb16);
    assert_eq!(stored, image::load_from_memory(&input).unwrap());
    let mut decoder = decoder(&p.clean, Source::Png).unwrap();
    assert_eq!(decoder.icc_profile().unwrap(), Some(profile));
    assert_eq!(decoder.orientation().unwrap(), Orientation::Rotate90);
}

#[test]
fn a_tiff_profile_for_other_colours_is_left_off() {
    let mut profile = vec![0u8; 128];
    profile[16..20].copy_from_slice(b"CMYK");
    let p = process(&tiff(8, 8, &[(34675, &profile)], 1, 0), 1_000_000, None).unwrap();
    let mut decoder = decoder(&p.clean, Source::Png).unwrap();
    assert_eq!(decoder.icc_profile().unwrap(), None);
}

#[test]
fn a_small_tiff_keeps_a_profile_larger_than_its_pixels() {
    let mut profile = vec![0u8; 3000];
    profile[16..20].copy_from_slice(b"RGB ");
    let p = process(&tiff(8, 8, &[(34675, &profile)], 1, 0), 1_000_000, None).unwrap();
    let mut decoder = decoder(&p.clean, Source::Png).unwrap();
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
        let p = process(&input, 1_000_000, None).unwrap();
        let stored = image::load_from_memory(&p.clean).unwrap().into_rgba8();
        assert_eq!(stored.get_pixel(3, 3).0, colour, "ExtraSamples {extra}");
    }
    let clear = four_channels([0; 4], &[(Tag::ExtraSamples, 1)]);
    assert!(process(&clear, 1_000_000, None).is_ok());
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
        let err = process(&input, 1_000_000, None).err().unwrap();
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
    assert!(process(&wide(1000), 1_000_000, None).is_ok());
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
    let p = process(&input, 1_000_000, None).unwrap();
    let mut decoder = decoder(&p.clean, Source::Png).unwrap();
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
    let err = process(&input, 1_000_000, None).err().unwrap();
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
        let err = process(&four_channels([9; 4], tags), 1_000_000, None)
            .err()
            .unwrap();
        assert!(matches!(err, Reject::Unsupported(_)), "{tags:?}: {err}");
    }
    // The same channel with no predictor is only left out.
    let plain = four_channels([9, 8, 7, 6], &[(Tag::ExtraSamples, 0)]);
    let p = process(&plain, 1_000_000, None).unwrap();
    let stored = image::load_from_memory(&p.clean).unwrap().into_rgb8();
    assert_eq!(stored.get_pixel(3, 3).0, [9, 8, 7]);
}

#[test]
fn a_floating_point_tiff_is_stored_at_sixteen_bits() {
    let img = image::Rgb32FImage::from_pixel(8, 8, image::Rgb([0.0, 0.5, 1.0]));
    let mut input = Cursor::new(Vec::new());
    DynamicImage::ImageRgb32F(img)
        .write_to(&mut input, image::ImageFormat::Tiff)
        .unwrap();
    let p = process(input.get_ref(), 1_000_000, None).unwrap();
    let stored = image::load_from_memory(&p.clean).unwrap();
    assert_eq!(stored.color(), image::ColorType::Rgb16);
    assert_eq!(stored.into_rgb16().get_pixel(0, 0).0, [0, 32768, 65535]);
}

#[test]
fn a_camera_raw_file_is_refused_rather_than_shown_as_its_preview() {
    for raw in [
        tiff(16, 12, &[], 1, 1),
        tiff(16, 12, &[(50706, &[1, 4, 0, 0])], 1, 0),
    ] {
        let err = process(&raw, 1_000_000, None).err().unwrap();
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
