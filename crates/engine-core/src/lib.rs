//! Use cases of the engine (ARCHITECTURE.md 7.1 C). No HTTP, no async: the repository traits are
//! synchronous, adapters call this crate through `spawn_blocking`. Every item read goes through
//! `Policy::can_see` here (SECURITY.md 2.13); adapters never filter.

mod accounts;
pub mod activity;
mod admin;
pub mod advanced;
mod appauth;
pub mod audio_copy;
pub mod audio_out;
mod because;
pub mod bookmarks;
mod vault;
pub use old_server::OldServer;
pub use vault::PasswordVault;
mod browse;
mod called;
mod collections;
pub mod conditions;
mod facts;
mod find;
mod fit;
mod follow;
pub mod groups;
pub mod identity;
mod invite;
pub mod levels;
mod library;
pub mod list_rule;
mod live;
mod live_feed;
pub mod livetv;
mod loudness;
pub mod lyrics;
pub mod media_edit;
mod missing;
pub mod music_affinity;
pub mod music_mix;
pub mod music_queue;
pub mod music_sound;
mod next;
mod nfo_write;
mod notice_relay;
mod old_server;
pub mod optimized;
mod place;
mod plan;
mod play;
mod play_order;
pub mod playlists;
mod plugin_actions;
pub mod radio;
pub mod range;
mod reach;
pub mod remote;
pub mod requests_switch;
mod rights;
pub mod safefile;
mod session;
pub mod sound;
mod stream_grant;
pub use stream_grant::{GRANT_CAP, GRANT_TTL_MS};
pub mod settings;
pub mod subs;
pub mod subs_remote;
pub mod syncplay;
pub mod tcswitch;
mod tracks;
pub mod transcode;
mod trickplay;
mod userdata;
mod watch_sync;

use std::sync::Arc;

use engine_auth::{Limit, QcLimits, QuickConnectStore, RateLimiter};
use engine_domain::{
    ApiKeyRepo, DeviceRepo, DirRepo, FileRepo, Id, ImageRepo, ItemRepo, LibraryRepo, PlayEventRepo,
    SettingRepo, SyncRepo, UserItemDataRepo, UserRepo,
};

pub use accounts::{APP_CARD_KEYS, ARRIVALS_KEY, DISPLAY_PREFS_KEY, HOME_LAYOUT_KEY};
pub use because::Because;
pub use browse::Facets;
pub use engine_ffmpeg::hw::Tuning;
pub use facts::SongFacts;
pub use invite::{InviteError, InviteInfo};
pub use library::{
    ArtistSlot, BookChapter, BookPart, BookView, ItemView, MusicRefs, NextUpQuery, PartView,
    SourceView, one_artist_named, part_at,
};
pub use library::{EpisodeQuery, LatestQuery, TitleSight, neighbours};
pub use live::{DeviceCaps, NowPlaying, SessionView};
pub use live_feed::{LIVE_FORMAT_CODE, LIVE_FORMAT_TEXT, LiveRules, LiveWatch};
pub use next::{NextMode, SEASON_AT_ONCE, SeriesNext};
pub use place::Place;
pub use plan::{
    Decision, DirectPlayDecider, LadderDecider, PlanAsk, PlanInput, PlayGrant, PlaySession,
    PlaybackDecider, SIGNED_URL_EXTRA_MS, subtitle_need_for,
};
pub use play::{
    ImageFile, MAX_IMAGE_BYTES, MAX_RESUME_PCT, MIN_RESUME_DURATION_MS, MIN_RESUME_PCT, PlayExtra,
    PlaybackPlan, ProgressKind, ProgressReport, ResumeFrom, StopOutcome, StreamOutcome, StreamPlan,
    content_type_for, stop_outcome,
};
pub use playlists::PlaylistItem;
pub use session::{HOME_UNSURE, LoginOk, LoginRequest, SEERR_APP, SEERR_DEVICE_PREFIX, Session};
pub use swiftly_naming::{artist_key as artist_id_key, split_artist_names};
pub use tracks::{TRACKS_KEY, TrackWish};
pub use trickplay::TrickplaySet;
pub use userdata::{DataPatch, Home};

/// What two spellings of one artist's name share: the same the scanner goes by ("Beyoncé", "Beyonce";
/// "AC/DC", "ACDC"). For comparing only; an id made of a name stays with [`artist_id_key`].
pub fn artist_key(name: &str) -> String {
    match engine_domain::namesakes::one_name(name) {
        key if key.is_empty() => artist_id_key(name),
        key => key,
    }
}

/// All repositories the use cases need. Build it from one object that implements them all
/// (`engine-db`, `FakeRepos`) with [`Repos::from_one`].
#[derive(Clone)]
pub struct Repos {
    pub libraries: Arc<dyn LibraryRepo>,
    pub dirs: Arc<dyn DirRepo>,
    pub files: Arc<dyn FileRepo>,
    pub items: Arc<dyn ItemRepo>,
    pub users: Arc<dyn UserRepo>,
    pub devices: Arc<dyn DeviceRepo>,
    pub data: Arc<dyn UserItemDataRepo>,
    pub images: Arc<dyn ImageRepo>,
    pub sync: Arc<dyn SyncRepo>,
    pub api_keys: Arc<dyn ApiKeyRepo>,
    pub events: Arc<dyn PlayEventRepo>,
    pub settings: Arc<dyn SettingRepo>,
}

impl Repos {
    pub fn from_one<T>(all: T) -> Self
    where
        T: LibraryRepo
            + DirRepo
            + FileRepo
            + ItemRepo
            + UserRepo
            + DeviceRepo
            + UserItemDataRepo
            + ImageRepo
            + SyncRepo
            + ApiKeyRepo
            + PlayEventRepo
            + SettingRepo
            + 'static,
    {
        let a = Arc::new(all);
        Repos {
            libraries: Arc::clone(&a) as Arc<dyn LibraryRepo>,
            dirs: Arc::clone(&a) as Arc<dyn DirRepo>,
            files: Arc::clone(&a) as Arc<dyn FileRepo>,
            items: Arc::clone(&a) as Arc<dyn ItemRepo>,
            users: Arc::clone(&a) as Arc<dyn UserRepo>,
            devices: Arc::clone(&a) as Arc<dyn DeviceRepo>,
            data: Arc::clone(&a) as Arc<dyn UserItemDataRepo>,
            images: Arc::clone(&a) as Arc<dyn ImageRepo>,
            api_keys: Arc::clone(&a) as Arc<dyn ApiKeyRepo>,
            events: Arc::clone(&a) as Arc<dyn PlayEventRepo>,
            settings: Arc::clone(&a) as Arc<dyn SettingRepo>,
            sync: a as Arc<dyn SyncRepo>,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CoreConfig {
    pub server_id: Id,
    pub server_name: String,
    pub quick_connect_enabled: bool,
}

/// Cached NextUp answers: (user, query) -> (time, state of the library, views).
pub(crate) type NextCache = std::collections::HashMap<(Id, String), (i64, u64, Vec<ItemView>)>;

/// Lists that fill themselves, as they were worked out last: (user, list) -> (time, state of the library, rule, entries).
pub(crate) type RuleLists =
    std::collections::HashMap<(Id, Id), (i64, u64, String, Arc<Vec<engine_domain::PlaylistEntry>>)>;

/// Failed logins per (user, client ip): `(failures, locked_until, last_failure)`.
pub type FailMap = std::collections::HashMap<(Id, String), (u32, i64, i64)>;

/// What a server is called that nobody gave a name.
pub const DEFAULT_SERVER_NAME: &str = "Swiftly Engine";

pub(crate) struct Inner {
    /// The id the apps know this server by: `config.server_id` until an import or the administrator sets another.
    pub server_id: std::sync::RwLock<Id>,
    pub repos: Repos,
    pub config: CoreConfig,
    pub qc: QuickConnectStore,
    pub login_limit: RateLimiter,
    /// Logins per account name, across all client IPs.
    pub account_limit: RateLimiter,
    pub qc_init_limit: RateLimiter,
    /// Initiate from a REMOTE peer: 20/min (the LAN limit above is 60/min).
    pub qc_init_remote: RateLimiter,
    pub qc_poll_ip: RateLimiter,
    pub qc_poll_secret: RateLimiter,
    pub clock: Box<dyn Fn() -> i64 + Send + Sync>,
    /// Milliseconds that only pass, whatever the wall clock does; `None` = `clock`.
    pub steady: Option<Box<dyn Fn() -> i64 + Send + Sync>>,
    /// Extra roots for generated images (thumbnail cache); library roots always count.
    pub image_dirs: Vec<std::path::PathBuf>,
    /// Where uploaded pictures are stored (inside one of `image_dirs`).
    pub upload_dir: Option<std::path::PathBuf>,
    /// Held while a picture is replaced or deleted (read, delete and set stay one step).
    pub image_edit: std::sync::Mutex<()>,
    /// Metadata reads (genres, people) and the Identify provider; both optional.
    pub meta: Option<Arc<dyn engine_domain::MetaRepo>>,
    /// Told which titles somebody looks at without a poster.
    pub poster_wishes: Option<Arc<engine_domain::PosterWishes>>,
    pub identifier: Option<Arc<dyn engine_domain::Identifier>>,
    /// Identify for albums and artists (MusicBrainz); optional.
    pub music_identifier: Option<Arc<dyn engine_domain::music_requests::MusicIdentifier>>,
    pub image_svc: Option<engine_images::ImageService>,
    pub transcoder: Option<engine_ffmpeg::TranscodeManager>,
    /// The zone of the machine ([`Core::schedule_zone`]).
    pub host_zone: Option<String>,
    pub trickplay_cache: Option<std::path::PathBuf>,
    /// What the list routes last saw of a file's trickplay set (`None` = no set), so a page of
    /// 100 rows does not read 100 files again and again.
    pub trickplay_seen: std::sync::Mutex<
        std::collections::HashMap<Id, (std::time::Instant, Option<engine_ffmpeg::trickplay::Info>)>,
    >,
    /// Offline audio copies being written right now (MU-7).
    pub audio_builds: Arc<audio_copy::Builds>,
    /// The sound conversions that run right now (their own limit, see `sound`).
    pub sound_slots: Arc<sound::SoundSlots>,
    /// Where downloaded subtitles live when they are not saved next to the media (SUBS-1).
    pub subtitle_dir: Option<std::path::PathBuf>,
    /// User avatar files (`<config>/avatars`); `None` = avatars are off.
    pub avatars: Option<engine_auth::avatar::AvatarStore>,
    pub segments: Option<Arc<dyn engine_domain::SegmentRepo>>,
    /// Optimized versions (OPT-1); `None` = the area is off (tests).
    pub optimized: Option<Arc<dyn engine_domain::OptimizedRepo>>,
    /// Invite links (IMP-4); `None` = off.
    pub invites: Option<Arc<dyn engine_domain::InviteRepo>>,
    /// The server people came from; `None` = nobody to ask.
    pub old_server: Option<Arc<dyn OldServer>>,
    /// The activity log (OPS-2); `None` = lines only go to the live hub.
    pub activity: Option<Arc<dyn engine_domain::ActivityRepo>>,
    /// Playlists (PL-1); `None` = off.
    pub playlists: Option<Arc<dyn engine_domain::PlaylistRepo>>,
    /// Live TV (LIVE-1): the store, the folders a playlist or guide FILE may lie in, the open streams.
    pub livetv: Option<(Arc<dyn engine_livetv::LiveTvStore>, Vec<std::path::PathBuf>)>,
    /// Channels as HLS (`live_feed`); `None` = no ffmpeg.
    pub live_feeds: Option<engine_livetv::hub::FeedHub>,
    pub live_streams: std::sync::Mutex<std::collections::HashMap<String, livetv::OpenStream>>,
    /// Hears every report of a music track (scrobbling); set once by the server.
    pub play_sink: std::sync::OnceLock<Arc<dyn engine_domain::PlaySink>>,
    /// Keeps the sealed password copy for music-app token sign-in; set once by the server.
    pub vault: std::sync::OnceLock<Arc<dyn PasswordVault>>,
    /// Cached channel logos; `None` = logos are off.
    pub live_logos: Option<engine_livetv::logo::LogoCache>,
    /// Which play session may move a person's position, see `play_order`.
    pub play_order: std::sync::Mutex<play_order::PlayOrder>,
    /// The seeds of random lists by device and list, see [`Core::shuffle_seed`].
    pub shuffle_seeds: std::sync::Mutex<std::collections::HashMap<(Id, blake3::Hash), u64>>,
    /// Last measured line speed per person (Unix ms, kbit/s), from the bandwidth tests (OPT-2).
    pub bandwidth: std::sync::Mutex<std::collections::HashMap<Id, (i64, u32)>>,
    /// Pairs of files that are being compared right now, see `levels`.
    pub cut_checks: std::sync::Mutex<std::collections::HashSet<(Id, Id)>>,
    /// A player here plays lists of levels: only then files are compared before somebody plays them.
    pub levels_asked: std::sync::atomic::AtomicBool,
    /// The kept speeds were read back from the settings once (an empty map is a valid state).
    pub bandwidth_restored: std::sync::atomic::AtomicBool,
    /// Bound grants for token-less stream requests (see `stream_grant`).
    pub(crate) stream_grants: std::sync::Mutex<stream_grant::GrantMap>,
    /// Serialises first-run admin creation (SEC-62).
    pub setup_lock: std::sync::Mutex<()>,
    /// REMOTE failed logins per (user, client ip).
    pub fails: std::sync::Mutex<FailMap>,
    /// Keys created in the last two minutes (id -> (key, expires)), RAM only: Seerr reads its new key
    /// from `GET /Auth/Keys` right after the POST, as Jellyfin lists it. At rest only the hash exists.
    pub fresh_keys: std::sync::Mutex<std::collections::HashMap<Id, (String, i64)>>,
    /// Who is playing what, by device row id.
    pub live: std::sync::Mutex<std::collections::HashMap<Id, live::NowPlaying>>,
    /// What each device said it can do (`POST /Sessions/Capabilities`), by device row id. RAM only:
    /// a client reports it again at every start.
    pub caps: std::sync::Mutex<std::collections::HashMap<Id, live::DeviceCaps>>,
    /// Unix ms of the last direct-play stream request (0 = none yet); see `Core::someone_playing`.
    pub last_stream_ms: std::sync::atomic::AtomicI64,
    /// Wrong PIN attempts per user since the last success.
    pub pin_fails: std::sync::Mutex<std::collections::HashMap<Id, u32>>,
    /// PIN locks from a clock that ran ahead: `(stored end, the end that holds)` per user.
    pub pin_ahead: std::sync::Mutex<std::collections::HashMap<Id, (i64, i64)>>,
    pub last_prune: std::sync::Mutex<i64>,
    pub proxies: std::sync::RwLock<engine_auth::TrustedProxies>,
    pub neighbours: Arc<engine_auth::NeighbourWatch>,
    /// The last [`Core::size_counts`] and when it was made.
    size_counts: std::sync::Mutex<Option<(std::time::Instant, [engine_domain::SizeCounts; 2])>>,
    /// When the log last named a proxy that sends no forward header.
    pub quiet_proxy_said: std::sync::Mutex<Option<std::time::Instant>>,
    /// Item images may load without a token (Jellyfin-compatible default); off = a token is required (SEC-S1).
    pub anonymous_images: bool,
    /// Libraries of books and photos are kept but shown to nobody.
    pub hide_books_and_photos: bool,
    /// Deleting library files is released ([`advanced::DELETE_FILES_RELEASED`]).
    pub delete_files_released: bool,
    /// The metadata language while the administrator has not chosen one.
    pub default_language: Option<String>,
    /// Policy changes and user deletion run one at a time (last-admin rule).
    pub admin_lock: std::sync::Mutex<()>,
    /// Serializes read-modify-write of `User.config` (display preferences, configuration).
    pub prefs_lock: std::sync::Mutex<()>,
    /// Serializes read-modify-write of `UserItemData`: a place reported while a heart is set must
    /// not write the row back without it. Never held while `prefs_lock` is taken.
    pub data_lock: std::sync::Mutex<()>,
    /// Serializes read-modify-write of the music queues: a song added on one device must not vanish
    /// because another one reports its place. Never held while another of these locks is taken.
    pub queue_lock: std::sync::Mutex<()>,
    /// Users with a NextUp/Home call running.
    pub busy_users: std::sync::Mutex<std::collections::HashSet<Id>>,
    /// 30 s cache of NextUp results: (user, query) -> (time, views).
    pub next_cache: std::sync::Mutex<NextCache>,
    pub rule_lists: std::sync::Mutex<RuleLists>,
    /// Last `play_event` per (device, kind).
    pub event_last: std::sync::Mutex<std::collections::HashMap<(Id, &'static str), i64>>,
    /// Last `last_used_at` write per API key.
    pub key_touch: std::sync::Mutex<std::collections::HashMap<Id, i64>>,
    pub hub: engine_hub::Hub,
    /// SyncPlay groups (watch together).
    pub groups: std::sync::Mutex<groups::Groups>,
    pub plans: plan::PlanState,
    /// Similar music: tables, lookups and the per-person candidate pools.
    pub affinity: music_affinity::AffinityState,
    /// Songs that sound alike: the repo and the index in memory.
    pub sound: music_sound::SoundState,
    /// Followed artists.
    pub follows: Option<Arc<dyn engine_domain::follow::ArtistFollowRepo>>,
}

/// The engine's use cases. Cheap to clone.
#[derive(Clone)]
pub struct Core {
    pub(crate) inner: Arc<Inner>,
}

impl Core {
    pub fn new(repos: Repos, config: CoreConfig) -> Self {
        let (start, since) = (system_now_ms(), std::time::Instant::now());
        let passed = move || i64::try_from(since.elapsed().as_millis()).unwrap_or(i64::MAX);
        Self::with_clock(repos, config, Box::new(system_now_ms))
            .with_steady_clock(Box::new(move || start.saturating_add(passed())))
    }

    /// A clock that never jumps, for limits and locks. Call right after construction.
    pub fn with_steady_clock(mut self, clock: Box<dyn Fn() -> i64 + Send + Sync>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.steady = Some(clock);
        }
        self
    }

    /// `clock` returns Unix milliseconds; tests pass a fake.
    pub fn with_clock(
        repos: Repos,
        config: CoreConfig,
        clock: Box<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Core {
            inner: Arc::new(Inner {
                server_id: std::sync::RwLock::new(config.server_id),
                repos,
                config,
                qc: QuickConnectStore::new(QcLimits::default()),
                // 10 attempts/min per client IP (SECURITY.md 2.4).
                login_limit: RateLimiter::new(Limit::per_minute(10), 10_000),
                // 20 attempts/min per account name over all IPs (SEC-2).
                account_limit: RateLimiter::new(Limit::per_minute(20), 10_000),
                qc_init_limit: RateLimiter::new(Limit::per_minute(60), 10_000),
                qc_init_remote: RateLimiter::new(Limit::per_minute(20), 10_000),
                // SEC-79: 120/min per IP and 30/min per secret hash for Quick Connect polls.
                qc_poll_ip: RateLimiter::new(Limit::per_minute(120), 10_000),
                qc_poll_secret: RateLimiter::new(Limit::per_minute(30), 10_000),
                clock,
                steady: None,
                image_dirs: Vec::new(),
                upload_dir: None,
                image_edit: std::sync::Mutex::new(()),
                setup_lock: std::sync::Mutex::new(()),
                meta: None,
                identifier: None,
                poster_wishes: None,
                music_identifier: None,
                image_svc: None,
                transcoder: None,
                host_zone: None,
                trickplay_cache: None,
                trickplay_seen: std::sync::Mutex::default(),
                audio_builds: Arc::default(),
                sound_slots: Arc::default(),
                subtitle_dir: None,
                avatars: None,
                segments: None,
                optimized: None,
                invites: None,
                old_server: None,
                activity: None,
                playlists: None,
                livetv: None,
                live_feeds: None,
                play_sink: std::sync::OnceLock::new(),
                vault: std::sync::OnceLock::new(),
                live_logos: None,
                live_streams: std::sync::Mutex::new(std::collections::HashMap::new()),
                play_order: std::sync::Mutex::default(),
                shuffle_seeds: std::sync::Mutex::new(std::collections::HashMap::new()),
                bandwidth: std::sync::Mutex::new(std::collections::HashMap::new()),
                cut_checks: std::sync::Mutex::new(std::collections::HashSet::new()),
                levels_asked: std::sync::atomic::AtomicBool::new(false),
                bandwidth_restored: std::sync::atomic::AtomicBool::new(false),
                stream_grants: std::sync::Mutex::new(std::collections::HashMap::new()),
                fails: std::sync::Mutex::new(std::collections::HashMap::new()),
                fresh_keys: std::sync::Mutex::new(std::collections::HashMap::new()),
                live: std::sync::Mutex::new(std::collections::HashMap::new()),
                caps: std::sync::Mutex::new(std::collections::HashMap::new()),
                last_stream_ms: std::sync::atomic::AtomicI64::new(0),
                pin_fails: std::sync::Mutex::new(std::collections::HashMap::new()),
                pin_ahead: std::sync::Mutex::new(std::collections::HashMap::new()),
                last_prune: std::sync::Mutex::new(0),
                proxies: std::sync::RwLock::new(engine_auth::TrustedProxies::loopback_only()),
                neighbours: Arc::new(engine_auth::NeighbourWatch::fixed(
                    engine_auth::Neighbours::default(),
                )),
                size_counts: std::sync::Mutex::new(None),
                quiet_proxy_said: std::sync::Mutex::new(None),
                anonymous_images: true,
                hide_books_and_photos: false,
                delete_files_released: advanced::DELETE_FILES_RELEASED,
                default_language: None,
                admin_lock: std::sync::Mutex::new(()),
                prefs_lock: std::sync::Mutex::new(()),
                data_lock: std::sync::Mutex::new(()),
                queue_lock: std::sync::Mutex::new(()),
                busy_users: std::sync::Mutex::new(std::collections::HashSet::new()),
                next_cache: std::sync::Mutex::new(std::collections::HashMap::new()),
                rule_lists: std::sync::Mutex::new(std::collections::HashMap::new()),
                event_last: std::sync::Mutex::new(std::collections::HashMap::new()),
                key_touch: std::sync::Mutex::new(std::collections::HashMap::new()),
                hub: engine_hub::Hub::default(),
                groups: std::sync::Mutex::new(groups::Groups::default()),
                plans: plan::PlanState::new(),
                affinity: music_affinity::AffinityState::default(),
                sound: music_sound::SoundState::default(),
                follows: None,
            }),
        }
    }

    /// The live hub: events, sockets, revocation closes. Feed it the scanner's events and the
    /// database's commit position.
    pub fn hub(&self) -> &engine_hub::Hub {
        &self.inner.hub
    }

    /// Derives the signed-URL key from the master key (otherwise it is random per start).
    /// Call right after construction.
    pub fn with_master_key(mut self, master: &[u8]) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.plans.set_master_key(master);
        }
        self
    }

    /// Replaces the playback decider (the transcoder crate installs its own). Call right after
    /// construction.
    pub fn with_decider(mut self, d: Arc<dyn PlaybackDecider>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.plans.set_decider(d);
        }
        self
    }

    /// Allows images below `dir` (the generated-image cache) besides the library roots.
    /// Call right after construction.
    pub fn with_image_dir(mut self, dir: std::path::PathBuf) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.image_dirs.push(dir);
        } else {
            debug_assert!(
                false,
                "Core::with_* must be called before the Core is cloned"
            );
        }
        self
    }

    /// Keeps user avatars below `dir`. Call right after construction.
    pub fn with_avatar_dir(mut self, dir: std::path::PathBuf) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.avatars = Some(engine_auth::avatar::AvatarStore::new(dir));
        }
        self
    }

    /// The proxies whose forward headers count (default: loopback only). Call right after
    /// construction.
    pub fn with_trusted_proxies(mut self, proxies: engine_auth::TrustedProxies) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.proxies = std::sync::RwLock::new(proxies);
        }
        self
    }

    /// The containers next to this one (default: none known). Call right after construction.
    pub fn with_neighbours(
        mut self,
        neighbours: impl Into<Arc<engine_auth::NeighbourWatch>>,
    ) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.neighbours = neighbours.into();
        }
        self
    }

    /// Whether item images need no token (default yes, as Jellyfin). Call right after construction.
    pub fn with_anonymous_images(mut self, on: bool) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.anonymous_images = on;
        }
        self
    }

    /// Leaves libraries of books and photos out of views, start page, lists, search and "continue
    /// watching" for everybody. Their files and data stay. Call right after construction.
    pub fn without_books_and_photos(mut self) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.hide_books_and_photos = true;
        }
        self
    }

    /// Tests look at both positions of the fixed lock; a server build has no such call.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_delete_files_released(mut self, on: bool) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.delete_files_released = on;
        }
        self
    }

    /// The language titles are fetched in while the administrator has not chosen one (the server
    /// reads it from its time zone). Genres are named in it too. Call right after construction.
    pub fn with_default_language(mut self, language: Option<String>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.default_language = language;
        }
        self
    }

    /// True while item images are served without a token.
    pub fn anonymous_images(&self) -> bool {
        self.inner.anonymous_images
    }

    /// Who can say whether a password from before the move is right.
    pub fn with_old_server(mut self, old: Arc<dyn OldServer>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.old_server = Some(old);
        } else {
            debug_assert!(
                false,
                "Core::with_* must be called before the Core is cloned"
            );
        }
        self
    }

    /// Genres, studios and people on items.
    pub fn with_meta(mut self, meta: Arc<dyn engine_domain::MetaRepo>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.meta = Some(meta);
        } else {
            debug_assert!(
                false,
                "Core::with_* must be called before the Core is cloned"
            );
        }
        self
    }

    /// The lists say here which titles they showed without a poster. Call right after construction.
    pub fn with_poster_wishes(mut self, wishes: Arc<engine_domain::PosterWishes>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.poster_wishes = Some(wishes);
        } else {
            debug_assert!(
                false,
                "Core::with_* must be called before the Core is cloned"
            );
        }
        self
    }

    /// Who is the client of a request: the one source for rate limits, LOCAL/REMOTE and logs.
    pub fn client_addr(
        &self,
        peer: std::net::IpAddr,
        forwarded: Option<&str>,
        x_forwarded_for: Option<&str>,
    ) -> engine_auth::ClientAddr {
        self.inner.neighbours.with(|near| {
            self.proxies()
                .resolve_among(near, peer, forwarded, x_forwarded_for)
        })
    }

    /// A visitor who is surely at home came by the network: this way their address arrives here.
    pub fn note_surely_home(&self, way: engine_auth::Way) {
        self.inner.neighbours.doubt().surely_home(way);
    }

    /// `peer` is a proxy whose visitors can not be told apart: the administrator hears of it.
    pub fn note_lost_proxy(&self, peer: std::net::IpAddr, why: engine_auth::Lost) {
        let addr = peer.to_canonical();
        let proxy = engine_auth::LostProxy { addr, why };
        self.inner.neighbours.lost_proxies().note(proxy, self.now());
        if why == engine_auth::Lost::Quiet {
            self.log_quiet_proxy(addr);
        }
    }

    /// `peer` is a listed proxy and named its visitor.
    pub fn note_working_proxy(&self, peer: std::net::IpAddr) {
        self.inner
            .neighbours
            .lost_proxies()
            .works(peer.to_canonical());
    }

    /// Tells the log that `peer` brings requests and names no client, at most once an hour.
    fn log_quiet_proxy(&self, peer: std::net::IpAddr) {
        const HOUR: std::time::Duration = std::time::Duration::from_secs(3600);
        let mut last = self
            .inner
            .quiet_proxy_said
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.is_some_and(|t| t.elapsed() < HOUR) {
            return;
        }
        *last = Some(std::time::Instant::now());
        tracing::warn!(
            %peer,
            "a reverse proxy sends no X-Forwarded-For, so its visitors count as not at home; \
             see docs/FAQ.md, \"Can I use it outside my home?\""
        );
    }

    /// True when the socket peer is loopback or in `trusted_proxies`: only then are forward
    /// headers (`X-Forwarded-For`, `X-Forwarded-Proto`) believed.
    pub fn is_trusted_proxy(&self, peer: std::net::IpAddr) -> bool {
        self.proxies().is_trusted(peer)
    }

    fn proxies(&self) -> std::sync::RwLockReadGuard<'_, engine_auth::TrustedProxies> {
        self.inner
            .proxies
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The proxies an administrator confirmed by their address, besides `trusted_proxies`. Counts from the
    /// next request on.
    pub fn confirm_proxies(&self, list: &[std::net::IpAddr]) {
        let mut p = self
            .inner
            .proxies
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *p = p.with_confirmed(list);
    }

    /// Search and identify by hand (`/Items/RemoteSearch/*`).
    pub fn with_identifier(mut self, id: Arc<dyn engine_domain::Identifier>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.identifier = Some(id);
        } else {
            debug_assert!(
                false,
                "Core::with_* must be called before the Core is cloned"
            );
        }
        self
    }

    /// Search and identify albums and artists by hand.
    pub fn with_music_identifier(
        mut self,
        id: Arc<dyn engine_domain::music_requests::MusicIdentifier>,
    ) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.music_identifier = Some(id);
        } else {
            debug_assert!(
                false,
                "Core::with_* must be called before the Core is cloned"
            );
        }
        self
    }

    /// Resizing of images (`maxWidth`, `maxHeight`, `quality`).
    pub fn with_image_service(mut self, svc: engine_images::ImageService) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.image_svc = Some(svc);
        } else {
            debug_assert!(
                false,
                "Core::with_* must be called before the Core is cloned"
            );
        }
        self
    }

    /// Remux and transcode (`engine-ffmpeg`). Without it every playback is Direct Play.
    pub fn with_transcoder(mut self, t: engine_ffmpeg::TranscodeManager) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            let cards = t.clone();
            inner.live_feeds = Some(
                engine_livetv::hub::FeedHub::new(
                    t.ffmpeg().to_path_buf(),
                    t.cache().join("livefeed"),
                )
                .with_card(Arc::new(move |codec| cards.live_card(codec))),
            );
            inner.transcoder = Some(t);
            // With a transcoder the v1 plan may answer direct stream / transcode instead of
            // "needs a player".
            inner
                .plans
                .set_decider(Arc::new(plan::LadderDecider { transcoder: true }));
        } else {
            debug_assert!(
                false,
                "Core::with_* must be called before the Core is cloned"
            );
        }
        self
    }

    pub fn image_service(&self) -> Option<&engine_images::ImageService> {
        self.inner.image_svc.as_ref()
    }

    /// Search a provider by name. Needs an administrator (checked by the adapter).
    pub fn remote_search(
        &self,
        kind: &str,
        name: &str,
        year: Option<i32>,
    ) -> engine_domain::Result<Vec<engine_domain::RemoteHit>> {
        match &self.inner.identifier {
            Some(i) => i.search(kind, name, year),
            None => Ok(Vec::new()),
        }
    }

    /// Fixes the match of an item to a provider id.
    pub fn identify(
        &self,
        item: Id,
        provider: engine_domain::Provider,
        external_id: &str,
    ) -> engine_domain::Result<()> {
        match &self.inner.identifier {
            Some(i) => i.identify(item, provider, external_id),
            None => Err(engine_domain::EngineError::Invalid {
                field: "provider".into(),
                message: "no metadata provider is configured".into(),
            }),
        }
    }

    /// The id the apps know this server by.
    pub fn server_id(&self) -> Id {
        *self
            .inner
            .server_id
            .read()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// Takes the saved id into use, after something wrote it past the core (the import).
    pub fn reload_server_id(&self) -> engine_domain::Result<()> {
        let saved = self.r().settings.get("server_id")?;
        if let Some(id) = saved.and_then(|v| Id::from_hex(v.as_str()?).ok()) {
            *self
                .inner
                .server_id
                .write()
                .unwrap_or_else(|p| p.into_inner()) = id;
        }
        Ok(())
    }

    pub fn config(&self) -> &CoreConfig {
        &self.inner.config
    }

    pub fn now(&self) -> i64 {
        (self.inner.clock)()
    }

    /// The time for limits and locks that live in memory: a wall clock that jumps neither ends one
    /// nor makes it last. Only to compare with itself, never to store or show.
    pub fn steady_now(&self) -> i64 {
        match &self.inner.steady {
            Some(clock) => clock(),
            None => self.now(),
        }
    }

    pub(crate) fn r(&self) -> &Repos {
        &self.inner.repos
    }

    /// The minute sweep: Quick Connect codes, and whatever runs on past a person's hours. Returns
    /// the number of codes removed.
    pub fn sweep(&self) -> usize {
        let now = self.now();
        self.sweep_live(now);
        self.sweep_reach();
        self.inner.qc.sweep(now)
    }
}

fn system_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
