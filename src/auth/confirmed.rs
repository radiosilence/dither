//! Browsers whose person has just typed their account's password. Changing how
//! an account signs in asks for that, so that coming by a session, from an
//! unlocked screen or a copied cookie, is not enough to add a way back in that
//! outlasts it. While one lasts it stands for whoever holds that session.
//!
//! In memory, by the hash of the session's secret: a restart asks again.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use koan_auth::secret::sha256_hex;

/// How long one lasts: enough to set up an app and a few keys.
pub const LASTS: Duration = Duration::from_secs(10 * 60);

/// When a browser typed its account's password, and the hash that was checked.
type Typed = (Instant, String);

pub struct Confirmed {
    lasts: Duration,
    browsers: Mutex<HashMap<String, Typed>>,
}

impl Confirmed {
    pub fn new(lasts: Duration) -> Self {
        Self {
            lasts,
            browsers: Mutex::default(),
        }
    }

    fn standing(&self) -> MutexGuard<'_, HashMap<String, Typed>> {
        let browsers = self.browsers.lock();
        let mut browsers = browsers.unwrap_or_else(PoisonError::into_inner);
        browsers.retain(|_, (at, _)| at.elapsed() < self.lasts);
        browsers
    }

    /// The browser whose session `secret` is typed the password `hash` is of.
    pub fn record(&self, secret: &str, hash: String) {
        let typed = (Instant::now(), hash);
        self.standing().insert(sha256_hex(secret), typed);
    }

    /// The hash of the password that browser typed, while it is remembered.
    pub fn password(&self, secret: &str) -> Option<String> {
        let typed = self.standing().get(&sha256_hex(secret)).cloned();
        typed.map(|(_, hash)| hash)
    }

    /// The browser was given the session `to` in place of `from`.
    pub fn moved(&self, from: &str, to: &str) {
        let mut browsers = self.standing();
        if let Some(typed) = browsers.remove(&sha256_hex(from)) {
            browsers.insert(sha256_hex(to), typed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_remembered_for_its_browser_and_a_while() {
        let confirmed = Confirmed::new(LASTS);
        confirmed.record("one", "hash".into());
        assert_eq!(confirmed.password("one").as_deref(), Some("hash"));
        assert_eq!(confirmed.password("another"), None);
        confirmed.moved("one", "two");
        assert_eq!(confirmed.password("one"), None);
        assert_eq!(confirmed.password("two").as_deref(), Some("hash"));

        let brief = Confirmed::new(Duration::ZERO);
        brief.record("one", "hash".into());
        assert_eq!(brief.password("one"), None);
    }
}
