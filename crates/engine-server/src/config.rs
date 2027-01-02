//! Config layers (ARCHITECTURE.md 2.13): defaults, then `<config_dir>/engine.toml`, then env
//! `SWIFTLY_*`. Every value has a default that works inside the Docker image.

use std::path::{Path, PathBuf};

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use serde::{Deserialize, Serialize};

pub const DEFAULT_FFPROBE: &str = "/usr/lib/jellyfin-ffmpeg/ffprobe";
pub const DEFAULT_FFMPEG: &str = "/usr/lib/jellyfin-ffmpeg/ffmpeg";

/// A yes/no value as people write it, the same for every switch: `1`, `true`, `yes`, `on` or `0`,
/// `false`, `no`, `off`. Anything else is neither.
pub fn yes_or_no(text: &str) -> Option<bool> {
    let is = |words: [&str; 4]| words.iter().any(|w| text.trim().eq_ignore_ascii_case(w));
    if is(["1", "true", "yes", "on"]) {
        return Some(true);
    }
    is(["0", "false", "no", "off"]).then_some(false)
}

/// [`yes_or_no`] of a variable that no field of [`Config`] holds.
pub fn variable(name: &str) -> Option<bool> {
    yes_or_no(&std::env::var(name).ok()?)
}

fn switch<'de, D: serde::Deserializer<'de>>(de: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Written {
        Bool(bool),
        Number(i64),
        Text(String),
    }
    let text = match Written::deserialize(de)? {
        Written::Bool(b) => return Ok(b),
        Written::Number(n) => n.to_string(),
        Written::Text(t) => t,
    };
    yes_or_no(&text).ok_or_else(|| serde::de::Error::custom(format!("{text:?} is not yes or no")))
}

/// A secret value: no `Serialize`, and `Debug` prints `***`.
#[derive(Clone, Default, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

impl From<&str> for Secret {
    fn from(s: &str) -> Self {
        Secret(s.to_owned())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub media_dir: PathBuf,
    /// Every backup is also copied here when the folder is there (another disk, a network share).
    pub backup_second_dir: PathBuf,
    pub port: u16,
    pub server_name: String,
    pub ffprobe: PathBuf,
    pub ffmpeg: PathBuf,
    /// `Name=path:type,...`; overrides the automatic library detection.
    pub libraries: Option<String>,
    /// First-run admin from the environment. Never logged.
    pub admin_user: Option<String>,
    #[serde(skip_serializing)]
    pub admin_password: Option<Secret>,
    /// A file that holds the admin password (Docker secret); used when the variable is not set.
    pub admin_password_file: Option<PathBuf>,
    /// Below this much free space on /config the server warns; below a tenth of it, it stops.
    pub min_free_mb: u64,
    /// Daily backups kept (one per day).
    pub backup_keep: usize,
    /// Weekly backups kept besides the daily ones.
    pub backup_weekly_keep: usize,
    /// Hours between database backups.
    pub backup_every_hours: u64,
    pub max_connections: usize,
    /// Proxies (CIDR ranges) whose `Forwarded` / `X-Forwarded-For` headers count. Loopback
    /// always does.
    #[serde(default)]
    pub trusted_proxies: Vec<String>,
    /// `SWIFTLY_HTTPS_PORT` (default 8920): the port of the own HTTPS. Nothing listens there until an
    /// administrator switches it on.
    pub https_port: u16,
    /// Size limit of the resized-image cache in GiB.
    pub cache_images_max_gb: u64,
    /// Size limit of the metadata pictures (TMDB, frame grabs) in GiB, each.
    pub cache_meta_max_gb: u64,
    /// Cached files nobody used for this many days are removed.
    pub cache_max_age_days: u64,
    /// The public address behind a proxy (`SWIFTLY_PUBLISHED_URL`): its origin may open the v1
    /// events socket from a browser besides the server's own.
    pub published_url: Option<String>,
    /// Item pictures load without a token (`SWIFTLY_ANONYMOUS_IMAGES`, default true: Jellyfin apps that
    /// fetch posters without auth keep working). Set false to demand a token, header, cookie or `api_key`;
    /// the login screen's avatars stay open either way. Only read at the first start that sees `false`:
    /// it is copied into the settings (`images.anonymous`), which decide from then on.
    #[serde(deserialize_with = "switch")]
    pub anonymous_images: bool,
    /// `SWIFTLY_ALLOW_SETUP` (default true): false switches the first-run setup routes off (404),
    /// for installs that are provisioned from the environment.
    #[serde(deserialize_with = "switch")]
    pub allow_setup: bool,
    /// `SWIFTLY_DISCOVERY` (default true): answer "who is JellyfinServer?" on UDP 7359.
    #[serde(deserialize_with = "switch")]
    pub discovery: bool,
    /// `SWIFTLY_MUSIC` (default false; `1` or `true`): Soulseek and Usenet for music requests, and AcoustID. Off = nothing of
    /// it is there or runs; what is stored stays as it is. Music requests over Lidarr, the own music library with its loudness,
    /// the music pages of the browser and the music apps never depend on it.
    #[serde(deserialize_with = "switch")]
    pub music: bool,
    /// `SWIFTLY_PURGE_MISSING` (default false; `1` or `true`): the nightly care deletes titles whose files are gone for 30 days,
    /// with their places in collections, edits and matches. Off = they stay hidden and come back as they were.
    #[serde(deserialize_with = "switch")]
    pub purge_missing: bool,
    /// `SWIFTLY_LIVETV_PRESETS`: comma list of built-in channel list ids (for example
    /// `oeffentlich-rechtlich`) that are switched on at start. Idempotent, never switches one off.
    pub livetv_presets: String,
    /// `SWIFTLY_PLUGINS_DEV_DIR`: a folder with `.wasm` files of plugins somebody works on. They stand under "Development"
    /// where plugins are added. Not for a server other people use.
    pub plugins_dev_dir: Option<PathBuf>,
    /// `SWIFTLY_UPDATE_CHECK` (default true): look once a day for a newer version. Off = no request
    /// to GitHub at all.
    #[serde(deserialize_with = "switch")]
    pub update_check: bool,
    /// `SWIFTLY_UPDATE_SOURCE`, from the environment only: the releases list address instead of
    /// GitHub's (the lab and the tests).
    #[serde(skip)]
    pub update_source: Option<String>,
    /// `SWIFTLY_ACME_URL`, from the environment only: another ACME server than Let's Encrypt (one of the own
    /// network, the tests).
    #[serde(skip)]
    pub acme_url: Option<String>,
    /// `SWIFTLY_ACME_ROOT`, from the environment only: the PEM file with the root of that server.
    #[serde(skip)]
    pub acme_root: Option<PathBuf>,
    /// Not a setting: the launcher watches this start, the first one of an update.
    #[serde(skip)]
    pub first_start: bool,
    /// Not a setting: the launcher went back from this version.
    #[serde(skip)]
    pub rolled_back: Option<String>,
    /// Not a setting: that was the wish of the administrator (`go-back`).
    #[serde(skip)]
    pub gone_back: bool,
    /// Not a setting: the version never came up, so the database it leaves holds nothing new.
    #[serde(skip)]
    pub database_unused: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            config_dir: "/config".into(),
            cache_dir: "/cache".into(),
            media_dir: "/media".into(),
            backup_second_dir: "/backups".into(),
            port: 8096,
            server_name: engine_core::DEFAULT_SERVER_NAME.into(),
            ffprobe: DEFAULT_FFPROBE.into(),
            ffmpeg: DEFAULT_FFMPEG.into(),
            libraries: None,
            admin_user: None,
            admin_password: None,
            admin_password_file: None,
            min_free_mb: 1024,
            backup_keep: 7,
            backup_weekly_keep: 4,
            backup_every_hours: 24,
            max_connections: 1024,
            trusted_proxies: Vec::new(),
            https_port: 8920,
            cache_images_max_gb: 5,
            cache_meta_max_gb: 2,
            cache_max_age_days: 180,
            published_url: None,
            anonymous_images: true,
            allow_setup: true,
            discovery: true,
            music: false,
            purge_missing: false,
            livetv_presets: String::new(),
            plugins_dev_dir: None,
            update_check: true,
            update_source: None,
            acme_url: None,
            acme_root: None,
            first_start: false,
            rolled_back: None,
            gone_back: false,
            database_unused: false,
        }
    }
}

impl Config {
    /// `scheme://host[:port]` of `published_url`.
    pub fn published_origin(&self) -> Option<String> {
        let u = self.published_url.as_deref()?.trim();
        let (scheme, rest) = u.split_once("://")?;
        let host = rest.split(['/', '?', '#']).next()?;
        (!host.is_empty() && matches!(scheme, "http" | "https"))
            .then(|| format!("{scheme}://{host}"))
    }

    /// Defaults, then the toml file in the config dir, then the environment.
    pub fn load() -> Result<Config, String> {
        // The config dir itself can only come from the environment (or the default).
        let dir = std::env::var_os("SWIFTLY_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| Config::default().config_dir);
        Self::load_from(&dir)
    }

    pub fn load_from(config_dir: &Path) -> Result<Config, String> {
        let defaults = Config {
            config_dir: config_dir.to_path_buf(),
            ..Config::default()
        };
        let mut cfg: Config = Figment::from(Serialized::defaults(defaults))
            .merge(Toml::file(config_dir.join("engine.toml")))
            .merge(Env::prefixed("SWIFTLY_"))
            .extract()
            .map_err(|e| {
                format!("the settings are not valid ({e}). Fix or remove engine.toml and the SWIFTLY_ variables")
            })?;
        // The tools run as programs: their paths come from the environment only, never from a
        // file in the (writable) config folder.
        let env_path = |name: &str, default: &str| {
            std::env::var_os(name).map_or_else(|| PathBuf::from(default), PathBuf::from)
        };
        cfg.ffprobe = env_path("SWIFTLY_FFPROBE", DEFAULT_FFPROBE);
        cfg.ffmpeg = env_path("SWIFTLY_FFMPEG", DEFAULT_FFMPEG);
        cfg.update_source = std::env::var("SWIFTLY_UPDATE_SOURCE")
            .ok()
            .filter(|s| !s.trim().is_empty());
        cfg.acme_url = std::env::var("SWIFTLY_ACME_URL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        cfg.acme_root = std::env::var_os("SWIFTLY_ACME_ROOT").map(PathBuf::from);
        Ok(cfg)
    }

    /// The first-admin password: the variable, else the first line of `SWIFTLY_ADMIN_PASSWORD_FILE`.
    pub fn admin_password_value(&self) -> Option<Secret> {
        if let Some(p) = &self.admin_password {
            return Some(p.clone());
        }
        let text = std::fs::read_to_string(self.admin_password_file.as_ref()?).ok()?;
        let line = text.lines().next()?.trim_end_matches('\r');
        (!line.is_empty()).then(|| Secret::from(line))
    }

    pub fn db_path(&self) -> PathBuf {
        self.config_dir.join("engine.db")
    }

    pub fn backup_dir(&self) -> PathBuf {
        self.config_dir.join("backups")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_overrides_defaults() {
        let d = std::env::temp_dir().join(format!("engine-cfg-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        std::fs::write(
            d.join("engine.toml"),
            "port = 9000\nserver_name = \"Home\"\n",
        )
        .ok();
        let c = Config::load_from(&d).unwrap_or_default();
        assert_eq!((c.port, c.server_name.as_str()), (9000, "Home"));
        assert_eq!(c.media_dir, PathBuf::from("/media"));
        assert_eq!(c.config_dir, d);
        assert!(!c.music, "music is off by default");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod music_tests {
    use super::*;

    /// The variable takes `1` as well as `true` (an environment value `1` reads as a number, like in the file).
    #[test]
    fn the_music_switch_takes_one_and_true() {
        for (text, want) in [
            ("music = 1", true),
            ("music = true", true),
            ("music = 0", false),
            ("music = false", false),
            ("port = 9000", false),
        ] {
            let d = tempfile::tempdir().unwrap();
            std::fs::write(d.path().join("engine.toml"), text).unwrap();
            assert_eq!(Config::load_from(d.path()).unwrap().music, want, "{text}");
        }
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("engine.toml"), "music = \"maybe\"").unwrap();
        assert!(Config::load_from(d.path()).is_err());
    }
}

#[cfg(test)]
mod switch_tests {
    use super::*;

    /// Every switch of the settings takes every way to say yes and no.
    #[test]
    fn every_switch_takes_every_yes_and_no() {
        let said = |text: &str| {
            let d = tempfile::tempdir().unwrap();
            std::fs::write(d.path().join("engine.toml"), text).unwrap();
            Config::load_from(d.path())
        };
        type Get = fn(&Config) -> bool;
        let all: [(&str, Get); 6] = [
            ("anonymous_images", |c| c.anonymous_images),
            ("allow_setup", |c| c.allow_setup),
            ("discovery", |c| c.discovery),
            ("music", |c| c.music),
            ("purge_missing", |c| c.purge_missing),
            ("update_check", |c| c.update_check),
        ];
        for (name, get) in all {
            for (word, want) in [
                ("true", true),
                ("1", true),
                ("\"on\"", true),
                ("\"Yes\"", true),
                ("false", false),
                ("0", false),
                ("\"OFF\"", false),
                ("\"no\"", false),
            ] {
                let c = said(&format!("{name} = {word}"))
                    .unwrap_or_else(|e| panic!("{name} = {word}: {e}"));
                assert_eq!(get(&c), want, "{name} = {word}");
            }
            assert!(said(&format!("{name} = \"maybe\"")).is_err(), "{name}");
        }
    }
}

#[cfg(test)]
mod red_tests {
    use super::*;

    /// SEC: the tool paths come from the environment only, never from a file in /config.
    #[test]
    fn toml_can_not_set_the_tool_paths() {
        let d = std::env::temp_dir().join(format!("engine-cfg2-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        std::fs::write(
            d.join("engine.toml"),
            "ffprobe = \"/evil/ffprobe\"\nffmpeg = \"/evil/ffmpeg\"\n",
        )
        .ok();
        let c = Config::load_from(&d).unwrap_or_default();
        assert_ne!(c.ffprobe, PathBuf::from("/evil/ffprobe"));
        assert_ne!(c.ffmpeg, PathBuf::from("/evil/ffmpeg"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
