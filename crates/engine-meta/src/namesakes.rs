//! Which MusicBrainz artist an artist of the library without an id is.
//!
//! The name alone decides only when nobody else has it, case and accents aside: how well
//! MusicBrainz scores another one of that name says who is better known, not who is meant. With
//! several, the albums and songs the library holds are looked for among those of each. One of them
//! has to have made at least two, and the others next to none. Else the artist stays without an id.

use std::collections::{HashMap, HashSet};

use engine_domain::{Id, ItemKind, ItemQuery, ItemRepo, Result, fold_name};
use serde_json::Value;
use swiftly_net::HttpTransport;

use crate::musicbrainz::{MIN_SCORE, MbError, MusicBrainzClient, is_uuid, norm, phrase};
use crate::songs::COMMON;

/// So many artists of a search are looked at, and so many titles are asked for at once.
const CANDIDATES: u32 = 100;
const TITLES: usize = 20;

/// A name for comparing: letters and digits, no case, no accents.
fn plain(name: &str) -> String {
    norm(&fold_name(name))
}

/// Who a name can be.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Called {
    Nobody,
    One(String),
    Several(Vec<String>),
}

/// What the library holds of an artist.
#[derive(Debug, Default)]
pub(crate) struct Held {
    albums: Vec<String>,
    songs: Vec<String>,
    /// Every album that is asked for.
    ids: Vec<(Id, String)>,
}

/// Who of several by one name it is.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Meant {
    pub who: Option<String>,
    /// When the library has several of them as one: the albums only one of them made, with who.
    pub parted: Vec<(Id, String)>,
}

impl Held {
    pub fn of(items: &dyn ItemRepo, artist: Id, name: &str) -> Result<Held> {
        let mut ids = Vec::new();
        let mut titles = |kind| -> Result<Vec<String>> {
            let page = items.query(&ItemQuery {
                parent: Some(artist),
                recursive: true,
                kinds: vec![kind],
                hide_missing: true,
                skip_total: true,
                limit: 500,
                ..ItemQuery::default()
            })?;
            let mut seen = HashSet::from([plain(name)]);
            if kind == ItemKind::Album {
                ids.extend(page.items.iter().map(|i| (i.id, plain(&i.title))));
            }
            let mut all: Vec<String> = page.items.into_iter().map(|i| i.title).collect();
            all.sort();
            all.retain(|t| {
                let key = plain(t);
                !key.is_empty() && !COMMON.contains(&&*key) && seen.insert(key)
            });
            // The longest say the most.
            all.sort_by_key(|t| std::cmp::Reverse(t.chars().count()));
            all.truncate(TITLES);
            Ok(all)
        };
        let (albums, songs) = (titles(ItemKind::Album)?, titles(ItemKind::Track)?);
        Ok(Held { albums, songs, ids })
    }

    /// Changes when something else is asked for.
    pub fn key(&self) -> String {
        format!("{}\n\n{}", self.albums.join("\n"), self.songs.join("\n"))
    }
}

/// What of the library each candidate made.
type Made = HashMap<String, HashSet<String>>;

fn who(made: &Made) -> Option<&str> {
    let mut by: Vec<(usize, &str)> = made.iter().map(|(id, t)| (t.len(), &**id)).collect();
    by.sort_unstable_by(|a, b| b.cmp(a));
    let next = by.get(1).map_or(0, |n| n.0);
    by.first()
        .filter(|(n, _)| *n >= 2 && next * 8 <= *n)
        .map(|(_, id)| *id)
}

/// The albums of several who are one in the library: those only one of them made, when at least two of
/// them made two things each that nobody else of the name did.
fn part(made: &Made, held: &Held) -> Vec<(Id, String)> {
    let alone = |id: &String, thing: &String| {
        made.iter()
            .all(|(other, t)| other == id || !t.contains(thing))
    };
    let own: Vec<(&String, HashSet<&String>)> = made
        .iter()
        .map(|(id, things)| (id, things.iter().filter(|t| alone(id, t)).collect()))
        .filter(|(_, own): &(_, HashSet<&String>)| own.len() >= 2)
        .collect();
    let mut out: Vec<(Id, String)> = Vec::new();
    for (album, title) in &held.ids {
        let thing = format!("release-group:{title}");
        let by = own.iter().find(|(_, own)| own.contains(&thing));
        out.extend(by.map(|(id, _)| (*album, (*id).clone())));
    }
    let who: HashSet<&String> = out.iter().map(|(_, id)| id).collect();
    if who.len() < 2 { Vec::new() } else { out }
}

impl<T: HttpTransport> MusicBrainzClient<T> {
    /// Everybody who goes by this name. A lone one counts only with a sure score.
    pub(crate) async fn called(&self, name: &str) -> std::result::Result<Called, MbError> {
        let lucene = format!("artist:{}", phrase(name));
        let v = self.search_n("artist", &lucene, CANDIDATES).await?;
        let want = plain(name);
        let mut ids: Vec<String> = Vec::new();
        let mut sure = false;
        for x in v["artists"].as_array().into_iter().flatten() {
            let Some(id) = x["id"].as_str().filter(|i| is_uuid(i)) else {
                continue;
            };
            let same = !want.is_empty() && x["name"].as_str().is_some_and(|n| plain(n) == want);
            if same && !ids.iter().any(|i| i == id) {
                sure |= x["score"].as_i64().unwrap_or(0) >= MIN_SCORE;
                ids.push(id.to_owned());
            }
        }
        Ok(match ids.len() {
            1 if sure => Called::One(ids.remove(0)),
            0 | 1 => Called::Nobody,
            _ => Called::Several(ids),
        })
    }

    /// Who of `ids`, all called `name`, made what the library holds. One or two requests, counted
    /// in `requests`.
    pub(crate) async fn made_by(
        &self,
        name: &str,
        ids: &[String],
        held: &Held,
        requests: &mut u32,
    ) -> std::result::Result<Meant, MbError> {
        let mut made = Made::new();
        for (entity, field, list, titles) in [
            (
                "release-group",
                "releasegroup",
                "release-groups",
                &held.albums,
            ),
            ("recording", "recording", "recordings", &held.songs),
        ] {
            if titles.is_empty() {
                continue;
            }
            let any: Vec<String> = titles
                .iter()
                .map(|t| format!("{field}:{}", phrase(t)))
                .collect();
            let lucene = format!("artist:{} AND ({})", phrase(name), any.join(" OR "));
            *requests += 1;
            let v = self.search_n(entity, &lucene, CANDIDATES).await?;
            let want: HashSet<String> = titles.iter().map(|t| plain(t)).collect();
            for x in v[list].as_array().into_iter().flatten() {
                let title = x["title"].as_str().map(plain).unwrap_or_default();
                if !want.contains(&title) {
                    continue;
                }
                for id in credited(x).filter(|i| ids.contains(i)) {
                    let things = made.entry(id).or_default();
                    things.insert(format!("{entity}:{title}"));
                }
            }
            // An album somebody else made: the songs tell whether two are one here.
            if made.len() == 1 && who(&made).is_some() {
                break;
            }
        }
        Ok(Meant {
            who: who(&made).map(str::to_owned),
            parted: part(&made, held),
        })
    }
}

fn credited(x: &Value) -> impl Iterator<Item = String> + '_ {
    let credits = x["artist-credit"].as_array().into_iter().flatten();
    credits.filter_map(|c| Some(c["artist"]["id"].as_str()?.to_owned()))
}
