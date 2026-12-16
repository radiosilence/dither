//! dither on koan-kit's updater: who the app is, the file its releases
//! carry, and its two settings (`[updates]` in `config.toml`).

use dither_client::config::{self, Updates};
use koan_kit::app::*;
use koan_kit::theme::Look;
use koan_kit::update::{self, Cask, Channel, Prefs, Updater};

use crate::library::library;

/// Starts the updater, following the settings as they were read.
pub fn install(cx: &mut App) {
    update::init(
        Updater {
            name: "dither",
            repo: "radiosilence/dither",
            version: crate::VERSION,
            build: env!("DITHER_APP_COMMIT"),
            dmg: "Dither.dmg",
            // None is released; Linux is built from source, which never
            // checks.
            appimage: "dither",
            casks: &[
                Cask {
                    token: "dither",
                    upgrade: "brew upgrade --cask radiosilence/tap/dither",
                },
                // `version :latest`, which only --greedy upgrades.
                Cask {
                    token: "dither@main",
                    upgrade: "brew upgrade --cask --greedy radiosilence/tap/dither@main",
                },
            ],
            cache: config::cache(),
            state: config::state(),
            window: |cx| cx.windows().first().copied(),
            notice: |text, cx| {
                library(cx).update(cx, |lib, cx| {
                    lib.notice = Some(text);
                    cx.notify();
                })
            },
        },
        cx,
    );
    let updates = library(cx).read(cx).config.settings.updates.clone();
    follow(&updates, cx);
}

pub fn follow(updates: &Updates, cx: &mut App) {
    update::follow(prefs(updates), cx);
}

fn prefs(updates: &Updates) -> Prefs {
    Prefs {
        auto: updates.auto,
        channel: updates.channel.map(|channel| match channel {
            config::Channel::Stable => Channel::Stable,
            config::Channel::Main => Channel::Main,
        }),
    }
}

/// The updates section of Settings; nothing in a build from source.
pub fn section(updates: &Updates, look: &Look, cx: &App) -> Option<AnyElement> {
    update::section(
        prefs(updates),
        |on, cx| set(cx, |u| u.auto = on),
        |channel, cx| {
            set(cx, |u| {
                u.channel = Some(match channel {
                    Channel::Stable => config::Channel::Stable,
                    Channel::Main => config::Channel::Main,
                })
            })
        },
        look,
        cx,
    )
}

fn set(cx: &mut App, change: impl FnOnce(&mut Updates)) {
    let lib = library(cx);
    let mut updates = lib.read(cx).config.settings.updates.clone();
    change(&mut updates);
    lib.update(cx, |lib, cx| lib.set_updates(updates, cx));
}
