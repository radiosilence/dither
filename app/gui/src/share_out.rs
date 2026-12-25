//! Sending a picture, video or album on to another app, through the iOS
//! share sheet (`dither_share` in `app/ios/Sources/main.swift`). An album
//! goes as its public page's address. A picture or video goes as its page's
//! address and, when asked, as the file too: a picture's file as it was
//! sent (a JPEG or PNG, which apps post as a photo, where the display copy
//! is a WebP that WhatsApp takes for a sticker), a video's the MP4 the
//! server made, fetched into the app's temporary storage only
//! when asked for, so an app that posts media (WhatsApp) gets real media and
//! one that posts links (Narwhal) the address. A fetch that fails, runs too
//! long or is stopped hands over the address alone. The sheet deletes the
//! copy once it is done with it, and [`sweep`] what a run left behind.
//!
//! Only the iOS app has the sheet; elsewhere the pages keep their links to
//! copy.

use std::path::PathBuf;
use std::time::Duration;

use dither_client::Stop;
use dither_client::api::{Photo, Status};
use futures::StreamExt as _;
use futures::channel::mpsc;
use koan_kit::app::*;

use crate::library::library;
use crate::work::blocking;

/// Whether the share sheet is there to send things to.
pub const SHARES: bool = cfg!(target_os = "ios");

/// The largest file fetched to hand over: a long video's display copy is
/// well under it.
const MOST: u64 = 1 << 30;

/// How long a fetch may take before the address goes alone.
const TIME: Duration = Duration::from_secs(5 * 60);

/// A picture or video's file being fetched to hand over.
pub struct Fetching {
    /// The image it is.
    pub image: String,
    pub got: u64,
    pub whole: Option<u64>,
    stop: Stop,
}

/// What is being handed over: one file at a time.
#[derive(Default)]
pub struct Outbound {
    pub fetching: Option<Fetching>,
}

struct Handle(Entity<Outbound>);
impl Global for Handle {}

/// Sets up what is being handed over, before anything asks.
pub fn install(cx: &mut App) {
    let outbound = cx.new(|_| Outbound::default());
    cx.set_global(Handle(outbound));
}

pub fn outbound(cx: &App) -> Entity<Outbound> {
    cx.global::<Handle>().0.clone()
}

/// Where the copies handed over are made.
fn folder() -> PathBuf {
    std::env::temp_dir().join("dither-share")
}

/// Deletes what an earlier run fetched to hand over, which no sheet still
/// holds.
pub fn sweep() {
    if SHARES {
        let _ = std::fs::remove_dir_all(folder());
    }
}

/// The name a copy of the file at `from`, an address the server named, is
/// handed over under: `id`, with the extension the address has.
fn file_name(id: &str, from: &str) -> Option<String> {
    let ext = from.split(['?', '#']).next()?.rsplit_once('.')?.1;
    let plain =
        |s: &str| (1..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric());
    (plain(id) && plain(ext)).then(|| format!("{id}.{ext}"))
}

/// What `image` hands over: the whole of it, without what its file says of
/// where and with what it was made, and the name it goes by.
fn source(image: &Photo) -> Option<(&str, String)> {
    let from = image.clean.as_deref()?;
    Some((from, file_name(&image.id, from)?))
}

/// Whether `image`'s file can be handed over: it is made, and has a file
/// to fetch.
pub fn has_file(image: &Photo) -> bool {
    image.status == Status::Ready && source(image).is_some()
}

/// Hands `link`, a page's address, to the share sheet.
pub fn link(link: &str, cx: &mut App) {
    let _ = cx;
    present(Some(link), None);
}

/// Hands `image`'s page and its file to the share sheet, once the file is
/// fetched; its page alone when it cannot be.
pub fn file(image: &Photo, cx: &mut App) {
    let link = image.links.as_ref().map(|l| l.page.clone());
    let entity = outbound(cx);
    if entity.read(cx).fetching.is_some() {
        return;
    }
    let session = {
        let lib = library(cx).read(cx);
        lib.session.clone().filter(|_| !lib.demo)
    };
    let (Some(session), Some((from, name)), true) = (session, source(image), has_file(image))
    else {
        if link.is_some() {
            present(link.as_deref(), None);
        }
        return;
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let into = folder().join(format!("{}-{nanos}", image.id));
    let to = into.join(name);
    let stop = Stop::new();
    entity.update(cx, |o, cx| {
        o.fetching = Some(Fetching {
            image: image.id.clone(),
            got: 0,
            whole: None,
            stop: stop.clone(),
        });
        cx.notify();
    });
    let (tx, mut rx) = mpsc::unbounded::<(u64, Option<u64>)>();
    let heard = entity.downgrade();
    cx.spawn(async move |cx| {
        while let Some(mut at) = rx.next().await {
            // A burst of pieces is drawn once.
            while let Ok(next) = rx.try_recv() {
                at = next;
            }
            let alive = heard.update(cx, |o, cx| {
                if let Some(f) = &mut o.fetching {
                    (f.got, f.whole) = at;
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        }
    })
    .detach();
    let from = from.to_string();
    cx.spawn(async move |cx| {
        let fetched = blocking(move || {
            std::fs::create_dir_all(&into).ok()?;
            let got = session
                .client
                .download(&from, &to, MOST, TIME, &stop, |got, whole| {
                    let _ = tx.unbounded_send((got, whole));
                });
            match got {
                Ok(()) => Some(to),
                Err(e) => {
                    if !stop.stopped() {
                        eprintln!("dither: fetching a file to hand over: {e}");
                    }
                    let _ = std::fs::remove_dir_all(&into);
                    None
                }
            }
        })
        .await
        .flatten();
        cx.update(|cx| {
            entity.update(cx, |o, cx| {
                o.fetching = None;
                cx.notify();
            });
            if link.is_some() || fetched.is_some() {
                present(link.as_deref(), fetched);
            }
        });
    })
    .detach();
}

/// Stops fetching a file to hand over: its page goes alone.
pub fn stop(cx: &mut App) {
    if let Some(f) = &outbound(cx).read(cx).fetching {
        f.stop.stop();
    }
}

/// The share sheet with `link` and the copy at `file`, whichever there are,
/// whose folder the sheet deletes once done with it.
fn present(link: Option<&str>, file: Option<PathBuf>) {
    #[cfg(target_os = "ios")]
    {
        use std::ffi::{CString, c_char};
        unsafe extern "C" {
            fn dither_share(link: *const c_char, file: *const c_char);
        }
        let file = file.and_then(|f| CString::new(f.to_string_lossy().into_owned()).ok());
        let link = link.and_then(|l| CString::new(l).ok());
        // SAFETY: called on the main thread, as UIKit needs, with strings
        // that outlive the call; the Swift side copies what it keeps.
        unsafe {
            dither_share(
                link.as_ref().map_or(std::ptr::null(), |l| l.as_ptr()),
                file.as_ref().map_or(std::ptr::null(), |f| f.as_ptr()),
            );
        }
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = link;
        if let Some(parent) = file.as_ref().and_then(|f| f.parent()) {
            let _ = std::fs::remove_dir_all(parent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::file_name;

    #[test]
    fn a_copy_is_handed_over_under_a_plain_name() {
        let named = |from| file_name("k3x9q", from);
        assert_eq!(
            named("/photos/k3x9q/clean.mp4").as_deref(),
            Some("k3x9q.mp4")
        );
        assert_eq!(
            named("/photos/k3x9q/clean.jpg?v=a.1").as_deref(),
            Some("k3x9q.jpg")
        );
        for odd in [
            "",
            "/photos/clean",
            "/photos/clean.",
            "/photos/clean.a b",
            "/clean.ü",
        ] {
            assert_eq!(named(odd), None, "{odd}");
        }
        assert_eq!(file_name("../x", "/photos/x/clean.jpg"), None);
    }
}
