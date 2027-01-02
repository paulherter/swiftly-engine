//! Media requests ("Anfragen", ARCHITECTURE.md 2.9, M7): Radarr/Sonarr v3 clients, the request
//! use cases and the availability check against our own library. The state machine itself is
//! `engine_domain::requests::transition`.

pub mod arr;
mod brought;
pub mod crypto;
pub mod discover;
pub mod lidarr;
pub mod matcher;
pub mod music;
pub mod net;
pub mod playlist_import;
pub mod prowlarr;
pub mod rating;
pub mod sabnzbd;
mod service;
pub mod slskd;
pub mod song;

pub use arr::{
    AddMovie, AddSeries, ArrApi, ArrConnector, ArrError, ArrStatus, HttpConnector, Named,
    QueueItem, RadarrClient, RootFolder, SonarrClient,
};
pub use brought::{came_from_seerr, seerr_id};
pub use discover::DiscoverSource;
pub use lidarr::{HttpLidarrConnector, LidarrApi, LidarrClient, LidarrConnector};
pub use music::{
    ArtistNow, ChartsInput, ChartsView, ImportTrigger, LidarrInput, LidarrProbe, LidarrProbeInput,
    LidarrRun, LidarrView, MusicDeletePlan, MusicRequests, MusicRequestsConfig, NewMusicRequest,
    QuarantineView, SearchNow, SlskdInput, SlskdProbe, SlskdProbeInput, SlskdRun, SlskdView,
    SongAsk, SongFlags, SongFrom, UsenetInput, UsenetProbe, UsenetProbeInput, UsenetRun,
    UsenetView, WantedView, asked_by_charts, manages_music,
};
pub use prowlarr::{HttpProwlarrConnector, ProwlarrApi, ProwlarrClient, ProwlarrConnector};
pub use rating::certification_of;
pub use sabnzbd::{HttpSabConnector, SabApi, SabClient, SabConnector};
pub use service::file_delete::{Doomed, Quiet};
pub use service::{
    ASKS_PER_MINUTE, Actor, Ahead, ApproveOverrides, ArrInput, ArrOptions, ArrView, AutoOutcome,
    AutoRequestView, CALLS_PER_MINUTE, CREATES_PER_WINDOW, CleanupDue, CleanupRun, CollectionInfo,
    CollectionPage, DeleteClaim, DeleteCode, DiscoverSettings, EditRequest, EditRequestNumbers,
    Found, FoundPerson, Gone, IssueQuery, IssueView, ItemStatus, Left, Listed, MAX_RULES, Marked,
    NewBlock, NewDeleteAsk, NewIssue, NewRequest, NotOut, OverrideRule, POSTERS_PER_MINUTE,
    PartView, PersonInfo, PersonPage, QuotaView, RELEASED, Refusal, Released, Removed, Requests,
    RequestsConfig, RowItem, RowKind, RowPage, Said, SeasonEpisode, Service, Services, Sight,
    Slider, Stay, TitleDeleted, TitleFileKind, TitlePreview, TitleStatus, TmdbStats, WatchAdded,
    WatchView, Watching, check_overrides, mask_key, not_out, status_of, title_blocked,
    validate_sliders,
};
pub use service::{arrived_for, asked_too, told_too};
pub use slskd::{HttpSlskdConnector, SlskdApi, SlskdClient, SlskdConnector};
