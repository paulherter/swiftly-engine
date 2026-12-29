//! Book sidecar files: Calibre/EPUB `.opf` and Audiobookshelf's `metadata.json`. Pure parsing of
//! bytes; no address found inside is ever fetched (ARCHITECTURE.md 2.4 H10).

use engine_domain::BookMeta;
use quick_xml::Reader;
use quick_xml::events::Event;

const MAX_TEXT: usize = 8 * 1024;
const MAX_EVENTS: usize = 20_000;

/// What a sidecar says about one book.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sidecar {
    pub title: Option<String>,
    pub year: Option<i32>,
    pub description: Option<String>,
    pub genres: Vec<String>,
    pub meta: BookMeta,
}

fn clean(s: &str) -> Option<String> {
    let t: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let t: String = t.chars().take(MAX_TEXT).collect();
    (!t.is_empty()).then_some(t)
}

fn year_of(s: &str) -> Option<i32> {
    let y: i32 = s.trim().get(..4)?.parse().ok()?;
    (1000..=2100).contains(&y).then_some(y)
}

/// `Name #3` or `Name 3` at the end of a series text.
fn series_split(s: &str) -> (String, Option<f64>) {
    if let Some((name, no)) = s.rsplit_once('#')
        && let Ok(n) = no.trim().parse::<f64>()
    {
        return (name.trim().to_owned(), Some(n));
    }
    (s.trim().to_owned(), None)
}

/// Audiobookshelf's `metadata.json`.
pub fn parse_metadata_json(bytes: &[u8]) -> Option<Sidecar> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let o = v.as_object()?;
    let text = |k: &str| o.get(k).and_then(|x| x.as_str()).and_then(clean);
    let list = |k: &str| -> Vec<String> {
        o.get(k)
            .and_then(|x| x.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|i| i.as_str().and_then(clean))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut s = Sidecar {
        title: text("title"),
        description: text("description"),
        genres: list("genres"),
        year: o
            .get("publishedYear")
            .and_then(|y| {
                y.as_str()
                    .map(str::to_owned)
                    .or_else(|| y.as_i64().map(|n| n.to_string()))
            })
            .and_then(|y| year_of(&y)),
        ..Sidecar::default()
    };
    s.meta.author = list("authors").first().cloned();
    s.meta.narrator = list("narrators").first().cloned();
    if let Some((name, no)) = list("series").first().map(|x| series_split(x)) {
        s.meta.series = Some(name);
        s.meta.series_no = no;
    }
    s.meta.isbn = text("isbn");
    s.meta.asin = text("asin");
    s.meta.language = text("language");
    s.meta.publisher = text("publisher");
    (s.title.is_some() || !s.meta.is_empty()).then_some(s)
}

/// A Calibre or EPUB package document (`content.opf`, `metadata.opf`, `<name>.opf`).
pub fn parse_opf(bytes: &[u8]) -> Option<Sidecar> {
    if bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    let mut r = Reader::from_reader(bytes);
    let mut s = Sidecar::default();
    let mut stack: Vec<String> = Vec::new();
    // `(scheme)` of the identifier being read.
    let mut scheme = String::new();
    let mut text = String::new();
    let mut series_no: Option<f64> = None;
    for _ in 0..MAX_EVENTS {
        match r.read_event().ok()? {
            Event::DocType(_) => return None,
            Event::Eof => break,
            ev @ (Event::Start(_) | Event::Empty(_)) => {
                let empty = matches!(ev, Event::Empty(_));
                let (Event::Start(e) | Event::Empty(e)) = ev else {
                    continue;
                };
                let name = e.local_name().as_ref().to_lowercase();
                let attr = |key: &str| -> Option<String> {
                    e.attributes().flatten().find_map(|a| {
                        (a.key.local_name().as_ref().to_lowercase() == key)
                            .then(|| a.value.to_string())
                    })
                };
                if name == "meta" {
                    let n = attr("name").unwrap_or_default();
                    let c = attr("content").and_then(|c| clean(&c));
                    match (n.as_str(), c) {
                        ("calibre:series", Some(c)) => s.meta.series = Some(c),
                        ("calibre:series_index", Some(c)) => series_no = c.parse().ok(),
                        _ => {}
                    }
                }
                scheme = attr("scheme").unwrap_or_default().to_lowercase();
                text.clear();
                if !empty {
                    stack.push(name);
                }
            }
            Event::Text(t) => {
                if text.len() < MAX_TEXT {
                    text.push_str(t.as_ref());
                }
            }
            Event::CData(t) => {
                if text.len() < MAX_TEXT {
                    text.push_str(t.as_ref());
                }
            }
            Event::End(_) => {
                let name = stack.pop().unwrap_or_default();
                let val = clean(&text);
                if let Some(v) = val {
                    match name.as_str() {
                        "title" if s.title.is_none() => s.title = Some(v),
                        "creator" if s.meta.author.is_none() => s.meta.author = Some(v),
                        "language" if s.meta.language.is_none() => s.meta.language = Some(v),
                        "publisher" if s.meta.publisher.is_none() => s.meta.publisher = Some(v),
                        "description" if s.description.is_none() => s.description = Some(v),
                        "subject" if s.genres.len() < 10 => s.genres.push(v),
                        "date" if s.year.is_none() => s.year = year_of(&v),
                        "identifier" => {
                            let l = v.to_lowercase();
                            let digits = l
                                .trim_start_matches("urn:isbn:")
                                .trim_start_matches("isbn:");
                            if (scheme == "isbn"
                                || l.starts_with("urn:isbn:")
                                || l.starts_with("isbn:"))
                                && s.meta.isbn.is_none()
                            {
                                s.meta.isbn = Some(digits.to_owned());
                            } else if (scheme == "asin"
                                || scheme == "mobi-asin"
                                || l.starts_with("asin:"))
                                && s.meta.asin.is_none()
                            {
                                s.meta.asin = Some(l.trim_start_matches("asin:").to_uppercase());
                            } else if scheme.is_empty()
                                && s.meta.isbn.is_none()
                                && engine_domain::book::normalize_isbn(&v).is_some()
                            {
                                s.meta.isbn = Some(v);
                            }
                        }
                        _ => {}
                    }
                }
                text.clear();
            }
            _ => {}
        }
    }
    s.meta.series_no = series_no;
    (s.title.is_some() || !s.meta.is_empty()).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opf_gives_title_author_ids_and_series() {
        let opf = br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf"><metadata
 xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
 <dc:title>The Hobbit</dc:title><dc:creator opf:role="aut">J. R. R. Tolkien</dc:creator>
 <dc:identifier opf:scheme="ISBN">978-0-261-10235-4</dc:identifier><dc:language>en</dc:language>
 <dc:date>1937-09-21</dc:date><dc:subject>Fantasy</dc:subject>
 <meta name="calibre:series" content="Middle-earth"/><meta name="calibre:series_index" content="1.0"/>
 </metadata></package>"#;
        let s = parse_opf(opf).unwrap();
        assert_eq!(s.title.as_deref(), Some("The Hobbit"));
        assert_eq!(s.meta.author.as_deref(), Some("J. R. R. Tolkien"));
        assert_eq!(s.meta.isbn.as_deref(), Some("978-0-261-10235-4"));
        assert_eq!(s.year, Some(1937));
        assert_eq!(s.meta.series.as_deref(), Some("Middle-earth"));
        assert_eq!(s.meta.series_no, Some(1.0));
        assert_eq!(s.genres, ["Fantasy"]);
    }

    #[test]
    fn metadata_json_of_audiobookshelf() {
        let j = br#"{"title":"Dune","authors":["Frank Herbert"],"narrators":["Scott Brick"],
 "series":["Dune #1"],"publishedYear":"1965","asin":"B002V0QK4C","genres":["Sci-Fi"]}"#;
        let s = parse_metadata_json(j).unwrap();
        assert_eq!(s.meta.narrator.as_deref(), Some("Scott Brick"));
        assert_eq!(
            (s.meta.series.as_deref(), s.meta.series_no),
            (Some("Dune"), Some(1.0))
        );
        assert_eq!(s.year, Some(1965));
        assert!(parse_metadata_json(b"not json").is_none());
        assert!(parse_opf(b"<!DOCTYPE x [<!ENTITY a 'b'>]><package/>").is_none());
    }
}
