//! Signing in, and the second step an account can ask for beside its password:
//! koan-auth's `second_factor`, each change in one transaction with the
//! session that goes with it.

use koan_auth::second_factor::{self as factor, Checked, Factors, SecondFactorError, Ticket};
use koan_auth::webauthn::{Assertion, NewCredential, RelyingParty};

use super::accounts::{existing, open_session};
use super::*;

/// What a sign-in came to.
#[derive(Debug)]
pub enum SignIn {
    /// Whoever it is, and the secret their session's cookie carries.
    Done(UserRow, String),
    /// The password was right, and the account asks for a second step too.
    /// Whether that can be a code from an authenticator app: without one, it
    /// is a key, or a recovery code.
    Second {
        totp: bool,
    },
    Wrong,
    /// Too many wrong answers in a row: no more are looked at.
    Locked,
    /// The account is no longer as it was when its password was checked.
    Changed,
}

/// An answer to the second step.
#[derive(Debug)]
pub enum Answer {
    /// From an authenticator app, or a recovery code.
    Code(String),
    Key(RelyingParty, Box<Assertion>),
}

/// What an account has beside its password, and the authenticator app it is
/// setting up.
pub struct TwoStep {
    pub factors: Factors,
    pub pending: Option<Vec<u8>>,
}

/// The browser a change to an account's second step is made from.
#[derive(Clone)]
pub struct Browser {
    /// The account it is signed in to.
    pub id: i64,
    /// Its session's.
    pub secret: String,
    /// The hash of the password its person has just typed.
    pub password_hash: String,
}

/// What a change to an account's second step gives the browser that made it.
#[derive(Debug, Default)]
pub struct Changed {
    /// Whether a step that was in use is gone.
    pub removed: bool,
    /// Recovery codes just made, to show once.
    pub codes: Option<Vec<String>>,
    /// The new session's secret, when the change ended the one it was made
    /// from with the account's others.
    pub secret: Option<String>,
}

/// Ties the sign-in `ticket` names to the password `user` began it with: the
/// browser holds it beside the ticket, and it holds until the password changes.
pub fn password_mark(ticket: &str, user: &UserRow) -> String {
    koan_auth::secret::sha256_hex(&format!("{ticket} {}", user.password_hash))
}

fn session(tx: &Connection, user: UserRow, ttl: Duration) -> Result<SignIn> {
    let secret = open_session(tx, user.id, ttl)?;
    Ok(SignIn::Done(user, secret))
}

fn answered(tx: &Connection, user: UserRow, checked: Checked, ttl: Duration) -> Result<SignIn> {
    match checked {
        Checked::Right => session(tx, user, ttl),
        Checked::Wrong => Ok(SignIn::Wrong),
        Checked::Locked => Ok(SignIn::Locked),
    }
}

impl Db {
    /// Sign in `user`, whose password was right, with a `code` as well where
    /// their account asks for one. `key` is what authenticator apps' secrets
    /// are sealed under.
    ///
    /// Checking a password takes a while, so the account must still have the
    /// one that was checked: a session never outlives the reset that was made
    /// meanwhile.
    pub async fn sign_in(
        &self,
        user: UserRow,
        code: Option<String>,
        key: [u8; 32],
        ttl: Duration,
    ) -> Result<SignIn> {
        self.sign(move |tx| {
            let now = koan_auth::users::get_user_by_id(tx, user.id)?;
            let Some(user) = now.filter(|now| now.password_hash == user.password_hash) else {
                return Ok(SignIn::Changed);
            };
            let factors = factor::factors(tx, user.id)?;
            if !factors.enabled() {
                return session(tx, user, ttl);
            }
            let Some(code) = code else {
                return Ok(SignIn::Second { totp: factors.totp });
            };
            let checked = factor::check_code(tx, &key, user.id, &code)?;
            answered(tx, user, checked, ttl)
        })
        .await
    }

    /// Finish the sign-in `held` stands for, under the id `ticket`, with its
    /// second step, while `mark` ([`password_mark`]) holds.
    pub async fn second_step(
        &self,
        (ticket, mark): (&str, &str),
        held: Ticket,
        answer: Answer,
        key: [u8; 32],
        ttl: Duration,
    ) -> Result<SignIn> {
        let (ticket, mark) = (ticket.to_string(), mark.to_string());
        self.sign(move |tx| {
            let now = koan_auth::users::get_user_by_id(tx, held.user_id)?;
            let Some(user) = now.filter(|now| password_mark(&ticket, now) == mark) else {
                return Ok(SignIn::Changed);
            };
            let checked = match answer {
                Answer::Code(code) => factor::check_code(tx, &key, user.id, &code)?,
                Answer::Key(rp, assertion) => {
                    factor::check_assertion(tx, &rp, user.id, &held.challenge, &assertion)?
                }
            };
            answered(tx, user, checked, ttl)
        })
        .await
    }

    /// Sign in whoever's passkey answered `challenge`.
    pub async fn passkey_sign_in(
        &self,
        rp: RelyingParty,
        challenge: [u8; 32],
        assertion: Assertion,
        ttl: Duration,
    ) -> Result<SignIn> {
        self.sign(move |tx| {
            let id = factor::passkey_sign_in(tx, &rp, &challenge, &assertion)?;
            let user = id.map(|id| koan_auth::users::get_user_by_id(tx, id));
            match user.transpose()?.flatten() {
                Some(user) => session(tx, user, ttl),
                None => Ok(SignIn::Wrong),
            }
        })
        .await
    }

    /// Run a sign-in in one transaction, kept however it went: a wrong answer
    /// is counted, and a right one spent.
    async fn sign<F>(&self, f: F) -> Result<SignIn>
    where
        F: FnOnce(&Connection) -> Result<SignIn> + Send + 'static,
    {
        self.run(move |c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let out = f(&tx)?;
            tx.commit()?;
            Ok(out)
        })
        .await
    }

    pub async fn two_step(&self, id: i64, key: [u8; 32]) -> Result<TwoStep> {
        self.run(move |c| {
            Ok(TwoStep {
                factors: factor::factors(c, id)?,
                pending: factor::pending_totp(c, &key, id)?,
            })
        })
        .await
    }

    /// The ids of an account's passkeys and security keys, and whether it has
    /// an authenticator app.
    pub async fn second_steps(&self, id: i64) -> Result<(Vec<Vec<u8>>, bool)> {
        self.run(move |c| Ok((factor::key_ids(c, id)?, factor::factors(c, id)?.totp)))
            .await
    }

    /// Change the second step of the account `browser` is signed in to. `None`
    /// if its session has ended, or the password it typed is no longer the
    /// account's.
    ///
    /// The first factor added ends the account's sessions, which a password
    /// alone opened, and so does the last one removed. This browser's is
    /// opened again in the same transaction.
    async fn change_factors<F>(
        &self,
        browser: Browser,
        ttl: Duration,
        f: F,
    ) -> std::result::Result<Option<Changed>, SecondFactorError>
    where
        F: FnOnce(&Connection, i64) -> std::result::Result<Changed, SecondFactorError>
            + Send
            + 'static,
    {
        self.run(move |c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Browser {
                id,
                secret,
                password_hash,
            } = browser;
            let holds = |tx: &Connection| {
                let holder = koan_auth::sessions::holder(tx, &secret)?;
                let same = |h: UserRow| h.id == id && h.password_hash == password_hash;
                Ok::<_, rusqlite::Error>(holder.is_some_and(same))
            };
            if !holds(&tx)? {
                return Ok(Ok(None));
            }
            let mut changed = match f(&tx, id) {
                Ok(changed) => changed,
                Err(e) => return Ok(Err(e)),
            };
            if !holds(&tx)? {
                changed.secret = Some(open_session(&tx, id, ttl)?);
            }
            tx.commit()?;
            // Announced again now that it can be read (`account_write`).
            koan_auth::changes::account_changed(id);
            Ok(Ok(Some(changed)))
        })
        .await?
    }

    /// Start setting up an authenticator app, or start again.
    pub async fn begin_totp(
        &self,
        browser: Browser,
        key: [u8; 32],
        ttl: Duration,
    ) -> std::result::Result<Option<Changed>, SecondFactorError> {
        self.change_factors(browser, ttl, move |tx, id| {
            factor::begin_totp(tx, &key, id)?;
            Ok(Changed::default())
        })
        .await
    }

    /// Turn the authenticator app on, with a code from it.
    pub async fn confirm_totp(
        &self,
        browser: Browser,
        key: [u8; 32],
        code: String,
        ttl: Duration,
    ) -> std::result::Result<Option<Changed>, SecondFactorError> {
        self.change_factors(browser, ttl, move |tx, id| {
            Ok(Changed {
                codes: factor::confirm_totp(tx, &key, id, &code)?.recovery_codes,
                ..Changed::default()
            })
        })
        .await
    }

    /// Remove the authenticator app, or the one being set up.
    pub async fn remove_totp(
        &self,
        browser: Browser,
        ttl: Duration,
    ) -> std::result::Result<Option<Changed>, SecondFactorError> {
        self.change_factors(browser, ttl, move |tx, id| {
            let removed = factor::factors(tx, id)?.totp;
            factor::remove_totp(tx, id)?;
            Ok(Changed {
                removed,
                ..Changed::default()
            })
        })
        .await
    }

    pub async fn add_key(
        &self,
        browser: Browser,
        name: String,
        credential: NewCredential,
        ttl: Duration,
    ) -> std::result::Result<Option<Changed>, SecondFactorError> {
        self.change_factors(browser, ttl, move |tx, id| {
            Ok(Changed {
                codes: factor::add_key(tx, id, &name, &credential)?.recovery_codes,
                ..Changed::default()
            })
        })
        .await
    }

    pub async fn remove_key(
        &self,
        browser: Browser,
        key: i64,
        ttl: Duration,
    ) -> std::result::Result<Option<Changed>, SecondFactorError> {
        self.change_factors(browser, ttl, move |tx, id| {
            Ok(Changed {
                removed: factor::remove_key(tx, id, key)?,
                ..Changed::default()
            })
        })
        .await
    }

    /// New recovery codes in place of the account's. None for an account with
    /// no second step, which has no use for them.
    pub async fn new_recovery_codes(
        &self,
        browser: Browser,
        ttl: Duration,
    ) -> std::result::Result<Option<Changed>, SecondFactorError> {
        self.change_factors(browser, ttl, move |tx, id| {
            let codes = factor::enabled(tx, id)?
                .then(|| factor::replace_recovery_codes(tx, id))
                .transpose()?;
            Ok(Changed {
                codes,
                ..Changed::default()
            })
        })
        .await
    }

    /// Take the second step off the account `id`, for someone who lost theirs:
    /// its app, keys and recovery codes go, and its sessions with them.
    pub async fn turn_off_two_step(&self, id: i64) -> std::result::Result<UserRow, AccountError> {
        self.account_write(Some(id), move |tx| {
            let user = existing(tx, id)?;
            factor::turn_off(tx, id)?;
            Ok(user)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Duration = Duration::from_secs(24 * 3600);
    const KEY: [u8; 32] = [7; 32];

    #[tokio::test]
    async fn a_password_changed_while_it_was_checked_signs_nobody_in() {
        let db = Db::temp().await;
        let ann = db.account_named("ann").await.unwrap().unwrap();
        db.reset_password(ann.id).await.unwrap();
        let stale = db.sign_in(ann.clone(), None, KEY, DAY).await.unwrap();
        assert!(matches!(stale, SignIn::Changed), "{stale:?}");
        let ann = db.account_named("ann").await.unwrap().unwrap();
        let signed = db.sign_in(ann, None, KEY, DAY).await.unwrap();
        assert!(matches!(signed, SignIn::Done(..)), "{signed:?}");
    }

    #[tokio::test]
    async fn a_session_is_made_only_from_one_that_lasts() {
        let db = Db::temp().await;
        let ann = db.account_named("ann").await.unwrap().unwrap();
        let browser = db.open_session(ann.id, DAY).await.unwrap();
        let (user, app) = db.session_from(&browser, DAY).await.unwrap().unwrap();
        assert_eq!(user.id, ann.id);
        db.end_session(&browser).await.unwrap();
        assert!(db.session_from(&browser, DAY).await.unwrap().is_none());
        // What was made from it stands by itself, until a reset ends all.
        assert!(db.holder(&app).await.unwrap().is_some());
        db.reset_password(ann.id).await.unwrap();
        assert!(db.session_from(&app, DAY).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_second_step_is_changed_only_from_a_browser_that_typed_the_password() {
        let db = Db::temp().await;
        let ann = db.account_named("ann").await.unwrap().unwrap();
        let bob = db.account_named("bob").await.unwrap().unwrap();
        let hers = db.open_session(ann.id, DAY).await.unwrap();
        let his = db.open_session(bob.id, DAY).await.unwrap();
        let begin = async |secret: &str, password_hash: &str| {
            let browser = Browser {
                id: ann.id,
                secret: secret.into(),
                password_hash: password_hash.into(),
            };
            let begun = db.begin_totp(browser, KEY, DAY).await.unwrap();
            let pending = db.two_step(ann.id, KEY).await.unwrap().pending;
            assert_eq!(begun.is_some(), pending.is_some());
            begun.is_some()
        };
        for secret in ["", "ended", &his] {
            assert!(!begin(secret, &ann.password_hash).await, "{secret:?}");
        }
        assert!(!begin(&hers, "").await);
        assert!(!begin(&hers, "the hash of a password since changed").await);
        assert!(begin(&hers, &ann.password_hash).await);
    }
}
