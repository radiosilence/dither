//! Pictures from the server, fetched with the session's token (a private
//! album's thumbnails need it) and decoded off the main thread at the size
//! they are drawn. Each is asked for once, and again a while after a fetch
//! that failed; views that draw pictures observe this and are drawn again
//! as each arrives.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use koan_kit::app::image::RenderImage;
use koan_kit::app::*;
use koan_kit::components::CoverArt;
use smallvec::smallvec;

use crate::library::Session;
use crate::work::blocking;

#[derive(Clone)]
enum Picture {
    Loading,
    Ready(Arc<RenderImage>),
    /// Not to be had: for good when what came is no picture, or until
    /// `RETRY` after the instant a fetch failed, which a picture not made
    /// yet or a dropped connection does.
    Missing(Option<Instant>),
}

/// How long a failed fetch stands before the picture is asked for again.
const RETRY: Duration = Duration::from_secs(15);

/// How many pictures are kept decoded before the oldest are let go: a few
/// screens of thumbnails and a few large ones.
const KEPT: usize = 600;

#[derive(Default)]
pub struct Pictures {
    session: Option<Session>,
    demo: bool,
    pictures: HashMap<(String, u32, bool), (Picture, u64)>,
    used: u64,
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
            (Some(a), Some(b)) => {
                a.client.server() == b.client.server()
                    && a.me.account.username == b.me.account.username
            }
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.pictures.clear();
        }
        self.session = session;
    }

    /// The picture at `path`, decoded to fit a square of `side` pixels (or
    /// cut to fill it, as a tile's is, with `square`), once it has arrived;
    /// asked for now if it has not been.
    pub fn art(&mut self, path: &str, side: u32, square: bool, cx: &mut Context<Self>) -> CoverArt {
        // Sizes in steps, so a window being resized asks for few.
        let side = side.next_power_of_two().clamp(64, 4096);
        let key = (path.to_string(), side, square);
        self.used += 1;
        if let Some((picture, used)) = self.pictures.get_mut(&key) {
            *used = self.used;
            match picture {
                Picture::Loading => return CoverArt::Loading,
                Picture::Ready(image) => return CoverArt::Image(image.clone()),
                Picture::Missing(Some(at)) if at.elapsed() >= RETRY => {}
                Picture::Missing(_) => return CoverArt::Missing,
            }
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
            .insert(key.clone(), (Picture::Loading, self.used));
        let (session, demo, path) = (self.session.clone(), self.demo, path.to_string());
        cx.spawn(async move |this, cx| {
            let decoded = blocking(move || {
                let bytes = if demo {
                    crate::demo::picture(&path)
                } else {
                    session.and_then(|s| s.client.fetch(&path).ok())
                };
                match bytes {
                    Some(bytes) => match decode(&bytes, side, square) {
                        Some(image) => Picture::Ready(Arc::new(image)),
                        None => Picture::Missing(None),
                    },
                    None => Picture::Missing(Some(Instant::now())),
                }
            })
            .await
            .unwrap_or(Picture::Missing(None));
            this.update(cx, |pictures, cx| {
                if let Some(entry) = pictures.pictures.get_mut(&key) {
                    entry.0 = decoded;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        CoverArt::Loading
    }
}

/// `bytes` as the renderer takes a picture: its first frame, no larger than
/// `side` on its longer side (or cut to its middle square, with `square`), in
/// BGRA.
pub fn decode(bytes: &[u8], side: u32, square: bool) -> Option<RenderImage> {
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
