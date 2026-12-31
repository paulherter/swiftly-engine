//! Incremental ingest (pure): what a fresh parse changes compared with what is stored. Rows
//! carry a content hash; an unchanged row is neither written nor touched, so a second ingest of
//! the same file changes nothing.

use std::collections::{HashMap, HashSet};

use engine_domain::Id;

use crate::m3u::M3uEntry;
use crate::store::Channel;
use crate::xmltv::XmlProgram;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelRow {
    /// Stable per tuner: the `tvg-id`, else a hash of the stream address.
    pub key: String,
    pub number: Option<String>,
    pub name: String,
    pub logo: Option<String>,
    pub group: Option<String>,
    pub url: String,
    pub xmltv_id: Option<String>,
    pub hash: String,
}

/// When a programme runs: enough to count and to page through a long guide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgramTime {
    pub id: Id,
    /// Which of the guide ids that were asked for it belongs to.
    pub guide: usize,
    pub start: i64,
    pub end: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramRow {
    pub id: Id,
    pub source: Id,
    pub xml_channel: String,
    pub start: i64,
    pub end: i64,
    pub title: String,
    pub subtitle: Option<String>,
    pub overview: Option<String>,
    pub categories: Vec<String>,
    pub icon: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub is_new: bool,
    pub is_repeat: bool,
    pub hash: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan<T, K> {
    pub upsert: Vec<T>,
    pub remove: Vec<K>,
    pub unchanged: usize,
}

fn hex(h: &blake3::Hash, bytes: usize) -> String {
    h.to_hex()[..bytes * 2].to_owned()
}

fn feed(h: &mut blake3::Hasher, parts: &[&str]) {
    for p in parts {
        h.update(&(p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
}

/// The name of an entry without one: its guide id, else a short number.
fn unnamed(e: &M3uEntry) -> String {
    e.tvg_id
        .clone()
        .unwrap_or_else(|| format!("TV {}", hex(&blake3::hash(e.url.as_bytes()), 3)))
}

/// Channel rows from a playlist. A repeated key gets `#2`, `#3`, ...; entries whose address is
/// not http(s) are left out (counted by the caller through the length difference).
pub fn channel_rows(entries: &[M3uEntry]) -> Vec<ChannelRow> {
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut out = Vec::new();
    for e in entries {
        let low = e.url.to_ascii_lowercase();
        if !(low.starts_with("http://") || low.starts_with("https://")) {
            continue;
        }
        let base = match &e.tvg_id {
            Some(id) => id.clone(),
            None => format!("u:{}", hex(&blake3::hash(e.url.as_bytes()), 8)),
        };
        let n = seen.entry(base.clone()).or_insert(0);
        *n += 1;
        let key = if *n == 1 { base } else { format!("{base}#{n}") };
        // The parser puts the address where a name is missing.
        let name = if e.name == e.url {
            unnamed(e)
        } else {
            e.name.clone()
        };
        let mut h = blake3::Hasher::new();
        feed(
            &mut h,
            &[
                &key,
                e.number.as_deref().unwrap_or(""),
                &name,
                e.logo.as_deref().unwrap_or(""),
                e.group.as_deref().unwrap_or(""),
                &e.url,
                e.tvg_id.as_deref().unwrap_or(""),
            ],
        );
        out.push(ChannelRow {
            key,
            number: e.number.clone(),
            name,
            logo: e.logo.clone(),
            group: e.group.clone(),
            url: e.url.clone(),
            xmltv_id: e.tvg_id.clone(),
            hash: hex(&h.finalize(), 8),
        });
    }
    out
}

pub fn plan_channels(
    fresh: Vec<ChannelRow>,
    stored: &HashMap<String, String>,
) -> Plan<ChannelRow, String> {
    let keep: HashSet<&str> = fresh.iter().map(|c| c.key.as_str()).collect();
    let mut remove: Vec<String> = stored
        .keys()
        .filter(|k| !keep.contains(k.as_str()))
        .cloned()
        .collect();
    remove.sort();
    let mut plan = Plan {
        upsert: Vec::new(),
        remove,
        unchanged: 0,
    };
    for c in fresh {
        if stored.get(&c.key) == Some(&c.hash) {
            plan.unchanged += 1;
        } else {
            plan.upsert.push(c);
        }
    }
    plan
}

/// The channels of a tuner that are the same ones at its new address, `(old key, new key)`. Without a
/// `tvg-id` the key comes from the address of the stream, which has the host or the login in it, so the
/// name says which one it is. Where a name is there more than once its numbers have to be exactly the
/// same ones as before: in doubt it is another channel, never a wrong one.
pub fn same_channels(fresh: &[ChannelRow], old: &[Channel]) -> Vec<(String, String)> {
    type Named<'a> = HashMap<String, Vec<(Option<&'a str>, &'a str)>>;
    fn put<'a>(all: &mut Named<'a>, name: &str, number: Option<&'a str>, key: &'a str) {
        let name = name.trim().to_lowercase();
        all.entry(name).or_default().push((number, key));
    }
    /// By number, when every one has its own.
    fn numbered<'a>(
        all: &[(Option<&'a str>, &'a str)],
    ) -> Option<std::collections::BTreeMap<&'a str, &'a str>> {
        let out: Option<std::collections::BTreeMap<_, _>> =
            all.iter().map(|(n, k)| Some(((*n)?, *k))).collect();
        out.filter(|m| m.len() == all.len())
    }
    let (mut was, mut is) = (Named::new(), Named::new());
    for c in old {
        put(&mut was, &c.name, c.number.as_deref(), &c.key);
    }
    for c in fresh {
        put(&mut is, &c.name, c.number.as_deref(), &c.key);
    }
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    for (name, a) in &was {
        let Some(b) = is.get(name) else {
            continue;
        };
        if let ([(_, from)], [(_, to)]) = (a.as_slice(), b.as_slice()) {
            pairs.push((from, to));
        } else if let (Some(a), Some(b)) = (numbered(a), numbered(b))
            && a.keys().eq(b.keys())
        {
            pairs.extend(a.values().copied().zip(b.values().copied()));
        }
    }
    // A key that is there before and after is the same channel already.
    let before: HashSet<&str> = old.iter().map(|c| c.key.as_str()).collect();
    let after: HashSet<&str> = fresh.iter().map(|c| c.key.as_str()).collect();
    pairs.retain(|(from, to)| !after.contains(from) && !before.contains(to));
    pairs.sort_unstable();
    pairs
        .into_iter()
        .map(|(from, to)| (from.to_owned(), to.to_owned()))
        .collect()
}

/// The fresh channels that are none of the `old` ones, neither by key nor as `renamed` by
/// [`same_channels`]. One with the name of an old one that is not found again could be that one: it is
/// left out.
pub fn unknown_channels(
    fresh: &[ChannelRow],
    old: &[Channel],
    renamed: &[(String, String)],
) -> Vec<ChannelRow> {
    let after: HashSet<&str> = fresh.iter().map(|c| c.key.as_str()).collect();
    let moved: HashSet<&str> = renamed.iter().map(|(from, _)| from.as_str()).collect();
    let mut known: HashSet<&str> = renamed.iter().map(|(_, to)| to.as_str()).collect();
    let mut lost: HashSet<String> = HashSet::new();
    for c in old {
        if after.contains(c.key.as_str()) {
            known.insert(&c.key);
        } else if !moved.contains(c.key.as_str()) {
            lost.insert(c.name.trim().to_lowercase());
        }
    }
    fresh
        .iter()
        .filter(|c| !known.contains(c.key.as_str()))
        .filter(|c| !lost.contains(&c.name.trim().to_lowercase()))
        .cloned()
        .collect()
}

/// The stable id of a programme: the same source, channel and start give the same id on every ingest.
pub fn program_id(source: Id, channel: &str, start: i64) -> Id {
    let mut h = blake3::Hasher::new();
    h.update(source.as_bytes());
    h.update(channel.as_bytes());
    h.update(&start.to_le_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&h.finalize().as_bytes()[..16]);
    b[6] = (b[6] & 0x0f) | 0x50;
    b[8] = (b[8] & 0x3f) | 0x80;
    Id::from_bytes(b)
}

/// Programme rows inside `[now - keep_past, now + keep_future]`; the first of two programmes
/// with the same channel and start wins.
pub fn program_rows(
    source: Id,
    parsed: &[XmlProgram],
    now: i64,
    keep_past_ms: i64,
    keep_future_ms: i64,
) -> Vec<ProgramRow> {
    let mut ids = HashSet::new();
    let mut out = Vec::new();
    for p in parsed {
        if p.end < now - keep_past_ms || p.start > now + keep_future_ms {
            continue;
        }
        let id = program_id(source, &p.channel, p.start);
        if !ids.insert(id) {
            continue;
        }
        let cats = p.categories.join("\u{1f}");
        let mut h = blake3::Hasher::new();
        feed(
            &mut h,
            &[
                &p.end.to_string(),
                &p.title,
                p.subtitle.as_deref().unwrap_or(""),
                p.overview.as_deref().unwrap_or(""),
                &cats,
                p.icon.as_deref().unwrap_or(""),
                &format!("{:?}{:?}{}{}", p.season, p.episode, p.is_new, p.is_repeat),
            ],
        );
        out.push(ProgramRow {
            id,
            source,
            xml_channel: p.channel.clone(),
            start: p.start,
            end: p.end,
            title: p.title.clone(),
            subtitle: p.subtitle.clone(),
            overview: p.overview.clone(),
            categories: p.categories.clone(),
            icon: p.icon.clone(),
            season: p.season,
            episode: p.episode,
            is_new: p.is_new,
            is_repeat: p.is_repeat,
            hash: hex(&h.finalize(), 8),
        });
    }
    out
}

pub fn plan_programs(fresh: Vec<ProgramRow>, stored: &HashMap<Id, String>) -> Plan<ProgramRow, Id> {
    let keep: HashSet<Id> = fresh.iter().map(|p| p.id).collect();
    let mut remove: Vec<Id> = stored
        .keys()
        .filter(|k| !keep.contains(k))
        .copied()
        .collect();
    remove.sort();
    let mut plan = Plan {
        upsert: Vec::new(),
        remove,
        unchanged: 0,
    };
    for p in fresh {
        if stored.get(&p.id) == Some(&p.hash) {
            plan.unchanged += 1;
        } else {
            plan.upsert.push(p);
        }
    }
    plan
}

/// Lower-case, letters and digits only: "Das Erste HD" and "das-erste hd" meet.
pub fn norm_name(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// For channels without a usable guide id: the guide channel with that id in other capitals, else
/// the one whose display name matches.
pub fn link_by_name(
    channels: &[(Id, String, Option<String>)],
    guide: &[crate::xmltv::XmlChannel],
) -> Vec<(Id, String)> {
    let ids: HashSet<&str> = guide.iter().map(|g| g.id.as_str()).collect();
    let mut by_id: HashMap<String, &str> = HashMap::new();
    let mut by_name: HashMap<String, &str> = HashMap::new();
    for g in guide {
        by_id.entry(g.id.to_lowercase()).or_insert(g.id.as_str());
        for n in &g.names {
            by_name.entry(norm_name(n)).or_insert(g.id.as_str());
        }
    }
    channels
        .iter()
        .filter(|(_, _, x)| x.as_deref().is_none_or(|x| !ids.contains(x)))
        .filter_map(|(id, name, x)| {
            x.as_deref()
                .and_then(|x| by_id.get(&x.to_lowercase()))
                .or_else(|| by_name.get(&norm_name(name)))
                .map(|g| (*id, (*g).to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(list: &[ChannelRow]) -> Vec<Channel> {
        list.iter()
            .map(|r| Channel {
                id: Id::from_bytes([0; 16]),
                tuner: Id::from_bytes([0; 16]),
                key: r.key.clone(),
                number: r.number.clone(),
                name: r.name.clone(),
                logo: None,
                group: None,
                url: r.url.clone(),
                guide_id: None,
                geo_de: false,
                health: crate::store::Health::Unknown,
                health_at: None,
            })
            .collect()
    }

    #[test]
    fn at_another_address_the_name_says_which_channel_it_is() {
        let list = |host: &str, all: &[(&str, &str, &str)]| -> Vec<ChannelRow> {
            let mut m = "#EXTM3U\n".to_owned();
            for (n, (head, name, number)) in all.iter().enumerate() {
                let number = match *number {
                    "" => String::new(),
                    x => format!(" tvg-chno=\"{x}\""),
                };
                m.push_str(&format!(
                    "#EXTINF:-1{head}{number},{name}\nhttp://{host}/{n}.ts\n"
                ));
            }
            channel_rows(&crate::m3u::parse_m3u(&m))
        };
        let with_id = " tvg-id=\"eins.de\"";
        let old = list(
            "a.example",
            &[
                (with_id, "Eins", ""),
                ("", "Zwei", "2"),
                ("", "Sport", "7"),
                ("", "Sport", "8"),
                ("", "Kino", "10"),
                ("", "Kino", "11"),
                ("", "Doppelt", ""),
                ("", "Weg", ""),
            ],
        );
        let new = list(
            "b.example",
            &[
                ("", "Neu", ""),
                ("", "Sport", "8"),
                ("", "Sport", "7"),
                ("", " ZWEI", "3"),
                (with_id, "Eins HD", ""),
                // Moved by one, and one more of the name: nobody knows which is which.
                ("", "Kino", "11"),
                ("", "Kino", "12"),
                ("", "Doppelt", ""),
                ("", "Doppelt", ""),
            ],
        );
        let pair = |a: usize, b: usize| (old[a].key.clone(), new[b].key.clone());
        let mut want = vec![pair(1, 3), pair(2, 2), pair(3, 1)];
        want.sort();
        assert_eq!(same_channels(&new, &stored(&old)), want);
        assert_eq!(same_channels(&old, &stored(&old)), []);
    }

    #[test]
    fn a_channel_without_a_name_gets_a_short_one() {
        let list = "http://tv.example/live/a/b/1.ts\n\
                    #EXTINF:-1 tvg-id=\"zdf.de\",\nhttp://tv.example/live/a/b/2.ts\n\
                    #EXTINF:-1,Drei\nhttp://tv.example/live/a/b/3.ts\n";
        let rows = channel_rows(&crate::m3u::parse_m3u(list));
        assert!(rows[0].name.starts_with("TV "), "{}", rows[0].name);
        assert_eq!((&*rows[1].name, &*rows[2].name), ("zdf.de", "Drei"));
        assert!(rows.iter().all(|r| !r.name.contains("/a/b/")));
        assert!(rows.iter().all(|r| r.url.contains("/a/b/")));
    }

    #[test]
    fn a_guide_id_in_other_capitals_is_the_same_channel() {
        let guide = [crate::xmltv::XmlChannel {
            id: "daserste.de".into(),
            names: vec!["ARD".into()],
            icon: None,
        }];
        let ch = |x: &str| [(Id::default(), "Das Erste HD".to_owned(), Some(x.to_owned()))];
        let linked = link_by_name(&ch("DasErste.de"), &guide);
        assert_eq!(linked, [(Id::default(), "daserste.de".to_owned())]);
        assert!(link_by_name(&ch("daserste.de"), &guide).is_empty());
        assert!(link_by_name(&ch("other.de"), &guide).is_empty());
    }
}
