//! dither's app without its window: everything the app does that is not
//! drawing. A window (`dither-gui`) is a shim over this, so all of it builds
//! and is tested with no display.
//!
//! - [`api`]: the server's JSON (`/api` in dither's `web::api`), signed in
//!   with a bearer token.
//! - [`authorize`]: signing in through the browser, so the app handles no
//!   password.
//! - [`upload`]: files sent as the browser sends them, in chunks that resume
//!   where the server got to, three at a time, each batch in the order picked.
//! - [`encode`]: a video converted here before it is sent, where that is
//!   asked for, to what dither would convert it to, so the server's worker
//!   has less to do. Every other file is sent as it is.
//! - [`export`]: photos' files written to a folder as they arrived, for an
//!   editor.
//! - [`changes`]: the server's change feed, so the app redraws when something
//!   moves rather than asking on a timer.
//! - [`cache`]: what the app last read, kept between launches so it opens
//!   on it and fetches no picture twice.
//! - [`config`]: the settings and the account, in the config directory.

pub mod api;
pub mod authorize;
pub mod cache;
pub mod changes;
pub mod config;
pub use dither_effects as effects;
pub mod encode;
pub mod export;
pub mod upload;

pub use api::{Client, Error};

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

type Hook = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct StopState {
    stopped: bool,
    next: u64,
    hooks: Vec<(u64, Hook)>,
}

/// A flag threads stop on: set once, seen at once by every thread waiting on
/// it, and by work that cannot wait on a flag (a running ffmpeg) through the
/// hooks it runs when set. Nothing polls it.
#[derive(Clone, Default)]
pub struct Stop(Arc<(Mutex<StopState>, Condvar)>);

/// A hook registered with [`Stop::on_stop`], taken away when dropped.
pub struct OnStop {
    stop: Stop,
    id: u64,
}

impl Drop for OnStop {
    fn drop(&mut self) {
        self.stop.lock().hooks.retain(|(id, _)| *id != self.id);
    }
}

impl Stop {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StopState> {
        self.0.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn stop(&self) {
        let hooks = {
            let mut state = self.lock();
            state.stopped = true;
            std::mem::take(&mut state.hooks)
        };
        self.0.1.notify_all();
        for (_, hook) in hooks {
            hook();
        }
    }

    pub fn stopped(&self) -> bool {
        self.lock().stopped
    }

    /// Wait `wait`, or until stopped; whether it was stopped.
    pub fn wait(&self, wait: Duration) -> bool {
        let guard = self.lock();
        let (guard, _) = self
            .0
            .1
            .wait_timeout_while(guard, wait, |s| !s.stopped)
            .unwrap_or_else(|e| e.into_inner());
        guard.stopped
    }

    /// Run `hook` when stopped (at once, if it already is), unless the
    /// returned guard is dropped first.
    pub fn on_stop(&self, hook: impl FnOnce() + Send + 'static) -> OnStop {
        let mut state = self.lock();
        let id = state.next;
        state.next += 1;
        if state.stopped {
            drop(state);
            hook();
        } else {
            state.hooks.push((id, Box::new(hook)));
        }
        OnStop {
            stop: self.clone(),
            id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn a_stop_wakes_waiters_and_runs_hooks_not_yet_dropped() {
        let stop = Stop::new();
        let ran = Arc::new(AtomicU32::new(0));
        let kept = {
            let ran = ran.clone();
            stop.on_stop(move || {
                ran.fetch_add(1, Ordering::SeqCst);
            })
        };
        let dropped = {
            let ran = ran.clone();
            stop.on_stop(move || {
                ran.fetch_add(10, Ordering::SeqCst);
            })
        };
        drop(dropped);
        let waiter = {
            let stop = stop.clone();
            std::thread::spawn(move || stop.wait(Duration::from_secs(60)))
        };
        stop.stop();
        assert!(waiter.join().unwrap());
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        drop(kept);
        // Registered after the stop: run at once.
        let late = ran.clone();
        let _hook = stop.on_stop(move || {
            late.fetch_add(100, Ordering::SeqCst);
        });
        assert_eq!(ran.load(Ordering::SeqCst), 101);
        assert!(!Stop::new().wait(Duration::from_millis(1)));
    }
}
