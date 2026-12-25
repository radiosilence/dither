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
