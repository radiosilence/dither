//! Every photo of the library, a day under another, the newest first: uploads
//! into it that go in no album, and picking several to export, to put in an
//! album or to delete. Only the rows in sight are made, and more of the
//! library is read as its end comes near.

use std::ops::Range;

use dither_client::api::Photo;
use dither_client::upload::human;
use koan_kit::app::*;
use koan_kit::components::sheet;
use koan_kit::components::{
    Button, ButtonKind, EmptyState, KoanContextMenu as _, MenuEntry, PageHeader, RowKind, RowList,
    RowListState, RowMetrics, SectionHeading, SelectionBar, Text, TileGrid, bar_inset,
};
use koan_kit::theme::{Icon, Look, Space, Tone, TypeRole};

use crate::albums::{count, delete, into_album, photo_grid, photo_tile, waiting};
use crate::export::{self, EXPORTS};
use crate::library::{Library, library};
use crate::pictures::pictures;
use crate::sending;
use crate::shell::{Route, follow_picture, go};

/// How many rows from the end of what has been read the next is asked for.
const AHEAD: usize = 12;

/// A line of the page: a day, or a row of the photos taken on it, by where
/// they stand in the library.
#[derive(Clone, Debug, PartialEq)]
enum Line {
    Day(String),
    Photos(Range<usize>),
}

/// `photos` a day under another, `columns` to a row.
fn lines(photos: &[Photo], columns: usize) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut from = 0;
    for day in photos.chunk_by(|a, b| a.day() == b.day()) {
        let end = from + day.len();
        lines.push(Line::Day(day[0].day()));
        lines.extend(
            (from..end)
                .step_by(columns.max(1))
                .map(|at| Line::Photos(at..end.min(at + columns.max(1)))),
        );
        from = end;
    }
    lines
}

pub struct PhotosPage {
    library: Entity<Library>,
    list: RowListState,
    lines: Vec<Line>,
    /// The grid the lines were last laid out on.
    grid: Option<TileGrid>,
    /// The rows in sight, as the list last told.
    shown: Range<usize>,
    /// Where the photos after those read are, as last laid out.
    next: Option<String>,
    /// Picking: the photos picked, in the order they were.
    picking: Option<Vec<String>>,
    _watch: Vec<Subscription>,
}

impl PhotosPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let watch = vec![
            cx.observe(&library, |page: &mut Self, library, cx| {
                // Signed out: nothing is left of what was picked.
                if library.read(cx).timeline.is_none() {
                    page.picking = None;
                }
                cx.notify();
            }),
            cx.observe(&pictures(cx), |_, _, cx| cx.notify()),
        ];
        let list = RowListState::new();
        list.set_lead(true, 0, RowKind::Heading);
        let page = cx.weak_entity();
        list.on_shown(move |shown, window, cx| {
            let page = page.clone();
            // Heard while the window draws, which asks and changes nothing.
            window.defer(cx, move |_, cx| {
                page.update(cx, |page, cx| page.scrolled(shown, cx)).ok();
            });
        });
        Self {
            library,
            list,
            lines: Vec::new(),
            grid: None,
            shown: 0..0,
            next: None,
            picking: None,
            _watch: watch,
        }
    }

    /// The path of the picture leading the page as it scrolls: `None` at its
    /// top.
    pub fn leading(&self, cx: &App) -> Option<String> {
        if self.shown.start == 0 {
            return None;
        }
        let at = self.lines[self.shown.start.min(self.lines.len())..]
            .iter()
            .find_map(|line| match line {
                Line::Photos(row) => Some(row.start),
                Line::Day(_) => None,
            })?;
        self.photos(cx).get(at)?.thumb.clone()
    }

    fn scrolled(&mut self, shown: Range<usize>, cx: &mut Context<Self>) {
        if shown == self.shown {
            return;
        }
        self.shown = shown;
        self.read_ahead(cx);
        cx.defer(follow_picture);
    }

    /// Asks for the next of the library once the end of what is read of it is
    /// near.
    fn read_ahead(&self, cx: &mut App) {
        if self.shown.end + AHEAD >= self.lines.len() {
            self.library.update(cx, |lib, cx| lib.read_on(cx));
        }
    }

    fn photos<'a>(&self, cx: &'a App) -> &'a [Photo] {
        self.library.read(cx).photos_of(None).unwrap_or_default()
    }

    fn pick(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(picked) = &mut self.picking {
            match picked.iter().position(|p| p == id) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(id.to_string()),
            }
            cx.notify();
        }
    }

    /// Lays the photos out again where they, or the room for them, changed.
    fn lay_out(&mut self, look: &Look, window: &Window, cx: &mut Context<Self>) {
        let grid = photo_grid(look, window);
        let lines = lines(self.photos(cx), grid.columns);
        if self.lines != lines {
            self.list.reset(lines.len(), RowKind::Heading);
            self.lines = lines;
        } else if self.grid != Some(grid) {
            self.list.remeasure_all();
        }
        self.grid = Some(grid);
        self.list.at_text_scale(look.scale.text);
        // More to read, learnt of while the end of the rest was in sight: no
        // scroll is coming to ask for it.
        let timeline = self.library.read(cx).timeline.as_ref();
        let next = timeline.and_then(|t| t.next.clone());
        if self.next != next {
            self.next = next;
            let page = cx.weak_entity();
            cx.defer(move |cx| {
                page.update(cx, |page, cx| page.read_ahead(cx)).ok();
            });
        }
    }

    fn header(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let library = self.library.read(cx);
        let writes = library.writes();
        let mut header = PageHeader::new("photos");
        if let Some(albums) = &library.albums {
            let usage = &albums.usage;
            header = header.detail(
                Text::new(TypeRole::Control)
                    .tone(Tone::Muted)
                    .child(format!("{} · {}", count(usage.photos), human(usage.bytes))),
            );
        }
        if writes {
            header = header.action(
                Button::new("upload", ButtonKind::Prominent)
                    .icon(Icon::Add)
                    .label("add photos")
                    .on_click(|_, _, cx| crate::photos::choose(cx, add)),
            );
            if crate::photos::FROM_PHOTOS {
                header = header.action(
                    Button::new("upload-files", ButtonKind::Bordered)
                        .label("from files")
                        .on_click(|_, _, cx| crate::photos::files(cx, add)),
                );
            }
        }
        if writes || EXPORTS {
            let picking = self.picking.is_some();
            header = header.action(
                Button::new("select", ButtonKind::Bordered)
                    .label(if picking { "done" } else { "select" })
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.picking = (!picking).then(Vec::new);
                        cx.notify();
                    })),
            );
        }
        let section = |title: &str, rows: Vec<AnyElement>| {
            (!rows.is_empty()).then(|| {
                div()
                    .child(
                        div()
                            .px(RowMetrics::page_margin(look))
                            .child(SectionHeading::new(title)),
                    )
                    .children(rows)
            })
        };
        div()
            .pt(RowMetrics::page_top(look))
            .child(div().px(RowMetrics::page_margin(look)).child(header))
            .children(section("sending", sending::rows(None, cx)))
            .children(section("exporting", export::rows(cx)))
            .into_any_element()
    }

    fn line(&self, at: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let look = Look::of(window, cx);
        let (Some(line), Some(grid)) = (self.lines.get(at), self.grid) else {
            return div().into_any_element();
        };
        let row = match line {
            Line::Day(day) => {
                return div()
                    .px(grid.inset)
                    .child(SectionHeading::new(day).id(SharedString::from(format!("day-{day}"))))
                    .into_any_element();
            }
            Line::Photos(row) => row.clone(),
        };
        let photos = self.photos(cx).get(row).unwrap_or_default().to_vec();
        let last = at + 1 == self.lines.len();
        div()
            .w_full()
            .px(grid.inset)
            .flex()
            .gap(grid.gap)
            .h(grid.row)
            .when(last, |d| d.mb(look.space(Space::Xl)))
            .children(
                photos
                    .iter()
                    .map(|photo| self.tile(photo, &grid, window, cx)),
            )
            .into_any_element()
    }

    fn tile(
        &self,
        photo: &Photo,
        grid: &TileGrid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let picked = self.picking.as_ref().map(|p| p.contains(&photo.id));
        let route = Route::Image {
            album: None,
            image: photo.id.clone(),
        };
        let (id, open) = (photo.id.clone(), route.clone());
        let page = cx.entity().downgrade();
        let photo = photo.clone();
        photo_tile(&photo, grid.side, picked, window, cx)
            .on_click(cx.listener(move |page, _, _, cx| {
                if page.picking.is_some() {
                    page.pick(&id, cx);
                } else {
                    go(open.clone(), cx);
                }
            }))
            .koan_context_menu(
                SharedString::from(format!("photo-menu-{}", photo.id)),
                window,
                cx,
                move |menu, _, _| {
                    let route = route.clone();
                    let mut menu = menu.item(
                        MenuEntry::new("open").on_click(move |_, _, cx| go(route.clone(), cx)),
                    );
                    if EXPORTS {
                        let photo = photo.clone();
                        menu = menu.item(
                            MenuEntry::new("export files…")
                                .on_click(move |_, _, cx| export::choose(vec![photo.clone()], cx)),
                        );
                    }
                    let (page, id) = (page.clone(), photo.id.clone());
                    menu.item(MenuEntry::new("select").on_click(move |_, _, cx| {
                        page.update(cx, |page, cx| {
                            page.picking = Some(vec![id.clone()]);
                            cx.notify();
                        })
                        .ok();
                    }))
                },
            )
            .into_any_element()
    }

    fn selection(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<SelectionBar> {
        let picked = self.picking.clone()?;
        let mut bar = SelectionBar::new(format!("{} picked", picked.len())).on_done(cx.listener(
            |page, _, _, cx| {
                page.picking = None;
                cx.notify();
            },
        ));
        if picked.is_empty() {
            return Some(bar);
        }
        if EXPORTS {
            let mut chosen = self.photos(cx).to_vec();
            chosen.retain(|p| picked.contains(&p.id));
            bar = bar.verb("export-picked", "export files…", move |_, _, cx| {
                export::choose(chosen.clone(), cx)
            });
        }
        if !self.library.read(cx).writes() {
            return Some(bar);
        }
        let done = {
            let page = cx.entity().downgrade();
            move |cx: &mut App| {
                page.update(cx, |page, cx| {
                    page.picking = None;
                    cx.notify();
                })
                .ok();
            }
        };
        let (ids, added) = (picked.clone(), done.clone());
        bar = bar.element(
            div()
                .id("add-to")
                .koan_menu_on_press("add-to-menu", window, cx, move |menu, _, cx| {
                    into_album(menu, None, &ids, added.clone(), cx)
                })
                .child(Button::new("add-to-button", ButtonKind::Text).label("add to album…")),
        );
        Some(bar.verb("delete-picked", "delete…", move |_, window, cx| {
            let (ids, done) = (picked.clone(), done.clone());
            sheet::confirm(delete(ids.len()), window, cx, move |cx| {
                let (ids, done) = (ids.clone(), done.clone());
                library(cx).update(cx, |lib, cx| lib.trash_photos(ids, cx, done, |_| {}));
            });
        }))
    }
}

/// Sends `files` to the library, into no album.
fn add(files: dither_client::upload::Files, cx: &mut App) {
    library(cx).update(cx, |lib, cx| lib.upload(None, files, cx));
}

impl Render for PhotosPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        if self.library.read(cx).timeline.is_none() {
            return waiting("photos-waiting", "reading your photos", &look);
        }
        self.lay_out(&look, window, cx);
        let body = if self.lines.is_empty() {
            div()
                .size_full()
                .flex()
                .flex_col()
                .pt(bar_inset(window, cx))
                .child(self.header(&look, cx))
                .child(
                    div().flex_1().flex().child(
                        EmptyState::new(Icon::Album, "no photos yet")
                            .detail("drop photos or videos on the window, or add them"),
                    ),
                )
                .into_any_element()
        } else {
            let (rows, head) = (cx.entity(), cx.entity());
            RowList::new(&self.list, move |at, window, cx| {
                rows.update(cx, |page, cx| page.line(at, window, cx))
            })
            .lead(move |window, cx| {
                let look = Look::of(window, cx);
                head.update(cx, |page, cx| page.header(&look, cx))
            })
            .under_bar()
            .named("photos")
            .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(body))
            .children(self.selection(window, cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn photos_stand_under_the_day_they_were_taken() {
        const DAY: i64 = 86_400_000;
        let photo = |at| Photo {
            at,
            ..Photo::default()
        };
        let photos = [3 * DAY + 2, 3 * DAY + 1, 3 * DAY, DAY - 1].map(photo);
        assert_eq!(
            lines(&photos, 2),
            [
                Line::Day("1970-01-04".into()),
                Line::Photos(0..2),
                Line::Photos(2..3),
                Line::Day("1970-01-01".into()),
                Line::Photos(3..4),
            ]
        );
        assert_eq!(lines(&[], 2), []);
    }
}
