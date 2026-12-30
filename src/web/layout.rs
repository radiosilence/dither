//! What every signed-in page shares: what the document around it needs, and the
//! helpers every template calls.

use askama::Template;
use askama_datastar::Html;
use koan_kit_web as kit;
use koan_kit_web::wash::Level;

use super::paths::Copies;
use super::{AppState, assets};
use crate::auth::session::Session;
use crate::db::Photo;

/// How much of a picture's colour its page takes: pages here are pictures.
pub(super) const WASH_LEVEL: Level = Level::Bright;

/// A page's wash, opening on `photo`'s colours where they are known, so they
/// are there as the page first shows. The kit's script takes it on from there.
pub(super) fn wash(photo: Option<&Photo>, copies: Copies<'_>) -> kit::Wash<'static> {
    let wash = kit::Wash::new().level(WASH_LEVEL);
    match photo.and_then(|p| Some((p, p.wash.as_ref()?))) {
        Some((p, colours)) => wash.picture(copies.wash(p), colours.data_url(WASH_LEVEL)),
        None => wash,
    }
}

/// Where the colours of `photo`'s wash are, once there are any.
pub(super) fn wash_url(photo: &Photo, copies: Copies<'_>) -> Option<String> {
    photo.wash.as_ref().map(|_| copies.wash(photo))
}

/// Facts about the server and the person the layout needs on every page.
pub(super) struct Shell {
    pub(super) max_upload: u64,
    /// The limit for a video; `None` when the server takes none.
    pub(super) max_video: Option<u64>,
    pub(super) chunk: u64,
}

impl Shell {
    pub(super) fn of(state: &AppState) -> Self {
        Self {
            max_upload: state.config.max_upload_bytes,
            max_video: state.uploads.max_video_bytes(),
            chunk: crate::upload::CHUNK,
        }
    }

    pub(super) fn max_label(&self) -> String {
        human(self.max_upload)
    }

    pub(super) fn max_video_label(&self) -> Option<String> {
        self.max_video.map(human)
    }
}

/// A signed-in page, as its title and the header name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Name {
    Library,
    Trash,
    Cameras,
    Albums,
    Album,
    Account,
    Accounts,
}

/// What every signed-in page's view holds for `templates/layout.html`: who is
/// signed in, which page it is, and the facts above.
pub(super) struct Frame {
    pub(super) shell: Shell,
    pub(super) login: String,
    /// Whether to offer the accounts page.
    pub(super) admin: bool,
    pub(super) name: Name,
    /// The colours the page opens on.
    pub(super) wash: kit::Wash<'static>,
}

impl Frame {
    pub(super) fn new(state: &AppState, session: &Session, name: Name) -> Self {
        Self {
            shell: Shell::of(state),
            login: session.username.clone(),
            admin: session.admin(),
            name,
            wash: wash(None, Copies::Library).id("wash"),
        }
    }

    /// The page's picture, whose colours are behind it as it first shows.
    pub(super) fn wash(mut self, photo: Option<&Photo>) -> Self {
        self.wash = wash(photo, Copies::Library).id("wash");
        self
    }

    /// The running version, shown to the signed-in only: the public pages do
    /// not say what they run.
    pub(super) fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
}

/// A view rendered as markup, which another template embeds as it is:
/// everything in it was escaped as the view was rendered. A view that fails to
/// render is logged and drawn as nothing.
pub(super) trait Draw: Template + Sized {
    fn draw(&self) -> Html {
        Html::render(self).unwrap_or_else(|e| {
            tracing::error!(error = %e, "could not render a view");
            Html::new()
        })
    }

    /// The view as markup for one of the kit's slots.
    fn markup(&self) -> kit::Markup {
        kit::Markup::render(self).unwrap_or_else(|e| {
            tracing::error!(error = %e, "could not render a view");
            kit::Markup::default()
        })
    }
}

impl<T: Template> Draw for T {}

/// What the templates call: askama makes a call in a template a method on the
/// template, so every template has these.
pub trait Helpers {
    fn css_url(&self) -> String {
        assets::css_url()
    }

    fn app_js_url(&self) -> String {
        assets::app_js_url()
    }

    fn effects_js_url(&self) -> String {
        assets::effects_js_url()
    }

    fn player_js_url(&self) -> String {
        assets::player_js_url()
    }

    fn join_js_url(&self) -> String {
        assets::join_js_url()
    }
    fn passkey_js_url(&self) -> String {
        assets::passkey_js_url()
    }

    fn icon_svg_url(&self) -> String {
        assets::icon_svg_url()
    }

    fn icon_png_url(&self) -> String {
        assets::icon_png_url()
    }

    /// The page's language, for `<html lang>`.
    fn lang(&self) -> &'static str {
        crate::i18n::LOCALE
    }

    /// A count from each plural form of the page's language, for the copy
    /// the browser's script reads.
    fn plural_samples(&self) -> impl Iterator<Item = u64> {
        crate::i18n::plural_samples().iter().copied()
    }

    /// The longest title kept, for a field's `maxlength`.
    fn title_max(&self) -> String {
        crate::db::TITLE_MAX.to_string()
    }

    /// The longest description or caption kept.
    fn text_max(&self) -> String {
        crate::db::TEXT_MAX.to_string()
    }

    /// How a picture is drawn, for `browser/effects.ts`.
    fn look_data(&self, look: &dither_effects::Look) -> String {
        serde_json::to_string(look).expect("a look is plain values")
    }
}

impl<T: Template> Helpers for T {}

/// `n` bytes for a person to read, in the kit's words counted in 1000s: the upload tray's transfer, which the kit
/// draws and moves, writes its sizes so too, and the script's `human` the same, so a size reads alike wherever it is.
pub fn human(bytes: u64) -> String {
    koan_kit_web::Units::Decimal.size(bytes)
}

#[cfg(test)]
mod tests {
    use super::human;

    #[test]
    fn sizes_read_as_people_say_them() {
        assert_eq!(human(999), "999 B");
        assert_eq!(human(1500), "1.5 KB");
        assert_eq!(human(3_400_000), "3.4 MB");
        assert_eq!(human(250_000_000), "250.0 MB");
        assert_eq!(human(999_950), "1.0 MB");
    }
}
