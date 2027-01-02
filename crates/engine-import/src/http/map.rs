//! Turns the JSON of the Jellyfin and Emby HTTP APIs into the source-neutral rows. Pure functions,
//! no network. Both servers answer with the same field names; only Emby's numeric item ids differ.

use std::collections::HashMap;

use engine_domain::{ItemKind, Provider, UnratedItem};
use serde_json::Value;
use swiftly_proto::Id;

use super::Flavor;
use crate::jellyfin::provider_of;
use crate::source::{
    MusicKind, SrcData, SrcDb, SrcExcluded, SrcFile, SrcItem, SrcKind, SrcLibrary, SrcMark,
    SrcMusic, SrcRights, SrcSchedule, SrcUser, file_kind, group_of, knows_unrated, library_kind,
};
use crate::time::parse_ms;

/// A source id as an engine [`Id`]: Jellyfin ids and Emby user ids are GUIDs and are kept as they are;
/// Emby's numeric item ids are hashed, so the same Emby id always gives the same [`Id`].
pub fn id_of(flavor: Flavor, text: &str) -> Option<Id> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(id) = Id::from_hex(t) {
        return Some(id);
    }
    let h = blake3::hash(format!("{}-id:{t}", flavor.label()).as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&h.as_bytes()[..16]);
    Some(Id::from_bytes(b))
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn i(v: &Value, k: &str) -> Option<i64> {
    v.get(k).and_then(Value::as_i64)
}

fn b(v: &Value, k: &str) -> Option<bool> {
    v.get(k).and_then(Value::as_bool)
}

pub fn kind_of(t: &str) -> Option<SrcKind> {
    match t {
        "Movie" => Some(SrcKind::Movie),
        "Series" => Some(SrcKind::Series),
        "Season" => Some(SrcKind::Season),
        "Episode" => Some(SrcKind::Episode),
        _ => None,
    }
}

/// The ids and names of the libraries (`/Library/MediaFolders`).
pub fn folders(flavor: Flavor, page: &Value) -> Vec<(Id, String)> {
    items_of(page)
        .iter()
        .filter_map(|f| Some((id_of(flavor, s(f, "Id")?)?, s(f, "Name")?.to_owned())))
        .collect()
}

/// The libraries as they are set up (`/Library/VirtualFolders`): kinds, folders and options.
pub fn libraries(flavor: Flavor, v: &Value) -> Vec<SrcLibrary> {
    v.as_array()
        .map_or_else(|| items_of(v), Vec::as_slice)
        .iter()
        .filter_map(|f| {
            // Emby has named this field `Id` and `Guid` too.
            let id = ["ItemId", "Id", "Guid"]
                .iter()
                .find_map(|k| s(f, k).and_then(|t| id_of(flavor, t)))?;
            let mut l = SrcLibrary {
                id,
                name: s(f, "Name")?.to_owned(),
                kind: library_kind(s(f, "CollectionType"))?,
                roots: strings(f, "Locations"),
                language: None,
                country: None,
                enabled: true,
                options: Default::default(),
                settings_known: false,
            };
            if let Some(o) = f.get("LibraryOptions") {
                crate::library_options::apply_json(&mut l, o);
            }
            Some(l)
        })
        .collect()
}

pub fn items_of(page: &Value) -> &[Value] {
    page.get("Items")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// One user of `/Users`. The server never gives out password hashes, so `password` stays empty.
/// The permission numbers are the ones `plan.rs` reads (Jellyfin's `PermissionKind`).
pub fn user(flavor: Flavor, u: &Value) -> Option<SrcUser> {
    let id = id_of(flavor, s(u, "Id")?)?;
    let name = s(u, "Name")?.to_owned();
    let pol = u.get("Policy").unwrap_or(&Value::Null);
    let mut rights = rights_of(flavor, pol);
    rights.unknown = !is_clear(pol);
    let mut perms: HashMap<i64, bool> = HashMap::new();
    for (k, n) in [
        ("IsAdministrator", 0),
        ("IsHidden", 1),
        ("IsDisabled", 2),
        ("EnableRemoteAccess", 4),
        ("EnableLiveTvManagement", 5),
        ("EnableLiveTvAccess", 6),
        ("EnableMediaPlayback", 7),
        ("EnableVideoPlaybackTranscoding", 9),
        ("EnableContentDownloading", 11),
        ("EnableAllFolders", 16),
    ] {
        if let Some(v) = b(pol, k) {
            perms.insert(n, v);
        }
    }
    let ids = |key: &str| -> Vec<Id> {
        pol.get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|t| id_of(flavor, t))
            .collect()
    };
    // `null` is "no limit" (`UserPolicy.MaxParentalRating` is an `int?`); 0 is the strictest one.
    let max_rating = i(pol, "MaxParentalRating").filter(|n| *n >= 0);
    let block_unrated = pol
        .get("BlockUnratedItems")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let remote_bitrate_limit = i(pol, "RemoteClientBitrateLimit").filter(|n| *n > 0);
    Some(SrcUser {
        id,
        name,
        password: None,
        max_rating,
        rating_label: (flavor == Flavor::Emby)
            .then(|| max_rating.map(|n| crate::scale::emby_limit(n).to_owned()))
            .flatten(),
        block_unrated,
        unrated_by_list: true,
        remote_bitrate_limit,
        perms,
        folders: ids("EnabledFolders"),
        blocked_folders: ids("BlockedMediaFolders"),
        has_avatar: s(u, "PrimaryImageTag").is_some_and(|t| !t.is_empty()),
        avatar_path: None,
        rights,
    })
}

/// Every limit a `Policy` can hold was understood. What all servers always write has to be there
/// (seen on 10.7 to 10.11 and Emby 4.8 and 4.10); the rest may be missing, but not be anything else
/// than expected.
fn is_clear(pol: &Value) -> bool {
    let list = |k: &str| match pol.get(k) {
        None => true,
        Some(Value::Array(a)) => a.iter().all(Value::is_string),
        Some(_) => false,
    };
    let is = |k: &str, f: fn(&Value) -> bool| pol.get(k).is_none_or(|v| v.is_null() || f(v));
    let there = [
        "EnableAllFolders",
        "EnabledFolders",
        "BlockUnratedItems",
        "BlockedTags",
        "AccessSchedules",
    ];
    let lists = [
        "EnabledFolders",
        "BlockUnratedItems",
        "BlockedTags",
        "AllowedTags",
        "IncludeTags",
        "BlockedMediaFolders",
        "ExcludedSubFolders",
        "EnabledDevices",
        "EnableContentDeletionFromFolders",
    ];
    let switches = [
        "EnableAllFolders",
        "IsAdministrator",
        "IsDisabled",
        "EnableRemoteAccess",
        "EnableLiveTvManagement",
        "EnableLiveTvAccess",
        "EnableMediaPlayback",
        "EnableVideoPlaybackTranscoding",
        "EnableContentDownloading",
        "EnableContentDeletion",
        "EnableAllDevices",
        "IsTagBlockingModeInclusive",
        "AllowTagOrRating",
    ];
    // `null` or missing is "no limit"; Jellyfin's number is a whole one.
    let limit = |v: &Value| v.as_i64().is_some_and(|n| n >= 0);
    let hours = |v: &Value| {
        let hour = |k: &str| {
            let h = v.get(k).and_then(Value::as_f64);
            h.is_some_and(|h| (0.0..=24.0).contains(&h))
        };
        let day = s(v, "DayOfWeek").and_then(engine_domain::ScheduleDay::from_name);
        day.is_some() && hour("StartHour") && hour("EndHour")
    };
    there
        .iter()
        .all(|k| pol.get(*k).is_some_and(|v| !v.is_null()))
        && lists.iter().all(|k| list(k))
        && switches.iter().all(|k| is(k, Value::is_boolean))
        && is("MaxParentalRating", limit)
        && is("MaxParentalSubRating", limit)
        && strings(pol, "BlockUnratedItems")
            .iter()
            .all(|t| knows_unrated(t))
        && pol
            .get("AccessSchedules")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().all(hours))
}

/// What is written on a locked title.
pub(super) fn own(v: &Value) -> Option<(Id, engine_domain::MetaPatch)> {
    let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let studios = v.get("Studios").and_then(Value::as_array);
    let w = crate::own::Written {
        sort: text("ForcedSortName"),
        name: text("Name"),
        overview: text("Overview"),
        genres: strings(v, "Genres"),
        studios: studios
            .into_iter()
            .flatten()
            .filter_map(|s| Some(s.get("Name")?.as_str()?.to_owned()))
            .collect(),
        tags: strings(v, "Tags"),
        rating: text("OfficialRating"),
    };
    Some((
        id_of(Flavor::Jellyfin, v.get("Id")?.as_str()?)?,
        w.patch(|_| true)?,
    ))
}

fn strings(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Older servers write the names of blocked libraries instead of their ids.
pub fn blocked_by_name(u: &Value, folders: &HashMap<Id, String>) -> Vec<Id> {
    let names = strings(
        u.get("Policy").unwrap_or(&Value::Null),
        "BlockedMediaFolders",
    );
    folders
        .iter()
        .filter(|(_, n)| names.contains(n))
        .map(|(id, _)| *id)
        .collect()
}

/// Tags, schedules, devices, session and lockout limits and deletion rights of a `Policy` object.
fn rights_of(flavor: Flavor, pol: &Value) -> SrcRights {
    let schedules = pol
        .get("AccessSchedules")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    Some(SrcSchedule {
                        day: s(e, "DayOfWeek")?.to_owned(),
                        start_hour: e.get("StartHour")?.as_f64()?,
                        end_hour: e.get("EndHour")?.as_f64()?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    // Emby can turn its list around: then only titles with one of the tags are shown.
    let (mut blocked_tags, mut allowed_tags) =
        (strings(pol, "BlockedTags"), strings(pol, "AllowedTags"));
    if b(pol, "IsTagBlockingModeInclusive") == Some(true) {
        allowed_tags.append(&mut blocked_tags);
    }
    allowed_tags.extend(strings(pol, "IncludeTags"));
    SrcRights {
        blocked_tags,
        allowed_tags,
        schedules,
        enable_all_devices: b(pol, "EnableAllDevices"),
        enabled_devices: strings(pol, "EnabledDevices"),
        max_active_sessions: i(pol, "MaxActiveSessions"),
        login_attempts_before_lockout: i(pol, "LoginAttemptsBeforeLockout"),
        sync_play_access: pol
            .get("SyncPlayAccess")
            .and_then(Value::as_str)
            .and_then(engine_domain::SyncPlayAccess::from_name),
        enable_content_deletion: b(pol, "EnableContentDeletion"),
        max_sub_rating: i(pol, "MaxParentalSubRating"),
        deletion_folders: strings(pol, "EnableContentDeletionFromFolders")
            .iter()
            .filter_map(|t| id_of(flavor, t))
            .collect(),
        ..SrcRights::default()
    }
}

/// The folders Emby hides from a person inside a library (`ExcludedSubFolders`: library and folder id
/// with `_` between). Where they are only `Library/SelectableMediaFolders` says.
pub fn excluded(flavor: Flavor, u: &Value, selectable: Option<&Value>) -> Vec<SrcExcluded> {
    let list = strings(
        u.get("Policy").unwrap_or(&Value::Null),
        "ExcludedSubFolders",
    );
    let libs = selectable.map_or(&[][..], |v| {
        v.as_array().map_or_else(|| items_of(v), Vec::as_slice)
    });
    list.iter()
        .filter(|t| !t.trim().is_empty())
        .map(|t| {
            let (lib, folder) = t.rsplit_once('_').unwrap_or((t.as_str(), ""));
            let is = |v: &Value, id: &str| {
                let ids = ["Id", "Guid"].iter().filter_map(|k| s(v, k));
                ids.map(|i| id_of(flavor, i))
                    .any(|i| i == id_of(flavor, id))
            };
            let known = libs.iter().find(|l| is(l, lib));
            let subs = known.and_then(|l| l.get("SubFolders")?.as_array());
            let sub = subs.and_then(|l| l.iter().find(|f| is(f, folder)));
            SrcExcluded {
                library: known
                    .and_then(|l| s(l, "Id"))
                    .map_or_else(|| id_of(flavor, lib), |i| id_of(flavor, i)),
                path: sub
                    .and_then(|f| s(f, "Path"))
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned),
            }
        })
        .collect()
}

/// Rating and tags of a listed row; the server does not give the score it made of the rating.
pub fn mark(v: &Value) -> SrcMark {
    let text = |k: &str| s(v, k).map(str::to_owned);
    let mut m = SrcMark::new(text("CustomRating"), text("OfficialRating"), None);
    let tags = strings(v, "Tags");
    m.tag(tags.iter().map(String::as_str));
    // Emby names them as objects.
    let items = v.get("TagItems").and_then(Value::as_array);
    m.tag(items.into_iter().flatten().filter_map(|t| s(t, "Name")));
    m
}

/// A listed row of a kind the import does not bring over.
pub fn file(flavor: Flavor, v: &Value, top_parent: Id) -> Option<SrcFile> {
    Some(SrcFile {
        id: s(v, "Id").and_then(|t| id_of(flavor, t)),
        path: s(v, "Path").filter(|p| !p.is_empty())?.to_owned(),
        kind: file_kind(s(v, "Type")?)?,
        group: group_of(s(v, "Type")?),
        top_parent: Some(top_parent),
        parent: s(v, "ParentId").and_then(|t| id_of(flavor, t)),
        of: None,
        mark: mark(v),
    })
}

pub fn item_group(v: &Value) -> UnratedItem {
    group_of(s(v, "Type").unwrap_or_default())
}

/// The other files of a title: a list names only the first one as its `Path`.
pub fn versions(flavor: Flavor, v: &Value, item: &SrcItem, group: UnratedItem) -> Vec<SrcFile> {
    let all = v.get("MediaSources").and_then(Value::as_array);
    let path = |m: &Value| s(m, "Path").filter(|p| !p.is_empty()).map(str::to_owned);
    let mut out: Vec<SrcFile> = Vec::new();
    for p in all.into_iter().flatten().filter_map(path) {
        if item.path.as_ref() == Some(&p) || out.iter().any(|f| f.path == p) {
            continue;
        }
        out.push(SrcFile {
            id: None,
            path: p,
            kind: s(v, "Type").and_then(file_kind).unwrap_or(ItemKind::Video),
            group,
            top_parent: item.top_parent,
            parent: s(v, "ParentId").and_then(|t| id_of(flavor, t)),
            of: Some(item.id),
            mark: SrcMark::default(),
        });
    }
    out
}

/// The tags of a library (`within` is `None`) or of a folder or album in it.
pub fn folder(flavor: Flavor, v: &Value, within: Option<Id>, db: &mut SrcDb) {
    let Some(id) = s(v, "Id").and_then(|t| id_of(flavor, t)) else {
        return;
    };
    let ty = if within.is_none() {
        "CollectionFolder"
    } else {
        s(v, "Type").unwrap_or_default()
    };
    let path = s(v, "Path").filter(|p| !p.is_empty());
    db.folder_row(ty, id, within, path, &mark(v).tags);
}

/// A music track from a playlist row (`Type` Audio) with what is needed to find it again.
pub fn track(id: Id, v: &Value) -> Option<crate::source::SrcTrack> {
    (s(v, "Type")? == "Audio").then(|| crate::source::SrcTrack {
        id,
        title: s(v, "Name").unwrap_or_default().to_owned(),
        album: s(v, "Album")
            .filter(|a| !a.trim().is_empty())
            .map(str::to_owned),
        path: s(v, "Path").filter(|p| !p.is_empty()).map(str::to_owned),
    })
}

/// An artist, album or track of the music libraries (`Type` `MusicArtist`, `MusicAlbum`, `Audio`).
pub fn music(flavor: Flavor, v: &Value) -> Option<SrcMusic> {
    let kind = match s(v, "Type")? {
        "MusicArtist" => MusicKind::Artist,
        "MusicAlbum" => MusicKind::Album,
        "Audio" => MusicKind::Track,
        _ => return None,
    };
    // `AlbumArtist` is the text; Emby also lists `AlbumArtists: [{Name}]`.
    let artist = s(v, "AlbumArtist")
        .and_then(crate::music::first_artist)
        .or_else(|| {
            v.get("AlbumArtists")?
                .as_array()?
                .iter()
                .find_map(|a| s(a, "Name").and_then(crate::music::first_artist))
        });
    Some(SrcMusic {
        id: id_of(flavor, s(v, "Id")?)?,
        kind,
        name: s(v, "Name").unwrap_or_default().to_owned(),
        path: s(v, "Path").filter(|p| !p.is_empty()).map(str::to_owned),
        album: s(v, "Album")
            .filter(|a| !a.trim().is_empty())
            .map(str::to_owned),
        artist,
    })
}

/// One movie, series, season or episode. `top_parent` is the library the page was asked under.
pub fn item(flavor: Flavor, v: &Value, top_parent: Id) -> Option<SrcItem> {
    let kind = kind_of(s(v, "Type")?)?;
    let id = id_of(flavor, s(v, "Id")?)?;
    let mut providers: Vec<(Provider, String)> = Vec::new();
    if let Some(m) = v.get("ProviderIds").and_then(Value::as_object) {
        for (k, val) in m {
            if let (Some(p), Some(t)) = (provider_of(k), val.as_str()) {
                let t = t.trim();
                if !t.is_empty() {
                    providers.push((p, t.to_owned()));
                }
            }
        }
        providers.sort_by_key(|(p, _)| format!("{p:?}"));
    }
    let ref_id = |k: &str| s(v, k).and_then(|t| id_of(flavor, t));
    Some(SrcItem {
        id,
        kind,
        name: s(v, "Name").unwrap_or_default().to_owned(),
        year: i(v, "ProductionYear").and_then(|y| i32::try_from(y).ok()),
        path: s(v, "Path").filter(|p| !p.is_empty()).map(str::to_owned),
        created_ms: s(v, "DateCreated").and_then(parse_ms),
        index: i(v, "IndexNumber").and_then(|n| i32::try_from(n).ok()),
        parent_index: i(v, "ParentIndexNumber").and_then(|n| i32::try_from(n).ok()),
        series_id: ref_id("SeriesId"),
        parent_id: ref_id("ParentId"),
        top_parent: Some(top_parent),
        providers,
    })
}

/// The `UserData` of one item for one user, or `None` when it carries nothing.
pub fn data(flavor: Flavor, user: Id, v: &Value) -> Option<SrcData> {
    let ud = v.get("UserData")?;
    let rec = SrcData {
        user,
        item: id_of(flavor, s(v, "Id")?)?,
        played: b(ud, "Played").unwrap_or(false),
        play_count: u32::try_from(i(ud, "PlayCount").unwrap_or(0).max(0)).unwrap_or(u32::MAX),
        // 100 ns ticks to milliseconds.
        position_ms: (i(ud, "PlaybackPositionTicks").unwrap_or(0) / 10_000).max(0),
        favourite: b(ud, "IsFavorite").unwrap_or(false),
        last_played_ms: s(ud, "LastPlayedDate").and_then(parse_ms),
        rating: ud.get("Rating").and_then(Value::as_f64),
    };
    (rec.played
        || rec.play_count > 0
        || rec.position_ms > 0
        || rec.favourite
        || rec.rating.is_some())
    .then_some(rec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rights_of_a_policy_reach_the_engine_policy() {
        let u = json!({"Id":"0123456789abcdef0123456789abcdef","Name":"Kid","Policy":{
            "BlockedTags":["Horror"," horror ",""],"AllowedTags":["Family"],
            "AccessSchedules":[{"DayOfWeek":"Weekend","StartHour":8.0,"EndHour":20.5},
                {"DayOfWeek":"Nope","StartHour":1.0,"EndHour":2.0}],
            "EnableAllDevices":false,"EnabledDevices":["dev-1"],"MaxActiveSessions":2,
            "LoginAttemptsBeforeLockout":0,"SyncPlayAccess":"None","EnableContentDeletion":true,
            "EnableContentDeletionFromFolders":["fedcba9876543210fedcba9876543210"],
            "EnableRemoteAccess":false}});
        let k = user(Flavor::Jellyfin, &u).unwrap();
        let p = crate::plan::policy_of(&k);
        assert_eq!(p.blocked_tags, ["horror"]);
        assert_eq!(p.allowed_tags, ["family"]);
        assert_eq!(p.access_schedules.len(), 1);
        assert_eq!(p.access_schedules[0].start_minute, 480);
        assert_eq!(p.access_schedules[0].end_minute, 1230);
        assert!(!p.enable_all_devices);
        assert_eq!(p.enabled_devices, ["dev-1"]);
        assert_eq!(p.max_active_sessions, 2);
        assert_eq!(p.login_attempts_before_lockout, 3);
        assert_eq!(p.sync_play_access, engine_domain::SyncPlayAccess::None);
        assert!(p.enable_content_deletion);
        // Which library here that is, `libraries.rs` of the tests checks.
        assert_eq!(k.rights.deletion_folders.len(), 1);
        assert!(!p.enable_remote_access);
        // A policy without those fields keeps the engine defaults.
        let none = json!({"Id":"0123456789abcdef0123456789abcdef","Name":"A","Policy":{}});
        let k = user(Flavor::Jellyfin, &none).unwrap();
        let p = crate::plan::policy_of(&k);
        assert_eq!(p.max_active_sessions, 0);
        assert!(p.enable_all_devices && p.access_schedules.is_empty());
    }

    #[test]
    fn emby_numeric_ids_are_stable_and_distinct_per_server() {
        let a = id_of(Flavor::Emby, "12345").unwrap();
        assert_eq!(a, id_of(Flavor::Emby, "12345").unwrap());
        assert_ne!(a, id_of(Flavor::Emby, "12346").unwrap());
        assert_ne!(a, id_of(Flavor::Jellyfin, "12345").unwrap());
        let g = "0123456789abcdef0123456789abcdef";
        assert_eq!(id_of(Flavor::Emby, g), Id::from_hex(g).ok());
        assert!(id_of(Flavor::Emby, " ").is_none());
    }

    #[test]
    fn emby_policy_gives_an_age_label_library_guids_and_audio_tracks() {
        let u = json!({"Id":"0123456789abcdef0123456789abcdef","Name":"Kid","Policy":{"MaxParentalRating":5,
            "EnableAllFolders":false,"EnabledFolders":["fedcba9876543210fedcba9876543210"]}});
        let k = user(Flavor::Emby, &u).unwrap();
        assert_eq!(k.rating_label.as_deref(), Some("PG"));
        assert_eq!(k.perms.get(&16), Some(&false));
        assert_eq!(k.folders.len(), 1);
        // Jellyfin keeps its own reading of the score.
        assert!(user(Flavor::Jellyfin, &u).unwrap().rating_label.is_none());
        let none = json!({"Id":"0123456789abcdef0123456789abcdef","Name":"A","Policy":{"MaxParentalRating":null}});
        assert!(user(Flavor::Emby, &none).unwrap().rating_label.is_none());
        let strictest = json!({"Id":"0123456789abcdef0123456789abcdef","Name":"A","Policy":{"MaxParentalRating":0}});
        let k = user(Flavor::Emby, &strictest).unwrap();
        assert_eq!(
            (k.max_rating, k.rating_label.as_deref()),
            (Some(0), Some("G"))
        );
        let id = Id::from_bytes([3; 16]);
        let t = track(
            id,
            &json!({"Type":"Audio","Name":"One","Album":"Album","Path":"/m/a.mp3"}),
        )
        .unwrap();
        assert_eq!(
            (t.title.as_str(), t.album.as_deref(), t.path.as_deref()),
            ("One", Some("Album"), Some("/m/a.mp3"))
        );
        assert!(track(id, &json!({"Type":"Movie","Name":"x"})).is_none());
    }

    #[test]
    fn user_data_ticks_become_milliseconds_and_empty_rows_drop() {
        let u = Id::from_bytes([1; 16]);
        let v = json!({"Id":"0123456789abcdef0123456789abcdef","UserData":{"PlaybackPositionTicks":600000000i64,"PlayCount":0,"IsFavorite":false,"Played":false}});
        assert_eq!(data(Flavor::Jellyfin, u, &v).unwrap().position_ms, 60_000);
        let e = json!({"Id":"0123456789abcdef0123456789abcdef","UserData":{"PlaybackPositionTicks":0,"PlayCount":0,"IsFavorite":false,"Played":false}});
        assert!(data(Flavor::Jellyfin, u, &e).is_none());
    }
}
