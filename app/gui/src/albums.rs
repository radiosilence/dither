//! The albums: a tile for each, its cover and its count, newest first; a
//! new album, named or made from files picked or dropped; the uploads
//! going anywhere.

use dither_client::api::{Album, Photo, Status};
use dither_client::upload::{clock, human};
use koan_kit::app::a11y::Role;
use koan_kit::app::*;
use koan_kit::components::sheet::{self, Confirm};
use koan_kit::components::{
    Button, ButtonKind, Clear, Collection, CollectionSection, CollectionWidth, CoverArt,
    EmptyState, Menu, MenuEntry, PageHeader, RowMetrics, SectionHeading, Spinner, Text, TileArt,
    TileGrid, TileSleeve, system_insets,
};
use koan_kit::theme::{Icon, Look, Space, Tone, TypeRole};

use crate::export;
use crate::library::{Library, library};
use crate::pictures::{Art, pictures};
use crate::sending;
use crate::shell::{Route, go};

pub struct AlbumsPage {
    library: Entity<Library>,
    width: CollectionWidth,
    _watch: Vec<Subscription>,
}

impl AlbumsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let watch = vec![
            cx.observe(&library, |_, _, cx| cx.notify()),
            cx.observe(&pictures(cx), |_, _, cx| cx.notify()),
        ];
        Self {
            library,
            width: CollectionWidth::default(),
            _watch: watch,
        }
    }
}

/// Asks for a title, then makes the album and opens it.
pub fn new_album(window: &mut Window, cx: &mut App) {
    sheet::name(
        "new album",
        "make",
        "",
        |title| vec![format!("an album called “{title}”, private until shared").into()],
        window,
        cx,
        |title, cx| {
            library(cx).update(cx, |lib, cx| {
                lib.create_album(title, Vec::new(), cx, |id, cx| go(Route::Album(id), cx))
            })
        },
    );
}

/// Asks for pictures and videos (Photos on a phone), then makes an album of
/// them and opens it.
pub fn upload_new(cx: &mut App) {
    crate::photos::choose(cx, into_new_album);
}

/// Asks for files (the Files app on a phone), then makes an album of them.
fn upload_files_new(cx: &mut App) {
    crate::photos::files(cx, into_new_album);
}

fn into_new_album(files: dither_client::upload::Files, cx: &mut App) {
    library(cx).update(cx, |lib, cx| {
        lib.create_album(String::new(), files, cx, |id, cx| go(Route::Album(id), cx))
    });
}

/// A picture's art at `side` points, fetched for the window's scale; cut
/// square for a tile with `square`.
pub fn art(path: Option<&str>, side: Pixels, square: bool, window: &Window, cx: &mut App) -> Art {
    let Some(path) = path.filter(|p| !p.is_empty()) else {
        return Art {
            cover: CoverArt::Missing,
            arrival: None,
        };
    };
    let pixels = (f32::from(side) * window.scale_factor()).ceil() as u32;
    pictures(cx).update(cx, |p, cx| {
        p.art(path, pixels, square, Default::default(), cx)
    })
}

/// A tile: its art over a line in `Control` and one in `Meta`.
/// A tile as wide as its art, `side`: the title and line are cut to it
/// rather than widening the tile, and with it the grid.
pub fn tile(art: TileArt, side: Pixels, title: String, line: String, look: &Look) -> Div {
    div()
        .w(side)
        .flex()
        .flex_col()
        .gap(look.space(Space::Xs))
        .child(art)
        .child(
            Text::new(TypeRole::Control)
                .tone(Tone::Ink)
                .truncate()
                .child(title),
        )
        .child(
            Text::new(TypeRole::Meta)
                .tone(Tone::Muted)
                .truncate()
                .child(line),
        )
}

/// The least a photo's tile is across, and the room between two, in points.
const PHOTO: f32 = 168.0;
const PHOTO_GAP: f32 = 4.0;

/// The grid photos stand in, filling a page's width almost edge to edge as the
/// web's do: as many as fit, or three to a phone's row.
pub fn photo_grid(look: &Look, window: &Window) -> TileGrid {
    let insets = system_insets(Clear::System, window);
    let margin = RowMetrics::page_margin(look);
    let width = window.viewport_size().width - insets.left - insets.right - margin * 2.0;
    let least = look.compact.then_some(3);
    let (columns, side, gap) = across(f32::from(width), f32::from(look.spaced(PHOTO)), least);
    TileGrid {
        columns,
        side: Pixels::from(side),
        gap: Pixels::from(gap),
        margin,
        inset: margin,
        row: Pixels::from(side + PHOTO_GAP),
    }
}

/// How many tiles stand across `width`, each at least `least` wide unless how
/// many is given, how wide each is and the room between them.
fn across(width: f32, least: f32, columns: Option<usize>) -> (usize, f32, f32) {
    let fit = ((width + PHOTO_GAP) / (least + PHOTO_GAP)).floor() as usize;
    let columns = columns.unwrap_or(fit).max(1);
    let gaps = (columns - 1) as f32;
    let side = ((width - PHOTO_GAP * gaps) / columns as f32)
        .floor()
        .max(1.0);
    let gap = match columns {
        1 => 0.0,
        _ => (width - side * columns as f32) / gaps,
    };
    (columns, side, gap)
}

/// What a photo is called: its caption, or the name it came under.
pub fn name(photo: &Photo) -> String {
    match photo.caption.trim() {
        "" => photo.name.clone(),
        caption => caption.to_string(),
    }
}

/// A photo's tile, `side` across: its picture, marked with how long it lasts
/// or how it is getting on. A screen reader says its name.
pub fn photo_tile(
    photo: &Photo,
    side: Pixels,
    picked: Option<bool>,
    window: &Window,
    cx: &mut App,
) -> Stateful<Div> {
    let progress = library(cx).read(cx).progress.get(&photo.id).copied();
    let badge = match photo.status {
        Status::Ready => None,
        Status::Failed => Some("failed".into()),
        _ => Some(match progress.or(photo.progress) {
            Some(p) => format!("making {}%", p / 10).into(),
            None => "making".into(),
        }),
    };
    let codec = photo
        .duration_ms
        .map(|ms| clock(ms as f64 / 1000.0).into())
        .or_else(|| photo.animated.then(|| "gif".into()));
    // The worker makes the thumbnail: until it has, there is none to ask for.
    let sleeve = match photo.status {
        Status::Ready => art(photo.thumb.as_deref(), side, true, window, cx).sleeve(),
        Status::Failed => TileSleeve::Missing,
        _ => TileSleeve::Loading,
    };
    div()
        .id(SharedString::from(format!("photo-{}", photo.id)))
        .role(Role::Button)
        .aria_label(name(photo))
        .cursor_pointer()
        .size(side)
        .child(
            TileArt::new(
                SharedString::from(format!("photo-art-{}", photo.id)),
                side,
                sleeve,
            )
            .codec(codec)
            .badge(badge)
            .pick(picked),
        )
}

/// `menu` with the albums that photos `ids` can go into, and a new one: moved
/// there out of album `here`, or added from the library. `done` once they are
/// in it.
pub fn into_album(
    menu: Menu,
    here: Option<&str>,
    ids: &[String],
    done: impl Fn(&mut App) + Clone + 'static,
    cx: &App,
) -> Menu {
    let put = {
        let (here, ids) = (here.map(str::to_string), ids.to_vec());
        move |to: Option<String>, title: String, cx: &mut App| {
            let (here, ids, done) = (here.clone(), ids.clone(), done.clone());
            library(cx).update(cx, |lib, cx| {
                lib.move_photos(here, ids, to, title, cx, done);
            });
        }
    };
    let (asked, verb) = match here {
        Some(_) => ("move to a new album", "move"),
        None => ("add to a new album", "add"),
    };
    let n = ids.len() as u64;
    let new = put.clone();
    let mut menu = menu.item(
        MenuEntry::new("a new album…").on_click(move |_, window, cx| {
            let new = new.clone();
            sheet::name(
                asked,
                verb,
                "",
                move |t| vec![format!("{} into a new album, “{t}”", count(n)).into()],
                window,
                cx,
                move |title, cx| new(None, title, cx),
            );
        }),
    );
    let lib = library(cx).read(cx);
    let others: Vec<&Album> = lib
        .albums
        .iter()
        .flat_map(|a| &a.albums)
        .filter(|a| Some(a.id.as_str()) != here)
        .collect();
    if !others.is_empty() {
        menu = menu.separator();
    }
    for album in others {
        let (put, id) = (put.clone(), album.id.clone());
        menu = menu.item(
            MenuEntry::data(title(album))
                .on_click(move |_, _, cx| put(Some(id.clone()), String::new(), cx)),
        );
    }
    menu
}

/// Asked before `n` photos are put in the trash.
pub fn delete(n: usize) -> Confirm {
    let (these, lines) = match n {
        1 => (
            "this photo".to_string(),
            "it goes to the trash, and its links stop",
        ),
        n => (
            count(n as u64),
            "they go to the trash, and their links stop",
        ),
    };
    Confirm {
        title: format!("delete {these}?").into(),
        verb: "delete".into(),
        destructive: true,
        lines: vec![lines.into()],
        note: Some("the trash is on the web, for 30 days".into()),
    }
}

/// A page still waiting on the server for anything to draw: the ensō
/// turning over what it waits for, centred.
pub fn waiting(id: &'static str, words: &'static str, look: &Look) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(look.space(Space::M))
        .child(Spinner::new(look.spaced(28.0)).announced(id, words))
        .child(Text::new(TypeRole::Meta).tone(Tone::Muted).child(words))
        .into_any_element()
}

pub fn count(n: u64) -> String {
    match n {
        1 => "1 photo".into(),
        n => format!("{n} photos"),
    }
}

pub fn title(album: &Album) -> String {
    if album.title.trim().is_empty() {
        "untitled".into()
    } else {
        album.title.clone()
    }
}

impl Render for AlbumsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(window, cx);
        let library = self.library.read(cx);
        let writes = library.writes();
        let albums = library.albums.clone();
        let mut header = PageHeader::new("albums");
        if let Some(albums) = &albums {
            header = header.detail(
                Text::new(TypeRole::Control)
                    .tone(Tone::Muted)
                    .child(format!(
                        "{} · {} · {}",
                        match albums.albums.len() {
                            1 => "1 album".to_string(),
                            n => format!("{n} albums"),
                        },
                        count(albums.usage.photos),
                        human(albums.usage.bytes)
                    )),
            );
        }
        if writes {
            header = header.action(
                Button::new("upload", ButtonKind::Prominent)
                    .icon(Icon::Add)
                    .label("upload an album")
                    .on_click(|_, _, cx| upload_new(cx)),
            );
            if crate::photos::FROM_PHOTOS {
                header = header.action(
                    Button::new("upload-files", ButtonKind::Bordered)
                        .label("from files")
                        .on_click(|_, _, cx| upload_files_new(cx)),
                );
            }
            header = header.action(
                Button::new("new-album", ButtonKind::Bordered)
                    .label("new album")
                    .on_click(|_, window, cx| new_album(window, cx)),
            );
        }
        if library
            .session
            .as_ref()
            .is_some_and(|s| s.me.links.broadcast.is_some())
        {
            header = header.action(
                Button::new("broadcast", ButtonKind::Bordered)
                    .label("live broadcast")
                    .on_click(|_, _, cx| go(Route::Broadcast, cx)),
            );
        }
        let mut collection = Collection::new("albums", &self.width)
            .under_bar()
            .header(header);
        let rows = sending::rows(None, cx);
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
        // Only before the albums were ever read here: after that the app
        // opens on those kept from last time.
        let Some(albums) = albums else {
            return waiting("albums-waiting", "reading your albums", &look);
        };
        if albums.albums.is_empty() {
            return collection
                .empty(
                    EmptyState::new(Icon::Album, "no albums yet")
                        .detail("drop photos or videos on the window to make one of them"),
                )
                .into_any_element();
        }
        let grid = self
            .width
            .grid(&look)
            .unwrap_or_else(|| TileGrid::for_width(look.spaced(900.0), &look.scale));
        let tiles: Vec<AnyElement> = albums
            .albums
            .iter()
            .map(|album| {
                let id = album.id.clone();
                let art = art(album.thumb.as_deref(), grid.side, true, window, cx);
                let line = format!("{} · {}", count(album.count), human(album.bytes));
                tile(
                    TileArt::new(
                        SharedString::from(format!("album-art-{id}")),
                        grid.side,
                        art.sleeve(),
                    )
                    .badge(album.private.then(|| "private".into())),
                    grid.side,
                    title(album),
                    line,
                    &look,
                )
                .id(SharedString::from(format!("album-{id}")))
                .cursor_pointer()
                .on_click(move |_, _, cx| go(Route::Album(id.clone()), cx))
                .into_any_element()
            })
            .collect();
        collection
            .section(CollectionSection::tiles(
                // The header says what these are and how many; the heading
                // says only their order, so "albums" is not said three times.
                SectionHeading::new("newest first"),
                grid,
                tiles,
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::across;

    #[test]
    fn photos_fill_a_width_with_as_many_as_fit() {
        assert_eq!(across(1176.0, 168.0, None), (6, 192.0, 4.8));
        assert_eq!(across(168.0, 168.0, None), (1, 168.0, 0.0));
        assert_eq!(across(100.0, 168.0, None), (1, 100.0, 0.0));
        let (columns, side, gap) = across(358.0, 168.0, Some(3));
        assert_eq!((columns, side), (3, 116.0));
        assert_eq!(side * 3.0 + gap * 2.0, 358.0);
    }
}
