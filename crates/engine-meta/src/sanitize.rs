//! Provider text limits, applied in one place before `apply_meta` (SEC-73). NFO and TMDB data both
//! pass through here, so no single field can fill the database.

use engine_domain::MetaPatch;

pub const MAX_OVERVIEW: usize = 10_000;
pub const MAX_NAME: usize = 512;
pub const MAX_LIST: usize = 500;

/// Control characters go (newline and tab stay in long text), then the text is cut to `max` characters.
fn clean(s: &str, max: usize, multiline: bool) -> String {
    s.chars()
        .filter(|c| !c.is_control() || (multiline && matches!(c, '\n' | '\t')))
        .take(max)
        .collect()
}

fn opt(v: &mut Option<String>, max: usize, multiline: bool) {
    if let Some(s) = v.as_mut() {
        *s = clean(s, max, multiline);
        if s.trim().is_empty() {
            *v = None;
        }
    }
}

/// A list of short names as it may be stored.
pub(crate) fn names(l: &[String]) -> Vec<String> {
    l.iter()
        .map(|s| clean(s, MAX_NAME, false))
        .filter(|s| !s.trim().is_empty())
        .take(MAX_LIST)
        .collect()
}

fn list(v: &mut Option<Vec<String>>) {
    if let Some(l) = v.as_mut() {
        *l = names(l);
        if l.is_empty() {
            *v = None;
        }
    }
}

pub fn sanitize(p: &mut MetaPatch) {
    opt(&mut p.title, MAX_NAME, false);
    opt(&mut p.original_title, MAX_NAME, false);
    opt(&mut p.tagline, MAX_NAME, false);
    opt(&mut p.official_rating, 64, false);
    opt(&mut p.overview, MAX_OVERVIEW, true);
    list(&mut p.genres);
    list(&mut p.studios);
    if let Some(people) = p.people.as_mut() {
        people.truncate(MAX_LIST);
        for c in people.iter_mut() {
            c.name = clean(&c.name, MAX_NAME, false);
            opt(&mut c.role, MAX_NAME, false);
        }
        people.retain(|c| !c.name.trim().is_empty());
        if people.is_empty() {
            p.people = None;
        }
    }
    for (_, id) in &mut p.provider_ids {
        *id = clean(id, 64, false);
    }
    p.provider_ids.retain(|(_, id)| !id.is_empty());
    p.provider_ids.truncate(16);
    if let Some(c) = p.collection.as_mut() {
        c.name = clean(&c.name, MAX_NAME, false);
        c.tmdb_id = clean(&c.tmdb_id, 20, false);
    }
}
