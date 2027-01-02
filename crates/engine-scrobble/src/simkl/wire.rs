//! What goes over the wire to and from Simkl (api.simkl.org, AUTH V2), without network and clock.

use std::collections::BTreeMap;

use engine_domain::{Provider, ShelfTitle, WatchRef, watch_key_of};
use serde_json::{Map, Value, json};

/// "I do not remember when": Simkl's own placeholder.
const LONG_AGO: &str = "1970-01-01T00:00:01Z";
const DAY_MS: i64 = 86_400_000;

/// Unix ms of `2026-05-08T14:23:11Z` (Simkl answers in UTC).
pub(super) fn parse_time(s: &str) -> Option<i64> {
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let (h, mi, se) = (n(11, 13)?, n(14, 16)?, n(17, 19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from the civil date.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((((days * 24 + h) * 60 + mi) * 60 + se) * 1000)
}

/// A time of a watch; the placeholder of the first day of 1970 is "nobody knows".
fn watched_time(v: &Value) -> Option<i64> {
    parse_time(v.as_str()?).filter(|t| *t > DAY_MS)
}

pub(super) fn format_time(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn id_of(ids: &Value, p: Provider) -> Option<String> {
    match ids.get(p.as_str())? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

const PROVIDERS: [Provider; 3] = [Provider::Tmdb, Provider::Tvdb, Provider::Imdb];

/// One watched film or episode there, under every id it has: the library knows it by one of them.
pub(super) type Seen = Vec<WatchRef>;

fn seen(keys: Vec<String>, at: Option<i64>) -> Option<Seen> {
    (!keys.is_empty()).then(|| {
        keys.into_iter()
            .map(|key| WatchRef {
                key,
                at,
                waiting: true,
            })
            .collect()
    })
}

fn film(e: &Value, title: &Value) -> Option<Seen> {
    if e.get("status").and_then(Value::as_str) != Some("completed") {
        return None;
    }
    let ids = title.get("ids")?;
    let keys = PROVIDERS
        .into_iter()
        .filter_map(|p| Some(watch_key_of(p, &id_of(ids, p)?, None)))
        .collect();
    seen(keys, e.get("last_watched_at").and_then(watched_time))
}

fn pair(v: Option<&Value>) -> Option<(u32, u32)> {
    let n = |k: &str| u32::try_from(v?.get(k)?.as_u64()?).ok();
    Some((n("season")?, n("episode")?))
}

fn episodes(e: &Value, anime: bool, out: &mut Vec<Seen>) {
    let Some(show) = e.get("show") else { return };
    let Some(ids) = show.get("ids") else { return };
    let num = |v: &Value| {
        v.get("number")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    };
    // Parts of this title are shows of their own at TMDB: its numbers may belong to one of those.
    let split = show.get("ext_ids").is_some_and(|x| !x.is_null());
    for s in e
        .get("seasons")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        // Anime has no seasons at Simkl; its plain numbers say nothing about ours.
        let season = num(s).filter(|_| !anime);
        for ep in s
            .get("episodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            // Without a time the row does not say that it was watched.
            let Some(raw) = ep.get("watched_at").filter(|v| v.is_string()) else {
                continue;
            };
            let plain = season.zip(num(ep));
            let keys = PROVIDERS
                .into_iter()
                .filter_map(|p| {
                    let n = match p {
                        Provider::Tmdb if split => None,
                        Provider::Tmdb => pair(ep.get("tmdb")),
                        Provider::Tvdb => pair(ep.get("tvdb")).or(plain),
                        _ => plain,
                    }?;
                    Some(watch_key_of(p, &id_of(ids, p)?, Some(n)))
                })
                .collect();
            out.extend(seen(keys, watched_time(raw)));
        }
    }
}

/// Everything watched in an answer of `/sync/all-items`.
pub(super) fn watched(v: &Value) -> Vec<Seen> {
    let rows = |k: &str| v.get(k).and_then(Value::as_array).into_iter().flatten();
    let mut out = Vec::new();
    for e in rows("movies") {
        out.extend(e.get("movie").and_then(|m| film(e, m)));
    }
    for e in rows("shows") {
        episodes(e, false, &mut out);
    }
    for e in rows("anime") {
        if e.get("anime_type").and_then(Value::as_str) == Some("movie") {
            let title = e.get("show").or_else(|| e.get("movie"));
            out.extend(title.and_then(|m| film(e, m)));
        } else {
            episodes(e, true, &mut out);
        }
    }
    out
}

/// Whether a list moved between two answers of `/sync/activities`: ratings, playback, settings and
/// removals are nothing we read.
pub(super) fn moved(old: &Value, new: &Value) -> bool {
    ["tv_shows", "anime", "movies"].iter().any(|kind| {
        ["watching", "plantowatch", "hold", "completed", "dropped"]
            .iter()
            .any(|list| old[kind][list] != new[kind][list])
    })
}

fn ids_json(ids: &[(Provider, String)]) -> Value {
    let mut m = Map::new();
    for (p, id) in ids.iter().filter(|(p, _)| PROVIDERS.contains(p)) {
        let v = match (p, id.parse::<u64>()) {
            (Provider::Imdb, _) | (_, Err(_)) => json!(id),
            (_, Ok(n)) => json!(n),
        };
        m.insert(p.as_str().to_owned(), v);
    }
    Value::Object(m)
}

/// The body of `POST /sync/history` for these watched titles.
pub(super) fn history(titles: &[ShelfTitle]) -> Value {
    let at = |t: &ShelfTitle| {
        t.last_played_at
            .map_or_else(|| LONG_AGO.to_owned(), format_time)
    };
    let mut movies = Vec::new();
    // series (its part of the key) -> (one of its titles, season -> episodes)
    let mut shows: BTreeMap<&str, (&ShelfTitle, BTreeMap<u32, Vec<Value>>)> = BTreeMap::new();
    for t in titles {
        let Some((season, first, last)) = t.episode else {
            movies.push(json!({"ids": ids_json(&t.ids), "watched_at": at(t)}));
            continue;
        };
        let key = t.keys.first().map_or("", String::as_str);
        let series = key.rsplitn(3, ':').last().unwrap_or(key);
        let list = shows
            .entry(series)
            .or_insert_with(|| (t, BTreeMap::new()))
            .1
            .entry(season)
            .or_default();
        for n in first..=last.max(first) {
            list.push(json!({"number": n, "watched_at": at(t)}));
        }
    }
    let shows: Vec<Value> = shows
        .into_values()
        .map(|(t, seasons)| {
            let seasons: Vec<Value> = seasons
                .into_iter()
                .map(|(n, eps)| json!({"number": n, "episodes": eps}))
                .collect();
            json!({
                "ids": ids_json(&t.ids),
                "use_tmdb_seasons": t.keys.iter().any(|k| k.starts_with("e:tmdb:")),
                "seasons": seasons,
            })
        })
        .collect();
    json!({"movies": movies, "shows": shows})
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn times_go_both_ways() {
        for s in ["2026-05-08T14:23:11Z", "2024-02-29T00:00:00Z"] {
            assert_eq!(format_time(parse_time(s).unwrap()), s);
        }
        assert_eq!(watched_time(&json!("1970-01-01T00:00:01Z")), None);
        assert_eq!(parse_time("soon"), None);
    }

    fn keys(v: &Value) -> Vec<Vec<String>> {
        watched(v)
            .into_iter()
            .map(|s| s.into_iter().map(|r| r.key).collect())
            .collect()
    }

    #[test]
    fn only_what_was_watched_counts() {
        let v = json!({
            "movies": [
                {"status": "completed", "last_watched_at": "2026-01-02T03:04:05Z", "movie": {"ids": {"tmdb": "11", "imdb": "tt11"}}},
                {"status": "plantowatch", "movie": {"ids": {"tmdb": "12"}}},
                {"status": "dropped", "movie": {"ids": {"tmdb": "13"}}},
                {"status": "completed", "movie": {"ids": {"simkl": 5}}}
            ],
            "shows": [{"status": "watching", "show": {"ids": {"tmdb": 7, "tvdb": "70"}, "ext_ids": null}, "seasons": [
                {"number": 1, "episodes": [
                    {"number": 1, "watched_at": "2026-01-02T03:04:05Z", "tmdb": {"season": 1, "episode": 2}},
                    {"number": 2, "watched_at": "1970-01-01T00:00:01Z"},
                    {"number": 3, "tmdb": {"season": 1, "episode": 4}}
                ]}
            ]}]
        });
        assert_eq!(
            keys(&v),
            [
                vec!["m:tmdb:11", "m:imdb:tt11"],
                vec!["e:tmdb:7:1:2", "e:tvdb:70:1:1"],
                vec!["e:tvdb:70:1:2"],
            ]
        );
    }

    #[test]
    fn anime_counts_by_the_numbers_of_the_other_catalogs_only() {
        let row = |ext: Value| {
            json!({"anime": [
                {"status": "completed", "anime_type": "movie", "show": {"ids": {"tmdb": "149"}}},
                {"status": "watching", "anime_type": "tv", "show": {"ids": {"tmdb": "30", "tvdb": "74"}, "ext_ids": ext}, "seasons": [
                    {"episodes": [
                        {"number": 27, "watched_at": "2026-01-02T03:04:05Z", "tmdb": {"season": 2, "episode": 1}, "tvdb": {"season": 2, "episode": 2}},
                        {"number": 28, "watched_at": "2026-01-02T03:04:05Z"}
                    ]}
                ]}
            ]})
        };
        assert_eq!(
            keys(&row(Value::Null)),
            [vec!["m:tmdb:149"], vec!["e:tmdb:30:2:1", "e:tvdb:74:2:2"]]
        );
        assert_eq!(
            keys(&row(json!({"tmdb": []}))),
            [vec!["m:tmdb:149"], vec!["e:tvdb:74:2:2"]]
        );
    }
}
