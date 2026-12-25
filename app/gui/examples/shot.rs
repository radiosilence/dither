//! Draws the window offscreen, dark and light side by side, into a PNG:
//! `cargo run -p dither-gui --example shot -- out.png`. It runs on the
//! made-up albums (`DITHER_APP_DEMO`) unless `DITHER_APP_SHOT_LIVE` is set;
//! `DITHER_APP_ROUTE` picks the page, `DITHER_APP_SHOT_TOUCH` draws a phone's
//! layout, `DITHER_APP_SHOT_SIZE` (`390x844`) the window, and
//! `DITHER_APP_SHOT_SCROLL` (`200`) how far the page is scrolled, in points.

use std::error::Error;
use std::time::Duration;

use dither_gui::shell::{Route, Shell};
use gpui::{MouseMoveEvent, PlatformInput, ScrollDelta, ScrollEvent, point};
use koan_kit::app::AppContext;
use koan_kit::raw::{TestAppContext, TestBackgroundExecutorExt as _, px, size};
use koan_kit::theme;

/// The window's size in points, unless `DITHER_APP_SHOT_SIZE` (`390x844`,
/// a phone's) says otherwise.
const SIZE: (f32, f32) = (1100.0, 760.0);

fn main() -> Result<(), Box<dyn Error>> {
    if std::env::var_os("DITHER_APP_SHOT_LIVE").is_none() {
        // SAFETY: set before any thread is started.
        unsafe { std::env::set_var("DITHER_APP_DEMO", "1") };
    }
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "target/dither.png".into());
    let (width, height) = match std::env::var("DITHER_APP_SHOT_SIZE") {
        Err(_) => SIZE,
        Ok(given) => given
            .split_once('x')
            .and_then(|(w, h)| Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?)))
            .filter(|&(w, h)| w >= 1.0 && h >= 1.0)
            .ok_or_else(|| format!("DITHER_APP_SHOT_SIZE {given:?} is not a size like 390x844"))?,
    };
    let route = std::env::var("DITHER_APP_ROUTE")
        .ok()
        .and_then(|r| Route::named(&r));

    let mut cx = TestAppContext::builder()
        .with_text_system(koan_kit::raw::platform::current_platform(true).text_system())
        .with_assets(std::sync::Arc::new(theme::icons::Assets))
        .with_renderer_factory(koan_kit::raw::platform::current_headless_renderer)
        .build();
    cx.update(|cx| {
        theme::init(cx);
        dither_gui::install(cx);
        // A phone's layout: stacked rows, touch targets, the page stack.
        if std::env::var_os("DITHER_APP_SHOT_TOUCH").is_some() {
            koan_kit::theme::KoanTheme::set_touch(true, cx);
        }
    });

    let scroll = std::env::var("DITHER_APP_SHOT_SCROLL")
        .ok()
        .and_then(|by| by.parse::<f32>().ok());

    let mut shots = Vec::new();
    for dark in [true, false] {
        let route = route.clone();
        let window = cx.open_headless_window(size(px(width), px(height)), move |window, cx| {
            let shell = cx.new(|cx| Shell::new(window, cx));
            if let Some(route) = route {
                shell.update(cx, |shell, cx| shell.show(route, cx));
            }
            koan_kit::components::host(shell, window, cx)
        })?;
        cx.update_window(window.into(), |_, window, cx| {
            theme::pin_appearance(Some(dark), window, cx)
        })?;
        cx.executor().allow_parking();
        for _ in 0..3 {
            cx.run_until_parked_with_frame();
            std::thread::sleep(Duration::from_millis(400));
            cx.update_window(window.into(), |_, window, _| window.refresh())?;
        }
        cx.run_until_parked_with_frame();
        if let Some(by) = scroll {
            let position = point(px(width / 2.0), px(height / 2.0));
            let moved = PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            });
            let scrolled = PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.0), px(-by))),
                ..Default::default()
            });
            for event in [moved, scrolled] {
                cx.update_window(window.into(), |_, window, cx| {
                    window.dispatch_event(event, cx);
                })?;
                cx.run_until_parked_with_frame();
            }
            // Past the frost's fade, and the wash's dissolve into the picture now leading.
            // The picture is read, then coloured, then dissolved to, each once the last is drawn.
            for _ in 0..6 {
                std::thread::sleep(Duration::from_millis(500));
                cx.advance_clock(Duration::from_millis(500));
                cx.update_window(window.into(), |_, window, _| window.refresh())?;
                cx.run_until_parked_with_frame();
            }
        }
        shots.push(koan_kit::rgba(cx.capture_screenshot(window.into())?));
    }

    let (w, h) = (shots[0].width(), shots[0].height());
    let mut sheet = image::RgbaImage::new(w * 2, h);
    for (index, shot) in shots.iter().enumerate() {
        image::imageops::replace(&mut sheet, shot, (index as u32 * w) as i64, 0);
    }
    sheet.save(&out)?;
    println!("{out}");
    Ok(())
}
