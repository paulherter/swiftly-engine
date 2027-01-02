//! Discover pages beyond the rows: a person's titles, a collection's parts, and the similar or
//! recommended titles of one title. Same rules as every discover call: the request right, the
//! user's minute, the shared TMDB budget and the answer cache (`raw_cached`); the parental filter
//! is applied by the route (`filter_marked`), like for rows.

use serde::Serialize;
use serde_json::Value;

use super::*;

/// Cards kept from a person's cast and crew, the best known first.
const CAST_MAX: usize = 100;
const CREW_MAX: usize = 50;
/// People named in the answer to a search.
const PEOPLE_MAX: usize = 5;
const LIST_MAX: usize = 40;
/// Episodes of one season; more is no season anybody asks for.
const EPISODES_MAX: usize = 1000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonInfo {
    pub id: i64,
    pub name: String,
    pub biography: Option<String>,
    pub birthday: Option<String>,
    pub place_of_birth: Option<String>,
    pub profile: Option<String>,
    /// TMDB's department (`Acting`, `Directing`): what the person is known for.
    pub known_for: Option<String>,
}

/// Somebody whose name was typed into the search. Their titles are at `GET /discover/person/{id}`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundPerson {
    pub id: i64,
    pub name: String,
    pub profile: Option<String>,
}

/// What a search text finds outside the library.
#[derive(Debug, Clone)]
pub struct Found {
    pub titles: Vec<Marked>,
    pub people: Vec<FoundPerson>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionInfo {
    pub id: i64,
    pub name: String,
    pub overview: Option<String>,
    pub poster: Option<String>,
    pub backdrop: Option<String>,
}

/// A person page: who, and the titles they acted in or worked on.
#[derive(Debug, Clone)]
pub struct PersonPage {
    pub person: PersonInfo,
    pub cast: Vec<Marked>,
    pub crew: Vec<Marked>,
}

#[derive(Debug, Clone)]
pub struct CollectionPage {
    pub collection: CollectionInfo,
    pub parts: Vec<Marked>,
}

/// One episode of the catalogue, whether the library has it or not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeasonEpisode {
    pub number: u32,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    /// `YYYY-MM-DD`; in the future for an episode that is not out yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub air_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_minutes: Option<u32>,
    /// Path of the picture for `GET /discover/poster?size=still`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub still: Option<String>,
}

/// The episodes of a TMDB season in their order; one without a number is left out.
fn episodes_of(v: &Value) -> Vec<SeasonEpisode> {
    let number = |e: &Value, k: &str| {
        e.get(k)
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
    };
    let mut l: Vec<SeasonEpisode> = v
        .get("episodes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|e| {
            Some(SeasonEpisode {
                number: number(e, "episode_number")?,
                title: text(e, "name").unwrap_or_default(),
                overview: text(e, "overview"),
                air_date: text(e, "air_date").and_then(|d| engine_domain::requests::iso_date(&d)),
                runtime_minutes: number(e, "runtime"),
                still: image(e, "still_path"),
            })
        })
        .take(EPISODES_MAX)
        .collect();
    l.sort_by_key(|e| e.number);
    l.dedup_by_key(|e| e.number);
    l
}

fn text(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn image(v: &Value, k: &str) -> Option<String> {
    text(v, k).filter(|p| valid_poster_path(p))
}

fn year_of(date: Option<String>) -> Option<i32> {
    date?.get(..4)?.parse().ok().filter(|y| *y > 1800)
}

/// One TMDB list entry as a card; people and entries without id or title are left out.
/// `default` is the kind of a list without `media_type` (a collection, `/movie/{id}/similar`).
fn card_of(v: &Value, default: Option<RequestKind>) -> Option<DiscoverCard> {
    let kind = match v.get("media_type").and_then(Value::as_str) {
        Some("movie") => RequestKind::Movie,
        Some("tv") => RequestKind::Tv,
        Some(_) => return None,
        None => default?,
    };
    let (title_key, date_key) = match kind {
        RequestKind::Movie => ("title", "release_date"),
        RequestKind::Tv => ("name", "first_air_date"),
    };
    Some(DiscoverCard {
        kind,
        tmdb_id: v.get("id").and_then(Value::as_i64).filter(|i| *i > 0)?,
        title: text(v, title_key)?,
        release_date: text(v, date_key).and_then(|d| engine_domain::requests::iso_date(&d)),
        year: year_of(text(v, date_key)),
        poster: image(v, "poster_path"),
        overview: text(v, "overview"),
        rating: v
            .get("vote_average")
            .and_then(Value::as_f64)
            .filter(|r| *r > 0.0),
    })
}

/// Cards of a list, first occurrence of a title only, at most `max`.
fn cards_of(list: Option<&Value>, default: Option<RequestKind>, max: usize) -> Vec<DiscoverCard> {
    let mut seen = std::collections::BTreeSet::new();
    list.and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|c| card_of(c, default))
        .filter(|c| seen.insert((c.kind.as_str(), c.tmdb_id)))
        .take(max)
        .collect()
}

fn words(s: &str) -> Vec<String> {
    engine_domain::fold_name(s)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Is this person meant? Every typed word is a whole word of the name; only the last of several may
/// still be on its way ("jenna ort"). One word alone needs three letters, so "jenn" finds nobody yet.
fn name_fits(typed: &str, name: &str) -> bool {
    let (typed, name) = (words(typed), words(name));
    let Some((last, first)) = typed.split_last() else {
        return false;
    };
    let whole = |w: &String| name.contains(w);
    first.iter().all(whole)
        && if first.is_empty() {
            last.chars().count() >= 3 && whole(last)
        } else {
            name.iter().any(|n| n.starts_with(last.as_str()))
        }
}

/// The people of a `search/multi` answer who are meant, in its order. Somebody without a single
/// known title is left out: a word like "Dark" is somebody's name too.
fn people_of(typed: &str, found: &Value) -> Vec<FoundPerson> {
    found
        .get("results")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|v| v.get("media_type").and_then(Value::as_str) == Some("person"))
        .filter(|v| v.get("adult").and_then(Value::as_bool) != Some(true))
        .filter(|v| {
            v.get("known_for")
                .and_then(Value::as_array)
                .is_some_and(|k| !k.is_empty())
        })
        .filter_map(|v| {
            Some(FoundPerson {
                id: v.get("id").and_then(Value::as_i64).filter(|i| *i > 0)?,
                name: text(v, "name").filter(|n| name_fits(typed, n))?,
                profile: image(v, "profile_path"),
            })
        })
        .take(PEOPLE_MAX)
        .collect()
}

/// A part with this many episodes is work, not a visit.
const REGULAR: i64 = 3;
/// Somebody who is on a talk show this often is its host.
const HOST: i64 = 10;

/// 0 = a part, 1 = a visit in a series or a film about the person, 2 = a guest as oneself (talk
/// shows, news, award nights).
fn weight_of(v: &Value) -> u8 {
    let genre = |ids: &[i64]| {
        v.get("genre_ids")
            .and_then(Value::as_array)
            .is_some_and(|g| g.iter().filter_map(Value::as_i64).any(|x| ids.contains(&x)))
    };
    let oneself = text(v, "character").is_some_and(|c| {
        let first = words(&c).into_iter().next().unwrap_or_default();
        matches!(
            first.as_str(),
            "self" | "himself" | "herself" | "themselves" | "themself" | "selbst"
        )
    });
    let series = v.get("media_type").and_then(Value::as_str) == Some("tv");
    let episodes = v.get("episode_count").and_then(Value::as_i64);
    // 10767 = talk, 10763 = news.
    if series && (oneself || genre(&[10767, 10763])) {
        return if episodes.is_some_and(|n| n >= HOST) {
            0
        } else {
            2
        };
    }
    u8::from(oneself || (series && episodes.is_some_and(|n| n < REGULAR)))
}

/// A person's credits: parts first, the best known on top. Visits as oneself only when there is
/// nothing else to show.
fn by_weight(list: Option<&Value>) -> Value {
    let mut l: Vec<(u8, f64, &Value)> = list
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|v| {
            let known = v.get("popularity").and_then(Value::as_f64).unwrap_or(0.0);
            (weight_of(v), known, v)
        })
        .collect();
    if l.iter().any(|(w, _, _)| *w < 2) {
        l.retain(|(w, _, _)| *w < 2);
    }
    l.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
    Value::Array(l.into_iter().map(|(_, _, v)| v.clone()).collect())
}

/// A keyword of TMDB: what a rule stores is the id, what a person reads the name.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Keyword {
    pub id: i64,
    pub name: String,
}
/// As many as a rule may hold of one kind.
const KEYWORDS_MAX: usize = 50;

fn keyword(v: &Value) -> Option<Keyword> {
    Some(Keyword {
        id: v.get("id")?.as_i64()?,
        name: text(v, "name")?,
    })
}

fn positive(id: i64) -> Result<i64> {
    if id > 0 {
        Ok(id)
    } else {
        Err(EngineError::invalid("id", "not an id"))
    }
}

impl Requests {
    /// One counted discover call: the right, the user's minute, then the cached TMDB read.
    async fn browse_raw(&self, a: &Actor, path: &str, query: &[(String, String)]) -> Result<Value> {
        self.need_request(a)?;
        self.throttle(a)?;
        self.raw_cached(path, query).await
    }

    /// `GET /discover/search`: titles and people of one TMDB search. The titles of a person cost calls
    /// of their own, so they are not part of it: whoever shows them asks for the one person meant.
    pub async fn find(&self, a: &Actor, q: &str, page: u32) -> Result<Found> {
        self.need_request(a)?;
        let q = q.trim();
        if q.is_empty() || q.chars().count() > 200 || q.chars().any(char::is_control) {
            return Err(EngineError::invalid("q", "use 1 to 200 characters"));
        }
        let page = page.clamp(1, 20);
        let query = [
            ("query".to_owned(), q.to_lowercase()),
            ("page".to_owned(), page.to_string()),
        ];
        let v = self.browse_raw(a, "search/multi", &query).await?;
        let people = if page == 1 {
            people_of(q, &v)
        } else {
            Vec::new()
        };
        let titles = self.marked(a, cards_of(v.get("results"), None, usize::MAX))?;
        Ok(Found { titles, people })
    }

    /// The keywords of TMDB whose name has these words in it, best match first (admin, for the rules).
    pub async fn keywords(&self, a: &Actor, q: &str) -> Result<Vec<Keyword>> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        let q = q.trim();
        if q.is_empty() || q.chars().count() > 100 || q.chars().any(char::is_control) {
            return Err(EngineError::invalid("q", "use 1 to 100 characters"));
        }
        let v = self
            .browse_raw(
                a,
                "search/keyword",
                &[("query".to_owned(), q.to_lowercase())],
            )
            .await?;
        let found = v.get("results").and_then(Value::as_array);
        Ok(found.into_iter().flatten().filter_map(keyword).collect())
    }

    /// The names of keywords a rule holds (admin). One TMDB does not know, or not now, is left out.
    pub async fn keyword_names(&self, a: &Actor, ids: &[i64]) -> Result<Vec<Keyword>> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        if ids.len() > KEYWORDS_MAX {
            return Err(EngineError::invalid("ids", "too many"));
        }
        self.throttle(a)?;
        let mut out = Vec::new();
        for id in ids {
            let path = format!("keyword/{}", positive(*id)?);
            if let Ok(v) = self.raw_cached(&path, &[]).await {
                out.extend(keyword(&v));
            }
        }
        Ok(out)
    }

    /// `GET /discover/person/{id}`: two TMDB reads (person, combined credits), both cached.
    pub async fn person(&self, a: &Actor, id: i64) -> Result<PersonPage> {
        let id = positive(id)?;
        let p = self.browse_raw(a, &format!("person/{id}"), &[]).await?;
        let credits = self
            .raw_cached(&format!("person/{id}/combined_credits"), &[])
            .await?;
        let person = PersonInfo {
            id: p.get("id").and_then(Value::as_i64).unwrap_or(id),
            name: text(&p, "name").ok_or(EngineError::NotFound)?,
            biography: text(&p, "biography"),
            birthday: text(&p, "birthday"),
            place_of_birth: text(&p, "place_of_birth"),
            profile: image(&p, "profile_path"),
            known_for: text(&p, "known_for_department"),
        };
        let cast = by_weight(credits.get("cast"));
        let crew = by_weight(credits.get("crew"));
        let cast = self.marked(a, cards_of(Some(&cast), None, CAST_MAX))?;
        let crew = self.marked(a, cards_of(Some(&crew), None, CREW_MAX))?;
        Ok(PersonPage { person, cast, crew })
    }

    /// `GET /discover/collection/{id}`: the parts of a film series.
    pub async fn collection(&self, a: &Actor, id: i64) -> Result<CollectionPage> {
        let id = positive(id)?;
        let c = self.browse_raw(a, &format!("collection/{id}"), &[]).await?;
        let collection = CollectionInfo {
            id: c.get("id").and_then(Value::as_i64).unwrap_or(id),
            name: text(&c, "name").ok_or(EngineError::NotFound)?,
            overview: text(&c, "overview"),
            poster: image(&c, "poster_path"),
            backdrop: image(&c, "backdrop_path"),
        };
        let parts = self.marked(
            a,
            cards_of(c.get("parts"), Some(RequestKind::Movie), LIST_MAX),
        )?;
        Ok(CollectionPage { collection, parts })
    }

    /// `GET /discover/tv/{id}/season/{season}`: the episodes of one season, here or not.
    pub async fn season(&self, a: &Actor, id: i64, season: u32) -> Result<Vec<SeasonEpisode>> {
        let id = positive(id)?;
        let v = self
            .browse_raw(a, &format!("tv/{id}/season/{season}"), &[])
            .await?;
        Ok(episodes_of(&v))
    }

    /// `GET /discover/{kind}/{id}/similar|recommended`: `recommended` is TMDB's `recommendations`.
    pub async fn related(
        &self,
        a: &Actor,
        kind: RequestKind,
        id: i64,
        recommended: bool,
    ) -> Result<Vec<Marked>> {
        let id = positive(id)?;
        let what = if recommended {
            "recommendations"
        } else {
            "similar"
        };
        let v = self
            .browse_raw(a, &format!("{}/{id}/{what}", kind.as_str()), &[])
            .await?;
        let blocked = self.blocked_titles()?;
        let mut cards = cards_of(v.get("results"), Some(kind), LIST_MAX);
        cards.retain(|c| !blocked.contains(&(c.kind, c.tmdb_id)));
        self.marked(a, cards)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_episodes_of_a_season_say_only_what_is_known() {
        let v = json!({"episodes": [
            {"episode_number": 2, "name": " Zwei ", "overview": "", "air_date": "", "runtime": null, "still_path": "/../x.jpg"},
            {"episode_number": 1, "name": "Eins", "overview": "Los.", "air_date": "2026-01-02", "runtime": 45, "still_path": "/s.jpg"},
            {"episode_number": 2, "name": "Zwei again"},
            {"name": "no number"}
        ]});
        let l = episodes_of(&v);
        assert_eq!(
            l,
            [
                SeasonEpisode {
                    number: 1,
                    title: "Eins".into(),
                    overview: Some("Los.".into()),
                    air_date: Some("2026-01-02".into()),
                    runtime_minutes: Some(45),
                    still: Some("/s.jpg".into()),
                },
                SeasonEpisode {
                    number: 2,
                    title: "Zwei".into(),
                    overview: None,
                    air_date: None,
                    runtime_minutes: None,
                    still: None,
                }
            ]
        );
        assert!(episodes_of(&json!({})).is_empty());
    }

    #[test]
    fn a_name_fits_by_whole_words_and_only_the_last_may_be_unfinished() {
        for typed in [
            "Jenna",
            "ortega",
            "jenna ort",
            "Ortega Jenna",
            " JENNA  ORTEGA ",
        ] {
            assert!(name_fits(typed, "Jenna Ortega"), "{typed}");
        }
        for typed in [
            "jenn",
            "je",
            "",
            "jenna fischer",
            "jen ortega",
            "jenna ortega x",
        ] {
            assert!(!name_fits(typed, "Jenna Ortega"), "{typed}");
        }
        assert!(name_fits("penelope cruz", "Penélope Cruz"));
    }

    #[test]
    fn people_of_a_search_are_known_and_meant() {
        let film = json!([{"id": 1}]);
        let v = json!({"results": [
            {"id": 1, "media_type": "movie", "title": "Jenna"},
            {"id": 2, "media_type": "person", "name": "Jenna Ortega", "known_for": film, "profile_path": "/j.jpg"},
            {"id": 3, "media_type": "person", "name": "Jenna Nobody", "known_for": []},
            {"id": 4, "media_type": "person", "name": "Jennifer Else", "known_for": film},
            {"id": 5, "media_type": "person", "name": "Jenna Other", "known_for": film, "adult": true}]});
        let l = people_of("jenna", &v);
        assert_eq!(l.len(), 1);
        assert_eq!((l[0].id, l[0].profile.as_deref()), (2, Some("/j.jpg")));
    }

    #[test]
    fn parts_come_before_visits_and_talk_shows_stay_away() {
        let v = json!([
            {"id": 1, "media_type": "tv", "name": "Late Night", "genre_ids": [10767], "episode_count": 2, "character": "Self - Guest", "popularity": 900.0},
            {"id": 2, "media_type": "movie", "title": "About Her", "character": "Herself", "popularity": 80.0},
            {"id": 3, "media_type": "movie", "title": "Small", "character": "Ida", "popularity": 3.0},
            {"id": 4, "media_type": "tv", "name": "Long Soap", "character": "Nurse", "episode_count": 1, "popularity": 700.0},
            {"id": 5, "media_type": "movie", "title": "Big", "character": "Selfish Ada", "popularity": 60.0},
            {"id": 6, "media_type": "tv", "name": "Her Show", "genre_ids": [10767], "episode_count": 300, "character": "Self - Host", "popularity": 10.0}]);
        let ids = |v: &Value| -> Vec<i64> {
            v.as_array()
                .unwrap()
                .iter()
                .map(|x| x["id"].as_i64().unwrap())
                .collect()
        };
        assert_eq!(ids(&by_weight(Some(&v))), [5, 6, 3, 4, 2]);
        // Nothing but visits: then they are what there is.
        let only = json!([v[0]]);
        assert_eq!(ids(&by_weight(Some(&only))), [1]);
        assert_eq!(by_weight(None), json!([]));
    }
}
