//! Builds the whole import as data (what to create, which pairs, which rows change) without writing.
//! A dry run stops here; a real run hands the plan to `apply`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use engine_db::Store;
use engine_domain::{Id, ItemKind, Policy, Provider, Result, UserItemData};

use crate::doubt::Doubt;
use crate::matcher::{self, EIndex, Method, norm_name};
use crate::report::{DataReport, NotShown, Renamed, Report, Unmatched, UsersReport};
use crate::rights::{self, Access, Person};
use crate::source::{MusicKind, SourceReader, SrcData, SrcDb, SrcItem, SrcKind, SrcUser};
use crate::stock::{MarkWrite, Stock};

pub struct Options {
    /// `(jellyfin prefix, engine prefix)`, tried before the automatic path tails.
    pub path_maps: Vec<(String, String)>,
    pub dry_run: bool,
}

pub struct NewUserPlan {
    pub name: String,
    pub hash: Option<String>,
    pub policy: Policy,
    pub config: serde_json::Value,
}

pub struct UserPlan {
    /// `Some` = the user exists in the engine already.
    pub existing: Option<Id>,
    pub new: Option<NewUserPlan>,
    /// The id the user had in the source, to be kept as an alias (`None` = already kept).
    pub alias: Option<Id>,
    /// An existing user whose password still came from the environment: their own password from
    /// the source replaces it (the hash to write).
    pub adopt_hash: Option<String>,
    /// An account of an earlier import that nobody changed since: its new rights and config.
    pub rights: Option<(Policy, serde_json::Value)>,
}

pub struct DataWrite {
    /// Index into `Plan::users`.
    pub user: usize,
    pub data: UserItemData,
    /// What the source says, and whether it said so before: see [`merged`].
    pub there: Rec,
    pub offered: bool,
}

impl DataWrite {
    /// The same on the row as it is now: somebody may have watched since it was read.
    pub fn onto(self, now: Option<&UserItemData>) -> UserItemData {
        let mut d = self.data;
        if let Some(e) = now {
            let after = merged(e, &self.there, self.offered);
            d.played = after.played;
            d.play_count = after.play_count;
            d.position_ms = after.position_ms;
            d.is_favorite = after.favourite;
            d.rating = after.rating;
            d.last_played_at = after.last_played;
            d.position_file = e
                .position_file
                .filter(|_| e.position_ms == after.position_ms);
        }
        d
    }
}

/// A collection to make sure exists, with the engine items that belong into it (source order).
pub struct CollectionWrite {
    pub name: String,
    pub library: Id,
    /// `Some` = an engine collection of this name exists already.
    pub existing: Option<Id>,
    pub members: Vec<Id>,
    /// Tags that keep single people from the group itself.
    pub tags: Vec<String>,
    /// The rating it had there, for a new one.
    pub rating: Option<String>,
}

#[derive(Clone)]
pub struct AvatarPlan {
    /// The Jellyfin user id.
    pub source: Id,
    /// The account here; `None`: the import makes one of this name.
    pub existing: Option<Id>,
    pub name: String,
    /// `ImageInfos.Path`
    pub path: String,
}

pub struct ProviderWrite {
    pub item: Id,
    pub provider: Provider,
    pub value: String,
}

#[derive(Default)]
pub struct Plan {
    /// Users with an avatar in Jellyfin.
    pub avatars: Vec<AvatarPlan>,
    pub users: Vec<UserPlan>,
    pub data: Vec<DataWrite>,
    pub redirects: Vec<(Id, Id)>,
    pub added_at: Vec<(Id, i64)>,
    pub providers: Vec<ProviderWrite>,
    pub titles: Vec<(Id, String)>,
    /// Ratings and tags that keep somebody from a title.
    pub marks: Vec<MarkWrite>,
    pub collections: Vec<CollectionWrite>,
    pub playlists: Vec<crate::playlists::PlaylistWrite>,
    /// What later imports have to know, by its key among the settings.
    pub settings: Vec<(&'static str, serde_json::Value)>,
    /// Switch the engine's video conversion on (the old server had it on, the engine has it off).
    pub enable_transcoding: bool,
    /// What was written by hand over there, by the title here.
    pub own: Vec<(Id, engine_domain::MetaPatch)>,
    pub sign_ins: Vec<crate::signins::SignInWrite>,
    pub keys: Vec<crate::source::SrcKey>,
    /// Go on under the id of the old server: no app has signed in here yet.
    pub server_id: Option<Id>,
    pub report: Report,
}

/// One folded state of a pair, keyed later by `(user, content_key)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Rec {
    pub played: bool,
    pub play_count: u32,
    pub position_ms: i64,
    pub favourite: bool,
    pub last_played: Option<i64>,
    pub rating: Option<f64>,
}

impl From<&SrcData> for Rec {
    fn from(d: &SrcData) -> Rec {
        Rec {
            played: d.played,
            play_count: d.play_count,
            position_ms: d.position_ms,
            favourite: d.favourite,
            last_played: d.last_played_ms,
            rating: d.rating,
        }
    }
}

impl From<&UserItemData> for Rec {
    fn from(d: &UserItemData) -> Rec {
        Rec {
            played: d.played,
            play_count: d.play_count,
            position_ms: d.position_ms,
            favourite: d.is_favorite,
            last_played: d.last_played_at,
            rating: d.rating,
        }
    }
}

/// The newer play wins; on a tie the larger values win; favourites add up. `combine(x, x) == x`.
pub fn combine(a: &Rec, b: &Rec) -> Rec {
    let (hi, lo) = match a.last_played.cmp(&b.last_played) {
        std::cmp::Ordering::Less => (b, a),
        _ => (a, b),
    };
    let tie = a.last_played == b.last_played;
    Rec {
        played: if tie { a.played || b.played } else { hi.played },
        play_count: a.play_count.max(b.play_count),
        position_ms: if tie {
            a.position_ms.max(b.position_ms)
        } else {
            hi.position_ms
        },
        favourite: a.favourite || b.favourite,
        last_played: a.last_played.max(b.last_played),
        rating: hi.rating.or(lo.rating),
    }
}

/// What the account has here after the import. `offered`: an earlier import brought this play to this
/// account already. Not watched here now and changed since the last play there, somebody took the mark
/// away: that is newer than the old play.
fn merged(here: &UserItemData, there: &Rec, offered: bool) -> Rec {
    let e = Rec::from(here);
    let blank = !e.played && e.play_count == 0 && e.position_ms == 0 && e.last_played.is_none();
    // Only the favourite was set then.
    let marked = here.favorited_at == Some(here.updated_at);
    let newer = there.last_played.is_none_or(|t| t < here.updated_at);
    if offered && blank && !marked && newer {
        return Rec {
            favourite: e.favourite || there.favourite,
            rating: e.rating.or(there.rating),
            ..e
        };
    }
    combine(&e, there)
}

/// What a series, season, album or artist brings along: its favourite and its rating. Its "played" only sums up the
/// episodes or tracks, which bring their own marks, and is often wrong: Jellyfin says it while it knows of no episode
/// yet, Plex as soon as one was seen. `None` when nothing is left.
fn without_played(d: &SrcData) -> Option<SrcData> {
    (d.favourite || d.rating.is_some()).then(|| SrcData {
        played: false,
        play_count: 0,
        position_ms: 0,
        last_played_ms: None,
        ..d.clone()
    })
}

fn parked_key(it: &SrcItem, by_id: &HashMap<Id, &SrcItem>, jf: &SrcDb) -> Option<String> {
    let find = |it: &SrcItem, p: Provider| {
        it.providers
            .iter()
            .find(|(q, _)| *q == p)
            .map(|(_, v)| v.clone())
    };
    let series_key = |s: &SrcItem| {
        find(s, Provider::Tvdb)
            .map(|v| format!("tvdb:series:{v}"))
            .or_else(|| find(s, Provider::Tmdb).map(|v| format!("tmdb:tv:{v}")))
    };
    match it.kind {
        SrcKind::Movie => find(it, Provider::Tmdb)
            .map(|v| format!("tmdb:movie:{v}"))
            .or_else(|| find(it, Provider::Imdb).map(|v| format!("imdb:{v}"))),
        SrcKind::Series => series_key(it),
        SrcKind::Season | SrcKind::Episode => {
            let s = by_id.get(&matcher::src_series(jf, it)?)?;
            let base = series_key(s)?;
            Some(match it.kind {
                SrcKind::Season => format!("{base}:S{}", it.index?),
                _ => format!("{base}:S{}E{}", it.parent_index?, it.index?),
            })
        }
    }
}

/// The key in a person's config under which the import keeps the rights it gave them. While they
/// are still the same, a later import may work out the libraries anew.
pub(crate) const GIVEN: &str = "import_rights";

/// Whose rights those are: the old server and the id the person has there. Another server may have
/// somebody of the same name, and Plex the same id.
const GIVEN_BY: &str = "import_from";

fn given_by(jf: &SrcDb, u: &SrcUser) -> serde_json::Value {
    serde_json::json!({ "server": jf.server_id, "user": u.id.to_string() })
}

/// An import gave the account its rights, and nobody changed them since.
fn is_given(e: &engine_domain::User) -> bool {
    e.config.get(GIVEN) == Some(&given(&e.policy))
}

/// The one old id of an account; `None`: it has several, or none.
fn only_id(e: &engine_domain::User, aliases: &HashMap<Id, Id>) -> Option<Id> {
    let mut all = aliases.iter().filter(|(_, to)| **to == e.id);
    all.next().map(|(a, _)| *a).filter(|_| all.next().is_none())
}

/// The account `e` got its rights from this very person, and nobody changed them since.
fn is_ours(jf: &SrcDb, u: &SrcUser, e: &engine_domain::User, aliases: &HashMap<Id, Id>) -> bool {
    if aliases.get(&u.id) != Some(&e.id) || !is_given(e) {
        return false;
    }
    let Some(by) = e.config.get(GIVEN_BY) else {
        // Accounts of older versions do not say it. With one old id only there is no doubt.
        return only_id(e, aliases).is_some();
    };
    // The server may have been set up anew, or not say which it is. Where people have a number of
    // their server only, that would be somebody else.
    let said = |k: &str| by.get(k).and_then(|t| t.as_str());
    let same = jf.unique_ids || said("server") == jf.server_id.as_deref();
    said("user") == Some(&u.id.to_string()) && same
}

/// The account here of everybody in the source. Who came along before is known by the old id, also
/// under a new name; everybody else by the name. An account is one person's only.
fn accounts<'e>(
    jf: &SrcDb,
    engine_users: &'e [engine_domain::User],
    aliases: &HashMap<Id, Id>,
) -> HashMap<Id, &'e engine_domain::User> {
    let named =
        |u: &SrcUser, e: &engine_domain::User| e.name.to_lowercase() == u.name.to_lowercase();
    let moved = |u: &SrcUser| {
        if jf.unique_ids {
            return engine_users
                .iter()
                .find(|e| aliases.get(&u.id) == Some(&e.id));
        }
        // A number of one server only (Plex) may be somebody else on another one. A copy of the
        // database does not name its server: then the name has to fit as well.
        let by = given_by(jf, u);
        engine_users.iter().find(|e| {
            let fits = jf.server_id.is_some() || named(u, e) || is_numbered(&u.name, &e.name);
            fits && e.config.get(GIVEN_BY) == Some(&by)
        })
    };
    let mut out: HashMap<Id, &engine_domain::User> = HashMap::new();
    let mut taken: HashSet<Id> = HashSet::new();
    // Several old ids can lead to one account: it is the one's who still has its name.
    for same_name in [true, false] {
        for u in &jf.users {
            if let Some(e) = moved(u).filter(|e| !same_name || named(u, e))
                && !out.contains_key(&u.id)
                && taken.insert(e.id)
            {
                out.insert(u.id, e);
            }
        }
    }
    for u in &jf.users {
        if !out.contains_key(&u.id)
            && let Some(e) = engine_users.iter().find(|e| named(u, e))
            && taken.insert(e.id)
        {
            out.insert(u.id, e);
        }
    }
    out
}

/// `name` is `plain` with the number of [`free_names`].
fn is_numbered(plain: &str, name: &str) -> bool {
    let (plain, name) = (plain.to_lowercase(), name.to_lowercase());
    let number = name
        .strip_prefix(&plain)
        .and_then(|r| r.strip_prefix(" ("))
        .and_then(|r| r.strip_suffix(')'));
    number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Somebody new whose name an account of somebody else has here gets a free one ("sam (2)"), and
/// keeps it on every later import. Everything after this knows them by it.
fn free_names(
    jf: &mut SrcDb,
    engine_users: &[engine_domain::User],
    aliases: &HashMap<Id, Id>,
) -> Vec<Renamed> {
    // Like the engine compares them (`user::by_name`): "FÜR" and "für" are two people there.
    let found = accounts(jf, engine_users, aliases);
    let there: HashSet<String> = jf
        .users
        .iter()
        .map(|u| u.name.to_ascii_lowercase())
        .collect();
    let mut used: HashSet<String> = engine_users
        .iter()
        .map(|e| e.name.to_ascii_lowercase())
        .collect();
    let mut out = Vec::new();
    for u in &mut jf.users {
        let to = match found.get(&u.id) {
            Some(e) if is_numbered(&u.name, &e.name) => e.name.clone(),
            Some(_) => continue,
            None if used.insert(u.name.to_ascii_lowercase()) => continue,
            None => {
                let mut n = 2;
                loop {
                    let name = format!("{} ({n})", u.name);
                    let key = name.to_ascii_lowercase();
                    if !there.contains(&key) && used.insert(key) {
                        break name;
                    }
                    n += 1;
                }
            }
        };
        out.push(Renamed {
            from: std::mem::replace(&mut u.name, to.clone()),
            to,
        });
    }
    out
}

/// Everything in `p` that decides which titles somebody sees, as the import keeps it.
pub(crate) fn given(p: &Policy) -> serde_json::Value {
    serde_json::json!({
        "all": p.enable_all_folders,
        "folders": p.enabled_folders,
        "deletion": p.enable_content_deletion_from_folders,
        "age": p.parental_rating,
        "unrated": p.block_unrated_items.iter().map(|u| u.name()).collect::<Vec<_>>(),
        "by_list": p.unrated_by_list,
        "blocked": p.blocked_tags,
        "allowed": p.allowed_tags,
    })
}

/// The old server's rights of a person. Which libraries they stand for here only
/// [`Access::apply`] says; until then they see none.
pub(crate) fn policy_of(u: &SrcUser) -> Policy {
    let d = Policy::default();
    let r = &u.rights;
    // PermissionKind (Jellyfin.Database.Implementations/Enums/PermissionKind.cs).
    let perm = |k: i64, default: bool| u.perms.get(&k).copied().unwrap_or(default);
    Policy {
        is_administrator: perm(0, false),
        is_hidden: perm(1, d.is_hidden),
        is_disabled: perm(2, false),
        enable_remote_access: perm(4, d.enable_remote_access),
        enable_live_tv_management: perm(5, d.enable_live_tv_management),
        // `PermissionKind` 6; Plex has no such right, there everybody keeps it.
        enable_live_tv_access: perm(6, true),
        enable_media_playback: perm(7, d.enable_media_playback),
        enable_transcoding: perm(9, d.enable_transcoding),
        enable_content_downloading: perm(11, d.enable_content_downloading),
        enable_all_folders: false,
        enabled_folders: Vec::new(),
        // Jellyfin's score is the lowest age that is blocked from; `FSK n` reads as that age.
        parental_rating: u
            .rating_label
            .clone()
            .or_else(|| u.max_rating.map(|n| format!("FSK {}", n.min(99)))),
        block_unrated_items: u
            .block_unrated
            .iter()
            .filter_map(|t| crate::source::unrated_group(t))
            .fold(Vec::new(), |mut v, k| {
                if !v.contains(&k) {
                    v.push(k);
                }
                v
            }),
        unrated_by_list: u.unrated_by_list,
        remote_client_bitrate_limit: u
            .remote_bitrate_limit
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        enable_content_deletion: r
            .enable_content_deletion
            .unwrap_or_else(|| perm(10, d.enable_content_deletion)),
        enable_content_deletion_from_folders: Vec::new(),
        max_active_sessions: r
            .max_active_sessions
            .map_or(0, |n| u32::try_from(n.max(0)).unwrap_or(u32::MAX)),
        // Jellyfin: -1 never locks, 0 is "the default" (3), anything above counts.
        login_attempts_before_lockout: r.login_attempts_before_lockout.map_or(
            d.login_attempts_before_lockout,
            |n| match n {
                ..=-1 => -1,
                0 => 3,
                n => i32::try_from(n).unwrap_or(i32::MAX),
            },
        ),
        blocked_tags: lower_tags(&r.blocked_tags),
        allowed_tags: lower_tags(&r.allowed_tags),
        access_schedules: r
            .schedules
            .iter()
            .filter_map(|e| {
                let hour = |h: f64| (0.0..=24.0).contains(&h).then(|| (h * 60.0).round() as u32);
                Some(engine_domain::AccessSchedule {
                    day_of_week: engine_domain::ScheduleDay::from_name(&e.day)?,
                    start_minute: hour(e.start_hour)?,
                    end_minute: hour(e.end_hour)?,
                })
            })
            .collect(),
        enable_all_devices: r
            .enable_all_devices
            .unwrap_or_else(|| perm(14, d.enable_all_devices)),
        enabled_devices: r.enabled_devices.clone(),
        sync_play_access: r.sync_play_access.unwrap_or(d.sync_play_access),
    }
}

fn lower_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = t.trim().to_lowercase();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

pub fn plan(store: &Store, reader: &dyn SourceReader, opts: &Options) -> Result<Plan> {
    let mut jf = reader.read()?;
    crate::tags::settle(&mut jf);
    let kept_from = |u: &SrcUser| u.is_limited() || !u.rights.deletion_folders.is_empty();
    let kept_from = jf.users.iter().any(kept_from);
    let (
        ix,
        engine_users,
        existing_data,
        redirects,
        aliases,
        mark,
        transcoding_on,
        known,
        folders,
        stock,
        seen,
        doubt,
        own,
    ) = store.db().read_blocking(|c| {
        let transcoding_on = engine_db::repo::misc::setting_get(c, TRANSCODING_SETTING)?
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let ix = matcher::read_engine(c)?;
        let users = engine_db::repo::user::list(c)?;
        let mark = engine_db::repo::misc::setting_get(c, engine_domain::BOOTSTRAP_PASSWORD_USER)?
            .and_then(|v| v.as_str().map(str::to_owned));
        let mut data: HashMap<Id, HashMap<String, UserItemData>> = HashMap::new();
        for u in &users {
            let m = engine_db::repo::userdata::list_for_user(c, u.id)?
                .into_iter()
                .map(|d| (d.content_key.clone(), d))
                .collect();
            data.insert(u.id, m);
        }
        let mut st = c
            .prepare("SELECT old_id, new_id, at FROM item_redirect")
            .map_err(engine_db::sql::map_sql)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    engine_db::sql::get_id(r, 0)?,
                    engine_db::sql::get_id(r, 1)?,
                    r.get(2)?,
                ))
            })
            .map_err(engine_db::sql::map_sql)?;
        let mut red: HashMap<Id, (Id, i64)> = HashMap::new();
        for r in rows {
            let (o, n, at) = r.map_err(engine_db::sql::map_sql)?;
            red.insert(o, (n, at));
        }
        let mut aliases: HashMap<Id, Id> = HashMap::new();
        for u in &users {
            for a in engine_db::repo::user::aliases(c, u.id)? {
                aliases.insert(a, u.id);
            }
        }
        let kept = crate::libraries::read_mapping(c)?;
        let remembered = |key: &str| {
            let v = engine_db::repo::misc::setting_get(c, key)?;
            Ok::<_, engine_domain::EngineError>(v.unwrap_or_default())
        };
        let (seen, doubt) = (remembered(SEEN)?, remembered(DOUBT)?);
        // Only somebody who is kept from something needs every file looked at.
        let stock = if kept_from || !doubt.is_null() {
            crate::stock::read(c)?
        } else {
            Stock::default()
        };
        let known = crate::libraries::targets(&jf, &stock.libs, &kept, &opts.path_maps);
        let folders = crate::libraries::folders(&jf, &kept, &opts.path_maps);
        Ok((
            ix,
            users,
            data,
            red,
            aliases,
            mark,
            transcoding_on,
            known,
            folders,
            stock,
            seen,
            doubt,
            crate::own::Here::read(c)?,
        ))
    })?;
    let renamed = free_names(&mut jf, &engine_users, &aliases);
    let mut plan = build(
        &jf,
        &ix,
        &engine_users,
        &existing_data,
        &redirects,
        &aliases,
        Here {
            stock,
            targets: known,
            folders,
            seen,
            doubt,
            own,
        },
        opts,
    );
    plan.report.users.renamed = renamed;
    adopt_bootstrap_password(&mut plan, &jf.users, mark.as_deref());
    plan_transcoding(&mut plan, &jf, transcoding_on);
    crate::signins::plan(store, &mut plan, &jf, store.db().now())?;
    Ok(plan)
}

/// The files imports found here that somebody was kept from (`gone.rs`).
const SEEN: &str = "import.found";
/// What the import hid only in doubt (`doubt.rs`).
pub(crate) const DOUBT: &str = "import.doubt";

/// The engine's own switch for video conversion (`Key::TranscodingEnabled`).
pub(crate) const TRANSCODING_SETTING: &str = "transcoding.enabled";

/// Takes over the old server's video conversion: only ever on. The engine's default is off and a
/// source that does not convert video never switches anything off.
fn plan_transcoding(plan: &mut Plan, jf: &SrcDb, engine_on: bool) {
    let Some(enc) = &jf.encoding else { return };
    let on = enc.is_on();
    plan.enable_transcoding = on && !engine_on;
    plan.report.transcoding = crate::report::TranscodingReport {
        read: true,
        on_in_source: on,
        hardware: enc.hardware().map(str::to_owned),
        turn_on: plan.enable_transcoding,
    };
}

/// The admin made from `SWIFTLY_ADMIN_USER` before the import has the environment password. When
/// the source knows the same person, their own password wins: otherwise the owner's usual login
/// stops working after the move. A password the user chose themselves is never touched.
fn adopt_bootstrap_password(plan: &mut Plan, src: &[SrcUser], mark: Option<&str>) {
    let Some(mark) = mark else { return };
    for (u, s) in plan.users.iter_mut().zip(src) {
        if u.existing.is_some_and(|id| id.to_string() == mark)
            && let Some(h) = &s.password
            && engine_auth::legacy::is_jellyfin_hash(h)
        {
            u.adopt_hash = Some(h.clone());
            plan.report.users.password_kept += 1;
        }
    }
}

/// What people's rights are held against: every title here, and which old libraries and folders
/// they come from.
struct Here {
    stock: Stock,
    targets: HashMap<Id, Vec<Id>>,
    folders: Vec<(String, PathBuf)>,
    /// What earlier imports left behind: [`SEEN`] and [`DOUBT`].
    seen: serde_json::Value,
    doubt: serde_json::Value,
    own: crate::own::Here,
}

#[allow(clippy::too_many_arguments)]
fn build(
    jf: &SrcDb,
    ix: &EIndex,
    engine_users: &[engine_domain::User],
    existing_data: &HashMap<Id, HashMap<String, UserItemData>>,
    redirects: &HashMap<Id, (Id, i64)>,
    aliases: &HashMap<Id, Id>,
    here: Here,
    opts: &Options,
) -> Plan {
    let mut plan = Plan::default();
    plan.report.dry_run = opts.dry_run;
    plan.report.skipped_types = jf.skipped_types.clone();
    plan.report.short_lists = jf.short_lists;
    let m = matcher::match_all(jf, ix, &opts.path_maps);
    plan.report.same = jf
        .items
        .iter()
        .filter(|i| matches!(i.kind, SrcKind::Movie | SrcKind::Series))
        .filter_map(|i| Some((i.id, m.map.get(&i.id)?.0)))
        .collect();
    let accounts = accounts(jf, engine_users, aliases);
    let account = |u: &SrcUser| accounts.get(&u.id).copied();
    // Judged is always by the rights that will count here. Made by an earlier import and never
    // changed since: only the libraries are worked out anew, some may not have been read then.
    let mut people: Vec<Person<'_>> = Vec::with_capacity(jf.users.len());
    for u in &jf.users {
        let there = policy_of(u);
        let e = account(u);
        people.push(Person {
            src: u,
            here: e.map_or_else(|| there.clone(), |e| e.policy.clone()),
            there,
            ours: e.is_none_or(|e| is_ours(jf, u, e, aliases)),
        });
    }
    let ours = |e: &&engine_domain::User| {
        let mine = |p: &Person<'_>| p.ours && account(p.src).is_some_and(|a| a.id == e.id);
        people.iter().any(mine)
    };
    let others: Vec<&Policy> = engine_users
        .iter()
        .filter(|e| !ours(e))
        .map(|e| &e.policy)
        .collect();
    let Here {
        mut stock,
        targets,
        folders,
        seen,
        doubt,
        own,
    } = here;
    let mut doubt = Doubt::read(&doubt);
    doubt.lift(&people, &mut stock);
    crate::own::plan(&mut plan, jf, own, &mut stock);
    let access = Access::new(&rights::Inputs {
        jf,
        m: &m,
        stock: &stock,
        targets: &targets,
        folders: &folders,
        ids: &ix.providers,
        seen: &seen,
    });
    let mut marks = access.marks(jf, &people, &others, &mut stock);
    crate::own::lock(&plan, &mut stock);

    // Users.
    let ur = &mut plan.report.users;
    ur.in_jellyfin = u32::try_from(jf.users.len()).unwrap_or(u32::MAX);
    let mut user_idx: HashMap<Id, usize> = HashMap::new();
    for (index, person) in people.iter_mut().enumerate() {
        let u = person.src;
        let account = account(u);
        let existing = account.map(|e| e.id);
        if person.ours {
            let mut hide = access.apply(jf, index, person, &stock, ur);
            access.hold(person, hide.sure.clone(), &mut stock, &mut marks, None);
            let tag = person.tag();
            let mut still = doubt.still(&tag, &access);
            let library = |id: &Id| stock.items.get(id).map(|i| i.library).unwrap_or_default();
            still.retain(|id| {
                let open = u.is_limited() && person.here.can_see_library(library(id));
                open && !hide.sure.contains(id) && !hide.doubt.contains(id)
            });
            if !still.is_empty() {
                access.note_titles("hidden_titles", &u.name, &still, &stock, ur);
            }
            doubt.because(
                &tag,
                std::mem::take(&mut hide.near),
                std::mem::take(&mut hide.why),
                &access,
            );
            hide.doubt.extend(still);
            access.hold(person, hide.all(), &mut stock, &mut marks, Some(&mut doubt));
            access.spared(index, person, &stock, &mut ur.library_access);
            if hide.any {
                access.note_new(person, &stock, ur);
            }
        }
        if let Some(e) = account
            && !e.policy.is_administrator
        {
            // What the old server kept them from and nothing here does. An account of ours has
            // its libraries and titles right, but keeps the limits it was given.
            let mut may = Person {
                here: person.there.clone(),
                there: person.there.clone(),
                ..*person
            };
            let mut aside = UsersReport::default();
            let hide = access.apply(jf, index, &mut may, &stock, &mut aside);
            if hide.any && !person.ours {
                access.note_new(person, &stock, ur);
            }
            let hide = hide.all();
            let gone = |n: &crate::report::AccessNote| {
                !person.ours && ["hidden_missing", "not_listed"].contains(&n.reason)
            };
            ur.library_access
                .extend(aside.library_access.into_iter().filter(gone));
            let limits = access.lacks(&person.here, &may.here, &hide, &stock);
            if !limits.is_empty() {
                lacks(&mut ur.library_access, &u.name, limits);
            }
        }
        if u.has_avatar {
            ur.with_avatar_in_db += 1;
            if let Some(p) = &u.avatar_path {
                plan.avatars.push(AvatarPlan {
                    source: u.id,
                    existing,
                    name: u.name.clone(),
                    path: p.clone(),
                });
            }
        }
        if person.there.is_administrator {
            ur.admins += 1;
        }
        let new = if existing.is_some() {
            ur.existing += 1;
            None
        } else {
            let (hash, reset) = match &u.password {
                Some(h) if engine_auth::legacy::is_jellyfin_hash(h) => {
                    ur.password_kept += 1;
                    (Some(h.clone()), false)
                }
                // Not given out by the source, not checkable, or never had one: all wait for the first
                // password. "None in the old server" is not "open to everybody at home" here.
                _ => {
                    ur.reset_required += 1;
                    ur.reset_names.push(u.name.clone());
                    (None, true)
                }
            };
            ur.created += 1;
            Some(NewUserPlan {
                name: u.name.clone(),
                hash,
                policy: person.here.clone(),
                config: serde_json::json!({ "imported_from": "jellyfin", "password_reset_required": reset }),
            })
        };
        user_idx.insert(u.id, plan.users.len());
        // The source id stays valid for this user. For an engine user that exists already it is kept
        // too (their name matched), unless it is recorded.
        let alias = match existing {
            Some(e) if aliases.get(&u.id) == Some(&e) => None,
            _ => Some(u.id),
        };
        ur.aliases_added += u32::from(alias.is_some());
        plan.users.push(UserPlan {
            existing,
            new,
            alias,
            adopt_hash: None,
            rights: None,
        });
    }

    // Items.
    let by_id: HashMap<Id, &SrcItem> = jf.items.iter().map(|i| (i.id, i)).collect();
    let engine: HashMap<Id, &matcher::EItem> = ix.items.iter().map(|i| (i.id, i)).collect();
    let mut unmatched: Vec<(bool, Unmatched)> = Vec::new();
    let has_data: std::collections::HashSet<Id> = jf.data.iter().map(|d| d.item).collect();
    for it in &jf.items {
        let k = plan
            .report
            .items
            .entry(it.kind.label().to_owned())
            .or_default();
        k.total += 1;
        match m.map.get(&it.id) {
            Some((_, Method::Provider)) => k.by_provider += 1,
            Some((_, Method::Path)) => k.by_path += 1,
            Some((_, Method::Name)) => k.by_name += 1,
            Some((_, Method::Structure)) => k.by_structure += 1,
            None => {
                k.unmatched += 1;
                unmatched.push((
                    has_data.contains(&it.id),
                    Unmatched {
                        kind: it.kind.label(),
                        name: it.name.clone(),
                        year: it.year,
                        has_watch_data: has_data.contains(&it.id),
                    },
                ));
            }
        }
    }
    plan.report.unmatched_total = u32::try_from(unmatched.len()).unwrap_or(u32::MAX);
    // Series first, then those with watch data; deterministic.
    unmatched.sort_by(|a, b| {
        (a.1.kind != "series", !a.0, &a.1.name, a.1.year).cmp(&(
            b.1.kind != "series",
            !b.0,
            &b.1.name,
            b.1.year,
        ))
    });
    plan.report.unmatched = unmatched.into_iter().map(|(_, u)| u).take(200).collect();

    // Per engine item: the earliest Jellyfin date, the first Jellyfin provider ids.
    let mut earliest: BTreeMap<Id, i64> = BTreeMap::new();
    let mut prov_seen: std::collections::HashSet<Id> = std::collections::HashSet::new();
    let ch = &mut plan.report.changes;
    for it in &jf.items {
        let Some((eid, _)) = m.map.get(&it.id) else {
            continue;
        };
        match redirects.get(&it.id) {
            Some((n, _)) if n == eid => ch.redirects_unchanged += 1,
            _ => {
                ch.redirects_added += 1;
                plan.redirects.push((it.id, *eid));
            }
        }
        if let Some(ms) = it.created_ms {
            let e = earliest.entry(*eid).or_insert(ms);
            *e = (*e).min(ms);
        }
        if matches!(it.kind, SrcKind::Movie | SrcKind::Series) && prov_seen.insert(*eid) {
            let have = ix.providers.get(eid);
            // Another film by hand: then every id of the source is one of the wrong film.
            let other = have.into_iter().flatten().any(|(p, v)| {
                let tmdb = |(q, w): &(Provider, String)| q == p && w != v;
                *p == Provider::Tmdb && it.providers.iter().any(tmdb)
            });
            if other && ix.fixed.contains(eid) {
                continue;
            }
            for (p, v) in &it.providers {
                match have.and_then(|h| h.iter().find(|(q, _)| q == p)) {
                    Some((_, old)) if old == v => ch.provider_ids_unchanged += 1,
                    Some(_) => {
                        ch.provider_ids_corrected += 1;
                        plan.providers.push(ProviderWrite {
                            item: *eid,
                            provider: *p,
                            value: v.clone(),
                        });
                    }
                    None => {
                        ch.provider_ids_added += 1;
                        plan.providers.push(ProviderWrite {
                            item: *eid,
                            provider: *p,
                            value: v.clone(),
                        });
                    }
                }
            }
        }
    }
    // Titles: Jellyfin names what the engine could not (TheTVDB names, German titles).
    let mut title_seen: std::collections::HashSet<Id> = std::collections::HashSet::new();
    for it in &jf.items {
        let Some((eid, _)) = m.map.get(&it.id) else {
            continue;
        };
        let Some(e) = engine.get(eid) else { continue };
        let name = it.name.trim();
        if name.is_empty()
            || name == e.title
            || swiftly_naming::is_generic_episode_title(name)
            || !title_seen.insert(*eid)
        {
            continue;
        }
        let take = match it.kind {
            SrcKind::Episode => swiftly_naming::is_generic_episode_title(&e.title),
            SrcKind::Series => {
                !it.providers.is_empty()
                    && !ix
                        .providers
                        .get(eid)
                        .is_some_and(|p| p.iter().any(|(k, _)| *k == Provider::Tmdb))
            }
            _ => false,
        };
        if take {
            plan.report.changes.titles_set += 1;
            plan.titles.push((*eid, name.to_owned()));
        }
    }
    for (eid, ms) in earliest {
        let Some(e) = engine.get(&eid) else { continue };
        if e.added_at == ms && e.pinned {
            plan.report.changes.added_at_unchanged += 1;
        } else {
            plan.report.changes.added_at_set += 1;
            plan.added_at.push((eid, ms));
        }
    }

    // Watch data, folded per (user, engine key). Music (artists, albums, tracks) is keyed the same way.
    let music_keys = crate::music::match_music(jf, ix, &opts.path_maps);
    // For the report only: artists of the old server, and the favourite ones without an entry here
    // (only a guest on songs). A name the engine has more than once is not missing.
    let artists: HashMap<Id, &str> = jf
        .music
        .iter()
        .filter(|a| a.kind == MusicKind::Artist)
        .map(|a| (a.id, a.name.trim()))
        .collect();
    let mut lost_artists: BTreeMap<String, &str> = BTreeMap::new();
    let dr: &mut DataReport = &mut plan.report.data;
    dr.skipped = jf.skipped_data_rows;
    let mut folded: BTreeMap<(usize, String), (Rec, bool, bool)> = BTreeMap::new();
    let summaries: HashSet<Id> = jf
        .items
        .iter()
        .filter(|i| matches!(i.kind, SrcKind::Series | SrcKind::Season))
        .map(|i| i.id)
        .chain(
            jf.music
                .iter()
                .filter(|m| m.kind != MusicKind::Track)
                .map(|m| m.id),
        )
        .collect();
    for d in jf.data.iter().chain(&jf.music_data) {
        let own;
        let d = if summaries.contains(&d.item) {
            match without_played(d) {
                Some(x) => {
                    own = x;
                    &own
                }
                None => continue,
            }
        } else {
            d
        };
        dr.rows_read += 1;
        dr.played += u64::from(d.played);
        dr.resume += u64::from(d.position_ms > 0);
        dr.favourites += u64::from(d.favourite);
        let Some(&u) = user_idx.get(&d.user) else {
            dr.dropped += 1;
            continue;
        };
        let (key, parked) = if let Some(k) = music_keys.get(&d.item) {
            (k.clone(), false)
        } else {
            let Some(it) = by_id.get(&d.item) else {
                if d.favourite
                    && let Some(name) = artists.get(&d.item)
                {
                    lost_artists.entry(artist_key(name)).or_insert(name);
                }
                dr.dropped += 1;
                continue;
            };
            match m.map.get(&d.item).and_then(|(e, _)| engine.get(e)) {
                Some(e) => (e.content_key.clone(), false),
                None => match parked_key(it, &by_id, jf) {
                    Some(k) => (k, true),
                    None => {
                        dr.dropped += 1;
                        continue;
                    }
                },
            }
        };
        let rec = Rec::from(d);
        // Since when the title is known from there: a later play never came along before.
        let known = redirects.get(&d.item).map(|(_, at)| *at);
        let offered = plan.users[u].alias.is_none()
            && known.is_some_and(|at| rec.last_played.is_none_or(|t| t < at));
        folded
            .entry((u, key))
            .and_modify(|(r, _, o)| {
                *r = combine(r, &rec);
                *o &= offered;
            })
            .or_insert((rec, parked, offered));
    }
    for ((u, key), (rec, parked, offered)) in folded {
        dr.rows_usable += 1;
        dr.parked += u64::from(parked);
        let existing = plan.users[u]
            .existing
            .and_then(|id| existing_data.get(&id))
            .and_then(|m| m.get(&key));
        let (after, exists) = match existing {
            Some(e) => (merged(e, &rec, offered), true),
            None => (rec.clone(), false),
        };
        if let Some(e) = existing
            && Rec::from(e) == after
        {
            dr.unchanged += 1;
            continue;
        }
        if exists {
            dr.updated += 1;
        } else {
            dr.created += 1;
        }
        plan.data.push(DataWrite {
            user: u,
            data: UserItemData {
                user_id: plan.users[u].existing.unwrap_or_default(),
                content_key: key,
                played: after.played,
                play_count: after.play_count,
                position_ms: after.position_ms,
                position_file: None,
                is_favorite: after.favourite,
                favorited_at: None,
                rating: after.rating,
                last_played_at: after.last_played,
                updated_at: 0,
            },
            there: rec,
            offered,
        });
    }
    collections(
        jf,
        ix,
        &m,
        &access,
        &mut people,
        &mut stock,
        &mut marks,
        &mut plan,
    );
    // Whoever stays out because of a tag the title has already relies on it: with the lock it is
    // written again, another job may have taken it away since.
    for w in marks.values_mut().filter(|w| !w.tags.is_empty()) {
        if let Some(i) = stock.items.get(&w.item) {
            w.tags.clone_from(&i.tags);
        }
    }
    let doubt = doubt.settle(&people, &mut stock, &mut marks);
    plan.settings.extend(doubt.map(|v| (DOUBT, v)));
    plan.settings
        .extend(access.remember(&seen).map(|v| (SEEN, v)));
    settle_rights(&mut plan, jf, people, engine_users, aliases);
    plan.report.changes.marks_set = u32::try_from(marks.len()).unwrap_or(u32::MAX);
    plan.marks = marks.into_values().collect();
    crate::playlists::plan_playlists(jf, ix, &m, &user_idx, &opts.path_maps, &mut plan);
    for g in ix.music.iter().filter(|g| g.kind == MusicKind::Artist) {
        lost_artists.remove(&artist_key(&g.title));
    }
    for name in lost_artists.values() {
        plan.report.without_titles("artist", name);
    }
    plan.report.notes.extend(jf.notes.iter().cloned());
    if plan.report.users.reset_required > 0 {
        let names = plan.report.users.reset_names.join(", ");
        plan.report.users.old_password = jf.answers_sign_in;
        plan.report.notes.push(if jf.answers_sign_in {
            format!(
                "{names}: the old password works here once the old server has confirmed it, so let it run until everybody has signed in. Without it they need an invite link."
            )
        } else {
            format!(
                "No password came along for {names}. Nobody signs in as them until they set one: give them an invite link."
            )
        });
    }
    plan
}

/// Artists of one key are one name in the report; a name of signs only ("!!!") stands for itself.
fn artist_key(name: &str) -> String {
    let key = norm_name(name);
    if key.is_empty() {
        name.trim().to_owned()
    } else {
        key
    }
}

/// Says which limits of the old server an account that stays as it is does not have.
fn lacks(notes: &mut Vec<crate::report::AccessNote>, user: &str, limits: Vec<&'static str>) {
    let said = |n: &&mut crate::report::AccessNote| n.user == user && n.reason == "existing";
    if let Some(n) = notes.iter_mut().find(said) {
        n.limits.extend(limits);
        return;
    }
    notes.push(crate::report::AccessNote {
        user: user.to_owned(),
        library: String::new(),
        reason: "existing",
        here: None,
        right: "watch",
        limits,
        count: 0,
        titles: Vec::new(),
    });
}

/// The rights as they came out in the end, for new accounts and for those that are still ours.
fn settle_rights(
    plan: &mut Plan,
    jf: &SrcDb,
    people: Vec<Person<'_>>,
    engine_users: &[engine_domain::User],
    aliases: &HashMap<Id, Id>,
) {
    for (u, person) in plan.users.iter_mut().zip(people) {
        if let Some(n) = &mut u.new {
            n.config[GIVEN] = given(&person.here);
            n.config[GIVEN_BY] = given_by(jf, person.src);
            crate::habits::fill(&mut n.config, jf.habits.get(&person.src.id));
            n.policy = person.here;
            continue;
        }
        let Some(e) = engine_users.iter().find(|e| Some(e.id) == u.existing) else {
            continue;
        };
        let mut config = e.config.clone();
        crate::habits::fill(&mut config, jf.habits.get(&person.src.id));
        if person.ours {
            config[GIVEN] = given(&person.here);
            config[GIVEN_BY] = given_by(jf, person.src);
        } else if let Some(id) = only_id(e, aliases).filter(|_| is_given(e))
            && config.get(GIVEN_BY).is_none()
        {
            // An account of an older version, and from now on it has a second old id: the first one
            // gave it its rights.
            config[GIVEN_BY] = serde_json::json!({ "server": null, "user": id.to_string() });
        }
        plan.report.users.rights_updated += u32::from(person.here != e.policy);
        if person.here != e.policy || config != e.config {
            u.rights = Some((person.here, config));
        }
    }
}

/// Collections by content: a source collection becomes an engine collection of the same name holding
/// the engine items its members matched. Nothing is created without a matched member. Members already
/// in place are not counted again, so a second run changes nothing.
#[allow(clippy::too_many_arguments)]
fn collections(
    jf: &SrcDb,
    ix: &EIndex,
    m: &matcher::Matches,
    access: &Access,
    people: &mut [Person<'_>],
    stock: &mut Stock,
    marks: &mut rights::Writes,
    plan: &mut Plan,
) {
    let lib_of: HashMap<Id, Id> = ix.items.iter().map(|i| (i.id, i.library)).collect();
    // What a collection holds without showing it (`titles_among` in engine-core).
    let parts: HashSet<Id> = ix
        .items
        .iter()
        .filter(|i| matches!(i.kind.as_str(), "season" | "episode"))
        .map(|i| i.id)
        .collect();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    // Accounts that see a group here which the old server hid from them.
    let mut open_groups: BTreeSet<String> = BTreeSet::new();
    for col in &jf.collections {
        let name = col.name.trim();
        if !seen.insert(name.to_lowercase()) {
            continue;
        }
        // Several of one name are one here, with the titles of all.
        let same: Vec<_> = jf
            .collections
            .iter()
            .filter(|c| c.name.trim().to_lowercase() == name.to_lowercase())
            .collect();
        let cr = &mut plan.report.collections;
        cr.in_source += u32::try_from(same.len()).unwrap_or(u32::MAX);
        let mut members: Vec<Id> = Vec::new();
        for src in same.iter().flat_map(|c| &c.members) {
            match m.map.get(src) {
                Some((eid, _)) => {
                    if !members.contains(eid) {
                        members.push(*eid);
                    }
                }
                None => cr.members_unmatched += 1,
            }
        }
        // Its own rating or tags may have hidden the group.
        let hidden: Vec<bool> = people
            .iter()
            .map(|p| same.iter().any(|c| access.hides_collection(jf, p, c)))
            .collect();
        // Every collection here of that name, also when none of its titles was listed this time or
        // its library is closed to them: another import may open that.
        let named = ix
            .collections
            .iter()
            .filter(|k| k.title_lc == name.to_lowercase());
        let named: BTreeSet<Id> = named.map(|k| k.id).collect();
        for (p, _) in people.iter_mut().zip(&hidden).filter(|(_, no)| **no) {
            if p.ours {
                access.hold(p, named.clone(), stock, marks, None);
            } else if named.iter().any(|k| stock.shows(&p.here, *k)) {
                open_groups.insert(p.src.name.clone());
            }
        }
        let Some(library) = members.iter().find_map(|e| lib_of.get(e).copied()) else {
            cr.skipped_empty += 1;
            if jf.unsure_collections || same.iter().any(|c| !c.members.is_empty()) {
                plan.report.without_titles("collection", name);
            }
            continue;
        };
        let existing = ix
            .collections
            .iter()
            .find(|k| k.library == library && k.title_lc == name.to_lowercase());
        let missing: Vec<Id> = members
            .iter()
            .copied()
            .filter(|e| existing.is_none_or(|k| !k.members.contains(e)))
            .collect();
        if existing.is_some() {
            cr.existing += 1;
        } else {
            cr.created += 1;
        }
        // Only for the report: they are in it like the others.
        let unseen = members.iter().filter(|e| parts.contains(*e)).count();
        if unseen > 0 && cr.not_shown.len() < 200 {
            cr.not_shown.push(NotShown {
                name: name.to_owned(),
                count: u32::try_from(unseen).unwrap_or(u32::MAX),
            });
        }
        cr.members_added += u32::try_from(missing.len()).unwrap_or(u32::MAX);
        // A new one has the tags somebody has a rule about, and its rating as long as that takes it
        // from nobody who saw it.
        let ruled = |t: &&String| {
            let rules = |p: &Person<'_>| {
                let own = p.there.blocked_tags.iter().chain(&p.there.allowed_tags);
                own.into_iter()
                    .any(|r| r.trim().to_lowercase() == t.trim().to_lowercase())
            };
            people.iter().any(rules)
        };
        let marked = same.iter().flat_map(|c| &c.mark.tags).filter(ruled);
        let mut tags: Vec<String> = marked.cloned().collect();
        let texts = same.iter().filter_map(|c| c.mark.rating.as_deref());
        let rating = texts
            .filter(|r| engine_domain::rating_age(r).is_some())
            .max_by_key(|r| engine_domain::rating_age(r))
            .filter(|r| {
                let mut saw = people.iter().zip(&hidden).filter(|(p, no)| p.ours && !**no);
                saw.all(|(p, _)| p.here.allows_external_title(ItemKind::Collection, Some(r)))
            });
        if existing.is_none() {
            let kind = ItemKind::Collection;
            for (p, _) in people.iter_mut().zip(&hidden).filter(|(_, no)| **no) {
                if p.ours {
                    tags.push(p.hold_tag());
                } else if p.here.can_see_library(library)
                    && p.here.allows_external_title(kind, rating)
                    && p.here.tags_allow(&tags)
                {
                    open_groups.insert(p.src.name.clone());
                }
            }
        }
        if existing.is_none() || !missing.is_empty() {
            plan.collections.push(CollectionWrite {
                name: name.to_owned(),
                library,
                existing: existing.map(|k| k.id),
                members: missing,
                tags,
                rating: rating.map(str::to_owned),
            });
        }
    }
    for user in open_groups {
        if people
            .iter()
            .any(|p| p.src.name == user && p.here.is_administrator)
        {
            continue;
        }
        lacks(
            &mut plan.report.users.library_access,
            &user,
            vec!["collections"],
        );
    }
}
