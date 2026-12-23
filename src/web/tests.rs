//! The service over HTTP, as a browser, a crawler and the uploader see it.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use dither_effects::Effect;
use http_body_util::BodyExt;
use serde_json::json;
use tower::ServiceExt;

use super::fixture::*;
use super::paths;
use crate::auth::cookie::SESSION_COOKIE;
use crate::store::{self, Variant};

mod accounts;
mod album;
mod files;
mod live;
mod public;
mod sign;
mod upload;
mod video;

fn image_id(reply: &Reply) -> String {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()["image"]["id"].as_str().unwrap().to_string()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// A form's post from this origin, as a browser sends one.
fn form(uri: &str, body: &str, cookie: Option<&str>) -> Request<Body> {
    let mut req = Request::post(uri)
        .header(header::HOST, "app.test")
        .header("sec-fetch-site", "same-origin")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, format!("{SESSION_COOKIE}={c}"));
    }
    req.body(Body::from(body.to_string())).unwrap()
}

/// The invite link the accounts page answered with.
fn invite_link(reply: &Reply) -> (String, String) {
    let text = reply.text();
    let at = text.find("/join#invite=").expect("an invite link");
    let fragment = &text[at + "/join#".len()..];
    let fragment = &fragment[..fragment.find('"').unwrap()];
    let fragment = fragment.replace("&#38;", "&").replace("&amp;", "&");
    let mut invite = String::new();
    let mut username = String::new();
    for (k, v) in url::form_urlencoded::parse(fragment.as_bytes()) {
        match &*k {
            "invite" => invite = v.into_owned(),
            "username" => username = v.into_owned(),
            _ => {}
        }
    }
    (invite, username)
}

/// The album a move went to, from the link its flash leads to.
fn moved_to(reply: &Reply) -> String {
    let text = reply.text();
    let at = text.find("href=\"/albums/").expect("a link to the album") + "href=\"/albums/".len();
    text[at..at + 10].to_string()
}

/// The session a response's `Set-Cookie` opens.
fn opened(reply: &Reply) -> String {
    let set = reply.header("set-cookie");
    set.strip_prefix(&format!("{SESSION_COOKIE}="))
        .and_then(|rest| rest.split(';').next())
        .unwrap_or_else(|| panic!("no session cookie in {set:?}"))
        .to_string()
}
