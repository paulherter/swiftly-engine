//! TMDB search and discover for titles that may not be in the library (M7). Lists answer with
//! cards (id, title, year, poster path, rating); a title answers with its seasons and TVDB id.

use engine_domain::requests::{
    DiscoverCard, RequestKind, SeasonInfo, TitleDetail, TitleFacts, TitlePage, TitlePerson,
};
use serde_json::Value;
use swiftly_net::HttpTransport;

use crate::date::parse_year;
use crate::search_rank;
use crate::tmdb::{TmdbClient, TmdbError, people_of, valid_image_path};

/// Actors of a title's page (the web shows 12, an app may show a few more).
const PAGE_ACTORS: usize = 20;

fn text(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// The entries of a TMDB list; `kind` fills a missing `media_type` (single-type searches have none).
fn typed(v: &Value, kind: &str) -> Vec<Value> {
    let mut out: Vec<Value> = v
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !kind.is_empty() {
        for e in &mut out {
            if let Some(o) = e.as_object_mut() {
                o.entry("media_type").or_insert_with(|| kind.into());
            }
        }
    }
    out
}

/// One list entry; `None` for people, entries without id or title.
pub fn parse_card(v: &Value, default: Option<RequestKind>) -> Option<DiscoverCard> {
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
    let title = text(v, title_key)?;
    Some(DiscoverCard {
        kind,
        tmdb_id: v.get("id").and_then(Value::as_i64)?,
        title,
        release_date: text(v, date_key).and_then(|d| engine_domain::requests::iso_date(&d)),
        year: text(v, date_key).and_then(|d| parse_year(&d)),
        poster: text(v, "poster_path").filter(|p| valid_image_path(p)),
        overview: text(v, "overview"),
        rating: v
            .get("vote_average")
            .and_then(Value::as_f64)
            .filter(|r| *r > 0.0),
    })
}

fn cards(v: &Value, default: Option<RequestKind>) -> Vec<DiscoverCard> {
    v.get("results")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|c| parse_card(c, default)).collect())
        .unwrap_or_default()
}

/// Seasons with their aired episode counts. Specials (season 0) are left out; the season that is
/// airing counts only up to the last aired episode.
pub fn parse_detail(kind: RequestKind, v: &Value) -> Option<TitleDetail> {
    let card = parse_card(v, Some(kind))?;
    let mut seasons = Vec::new();
    let mut specials = None;
    if kind == RequestKind::Tv {
        let last = v.get("last_episode_to_air");
        let last_season = last
            .and_then(|l| l.get("season_number"))
            .and_then(Value::as_u64);
        let last_ep = last
            .and_then(|l| l.get("episode_number"))
            .and_then(Value::as_u64);
        let running = v.get("in_production").and_then(Value::as_bool) == Some(true);
        for s in v
            .get("seasons")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let number = s.get("season_number").and_then(Value::as_u64)?;
            let total = s.get("episode_count").and_then(Value::as_u64).unwrap_or(0);
            let aired = match (running, last_season, last_ep) {
                (_, Some(ls), _) if number > ls => 0,
                (true, Some(ls), Some(le)) if number == ls => total.min(le),
                _ => total,
            };
            let info = SeasonInfo {
                number: u32::try_from(number).ok()?,
                episodes: u32::try_from(aired).unwrap_or(0),
                total: u32::try_from(total).unwrap_or(0),
                air_date: text(s, "air_date").and_then(|d| engine_domain::requests::iso_date(&d)),
            };
            if number == 0 {
                specials = Some(info);
            } else {
                seasons.push(info);
            }
        }
    }
    Some(TitleDetail {
        anime: is_anime(v),
        facts: facts_of(kind, v),
        page: page_of(kind, v),
        card,
        tvdb_id: v
            .get("external_ids")
            .and_then(|e| e.get("tvdb_id"))
            .and_then(Value::as_i64),
        seasons,
        specials,
    })
}

/// What the page of the title shows: wide picture, runtime, genres, age rating, directors and cast.
fn page_of(kind: RequestKind, v: &Value) -> TitlePage {
    let mut actors = 0;
    let people = people_of(&v["credits"])
        .unwrap_or_default()
        .into_iter()
        .filter(|p| match p.kind.as_str() {
            "director" => true,
            "actor" => {
                actors += 1;
                actors <= PAGE_ACTORS
            }
            _ => false,
        })
        .filter_map(|p| {
            Some(TitlePerson {
                // Without its number a person has no page to open.
                id: p.tmdb_id.filter(|i| *i > 0)?,
                name: p.name,
                kind: p.kind,
                role: p.role,
                profile: p.profile,
            })
        })
        .collect();
    TitlePage {
        backdrop: text(v, "backdrop_path").filter(|p| valid_image_path(p)),
        runtime_minutes: v
            .get("runtime")
            .and_then(Value::as_u64)
            .and_then(|m| u32::try_from(m).ok())
            .filter(|m| *m > 0),
        genres: v
            .get("genres")
            .and_then(Value::as_array)
            .map(|l| l.iter().filter_map(|g| text(g, "name")).collect())
            .unwrap_or_default(),
        certification: engine_requests::certification_of(v, kind == RequestKind::Movie),
        people,
        // They go by the server's language, which only the client knows.
        remote_trailers: Vec::new(),
    }
}

/// Genre ids, original language and keyword ids of a TMDB title (for the override rules), and its age rating.
fn facts_of(kind: RequestKind, v: &Value) -> TitleFacts {
    let ids = |list: Option<&Vec<Value>>| -> Vec<i64> {
        list.map(|l| {
            l.iter()
                .filter_map(|x| x.get("id").and_then(Value::as_i64))
                .collect()
        })
        .unwrap_or_default()
    };
    let kw = v.get("keywords");
    TitleFacts {
        rating: engine_requests::certification_of(v, kind == RequestKind::Movie),
        genres: ids(v.get("genres").and_then(Value::as_array)),
        language: v
            .get("original_language")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase),
        keywords: ids(kw
            .and_then(|k| k.get("results").or_else(|| k.get("keywords")))
            .and_then(Value::as_array)),
    }
}

/// TMDB keyword 210024 is "anime"; a Japanese animation counts too (many entries lack the keyword).
fn is_anime(v: &Value) -> bool {
    let kw = v.get("keywords");
    // Shows list them under `results`, movies under `keywords`.
    let list = kw
        .and_then(|k| k.get("results").or_else(|| k.get("keywords")))
        .and_then(Value::as_array);
    let keyword = list.is_some_and(|l| {
        l.iter()
            .any(|k| k.get("id").and_then(Value::as_i64) == Some(210_024))
    });
    let animation = v.get("genres").and_then(Value::as_array).is_some_and(|g| {
        g.iter()
            .any(|x| x.get("id").and_then(Value::as_i64) == Some(16))
    });
    let japanese = v.get("original_language").and_then(Value::as_str) == Some("ja");
    keyword || (animation && japanese)
}

impl<T: HttpTransport> TmdbClient<T> {
    pub async fn discover_search(
        &self,
        query: &str,
        page: u32,
    ) -> Result<Vec<DiscoverCard>, TmdbError> {
        Ok(cards(&self.search_ranked(query, page).await?, None))
    }

    /// TMDB `search/multi` shaped answer, best match first: a year in the text (`Dune 2021`) filters,
    /// a typo (`Gladiater`) is searched around, and the exact title beats a louder neighbour. Page 1
    /// only; later pages are TMDB's own.
    pub async fn search_ranked(&self, query: &str, page: u32) -> Result<Value, TmdbError> {
        let p = page.clamp(1, 20);
        let page_s = p.to_string();
        let q = search_rank::parse(query);
        let multi = |text: &str| {
            let (text, page_s) = (text.to_owned(), page_s.clone());
            async move {
                self.json(
                    "search/multi",
                    &[
                        ("query", &text),
                        ("page", &page_s),
                        ("include_adult", "false"),
                    ],
                )
                .await
            }
        };
        let mut first = multi(query.trim()).await?;
        if p > 1 {
            return Ok(first);
        }
        let mut items: Vec<Value> = first
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // A year in the text: the same words as movie and as show of that year (best effort).
        if let Some(y) = q.year {
            let y = y.to_string();
            for (path, key, kind) in [
                ("search/movie", "primary_release_year", "movie"),
                ("search/tv", "first_air_date_year", "tv"),
            ] {
                if let Ok(v) = self
                    .json(
                        path,
                        &[
                            ("query", &q.text_raw),
                            ("page", "1"),
                            ("include_adult", "false"),
                            (key, &y),
                        ],
                    )
                    .await
                {
                    search_rank::merge(&mut items, typed(&v, kind));
                }
            }
            if q.full != q.text
                && let Ok(v) = multi(&q.text_raw).await
            {
                search_rank::merge(&mut items, typed(&v, ""));
            }
        }
        // Nothing convincing: look around the typo (best effort, stops at the first good hit).
        if q.full.chars().count() >= 4 && !search_rank::convincing(&items, &q) {
            for f in search_rank::fallback_queries(&q) {
                if let Ok(v) = multi(&f).await {
                    search_rank::merge(&mut items, typed(&v, ""));
                }
                if search_rank::convincing(&items, &q) {
                    break;
                }
            }
        }
        let n = items.len();
        let ranked = search_rank::rank(items, &q);
        if let Some(o) = first.as_object_mut() {
            o.insert("results".into(), Value::Array(ranked));
            if n > 20 {
                o.insert("total_results".into(), n.into());
            }
        }
        Ok(first)
    }

    pub async fn discover_trending(&self) -> Result<Vec<DiscoverCard>, TmdbError> {
        Ok(cards(&self.json("trending/all/week", &[]).await?, None))
    }

    pub async fn discover_popular(
        &self,
        kind: RequestKind,
    ) -> Result<Vec<DiscoverCard>, TmdbError> {
        let path = match kind {
            RequestKind::Movie => "movie/popular",
            RequestKind::Tv => "tv/popular",
        };
        Ok(cards(&self.json(path, &[]).await?, Some(kind)))
    }

    /// Movies in cinemas soon, series on the air.
    pub async fn discover_upcoming(
        &self,
        kind: RequestKind,
    ) -> Result<Vec<DiscoverCard>, TmdbError> {
        let path = match kind {
            RequestKind::Movie => "movie/upcoming",
            RequestKind::Tv => "tv/on_the_air",
        };
        Ok(cards(&self.json(path, &[]).await?, Some(kind)))
    }

    pub async fn discover_detail(
        &self,
        kind: RequestKind,
        id: i64,
    ) -> Result<TitleDetail, TmdbError> {
        let path = match kind {
            RequestKind::Movie => format!("movie/{id}"),
            RequestKind::Tv => format!("tv/{id}"),
        };
        let rating = match kind {
            RequestKind::Movie => "release_dates",
            RequestKind::Tv => "content_ratings",
        };
        let parts = ["credits", "external_ids", "keywords", rating, "videos"];
        let languages = self.image_languages();
        let (v, missing) = self
            .with_parts(&path, &parts, &[("include_video_language", &languages)])
            .await?;
        // Sonarr and the blocklist go by the TVDB id: without it the show would be asked for as another one.
        if kind == RequestKind::Tv && missing.contains(&"external_ids") {
            return Err(TmdbError::Parse);
        }
        let mut d = parse_detail(kind, &v).ok_or(TmdbError::Parse)?;
        d.page.remote_trailers =
            crate::trailers::pick(&v["videos"], &self.short_language()).unwrap_or_default();
        Ok(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_card_keeps_a_future_release_date() {
        let m = parse_card(
            &json!({"media_type": "movie", "id": 1, "title": "Soon", "release_date": "2026-12-16"}),
            None,
        )
        .unwrap();
        assert_eq!(m.release_date.as_deref(), Some("2026-12-16"));
        assert_eq!(m.year, Some(2026));
        let t = parse_card(
            &json!({"id": 2, "name": "Show", "first_air_date": "2027-01-05"}),
            Some(RequestKind::Tv),
        )
        .unwrap();
        assert_eq!(t.release_date.as_deref(), Some("2027-01-05"));
    }

    #[test]
    fn an_odd_or_missing_date_is_no_date() {
        for d in ["", "2026", "2026-13-01", "20261216xx", "abcd-ef-gh"] {
            let c = parse_card(
                &json!({"media_type": "movie", "id": 1, "title": "X", "release_date": d}),
                None,
            )
            .unwrap();
            assert_eq!(c.release_date, None, "{d:?}");
        }
        let c = parse_card(&json!({"media_type": "movie", "id": 1, "title": "X"}), None).unwrap();
        assert_eq!(c.release_date, None);
    }

    #[test]
    fn a_detail_knows_its_age_rating() {
        let film = json!({"id": 1, "title": "X", "release_dates": {"results": [
            {"iso_3166_1": "US", "release_dates": [{"certification": "R"}]},
            {"iso_3166_1": "DE", "release_dates": [{"certification": ""}, {"certification": "16"}]}]}});
        let rating = |k, v: &Value| parse_detail(k, v).unwrap().facts.rating;
        assert_eq!(rating(RequestKind::Movie, &film).as_deref(), Some("16"));
        let show = json!({"id": 2, "name": "S", "content_ratings": {"results": [
            {"iso_3166_1": "US", "rating": "TV-MA"}]}});
        assert_eq!(rating(RequestKind::Tv, &show).as_deref(), Some("TV-MA"));
        assert_eq!(
            rating(RequestKind::Movie, &json!({"id": 3, "title": "Y"})),
            None
        );
    }

    #[test]
    fn a_detail_carries_what_its_page_shows() {
        let v = json!({"id": 1, "title": "X", "backdrop_path": "/wide.jpg", "runtime": 93,
            "genres": [{"id": 18, "name": "Drama"}, {"id": 53, "name": "Thriller"}],
            "release_dates": {"results": [
                {"iso_3166_1": "DE", "release_dates": [{"certification": "16"}]}]},
            "credits": {
                "cast": [
                    {"id": 7, "name": "Ada", "character": "Cairo", "profile_path": "/ada.jpg"},
                    {"id": 8, "name": "Ben", "character": "", "profile_path": "../../x.jpg"},
                    {"name": "No number", "character": "Extra"}],
                "crew": [
                    {"id": 9, "name": "Cleo", "job": "Director", "department": "Directing"},
                    {"id": 10, "name": "Dan", "job": "Producer", "department": "Production"}]}});
        let p = parse_detail(RequestKind::Movie, &v).unwrap().page;
        assert_eq!(p.backdrop.as_deref(), Some("/wide.jpg"));
        assert_eq!(p.runtime_minutes, Some(93));
        assert_eq!(p.genres, ["Drama", "Thriller"]);
        assert_eq!(p.certification.as_deref(), Some("16"));
        let people: Vec<_> = p
            .people
            .iter()
            .map(|x| {
                (
                    x.id,
                    x.kind.as_str(),
                    x.role.as_deref(),
                    x.profile.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            people,
            [
                (9, "director", None, None),
                (7, "actor", Some("Cairo"), Some("/ada.jpg")),
                (8, "actor", None, None)
            ]
        );
        // On the wire the page stands beside the card; a title TMDB says little about adds nothing.
        let json = serde_json::to_value(parse_detail(RequestKind::Movie, &v).unwrap()).unwrap();
        assert_eq!(json["people"][1]["name"], "Ada");
        assert_eq!(json["runtimeMinutes"], 93);
        let bare = parse_detail(RequestKind::Movie, &json!({"id": 2, "title": "Y"})).unwrap();
        assert_eq!(bare.page, TitlePage::default());
        assert!(serde_json::to_value(bare).unwrap().get("people").is_none());
    }

    #[test]
    fn a_long_cast_ends_after_twenty() {
        let cast: Vec<Value> = (1..=40)
            .map(|n| json!({"id": n, "name": format!("Actor {n}")}))
            .collect();
        let v = json!({"id": 1, "name": "S", "credits": {"cast": cast}});
        let p = parse_detail(RequestKind::Tv, &v).unwrap().page;
        assert_eq!(p.people.len(), PAGE_ACTORS);
        assert_eq!(p.people[0].id, 1);
    }

    #[test]
    fn seasons_carry_totals_air_dates_and_specials_apart() {
        let v = json!({"id": 5, "name": "S", "first_air_date": "2024-01-01",
            "in_production": true,
            "last_episode_to_air": {"season_number": 2, "episode_number": 3},
            "seasons": [
                {"season_number": 0, "episode_count": 4, "air_date": "2023-12-01"},
                {"season_number": 1, "episode_count": 8, "air_date": "2024-01-01"},
                {"season_number": 2, "episode_count": 10, "air_date": "2026-11-01"},
                {"season_number": 3, "episode_count": 10, "air_date": "2027-02-01"}]});
        let d = parse_detail(RequestKind::Tv, &v).unwrap();
        let s: Vec<_> = d
            .seasons
            .iter()
            .map(|s| (s.number, s.episodes, s.total))
            .collect();
        assert_eq!(s, [(1, 8, 8), (2, 3, 10), (3, 0, 10)]);
        assert_eq!(d.seasons[2].air_date.as_deref(), Some("2027-02-01"));
        let sp = d.specials.unwrap();
        assert_eq!((sp.number, sp.total), (0, 4));
    }
}
