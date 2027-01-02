//! On which official releases a recording is, and how many songs each has: one question to MusicBrainz, through the same
//! queue as every other.

use engine_domain::music_requests::SongPlace;
use serde_json::Value;
use swiftly_net::{HttpTransport, Url};

use crate::musicbrainz::{MB_HOST, MbError, MusicBrainzClient, lucene_escape, recordings_url};

const MAX_BYTES: usize = 4 * 1024 * 1024;

fn is_uuid(t: &str) -> bool {
    t.len() == 36
        && t.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn id(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|t| is_uuid(t))
        .map(str::to_ascii_lowercase)
}

/// Only letters and digits, and without who else sings on it: "Song (feat. B)" is "song", "Song (Live)" is "songlive".
fn plain(title: &str) -> String {
    let t = title.to_lowercase();
    let guest = ["(feat", "[feat", " feat.", "(ft.", " ft. ", "(with "];
    let start = guest.iter().filter_map(|g| t.find(g)).min();
    let (own, rest) = t.split_at(start.unwrap_or(t.len()));
    let rest = rest.find([')', ']']).map_or("", |i| &rest[i..]);
    let all = own.chars().chain(rest.chars());
    all.filter(|c| c.is_alphanumeric()).collect()
}

/// Words that make another version of a song out of it.
const OTHER: [&str; 11] = [
    "remix",
    "live",
    "karaoke",
    "instrumental",
    "acoustic",
    "a cappella",
    "sped up",
    "slowed",
    "nightcore",
    "demo",
    "tribute",
];
/// On a release only these: an album may be called "Live Through This", and MusicBrainz says which are live.
const REWORKED: [&str; 6] = [
    "remix",
    "karaoke",
    "instrumental",
    "sped up",
    "slowed",
    "nightcore",
];
/// `text` has one of these words and the wanted song does not.
fn other_version(text: &str, wanted: &str, words: &[&str]) -> bool {
    let has = |t: &str, w: &str| {
        let t = t.to_lowercase();
        t.match_indices(w).any(|(i, _)| {
            let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
            let after = t[i + w.len()..].trim_start_matches(['s', 'e', 'd']);
            edge(t[..i].chars().next_back()) && edge(after.chars().next())
        })
    };
    words.iter().any(|w| has(text, w) && !has(wanted, w))
}

/// Reads `/ws/2/release?recording=`: the plain official releases first. Of those what people have to offer: the single that is
/// called like the song and the albums before a single of another song, a single before an EP before an album, the one that came
/// out in most editions, then the fewest songs, then the oldest. What only bootleggers or samplers of many artists brought is left out: Lidarr keeps
/// neither under the artist.
pub fn parse_places(v: &Value, recording: &str) -> Vec<SongPlace> {
    type Order = (u8, bool, u8, std::cmp::Reverse<usize>, u32, String);
    let mut out: Vec<(Order, SongPlace)> = Vec::new();
    let all = || v["releases"].as_array().into_iter().flatten();
    let mut editions: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for g in all().filter(|r| r["status"] == "Official") {
        if let Some(g) = id(&g["release-group"]["id"]) {
            *editions.entry(g).or_default() += 1;
        }
    }
    for r in all() {
        let official = r["status"].as_str() == Some("Official");
        let sampler = r["artist-credit"][0]["name"] == "Various Artists";
        let g = &r["release-group"];
        let media = r["media"].as_array();
        let tracks: u64 = media
            .into_iter()
            .flatten()
            .filter_map(|m| m["track-count"].as_u64())
            .sum();
        let (Some(group), Some(release)) = (id(&g["id"]), id(&r["id"])) else {
            continue;
        };
        if !official || sampler || tracks == 0 {
            continue;
        }
        let grade = g["secondary-types"].as_array().map_or(0, |l| {
            l.iter()
                .map(|t| if t == "Soundtrack" { 1 } else { 2 })
                .max()
                .unwrap_or(0)
        });
        let kind = g["primary-type"].as_str();
        let small = match kind {
            Some("Single") => 0,
            Some("EP") => 1,
            _ => 2,
        };
        let date = r["date"].as_str().filter(|d| !d.is_empty());
        let song = media
            .into_iter()
            .flatten()
            .flat_map(|m| m["tracks"].as_array().into_iter().flatten())
            .find(|t| id(&t["recording"]["id"]).as_deref() == Some(recording));
        let called = song.and_then(|t| t["recording"]["title"].as_str().or(t["title"].as_str()));
        let name = g["title"]
            .as_str()
            .or(r["title"].as_str())
            .unwrap_or_default();
        let (grade, strange) = match called {
            Some(song) if other_version(name, song, &REWORKED) => (2, false),
            Some(song) => {
                let own = name.split('/').any(|n| plain(n) == plain(song));
                (grade, small == 0 && !own)
            }
            None => (grade, false),
        };
        let length_ms = song
            .and_then(|t| t["length"].as_u64().or(t["recording"]["length"].as_u64()))
            .unwrap_or(0);
        let tracks = u32::try_from(tracks).unwrap_or(u32::MAX);
        out.push((
            (
                grade,
                strange,
                small,
                std::cmp::Reverse(editions.get(&group).copied().unwrap_or(0)),
                tracks,
                date.unwrap_or("9999").to_owned(),
            ),
            SongPlace {
                group,
                release,
                title: name.to_owned(),
                primary_type: kind.map(str::to_owned),
                tracks,
                grade,
                length_ms,
            },
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.into_iter().map(|(_, p)| p).collect()
}

/// So many other recordings of a song are looked at.
const SAME: usize = 3;
/// Two recordings of one song are as long as each other, give or take this.
const NEAR_MS: u64 = 10_000;

/// Reads a search for recordings: the other recordings of the song `wanted`, those on most official releases first. A live or
/// another version is another song, and so is one of another length or by somebody else.
pub fn parse_same(v: &Value, wanted: &str, title: &str, artist: &str) -> Vec<String> {
    let all = || v["recordings"].as_array().into_iter().flatten();
    let it = all().find(|r| id(&r["id"]).as_deref() == Some(wanted));
    let said = |r: &Value| r["disambiguation"].as_str().unwrap_or_default().to_owned();
    let asked = format!("{title} {}", it.map(said).unwrap_or_default());
    let length = it.and_then(|r| r["length"].as_u64()).filter(|l| *l > 0);
    let mut out: Vec<(usize, String)> = Vec::new();
    for r in all() {
        let Some(other) = id(&r["id"]).filter(|x| x != wanted) else {
            continue;
        };
        let name = r["title"].as_str().unwrap_or_default();
        let by = r["artist-credit"].as_array().into_iter().flatten();
        let by = by.filter_map(|c| c["name"].as_str().or(c["artist"]["name"].as_str()));
        let near = match (length, r["length"].as_u64()) {
            (Some(a), Some(b)) => a.abs_diff(b) <= NEAR_MS,
            _ => true,
        };
        let text = format!("{name} {}", said(r));
        let same = plain(name) == plain(title)
            && by.take(1).any(|n| plain(n) == plain(artist))
            && !other_version(&text, &asked, &OTHER)
            && !other_version(&asked, &text, &OTHER);
        if !same || !near || r["video"] == true {
            continue;
        }
        let releases = r["releases"].as_array().into_iter().flatten();
        let on = releases.filter(|x| x["status"] == "Official").count();
        if on > 0 {
            out.push((on, other));
        }
    }
    out.sort_by_key(|x| std::cmp::Reverse(x.0));
    out.truncate(SAME);
    out.into_iter().map(|(_, id)| id).collect()
}

impl<T: HttpTransport> MusicBrainzClient<T> {
    /// The releases of the same song under another recording: for one whose own are of no use.
    pub async fn same_song_places(
        &self,
        recording: &str,
        title: &str,
        artist: &str,
    ) -> std::result::Result<Vec<SongPlace>, MbError> {
        if plain(title).is_empty() || plain(artist).is_empty() {
            return Ok(Vec::new());
        }
        let query = format!(
            // lint-security: allow SEC-55 (MusicBrainz search text over HTTP, not SQL)
            "recording:\"{}\" AND artist:\"{}\" AND status:official",
            lucene_escape(title),
            lucene_escape(artist)
        );
        let v = match self
            .get_json(recordings_url(&query, 0, false)?, MAX_BYTES)
            .await
        {
            Ok(v) => v,
            Err(MbError::NotFound) => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut second = Vec::new();
        for other in parse_same(&v, &recording.to_ascii_lowercase(), title, artist) {
            let l = self.song_places(&other).await?;
            if l.iter().any(|p| p.grade == 0) {
                return Ok(l);
            }
            second.extend(l);
        }
        Ok(second)
    }
    pub async fn song_places(
        &self,
        recording: &str,
    ) -> std::result::Result<Vec<SongPlace>, MbError> {
        if !is_uuid(recording) {
            return Ok(Vec::new());
        }
        let recording = recording.to_ascii_lowercase();
        let mut url =
            Url::parse(&format!("https://{MB_HOST}/ws/2/release")).map_err(|_| MbError::Parse)?;
        url.query_pairs_mut()
            .append_pair("recording", &recording)
            .append_pair("status", "official")
            .append_pair("inc", "release-groups+media+artist-credits+recordings")
            .append_pair("fmt", "json")
            .append_pair("limit", "100");
        match self.get_json(url, MAX_BYTES).await {
            Ok(v) => Ok(parse_places(&v, &recording)),
            Err(MbError::NotFound) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SONG: &str = "aaaaaaaa-0000-4000-8000-000000000001";

    fn release(
        n: u32,
        kind: &str,
        more: &[&str],
        status: &str,
        who: &str,
        tracks: &[u32],
    ) -> Value {
        json!({
            "id": format!("bbbbbbbb-0000-4000-8000-{n:012}"), "title": "x", "status": status, "date": format!("20{n:02}-01-01"),
            "artist-credit": [{"name": who}],
            "release-group": {"id": format!("cccccccc-0000-4000-8000-{n:012}"), "title": format!("G{n}"),
                "primary-type": kind, "secondary-types": more},
            "media": tracks.iter().map(|c| json!({"track-count": c,
                "tracks": [{"length": 200_000, "recording": {"id": SONG}}]})).collect::<Vec<_>>(),
        })
    }

    /// A promo single of somebody's remix is smaller than anything people have to offer.
    #[test]
    fn what_people_offer_comes_before_an_obscure_single() {
        let called = |mut r: Value, group: u32, name: &str| {
            r["release-group"]["id"] = json!(format!("cccccccc-0000-4000-8000-{group:012}"));
            r["release-group"]["title"] = json!(name);
            r["media"][0]["tracks"][0]["recording"]["title"] = json!("Birds of a Feather");
            r
        };
        let v = json!({"releases": [
            called(release(1, "Single", &[], "Official", "A", &[1]), 1, "Birds of a Feather (X remixes)"),
            called(release(2, "Single", &[], "Official", "A", &[2]), 2, "Another Song"),
            called(release(3, "Single", &[], "Official", "A", &[1]), 3, "BIRDS OF A FEATHER"),
            called(release(4, "Single", &[], "Official", "A", &[2]), 4, "Birds of a Feather"),
            called(release(5, "Single", &[], "Official", "A", &[3]), 4, "Birds of a Feather"),
            called(release(6, "Album", &[], "Official", "A", &[10]), 5, "Hit Me Hard and Soft"),
        ]});
        let l = parse_places(&v, SONG);
        let order: Vec<(u32, u8)> = l.iter().map(|p| (p.tracks, p.grade)).collect();
        // The single most editions came out of, the other single, the album, the single of another song, the remixes.
        assert_eq!(order, [(2, 0), (3, 0), (1, 0), (10, 0), (2, 0), (1, 2)]);
    }

    #[test]
    fn the_same_song_is_found_under_another_recording_and_no_other_version() {
        let rec = |n: u32, title: &str, by: &str, more: &str, ms: u64, on: usize| {
            json!({"id": format!("aaaaaaaa-0000-4000-8000-{n:012}"), "title": title, "disambiguation": more, "length": ms,
                "artist-credit": [{"name": by}], "releases": vec![json!({"status": "Official"}); on]})
        };
        let v = json!({"recordings": [
            rec(1, "Birds of a Feather", "Billie Eilish", "", 210_000, 0),
            rec(2, "Birds of a Feather", "Billie Eilish", "", 211_000, 1),
            rec(3, "BIRDS OF A FEATHER", "Billie Eilish", "", 210_400, 9),
            rec(4, "Birds of a Feather", "Billie Eilish", "live at the Bowl", 210_000, 9),
            rec(5, "Birds of a Feather (remixed)", "Billie Eilish", "", 210_000, 9),
            rec(6, "Birds of a Feather", "The Cover Band", "", 210_000, 9),
            rec(7, "Birds of a Feather", "Billie Eilish", "", 150_000, 9),
            rec(8, "Birds", "Billie Eilish", "", 210_000, 9),
        ]});
        let found = parse_same(&v, SONG, "Birds of a Feather", "Billie Eilish");
        let n: Vec<&str> = found.iter().map(|x| &x[35..]).collect();
        assert_eq!(n, ["3", "2"]);
    }

    #[test]
    fn the_plain_official_release_with_the_fewest_songs_comes_first() {
        let v = json!({"releases": [
            release(1, "Album", &[], "Official", "A", &[12]),
            release(2, "Single", &[], "Official", "A", &[3]),
            release(3, "Single", &[], "Official", "A", &[1, 1]),
            // Smaller, but a remix, a bootleg and a sampler.
            release(4, "Single", &["Remix"], "Official", "A", &[1]),
            release(5, "Single", &[], "Bootleg", "A", &[1]),
            release(6, "Album", &["Compilation"], "Official", "Various Artists", &[1]),
        ]});
        let l = parse_places(&v, SONG);
        let order: Vec<(&str, u32)> = l.iter().map(|p| (p.title.as_str(), p.tracks)).collect();
        assert_eq!(order, [("G3", 2), ("G2", 3), ("G1", 12), ("G4", 1)]);
        assert_eq!(l[0].length_ms, 200_000);
    }
}
