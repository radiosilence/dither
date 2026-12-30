//! Signing in through the browser, at the server's `/authorize`
//! (`web::authorize` there). The app never sees a password: whoever approves
//! it on that page is sent back here with a code, which only the [`Attempt`]
//! that asked can trade for a session ([`Client::redeem`](crate::Client::redeem)).
//!
//! A phone comes back by the app's URL scheme ([`APP`]), a desktop by a port
//! of its own loopback address ([`Loopback`]).

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest as _, Sha256};
use url::Url;

use crate::Stop;

/// Where the page sends a phone's app back to: its URL scheme.
pub const APP: &str = "dither://signed-in";
/// The path a desktop's app listens at.
const PATH: &str = "/signed-in";
/// How long a connection has to say all it wants. Browsers open some they
/// send nothing on, and the answer may be waiting behind one.
const PATIENCE: Duration = Duration::from_secs(1);
/// The most of a request that is read: its headers may carry the cookies of
/// everything else on this address.
const HEAD_MAX: usize = 64 << 10;

/// One try at signing in: what the page is asked, and the secret that makes
/// its answer this app's.
pub struct Attempt {
    verifier: String,
    state: String,
    to: String,
}

/// 32 random bytes, in base64url.
fn secret() -> String {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).expect("the system gives random bytes");
    URL_SAFE_NO_PAD.encode(bytes)
}

impl Attempt {
    /// A try whose answer is sent to `to`: [`APP`], or [`Loopback::to`].
    pub fn new(to: impl Into<String>) -> Self {
        Self {
            verifier: secret(),
            state: secret(),
            to: to.into(),
        }
    }

    pub(crate) fn verifier(&self) -> &str {
        &self.verifier
    }

    /// What the page is asked, as its address's query.
    pub(crate) fn asks(&self, page: &mut Url) {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(self.verifier.as_bytes()));
        page.query_pairs_mut()
            .append_pair("challenge", &challenge)
            .append_pair("state", &self.state)
            .append_pair("to", &self.to);
    }

    /// The code in `answer`, the address the browser was sent back to, when
    /// it answers this try.
    pub fn code(&self, answer: &str) -> Option<String> {
        let query = answer.strip_prefix(&self.to)?.strip_prefix('?')?;
        let said = |name: &str| {
            url::form_urlencoded::parse(query.as_bytes())
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        };
        let code = said("code").filter(|code| !code.is_empty())?;
        (said("state")? == self.state).then_some(code)
    }
}

/// A port of this computer's loopback address, open for one answer.
pub struct Loopback {
    listener: TcpListener,
    at: SocketAddr,
}

impl Loopback {
    pub fn open() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let at = listener.local_addr()?;
        Ok(Self { listener, at })
    }

    /// Where the page sends its answer.
    pub fn to(&self) -> String {
        format!("http://{}{PATH}", self.at)
    }

    /// Waits for `attempt`'s answer and gives its code, or `None` once
    /// stopped. Anything else that asks is told there is nothing here, and a
    /// connection that asks nothing is closed without a word, so that a browser
    /// that opened it ahead of need asks again on another.
    pub fn code(self, attempt: &Attempt, stop: &Stop) -> Option<String> {
        let at = self.at;
        // A connection is what wakes a thread that is accepting them. Made on
        // a thread of its own, since what stops this may be the window.
        let _wake = stop.on_stop(move || {
            std::thread::spawn(move || TcpStream::connect_timeout(&at, PATIENCE));
        });
        for stream in self.listener.incoming() {
            if stop.stopped() {
                return None;
            }
            let Ok(mut stream) = stream else {
                // Out of files, say: tried again shortly.
                if stop.wait(PATIENCE) {
                    return None;
                }
                continue;
            };
            let Some(target) = asked(&mut stream) else {
                continue;
            };
            let code = attempt.code(&format!("http://{at}{target}"));
            let _ = stream.write_all(page(code.is_some()).as_bytes());
            if code.is_some() {
                return code;
            }
        }
        None
    }
}

/// What a request's first line asks for, once its head has been read.
fn asked(stream: &mut TcpStream) -> Option<String> {
    let until = Instant::now() + PATIENCE;
    stream.set_write_timeout(Some(PATIENCE)).ok()?;
    let mut head = Vec::new();
    let mut buf = [0; 4096];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let left = until.checked_duration_since(Instant::now())?;
        // No time left would be read as no limit.
        stream
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        let n = stream.read(&mut buf).ok().filter(|n| *n > 0)?;
        head.extend_from_slice(&buf[..n]);
        if head.len() > HEAD_MAX {
            return None;
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut line = head.lines().next()?.split(' ');
    (line.next()? == "GET").then(|| line.next().map(str::to_string))?
}

/// What the browser shows once the app has its answer, or for any other
/// address here.
fn page(answered: bool) -> String {
    let (status, says) = if answered {
        ("200 OK", "Go back to dïther. This page can be closed.")
    } else {
        ("404 Not Found", "There is nothing here.")
    };
    let body = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\"><title>dïther</title>\
         <style>:root{{color-scheme:light dark}}body{{font:1rem ui-monospace,monospace;margin:2rem}}</style>\
         <p>{says}</p></html>"
    );
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(at: &str, target: &str) -> String {
        let mut stream = TcpStream::connect(at).unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\nHost: {at}\r\n\r\n").unwrap();
        let mut said = String::new();
        stream.read_to_string(&mut said).unwrap();
        said
    }

    #[test]
    fn a_code_is_taken_only_from_the_answer_to_this_try() {
        let attempt = Attempt::new(APP);
        let state = &attempt.state;
        let code = |answer: String| attempt.code(&answer);
        assert_eq!(
            code(format!("{APP}?code=a%2Bb&state={state}")).as_deref(),
            Some("a+b")
        );
        assert_eq!(code(format!("{APP}?code=ab&state=another")), None);
        assert_eq!(code(format!("{APP}?code=ab")), None);
        assert_eq!(code(format!("{APP}?state={state}")), None);
        assert_eq!(code(format!("{APP}?code=&state={state}")), None);
        assert_eq!(
            code(format!("dither://shared/x?code=ab&state={state}")),
            None
        );
    }

    #[test]
    fn the_page_is_asked_with_the_secrets_hash_and_not_the_secret() {
        let attempt = Attempt::new(APP);
        let mut page = Url::parse("https://pics.example/authorize").unwrap();
        attempt.asks(&mut page);
        assert!(!page.as_str().contains(&attempt.verifier));
        let asked: Vec<(String, String)> = page.query_pairs().into_owned().collect();
        let names: Vec<&str> = asked.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["challenge", "state", "to"]);
        // The server takes a challenge of just this length.
        assert_eq!(asked[0].1.len(), 43);
        assert_eq!(asked[2].1, APP);
        assert_ne!(attempt.verifier, Attempt::new(APP).verifier);
    }

    #[test]
    fn the_browsers_answer_is_waited_for_past_everything_else() {
        let loopback = Loopback::open().unwrap();
        let (at, attempt) = (loopback.at.to_string(), Attempt::new(loopback.to()));
        let right = format!("{PATH}?code=abc&state={}", attempt.state);
        let waiting = std::thread::spawn(move || loopback.code(&attempt, &Stop::new()));
        // Opened ahead of need and never spoken on, as browsers do.
        let mut silent = TcpStream::connect(&at).unwrap();
        assert!(get(&at, "/favicon.ico").starts_with("HTTP/1.1 404"));
        assert!(get(&at, &format!("{PATH}?code=x&state=y")).starts_with("HTTP/1.1 404"));
        assert!(get(&at, &right).starts_with("HTTP/1.1 200"));
        assert_eq!(waiting.join().unwrap().as_deref(), Some("abc"));
        let mut said = Vec::new();
        silent.read_to_end(&mut said).unwrap();
        assert!(said.is_empty());
    }

    #[test]
    fn a_connection_that_dawdles_does_not_hold_up_the_answer() {
        let loopback = Loopback::open().unwrap();
        let (at, attempt) = (loopback.at.to_string(), Attempt::new(loopback.to()));
        let right = format!("{PATH}?code=abc&state={}", attempt.state);
        let waiting = std::thread::spawn(move || loopback.code(&attempt, &Stop::new()));
        let mut slow = TcpStream::connect(&at).unwrap();
        let dawdling = std::thread::spawn(move || {
            // A byte at a time, each well within the limit, until let go.
            let mut sent = 0;
            while slow.write_all(b"G").is_ok() && sent < 100 {
                sent += 1;
                std::thread::sleep(PATIENCE / 10);
            }
            sent
        });
        assert!(get(&at, &right).starts_with("HTTP/1.1 200"));
        assert_eq!(waiting.join().unwrap().as_deref(), Some("abc"));
        assert!(dawdling.join().unwrap() < 100);
    }

    #[test]
    fn putting_it_away_ends_the_wait() {
        let loopback = Loopback::open().unwrap();
        let attempt = Attempt::new(loopback.to());
        let stop = Stop::new();
        let waiting = {
            let stop = stop.clone();
            std::thread::spawn(move || loopback.code(&attempt, &stop))
        };
        stop.stop();
        assert_eq!(waiting.join().unwrap(), None);
    }
}
