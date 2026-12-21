use super::*;

fn look(effect: Effect) -> Look {
    Look {
        effect,
        ..Look::default()
    }
}

/// A square of every hue and shade.
fn chart(side: usize) -> Vec<u8> {
    (0..side * side)
        .flat_map(|n| {
            let (x, y) = (n % side * 255 / side, n / side * 255 / side);
            [x as u8, y as u8, (255 - (x + y) / 2) as u8, 255]
        })
        .collect()
}

fn colours(data: &[u8]) -> std::collections::HashSet<Rgb> {
    data.as_chunks::<4>()
        .0
        .iter()
        .map(|p| [p[0], p[1], p[2]])
        .collect()
}

/// `chart` as the machine draws it, before it is enlarged.
fn drawn(effect: Effect, side: usize) -> Vec<u8> {
    let mut data = chart(side);
    machine::apply(effect, &mut data, side, Tweaks::default());
    data
}

#[derive(serde::Deserialize)]
struct Fixture {
    width: usize,
    input: Vec<u8>,
    output: std::collections::HashMap<Effect, Vec<u8>>,
}

#[test]
fn the_first_machines_still_draw_what_they_drew() {
    let fixture: Fixture =
        serde_json::from_str(include_str!("../../../tests/palettes.json")).unwrap();
    assert_eq!(fixture.output.len(), 3);
    for (effect, expected) in fixture.output {
        let mut data = fixture.input.clone();
        machine::apply(effect, &mut data, fixture.width, Tweaks::default());
        assert_eq!(data, expected, "{effect:?}");
    }
}

#[test]
fn every_dot_covers_whole_device_pixels_of_the_size_asked_for() {
    for &effect in &Effect::ALL[1..] {
        for size in DOT_SIZES {
            for long in [1, 320, 777, 1000, 2001] {
                let look = Look {
                    dot_size: size,
                    ..look(effect)
                };
                let plan = look.plan((3000, 2000), long).unwrap();
                assert_eq!(plan.out.0, long, "{effect:?}");
                let mut raster = vec![128; (plan.raster.0 * plan.raster.1 * 4) as usize];
                if long < 1000 && size % 7 == 2 {
                    let out = look.render(&plan, &mut raster);
                    assert_eq!(out.len(), (plan.out.0 * plan.out.1 * 4) as usize);
                }
            }
        }
    }
    assert_eq!(look(Effect::Original).plan((30, 20), 100), None);
    assert_eq!(look(Effect::Cga).plan((0, 20), 100), None);
}

#[test]
fn a_machine_has_its_own_resolution() {
    let at = |effect, dot_size, long| {
        let look = Look {
            dot_size,
            ..look(effect)
        };
        look.plan((3200, 2000), long).unwrap().raster
    };
    assert_eq!(at(Effect::Cga, 8, 1600), (320, 200));
    assert_eq!(at(Effect::C64, 4, 1600), (160, 200));
    // Never finer than the display has pixels for.
    assert_eq!(at(Effect::Cga, 8, 200), (200, 125));
}

#[test]
fn a_screen_has_room_for_its_lines() {
    for screen in [Screen::Tv, Screen::Lcd] {
        let mut look = look(Effect::Snes);
        look.tweaks.screen = screen;
        assert_eq!(look.plan((900, 600), 600).unwrap().step, (3, 3));
    }
}

#[test]
fn halftones_keep_the_tone_and_leave_white_and_black_clean() {
    for pitch_long in [400, 1500] {
        let look = look(Effect::Paper);
        let plan = look.plan((900, 900), pitch_long).unwrap();
        let mean = |tone: u8| {
            let mut raster =
                [tone, tone, tone, 255].repeat((plan.raster.0 * plan.raster.1) as usize);
            let out = look.render(&plan, &mut raster);
            let sum: u64 = out.as_chunks::<4>().0.iter().map(|p| u64::from(p[0])).sum();
            sum as f64 / (out.len() / 4) as f64
        };
        assert_eq!(mean(255), 246.0);
        assert!((mean(0) - 29.0).abs() < 1.0);
        for tone in [32u8, 96, 128, 200] {
            let wanted = 29.0 + (246.0 - 29.0) * f64::from(tone) / 255.0;
            assert!((mean(tone) - wanted).abs() < 4.0, "{tone}: {}", mean(tone));
        }
    }
}

#[test]
fn machines_keep_to_their_colours() {
    let few = |effect, most: usize| {
        let seen = colours(&drawn(effect, 96));
        assert!(
            seen.len() <= most && seen.len() > 1,
            "{effect:?}: {}",
            seen.len()
        );
        seen
    };
    few(Effect::VirtualBoy, 4);
    few(Effect::Hercules, 2);
    few(Effect::Mac, 2);
    few(Effect::Workbench, 4);
    few(Effect::Ega, 16);
    few(Effect::C64, 16);
    few(Effect::Spectrum, 15);
    few(Effect::Teletext, 8);
    few(Effect::AppleII, 6);
    // Four palettes of three and the backdrop.
    few(Effect::Nes, 13);
    few(Effect::Amiga, 32);
    few(Effect::Web, 216);
    few(Effect::MegaDrive, 61);
    few(Effect::Snes, 121);
    for c in few(Effect::Cpc, 16) {
        assert!(c.iter().all(|v| [0, 128, 255].contains(v)), "{c:?}");
    }
    for c in few(Effect::Ham, 4096) {
        assert!(c.iter().all(|v| v % 17 == 0), "{c:?}");
    }
}

#[test]
fn cells_hold_as_few_colours_as_the_hardware_gave_them() {
    let side = 96;
    for (effect, (w, h), most) in [
        (Effect::Spectrum, (8, 8), 2),
        (Effect::Teletext, (2, 3), 2),
        (Effect::C64, (4, 8), 4),
        (Effect::Nes, (16, 16), 4),
        (Effect::MegaDrive, (8, 8), 16),
        (Effect::Snes, (8, 8), 16),
    ] {
        let data = drawn(effect, side);
        for top in (0..side).step_by(h) {
            for left in (0..side).step_by(w) {
                let cell: Vec<u8> = (top..(top + h).min(side))
                    .flat_map(|y| {
                        let right = (left + w).min(side);
                        data[(y * side + left) * 4..(y * side + right) * 4].to_vec()
                    })
                    .collect();
                assert!(colours(&cell).len() <= most, "{effect:?} at {left},{top}");
            }
        }
    }
}

#[test]
fn a_ham_pixel_changes_one_channel_or_takes_a_palette_colour() {
    let side = 96;
    let base = palette::median_cut(
        chart(side)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| [p[0], p[1], p[2]]),
        16,
        16,
    );
    let data = drawn(Effect::Ham, side);
    for row in data.chunks_exact(side * 4) {
        let mut held = base[0];
        for px in row.as_chunks::<4>().0 {
            let now = [px[0], px[1], px[2]];
            let changed = (0..3).filter(|k| now[*k] != held[*k]).count();
            assert!(changed <= 1 || base.contains(&now));
            held = now;
        }
    }
}

#[test]
fn transparent_pixels_stay_transparent() {
    for &effect in &Effect::ALL[1..] {
        let look = look(effect);
        let plan = look.plan((64, 64), 64).unwrap();
        let mut raster = vec![0; (plan.raster.0 * plan.raster.1 * 4) as usize];
        let out = look.render(&plan, &mut raster);
        assert!(
            out.as_chunks::<4>().0.iter().all(|p| p[3] == 0),
            "{effect:?}"
        );
    }
}

#[test]
fn names_survive_a_round_trip_and_unknown_ones_are_refused() {
    for effect in Effect::ALL {
        let json = serde_json::to_string(effect).unwrap();
        assert_eq!(serde_json::from_str::<Effect>(&json).unwrap(), *effect);
    }
    assert!(serde_json::from_str::<Effect>("\"sepia\"").is_err());
    assert_eq!(
        serde_json::from_str::<Tweaks>("{}").unwrap(),
        Tweaks::default()
    );
    assert!(serde_json::from_str::<Tweaks>("{\"screen\":\"imax\"}").is_err());
    assert!(
        !serde_json::from_str::<Tweaks>("{\"strength\":101}")
            .unwrap()
            .valid()
    );
}

/// Its cells are one row high, so a row passed over would take another's colours.
#[test]
fn a_large_apple_ii_picture_is_one_colour_down_its_rows() {
    let (width, height) = (400, 533);
    let mut data = [255, 120, 40, 255].repeat(width * height);
    machine::apply(Effect::AppleII, &mut data, width, Tweaks::default());
    let orange = |row: usize| {
        data.as_chunks::<4>().0[row * width..][..width]
            .iter()
            .filter(|p| p[0] == 255 && p[2] < 128)
            .count()
    };
    for row in 100..110 {
        assert!(orange(row) > width / 2, "row {row}: {}", orange(row));
    }
}
