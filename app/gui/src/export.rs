//! Writing photos' files to a folder as they arrived, for an editor
//! ([`dither_client::export`]): asking for the folder, and how each export
//! is getting on, which the pages show.
//!
//! Not on a phone, where an app can write only to a folder of its own.

use std::sync::atomic::{AtomicU64, Ordering};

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
    /// Unlike any other's in this run of the app.
    id: u64,
    /// The folder's name.
    folder: String,
    at: Progress,
    stop: Stop,
}

impl Drop for Exporting {
    /// Let go of, as when its account signs out, it goes no further.
    fn drop(&mut self) {
        self.stop.stop();
    }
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
        starting_directory: None,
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
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let begun = cx.update(|cx| {
            lib.update(cx, |l, cx| {
                // Signed out while the folder was being chosen.
                if !(l.session.as_ref()).is_some_and(|s| s.same_account(&session)) {
                    return false;
                }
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
                true
            })
        });
        if !begun {
            return;
        }
        let settings = cx.update(|cx| lib.read(cx).config.settings.exporting);
        let (tx, mut rx) = mpsc::unbounded::<Progress>();
        let done = {
            let stop = stop.clone();
            blocking(move || {
                export::export(&session.client, &photos, &to, settings, &stop, |at| {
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
                let Some(at) = l.exporting.iter().position(|e| e.id == id) else {
                    return;
                };
                let stopped = stop.stopped();
                l.exporting.remove(at);
                let (notice, problem) = match done {
                    Some(done) => said(&done, &folder, stopped),
                    None => (None, Some("the export failed here".into())),
                };
                // What is being said of something else stays.
                l.notice = notice.or(l.notice.take());
                l.problem = problem.or(l.problem.take());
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
        1 => notice.push_str(". one file there had been changed, and was left as it is"),
        n => notice.push_str(&format!(
            ". {n} files there had been changed, and were left as they are"
        )),
    }
    let problem = done
        .failed
        .first()
        .map(|(name, why)| match done.failed.len() {
            1 => format!("{name} wasn't exported: {why}"),
            n => format!("{n} weren't exported, {name} among them: {why}"),
        });
    ((done.photos > 0).then_some(notice), problem)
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
            "12 photos exported to for lightroom. one file there had been changed, and was left as it is"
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
