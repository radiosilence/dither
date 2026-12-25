//! The app's settings and its account, in the config directory: the
//! defaults, then `config.toml`, then `config.local.toml`, then `DITHER_APP_*`
//! variables (`DITHER_APP_ENCODING__CONVERT_VIDEOS=false`), as kōan's are.
//! Only a variable naming a section and a key is read as a setting, so the
//! app's own switches (`DITHER_APP_CONFIG_DIR`, `DITHER_APP_DEMO`) are not
//! refused as unknown settings, and the server's `DITHER_*` never reach it.
//!
//! What is this machine's alone goes to `config.local.toml`: the account and
//! its token, and the paths of ffmpeg and ffprobe. What is taste (whether to
//! convert) goes to `config.toml`, which can be shared between machines.
//! Writes change only the key written and keep the files' comments.
//!
//! The files are read strictly: a key the app does not know is an error that
//! names it, rather than a setting silently ignored.

use std::path::{Path, PathBuf};

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use serde::{Deserialize, Serialize};

/// What is done to files before they are sent ([`crate::encode`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Encoding {
    /// Convert videos here, as the server would, and send the converted copy
    /// in place of the original; on a phone, take Photos' compatible copies
    /// (JPEG and H.264). Off, every file is sent as it is and kept by the
    /// server, which converts a copy of a video to show.
    pub convert_videos: bool,
    /// Show videos as they were recorded: neither side converts them, so an
    /// iPhone's HEVC and HDR play in browsers that can.
    pub keep_as_recorded: bool,
    /// ffmpeg and ffprobe, when they are not where they are looked for.
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    /// The switch HEIC and AVIF conversion had in an earlier version: read so
    /// a `config.toml` that names it still loads, and otherwise ignored.
    /// Never written.
    #[doc(hidden)]
    #[serde(skip_serializing)]
    pub convert_heif: Option<bool>,
}

/// Writing photos' files to a folder ([`crate::export`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Exporting {
    /// Replace an `.xmp` that has been changed in the folder with the
    /// library's, rather than leave it.
    pub overwrite_xmp: bool,
}

/// Keeping the app up to date, where it can replace itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Updates {
    /// Fetch each new version and install it when the app quits.
    pub auto: bool,
    /// Which builds to follow; unset, the channel this build came from, so
    /// one installed from the cask for main follows main.
    pub channel: Option<Channel>,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            auto: true,
            channel: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// The numbered releases.
    Stable,
    /// A build of each change to main, and the releases as they come.
    Main,
}

/// The account signed in to, and the session's token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub server: String,
    pub username: String,
    pub token: String,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("server", &self.server)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub encoding: Encoding,
    pub exporting: Exporting,
    pub updates: Updates,
    pub account: Option<Account>,
}

/// The settings, and the directory they were read from and are written to.
#[derive(Debug, Clone)]
pub struct Config {
    pub dir: PathBuf,
    pub settings: Settings,
}

/// The config directory: `DITHER_APP_CONFIG_DIR`, else the platform's.
pub fn dir() -> PathBuf {
    std::env::var_os("DITHER_APP_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::config_dir().map(|d| d.join("dither")))
        .unwrap_or_else(|| PathBuf::from(".dither"))
}

/// Where files made here wait to be sent: the platform's cache directory.
pub fn scratch() -> PathBuf {
    dirs::cache_dir()
        .map(|d| d.join("dither").join("prepared"))
        .unwrap_or_else(|| std::env::temp_dir().join("dither-prepared"))
}

/// Where a new version of the app is downloaded and checked.
pub fn cache() -> PathBuf {
    dirs::cache_dir()
        .map(|d| d.join("dither"))
        .unwrap_or_else(|| std::env::temp_dir().join("dither"))
}

/// Where each account's albums and pictures are kept between launches
/// ([`crate::cache`]): the platform's cache directory, which the system may
/// empty, costing only a slower first launch.
pub fn library() -> PathBuf {
    cache().join("library")
}

/// Where the app notes what it did last, which is neither a setting nor
/// safe to lose with the cache.
pub fn state() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .map(|d| d.join("dither"))
        .unwrap_or_else(dir)
}

const SHARED: &str = "config.toml";
const LOCAL: &str = "config.local.toml";

/// The file a key belongs in: secrets and this machine's paths stay local.
fn layer_of(path: &[&str]) -> &'static str {
    match path {
        ["account", ..] | ["encoding", "ffmpeg" | "ffprobe"] => LOCAL,
        _ => SHARED,
    }
}

impl Config {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let settings = Figment::from(Serialized::defaults(Settings::default()))
            .merge(Toml::file(dir.join(SHARED)))
            .merge(Toml::file(dir.join(LOCAL)))
            .merge(
                Env::prefixed("DITHER_APP_")
                    .filter(|key| key.as_str().contains("__"))
                    .split("__"),
            )
            .extract::<Settings>()
            .map_err(|e| format!("reading the settings in {}: {e}", dir.display()))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            settings,
        })
    }

    /// Write the encoding settings that differ from what was read, each to
    /// its file.
    pub fn set_encoding(&mut self, encoding: Encoding) -> Result<(), String> {
        let old = std::mem::replace(&mut self.settings.encoding, encoding.clone());
        let flags = [
            (
                "convert_videos",
                old.convert_videos,
                encoding.convert_videos,
            ),
            (
                "keep_as_recorded",
                old.keep_as_recorded,
                encoding.keep_as_recorded,
            ),
        ];
        for (key, was, now) in flags {
            if was != now {
                self.write(&["encoding", key], Some(toml_edit::value(now)))?;
            }
        }
        let paths = [
            ("ffmpeg", &old.ffmpeg, &encoding.ffmpeg),
            ("ffprobe", &old.ffprobe, &encoding.ffprobe),
        ];
        for (key, was, now) in paths {
            if was != now {
                let item = now
                    .as_ref()
                    .map(|p| toml_edit::value(p.to_string_lossy().into_owned()));
                self.write(&["encoding", key], item)?;
            }
        }
        Ok(())
    }

    /// Write the export settings that differ from what was read.
    pub fn set_exporting(&mut self, exporting: Exporting) -> Result<(), String> {
        let old = std::mem::replace(&mut self.settings.exporting, exporting);
        if old != exporting {
            let on = toml_edit::value(exporting.overwrite_xmp);
            self.write(&["exporting", "overwrite_xmp"], Some(on))?;
        }
        Ok(())
    }

    /// Write the update settings that differ from what was read.
    pub fn set_updates(&mut self, updates: Updates) -> Result<(), String> {
        let old = std::mem::replace(&mut self.settings.updates, updates.clone());
        if old.auto != updates.auto {
            self.write(&["updates", "auto"], Some(toml_edit::value(updates.auto)))?;
        }
        if old.channel != updates.channel {
            let item = updates.channel.map(|channel| {
                toml_edit::value(match channel {
                    Channel::Stable => "stable",
                    Channel::Main => "main",
                })
            });
            self.write(&["updates", "channel"], item)?;
        }
        Ok(())
    }

    /// Keep `account` (or forget the one kept).
    pub fn set_account(&mut self, account: Option<Account>) -> Result<(), String> {
        match &account {
            Some(a) => {
                self.write(&["account", "server"], Some(toml_edit::value(&a.server)))?;
                self.write(
                    &["account", "username"],
                    Some(toml_edit::value(&a.username)),
                )?;
                self.write(&["account", "token"], Some(toml_edit::value(&a.token)))?;
            }
            None => self.write(&["account"], None)?,
        }
        self.settings.account = account;
        Ok(())
    }

    /// Set (or, with `None`, remove) one key in the file it belongs in,
    /// leaving the rest of the file as it was.
    fn write(&self, path: &[&str], item: Option<toml_edit::Item>) -> Result<(), String> {
        let name = layer_of(path);
        let file = self.dir.join(name);
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("reading {}: {e}", file.display())),
        };
        let mut doc: toml_edit::DocumentMut = text
            .parse()
            .map_err(|e| format!("reading {}: {e}", file.display()))?;
        let (last, parents) = path.split_last().expect("a key");
        let mut table = doc.as_table_mut();
        for key in parents {
            if !table.contains_key(key) {
                if item.is_none() {
                    return Ok(());
                }
                table.insert(key, toml_edit::table());
            }
            table = table[*key]
                .as_table_mut()
                .ok_or_else(|| format!("{name}: {key} isn't a table"))?;
        }
        match item {
            Some(item) => {
                table.insert(last, item);
            }
            None => {
                table.remove(last);
            }
        }
        write_private(&file, doc.to_string().as_bytes(), name == LOCAL)
            .map_err(|e| format!("writing {}: {e}", file.display()))
    }
}

/// Write `bytes` to `file` whole or not at all; readable by this user alone
/// when `private`, as the token is.
fn write_private(file: &Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    let dir = file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.{:x}",
        file.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config"),
        fastrand::u64(..)
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let written = (|| {
        use std::io::Write;
        let mut f = options.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, file)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
// figment's `Jail` dictates its closures' error type.
#[allow(clippy::result_large_err)]
mod tests {
    use super::*;

    /// Runs `test` holding figment's lock on the environment, so a test
    /// that sets variables never runs beside one that reads them.
    fn jailed(test: impl FnOnce()) {
        figment::Jail::expect_with(|_| {
            test();
            Ok(())
        });
    }

    #[test]
    fn settings_read_in_layers_and_write_where_they_belong() {
        jailed(|| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(
                dir.path().join(SHARED),
                "# mine\n[encoding]\nconvert_videos = true # slow server\n",
            )
            .unwrap();
            let mut config = Config::load(dir.path()).unwrap();
            assert!(config.settings.encoding.convert_videos);
            assert!(!config.settings.encoding.keep_as_recorded);
            assert!(config.settings.account.is_none());

            let mut encoding = config.settings.encoding.clone();
            encoding.keep_as_recorded = true;
            encoding.ffmpeg = Some("/opt/ff/ffmpeg".into());
            config.set_encoding(encoding).unwrap();
            config
                .set_account(Some(Account {
                    server: "https://dither.example".into(),
                    username: "ann".into(),
                    token: "secret".into(),
                }))
                .unwrap();

            let shared = std::fs::read_to_string(dir.path().join(SHARED)).unwrap();
            assert!(shared.contains("# mine") && shared.contains("# slow server"));
            assert!(shared.contains("keep_as_recorded = true"));
            assert!(!shared.contains("secret") && !shared.contains("/opt/ff"));
            let local = std::fs::read_to_string(dir.path().join(LOCAL)).unwrap();
            assert!(local.contains("token = \"secret\"") && local.contains("/opt/ff/ffmpeg"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(dir.path().join(LOCAL))
                    .unwrap()
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o600);
            }

            let again = Config::load(dir.path()).unwrap();
            assert_eq!(again.settings, config.settings);
            assert!(!format!("{:?}", again.settings).contains("secret"));

            config.set_account(None).unwrap();
            assert!(Config::load(dir.path()).unwrap().settings.account.is_none());
        });
    }

    #[test]
    fn the_heic_switch_an_earlier_version_wrote_still_loads() {
        jailed(|| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(
                dir.path().join(SHARED),
                "[encoding]\nconvert_heif = false\n",
            )
            .unwrap();
            let mut config = Config::load(dir.path()).unwrap();
            let mut encoding = config.settings.encoding.clone();
            encoding.keep_as_recorded = true;
            config.set_encoding(encoding).unwrap();
            let again = Config::load(dir.path()).unwrap();
            assert!(again.settings.encoding.keep_as_recorded);
        });
    }

    #[test]
    fn whether_an_export_overwrites_is_kept() {
        jailed(|| {
            let dir = tempfile::tempdir().unwrap();
            let mut config = Config::load(dir.path()).unwrap();
            assert!(!config.settings.exporting.overwrite_xmp);
            for overwrite_xmp in [true, false] {
                let exporting = Exporting { overwrite_xmp };
                config.set_exporting(exporting).unwrap();
                let again = Config::load(dir.path()).unwrap();
                assert_eq!(again.settings.exporting, exporting);
            }
        });
    }

    #[test]
    fn update_settings_are_kept_and_an_unset_channel_stays_unset() {
        jailed(|| {
            let dir = tempfile::tempdir().unwrap();
            let mut config = Config::load(dir.path()).unwrap();
            assert_eq!(config.settings.updates, Updates::default());

            let mut updates = config.settings.updates.clone();
            updates.auto = false;
            config.set_updates(updates.clone()).unwrap();
            let again = Config::load(dir.path()).unwrap();
            assert!(!again.settings.updates.auto);
            assert_eq!(again.settings.updates.channel, None);

            for channel in [Channel::Main, Channel::Stable] {
                updates.channel = Some(channel);
                config.set_updates(updates.clone()).unwrap();
                let again = Config::load(dir.path()).unwrap();
                assert_eq!(again.settings.updates, updates);
            }
        });
    }

    #[test]
    fn a_key_it_does_not_know_is_named() {
        jailed(|| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(
                dir.path().join(SHARED),
                "[encoding]\nconvert_video = true\n",
            )
            .unwrap();
            let e = Config::load(dir.path()).unwrap_err();
            assert!(e.contains("convert_video"), "{e}");
        });
    }

    #[test]
    fn only_a_section_and_key_is_read_from_the_environment() {
        figment::Jail::expect_with(|jail| {
            let dir = tempfile::tempdir().unwrap();
            // The app's switches and the server's settings are not settings
            // here, and refusing them would lose the whole configuration.
            jail.set_env("DITHER_APP_DEMO", "1");
            jail.set_env("DITHER_APP_CONFIG_DIR", dir.path().display().to_string());
            jail.set_env("DITHER_PUBLIC_URL", "https://example.test");
            jail.set_env("DITHER_APP_ENCODING__CONVERT_VIDEOS", "false");
            let settings = Config::load(dir.path())
                .map_err(|e| e.to_string())?
                .settings;
            assert!(!settings.encoding.convert_videos);
            assert!(!settings.encoding.keep_as_recorded);
            Ok(())
        });
    }
}
