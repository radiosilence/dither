//! Dithering: spreading what a palette cannot show over neighbouring pixels.

use crate::{Pattern, Rgb};

pub struct Dither {
    pub pattern: Pattern,
    /// 0 to 1.
    pub strength: f64,
    /// Judge pixels by their lightness alone.
    pub mono: bool,
    /// How far carried error may push a sample beyond black and white. A cell
    /// held to a few colours can otherwise never settle its debt, and smears
    /// it over its neighbours.
    pub limit: f64,
}

/// 0 to 255.
pub fn luma(px: &[u8; 4]) -> f64 {
    (54 * u32::from(px[0]) + 183 * u32::from(px[1]) + 19 * u32::from(px[2])) as f64 / 256.0
}

pub fn threshold(pattern: Pattern, x: usize, y: usize) -> f64 {
    const BAYER: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
    match pattern {
        Pattern::Lines => (f64::from([0u8, 2, 1, 3][x % 4]) + 0.5) / 4.0,
        Pattern::Noise => {
            let mut h = (x as u32)
                .wrapping_mul(0x9e37_79b1)
                .wrapping_add((y as u32).wrapping_mul(0x85eb_ca77));
            h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
            h = (h ^ (h >> 12)).wrapping_mul(0x297a_2d39);
            f64::from(h ^ (h >> 15)) / 4_294_967_296.0
        }
        _ => (f64::from(BAYER[y % 4 * 4 + x % 4]) + 0.5) / 16.0,
    }
}

const FLOYD_STEINBERG: &[(isize, usize, f64)] = &[
    (1, 0, 7.0 / 16.0),
    (-1, 1, 3.0 / 16.0),
    (0, 1, 5.0 / 16.0),
    (1, 1, 1.0 / 16.0),
];
/// Six eighths of the error: the rest is dropped, which keeps highlights and
/// shadows clean.
const ATKINSON: &[(isize, usize, f64)] = &[
    (1, 0, 0.125),
    (2, 0, 0.125),
    (-1, 1, 0.125),
    (0, 1, 0.125),
    (1, 1, 0.125),
    (0, 2, 0.125),
];

/// Replaces each visible pixel. `spread` is the distance between neighbouring
/// colours at a pixel, over which an ordered pattern ranges. `pick` chooses
/// from a sample the colour it stands for and the colour it is painted.
pub fn quantise(
    data: &mut [u8],
    width: usize,
    dither: &Dither,
    spread: impl Fn(usize) -> f64,
    mut pick: impl FnMut(usize, [f64; 3]) -> (Rgb, Rgb),
) {
    let kernel = match dither.pattern {
        Pattern::Diffusion => FLOYD_STEINBERG,
        Pattern::Atkinson => ATKINSON,
        _ => &[],
    };
    let mut errors = vec![[0f32; 3]; if kernel.is_empty() { 0 } else { data.len() / 4 }];
    for (n, px) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        if px[3] == 0 {
            continue;
        }
        let (x, y) = (n % width, n / width);
        let mut sample = if dither.mono {
            [luma(px); 3]
        } else {
            [0, 1, 2].map(|k| f64::from(px[k]))
        };
        if kernel.is_empty() {
            let push = (threshold(dither.pattern, x, y) - 0.5) * spread(n) * dither.strength;
            sample = sample.map(|v| v + push);
        } else {
            for (v, e) in sample.iter_mut().zip(errors[n]) {
                *v = (*v + f64::from(e)).clamp(-dither.limit, 255.0 + dither.limit);
            }
        }
        let (near, paint) = pick(n, sample);
        px[..3].copy_from_slice(&paint);
        for &(dx, dy, weight) in kernel {
            let Some(to) = x.checked_add_signed(dx).filter(|x| *x < width) else {
                continue;
            };
            if let Some(owed) = errors.get_mut((y + dy) * width + to) {
                for k in 0..3 {
                    let error = (sample[k] - f64::from(near[k])) * dither.strength;
                    owed[k] = (f64::from(owed[k]) + error * weight) as f32;
                }
            }
        }
    }
}
