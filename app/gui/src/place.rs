//! Where a photo was taken: on a small map, unless the library has hidden
//! those, and by links to larger ones. The server lays the map out from
//! OpenStreetMap's pieces and fetches them itself, so nobody else hears from
//! this machine until a link is pressed.

use dither_client::api::{Map, Photo, Place};
use dither_client::effects::Look as Drawn;
use koan_kit::app::*;
use koan_kit::components::{
    Button, ButtonKind, Cover, CoverArt, FormRow, FormSection, KoanContextMenu as _, Menu,
    MenuEntry, Text, form_buttons,
};
use koan_kit::theme::{Icon, Look, Tone, TypeRole};

use crate::library::library;
use crate::pictures::pictures;

const CREDIT_PAGE: &str = "https://www.openstreetmap.org/copyright";

/// The side of the pin, in points.
const PIN: f32 = 10.0;

/// Where `photo` was taken, when its files say.
pub fn section(
    photo: &Photo,
    map: Option<&Map>,
    writes: bool,
    look: &Look,
    window: &mut Window,
    cx: &mut App,
) -> Option<FormSection> {
    let place = photo.details.place?;
    let height = place.altitude.map(|metres| format!(" · {metres:.0} m"));
    let reading = format!("{}{}", place.reading(), height.unwrap_or_default());
    let mut section = FormSection::titled("place");
    if let Some(map) = map {
        let credit = div()
            .id("map-credit")
            .cursor_pointer()
            .on_click(|_, _, cx| cx.open_url(CREDIT_PAGE))
            .child(
                Text::new(TypeRole::Fine)
                    .tone(Tone::Muted)
                    .child(map.credit.clone()),
            );
        let drawn = drawn(map, look, window, cx)
            .id("map")
            .cursor_pointer()
            .koan_menu_on_press("map-menu", window, cx, move |menu, _, _| links(menu, place));
        section = section.row(
            FormRow::new("map")
                .stacked()
                .control(div().flex().flex_col().child(drawn).child(credit)),
        );
    }
    section = section.row(FormRow::new("coordinates").value(reading));
    let open = div()
        .id("place-open")
        .koan_menu_on_press("place-menu", window, cx, move |menu, _, _| {
            links(menu, place)
        })
        .child(
            Button::new("open-in-maps", ButtonKind::Bordered)
                .icon(Icon::OpenExternal)
                .label("open in…"),
        );
    let on = map.is_some();
    let href = photo.href.clone();
    let shown = Button::new("show-maps", ButtonKind::Bordered)
        .label(if on { "hide maps" } else { "show maps" })
        .help("maps come from OpenStreetMap, which learns roughly where your photos were taken")
        .on_click(move |_, _, cx| {
            let href = href.clone();
            library(cx).update(cx, |lib, cx| lib.set_maps(!on, href, cx));
        });
    let buttons = std::iter::once(open.into_any_element())
        .chain(writes.then(|| shown.into_any_element()))
        .collect();
    section = section.row(FormRow::new("").control(form_buttons(buttons, look)));
    Some(if on || !writes {
        section
    } else {
        section.footer(
            "maps come from OpenStreetMap, which learns roughly where your photos were taken",
        )
    })
}

fn links(menu: Menu, place: Place) -> Menu {
    place
        .elsewhere()
        .into_iter()
        .fold(menu.label(place.reading()), |menu, (name, link)| {
            let entry = MenuEntry::data(format!("Open in {name}")).icon(Icon::OpenExternal);
            menu.item(entry.on_click(move |_, _, cx| cx.open_url(&link)))
        })
}

/// `map` with a pin in the middle. Each piece ends on the whole pixel that the
/// next begins on, or a line would show between them.
fn drawn(map: &Map, look: &Look, window: &Window, cx: &mut App) -> Div {
    let factor = window.scale_factor();
    let whole = |points: i32| (f32::from(look.spaced(points as f32)) * factor).round();
    let points = |pixels: f32| Pixels::from(pixels / factor);
    let side = map.side as i32;
    let mut drawn = div()
        .relative()
        .w(points(whole(map.width as i32)))
        .h(points(whole(map.height as i32)))
        .overflow_hidden()
        .bg(look.palette.surface.hsla());
    for piece in &map.pieces {
        let (left, top) = (whole(piece.left), whole(piece.top));
        let size = Size {
            width: points(whole(piece.left + side) - left),
            height: points(whole(piece.top + side) - top),
        };
        let cover = pictures(cx)
            .update(cx, |p, cx| {
                p.art(&piece.href, whole(side) as u32, true, Drawn::default(), cx)
            })
            .cover;
        // The map's own ground until it comes, with no mark for each piece.
        if matches!(cover, CoverArt::Image(_)) {
            drawn = drawn.child(
                div()
                    .absolute()
                    .left(points(left))
                    .top(points(top))
                    .child(Cover::sized(cover, size)),
            );
        }
    }
    let pin = look.spaced(PIN);
    drawn.child(
        div()
            .absolute()
            .left(points(whole(map.width as i32) / 2.0) - pin / 2.0)
            .top(points(whole(map.height as i32) / 2.0) - pin / 2.0)
            .size(pin)
            .bg(look.accent.hsla())
            .border_2()
            .border_color(look.palette.bg.hsla()),
    )
}
