//! The album's photos as tiles to open, choose and drag. The grid follows
//! which photos there are and in what order, and each tile its photo. It has
//! the first of them and grows as it is scrolled.

use askama_datastar::Html;
use askamastar::{Address as _, Changes, Live, Part, view};
use axum::response::Result;
use koan_kit_web as kit;

use crate::db::Photo;
use crate::error::AppError;
use crate::topics::Topic;
use crate::web::routes::__root::Who;
use crate::web::routes::_signed_in::_writer::photos::_tile::{Among, Tile};
use crate::web::routes::albums::id::Album;

/// Photos on the page as it opens, and how many more each time their end is
/// near.
pub const STEP: u32 = 120;

#[view("albums/$id/-grid.html")]
pub struct Grid {
    album: String,
    shown: u32,
    tiles: Vec<Live<Tile>>,
    /// The link to the page with more of them.
    more: Option<Html>,
}

impl Part for Grid {
    /// The album, and how many of its photos are drawn.
    type Key = (String, u32);
    type Cx = Who;

    fn key(&self) -> (String, u32) {
        (self.album.clone(), self.shown)
    }

    async fn load((album, shown): (String, u32), cx: &Who) -> Result<Self> {
        let Who { state, session } = cx;
        session.stands()?;
        let who = session.user_id;
        let album = state.db.album(who, &album).await.map_err(AppError::from)?;
        let album = album.ok_or(AppError::NotFound)?;
        // One past the last says whether there are more.
        let photos = state
            .db
            .first_album_photos(who, &album.id, shown.saturating_add(1));
        let mut photos = photos.await.map_err(AppError::from)?;
        let more = photos.len() > shown as usize;
        photos.truncate(shown as usize);
        let first = || photos.first().map(|p| p.id.clone());
        let cover = album.cover.or_else(first).unwrap_or_default();
        let among = Among::Album(album.id.clone());
        let tile = |photo: Photo| {
            let is_cover = photo.id == cover;
            Tile::new(photo, among.clone(), is_cover, cx).into_live(cx)
        };
        let further = || Album::at(&album.id).shown(shown.saturating_add(STEP));
        Ok(Self {
            more: more.then(|| further().more()),
            tiles: photos.into_iter().map(tile).collect(),
            shown,
            album: album.id,
        })
    }

    fn changes((album, _): (String, u32), cx: &Who) -> Changes {
        cx.state.db.topics().follow([Topic::Photos(album)])
    }
}

crate::i18n::translated!(Grid);
