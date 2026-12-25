//! Accounts, and an account's own page.

use super::*;

#[tokio::test]
async fn only_admins_reach_the_accounts_page() {
    let app = app().await;
    let ann = app.session("ann").await;
    assert_eq!(
        app.get_as("/accounts", &ann).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.submit(
            "/accounts",
            &[("newuser", "x"), ("newrole", "user")],
            Some(&ann)
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    let page = app.get("/accounts").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.text().contains("ann"));
}

#[tokio::test]
async fn a_deleted_account_takes_its_library_and_sessions() {
    let app = app().await;
    let bob = app.session("bob").await;
    let album = app
        .write("POST", "/api/albums", json!({}), Some(&bob))
        .await
        .json()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let id = app.state.db.account_named("bob").await.unwrap().unwrap().id;
    let gone = app
        .write("POST", &format!("/accounts/{id}/delete"), json!({}), None)
        .await;
    assert_eq!(gone.status, StatusCode::SEE_OTHER);
    assert_eq!(gone.header("location"), "/accounts");
    let albums = app.state.db.totals().await.unwrap().0;
    assert_eq!(albums, 0, "{album} went");
    assert_eq!(app.get_as("/", &bob).await.status, StatusCode::SEE_OTHER);
    // An admin does not delete themselves here.
    let dev = app.state.db.account_named("dev").await.unwrap().unwrap().id;
    let mine = app
        .write("POST", &format!("/accounts/{dev}/delete"), json!({}), None)
        .await;
    assert_eq!(mine.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(mine.text().contains("your own account"), "{}", mine.text());
    // Nor resets their own password, which would sign them out.
    let reset = app
        .write("POST", &format!("/accounts/{dev}/reset"), json!({}), None)
        .await;
    assert!(
        reset.text().contains("your own account"),
        "{}",
        reset.text()
    );
    assert_eq!(app.get("/").await.status, StatusCode::OK);
    assert!(app.state.db.account_named("dev").await.unwrap().is_some());
}

#[tokio::test]
async fn an_account_changes_its_own_password_and_signs_out_elsewhere() {
    let app = app().await;
    let here = app.session("ann").await;
    let elsewhere = app.session("ann").await;
    let page = app.get_as("/account", &here).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.text().contains("ann"));
    let change = |current: &'static str, password: &'static str, confirm: &'static str| {
        [
            ("current", current),
            ("password", password),
            ("confirm", confirm),
        ]
    };
    let wrong = app
        .submit(
            "/account/password",
            &change("not it", "a new password", "a new password"),
            Some(&here),
        )
        .await;
    assert!(wrong.text().contains("The current password is wrong."));
    let mismatch = app
        .submit(
            "/account/password",
            &change("a test password", "a new password", "another one"),
            Some(&here),
        )
        .await;
    assert!(mismatch.text().contains("match"));
    let short = app
        .submit(
            "/account/password",
            &change("a test password", "short", "short"),
            Some(&here),
        )
        .await;
    assert!(short.text().contains("at least 8"));
    // Nothing refused ended a session.
    assert_eq!(app.get_as("/", &here).await.status, StatusCode::OK);
    // A reset made meanwhile wins: the session that asked is gone.
    let bob = app.session("bob").await;
    let bob_id = app.state.db.account_named("bob").await.unwrap().unwrap().id;
    let checked = app
        .state
        .db
        .account_named("bob")
        .await
        .unwrap()
        .unwrap()
        .password_hash;
    app.state.db.reset_password(bob_id).await.unwrap();
    assert!(matches!(
        app.state
            .db
            .change_password(
                bob_id,
                &checked,
                &bob,
                "a new password",
                std::time::Duration::from_secs(60)
            )
            .await,
        Err(koan_auth::accounts::AccountError::NoSuchUser(_))
    ));

    let changed = app
        .submit(
            "/account/password",
            &change("a test password", "a new password", "a new password"),
            Some(&here),
        )
        .await;
    assert!(changed.text().contains("Your password is changed"));
    // This browser stays signed in with a new session; the others end.
    let renewed = opened(&changed);
    assert_eq!(app.get_as("/", &renewed).await.status, StatusCode::OK);
    assert_eq!(app.get_as("/", &here).await.status, StatusCode::SEE_OTHER);
    assert_eq!(
        app.get_as("/", &elsewhere).await.status,
        StatusCode::SEE_OTHER
    );
    let signed_in = app
        .send(form(
            "/login",
            "username=ann&password=a+new+password&next=%2F",
            None,
        ))
        .await;
    assert_eq!(signed_in.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_readonly_account_still_changes_its_own_password() {
    let app = app().await;
    let ann = app.session("ann").await;
    let id = app.state.db.account_named("ann").await.unwrap().unwrap().id;
    app.submit(
        &format!("/accounts/{id}/role"),
        &[("role", "readonly")],
        None,
    )
    .await;
    let changed = app
        .submit(
            "/account/password",
            &[
                ("current", "a test password"),
                ("password", "a new password"),
                ("confirm", "a new password"),
            ],
            Some(&ann),
        )
        .await;
    assert!(
        changed.text().contains("Your password is changed"),
        "{}",
        changed.text()
    );
    let renewed = opened(&changed);
    let write = app
        .write("POST", "/api/albums", json!({}), Some(&renewed))
        .await;
    assert_eq!(write.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_readonly_account_sees_and_changes_nothing() {
    let app = app().await;
    let ann = app.session("ann").await;
    let id = app.state.db.account_named("ann").await.unwrap().unwrap().id;
    let changed = app
        .submit(
            &format!("/accounts/{id}/role"),
            &[("role", "readonly")],
            None,
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK);
    assert_eq!(app.get_as("/", &ann).await.status, StatusCode::OK);
    let write = app
        .write("POST", "/api/albums", json!({}), Some(&ann))
        .await;
    assert_eq!(write.status, StatusCode::FORBIDDEN);
    let made = app.submit("/albums", &[], Some(&ann)).await;
    assert_eq!(made.status, StatusCode::FORBIDDEN);
}
