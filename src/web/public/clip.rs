//! A video as the player draws it (`templates/player.html`), on the public
//! pages and in the app's viewer.

use crate::db::Photo;
use crate::web::paths::Copies;

/// What the player macro (`templates/player.html`) needs of a video.
pub struct Clip {
    /// The video's id: the player's own, so a redraw of the app's viewer
    /// replaces a player for another video rather than reshaping it.
    pub id: String,
    pub src: String,
    pub poster: String,
    /// The video, to download.
    pub file: String,
    pub width: u32,
    pub height: u32,
    pub seconds: f64,
    pub audio: bool,
    /// Short and silent: plays on a loop, as a GIF would.
    pub looping: bool,
    /// For the system's media controls: the caption's first line, or empty
    /// for the template to word.
    pub title: String,
}

impl Clip {
    /// The length as a clock reads it.
    pub fn duration(&self) -> String {
        crate::video::clock(self.seconds)
    }
}

/// Short silent videos play on a loop, as a GIF would.
const LOOP_MAX_SECONDS: f64 = 30.0;

/// A video as the player draws it.
pub fn clip(photo: &Photo, copies: Copies<'_>) -> Clip {
    let seconds = photo.seconds();
    Clip {
        id: photo.id.clone(),
        src: copies.full(photo),
        poster: copies.preview(photo),
        file: copies.clean(photo),
        width: photo.width,
        height: photo.height,
        seconds,
        audio: photo.audio,
        looping: !photo.audio && seconds <= LOOP_MAX_SECONDS,
        // Never the name it was uploaded under, which is its library's: a
        // phone's says little, a laptop's can say a lot.
        title: crate::markdown::line(&photo.caption),
    }
}
