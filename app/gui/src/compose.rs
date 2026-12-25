//! The compose screen: what another app shared to dither, being sent while
//! the person says what it is. A new album (the default), titled, with a
//! caption for one picture or video or a description for several; or one
//! of their albums, with a caption for one. Each thing shows as it arrives,
//! with its upload's progress, and can be taken out; "post" says what it is
//! and "discard" puts it all away. The sending, posting and putting away are
//! `crate::shared`'s.

use dither_client::api::{Photo, Status};
use dither_client::upload::human;
use koan_kit::app::*;
use koan_kit::components::choice::{self, Item as Choice, Trigger};
use koan_kit::components::sheet::{self, Confirm};
use koan_kit::components::{
    Banner, Button, ButtonKind, Cover, CoverArt, EmptyState, FieldState, FieldWidth, Form, FormRow,
    FormSection, Segmented, Spinner, Stack, Text, TextArea, TextField, form_buttons,
};
use koan_kit::theme::{Icon, Look, Space, Tone, TypeRole};

use crate::albums::{art, count, title};
use crate::library::{Library, library};
use crate::pictures::pictures;
use crate::sending;
use crate::shared::{self, Intent, Share, Shares, shares};
use crate::shell::{Route, back, step};

pub struct ComposePage {
    /// The share's name: its folder's, which the extension named it by.
    name: String,
    library: Entity<Library>,
    shares: Entity<Shares>,
    title: Option<Entity<FieldState>>,
    caption: Option<Entity<FieldState>>,
    /// Into one of the account's albums rather than a new one.
    existing: bool,
    /// The album chosen, when into one of theirs.
    chosen: Option<String>,
    _watch: Vec<Subscription>,
}

/// What a share holds now: the pictures and videos in its album, and the
/// uploads not there yet.
struct Holding {
    photos: Vec<Photo>,
    sending: usize,
}

impl Holding {
    fn count(&self) -> usize {
        self.photos.len() + self.sending
    }
}

impl ComposePage {
    pub fn new(name: String, cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let shares = shares(cx);
        let watch = vec![
            cx.observe(&library, |_, _, cx| cx.notify()),
            cx.observe(&shares, |_, _, cx| cx.notify()),
            cx.observe(&pictures(cx), |_, _, cx| cx.notify()),
        ];
        shares.update(cx, |s, _| s.shown(&name));
        let album = shares
            .read(cx)
            .get(&name)
            .and_then(|s| s.album.clone())
            .map(|a| a.id);
        library.update(cx, |lib, cx| {
            lib.read_albums(cx);
            if let Some(id) = album {
                lib.read_album(&format!("/api/albums/{id}"), cx);
            }
        });
        Self {
            name,
            library,
            shares,
            title: None,
            caption: None,
            existing: false,
            chosen: None,
            _watch: watch,
        }
    }

    /// The title's and the caption's fields, made once there is a window.
    fn fields(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<FieldState>, Entity<FieldState>) {
        let title = self
            .title
            .get_or_insert_with(|| cx.new(|cx| FieldState::new(window, cx).placeholder("untitled")))
            .clone();
        let caption = self
            .caption
            .get_or_insert_with(|| {
                // Markdown, so several lines: Return makes a new line.
                cx.new(|cx| FieldState::new(window, cx).rows(4).placeholder("markdown"))
            })
            .clone();
        (title, caption)
    }

    fn holding(&self, share: &Share, cx: &App) -> Holding {
        let lib = self.library.read(cx);
        let photos = share
            .album
            .as_ref()
            .and_then(|a| lib.details.get(&a.id))
            .map(|d| d.photos.clone())
            .unwrap_or_default();
        let sending =
            shared::still_sending(share, &lib.sending, |id| photos.iter().any(|i| i.id == id));
        Holding { photos, sending }
    }

    fn post(&mut self, cx: &mut Context<Self>) {
        let Some(share) = self.shares.read(cx).get(&self.name).cloned() else {
            return;
        };
        let Some(album) = share.album.clone() else {
            return;
        };
        let n = self.holding(&share, cx).count();
        let words = |field: &Option<Entity<FieldState>>| {
            field
                .as_ref()
                .map(|f| f.read(cx).value().trim().to_string())
                .unwrap_or_default()
        };
        let (title, caption) = (words(&self.title), words(&self.caption));
        let one = |words: &String| if n == 1 { words.clone() } else { String::new() };
        let intent = if self.existing {
            let Some(id) = self.chosen.clone() else {
                return;
            };
            Intent::Album {
                id,
                caption: one(&caption),
            }
        } else {
            Intent::New {
                title,
                description: if n > 1 {
                    caption.clone()
                } else {
                    String::new()
                },
                caption: one(&caption),
            }
        };
        let new = !self.existing;
        shared::post(&self.name, intent, cx);
        // A new album is the place posted to, shown while what is left is
        // sent; into one of theirs, this shows until everything is there to
        // move.
        if new {
            cx.defer(move |cx| step(Route::Album(album.id), cx));
        }
    }

    fn discard(&self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.clone();
        sheet::confirm(
            Confirm {
                title: "discard this post?".into(),
                verb: "discard".into(),
                destructive: true,
                lines: vec!["what was sent goes to the trash, and the rest isn't sent".into()],
                note: None,
            },
            window,
            cx,
            move |cx| {
                shared::discard(&name, cx);
                back(cx);
            },
        );
    }

    /// One picture or video already in the album, with its way out.
    fn image_row(
        &self,
        image: &Photo,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let side = look.spaced(56.0);
        let art = match image.status {
            Status::Ready => art(image.thumb.as_deref(), side, true, window, cx).cover,
            Status::Failed => CoverArt::Missing,
            _ => CoverArt::Loading,
        };
        let state = match image.status {
            Status::Ready => human(image.bytes),
            Status::Failed => "it couldn't be made".into(),
            _ => "sent: the server is making it".into(),
        };
        let id = image.id.clone();
        let album = self
            .shares
            .read(cx)
            .get(&self.name)
            .and_then(|s| s.album.clone())
            .map(|a| a.id);
        div()
            .flex()
            .items_center()
            .gap(look.space(Space::M))
            .child(Cover::new(art, side))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        Text::new(TypeRole::Control)
                            .tone(Tone::Ink)
                            .truncate()
                            .child(image.name.clone()),
                    )
                    .child(Text::new(TypeRole::Meta).tone(Tone::Muted).child(state)),
            )
            .child(
                Button::icon_only(
                    SharedString::from(format!("take-out-{id}")),
                    Icon::Remove,
                    "take it out",
                )
                .on_click(cx.listener(move |page, _, _, cx| {
                    let uploads = page.library.read(cx).sending.clone();
                    let name = page.name.clone();
                    page.shares.update(cx, |s, cx| {
                        s.take_out(&name, &id, &uploads);
                        cx.notify();
                    });
                    let Some(album) = album.clone() else { return };
                    page.library
                        .update(cx, |lib, cx| lib.take_back(&album, id.clone(), cx));
                })),
            )
            .into_any_element()
    }

    /// Where it goes: a new album and its title, or the album chosen.
    fn destination(
        &self,
        title_field: &Entity<FieldState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FormSection {
        let page = cx.entity().downgrade();
        let mut section = FormSection::titled("post to").row(
            Segmented::new(
                "compose-into",
                ["a new album", "an album of yours"],
                usize::from(self.existing),
            )
            .named("post to")
            .on_change(move |at, _, cx| {
                let existing = *at == 1;
                page.update(cx, |page, cx| {
                    page.existing = existing;
                    cx.notify();
                })
                .ok();
            }),
        );
        if !self.existing {
            return section.row(
                FormRow::new("title").control(
                    TextField::new(title_field)
                        .label("title")
                        .width(FieldWidth::Fill),
                ),
            );
        }
        let shares = self.shares.read(cx);
        let lib = self.library.read(cx);
        let albums: Vec<(String, String)> = lib
            .albums
            .as_ref()
            .map(|a| {
                a.albums
                    .iter()
                    .filter(|a| !shares.holds(&a.id))
                    .map(|a| (a.id.clone(), title(a)))
                    .collect()
            })
            .unwrap_or_default();
        if lib.albums.is_none() {
            return section.row(
                Stack::row()
                    .space(Space::S)
                    .items_center()
                    .child(Spinner::new(look_side(window, cx)))
                    .child(
                        Text::new(TypeRole::Control)
                            .tone(Tone::Muted)
                            .child("reading your albums"),
                    ),
            );
        }
        if albums.is_empty() {
            return section.footer("you have no albums yet: post it as a new one");
        }
        let shown = self
            .chosen
            .as_ref()
            .and_then(|id| albums.iter().find(|(a, _)| a == id))
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| "choose an album".into());
        let items = albums
            .into_iter()
            .map(|(id, name)| {
                let checked = self.chosen.as_deref() == Some(id.as_str());
                let page = cx.entity().downgrade();
                Choice::choice(name, checked, move |_, cx| {
                    let id = id.clone();
                    page.update(cx, |page, cx| {
                        page.chosen = Some(id);
                        cx.notify();
                    })
                    .ok();
                })
            })
            .collect();
        section = section.row(FormRow::new("album").control(choice::menu(
            "compose-album",
            shown,
            Trigger::Field,
            items,
            window,
            cx,
        )));
        section.footer("newest first")
    }
}

/// A spinner's side beside a line of controls' type.
fn look_side(window: &Window, cx: &App) -> Pixels {
    Look::of(window, cx).spaced(16.0)
}

/// A line saying what is going on, with the ensō while it goes on.
fn waiting(text: impl Into<SharedString>, look: &Look) -> AnyElement {
    Stack::row()
        .space(Space::S)
        .items_center()
        .child(Spinner::new(look.spaced(16.0)))
        .child(
            Text::new(TypeRole::Control)
                .tone(Tone::Muted)
                .child(text.into()),
        )
        .into_any_element()
}

impl Render for ComposePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        let Some(share) = self.shares.read(cx).get(&self.name).cloned() else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    EmptyState::new(Icon::Success, "nothing to post here")
                        .detail("it was posted or put away"),
                )
                .into_any_element();
        };
        let (title_field, caption_field) = self.fields(window, cx);
        let holding = self.holding(&share, cx);
        let n = holding.count();
        let lib = self.library.read(cx);
        let temp = share.album.as_ref().map(|a| a.id.clone());
        let gone = temp.as_ref().is_some_and(|id| {
            !lib.details.contains_key(id)
                && lib
                    .albums
                    .as_ref()
                    .is_some_and(|a| !a.albums.iter().any(|a| a.id == *id))
        });
        let mut head = Stack::column().space(Space::S).child(
            Text::new(TypeRole::Body)
                .tone(Tone::Muted)
                .child(match (n, holding.sending) {
                    (0, _) => "nothing in it now".to_string(),
                    (n, 0) => format!("{}, all sent", count(n as u64)),
                    (n, s) => format!("{}, {s} still sending", count(n as u64)),
                }),
        );
        if let Some(problem) = share.problem.clone() {
            let name = self.name.clone();
            head = head.child(
                Banner::new(Icon::Warning, problem, Tone::Bad)
                    .action("try again", move |_, _, cx| shared::retry(&name, cx)),
            );
        } else if share.album.is_none() {
            head = head.child(waiting("making its album", &look));
        } else if share.posted.is_some() {
            head = head.child(waiting(
                "posting: it goes up once everything is sent",
                &look,
            ));
        }
        let mut form = Form::new("compose").section(head);
        if gone {
            form = form.section(
                FormSection::new().row(
                    EmptyState::new(Icon::Album, "its album is gone")
                        .detail("it was deleted elsewhere: discard this post, and share it again"),
                ),
            );
        }
        let mut things = FormSection::titled("pictures and videos");
        let posted = share.posted.is_some();
        for image in &holding.photos {
            things = things.row(if posted {
                FormRow::data(image.name.clone()).into_any_element()
            } else {
                self.image_row(image, &look, window, cx)
            });
        }
        if let Some(temp) = &temp {
            things = things.rows(sending::rows(Some(temp), cx));
        }
        form = form.section(things);
        if !posted && !gone {
            form = form.section(self.destination(&title_field, window, cx));
            let words = match (n, self.existing) {
                (1, _) => Some(("caption", "the picture or video's, on its page too")),
                (_, false) => Some(("description", "the album's, under its title")),
                _ => None,
            };
            if let Some((label, footer)) = words {
                form = form.section(
                    FormSection::new()
                        .row(
                            FormRow::new(label)
                                .stacked()
                                .control(TextArea::new(&caption_field).label(label)),
                        )
                        .footer(footer),
                );
            }
            let can_post = share.album.is_some()
                && share.problem.is_none()
                && n > 0
                && (!self.existing || self.chosen.is_some());
            form = form.section(
                FormSection::new().row(FormRow::new("").control(form_buttons(
                    vec![
                        Button::new("post", ButtonKind::Prominent)
                            .label("post")
                            .disabled(!can_post)
                            .on_click(cx.listener(|page, _, _, cx| page.post(cx)))
                            .into_any_element(),
                        Button::new("discard", ButtonKind::Bordered)
                            .label("discard…")
                            .destructive(true)
                            .on_click(cx.listener(|page, _, window, cx| page.discard(window, cx)))
                            .into_any_element(),
                    ],
                    &look,
                ))),
            );
        } else if gone {
            form = form.section(
                FormSection::new().row(
                    FormRow::new("").control(
                        Button::new("discard", ButtonKind::Bordered)
                            .label("discard…")
                            .destructive(true)
                            .on_click(cx.listener(|page, _, window, cx| page.discard(window, cx))),
                    ),
                ),
            );
        }
        form.build(&look).under_bar().into_any_element()
    }
}
