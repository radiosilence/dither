//! One instance per page. JS copies a bounded RGBA frame in and out between
//! synchronous calls. No caller-supplied pointer is dereferenced.
use super::Effect;
use std::cell::RefCell;

thread_local! {
    static FRAME: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn preset(id: u32) -> Effect {
    match id {
        1 => Effect::Pocket,
        2 => Effect::Paper,
        3 => Effect::Cga,
        4 => Effect::St,
        _ => Effect::Original,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn bounds(id: u32, size: u8) -> u32 {
    let (w, h) = preset(id).bounds(size).unwrap_or_default();
    (w << 16) | h
}

#[unsafe(no_mangle)]
pub extern "C" fn prepare(id: u32, w: u32, h: u32, size: u8) -> *mut u8 {
    let (max_w, max_h) = preset(id).bounds(size).unwrap_or_default();
    if w == 0 || h == 0 || w > max_w || h > max_h {
        return std::ptr::null_mut();
    }
    FRAME.with_borrow_mut(|frame| {
        frame.resize((w * h * 4) as usize, 0);
        frame.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn render(id: u32, width: usize) {
    FRAME.with_borrow_mut(|frame| {
        if width > 0 && width <= 2048 && frame.len().is_multiple_of(width * 4) {
            preset(id).apply(frame, width);
        }
    });
}
