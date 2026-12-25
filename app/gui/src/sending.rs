//! The uploads as rows: each file waiting, converting here, being sent or
//! checked, with a stop; and those that failed, with why and a retry.

use dither_client::upload::{Item, Phase, human};
use koan_kit::app::*;
use koan_kit::components::{Banner, ProgressRow};
use koan_kit::theme::{Icon, Tone};

use crate::library::library;

/// The rows for the uploads going to `album`, or to any album.
pub fn rows(album: Option<&str>, cx: &App) -> Vec<AnyElement> {
    let lib = library(cx);
    let items: Vec<Item> = lib
        .read(cx)
        .sending
        .iter()
        .filter(|item| album.is_none() || item.album.as_deref() == album)
        .cloned()
        .collect();
    let fetching = lib.read(cx).fetching;
    let fetching = (fetching > 0).then(|| {
        ProgressRow::new("from-photos", "from photos")
            .detail(if fetching == 1 {
                "getting one from photos".to_string()
            } else {
                format!("getting {fetching} from photos")
            })
            .fraction(None)
            .into_any_element()
    });
    fetching
        .into_iter()
        .chain(items.into_iter().filter_map(|item| row(item, cx)))
        .collect()
}

/// The rows for the new versions of photo `photo`.
pub fn versions(photo: &str, cx: &App) -> Vec<AnyElement> {
    let items: Vec<Item> = library(cx)
        .read(cx)
        .sending
        .iter()
        .filter(|item| item.version_of.as_deref() == Some(photo))
        .cloned()
        .collect();
    items.into_iter().filter_map(|item| row(item, cx)).collect()
}

fn row(item: Item, cx: &App) -> Option<AnyElement> {
    let lib = library(cx);
    let id = item.id;
    let (detail, fraction) = match &item.phase {
        Phase::Waiting => ("waiting".to_string(), None),
        Phase::Converting(done) => ("converting here".to_string(), Some(*done)),
        Phase::Sending => (
            format!("sending, {} of {}", human(item.sent), human(item.size)),
            (item.size > 0).then_some(item.sent as f32 / item.size as f32),
        ),
        Phase::Finishing => ("checking".to_string(), None),
        Phase::Failed(why) => {
            let (retry, clear) = (lib.clone(), lib.clone());
            return Some(
                Banner::new(
                    Icon::Warning,
                    format!("{} wasn't sent: {why}", item.name),
                    Tone::Bad,
                )
                .action("retry", move |_, _, cx| {
                    if let Some(uploads) = retry.read(cx).uploads().cloned() {
                        uploads.retry(id);
                    }
                })
                .action("dismiss", move |_, _, cx| {
                    if let Some(uploads) = clear.read(cx).uploads().cloned() {
                        uploads.clear_ended();
                    }
                })
                .into_any_element(),
            );
        }
        Phase::Done { .. } | Phase::Cancelled => return None,
    };
    let detail = match &item.note {
        Some(note) => format!("{detail} · {note}"),
        None => detail,
    };
    Some(
        ProgressRow::new(("upload", id as usize), item.name.clone())
            .detail(detail)
            .fraction(fraction)
            .on_stop(move |_, _, cx| {
                if let Some(uploads) = lib.read(cx).uploads().cloned() {
                    uploads.cancel(id);
                }
            })
            .into_any_element(),
    )
}

/// Keeps uploads going for a while after the app leaves the front: iOS
/// suspends an app at once unless it holds a background task, which the
/// Swift side begins while anything is being sent and ends once nothing is
/// (`dither_uploads_begin` and `dither_uploads_end` in
/// `app/ios/Sources/main.swift`). The system ends one that runs too long,
/// so another is begun each time the app leaves the front while anything
/// is still being sent; beginning one while one is held does nothing.
#[cfg(target_os = "ios")]
pub fn keep_running(cx: &mut App) {
    unsafe extern "C" {
        fn dither_uploads_begin();
        fn dither_uploads_end();
    }
    cx.on_app_lifecycle(|phase, cx| {
        let busy = library(cx)
            .read(cx)
            .sending
            .iter()
            .any(|item| !item.phase.ended());
        if busy
            && matches!(
                phase,
                koan_kit::app::platform::AppLifecyclePhase::Background
            )
        {
            // SAFETY: lifecycle changes are heard on the main thread, and it
            // takes nothing.
            unsafe { dither_uploads_begin() };
        }
    })
    .detach();
    let mut held = false;
    let lib = library(cx);
    cx.observe(&lib, move |lib, cx| {
        let busy = lib.read(cx).sending.iter().any(|item| !item.phase.ended());
        if busy != held {
            held = busy;
            // SAFETY: both are called on the main thread, which is where
            // library changes are heard, and take nothing.
            unsafe {
                if busy {
                    dither_uploads_begin();
                } else {
                    dither_uploads_end();
                }
            }
        }
    })
    .detach();
}
