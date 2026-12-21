//! The raster drawn over device pixels, as blocks or as a display showed them.

use crate::{Plan, Rgb, Screen};

pub fn show(raster: &[u8], plan: &Plan, screen: Screen, gap: Rgb) -> Vec<u8> {
    let (width, (kx, ky)) = (
        plan.raster.0 as usize,
        (plan.step.0 as usize, plan.step.1 as usize),
    );
    let (ow, oh) = (plan.out.0 as usize, plan.out.1 as usize);
    let mut out = Vec::with_capacity(ow * oh * 4);
    if screen == Screen::Plain {
        for y in 0..oh {
            if y % ky != 0 {
                out.extend_from_within(out.len() - ow * 4..);
                continue;
            }
            let row = &raster[y / ky * width * 4..][..width * 4];
            for px in row.as_chunks::<4>().0 {
                let left = ow * 4 - out.len() % (ow * 4);
                for _ in 0..kx.min(left / 4) {
                    out.extend_from_slice(px);
                }
            }
        }
        return out;
    }
    for y in 0..oh {
        let row = &raster[y / ky * width * 4..][..width * 4];
        let px = row.as_chunks::<4>().0;
        // From -0.5 to 0.5 down the scanline.
        let off = ((y % ky) as f64 + 0.5) / ky as f64 - 0.5;
        for x in 0..ow {
            let here = px[x / kx];
            let mut colour = [here[0], here[1], here[2]];
            if screen == Screen::Lcd {
                if x % kx == kx - 1 || y % ky == ky - 1 {
                    colour = std::array::from_fn(|k| {
                        ((u16::from(colour[k]) * 3 + u16::from(gap[k]) * 2) / 5) as u8
                    });
                }
            } else {
                // The beam slides from one pixel to the next along a line, and
                // is thicker the brighter it is.
                let at = (x as f64 + 0.5) / kx as f64 - 0.5;
                let left = at.max(0.0) as usize;
                let part = (at - left as f64).clamp(0.0, 1.0);
                let next = px[(left + 1).min(width - 1)];
                colour = std::array::from_fn(|k| {
                    let v = f64::from(px[left][k]) * (1.0 - part) + f64::from(next[k]) * part;
                    let beam = 1.0 - (off / (0.62 + v / 255.0 * 0.5)).powi(2);
                    // The tube's stripes of red, green and blue.
                    let stripe = if x % 3 == k { 1.25 } else { 0.95 };
                    (v * beam * beam * stripe).round() as u8
                });
            }
            out.extend_from_slice(&[colour[0], colour[1], colour[2], here[3]]);
        }
    }
    out
}
