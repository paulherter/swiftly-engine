//! Plan (pure, counts everything) and apply (one transaction) of the Seerr import.

use std::collections::{BTreeMap, HashMap, HashSet};

use engine_db::Store;
use engine_db::repo::{
    issues as issue_repo, item as item_repo, misc, requests as req_repo, user as user_repo,
};
use engine_domain::issues::{Issue, IssueComment, IssueStatus, IssueType};
use engine_domain::requests::WatchTitle;
use engine_domain::requests::{
    ArrExtras, ArrKind, ArrService, BlockEntry, QuotaDefaults, Request, RequestKind, RequestPerm,
    RequestRights, RequestSeason, RequestState,
};
use engine_domain::{
    EngineError, Id, ItemKind, NotifyEvent, NotifyKind, NotifyTarget, Provider, Result,
};
use engine_requests::crypto::Seal;
use engine_requests::{
    MAX_RULES, OverrideRule, RowKind, Slider, check_overrides, seerr_id, validate_sliders,
};
use serde::Serialize;
use serde_json::Value;

use super::client::{Api, err};
use super::read::{
    SArr, SOverride, SQuota, SSlider, SUser, SeerrData, Title, limit, read_all, title_of,
};

pub struct SeerrRequest {
    pub url: String,
    /// Admin API key of Seerr; never logged.
    pub key: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnmatchedUser {
    pub seerr_id: i64,
    pub name: String,
    pub requests: u32,
    pub issues: u32,
}

/// Something the admin should look at. `code` is stable for the UI's texts; `subject` names it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Problem {
    pub code: &'static str,
    pub subject: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsersPart {
    pub total: u32,
    pub matched: u32,
    pub by_id: u32,
    pub by_name: u32,
    pub unmatched: Vec<UnmatchedUser>,
    pub rights_set: u32,
    pub rights_kept: u32,
    pub own_quota: u32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestsPart {
    pub total: u32,
    pub created: u32,
    pub unchanged: u32,
    pub skipped_no_user: u32,
    pub skipped_duplicate: u32,
    pub by_state: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub total: u32,
    pub created: u32,
    pub unchanged: u32,
    pub skipped: u32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuesPart {
    #[serde(flatten)]
    pub issues: Counts,
    pub comments: u32,
    pub comments_skipped: u32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultsPart {
    pub rights_set: bool,
    pub quota_set: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeerrReport {
    pub dry_run: bool,
    pub version: Option<String>,
    pub users: UsersPart,
    pub requests: RequestsPart,
    pub servers: Counts,
    pub blocklist: Counts,
    pub issues: IssuesPart,
    pub defaults: DefaultsPart,
    /// Seerr's override rules.
    pub overrides: Counts,
    /// Titles on users' watchlists.
    pub watchlist: Counts,
    /// Discover rows (sliders).
    pub sliders: Counts,
    /// Notification agents that moved (the webhook).
    pub notifications: Counts,
    pub problems: Vec<Problem>,
}

struct EUser {
    id: Id,
    name: String,
    email: Option<String>,
    admin: bool,
    aliases: Vec<Id>,
}

/// What the engine holds now.
#[derive(Default)]
struct State {
    users: Vec<EUser>,
    requests: HashSet<Id>,
    /// Active movie requests (`tmdb`, `4k`): the database allows one each.
    movies: HashSet<(i64, bool)>,
    arr: Vec<ArrService>,
    blocks: HashSet<(RequestKind, Option<i64>)>,
    block_ids: HashSet<Id>,
    issues: HashSet<Id>,
    comments: HashSet<Id>,
    rights: HashSet<String>,
    quota_default: bool,
    overrides: Vec<OverrideRule>,
    sliders_set: bool,
    watch: HashSet<(Id, RequestKind, i64)>,
    notify: HashSet<Id>,
}

fn read_state(c: &rusqlite::Connection) -> Result<State> {
    let mut st = State::default();
    for u in user_repo::list(c)? {
        st.users.push(EUser {
            id: u.id,
            email: u
                .config
                .get("email")
                .and_then(Value::as_str)
                .map(str::to_lowercase),
            admin: u.policy.is_administrator,
            aliases: user_repo::aliases(c, u.id)?,
            name: u.name,
        });
    }
    let ids = |sql: &str| -> Result<Vec<Id>> {
        let mut s = c.prepare(sql).map_err(engine_db::sql::map_sql)?;
        let rows = s
            .query_map([], |r| r.get::<_, Vec<u8>>(0))
            .map_err(engine_db::sql::map_sql)?;
        let mut out = Vec::new();
        for r in rows {
            let b = r.map_err(engine_db::sql::map_sql)?;
            if let Ok(a) = <[u8; 16]>::try_from(b.as_slice()) {
                out.push(Id::from_bytes(a));
            }
        }
        Ok(out)
    };
    st.requests = ids("SELECT id FROM request")?.into_iter().collect();
    st.issues = ids("SELECT id FROM issue")?.into_iter().collect();
    st.comments = ids("SELECT id FROM issue_comment")?.into_iter().collect();
    for e in req_repo::block_list(c)? {
        st.block_ids.insert(e.id);
        st.blocks.insert((e.kind, e.tmdb_id));
    }
    let mut s = c
        .prepare("SELECT tmdb_id, is_4k FROM request WHERE media_kind = 'movie' AND tmdb_id IS NOT NULL AND state NOT IN ('declined','failed')")
        .map_err(engine_db::sql::map_sql)?;
    let rows = s
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)))
        .map_err(engine_db::sql::map_sql)?;
    for r in rows {
        st.movies.insert(r.map_err(engine_db::sql::map_sql)?);
    }
    st.arr = req_repo::arr_list(c)?;
    for (k, _) in misc::setting_list(c)? {
        if k.starts_with("requests.rights.") {
            st.rights.insert(k);
        }
    }
    st.quota_default = misc::setting_get(c, "requests.quota.default")?.is_some();
    st.overrides = misc::setting_get(c, "requests.overrides")?
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    st.sliders_set = misc::setting_get(c, "discover.sliders")?.is_some();
    for u in &st.users {
        for w in req_repo::watch_list(c, u.id)? {
            st.watch.insert((w.user_id, w.kind, w.tmdb_id));
        }
    }
    st.notify = engine_db::repo::notify::list(c)?
        .into_iter()
        .map(|t| t.id)
        .collect();
    Ok(st)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    Id,
    Name,
}

fn match_user(u: &SUser, st: &State) -> Option<(Id, How)> {
    if let Some(j) = u.jellyfin_id.as_deref().and_then(|j| j.parse::<Id>().ok())
        && let Some(e) = st
            .users
            .iter()
            .find(|e| e.id == j || e.aliases.contains(&j))
    {
        return Some((e.id, How::Id));
    }
    let wanted: Vec<String> = u.names.iter().map(|n| n.to_lowercase()).collect();
    let email = u.email.as_deref().map(str::to_lowercase);
    let hits: Vec<&EUser> = st
        .users
        .iter()
        .filter(|e| {
            wanted.contains(&e.name.to_lowercase())
                || (email.is_some() && e.email.is_some() && e.email == email)
        })
        .collect();
    match hits.as_slice() {
        [one] => Some((one.id, How::Name)),
        _ => None,
    }
}

fn state_of(status: i64, media: i64) -> RequestState {
    match status {
        1 => RequestState::Pending,
        3 => RequestState::Declined,
        4 => RequestState::Failed,
        5 => RequestState::Available,
        _ => match media {
            // 7: it was here and its files are gone. Done, so that the move fetches nothing somebody
            // deleted; it can be requested again.
            5 | 7 => RequestState::Available,
            4 => RequestState::PartiallyAvailable,
            3 => RequestState::Processing,
            _ => RequestState::Approved,
        },
    }
}

/// Seerr counts movies and shows over their own days, here one number holds for both: the longest one
/// that has a limit, so that nobody may ask for more than before.
fn shared_days(q: SQuota) -> u32 {
    let days = |n: Option<u32>| n.unwrap_or(QuotaDefaults::default().days);
    let movies = q.movie_limit.map(|_| days(q.movie_days));
    let shows = q.tv_limit.map(|_| days(q.tv_days));
    movies
        .max(shows)
        .unwrap_or_else(|| days(q.movie_days.or(q.tv_days)))
        .clamp(1, 3650)
}

fn rights_of(u: &SUser, d: Option<SQuota>) -> (RequestRights, bool) {
    let own = u.movie_limit.is_some()
        || u.tv_limit.is_some()
        || u.movie_days.is_some()
        || u.tv_days.is_some();
    let base = QuotaDefaults::default();
    let g = d.unwrap_or_default();
    let (movies, seasons, days) = if own {
        let movies = limit(u.movie_limit.or(g.movie_limit));
        let seasons = limit(u.tv_limit.or(g.tv_limit));
        let days = shared_days(SQuota {
            movie_limit: movies,
            movie_days: u.movie_days.or(g.movie_days),
            tv_limit: seasons,
            tv_days: u.tv_days.or(g.tv_days),
        });
        (movies, seasons, days)
    } else {
        (None, None, base.days)
    };
    (
        RequestRights {
            perm: RequestPerm::from_bits_truncate(u.perm),
            quota_movies: movies,
            quota_series: None,
            quota_seasons: seasons,
            quota_days: days,
            quota_inherit: !own,
            ask_delete: None,
            from_flags: false,
        },
        own,
    )
}

/// TMDB title facts per title.
type Titles = HashMap<(RequestKind, i64), Title>;

struct NewIssue {
    issue: Issue,
    first: IssueComment,
    rest: Vec<IssueComment>,
}

#[derive(Default)]
struct Plan {
    rights: Vec<(String, Value)>,
    default_rights: Option<Value>,
    default_quota: Option<Value>,
    arr: Vec<ArrService>,
    blocks: Vec<BlockEntry>,
    requests: Vec<Request>,
    issues: Vec<NewIssue>,
    /// The whole new list of rules (kept ones first), when something is new.
    overrides: Option<Vec<OverrideRule>>,
    sliders: Option<Vec<Slider>>,
    watch: Vec<WatchTitle>,
    webhook: Option<NotifyTarget>,
}

fn arr_service(a: &SArr, id: Id, is_default: bool, seal: &Seal) -> Option<ArrService> {
    let url = engine_requests::net::parse_base_url(&a.url).ok()?;
    if a.key.is_empty() {
        return None;
    }
    Some(ArrService {
        id,
        kind: a.kind,
        name: a.name.chars().take(80).collect(),
        url: url.as_str().trim_end_matches('/').to_owned(),
        api_key_enc: Some(seal.seal(&a.key, id.to_string().as_bytes())),
        profile_id: a.profile_id,
        root_folder: a.root_folder.clone(),
        is_4k: a.is_4k,
        is_default,
        tags: a.tags.clone(),
        series_type: a.series_type.clone(),
        minimum_availability: a.minimum_availability.clone(),
        extras: ArrExtras {
            language_profile_id: a.language_profile_id,
            anime_profile_id: a.anime_profile_id,
            anime_root_folder: a.anime_root_folder.clone(),
            anime_language_profile_id: a.anime_language_profile_id,
            anime_tags: a.anime_tags.clone(),
            anime_series_type: a.anime_series_type.clone(),
            monitor_new_seasons: a.monitor_new_seasons,
            season_folder: a.season_folder,
            tag_requests: a.tag_requests,
        },
    })
}

fn problem(rep: &mut SeerrReport, code: &'static str, subject: impl Into<String>) {
    rep.problems.push(Problem {
        code,
        subject: subject.into(),
    });
}

/// Seerr's override rule as a Swiftly rule. `None` when it cannot be kept safe: a rule that named
/// users and none of them exists here would suddenly apply to everybody.
fn override_rule(
    o: &SOverride,
    servers: &[SArr],
    who: &HashMap<i64, Id>,
) -> std::result::Result<OverrideRule, &'static str> {
    let users: Vec<String> = o
        .users
        .iter()
        .filter_map(|u| who.get(u).map(ToString::to_string))
        .collect();
    if !o.users.is_empty() && users.is_empty() {
        return Err("override_no_user");
    }
    let server = match (o.radarr, o.sonarr) {
        (Some(id), None) => Some((ArrKind::Radarr, id)),
        (None, Some(id)) => Some((ArrKind::Sonarr, id)),
        _ => None,
    };
    // Only where Seerr has two versions of this kind: an engine before this one can not read a list with the field.
    let two = |kind: ArrKind| servers.iter().any(|s| s.kind == kind && s.is_4k);
    let is_4k = server
        .filter(|(kind, _)| two(*kind))
        .and_then(|(kind, id)| {
            let of = servers.iter().find(|s| s.kind == kind && s.id == id);
            of.map(|s| s.is_4k)
        });
    let mut r = [OverrideRule {
        id: format!("seerr-{}", o.id),
        name: format!("Aus Seerr {}", o.id),
        enabled: true,
        kind: server.map(|(kind, _)| kind.request_kind()),
        is_4k,
        users,
        genres: o.genres.clone(),
        languages: o.languages.clone(),
        keywords: o.keywords.clone(),
        profile_id: o.profile_id,
        root_folder: o.root_folder.clone(),
        tags: o.tags.clone(),
    }];
    check_overrides(&mut r).map_err(|_| "override_invalid")?;
    let [r] = r;
    Ok(r)
}

/// Seerr's `DiscoverSliderType` as a Swiftly row. `Err(())` = no twin.
fn slider(x: &SSlider) -> std::result::Result<Slider, ()> {
    use RequestKind::{Movie, Tv};
    let (kind, media, custom) = match x.kind {
        1 => (RowKind::RecentlyAdded, None, false),
        2 => (RowKind::RecentlyRequested, None, false),
        4 => (RowKind::Trending, None, false),
        5 => (RowKind::Popular, Some(Movie), false),
        9 => (RowKind::Popular, Some(Tv), false),
        7 => (RowKind::Upcoming, Some(Movie), false),
        11 => (RowKind::Upcoming, Some(Tv), false),
        14 => (RowKind::Genre, Some(Movie), true),
        16 => (RowKind::Genre, Some(Tv), true),
        13 => (RowKind::Keyword, Some(Movie), true),
        18 => (RowKind::Studio, Some(Movie), true),
        19 => (RowKind::Network, Some(Tv), true),
        _ => return Err(()),
    };
    let title = custom.then(|| {
        let t: String = x
            .title
            .as_deref()
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .take(60)
            .collect();
        let t = t.trim();
        if t.is_empty() {
            x.data.clone().unwrap_or_default()
        } else {
            t.to_owned()
        }
    });
    Ok(Slider {
        kind,
        media,
        data: custom.then(|| x.data.clone()).flatten(),
        title,
        enabled: x.enabled,
    })
}

/// Override rules, discover rows, watchlists and the webhook agent. Each part is counted and what
/// does not move is named in `problems`.
fn build_extras(
    d: &SeerrData,
    st: &State,
    who: &HashMap<i64, Id>,
    seal: &Seal,
    rep: &mut SeerrReport,
    plan: &mut Plan,
) {
    for m in &d.missing {
        problem(rep, "not_available", m.clone());
    }
    // Override rules: kept ones stay, new ones come after them (same id = same rule).
    rep.overrides.total = d.overrides.len() as u32;
    let mut rules = st.overrides.clone();
    let mut added = false;
    for o in &d.overrides {
        let id = format!("seerr-{}", o.id);
        if rules.iter().any(|r| r.id == id) {
            rep.overrides.unchanged += 1;
            continue;
        }
        match override_rule(o, &d.arr, who) {
            Ok(_) if rules.len() >= MAX_RULES => {
                rep.overrides.skipped += 1;
                problem(rep, "override_limit", format!("#{}", o.id));
            }
            Ok(r) => {
                rules.push(r);
                added = true;
                rep.overrides.created += 1;
            }
            Err(code) => {
                rep.overrides.skipped += 1;
                problem(rep, code, format!("#{}", o.id));
            }
        }
    }
    if added {
        plan.overrides = Some(rules);
    }
    // Discover rows: only when the admin has not arranged his own yet.
    rep.sliders.total = d.sliders.len() as u32;
    if st.sliders_set {
        rep.sliders.unchanged = rep.sliders.total;
    } else if !d.sliders.is_empty() {
        let mut list: Vec<Slider> = Vec::new();
        for x in &d.sliders {
            match slider(x) {
                Ok(s) if list.iter().all(|e| e.id() != s.id()) => {
                    list.push(s);
                    rep.sliders.created += 1;
                }
                Ok(_) => rep.sliders.skipped += 1,
                // Seerr's own rows without a Swiftly twin (Plex watchlist, genre, studio and network
                // browsing) are on every Seerr: nothing for the admin to look at.
                Err(()) if x.built_in => rep.sliders.skipped += 1,
                Err(()) => {
                    rep.sliders.skipped += 1;
                    problem(
                        rep,
                        "slider_unsupported",
                        x.title.clone().unwrap_or_else(|| format!("#{}", x.kind)),
                    );
                }
            }
        }
        // The music rows are Swiftly's own and never came from Seerr.
        for k in [RowKind::NewAlbums, RowKind::TopArtists] {
            list.push(Slider {
                kind: k,
                media: None,
                data: None,
                title: None,
                enabled: true,
            });
        }
        match validate_sliders(list) {
            Ok(l) => plan.sliders = Some(l),
            Err(_) => {
                rep.sliders.skipped += rep.sliders.created;
                rep.sliders.created = 0;
                problem(rep, "slider_unsupported", "all");
            }
        }
    }
    // Watchlists of matched users.
    rep.watchlist.total = d.watch.len() as u32;
    let mut seen = st.watch.clone();
    for w in &d.watch {
        let Some(&user) = who.get(&w.user) else {
            rep.watchlist.skipped += 1;
            continue;
        };
        if !seen.insert((user, w.kind, w.tmdb)) {
            rep.watchlist.unchanged += 1;
            continue;
        }
        rep.watchlist.created += 1;
        plan.watch.push(WatchTitle {
            user_id: user,
            kind: w.kind,
            tmdb_id: w.tmdb,
            title: w.title.chars().take(200).collect(),
            year: None,
            poster: None,
            created_at: 0,
            request_id: None,
        });
    }
    // The webhook agent. Imported switched off (reason: Swiftly's body is not
    // Seerr's template, so the admin looks at it before it fires); the address is sealed.
    if let Some(w) = &d.webhook {
        rep.notifications.total = 1;
        let id = seerr_id("webhook", 0);
        if st.notify.contains(&id) {
            rep.notifications.unchanged = 1;
        } else if w.auth_header {
            rep.notifications.skipped = 1;
            problem(rep, "notify_auth_header", "webhook");
        } else {
            match engine_notify::check_target_url(NotifyKind::Webhook, &w.url) {
                Ok(url) => {
                    let events = NotifyEvent::from_seerr_mask(w.types);
                    plan.webhook = Some(NotifyTarget {
                        id,
                        name: "Webhook aus Seerr".into(),
                        kind: NotifyKind::Webhook,
                        user_id: None,
                        url_sealed: seal.seal(url.as_str(), id.as_bytes()),
                        url_hint: engine_notify::mask_url(&url),
                        events,
                        enabled: false,
                        language: "de".into(),
                        poster_base: None,
                        last_at: None,
                        last_ok: None,
                        last_message: None,
                        created_at: 0,
                    });
                    rep.notifications.created = 1;
                }
                Err(_) => {
                    rep.notifications.skipped = 1;
                    problem(rep, "notify_bad_address", "webhook");
                }
            }
        }
    }
    for a in &d.agents {
        problem(rep, "notify_agent_unsupported", a.clone());
    }
}

fn build(d: &SeerrData, st: &State, seal: &Seal, rep: &mut SeerrReport) -> Plan {
    let mut plan = Plan::default();
    rep.version.clone_from(&d.version);
    for g in &d.gaps {
        rep.problems.push(Problem {
            code: "unreadable",
            subject: g.clone(),
        });
    }
    for part in &d.short {
        rep.problems.push(Problem {
            code: "incomplete",
            subject: part.clone(),
        });
    }
    // Users.
    let mut who: HashMap<i64, Id> = HashMap::new();
    let mut unmatched: BTreeMap<i64, UnmatchedUser> = BTreeMap::new();
    rep.users.total = d.users.len() as u32;
    for u in &d.users {
        let Some((id, how)) = match_user(u, st) else {
            unmatched.insert(
                u.id,
                UnmatchedUser {
                    seerr_id: u.id,
                    name: u.label.clone(),
                    ..Default::default()
                },
            );
            continue;
        };
        who.insert(u.id, id);
        rep.users.matched += 1;
        match how {
            How::Id => rep.users.by_id += 1,
            How::Name => rep.users.by_name += 1,
        }
        let (rights, own) = rights_of(u, d.default_quota);
        rep.users.own_quota += u32::from(own);
        let key = format!("requests.rights.{id}");
        if st.rights.contains(&key) {
            rep.users.rights_kept += 1;
        } else {
            rep.users.rights_set += 1;
            plan.rights.push((key, rights.stored()));
        }
    }
    // Server defaults, only where nothing is set yet.
    if let Some(p) = d.default_perm
        && !st.rights.contains("requests.rights.default")
    {
        let r = RequestRights {
            perm: RequestPerm::from_bits_truncate(p),
            quota_inherit: true,
            ..RequestRights::default()
        };
        plan.default_rights = Some(r.stored());
        rep.defaults.rights_set = true;
    }
    if let Some(q) = d.default_quota
        && !st.quota_default
    {
        let v = QuotaDefaults {
            movies: q.movie_limit,
            series: None,
            seasons: q.tv_limit,
            days: shared_days(q),
        };
        plan.default_quota = serde_json::to_value(v).ok();
        rep.defaults.quota_set = true;
    }
    // Radarr and Sonarr.
    let mut arr_ids: HashMap<(&'static str, i64), Id> = HashMap::new();
    let mut have = st.arr.clone();
    rep.servers.total = d.arr.len() as u32;
    for a in &d.arr {
        let id = seerr_id(a.kind.as_str(), a.id);
        let url = engine_requests::net::parse_base_url(&a.url)
            .map(|u| u.as_str().trim_end_matches('/').to_owned())
            .unwrap_or_default();
        if let Some(e) = have
            .iter()
            .find(|e| e.id == id || (e.kind == a.kind && e.is_4k == a.is_4k && e.url == url))
        {
            arr_ids.insert((a.kind.as_str(), a.id), e.id);
            rep.servers.unchanged += 1;
            continue;
        }
        let default = a.is_default
            && !have
                .iter()
                .any(|e| e.kind == a.kind && e.is_4k == a.is_4k && e.is_default);
        // A connection of this kind with no default yet becomes the default.
        let default = default || !have.iter().any(|e| e.kind == a.kind && e.is_4k == a.is_4k);
        match arr_service(a, id, default, seal) {
            Some(s) => {
                arr_ids.insert((a.kind.as_str(), a.id), id);
                have.push(s.clone());
                plan.arr.push(s);
                rep.servers.created += 1;
            }
            None => {
                rep.servers.skipped += 1;
                rep.problems.push(Problem {
                    code: if a.key.is_empty() {
                        "server_no_key"
                    } else {
                        "server_bad_address"
                    },
                    subject: a.name.clone(),
                });
            }
        }
    }
    // Blocklist.
    let admin = st
        .users
        .iter()
        .find(|u| u.admin)
        .or(st.users.first())
        .map(|u| u.id);
    let mut seen_blocks = st.blocks.clone();
    rep.blocklist.total = d.blocks.len() as u32;
    for b in &d.blocks {
        let id = seerr_id("block", b.id);
        if st.block_ids.contains(&id) || !seen_blocks.insert((b.kind, Some(b.tmdb))) {
            rep.blocklist.unchanged += 1;
            continue;
        }
        let by = b.user.and_then(|u| who.get(&u).copied()).or(admin);
        let Some(by) = by else {
            rep.blocklist.skipped += 1;
            continue;
        };
        plan.blocks.push(BlockEntry {
            id,
            kind: b.kind,
            tmdb_id: Some(b.tmdb),
            tvdb_id: None,
            title: b.title.clone().unwrap_or_default(),
            reason: b.tags.as_ref().map(|t| format!("tags: {t}")),
            created_by: by,
            created_at: b.created,
        });
        rep.blocklist.created += 1;
    }
    build_extras(d, st, &who, seal, rep, &mut plan);
    // Requests.
    let mut movies = st.movies.clone();
    rep.requests.total = d.requests.len() as u32;
    for r in &d.requests {
        let id = seerr_id("request", r.id);
        if st.requests.contains(&id) {
            rep.requests.unchanged += 1;
            continue;
        }
        let Some(&user) = who.get(&r.user) else {
            rep.requests.skipped_no_user += 1;
            if let Some(u) = unmatched.get_mut(&r.user) {
                u.requests += 1;
            }
            continue;
        };
        let state = state_of(r.status, r.media_status);
        if r.kind == RequestKind::Movie && state.is_active() && !movies.insert((r.tmdb, r.is_4k)) {
            rep.requests.skipped_duplicate += 1;
            continue;
        }
        let arr_kind = if r.kind == RequestKind::Movie {
            ArrKind::Radarr
        } else {
            ArrKind::Sonarr
        };
        let seasons = if r.kind == RequestKind::Tv {
            r.seasons
                .iter()
                .map(|s| RequestSeason {
                    season: s.number,
                    state: match s.status {
                        2 if state == RequestState::Pending => RequestState::Approved,
                        2 => state,
                        n => state_of(n, 0),
                    },
                    episodes: 0,
                })
                .collect()
        } else {
            Vec::new()
        };
        *rep.requests
            .by_state
            .entry(state.as_str().to_owned())
            .or_default() += 1;
        rep.requests.created += 1;
        plan.requests.push(Request {
            id,
            user_id: user,
            kind: r.kind,
            is_4k: r.is_4k,
            tmdb_id: Some(r.tmdb),
            tvdb_id: r.tvdb,
            title: String::new(),
            year: None,
            poster: None,
            state,
            approved_by: (state != RequestState::Pending)
                .then(|| r.modified_by.and_then(|m| who.get(&m).copied()))
                .flatten(),
            arr_service_id: r
                .server_id
                .and_then(|s| arr_ids.get(&(arr_kind.as_str(), s)).copied()),
            arr_id: None,
            profile_id: r.profile_id,
            root_folder: r.root_folder.clone(),
            tags: r.tags.clone(),
            series_type: None,
            language_profile_id: r.language_profile_id,
            progress: None,
            created_at: r.created,
            updated_at: r.updated.max(r.created),
            error: None,
            seasons,
        });
    }
    // Issues.
    rep.issues.issues.total = d.issues.len() as u32;
    for i in &d.issues {
        let id = seerr_id("issue", i.id);
        let comment_ids = |c: &super::read::SComment| seerr_id("comment", c.id);
        if st.issues.contains(&id) {
            rep.issues.issues.unchanged += 1;
            continue;
        }
        let Some(&user) = who.get(&i.user) else {
            rep.issues.issues.skipped += 1;
            if let Some(u) = unmatched.get_mut(&i.user) {
                u.issues += 1;
            }
            continue;
        };
        let (Some(t), Some(status)) = (
            IssueType::from_number(i.issue_type),
            Some(if i.status == 2 {
                IssueStatus::Resolved
            } else {
                IssueStatus::Open
            }),
        ) else {
            rep.issues.issues.skipped += 1;
            rep.problems.push(Problem {
                code: "issue_type",
                subject: format!("#{}", i.id),
            });
            continue;
        };
        let mk = |c: &super::read::SComment, u: Id| IssueComment {
            id: comment_ids(c),
            issue_id: id,
            user_id: u,
            message: c
                .message
                .chars()
                .take(engine_domain::issues::MAX_MESSAGE)
                .collect(),
            created_at: c.created,
            updated_at: c.updated.max(c.created),
        };
        let mut list: Vec<IssueComment> = Vec::new();
        for c in &i.comments {
            match who.get(&c.user) {
                Some(&u) => list.push(mk(c, u)),
                None => rep.issues.comments_skipped += 1,
            }
        }
        if list.is_empty() {
            list.push(IssueComment {
                id: seerr_id("comment-first", i.id),
                issue_id: id,
                user_id: user,
                message: "-".into(),
                created_at: i.created,
                updated_at: i.created,
            });
        }
        rep.issues.comments += list.len() as u32;
        let first = list.remove(0);
        rep.issues.issues.created += 1;
        plan.issues.push(NewIssue {
            issue: Issue {
                id,
                user_id: user,
                kind: i.kind,
                tmdb_id: i.tmdb,
                title: String::new(),
                poster: None,
                issue_type: t,
                status,
                season: i.season,
                episode: i.episode,
                modified_by: i.modified_by.and_then(|m| who.get(&m).copied()),
                created_at: i.created,
                updated_at: i.updated.max(i.created),
            },
            first,
            rest: list,
        });
    }
    rep.users.unmatched = unmatched.into_values().collect();
    for u in &rep.users.unmatched {
        rep.problems.push(Problem {
            code: "user_unmatched",
            subject: u.name.clone(),
        });
    }
    plan
}

/// Titles for what is going to be written, asked through Seerr (8 at a time).
async fn titles(api: &Api, plan: &Plan) -> Titles {
    let mut want: HashSet<(RequestKind, i64)> = HashSet::new();
    for r in &plan.requests {
        if let Some(t) = r.tmdb_id {
            want.insert((r.kind, t));
        }
    }
    for i in &plan.issues {
        want.insert((i.issue.kind, i.issue.tmdb_id));
    }
    let want: Vec<_> = want.into_iter().collect();
    let mut out = HashMap::new();
    for chunk in want.chunks(8) {
        let mut set = tokio::task::JoinSet::new();
        for &(k, t) in chunk {
            let api = api.clone();
            set.spawn(async move { ((k, t), title_of(&api, k, t).await) });
        }
        while let Some(Ok((key, v))) = set.join_next().await {
            if let Some(v) = v {
                out.insert(key, v);
            }
        }
    }
    out
}

fn block_on<T: Send>(fut: impl std::future::Future<Output = Result<T>> + Send) -> Result<T> {
    std::thread::scope(|s| {
        s.spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| err(format!("cannot start the reader: {e}")))?
                .block_on(fut)
        })
        .join()
        .unwrap_or_else(|_| Err(err("the reader stopped unexpectedly")))
    })
}

/// What the engine's own library knows about a TMDB title (its metadata is already there): used
/// when Seerr could not name the title. The poster stays empty (Seerr's path is a TMDB one).
fn local_title(store: &Store, k: RequestKind, tmdb: i64) -> Option<Title> {
    let want = match k {
        RequestKind::Movie => ItemKind::Movie,
        RequestKind::Tv => ItemKind::Series,
    };
    store
        .db()
        .read_blocking(move |c| {
            for id in misc::provider_find(c, Provider::Tmdb, &tmdb.to_string())? {
                if let Some(row) = item_repo::by_id(c, id)?
                    && row.kind == want
                    && !row.title.trim().is_empty()
                {
                    return Ok(Some(Title {
                        name: row.title,
                        year: row.year,
                        ..Title::default()
                    }));
                }
            }
            Ok(None)
        })
        .ok()
        .flatten()
}

fn write(store: &Store, mut plan: Plan, mut titles: Titles, rep: &mut SeerrReport) -> Result<()> {
    // Seerr could not name some titles: the library may know them.
    let mut missing: HashSet<(RequestKind, i64)> = HashSet::new();
    for r in &plan.requests {
        if let Some(t) = r.tmdb_id {
            missing.insert((r.kind, t));
        }
    }
    for i in &plan.issues {
        missing.insert((i.issue.kind, i.issue.tmdb_id));
    }
    for b in &plan.blocks {
        if let (true, Some(t)) = (b.title.is_empty(), b.tmdb_id) {
            missing.insert((b.kind, t));
        }
    }
    for key in missing {
        if !titles.contains_key(&key)
            && let Some(v) = local_title(store, key.0, key.1)
        {
            titles.insert(key, v);
        }
    }
    let mut unknown = 0u32;
    for r in &mut plan.requests {
        match r.tmdb_id.and_then(|t| titles.get(&(r.kind, t))) {
            Some(t) => {
                r.title.clone_from(&t.name);
                r.year = t.year;
                r.poster.clone_from(&t.poster);
                // Seerr decides this only when it sends a request, so its answer never carries it.
                if r.kind == RequestKind::Tv && t.anime {
                    r.series_type = Some("anime".into());
                }
                // Without the number one episode would count as the whole season.
                for s in &mut r.seasons {
                    let of = t.seasons.iter().find(|x| x.0 == s.season);
                    s.episodes = of.map_or(0, |x| x.1);
                }
            }
            None => {
                r.title = format!("TMDB {}", r.tmdb_id.unwrap_or(0));
                unknown += 1;
            }
        }
    }
    for i in &mut plan.issues {
        match titles.get(&(i.issue.kind, i.issue.tmdb_id)) {
            Some(t) => {
                i.issue.title.clone_from(&t.name);
                i.issue.poster.clone_from(&t.poster);
            }
            None => {
                i.issue.title = format!("TMDB {}", i.issue.tmdb_id);
                unknown += 1;
            }
        }
    }
    for b in &mut plan.blocks {
        if b.title.is_empty() {
            b.title = titles.get(&(b.kind, b.tmdb_id.unwrap_or(0))).map_or_else(
                || format!("TMDB {}", b.tmdb_id.unwrap_or(0)),
                |t| t.name.clone(),
            );
        }
    }
    if unknown > 0 {
        rep.problems.push(Problem {
            code: "title_unknown",
            subject: unknown.to_string(),
        });
    }
    store.db().write_blocking(move |tx| {
        let now = tx.now();
        for (k, v) in &plan.rights {
            misc::setting_set(tx, k, v, now)?;
        }
        if let Some(v) = &plan.default_rights {
            misc::setting_set(tx, "requests.rights.default", v, now)?;
        }
        if let Some(v) = &plan.default_quota {
            misc::setting_set(tx, "requests.quota.default", v, now)?;
        }
        for s in &plan.arr {
            req_repo::arr_insert(tx, s)?;
        }
        for b in &plan.blocks {
            req_repo::block_insert(tx, b)?;
        }
        for r in &plan.requests {
            req_repo::request_insert(tx, r)?;
        }
        if let Some(v) = &plan.overrides {
            let v = serde_json::to_value(v).map_err(|e| EngineError::Io(e.to_string()))?;
            misc::setting_set(tx, "requests.overrides", &v, now)?;
        }
        if let Some(v) = &plan.sliders {
            let v = serde_json::to_value(v).map_err(|e| EngineError::Io(e.to_string()))?;
            misc::setting_set(tx, "discover.sliders", &v, now)?;
        }
        for w in &plan.watch {
            let w = WatchTitle {
                created_at: now,
                ..w.clone()
            };
            req_repo::watch_add(tx, &w)?;
        }
        if let Some(t) = &plan.webhook {
            let t = NotifyTarget {
                created_at: now,
                ..t.clone()
            };
            engine_db::repo::notify::insert(tx, &t)?;
        }
        for i in &plan.issues {
            issue_repo::insert(tx, &i.issue, &i.first)?;
            for c in &i.rest {
                issue_repo::add_comment(tx, c)?;
            }
            // `add_comment` moves the change time; the issue keeps Seerr's.
            tx.conn()
                .execute(
                    "UPDATE issue SET updated_at = ?2 WHERE id = ?1",
                    rusqlite::params![i.issue.id.as_bytes().as_slice(), i.issue.updated_at],
                )
                .map_err(engine_db::sql::map_sql)?;
        }
        Ok(())
    })
}

/// Reads Seerr and imports (or, on a dry run, only reports).
pub fn run_seerr(store: &Store, req: &SeerrRequest, seal: &Seal) -> Result<SeerrReport> {
    if req.key.trim().is_empty() {
        return Err(EngineError::invalid(
            "apiKey",
            "an administrator API key is needed",
        ));
    }
    let api = Api::new(&req.url, &req.key)?;
    let data = block_on(async { read_all(&api).await })?;
    let st = store.db().read_blocking(read_state)?;
    let mut rep = SeerrReport {
        dry_run: req.dry_run,
        ..Default::default()
    };
    let plan = build(&data, &st, seal, &mut rep);
    if !req.dry_run {
        let t = block_on(async { Ok(titles(&api, &plan).await) })?;
        write(store, plan, t, &mut rep)?;
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seerr marks a title whose files are gone as deleted (7) and leaves the request approved (2). As an approved
    /// request it would be sent to Radarr or Sonarr right after the move and come back.
    #[test]
    fn a_title_that_was_deleted_in_seerr_is_not_fetched_again() {
        assert_eq!(state_of(2, 7), RequestState::Available);
        assert_eq!(state_of(5, 7), RequestState::Available);
        assert_eq!(state_of(2, 1), RequestState::Approved);
        assert_eq!(state_of(1, 7), RequestState::Pending);
    }

    /// Seerr counts movies and shows over their own days and here both share one number: it is never
    /// shorter than the one of a limit. No limit (0) of a person's own is no gap to fill either.
    #[test]
    fn the_days_and_the_missing_limit_of_a_person_are_kept() {
        let of = |v: serde_json::Value, d: Option<SQuota>| {
            rights_of(&crate::seerr::read::user_of(&v).unwrap(), d).0
        };
        let own = |ml: u32, md: u32, tl: u32, td: u32| {
            serde_json::json!({"id": 7, "username": "bob", "movieQuotaLimit": ml,
                "movieQuotaDays": md, "tvQuotaLimit": tl, "tvQuotaDays": td})
        };
        let r = of(own(5, 7, 2, 30), None);
        assert_eq!((r.quota_seasons, r.quota_days), (Some(2), 30));
        // Days without a limit count for nothing.
        assert_eq!(of(own(5, 7, 0, 90), None).quota_days, 7);
        let all = SQuota {
            movie_limit: Some(5),
            movie_days: Some(7),
            tv_limit: Some(5),
            tv_days: Some(7),
        };
        let r = of(own(0, 7, 2, 7), Some(all));
        assert_eq!((r.quota_movies, r.quota_seasons), (None, Some(2)));
        let r = of(own(0, 0, 0, 0), Some(all));
        assert_eq!((r.quota_movies, r.quota_seasons), (None, None));
        assert!(!r.quota_inherit);
    }
}
