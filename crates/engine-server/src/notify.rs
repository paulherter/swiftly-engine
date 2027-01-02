//! Wiring of the notification worker (HOOK-1): the service over the store, the hub feed, a
//! health-board watcher and the "updated to version X" message at start.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use engine_api_swiftly::HealthBoard;
use engine_core::{Core, TitleSight};
use engine_db::Store;
use engine_domain::delete_asks::{DeleteAsk, DeleteAskRepo, DeleteAskState};
use engine_domain::issues::IssueRepo;
use engine_domain::notice::{Notice, NoticeDevice};
use engine_domain::requests::{RequestKind, RequestRepo, RequestRights, TitleRatingRepo};
use engine_domain::{
    DeviceRepo, Id, ItemKind, ItemRepo, NotifyEvent, NotifyRepo, SettingRepo, UserRepo,
};
use engine_notify::{
    DEFAULT_RELAY_URL, Gate, IssueBrief, ItemBrief, Lookup, Msg, MusicBrief, NoticeAbout,
    NoticeFacts, Notices, NoticesConfig, Notify, NotifyConfig, Relay, RelayConfig, RelayState,
    RelayTiming, RequestBrief, RequestExtra, Schedule, ServerFacts,
};
use engine_requests::crypto::Seal;
use swiftly_proto::v1::{HealthStatus, Severity};

const LAST_VERSION_KEY: &str = "notify.last_version";

#[derive(Clone)]
struct StoreLookup(Store);

impl StoreLookup {
    fn rights(&self, user: Id, admin: bool) -> RequestRights {
        if admin {
            return RequestRights::admin();
        }
        [
            format!("requests.rights.{user}"),
            "requests.rights.default".to_owned(),
        ]
        .iter()
        .find_map(|k| SettingRepo::get(&self.0, k).ok().flatten())
        .and_then(|v| serde_json::from_value::<RequestRights>(v).ok())
        .unwrap_or_default()
    }
}

impl Lookup for StoreLookup {
    fn item(&self, id: Id) -> Option<ItemBrief> {
        let r = ItemRepo::by_id(&self.0, id).ok()??;
        Some(ItemBrief {
            kind: r.kind,
            title: r.title,
            year: r.year,
            parent: r.parent_id,
        })
    }

    fn provider_ids(&self, item: Id) -> Vec<(&'static str, String)> {
        use engine_domain::{Provider, ProviderRefRepo};
        ProviderRefRepo::list(&self.0, item)
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                let key = match r.provider {
                    Provider::Tmdb => "Tmdb",
                    Provider::Imdb => "Imdb",
                    Provider::Tvdb => "Tvdb",
                    Provider::MusicBrainz => "MusicBrainz",
                    Provider::MusicBrainzArtist => "MusicBrainzArtist",
                    Provider::MusicBrainzAlbum => "MusicBrainzAlbum",
                    Provider::MusicBrainzReleaseGroup => "MusicBrainzReleaseGroup",
                    Provider::MusicBrainzAlbumArtist => "MusicBrainzAlbumArtist",
                    Provider::MusicBrainzTrack => "MusicBrainzTrack",
                    Provider::MusicBrainzRecording => "MusicBrainzRecording",
                };
                (key, r.external_id)
            })
            .collect()
    }

    fn server_name(&self) -> Option<String> {
        engine_core::settings::Settings::new(Arc::new(self.0.clone()))
            .get_string(engine_core::settings::Key::ServerName)
            .ok()
            .filter(|n| !n.is_empty())
    }

    fn request(&self, id: Id) -> Option<RequestBrief> {
        let r = RequestRepo::get(&self.0, id).ok()?;
        let user = UserRepo::get(&self.0, r.user_id)
            .ok()
            .flatten()
            .map_or_else(String::new, |u| u.name);
        Some(RequestBrief {
            state: r.state,
            title: r.title,
            year: r.year,
            user,
            updated_at: r.updated_at,
        })
    }

    fn request_extra(&self, id: Id) -> Option<RequestExtra> {
        let r = RequestRepo::get(&self.0, id).ok()?;
        let now = engine_requests::not_out(&self.0, &r, crate::now_ms());
        Some(RequestExtra {
            not_out: now.map(|n| n.on.unwrap_or_default()),
            owner: r.user_id,
            approved_by: r.approved_by,
            error: r.error,
            from_watchlist: engine_domain::requests::WatchlistRepo::made_request(&self.0, id)
                .unwrap_or(false),
        })
    }

    fn issue(
        &self,
        issue: Id,
        change: engine_domain::issues::IssueChange,
        comment: Option<Id>,
    ) -> Option<IssueBrief> {
        use engine_domain::issues::IssueChange;
        let i = IssueRepo::get(&self.0, issue).ok()?;
        let name = |u: Id| {
            UserRepo::get(&self.0, u)
                .ok()
                .flatten()
                .map_or_else(String::new, |u| u.name)
        };
        let (actor, text) = match (change, comment) {
            (IssueChange::Created | IssueChange::Comment, Some(c)) => {
                let c = IssueRepo::comment(&self.0, c).ok()?;
                (name(c.user_id), c.message)
            }
            _ => (
                i.modified_by.map_or_else(|| name(i.user_id), name),
                String::new(),
            ),
        };
        Some(IssueBrief {
            title: i.title,
            issue_type: i.issue_type,
            season: i.season,
            episode: i.episode,
            owner: i.user_id,
            actor_id: match (change, comment) {
                (IssueChange::Created | IssueChange::Comment, Some(c)) => {
                    IssueRepo::comment(&self.0, c).ok().map(|c| c.user_id)
                }
                _ => i.modified_by.or(Some(i.user_id)),
            },
            actor,
            text,
        })
    }

    fn manages(&self, user: Id, issues: bool) -> bool {
        let admin = UserRepo::get(&self.0, user)
            .ok()
            .flatten()
            .is_some_and(|u| u.policy.is_administrator);
        let rights = self.rights(user, admin);
        if issues {
            rights.manage_issues()
        } else {
            rights.manage()
        }
    }
}

/// New-episode notices go to people who watched the series in the last 180 days or have it as
/// a favourite.
const FOLLOW_MS: i64 = 180 * 86_400_000;

/// Who may know of what: the store, and the core for the one rule about titles.
#[derive(Clone)]
struct Facts {
    store: StoreLookup,
    core: Core,
}

/// An event that says "it is there now".
fn says_available(e: NotifyEvent) -> bool {
    matches!(
        e,
        NotifyEvent::RequestAvailable | NotifyEvent::MusicRequestAvailable
    )
}

impl Facts {
    /// One answer per notice. The reads are per call, not per notice.
    fn sees(&self, user: Id, rows: &[Notice]) -> engine_domain::Result<Vec<bool>> {
        let Some(u) = UserRepo::get(&self.store.0, user)?.filter(|u| !u.policy.is_disabled) else {
            return Ok(vec![false; rows.len()]);
        };
        let p = &u.policy;
        let asked: Vec<i64> = rows
            .iter()
            .filter(|n| n.request_id.is_some() || n.issue_id.is_some())
            .map(|n| n.id)
            .collect();
        let subjects = if asked.is_empty() {
            HashMap::new()
        } else {
            self.store.0.notice_subjects(&asked)?
        };
        let album = |n: &Notice| n.args["albumId"].as_str()?.parse::<Id>().ok();
        let mut titles: Vec<Id> = rows
            .iter()
            .flat_map(|n| n.item_id.into_iter().chain(album(n)))
            .chain(subjects.values().flat_map(|s| s.copies.iter().copied()))
            .collect();
        titles.sort_unstable();
        titles.dedup();
        let sights = self.core.title_sights(user, &titles)?;
        let open = |id: Option<Id>| id.is_some_and(|id| sights.get(&id) == Some(&TitleSight::Open));
        let rights = if asked.is_empty() {
            RequestRights::default()
        } else {
            self.store.rights(user, p.is_administrator)
        };
        // Nothing in the library is closed to this person, so nothing could be.
        let sees_all = p.enable_all_folders && !p.is_limited();
        // A title outside the library: only the age limit speaks about it, by the rating the server
        // knows. The list of requests follows the same rule; who decides about requests sees them all.
        let decides = rights.manage() || rights.manage_issues();
        let outside_ok = |n: &Notice| {
            if decides || !p.limits_external_titles() {
                return true;
            }
            let about = match (n.request_id, n.issue_id) {
                (Some(r), _) if n.event.is_delete_request() => DeleteAskRepo::get(&self.store.0, r)
                    .ok()
                    .and_then(|r| Some((r.kind.video()?, r.tmdb_id?))),
                (Some(r), _) => RequestRepo::get(&self.store.0, r)
                    .ok()
                    .and_then(|r| Some((r.kind, r.tmdb_id?))),
                (None, Some(i)) => IssueRepo::get(&self.store.0, i)
                    .ok()
                    .map(|i| (i.kind, i.tmdb_id)),
                (None, None) => None,
            };
            about.is_some_and(|(kind, id)| {
                let rating = TitleRatingRepo::rating(&self.store.0, kind, id).unwrap_or(None);
                let item = match kind {
                    RequestKind::Movie => ItemKind::Movie,
                    RequestKind::Tv => ItemKind::Series,
                };
                p.allows_external_title(item, rating.as_deref())
            })
        };
        let decides_music =
            || engine_requests::manages_music(&self.store.0, user, p.is_administrator);
        // Somebody else's request, but they wanted the same.
        let asked_too = |n: &Notice| {
            n.request_id.is_some_and(|r| {
                engine_requests::asked_too(&self.store.0, r).is_ok_and(|l| l.contains(&user))
            })
        };
        // The title of a request or an issue. With several copies one that is open is enough. Without
        // one "it is there" has to wait for the title itself when rules could hide it.
        let title_ok = |event, copies: &[Id]| {
            let has = |s| copies.iter().any(|c| sights.get(c) == Some(&s));
            has(TitleSight::Open)
                || (!has(TitleSight::Closed) && (sees_all || !says_available(event)))
        };
        Ok(rows
            .iter()
            .map(|n| {
                use NotifyEvent as E;
                let about = subjects.get(&n.id);
                let own = about.is_some_and(|s| s.owner == user);
                // Nobody waits for a song the charts brought.
                let by_charts = |n: &Notice| {
                    n.request_id
                        .is_some_and(|r| engine_requests::asked_by_charts(&self.store.0, r))
                };
                let right = match n.event {
                    E::Test => return true,
                    // About the server itself: no title, only a right.
                    E::UpdateAvailable | E::PasswordNeeded => return p.is_administrator,
                    // Written for this one person, without a title.
                    E::AccountRefused => return true,
                    E::PluginMessage => return n.item_id.is_none() || open(n.item_id),
                    E::NewEpisode => return open(n.item_id),
                    // Rows from before the album's id went along tell nothing that could be closed to somebody
                    // without limits.
                    E::NewAlbum => {
                        return open(n.item_id)
                            && (open(album(n)) || (sees_all && album(n).is_none()));
                    }
                    E::RequestAvailable => own || rights.view_all() || asked_too(n),
                    E::RequestApproved | E::RequestDeclined | E::RequestFailed => {
                        own || rights.view_all()
                    }
                    E::RequestPending => rights.manage(),
                    // Taken back: there is nothing to decide any more.
                    E::DeleteRequestPending => {
                        rights.manage()
                            && n.request_id.is_some_and(|r| {
                                DeleteAskRepo::get(&self.store.0, r)
                                    .is_ok_and(|a| a.state != DeleteAskState::Withdrawn)
                            })
                    }
                    E::DeleteRequestDone | E::DeleteRequestDeclined => own,
                    E::MusicRequestApproved
                    | E::MusicRequestAvailable
                    | E::MusicRequestDeclined => own && !by_charts(n),
                    E::MusicRequestFailed => (own || decides_music()) && !by_charts(n),
                    E::MusicRequestPending => decides_music(),
                    E::IssueCreated => rights.manage_issues(),
                    E::IssueComment | E::IssueResolved => {
                        rights.manage_issues()
                            || (own && (rights.create_issues() || rights.view_issues()))
                    }
                    // Never in an inbox. Named one by one, so that a new event is decided here too.
                    E::ItemAdded
                    | E::PlaybackStart
                    | E::PlaybackStop
                    | E::SignInFailed
                    | E::ServerHealth
                    | E::ServerUpdate
                    | E::RequestAutoApproved
                    | E::RequestAutoRequested
                    | E::IssueReopened => false,
                };
                let music = matches!(
                    n.event,
                    E::MusicRequestApproved
                        | E::MusicRequestAvailable
                        | E::MusicRequestDeclined
                        | E::MusicRequestFailed
                        | E::MusicRequestPending
                );
                right
                    && about.is_some_and(|s| {
                        title_ok(n.event, &s.copies)
                            && (music || !s.copies.is_empty() || outside_ok(n))
                    })
            })
            .collect())
    }
}

impl Facts {
    fn titles(&self, user: Id, rows: &[Notice]) -> engine_domain::Result<Vec<Option<NoticeAbout>>> {
        let asked = |n: &&Notice| n.request_id.is_some() || n.issue_id.is_some();
        let asked: Vec<i64> = rows.iter().filter(asked).map(|n| n.id).collect();
        let subjects = if asked.is_empty() {
            HashMap::new()
        } else {
            self.store.0.notice_subjects(&asked)?
        };
        let copies = |n: &Notice| subjects.get(&n.id).map_or(&[][..], |s| &s.copies);
        let mut ids: Vec<Id> = rows.iter().flat_map(copies).copied().collect();
        ids.sort_unstable();
        ids.dedup();
        let sights = self.core.title_sights(user, &ids)?;
        let here = |n: &Notice| {
            let mut l = copies(n).iter().copied();
            l.find(|id| sights.get(id) == Some(&TitleSight::Open))
        };
        let marked = |mut a: NoticeAbout| {
            let picture = a
                .item
                .and_then(|i| self.core.image(i, &["primary"], 0).ok());
            a.tag = picture.map(|i| i.tag);
            a
        };
        let of = |n| self.title(n, here(n)).map(marked);
        Ok(rows.iter().map(of).collect())
    }

    /// `here`: the open title of the library behind its request or issue.
    fn title(&self, n: &Notice, here: Option<Id>) -> Option<NoticeAbout> {
        let video = |kind, tmdb_id, poster| NoticeAbout {
            kind: match kind {
                RequestKind::Movie => "movie",
                RequestKind::Tv => "series",
            },
            item: here,
            tmdb_id,
            mbid: None,
            poster,
            tag: None,
        };
        let mine = |kind, item| NoticeAbout {
            kind,
            item,
            tmdb_id: None,
            mbid: None,
            poster: None,
            tag: None,
        };
        use NotifyEvent as E;
        match n.event {
            E::NewEpisode => Some(mine("series", n.item_id)),
            // One album is named and opens; of several it is the artist.
            E::NewAlbum => {
                let album = n.args["albumId"]
                    .as_str()
                    .and_then(|a| a.parse::<Id>().ok());
                Some(
                    match album.filter(|_| n.args["count"].as_i64() == Some(1)) {
                        Some(album) => mine("album", Some(album)),
                        None => mine("artist", n.item_id),
                    },
                )
            }
            E::MusicRequestApproved
            | E::MusicRequestAvailable
            | E::MusicRequestDeclined
            | E::MusicRequestFailed
            | E::MusicRequestPending => {
                use engine_domain::music_requests::{MusicRequestKind as K, MusicRequestRepo};
                let r = MusicRequestRepo::get(&self.store.0, n.request_id?).ok()?;
                let album = || ItemRepo::by_id(&self.store.0, here?).ok()??.parent_id;
                Some(NoticeAbout {
                    mbid: Some(r.mbid.clone()),
                    ..match r.kind {
                        K::Artist => mine("artist", here),
                        K::Album => mine("album", here),
                        K::Track => mine("track", album()),
                    }
                })
            }
            E::DeleteRequestPending | E::DeleteRequestDone | E::DeleteRequestDeclined => {
                let a = DeleteAskRepo::get(&self.store.0, n.request_id?).ok()?;
                a.kind.video().map(|k| video(k, a.tmdb_id, None))
            }
            _ => match (n.request_id, n.issue_id) {
                (Some(r), _) => {
                    let r = RequestRepo::get(&self.store.0, r).ok()?;
                    Some(video(r.kind, r.tmdb_id, r.poster))
                }
                (None, Some(i)) => {
                    let i = IssueRepo::get(&self.store.0, i).ok()?;
                    Some(video(i.kind, Some(i.tmdb_id), i.poster))
                }
                (None, None) => None,
            },
        }
    }
}

impl NoticeFacts for Facts {
    fn open_titles(&self, user: Id, titles: &[Id]) -> HashSet<Id> {
        self.core
            .title_sights(user, titles)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(id, s)| (s == TitleSight::Open).then_some(id))
            .collect()
    }

    fn unread(&self, titles: &[Id]) -> bool {
        engine_domain::MetaRepo::any_unread(&self.store.0, titles).unwrap_or(false)
    }

    fn may_see(&self, user: Id, rows: &[Notice]) -> Vec<bool> {
        self.sees(user, rows).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "notices stay hidden, their rules are not readable");
            vec![false; rows.len()]
        })
    }

    fn about(&self, user: Id, rows: &[Notice]) -> Vec<Option<NoticeAbout>> {
        self.titles(user, rows).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "notices come without their pictures");
            vec![None; rows.len()]
        })
    }

    fn arrived_for(&self, request: Id) -> Vec<Id> {
        RequestRepo::get(&self.store.0, request)
            .and_then(|r| engine_requests::arrived_for(&self.store.0, &r))
            .unwrap_or_default()
    }

    fn told_too(&self, request: Id, users: &[Id]) {
        let s = &self.store.0;
        if let Err(e) = engine_requests::told_too(s, request, users, crate::now_ms()) {
            tracing::warn!(error = %e, "who was told that a request is here is not remembered");
        }
    }

    fn issue_managers(&self) -> Vec<Id> {
        UserRepo::list(&self.store.0)
            .unwrap_or_default()
            .into_iter()
            .filter(|u| !u.policy.is_disabled && Lookup::manages(&self.store, u.id, true))
            .map(|u| u.id)
            .collect()
    }

    fn request_managers(&self) -> Vec<Id> {
        UserRepo::list(&self.store.0)
            .unwrap_or_default()
            .into_iter()
            .filter(|u| !u.policy.is_disabled && Lookup::manages(&self.store, u.id, false))
            .map(|u| u.id)
            .collect()
    }

    fn delete_ask(&self, id: Id) -> Option<(DeleteAsk, String)> {
        let ask = DeleteAskRepo::get(&self.store.0, id).ok()?;
        let first = ask.people.first().map(|p| p.user_id);
        let name = first.and_then(|u| UserRepo::get(&self.store.0, u).ok()?);
        Some((ask, name.map_or_else(String::new, |u| u.name)))
    }

    fn music_managers(&self) -> Vec<Id> {
        UserRepo::list(&self.store.0)
            .unwrap_or_default()
            .into_iter()
            .filter(|u| {
                !u.policy.is_disabled
                    && engine_requests::manages_music(
                        &self.store.0,
                        u.id,
                        u.policy.is_administrator,
                    )
            })
            .map(|u| u.id)
            .collect()
    }

    fn administrators(&self) -> Vec<Id> {
        UserRepo::list(&self.store.0)
            .unwrap_or_default()
            .into_iter()
            .filter(|u| !u.policy.is_disabled && u.policy.is_administrator)
            .map(|u| u.id)
            .collect()
    }

    fn active_user(&self, user: Id) -> bool {
        UserRepo::get(&self.store.0, user)
            .ok()
            .flatten()
            .is_some_and(|u| !u.policy.is_disabled)
    }

    fn device_allowed(&self, d: &NoticeDevice) -> engine_domain::Result<bool> {
        let Some(user) = UserRepo::get(&self.store.0, d.user_id)? else {
            return Ok(false);
        };
        let p = &user.policy;
        if p.is_disabled {
            return Ok(false);
        }
        // Nothing would ever end the notices of one without a sign-in.
        let Some(session) = d.session_id else {
            return Ok(false);
        };
        // Only a person who is held to certain devices needs the look at the sign-ins.
        Ok(p.is_administrator
            || p.enable_all_devices
            || DeviceRepo::list_seen_since(&self.store.0, 0)?
                .iter()
                .any(|x| x.id == session && p.device_allowed(&x.device_id)))
    }

    fn series_followers(&self, series: Id) -> Vec<Id> {
        let ids = self
            .store
            .0
            .series_followers(series, crate::now_ms() - FOLLOW_MS)
            .unwrap_or_default();
        ids.into_iter()
            .filter(|u| {
                UserRepo::get(&self.store.0, *u)
                    .ok()
                    .flatten()
                    .is_some_and(|u| !u.policy.is_disabled)
            })
            .collect()
    }

    fn artist_followers(&self, artist: Id) -> Vec<Id> {
        use engine_domain::follow::ArtistFollowRepo;
        ArtistFollowRepo::followers(&self.store.0, artist)
            .unwrap_or_default()
            .into_iter()
            .filter(|u| {
                UserRepo::get(&self.store.0, *u)
                    .ok()
                    .flatten()
                    .is_some_and(|u| !u.policy.is_disabled)
            })
            .collect()
    }

    fn music_request(&self, id: Id) -> Option<MusicBrief> {
        use engine_domain::music_requests::MusicRequestRepo;
        use engine_domain::playlist_import::{GroupState, PlaylistImportRepo};
        use engine_domain::requests::RequestState;
        // A whole playlist is asked for and decided once; its songs say nothing of their own.
        if let Ok(Some(p)) = self.store.0.import(id) {
            return Some(MusicBrief {
                state: match p.group {
                    GroupState::Pending => RequestState::Pending,
                    GroupState::Running => RequestState::Approved,
                    GroupState::Declined => RequestState::Declined,
                    GroupState::None => return None,
                },
                owner: p.owner,
                approved_by: p.approved_by,
                title: p.name,
                artist: None,
                kind: "playlist".to_owned(),
                error: None,
            });
        }
        if self.store.0.in_group(id).unwrap_or(false) {
            return None;
        }
        let r = MusicRequestRepo::get(&self.store.0, id).ok()?;
        Some(MusicBrief {
            state: r.state,
            owner: r.user_id,
            approved_by: r.approved_by,
            title: r.title,
            artist: r.artist,
            kind: r.kind.as_str().to_owned(),
            error: r.error,
        })
    }
}

fn show_state(health: &HealthBoard, s: RelayState) {
    let light = |status, line: &str, code| {
        health.set_light_coded("relay", status, line, Some(code), &[]);
    };
    match s {
        RelayState::Unused => light(HealthStatus::Ok, "not used yet", "relay_unused"),
        RelayState::Ok => light(HealthStatus::Ok, "reachable", "relay_ok"),
        RelayState::Unreachable => {
            light(HealthStatus::Degraded, "not reachable", "relay_unreachable");
        }
        RelayState::WrongClock(_) => light(
            HealthStatus::Degraded,
            "reachable, but the server's clock is wrong",
            "relay_wrong_clock",
        ),
        RelayState::Blocked => light(
            HealthStatus::Degraded,
            "refuses this server",
            "relay_blocked",
        ),
    }
    health.set_runtime(
        "server_clock_wrong",
        match s {
            RelayState::WrongClock(by) => Some(crate::checks::problem(
                "server_clock_wrong",
                Severity::Warning,
                format!("The server's clock is off by {} seconds.", by.abs()),
                "Switch on automatic time (NTP) on the host.",
            )),
            _ => None,
        },
    );
}

/// The way to phones whose app is closed.
fn build_relay(
    store: &Store,
    core: &Core,
    facts: Facts,
    health: &HealthBoard,
    master: &[u8],
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> engine_domain::Result<Relay> {
    Relay::new(RelayConfig {
        repo: Arc::new(store.clone()) as Arc<dyn engine_domain::notice::NoticeRepo>,
        settings: Arc::new(store.clone()) as Arc<dyn SettingRepo>,
        seal: Seal::new(master),
        clock,
        url: {
            let core = core.clone();
            Arc::new(move || {
                Ok(match core.notice_relay()? {
                    (false, _) => None,
                    (true, own) if own.is_empty() => Some(DEFAULT_RELAY_URL.to_owned()),
                    (true, own) => Some(own),
                })
            })
        },
        gate: {
            let core = core.clone();
            Arc::new(move |d, n| {
                match facts.device_allowed(d) {
                    Ok(true) => {}
                    Ok(false) => return Gate::Never,
                    // Who that is cannot be read: not now.
                    Err(_) => return Gate::Later,
                }
                if core.person_in_hours(d.user_id)
                    && facts.may_see(d.user_id, std::slice::from_ref(n)) == [true]
                {
                    Gate::Open
                } else {
                    Gate::Later
                }
            })
        },
        on_state: {
            let health = health.clone();
            Arc::new(move |s| show_state(&health, s))
        },
        timing: RelayTiming::default(),
    })
}

/// The inbox service over the store; its worker is started by [`spawn_notices`].
pub fn build_notices(
    store: &Store,
    sink: Arc<dyn engine_domain::EventSink>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    core: &Core,
    health: &HealthBoard,
    master: &[u8],
) -> Notices {
    let facts = Facts {
        store: StoreLookup(store.clone()),
        core: core.clone(),
    };
    let relay = build_relay(
        store,
        core,
        facts.clone(),
        health,
        master,
        Arc::clone(&clock),
    );
    let notices = Notices::new(NoticesConfig {
        repo: Arc::new(store.clone()) as Arc<dyn engine_domain::notice::NoticeRepo>,
        lookup: Arc::new(StoreLookup(store.clone())),
        facts: Arc::new(facts),
        sink,
        clock,
        quiet: Duration::from_secs(20),
    });
    match relay {
        Ok(r) => notices.with_relay(r),
        // The bell works without it.
        Err(e) => {
            tracing::error!(error = %e, "phone notices are off");
            notices
        }
    }
}

pub fn build(
    store: &Store,
    master: &[u8],
    version: &str,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> Notify {
    Notify::new(NotifyConfig {
        repo: Arc::new(store.clone()) as Arc<dyn NotifyRepo>,
        seal: Seal::new(master),
        lookup: Arc::new(StoreLookup(store.clone())),
        clock,
        server: ServerFacts {
            name: "Swiftly".into(),
            version: version.to_owned(),
        },
        schedule: Schedule::default(),
    })
}

/// Starts the worker on the hub, the health watcher and the update check. Inside the runtime.
pub fn spawn(
    notify: &Notify,
    hub: &engine_hub::Hub,
    health: HealthBoard,
    store: Store,
    version: &str,
) {
    notify.spawn(hub.subscribe());
    // "Updated": the version differs from the one the last start saw (never on a first start).
    let last = SettingRepo::get(&store, LAST_VERSION_KEY)
        .ok()
        .flatten()
        .and_then(|v| v.as_str().map(str::to_owned));
    if last.as_deref() != Some(version) {
        let _ = SettingRepo::set(
            &store,
            LAST_VERSION_KEY,
            serde_json::Value::String(version.to_owned()),
            crate::now_ms(),
        );
        if last.is_some() {
            notify.submit(Msg::Update {
                version: version.to_owned(),
            });
        }
    }
    // Health: a warning or error that was not on the board a minute ago. What is there at the
    // first look is the state at start; a restart loop must not repeat it.
    let n = notify.clone();
    tokio::spawn(async move {
        let mut known: Option<HashSet<String>> = None;
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tick.tick().await;
            let now: Vec<_> = health
                .problems()
                .into_iter()
                .filter(|p| matches!(p.severity, Severity::Warning | Severity::Error))
                .collect();
            if let Some(k) = &known {
                for p in now.iter().filter(|p| !k.contains(&p.id)) {
                    n.submit(Msg::Health {
                        id: p.id.clone(),
                        text: p.message.clone(),
                        error: p.severity == Severity::Error,
                    });
                }
            }
            known = Some(now.into_iter().map(|p| p.id).collect());
        }
    });
}
