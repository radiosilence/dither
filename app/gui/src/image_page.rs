//! One photo or video, laid out as the web's is: the picture as large as the
//! window leaves it, and beside it (under it in a narrow window) a panel with
//! its caption to edit, its links to copy and what its files say. A video plays
//! in the browser: GPUI draws no video, so its picture opens the file's page
//! there.

use dither_client::api::{Photo, PhotoDetail, Status, failure};
use dither_client::effects::{Effect, Look as Drawn, Pattern, Screen, Tweaks};
use dither_client::upload::{Phase, clock, human};
use koan_kit::app::*;
use koan_kit::components::sheet;
use koan_kit::components::{
    Button, ButtonKind, Clear, CopyText, Cover, CoverArt, DetailGroup, Disclosure, EmptyState,
    FieldState, Form, FormRow, FormSection, InputEvent, KoanContextMenu as _, Picker, ProgressBar,
    ProgressRow, Slider, Spinner, Stack, Text, TextArea, bar_inset, form_buttons, system_insets,
};
use koan_kit::theme::{Icon, Look, Space, Tone, TypeRole};

use crate::albums::{art, delete, into_album, title};
use crate::export::{self, EXPORTS};
use crate::library::{Library, library};
use crate::pictures::pictures;
use crate::sending;
use crate::share_out::{self, SHARES, outbound};
use crate::shell::{Route, back, go, showing, step};
use crate::{photos, place};

/// How often a picture or video the server is still making is read again
/// while it shows, besides what the change feed says.
const POLL: std::time::Duration = std::time::Duration::from_secs(5);

/// The side, in points, of the thumbnail that stands in for a picture while
/// its large copy comes.
const STAND_IN: f32 = 256.0;

/// The side, in points, of an effect's preview over its button: as wide as the
/// longest name's button, so the columns line up, and three to the panel.
const PREVIEW: f32 = 106.0;

/// The panel's width beside the picture, in points, and the narrowest window
/// that has room for both.
const PANEL: f32 = 380.0;
const BESIDE: f32 = 720.0;

/// The most of the window's height a picture takes with its panel under it.
const TALLEST: f32 = 0.62;

/// How near the end of the photos read of the library the next are asked for.
const AHEAD: usize = 10;

/// The room for an effect's adjustment's name, in points.
const ADJUSTMENT: f32 = 96.0;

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
    /// The album it was opened in; `None` for the library.
    album: Option<String>,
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
        div()
            .w_full()
            .pt(look.space(Space::S))
            .children(self.page.update(cx, effects))
    }
}

impl ImagePage {
    /// Reads the picture again from the server: it is showing once more.
    pub fn reload(&self, cx: &mut App) {
        read_photo(&self.library, self.album.as_deref(), &self.id, cx);
    }

    pub fn new(album: Option<String>, id: String, cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let watch = vec![
            cx.observe(&library, |_, _, cx| cx.notify()),
            cx.observe(&pictures(cx), |_, _, cx| cx.notify()),
            cx.observe(&outbound(cx), |_, _, cx| cx.notify()),
        ];
        read_photo(&library, album.as_deref(), &id, cx);
        if album.is_none() {
            library.update(cx, |lib, cx| {
                let Some(photos) = lib.photos_of(None) else {
                    return lib.read_timeline(cx);
                };
                let at = photos.iter().position(|p| p.id == id);
                if at.is_some_and(|at| at + AHEAD >= photos.len()) {
                    lib.read_on(cx);
                }
            });
        }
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
        here.or_else(|| self.listed(lib))?.thumb.clone()
    }

    /// The photo as the album or the library it is looked at in lists it.
    fn listed<'a>(&self, lib: &'a Library) -> Option<&'a Photo> {
        let photos = lib.photos_of(self.album.as_deref())?;
        photos.iter().find(|p| p.id == self.id)
    }

    fn route(&self, image: String) -> Route {
        Route::Image {
            album: self.album.clone(),
            image,
        }
    }

    /// Holds the picture as it shows now, to draw while the page slides
    /// away after deleting it.
    fn leave(&mut self, cx: &App) {
        let lib = self.library.read(cx);
        self.leaving = lib
            .photos
            .get(&self.id)
            .map(|d| (d.photo.clone(), Some(d.clone())))
            .or_else(|| Some((self.listed(lib)?.clone(), None)));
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
                    if showing(cx) == Some(page.route(page.id.clone())) {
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

    /// The photos before and after this one in its album's order or the
    /// library's.
    fn neighbours(&self, cx: &App) -> (Option<String>, Option<String>) {
        let lib = self.library.read(cx);
        let photos = lib.photos_of(self.album.as_deref()).unwrap_or_default();
        let Some(at) = photos.iter().position(|p| p.id == self.id) else {
            return (None, None);
        };
        let before = at.checked_sub(1).and_then(|at| photos.get(at));
        let id = |p: &Photo| p.id.clone();
        (before.map(id), photos.get(at + 1).map(id))
    }

    /// Where it stands in its album or in the library, for the toolbar.
    pub fn stands(&self, cx: &App) -> Option<String> {
        let lib = self.library.read(cx);
        let album = self.album.as_deref();
        let at = lib.photos_of(album)?.iter().position(|p| p.id == self.id)?;
        Some(format!("{} of {}", at + 1, lib.count_of(album)))
    }

    /// To the photo beside this one, `forward` or back.
    fn turn(&self, forward: bool, cx: &mut App) {
        let (before, after) = self.neighbours(cx);
        if let Some(image) = if forward { after } else { before } {
            step(self.route(image), cx);
        }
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
                .rows(3)
                .placeholder("add a caption")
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
                Stack::column()
                    .space(Space::S)
                    .child(Text::new(TypeRole::Fine).tone(Tone::Muted).child(*name))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_x(look.space(Space::Xs))
                            .gap_y(look.space(Space::S))
                            .children(buttons),
                    ),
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
            section = section.row(adjustment(name, slider, look));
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
            .row(adjustment("pattern", patterns, look))
            .row(adjustment("screen", screens, look));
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
                                lib.set_look(&id, drawn);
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

    /// What stands beside the picture, in the order the web has it. `said` is
    /// what is still to come of a picture that is already shown.
    #[allow(clippy::too_many_arguments)]
    fn panel(
        &mut self,
        image: &Photo,
        detail: Option<&PhotoDetail>,
        said: Option<AnyElement>,
        writes: bool,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut panel = Vec::new();
        if writes {
            let caption = self.caption(image, window, cx);
            panel.push(TextArea::new(&caption).label("caption").into_any_element());
        } else if !image.caption.trim().is_empty() {
            let caption = Text::new(TypeRole::Body).tone(Tone::Ink);
            panel.push(caption.child(image.caption.clone()).into_any_element());
        }
        panel.extend(said);
        panel.extend(self.share(image, look, cx));
        panel.push(self.links(image, writes, look).into_any_element());
        let facts = image.details.facts();
        if !facts.is_empty() {
            panel.push(DetailGroup::new("details").rows(facts).into_any_element());
        }
        let map = detail.and_then(|d| d.map.as_ref());
        if let Some(place) = place::section(image, map, writes, look, window, cx) {
            panel.push(place.into_any_element());
        }
        let files = self.files(image, detail, writes, look, cx);
        panel.push(files.into_any_element());
        panel.extend(self.found_in(detail, look, cx));
        if writes {
            panel.push(self.verbs(image, look, window, cx));
        }
        if writes && image.set_effect.is_some() && image.thumb.is_some() {
            panel.push(
                Disclosure::new("effects", "picture effect")
                    .child(Effects {
                        page: cx.entity(),
                        image: image.clone(),
                    })
                    .into_any_element(),
            );
        }
        panel.push(about(image, detail).into_any_element());
        panel
    }

    /// The links to it, or the way to make one.
    fn links(&self, image: &Photo, writes: bool, look: &Look) -> FormSection {
        let Some(to) = &image.links else {
            let id = self.id.clone();
            let make = Button::new("make-link", ButtonKind::Bordered)
                .label("make a link")
                .disabled(!writes || image.status != Status::Ready)
                .on_click(move |_, _, cx| {
                    library(cx).update(cx, |lib, cx| lib.share_photo(&id, cx));
                });
            return FormSection::titled("links")
                .row(form_buttons(vec![make.into_any_element()], look))
                .footer("only you can see it. anyone with a link could, even in a private album");
        };
        let link = |name: &'static str, text: &str| {
            let id = SharedString::from(format!("link-{name}"));
            FormRow::new(name)
                .compact()
                .stacked()
                .control(CopyText::new(id, text.to_string()))
        };
        FormSection::titled("links")
            .row(link("page", &to.page))
            .row(link("file", &to.file))
            .row(link("markdown", &to.markdown))
            .row(link("bbcode", &to.bbcode))
            .row(link("html", &to.html))
            .footer("anyone with a link can see it")
    }

    /// The albums it is in, besides the one it is looked at in.
    fn found_in(&self, detail: Option<&PhotoDetail>, look: &Look, cx: &App) -> Option<AnyElement> {
        let lib = self.library.read(cx);
        let albums: Vec<AnyElement> = detail?
            .albums
            .iter()
            .filter(|id| Some(*id) != self.album.as_ref())
            .filter_map(|id| lib.album(id))
            .map(|album| {
                let id = album.id.clone();
                Button::new(SharedString::from(format!("in-{id}")), ButtonKind::Link)
                    .text(title(album))
                    .on_click(move |_, _, cx| go(Route::Album(id.clone()), cx))
                    .into_any_element()
            })
            .collect();
        if albums.is_empty() {
            return None;
        }
        let word = if self.album.is_some() {
            "also in"
        } else {
            "in"
        };
        let word = Text::new(TypeRole::Fine).tone(Tone::Muted).child(word);
        let row = std::iter::once(word.into_any_element()).chain(albums);
        Some(form_buttons(row.collect(), look))
    }

    /// What can be done with it here.
    fn verbs(
        &self,
        image: &Photo,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut verbs = Vec::new();
        let here = self.route(self.id.clone());
        // Back from it once it is out of the album, unless another page shows
        // by then.
        let left = move |cx: &mut App| {
            if showing(cx).as_ref() == Some(&here) {
                back(cx);
            }
        };
        if let Some(album) = &self.album {
            let covers = self.library.read(cx).album(album);
            let is_cover = covers.is_some_and(|a| a.cover.as_ref() == Some(&self.id));
            let (album, id) = (album.clone(), self.id.clone());
            verbs.push(
                Button::new("set-cover", ButtonKind::Bordered)
                    .label(if is_cover {
                        "album cover"
                    } else {
                        "make cover"
                    })
                    .disabled(is_cover || image.status != Status::Ready)
                    .on_click(move |_, _, cx| {
                        let (album, id) = (album.clone(), id.clone());
                        library(cx).update(cx, |lib, cx| lib.set_cover(&album, id, cx));
                    })
                    .into_any_element(),
            );
        }
        let (from, ids) = (self.album.clone(), vec![self.id.clone()]);
        let moved = {
            let (left, moves) = (left.clone(), from.is_some());
            move |cx: &mut App| {
                if moves {
                    left(cx)
                }
            }
        };
        verbs.push(
            div()
                .id("into-album")
                .koan_menu_on_press("into-album-menu", window, cx, move |menu, _, cx| {
                    into_album(menu, from.as_deref(), &ids, moved.clone(), cx)
                })
                .child(
                    Button::new("into-album-button", ButtonKind::Bordered)
                        .icon(Icon::Album)
                        .label(if self.album.is_some() {
                            "move…"
                        } else {
                            "add to album…"
                        }),
                )
                .into_any_element(),
        );
        if let Some(album) = self.album.clone() {
            let id = self.id.clone();
            verbs.push(
                Button::new("remove", ButtonKind::Bordered)
                    .label("remove")
                    .help("out of this album. it stays in your library")
                    .on_click(move |_, _, cx| {
                        let (ids, left) = (vec![id.clone()], left.clone());
                        library(cx).update(cx, |lib, cx| lib.take_out(&album, ids, cx, left));
                    })
                    .into_any_element(),
            );
        }
        let this = cx.entity().downgrade();
        verbs.push(
            Button::new("delete", ButtonKind::Bordered)
                .label("delete…")
                .destructive(true)
                .on_click(move |_, window, cx| {
                    let page = this.clone();
                    sheet::confirm(delete(1), window, cx, move |cx| trash(&page, cx));
                })
                .into_any_element(),
        );
        form_buttons(verbs, look)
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
        let row = |name: &str, said: Option<String>, old: bool| {
            let tone = if old { Tone::Muted } else { Tone::Ink };
            Stack::row()
                .space(Space::M)
                .child(
                    div().flex_1().min_w_0().child(
                        Text::new(TypeRole::Fine)
                            .tone(tone)
                            .truncate()
                            .child(name.to_string()),
                    ),
                )
                .children(said.map(|said| Text::new(TypeRole::Fine).tone(Tone::Muted).child(said)))
        };
        let mut files = Stack::column().space(Space::S);
        match detail {
            Some(detail) if !detail.files.is_empty() => {
                let latest: Vec<&str> = detail.latest().map(|f| f.id.as_str()).collect();
                files = files.children(detail.files.iter().map(|file| {
                    let (size, old) = (human(file.bytes), !latest.contains(&file.id.as_str()));
                    let said = if old {
                        format!("replaced · {size}")
                    } else {
                        size
                    };
                    row(&file.name, Some(said), old)
                }));
            }
            // Only its album's word for it so far, or kept by an app that did
            // not read them.
            _ => files = files.child(row(&image.name, None, false)),
        }
        let mut section = FormSection::titled("files").row(files);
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
                            library(cx).update(cx, |lib, cx| {
                                lib.new_versions(album.as_deref(), &id, files, cx)
                            });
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
            section = section.row(form_buttons(buttons, look));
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

    /// The picture, as large as `room` lets it be.
    fn picture(
        &self,
        image: &Photo,
        room: Size<Pixels>,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let most_w = f32::from(room.width).max(160.0);
        let most_h = f32::from(room.height).max(160.0);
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

/// An effect's adjustment: its name, and the control it is set with.
fn adjustment(name: &'static str, control: impl IntoElement, look: &Look) -> impl IntoElement {
    Stack::row()
        .items_center()
        .child(
            div()
                .flex_none()
                .w(look.spaced(ADJUSTMENT))
                .child(Text::new(TypeRole::Meta).tone(Tone::Ink).child(name)),
        )
        .child(div().flex_1().min_w_0().child(control))
}

/// A button over the edge of the picture, on a ground that shows it on any.
fn over(button: Button, look: &Look) -> Div {
    div().bg(look.palette.bg.hsla().opacity(0.75)).child(button)
}

/// How the making of `photo` stands, `None` once there is nothing to say of
/// it.
fn standing(photo: &Photo, making: bool, progress: Option<u16>, look: &Look) -> Option<Stack> {
    if photo.status == Status::Failed {
        let why = failure(photo.failure.as_deref().unwrap_or_default());
        return Some(
            Stack::column().child(
                Text::new(TypeRole::Control)
                    .tone(Tone::Bad)
                    .child(format!("it couldn't be made: {why}")),
            ),
        );
    }
    if !making {
        // GPUI plays no video.
        let words = if photo.links.is_some() {
            "videos play in the browser: click it to open"
        } else {
            "videos play in the browser: make a link to open it"
        };
        return photo.is_video().then(|| {
            Stack::column().child(Text::new(TypeRole::Fine).tone(Tone::Muted).child(words))
        });
    }
    let what = if photo.is_video() { "video" } else { "photo" };
    let line = match progress {
        Some(p) => format!("processing the {what} on the server: {}%", p / 10),
        None => format!("processing the {what} on the server"),
    };
    let bar = progress.map(|p| ProgressBar::new("making-progress", Some(f32::from(p) / 1000.0)));
    Some(
        Stack::column()
            .space(Space::S)
            .child(
                Stack::row()
                    .space(Space::S)
                    .items_center()
                    .child(Spinner::new(look.spaced(16.0)).announced("making", &line))
                    .child(Text::new(TypeRole::Control).tone(Tone::Muted).child(line)),
            )
            .children(bar),
    )
}

/// What the server knows of `photo` itself: how often it was looked at, its
/// size and its length.
fn about(photo: &Photo, detail: Option<&PhotoDetail>) -> DetailGroup {
    let mut about = DetailGroup::new("about");
    if let Some(PhotoDetail { views, .. }) = detail {
        let (all, recent) = (views.all.views, views.recent.views);
        about = about.row("views", format!("{all} · {recent} this month"));
    }
    if photo.width > 0 {
        let (width, height, size) = (photo.width, photo.height, human(photo.bytes));
        about = about.row("size", format!("{width}×{height} · {size}"));
    }
    if let Some(ms) = photo.duration_ms {
        let sound = if photo.audio { "with sound" } else { "silent" };
        about = about.row("length", format!("{} · {sound}", clock(ms as f64 / 1000.0)));
    }
    if let Some(note) = photo.converted_note() {
        about = about.row("kept", note);
    } else if photo.as_recorded {
        about = about.row("kept", "as recorded");
    }
    about
}

/// Puts `page`'s photo in the trash, then goes back from it once what it was
/// listed in is read without it, and only from its own page: another may be
/// showing by then.
fn trash(page: &WeakEntity<ImagePage>, cx: &mut App) {
    let leaves = page.update(cx, |page, cx| {
        if page.leaving.is_some() {
            return None;
        }
        page.leave(cx);
        Some((page.id.clone(), page.route(page.id.clone())))
    });
    let Ok(Some((id, route))) = leaves else {
        return;
    };
    let (page, failed) = (page.clone(), page.clone());
    library(cx).update(cx, |lib, cx| {
        lib.trash_photos(
            vec![id],
            cx,
            move |cx| {
                if showing(cx) == Some(route) {
                    back(cx);
                } else {
                    stay(&page, cx);
                }
            },
            move |cx| stay(&failed, cx),
        )
    });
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
        let held = || Some((self.listed(lib)?.clone(), None));
        let leaving = || self.leaving.clone();
        let Some((mut image, detail)) = read.or_else(held).or_else(leaving) else {
            if lib.photos_of(self.album.as_deref()).is_none() {
                return crate::albums::waiting("photo-waiting", "reading the photo", &look);
            }
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    EmptyState::new(Icon::Album, "this photo is gone")
                        .detail("it was deleted or moved"),
                )
                .into_any_element();
        };
        // Read by itself it names its own link; its album's reaches it too.
        if image.links.is_none() {
            image.links = held().and_then(|(image, _)| image.links);
        }
        let making = !matches!(image.status, Status::Ready | Status::Failed);
        let progress = making
            .then(|| lib.progress.get(&image.id).copied().or(image.progress))
            .flatten();
        self.keep_polling(making, cx);

        let insets = system_insets(Clear::System, window);
        let bar = bar_inset(window, cx);
        let viewport = window.viewport_size();
        let width = viewport.width - insets.left - insets.right;
        let beside = !look.compact && width >= look.spaced(BESIDE);
        let margin = look.space(Space::L);
        let stage = if beside {
            Size {
                width: width - look.spaced(PANEL) - margin * 2.0,
                height: viewport.height - bar - insets.bottom - margin * 2.0,
            }
        } else {
            Size {
                width: width - margin * 2.0,
                height: viewport.height * TALLEST,
            }
        };
        let standing = standing(&image, making, progress, &look);
        // Where there is no picture to show, what became of it is in its place.
        let (shown, said) = match standing {
            Some(standing) if image.still().is_none() => {
                let words = div()
                    .w_full()
                    .max_w(look.spaced(PANEL))
                    .py(look.space(Space::Xl))
                    .child(standing);
                (words.into_any_element(), None)
            }
            standing => (
                self.picture(&image, stage, &look, window, cx),
                standing.map(IntoElement::into_any_element),
            ),
        };
        let (before, after) = self.neighbours(cx);
        let edge = || div().absolute().top_0().bottom_0().flex().items_center();
        let stage = div()
            .id("stage")
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .child(shown)
            .children(before.map(|_| {
                let previous = Button::icon_only("previous", Icon::Back, "previous (←)")
                    .on_click(cx.listener(|page, _, _, cx| page.turn(false, cx)));
                edge().left_0().child(over(previous, &look))
            }))
            .children(after.map(|_| {
                let next = Button::icon_only("next", Icon::Forward, "next (→)")
                    .on_click(cx.listener(|page, _, _, cx| page.turn(true, cx)));
                edge().right_0().child(over(next, &look))
            }));
        let panel = self.panel(&image, detail.as_ref(), said, writes, &look, window, cx);
        let page = if beside {
            div()
                .size_full()
                .pt(bar)
                .flex()
                .child(
                    stage
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .border_t(look.hairline)
                        .border_color(look.palette.rule.hsla()),
                )
                .child(
                    div()
                        .flex_none()
                        .w(look.spaced(PANEL))
                        .h_full()
                        .border_l(look.hairline)
                        .border_t(look.hairline)
                        .border_color(look.palette.rule.hsla())
                        .child(
                            Form::new(SharedString::from(format!("panel-{}", self.id)))
                                .sections(panel)
                                .build(&look),
                        ),
                )
                .into_any_element()
        } else {
            Form::new("photo-form")
                .section(stage.w_full())
                .sections(panel)
                .build(&look)
                .under_bar()
                .into_any_element()
        };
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
            .child(page)
            .into_any_element()
    }
}

/// Asks the server for photo `id`, looked at in `album`.
fn read_photo(library: &Entity<Library>, album: Option<&str>, id: &str, cx: &mut App) {
    library.update(cx, |lib, cx| {
        let href = lib
            .photos
            .get(id)
            .map(|d| d.photo.href.clone())
            .or_else(|| {
                let photos = lib.photos_of(album)?;
                Some(photos.iter().find(|p| p.id == id)?.href.clone())
            })
            .unwrap_or_else(|| format!("/api/photos/{id}"));
        lib.read_photo(&href, cx);
    });
}
