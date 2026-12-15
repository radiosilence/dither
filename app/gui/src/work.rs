//! Work that blocks (the network, ffmpeg, decoding) runs on a thread of its
//! own, and the UI awaits its answer: nothing here ever blocks the main
//! thread, and GPUI's background pool is not held by a request waiting on
//! a slow server.

use futures::channel::oneshot;

/// `f` on a thread of its own; its answer, awaited. `None` only if `f`
/// panicked, which its thread has already reported.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = oneshot::channel();
    std::thread::Builder::new()
        .name("dither-work".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .expect("a thread");
    rx.await.ok()
}
