//! Small maps of where photos were taken, laid out here from square pieces that OpenStreetMap draws. Its terms ask that
//! a piece is kept a week, that no more than a few are asked for at once, that whatever asks says what it is, and that it
//! is credited wherever a map is shown: <https://operations.osmfoundation.org/policies/tiles/>.
//!
//! OpenStreetMap learns roughly where a photo was taken, though not from whom: the pieces are fetched by the server and
//! kept in its state directory. A library has maps until someone in it hides them (`Db::set_maps`).

use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tokio::sync::Mutex;

use crate::details::Place;

/// Streets have names at it, and a town is a few pieces.
const ZOOM: u32 = 15;
/// How large a piece is drawn, which is 256 pixels: two to a point.
pub const PIECE: u32 = 128;
/// A map's size, in points, with its place in the middle.
pub const WIDTH: u32 = 320;
pub const HEIGHT: u32 = 200;

pub const CREDIT: &str = "© OpenStreetMap contributors";
pub const CREDIT_PAGE: &str = "https://www.openstreetmap.org/copyright";

const KEPT: Duration = Duration::from_secs(7 * 24 * 3600);
const FORGOTTEN: Duration = Duration::from_secs(30 * 24 * 3600);
/// Far more than any piece is.
const MOST: usize = 1 << 20;

/// A piece of a map, and where it goes on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub x: u32,
    pub y: u32,
    pub left: i64,
    pub top: i64,
}

/// The pieces that cover a map with `place` in the middle.
pub fn pieces(place: Place) -> Vec<Piece> {
    let across = i64::from(1_u32 << ZOOM);
    let side = i64::from(PIECE);
    let world = across as f64 * f64::from(PIECE);
    // The map stops short of the poles.
    let latitude = place.latitude.clamp(-85.05, 85.05).to_radians();
    let x = (place.longitude + 180.0) / 360.0 * world;
    let y = (1.0 - latitude.tan().asinh() / PI) / 2.0 * world;
    let left = x.round() as i64 - i64::from(WIDTH / 2);
    let top = y.round() as i64 - i64::from(HEIGHT / 2);
    let span = |from: i64, size: u32| {
        from.div_euclid(side)..=(from + i64::from(size) - 1).div_euclid(side)
    };
    let mut all = Vec::new();
    for row in span(top, HEIGHT).filter(|row| (0..across).contains(row)) {
        for column in span(left, WIDTH) {
            all.push(Piece {
                // Past the edge of the world is its other side.
                x: column.rem_euclid(across) as u32,
                y: row as u32,
                left: column * side - left,
                top: row * side - top,
            });
        }
    }
    all
}

/// The same place on maps with more to them, by name.
pub fn elsewhere(place: Place) -> [(&'static str, String); 3] {
    let Place {
        latitude,
        longitude,
        ..
    } = place;
    let at = format!("{latitude:.6},{longitude:.6}");
    [
        (
            "Apple Maps",
            format!("https://maps.apple.com/?ll={at}&q={at}"),
        ),
        (
            "Google Maps",
            format!("https://www.google.com/maps/search/?api=1&query={at}"),
        ),
        (
            "OpenStreetMap",
            format!(
                "https://www.openstreetmap.org/?mlat={latitude:.6}&mlon={longitude:.6}#map=17/{latitude:.6}/{longitude:.6}"
            ),
        ),
    ]
}

/// The pieces fetched, and where more are.
pub struct Maps {
    folder: PathBuf,
    server: String,
    http: reqwest::Client,
    /// Two are asked for at once, and a piece is always in the same one of these, so never twice.
    asking: [Mutex<()>; 2],
}

impl Maps {
    /// Kept in the state directory `state`, from `server`.
    pub fn new(state: &Path, server: &str) -> reqwest::Result<Self> {
        Ok(Self {
            folder: state.join("maps"),
            server: server.trim_end_matches('/').to_string(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .user_agent(concat!("dither/", env!("CARGO_PKG_VERSION")))
                .build()?,
            asking: Default::default(),
        })
    }

    /// The piece at `x` and `y`, as a PNG: the one kept, or a new one when that is a week old. An old one is better
    /// than none. None where there is no such piece, or it could not be had.
    pub async fn piece(&self, x: u32, y: u32) -> Option<Vec<u8>> {
        if x >> ZOOM != 0 || y >> ZOOM != 0 {
            return None;
        }
        let file = self.folder.join(format!("{ZOOM}-{x}-{y}.png"));
        if fresh(&file).await {
            return tokio::fs::read(&file).await.ok();
        }
        let _turn = self.asking[((x ^ y) & 1) as usize].lock().await;
        // Someone else's turn may have been for this one.
        if fresh(&file).await {
            return tokio::fs::read(&file).await.ok();
        }
        match self.fetch(x, y).await {
            Ok(png) => {
                if let Err(e) = self.keep(&file, &png).await {
                    tracing::warn!(error = %e, "a piece of a map could not be kept");
                }
                Some(png)
            }
            Err(e) => {
                tracing::warn!(error = %e, "a piece of a map could not be fetched");
                tokio::fs::read(&file).await.ok()
            }
        }
    }

    async fn fetch(&self, x: u32, y: u32) -> anyhow::Result<Vec<u8>> {
        let url = format!("{}/{ZOOM}/{x}/{y}.png", self.server);
        // Its address says where a photo was taken, which is kept out of the log.
        let sent = self.http.get(url).send().await;
        let mut answer = sent
            .and_then(reqwest::Response::error_for_status)
            .map_err(reqwest::Error::without_url)?;
        let mut png = Vec::new();
        while let Some(more) = answer.chunk().await.map_err(reqwest::Error::without_url)? {
            png.extend_from_slice(&more);
            anyhow::ensure!(png.len() <= MOST, "it is larger than any piece");
        }
        anyhow::ensure!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "it is not a PNG");
        Ok(png)
    }

    async fn keep(&self, file: &Path, png: &[u8]) -> std::io::Result<()> {
        tokio::fs::create_dir_all(&self.folder).await?;
        // Whole under its own name or not there. Whoever writes a piece has its turn, so the draft is theirs alone.
        let draft = file.with_extension("part");
        tokio::fs::write(&draft, png).await?;
        tokio::fs::rename(&draft, file).await
    }

    /// Lets go of the pieces nobody has asked for in a month.
    pub async fn sweep(&self) {
        let Ok(mut entries) = tokio::fs::read_dir(&self.folder).await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            if age(&entry.path()).await.is_some_and(|age| age > FORGOTTEN) {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
        }
    }
}

async fn age(file: &Path) -> Option<Duration> {
    let modified = tokio::fs::metadata(file).await.ok()?.modified().ok()?;
    // One from the future, by a clock put right since, is as good as new.
    Some(
        SystemTime::now()
            .duration_since(modified)
            .unwrap_or_default(),
    )
}

async fn fresh(file: &Path) -> bool {
    age(file).await.is_some_and(|age| age < KEPT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(latitude: f64, longitude: f64) -> Place {
        Place {
            latitude,
            longitude,
            altitude: None,
        }
    }

    #[test]
    fn a_map_is_covered_whole_with_its_place_in_the_middle() {
        for at in [
            place(51.4778, -0.0015),
            place(-33.8568, 151.2153),
            place(0.0, 180.0),
            place(16.5, -179.9999),
        ] {
            let found = pieces(at);
            for (across, down) in [(0, 0), (319, 0), (0, 199), (319, 199), (160, 100)] {
                let on = |start: i64, at: i64| (start..start + i64::from(PIECE)).contains(&at);
                let covers = found
                    .iter()
                    .filter(|p| on(p.left, across) && on(p.top, down));
                assert_eq!(covers.count(), 1, "{at:?} at {across}, {down}");
            }
        }
    }

    #[test]
    fn a_place_is_on_the_piece_openstreetmap_says() {
        // Its own example of the arithmetic, for a school in Tokyo, three steps closer in.
        let found = pieces(place(35.6590699, 139.7006793));
        let middle =
            |start: i64, half: u32| (start..start + i64::from(PIECE)).contains(&i64::from(half));
        let own = found
            .iter()
            .find(|p| middle(p.left, WIDTH / 2) && middle(p.top, HEIGHT / 2))
            .unwrap();
        assert_eq!((own.x, own.y), (232_798 / 8, 103_246 / 8));
    }

    #[test]
    fn a_link_holds_the_place_whichever_side_of_nought_it_is() {
        for (_, link) in elsewhere(place(-33.8567844, -0.0015)) {
            assert!(
                link.contains("-33.856784") && link.contains("-0.001500"),
                "{link}"
            );
        }
    }

    #[tokio::test]
    async fn a_piece_is_asked_for_once_and_no_page_is_taken_for_one() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let server = axum::Router::new()
            .route(
                "/15/1/2.png",
                axum::routing::get(move || async move {
                    count.fetch_add(1, Ordering::Relaxed);
                    b"\x89PNG\r\n\x1a\nmap".to_vec()
                }),
            )
            .fallback(|| async { "<h1>slow down</h1>" });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, server).await });
        let state = tempfile::tempdir().unwrap();
        let maps = Maps::new(state.path(), &format!("http://{address}/")).unwrap();
        let (first, second) = tokio::join!(maps.piece(1, 2), maps.piece(1, 2));
        assert!(first.is_some() && first == second);
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        assert_eq!(maps.piece(3, 4).await, None);
        assert_eq!(maps.piece(1 << ZOOM, 0).await, None);
        maps.sweep().await;
        assert!(maps.piece(1, 2).await.is_some());
        assert_eq!(asked.load(Ordering::Relaxed), 1);
    }
}
