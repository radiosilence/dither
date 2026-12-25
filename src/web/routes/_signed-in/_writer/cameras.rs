//! Cameras, at `/cameras`: those that send photos to the library by themselves
//! (`crate::cameras`), and how one is set up to.
//!
//! What can be done for the owner is done: the certificate is a file to
//! download, and the values to enter for the network are given. A camera is
//! paired by typing the six digits it shows, and wrong ones are counted per
//! account, since there are only a million. While a camera is being set up an
//! admin sees how far it has got; nobody else, since whose it is is not known
//! until it is paired.
//!
//! There is no such page where the server does not answer cameras.

use askama::Template;
use askama_datastar::{Html, PatchSignals};
use askamastar::{Back, Changes, Live, Page, Part, get, post, view};
use axum::Extension;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response, Result};
use koan_kit_web as kit;

use crate::auth::session::Session;
use crate::cameras::{Seen, Stage};
use crate::db::{PairedCamera, cut};
use crate::error::{AppError, AppResult};
use crate::topics::Topic;
use crate::web::AppState;
use crate::web::layout::{Draw, Frame, Helpers as _, Name};
use crate::web::paths;
use crate::web::routes::__root::Who;
use crate::web::routes::_signed_in::_writer::library::Library;

/// The signal the code is bound to: the page's own, never sent, so that
/// pairing a camera can empty it.
pub const CODE: &str = "_code";
/// The longest name of a camera kept, in characters: all that `c2c` takes of one, since it is what tells two apart.
const NAME_MAX: usize = 200;
/// How many of the files that were not kept are named for each camera.
const REFUSED: usize = 5;

#[get("/cameras")]
pub struct Cameras {}

/// Pairing the camera that shows a code.
#[post("/cameras")]
pub struct Pair {
    code: String,
}

#[post("/cameras/{id}/unpair")]
pub struct Unpair {
    id: String,
}

#[view("_signed-in/_writer/cameras/page.html")]
pub struct CamerasPage {
    frame: Frame,
    list: Live<List>,
    outcome: Html,
    /// The address a camera is to ask for names.
    dns: String,
    takes_videos: bool,
    /// How far cameras being set up have got, for an admin.
    steps: Option<Live<Steps>>,
}

/// The cameras paired with the library.
#[view("_signed-in/_writer/cameras/-list.html")]
struct List {
    cameras: Vec<PairedCamera>,
}

impl List {
    /// How many files of `camera`'s were not kept besides those named.
    fn unnamed(&self, camera: &PairedCamera) -> u64 {
        camera.refused.len().saturating_sub(REFUSED) as u64
    }
}

#[view("_signed-in/_writer/cameras/-steps.html")]
struct Steps {
    /// The last first.
    steps: Vec<Seen>,
}

/// What typing a code came to.
enum Paired {
    Nothing,
    Wrong,
    TooMany,
    /// By this name.
    As(String),
}

#[derive(Template)]
#[template(path = "_signed-in/_writer/cameras/-outcome.html")]
struct Outcome {
    paired: Paired,
}

crate::i18n::translated!(CamerasPage, List, Steps, Outcome);

impl Part for List {
    type Key = ();
    type Cx = Who;

    fn key(&self) {}

    async fn load((): (), Who { state, session }: &Who) -> Result<Self> {
        session.stands()?;
        let cameras = state
            .db
            .paired_cameras(session.user_id, &session.library)
            .await;
        Ok(Self {
            cameras: cameras.map_err(AppError::from)?,
        })
    }

    fn changes((): (), Who { state, session }: &Who) -> Changes {
        let cameras = Topic::Cameras(session.library.clone());
        state.db.topics().follow([cameras])
    }
}

impl Part for Steps {
    type Key = ();
    type Cx = Who;

    fn key(&self) {}

    async fn load((): (), Who { state, session }: &Who) -> Result<Self> {
        session.stands()?;
        let cameras = state.cameras.as_ref().filter(|_| session.admin());
        Ok(Self {
            steps: cameras.ok_or(AppError::NotFound)?.steps(),
        })
    }

    fn changes((): (), Who { state, .. }: &Who) -> Changes {
        state.db.topics().follow([Topic::CameraSteps])
    }
}

impl Page for Cameras {
    type Cx = Who;
    type View = CamerasPage;

    async fn load(&self, cx: &Who) -> Result<CamerasPage> {
        let Who { state, session } = cx;
        session.stands()?;
        let cameras = state.cameras.as_ref().ok_or(AppError::NotFound)?;
        Ok(CamerasPage {
            frame: Frame::new(state, session, Name::Cameras),
            list: List::live((), cx).await?,
            outcome: Outcome {
                paired: Paired::Nothing,
            }
            .draw(),
            dns: cameras.ip.to_string(),
            takes_videos: state.config.max_video_bytes().is_some(),
            steps: match session.admin() {
                true => Some(Steps::live((), cx).await?),
                false => None,
            },
        })
    }

    fn changes(&self, cx: &Who) -> Changes {
        Changes::default().or(cx.session.changed())
    }
}

pub async fn pair(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    Pair { code }: Pair,
) -> AppResult<Response> {
    let cameras = state.cameras.as_ref().ok_or(AppError::NotFound)?;
    let answer = |paired| Outcome { paired }.draw().patch().into();
    if state.camera_codes.exhausted(&session.user_id) {
        return Ok(askama_datastar::events([answer(Paired::TooMany)]));
    }
    let code: String = code.chars().filter(char::is_ascii_digit).collect();
    let Some(waiting) = cameras.claim(&code) else {
        state.camera_codes.record(session.user_id);
        return Ok(askama_datastar::events([answer(Paired::Wrong)]));
    };
    let said: String = waiting.client.chars().filter(|c| !c.is_control()).collect();
    let name = cut(said.trim(), NAME_MAX);
    let paired = state
        .db
        .pair_camera(session.user_id, &session.library, waiting.key, &name)
        .await?;
    if !paired {
        return Err(AppError::NotFound);
    }
    tracing::info!(camera = %name, version = %waiting.version, by = %session.username, "camera paired");
    let emptied = serde_json::Map::from_iter([(CODE.to_string(), "".into())]);
    Ok(askama_datastar::events([
        answer(Paired::As(name)),
        PatchSignals::new(serde_json::Value::from(emptied).to_string()).into(),
    ]))
}

pub async fn unpair(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    back: Back,
    Unpair { id }: Unpair,
) -> AppResult<Back> {
    if !state.db.unpair_camera(session.user_id, &id).await? {
        return Err(AppError::NotFound);
    }
    tracing::info!(camera = %id, by = %session.username, "camera unpaired");
    Ok(back)
}

/// The root certificate, for a camera's memory card. As bytes to save: said to
/// be a certificate, an iPhone offers to install it instead.
pub async fn root(State(state): State<AppState>, Path(which): Path<String>) -> Response {
    let unlimited = match which.as_str() {
        "ca.crt" => false,
        "unlimited.crt" => true,
        _ => return AppError::NotFound.into_response(),
    };
    let Some(cameras) = &state.cameras else {
        return AppError::NotFound.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"ca.crt\"",
            ),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        cameras.root(unlimited).to_string(),
    )
        .into_response()
}
