//! Choosing what to upload. On iOS that is Photos: Apple's picker
//! (`PhotoPicker` in `app/ios/Sources/main.swift`), which runs outside the
//! app and so asks for no access to the library. Unless videos are to be kept
//! as recorded it hands over Photos' compatible copies, a HEIC photo as a
//! JPEG and an HEVC video as H.264, the conversions the phone cannot run
//! ffmpeg for; kept as recorded, it hands over the originals, and a HEIC is
//! made a JPEG here (`client::encode::heif_to_jpeg`). Elsewhere it is the
//! system's file dialog.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use koan_kit::app::App;

/// What the person chose to upload, or `None` when they chose nothing.
pub type Chosen = Pin<Box<dyn Future<Output = Option<Vec<PathBuf>>>>>;

/// Asks for pictures and videos to upload.
pub fn choose(cx: &mut App) -> Chosen {
    #[cfg(target_os = "ios")]
    {
        let originals = crate::library::library(cx)
            .read(cx)
            .config
            .settings
            .encoding
            .keep_as_recorded;
        let picked = ios::pick(originals);
        Box::pin(async move { picked.await.ok().filter(|paths| !paths.is_empty()) })
    }
    #[cfg(not(target_os = "ios"))]
    {
        let picked = cx.prompt_for_paths(koan_kit::app::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("upload".into()),
        });
        Box::pin(async move { picked.await.ok()?.ok()? })
    }
}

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

    use futures::channel::oneshot;

    /// The one choice waiting on the picker. A second `pick` drops the
    /// first's sender, which ends its wait with nothing.
    static WAITING: Mutex<Option<oneshot::Sender<Vec<PathBuf>>>> = Mutex::new(None);

    unsafe extern "C" {
        /// Shows the picker, handing over the originals with `originals` and
        /// Photos' compatible copies otherwise; it answers through
        /// `dither_photos_picked`.
        fn dither_pick_photos(originals: bool);
    }

    /// Where the picker copies what was chosen, as `PhotoPicker` names it:
    /// the system's files go when its handler returns.
    pub fn folder() -> PathBuf {
        std::env::temp_dir().join("dither-picked")
    }

    pub fn pick(originals: bool) -> oneshot::Receiver<Vec<PathBuf>> {
        let (tx, rx) = oneshot::channel();
        *WAITING.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        // SAFETY: defined by the app's Swift, which GPUI's main thread, the
        // one this runs on, may call.
        unsafe { dither_pick_photos(originals) };
        rx
    }

    /// The picker's answer: the copies' paths, one a line, in the order they
    /// were chosen; null or empty for none.
    #[unsafe(no_mangle)]
    pub extern "C" fn dither_photos_picked(paths: *const c_char) {
        let chosen = if paths.is_null() {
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
        if let Some(tx) = WAITING.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(chosen);
        }
    }
}
