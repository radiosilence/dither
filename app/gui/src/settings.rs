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
}

impl SettingsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let watch = cx.observe(&library, |_, _, cx| cx.notify());
        Self {
            library,
            _watch: watch,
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
        let tools = match &lib.tools {
            None => "looking for ffmpeg…".to_string(),
            Some(Ok(tools)) => format!("ffmpeg at {}", tools.ffmpeg.display()),
            Some(Err(why)) => format!("videos are sent as they are: {why}"),
        };
        let here = FormSection::titled("encoding here")
            .row(
                FormRow::new("videos").control(
                    Toggle::new(
                        "convert-videos",
                        "convert videos on this computer before sending",
                        encoding.convert_videos,
                    )
                        .on_change(|on, _, cx| set(cx, |e| e.convert_videos = *on)),
                ),
            )
            .row(
                FormRow::new("as recorded").control(
                    Toggle::new("keep-as-recorded", "keep videos as recorded", encoding.keep_as_recorded)
                        .on_change(|on, _, cx| set(cx, |e| e.keep_as_recorded = *on)),
                ),
            )
            .row(FormRow::new("ffmpeg").value(tools))
            .footer(
                "a video is made here into what the server would make of it, so the server only checks it; \
                 one it can already play is sent as it is. otherwise videos are sent as they are and the server \
                 converts them. kept as recorded, it is sent untouched and the server keeps it so. heic and avif \
                 are always made jpegs here, since the server doesn't take them",
            );
        let about = FormSection::titled("about")
            .row(FormRow::new("app").value(format!("dither {}", env!("CARGO_PKG_VERSION"))));
        Form::new("settings")
            .section(account)
            .section(here)
            .section(about)
            .build(&look)
    }
}
