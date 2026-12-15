//! Sessions. The cookie carries an opaque secret and nothing else; the
//! database keeps its SHA-256 (koan-auth's sessions), so a deploy signs no one
//! out and the table alone signs no one in. An app holds the same secret and
//! sends it as a bearer token (`/api/session`), so it is one kind of session,
//! ended by everything that ends a browser's. A session lasts thirty days and
//! ends sooner with signing out, a new password or the account's deletion,
//! and the account's role is read with it on every request.

use std::time::Duration;

use axum::http::{HeaderMap, header};
use koan_auth::Role;
use koan_auth::users::UserRow;

/// How long a sign-in lasts.
pub const SESSION_TTL: Duration = Duration::from_secs(30 * 24 * 3600);

/// The session's secret a request carries: a browser's cookie, or an app's
/// `Authorization: Bearer`. A browser never sends the header on its own, so
/// it needs no guard against cross-site requests beyond the cookie's.
pub fn secret(headers: &HeaderMap) -> Option<&str> {
    crate::auth::cookie::session_id(headers).or_else(|| bearer(headers))
}

/// An `Authorization: Bearer` token, if the request carries one.
pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub user_id: i64,
    /// The account's name: whose albums these are.
    pub username: String,
    pub role: Role,
    /// Where account changes stood before the session was read
    /// (`koan_auth::changes::account_mark`): a change to this account since is
    /// one the session did not see.
    pub mark: u64,
}

impl Session {
    pub fn new(user: UserRow, mark: u64) -> Self {
        Self {
            user_id: user.id,
            username: user.username,
            role: user.role,
            mark,
        }
    }

    /// Whether the account may change anything: a readonly one may not.
    pub fn writes(&self) -> bool {
        self.role.has_permission(Role::User)
    }

    pub fn admin(&self) -> bool {
        self.role == Role::Admin
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(k.clone(), v.parse().unwrap());
        }
        h
    }

    #[test]
    fn a_session_is_a_cookie_or_a_bearer_token_and_the_cookie_wins() {
        let cookie = format!("{}=from-cookie", crate::auth::cookie::SESSION_COOKIE);
        assert_eq!(
            secret(&headers(&[(header::AUTHORIZATION, "Bearer from-app")])),
            Some("from-app")
        );
        assert_eq!(
            secret(&headers(&[(header::AUTHORIZATION, "bearer  spaced ")])),
            Some("spaced")
        );
        assert_eq!(
            secret(&headers(&[
                (header::COOKIE, &cookie),
                (header::AUTHORIZATION, "Bearer from-app")
            ])),
            Some("from-cookie")
        );
        assert_eq!(
            secret(&headers(&[(header::AUTHORIZATION, "Basic abc")])),
            None
        );
        assert_eq!(
            secret(&headers(&[(header::AUTHORIZATION, "Bearer ")])),
            None
        );
        assert_eq!(secret(&headers(&[])), None);
    }
}
