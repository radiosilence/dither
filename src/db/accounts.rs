//! Accounts and sessions, in koan-auth's tables. A session is stored as the
//! SHA-256 of the secret its cookie carries, so the table alone signs no one
//! in, and an account's sessions end with a new password or with the account.

use super::*;
use koan_auth::accounts;

/// An account, as the admins' page lists it, with what its library holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: i64,
    pub username: String,
    pub role: Role,
    /// Signing in asks for more than the password.
    pub two_step: bool,
    pub photos: u64,
    pub bytes: u64,
}

/// A new session for `user_id`, lasting `ttl`: the secret its cookie carries.
/// The table keeps only its SHA-256.
pub(super) fn open_session(c: &Connection, user_id: i64, ttl: Duration) -> Result<String> {
    // Expired sessions go as new ones are made; there are too few for a sweeper.
    koan_auth::sessions::cleanup_expired_tokens(c)?;
    let secret = koan_auth::secret::random_token()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
    let expires = now() / 1000 + ttl.as_secs() as i64;
    koan_auth::sessions::store_refresh_token(c, &secret, user_id, expires)?;
    Ok(secret)
}

/// The account `id`, or why there is none to change.
pub(super) fn existing(c: &Connection, id: i64) -> std::result::Result<UserRow, AccountError> {
    koan_auth::users::get_user_by_id(c, id)?.ok_or_else(|| AccountError::NoSuchUser(id.to_string()))
}

/// Accounts and sessions, in koan-auth's tables. A session is stored as the
/// SHA-256 of the secret its cookie carries, so the table alone signs no one
/// in, and an account's sessions end with a new password or with the account.
impl Db {
    /// Run `f` in a transaction that takes the write lock up front, committed
    /// only if `f` succeeds, so an account's change and dither's own land
    /// together or not at all.
    ///
    /// `changes` is the account that has been there already, whose open pages
    /// are to end. koan-auth announces that as the row is written, when a page
    /// that loads still finds the account as it was, so it is announced again
    /// after the commit.
    pub(super) async fn account_write<T, F>(
        &self,
        changes: Option<i64>,
        f: F,
    ) -> std::result::Result<T, AccountError>
    where
        T: Send + 'static,
        F: FnOnce(&rusqlite::Transaction) -> std::result::Result<T, AccountError> + Send + 'static,
    {
        self.run(move |c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let out = f(&tx);
            if out.is_ok() {
                tx.commit()?;
                if let Some(id) = changes {
                    koan_auth::changes::account_changed(id);
                }
            }
            Ok(out)
        })
        .await?
    }

    /// The account a session's secret belongs to, as it stands, and the
    /// library it has of its own, while the session lasts.
    pub async fn holder(&self, secret: &str) -> Result<Option<(UserRow, String)>> {
        let secret = secret.to_string();
        self.run(move |c| {
            let Some(user) = koan_auth::sessions::holder(c, &secret)? else {
                return Ok(None);
            };
            let library = libraries::own(c, user.id)?;
            Ok(library.map(|library| (user, library)))
        })
        .await
    }

    /// When a session's secret stops holding (seconds since the epoch), while
    /// it holds.
    pub async fn session_expires(&self, secret: &str) -> Result<Option<i64>> {
        let secret = secret.to_string();
        self.run(move |c| {
            Ok(koan_auth::sessions::get_valid_refresh_token(c, &secret)?.map(|t| t.expires_at))
        })
        .await
    }

    /// A session with nothing asked for it, for a test to act as someone by.
    #[cfg(test)]
    pub async fn open_session(&self, user_id: i64, ttl: Duration) -> Result<String> {
        self.run(move |c| open_session(c, user_id, ttl)).await
    }

    /// A new session for whoever `secret` still signs in, and who that is: an
    /// app approved from a browser gets one from the browser's, and renews its
    /// own. Whatever ended that session, a reset or signing out, ends this.
    pub async fn session_from(
        &self,
        secret: &str,
        ttl: Duration,
    ) -> Result<Option<(UserRow, String)>> {
        let secret = secret.to_string();
        self.run(move |c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some(user) = koan_auth::sessions::holder(&tx, &secret)? else {
                return Ok(None);
            };
            let new = open_session(&tx, user.id, ttl)?;
            tx.commit()?;
            Ok(Some((user, new)))
        })
        .await
    }

    pub async fn end_session(&self, secret: &str) -> Result<()> {
        let secret = secret.to_string();
        self.run(move |c| koan_auth::sessions::revoke_refresh_token(c, &secret).map(drop))
            .await
    }

    pub async fn account_named(&self, username: &str) -> Result<Option<UserRow>> {
        let username = username.to_string();
        self.run(move |c| koan_auth::users::get_user_by_username(c, &username))
            .await
    }

    /// Whether anyone can sign in yet: a server with no account waits for its
    /// first admin.
    pub async fn has_accounts(&self) -> Result<bool> {
        self.run(|c| koan_auth::users::has_users(c)).await
    }

    /// Every account, oldest first.
    pub async fn accounts(&self) -> Result<Vec<Account>> {
        self.run(|c| {
            let two_step = koan_auth::second_factor::enabled_users(c)?;
            c.prepare(
                "SELECT u.id, u.username, u.role, \
                   (SELECT COUNT(*) FROM photos WHERE account = u.id), \
                   (SELECT COALESCE(SUM(bytes), 0) FROM photos WHERE account = u.id) \
                 FROM users u ORDER BY u.id",
            )?
            .query_map([], |r| {
                let id = r.get(0)?;
                Ok(Account {
                    id,
                    two_step: two_step.contains(&id),
                    username: r.get(1)?,
                    role: r.get::<_, String>(2)?.parse().unwrap_or(Role::Readonly),
                    photos: r.get::<_, i64>(3)? as u64,
                    bytes: r.get::<_, i64>(4)? as u64,
                })
            })?
            .collect()
        })
        .await
    }

    /// Make the first admin, signed in. Refused once any account exists.
    pub async fn create_first_admin(
        &self,
        username: &str,
        password: &str,
        ttl: Duration,
    ) -> std::result::Result<(UserRow, String), AccountError> {
        let (username, password) = (username.to_string(), password.to_string());
        self.account_write(None, move |tx| {
            let id = accounts::create_first_admin(tx, &username, &password)?;
            libraries::furnish(tx)?;
            let secret = open_session(tx, id, ttl)?;
            Ok((existing(tx, id)?, secret))
        })
        .await
    }

    /// Make an account whose password nobody is told: the invite sent for it
    /// is how its owner chooses one.
    pub async fn create_account(
        &self,
        username: &str,
        role: Role,
    ) -> std::result::Result<UserRow, AccountError> {
        let username = username.to_string();
        self.account_write(None, move |tx| {
            let made = accounts::create_account(tx, &username, role)?;
            libraries::furnish(tx)?;
            existing(tx, made.id)
        })
        .await
    }

    /// An invite for the account `id`, signed with `private_pem`, good for a
    /// week or until the account's password changes.
    pub async fn invite(
        &self,
        id: i64,
        private_pem: Vec<u8>,
    ) -> std::result::Result<(UserRow, String), AccountError> {
        self.run(move |c| {
            Ok(existing(c, id).and_then(|user| {
                koan_auth::invite::mint_token(
                    c,
                    &private_pem,
                    id,
                    koan_auth::invite::TOKEN_TTL_SECS,
                )
                .map(|token| (user, token))
            }))
        })
        .await?
    }

    /// The account an invite names, while the invite still works.
    pub async fn invited(
        &self,
        token: &str,
        public_pem: Vec<u8>,
    ) -> std::result::Result<UserRow, AccountError> {
        let token = token.to_string();
        self.run(move |c| Ok(koan_auth::invite::invited(c, &public_pem, &token)))
            .await?
    }

    /// Give the account an invite names `password`, which spends the invite,
    /// and sign it in, unless it asks for a second step: then there is no
    /// session yet. One transaction: an invite opened twice at once sets one
    /// password.
    pub async fn join(
        &self,
        token: &str,
        public_pem: Vec<u8>,
        password: &str,
        ttl: Duration,
    ) -> std::result::Result<(UserRow, Option<String>), AccountError> {
        let id = self.invited(token, public_pem.clone()).await?.id;
        let (token, password) = (token.to_string(), password.to_string());
        self.account_write(Some(id), move |tx| {
            let user = koan_auth::invite::invited(tx, &public_pem, &token)?;
            // A new password ends every session the account had.
            accounts::set_password(tx, &user.username, Some(&password))?;
            let secret = match koan_auth::second_factor::enabled(tx, user.id)? {
                true => None,
                false => Some(open_session(tx, user.id, ttl)?),
            };
            Ok((existing(tx, user.id)?, secret))
        })
        .await
    }

    /// Give the account `id` the password its owner chose, which ends every
    /// session it has, and open a new one for the browser that chose it: one
    /// transaction, so the account is never left with neither.
    ///
    /// Refused as `NoSuchUser` unless the account still has the password hash
    /// its current password was checked against, and `secret` is still one of
    /// its sessions: a reset, or a change from another browser, made while
    /// this one was being checked wins.
    pub async fn change_password(
        &self,
        id: i64,
        checked_hash: &str,
        secret: &str,
        password: &str,
        ttl: Duration,
    ) -> std::result::Result<String, AccountError> {
        let (checked_hash, secret, password) = (
            checked_hash.to_string(),
            secret.to_string(),
            password.to_string(),
        );
        self.account_write(Some(id), move |tx| {
            let user = existing(tx, id)?;
            let holder = koan_auth::sessions::holder(tx, &secret)?;
            if user.password_hash != checked_hash || holder.is_none_or(|h| h.id != id) {
                return Err(AccountError::NoSuchUser(id.to_string()));
            }
            accounts::set_password(tx, &user.username, Some(&password))?;
            Ok(open_session(tx, id, ttl)?)
        })
        .await
    }

    /// Give the account `id` a password nobody is told, which signs it out
    /// everywhere and withdraws its invites: its next invite sets one.
    pub async fn reset_password(&self, id: i64) -> std::result::Result<UserRow, AccountError> {
        self.account_write(Some(id), move |tx| {
            let user = existing(tx, id)?;
            accounts::set_password(tx, &user.username, None)?;
            Ok(user)
        })
        .await
    }

    /// Change the account `id`'s role, refusing to demote the last admin.
    pub async fn set_role(
        &self,
        id: i64,
        role: Role,
    ) -> std::result::Result<UserRow, AccountError> {
        self.account_write(Some(id), move |tx| {
            let user = existing(tx, id)?;
            accounts::set_role(tx, &user.username, role)?;
            Ok(user)
        })
        .await
    }

    /// Delete the account `id` and its library, refusing to delete the last
    /// admin. Answers with what the store is to let go of, which is recorded
    /// as strays until it says it has.
    pub async fn delete_account(&self, id: i64) -> std::result::Result<Vec<String>, AccountError> {
        // Its own pages end with its sessions (koan-auth's account changes),
        // so no one's are told to redraw.
        self.account_write(Some(id), move |tx| {
            let user = existing(tx, id)?;
            const OWN: &str = "SELECT library FROM members WHERE account = ?1 AND role = 'owner'";
            let photos = tx
                .prepare(&format!("SELECT id FROM photos WHERE library IN ({OWN})"))?
                .query_map([id], |r| r.get(0))?
                .collect::<Result<Vec<String>>>()?;
            let keys = strays::of_photos(tx, &photos)?;
            tx.execute(&format!("DELETE FROM libraries WHERE id IN ({OWN})"), [id])?;
            accounts::delete_account(tx, &user.username)?;
            Ok(keys)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sessions_last_until_they_end() {
        let db = Db::temp().await;
        let ann = db.account_named("ann").await.unwrap().unwrap();
        let secret = db
            .open_session(ann.id, Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(db.holder(&secret).await.unwrap().unwrap().0.username, "ann");
        assert!(db.holder("not a session").await.unwrap().is_none());
        db.end_session(&secret).await.unwrap();
        assert!(db.holder(&secret).await.unwrap().is_none());
        let lapsed = db.open_session(ann.id, Duration::ZERO).await.unwrap();
        assert!(db.holder(&lapsed).await.unwrap().is_none());
    }

    /// A page that loads between a change and its commit reads the account as it
    /// was, so it has to be told once more.
    #[tokio::test]
    async fn a_change_is_announced_once_it_can_be_read() {
        use futures_util::FutureExt as _;
        use koan_auth::changes::{account_changed_since, account_mark};
        let db = Db::temp().await;
        let bob = db.account_named("bob").await.unwrap().unwrap().id;
        let demoted = db.account_write(Some(bob), |tx| {
            accounts::set_role(tx, "bob", Role::Readonly)?;
            Ok(account_mark())
        });
        let loaded = demoted.await.unwrap();
        assert!(account_changed_since(bob, loaded).now_or_never().is_some());
    }

    #[tokio::test]
    async fn an_invite_sets_a_password_once_and_signs_in() {
        let db = Db::temp().await;
        let (private, public) = koan_auth::keys::generate_pem().unwrap();
        let eve = db.create_account("eve", Role::User).await.unwrap();
        let (_, token) = db.invite(eve.id, private.into_bytes()).await.unwrap();
        let public = public.into_bytes();
        assert_eq!(
            db.invited(&token, public.clone()).await.unwrap().username,
            "eve"
        );
        let minute = Duration::from_secs(60);
        assert!(matches!(
            db.join(&token, public.clone(), "short", minute).await,
            Err(AccountError::ShortPassword)
        ));
        let (user, secret) = db
            .join(&token, public.clone(), "a long password", minute)
            .await
            .unwrap();
        assert_eq!(user.username, "eve");
        let secret = secret.expect("a session");
        assert_eq!(db.holder(&secret).await.unwrap().unwrap().0.id, eve.id);
        // Spent: the password it set changed what it was made against.
        assert!(matches!(
            db.join(&token, public, "another password", minute).await,
            Err(AccountError::BadInvite)
        ));
    }

    #[tokio::test]
    async fn a_reset_signs_out_and_withdraws_invites() {
        let db = Db::temp().await;
        let (private, public) = koan_auth::keys::generate_pem().unwrap();
        let ann = db.account_named("ann").await.unwrap().unwrap();
        let secret = db
            .open_session(ann.id, Duration::from_secs(60))
            .await
            .unwrap();
        let (_, token) = db.invite(ann.id, private.into_bytes()).await.unwrap();
        db.reset_password(ann.id).await.unwrap();
        assert!(db.holder(&secret).await.unwrap().is_none());
        assert!(matches!(
            db.invited(&token, public.into_bytes()).await,
            Err(AccountError::BadInvite)
        ));
    }

    #[tokio::test]
    async fn an_account_goes_with_its_library_and_what_the_store_holds_of_it() {
        use crate::db::tests::{album, album_with, person};
        let db = Db::temp().await;
        let (ann, bob) = (person(&db, "ann").await, person(&db, "bob").await);
        let (trip, ids) = album_with(&db, &bob, 2).await;
        album(&db, &ann, "kept").await;
        let minute = Duration::from_secs(60);
        let secret = db.open_session(bob.id, minute).await.unwrap();
        let keys = db.delete_account(bob.id).await.unwrap();
        assert_eq!(keys.len(), 2 * 5, "each file and four copies: {keys:?}");
        let share = trip.share.unwrap();
        assert!(db.share(&share).await.unwrap().is_none());
        assert!(db.shared_photo(&share, &ids[0]).await.unwrap().is_none());
        assert_eq!(db.totals().await.unwrap().1, 0);
        assert!(db.holder(&secret).await.unwrap().is_none());
        assert!(db.account_named("bob").await.unwrap().is_none());
        let cards = db.cards(ann.id, &ann.library).await.unwrap();
        assert_eq!(cards.len(), 1);
        // The last admin stays, albums and all.
        let dev = db.account_named("dev").await.unwrap().unwrap();
        assert!(matches!(
            db.delete_account(dev.id).await,
            Err(AccountError::LastAdmin)
        ));
        let names: Vec<String> = db
            .accounts()
            .await
            .unwrap()
            .into_iter()
            .map(|a| a.username)
            .collect();
        assert_eq!(names, ["dev", "ann", "cat"]);
    }

    /// A database at version `n`, holding what `sql` puts in it, with foreign
    /// keys enforced as a running server has them.
    fn at_version(path: &std::path::Path, n: usize, fill: impl FnOnce(&mut Connection)) {
        let mut conn = Connection::open(path).unwrap();
        configure(&conn).unwrap();
        for sql in &MIGRATIONS[..n] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", n as i64).unwrap();
        fill(&mut conn);
    }

    async fn strays(db: &Db) -> Vec<String> {
        let strays = db.run(|c| {
            c.prepare("SELECT key FROM strays ORDER BY key")?
                .query_map([], |r| r.get(0))?
                .collect()
        });
        strays.await.unwrap()
    }

    /// Everything the store may hold of an image from before libraries.
    const COPIES: [&str; 5] = [
        "d/BB/BBBBBBBBBB",
        "o/BB/BBBBBBBBBB",
        "p/BB/BBBBBBBBBB",
        "t/BB/BBBBBBBBBB",
        "tiff/BB/BBBBBBBBBB",
    ];

    /// As the identity provider's sign-in left it: its people's sessions,
    /// albums and images.
    #[tokio::test]
    async fn a_database_from_before_accounts_starts_them_afresh() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dither.db");
        at_version(&path, 5, |conn| {
            conn.execute_batch(
                "INSERT INTO users (sub, login, created_at) VALUES ('github:1', 'ann', 0);
                 INSERT INTO sessions (id_hash, sub, expires_at) VALUES (x'01', 'github:1', 0);
                 INSERT INTO albums (id, owner, created_at, updated_at) VALUES ('AAAAAAAAAA', 'github:1', 0, 0);
                 INSERT INTO images (id, album, position, kind, width, height, bytes, sha256, created_at)
                   VALUES ('BBBBBBBBBB', 'AAAAAAAAAA', 0, 'jpeg', 1, 1, 1, x'00', 0);",
            )
            .unwrap();
        });
        let db = Db::open(&path).await.unwrap();
        assert_eq!(db.totals().await.unwrap(), (0, 0, 0));
        assert!(!db.has_accounts().await.unwrap());
        assert_eq!(strays(&db).await, COPIES);
        // And the accounts work on it.
        db.test_accounts().await;
        let ann = crate::db::tests::person(&db, "ann").await;
        crate::db::tests::album(&db, &ann, "trip").await;
    }

    /// The albums and images from before libraries go, and what the store
    /// holds of them is left for the sweep. Accounts and their sessions stay,
    /// each with a library.
    #[tokio::test]
    async fn accounts_outlast_what_they_had_before_libraries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dither.db");
        at_version(&path, 13, |conn| {
            koan_auth::schema::migrate(conn).unwrap();
            koan_auth::users::create_user(conn, "ann", "a test password", Role::User).unwrap();
            conn.execute_batch(
                "INSERT INTO albums (id, owner, created_at, updated_at) VALUES ('AAAAAAAAAA', 'ann', 0, 0);
                 INSERT INTO images (id, album, position, kind, width, height, bytes, sha256, created_at)
                   VALUES ('BBBBBBBBBB', 'AAAAAAAAAA', 0, 'jpeg', 1, 1, 1, x'00', 0);",
            )
            .unwrap();
        });
        let db = Db::open(&path).await.unwrap();
        assert_eq!(db.totals().await.unwrap(), (0, 0, 0));
        assert_eq!(strays(&db).await, COPIES);
        let ann = crate::db::tests::person(&db, "ann").await;
        crate::db::tests::album(&db, &ann, "trip").await;
        let user = db.account_named("ann").await.unwrap().unwrap();
        let kept = koan_auth::password::verify_password("a test password", &user.password_hash);
        assert!(kept.is_ok());
    }
}
