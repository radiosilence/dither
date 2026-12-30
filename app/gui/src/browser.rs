//! Signing in through the browser (`dither_client::authorize`): the default
//! one on a desktop, which answers on a loopback port, and on iOS the
//! system's sheet over the app, which answers with the app's URL.

use dither_client::api::Me;
use dither_client::authorize::Attempt;
use dither_client::{Client, Error, Stop};
use koan_kit::app::AsyncApp;

use crate::work::blocking;

/// A session just opened: its client, what the server says of it, and the
/// account's name.
pub struct Signed {
    pub client: Client,
    pub me: Me,
    pub username: String,
}

/// Has someone approve the app in the browser and signs it in: `None` when
/// they put it away instead, there or with `stop`.
pub async fn sign_in(
    client: Client,
    stop: &Stop,
    cx: &mut AsyncApp,
) -> Result<Option<Signed>, String> {
    let asked = blocking(move || {
        let way = platform::Way::open()?;
        let attempt = Attempt::new(way.to());
        let page = client.authorize(&attempt).map_err(|e| e.to_string())?;
        Ok::<_, String>((client, way, attempt, page))
    });
    let (mut client, way, attempt, page) = asked.await.ok_or(BROKE)??;
    if stop.stopped() {
        return Ok(None);
    }
    let Some((attempt, code)) = way.code(page.as_str(), attempt, stop, cx).await? else {
        return Ok(None);
    };
    let signed = blocking(move || {
        let signed = client.redeem(&attempt, &code)?;
        let me = match client.me() {
            Ok(me) => me,
            // Nothing keeps the session, so it is not left open there. Not
            // waited for: the server may be what stopped answering.
            Err(e) => {
                std::thread::spawn(move || client.sign_out().ok());
                return Err(e);
            }
        };
        Ok::<_, Error>(Signed {
            client,
            me,
            username: signed.account.username,
        })
    });
    signed
        .await
        .ok_or(BROKE)?
        .map(Some)
        .map_err(|e| e.to_string())
}

const BROKE: &str = "signing in failed here";

#[cfg(not(target_os = "ios"))]
mod platform {
    use dither_client::authorize::Loopback;

    use super::*;

    pub struct Way(Loopback);

    impl Way {
        pub fn open() -> Result<Self, String> {
            Loopback::open()
                .map(Self)
                .map_err(|e| format!("the browser has no way back to the app: {e}"))
        }

        pub fn to(&self) -> String {
            self.0.to()
        }

        pub async fn code(
            self,
            page: &str,
            attempt: Attempt,
            stop: &Stop,
            cx: &mut AsyncApp,
        ) -> Result<Option<(Attempt, String)>, String> {
            cx.update(|cx| cx.open_url(page));
            let stop = stop.clone();
            let answered = blocking(move || {
                let code = self.0.code(&attempt, &stop)?;
                Some((attempt, code))
            })
            .await
            .ok_or(BROKE)?;
            if answered.is_some() {
                cx.update(|cx| cx.activate(true));
            }
            Ok(answered)
        }
    }
}

#[cfg(target_os = "ios")]
mod platform {
    use std::ffi::{CStr, CString, c_char};
    use std::sync::Mutex;

    use dither_client::authorize::APP;
    use futures::channel::oneshot;

    use super::*;

    /// What the sheet answered: the address it was sent back to, `None` when
    /// it was put away, or an error when it could not be shown.
    type Answer = Result<Option<String>, String>;

    /// The sign-in waiting on the sheet.
    static WAITING: Mutex<Option<oneshot::Sender<Answer>>> = Mutex::new(None);

    unsafe extern "C" {
        /// Shows `page` in the system's sign-in sheet, over the app. It
        /// answers through `dither_signed_in`.
        fn dither_sign_in(page: *const c_char);
    }

    pub struct Way;

    impl Way {
        pub fn open() -> Result<Self, String> {
            Ok(Self)
        }

        pub fn to(&self) -> String {
            APP.to_string()
        }

        pub async fn code(
            self,
            page: &str,
            attempt: Attempt,
            _: &Stop,
            cx: &mut AsyncApp,
        ) -> Result<Option<(Attempt, String)>, String> {
            let page = CString::new(page).map_err(|e| e.to_string())?;
            let (tx, answer) = oneshot::channel();
            *WAITING.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
            // SAFETY: defined by the app's Swift, which copies the string and
            // is called on the main thread, where `update` runs.
            cx.update(|_| unsafe { dither_sign_in(page.as_ptr()) });
            let answered = answer.await.map_err(|_| BROKE)??;
            let code = answered.and_then(|address| attempt.code(&address));
            Ok(code.map(|code| (attempt, code)))
        }
    }

    /// The sheet's answer: the address it was sent back to or, with none, why
    /// it could not be shown; neither when it was put away.
    #[unsafe(no_mangle)]
    pub extern "C" fn dither_signed_in(address: *const c_char, problem: *const c_char) {
        let said = |s: *const c_char| {
            // SAFETY: the Swift passes null or a NUL-terminated string that
            // lives for the call.
            (!s.is_null()).then(|| unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned())
        };
        let waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(waiting) = waiting {
            let _ = waiting.send(match said(problem) {
                Some(problem) => Err(problem),
                None => Ok(said(address)),
            });
        }
    }
}
