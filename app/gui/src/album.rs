//! One album: its pictures and videos as tiles, in its order; its share
//! link, privacy, title and description; uploads into it; and picking
//! several to move or delete.

use dither_client::api::{AlbumDetail, AlbumEdit, Image, Status};
use dither_client::upload::{clock, human};
use koan_kit::app::*;
use koan_kit::components::sheet::{self, Confirm};
use koan_kit::components::{
    Button, ButtonKind, Collection, CollectionSection, CollectionWidth, CopyButton, EmptyState,
    KoanContextMenu as _, MenuEntry, PageHeader, SectionHeading, SelectionBar, TileArt, TileGrid,
    Toggle,
};
use koan_kit::theme::{Icon, KoanStyled as _, Look, Tone, TypeRole};

use crate::albums::{art, count, sleeve, tile, title};
use crate::library::{Library, library};
use crate::pictures::pictures;
use crate::sending;
use crate::shell::{Route, back, go};

pub struct AlbumPage {
    id: String,
    library: Entity<Library>,
    width: CollectionWidth,
    /// Picking: the pictures picked, in the order they were.
    picking: Option<Vec<String>>,
    _watch: Vec<Subscription>,
}

impl AlbumPage {
    pub fn new(id: String, cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let watch = vec![
            cx.observe(&library, |_, _, cx| cx.notify()),
            cx.observe(&pictures(cx), |_, _, cx| cx.notify()),
        ];
        library.update(cx, |lib, cx| {
            let href = lib
                .album(&id)
                .map(|a| a.href.clone())
                .unwrap_or_else(|| format!("/api/albums/{id}"));
            lib.read_album(&href, cx);
        });
        Self {
            id,
            library,
            width: CollectionWidth::default(),
            picking: None,
            _watch: watch,
        }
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

    fn upload(&self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("upload".into()),
        });
        let id = self.id.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            this.update(cx, |page, cx| {
                page.library
                    .update(cx, |lib, cx| lib.upload(&id, paths, cx))
            })
            .ok();
        })
        .detach();
    }

    fn header(
        &self,
        detail: &AlbumDetail,
        writes: bool,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PageHeader {
        let album = &detail.album;
        let views = detail.views.all.views;
        let mut line = format!("{} · {}", count(album.count), human(album.bytes));
        if views > 0 {
            line.push_str(&format!(" · {views} views"));
        }
        let mut header = PageHeader::data(title(album)).detail(
            div()
                .text_role(TypeRole::Control, look)
                .text_color(look.text_color(Tone::Muted))
                .child(line),
        );
        if !album.description.trim().is_empty() {
            header = header.body(
                div()
                    .text_role(TypeRole::Body, look)
                    .text_color(look.text_color(Tone::Ink))
                    .child(album.description.clone()),
            );
        }
        if writes {
            header = header.action(
                Button::new("upload", ButtonKind::Prominent)
                    .icon(Icon::Add)
                    .label("upload")
                    .on_click(cx.listener(|page, _, _, cx| page.upload(cx))),
            );
        }
        if !album.private {
            header = header.action(CopyButton::new(
                "copy-link",
                "copy link",
                album.share.clone(),
            ));
        }
        if !writes {
            return header;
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
        header = header.action(
            Button::new("select", ButtonKind::Bordered)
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
                })),
        );
        let (id, name, description, has_cover) = (
            self.id.clone(),
            album.title.clone(),
            album.description.clone(),
            album.cover.is_some(),
        );
        header.trailing(
            div()
                .id("album-more")
                .koan_menu_on_press("album-more-menu", window, cx, move |menu, _, _| {
                    let (rename, describe, clear, cover, delete) =
                        (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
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
                    if has_cover {
                        menu = menu.item(MenuEntry::new("first picture as cover").on_click(
                            move |_, _, cx| {
                                library(cx).update(cx, |lib, cx| lib.set_cover(&cover, None, cx));
                            },
                        ));
                    }
                    menu.separator()
                        .item(MenuEntry::new("delete album…").destructive().on_click(
                            move |_, window, cx| {
                                let id = delete.clone();
                                sheet::confirm(
                                    Confirm {
                                        title: "delete this album?".into(),
                                        verb: "delete".into(),
                                        destructive: true,
                                        lines: vec![
                                            "the album and every picture in it, and their links"
                                                .into(),
                                        ],
                                        note: Some("this can't be undone".into()),
                                    },
                                    window,
                                    cx,
                                    move |cx| {
                                        library(cx).update(cx, |lib, cx| lib.delete_album(&id, cx));
                                        back(cx);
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
        image: &Image,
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
        let art = art(Some(&image.thumb), grid.side, true, window, cx);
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
                sleeve(art),
            )
            .codec(codec)
            .badge(badge)
            .pick(picked),
            name,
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
        let page_link = image.share.page.clone();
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
                    let mut menu = menu
                        .item(MenuEntry::new("open").on_click({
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
                        }))
                        .item(MenuEntry::new("copy link").icon(Icon::Copy).on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(link.clone()))
                            },
                        ));
                    if !writes {
                        return menu;
                    }
                    let order: Vec<String> = library(cx)
                        .read(cx)
                        .details
                        .get(&album)
                        .map(|d| d.images.iter().map(|i| i.id.clone()).collect())
                        .unwrap_or_default();
                    let (a1, a2, a3) = (album.clone(), album.clone(), album.clone());
                    let (o1, o2) = (order.clone(), order);
                    let entity = entity.clone();
                    menu = menu
                        .item(MenuEntry::new("set as cover").on_click(move |_, _, cx| {
                            let id = cover.clone();
                            library(cx).update(cx, |lib, cx| lib.set_cover(&a1, Some(id), cx));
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
        bar = bar.element(
            div()
                .id("move-to")
                .koan_menu_on_press("move-to-menu", window, cx, move |menu, _, _| {
                    let new = to_move.clone();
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
                                    let ids = new.clone();
                                    move |title, cx| {
                                        let ids = ids.clone();
                                        library(cx).update(cx, |lib, cx| {
                                            lib.move_images(ids, None, title, cx)
                                        });
                                        done.update(cx, |page, cx| {
                                            page.picking = None;
                                            cx.notify();
                                        })
                                        .ok();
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
                        menu = menu.item(MenuEntry::new(name.clone()).on_click(move |_, _, cx| {
                            let (id, ids) = (id.clone(), ids.clone());
                            library(cx).update(cx, |lib, cx| {
                                lib.move_images(ids, Some(id), String::new(), cx)
                            });
                            done.update(cx, |page, cx| {
                                page.picking = None;
                                cx.notify();
                            })
                            .ok();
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
                    lines: vec!["they and their links go from the server".into()],
                    note: Some("this can't be undone".into()),
                },
                window,
                cx,
                move |cx| {
                    let ids = ids.clone();
                    library(cx).update(cx, |lib, cx| lib.delete_images(ids, cx));
                    done.update(cx, |page, cx| {
                        page.picking = None;
                        cx.notify();
                    })
                    .ok();
                },
            );
        });
        Some(bar)
    }
}

impl Render for AlbumPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        let library = self.library.read(cx);
        let writes = library.writes();
        let detail = library.details.get(&self.id).cloned();
        let gone = detail.is_none()
            && library
                .albums
                .as_ref()
                .is_some_and(|a| !a.albums.iter().any(|a| a.id == self.id));
        let Some(detail) = detail else {
            let empty = if gone {
                EmptyState::new(Icon::Album, "this album is gone")
                    .detail("it was deleted, here or elsewhere")
            } else {
                EmptyState::new(Icon::Pending, "reading the album")
            };
            return Collection::new("album", &self.width)
                .empty(empty)
                .into_any_element();
        };
        let header = self.header(&detail, writes, &look, window, cx);
        let mut collection = Collection::new("album", &self.width).header(header);
        let rows = sending::rows(Some(&self.id), cx);
        if !rows.is_empty() {
            collection = collection.section(CollectionSection::rows(
                SectionHeading::new("sending").count(rows.len().to_string()),
                rows,
            ));
        }
        if detail.images.is_empty() {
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
                .images
                .iter()
                .map(|image| self.image_tile(image, &grid, writes, &look, window, cx))
                .collect();
            collection = collection.section(CollectionSection::tiles(
                SectionHeading::new("pictures").count(detail.images.len().to_string()),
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
