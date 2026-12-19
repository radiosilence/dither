//! Still-image filters for the native viewer and WebAssembly, on straight RGBA.
#[cfg(target_arch = "wasm32")]
mod wasm;

#[derive(Debug, Clone, Copy, Default, Hash, PartialEq, Eq)]
#[cfg_attr(
    not(target_arch = "wasm32"),
    derive(serde::Deserialize, serde::Serialize),
    serde(rename_all = "lowercase")
)]
pub enum Effect {
    Pocket,
    Paper,
    Cga,
    St,
    #[default]
    #[cfg_attr(not(target_arch = "wasm32"), serde(other))]
    Original,
}

type Rgb = [u8; 3];

impl Effect {
    pub fn bounds(self, dot_size: u8) -> Option<(u32, u32)> {
        let size = u32::from(dot_size.clamp(2, 16));
        match self {
            Self::Pocket => Some((128, 112)),
            Self::Paper => Some((512, 512)),
            Self::Cga | Self::St => Some((320, 200)),
            Self::Original => None,
        }
        .map(|(w, h)| (w * 8 / size, h * 8 / size))
    }

    pub fn apply(self, data: &mut [u8], width: usize) {
        if width == 0 {
            return;
        }
        match self {
            Self::Original => (),
            Self::Cga => diffuse(
                data,
                width,
                &[[0, 0, 0], [85, 255, 255], [255, 85, 255], [255, 255, 255]],
            ),
            Self::St => diffuse(data, width, &st_palette(data)),
            Self::Pocket | Self::Paper => {
                let (matrix, ramp): ([usize; 16], &[Rgb]) = if self == Self::Pocket {
                    (
                        [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5],
                        &[[18, 37, 27], [57, 99, 70], [144, 174, 84], [220, 233, 138]],
                    )
                } else {
                    (
                        [12, 5, 6, 13, 4, 0, 1, 7, 11, 3, 2, 8, 15, 10, 9, 14],
                        &[[24, 23, 20], [255, 249, 236]],
                    )
                };
                for (n, px) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    if px[3] == 0 {
                        continue;
                    }
                    let light = (54 * usize::from(px[0])
                        + 183 * usize::from(px[1])
                        + 19 * usize::from(px[2])) as f64
                        / (256.0 * 255.0);
                    let threshold =
                        (matrix[(n / width % 4) * 4 + n % width % 4] as f64 + 0.5) / 16.0;
                    let shade = (light * (ramp.len() - 1) as f64 + threshold) as usize;
                    px[..3].copy_from_slice(&ramp[shade]);
                }
            }
        }
    }
}

// Preserve first occurrence when two colours tie during a median cut.
fn st_palette(data: &[u8]) -> Vec<Rgb> {
    let mut counts = [0u32; 512];
    let mut colours = Vec::new();
    for px in data.as_chunks::<4>().0.iter().filter(|p| p[3] != 0) {
        let rgb = [px[0], px[1], px[2]].map(|v| (usize::from(v) * 7 + 127) / 255);
        let index = rgb[0] * 64 + rgb[1] * 8 + rgb[2];
        if counts[index] == 0 {
            colours.push((rgb, index));
        }
        counts[index] += 1;
    }
    if colours.is_empty() {
        return vec![];
    }
    let mut boxes = vec![colours];
    while boxes.len() < 16 {
        let (mut widest, mut chosen, mut axis) = (0, 0, 0);
        for (i, group) in boxes.iter().enumerate() {
            for k in 0..3 {
                let (lo, hi) = group.iter().fold((7, 0), |(lo, hi), (rgb, _)| {
                    (lo.min(rgb[k]), hi.max(rgb[k]))
                });
                if hi - lo > widest {
                    (widest, chosen, axis) = (hi - lo, i, k);
                }
            }
        }
        if widest == 0 {
            break;
        }
        let group = &mut boxes[chosen];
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
        boxes.push(right);
    }
    boxes
        .iter()
        .map(|group| {
            let total = group.iter().map(|(_, i)| counts[*i]).sum::<u32>();
            std::array::from_fn(|k| {
                let sum = group
                    .iter()
                    .map(|(rgb, i)| rgb[k] as u32 * counts[*i])
                    .sum::<u32>();
                (((sum + total / 2) / total * 255 + 3) / 7) as u8
            })
        })
        .collect()
}

fn diffuse(data: &mut [u8], width: usize, palette: &[Rgb]) {
    // The web filter accumulates into Float32Array but computes in doubles.
    let mut errors = vec![[0f32; 3]; data.len() / 4];
    for (n, px) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        if px[3] == 0 {
            continue;
        }
        let x = n % width;
        let sample = [0, 1, 2].map(|k| f64::from(px[k]) + f64::from(errors[n][k]));
        let mut best = f64::INFINITY;
        for colour in palette {
            let distance = (0..3)
                .map(|k| (sample[k] - f64::from(colour[k])).powi(2))
                .sum::<f64>();
            if distance < best {
                best = distance;
                px[..3].copy_from_slice(colour);
            }
        }
        for k in 0..3 {
            let error = (sample[k] - f64::from(px[k])) / 16.0;
            let mut add = |index: usize, weight: f64| {
                if let Some(row) = errors.get_mut(index) {
                    row[k] = (f64::from(row[k]) + error * weight) as f32;
                }
            };
            if x + 1 < width {
                add(n + 1, 7.0)
            }
            if x > 0 {
                add(n + width - 1, 3.0)
            }
            add(n + width, 5.0);
            if x + 1 < width {
                add(n + width + 1, 1.0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_web_filters() {
        #[derive(serde::Deserialize)]
        struct Fixture {
            width: usize,
            input: Vec<u8>,
            output: std::collections::HashMap<Effect, Vec<u8>>,
        }
        let fixture: Fixture =
            serde_json::from_str(include_str!("../../../tests/palettes.json")).unwrap();
        assert_eq!(fixture.output.len(), 4);
        for (effect, expected) in fixture.output {
            let mut data = fixture.input.clone();
            effect.apply(&mut data, fixture.width);
            assert_eq!(data, expected, "{effect:?}");
        }
        let mut data = fixture.input.clone();
        Effect::Original.apply(&mut data, fixture.width);
        assert_eq!(data, fixture.input);
    }
}
