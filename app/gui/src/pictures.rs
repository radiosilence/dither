//! Pictures from the server, fetched with the session's token (a private
//! album's thumbnails need it) and decoded off the main thread at the size
//! they are drawn. Each is read from the account's kept pictures when it was
//! fetched before, at this launch or an earlier one, and fetched and kept
//! otherwise; asked for once, and again a while after a fetch that failed.
//! Views that draw pictures observe this and are drawn again as each
//! arrives, and a picture that arrives after its place was drawn fades in
//! over the ensō that stood there rather than popping in.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dither_client::cache::{Cache, PICTURES_BUDGET};
use dither_client::effects::{Effect, Look};
use koan_kit::app::image::RenderImage;
use koan_kit::app::*;
use koan_kit::components::{Arrival, CoverArt, TileSleeve};
use koan_kit::theme::wash::{SIDE, Sleeve};
use koan_kit::theme::{KoanTheme, Motion};
use smallvec::smallvec;

use crate::library::Session;
use crate::work::blocking;

#[derive(Clone)]
enum Picture {
    /// With the last drawing of the same picture, where only its look or its
    /// size changed.
    Loading(Option<Arc<RenderImage>>),
    /// Decoded, and fading in until its arrival lands.
    Ready(Arc<RenderImage>, Option<Arrival>),
    /// Not to be had: for good when what came is no picture, or until
    /// `RETRY` after the instant a fetch failed, which a picture not made
    /// yet or a dropped connection does.
    Missing(Option<Instant>),
}

/// How long a failed fetch stands before the picture is asked for again.
const RETRY: Duration = Duration::from_secs(15);

/// How often a drawing waiting on an earlier one of its picture looks again.
const TURN: Duration = Duration::from_millis(16);

/// How many pictures are kept decoded before the oldest are let go: a few
/// screens of thumbnails and a few large ones.
const KEPT: usize = 600;

/// How many pictures are kept on disk between trims of the kept pictures.
const TRIM_EVERY: u32 = 200;

#[derive(Default)]
pub struct Pictures {
    session: Option<Session>,
    /// The account's kept pictures.
    cache: Option<Cache>,
    demo: bool,
    pictures: HashMap<(String, u32, bool, Look), (Picture, u64)>,
    used: u64,
    /// The pictures an effect is being drawn of: one drawing of each at a
    /// time, however fast its look or its size changes.
    drawing: HashSet<String>,
    /// Pictures kept on disk since the last trim.
    kept: Arc<std::sync::atomic::AtomicU32>,
    /// Redrawing once the pictures fading in have landed, without the ensō
    /// beneath them.
    settling: bool,
}

/// A picture as a view draws it: what to draw, and while it fades in, its
/// arrival.
pub struct Art {
    pub cover: CoverArt,
    pub arrival: Option<Arrival>,
}

impl Art {
    /// The sleeve of a tile showing it.
    pub fn sleeve(self) -> TileSleeve {
        match self.cover {
            CoverArt::Image(image) => TileSleeve::Image {
                image,
                arrival: self.arrival,
                ground: None,
            },
            CoverArt::Colour(colour) => TileSleeve::Colour(colour),
            CoverArt::Loading => TileSleeve::Loading,
            _ => TileSleeve::Missing,
        }
    }
}

pub struct Shared(pub Entity<Pictures>);
impl Global for Shared {}

pub fn pictures(cx: &App) -> Entity<Pictures> {
    cx.global::<Shared>().0.clone()
}

impl Pictures {
    pub fn new(demo: bool) -> Self {
        Self {
            demo,
            ..Default::default()
        }
    }

    /// Fetch with this session from now on. The pictures are another
    /// account's, and forgotten, unless it is the same account on the same
    /// server: a renewed session keeps them.
    pub fn set_session(&mut self, session: Option<Session>) {
        let same = match (&self.session, &session) {
            (Some(a), Some(b)) => a.same_account(b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.pictures.clear();
            self.cache = session.as_ref().filter(|_| !self.demo).map(Session::cache);
            // Held to its budget once an account's session begins.
            if let Some(cache) = self.cache.clone() {
                std::thread::spawn(move || cache.trim(PICTURES_BUDGET));
            }
        }
        self.session = session;
    }

    /// The picture at `path`, decoded to fit a square of `side` pixels (or
    /// cut to fill it, as a tile's is, with `square`), once it has arrived;
    /// asked for now if it has not been.
    pub fn art(
        &mut self,
        path: &str,
        side: u32,
        square: bool,
        look: Look,
        cx: &mut Context<Self>,
    ) -> Art {
        let (cover, arrival) = match self.picture(path, side, square, look, cx) {
            Picture::Loading(None) => (CoverArt::Loading, None),
            Picture::Loading(Some(before)) => (CoverArt::Image(before), None),
            Picture::Ready(image, arrival) => (CoverArt::Image(image), arrival),
            Picture::Missing(_) => (CoverArt::Missing, None),
        };
        Art { cover, arrival }
    }

    /// The picture at `path` for the window's wash, once it has arrived;
    /// asked for now if it has not been.
    pub fn sleeve(&mut self, path: &str, cx: &mut Context<Self>) -> Option<Sleeve> {
        let Picture::Ready(image, _) = self.picture(path, SIDE, false, Look::default(), cx) else {
            return None;
        };
        let size = image.size(0);
        let mut rgba = image.as_bytes(0)?.to_vec();
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Sleeve::new(
            rgba.into(),
            size.width.0.unsigned_abs(),
            size.height.0.unsigned_abs(),
        )
    }

    /// The picture at `path` at `side` (and `square`), if it is here at any
    /// stage, asking for nothing.
    pub fn held(&self, path: &str, side: u32, square: bool) -> Option<Arc<RenderImage>> {
        let side = side.next_power_of_two().clamp(64, 4096);
        match self
            .pictures
            .get(&(path.to_string(), side, square, Look::default()))
        {
            Some((Picture::Ready(image, _), _)) => Some(image.clone()),
            _ => None,
        }
    }

    fn picture(
        &mut self,
        path: &str,
        side: u32,
        square: bool,
        look: Look,
        cx: &mut Context<Self>,
    ) -> Picture {
        // Sizes in steps, so a window being resized asks for few. An effect is
        // drawn for the pixels it covers, since scaling it breaks up its dots.
        let side = if look.effect == Effect::Original {
            side.next_power_of_two()
        } else {
            side
        }
        .clamp(64, 4096);
        let key = (path.to_string(), side, square, look);
        self.used += 1;
        if let Some((picture, used)) = self.pictures.get_mut(&key) {
            *used = self.used;
            match picture {
                Picture::Ready(_, arrival) => {
                    if arrival.as_ref().is_some_and(Arrival::landed) {
                        *arrival = None;
                    }
                    return picture.clone();
                }
                Picture::Missing(Some(at)) if at.elapsed() >= RETRY => {}
                _ => return picture.clone(),
            }
        }
        // Keep only the newest drawing while a slider or the window is
        // dragged, which stands in until this one is drawn.
        let mut before = None;
        // A square is a preview of one effect among the others.
        if look.effect != Effect::Original && !square {
            self.pictures
                .retain(|(source, _, square, other), (picture, _)| {
                    if source != path || *square || other.effect == Effect::Original {
                        return true;
                    }
                    match picture {
                        Picture::Ready(image, _) => before = Some(image.clone()),
                        Picture::Loading(Some(image)) if before.is_none() => {
                            before = Some(image.clone());
                        }
                        _ => {}
                    }
                    false
                });
        }
        if self.pictures.len() >= KEPT {
            let mut by_age: Vec<_> = self
                .pictures
                .iter()
                .map(|(k, (_, used))| (*used, k.clone()))
                .collect();
            by_age.sort_unstable_by_key(|(used, _)| *used);
            for (_, key) in by_age.into_iter().take(KEPT / 4) {
                self.pictures.remove(&key);
            }
        }
        self.pictures
            .insert(key.clone(), (Picture::Loading(before.clone()), self.used));
        let (session, cache, demo, path) = (
            self.session.clone(),
            self.cache.clone(),
            self.demo,
            path.to_string(),
        );
        let kept = self.kept.clone();
        let takes_turns = look.effect != Effect::Original && !square;
        cx.spawn(async move |this, cx| {
            if takes_turns {
                loop {
                    let turn = this.update(cx, |p, _| {
                        // Given up once a newer look or size has replaced it.
                        let wanted = p.pictures.contains_key(&key);
                        wanted.then(|| p.drawing.insert(key.0.clone()))
                    });
                    match turn {
                        Ok(Some(true)) => break,
                        Ok(Some(false)) => cx.background_executor().timer(TURN).await,
                        _ => return,
                    }
                }
            }
            let decoded = blocking(move || {
                if demo {
                    return crate::demo::picture(&path)
                        .and_then(|b| decode(&b, side, square, look))
                        .map(Arc::new)
                        .ok_or(None);
                }
                // Kept from before: what was fetched for this path is what
                // the server would send again.
                if let Some(image) = cache
                    .as_ref()
                    .and_then(|c| c.picture(&path))
                    .and_then(|b| decode(&b, side, square, look))
                {
                    return Ok(Arc::new(image));
                }
                let bytes = session
                    .and_then(|s| s.client.fetch(&path).ok())
                    .ok_or(Some(Instant::now()))?;
                let image = decode(&bytes, side, square, look).ok_or(None)?;
                if let Some(cache) = &cache {
                    cache.keep_picture(&path, &bytes);
                    use std::sync::atomic::Ordering;
                    if kept.fetch_add(1, Ordering::Relaxed) + 1 >= TRIM_EVERY {
                        kept.store(0, Ordering::Relaxed);
                        cache.trim(PICTURES_BUDGET);
                    }
                }
                Ok(Arc::new(image))
            })
            .await
            .unwrap_or(Err(None));
            this.update(cx, |pictures, cx| {
                let motion = KoanTheme::motion_allowed(cx);
                if takes_turns {
                    pictures.drawing.remove(&key.0);
                    // Replaced while it was drawn: it stands in for what did.
                    if !pictures.pictures.contains_key(&key)
                        && let Ok(image) = &decoded
                    {
                        for ((source, _, square, look), (picture, _)) in &mut pictures.pictures {
                            if *source == key.0
                                && !*square
                                && look.effect != Effect::Original
                                && let Picture::Loading(before) = picture
                            {
                                *before = Some(image.clone());
                            }
                        }
                        cx.notify();
                    }
                }
                if let Some(entry) = pictures.pictures.get_mut(&key) {
                    entry.0 = match decoded {
                        Ok(image) => {
                            let fresh = matches!(entry.0, Picture::Loading(None));
                            let arrival = (motion && fresh).then(|| Arrival::new(Motion::ARRIVE));
                            Picture::Ready(image, arrival)
                        }
                        Err(failed) => Picture::Missing(failed),
                    };
                    pictures.settle(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        Picture::Loading(before)
    }

    /// Draws once more as the pictures fading in land, so what stood beneath
    /// them is let go. One wait at a time, to the latest of them.
    fn settle(&mut self, cx: &mut Context<Self>) {
        if self.settling {
            return;
        }
        self.settling = true;
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(last) = this.read_with(cx, |p, _| {
                    p.pictures
                        .values()
                        .filter_map(|(p, _)| match p {
                            Picture::Ready(_, Some(arrival)) => Some(arrival.lands()),
                            _ => None,
                        })
                        .max()
                }) else {
                    return;
                };
                let Some(last) = last else { break };
                let wait = last.saturating_duration_since(Instant::now());
                cx.background_executor().timer(wait).await;
                let alive = this.update(cx, |p, cx| {
                    for (picture, _) in p.pictures.values_mut() {
                        if let Picture::Ready(_, arrival) = picture
                            && arrival.as_ref().is_some_and(Arrival::landed)
                        {
                            *arrival = None;
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            this.update(cx, |p, _| p.settling = false).ok();
        })
        .detach();
    }
}

/// `bytes` as the renderer takes a picture: its first frame, no larger than
/// `side` on its longer side (or cut to its middle square, with `square`), in
/// BGRA.
fn decode(bytes: &[u8], side: u32, square: bool, look: Look) -> Option<RenderImage> {
    let mut picture = ::image::load_from_memory(bytes).ok()?;
    if square {
        let short = picture.width().min(picture.height());
        picture = picture.crop_imm(
            (picture.width() - short) / 2,
            (picture.height() - short) / 2,
            short,
            short,
        );
    }
    if let Some(plan) = look.plan((picture.width(), picture.height()), side) {
        let (w, h) = plan.raster;
        let mut raster = picture
            .resize_exact(w, h, ::image::imageops::FilterType::Triangle)
            .into_rgba8();
        let drawn = look.render(&plan, raster.as_mut());
        picture = ::image::RgbaImage::from_raw(plan.out.0, plan.out.1, drawn)?.into();
    }
    let picture = if picture.width().max(picture.height()) > side {
        picture.thumbnail(side, side)
    } else {
        picture
    };
    let mut bgra = picture.into_rgba8();
    for pixel in bgra.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(RenderImage::new(smallvec![::image::Frame::new(bgra)]))
}
