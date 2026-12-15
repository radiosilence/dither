// What the Swift calls in the Rust library (app/gui), declared as the C it is.

/// Runs the app; does not return (`dither_gui_main` in app/gui/src/lib.rs).
void dither_gui_main(void);

/// The Photos picker's answer: the chosen items' paths, one a line, or NULL
/// for none (`gui::photos`).
void dither_photos_picked(const char *paths);
