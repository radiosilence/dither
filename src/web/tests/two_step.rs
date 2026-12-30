//! Signing in with more than a password, or without one, and setting that up.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::*;
use crate::web::api::answers::{ApiError, SignedIn};

/// The app at an address browsers allow passkeys at.
async fn app_with_passkeys() -> App {
    app_with(|c| {
        c.app_url = "https://app.test".into();
        c.public_url = c.app_url.clone();
    })
    .await
}

/// The code an authenticator app shows for `secret`, `ahead` of now by so many
/// steps. One is taken a step either side of now, and each once.
fn code(secret: &[u8], ahead: i64) -> String {
    let step = koan_auth::totp::step(crate::db::now() / 1000) + ahead;
    format!("{:06}", koan_auth::totp::hotp(secret, step as u64))
}

/// The value of the first field called `name`.
fn value(reply: &Reply, name: &str) -> String {
    let text = reply.text();
    let tags = text.split('<').filter(|t| t.starts_with("input"));
    let field = format!("name=\"{name}\"");
    let tag = tags.into_iter().find(|t| t.contains(&field));
    let tag = tag.unwrap_or_else(|| panic!("no {name} in {text}"));
    let from = tag.find("value=\"").expect("a value") + "value=\"".len();
    tag[from..].split('"').next().unwrap().to_string()
}

/// The recovery codes an answer shows.
fn recovery_codes(reply: &Reply) -> Vec<String> {
    let text = reply.text();
    let Some(from) = text.find("class=\"codes\"") else {
        return Vec::new();
    };
    let list = &text[from..from + text[from..].find("</ul>").unwrap()];
    list.split("<li>")
        .skip(1)
        .map(|li| li.split("</li>").next().unwrap().trim().to_string())
        .collect()
}

/// The password typed on Account, in the browser `session` is of.
async fn unlock(app: &App, session: &str) -> Reply {
    let typed = [("password", "a test password")];
    let open = "/account/two-step/open";
    app.submit(open, &typed, Some(session)).await
}

/// `name`'s authenticator app set up from the browser `session` is of: its
/// secret, and the answer that turned it on.
async fn set_up(app: &App, name: &str, session: &str) -> (Vec<u8>, Reply) {
    unlock(app, session).await;
    let begun = app
        .submit("/account/two-step/app", &[], Some(session))
        .await;
    assert_eq!(begun.status, StatusCode::OK, "{}", begun.text());
    let id = app.state.db.account_named(name).await.unwrap().unwrap().id;
    let key = app.state.config.totp_key();
    let two_step = app.state.db.two_step(id, key).await.unwrap();
    let secret = two_step.pending.expect("an app being set up");
    let typed = koan_auth::totp::base32(&secret);
    assert!(begun.text().contains(&typed[..4]), "{}", begun.text());
    // As apps show it.
    let code = code(&secret, -1);
    let code = format!("{} {}", &code[..3], &code[3..]);
    let on = app
        .submit(
            "/account/two-step/app/confirm",
            &[("code", &code)],
            Some(session),
        )
        .await;
    (secret, on)
}

const PASSWORD: &str = "username=ann&password=a+test+password&next=%2Falbums";

async fn second(app: &App, ticket: &str, code: &str) -> Reply {
    let body = format!("ticket={ticket}&code={code}&next=%2Falbums");
    app.send(form("/login/second", &body, None)).await
}

#[tokio::test]
async fn a_code_is_asked_for_once_an_app_is_set_up() {
    let app = app().await;
    let (here, elsewhere) = (app.session("ann").await, app.session("ann").await);
    let (secret, on) = set_up(&app, "ann", &here).await;
    assert_eq!(recovery_codes(&on).len(), 10, "{}", on.text());
    // What the password alone opened has ended, and this browser is signed in.
    for ended in [&here, &elsewhere] {
        assert!(app.state.db.holder(ended).await.unwrap().is_none());
    }
    let here = opened(&on);
    let page = app.get_as("/account", &here).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(recovery_codes(&page).is_empty(), "shown once");

    let asked = app.send(form("/login", PASSWORD, None)).await;
    assert_eq!(asked.status, StatusCode::OK);
    assert_eq!(asked.header("set-cookie"), "");
    let ticket = value(&asked, "ticket");
    let wrong = second(&app, &ticket, "000000").await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(value(&wrong, "ticket"), ticket);
    let right = second(&app, &ticket, &code(&secret, 0)).await;
    assert_eq!(right.status, StatusCode::SEE_OTHER, "{}", right.text());
    assert_eq!(right.header("location"), "/albums");
    let signed = opened(&right);
    assert!(app.state.db.holder(&signed).await.unwrap().is_some());
    // The sign-in is over: it is answered once.
    let again = second(&app, &ticket, &code(&secret, 1)).await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED);
    assert_eq!(again.header("set-cookie"), "");

    // Removed, and the password is enough again, which ends the others.
    let off = app
        .submit("/account/two-step/app/remove", &[], Some(&here))
        .await;
    assert!(app.state.db.holder(&signed).await.unwrap().is_none());
    assert!(app.state.db.holder(&opened(&off)).await.unwrap().is_some());
    let signed = app.send(form("/login", PASSWORD, None)).await;
    assert_eq!(signed.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_session_alone_changes_no_second_step() {
    let app = app_with_passkeys().await;
    let ann = app.session("ann").await;
    let mut key = Key::new(1, true);
    let ann = opened(&add(&app, &mut key, "my phone", &ann).await);
    app.submit("/account/two-step/app", &[], Some(&ann)).await;
    let id = app.state.db.account_named("ann").await.unwrap().unwrap().id;
    let totp = app.state.config.totp_key();
    let stands = async || {
        let two_step = app.state.db.two_step(id, totp).await.unwrap();
        (two_step.factors, two_step.pending.expect("an app"))
    };
    let (factors, secret) = stands().await;
    let shown = |reply: &Reply| {
        let typed = koan_auth::totp::base32(&secret);
        reply.text().contains(&typed[..4])
    };

    // One that somebody came by, in another browser.
    let copied = app.session("ann").await;
    let begun = app
        .submit("/account/two-step/keys/begin", &[], Some(&copied))
        .await;
    assert_eq!(begun.status, StatusCode::FORBIDDEN);
    let remove = format!("/account/two-step/keys/{}/remove", factors.keys[0].id);
    let code = code(&secret, 0);
    let new = [("name", "theirs"), ("ticket", ""), ("registration", "")];
    for (path, fields) in [
        ("/account/two-step/app", &[][..]),
        ("/account/two-step/app/confirm", &[("code", code.as_str())]),
        ("/account/two-step/app/remove", &[]),
        ("/account/two-step/keys", &new),
        (&remove, &[]),
        ("/account/two-step/codes", &[]),
        ("/account/two-step/open", &[("password", "a guess")]),
    ] {
        let refused = app.submit(path, fields, Some(&copied)).await;
        let text = refused.text();
        assert!(text.contains("/account/two-step/open"), "{path}: {text}");
        assert!(!shown(&refused), "{path}: {text}");
        assert!(recovery_codes(&refused).is_empty(), "{path}: {text}");
        assert_eq!(stands().await, (factors.clone(), secret.clone()), "{path}");
    }
    // Nor does the page show the app's secret, whoever loads it.
    for session in [&copied, &ann] {
        let page = app.get_as("/account", session).await;
        assert!(!shown(&page));
        assert_eq!(page.header("cache-control"), "no-store");
    }
    assert!(shown(&unlock(&app, &copied).await));
}

#[tokio::test]
async fn five_wrong_codes_end_a_sign_in() {
    let app = app().await;
    let ann = app.session("ann").await;
    let (secret, _) = set_up(&app, "ann", &ann).await;
    let asked = app.send(form("/login", PASSWORD, None)).await;
    let ticket = value(&asked, "ticket");
    for _ in 0..5 {
        let wrong = second(&app, &ticket, "000000").await;
        assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    }
    let late = second(&app, &ticket, &code(&secret, 0)).await;
    assert_eq!(late.header("set-cookie"), "");
}

#[tokio::test]
async fn a_reset_ends_a_sign_in_waiting_for_its_second_step() {
    let app = app().await;
    let ann = app.session("ann").await;
    let (secret, _) = set_up(&app, "ann", &ann).await;
    let asked = app.send(form("/login", PASSWORD, None)).await;
    let id = app.state.db.account_named("ann").await.unwrap().unwrap().id;
    app.state.db.reset_password(id).await.unwrap();
    let late = second(&app, &value(&asked, "ticket"), &code(&secret, 0)).await;
    assert_eq!(late.status, StatusCode::UNAUTHORIZED);
    assert_eq!(late.header("set-cookie"), "");
}

#[tokio::test]
async fn the_api_takes_a_code_and_each_recovery_code_once() {
    let app = app().await;
    let ann = app.session("ann").await;
    let (secret, on) = set_up(&app, "ann", &ann).await;
    let codes = recovery_codes(&on);
    let sign_in = |code: Option<String>| {
        let body = json!({ "username": "ann", "password": "a test password", "code": code });
        app.write("POST", "/api/session", body, Some(""))
    };
    let asked = sign_in(None).await;
    assert_eq!(asked.status, StatusCode::UNAUTHORIZED);
    assert!(asked.answer::<ApiError>().second_factor);
    let wrong = sign_in(Some("000000".into())).await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert!(!wrong.answer::<ApiError>().second_factor);
    let signed = sign_in(Some(code(&secret, 0))).await;
    assert_eq!(signed.answer::<SignedIn>().account.username, "ann");
    let spent = sign_in(Some(codes[0].clone())).await;
    assert_eq!(spent.status, StatusCode::OK, "{}", spent.text());
    let again = sign_in(Some(codes[0].clone())).await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED);
    // New ones take the old ones' place.
    let here = opened(&on);
    let made = app
        .submit("/account/two-step/codes", &[], Some(&here))
        .await;
    let new = recovery_codes(&made);
    assert_eq!(new.len(), 10);
    assert_eq!(
        sign_in(Some(codes[1].clone())).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(sign_in(Some(new[0].clone())).await.status, StatusCode::OK);
}

#[tokio::test]
async fn an_invite_does_not_go_round_the_second_step() {
    let app = app().await;
    let ann = app.session("ann").await;
    let (secret, _) = set_up(&app, "ann", &ann).await;
    let id = app.state.db.account_named("ann").await.unwrap().unwrap().id;
    let invited = app
        .submit(&format!("/accounts/{id}/invite"), &[], None)
        .await;
    let (invite, _) = invite_link(&invited);
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("invite", &invite)
        .append_pair("password", "a new password")
        .append_pair("confirm", "a new password")
        .finish();
    let joined = app.send(form("/join", &body, None)).await;
    assert_eq!(joined.status, StatusCode::OK, "{}", joined.text());
    assert_eq!(joined.header("set-cookie"), "");
    let done = second(&app, &value(&joined, "ticket"), &code(&secret, 0)).await;
    assert_eq!(done.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn an_admin_turns_off_the_second_step_of_someone_who_lost_theirs() {
    let app = app().await;
    let ann = app.session("ann").await;
    let (_, on) = set_up(&app, "ann", &ann).await;
    let ann = opened(&on);
    let id = app.state.db.account_named("ann").await.unwrap().unwrap().id;
    let off = format!("/accounts/{id}/two-step/off");
    assert!(app.get("/accounts").await.text().contains(&off));
    let theirs = app.submit(&off, &[], Some(&ann)).await;
    assert_eq!(theirs.status, StatusCode::FORBIDDEN);
    let done = app.submit(&off, &[], None).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.text());
    assert!(!done.text().contains(&off));
    assert!(app.state.db.holder(&ann).await.unwrap().is_none());
    let signed = app.send(form("/login", PASSWORD, None)).await;
    assert_eq!(signed.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_read_only_account_sets_up_its_own() {
    let app = app().await;
    let cat = app.state.db.account_named("cat").await.unwrap().unwrap().id;
    let set = app.state.db.set_role(cat, koan_auth::Role::Readonly).await;
    set.unwrap();
    let session = app.session("cat").await;
    let (_, on) = set_up(&app, "cat", &session).await;
    assert_eq!(recovery_codes(&on).len(), 10, "{}", on.text());
}

/// A passkey in software: what a browser answers for the person it is of.
struct Key {
    pair: EcdsaKeyPair,
    id: [u8; 16],
    uses: u32,
    /// It checks who is using it, as a passkey does and a plain security key
    /// does not.
    checks: bool,
    /// The account it was made for, as the server names it.
    account: String,
}

/// A CBOR head: `major`, and a length or a number.
fn head(major: u8, n: usize) -> Vec<u8> {
    match n {
        0..24 => vec![major << 5 | n as u8],
        24..256 => vec![major << 5 | 24, n as u8],
        _ => [&[major << 5 | 25][..], &(n as u16).to_be_bytes()].concat(),
    }
}

fn bytes(b: &[u8]) -> Vec<u8> {
    [&head(2, b.len())[..], b].concat()
}

fn text(t: &str) -> Vec<u8> {
    [&head(3, t.len())[..], t.as_bytes()].concat()
}

impl Key {
    fn new(id: u8, checks: bool) -> Self {
        let rng = SystemRandom::new();
        let algorithm = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let made = EcdsaKeyPair::generate_pkcs8(algorithm, &rng).unwrap();
        Self {
            pair: EcdsaKeyPair::from_pkcs8(algorithm, made.as_ref(), &rng).unwrap(),
            id: [id; 16],
            uses: 0,
            checks,
            account: String::new(),
        }
    }

    fn client(kind: &str, origin: &str, options: &Value) -> Vec<u8> {
        let challenge = &options["challenge"];
        json!({ "type": kind, "challenge": challenge, "origin": origin })
            .to_string()
            .into_bytes()
    }

    /// What it says of itself for the host `rp`.
    fn data(&self, rp: &str, flags: u8) -> Vec<u8> {
        let present = 1 | if self.checks { 4 } else { 0 };
        let hash = Sha256::digest(rp.as_bytes());
        [&hash[..], &[present | flags], &self.uses.to_be_bytes()].concat()
    }

    /// Its answer to `creation_options`.
    fn create(&mut self, origin: &str, options: &Value) -> String {
        self.account = options["user"]["id"].as_str().unwrap().to_string();
        let point = self.pair.public_key().as_ref();
        // COSE's P-256 key: {1: 2, 3: -7, -1: 1, -2: x, -3: y}.
        let public = [
            &head(5, 5)[..],
            &[0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21],
            &bytes(&point[1..33]),
            &[0x22],
            &bytes(&point[33..]),
        ]
        .concat();
        let rp = options["rp"]["id"].as_str().unwrap();
        let data = [
            &self.data(rp, 0x40)[..],
            &[0; 16],
            &(self.id.len() as u16).to_be_bytes(),
            &self.id,
            &public,
        ]
        .concat();
        let object = [
            &head(5, 3)[..],
            &text("fmt"),
            &text("none"),
            &text("attStmt"),
            &head(5, 0),
            &text("authData"),
            &bytes(&data),
        ]
        .concat();
        json!({
            "clientDataJson": URL_SAFE_NO_PAD.encode(Self::client("webauthn.create", origin, options)),
            "attestationObject": URL_SAFE_NO_PAD.encode(object),
        })
        .to_string()
    }

    /// Its answer to `request_options` or `passkey_options`.
    fn get(&mut self, origin: &str, options: &Value) -> String {
        self.uses += 1;
        let client = Self::client("webauthn.get", origin, options);
        let data = self.data(options["rpId"].as_str().unwrap(), 0);
        let signed = [&data[..], &Sha256::digest(&client)].concat();
        let signature = self.pair.sign(&SystemRandom::new(), &signed).unwrap();
        json!({
            "id": URL_SAFE_NO_PAD.encode(self.id),
            "clientDataJson": URL_SAFE_NO_PAD.encode(client),
            "authenticatorData": URL_SAFE_NO_PAD.encode(data),
            "signature": URL_SAFE_NO_PAD.encode(signature),
            "userHandle": self.account,
        })
        .to_string()
    }
}

const ORIGIN: &str = "https://app.test";

/// `key` added to the account `session` is of.
async fn add(app: &App, key: &mut Key, name: &str, session: &str) -> Reply {
    unlock(app, session).await;
    let begun = app
        .submit("/account/two-step/keys/begin", &[], Some(session))
        .await;
    let begun = begun.json();
    let made = key.create(ORIGIN, &begun["options"]);
    let ticket = begun["ticket"].as_str().unwrap();
    let new = [("name", name), ("ticket", ticket), ("registration", &made)];
    app.submit("/account/two-step/keys", &new, Some(session))
        .await
}

/// A sign-in with `key` alone, by a page at `origin`, and the body it posted.
async fn alone(app: &App, key: &mut Key, origin: &str) -> (Reply, String) {
    let asked = app.send(form("/login/passkey/challenge", "", None)).await;
    let asked = asked.json();
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("ticket", asked["ticket"].as_str().unwrap())
        .append_pair("assertion", &key.get(origin, &asked["options"]))
        .append_pair("next", "/albums")
        .finish();
    (app.send(form("/login/passkey", &body, None)).await, body)
}

#[tokio::test]
async fn a_passkey_signs_in_by_itself() {
    let app = app_with_passkeys().await;
    let ann = app.session("ann").await;
    let mut key = Key::new(1, true);
    let added = add(&app, &mut key, "my phone", &ann).await;
    assert!(added.text().contains("my phone"), "{}", added.text());
    assert_eq!(recovery_codes(&added).len(), 10);
    let ann = opened(&added);

    let (signed, body) = alone(&app, &mut key, ORIGIN).await;
    assert_eq!(signed.status, StatusCode::SEE_OTHER, "{}", signed.text());
    assert_eq!(signed.header("location"), "/albums");
    let who = app.state.db.holder(&opened(&signed)).await.unwrap();
    assert_eq!(who.unwrap().0.username, "ann");
    // An answer signs in once, one another site was given never does, and nor
    // does a key nobody added.
    let again = app.send(form("/login/passkey", &body, None)).await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED);
    let (elsewhere, _) = alone(&app, &mut key, "https://evil.example").await;
    assert_eq!(elsewhere.status, StatusCode::UNAUTHORIZED);
    let mut stranger = Key::new(2, true);
    stranger.account = key.account.clone();
    let (unknown, _) = alone(&app, &mut stranger, ORIGIN).await;
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);

    // Nobody else removes it.
    let id = app.state.db.account_named("ann").await.unwrap().unwrap().id;
    let totp = app.state.config.totp_key();
    let keys = async || {
        let two_step = app.state.db.two_step(id, totp).await.unwrap();
        two_step.factors.keys
    };
    let remove = format!("/account/two-step/keys/{}/remove", keys().await[0].id);
    let bob = app.session("bob").await;
    unlock(&app, &bob).await;
    app.submit(&remove, &[], Some(&bob)).await;
    assert_eq!(keys().await.len(), 1);
    app.submit(&remove, &[], Some(&ann)).await;
    assert_eq!(keys().await.len(), 0);
}

#[tokio::test]
async fn a_key_that_cannot_check_who_uses_it_is_only_the_second_step() {
    let app = app_with_passkeys().await;
    let ann = app.session("ann").await;
    let mut key = Key::new(1, false);
    let added = add(&app, &mut key, "a security key", &ann).await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.text());
    let (refused, _) = alone(&app, &mut key, ORIGIN).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);

    let asked = app.send(form("/login", PASSWORD, None)).await;
    let page = asked.text();
    let from = page.find("data-options=\"").expect("the key is asked for");
    let options = page[from + "data-options=\"".len()..]
        .split('"')
        .next()
        .unwrap()
        .replace("&quot;", "\"")
        .replace("&#34;", "\"");
    let options = serde_json::from_str(&options).unwrap();
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("ticket", &value(&asked, "ticket"))
        .append_pair("assertion", &key.get(ORIGIN, &options))
        .finish();
    let signed = app.send(form("/login/second", &body, None)).await;
    assert_eq!(signed.status, StatusCode::SEE_OTHER, "{}", signed.text());
}

#[tokio::test]
async fn passkeys_are_offered_only_where_browsers_allow_them() {
    let app = app().await;
    let page = app.get_anonymous("/login").await;
    assert!(!page.text().contains("passkey"), "{}", page.text());
    let asked = app.send(form("/login/passkey/challenge", "", None)).await;
    assert_eq!(asked.status, StatusCode::NOT_FOUND);
    // Loaded by itself, a page only a form leads to starts again.
    let again = app.get_anonymous("/login/second").await;
    assert_eq!(again.header("location"), "/login");
}
