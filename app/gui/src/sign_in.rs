//! Signing in: a button that opens the server's own page in the browser
//! ([`crate::browser`]), on dither.win unless another server is asked for.
//! The app sees no password; the session's token is kept in
//! `config.local.toml`, readable by this account alone.

use koan_kit::app::*;
use koan_kit::components::{
    Button, ButtonKind, FieldState, FieldWidth, Form, FormRow, FormSection, InputEvent, Stack,
    Text, TextField, Toggle, bar_inset,
};
use koan_kit::theme::{Look, Space, Tone, TypeRole};

use crate::library::{Library, library};

/// The server signed in to unless another is asked for.
pub const DEFAULT_SERVER: &str = "https://dither.win";

/// The iOS sheet covers the app and has its own way out.
const CANCELS: bool = cfg!(not(target_os = "ios"));

pub struct SignInPage {
    library: Entity<Library>,
    /// Another server than [`DEFAULT_SERVER`], whose address is then asked.
    custom: bool,
    server: Entity<FieldState>,
    _watch: Vec<Subscription>,
}

impl SignInPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        // A server kept from before that isn't the default opens the
        // address, as it was left.
        let kept_server = library
            .read(cx)
            .config
            .settings
            .account
            .as_ref()
            .map(|a| a.server.trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty() && s != DEFAULT_SERVER);
        let custom = kept_server.is_some();
        let server = cx.new(|cx| {
            FieldState::new(window, cx)
                .placeholder("https://dither.example")
                .url()
                .default_value(kept_server.unwrap_or_default())
        });
        let watch = vec![
            cx.subscribe(&server, |page, _, event, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    page.submit(cx);
                }
            }),
            cx.observe(&library, |_, _, cx| cx.notify()),
        ];
        Self {
            library,
            custom,
            server,
            _watch: watch,
        }
    }

    /// The server to sign in to: the address typed, or the default.
    fn server(&self, cx: &App) -> String {
        if self.custom {
            self.server.read(cx).value().trim().to_string()
        } else {
            DEFAULT_SERVER.to_string()
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let server = self.server(cx);
        if server.is_empty() || self.library.read(cx).opening {
            return;
        }
        self.library.update(cx, |lib, cx| lib.sign_in(server, cx));
    }
}

impl Render for SignInPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        let library = self.library.read(cx);
        let opening = library.opening;
        let asking = library.asking();
        let problem = library.problem.clone();
        let ready = !self.server(cx).is_empty();
        let mut account = FormSection::titled("sign in").row(
            Toggle::new("custom-server", "another server", self.custom).on_change(cx.listener(
                |page, on: &bool, _, cx| {
                    page.custom = *on;
                    cx.notify();
                },
            )),
        );
        if self.custom {
            account = account.row(
                FormRow::new("server").control(
                    TextField::new(&self.server)
                        .label("server")
                        .width(FieldWidth::Fill)
                        .disabled(opening),
                ),
            );
        }
        let cancel = (CANCELS && asking).then(|| {
            Button::new("stop-signing-in", ButtonKind::Bordered)
                .label("cancel")
                .on_click(cx.listener(|page, _, _, cx| {
                    page.library.update(cx, |lib, cx| lib.stop_signing_in(cx))
                }))
        });
        account = account.row(
            FormRow::new("").control(
                Stack::row()
                    .space(Space::S)
                    .items_center()
                    .children(cancel)
                    .child(
                        Button::new("sign-in", ButtonKind::Prominent)
                            .label(match (asking, opening) {
                                (true, _) => "waiting for the browser…",
                                (false, true) => "signing in…",
                                (false, false) => "sign in",
                            })
                            .disabled(opening || !ready)
                            .on_click(cx.listener(|page, _, _, cx| page.submit(cx))),
                    ),
            ),
        );
        if problem.is_none() {
            account = account.footer("opens the server's sign-in page in the browser");
        }
        let form = Form::new("sign-in-form").section(account);
        let head = Stack::column()
            .space(Space::S)
            .child(Text::new(TypeRole::Display).tone(Tone::Ink).child("dïther"))
            .child(
                Text::new(TypeRole::Body)
                    .tone(Tone::Muted)
                    .child("your albums, sent from here"),
            )
            .children(problem.map(|p| Text::new(TypeRole::Body).tone(Tone::Bad).child(p)));
        div()
            .size_full()
            .flex()
            .flex_col()
            .pt(bar_inset(window, cx))
            .child(
                div()
                    .px(look.space(Space::Xl))
                    .pt(look.space(Space::Xl))
                    .child(head),
            )
            .child(div().flex_1().min_h_0().child(form.build(&look)))
    }
}
