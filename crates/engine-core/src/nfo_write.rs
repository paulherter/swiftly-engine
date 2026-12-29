//! The NFO text of a movie or an episode, as Jellyfin's savers write it (Kodi layout). A file that
//! already exists is merged: the tags this engine owns are rewritten, every other top-level tag
//! (custom or from another tool) is kept as it was. Text is escaped; an existing file with a
//! DOCTYPE or entity declaration is never read for tags.

use engine_domain::{ItemKind, ItemRow, PersonView};

/// Everything the NFO needs besides the item row.
pub struct NfoInput<'a> {
    pub row: &'a ItemRow,
    pub genres: &'a [String],
    pub studios: &'a [String],
    pub people: &'a [PersonView],
    /// Name of the collection (box set) a movie belongs to.
    pub set: Option<String>,
    /// Title of the series an episode belongs to.
    pub show_title: Option<String>,
}

/// Top-level tags this engine writes itself; all others of an existing file survive.
const OWNED: &[&str] = &[
    "title",
    "originaltitle",
    "sorttitle",
    "year",
    "plot",
    "outline",
    "tagline",
    "runtime",
    "mpaa",
    "rating",
    "season",
    "seasonnumber",
    "episode",
    "genre",
    "uniqueid",
    "actor",
    "director",
    "credits",
    "studio",
    "premiered",
    "releasedate",
    "aired",
    "imdbid",
    "tmdbid",
    "tvdbid",
    "set",
    "lockdata",
    "lockedfields",
    "showtitle",
    "id",
];
const MAX_KEPT_BYTES: usize = 256 * 1024;
const MAX_KEPT_TAGS: usize = 2000;

pub fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            c if c.is_control() && !matches!(c, '\n' | '\t') => {}
            c => o.push(c),
        }
    }
    o
}

/// `YYYY-MM-DD` of a Unix time in milliseconds (UTC).
fn date_of(ms: i64) -> String {
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn root_name(kind: ItemKind) -> Option<&'static str> {
    match kind {
        ItemKind::Movie => Some("movie"),
        ItemKind::Episode => Some("episodedetails"),
        ItemKind::Series => Some("tvshow"),
        ItemKind::Season => Some("season"),
        _ => None,
    }
}

/// Renders the file; `existing` is the text of the file already there, if any.
pub fn render_nfo(i: &NfoInput<'_>, existing: Option<&str>) -> Option<String> {
    let row = i.row;
    let root = root_name(row.kind)?;
    let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n");
    x.push_str(&format!("<{root}>\n"));
    let mut tag = |name: &str, v: &str| {
        x.push_str(&format!("  <{name}>{}</{name}>\n", xml_escape(v)));
    };
    tag("title", &row.title);
    if let Some(v) = &row.original_title {
        tag("originaltitle", v);
    }
    tag("sorttitle", &row.sort_title);
    if let Some(v) = &i.show_title {
        tag("showtitle", v);
    }
    if let Some(v) = row.year {
        tag("year", &v.to_string());
    }
    if let Some(v) = &row.overview {
        tag("plot", v);
    }
    if let Some(v) = &row.tagline {
        tag("tagline", v);
    }
    if let Some(ms) = row.runtime_ms.filter(|m| *m > 0) {
        tag("runtime", &(ms / 60_000).to_string());
    }
    if let Some(v) = &row.official_rating {
        tag("mpaa", v);
    }
    if let Some(v) = row.community_rating {
        tag("rating", &format!("{v:.1}"));
    }
    if let Some(n) = &row.numbers {
        if let Some(v) = n.season {
            // season.nfo has `<season>` as its root; the number is `<seasonnumber>` there.
            let name = if row.kind == ItemKind::Season {
                "seasonnumber"
            } else {
                "season"
            };
            tag(name, &v.to_string());
        }
        if let Some(v) = n.episode {
            tag("episode", &v.to_string());
        }
    }
    let date = match row.kind {
        ItemKind::Episode => row
            .numbers
            .as_ref()
            .and_then(|n| n.air_date)
            .or(row.premiere_at),
        _ => row.premiere_at,
    };
    if let Some(ms) = date {
        let d = date_of(ms);
        if row.kind == ItemKind::Episode {
            tag("aired", &d);
        } else {
            tag("premiered", &d);
            tag("releasedate", &d);
        }
    }
    for g in i.genres {
        tag("genre", g);
    }
    for s in i.studios {
        tag("studio", s);
    }
    if let Some(s) = &i.set {
        tag("set", s);
    }
    for p in i.people.iter().filter(|p| p.kind == "director") {
        tag("director", &p.name);
    }
    for p in i.people.iter().filter(|p| p.kind == "writer") {
        tag("credits", &p.name);
    }
    for (p, id) in &row.provider_ids {
        let name = p.as_str();
        x.push_str(&format!(
            "  <uniqueid type=\"{}\">{}</uniqueid>\n",
            xml_escape(name),
            xml_escape(id)
        ));
        if matches!(name, "imdb" | "tmdb" | "tvdb") {
            x.push_str(&format!("  <{name}id>{}</{name}id>\n", xml_escape(id)));
        }
    }
    for (n, p) in i
        .people
        .iter()
        .filter(|p| !matches!(p.kind.as_str(), "director" | "writer"))
        .enumerate()
    {
        x.push_str("  <actor>\n");
        x.push_str(&format!("    <name>{}</name>\n", xml_escape(&p.name)));
        if let Some(r) = &p.role {
            x.push_str(&format!("    <role>{}</role>\n", xml_escape(r)));
        }
        if p.kind == "guest" {
            x.push_str("    <type>GuestStar</type>\n");
        }
        if p.kind == "producer" {
            x.push_str("    <type>Producer</type>\n");
        }
        x.push_str(&format!("    <order>{n}</order>\n"));
        if let Some(t) = p.tmdb_id {
            x.push_str(&format!("    <tmdbid>{t}</tmdbid>\n"));
        }
        x.push_str("  </actor>\n");
    }
    x.push_str("  <lockdata>false</lockdata>\n");
    if !row.locked_fields.is_empty() {
        x.push_str(&format!(
            "  <lockedfields>{}</lockedfields>\n",
            xml_escape(&row.locked_fields.join("|"))
        ));
    }
    if let Some(old) = existing {
        for raw in kept_tags(old, root) {
            x.push_str("  ");
            x.push_str(&raw);
            x.push('\n');
        }
    }
    x.push_str(&format!("</{root}>\n"));
    Some(x)
}

/// The end of a start tag that begins at `from` (index of `>`), quotes respected.
fn tag_end(s: &str, from: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (k, b) in s.as_bytes().iter().enumerate().skip(from) {
        match (quote, *b) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(*b),
            (None, b'>') => return Some(k),
            _ => {}
        }
    }
    None
}

/// The top-level elements of `old` (root `root`) that this engine does not own, as written.
pub fn kept_tags(old: &str, root: &str) -> Vec<String> {
    let lower = old.to_ascii_lowercase();
    if lower.contains("<!doctype") || lower.contains("<!entity") {
        return Vec::new();
    }
    let open = format!("<{root}");
    let Some(start) = old.find(&open) else {
        return Vec::new();
    };
    let Some(gt) = tag_end(old, start) else {
        return Vec::new();
    };
    if old.as_bytes()[gt - 1] == b'/' {
        return Vec::new();
    }
    let close = format!("</{root}>");
    let Some(end) = old.rfind(&close).filter(|e| *e > gt) else {
        return Vec::new();
    };
    let inner = &old[gt + 1..end];
    let (mut out, mut bytes, mut pos) = (Vec::new(), 0usize, 0usize);
    while pos < inner.len() && out.len() < MAX_KEPT_TAGS {
        let Some(rel) = inner[pos..].find('<') else {
            break;
        };
        let at = pos + rel;
        let rest = &inner[at..];
        if rest.starts_with("<!--") {
            pos = rest.find("-->").map_or(inner.len(), |e| at + e + 3);
            continue;
        }
        if rest.starts_with("</") || rest.starts_with("<?") || rest.starts_with("<!") {
            pos = at + 1;
            continue;
        }
        let name: String = rest[1..]
            .chars()
            .take_while(|c| !c.is_whitespace() && !matches!(c, '/' | '>'))
            .collect();
        let Some(open_end) = tag_end(inner, at) else {
            break;
        };
        let elem_end = if inner.as_bytes()[open_end - 1] == b'/' {
            open_end + 1
        } else {
            // Matching close tag, counting nested tags of the same name.
            let (o, c) = (format!("<{name}"), format!("</{name}>"));
            let (mut depth, mut p) = (1usize, open_end + 1);
            let mut found = None;
            while p < inner.len() {
                let next_close = inner[p..].find(&c).map(|k| p + k);
                let next_open = inner[p..].find(&o).map(|k| p + k).filter(|k| {
                    inner[*k + o.len()..]
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_whitespace() || ch == '>' || ch == '/')
                });
                match (next_open, next_close) {
                    (Some(a), Some(b)) if a < b => {
                        depth += 1;
                        p = a + o.len();
                    }
                    (_, Some(b)) => {
                        depth -= 1;
                        p = b + c.len();
                        if depth == 0 {
                            found = Some(p);
                            break;
                        }
                    }
                    _ => break,
                }
            }
            match found {
                Some(e) => e,
                None => break,
            }
        };
        let raw = &inner[at..elem_end];
        pos = elem_end;
        if name.is_empty() || OWNED.contains(&name.to_ascii_lowercase().as_str()) {
            continue;
        }
        bytes += raw.len();
        if bytes > MAX_KEPT_BYTES {
            break;
        }
        out.push(raw.to_owned());
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_civil() {
        assert_eq!(date_of(0), "1970-01-01");
        assert_eq!(date_of(951_782_400_000), "2000-02-29");
        assert_eq!(date_of(1_700_000_000_000), "2023-11-14");
    }

    #[test]
    fn a_producer_is_not_written_as_an_actor() {
        use engine_domain::{Confidence, Id};
        let row = ItemRow {
            id: Id::from_bytes([1; 16]),
            library_id: Id::from_bytes([2; 16]),
            kind: ItemKind::Movie,
            parent_id: None,
            logical_key: "k".into(),
            content_key: "c".into(),
            title: "Film".into(),
            original_title: None,
            sort_title: "film".into(),
            year: None,
            premiere_at: None,
            overview: None,
            tagline: None,
            runtime_ms: None,
            official_rating: None,
            community_rating: None,
            critic_rating: None,
            confidence: Confidence::Strict,
            locked_fields: vec![],
            numbers: None,
            provider_ids: vec![],
            added_at: 0,
            modified_at: 0,
            metadata_at: None,
            missing_since: None,
            files: vec![],
            rev: 1,
        };
        let people = [PersonView {
            person_id: Id::from_bytes([3; 16]),
            name: "Paula Producer".into(),
            kind: "producer".into(),
            role: Some("Executive Producer".into()),
            tmdb_id: None,
        }];
        let text = render_nfo(
            &NfoInput {
                row: &row,
                genres: &[],
                studios: &[],
                people: &people,
                set: None,
                show_title: None,
            },
            None,
        )
        .unwrap_or_default();
        assert!(text.contains("<name>Paula Producer</name>"), "{text}");
        assert!(text.contains("<type>Producer</type>"), "{text}");
    }

    #[test]
    fn custom_tags_survive_and_owned_ones_do_not() {
        let old = "<?xml version=\"1.0\"?>\n<movie>\n <title>Old</title>\n <!-- c -->\n <mytag a=\"x>y\">keep <b>me</b></mytag>\n <actor><name>A</name></actor>\n <flag/>\n <mytag>again</mytag>\n</movie>";
        let k = kept_tags(old, "movie");
        assert_eq!(
            k,
            [
                "<mytag a=\"x>y\">keep <b>me</b></mytag>",
                "<flag/>",
                "<mytag>again</mytag>"
            ]
        );
    }

    #[test]
    fn a_doctype_or_wrong_root_keeps_nothing() {
        assert!(
            kept_tags(
                "<!DOCTYPE x [<!ENTITY a \"b\">]><movie><x>1</x></movie>",
                "movie"
            )
            .is_empty()
        );
        assert!(kept_tags("<tvshow><x>1</x></tvshow>", "movie").is_empty());
        assert!(kept_tags("<movie><x>1</x>", "movie").is_empty());
    }
}
