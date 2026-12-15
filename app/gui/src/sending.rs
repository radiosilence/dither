//! The uploads as rows: each file waiting, converting here, being sent or
//! checked, with a stop; and those that failed, with why and a retry.

use dither_client::upload::{Item, Phase, human};
use koan_kit::app::*;
use koan_kit::components::{Banner, ProgressRow};
use koan_kit::theme::{Icon, Tone};

use crate::library::library;

/// The rows for the uploads going to `album`, or to any album.
pub fn rows(album: Option<&str>, cx: &App) -> Vec<AnyElement> {
    let lib = library(cx);
    let items: Vec<Item> = lib
        .read(cx)
        .sending
        .iter()
        .filter(|item| album.is_none_or(|a| item.album == a))
        .cloned()
        .collect();
    let fetching = lib.read(cx).fetching;
    let fetching = (fetching > 0).then(|| {
        ProgressRow::new("from-photos", "from photos")
            .detail(if fetching == 1 {
                "getting one from photos".to_string()
            } else {
                format!("getting {fetching} from photos")
            })
            .fraction(None)
            .into_any_element()
    });
    fetching
        .into_iter()
        .chain(items.into_iter().filter_map(|item| row(item, cx)))
        .collect()
}

fn row(item: Item, cx: &App) -> Option<AnyElement> {
    let lib = library(cx);
    let id = item.id;
    let (detail, fraction) = match &item.phase {
        Phase::Waiting => ("waiting".to_string(), None),
        Phase::Converting(done) => ("converting here".to_string(), Some(*done)),
        Phase::Sending => (
            format!("sending, {} of {}", human(item.sent), human(item.size)),
            (item.size > 0).then(|| item.sent as f32 / item.size as f32),
        ),
        Phase::Finishing => ("checking".to_string(), None),
        Phase::Failed(why) => {
            let (retry, clear) = (lib.clone(), lib.clone());
            return Some(
                Banner::new(
                    Icon::Warning,
                    format!("{} wasn't sent: {why}", item.name),
                    Tone::Bad,
                )
                .action("retry", move |_, _, cx| {
                    if let Some(uploads) = retry.read(cx).uploads().cloned() {
                        uploads.retry(id);
                    }
                })
                .action("dismiss", move |_, _, cx| {
                    if let Some(uploads) = clear.read(cx).uploads().cloned() {
                        uploads.clear_ended();
                    }
                })
                .into_any_element(),
            );
        }
        Phase::Done { .. } | Phase::Cancelled => return None,
    };
    let detail = match &item.note {
        Some(note) => format!("{detail} · {note}"),
        None => detail,
    };
    Some(
        ProgressRow::new(("upload", id as usize), item.name.clone())
            .detail(detail)
            .fraction(fraction)
            .on_stop(move |_, _, cx| {
                if let Some(uploads) = lib.read(cx).uploads().cloned() {
                    uploads.cancel(id);
                }
            })
            .into_any_element(),
    )
}
