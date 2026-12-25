//! One album: its pictures and videos as tiles, in its order; its share
//! link, privacy, title and description; uploads into it; and picking
//! several to move or delete.

use dither_client::api::{AlbumDetail, AlbumEdit, Photo, Status};
use dither_client::upload::{clock, human};
use koan_kit::app::*;
use koan_kit::components::sheet::{self, Confirm};
use koan_kit::components::{
    Button, ButtonKind, Collection, CollectionSection, CollectionWidth, CopyButton, DragChip,
    DropTarget as _, EmptyState, KoanContextMenu as _, MenuEntry, PageHeader, RowMetrics,
    SectionHeading, SelectionBar, Text, TileArt, TileGrid, TileSleeve, Toggle, landed,
};
use koan_kit::theme::{Icon, Look, Tone, TypeRole};

use crate::albums::{art, count, tile, title};
use crate::export::{self, EXPORTS};
use crate::library::{Library, library};
use crate::pictures::pictures;
use crate::sending;
use crate::shell::{Route, back, follow_picture, go, showing};

/// Pictures dragged within an album, to put them elsewhere in its order:
/// the one under the pointer, or every one picked when it is among them.
#[derive(Clone)]
struct Moving {
    album: String,
    ids: Vec<String>,
    thumb: Option<String>,
    label: SharedString,
}

impl Moving {
    /// `order` with the moved pictures together at `onto`: after it when it
    /// stood after the first of them, before it otherwise, so a picture
    /// dragged one place along moves one place. `None` when nothing moves.
    fn order(&self, order: &[String], onto: &str) -> Option<Vec<String>> {
        if self.ids.iter().any(|id| id == onto) {
            return None;
        }
        let first = order.iter().position(|id| self.ids.contains(id))?;
        let target = order.iter().position(|id| id == onto)?;
        let (moving, mut rest): (Vec<String>, Vec<String>) =
            order.iter().cloned().partition(|id| self.ids.contains(id));
        let at = rest.iter().position(|id| id == onto)? + usize::from(target > first);
        rest.splice(at..at, moving);
        (rest != order).then_some(rest)
    }
}

/// What a drag of pictures shows: the first one's thumbnail and its name,
/// or how many.
struct MovingPreview {
    label: SharedString,
    thumb: Option<String>,
    at: Point<Pixels>,
}

impl Render for MovingPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        let side = RowMetrics::nav_art(&look);
        let chip = DragChip::new(self.label.clone())
            .sleeve(art(self.thumb.as_deref(), side, true, window, cx).cover);
        div().pl(self.at.x).pt(self.at.y).child(chip)
    }
}

/// The most waiting tiles drawn for an album not read yet: a screen or two,
/// which its pictures replace.
const WAITING_TILES: u64 = 60;

pub struct AlbumPage {
    id: String,
    library: Entity<Library>,
    width: CollectionWidth,
    /// Picking: the pictures picked, in the order they were.
    picking: Option<Vec<String>>,
    /// The album as it was when deleted here: what shows while the page
    /// slides away, rather than the album's absence.
    held: Option<AlbumDetail>,
    /// The picture leading the page as it scrolls; `None` at its top.
    leading: Option<usize>,
    /// Deleted here: the page goes back once the deletion is read back,
    /// and draws `held` until it has gone.
    leaving: bool,
    _watch: Vec<Subscription>,
}

impl AlbumPage {
    /// Reads the album again from the server: it is showing once more.
    pub fn reload(&self, cx: &mut App) {
        read_album(&self.library, &self.id, cx);
    }

    pub fn new(id: String, cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let watch = vec![
            cx.observe(&library, |_, _, cx| cx.notify()),
            cx.observe(&pictures(cx), |_, _, cx| cx.notify()),
            cx.observe(&crate::shared::shares(cx), |_, _, cx| cx.notify()),
        ];
        read_album(&library, &id, cx);
        Self {
            id,
            library,
            width: CollectionWidth::default(),
            picking: None,
            held: None,
            leading: None,
            leaving: false,
            _watch: watch,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// The path of the thumbnail of the picture leading the page as it
    /// scrolls; `None` at its top, and while that picture is being made.
    pub fn leading(&self, cx: &App) -> Option<String> {
        let detail = self.library.read(cx).details.get(&self.id)?;
        let image = detail.photos.get(self.leading?)?;
        image.thumb.clone()
    }

    /// The album's photos, in its order.
    fn photos(&self, cx: &App) -> Vec<Photo> {
        let details = &self.library.read(cx).details;
        details
            .get(&self.id)
            .map_or(Vec::new(), |d| d.photos.clone())
    }

    /// Pictures dragged onto `onto`, put there in the album's order.
    fn moved(&mut self, moving: &Moving, onto: &str, cx: &mut Context<Self>) {
        let Some(order) = self
            .library
            .read(cx)
            .details
            .get(&moving.album)
            .map(|d| d.photos.iter().map(|i| i.id.clone()).collect::<Vec<_>>())
        else {
            return;
        };
        let Some(ids) = moving.order(&order, onto) else {
            return;
        };
        landed(cx);
        let album = moving.album.clone();
        self.library
            .update(cx, |lib, cx| lib.reorder(&album, ids, cx));
    }

    fn pick(&mut self, image: &str, cx: &mut Context<Self>) {
        if let Some(picked) = &mut self.picking {
            match picked.iter().position(|p| p == image) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(image.to_string()),
            }
            cx.notify();
        }
    }

    /// Asks for pictures and videos (Photos on a phone), or with `files`
    /// for files, and sends them here.
    fn upload(&self, files: bool, cx: &mut Context<Self>) {
        let id = self.id.clone();
        let then = move |files, cx: &mut App| {
            library(cx).update(cx, |lib, cx| lib.upload(&id, files, cx));
        };
        if files {
            crate::photos::files(cx, then);
        } else {
            crate::photos::choose(cx, then);
        }
    }

    fn header(
        &self,
        detail: &AlbumDetail,
        writes: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PageHeader {
        let album = &detail.album;
        let views = detail.views.all.views;
        let mut line = format!("{} · {}", count(album.count), human(album.bytes));
        if views > 0 {
            line.push_str(&format!(" · {views} views"));
        }
        let mut header = PageHeader::data(title(album))
            .detail(Text::new(TypeRole::Control).tone(Tone::Muted).child(line));
        if !album.description.trim().is_empty() {
            header = header.body(
                Text::new(TypeRole::Body)
                    .tone(Tone::Ink)
                    .child(album.description.clone()),
            );
        }
        if writes {
            header = header.action(
                Button::new("upload", ButtonKind::Prominent)
                    .icon(Icon::Add)
                    .label("upload")
                    .on_click(cx.listener(|page, _, _, cx| page.upload(false, cx))),
            );
            if crate::photos::FROM_PHOTOS {
                header = header.action(
                    Button::new("upload-files", ButtonKind::Bordered)
                        .label("from files")
                        .on_click(cx.listener(|page, _, _, cx| page.upload(true, cx))),
                );
            }
        }
        if let Some(share) = crate::shared::shares(cx).read(cx).unposted(&album.id) {
            // Shared from another app and not posted yet: its compose
            // screen says what it is.
            let name = share.name.clone();
            header = header.action(
                Button::new("finish-post", ButtonKind::Prominent)
                    .label("finish posting")
                    .on_click(move |_, _, cx| go(Route::Compose(name.clone()), cx)),
            );
        }
        if let Some(share) = album.share.clone() {
            if crate::share_out::SHARES {
                let link = share.clone();
                header = header.action(
                    Button::new("share", ButtonKind::Prominent)
                        .icon(Icon::Share)
                        .label("share")
                        .on_click(move |_, _, cx| crate::share_out::link(&link, cx)),
                );
            }
            header = header.action(CopyButton::new("copy-link", "copy link", share));
        }
        let select = Button::new("select", ButtonKind::Bordered)
            .label(if self.picking.is_some() {
                "done"
            } else {
                "select"
            })
            .on_click(cx.listener(|page, _, _, cx| {
                page.picking = match page.picking {
                    Some(_) => None,
                    None => Some(Vec::new()),
                };
                cx.notify();
            }));
        if !writes {
            if EXPORTS {
                let page = cx.entity().downgrade();
                let export = Button::new("export", ButtonKind::Bordered)
                    .label("export files…")
                    .on_click(move |_, _, cx| {
                        let all = page.read_with(cx, |page, cx| page.photos(cx));
                        export::choose(all.unwrap_or_default(), cx);
                    });
                header = header.action(select).action(export);
            }
            return header;
        }
        if !album.private {
            let accepts = album.accepts_hearts;
            let id = self.id.clone();
            header = header.action(
                Toggle::new(
                    "allow-hearts",
                    format!("allow hearts · ♥ {}", album.hearts),
                    accepts,
                )
                .on_change(move |on, _, cx| {
                    let edit = AlbumEdit {
                        accepts_hearts: Some(*on),
                        ..Default::default()
                    };
                    library(cx).update(cx, |lib, cx| lib.edit_album(&id, edit, cx));
                }),
            );
        }
        let (id, private) = (self.id.clone(), album.private);
        header = header.action(Toggle::new("private", "private", private).on_change(
            move |on, _, cx| {
                let edit = AlbumEdit {
                    private: Some(*on),
                    ..Default::default()
                };
                library(cx).update(cx, |lib, cx| lib.edit_album(&id, edit, cx));
            },
        ));
        header = header.action(select);
        let (id, name, description) = (
            self.id.clone(),
            album.title.clone(),
            album.description.clone(),
        );
        let this = cx.entity().downgrade();
        // With the other verbs, not trailing: on a phone the header stacks,
        // and a trailing menu sat alone on a row of its own.
        header.action(
            div()
                .id("album-more")
                .koan_menu_on_press("album-more-menu", window, cx, move |menu, _, _| {
                    let (rename, describe, clear, delete) =
                        (id.clone(), id.clone(), id.clone(), id.clone());
                    let page = this.clone();
                    let (name, described) = (name.clone(), description.clone());
                    let mut menu = menu
                        .item(MenuEntry::new("rename…").on_click(move |_, window, cx| {
                            let id = rename.clone();
                            sheet::name(
                                "rename album",
                                "rename",
                                &name,
                                |t| vec![format!("the album becomes “{t}”").into()],
                                window,
                                cx,
                                move |title, cx| {
                                    let edit = AlbumEdit {
                                        title: Some(title),
                                        ..Default::default()
                                    };
                                    library(cx).update(cx, |lib, cx| lib.edit_album(&id, edit, cx));
                                },
                            );
                        }))
                        .item(MenuEntry::new("describe…").on_click(move |_, window, cx| {
                            let id = describe.clone();
                            let described = described.clone();
                            sheet::name(
                                "describe album",
                                "save",
                                &described,
                                |_| vec!["shown under its title, on its shared page too".into()],
                                window,
                                cx,
                                move |text, cx| {
                                    let edit = AlbumEdit {
                                        description: Some(text),
                                        ..Default::default()
                                    };
                                    library(cx).update(cx, |lib, cx| lib.edit_album(&id, edit, cx));
                                },
                            );
                        }));
                    if !description.trim().is_empty() {
                        menu = menu.item(MenuEntry::new("clear description").on_click(
                            move |_, _, cx| {
                                let edit = AlbumEdit {
                                    description: Some(String::new()),
                                    ..Default::default()
                                };
                                library(cx).update(cx, |lib, cx| lib.edit_album(&clear, edit, cx));
                            },
                        ));
                    }
                    if EXPORTS {
                        let page = page.clone();
                        menu =
                            menu.item(MenuEntry::new("export files…").on_click(move |_, _, cx| {
                                let all = page.read_with(cx, |page, cx| page.photos(cx));
                                export::choose(all.unwrap_or_default(), cx);
                            }));
                    }
                    menu.separator()
                        .item(MenuEntry::new("delete album…").destructive().on_click(
                            move |_, window, cx| {
                                let id = delete.clone();
                                let page = page.clone();
                                sheet::confirm(
                                    Confirm {
                                        title: "delete this album?".into(),
                                        verb: "delete".into(),
                                        destructive: true,
                                        lines: vec!["the album and its links".into()],
                                        note: Some("its pictures stay in your library".into()),
                                    },
                                    window,
                                    cx,
                                    move |cx| {
                                        let id = id.clone();
                                        let page = page.clone();
                                        let failed = page.clone();
                                        let deleting = page.update(cx, |page, cx| {
                                            if page.leaving {
                                                return true;
                                            }
                                            let lib = page.library.read(cx);
                                            page.held =
                                                lib.details.get(&page.id).cloned().or_else(|| {
                                                    let album = lib.album(&page.id)?.clone();
                                                    Some(AlbumDetail {
                                                        album,
                                                        ..AlbumDetail::default()
                                                    })
                                                });
                                            page.leaving = true;
                                            false
                                        });
                                        if matches!(deleting, Ok(true)) {
                                            return;
                                        }
                                        let left = Route::Album(id.clone());
                                        // Back only once the albums are read
                                        // without it, so the list it goes back
                                        // to is already right.
                                        library(cx).update(cx, |lib, cx| {
                                            lib.delete_album(
                                                &id,
                                                cx,
                                                move |cx| {
                                                    // Left while it was being deleted: nothing to
                                                    // go back from, and if it is come back to it
                                                    // says it is gone.
                                                    if showing(cx) == Some(left) {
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
                            },
                        ))
                })
                .child(Button::icon_only("album-more-button", Icon::More, "more")),
        )
    }

    fn image_tile(
        &self,
        image: &Photo,
        grid: &TileGrid,
        writes: bool,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let progress = self
            .library
            .read(cx)
            .progress
            .get(&image.id)
            .copied()
            .or(image.progress);
        let badge = match image.status {
            Status::Ready => None,
            Status::Failed => Some("failed".into()),
            _ => Some(match progress {
                Some(p) => format!("making {}%", p / 10).into(),
                None => "making".into(),
            }),
        };
        let codec = image
            .duration_ms
            .map(|ms| clock(ms as f64 / 1000.0).into())
            .or_else(|| image.animated.then(|| "gif".into()));
        let picked = self.picking.as_ref().map(|p| p.contains(&image.id));
        // The worker makes the thumbnail: until it has, there is none to
        // ask for.
        let sleeve = match image.status {
            Status::Ready => art(image.thumb.as_deref(), grid.side, true, window, cx).sleeve(),
            Status::Failed => TileSleeve::Missing,
            _ => TileSleeve::Loading,
        };
        let name = if image.caption.trim().is_empty() {
            image.name.clone()
        } else {
            image.caption.clone()
        };
        let line = format!("{} · {}×{}", human(image.bytes), image.width, image.height);
        let id = image.id.clone();
        let album = self.id.clone();
        let element = tile(
            TileArt::new(
                SharedString::from(format!("image-art-{id}")),
                grid.side,
                sleeve,
            )
            .codec(codec)
            .badge(badge)
            .pick(picked),
            grid.side,
            name.clone(),
            line,
            look,
        )
        .id(SharedString::from(format!("image-{id}")))
        .cursor_pointer()
        .on_click(cx.listener({
            let (id, album) = (id.clone(), album.clone());
            move |page, _, _, cx| {
                if page.picking.is_some() {
                    page.pick(&id, cx);
                } else {
                    go(
                        Route::Image {
                            album: album.clone(),
                            image: id.clone(),
                        },
                        cx,
                    );
                }
            }
        }));
        // Dragged onto another tile, it moves there in the album's order:
        // with every picture picked, when it is one of them.
        let element = if writes {
            let ids = match &self.picking {
                Some(picked) if picked.contains(&image.id) => picked.clone(),
                _ => vec![image.id.clone()],
            };
            let label = match ids.len() {
                1 => name.clone().into(),
                n => count(n as u64).into(),
            };
            let moving = Moving {
                album: self.id.clone(),
                ids,
                thumb: image.thumb.clone(),
                label,
            };
            let onto = image.id.clone();
            element
                .on_drag(moving, |moving: &Moving, at, _, cx| {
                    let (label, thumb) = (moving.label.clone(), moving.thumb.clone());
                    cx.new(|_| MovingPreview { label, thumb, at })
                })
                .drop_highlight::<Moving>(look)
                .on_drop(
                    cx.listener(move |page, moving: &Moving, _, cx| page.moved(moving, &onto, cx)),
                )
        } else {
            element
        };
        let page_link = image.links.as_ref().map(|l| l.page.clone());
        let entity = cx.entity().downgrade();
        element
            .koan_context_menu(
                SharedString::from(format!("image-menu-{id}")),
                window,
                cx,
                move |menu, _, cx| {
                    let (open, cover, first, last, del) =
                        (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
                    let (album, link) = (album.clone(), page_link.clone());
                    let mut menu = menu.item(MenuEntry::new("open").on_click({
                        let album = album.clone();
                        move |_, _, cx| {
                            go(
                                Route::Image {
                                    album: album.clone(),
                                    image: open.clone(),
                                },
                                cx,
                            )
                        }
                    }));
                    if let Some(link) = link {
                        menu = menu.item(MenuEntry::new("copy link").icon(Icon::Copy).on_click(
                            move |_, _, cx| {
                                cx.write_clipboard(
                                    ClipboardKind::Standard,
                                    ClipboardItem::new_string(link.clone()),
                                )
                            },
                        ));
                    }
                    if EXPORTS {
                        let (page, id) = (entity.clone(), id.clone());
                        menu =
                            menu.item(MenuEntry::new("export files…").on_click(move |_, _, cx| {
                                let ids = std::slice::from_ref(&id);
                                export::choose(photos(&page, ids, cx), cx);
                            }));
                    }
                    if !writes {
                        return menu;
                    }
                    let order: Vec<String> = library(cx)
                        .read(cx)
                        .details
                        .get(&album)
                        .map(|d| d.photos.iter().map(|i| i.id.clone()).collect())
                        .unwrap_or_default();
                    let (a1, a2, a3) = (album.clone(), album.clone(), album.clone());
                    let (o1, o2) = (order.clone(), order);
                    let entity = entity.clone();
                    menu = menu
                        .item(MenuEntry::new("set as cover").on_click(move |_, _, cx| {
                            let id = cover.clone();
                            library(cx).update(cx, |lib, cx| lib.set_cover(&a1, id, cx));
                        }))
                        .item(
                            MenuEntry::new("move to the start").on_click(move |_, _, cx| {
                                let mut ids: Vec<String> =
                                    o1.iter().filter(|i| **i != first).cloned().collect();
                                ids.insert(0, first.clone());
                                library(cx).update(cx, |lib, cx| lib.reorder(&a2, ids, cx));
                            }),
                        )
                        .item(MenuEntry::new("move to the end").on_click(move |_, _, cx| {
                            let mut ids: Vec<String> =
                                o2.iter().filter(|i| **i != last).cloned().collect();
                            ids.push(last.clone());
                            library(cx).update(cx, |lib, cx| lib.reorder(&a3, ids, cx));
                        }))
                        .item(MenuEntry::new("select").on_click(move |_, _, cx| {
                            let id = del.clone();
                            entity
                                .update(cx, |page, cx| {
                                    page.picking = Some(vec![id]);
                                    cx.notify();
                                })
                                .ok();
                        }));
                    menu
                },
            )
            .into_any_element()
    }

    fn selection(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<SelectionBar> {
        let picked = self.picking.clone()?;
        let n = picked.len();
        let mut bar = SelectionBar::new(match n {
            1 => "1 picked".to_string(),
            n => format!("{n} picked"),
        })
        .on_done(cx.listener(|page, _, _, cx| {
            page.picking = None;
            cx.notify();
        }));
        if n == 0 {
            return Some(bar);
        }
        if EXPORTS {
            let (page, picked) = (cx.entity().downgrade(), picked.clone());
            bar = bar.verb("export-picked", "export files…", move |_, _, cx| {
                export::choose(photos(&page, &picked, cx), cx);
            });
        }
        if !self.library.read(cx).writes() {
            return Some(bar);
        }
        let here = self.id.clone();
        let others: Vec<(String, String)> = self
            .library
            .read(cx)
            .albums
            .as_ref()
            .map(|a| {
                a.albums
                    .iter()
                    .filter(|a| a.id != here)
                    .map(|a| (a.id.clone(), title(a)))
                    .collect()
            })
            .unwrap_or_default();
        let entity = cx.entity().downgrade();
        let to_move = picked.clone();
        let from = self.id.clone();
        bar = bar.element(
            div()
                .id("move-to")
                .koan_menu_on_press("move-to-menu", window, cx, move |menu, _, _| {
                    let new = to_move.clone();
                    let here = from.clone();
                    let done = entity.clone();
                    let mut menu = menu.item(MenuEntry::new("a new album…").on_click(
                        move |_, window, cx| {
                            let (ids, done) = (new.clone(), done.clone());
                            sheet::name(
                                "move to a new album",
                                "move",
                                "",
                                move |t| {
                                    vec![
                                        format!(
                                            "{} into a new album, “{t}”",
                                            count(ids.len() as u64)
                                        )
                                        .into(),
                                    ]
                                },
                                window,
                                cx,
                                {
                                    let (here, ids) = (here.clone(), new.clone());
                                    move |title, cx| {
                                        let (here, ids) = (here.clone(), ids.clone());
                                        let done = picked_out(&done);
                                        library(cx).update(cx, |lib, cx| {
                                            lib.move_photos(here, ids, None, title, cx, done)
                                        });
                                    }
                                },
                            );
                        },
                    ));
                    if !others.is_empty() {
                        menu = menu.separator();
                    }
                    for (id, name) in &others {
                        let (id, ids, done) = (id.clone(), to_move.clone(), entity.clone());
                        let here = from.clone();
                        menu = menu.item(MenuEntry::new(name.clone()).on_click(move |_, _, cx| {
                            let (here, id, ids) = (here.clone(), id.clone(), ids.clone());
                            let done = picked_out(&done);
                            library(cx).update(cx, |lib, cx| {
                                lib.move_photos(here, ids, Some(id), String::new(), cx, done)
                            });
                        }));
                    }
                    menu
                })
                .child(Button::new("move-to-button", ButtonKind::Text).label("move to…")),
        );
        let entity = cx.entity().downgrade();
        bar = bar.verb("delete-picked", "delete…", move |_, window, cx| {
            let (ids, done) = (picked.clone(), entity.clone());
            sheet::confirm(
                Confirm {
                    title: format!("delete {}?", count(ids.len() as u64)).into(),
                    verb: "delete".into(),
                    destructive: true,
                    lines: vec!["they go to the trash, and their links stop".into()],
                    note: Some("they can be put back from the web for 30 days".into()),
                },
                window,
                cx,
                move |cx| {
                    let (ids, done) = (ids.clone(), picked_out(&done));
                    library(cx).update(cx, |lib, cx| lib.trash_photos(ids, cx, done, |_| {}));
                },
            );
        });
        Some(bar)
    }
}

/// The photos of `page`'s album among `ids`.
fn photos(page: &WeakEntity<AlbumPage>, ids: &[String], cx: &App) -> Vec<Photo> {
    let mut photos = page
        .read_with(cx, |page, cx| page.photos(cx))
        .unwrap_or_default();
    photos.retain(|p| ids.contains(&p.id));
    photos
}

impl Render for AlbumPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        let library = self.library.read(cx);
        let writes = library.writes();
        let mut detail = library.details.get(&self.id).cloned();
        if self.leaving {
            // Deleted here and sliding away: drawn as it was until gone.
            detail = detail.or_else(|| self.held.clone());
        }
        let gone = detail.is_none()
            && library
                .albums
                .as_ref()
                .is_some_and(|a| !a.albums.iter().any(|a| a.id == self.id));
        if gone {
            return Collection::new("album", &self.width)
                .under_bar()
                .empty(
                    EmptyState::new(Icon::Album, "this album is gone")
                        .detail("it was deleted, here or elsewhere"),
                )
                .into_any_element();
        }
        // Not read yet, which the albums read ahead make rare: drawn from the
        // albums' list, a waiting tile for each picture it says there are,
        // so the page is whole at once and its pictures arrive in place.
        let (detail, waiting) = match (detail, library.album(&self.id).cloned()) {
            (Some(detail), _) => (detail, None),
            (None, Some(album)) => {
                let count = album.count.min(WAITING_TILES) as usize;
                let detail = AlbumDetail {
                    album,
                    ..AlbumDetail::default()
                };
                (detail, Some(count))
            }
            (None, None) => {
                return crate::albums::waiting("album-waiting", "reading the album", &look);
            }
        };
        let header = self.header(&detail, writes, window, cx);
        let mut collection = Collection::new("album", &self.width)
            .under_bar()
            .on_leading({
                let page = cx.entity().downgrade();
                move |leading, _, cx| {
                    page.update(cx, |page, _| page.leading = leading).ok();
                    follow_picture(cx);
                }
            })
            .header(header);
        let rows = sending::rows(Some(&self.id), cx);
        if !rows.is_empty() {
            collection = collection.section(CollectionSection::rows(
                SectionHeading::new("sending").count(rows.len().to_string()),
                rows,
            ));
        }
        let rows = export::rows(cx);
        if !rows.is_empty() {
            collection = collection.section(CollectionSection::rows(
                SectionHeading::new("exporting"),
                rows,
            ));
        }
        if let Some(count) = waiting.filter(|n| *n > 0) {
            let grid = self
                .width
                .grid(&look)
                .unwrap_or_else(|| TileGrid::for_width(look.spaced(900.0), &look.scale));
            let tiles: Vec<AnyElement> = (0..count)
                .map(|n| {
                    let art = TileArt::new(
                        SharedString::from(format!("image-waiting-{n}")),
                        grid.side,
                        TileSleeve::Loading,
                    );
                    // A space holds each line's height for the words to come.
                    tile(art, grid.side, "\u{a0}".into(), "\u{a0}".into(), &look).into_any_element()
                })
                .collect();
            collection = collection.section(CollectionSection::tiles(
                SectionHeading::new("pictures").count(detail.album.count.to_string()),
                grid,
                tiles,
            ));
        } else if detail.photos.is_empty() {
            collection = collection.empty(
                EmptyState::new(Icon::Album, "nothing in it yet")
                    .detail("drop pictures or videos on the window, or upload them"),
            );
        } else {
            let grid = self
                .width
                .grid(&look)
                .unwrap_or_else(|| TileGrid::for_width(look.spaced(900.0), &look.scale));
            let tiles: Vec<AnyElement> = detail
                .photos
                .iter()
                .map(|image| self.image_tile(image, &grid, writes, &look, window, cx))
                .collect();
            collection = collection.section(CollectionSection::tiles(
                SectionHeading::new("pictures").count(detail.photos.len().to_string()),
                grid,
                tiles,
            ));
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(collection))
            .children(self.selection(window, cx))
            .into_any_element()
    }
}

/// `page` is not leaving after all: it draws what the library holds.
fn stay(page: &WeakEntity<AlbumPage>, cx: &mut App) {
    page.update(cx, |page, cx| {
        page.leaving = false;
        page.held = None;
        cx.notify();
    })
    .ok();
}

/// Ends picking on `page`, once what was done to the pictures picked has
/// been read back: the picks stay until the pictures have moved.
fn picked_out(page: &WeakEntity<AlbumPage>) -> impl FnOnce(&mut App) + 'static {
    let page = page.clone();
    move |cx| {
        page.update(cx, |page, cx| {
            page.picking = None;
            cx.notify();
        })
        .ok();
    }
}

/// Asks the server for album `id`, its pictures included.
fn read_album(library: &Entity<Library>, id: &str, cx: &mut App) {
    library.update(cx, |lib, cx| {
        let href = lib
            .album(id)
            .map(|a| a.href.clone())
            .unwrap_or_else(|| format!("/api/albums/{id}"));
        lib.read_album(&href, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::Moving;

    fn ids(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    fn moving(picked: &str) -> Moving {
        Moving {
            album: "a".into(),
            ids: ids(picked),
            thumb: None,
            label: "".into(),
        }
    }

    #[test]
    fn a_picture_dragged_along_lands_after_the_one_it_is_dropped_on() {
        let order = ids("p q r s");
        assert_eq!(moving("p").order(&order, "q"), Some(ids("q p r s")));
        assert_eq!(moving("p").order(&order, "s"), Some(ids("q r s p")));
    }

    #[test]
    fn a_picture_dragged_back_lands_before_the_one_it_is_dropped_on() {
        let order = ids("p q r s");
        assert_eq!(moving("s").order(&order, "q"), Some(ids("p s q r")));
        assert_eq!(moving("s").order(&order, "p"), Some(ids("s p q r")));
    }

    #[test]
    fn pictures_picked_apart_move_together_in_their_order() {
        let order = ids("p q r s t");
        assert_eq!(moving("t p").order(&order, "r"), Some(ids("q r p t s")));
        assert_eq!(moving("q s").order(&order, "p"), Some(ids("q s p r t")));
    }

    #[test]
    fn a_drop_on_itself_or_one_changing_nothing_moves_nothing() {
        let order = ids("p q r");
        assert_eq!(moving("p q").order(&order, "q"), None);
        assert_eq!(
            moving("q").order(&order, "p").as_deref(),
            Some(&ids("q p r")[..])
        );
        assert_eq!(moving("x").order(&order, "p"), None);
    }
}
