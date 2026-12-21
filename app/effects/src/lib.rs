//! Still-image filters for the native viewer and WebAssembly, on straight RGBA.
//!
//! A [`Look`] plans a [`Plan`] for the device pixels a picture is drawn over.
//! The caller scales the picture to the plan's raster, and [`Look::render`]
//! gives back the drawn pixels. Every dot covers whole device pixels, so
//! nothing resamples a dither pattern afterwards, which is what makes one
//! shimmer and band.

mod halftone;
mod machine;
mod palette;
mod quantise;
mod screen;
#[cfg(target_arch = "wasm32")]
mod wasm;

type Rgb = [u8; 3];

/// An enum whose variants have the names the API, the database and the
/// scripts use. The first variant is the default.
macro_rules! named {
    ($(#[$doc:meta])* $name:ident { $first:ident = $first_text:literal, $($variant:ident = $text:literal,)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, Default, Hash, PartialEq, Eq)]
        pub enum $name { #[default] $first, $($variant,)* }

        impl $name {
            pub const ALL: &[Self] = &[Self::$first, $(Self::$variant,)*];

            pub fn name(self) -> &'static str {
                match self { Self::$first => $first_text, $(Self::$variant => $text,)* }
            }

            pub fn named(name: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.name() == name)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.name())
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.name())
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let name = String::deserialize(d)?;
                Self::named(&name).ok_or_else(|| {
                    serde::de::Error::custom(format_args!("unknown {} {name:?}", stringify!($name)))
                })
            }
        }
    };
}

named!(Effect {
    Original = "original",
    Pocket = "pocket",
    VirtualBoy = "virtualboy",
    Nes = "nes",
    MegaDrive = "megadrive",
    Snes = "snes",
    PlayStation = "playstation",
    AppleII = "appleii",
    Spectrum = "spectrum",
    C64 = "c64",
    Cpc = "cpc",
    Cga = "cga",
    Ega = "ega",
    Hercules = "hercules",
    Mac = "mac",
    St = "st",
    Workbench = "workbench",
    Amiga = "amiga",
    Ham = "ham",
    Teletext = "teletext",
    Web = "web",
    Paper = "paper",
    Comic = "comic",
    Riso = "riso",
});

named!(
    /// How the shades between a palette's colours are made. `Own` is the effect's choice.
    Pattern {
        Own = "own",
        Ordered = "ordered",
        Diffusion = "diffusion",
        Atkinson = "atkinson",
        Lines = "lines",
        Noise = "noise",
    }
);

named!(
    /// What the pixels are shown on.
    Screen {
        Plain = "plain",
        Tv = "tv",
        Lcd = "lcd",
    }
);

/// The adjustments beside the dot size. All but `pattern` and `screen` are
/// percentages.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
#[cfg_attr(
    not(target_arch = "wasm32"),
    derive(serde::Deserialize, serde::Serialize),
    serde(default)
)]
pub struct Tweaks {
    pub pattern: Pattern,
    /// How much of the dither pattern is applied: 0 leaves flat bands.
    pub strength: u8,
    pub brightness: i8,
    pub contrast: i8,
    pub colour: i8,
    pub screen: Screen,
}

impl Default for Tweaks {
    fn default() -> Self {
        Self {
            pattern: Pattern::Own,
            strength: 100,
            brightness: 0,
            contrast: 0,
            colour: 0,
            screen: Screen::Plain,
        }
    }
}

impl Tweaks {
    pub fn valid(&self) -> bool {
        self.strength <= 100
            && [self.brightness, self.contrast, self.colour]
                .iter()
                .all(|v| (-100..=100).contains(v))
    }
}

pub const DOT_SIZES: std::ops::RangeInclusive<u8> = 2..=16;

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
#[cfg_attr(not(target_arch = "wasm32"), derive(serde::Serialize))]
pub struct Look {
    pub effect: Effect,
    pub dot_size: u8,
    pub tweaks: Tweaks,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            effect: Effect::Original,
            dot_size: 4,
            tweaks: Tweaks::default(),
        }
    }
}

/// The longest side drawn, whatever the display.
const LONGEST: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    /// What the picture is scaled to before [`Look::render`].
    pub raster: (u32, u32),
    /// The size of what is drawn.
    pub out: (u32, u32),
    /// The device pixels one raster pixel covers.
    step: (u32, u32),
    /// The device pixels between a halftone's dots.
    pitch: f64,
}

impl Effect {
    /// Drawn as a printer's screen of round dots, which has neither a dither
    /// pattern nor a display.
    pub fn halftone(self) -> bool {
        matches!(self, Self::Paper | Self::Comic)
    }

    /// Printed, so shown on no display.
    pub fn printed(self) -> bool {
        self.halftone() || self == Self::Riso
    }
}

impl Look {
    /// How to draw a picture of `source` pixels so that its longer side covers
    /// `long` device pixels. `None` leaves the picture as it is.
    pub fn plan(self, source: (u32, u32), long: u32) -> Option<Plan> {
        if self.effect == Effect::Original || source.0 == 0 || source.1 == 0 || long == 0 {
            return None;
        }
        let long = long.min(LONGEST);
        let size = f64::from(self.dot_size.clamp(*DOT_SIZES.start(), *DOT_SIZES.end()));
        let (sw, sh) = (f64::from(source.0), f64::from(source.1));
        let to_out = f64::from(long) / sw.max(sh);
        let out = (
            ((sw * to_out).round() as u32).max(1),
            ((sh * to_out).round() as u32).max(1),
        );
        if self.effect.halftone() {
            let dots = if self.effect == Effect::Paper {
                1024.0
            } else {
                768.0
            } / size;
            // Finer than this a dot has no pixels left to be round in.
            let pitch = (f64::from(long) / dots).max(3.0);
            // Two samples a dot: enough for an edge to cut through one.
            let across = |v: u32| (f64::from(v) * 2.0 / pitch).ceil().max(1.0) as u32;
            return Some(Plan {
                raster: (across(out.0), across(out.1)),
                out,
                step: (1, 1),
                pitch,
            });
        }
        let display = machine::display(self.effect);
        let ((bw, bh), (pw, ph)) = (display.size, display.pixel);
        let enlarge = f64::from(display.dot_size) / size;
        let fit = |b: u32, p: u32, s: f64| f64::from(b * p) * enlarge / s;
        let scale = fit(bw, pw, sw).min(fit(bh, ph, sh)).min(1.0);
        let least = if self.effect.printed() || self.tweaks.screen == Screen::Plain {
            1
        } else {
            // A scanline or a grid line needs a pixel of its own.
            3
        };
        let zoom = ((f64::from(long) / (sw.max(sh) * scale)).round() as u32).max(least);
        let step = (zoom * pw, zoom * ph);
        Some(Plan {
            raster: (out.0.div_ceil(step.0), out.1.div_ceil(step.1)),
            out,
            step,
            pitch: 0.0,
        })
    }

    /// Draws `raster`, RGBA at the plan's raster size, as RGBA at its output
    /// size. `raster` is used as scratch space.
    pub fn render(self, plan: &Plan, raster: &mut [u8]) -> Vec<u8> {
        let width = plan.raster.0 as usize;
        assert_eq!(raster.len(), width * plan.raster.1 as usize * 4);
        self.adjust(raster);
        if self.effect.halftone() {
            return halftone::screen(raster, plan, self.effect == Effect::Comic);
        }
        if self.effect == Effect::Riso {
            return halftone::riso(raster, plan, self.tweaks);
        }
        machine::apply(self.effect, raster, width, self.tweaks);
        // A reflective panel's gaps show its pale backing; a lit one's are dark.
        let gap = if self.effect == Effect::Pocket {
            [220, 233, 138]
        } else {
            [0, 0, 0]
        };
        screen::show(raster, plan, self.tweaks.screen, gap)
    }

    fn adjust(self, data: &mut [u8]) {
        let Tweaks {
            brightness,
            contrast,
            colour,
            ..
        } = self.tweaks;
        let vivid = machine::vivid(self.effect);
        if (brightness, contrast, colour) == (0, 0, 0) && vivid == 1.0 {
            return;
        }
        // Doubling at 100 is too little to push a photo onto four colours.
        let gain = |v: i8| 1.0 + f64::from(v) / if v > 0 { 50.0 } else { 100.0 };
        let (saturate, stretch) = (gain(colour) * vivid, gain(contrast));
        let lift = f64::from(brightness) * 1.28;
        for px in data.as_chunks_mut::<4>().0 {
            let light = quantise::luma(px);
            for v in &mut px[..3] {
                let c = light + (f64::from(*v) - light) * saturate;
                *v = ((c + lift - 128.0) * stretch + 128.0).round() as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests;
