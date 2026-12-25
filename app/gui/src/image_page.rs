//! One picture or video: drawn large, its caption to edit, its share links
//! to copy, and what the server knows of it. A video plays in the browser:
//! GPUI draws no video, so its picture opens the file's page there.

use dither_client::api::{Photo, PhotoDetail, Status, failure};
use dither_client::effects::{Effect, Look as Drawn, Pattern, Screen, Tweaks};
use dither_client::upload::{Phase, clock, human};
use koan_kit::app::*;
use koan_kit::components::sheet::{self, Confirm};
use koan_kit::components::{
    Button, ButtonKind, CopyText, Cover, CoverArt, Disclosure, EmptyState, FieldState, Form,
    FormRow, FormSection, InputEvent, Picker, ProgressBar, ProgressRow, Slider, Spinner, Stack,
    Stars, Text, TextArea, form_buttons,
};
use koan_kit::theme::{Icon, Look, Space, Tone, TypeRole};

use crate::albums::art;
use crate::export::{self, EXPORTS};
use crate::library::{Library, library};
use crate::pictures::pictures;
use crate::sending;
use crate::share_out::{self, SHARES, outbound};
use crate::shell::{Route, back, showing, step};
use crate::{photos, place};

/// How often a picture or video the server is still making is read again
/// while it shows, besides what the change feed says.
const POLL: std::time::Duration = std::time::Duration::from_secs(5);

/// The side, in points, of the thumbnail that stands in for a picture while
/// its large copy comes.
const STAND_IN: f32 = 256.0;

/// The side, in points, of an effect's preview over its button: as wide as the
/// longest name's button, so the columns line up.
const PREVIEW: f32 = 108.0;

/// The effects as the page offers them.
const GROUPS: &[(&str, &[(&str, Effect)])] = &[
    ("picture", &[("original", Effect::Original)]),
    (
        "consoles",
        &[
            ("pocket", Effect::Pocket),
            ("virtual boy", Effect::VirtualBoy),
            ("NES", Effect::Nes),
            ("mega drive", Effect::MegaDrive),
            ("SNES", Effect::Snes),
            ("playstation", Effect::PlayStation),
        ],
    ),
    (
        "computers",
        &[
            ("apple II", Effect::AppleII),
            ("spectrum", Effect::Spectrum),
            ("C64", Effect::C64),
            ("CPC", Effect::Cpc),
            ("CGA", Effect::Cga),
            ("EGA", Effect::Ega),
            ("hercules", Effect::Hercules),
            ("macintosh", Effect::Mac),
            ("ST", Effect::St),
            ("workbench", Effect::Workbench),
            ("amiga", Effect::Amiga),
            ("amiga HAM", Effect::Ham),
        ],
    ),
    (
        "on air",
        &[("teletext", Effect::Teletext), ("web 216", Effect::Web)],
    ),
    (
        "print",
        &[
            ("newsprint", Effect::Paper),
            ("comic", Effect::Comic),
            ("risograph", Effect::Riso),
        ],
    ),
];

pub struct ImagePage {
    album: String,
    id: String,
    library: Entity<Library>,
    caption: Option<Entity<FieldState>>,
    /// How it is drawn here, while that is not what is saved.
    preview: Option<Drawn>,
    saving: bool,
    notice: Option<&'static str>,
    /// Where ← and → are heard, while the caption is not being typed in.
    focus: FocusHandle,
    /// Reading it again while the server makes it.
    poll: Option<Task<()>>,
    /// Deleted here: the picture as it was, drawn while the page slides
    /// away once the deletion is read back, rather than its absence.
    leaving: Option<(Photo, Option<PhotoDetail>)>,
    _watch: Vec<Subscription>,
}

/// The effects to choose from, each with the picture drawn in it: that is only
/// done for those in sight, so they are laid out as they are drawn.
#[derive(IntoElement)]
struct Effects {
    page: Entity<ImagePage>,
    image: Photo,
}

impl RenderOnce for Effects {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let look = Look::of(window, cx);
        let effects = |page: &mut ImagePage, cx: &mut Context<ImagePage>| {
            page.effects(&self.image, &look, window, cx)
        };
        div().w_full().children(self.page.update(cx, effects))
    }
}

impl ImagePage {
    /// Reads the picture again from the server: it is showing once more.
    pub fn reload(&self, cx: &mut App) {
        read_photo(&self.library, &self.album, &self.id, cx);
    }

    pub fn new(album: String, id: String, cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let watch = vec![
            cx.observe(&library, |_, _, cx| cx.notify()),
            cx.observe(&pictures(cx), |_, _, cx| cx.notify()),
            cx.observe(&outbound(cx), |_, _, cx| cx.notify()),
        ];
        read_photo(&library, &album, &id, cx);
        Self {
            album,
            id,
            library,
            caption: None,
            preview: None,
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
        let here = lib.photos.get(&self.id).map(|d| &d.photo);
        let image = here.or_else(|| {
            let album = lib.details.get(&self.album)?;
            album.photos.iter().find(|i| i.id == self.id)
        })?;
        image.thumb.clone()
    }

    /// Holds the picture as it shows now, to draw while the page slides
    /// away after deleting it.
    fn leave(&mut self, cx: &App) {
        let lib = self.library.read(cx);
        self.leaving = lib
            .photos
            .get(&self.id)
            .map(|d| (d.photo.clone(), Some(d.clone())))
            .or_else(|| {
                let album = lib.details.get(&self.album)?;
                let image = album.photos.iter().find(|i| i.id == self.id)?;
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
    fn share(&self, image: &Photo, look: &Look, cx: &mut Context<Self>) -> Option<AnyElement> {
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
        let link_button = image.links.as_ref().map(|links| {
            let link = links.page.clone();
            Button::new("share-link", ButtonKind::Bordered)
                .icon(Icon::Share)
                .label("share link")
                .on_click(move |_, _, cx| share_out::link(&link, cx))
                .into_any_element()
        });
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
        Some(form_buttons(
            std::iter::once(file_button).chain(link_button).collect(),
            look,
        ))
    }

    /// The pictures before and after this one in its album's order.
    fn neighbours(&self, cx: &App) -> (Option<String>, Option<String>, usize, usize) {
        let Some(album) = self.library.read(cx).details.get(&self.album) else {
            return (None, None, 0, 0);
        };
        let ids: Vec<&String> = album.photos.iter().map(|i| &i.id).collect();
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
        image: &Photo,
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

    /// Draws it with `look` until that is saved or it is left.
    fn try_look(&mut self, look: Drawn, cx: &mut Context<Self>) {
        self.preview = Some(look);
        self.notice = None;
        cx.notify();
    }

    fn effects(
        &self,
        image: &Photo,
        look: &Look,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let url = image.set_effect.clone()?;
        let thumb = image.thumb.as_deref()?;
        let saved = image.look();
        let drawn = self.preview.unwrap_or(saved);
        let effect = drawn.effect;
        // Laid out over the whole pixels it is drawn for.
        let pixels = (f32::from(look.spaced(PREVIEW)) * window.scale_factor()).round();
        let side = Pixels::from(pixels / window.scale_factor());
        let pixels = pixels as u32;
        let mut section = FormSection::new();
        for (name, presets) in GROUPS {
            let mut buttons = Vec::new();
            for &(label, preset) in *presets {
                let kind = if effect == preset {
                    ButtonKind::Prominent
                } else {
                    ButtonKind::Bordered
                };
                // The picture as the effect draws it, coarse enough to show how
                // at this size.
                let sample = Drawn {
                    effect: preset,
                    dot_size: 12,
                    ..Drawn::default()
                };
                let sample = if preset == Effect::Original {
                    Drawn::default()
                } else {
                    sample
                };
                let cover = pictures(cx)
                    .update(cx, |p, cx| p.art(thumb, pixels, true, sample, cx))
                    .cover;
                let choose = cx.listener(move |page: &mut Self, _: &ClickEvent, _, cx| {
                    let look = Drawn {
                        effect: preset,
                        ..drawn
                    };
                    page.try_look(look, cx);
                });
                let choose = std::rc::Rc::new(choose);
                let press = choose.clone();
                buttons.push(
                    Stack::column()
                        .space(Space::Xs)
                        .child(
                            div()
                                .id(("preview", preset as usize))
                                .cursor_pointer()
                                .when(!self.saving, |d| {
                                    d.on_click(move |e, window, cx| choose(e, window, cx))
                                })
                                .child(Cover::sized(
                                    cover,
                                    Size {
                                        width: side,
                                        height: side,
                                    },
                                )),
                        )
                        .child(
                            Button::new(label, kind)
                                .label(label)
                                .disabled(self.saving)
                                .on_click(move |e, window, cx| press(e, window, cx)),
                        )
                        .into_any_element(),
                );
            }
            section = section.row(
                FormRow::new(name)
                    .stacked()
                    .control(form_buttons(buttons, look)),
            );
        }
        let off = self.saving || effect == Effect::Original;
        let dithers = !off && !effect.halftone();
        // Each adjustment's name, range, step and value, whether the effect
        // has it, and how it is set.
        type Set = fn(&mut Drawn, f32);
        let sliders: [(&str, f32, f32, f32, f32, bool, Set); 5] = [
            (
                "dot size",
                2.,
                16.,
                1.,
                drawn.dot_size.into(),
                !off,
                |l, v| {
                    l.dot_size = v as u8;
                },
            ),
            (
                "strength",
                0.,
                100.,
                5.,
                drawn.tweaks.strength.into(),
                dithers,
                |l, v| {
                    l.tweaks.strength = v as u8;
                },
            ),
            (
                "brightness",
                -100.,
                100.,
                5.,
                drawn.tweaks.brightness.into(),
                !off,
                |l, v| {
                    l.tweaks.brightness = v as i8;
                },
            ),
            (
                "contrast",
                -100.,
                100.,
                5.,
                drawn.tweaks.contrast.into(),
                !off,
                |l, v| {
                    l.tweaks.contrast = v as i8;
                },
            ),
            (
                "colour",
                -100.,
                100.,
                5.,
                drawn.tweaks.colour.into(),
                !off,
                |l, v| {
                    l.tweaks.colour = v as i8;
                },
            ),
        ];
        for (name, low, high, step, value, on, set) in sliders {
            let slider = Slider::new(name, (value - low) / (high - low))
                .named(name)
                .step(step / (high - low))
                .disabled(!on)
                .on_change(cx.listener(move |page, f: &f32, _, cx| {
                    let mut look = drawn;
                    set(&mut look, ((low + f * (high - low)) / step).round() * step);
                    page.try_look(look, cx);
                }));
            section = section.row(FormRow::new(name).control(div().w_full().child(slider)));
        }
        let patterns = Picker::new(
            "pattern",
            Pattern::ALL.iter().map(|p| match p {
                Pattern::Own => "its own",
                p => p.name(),
            }),
            Pattern::ALL.iter().position(|p| *p == drawn.tweaks.pattern),
        )
        .named("pattern")
        .disabled(!dithers)
        .on_change(cx.listener(move |page, i: &usize, _, cx| {
            let mut look = drawn;
            look.tweaks.pattern = Pattern::ALL[*i];
            page.try_look(look, cx);
        }));
        let screens = Picker::new(
            "screen",
            Screen::ALL.iter().map(|s| match s {
                Screen::Plain => "none",
                s => s.name(),
            }),
            Screen::ALL.iter().position(|s| *s == drawn.tweaks.screen),
        )
        .named("screen")
        .disabled(off || effect.printed())
        .on_change(cx.listener(move |page, i: &usize, _, cx| {
            let mut look = drawn;
            look.tweaks.screen = Screen::ALL[*i];
            page.try_look(look, cx);
        }));
        section = section
            .row(FormRow::new("pattern").control(patterns))
            .row(FormRow::new("screen").control(screens));
        let mut controls = Vec::new();
        controls.push(
            Button::new("save-effect", ButtonKind::Bordered)
                .label(if self.saving {
                    "saving…"
                } else {
                    "save effect"
                })
                .disabled(
                    self.saving
                        || drawn == saved
                        || (effect == Effect::Original && saved.effect == Effect::Original),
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
                            move |s| s.client.set_effect(&url, drawn),
                            move |lib, (), cx| {
                                if let Some(detail) = lib.photos.get_mut(&id) {
                                    detail.photo.set_look(drawn);
                                }
                                if let Some(image) = lib
                                    .details
                                    .get_mut(&album)
                                    .and_then(|a| a.photos.iter_mut().find(|i| i.id == id))
                                {
                                    image.set_look(drawn);
                                }
                                this.update(cx, |page, cx| {
                                    page.saving = false;
                                    page.preview = None;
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
        controls.push(
            Button::new("reset-adjustments", ButtonKind::Bordered)
                .label("reset adjustments")
                .disabled(off || drawn.tweaks == Tweaks::default())
                .on_click(cx.listener(move |page, _, _, cx| {
                    let look = Drawn {
                        tweaks: Tweaks::default(),
                        ..drawn
                    };
                    page.try_look(look, cx);
                }))
                .into_any_element(),
        );
        Some(
            Stack::column()
                .space(Space::S)
                .child(section)
                .child(form_buttons(controls, look))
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

    /// The files it has as they came, what is being sent for it, and the ways
    /// to add to them and to take them away.
    fn files(
        &self,
        image: &Photo,
        detail: Option<&PhotoDetail>,
        writes: bool,
        look: &Look,
        cx: &App,
    ) -> FormSection {
        let mut section = FormSection::titled("files");
        match detail {
            // Only its album's word for it so far, or kept by an app that did
            // not read them.
            None => section = section.row(FormRow::data(image.name.clone())),
            Some(detail) if detail.files.is_empty() => {
                section = section.row(FormRow::data(image.name.clone()));
            }
            Some(detail) => {
                let latest: Vec<&str> = detail.latest().map(|f| f.id.as_str()).collect();
                section = section.rows(detail.files.iter().map(|file| {
                    let size = human(file.bytes);
                    let said = if latest.contains(&file.id.as_str()) {
                        size
                    } else {
                        format!("{size} · replaced")
                    };
                    FormRow::data(file.name.clone())
                        .value(said)
                        .into_any_element()
                }));
            }
        }
        section = section.rows(sending::versions(&self.id, cx));
        let mut buttons = Vec::new();
        if writes {
            let (album, id) = (self.album.clone(), self.id.clone());
            buttons.push(
                Button::new("new-version", ButtonKind::Bordered)
                    .label("new version…")
                    .on_click(move |_, _, cx| {
                        let (album, id) = (album.clone(), id.clone());
                        photos::files(cx, move |files, cx| {
                            library(cx)
                                .update(cx, |lib, cx| lib.new_versions(&album, &id, files, cx));
                        });
                    })
                    .into_any_element(),
            );
        }
        if EXPORTS {
            let photo = image.clone();
            buttons.push(
                Button::new("export", ButtonKind::Bordered)
                    .label("export files…")
                    .on_click(move |_, _, cx| export::choose(vec![photo.clone()], cx))
                    .into_any_element(),
            );
        }
        if !buttons.is_empty() {
            section = section.row(FormRow::new("").control(form_buttons(buttons, look)));
        }
        // One it had already goes with no other word.
        let known = self.library.read(cx).sending.iter().rev().find_map(|item| {
            let ended = matches!(item.phase, Phase::Done { .. });
            let note = item.note.as_ref()?;
            (ended && item.version_of.as_deref() == Some(self.id.as_str()))
                .then(|| format!("{}: {note}", item.name))
        });
        match known {
            Some(known) => section.footer(known),
            None if writes => section
                .footer("a new version is an edited sidecar or picture. what it replaces is kept"),
            None => section,
        }
    }

    fn picture(
        &self,
        image: &Photo,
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
        // Whole pixels, which an effect is drawn for one for one.
        let factor = window.scale_factor();
        let whole = |points: f32| Pixels::from((points * factor).round() / factor);
        let mut shown = Size {
            width: whole(w * scale),
            height: whole(h * scale),
        };
        // The thumbnail, kept from the album's page, stands in while the
        // large copy comes, so the picture is there at once and sharpens.
        let mut drawn = self.preview.unwrap_or_else(|| image.look());
        if drawn.effect == Effect::Original {
            drawn = Drawn::default();
        }
        let pixels = (f32::from(shown.width.max(shown.height)) * factor).round() as u32;
        let mut cover = match image.still() {
            Some(path) => {
                pictures(cx)
                    .update(cx, |p, cx| p.art(path, pixels, false, drawn, cx))
                    .cover
            }
            None if image.status == Status::Failed => CoverArt::Missing,
            None => CoverArt::Loading,
        };
        if matches!(cover, CoverArt::Loading | CoverArt::Missing) && image.status == Status::Ready {
            let thumb = art(
                image.thumb.as_deref(),
                look.spaced(STAND_IN),
                false,
                window,
                cx,
            )
            .cover;
            if matches!(thumb, CoverArt::Image(_)) || matches!(cover, CoverArt::Loading) {
                cover = thumb;
            }
        }
        // The large copy's shape can round to a pixel other than the picture's.
        if let CoverArt::Image(image) = &cover
            && drawn.effect != Effect::Original
        {
            let size = image.size(0);
            let (across, down) = (size.width.0.unsigned_abs(), size.height.0.unsigned_abs());
            if across.max(down) == pixels {
                shown = Size {
                    width: Pixels::from(across as f32 / factor),
                    height: Pixels::from(down as f32 / factor),
                };
            }
        }
        let picture = Cover::sized(cover, shown).id("picture");
        let file = image.links.as_ref().map(|l| l.file.clone());
        let mut picture = div().id("picture-frame").child(picture);
        if let Some(file) = file.filter(|_| image.is_video() && image.status == Status::Ready) {
            picture = picture
                .cursor_pointer()
                .on_click(move |_, _, cx| cx.open_url(&file));
        }
        picture.into_any_element()
    }
}

/// What the files of `image` say of it, when they say anything.
fn said(image: &Photo) -> Option<FormSection> {
    let facts = image.details.facts();
    let stars = image.details.stars();
    if facts.is_empty() && stars.is_none() {
        return None;
    }
    let mut section = FormSection::titled("details");
    for (label, value) in facts {
        section = section.row(line(label, value));
    }
    if let Some(stars) = stars {
        section = section.row(FormRow::new("rating").control(Stars::new("rating", stars * 2, 5)));
    }
    Some(section)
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
            .photos
            .get(&self.id)
            .cloned()
            .map(|d| (d.photo.clone(), Some(d)));
        let held = || {
            let album = lib.details.get(&self.album)?;
            let image = album.photos.iter().find(|i| i.id == self.id)?;
            Some((image.clone(), None))
        };
        let leaving = || self.leaving.clone();
        let Some((mut image, detail)) = read.or_else(held).or_else(leaving) else {
            let gone = lib
                .details
                .get(&self.album)
                .is_some_and(|a| !a.photos.iter().any(|i| i.id == self.id));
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
        // Read by itself it names its own link; its album's reaches it too.
        if image.links.is_none() {
            image.links = held().and_then(|(image, _)| image.links);
        }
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
                if image.links.is_some() {
                    "videos play in the browser: click it to open".into()
                } else {
                    "videos play in the browser: make a link to open it".into()
                },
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
        let head = Stack::column()
            .space(Space::S)
            .children(pager)
            .child(self.picture(&image, &look, window, cx))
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
        let mut about = FormSection::titled("about").row(line(
            "size",
            format!("{}×{} · {}", image.width, image.height, human(image.bytes)),
        ));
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
        about = about.row(match &detail {
            Some(PhotoDetail { views, .. }) => line(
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
        let links = FormSection::titled("links");
        let links = if let Some(to) = &image.links {
            links
                .row(link("page", &to.page))
                .row(link("file", &to.file))
                .row(link("markdown", &to.markdown))
                .row(link("bbcode", &to.bbcode))
                .row(link("html", &to.html))
                .footer("anyone with a link can see it")
        } else {
            let id = self.id.clone();
            let make = Button::new("make-link", ButtonKind::Bordered)
                .label("make a link")
                .disabled(!writes || image.status != Status::Ready)
                .on_click(move |_, _, cx| {
                    library(cx).update(cx, |lib, cx| lib.share_photo(&id, cx));
                });
            links
                .row(FormRow::new("").control(make))
                .footer("only you can see it. anyone with a link could, even in a private album")
        };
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
        if let Some(details) = said(&image) {
            form = form.section(details);
        }
        let effects = (writes && image.set_effect.is_some() && image.thumb.is_some()).then(|| {
            Disclosure::new("effects", "picture effect")
                .child(Effects {
                    page: cx.entity(),
                    image: image.clone(),
                })
                .into_any_element()
        });
        let map = detail.as_ref().and_then(|d| d.map.as_ref());
        if let Some(place) = place::section(&image, map, writes, &look, window, cx) {
            form = form.section(place);
        }
        form = form
            .section(self.files(&image, detail.as_ref(), writes, &look, cx))
            .sections(effects)
            .section(links)
            .section(about);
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
                                                    "it goes to the trash, and its links stop"
                                                        .into(),
                                                ],
                                                note: Some(
                                                    "it can be put back from the web for 30 days"
                                                        .into(),
                                                ),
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
                                                    lib.trash_photos(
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
fn read_photo(library: &Entity<Library>, album: &str, id: &str, cx: &mut App) {
    library.update(cx, |lib, cx| {
        let href = lib
            .photos
            .get(id)
            .map(|d| d.photo.href.clone())
            .or_else(|| {
                let album = lib.details.get(album)?;
                Some(album.photos.iter().find(|i| i.id == id)?.href.clone())
            })
            .unwrap_or_else(|| format!("/api/photos/{id}"));
        lib.read_photo(&href, cx);
    });
}
