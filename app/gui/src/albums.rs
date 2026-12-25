//! The albums: a tile for each, its cover and its count, newest first; a
//! new album, named or made from files picked or dropped; the uploads
//! going anywhere.

use dither_client::api::Album;
use dither_client::upload::human;
use koan_kit::app::*;
use koan_kit::components::sheet;
use koan_kit::components::{
    Button, ButtonKind, Collection, CollectionSection, CollectionWidth, CoverArt, EmptyState,
    PageHeader, SectionHeading, Spinner, Text, TileArt, TileGrid,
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
        1 => "1 picture".into(),
        n => format!("{n} pictures"),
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
                    .label("upload")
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
                        .detail("drop pictures or videos on the window, or upload them"),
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
                let line = if album.private {
                    format!("{} · private", count(album.count))
                } else {
                    count(album.count)
                };
                tile(
                    TileArt::new(
                        SharedString::from(format!("album-art-{id}")),
                        grid.side,
                        art.sleeve(),
                    ),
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
