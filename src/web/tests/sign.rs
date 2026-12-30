//! Signing in, setting up and being invited.

use super::*;

#[tokio::test]
async fn another_site_cannot_sign_anyone_out() {
    let app = app().await;
    let ann = app.session("ann").await;
    let from = |site: &str| {
        Request::get("/auth/logout")
            .header(header::HOST, "app.test")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={ann}"))
            .header("sec-fetch-site", site)
            .body(Body::empty())
            .unwrap()
    };
    for elsewhere in ["cross-site", "same-site"] {
        app.send(from(elsewhere)).await;
        assert!(
            app.state.db.holder(&ann).await.unwrap().is_some(),
            "{elsewhere}"
        );
    }
    app.send(from("same-origin")).await;
    assert!(app.state.db.holder(&ann).await.unwrap().is_none());
}

#[tokio::test]
async fn a_write_without_the_marker_header_is_refused() {
    let app = app().await;
    let forged = app
        .send(
            Request::post("/api/albums")
                .header(header::HOST, "app.test")
                .header(header::COOKIE, format!("{SESSION_COOKIE}={}", app.cookie))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("title=x"))
                .unwrap(),
        )
        .await;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn without_a_session_pages_go_to_sign_in_and_everything_else_is_refused() {
    let app = app().await;
    let page = app.get_as("/albums/aaaaaaaaaa", "expired").await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert!(page.header("location").starts_with("/login?next="));
    let api = app
        .write("POST", "/api/albums", json!({}), Some("expired"))
        .await;
    assert_eq!(api.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_password_signs_in_and_a_wrong_one_does_not() {
    let app = app().await;
    let wrong = app
        .send(form("/login", "username=ann&password=nope&next=%2F", None))
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert!(wrong.text().contains("Wrong username or password."));
    let right = app
        .send(form(
            "/login",
            "username=ann&password=a+test+password&next=%2Falbums",
            None,
        ))
        .await;
    assert_eq!(right.status, StatusCode::SEE_OTHER);
    assert_eq!(right.header("location"), "/albums");
    let ann = opened(&right);
    assert_eq!(app.get_as("/", &ann).await.status, StatusCode::OK);
    // Another site's form signs nobody in.
    let mut forged = form("/login", "username=ann&password=a+test+password", None);
    forged
        .headers_mut()
        .insert("sec-fetch-site", "cross-site".parse().unwrap());
    assert_eq!(app.send(forged).await.status, StatusCode::FORBIDDEN);
    // Signing out ends the session.
    app.get_as("/auth/logout", &ann).await;
    assert_eq!(app.get_as("/", &ann).await.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn the_first_admin_needs_the_logged_code_and_is_made_once() {
    let app = app().await;
    app.state
        .db
        .run(|c| c.execute_batch("DELETE FROM libraries; DELETE FROM users;"))
        .await
        .unwrap();
    let login = app.get_anonymous("/login").await;
    assert_eq!(login.header("location"), "/setup");
    let code = app.state.setup.as_ref().unwrap().as_str().to_string();
    let wrong = app
        .send(form(
            "/setup",
            "code=nope&username=ada&password=long+enough&confirm=long+enough",
            None,
        ))
        .await;
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
    assert!(wrong.text().contains("the setup code"), "{}", wrong.text());
    let mismatch = app
        .send(form(
            "/setup",
            &format!("code={code}&username=ada&password=long+enough&confirm=other+enough"),
            None,
        ))
        .await;
    assert_eq!(mismatch.status, StatusCode::BAD_REQUEST);
    let made = app
        .send(form(
            "/setup",
            &format!("code={code}&username=ada&password=long+enough&confirm=long+enough"),
            None,
        ))
        .await;
    assert_eq!(made.status, StatusCode::SEE_OTHER);
    let ada = opened(&made);
    assert_eq!(app.get_as("/accounts", &ada).await.status, StatusCode::OK);
    // Once there is an account, there is no setup.
    let again = app
        .send(form(
            "/setup",
            &format!("code={code}&username=eve&password=long+enough&confirm=long+enough"),
            None,
        ))
        .await;
    assert_eq!(again.header("location"), "/login");
    assert!(app.state.db.account_named("eve").await.unwrap().is_none());
}

#[tokio::test]
async fn an_invite_is_spent_by_choosing_a_password() {
    let app = app().await;
    let made = app
        .submit(
            "/accounts",
            &[("newuser", "eve"), ("newrole", "user")],
            None,
        )
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text());
    let (invite, username) = invite_link(&made);
    assert_eq!(username, "eve");
    let body = |password: &str| {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("invite", &invite)
            .append_pair("password", password)
            .append_pair("confirm", password)
            .finish()
    };
    let short = app.send(form("/join", &body("short"), None)).await;
    assert_eq!(short.status, StatusCode::BAD_REQUEST);
    let joined = app
        .send(form("/join", &body("a long password"), None))
        .await;
    assert_eq!(joined.status, StatusCode::SEE_OTHER);
    let eve = opened(&joined);
    assert_eq!(app.get_as("/", &eve).await.status, StatusCode::OK);
    // Used once: the password it set spent it.
    let again = app
        .send(form("/join", &body("another password"), None))
        .await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST);
    // Taken names are refused.
    let taken = app
        .submit(
            "/accounts",
            &[("newuser", "eve"), ("newrole", "user")],
            None,
        )
        .await;
    assert!(taken.text().contains("already an account"));
    // An unknown role is refused, not taken as a user.
    let unknown = app
        .submit(
            "/accounts",
            &[("newuser", "fay"), ("newrole", "Readonly")],
            None,
        )
        .await;
    assert!(unknown.status.is_client_error(), "{}", unknown.status);
}

/// What an app asks the browser for: its page's address, and the verifier it
/// keeps.
fn asked(to: &str) -> (String, String) {
    use base64::Engine as _;
    use sha2::Digest as _;
    let verifier = "a verifier the app keeps to itself".to_string();
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    (
        crate::web::paths::authorize(&challenge, "a-state", to),
        verifier,
    )
}

#[tokio::test]
async fn the_app_signs_in_as_whoever_approves_it_in_the_browser() {
    let app = app().await;
    let to = "http://127.0.0.1:49152/signed-in";
    let (page, verifier) = asked(to);
    // Signed out, it signs in first and comes back.
    let out = app.get_anonymous(&page).await;
    assert_eq!(out.status, StatusCode::SEE_OTHER);
    assert!(
        out.header("location")
            .starts_with("/login?next=%2Fauthorize%3F")
    );

    let ann = app.session("ann").await;
    let asks = app.get_as(&page, &ann).await;
    assert_eq!(asks.status, StatusCode::OK);
    assert!(asks.text().contains("ann"), "{}", asks.text());
    let policy = asks.header("content-security-policy");
    assert!(
        policy.contains("form-action 'self' http://127.0.0.1:49152"),
        "{policy}"
    );

    let fields = page.split_once('?').unwrap().1;
    let approved = app.send(form("/authorize", fields, Some(&ann))).await;
    assert_eq!(approved.status, StatusCode::SEE_OTHER);
    let back = url::Url::parse(approved.header("location")).unwrap();
    assert!(back.as_str().starts_with(&format!("{to}?")), "{back}");
    let answer: std::collections::HashMap<_, _> = back.query_pairs().into_owned().collect();
    assert_eq!(answer["state"], "a-state");

    let redeem = |verifier: &str| {
        app.write(
            "POST",
            "/api/session/code",
            json!({ "code": answer["code"], "verifier": verifier }),
            Some(""),
        )
    };
    let signed = redeem(&verifier).await;
    assert_eq!(signed.status, StatusCode::OK, "{}", signed.text());
    let signed: crate::web::api::answers::SignedIn = signed.answer();
    assert_eq!(signed.account.username, "ann");
    assert!(app.state.db.holder(&signed.token).await.unwrap().is_some());
    // Once.
    assert_eq!(redeem(&verifier).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn an_approval_is_worth_nothing_to_anyone_else() {
    let app = app().await;
    let ann = app.session("ann").await;
    let (page, verifier) = asked("dither://signed-in");
    let fields = page.split_once('?').unwrap().1;
    let approve = async || {
        let approved = app.send(form("/authorize", fields, Some(&ann))).await;
        let location = approved.header("location").to_string();
        let query = location.strip_prefix("dither://signed-in?").unwrap();
        let mut pairs = url::form_urlencoded::parse(query.as_bytes());
        pairs.next().unwrap().1.into_owned()
    };
    let redeem = async |code: &str, verifier: &str| {
        let body = json!({ "code": code, "verifier": verifier });
        app.write("POST", "/api/session/code", body, Some(""))
            .await
            .status
    };
    // Without the verifier; and the try spends the code.
    let code = approve().await;
    assert_eq!(redeem(&code, "a guess").await, StatusCode::UNAUTHORIZED);
    assert_eq!(redeem(&code, &verifier).await, StatusCode::UNAUTHORIZED);
    // After the account's password was reset.
    let code = approve().await;
    let id = app.state.db.account_named("ann").await.unwrap().unwrap().id;
    app.state.db.reset_password(id).await.unwrap();
    assert_eq!(redeem(&code, &verifier).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn only_a_request_of_the_apps_is_approved() {
    let app = app().await;
    let (elsewhere, _) = asked("https://evil.example/signed-in");
    let refused = app.get(&elsewhere).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    let fields = elsewhere.split_once('?').unwrap().1;
    let refused = app
        .send(form("/authorize", fields, Some(&app.cookie)))
        .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(app.get("/authorize").await.status, StatusCode::BAD_REQUEST);
    // Another site's form approves nothing.
    let (page, _) = asked("dither://signed-in");
    let fields = page.split_once('?').unwrap().1;
    let mut forged = form("/authorize", fields, Some(&app.cookie));
    forged
        .headers_mut()
        .insert("sec-fetch-site", "cross-site".parse().unwrap());
    assert_eq!(app.send(forged).await.status, StatusCode::FORBIDDEN);
}
