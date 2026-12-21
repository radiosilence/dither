//! One instance per page. JS copies a bounded RGBA frame in and out between
//! synchronous calls. No caller-supplied pointer is dereferenced.
use super::{Effect, Look, Pattern, Plan, Screen, Tweaks};
use std::cell::RefCell;

#[derive(Default)]
struct Work {
    planned: Option<(Look, Plan)>,
    raster: Vec<u8>,
    out: Vec<u8>,
}

thread_local! {
    static WORK: RefCell<Work> = RefCell::default();
}

/// The name of the `id`th effect (0), pattern (1) or screen (2), or an empty
/// one past the last.
fn name(kind: u32, id: usize) -> &'static str {
    match kind {
        0 => Effect::ALL.get(id).map(|v| v.name()),
        1 => Pattern::ALL.get(id).map(|v| v.name()),
        _ => Screen::ALL.get(id).map(|v| v.name()),
    }
    .unwrap_or_default()
}

#[unsafe(no_mangle)]
pub extern "C" fn name_at(kind: u32, id: usize) -> *const u8 {
    name(kind, id).as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn name_length(kind: u32, id: usize) -> usize {
    name(kind, id).len()
}

fn packed((w, h): (u32, u32)) -> u32 {
    (w << 16) | h
}

/// Plans a frame and returns its raster's size, or 0 to leave the picture as
/// it is.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn plan(
    effect: usize,
    dot_size: u8,
    pattern: usize,
    strength: u8,
    brightness: i8,
    contrast: i8,
    colour: i8,
    screen: usize,
    width: u32,
    height: u32,
    long: u32,
) -> u32 {
    let look = Look {
        effect: Effect::ALL.get(effect).copied().unwrap_or_default(),
        dot_size,
        tweaks: Tweaks {
            pattern: Pattern::ALL.get(pattern).copied().unwrap_or_default(),
            strength: strength.min(100),
            brightness,
            contrast,
            colour,
            screen: Screen::ALL.get(screen).copied().unwrap_or_default(),
        },
    };
    WORK.with_borrow_mut(|work| {
        work.planned = look.plan((width, height), long).map(|plan| (look, plan));
        let Some((_, plan)) = &work.planned else {
            return 0;
        };
        work.raster
            .resize((plan.raster.0 * plan.raster.1 * 4) as usize, 0);
        packed(plan.raster)
    })
}

/// Where the planned raster is written.
#[unsafe(no_mangle)]
pub extern "C" fn raster() -> *mut u8 {
    WORK.with_borrow_mut(|work| work.raster.as_mut_ptr())
}

/// Draws the raster and returns the output's size.
#[unsafe(no_mangle)]
pub extern "C" fn render() -> u32 {
    WORK.with_borrow_mut(|work| {
        let Some((look, plan)) = &work.planned else {
            return 0;
        };
        work.out = look.render(plan, &mut work.raster);
        packed(plan.out)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn output() -> *const u8 {
    WORK.with_borrow(|work| work.out.as_ptr())
}
