//! What every handler shares.

use std::sync::Arc;

use crate::config::Config;
use crate::db::Db;
use crate::store::Store;
use crate::upload::Uploads;

pub struct Inner {
    pub config: Config,
    pub db: Db,
    pub store: Store,
    /// Every password checked goes through this, with its ceiling on argon2
    /// and its budget of failures per account.
    pub verifier: koan_auth::password::Verifier,
    pub reactions: koan_auth::limit::RateLimiter,
    /// The app's sign-ins approved from a browser, waiting for the app.
    pub app_codes: super::Codes,
    /// Posts to the sign-in pages, per address.
    pub sign_ins: koan_auth::limit::RateLimiter,
    /// Sign-ins waiting for their second step, and keys being registered.
    pub waiting: super::Waiting,
    /// Challenges asked for by the sign-in page, per address.
    pub passkey_challenges: koan_auth::limit::RateLimiter,
    /// Browsers that have just typed their account's password on Account.
    pub confirmed: crate::auth::confirmed::Confirmed,
    /// Times the current password was typed on Account, per account, whatever
    /// the outcome: changing it is two argon2 runs, one under the write lock.
    pub password_changes: koan_auth::limit::FailureLimiter<i64>,
    /// The code `/setup` asks for, logged at start while there is no
    /// account; `None` once there was one then.
    pub setup: Option<koan_auth::setup::SetupCode>,
    pub uploads: Arc<Uploads>,
    pub maps: Arc<crate::maps::Maps>,
    /// Cameras that upload by themselves, where this server answers them.
    pub cameras: Option<crate::cameras::Cameras>,
    /// Wrong codes typed to pair a camera, per account.
    pub camera_codes: koan_auth::limit::FailureLimiter<i64>,
    /// What the public routes served, counted anonymously.
    pub views: crate::views::Views,
    /// Becomes true when the server begins to stop: the streams of open pages
    /// and of the app's feed end on it.
    pub stopping: tokio::sync::watch::Receiver<bool>,
}

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

impl AppState {
    pub fn new(inner: Inner) -> Self {
        Self(Arc::new(inner))
    }
}

impl std::ops::Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}
