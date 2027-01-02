//! Kodi NFO reader (movie, tvshow, episodedetails, album, artist).
//!
//! Untrusted input (SECURITY.md 2.20): a DOCTYPE is refused outright, so no entity is ever defined or
//! expanded (billion laughs, XXE); only the five predefined entities and numeric character references
//! are decoded; any other `&name;` is dropped. Input size, nesting depth, element count, text length
//! and list lengths are capped. Nothing in an NFO is fetched: `<thumb>`/`<fanart>` URLs are skipped.

use engine_domain::{MetaPatch, NetTrailer, PersonCredit, Provider};
use quick_xml::Reader;
use quick_xml::events::Event;

pub const MAX_BYTES: usize = 1 << 20;
pub const MAX_DEPTH: usize = 24;
pub const MAX_ELEMENTS: usize = 20_000;
pub const MAX_TEXT: usize = 64 * 1024;
pub const MAX_LIST: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NfoKind {
    Movie,
    TvShow,
    /// `<season>` (season.nfo).
    Season,
    Episode,
    Album,
    Artist,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NfoError {
    #[error("nfo is larger than {MAX_BYTES} bytes")]
    TooBig,
    #[error("nfo has a DOCTYPE")]
    Doctype,
    #[error("nfo is nested too deep")]
    TooDeep,
    #[error("nfo has too many elements")]
    TooMany,
    #[error("nfo is not well-formed XML")]
    Malformed,
    #[error("nfo root is not a Kodi type")]
    UnknownRoot,
}

/// The `<actor>` being read.
#[derive(Default)]
struct Actor {
    name: Option<String>,
    role: Option<String>,
    guest: bool,
    producer: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Nfo {
    pub kind: Option<NfoKind>,
    /// The file ends before its root does: it was still being written.
    pub cut_off: bool,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub sort_title: Option<String>,
    pub year: Option<i32>,
    pub premiered: Option<String>,
    pub plot: Option<String>,
    /// Short summary; used only when there is no `<plot>`.
    pub outline: Option<String>,
    pub tagline: Option<String>,
    pub runtime_min: Option<u32>,
    pub mpaa: Option<String>,
    pub rating: Option<f64>,
    pub genres: Vec<String>,
    /// `<tag>`; of music `<style>` as well, which is where Jellyfin writes them.
    pub tags: Vec<String>,
    pub studios: Vec<String>,
    pub directors: Vec<String>,
    pub writers: Vec<String>,
    pub actors: Vec<(String, Option<String>)>,
    /// Actors with `<type>GuestStar</type>`.
    pub guests: Vec<(String, Option<String>)>,
    /// Entries with `<type>Producer</type>` (Jellyfin writes every other crew member as an actor).
    pub producers: Vec<(String, Option<String>)>,
    /// `<status>` of a series.
    pub status: Option<String>,
    pub ids: Vec<(Provider, String)>,
    pub collection: Option<String>,
    /// YouTube videos named by `<trailer>`, only linked to like the online ones.
    pub trailers: Vec<NetTrailer>,
    pub artist: Option<String>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    /// Specials: `<airsbefore_season>`, `<airsbefore_episode>`, `<airsafter_season>` (Jellyfin) or
    /// Kodi's `<displayseason>` / `<displayepisode>` (same meaning as airs-before).
    pub airs_before_season: Option<u32>,
    pub airs_before_episode: Option<u32>,
    pub airs_after_season: Option<u32>,
}

fn push_cap(list: &mut Vec<String>, v: String) {
    if !v.is_empty() && list.len() < MAX_LIST && !list.contains(&v) {
        list.push(v);
    }
}

fn decode_ref(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let n = name.strip_prefix('#')?;
            let code = match n.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => n.parse().ok()?,
            };
            char::from_u32(code).filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        }
    }
}

/// Parses the bytes of an NFO.
/// Whether this is meant for a media center at all: release groups put a text picture with the same
/// ending beside a film.
pub fn is_ours(bytes: &[u8]) -> bool {
    const ROOTS: [&str; 6] = [
        "<movie",
        "<tvshow",
        "<episodedetails",
        "<season",
        "<album",
        "<artist",
    ];
    let text = plain(bytes);
    ROOTS.iter().any(|r| text.contains(r))
}

/// Nothing is in it but the line every XML file begins with: it may still be on its way.
pub fn is_empty(bytes: &[u8]) -> bool {
    let text = plain(bytes);
    let text = text.trim_start_matches(|c: char| !c.is_ascii_graphic());
    text.is_empty() || (text.starts_with("<?xml") && text.matches('<').count() == 1)
}

/// Lower case and without the zeros, so UTF-16 reads like the rest.
fn plain(bytes: &[u8]) -> String {
    let text: Vec<u8> = bytes.iter().copied().filter(|b| *b != 0).collect();
    String::from_utf8_lossy(&text).to_lowercase()
}

pub fn parse(bytes: &[u8]) -> Result<Nfo, NfoError> {
    if bytes.len() > MAX_BYTES {
        return Err(NfoError::TooBig);
    }
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    reader.config_mut().check_end_names = true;
    let mut nfo = Nfo::default();
    let mut path: Vec<String> = Vec::new();
    let mut text = String::new();
    let mut elements = 0usize;
    let mut cur_actor = Actor::default();
    let mut uid_type: Option<String> = None;
    let mut buf = Vec::new();
    let mut root_seen = false;
    loop {
        let ev = reader
            .read_event_into(&mut buf)
            .map_err(|_| NfoError::Malformed)?;
        match ev {
            Event::DocType(_) => return Err(NfoError::Doctype),
            Event::Empty(_) => {
                // Nothing in an empty element is used; it has no End event either.
                elements += 1;
                if elements > MAX_ELEMENTS {
                    return Err(NfoError::TooMany);
                }
            }
            Event::Start(e) => {
                elements += 1;
                if elements > MAX_ELEMENTS {
                    return Err(NfoError::TooMany);
                }
                let name = e.local_name().as_ref().to_lowercase();
                if path.len() >= MAX_DEPTH {
                    return Err(NfoError::TooDeep);
                }
                if !root_seen {
                    root_seen = true;
                    nfo.kind = Some(match name.as_str() {
                        "movie" => NfoKind::Movie,
                        "tvshow" => NfoKind::TvShow,
                        "season" => NfoKind::Season,
                        "episodedetails" => NfoKind::Episode,
                        "album" => NfoKind::Album,
                        "artist" => NfoKind::Artist,
                        _ => return Err(NfoError::UnknownRoot),
                    });
                }
                uid_type = None;
                if name == "uniqueid" {
                    for a in e.attributes().flatten() {
                        if a.key.local_name().as_ref() == "type" {
                            uid_type = Some(a.value.to_lowercase());
                        }
                    }
                }
                if name == "actor" {
                    cur_actor = Actor::default();
                }
                path.push(name);
                text.clear();
            }
            Event::End(_) => {
                let leaf = std::mem::take(&mut text);
                finish(
                    &mut nfo,
                    &path,
                    leaf.trim(),
                    uid_type.as_deref(),
                    &mut cur_actor,
                );
                path.pop();
                uid_type = None;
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
            Event::GeneralRef(r) => {
                if text.len() < MAX_TEXT
                    && let Some(c) = decode_ref(r.as_ref())
                {
                    text.push(c);
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    nfo.cut_off = !path.is_empty();
    if nfo.kind.is_none() {
        return Err(NfoError::UnknownRoot);
    }
    Ok(nfo)
}

fn cap(s: &str) -> String {
    s.chars().take(MAX_TEXT).collect()
}

fn finish(n: &mut Nfo, path: &[String], v: &str, uid: Option<&str>, actor: &mut Actor) {
    let joined = path.join("/");
    let rel = joined.split_once('/').map_or("", |x| x.1);
    let v = cap(v);
    let some = |v: &str| (!v.is_empty()).then(|| v.to_owned());
    let kind = n.kind;
    match rel {
        "title" | "name" if n.title.is_none() => n.title = some(&v),
        "originaltitle" => n.original_title = some(&v),
        "sorttitle" => n.sort_title = some(&v),
        "year" => n.year = v.parse().ok().filter(|y| (1800..=2200).contains(y)),
        "premiered" | "aired" | "releasedate" => {
            if n.premiered.is_none() {
                n.premiered = some(&v)
            }
        }
        "plot" | "review" | "biography" | "overview" if n.plot.is_none() => n.plot = some(&v),
        "outline" if n.outline.is_none() => n.outline = some(&v),
        "tagline" => n.tagline = some(&v),
        "runtime" => n.runtime_min = v.parse().ok().filter(|m| *m > 0 && *m < 10_000),
        // Many programs write both tags and leave one empty.
        "mpaa" | "certification" if !v.is_empty() => n.mpaa = some(&v),
        "rating" | "ratings/rating/value" => {
            if n.rating.is_none() {
                n.rating = v
                    .replace(',', ".")
                    .parse::<f64>()
                    .ok()
                    .filter(|r| (0.0..=10.0).contains(r) && *r > 0.0)
            }
        }
        "genre" => {
            for g in v.split('/') {
                push_cap(&mut n.genres, g.trim().to_owned());
            }
        }
        "tag" | "style" => push_cap(&mut n.tags, v),
        "studio" => push_cap(&mut n.studios, v),
        "director" => push_cap(&mut n.directors, v),
        "credits" => push_cap(&mut n.writers, v),
        "artist" if kind == Some(NfoKind::Album) => n.artist = some(&v),
        "set/name" => n.collection = some(&v),
        "set" if n.collection.is_none() => n.collection = some(&v),
        "season" | "seasonnumber" => n.season = v.parse().ok(),
        "episode" => n.episode = v.parse().ok(),
        "airsbefore_season" | "displayseason" => n.airs_before_season = v.parse().ok(),
        "airsbefore_episode" | "displayepisode" => n.airs_before_episode = v.parse().ok(),
        "airsafter_season" => n.airs_after_season = v.parse().ok(),
        "tmdbid" | "tmdbid " => add_id(n, Provider::Tmdb, &v),
        "imdbid" | "imdb_id" => add_id(n, Provider::Imdb, &v),
        "tvdbid" => add_id(n, Provider::Tvdb, &v),
        "musicbrainzalbumid" | "musicbrainzartistid" | "musicbrainzreleasegroupid" => {
            add_id(n, Provider::MusicBrainz, &v)
        }
        "uniqueid" => match uid {
            Some("tmdb") => add_id(n, Provider::Tmdb, &v),
            Some("imdb") => add_id(n, Provider::Imdb, &v),
            Some("tvdb") => add_id(n, Provider::Tvdb, &v),
            Some("musicbrainz") => add_id(n, Provider::MusicBrainz, &v),
            _ => {}
        },
        "id" if kind == Some(NfoKind::Movie) && v.starts_with("tt") => {
            add_id(n, Provider::Imdb, &v)
        }
        "actor/name" => actor.name = some(&v),
        "actor/role" => actor.role = some(&v),
        "trailer" if matches!(kind, Some(NfoKind::Movie | NfoKind::TvShow)) => {
            if let Some(t) = youtube_key(&v).and_then(|k| NetTrailer::new(k, "", None))
                && n.trailers.len() < MAX_LIST
                && !n.trailers.iter().any(|o| o.key == t.key)
            {
                n.trailers.push(t);
            }
        }
        "status" if kind == Some(NfoKind::TvShow) => n.status = some(&v),
        "actor/type" => {
            actor.guest = v.eq_ignore_ascii_case("GuestStar");
            actor.producer = v.eq_ignore_ascii_case("Producer");
        }
        "actor" => {
            let list = if actor.guest {
                &mut n.guests
            } else if actor.producer {
                &mut n.producers
            } else {
                &mut n.actors
            };
            if let Some(name) = actor.name.take()
                && list.len() < MAX_LIST
            {
                list.push((name, actor.role.take()));
            }
        }
        _ => {}
    }
}

/// The video a `<trailer>` names: Kodi's YouTube add-on (`plugin://plugin.video.youtube/...` with
/// `videoid=` or `video_id=`) or a YouTube address. Anything else (a file, another site) is none.
fn youtube_key(v: &str) -> Option<&str> {
    let (scheme, rest) = v.trim().split_once("://")?;
    let (place, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (host, path) = place.split_once('/').unwrap_or((place, ""));
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let named = |names: &[&str]| {
        query
            .split(['&', '#'])
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| names.iter().any(|n| k.eq_ignore_ascii_case(n)))
            .map(|(_, id)| id)
    };
    match (scheme.to_ascii_lowercase().as_str(), host) {
        ("plugin", "plugin.video.youtube") => named(&["videoid", "video_id"]),
        ("http" | "https", "youtu.be") => path.split(['/', '#']).next(),
        ("http" | "https", "youtube.com" | "m.youtube.com" | "youtube-nocookie.com") => {
            named(&["v"]).or_else(|| {
                let p = ["embed/", "v/", "shorts/"]
                    .iter()
                    .find_map(|d| path.strip_prefix(d))?;
                p.split(['/', '#']).next()
            })
        }
        _ => None,
    }
}

fn add_id(n: &mut Nfo, p: Provider, v: &str) {
    let ok =
        !v.is_empty() && v.len() <= 64 && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if ok && !n.ids.iter().any(|(q, _)| *q == p) {
        n.ids.push((p, v.to_owned()));
    }
}

impl Nfo {
    /// The NFO as a patch. Wins over online data field by field.
    pub fn to_patch(&self) -> MetaPatch {
        let list = |v: &[String]| (!v.is_empty()).then(|| v.to_vec());
        let mut people: Vec<PersonCredit> = Vec::new();
        let mk = |name: &str, kind: &str, role: Option<String>| PersonCredit {
            name: name.to_owned(),
            kind: kind.to_owned(),
            role,
            tmdb_id: None,
            profile: None,
        };
        for d in &self.directors {
            people.push(mk(d, "director", None));
        }
        for w in &self.writers {
            people.push(mk(w, "writer", None));
        }
        for (a, r) in &self.actors {
            people.push(mk(a, "actor", r.clone()));
        }
        for (a, r) in &self.guests {
            people.push(mk(a, "guest", r.clone()));
        }
        for (a, r) in &self.producers {
            people.push(mk(a, "producer", r.clone()));
        }
        MetaPatch {
            title: self.title.clone(),
            original_title: self.original_title.clone(),
            overview: self.plot.clone().or_else(|| self.outline.clone()),
            tagline: self.tagline.clone(),
            series_status: self
                .status
                .as_deref()
                .and_then(engine_domain::SeriesStatus::parse),
            year: self
                .year
                .or_else(|| self.premiered.as_deref().and_then(crate::date::parse_year)),
            premiere_at: self
                .premiered
                .as_deref()
                .and_then(crate::date::parse_date_ms),
            runtime_ms: self.runtime_min.map(|m| i64::from(m) * 60_000),
            official_rating: self.mpaa.clone(),
            community_rating: self.rating,
            genres: list(&self.genres),
            studios: list(&self.studios),
            people: (!people.is_empty()).then_some(people),
            provider_ids: self.ids.clone(),
            trailers: (!self.trailers.is_empty()).then(|| self.trailers.clone()),
            // A box set named in the NFO: the key is the lower-case name (no TMDB id needed).
            collection: self
                .collection
                .as_ref()
                .map(|n| engine_domain::CollectionRef {
                    tmdb_id: format!("nfo:{}", n.to_lowercase()),
                    name: n.clone(),
                }),
            airs: (self.kind == Some(NfoKind::Episode)
                && (self.airs_before_season.is_some()
                    || self.airs_before_episode.is_some()
                    || self.airs_after_season.is_some()))
            .then_some((
                self.airs_before_season,
                self.airs_before_episode,
                self.airs_after_season,
            )),
            ..MetaPatch::default()
        }
    }
}
