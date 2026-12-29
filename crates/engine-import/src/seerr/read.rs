//! Reads everything an admin API key of Seerr shows into one snapshot ([`SeerrData`]). Read-only.
//! Field names follow Seerr's own entities (`server/entity/*`, `server/lib/settings`); a field a
//! version does not have is simply absent.

use engine_domain::Result;
use engine_domain::requests::{ArrKind, RequestKind};
use serde_json::Value;

use super::client::{Api, err};
use crate::time::parse_ms;

#[derive(Debug, Clone, Default)]
pub struct SUser {
    pub id: i64,
    /// Every name this person has in Seerr, for matching.
    pub names: Vec<String>,
    pub label: String,
    pub email: Option<String>,
    pub jellyfin_id: Option<String>,
    pub perm: u32,
    /// Their own limits: 0 = none, missing = the server's.
    pub movie_limit: Option<u32>,
    pub movie_days: Option<u32>,
    pub tv_limit: Option<u32>,
    pub tv_days: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct SSeason {
    pub number: u32,
    pub status: i64,
}

#[derive(Debug, Clone)]
pub struct SReq {
    pub id: i64,
    pub kind: RequestKind,
    pub status: i64,
    /// Status of the title itself (`media.status` / `media.status4k`).
    pub media_status: i64,
    pub tmdb: i64,
    pub tvdb: Option<i64>,
    pub is_4k: bool,
    pub user: i64,
    pub modified_by: Option<i64>,
    pub server_id: Option<i64>,
    pub profile_id: Option<i64>,
    pub root_folder: Option<String>,
    pub language_profile_id: Option<i64>,
    pub tags: Vec<i64>,
    pub seasons: Vec<SSeason>,
    pub created: i64,
    pub updated: i64,
}

#[derive(Debug, Clone)]
pub struct SArr {
    pub id: i64,
    pub kind: ArrKind,
    pub name: String,
    pub url: String,
    pub key: String,
    pub profile_id: Option<i64>,
    pub root_folder: Option<String>,
    pub is_4k: bool,
    pub is_default: bool,
    pub tags: Vec<i64>,
    pub series_type: Option<String>,
    pub minimum_availability: Option<String>,
    pub language_profile_id: Option<i64>,
    pub anime_profile_id: Option<i64>,
    pub anime_root_folder: Option<String>,
    pub anime_language_profile_id: Option<i64>,
    pub anime_tags: Vec<i64>,
    pub anime_series_type: Option<String>,
    pub monitor_new_seasons: bool,
    pub season_folder: bool,
    /// Seerr's `tagRequests`.
    pub tag_requests: bool,
}

#[derive(Debug, Clone)]
pub struct SBlock {
    pub id: i64,
    pub kind: RequestKind,
    pub tmdb: i64,
    pub title: Option<String>,
    pub user: Option<i64>,
    pub tags: Option<String>,
    pub created: i64,
}

#[derive(Debug, Clone)]
pub struct SComment {
    pub id: i64,
    pub user: i64,
    pub message: String,
    pub created: i64,
    pub updated: i64,
}

#[derive(Debug, Clone)]
pub struct SIssue {
    pub id: i64,
    pub issue_type: i64,
    pub status: i64,
    pub season: u32,
    pub episode: u32,
    pub kind: RequestKind,
    pub tmdb: i64,
    pub user: i64,
    pub modified_by: Option<i64>,
    pub comments: Vec<SComment>,
    pub created: i64,
    pub updated: i64,
}

/// Seerr's `defaultQuotas`: limit 0 or missing = no limit.
#[derive(Debug, Clone, Copy, Default)]
pub struct SQuota {
    pub movie_limit: Option<u32>,
    pub movie_days: Option<u32>,
    pub tv_limit: Option<u32>,
    pub tv_days: Option<u32>,
}

/// One of Seerr's override rules (`/overrideRule`): lists arrive as text ("1,2" or "ja|de").
#[derive(Debug, Clone, Default)]
pub struct SOverride {
    pub id: i64,
    pub users: Vec<i64>,
    pub genres: Vec<i64>,
    pub languages: Vec<String>,
    pub keywords: Vec<i64>,
    pub profile_id: Option<i64>,
    pub root_folder: Option<String>,
    pub tags: Vec<i64>,
    /// The rule belongs to one Radarr (movies) or Sonarr (shows) connection.
    pub radarr: Option<i64>,
    pub sonarr: Option<i64>,
}

/// One discover slider (`/settings/discover`), `kind` is Seerr's `DiscoverSliderType`.
#[derive(Debug, Clone)]
pub struct SSlider {
    pub kind: i64,
    pub title: Option<String>,
    pub data: Option<String>,
    pub enabled: bool,
    pub order: i64,
    /// One of Seerr's own rows (not one an admin added).
    pub built_in: bool,
}

/// Seerr's webhook agent. The address is a secret: never printed, sealed when stored.
#[derive(Clone)]
pub struct SWebhook {
    pub enabled: bool,
    pub types: u32,
    pub url: String,
    pub auth_header: bool,
}

impl std::fmt::Debug for SWebhook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SWebhook")
            .field("enabled", &self.enabled)
            .field("types", &self.types)
            .finish_non_exhaustive()
    }
}

/// A title on a Seerr user's (Plex) watchlist.
#[derive(Debug, Clone)]
pub struct SWatch {
    pub user: i64,
    pub kind: RequestKind,
    pub tmdb: i64,
    pub title: String,
}

#[derive(Debug, Clone, Default)]
pub struct SeerrData {
    pub overrides: Vec<SOverride>,
    pub sliders: Vec<SSlider>,
    pub webhook: Option<SWebhook>,
    /// Notification agents that are switched on and have no Swiftly twin (mail, Discord, ...).
    pub agents: Vec<String>,
    pub watch: Vec<SWatch>,
    /// Routes this Seerr version does not have (or would not show): named in the report.
    pub missing: Vec<String>,
    pub version: Option<String>,
    pub users: Vec<SUser>,
    pub requests: Vec<SReq>,
    pub arr: Vec<SArr>,
    pub blocks: Vec<SBlock>,
    pub issues: Vec<SIssue>,
    pub default_perm: Option<u32>,
    pub default_quota: Option<SQuota>,
    /// What could not be read (a route the version lacks, a setting without rights).
    pub gaps: Vec<String>,
    /// Lists that ended before the number Seerr gave.
    pub short: Vec<String>,
}

fn i(v: &Value, k: &str) -> Option<i64> {
    v.get(k).and_then(|x| {
        x.as_i64()
            .or_else(|| x.as_str().and_then(|s| s.trim().parse().ok()))
    })
}
fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}
fn b(v: &Value, k: &str, default: bool) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(default)
}
fn u(v: &Value, k: &str) -> Option<u32> {
    i(v, k).and_then(|n| u32::try_from(n).ok())
}
fn ints(v: &Value, k: &str) -> Vec<i64> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default()
}
fn ms(v: &Value, k: &str) -> i64 {
    s(v, k).and_then(|t| parse_ms(&t)).unwrap_or(0)
}
fn kind(t: &str) -> Option<RequestKind> {
    match t {
        "movie" => Some(RequestKind::Movie),
        "tv" => Some(RequestKind::Tv),
        _ => None,
    }
}
pub(super) fn limit(n: Option<u32>) -> Option<u32> {
    n.filter(|n| *n > 0)
}

pub(super) fn user_of(v: &Value) -> Option<SUser> {
    let id = i(v, "id")?;
    let mut names = Vec::new();
    for k in [
        "jellyfinUsername",
        "username",
        "plexUsername",
        "displayName",
    ] {
        if let Some(n) = s(v, k) {
            names.push(n);
        }
    }
    let email = s(v, "email");
    let label = s(v, "displayName")
        .or_else(|| names.first().cloned())
        .or_else(|| email.clone())
        .unwrap_or_else(|| format!("#{id}"));
    Some(SUser {
        id,
        names,
        label,
        email,
        jellyfin_id: s(v, "jellyfinUserId"),
        perm: u(v, "permissions").unwrap_or(0),
        movie_limit: u(v, "movieQuotaLimit"),
        movie_days: u(v, "movieQuotaDays"),
        tv_limit: u(v, "tvQuotaLimit"),
        tv_days: u(v, "tvQuotaDays"),
    })
}

fn request_of(v: &Value) -> Option<SReq> {
    let k = kind(v.get("type")?.as_str()?)?;
    let media = v.get("media")?;
    let is_4k = b(v, "is4k", false);
    Some(SReq {
        id: i(v, "id")?,
        kind: k,
        status: i(v, "status")?,
        media_status: i(media, if is_4k { "status4k" } else { "status" }).unwrap_or(1),
        tmdb: i(media, "tmdbId")?,
        tvdb: i(media, "tvdbId"),
        is_4k,
        user: v.get("requestedBy").and_then(|u| i(u, "id"))?,
        modified_by: v.get("modifiedBy").and_then(|u| i(u, "id")),
        server_id: i(v, "serverId"),
        profile_id: i(v, "profileId"),
        root_folder: s(v, "rootFolder"),
        language_profile_id: i(v, "languageProfileId"),
        tags: ints(v, "tags"),
        seasons: v
            .get("seasons")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        Some(SSeason {
                            number: u(x, "seasonNumber")?,
                            status: i(x, "status").unwrap_or(1),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
        created: ms(v, "createdAt"),
        updated: ms(v, "updatedAt"),
    })
}

fn arr_of(v: &Value, k: ArrKind) -> Option<SArr> {
    let host = s(v, "hostname")?;
    let ssl = b(v, "useSsl", false);
    let port = i(v, "port").unwrap_or(if ssl { 443 } else { 80 });
    let base = s(v, "baseUrl")
        .map(|b| format!("/{}", b.trim_matches('/')))
        .filter(|b| b != "/")
        .unwrap_or_default();
    Some(SArr {
        id: i(v, "id")?,
        kind: k,
        name: s(v, "name").unwrap_or_else(|| host.clone()),
        url: format!(
            "{}://{host}:{port}{base}",
            if ssl { "https" } else { "http" }
        ),
        key: s(v, "apiKey").unwrap_or_default(),
        profile_id: i(v, "activeProfileId"),
        root_folder: s(v, "activeDirectory"),
        is_4k: b(v, "is4k", false),
        is_default: b(v, "isDefault", false),
        tags: ints(v, "tags"),
        series_type: s(v, "seriesType"),
        minimum_availability: s(v, "minimumAvailability"),
        language_profile_id: i(v, "activeLanguageProfileId"),
        anime_profile_id: i(v, "activeAnimeProfileId"),
        anime_root_folder: s(v, "activeAnimeDirectory"),
        anime_language_profile_id: i(v, "activeAnimeLanguageProfileId"),
        anime_tags: ints(v, "animeTags"),
        anime_series_type: s(v, "animeSeriesType")
            .filter(|t| matches!(t.as_str(), "standard" | "anime" | "daily")),
        monitor_new_seasons: s(v, "monitorNewItems").is_none_or(|m| m != "none"),
        season_folder: b(v, "enableSeasonFolders", true),
        tag_requests: b(v, "tagRequests", false),
    })
}

fn issue_of(v: &Value) -> Option<SIssue> {
    let media = v.get("media")?;
    let comments = v
        .get("comments")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|c| {
                    Some(SComment {
                        id: i(c, "id")?,
                        user: c.get("user").and_then(|u| i(u, "id"))?,
                        message: s(c, "message")?,
                        created: ms(c, "createdAt"),
                        updated: ms(c, "updatedAt"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(SIssue {
        id: i(v, "id")?,
        issue_type: i(v, "issueType")?,
        status: i(v, "status").unwrap_or(1),
        season: u(v, "problemSeason").unwrap_or(0),
        episode: u(v, "problemEpisode").unwrap_or(0),
        kind: kind(&s(media, "mediaType")?)?,
        tmdb: i(media, "tmdbId")?,
        user: v.get("createdBy").and_then(|u| i(u, "id"))?,
        modified_by: v.get("modifiedBy").and_then(|u| i(u, "id")),
        comments,
        created: ms(v, "createdAt"),
        updated: ms(v, "updatedAt"),
    })
}

fn block_of(v: &Value) -> Option<SBlock> {
    Some(SBlock {
        id: i(v, "id")?,
        kind: kind(&s(v, "mediaType")?)?,
        tmdb: i(v, "tmdbId")?,
        title: s(v, "title"),
        user: v.get("user").and_then(|u| i(u, "id")),
        tags: s(v, "blocklistedTags"),
        created: ms(v, "createdAt"),
    })
}

/// Seerr lists a rule's values as text ("1,2", "ja|de") or, in newer versions, as arrays.
fn texts(v: &Value, k: &str) -> Vec<String> {
    match v.get(k) {
        Some(Value::String(t)) => t
            .split([',', '|', ';'])
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(str::to_owned)
            .collect(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|x| {
                x.as_str()
                    .map(str::to_owned)
                    .or_else(|| x.as_i64().map(|n| n.to_string()))
            })
            .collect(),
        Some(Value::Number(n)) => vec![n.to_string()],
        _ => Vec::new(),
    }
}

fn numbers(v: &Value, k: &str) -> Vec<i64> {
    texts(v, k)
        .iter()
        .filter_map(|t| t.parse::<i64>().ok())
        .collect()
}

fn override_of(v: &Value) -> Option<SOverride> {
    Some(SOverride {
        id: i(v, "id")?,
        users: numbers(v, "users"),
        genres: numbers(
            v,
            if v.get("genre").is_some() {
                "genre"
            } else {
                "genres"
            },
        ),
        languages: texts(v, "language"),
        keywords: numbers(v, "keywords"),
        profile_id: i(v, "profileId"),
        root_folder: s(v, "rootFolder"),
        tags: numbers(v, "tags"),
        radarr: i(v, "radarrServiceId"),
        sonarr: i(v, "sonarrServiceId"),
    })
}

fn slider_of(v: &Value) -> Option<SSlider> {
    Some(SSlider {
        kind: i(v, "type")?,
        title: s(v, "title"),
        data: s(v, "data").or_else(|| i(v, "data").map(|n| n.to_string())),
        enabled: b(v, "enabled", true),
        order: i(v, "order").unwrap_or(0),
        built_in: b(v, "isBuiltIn", false),
    })
}

/// Agents of Seerr's notification settings that Swiftly has no twin for.
const OTHER_AGENTS: [&str; 9] = [
    "email",
    "discord",
    "telegram",
    "slack",
    "pushover",
    "pushbullet",
    "gotify",
    "lunasea",
    "ntfy",
];

/// Optional parts: a route the version lacks, or one that fails, is named in `missing`, never fatal.
async fn read_extras(api: &Api, d: &mut SeerrData) {
    match api.get_opt("overrideRule", &[]).await {
        Ok(Some(Value::Array(a))) => d.overrides = a.iter().filter_map(override_of).collect(),
        _ => d.missing.push("overrideRule".into()),
    }
    d.overrides.sort_by_key(|o| o.id);
    match api.get_opt("settings/discover", &[]).await {
        Ok(Some(Value::Array(a))) => d.sliders = a.iter().filter_map(slider_of).collect(),
        _ => d.missing.push("settings/discover".into()),
    }
    d.sliders.sort_by_key(|x| x.order);
    match api.get_opt("settings/notifications/webhook", &[]).await {
        Ok(Some(w)) => {
            let opt = w.get("options").cloned().unwrap_or_default();
            if let Some(url) = s(&opt, "webhookUrl") {
                d.webhook = Some(SWebhook {
                    enabled: b(&w, "enabled", false),
                    types: u(&w, "types").unwrap_or(0),
                    url,
                    auth_header: s(&opt, "authHeader").is_some(),
                });
            }
        }
        _ => d.missing.push("settings/notifications/webhook".into()),
    }
    for agent in OTHER_AGENTS {
        if let Ok(Some(a)) = api
            .get_opt(&format!("settings/notifications/{agent}"), &[])
            .await
            && b(&a, "enabled", false)
        {
            d.agents.push(agent.to_owned());
        }
    }
    // The watchlist is Plex's: a Jellyfin-based Seerr answers empty or not at all.
    let ids: Vec<i64> = d.users.iter().map(|x| x.id).collect();
    let mut watch_ok = true;
    for uid in ids {
        for page in 1..=20u32 {
            let q = [("page", page.to_string())];
            let Ok(Some(w)) = api.get_opt(&format!("user/{uid}/watchlist"), &q).await else {
                watch_ok = false;
                break;
            };
            let rows = w
                .get("results")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for r in &rows {
                if let (Some(k), Some(t)) =
                    (s(r, "mediaType").and_then(|m| kind(&m)), i(r, "tmdbId"))
                {
                    d.watch.push(SWatch {
                        user: uid,
                        kind: k,
                        tmdb: t,
                        title: s(r, "title").unwrap_or_else(|| format!("TMDB {t}")),
                    });
                }
            }
            let pages = i(&w, "totalPages").unwrap_or(1);
            if rows.is_empty() || i64::from(page) >= pages {
                break;
            }
        }
    }
    if !watch_ok && d.watch.is_empty() {
        d.missing.push("watchlist".into());
    }
}

pub async fn read_all(api: &Api) -> Result<SeerrData> {
    let version = api
        .get_opt("status", &[])
        .await?
        .and_then(|v| s(&v, "version"));
    let mut d = SeerrData {
        version,
        ..SeerrData::default()
    };
    let mut rows = Vec::new();
    let found = api
        .pages("user", &[("sort", "created".into())], |v| {
            rows.push(v.clone())
        })
        .await?;
    if !found {
        return Err(err(
            "Seerr did not list its users: is this the address of a Seerr?",
        ));
    }
    for v in &rows {
        let Some(mut user) = user_of(v) else { continue };
        if v.get("permissions").is_none()
            && let Ok(Some(p)) = api
                .get_opt(&format!("user/{}/settings/permissions", user.id), &[])
                .await
        {
            user.perm = u(&p, "permissions").unwrap_or(0);
        }
        d.users.push(user);
    }
    match api.get_opt("settings/main", &[]).await {
        Ok(Some(m)) => {
            d.default_perm = u(&m, "defaultPermissions");
            if let Some(q) = m.get("defaultQuotas") {
                let part = |k: &str| {
                    let o = q.get(k).cloned().unwrap_or_default();
                    (limit(u(&o, "quotaLimit")), u(&o, "quotaDays"))
                };
                let (ml, md) = part("movie");
                let (tl, td) = part("tv");
                d.default_quota = Some(SQuota {
                    movie_limit: ml,
                    movie_days: md,
                    tv_limit: tl,
                    tv_days: td,
                });
            }
        }
        _ => d.gaps.push("settings".into()),
    }
    for (path, k) in [
        ("settings/radarr", ArrKind::Radarr),
        ("settings/sonarr", ArrKind::Sonarr),
    ] {
        match api.get_opt(path, &[]).await? {
            Some(Value::Array(a)) => d.arr.extend(a.iter().filter_map(|x| arr_of(x, k))),
            _ => d.gaps.push(path.into()),
        }
    }
    let mut rows = Vec::new();
    if !api
        .pages(
            "request",
            &[
                ("filter", "all".into()),
                ("sort", "added".into()),
                ("sortDirection", "asc".into()),
            ],
            |v| rows.push(v.clone()),
        )
        .await?
    {
        d.gaps.push("request".into());
    }
    d.requests = rows.iter().filter_map(request_of).collect();
    // Newer Seerr says `blocklist`, Jellyseerr and Overseerr `blacklist`.
    let mut rows = Vec::new();
    let mut ok = api
        .pages("blocklist", &[], |v| rows.push(v.clone()))
        .await?;
    if !ok {
        ok = api
            .pages("blacklist", &[], |v| rows.push(v.clone()))
            .await?;
    }
    if !ok {
        d.gaps.push("blocklist".into());
    }
    d.blocks = rows.iter().filter_map(block_of).collect();
    let mut rows = Vec::new();
    if !api
        .pages(
            "issue",
            &[("filter", "all".into()), ("sort", "added".into())],
            |v| rows.push(v.clone()),
        )
        .await?
    {
        d.gaps.push("issue".into());
    }
    d.issues = rows.iter().filter_map(issue_of).collect();
    read_extras(api, &mut d).await;
    d.short = api.short_lists();
    Ok(d)
}

/// What a TMDB title is called and how much of a show has aired.
#[derive(Debug, Clone, Default)]
pub struct Title {
    pub name: String,
    pub year: Option<i32>,
    pub poster: Option<String>,
    /// (season, episodes aired), as a request made here would note them.
    pub seasons: Vec<(u32, u32)>,
    pub anime: bool,
}

/// What a request made here goes by: TMDB's keyword 210024, or a Japanese animation.
fn is_anime(v: &Value) -> bool {
    let has = |k: &str, id: i64| {
        v.get(k)
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|x| i(x, "id") == Some(id)))
    };
    has("keywords", 210_024)
        || (has("genres", 16) && s(v, "originalLanguage").as_deref() == Some("ja"))
}

/// The aired episodes per season of a show: a season that is still running counts up to its last one.
fn aired(v: &Value) -> Vec<(u32, u32)> {
    let last = v.get("lastEpisodeToAir");
    let last = last.and_then(|l| Some((u(l, "seasonNumber")?, u(l, "episodeNumber")?)));
    v.get("seasons")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let (n, total) = (u(x, "seasonNumber")?, u(x, "episodeCount")?);
                    Some(match last {
                        Some((s, _)) if n > s => (n, 0),
                        Some((s, e)) if n == s && b(v, "inProduction", false) => (n, total.min(e)),
                        _ => (n, total),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One TMDB title, asked through Seerr (its own TMDB access).
pub async fn title_of(api: &Api, k: RequestKind, tmdb: i64) -> Option<Title> {
    let path = match k {
        RequestKind::Movie => format!("movie/{tmdb}"),
        RequestKind::Tv => format!("tv/{tmdb}"),
    };
    let v = api.get_opt(&path, &[]).await.ok()??;
    let title = s(&v, "title").or_else(|| s(&v, "name"))?;
    let year = s(&v, "releaseDate")
        .or_else(|| s(&v, "firstAirDate"))
        .and_then(|d| d.get(..4).and_then(|y| y.parse().ok()));
    Some(Title {
        name: title,
        year,
        poster: s(&v, "posterPath"),
        seasons: aired(&v),
        anime: is_anime(&v),
    })
}
