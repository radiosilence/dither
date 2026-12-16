//! The version and commit the app names: the workspace's version, or
//! `DITHER_APP_VERSION` where CI builds from main (`0.20.1-main.412`), which
//! the updater orders between the releases.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=DITHER_APP_VERSION");
    let version = std::env::var("DITHER_APP_VERSION")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").expect("cargo sets it"));
    println!("cargo:rustc-env=DITHER_APP_VERSION={version}");
    // A commit or a checkout moves the worktree's HEAD log.
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        println!("cargo:rerun-if-changed={dir}/HEAD");
        println!("cargo:rerun-if-changed={dir}/logs/HEAD");
    }
    let commit = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=DITHER_APP_COMMIT={commit}");
}

fn git(args: &[&str]) -> Option<String> {
    Command::new("git")
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}
