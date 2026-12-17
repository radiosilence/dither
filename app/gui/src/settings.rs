//! Settings: the account signed in to, and what is done to files here
//! before they are sent.

use dither_client::config::Encoding;
use koan_kit::app::*;
use koan_kit::components::{Button, ButtonKind, Form, FormRow, FormSection, Toggle};
use koan_kit::theme::Look;

use crate::library::{Library, library};

pub struct SettingsPage {
    library: Entity<Library>,
    _watch: Subscription,
    /// A new version arriving, so its progress is redrawn.
    _fetch: Option<Subscription>,
}

impl SettingsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let watch = cx.observe(&library, |_, _, cx| cx.notify());
        #[cfg(not(target_os = "ios"))]
        let fetch =
            koan_kit::update::fetch(cx).map(|fetch| cx.observe(&fetch, |_, _, cx| cx.notify()));
        #[cfg(target_os = "ios")]
        let fetch = None;
        Self {
            library,
            _watch: watch,
            _fetch: fetch,
        }
    }
}

fn set(cx: &mut App, change: impl FnOnce(&mut Encoding)) {
    let lib = library(cx);
    let mut encoding = lib.read(cx).config.settings.encoding.clone();
    change(&mut encoding);
    lib.update(cx, |lib, cx| lib.set_encoding(encoding, cx));
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        let lib = self.library.read(cx);
        let encoding = lib.config.settings.encoding.clone();
        let mut account = FormSection::titled("account");
        if let Some(session) = &lib.session {
            account = account
                .row(
                    FormRow::new("server").value(
                        session
                            .client
                            .server()
                            .as_str()
                            .trim_end_matches('/')
                            .to_string(),
                    ),
                )
                .row(FormRow::new("signed in as").value(format!(
                    "{} · {}",
                    session.me.account.username, session.me.account.role
                )))
                .row(FormRow::new("server version").value(session.me.version.clone()));
        }
        account = account.row(
            FormRow::new("").control(
                Button::new("sign-out", ButtonKind::Bordered)
                    .label("sign out")
                    .on_click(|_, _, cx| library(cx).update(cx, |lib, cx| lib.sign_out(cx))),
            ),
        );
        let here = encoding_section(&encoding, lib.tools.as_ref());
        let about = FormSection::titled("about")
            .row(FormRow::new("app").value(format!("dïther {}", crate::VERSION)));
        #[cfg(not(target_os = "ios"))]
        let updates = crate::updates::section(&lib.config.settings.updates, &look, cx);
        #[cfg(target_os = "ios")]
        let updates: Option<AnyElement> = None;
        Form::new("settings")
            .section(account)
            .section(here)
            .sections(updates)
            .section(about)
            .build(&look)
            .under_bar()
    }
}

/// What this device does to what it sends. A phone runs no ffmpeg: there,
/// Photos hands over its compatible copies unless videos are kept as
/// recorded (`photos`).
fn encoding_section(
    encoding: &dither_client::config::Encoding,
    tools: Option<&Result<dither_client::encode::Tools, String>>,
) -> FormSection {
    // A toggle is a row of its own, its words its only label, as kōan's
    // Settings has them: a row's label beside it said the same thing twice
    // and pushed the box off a narrow window.
    let as_recorded = Toggle::new(
        "keep-as-recorded",
        "keep videos as recorded",
        encoding.keep_as_recorded,
    )
    .on_change(|on, _, cx| set(cx, |e| e.keep_as_recorded = *on));
    if cfg!(target_os = "ios") {
        let _ = tools;
        return FormSection::titled("videos").row(as_recorded).footer(
            "photos hands over a heic photo as a jpeg and a video as h.264, which the server only checks. \
             kept as recorded, the originals are sent and the server keeps a video as it is when it \
             can, telling you when it had to convert one. a heic is made a jpeg here, since the server \
             doesn't take them",
        );
    }
    let tools = match tools {
        None => "looking for ffmpeg…".to_string(),
        Some(Ok(tools)) => tools.ffmpeg.display().to_string(),
        Some(Err(why)) => format!("videos are sent as they are: {why}"),
    };
    FormSection::titled("encoding here")
        .row(
            Toggle::new(
                "convert-videos",
                "convert videos on this computer before sending",
                encoding.convert_videos,
            )
            .on_change(|on, _, cx| set(cx, |e| e.convert_videos = *on)),
        )
        .row(as_recorded)
        .row(FormRow::new("ffmpeg").value(tools))
        .footer(
            "converting here makes a video what the server would make of it, so the server only checks \
             it; one it can already play is sent as it is. otherwise videos are sent as they are and the \
             server converts them. kept as recorded, a video is sent untouched and the server keeps it \
             so when it can, telling you when it had to convert it. heic and avif are always made jpegs \
             here, since the server doesn't take them",
        )
}
