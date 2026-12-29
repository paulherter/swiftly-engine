//! What the old server had and is not here, file by file. There is one answer for everybody; whether a
//! person was kept from it only `rights.rs` knows.
//!
//! - A file here accounts for one file there: by its place, by the size it had at an earlier import, or
//!   because it is the only file of the title here that was matched with it.
//!   A second file of a film that has another name now is therefore not here, although the film is and
//!   may have files the old server did not know.
//! - What an earlier import found here and is gone since was deleted, so it is not missing. It may also
//!   have been copied to another name: a new file of its size is held against it ([`Lost::twins`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use engine_domain::{Id, ItemKind, Provider};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::stock::Stock;

/// A film never turns into a song: what a title that is missing here may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) enum Sort {
    Video,
    Audio,
    Book,
    Photo,
}

pub(crate) fn sort_of(k: ItemKind) -> Sort {
    match k {
        ItemKind::Artist | ItemKind::Album | ItemKind::Track | ItemKind::AudioBook => Sort::Audio,
        ItemKind::Book => Sort::Book,
        ItemKind::Photo | ItemKind::PhotoAlbum => Sort::Photo,
        _ => Sort::Video,
    }
}

/// What a film or a series is, by its numbers elsewhere. An episode is what its series is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct What {
    pub series: bool,
    pub ids: Vec<(Provider, String)>,
}

impl What {
    /// Both have a number of the same place, and none is the same: these are two titles for sure.
    pub fn is_another(&self, o: &What) -> bool {
        let pairs = self
            .ids
            .iter()
            .flat_map(|a| o.ids.iter().map(move |b| (a, b)));
        let (mut any, mut equal) = (false, false);
        for ((p, a), (q, b)) in pairs {
            any |= p == q;
            equal |= p == q && a == b;
        }
        any && (self.series != o.series || !equal)
    }
}

/// A title or a file of the old server.
pub(crate) struct Line {
    /// What decided there who saw it, as indexes into `Access::was`.
    pub was: Vec<usize>,
    pub sort: Sort,
    pub name: String,
    /// A series: its episodes are the files, but it may have been hidden where they were not.
    pub head: bool,
    pub path: Option<String>,
    /// The title it is, or the one it belongs to, and the series around that.
    pub item: Option<Id>,
    pub series: Option<Id>,
    /// A further file of `item`.
    pub more: bool,
    pub what: What,
}

/// One of them that is not here.
pub(crate) struct Lost {
    pub line: usize,
    /// It was here once: only these titles, which have a file of its size, may be it. `None`: any.
    pub twins: Option<BTreeSet<Id>>,
}

/// What an import found, by the file there: its size, and the title it was here.
type Seen = BTreeMap<String, (i64, String)>;

pub(crate) struct Search<'a> {
    pub lines: &'a [Line],
    pub stock: &'a Stock,
    /// For each file here the lines that lie at its place, and whether its folder is the old one.
    pub hits: &'a [(Vec<usize>, bool)],
    /// Title there -> title here.
    pub map: &'a dyn Fn(Id) -> Option<Id>,
    pub seen: &'a Value,
}

#[derive(Default)]
pub(crate) struct Result {
    pub lost: Vec<Lost>,
    /// Lines whose title here only an earlier import knows.
    pub known: Vec<(usize, Id)>,
    /// What to remember of each line that is here.
    pub found: Vec<(usize, String, (i64, String))>,
}

/// The key of something for later imports. It has to stay the same for good (FNV-1a).
fn key_of(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

pub(crate) fn key(l: &Line) -> Option<String> {
    match (&l.path, l.item) {
        (Some(p), _) => Some(key_of(p)),
        (None, i) => Some(key_of(&i?.to_string())),
    }
}

/// What to remember of a folder that proved to be an old one: however many of its files are deleted
/// later, it stays that.
pub(crate) fn folder(old: &[String], here: &str) -> (String, (i64, String)) {
    let key = key_of(&format!("{} is {here}", old.join("/")));
    (key, (0, here.to_owned()))
}

pub(crate) fn is_known(seen: &Value, old: &[String], here: &str) -> bool {
    seen.get(folder(old, here).0).is_some()
}

fn read(v: &Value) -> Seen {
    serde_json::from_value(v.clone()).unwrap_or_default()
}

/// `old` with everything in `new`; `None` = there is nothing to write.
pub(crate) fn remember(
    old: &Value,
    new: impl Iterator<Item = (String, (i64, String))>,
) -> Option<Value> {
    let had = read(old);
    let mut all = had.clone();
    all.extend(new);
    (all != had).then(|| json!(all))
}

/// Which line each file here is: `line -> file`. Files with a single choice come first. Where several
/// lines share too few files nobody can say which of them is here, so none of these counts.
fn by_place(s: &Search<'_>, missing: bool) -> HashMap<usize, usize> {
    let mut order: Vec<usize> = (0..s.hits.len())
        .filter(|f| {
            let file = &s.stock.files[*f];
            !file.cue && file.missing == missing && !s.hits[*f].0.is_empty()
        })
        .collect();
    order.sort_by_key(|f| (!s.hits[*f].1, s.hits[*f].0.len(), *f));
    let mut found: HashMap<usize, usize> = HashMap::new();
    for f in &order {
        let hits = &s.hits[*f].0;
        if let Some(l) = hits.iter().find(|l| !found.contains_key(l)) {
            // The server may list one file twice.
            let path = &s.lines[*l].path;
            let same = hits.iter().filter(|o| s.lines[**o].path == *path);
            found.extend(same.map(|l| (*l, *f)));
        }
    }
    let short = |f: &&usize| s.hits[**f].0.iter().any(|l| !found.contains_key(l));
    let open: HashSet<usize> = order.iter().filter(short).copied().collect();
    found.retain(|_, f| !open.contains(f));
    found
}

pub(crate) fn search(s: &Search<'_>) -> Result {
    let seen = read(s.seen);
    let keys: Vec<Option<String>> = s.lines.iter().map(key).collect();
    let before = |l: usize| seen.get(keys[l].as_ref()?);
    let mut out = Result::default();
    let mut found = by_place(s, false);
    let away = by_place(s, true);
    // Files that lie at no old place, by the title they belong to; an extra belongs to its film.
    let mut free: HashMap<Id, Vec<usize>> = HashMap::new();
    let mut sizes: HashMap<i64, Vec<usize>> = HashMap::new();
    for (n, f) in s.stock.files.iter().enumerate().rev() {
        if f.missing || !s.hits[n].0.is_empty() {
            continue;
        }
        // The slices of an album file, too: what is said of the file counts for each of them.
        sizes.entry(f.size).or_default().push(n);
        if f.cue {
            continue;
        }
        let Some(id) = f.item else { continue };
        let own = s.stock.items.get(&id);
        let up = own.filter(|i| i.kind == ItemKind::Extra);
        let id = up.and_then(|i| i.parent).unwrap_or(id);
        free.entry(id).or_default().push(n);
    }
    let mut order: Vec<usize> = (0..s.lines.len()).collect();
    order.sort_by_key(|l| (s.lines[*l].more, *l));
    // The title here of each line, and whether only an earlier import knows it.
    let title = |l: usize| {
        let mapped = s.lines[l].item.and_then(s.map);
        let known = || Id::from_hex(&before(l)?.1).ok();
        let known = || known().filter(|i| s.stock.items.contains_key(i));
        mapped
            .map(|t| (t, false))
            .or_else(|| Some((known()?, true)))
    };
    let mut own: HashMap<Id, usize> = HashMap::new();
    for f in s.stock.files.iter().filter(|f| !f.cue && !f.missing) {
        if let Some(t) = f.item {
            *own.entry(t).or_default() += 1;
        }
    }
    let mut heads: HashSet<Id> = HashSet::new();
    let mut lost: Vec<usize> = Vec::new();
    for l in order.iter().copied().filter(|l| !s.lines[*l].head) {
        let line = &s.lines[l];
        let title = title(l);
        let mapped = title.is_some_and(|(_, known)| !known);
        let mut here = found.contains_key(&l) || line.path.is_none() && mapped;
        if let Some((t, known)) = title.filter(|_| !here) {
            let files = free.entry(t).or_default();
            let size = before(l).map(|b| b.0).filter(|size| *size > 0);
            let at = match size.filter(|size| sizes.contains_key(size)) {
                Some(size) => files.iter().position(|f| s.stock.files[*f].size == size),
                None if !line.more && own.get(&t) == Some(&1) => {
                    let film = |f: &usize| s.stock.files[*f].item == Some(t);
                    files.iter().position(film)
                }
                None => None,
            };
            if let Some(f) = at.map(|at| files.remove(at)) {
                found.insert(l, f);
                out.known.extend(known.then_some((l, t)));
                here = true;
            }
        }
        if here {
            heads.extend(line.series);
            if let (false, Some(k)) = (found.contains_key(&l), &keys[l]) {
                out.found.push((l, k.clone(), (0, String::new())));
            }
        } else {
            lost.push(l);
        }
    }
    for l in order.into_iter().filter(|l| s.lines[*l].head) {
        let id = s.lines[l].item;
        if id.is_some_and(|i| (s.map)(i).is_some() || heads.contains(&i)) {
            if let Some(k) = &keys[l] {
                out.found.push((l, k.clone(), (0, String::new())));
            }
        } else if before(l).is_none() {
            lost.push(l);
        }
    }
    for l in lost {
        let gone = away.get(&l).map(|f| s.stock.files[*f].size);
        let twins = gone.or(before(l).map(|b| b.0)).map(|size| {
            let same = sizes.get(&size).into_iter().flatten();
            let items: Vec<Option<Id>> = same.map(|f| s.stock.files[*f].item).collect();
            items
        });
        let twins = match twins {
            Some(t) if t.is_empty() => continue,
            // A file without a title can not be held by itself.
            Some(t) => t.into_iter().collect::<Option<BTreeSet<Id>>>(),
            None => None,
        };
        out.lost.push(Lost { line: l, twins });
    }
    for (l, f) in found {
        let f = &s.stock.files[f];
        if let Some(k) = &keys[l] {
            let item = f.item.map(|i| i.to_string()).unwrap_or_default();
            out.found.push((l, k.clone(), (f.size, item)));
        }
    }
    out
}
