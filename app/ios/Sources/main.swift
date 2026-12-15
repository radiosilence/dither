// dither's iOS entry: GPUI owns the application delegate and the run loop,
// so all there is to do is hand over to the Rust library
// (`dither_gui_main` in app/gui/src/lib.rs), which does not return.

@_silgen_name("dither_gui_main")
private func ditherGuiMain()

ditherGuiMain()
