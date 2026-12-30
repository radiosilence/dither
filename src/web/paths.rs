//! The addresses that are not types in [`routes`](super::routes): the files, the
//! public pages, signing in, the JSON, and what the album page saves as JSON.
//! The router's patterns sit beside the functions that fill them, so a path is
//! changed in one place.
//! Ids reach here checked by `id::valid` or made by dither, so none needs
//! escaping.

use crate::db::{Photo, Share, Target};

pub const API_BROADCAST: &str = "/api/broadcast";
pub const BROADCAST: &str = "/broadcast";
pub const RELAY_AUTH: &str = "/relay/authorize";

// Public pages and files. Everything a share gives is under the share's own
// id, so ending it ends them all.

pub const HEART: &str = "/a/{share}/heart";
pub fn heart(share: &str) -> String {
    format!("/a/{share}/heart")
}

pub const SHARED_ALBUM: &str = "/a/{share}";
/// A photo's page in a shared album (`/a/<share>/<photo>`), or the photo
/// itself (`/a/<share>/<photo>.<ext>`).
pub const SHARED_IN_ALBUM: &str = "/a/{share}/{slug}";
/// A photo shared by itself: its page (`/<share>`) or the photo
/// (`/<share>.<ext>`).
pub const SHARED_PHOTO: &str = "/{slug}";
/// A copy of a photo a share gives.
pub const SHARED_THUMB: &str = "/t/{share}/{file}";
pub const SHARED_DISPLAY: &str = "/d/{share}/{file}";
pub const SHARED_PREVIEW: &str = "/p/{share}/{file}";
pub const SHARED_WASH: &str = "/w/{share}/{file}";
/// A file as it arrived, from a share that gives those.
pub const SHARED_FILE: &str = "/o/{share}/{file}";
/// The kit's script that has a page's wash follow its pictures.
pub const WASH_JS: &str = "/assets/wash.js";

/// An album's public page.
pub fn shared_album(share: &str) -> String {
    format!("/a/{share}")
}

/// An album's public page, at one of its photos.
pub fn shared_album_at(share: &str, photo: &str) -> String {
    format!("/a/{share}#{photo}")
}

/// The page of a photo in a shared album.
pub fn shared_in_album(share: &str, photo: &str) -> String {
    format!("/a/{share}/{photo}")
}

/// The page of a photo shared by itself.
pub fn shared_photo(share: &str) -> String {
    format!("/{share}")
}

/// File `id` as it arrived, from a share that gives those.
pub fn shared_file(share: &str, id: &str, ext: &str) -> String {
    format!("/o/{share}/{id}.{ext}")
}

// A photo's copies for its library, behind sign-in.

pub const COPY: &str = "/photos/{id}/{copy}";
/// A file as it arrived, to download.
pub const FILE: &str = "/files/{id}";
pub fn file(id: &str) -> String {
    format!("/files/{id}")
}

/// A piece of a map, for a library that has them.
pub const MAP_PIECE: &str = "/maps/{x}/{y}";
pub fn map_piece(piece: &crate::maps::Piece) -> String {
    format!("/maps/{}/{}.png", piece.x, piece.y)
}

/// Where a photo's copies are for whoever is looking: its library, or anyone
/// with a share. Each address but [`clean`](Self::clean)'s names the version
/// of the copy, so what is at one never changes.
#[derive(Debug, Clone, Copy)]
pub enum Copies<'a> {
    Library,
    Share(&'a Share),
}

impl Copies<'_> {
    fn at(self, photo: &Photo, prefix: &str, name: &str, ext: &str) -> String {
        let (id, version) = (&photo.id, photo.version());
        match self {
            Copies::Library => format!("/photos/{id}/{name}.{ext}?v={version}"),
            Copies::Share(share) => format!("/{prefix}/{}/{id}.{ext}?v={version}", share.id),
        }
    }

    pub fn thumb(self, photo: &Photo) -> String {
        self.at(photo, "t", "thumb", "webp")
    }

    /// The photo as a page shows it: its display copy, or itself when it is
    /// small enough to need none, or a video.
    pub fn shown(self, photo: &Photo) -> String {
        if photo.display {
            self.at(photo, "d", "display", "webp")
        } else {
            self.full(photo)
        }
    }

    /// [`clean`](Self::clean), at an address for a page to draw it from.
    pub fn full(self, photo: &Photo) -> String {
        format!("{}?v={}", self.clean(photo), photo.version())
    }

    /// The picture a link preview shows.
    pub fn preview(self, photo: &Photo) -> String {
        self.at(photo, "p", "preview", "jpg")
    }

    /// The picture a page's wash is drawn from while it shows `photo`.
    pub fn wash(self, photo: &Photo) -> String {
        self.at(photo, "w", "wash", "png")
    }

    /// The photo at its own size, or the video, with nothing in it that says
    /// where or with what it was taken: the address people copy, so it names
    /// no version.
    pub fn clean(self, photo: &Photo) -> String {
        let ext = photo.kind.ext();
        match self {
            Copies::Library => format!("/photos/{}/clean.{ext}", photo.id),
            Copies::Share(share) => match &share.target {
                Target::Album(_) => format!("/a/{}/{}.{ext}", share.id, photo.id),
                Target::Photo(_) => format!("/{}.{ext}", share.id),
            },
        }
    }

    /// The photo's page.
    pub fn page(self, photo: &Photo) -> String {
        match self {
            Copies::Library => format!("/photos/{}", photo.id),
            Copies::Share(share) => match &share.target {
                Target::Album(_) => shared_in_album(&share.id, &photo.id),
                Target::Photo(_) => shared_photo(&share.id),
            },
        }
    }
}

/// `path` on the public pages' own address, `base` (`Config::public_url`):
/// what is copied and shared.
pub fn absolute(base: &str, path: &str) -> String {
    format!("{base}{path}")
}

/// The root certificates for a camera's memory card.
pub const CAMERA_ROOTS: &str = "/cameras/root/{which}";
pub const CAMERA_ROOT: &str = "/cameras/root/ca.crt";
/// The one that can vouch for any name, for a camera that refuses the other.
pub const CAMERA_ROOT_UNLIMITED: &str = "/cameras/root/unlimited.crt";

// Signing in and out, and joining.

pub const LOGIN: &str = "/login";
/// Where a sign-in's second step is answered.
pub const LOGIN_SECOND: &str = "/login/second";
/// Where a passkey signs in on its own, and what it signs to.
pub const LOGIN_PASSKEY: &str = "/login/passkey";
pub const LOGIN_CHALLENGE: &str = "/login/passkey/challenge";
pub const SETUP: &str = "/setup";
pub const JOIN: &str = "/join";
pub const LOGOUT: &str = "/auth/logout";

/// Where the app is approved from the browser.
pub const AUTHORIZE: &str = "/authorize";

pub fn authorize(challenge: &str, state: &str, to: &str) -> String {
    let asked = [("challenge", challenge), ("state", state), ("to", to)];
    format!("{AUTHORIZE}?{}", query(&asked))
}

/// Where to sign out so as to come back to `path`.
pub fn logout_next(path: &str) -> String {
    format!("{LOGOUT}?{}", query(&[("next", path)]))
}

/// Where to sign in so as to come back to `path`.
pub fn login_next(path: &str) -> String {
    if path == "/" {
        return LOGIN.into();
    }
    format!("{LOGIN}?{}", query(&[("next", path)]))
}

/// The link an invited account's owner joins with, on the app's address
/// `base`. The invite and the username ride in the fragment, which browsers
/// never send, so no log holds them.
pub fn invite(base: &str, username: &str, token: &str) -> String {
    format!(
        "{base}{JOIN}#{}",
        query(&[("invite", token), ("username", username)])
    )
}

// What the album page and its viewer save as JSON.

pub const ALBUM_META: &str = "/albums/{id}/meta";
pub const ALBUM_ORDER: &str = "/albums/{id}/order";
pub const EFFECT: &str = "/photos/{id}/effect";
pub fn effect(photo: &str) -> String {
    format!("/photos/{photo}/effect")
}

pub const CAPTION: &str = "/photos/{id}/caption";

/// What a share gives beside the pictures, ticked on the album page and in
/// the viewer.
pub const SHARE_GIVES: &str = "/shares/{id}/gives";
pub fn share_gives(id: &str) -> String {
    format!("/shares/{id}/gives")
}

/// Where an album's title, description and privacy are saved.
pub fn album_meta(id: &str) -> String {
    format!("/albums/{id}/meta")
}

/// Where the script posts an album's photos in their new order.
pub fn album_order(id: &str) -> String {
    format!("/albums/{id}/order")
}

pub fn caption(photo: &str) -> String {
    format!("/photos/{photo}/caption")
}

// The uploader's JSON (`api`). The answers name the addresses that follow,
// so a client formats none of its own.

pub const API_ALBUMS: &str = "/api/albums";
pub const API_UPLOADS: &str = "/api/uploads";
pub const API_UPLOAD: &str = "/api/uploads/{id}";
pub const API_FINISH: &str = "/api/uploads/{id}/finish";

/// An upload's own address: its chunks, its state, cancelling it.
pub fn api_upload(id: &str) -> String {
    format!("/api/uploads/{id}")
}

pub fn api_finish(id: &str) -> String {
    format!("/api/uploads/{id}/finish")
}

// The app's JSON (`api::session`, `api::library`, `api::changes`).

pub const API_SESSION: &str = "/api/session";
pub const API_SESSION_CODE: &str = "/api/session/code";
pub const API_SESSION_RENEW: &str = "/api/session/renew";
pub const API_ME: &str = "/api/me";
pub const API_ALBUM: &str = "/api/albums/{id}";
pub const API_ALBUM_ORDER: &str = "/api/albums/{id}/order";
pub const API_ALBUM_COVER: &str = "/api/albums/{id}/cover";
pub const API_ALBUM_PHOTOS: &str = "/api/albums/{id}/photos";
/// Taking photos out of an album.
pub const API_ALBUM_REMOVE: &str = "/api/albums/{id}/photos/remove";
pub const API_ALBUM_SHARES: &str = "/api/albums/{id}/shares";
pub const API_PHOTO: &str = "/api/photos/{id}";
pub const API_PHOTO_SHARES: &str = "/api/photos/{id}/shares";
pub const API_PHOTOS: &str = "/api/photos";
pub const API_PHOTOS_KNOWN: &str = "/api/photos/known";
pub const API_PHOTOS_TRASH: &str = "/api/photos/trash";
pub const API_PHOTOS_RESTORE: &str = "/api/photos/restore";
pub const API_PHOTOS_PURGE: &str = "/api/photos/purge";
pub const API_SHARE: &str = "/api/shares/{id}";
/// Whether the library's photos are shown on maps.
pub const API_MAPS: &str = "/api/library/maps";
/// What has changed in the library since a number.
pub const API_LIBRARY: &str = "/api/library";
/// Said as it changes.
pub const API_CHANGES: &str = "/api/changes";

/// An album as JSON: read, edited and deleted there.
pub fn api_album(id: &str) -> String {
    format!("/api/albums/{id}")
}

/// A share as JSON: changed and ended there.
pub fn api_share(id: &str) -> String {
    format!("/api/shares/{id}")
}

/// A photo as JSON: read and edited there.
pub fn api_photo(id: &str) -> String {
    format!("/api/photos/{id}")
}

/// `pairs` as a query, each value encoded.
pub(super) fn query(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_address_carries_where_to_return() {
        assert_eq!(login_next("/"), "/login");
        assert_eq!(
            login_next("/albums/a?b=c"),
            "/login?next=%2Falbums%2Fa%3Fb%3Dc"
        );
    }

    #[test]
    fn a_route_and_its_address_agree() {
        let filled = |pattern: &str, id: &str| {
            let named = ["{id}", "{share}"];
            named
                .iter()
                .fold(pattern.to_string(), |p, name| p.replace(name, id))
        };
        assert_eq!(album_meta("x"), filled(ALBUM_META, "x"));
        assert_eq!(album_order("x"), filled(ALBUM_ORDER, "x"));
        assert_eq!(effect("x"), filled(EFFECT, "x"));
        assert_eq!(caption("x"), filled(CAPTION, "x"));
        assert_eq!(share_gives("x"), filled(SHARE_GIVES, "x"));
        assert_eq!(heart("x"), filled(HEART, "x"));
        assert_eq!(file("x"), filled(FILE, "x"));
        assert_eq!(shared_album("x"), filled(SHARED_ALBUM, "x"));
        assert_eq!(api_upload("x"), filled(API_UPLOAD, "x"));
        assert_eq!(api_finish("x"), filled(API_FINISH, "x"));
        assert_eq!(api_album("x"), filled(API_ALBUM, "x"));
        assert_eq!(api_photo("x"), filled(API_PHOTO, "x"));
        assert_eq!(api_share("x"), filled(API_SHARE, "x"));
    }
}
