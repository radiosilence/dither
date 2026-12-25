//! Writing photos' files to a folder as they arrived, for an editor
//! ([`dither_client::export`]): asking for the folder, and how each export
//! is getting on, which the pages show.
//!
//! Not on a phone, where an app can write only to a folder of its own.

use dither_client::Stop;
use dither_client::api::Photo;
use dither_client::export::{self, Exported, Progress};
use dither_client::upload::human;
use futures::StreamExt as _;
use futures::channel::mpsc;
use koan_kit::app::*;
use koan_kit::components::ProgressRow;

use crate::albums::count;
use crate::library::library;
use crate::work::blocking;

/// Whether photos can be exported.
pub const EXPORTS: bool = cfg!(not(target_os = "ios"));

/// An export under way.
pub struct Exporting {
    id: u64,
    /// The folder's name.
    folder: String,
    at: Progress,
    stop: Stop,
}

/// Asks for a folder and writes the files of `photos` into it.
pub fn choose(photos: Vec<Photo>, cx: &mut App) {
    let lib = library(cx);
    let session = {
        let lib = lib.read(cx);
        lib.session.clone().filter(|_| !lib.demo)
    };
    let Some(session) = session.filter(|_| EXPORTS && !photos.is_empty()) else {
        return;
    };
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("export here".into()),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(folders))) = picked.await else {
            return;
        };
        let Some(to) = folders.into_iter().next() else {
            return;
        };
        let folder = to
            .file_name()
            .unwrap_or(to.as_os_str())
            .to_string_lossy()
            .into_owned();
        let stop = Stop::new();
        let id = cx.update(|cx| {
            lib.update(cx, |l, cx| {
                let id = l.exporting.last().map_or(0, |e| e.id + 1);
                l.exporting.push(Exporting {
                    id,
                    folder: folder.clone(),
                    at: Progress {
                        photos: photos.len(),
                        size: photos.iter().map(|p| p.bytes).sum(),
                        ..Progress::default()
                    },
                    stop: stop.clone(),
                });
                cx.notify();
                id
            })
        });
        let (tx, mut rx) = mpsc::unbounded::<Progress>();
        let done = {
            let stop = stop.clone();
            blocking(move || {
                export::export(&session.client, &photos, &to, &stop, |at| {
                    let _ = tx.unbounded_send(at);
                })
            })
        };
        let heard = async {
            while let Some(mut at) = rx.next().await {
                // A burst is drawn once.
                while let Ok(next) = rx.try_recv() {
                    at = next;
                }
                cx.update(|cx| {
                    lib.update(cx, |l, cx| {
                        if let Some(export) = l.exporting.iter_mut().find(|e| e.id == id) {
                            export.at = at;
                            cx.notify();
                        }
                    })
                });
            }
        };
        let (done, ()) = futures::join!(done, heard);
        cx.update(|cx| {
            lib.update(cx, |l, cx| {
                l.exporting.retain(|e| e.id != id);
                match done {
                    Some(done) => (l.notice, l.problem) = said(&done, &folder, stop.stopped()),
                    None => l.problem = Some("the export failed here".into()),
                }
                cx.notify();
            })
        });
    })
    .detach();
}

/// What is said of an export that is over, and what went wrong with it.
fn said(done: &Exported, folder: &str, stopped: bool) -> (Option<String>, Option<String>) {
    let stopped = if stopped { "stopped: " } else { "" };
    let mut notice = format!(
        "{stopped}{} exported to {folder}",
        count(done.photos as u64)
    );
    match done.left {
        0 => {}
        1 => notice.push_str(". one sidecar there had changed, and was left as it is"),
        n => notice.push_str(&format!(
            ". {n} sidecars there had changed, and were left as they are"
        )),
    }
    let problem = done
        .failed
        .first()
        .map(|(name, why)| match done.failed.len() {
            1 => format!("{name} wasn't exported: {why}"),
            n => format!("{n} weren't exported, {name} among them: {why}"),
        });
    (Some(notice).filter(|_| done.photos > 0), problem)
}

/// A row for each export under way.
pub fn rows(cx: &App) -> Vec<AnyElement> {
    let exporting = &library(cx).read(cx).exporting;
    exporting
        .iter()
        .map(|export| {
            let (at, stop) = (export.at, export.stop.clone());
            let bytes = at.bytes.min(at.size);
            ProgressRow::new(
                ("export", export.id as usize),
                format!("exporting to {}", export.folder),
            )
            .detail(format!(
                "{} of {}, {} of {}",
                at.done,
                count(at.photos as u64),
                human(bytes),
                human(at.size)
            ))
            .fraction((at.size > 0).then_some(bytes as f32 / at.size as f32))
            .on_stop(move |_, _, _| stop.stop())
            .into_any_element()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_export_says_what_it_did() {
        let done = Exported {
            photos: 12,
            left: 1,
            failed: vec![],
        };
        let (notice, problem) = said(&done, "for lightroom", false);
        assert_eq!(
            notice.unwrap(),
            "12 pictures exported to for lightroom. one sidecar there had changed, and was left as it is"
        );
        assert_eq!(problem, None);
        let none = Exported {
            failed: vec![("a.RAF".into(), "the disk is full".into())],
            ..Exported::default()
        };
        let (notice, problem) = said(&none, "x", false);
        assert_eq!(notice, None);
        assert_eq!(problem.unwrap(), "a.RAF wasn't exported: the disk is full");
    }
}
