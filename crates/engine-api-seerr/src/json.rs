//! JSON helpers: TMDB's snake_case keys become Seerr's camelCase, and ids become Seerr's numbers.

use serde_json::{Map, Value};

use engine_domain::Id;
use engine_domain::requests::RequestKind;

/// `poster_path` -> `posterPath`, all the way down.
pub fn camelize(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .map(|(k, v)| (camel(&k), camelize(v)))
                .collect::<Map<_, _>>(),
        ),
        Value::Array(a) => Value::Array(a.into_iter().map(camelize).collect()),
        o => o,
    }
}

fn camel(k: &str) -> String {
    let mut out = String::with_capacity(k.len());
    let mut up = false;
    for c in k.chars() {
        if c == '_' {
            up = !out.is_empty();
        } else if up {
            out.extend(c.to_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// A stable positive number below 2^48 for an id: its last 12 hex digits (the random part).
pub fn num(id: Id) -> i64 {
    let s = id.to_string();
    let tail = &s[s.len().saturating_sub(12)..];
    i64::from_str_radix(tail, 16).unwrap_or(0)
}

/// Seerr's media id of a title: reversible, no table.
pub fn media_id(kind: RequestKind, tmdb: i64) -> i64 {
    tmdb * 2 + i64::from(kind == RequestKind::Tv)
}

pub fn media_from_id(n: i64) -> Option<(RequestKind, i64)> {
    if n <= 0 {
        return None;
    }
    let kind = if n % 2 == 1 {
        RequestKind::Tv
    } else {
        RequestKind::Movie
    };
    Some((kind, n / 2))
}

/// ISO 8601 UTC with milliseconds, from Unix milliseconds.
pub fn iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        ms.rem_euclid(1000)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_dates() {
        let v = camelize(
            serde_json::json!({"poster_path": 1, "a": [{"vote_average": 2}], "iso_639_1": 3}),
        );
        assert_eq!(v["posterPath"], 1);
        assert_eq!(v["a"][0]["voteAverage"], 2);
        assert_eq!(v["iso6391"], 3);
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_000_000_000_123), "2001-09-09T01:46:40.123Z");
    }

    #[test]
    fn media_ids_round_trip() {
        for (k, id) in [(RequestKind::Movie, 603), (RequestKind::Tv, 603)] {
            assert_eq!(media_from_id(media_id(k, id)), Some((k, id)));
        }
        assert_eq!(media_from_id(0), None);
    }
}
