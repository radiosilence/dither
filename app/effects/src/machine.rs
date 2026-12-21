//! The machines: what each could show, and how it held its colours.

use crate::palette::{Cells, assign, distance, grow, level, median_cut, nearest, samples, spread};
use crate::quantise::{Dither, quantise};
use crate::{Effect, Pattern, Rgb, Tweaks};

const POCKET: [Rgb; 4] = [[18, 37, 27], [57, 99, 70], [144, 174, 84], [220, 233, 138]];
const VIRTUAL_BOY: [Rgb; 4] = [[0, 0, 0], [86, 0, 4], [168, 0, 8], [255, 24, 20]];
const AMBER: [Rgb; 2] = [[26, 12, 0], [255, 176, 0]];
const BLACK_WHITE: [Rgb; 2] = [[0, 0, 0], [255, 255, 255]];
const CGA: [Rgb; 4] = [[0, 0, 0], [85, 255, 255], [255, 85, 255], [255, 255, 255]];
/// Kickstart 1.3's four.
const WORKBENCH: [Rgb; 4] = [[0, 85, 170], [255, 255, 255], [0, 0, 34], [255, 136, 0]];
const EGA: [Rgb; 16] = [
    [0, 0, 0],
    [0, 0, 170],
    [0, 170, 0],
    [0, 170, 170],
    [170, 0, 0],
    [170, 0, 170],
    [170, 85, 0],
    [170, 170, 170],
    [85, 85, 85],
    [85, 85, 255],
    [85, 255, 85],
    [85, 255, 255],
    [255, 85, 85],
    [255, 85, 255],
    [255, 255, 85],
    [255, 255, 255],
];
/// The VIC-II's, as Pepto measured them.
const C64: [Rgb; 16] = [
    [0, 0, 0],
    [255, 255, 255],
    [104, 55, 43],
    [112, 164, 178],
    [111, 61, 134],
    [88, 141, 67],
    [53, 40, 121],
    [184, 199, 111],
    [111, 79, 37],
    [67, 57, 0],
    [154, 103, 89],
    [68, 68, 68],
    [108, 108, 108],
    [154, 210, 132],
    [108, 94, 181],
    [149, 149, 149],
];
/// The 2C02's distinct colours, decoded from its composite signal.
const NES: [Rgb; 54] = [
    [84, 84, 84],
    [0, 30, 116],
    [8, 16, 144],
    [48, 0, 136],
    [68, 0, 100],
    [92, 0, 48],
    [84, 4, 0],
    [60, 24, 0],
    [32, 42, 0],
    [8, 58, 0],
    [0, 64, 0],
    [0, 60, 0],
    [0, 50, 60],
    [0, 0, 0],
    [152, 150, 152],
    [8, 76, 196],
    [48, 50, 236],
    [92, 30, 228],
    [136, 20, 176],
    [160, 20, 100],
    [152, 34, 32],
    [120, 60, 0],
    [84, 90, 0],
    [40, 114, 0],
    [8, 124, 0],
    [0, 118, 40],
    [0, 102, 120],
    [236, 238, 236],
    [76, 154, 236],
    [120, 124, 236],
    [176, 98, 236],
    [228, 84, 236],
    [236, 88, 180],
    [236, 106, 100],
    [212, 136, 32],
    [160, 170, 0],
    [116, 196, 0],
    [76, 208, 32],
    [56, 204, 108],
    [56, 180, 204],
    [60, 60, 60],
    [168, 204, 236],
    [188, 188, 236],
    [212, 178, 236],
    [236, 174, 236],
    [236, 174, 212],
    [236, 180, 176],
    [228, 196, 144],
    [204, 210, 120],
    [180, 222, 120],
    [168, 226, 144],
    [152, 226, 180],
    [160, 214, 228],
    [160, 162, 160],
];

pub struct Display {
    pub size: (u32, u32),
    /// The shape of one pixel.
    pub pixel: (u32, u32),
    /// The dot size at which it has its own resolution.
    pub dot_size: u8,
}

pub fn display(effect: Effect) -> Display {
    let (size, pixel, dot_size) = match effect {
        // Pictures saved with the first machines were drawn at this scale.
        Effect::Pocket => ((128, 112), (1, 1), 8),
        Effect::Cga | Effect::St => ((320, 200), (1, 1), 8),
        Effect::VirtualBoy => ((384, 224), (1, 1), 4),
        Effect::Nes => ((256, 240), (1, 1), 4),
        Effect::Snes => ((256, 224), (1, 1), 4),
        Effect::MegaDrive => ((320, 224), (1, 1), 4),
        Effect::AppleII => ((140, 192), (2, 1), 4),
        Effect::Spectrum => ((256, 192), (1, 1), 4),
        Effect::C64 | Effect::Cpc => ((160, 200), (2, 1), 4),
        Effect::Ega => ((320, 200), (1, 1), 4),
        // 348 lines, which its monitor drew as tall as 540 square pixels.
        Effect::Hercules => ((720, 540), (1, 1), 4),
        Effect::Mac => ((512, 342), (1, 1), 4),
        Effect::Workbench => ((640, 512), (1, 1), 4),
        Effect::Amiga | Effect::Ham => ((320, 256), (1, 1), 4),
        // Blocks two across and three down in each of 40 by 25 characters.
        Effect::Teletext => ((80, 75), (5, 4), 4),
        Effect::Web => ((640, 480), (1, 1), 4),
        Effect::Riso => ((800, 800), (1, 1), 4),
        Effect::PlayStation | Effect::Original | Effect::Paper | Effect::Comic => {
            ((320, 240), (1, 1), 4)
        }
    };
    Display {
        size,
        pixel,
        dot_size,
    }
}

/// How much colour a photo is given before it meets a small fixed palette,
/// whose nearest match to a pale colour is otherwise a grey.
pub fn vivid(effect: Effect) -> f64 {
    match effect {
        Effect::Nes | Effect::C64 | Effect::Spectrum | Effect::AppleII | Effect::Teletext => 1.5,
        Effect::Riso => 1.6,
        Effect::Ega | Effect::Workbench | Effect::Cpc => 1.2,
        _ => 1.0,
    }
}

/// Redraws `data` within what the machine could show.
pub fn apply(effect: Effect, data: &mut [u8], width: usize, tweaks: Tweaks) {
    let own = match effect {
        Effect::Cga | Effect::Ega | Effect::St | Effect::Amiga | Effect::Ham | Effect::Hercules => {
            Pattern::Diffusion
        }
        Effect::Mac | Effect::Workbench => Pattern::Atkinson,
        _ => Pattern::Ordered,
    };
    let dither = Dither {
        pattern: if tweaks.pattern == Pattern::Own {
            own
        } else {
            tweaks.pattern
        },
        strength: f64::from(tweaks.strength) / 100.0,
        mono: false,
        limit: f64::INFINITY,
    };
    match effect {
        Effect::Pocket => ramp(data, width, dither, &POCKET),
        Effect::VirtualBoy => ramp(data, width, dither, &VIRTUAL_BOY),
        Effect::Hercules => ramp(data, width, dither, &AMBER),
        Effect::Mac => ramp(data, width, dither, &BLACK_WHITE),
        Effect::Cga => fixed(data, width, &dither, &CGA),
        Effect::Ega => fixed(data, width, &dither, &EGA),
        Effect::Workbench => fixed(data, width, &dither, &WORKBENCH),
        Effect::St => fixed(data, width, &dither, &median_cut(visible(data), 8, 16)),
        Effect::Amiga => fixed(data, width, &dither, &median_cut(visible(data), 16, 32)),
        Effect::Cpc => fixed(data, width, &dither, &median_cut(visible(data), 3, 16)),
        Effect::PlayStation => levels(data, width, &dither, 32),
        Effect::Web => levels(data, width, &dither, 6),
        Effect::Ham => ham(data, width, &dither),
        Effect::Nes => tiles(data, width, dither, 16, 4, |samples| {
            let mut tally = [0; NES.len()];
            for sample in samples {
                tally[nearest(&NES, *sample)] += 1;
            }
            // Every palette shares the one backdrop, which is black here.
            grow(&NES, &tally, vec![13], 4)
                .into_iter()
                .map(|i| NES[i])
                .collect()
        }),
        Effect::Snes => tiles(data, width, dither, 8, 8, |samples| sixteen(samples, 32)),
        Effect::MegaDrive => tiles(data, width, dither, 8, 4, |samples| sixteen(samples, 8)),
        Effect::C64 => c64(data, width, dither),
        Effect::Spectrum => {
            // Two colours to a character, both bright or neither.
            let banks = [215u8, 255].iter().flat_map(|on| pairs(*on)).collect();
            banked(data, Cells::new(8, 8, width), dither, 128.0, banks);
        }
        Effect::Teletext => {
            banked(
                data,
                Cells::new(2, 3, width),
                dither,
                96.0,
                pairs(255).collect(),
            );
        }
        Effect::AppleII => {
            // Seven dots to a byte, two to a colour, and one bit in each byte
            // that chooses between green with violet and orange with blue.
            let cells = Cells {
                across: 7,
                parts: 2,
                down: 1,
                width,
            };
            let banks = vec![
                vec![[0, 0, 0], [255, 255, 255], [20, 245, 60], [255, 68, 253]],
                vec![[0, 0, 0], [255, 255, 255], [255, 106, 60], [20, 207, 253]],
            ];
            banked(data, cells, dither, 128.0, banks);
        }
        Effect::Original | Effect::Paper | Effect::Comic | Effect::Riso => (),
    }
}

fn visible(data: &[u8]) -> impl Iterator<Item = Rgb> {
    data.as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[3] != 0)
        .map(|p| [p[0], p[1], p[2]])
}

/// Every two of the eight colours that are each of red, green and blue `on`
/// or off.
fn pairs(on: u8) -> impl Iterator<Item = Vec<Rgb>> {
    let colour = move |i: u8| [i >> 1 & 1, i >> 2, i & 1].map(|bit| bit * on);
    (0..8).flat_map(move |a| (a + 1..8).map(move |b| vec![colour(a), colour(b)]))
}

fn sixteen(samples: &[[f64; 3]], levels: usize) -> Vec<Rgb> {
    let pixels = samples.iter().map(|s| s.map(|v| v.round() as u8));
    let mut palette = median_cut(pixels, levels, 15);
    palette.push([0, 0, 0]);
    palette
}

fn ramp(data: &mut [u8], width: usize, dither: Dither, shades: &[Rgb]) {
    let top = (shades.len() - 1) as f64;
    quantise(
        data,
        width,
        &Dither {
            mono: true,
            ..dither
        },
        |_| 255.0 / top,
        |_, sample| {
            // A half rounds up, as adding the threshold and truncating does.
            let shade = (sample[0] / 255.0 * top + 0.5).clamp(0.0, top) as usize;
            ([(shade as f64 * 255.0 / top) as u8; 3], shades[shade])
        },
    );
}

fn fixed(data: &mut [u8], width: usize, dither: &Dither, palette: &[Rgb]) {
    let apart = spread(palette);
    quantise(
        data,
        width,
        dither,
        |_| apart,
        |_, sample| {
            let colour = palette[nearest(palette, sample)];
            (colour, colour)
        },
    );
}

fn levels(data: &mut [u8], width: usize, dither: &Dither, count: u32) {
    let apart = 255.0 / f64::from(count - 1);
    quantise(
        data,
        width,
        dither,
        |_| apart,
        |_, sample| {
            let colour = sample.map(|v| level(v, count));
            (colour, colour)
        },
    );
}

/// Hold-and-modify: a pixel is one of sixteen colours, or the pixel to its
/// left with one of its channels changed. Hard edges take three pixels to
/// settle, which is the fringe HAM is known by.
fn ham(data: &mut [u8], width: usize, dither: &Dither) {
    let base = median_cut(visible(data), 16, 16);
    let Some(border) = base.first().copied() else {
        return;
    };
    let mut held = border;
    quantise(
        data,
        width,
        dither,
        |_| 17.0,
        |n, sample| {
            if n % width == 0 {
                held = border;
            }
            let mut best = base[nearest(&base, sample)];
            for k in 0..3 {
                let mut modified = held;
                modified[k] = level(sample[k], 16);
                if distance(sample, modified) < distance(sample, best) {
                    best = modified;
                }
            }
            held = best;
            (best, best)
        },
    );
}

/// Draws each cell with the palette `which` names for it.
fn celled(data: &mut [u8], cells: Cells, dither: Dither, palettes: &[Vec<Rgb>], which: &[usize]) {
    let apart: Vec<f64> = palettes.iter().map(|p| spread(p)).collect();
    quantise(
        data,
        cells.width,
        &Dither {
            limit: 32.0,
            ..dither
        },
        |n| apart[which[cells.of(n)]],
        |n, sample| {
            let palette = &palettes[which[cells.of(n)]];
            let colour = palette[nearest(palette, sample)];
            (colour, colour)
        },
    );
}

/// Cells that each take one of a fixed set of palettes.
fn banked(data: &mut [u8], cells: Cells, dither: Dither, push: f64, banks: Vec<Vec<Rgb>>) {
    let wanted = samples(data, cells, push * dither.strength);
    let which = assign(&wanted, cells.count(data.len() / 4), &banks);
    celled(data, cells, dither, &banks, &which);
}

/// Square tiles that each take one of a few palettes, which `build` makes to
/// suit the tiles that share them.
fn tiles(
    data: &mut [u8],
    width: usize,
    dither: Dither,
    side: usize,
    banks: usize,
    build: impl Fn(&[[f64; 3]]) -> Vec<Rgb>,
) {
    let cells = Cells::new(side, side, width);
    let count = cells.count(data.len() / 4);
    let wanted = samples(data, cells, 24.0 * dither.strength);
    if wanted.is_empty() {
        return;
    }
    // Begin by sharing out the tiles by their average colour.
    let mut means = vec![([0f64; 3], 0f64); count];
    for (cell, sample) in &wanted {
        let (sum, n) = &mut means[*cell];
        for k in 0..3 {
            sum[k] += sample[k];
        }
        *n += 1.0;
    }
    let means: Vec<[f64; 3]> = means
        .iter()
        .map(|(s, n)| s.map(|v| v / n.max(1.0)))
        .collect();
    let seeds = median_cut(means.iter().map(|m| m.map(|v| v.round() as u8)), 32, banks);
    let mut which: Vec<usize> = means.iter().map(|m| nearest(&seeds, *m)).collect();
    let mut palettes = Vec::new();
    for _ in 0..3 {
        let mut groups = vec![Vec::new(); seeds.len()];
        for (cell, sample) in &wanted {
            groups[which[*cell]].push(*sample);
        }
        palettes = groups
            .iter()
            .filter(|g| !g.is_empty())
            .map(|g| build(g))
            .collect();
        which = assign(&wanted, count, &palettes);
    }
    celled(data, cells, dither, &palettes, &which);
}

/// Multicolour mode: a background shared by the whole picture, and three more
/// of the sixteen in each character.
fn c64(data: &mut [u8], width: usize, dither: Dither) {
    let cells = Cells::new(4, 8, width);
    let mut tallies = vec![[0u32; 16]; cells.count(data.len() / 4)];
    let mut all = [0u32; 16];
    for (cell, sample) in samples(data, cells, 64.0 * dither.strength) {
        let colour = nearest(&C64, sample);
        tallies[cell][colour] += 1;
        all[colour] += 1;
    }
    let background = (0..16).max_by_key(|i| all[*i]).unwrap_or(0);
    let palettes: Vec<Vec<Rgb>> = tallies
        .iter()
        .map(|tally| {
            grow(&C64, tally, vec![background], 4)
                .into_iter()
                .map(|i| C64[i])
                .collect()
        })
        .collect();
    let which: Vec<usize> = (0..palettes.len()).collect();
    celled(data, cells, dither, &palettes, &which);
}
