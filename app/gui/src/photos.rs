//! Choosing what to upload. On iOS that is Photos: Apple's picker
//! (`PhotoPicker` in `app/ios/Sources/main.swift`), which runs outside the
//! app and so asks for no access to the library. It hands over the originals,
//! or Photos' compatible copies where files are to be converted here: a HEIC
//! photo as a JPEG and an HEVC video as H.264. What it copies out is the
//! uploader's to delete. Files, from the Files app on a phone, are the
//! system's file dialog everywhere.

use dither_client::upload::Files;
use koan_kit::app::{App, PathPromptOptions};

/// Asks for files, and hands what was chosen to `then`. On a phone the
/// document picker hands over copies in the app's temporary storage, which
/// are then the uploader's to delete.
pub fn files(cx: &mut App, then: impl FnOnce(Files, &mut App) + 'static) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        starting_directory: None,
        prompt: Some("upload".into()),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = picked.await {
            let files = Files {
                paths,
                owned: cfg!(target_os = "ios"),
                ..Files::default()
            };
            cx.update(|cx| then(files, cx));
        }
    })
    .detach();
}

/// Asks for pictures and videos to upload, from Photos on a phone and as
/// files elsewhere, and hands what was chosen to `then`.
pub fn choose(cx: &mut App, then: impl FnOnce(Files, &mut App) + 'static) {
    #[cfg(target_os = "ios")]
    ios::choose(cx, then);
    #[cfg(not(target_os = "ios"))]
    files(cx, then);
}

/// Whether `choose` is Photos, beside which `files` is offered.
pub const FROM_PHOTOS: bool = cfg!(target_os = "ios");

/// Deletes what an earlier run copied out of Photos. Uploads are not kept
/// across runs, so nothing still needs them.
pub fn sweep() {
    #[cfg(target_os = "ios")]
    let _ = std::fs::remove_dir_all(ios::folder());
}

#[cfg(target_os = "ios")]
mod ios {
    use std::ffi::{CStr, c_char};
    use std::path::PathBuf;
    use std::sync::Mutex;

    use dither_client::upload::Files;
    use futures::channel::oneshot;
    use koan_kit::app::App;

    use crate::library::library;

    /// What the picker answered: the copies, and how many chosen it could
    /// not hand over.
    struct Picked {
        paths: Vec<PathBuf>,
        failed: u32,
    }

    /// The one choice waiting on the picker: told how many are coming once
    /// the picker closes, then what arrived.
    struct Waiting {
        loading: Option<oneshot::Sender<usize>>,
        picked: oneshot::Sender<Picked>,
    }

    static WAITING: Mutex<Option<Waiting>> = Mutex::new(None);

    unsafe extern "C" {
        /// Shows the picker, handing over the originals with `originals` and
        /// Photos' compatible copies otherwise. It answers through
        /// `dither_photos_loading` and `dither_photos_picked`.
        fn dither_pick_photos(originals: bool);
    }

    /// Where the picker copies what was chosen, as `PhotoPicker` names it:
    /// the system's files go when its handler returns.
    pub fn folder() -> PathBuf {
        std::env::temp_dir().join("dither-picked")
    }

    pub fn choose(cx: &mut App, then: impl FnOnce(Files, &mut App) + 'static) {
        let lib = library(cx);
        let (originals, as_recorded) = {
            let encoding = &lib.read(cx).config.settings.encoding;
            let as_recorded = encoding.keep_as_recorded;
            (as_recorded || !encoding.convert_videos, as_recorded)
        };
        let (loading_tx, loading) = oneshot::channel();
        let (picked_tx, picked) = oneshot::channel();
        {
            let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
            // One picker at a time: a second ask while one is up is let go.
            if waiting.is_some() {
                return;
            }
            *waiting = Some(Waiting {
                loading: Some(loading_tx),
                picked: picked_tx,
            });
        }
        // SAFETY: defined by the app's Swift, which GPUI's main thread, the
        // one this runs on, may call.
        unsafe { dither_pick_photos(originals) };
        cx.spawn(async move |cx| {
            if let Ok(count) = loading.await {
                cx.update(|cx| {
                    lib.update(cx, |l, cx| {
                        l.fetching = count;
                        cx.notify();
                    })
                });
            }
            let picked = picked.await;
            cx.update(|cx| {
                lib.update(cx, |l, cx| {
                    l.fetching = 0;
                    if let Ok(Picked { failed, .. }) = &picked
                        && *failed > 0
                    {
                        l.problem = Some(if *failed == 1 {
                            "one of those couldn't be had from photos".into()
                        } else {
                            format!("{failed} of those couldn't be had from photos")
                        });
                    }
                    cx.notify();
                });
                if let Ok(Picked { paths, .. }) = picked
                    && !paths.is_empty()
                {
                    let files = Files {
                        paths,
                        as_recorded: Some(as_recorded),
                        owned: true,
                        ..Files::default()
                    };
                    then(files, cx);
                }
            });
        })
        .detach();
    }

    /// The picker has closed with `count` chosen, which it is now handing
    /// over.
    #[unsafe(no_mangle)]
    pub extern "C" fn dither_photos_loading(count: u32) {
        let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = waiting.as_mut().and_then(|w| w.loading.take()) {
            let _ = tx.send(count as usize);
        }
    }

    /// The picker's answer: the copies' paths, one a line, in the order they
    /// were chosen (null or empty for none), and how many it could not hand
    /// over.
    #[unsafe(no_mangle)]
    pub extern "C" fn dither_photos_picked(paths: *const c_char, failed: u32) {
        let paths = if paths.is_null() {
            Vec::new()
        } else {
            // SAFETY: the Swift passes a NUL-terminated string that lives
            // for the call.
            unsafe { CStr::from_ptr(paths) }
                .to_string_lossy()
                .lines()
                .filter(|line| !line.is_empty())
                .map(PathBuf::from)
                .collect()
        };
        let waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(waiting) = waiting {
            let _ = waiting.picked.send(Picked { paths, failed });
        }
    }
}
