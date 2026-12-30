// What the Swift calls in the Rust library (app/gui), declared as the C it is.

/// Runs the app; does not return (`dither_gui_main` in app/gui/src/lib.rs).
void dither_gui_main(void);

/// The Photos picker has closed with `count` chosen, which it is now
/// handing over (`gui::photos`).
void dither_photos_loading(unsigned int count);

/// The Photos picker's answer: the chosen items' paths, one a line, or NULL
/// for none, and how many chosen it could not hand over (`gui::photos`).
void dither_photos_picked(const char *paths, unsigned int failed);

/// The share extension has left a share in the app group, on whatever
/// thread its notification came (`gui::shared`).
void dither_share_arrived(void);

/// The sign-in sheet's answer: the address it was sent back to or, with
/// NULL, why it could not be shown; both NULL when it was put away
/// (`gui::browser`).
void dither_signed_in(const char *address, const char *problem);
