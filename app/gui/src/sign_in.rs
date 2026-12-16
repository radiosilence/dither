//! Signing in: a username and a password, on dither.win unless another
//! server is asked for. The password is sent once for a session token and
//! kept nowhere; the token is kept in `config.local.toml`, readable by this
//! account alone.

use koan_kit::app::input::TextContentType;
use koan_kit::app::*;
use koan_kit::components::{
    Button, ButtonKind, FieldState, FieldWidth, Form, FormRow, FormSection, InputEvent, Stack,
    Text, TextField, Toggle, bar_inset,
};
use koan_kit::theme::{Look, Space, Tone, TypeRole};

use crate::library::{Library, library};

/// The server signed in to unless another is asked for.
pub const DEFAULT_SERVER: &str = "https://dither.win";

pub struct SignInPage {
    library: Entity<Library>,
    /// Another server than [`DEFAULT_SERVER`], whose address is then asked.
    custom: bool,
    server: Entity<FieldState>,
    username: Entity<FieldState>,
    password: Entity<FieldState>,
    _watch: Vec<Subscription>,
}

impl SignInPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let kept = library.read(cx).config.settings.account.clone();
        // A server kept from before that isn't the default opens the
        // address, as it was left.
        let kept_server = kept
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
        let username = cx.new(|cx| {
            FieldState::new(window, cx)
                .placeholder("username")
                // For iOS to offer the account's saved password with it.
                .content(TextContentType::Username)
                .default_value(kept.map(|a| a.username).unwrap_or_default())
        });
        let password = cx.new(|cx| {
            FieldState::new(window, cx)
                .masked(true)
                .content(TextContentType::CurrentPassword)
        });
        let watch = vec![
            cx.subscribe(&server, submit),
            cx.subscribe(&username, submit),
            cx.subscribe(&password, submit),
            cx.observe(&library, |_, _, cx| cx.notify()),
        ];
        Self {
            library,
            custom,
            server,
            username,
            password,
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
        let username = self.username.read(cx).value().trim().to_string();
        let password = self.password.read(cx).value().to_string();
        if server.is_empty() || username.is_empty() || password.is_empty() {
            return;
        }
        self.library
            .update(cx, |lib, cx| lib.sign_in(server, username, password, cx));
    }
}

/// Return in any field signs in.
fn submit(
    page: &mut SignInPage,
    _: Entity<FieldState>,
    event: &InputEvent,
    cx: &mut Context<SignInPage>,
) {
    if let InputEvent::PressEnter { .. } = event {
        page.submit(cx);
    }
}

impl Render for SignInPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        let library = self.library.read(cx);
        let opening = library.opening;
        let problem = library.problem.clone();
        let ready = !self.server(cx).is_empty()
            && !self.username.read(cx).value().trim().is_empty()
            && !self.password.read(cx).value().is_empty();
        let mut account = FormSection::titled("sign in")
            .row(
                FormRow::new("username").control(
                    TextField::new(&self.username)
                        .label("username")
                        .width(FieldWidth::Name)
                        .disabled(opening),
                ),
            )
            .row(
                FormRow::new("password").control(
                    TextField::new(&self.password)
                        .label("password")
                        .width(FieldWidth::Name)
                        .disabled(opening),
                ),
            )
            .row(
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
        account = account.row(
            FormRow::new("").control(
                Button::new("sign-in", ButtonKind::Prominent)
                    .label(if opening { "signing in…" } else { "sign in" })
                    .disabled(opening || !ready)
                    .on_click(cx.listener(|page, _, _, cx| page.submit(cx))),
            ),
        );
        if problem.is_none() {
            account = account.footer(
                "the password is sent once for a session, which lasts thirty days; it is not kept here",
            );
        }
        let form = Form::new("sign-in-form").section(account);
        let head = Stack::column()
            .space(Space::S)
            .child(Text::new(TypeRole::Display).tone(Tone::Ink).child("dither"))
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
