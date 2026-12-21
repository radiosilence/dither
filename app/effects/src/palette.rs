//! Choosing colours: the nearest of a palette, and palettes made to suit a
//! picture or a part of one.

use crate::quantise::threshold;
use crate::{Pattern, Rgb};

pub fn distance(a: [f64; 3], b: Rgb) -> f64 {
    (0..3).map(|k| (a[k] - f64::from(b[k])).powi(2)).sum()
}

pub fn nearest(palette: &[Rgb], sample: [f64; 3]) -> usize {
    let mut best = (f64::INFINITY, 0);
    for (i, colour) in palette.iter().enumerate() {
        let d = distance(sample, *colour);
        if d < best.0 {
            best = (d, i);
        }
    }
    best.1
}

/// How far apart a palette's neighbouring colours are in each channel, on
/// average.
pub fn spread(palette: &[Rgb]) -> f64 {
    let mut total = 0.0;
    for (i, a) in palette.iter().enumerate() {
        total += palette
            .iter()
            .enumerate()
            .filter(|(j, b)| *j != i && *b != a)
            .map(|(_, b)| distance(a.map(f64::from), *b))
            .min_by(f64::total_cmp)
            .unwrap_or(0.0)
            .sqrt();
    }
    total / palette.len().max(1) as f64 / 3f64.sqrt()
}

/// The nearest of `levels` evenly spaced values.
pub fn level(v: f64, levels: u32) -> u8 {
    let top = f64::from(levels - 1);
    ((v / 255.0 * top).round().clamp(0.0, top) * 255.0 / top).round() as u8
}

/// Up to `count` colours by median cut, on hardware with `levels` a channel.
/// Colours that tie keep the order they first appear in.
pub fn median_cut(pixels: impl Iterator<Item = Rgb>, levels: usize, count: usize) -> Vec<Rgb> {
    let top = levels - 1;
    let mut counts = vec![0u32; levels * levels * levels];
    let mut colours = Vec::new();
    for px in pixels {
        let rgb = px.map(|v| (usize::from(v) * top + 127) / 255);
        let index = (rgb[0] * levels + rgb[1]) * levels + rgb[2];
        if counts[index] == 0 {
            colours.push((rgb, index));
        }
        counts[index] += 1;
    }
    if colours.is_empty() {
        return vec![];
    }
    // Each box with its longest side, so a cut measures only its halves.
    type Colours = Vec<([usize; 3], usize)>;
    let measure = |group: &Colours| {
        let mut longest = (0, 0);
        for k in 0..3 {
            let (lo, hi) = group.iter().fold((usize::MAX, 0), |(lo, hi), (rgb, _)| {
                (lo.min(rgb[k]), hi.max(rgb[k]))
            });
            if hi - lo > longest.0 {
                longest = (hi - lo, k);
            }
        }
        longest
    };
    let mut boxes = vec![(measure(&colours), colours)];
    while boxes.len() < count {
        let (mut widest, mut chosen, mut axis) = (0, 0, 0);
        for (i, ((side, k), _)) in boxes.iter().enumerate() {
            if *side > widest {
                (widest, chosen, axis) = (*side, i, *k);
            }
        }
        if widest == 0 {
            break;
        }
        let (longest, group) = &mut boxes[chosen];
        group.sort_by_key(|(rgb, _)| rgb[axis]);
        let mut remaining = group
            .iter()
            .map(|(_, i)| counts[*i])
            .sum::<u32>()
            .div_ceil(2);
        let mut split = 0;
        while remaining > 0 && split + 1 < group.len() {
            remaining = remaining.saturating_sub(counts[group[split].1]);
            split += 1;
        }
        let right = group.split_off(split);
        *longest = measure(group);
        boxes.push((measure(&right), right));
    }
    boxes
        .iter()
        .map(|(_, group)| {
            let total = group
                .iter()
                .map(|(_, i)| u64::from(counts[*i]))
                .sum::<u64>();
            std::array::from_fn(|k| {
                let sum = group
                    .iter()
                    .map(|(rgb, i)| rgb[k] as u64 * u64::from(counts[*i]))
                    .sum::<u64>();
                (((sum + total / 2) / total * 255 + top as u64 / 2) / top as u64) as u8
            })
        })
        .collect()
}

/// A picture divided into cells, each `across` over `parts` pixels wide.
#[derive(Clone, Copy)]
pub struct Cells {
    pub across: usize,
    pub parts: usize,
    pub down: usize,
    pub width: usize,
}

impl Cells {
    pub fn new(across: usize, down: usize, width: usize) -> Self {
        Self {
            across,
            parts: 1,
            down,
            width,
        }
    }

    fn row(&self) -> usize {
        ((self.width - 1) * self.parts) / self.across + 1
    }

    pub fn of(&self, n: usize) -> usize {
        let (x, y) = (n % self.width, n / self.width);
        y / self.down * self.row() + x * self.parts / self.across
    }

    pub fn count(&self, pixels: usize) -> usize {
        pixels.div_ceil(self.width).div_ceil(self.down) * self.row()
    }
}

/// The visible pixels a palette is chosen by, with their cell. Each is pushed
/// up or down by an ordered pattern, so a cell of one flat shade asks for the
/// colours either side of it. A large picture gives every second pixel of
/// every second row, enough to choose by, or of every row where a cell is one
/// row high.
pub fn samples(data: &[u8], cells: Cells, spread: f64) -> Vec<(usize, [f64; 3])> {
    let stride = if data.len() / 4 > 120_000 && cells.across > 3 {
        2
    } else {
        1
    };
    let rows = if cells.down > 1 { stride } else { 1 };
    data.as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .filter_map(|(n, px)| {
            let (x, y) = (n % cells.width, n / cells.width);
            if px[3] == 0 || x % stride != 0 || y % rows != 0 {
                return None;
            }
            let push = (threshold(Pattern::Ordered, x / stride, y / rows) - 0.5) * spread;
            Some((cells.of(n), [0, 1, 2].map(|k| f64::from(px[k]) + push)))
        })
        .collect()
}

/// The palette that suits each cell best.
pub fn assign(samples: &[(usize, [f64; 3])], cells: usize, palettes: &[Vec<Rgb>]) -> Vec<usize> {
    let mut costs = vec![0f64; cells * palettes.len()];
    for (cell, sample) in samples {
        let row = &mut costs[cell * palettes.len()..][..palettes.len()];
        for (cost, palette) in row.iter_mut().zip(palettes) {
            *cost += palette
                .iter()
                .map(|c| distance(*sample, *c))
                .fold(f64::INFINITY, f64::min);
        }
    }
    costs
        .chunks_exact(palettes.len())
        .map(|row| {
            let mut best = 0;
            for (i, cost) in row.iter().enumerate() {
                if *cost < row[best] {
                    best = i;
                }
            }
            best
        })
        .collect()
}

/// `chosen` grown to `count` colours of `table`, each time by the one that
/// most improves how `tally` (how often each colour is wanted) is served.
pub fn grow(table: &[Rgb], tally: &[u32], mut chosen: Vec<usize>, count: usize) -> Vec<usize> {
    while chosen.len() < count {
        let mut best = (f64::INFINITY, 0);
        for candidate in (0..table.len()).filter(|c| !chosen.contains(c)) {
            let mut cost = 0.0;
            for (want, times) in tally.iter().enumerate().filter(|(_, t)| **t > 0) {
                let from = table[want].map(f64::from);
                let served = chosen
                    .iter()
                    .chain([&candidate])
                    .map(|c| distance(from, table[*c]))
                    .fold(f64::INFINITY, f64::min);
                cost += served * f64::from(*times);
            }
            if cost < best.0 {
                best = (cost, candidate);
            }
        }
        chosen.push(best.1);
    }
    chosen
}
