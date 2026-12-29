//! Age rating of a TMDB or Seerr title, shared by the Seerr age guard and the discover rows.

use serde_json::Value;

/// The age rating out of a Seerr title: German first, then US, the order the library uses.
/// Movies carry `releases.results[].release_dates[].certification`, shows
/// `contentRatings.results[].rating` (the TMDB names are accepted too).
pub fn certification_of(v: &Value, movie: bool) -> Option<String> {
    let results = if movie {
        v.pointer("/releases/results")
            .or_else(|| v.pointer("/release_dates/results"))
    } else {
        v.pointer("/contentRatings/results")
            .or_else(|| v.pointer("/content_ratings/results"))
    }
    .and_then(Value::as_array)?;
    let text = |x: &Value| {
        x.as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    };
    let by = |country: &str| {
        results
            .iter()
            .filter(|r| r.get("iso_3166_1").and_then(Value::as_str) == Some(country))
            .find_map(|r| {
                if movie {
                    r.get("release_dates")
                        .and_then(Value::as_array)?
                        .iter()
                        .find_map(|d| text(&d["certification"]))
                } else {
                    text(&r["rating"])
                }
            })
    };
    by("DE").or_else(|| by("US"))
}
