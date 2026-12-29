//! Trailers on the net: picked from the `videos` part of the one TMDB answer every title asks for
//! anyway, and the one-time early refresh that brings them to a library that is already there.

use engine_domain::{NetTrailer, Result};
use serde_json::Value;

use crate::job::MetaEnv;

/// At most this many per title.
const MAX: usize = 10;
/// Settings key that remembers that the library was asked again for its trailers.
pub const TRAILERS_KEY: &str = "meta.trailers_rev";
/// 2: the state of a series and the producers come with the same answer.
const TRAILERS_REV: u64 = 2;

/// The YouTube trailers of a TMDB `videos` object: the wanted language, then English, then the
/// rest; official ones first, then in TMDB's order (Jellyfin takes YouTube videos too). `None`
/// when the answer has no `videos`: the stored ones stay.
pub fn pick(videos: &Value, wanted: &str) -> Option<Vec<NetTrailer>> {
    let list = videos["results"].as_array()?;
    let mut found: Vec<((u8, bool), NetTrailer)> = list
        .iter()
        .filter(|v| {
            let is = |key: &str, want: &str| {
                v[key]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(want))
            };
            is("site", "YouTube") && is("type", "Trailer")
        })
        .filter_map(|v| {
            let lang = v["iso_639_1"].as_str();
            let rank = match lang {
                Some(l) if l.eq_ignore_ascii_case(wanted) => 0,
                Some(l) if l.eq_ignore_ascii_case("en") => 1,
                _ => 2,
            };
            let unofficial = v["official"].as_bool() == Some(false);
            let t = NetTrailer::new(v["key"].as_str()?, v["name"].as_str().unwrap_or(""), lang)?;
            Some(((rank, unofficial), t))
        })
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    let mut out: Vec<NetTrailer> = Vec::new();
    for (_, t) in found {
        if out.len() < MAX && !out.iter().any(|o| o.key == t.key) {
            out.push(t);
        }
    }
    Some(out)
}

/// The trailers of the NFO first, then the online ones it does not name (Jellyfin joins them too).
/// Of the same video the entry with a name stays.
pub fn join(
    top: Option<Vec<NetTrailer>>,
    base: Option<Vec<NetTrailer>>,
) -> Option<Vec<NetTrailer>> {
    let (Some(mut out), Some(more)) = (top.clone(), base.clone()) else {
        return top.or(base);
    };
    for t in more {
        match out.iter_mut().find(|o| o.key == t.key) {
            Some(o) if o.name.is_empty() => *o = t,
            Some(_) => {}
            None => out.push(t),
        }
    }
    Some(out)
}

/// Films and series that were filled before the engine asked for trailers are read again at the
/// next pass instead of at their weekly refresh: the same request, only earlier. Runs once per
/// server. Returns how many titles were marked.
pub fn refresh_for_trailers(env: &MetaEnv) -> Result<usize> {
    if env.settings.get(TRAILERS_KEY)?.and_then(|v| v.as_u64()) >= Some(TRAILERS_REV) {
        return Ok(0);
    }
    let ids = env
        .meta
        .pending_meta(&["movie", "series"], i64::MAX, u32::MAX)?;
    for chunk in ids.chunks(500) {
        env.meta.mark_meta_stale(chunk)?;
    }
    env.settings
        .set(TRAILERS_KEY, Value::from(TRAILERS_REV), (env.clock)())?;
    Ok(ids.len())
}
