//! One picture or video: drawn large, its caption to edit, its share links
//! to copy, and what the server knows of it. A video plays in the browser:
//! GPUI draws no video, so its picture opens the file's page there.

use dither_client::api::{Image, Status, Views, failure};
use dither_client::effects::Effect;
use dither_client::upload::{clock, human};
use koan_kit::app::*;
use koan_kit::components::sheet::{self, Confirm};
use koan_kit::components::{
    Button, ButtonKind, CopyText, Cover, CoverArt, EmptyState, FieldState, Form, FormRow,
    FormSection, InputEvent, ProgressBar, ProgressRow, Slider, Spinner, Stack, Text, TextArea,
    form_buttons,
};
use koan_kit::theme::{Icon, Look, Space, Tone, TypeRole};

use crate::albums::art;
use crate::library::{Library, library};
use crate::pictures::pictures;
use crate::share_out::{self, SHARES, outbound};
use crate::shell::{Route, back, showing, step};

/// How often a picture or video the server is still making is read again
/// while it shows, besides what the change feed says.
const POLL: std::time::Duration = std::time::Duration::from_secs(5);

/// The side, in points, of the thumbnail that stands in for a picture while
/// its large copy comes.
const STAND_IN: f32 = 256.0;

pub struct ImagePage {
    album: String,
    id: String,
    library: Entity<Library>,
    caption: Option<Entity<FieldState>>,
    preview: Option<Effect>,
    dot_size: Option<u8>,
    saving: bool,
    notice: Option<&'static str>,
    /// Where ← and → are heard, while the caption is not being typed in.
    focus: FocusHandle,
    /// Reading it again while the server makes it.
    poll: Option<Task<()>>,
    /// Deleted here: the picture as it was, drawn while the page slides
    /// away once the deletion is read back, rather than its absence.
    leaving: Option<(Image, Option<Views>)>,
    _watch: Vec<Subscription>,
}

impl ImagePage {
    /// Reads the picture again from the server: it is showing once more.
    pub fn reload(&self, cx: &mut App) {
        read_image(&self.library, &self.album, &self.id, cx);
    }

    pub fn new(album: String, id: String, cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let watch = vec![
            cx.observe(&library, |_, _, cx| cx.notify()),
            cx.observe(&pictures(cx), |_, _, cx| cx.notify()),
            cx.observe(&outbound(cx), |_, _, cx| cx.notify()),
        ];
        read_image(&library, &album, &id, cx);
        Self {
            album,
            id,
            library,
            caption: None,
            preview: None,
            dot_size: None,
            saving: false,
            notice: None,
            focus: cx.focus_handle(),
            poll: None,
            leaving: None,
            _watch: watch,
        }
    }

    /// The path of its thumbnail, once it has one.
    pub fn thumb(&self, cx: &App) -> Option<String> {
        let lib = self.library.read(cx);
        let here = lib.images.get(&self.id).map(|d| &d.image);
        let image = here.or_else(|| {
            let album = lib.details.get(&self.album)?;
            album.images.iter().find(|i| i.id == self.id)
        })?;
        Some(image.thumb.clone())
    }

    /// Holds the picture as it shows now, to draw while the page slides
    /// away after deleting it.
    fn leave(&mut self, cx: &App) {
        let lib = self.library.read(cx);
        self.leaving = lib
            .images
            .get(&self.id)
            .map(|d| (d.image.clone(), Some(d.views.clone())))
            .or_else(|| {
                let album = lib.details.get(&self.album)?;
                let image = album.images.iter().find(|i| i.id == self.id)?;
                Some((image.clone(), None))
            });
    }

    /// Reads the picture again every [`POLL`] while the server is making
    /// it and its page is the one showing, until it is made or fails.
    fn keep_polling(&mut self, making: bool, cx: &mut Context<Self>) {
        if !making {
            self.poll = None;
            return;
        }
        if self.poll.is_some() {
            return;
        }
        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let read = this.update(cx, |page, cx| {
                    let here = Route::Image {
                        album: page.album.clone(),
                        image: page.id.clone(),
                    };
                    if showing(cx) == Some(here) {
                        page.reload(cx);
                    }
                });
                if read.is_err() {
                    break;
                }
            }
        }));
    }

    /// Sending it on to another app: its page's address, and its file
    /// once the server has made it, with the file's fetch while it runs.
    fn share(&self, image: &Image, look: &Look, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !SHARES || image.status == Status::Failed {
            return None;
        }
        if let Some(f) = outbound(cx)
            .read(cx)
            .fetching
            .as_ref()
            .filter(|f| f.image == image.id)
        {
            let detail = match f.whole {
                Some(whole) => format!("{} of {}", human(f.got), human(whole)),
                None => human(f.got),
            };
            let fraction = f.whole.filter(|w| *w > 0).map(|w| f.got as f32 / w as f32);
            return Some(
                ProgressRow::new("share-fetching", "getting the file to share")
                    .detail(format!("{detail} · stop to share the link alone"))
                    .fraction(fraction)
                    .on_stop(|_, _, cx| share_out::stop(cx))
                    .into_any_element(),
            );
        }
        let link = image.share.page.clone();
        let link_button = Button::new("share-link", ButtonKind::Bordered)
            .icon(Icon::Share)
            .label("share link")
            .on_click(move |_, _, cx| share_out::link(&link, cx))
            .into_any_element();
        let ready = share_out::has_file(image);
        let file = image.clone();
        let file_button = Button::new("share-file", ButtonKind::Prominent)
            .icon(Icon::Share)
            .label(if ready {
                "share"
            } else {
                "share: ready when processed"
            })
            .disabled(!ready)
            .on_click(move |_, _, cx| share_out::file(&file, cx))
            .into_any_element();
        Some(form_buttons(vec![file_button, link_button], look))
    }

    /// The pictures before and after this one in its album's order.
    fn neighbours(&self, cx: &App) -> (Option<String>, Option<String>, usize, usize) {
        let Some(album) = self.library.read(cx).details.get(&self.album) else {
            return (None, None, 0, 0);
        };
        let ids: Vec<&String> = album.images.iter().map(|i| &i.id).collect();
        let Some(at) = ids.iter().position(|id| **id == self.id) else {
            return (None, None, 0, ids.len());
        };
        let before = at.checked_sub(1).map(|i| ids[i].clone());
        let after = ids.get(at + 1).map(|id| (*id).clone());
        (before, after, at + 1, ids.len())
    }

    /// To the picture beside this one, `forward` or back.
    fn turn(&self, forward: bool, cx: &mut App) {
        let (before, after, ..) = self.neighbours(cx);
        if let Some(image) = if forward { after } else { before } {
            step(
                Route::Image {
                    album: self.album.clone(),
                    image,
                },
                cx,
            );
        }
    }

    /// Previous and next, with where this one stands between them.
    fn pager(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (before, after, at, of) = self.neighbours(cx);
        if of < 2 || at == 0 {
            return None;
        }
        Some(
            Stack::row()
                .space(Space::S)
                .items_center()
                .child(
                    Button::icon_only("previous", Icon::Back, "previous (←)")
                        .disabled(before.is_none())
                        .on_click(cx.listener(|page, _, _, cx| page.turn(false, cx))),
                )
                .child(
                    Text::new(TypeRole::Meta)
                        .tone(Tone::Muted)
                        .child(format!("{at} of {of}")),
                )
                .child(
                    Button::icon_only("next", Icon::Forward, "next (→)")
                        .disabled(after.is_none())
                        .on_click(cx.listener(|page, _, _, cx| page.turn(true, cx))),
                ),
        )
    }

    /// The caption's field, made once the picture has been read.
    fn caption(
        &mut self,
        image: &Image,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<FieldState> {
        if let Some(field) = &self.caption {
            return field.clone();
        }
        let field = cx.new(|cx| {
            // Markdown, so several lines: Return makes a new line.
            FieldState::new(window, cx)
                .rows(5)
                .placeholder("a caption")
                .default_value(image.caption.clone())
        });
        let id = self.id.clone();
        self._watch.push(cx.subscribe(
            &field,
            move |page: &mut Self, field, event: &InputEvent, cx| {
                // Leaving the field saves it, as ⌘Return does; a plain
                // Return is a new line.
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let caption = field.read(cx).value().trim().to_string();
                    page.library
                        .update(cx, |lib, cx| lib.set_caption(&id, caption, cx));
                }
            },
        ));
        self.caption = Some(field.clone());
        field
    }

    fn effects(&self, image: &Image, look: &Look, cx: &mut Context<Self>) -> Option<AnyElement> {
        let url = image.set_effect.clone()?;
        let selected = self.preview.unwrap_or(image.effect);
        let size = self.dot_size.unwrap_or(image.dot_size.clamp(2, 16));
        let slider = Slider::new("dot-size", f32::from(size - 2) / 14.0)
            .named("dot size")
            .ends("fine", "coarse")
            .ends_width(6)
            .step(1.0 / 14.0)
            .disabled(self.saving || selected == Effect::Original)
            .on_change(cx.listener(|page, f: &f32, _, cx| {
                page.dot_size = Some(2 + (*f * 14.0).round() as u8);
                page.notice = None;
                cx.notify();
            }));
        let mut controls = Vec::new();
        for (label, preset) in [
            ("original", Effect::Original),
            ("pocket", Effect::Pocket),
            ("newsprint", Effect::Paper),
            ("CGA", Effect::Cga),
            ("ST", Effect::St),
        ] {
            let kind = if selected == preset {
                ButtonKind::Prominent
            } else {
                ButtonKind::Bordered
            };
            controls.push(
                Button::new(label, kind)
                    .label(label)
                    .disabled(self.saving)
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.preview = Some(preset);
                        page.notice = None;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        controls.push(
            Button::new("save-effect", ButtonKind::Bordered)
                .label(if self.saving {
                    "saving…"
                } else {
                    "save effect"
                })
                .disabled(
                    self.saving
                        || (selected == image.effect
                            && (selected == Effect::Original || size == image.dot_size)),
                )
                .on_click(cx.listener(move |page, _, _, cx| {
                    let id = page.id.clone();
                    let album = page.album.clone();
                    let url = url.clone();
                    let this = cx.entity().downgrade();
                    let failed = this.clone();
                    page.saving = true;
                    page.notice = None;
                    page.library.update(cx, |lib, cx| {
                        lib.call_or(
                            cx,
                            move |s| s.client.set_effect(&url, selected, size),
                            move |lib, (), cx| {
                                if let Some(detail) = lib.images.get_mut(&id) {
                                    detail.image.effect = selected;
                                    detail.image.dot_size = size;
                                }
                                if let Some(image) = lib
                                    .details
                                    .get_mut(&album)
                                    .and_then(|a| a.images.iter_mut().find(|i| i.id == id))
                                {
                                    image.effect = selected;
                                    image.dot_size = size;
                                }
                                this.update(cx, |page, cx| {
                                    page.saving = false;
                                    page.preview = None;
                                    page.dot_size = None;
                                    page.notice = Some("effect saved");
                                    cx.notify();
                                })
                                .ok();
                            },
                            move |cx| {
                                failed
                                    .update(cx, |page, cx| {
                                        page.saving = false;
                                        page.notice = Some("could not save the effect. try again.");
                                        cx.notify();
                                    })
                                    .ok();
                            },
                        )
                    });
                    cx.notify();
                }))
                .into_any_element(),
        );
        Some(
            Stack::column()
                .space(Space::S)
                .child(form_buttons(controls, look))
                .child(div().w_full().child(slider))
                .child(
                    Text::new(TypeRole::Meta).tone(Tone::Muted).child(
                        self.notice.unwrap_or(
                            "shared pages use this effect. downloads keep the original.",
                        ),
                    ),
                )
                .into_any_element(),
        )
    }

    fn picture(
        &self,
        image: &Image,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let room = window.viewport_size();
        let margin = f32::from(look.space(Space::Xl));
        let most_w = (f32::from(room.width) - 2.0 * margin).max(160.0);
        let most_h = (f32::from(room.height) * 0.62).max(160.0);
        let (w, h) = (image.width.max(1) as f32, image.height.max(1) as f32);
        let scale = (most_w / w).min(most_h / h).min(1.0);
        let shown = Size {
            width: Pixels::from(w * scale),
            height: Pixels::from(h * scale),
        };
        let side = shown.width.max(shown.height);
        let path = image.still();
        // The thumbnail, kept from the album's page, stands in while the
        // large copy comes, so the picture is there at once and sharpens.
        let effect = self.preview.unwrap_or(image.effect);
        let effect = if effect == Effect::Original {
            Default::default()
        } else {
            crate::pictures::Filter {
                effect,
                dot_size: self.dot_size.unwrap_or(image.dot_size.clamp(2, 16)),
            }
        };
        let pixels = (f32::from(side) * window.scale_factor()).ceil() as u32;
        let mut cover = pictures(cx)
            .update(cx, |p, cx| p.art(path, pixels, false, effect, cx))
            .cover;
        if matches!(cover, CoverArt::Loading | CoverArt::Missing) && image.status == Status::Ready {
            let thumb = art(Some(&image.thumb), look.spaced(STAND_IN), false, window, cx).cover;
            if matches!(thumb, CoverArt::Image(_)) || matches!(cover, CoverArt::Loading) {
                cover = thumb;
            }
        }
        let picture = Cover::sized(cover, shown).id("picture");
        let file = image.share.file.clone();
        let mut picture = div().id("picture-frame").child(picture);
        if image.is_video() && image.status == Status::Ready {
            picture = picture
                .cursor_pointer()
                .on_click(move |_, _, cx| cx.open_url(&file));
        }
        picture.into_any_element()
    }
}

fn line(label: &str, value: impl Into<SharedString>) -> FormRow {
    FormRow::new(label).value(value)
}

/// `page` is not leaving after all: it draws what the library holds.
fn stay(page: &WeakEntity<ImagePage>, cx: &mut App) {
    page.update(cx, |page, cx| {
        page.leaving = None;
        cx.notify();
    })
    .ok();
}

impl Render for ImagePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        let lib = self.library.read(cx);
        let writes = lib.writes();
        // Drawn from its album at once while the picture is read, its views
        // waiting on that.
        let read = lib
            .images
            .get(&self.id)
            .cloned()
            .map(|d| (d.image, Some(d.views)));
        let held = || {
            let album = lib.details.get(&self.album)?;
            let image = album.images.iter().find(|i| i.id == self.id)?;
            Some((image.clone(), None))
        };
        let Some((image, views)) = read.or_else(held).or_else(|| self.leaving.clone()) else {
            let gone = lib
                .details
                .get(&self.album)
                .is_some_and(|a| !a.images.iter().any(|i| i.id == self.id));
            if !gone {
                return crate::albums::waiting("picture-waiting", "reading the picture", &look);
            }
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    EmptyState::new(Icon::Album, "this picture is gone")
                        .detail("it was deleted or moved"),
                )
                .into_any_element();
        };
        let title = if image.caption.trim().is_empty() {
            image.name.clone()
        } else {
            image.caption.clone()
        };
        let mut status = match image.status {
            Status::Ready => None,
            Status::Failed => Some((
                format!(
                    "it couldn't be made: {}",
                    failure(image.failure.as_deref().unwrap_or_default())
                ),
                Tone::Bad,
            )),
            // Shown below with its progress.
            _ => None,
        };
        let making = !matches!(image.status, Status::Ready | Status::Failed);
        let progress = making
            .then(|| lib.progress.get(&image.id).copied().or(image.progress))
            .flatten();
        let caption = self.caption(&image, window, cx);
        if image.is_video() && image.status == Status::Ready {
            status = Some((
                "videos play in the browser: click it to open".into(),
                Tone::Muted,
            ));
        }
        self.keep_polling(making, cx);
        let making = making.then(|| {
            let what = if image.is_video() { "video" } else { "picture" };
            let line = match progress {
                Some(p) => format!("processing the {what} on the server: {}%", p / 10),
                None => format!("processing the {what} on the server"),
            };
            Stack::column()
                .space(Space::Xs)
                .child(
                    Stack::row()
                        .space(Space::S)
                        .items_center()
                        .child(Spinner::new(look.spaced(16.0)).announced("making", &line))
                        .child(Text::new(TypeRole::Control).tone(Tone::Muted).child(line)),
                )
                .children(
                    progress
                        .map(|p| ProgressBar::new("making-progress", Some(f32::from(p) / 1000.0))),
                )
        });
        let share = self.share(&image, &look, cx);
        let pager = self.pager(cx);
        let effects = if writes {
            self.effects(&image, &look, cx)
        } else {
            None
        };
        let head = Stack::column()
            .space(Space::S)
            .children(pager)
            .child(self.picture(&image, &look, window, cx))
            .children(effects)
            .child(Text::new(TypeRole::Title).tone(Tone::Ink).child(title))
            .children(
                status.map(|(text, tone)| Text::new(TypeRole::Control).tone(tone).child(text)),
            )
            .children(making)
            .children(share)
            .children(
                image
                    .converted_note()
                    .map(|note| Text::new(TypeRole::Meta).tone(Tone::Muted).child(note)),
            );
        let mut about = FormSection::titled("about")
            .row(line(
                "size",
                format!("{}×{} · {}", image.width, image.height, human(image.bytes)),
            ))
            .row(line("file", image.name.clone()));
        if let Some(ms) = image.duration_ms {
            let sound = if image.audio { "with sound" } else { "silent" };
            about = about.row(line(
                "length",
                format!("{} · {sound}", clock(ms as f64 / 1000.0)),
            ));
        }
        if image.converted_note().is_some() {
            about = about.row(line("kept", "converted"));
        } else if image.as_recorded {
            about = about.row(line("kept", "as recorded"));
        }
        about = about.row(match views {
            Some(views) => line(
                "views",
                format!("{} · {} this month", views.all.views, views.recent.views),
            ),
            None => FormRow::new("views").control(Spinner::new(look.spaced(12.0))),
        });
        // Each link under its name, so they line up however long they are.
        let link = |name: &'static str, text: &str| {
            FormRow::new(name).stacked().control(CopyText::new(
                SharedString::from(format!("link-{name}")),
                text.to_string(),
            ))
        };
        let links = FormSection::titled("links")
            .row(link("page", &image.share.page))
            .row(link("file", &image.share.file))
            .row(link("markdown", &image.share.markdown))
            .row(link("bbcode", &image.share.bbcode))
            .row(link("html", &image.share.html))
            .footer("anyone with a link can see it, even in a private album");
        let mut form = Form::new("image-form").section(head);
        if writes {
            form = form.section(
                FormSection::new()
                    .row(
                        FormRow::new("caption")
                            .stacked()
                            .control(TextArea::new(&caption).label("caption")),
                    )
                    .footer("markdown; saved when you leave the field"),
            );
        }
        form = form.section(links).section(about);
        if writes {
            let (album, cover) = (self.album.clone(), self.id.clone());
            let delete = self.id.clone();
            let this = cx.entity().downgrade();
            form = form.section(
                FormSection::new().row(
                    FormRow::new("").control(
                        div()
                            .flex()
                            .gap(look.space(Space::M))
                            .child(
                                Button::new("set-cover", ButtonKind::Bordered)
                                    .label("set as cover")
                                    .on_click(move |_, _, cx| {
                                        let (album, id) = (album.clone(), cover.clone());
                                        library(cx)
                                            .update(cx, |lib, cx| lib.set_cover(&album, id, cx));
                                    }),
                            )
                            .child(
                                Button::new("delete", ButtonKind::Bordered)
                                    .label("delete…")
                                    .destructive(true)
                                    .on_click(move |_, window, cx| {
                                        let id = delete.clone();
                                        let page = this.clone();
                                        sheet::confirm(
                                            Confirm {
                                                title: "delete this picture?".into(),
                                                verb: "delete".into(),
                                                destructive: true,
                                                lines: vec![
                                                    "it and its links go from the server".into(),
                                                ],
                                                note: Some("this can't be undone".into()),
                                            },
                                            window,
                                            cx,
                                            move |cx| {
                                                let ids = vec![id.clone()];
                                                let deleting = page.update(cx, |page, cx| {
                                                    let deleting = page.leaving.is_some();
                                                    if !deleting {
                                                        page.leave(cx);
                                                    }
                                                    deleting
                                                });
                                                if matches!(deleting, Ok(true)) {
                                                    return;
                                                }
                                                let left = page
                                                    .read_with(cx, |page, _| Route::Image {
                                                        album: page.album.clone(),
                                                        image: page.id.clone(),
                                                    })
                                                    .ok();
                                                let (page, failed) = (page.clone(), page.clone());
                                                // Back only once its album is read without it,
                                                // and only from its own page: another may be
                                                // showing by then.
                                                library(cx).update(cx, |lib, cx| {
                                                    lib.delete_images(
                                                        ids,
                                                        cx,
                                                        move |cx| {
                                                            if left.is_some() && showing(cx) == left
                                                            {
                                                                back(cx);
                                                            } else {
                                                                stay(&page, cx);
                                                            }
                                                        },
                                                        move |cx| stay(&failed, cx),
                                                    )
                                                });
                                            },
                                        );
                                    }),
                            ),
                    ),
                ),
            );
        }
        // ← and → turn the page unless a field has the keyboard; the page
        // takes it on arriving, so they work from the start.
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        div()
            .id("image-page")
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|page, event: &KeyDownEvent, window, cx| {
                let typing = page
                    .caption
                    .as_ref()
                    .is_some_and(|c| c.read(cx).focus_handle(cx).is_focused(window));
                let keys = &event.keystroke;
                if typing || keys.modifiers.modified() {
                    return;
                }
                match keys.key.as_str() {
                    "left" => page.turn(false, cx),
                    "right" => page.turn(true, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(form.build(&look).under_bar())
            .into_any_element()
    }
}

/// Asks the server for picture `id` in `album`.
fn read_image(library: &Entity<Library>, album: &str, id: &str, cx: &mut App) {
    library.update(cx, |lib, cx| {
        let href = lib
            .images
            .get(id)
            .map(|d| d.image.href.clone())
            .or_else(|| {
                let album = lib.details.get(album)?;
                Some(album.images.iter().find(|i| i.id == id)?.href.clone())
            })
            .unwrap_or_else(|| format!("/api/images/{id}"));
        lib.read_image(&href, cx);
    });
}
