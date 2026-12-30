//! Every page, whole, in place and sent again, and every region a page reads, drawn with markup-shaped text in every field a person controls: an
//! album's title and description, a photo's caption, the name it was uploaded
//! under and what its file says of the camera, a username, and what a camera
//! that sends photos by itself calls itself and them. Each answer must carry that text escaped
//! exactly once, and no markup of the templates' own may come out escaped:
//! that is a fragment spliced in as text, which shows a page of raw HTML.
//!
//! A new page, region or field a person controls belongs here.

use std::time::Duration;

use askama_datastar::escaping::{Guard, escaped, send};
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::json;

use super::fixture::{App, jpeg, photo_id};
use super::paths;
use super::routes::_signed_in::_writer::_admin::accounts::Accounts;
use super::routes::_signed_in::_writer::albums::id::Cover;
use super::routes::_signed_in::_writer::cameras::{Cameras, Pair};
use super::routes::_signed_in::_writer::library::Library;
use super::routes::_signed_in::_writer::photos::id::Open;
use super::routes::_signed_in::_writer::photos::id::shares::SharePhoto;
use super::routes::_signed_in::_writer::photos::{Move, mover};
use super::routes::_signed_in::_writer::trash::Trash;
use super::routes::_signed_in::account::Account;
use super::routes::albums::id::Album;
use super::routes::index::Albums;
use super::tests::cameras::{Camera, app_for_cameras};
use crate::auth::cookie::SESSION_COOKIE;
use crate::db::Target;
use crate::details::tests::{Value, block};

/// Text shaped like markup, with every character escaping changes.
const HOSTILE: &str = r#"<em>hostile "q" & 'x'</em>"#;
/// A camera's name, which a file says and nobody has to have typed.
const CAMERA: &str = r#"<u>camera</u> & "co" 'x'"#;
/// A username shaped like markup: one may hold anything but spaces.
const NAME: &str = r#"<b>who</b>"&'"#;
/// The account an admin makes on the accounts page.
const INVITED: &str = r#"<i>new</i>"&'"#;

/// What the router answers to a GET of `uri` as `cookie`'s browser loading
/// it, or as Datastar asking (`in_place`): a stream is cut off having sent
/// what it draws first.
async fn get(app: &App, uri: &str, cookie: &str, in_place: bool) -> (StatusCode, String) {
    let mut request = Request::get(uri)
        .header(header::HOST, "app.test")
        .header(header::COOKIE, format!("{SESSION_COOKIE}={cookie}"));
    if in_place {
        request = request.header("datastar-request", "true");
    }
    let request = request.body(Body::empty()).unwrap();
    send(&app.router, request, Duration::from_millis(700)).await
}

/// What an open page is sent when it opens its stream again at `uri` having
/// missed something: all of it, cut off once that has come.
async fn reopened(app: &App, uri: &str, cookie: &str) -> (StatusCode, String) {
    let request = Request::get(uri)
        .header(header::HOST, "app.test")
        .header(header::COOKIE, format!("{SESSION_COOKIE}={cookie}"))
        .header("datastar-request", "true")
        .header("last-event-id", "another")
        .body(Body::empty())
        .unwrap();
    send(&app.router, request, Duration::from_millis(700)).await
}

/// `answer` without the value of the viewer's HTML snippet. The snippet is
/// markup shown as text, to be pasted into another page, so the caption in
/// its `alt` is escaped as the snippet's attribute and again as the copy
/// field's: twice, by right. `photo::tests` checks the snippet itself.
fn without_html_snippet(answer: &str) -> String {
    let Some(name) = answer.find(r#"name="html""#) else {
        return answer.to_string();
    };
    let Some(start) = answer[..name].rfind(r#"value=""#) else {
        return answer.to_string();
    };
    let end = start + answer[start + 7..].find('"').map_or(0, |n| n + 8);
    format!("{}{}", &answer[..start], &answer[end..])
}

/// A photo whose file says markup of its camera and lens.
fn hostile_jpeg() -> Vec<u8> {
    let camera = [(0x0110, Value::Text(CAMERA))];
    let lens = [(0xa434, Value::Text(CAMERA))];
    let exif = [b"Exif\0\0", block(true, &camera, &lens, &[]).as_slice()].concat();
    let length = (exif.len() as u16 + 2).to_be_bytes();
    let plain = jpeg(40, 30);
    [b"\xff\xd8\xff\xe1", &length[..], &exif, &plain[2..]].concat()
}

impl App {
    /// One file sent by whoever `cookie` is, once its photo is made: the
    /// photo.
    async fn send_as(&self, cookie: &str, album: Option<&str>, name: &str, file: &[u8]) -> String {
        let done = self.send_named(album, &[(name, file)], false).await;
        let id = photo_id(&done[0]);
        for _ in 0..3000 {
            let uri = paths::api_photo(&id);
            if self.get_as(&uri, cookie).await.json()["photo"]["status"] == "ready" {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{name} was never made");
    }
}

#[tokio::test]
async fn markup_from_people_is_escaped_once_everywhere() {
    let mut app = app_for_cameras().await;
    let admin = app.cookie.clone();
    // The person whose albums these are, named with markup.
    let owner = app.session(NAME).await;
    app.cookie = owner.clone();

    let album = app.new_album().await;
    let name = format!("{HOSTILE}.jpg");
    let photo = app
        .send_as(&owner, Some(&album), &name, &hostile_jpeg())
        .await;
    for (uri, body) in [
        (
            paths::album_meta(&album),
            json!({ "title": HOSTILE, "description": HOSTILE }),
        ),
        (paths::caption(&photo), json!({ "caption": HOSTILE })),
    ] {
        let edited = app.post(&uri, body).await;
        assert!(edited.status.is_success(), "{uri}: {}", edited.status);
    }
    let binned = app.send_as(&owner, None, &name, &jpeg(20, 20)).await;
    app.post(&paths::caption(&binned), json!({ "caption": HOSTILE }))
        .await;
    app.post("/api/photos/trash", json!({ "ids": [binned] }))
        .await;
    let code = Camera::new(&app).await.code(HOSTILE).await;
    let code = [("code", code.as_str())];
    let paired = app
        .submit(&Pair::at().to_string(), &code, Some(&owner))
        .await;
    let db = &app.state.db;
    let who = db.account_named(NAME).await.unwrap().unwrap().id;
    let library: String = db
        .run(move |c| {
            let theirs = "SELECT library FROM members WHERE account = ?1";
            c.query_row(theirs, [who], |r| r.get(0))
        })
        .await
        .unwrap();
    let camera = db.paired_cameras(who, &library).await.unwrap().remove(0);
    let sent = db.camera_sent(&camera.id, HOSTILE, HOSTILE).await;
    sent.unwrap();
    // A second album, for the move dialog to offer.
    app.post("/api/albums", json!({ "title": HOSTILE })).await;

    let guard = Guard::new(&[HOSTILE, CAMERA, NAME, INVITED])
        .templates(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"))
        .expect("templates/")
        // The kit's components write these.
        .elements([
            "button", "svg", "path", "label", "input", "dialog", "progress", "select", "option",
            "textarea", "a", "p", "div", "span", "form",
        ]);
    let mut found = Vec::new();
    let mut check = |at: &str, status: StatusCode, answer: &str, shows: &[&str]| {
        let answer = &without_html_snippet(answer);
        if !(status.is_success() || status.is_redirection()) {
            found.push(format!("{at}: {status}"));
        }
        found.extend(guard.problems(answer).iter().map(|p| format!("{at}: {p}")));
        for text in shows {
            if !answer.contains(&escaped(text)) {
                found.push(format!("{at}: {text:?} is missing"));
            }
        }
    };

    check(
        "pairing a camera",
        paired.status,
        &paired.text(),
        &[HOSTILE],
    );
    let cameras = Cameras::at().to_string();
    let (albums_page, account_page, accounts_page) = (
        Albums::at().to_string(),
        Account::at().to_string(),
        Accounts::at().to_string(),
    );
    let album_page = Album::at(&album).to_string();
    let (library, trash) = (Library::at().to_string(), Trash::at().to_string());
    // Each signed-in page, as whom, and what it must show.
    let pages: [(&str, &str, &[&str]); 7] = [
        (&albums_page, &owner, &[HOSTILE, NAME]),
        (&album_page, &owner, &[HOSTILE, NAME]),
        (&library, &owner, &[HOSTILE, NAME]),
        (&trash, &owner, &[HOSTILE, NAME]),
        (&cameras, &owner, &[HOSTILE, NAME]),
        (&account_page, &owner, &[NAME]),
        (&accounts_page, &admin, &[NAME]),
    ];
    for (uri, cookie, shows) in pages {
        for in_place in [false, true] {
            let (status, text) = get(&app, uri, cookie, in_place).await;
            check(
                &format!("{uri} (in place: {in_place})"),
                status,
                &text,
                shows,
            );
        }
    }
    for uri in [&albums_page, &album_page, &library, &trash, &cameras] {
        let (status, text) = reopened(&app, uri, &owner).await;
        check(
            &format!("{uri} (sent again)"),
            status,
            &text,
            &[HOSTILE, NAME],
        );
    }
    // The regions those pages read.
    let regions = [
        (Open::at(&photo).to_string(), &[HOSTILE, CAMERA][..]),
        (
            Open::at(&photo).album(&album).to_string(),
            &[HOSTILE, CAMERA],
        ),
        (
            mover::Choose::at().ids(&photo).from(&album).to_string(),
            &[HOSTILE],
        ),
    ];
    for (uri, shows) in regions {
        let (status, text) = get(&app, &uri, &owner, true).await;
        check(&uri, status, &text, shows);
    }
    // What anyone with a link sees, of a photo given with its files' names.
    let listed = db.album(who, &album).await.unwrap().unwrap().share.unwrap();
    let target = Target::Photo(photo.clone());
    let link = db.create_share(who, target, true, true).await;
    let link = link.unwrap().unwrap().id;
    let gives = db.edit_share(who, &listed, Some(true), Some(true)).await;
    assert!(gives.unwrap().is_some());
    for uri in [
        paths::shared_album(&listed),
        paths::shared_in_album(&listed, &photo),
        paths::shared_photo(&link),
    ] {
        let (status, text) = get(&app, &uri, "", false).await;
        check(&uri, status, &text, &[HOSTILE]);
    }
    // The answers to actions, where they draw what a person wrote.
    let made = app
        .submit(
            &accounts_page,
            &[("newuser", INVITED), ("newrole", "user")],
            Some(&admin),
        )
        .await;
    check("making an account", made.status, &made.text(), &[INVITED]);
    let covered = app
        .submit(&Cover::at(&album, &photo).to_string(), &[], Some(&owner))
        .await;
    check(
        "setting the cover",
        covered.status,
        &covered.text(),
        &[HOSTILE],
    );
    // The links drawn again, with a photo's name and caption in them.
    let shared = SharePhoto::at(&photo).to_string();
    let shared = app.submit(&shared, &[], Some(&owner)).await;
    check("sharing a photo", shared.status, &shared.text(), &[HOSTILE]);
    let moved = app
        .submit(
            &Move::at().to_string(),
            &[("ids", photo.as_str()), ("to", ""), ("title", HOSTILE)],
            Some(&owner),
        )
        .await;
    check("moving a photo", moved.status, &moved.text(), &[]);
    // Approving the app, which names whose account it is given.
    let approve = paths::authorize(&"a".repeat(43), "state", "dither://signed-in");
    let (status, page) = get(&app, &approve, &owner, false).await;
    check(paths::AUTHORIZE, status, &page, &[NAME]);
    // Joining: the page, and one refused, which names the invited account.
    let (status, page) = get(&app, paths::JOIN, "", false).await;
    check(paths::JOIN, status, &page, &[]);
    let invited = app.state.db.account_named(INVITED).await.unwrap().unwrap();
    let (_, token) = app
        .state
        .db
        .invite(invited.id, app.state.config.signing_key.private.clone())
        .await
        .unwrap();
    let refused = app
        .send(
            Request::post(paths::JOIN)
                .header(header::HOST, "app.test")
                .header(header::ORIGIN, "http://app.test")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(
                    url::form_urlencoded::Serializer::new(String::new())
                        .append_pair("invite", &token)
                        .append_pair("password", "one password")
                        .append_pair("confirm", "another password")
                        .finish(),
                ))
                .unwrap(),
        )
        .await;
    check(paths::JOIN, StatusCode::OK, &refused.text(), &[INVITED]);
    // A refused sign-in shows the name it was given back.
    let refused = app
        .send(
            Request::post(paths::LOGIN)
                .header(header::HOST, "app.test")
                .header(header::ORIGIN, "http://app.test")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(
                    url::form_urlencoded::Serializer::new(String::new())
                        .append_pair("username", NAME)
                        .append_pair("password", "wrong")
                        .finish(),
                ))
                .unwrap(),
        )
        .await;
    check(paths::LOGIN, StatusCode::OK, &refused.text(), &[NAME]);
    // A key, which Account lists by the name it was given, and the sign-in that
    // asks for it, which names the account.
    db.run(|c| {
        koan_auth::accounts::set_password(c, NAME, Some("their password")).unwrap();
        Ok(())
    })
    .await
    .unwrap();
    let owner = app.session(NAME).await;
    let key = koan_auth::webauthn::NewCredential {
        id: vec![1],
        public_key: vec![1],
        sign_count: 0,
    };
    let named = HOSTILE.to_string();
    let account = db.account_named(NAME).await.unwrap().unwrap();
    let browser = crate::db::Browser {
        id: who,
        secret: owner,
        password_hash: account.password_hash,
    };
    let added = db.add_key(browser, named, key, Duration::from_secs(60));
    let owner = added.await.unwrap().unwrap().secret.unwrap();
    let (status, page) = get(&app, &account_page, &owner, false).await;
    check("Account, with a key", status, &page, &[NAME, HOSTILE]);
    let asked = app
        .send(
            Request::post(paths::LOGIN)
                .header(header::HOST, "app.test")
                .header(header::ORIGIN, "http://app.test")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(
                    url::form_urlencoded::Serializer::new(String::new())
                        .append_pair("username", NAME)
                        .append_pair("password", "their password")
                        .finish(),
                ))
                .unwrap(),
        )
        .await;
    check("the second step", asked.status, &asked.text(), &[NAME]);
    assert_eq!(found, Vec::<String>::new());
}
