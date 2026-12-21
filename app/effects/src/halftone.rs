//! Print: screens of round dots, and the stencil duplicator's grain.
//!
//! Only sums, products and square roots, which are exact alike everywhere, so
//! the browser and the app draw the same picture.

use crate::quantise::{Dither, luma, quantise};
use crate::{Pattern, Plan, Tweaks};

/// A cosine of whole turns, near enough: two parabolas.
fn wave(turns: f64) -> f64 {
    // Not `round`, which WebAssembly has no instruction for.
    let part = turns - turns.floor();
    let t = part.min(1.0 - part);
    if t < 0.25 {
        1.0 - 16.0 * t * t
    } else {
        16.0 * (0.5 - t) * (0.5 - t) - 1.0
    }
}

fn hill(u: f64, v: f64) -> f64 {
    (wave(u) + wave(v)) / 4.0 + 0.5
}

const STEPS: usize = 1024;

/// For each height of [`hill`], the share of a cell that stands higher: the
/// amount of ink at which the dot has grown to reach it.
fn growth() -> Vec<f64> {
    const SIDE: usize = 128;
    let mut heights = vec![0u32; STEPS + 1];
    for i in 0..SIDE * SIDE {
        let at = |n: usize| (n as f64 + 0.5) / SIDE as f64;
        heights[(hill(at(i % SIDE), at(i / SIDE)) * STEPS as f64) as usize] += 1;
    }
    let mut above = 0;
    let mut shares: Vec<f64> = heights
        .iter()
        .rev()
        .map(|n| {
            above += n;
            f64::from(above - n / 2) / (SIDE * SIDE) as f64
        })
        .collect();
    shares.reverse();
    shares
}

struct Ink {
    colour: [f64; 3],
    /// The cosine and sine of its screen's angle.
    angle: (f64, f64),
}

const NEWSPRINT: [f64; 3] = [246.0, 241.0, 226.0];
const HALF: f64 = std::f64::consts::FRAC_1_SQRT_2;
const NEWS: [Ink; 1] = [Ink {
    colour: [30.0, 28.0, 26.0],
    angle: (HALF, HALF),
}];
/// The four process inks at the angles that keep their dots from beating
/// against each other.
const PROCESS: [Ink; 4] = [
    Ink {
        colour: [0.0, 158.0, 224.0],
        angle: (0.965_925_826_289_068_3, 0.258_819_045_102_520_74),
    },
    Ink {
        colour: [230.0, 0.0, 126.0],
        angle: (0.258_819_045_102_520_74, 0.965_925_826_289_068_3),
    },
    Ink {
        colour: [255.0, 236.0, 0.0],
        angle: (1.0, 0.0),
    },
    Ink {
        colour: [35.0, 31.0, 32.0],
        angle: (HALF, HALF),
    },
];

/// How far a dot grows for its soft-edged cell to hold `amount` of ink.
fn swell(amount: f64, soft: f64) -> f64 {
    if amount < soft / 2.0 {
        (2.0 * soft * amount).sqrt()
    } else if amount > 1.0 - soft / 2.0 {
        1.0 + soft - (2.0 * soft * (1.0 - amount).max(0.0)).sqrt()
    } else {
        amount + soft / 2.0
    }
}

pub fn screen(raster: &[u8], plan: &Plan, colour: bool) -> Vec<u8> {
    let inks: &[Ink] = if colour { &PROCESS } else { &NEWS };
    let (rw, rh) = (plan.raster.0 as usize, plan.raster.1 as usize);
    // How much of each ink a sample wants, and its opacity last.
    let wants: Vec<[f64; 5]> = raster
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| {
            let alpha = f64::from(px[3]) / 255.0;
            if !colour {
                return [(1.0 - luma(px) / 255.0) * alpha, 0.0, 0.0, 0.0, alpha];
            }
            let [c, m, y] = [0, 1, 2].map(|k| 1.0 - f64::from(px[k]) / 255.0);
            // Black takes over from the three in the shadows.
            let grey = c.min(m).min(y);
            let black = grey * grey;
            let rest = |v: f64| {
                if black < 1.0 {
                    (v - black) / (1.0 - black) * alpha
                } else {
                    0.0
                }
            };
            [rest(c), rest(m), rest(y), black * alpha, alpha]
        })
        .collect();
    let growth = growth();
    // How much of the dot's growth one pixel spans. An edge fades over that
    // much, so a dot of few pixels keeps its size rather than its corners.
    let soft = (1.8 / plan.pitch).min(1.0);
    let mut out = Vec::with_capacity((plan.out.0 * plan.out.1 * 4) as usize);
    for y in 0..plan.out.1 {
        let py = f64::from(y) + 0.5;
        let sy = (py * 2.0 / plan.pitch - 0.5).clamp(0.0, (rh - 1) as f64);
        let (top, fy) = (sy as usize, sy.fract());
        let above = &wants[top * rw..][..rw];
        let below = &wants[(top + 1).min(rh - 1) * rw..][..rw];
        for x in 0..plan.out.0 {
            let px = f64::from(x) + 0.5;
            let sx = (px * 2.0 / plan.pitch - 0.5).clamp(0.0, (rw - 1) as f64);
            let (left, fx) = (sx as usize, sx.fract());
            let right = (left + 1).min(rw - 1);
            let want = |i: usize| {
                (above[left][i] * (1.0 - fx) + above[right][i] * fx) * (1.0 - fy)
                    + (below[left][i] * (1.0 - fx) + below[right][i] * fx) * fy
            };
            let mut paper = NEWSPRINT;
            for (i, ink) in inks.iter().enumerate() {
                let amount = want(i);
                if amount <= 0.0 {
                    continue;
                }
                let (cos, sin) = ink.angle;
                let u = (px * cos + py * sin) / plan.pitch;
                let v = (py * cos - px * sin) / plan.pitch;
                let reached = growth[(hill(u, v) * STEPS as f64) as usize];
                let cover = ((swell(amount, soft) - reached) / soft).clamp(0.0, 1.0);
                for k in 0..3 {
                    paper[k] *= 1.0 - cover * (1.0 - ink.colour[k] / 255.0);
                }
            }
            let [r, g, b] = paper.map(|v| v.round() as u8);
            out.extend_from_slice(&[r, g, b, (want(4) * 255.0).round() as u8]);
        }
    }
    out
}

/// A duplicator's two drums, fluorescent pink and blue, a little out of
/// register with each other.
pub fn riso(raster: &[u8], plan: &Plan, tweaks: Tweaks) -> Vec<u8> {
    const PAPER: [f64; 3] = [247.0, 243.0, 233.0];
    const PINK: [f64; 3] = [255.0, 72.0, 176.0];
    const BLUE: [f64; 3] = [0.0, 120.0, 191.0];
    let (rw, rh) = (plan.raster.0 as usize, plan.raster.1 as usize);
    // One plate is dithered from the right and the other from the left, or
    // their dots would fall on each other and never mix.
    let plate = |mirrored: bool, amount: fn(f64, f64, f64) -> f64| {
        let mut data = raster.to_vec();
        for px in data.as_chunks_mut::<4>().0 {
            let [r, g, b] = [px[0], px[1], px[2]].map(f64::from);
            let v = amount(r, g, b).round() as u8;
            px[..3].fill(v);
        }
        let mirror = |data: &mut [u8]| {
            for row in data.chunks_exact_mut(rw * 4) {
                row.as_chunks_mut::<4>().0.reverse();
            }
        };
        if mirrored {
            mirror(&mut data);
        }
        let dither = Dither {
            pattern: if tweaks.pattern == Pattern::Own {
                Pattern::Diffusion
            } else {
                tweaks.pattern
            },
            strength: f64::from(tweaks.strength) / 100.0,
            mono: true,
            limit: 64.0,
        };
        quantise(
            &mut data,
            rw,
            &dither,
            |_| 255.0,
            |_, sample| {
                let v = if sample[0] < 127.5 { 0 } else { 255 };
                ([v; 3], [v; 3])
            },
        );
        if mirrored {
            mirror(&mut data);
        }
        data
    };
    // Pink carries what is not green or blue, and blue what is not red.
    let pink = plate(true, |_, g, b| g * 0.7 + b * 0.3);
    let blue = plate(false, |r, g, _| r * 0.8 + g * 0.2);
    let mut out = Vec::with_capacity((plan.out.0 * plan.out.1 * 4) as usize);
    let slip = (rw.max(rh) / 340).max(1);
    for y in 0..plan.out.1 as usize {
        for x in 0..plan.out.0 as usize {
            let (px, py) = (x / plan.step.0 as usize, y / plan.step.1 as usize);
            let here = py * rw + px;
            let slipped = (py + slip).min(rh - 1) * rw + (px + slip).min(rw - 1);
            let mut paper = PAPER;
            for (plate, at, ink) in [(&pink, slipped, PINK), (&blue, here, BLUE)] {
                if plate[at * 4] == 0 && plate[at * 4 + 3] != 0 {
                    for k in 0..3 {
                        paper[k] *= ink[k] / 255.0;
                    }
                }
            }
            let [r, g, b] = paper.map(|v| v.round() as u8);
            out.extend_from_slice(&[r, g, b, raster[here * 4 + 3]]);
        }
    }
    out
}
