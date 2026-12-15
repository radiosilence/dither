#[cfg(not(target_os = "ios"))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    dither_gui::run();
}
