//! Which libraries here a person gets, and which titles in them stay hidden, decided at one gate.
//!
//! Somebody the old server kept from something (single libraries, an age limit, tags, folders, the
//! right to delete) must not see more here than there. Every title is traced back to where it lay on
//! the old server ([`Access::new`]), and each person is held against that, title by title:
//!
//! - What the old server hid stays hidden, whatever the metadata job or a rescan does later: by a
//!   locked rating or tag ([`Access::marks`]), or, where neither fits everybody, by a tag that only
//!   this person is blocked from ([`Access::hold`]).
//! - A library closes only where a title by title answer is not enough, because its *next* titles are
//!   not known: it was not read to the end, a library they could not see lies in it, or nobody can
//!   say what it is ([`Access::judge`]). The admin is told why.
//! - A new title in a folder that proves to be the old one follows the engine's own rules, as it
//!   would have followed the old server's.
//!
//! - Every file the old server hid is here and held, or it is named: `gone.rs` says what is not here,
//!   for closed libraries, tags, ratings and unrated titles alike ([`Access::missing`]). It may be any
//!   new title that is not something else for sure; such a one is held in doubt, and the next import
//!   takes that back when the reason is gone (`doubt.rs`).
//!
//! People nobody ever limited are not affected, and accounts that are none of the import's do not see
//! more by the ratings and tags it writes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use engine_domain::{ItemKind, Policy, Provider, UnratedItem, meta::field, rating_age};
use swiftly_proto::Id;

use crate::doubt::{Doubt, Reasons, Why};
use crate::gone::{self, Line, Lost, Sort, What, sort_of};
use crate::libraries::parts;
use crate::matcher::Matches;
use crate::report::{AccessNote, UsersReport};
use crate::source::{SrcCollection, SrcDb, SrcItem, SrcKind, SrcMark, SrcUser};
use crate::stock::{MarkWrite, Stock};

/// Smallest share of an old library's titles that makes a library here a part of it.
const MIN_SHARE_PERCENT: usize = 10;
/// Titles named in a note.
const EXAMPLES: usize = 3;
/// A film may be a folder on the old server (a DVD or Blu-ray copy): so many steps up.
const DISC_DEPTH: usize = 3;

/// So many titles may always be new, however small the library is.
const NEW_ANYWAY: usize = 5;

/// `new` titles beside `known` ones are what came into a folder since the source was read. More of
/// them say that the folder holds something else as well.
pub(crate) fn few(new: usize, known: usize) -> bool {
    new <= known + NEW_ANYWAY
}

/// Titles nobody knows anything about are single strays, not a part of what the library is.
fn strays(unknown: usize, known: usize) -> bool {
    unknown == 0 || known > 0 && unknown * 4 <= unknown + known
}

// ---- The old server's side ----

/// Everything that decided there whether somebody saw a file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Was {
    /// The libraries it lay in. Empty = the source does not say.
    place: BTreeSet<Id>,
    /// What "hide while unrated" counts it as.
    group: UnratedItem,
    rating: Rating,
    /// What the rating is called.
    text: Option<String>,
    tags: Vec<String>,
    /// The hidden folders around it, as indexes into `Access::hidden`.
    hidden: Vec<usize>,
    /// The people the server showed it to, as positions in `SrcDb::users`. `None`: it was not asked.
    told: Option<Vec<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Rating {
    Unrated,
    /// The server's own score, with its second half.
    Score(i64, i64),
    Age(i64),
    /// A text neither this engine nor, as far as known, the old server's score explains.
    Unreadable,
}

impl Rating {
    fn of(m: &SrcMark, scored: bool) -> Rating {
        let none = ["NR", "UR", "UNRATED", "NOT RATED", "NOT YET RATED", "NONE"];
        let text = m.rating.as_deref().map(str::trim);
        match (m.score, text) {
            (Some(s), _) => Rating::Score(s, m.sub.unwrap_or(0)),
            (None, None) => Rating::Unrated,
            // The server gave no score, so it could not read it either.
            (None, Some(_)) if scored => Rating::Unrated,
            (None, Some(t)) => match rating_age(t) {
                Some(a) => Rating::Age(i64::from(a)),
                None if none.contains(&t.to_ascii_uppercase().as_str()) => Rating::Unrated,
                None => Rating::Unreadable,
            },
        }
    }
}

/// A file of the old server.
struct Old {
    /// The folder of its library ([`Trace::roots`]).
    root: Option<usize>,
    was: usize,
    /// What it is in [`Trace::lines`]; `None`: a file the engine never reads.
    line: Option<usize>,
}

/// A folder of an old library.
struct Root {
    parts: Vec<String>,
    libs: BTreeSet<Id>,
    /// Files it had that lay in no folder further inside.
    listed: usize,
}

// ---- This side ----

/// Where a title here was on the old server.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Proof {
    /// It is one of these files there.
    Same(Vec<usize>),
    /// Only the title is known, not which file it is: it was one of these. `more`: there are more
    /// files here than there. `files`: the source does name files, so another one could be meant.
    Title {
        was: Vec<usize>,
        more: bool,
        files: bool,
    },
    /// The old server did not have it, but this is the folder it would have found it in: for each
    /// level, the libraries around it. `like`: what else has its name or its title.
    New {
        around: Vec<BTreeSet<Id>>,
        hidden: Vec<usize>,
        like: Vec<usize>,
        titled: bool,
        /// Tags of the album it was put into.
        tags: Vec<String>,
    },
    Unknown,
}

/// Titles here with the same proof, so they are the same to everybody.
#[derive(Default)]
struct Group {
    files: usize,
    /// Files among them that belong to no title yet: they can not be hidden one by one.
    bare: usize,
    items: BTreeSet<Id>,
    names: BTreeSet<String>,
}

impl Group {
    fn add(&mut self, g: &Group) {
        self.files += g.files;
        self.bare += g.bare;
        self.items.extend(&g.items);
        self.names.extend(g.names.iter().cloned());
    }
}

#[derive(Default)]
struct Shelf {
    id: Id,
    name: String,
    roots: Vec<PathBuf>,
    unread: bool,
    groups: HashMap<Proof, Group>,
    /// Series and seasons the old server knew too.
    heads: Vec<(Id, Proof)>,
    /// Old libraries whose titles lie in here, and how many.
    holds: HashMap<Id, usize>,
    /// Old libraries that this one stands for by its folders.
    stands: HashSet<Id>,
    /// Old libraries whose folder is one of this one's, or lies inside them.
    inner: Vec<BTreeSet<Id>>,
    /// Those of them whose folder is here for sure, not only a few of its files.
    came: HashSet<Id>,
    /// Hidden folders in here, as indexes into `Access::hidden`.
    hides: Vec<usize>,
}

/// One person's view of the old server.
struct Who<'a> {
    /// The old libraries they were allowed to see; `None` = all.
    allowed: Option<HashSet<Id>>,
    /// Their limits there.
    policy: &'a Policy,
    /// The age limit as the server's own score, and as an age.
    score: Option<i64>,
    age: Option<i64>,
    sub: Option<i64>,
    hidden: HashSet<usize>,
    /// Their position in `SrcDb::users` when the server said what it shows them.
    told: Option<usize>,
    /// Titles that stay hidden from them already, among those that may be a missing one.
    settled: BTreeSet<Id>,
    /// Libraries they had there, closed here only because nobody knows where a hidden folder in them is.
    lax: HashSet<Id>,
}

/// What a title here is, as far as it matters for the question whether it may be a missing one.
struct Fact {
    sort: Sort,
    title: String,
    files: usize,
    what: What,
}

/// What a person was kept from and is not here.
#[derive(Default)]
struct Missing<'a> {
    count: usize,
    names: BTreeSet<&'a str>,
    /// What any new title may be, and the titles that alone may be one of the others.
    any: Vec<(Sort, &'a What)>,
    twins: BTreeSet<Id>,
    lines: Vec<&'a Line>,
}

impl Missing<'_> {
    fn may_be(&self, id: Id, f: &Fact) -> bool {
        let one = |(sort, what): &(Sort, &What)| *sort == f.sort && !what.is_another(&f.what);
        self.twins.contains(&id) || self.any.iter().any(one)
    }
}

/// The strictest answer comes last.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Seen {
    Yes,
    /// Only a rating or a tag hid it.
    Marked,
    /// Nobody can say it of this title.
    Unsure,
    /// It lay in a library they could not see.
    No,
    /// It lies where they were not allowed to look, and so will the next ones.
    Shut,
}

enum Answer {
    Known(Seen),
    New,
    /// Nothing at all is known about it.
    Unknown,
}

#[derive(Default)]
struct Verdict {
    why: Option<&'static str>,
    titles: Vec<String>,
    count: usize,
    /// Titles to keep from this person in an open library.
    hold: BTreeSet<Id>,
    /// Titles where nobody knows whether they saw them there: hidden too, and the admin is told.
    doubt: Group,
    /// Titles that only look like one that was hidden.
    like: BTreeSet<Id>,
    /// Those held because of a title of the old server beside or like them.
    near: BTreeSet<Id>,
}

/// The titles a person does not get to see in their libraries.
#[derive(Default)]
pub(crate) struct Hide {
    /// The old server hid them.
    pub sure: BTreeSet<Id>,
    /// Nobody can say it. The next import decides anew.
    pub doubt: BTreeSet<Id>,
    /// Why nobody can: a title of the old server beside or like it, or one of these that are missing.
    pub near: BTreeSet<Id>,
    pub why: Reasons,
    /// The old server kept the person from something at all.
    pub any: bool,
}

impl Hide {
    pub fn all(&self) -> BTreeSet<Id> {
        self.sure.union(&self.doubt).copied().collect()
    }
}

/// Somebody of the old server and what they may here.
pub(crate) struct Person<'a> {
    pub src: &'a SrcUser,
    /// Their rights there.
    pub there: Policy,
    /// The rights that count here in the end; their libraries come from [`Access::apply`].
    pub here: Policy,
    /// The import may change the account.
    pub ours: bool,
}

impl Person<'_> {
    /// They were kept from something, and it is known from what.
    fn is_judged(&self) -> bool {
        self.src.is_limited() && !self.src.rights.unknown
    }

    /// The tag of titles that stay hidden from them alone.
    pub fn tag(&self) -> String {
        format!("hidden for {}", self.src.name.trim())
    }

    /// The same, and from now on they are blocked from it.
    pub fn hold_tag(&mut self) -> String {
        let tag = self.tag();
        let key = tag.to_lowercase();
        if !self.here.blocked_tags.contains(&key) {
            self.here.blocked_tags.push(key);
        }
        tag
    }
}

pub(crate) type Writes = BTreeMap<Id, MarkWrite>;

#[derive(Default)]
pub(crate) struct Access {
    /// Old library -> name and last folder names.
    old: HashMap<Id, (String, Vec<String>)>,
    off: HashSet<Id>,
    /// A second id of a library (Emby has two) -> its first one.
    twin: HashMap<Id, Id>,
    /// Ids that may be any of these libraries: several have the name that is all the id says.
    unclear: HashMap<Id, Vec<Id>>,
    was: Vec<Was>,
    /// Files each old library had.
    listed: HashMap<Id, usize>,
    /// Every folder hidden from single people, as path parts.
    hidden: Vec<Vec<String>>,
    /// Those of them whose place here is known.
    placed: HashSet<usize>,
    shelves: Vec<Shelf>,
    /// Libraries whose titles were not all listed.
    unlisted: BTreeSet<Id>,
    /// Title here -> the titles in it (a series' seasons, an album's tracks).
    children: HashMap<Id, Vec<Id>>,
    /// Every title and file of the old server, and those that are not here.
    lines: Vec<Line>,
    lost: Vec<Lost>,
    /// The keys of all of them.
    keys: HashSet<String>,
    /// What to remember of the lines that are here, and which of them (by `was`) somebody was kept
    /// from: only those are asked for again.
    found: Vec<(usize, String, (i64, String))>,
    kept: std::cell::RefCell<BTreeSet<usize>>,
    /// The folders here that are old ones, for later imports.
    folders: Vec<(String, (i64, String))>,
    /// New titles here.
    facts: HashMap<Id, Fact>,
    /// Titles whose rating or tag would have opened them to somebody else, with what they were.
    spared: std::cell::RefCell<Vec<(Id, Vec<usize>)>>,
    scored: bool,
}

pub(crate) struct Inputs<'a> {
    pub jf: &'a SrcDb,
    pub m: &'a Matches,
    pub stock: &'a Stock,
    /// Old library -> the libraries here that stand for it by their folders.
    pub targets: &'a HashMap<Id, Vec<Id>>,
    /// Old folder -> the folder it is here, as far as somebody said so.
    pub folders: &'a [(String, PathBuf)],
    /// Numbers of the titles here elsewhere (TMDB ...).
    pub ids: &'a HashMap<Id, Vec<(Provider, String)>>,
    /// What earlier imports found ([`Access::remember`]).
    pub seen: &'a serde_json::Value,
}

/// `path` lies below `dir`.
fn below(path: &[&str], dir: &[String]) -> bool {
    path.len() > dir.len() && path.iter().zip(dir).all(|(a, b)| a == b)
}

fn owned(p: &str) -> Vec<String> {
    parts(p).into_iter().map(str::to_owned).collect()
}

impl Access {
    pub fn new(x: &Inputs<'_>) -> Access {
        let (twin, unclear) = twins(x.jf);
        let mut a = Access {
            twin,
            unclear,
            scored: x.jf.scored,
            ..Access::default()
        };
        for (id, i) in &x.stock.items {
            if let Some(p) = i.parent {
                a.children.entry(p).or_default().push(*id);
            }
        }
        for (id, name) in &x.jf.folders {
            let first = a.first(*id);
            a.old.entry(first).or_insert((name.clone(), Vec::new()));
        }
        for l in &x.jf.libraries {
            let last = |r: &String| parts(r).last().map(|n| n.to_lowercase());
            let roots = l.roots.iter().filter_map(last).collect();
            a.old.insert(l.id, (l.name.clone(), roots));
            if !l.enabled {
                a.off.insert(l.id);
            }
        }
        a.unlisted = x.jf.unlisted.iter().map(|l| a.first(*l)).collect();
        if !x.jf.complete {
            // Nobody knows what else there was.
            a.unlisted.extend(x.jf.libraries.iter().map(|l| l.id));
        }
        for u in &x.jf.users {
            for p in u.rights.excluded.iter().filter_map(|e| e.path.as_deref()) {
                let p = owned(p);
                if !a.hidden.contains(&p) {
                    a.hidden.push(p);
                }
            }
        }
        let mut trace = Trace::new(x, &mut a);
        let gone = trace.gone(x);
        a.shelves = trace.shelves(x, &a, &gone.known);
        a.facts = facts(x, &a.shelves);
        let same = trace.pairs.iter();
        a.folders = same
            .map(|(r, dir)| gone::folder(&trace.roots[*r].parts, dir))
            .collect();
        (a.lost, a.found, a.lines) = (gone.lost, gone.found, trace.lines);
        a.keys = a.lines.iter().filter_map(gone::key).collect();
        a.placed = a.shelves.iter().flat_map(|s| s.hides.clone()).collect();
        a
    }

    fn first(&self, id: Id) -> Id {
        self.twin.get(&id).copied().unwrap_or(id)
    }

    fn open(&self, who: &Who<'_>, lib: &Id) -> bool {
        !self.off.contains(lib) && who.allowed.as_ref().is_none_or(|a| a.contains(lib))
    }

    fn any_open(&self, who: &Who<'_>, libs: &BTreeSet<Id>) -> bool {
        libs.iter().any(|l| self.open(who, l))
    }

    /// Whether a rating kept the person from such a title there; `None`: it was not rated, or nobody
    /// can say.
    fn rated_there(who: &Who<'_>, w: &Was) -> Option<bool> {
        let fits = match (&w.rating, who.score, who.age) {
            (Rating::Unrated | Rating::Unreadable, ..) => None,
            (Rating::Score(s, half), Some(max), _) => {
                // Without a second half of its own a limit stops at the first one (measured: 10.11, 12).
                Some(*s < max || *s == max && *half <= who.sub.unwrap_or(0))
            }
            (Rating::Age(a), _, Some(max)) => Some(*a <= max),
            _ => Some(true),
        };
        match (who.told, &w.told) {
            (Some(i), Some(saw)) if saw.contains(&i) => fits.map(|_| true),
            (Some(_), Some(_)) => fits.filter(|f| !f),
            _ => fits,
        }
    }

    /// Whether rating and tags let the person see such a title there.
    fn marked_there(who: &Who<'_>, w: &Was) -> Seen {
        if let (Some(i), Some(saw)) = (who.told, &w.told) {
            let saw = saw.contains(&i);
            return if saw { Seen::Yes } else { Seen::Marked };
        }
        let limited = who.score.is_some() || who.age.is_some();
        if w.rating == Rating::Unreadable && limited {
            return Seen::Unsure;
        }
        let unrated = || !who.policy.unrated_groups().contains(&w.group);
        if Access::rated_there(who, w).unwrap_or_else(unrated) && who.policy.tags_allow(&w.tags) {
            Seen::Yes
        } else {
            Seen::Marked
        }
    }

    /// Whether the person saw such a title there.
    fn seen_there(&self, who: &Who<'_>, w: &Was) -> Seen {
        let all = who.allowed.is_none() && w.place.is_empty();
        if !all && !self.any_open(who, &w.place) {
            Seen::No
        } else if w.hidden.iter().any(|h| who.hidden.contains(h)) {
            Seen::Shut
        } else {
            Access::marked_there(who, w)
        }
    }

    /// Whether the old server hid it, whatever this import closes for safety.
    fn was_hidden(&self, who: &Who<'_>, w: &Was) -> bool {
        match self.seen_there(who, w) {
            Seen::Yes => false,
            Seen::No if w.place.iter().any(|l| who.lax.contains(l)) => {
                w.hidden.iter().any(|h| who.hidden.contains(h))
                    || Access::marked_there(who, w) != Seen::Yes
            }
            _ => true,
        }
    }

    fn answer(&self, who: &Who<'_>, proof: &Proof) -> Answer {
        let one = |i: &usize| {
            let was = self.was.get(*i);
            was.map_or(Seen::Unsure, |w| self.seen_there(who, w))
        };
        let all = |was: &[usize]| was.iter().map(one).max().unwrap_or(Seen::Yes);
        Answer::Known(match proof {
            Proof::Same(was) => all(was),
            Proof::Title { was, more, files } => match all(was) {
                Seen::Yes if *more => Seen::Unsure,
                // The same film in a library of theirs and in another one: which of the two this is,
                // nobody can say, unless the source knows no files at all.
                Seen::No if !*files && !*more && was.iter().any(|i| one(i) == Seen::Yes) => {
                    Seen::Yes
                }
                s => s,
            },
            Proof::New {
                around,
                hidden,
                like,
                titled,
                tags,
            } => {
                let shut = hidden.iter().any(|h| who.hidden.contains(h));
                if shut || !around.iter().all(|l| self.any_open(who, l)) {
                    Seen::Shut
                } else if blocks(who.policy, tags) {
                    Seen::Marked
                } else {
                    match all(like) {
                        Seen::Yes if !*titled => return Answer::New,
                        s => s,
                    }
                }
            }
            Proof::Unknown => return Answer::Unknown,
        })
    }

    /// The old server still lists this file or title ([`gone::key`]).
    pub fn lists(&self, key: &str) -> bool {
        self.keys.contains(key)
    }

    /// Every file of a title here.
    fn proofs(&self, id: Id) -> impl Iterator<Item = &Proof> {
        let groups = self.shelves.iter().flat_map(|s| &s.groups);
        let files = groups.filter(move |(_, g)| g.items.contains(&id));
        let heads = self.shelves.iter().flat_map(|s| &s.heads);
        let heads = heads.filter(move |(h, _)| *h == id);
        files.map(|(p, _)| p).chain(heads.map(|(_, p)| p))
    }

    /// The old server lists a title that is this one, or lies beside it or looks like it.
    pub fn is_near_old(&self, id: Id) -> bool {
        self.proofs(id).all(|p| match p {
            Proof::Same(was) | Proof::Title { was, .. } => !was.is_empty(),
            Proof::New { like, .. } => !like.is_empty(),
            Proof::Unknown => false,
        })
    }

    /// Nothing says that the title is not the missing one.
    pub fn may_be(&self, id: Id, w: &Why) -> bool {
        let old = |p: &Proof| matches!(p, Proof::Same(_) | Proof::Title { .. });
        let other = |f: &Fact| f.sort != w.sort || w.what.is_another(&f.what);
        !self.proofs(id).all(old) && !self.facts.get(&id).is_some_and(other)
    }

    /// The gate for one library. `strict`: a right that counts for the library as a whole (to
    /// delete), so one foreign title is enough to refuse it.
    fn judge(&self, who: &Who<'_>, s: &Shelf, strict: bool) -> Verdict {
        if s.unread {
            return Verdict {
                why: Some("not_read"),
                ..Verdict::default()
            };
        }
        let mut out = Verdict::default();
        let (mut foreign, mut unknown, mut new) =
            (Group::default(), Group::default(), Group::default());
        // New ones that may be a title they were kept from.
        let (gone, mut maybe) = (self.missing(who), Group::default());
        let (mut known, mut shut) = (0, false);
        // Titles of each library they could not see.
        let mut of: HashMap<Id, usize> = HashMap::new();
        for (proof, g) in &s.groups {
            let alike = matches!(proof, Proof::New { titled: false, .. });
            match self.answer(who, proof) {
                Answer::Known(Seen::Yes) => known += g.files,
                Answer::Known(Seen::Marked) => {
                    known += g.files;
                    let to = if alike { &mut out.like } else { &mut out.hold };
                    to.extend(&g.items);
                    if alike {
                        out.near.extend(&g.items);
                    }
                    if g.bare > 0 {
                        out.doubt.add(g);
                    }
                }
                Answer::Known(Seen::Unsure) => {
                    out.near.extend(&g.items);
                    out.doubt.add(g);
                }
                Answer::Known(no) => {
                    shut |= no == Seen::Shut;
                    foreign.add(g);
                    let to = if alike { &mut out.like } else { &mut out.hold };
                    to.extend(&g.items);
                    if alike {
                        out.near.extend(&g.items);
                    }
                    let was: &[usize] = match proof {
                        Proof::Same(w) | Proof::Title { was: w, .. } => w,
                        Proof::New { like, .. } => like,
                        Proof::Unknown => &[],
                    };
                    let places = was.iter().filter_map(|i| self.was.get(*i));
                    let theirs = places.flat_map(|w| &w.place).filter(|l| !self.open(who, l));
                    for l in theirs.collect::<BTreeSet<_>>() {
                        *of.entry(*l).or_default() += g.files;
                    }
                }
                Answer::New => {
                    new.add(g);
                    if g.bare > 0 && !gone.any.is_empty() {
                        maybe.add(g);
                        continue;
                    }
                    for id in &g.items {
                        let Some(f) = self.facts.get(id).filter(|f| gone.may_be(*id, f)) else {
                            continue;
                        };
                        maybe.files += f.files;
                        maybe.items.insert(*id);
                        maybe.names.insert(f.title.clone());
                    }
                }
                Answer::Unknown => unknown.add(g),
            }
        }
        let refuse = |why, g: &Group| Verdict {
            why: Some(why),
            titles: g.names.iter().take(EXAMPLES).cloned().collect(),
            count: g.files,
            ..Verdict::default()
        };
        // More of a library they could not see will come where most of it is, or where its folder is.
        let most = |(l, n): (&Id, &usize)| self.listed.get(l).is_none_or(|all| n * 2 >= *all);
        if shut
            || !s.inner.iter().all(|l| self.any_open(who, l))
            || s.hides.iter().any(|h| who.hidden.contains(h))
            || of.iter().any(most)
            || foreign.bare > 0
            || strict && foreign.files > 0
        {
            return refuse("holds_more", &foreign);
        }
        // When the server did not list everything, a new one may be any of the titles it left out.
        let lost = !self.unlisted.is_empty();
        let many = !few(new.files, known + out.doubt.files);
        if new.files > 0 && (lost || many) {
            if many {
                unknown.add(&new);
                return refuse("unknown_titles", &unknown);
            }
            out.doubt.add(&new);
        } else {
            out.doubt.add(&maybe);
        }
        let stray = strays(unknown.files, known);
        out.doubt.add(&unknown);
        if !stray || out.doubt.bare > 0 || strict && out.doubt.files > 0 {
            return refuse("unknown_titles", &out.doubt);
        }
        for (id, proof) in &s.heads {
            match self.answer(who, proof) {
                Answer::Known(Seen::Yes) => {}
                Answer::Known(Seen::Unsure) => {
                    out.like.insert(*id);
                    out.near.insert(*id);
                }
                Answer::Unknown | Answer::New => {
                    out.like.insert(*id);
                }
                Answer::Known(_) => {
                    out.hold.insert(*id);
                }
            }
        }
        out
    }

    /// What the person was kept from and is not here, whatever kept them from it.
    fn missing(&self, who: &Who<'_>) -> Missing<'_> {
        let mut out = Missing::default();
        let mut hid: HashMap<usize, bool> = HashMap::new();
        let mut any: HashSet<(Sort, &What)> = HashSet::new();
        // Series that count by an episode of theirs, and those hidden themselves.
        let mut counted: HashSet<Id> = HashSet::new();
        let mut heads: HashSet<Id> = HashSet::new();
        for g in &self.lost {
            let l = &self.lines[g.line];
            let mut hides = |w: &usize| {
                *hid.entry(*w).or_insert_with(|| {
                    let was = self.was.get(*w);
                    was.is_some_and(|w| self.was_hidden(who, w))
                })
            };
            if !l.was.iter().any(&mut hides) {
                continue;
            }
            match &g.twins {
                None => {
                    any.insert((l.sort, &l.what));
                }
                Some(t) => {
                    let mut open = t.difference(&who.settled).peekable();
                    if open.peek().is_none() {
                        continue;
                    }
                    out.twins.extend(open);
                }
            }
            if l.head {
                heads.extend(l.item);
            } else {
                out.count += 1;
                counted.extend(l.series);
            }
            out.names.insert(&l.name);
            out.lines.push(l);
        }
        // Only the series itself was hidden, its episodes were not.
        out.count += heads.difference(&counted).count();
        out.any = any.into_iter().collect();
        out
    }

    /// Everything here that somebody was kept from, for later imports; `None` = nothing new.
    pub fn remember(&self, seen: &serde_json::Value) -> Option<serde_json::Value> {
        let kept = self.kept.borrow();
        let ours =
            |(l, ..): &&(usize, String, _)| self.lines[*l].was.iter().any(|w| kept.contains(w));
        let new = self.found.iter().filter(ours);
        let new = new.map(|(_, k, v)| (k.clone(), v.clone()));
        gone::remember(seen, new.chain(self.folders.iter().cloned()))
    }

    fn who<'a>(&self, index: usize, u: &SrcUser, there: &'a Policy, told: bool) -> Who<'a> {
        let hidden = |e: &crate::source::SrcExcluded| {
            let path = owned(e.path.as_deref()?);
            self.hidden.iter().position(|h| *h == path)
        };
        let label = there.parental_rating.as_deref();
        Who {
            allowed: None,
            policy: there,
            score: u.max_rating,
            // A label nobody can read hides everything here as well.
            age: label.map(|l| rating_age(l).map_or(-1, i64::from)),
            sub: u.rights.max_sub_rating,
            hidden: u.rights.excluded.iter().filter_map(hidden).collect(),
            told: told.then_some(index),
            settled: BTreeSet::new(),
            lax: HashSet::new(),
        }
    }

    /// Gives the person their libraries (`p.here`) and returns the titles in them that have to stay
    /// hidden. `index`: their position in `SrcDb::users`.
    pub fn apply(
        &self,
        jf: &SrcDb,
        index: usize,
        person: &mut Person<'_>,
        stock: &Stock,
        users: &mut UsersReport,
    ) -> Hide {
        let twins = self.lost.iter().filter_map(|l| l.twins.as_ref()).flatten();
        let settled = twins.filter(|t| stock.stays_hidden(&person.here, **t));
        let settled: BTreeSet<Id> = settled.copied().collect();
        let (u, p) = (person.src, &mut person.here);
        let notes = &mut users.library_access;
        p.enable_all_folders = false;
        p.enabled_folders = Vec::new();
        p.enable_content_deletion_from_folders = Vec::new();
        if u.rights.unknown && !person.there.is_administrator {
            p.enable_content_deletion = false;
            let v = Verdict {
                why: Some("rights_unknown"),
                ..Verdict::default()
            };
            note("", (&u.name, "watch"), v, None, notes);
            users.folder_limited += 1;
            users.folder_limited_unresolved += 1;
            return Hide::default();
        }
        // A hidden folder nobody can name, or whose place here is not known: its whole library is
        // closed.
        let mut shut: HashSet<Id> = u.rights.closed.iter().map(|l| self.first(*l)).collect();
        let mut lax: HashSet<Id> = HashSet::new();
        for e in &u.rights.excluded {
            let at = e.path.as_deref().map(owned);
            let at = at.and_then(|p| self.hidden.iter().position(|h| *h == p));
            if at.is_some_and(|i| self.placed.contains(&i)) {
                continue;
            }
            let mut ids: Vec<Id> = match e.library {
                Some(l) => vec![self.first(l)],
                None => self.old.keys().copied().collect(),
            };
            // One that is not here at all closes nothing.
            ids.retain(|l| at.is_none() || !self.stand_ins(*l).is_empty());
            for id in ids {
                if shut.insert(id) && at.is_some() {
                    lax.insert(id);
                }
                self.note(id, (&u.name, "watch"), "hidden_folder", notes);
            }
        }
        // `PermissionKind` 16: all libraries.
        let all = u.perms.get(&16).copied().unwrap_or(true);
        let mut seen = self.seen(u, all, notes);
        lax.retain(|l| {
            let had = |s: &Vec<Id>| s.iter().any(|o| self.first(*o) == *l);
            seen.as_ref().is_none_or(had)
        });
        if !shut.is_empty() {
            seen.get_or_insert_with(|| self.all_old())
                .retain(|l| !shut.contains(&self.first(*l)));
        }
        let mut who = self.who(index, u, &person.there, jf.seen_by.contains_key(&u.id));
        (who.settled, who.lax) = (settled, lax);
        match &seen {
            Some(ids) => {
                users.folder_limited += 1;
                let (got, sure) = self.grant(&mut who, ids, (&u.name, "watch"), notes);
                users.folder_mapped_by_content += u32::from(sure);
                users.folder_limited_unresolved += u32::from(got.is_empty());
                p.enabled_folders = got;
            }
            None if u.is_limited() => {
                let mut open = Vec::new();
                for s in &self.shelves {
                    let mut v = self.judge(&who, s, false);
                    if v.why.is_none() && s.groups.is_empty() {
                        v.why = self.not_empty_there(s);
                    }
                    if v.why.is_none() {
                        open.push(s.id);
                    } else {
                        note(&s.name, (&u.name, "watch"), v, Some(&s.name), notes);
                    }
                }
                // "All" counts for every library that comes later too. One of the old server that is
                // not here yet would then open without anybody having looked at it.
                let mut missing = false;
                for old in self.all_old() {
                    if self.is_real(old) && !self.came_over(old) {
                        self.note(old, (&u.name, "watch"), "not_here", notes);
                        missing = true;
                    }
                }
                let every = !open.is_empty() && open.len() == self.shelves.len();
                p.enable_all_folders = every && !missing;
                if !p.enable_all_folders {
                    p.enabled_folders = open;
                }
            }
            None => p.enable_all_folders = true,
        }
        let mut hold = Hide::default();
        if person.src.is_limited() {
            for s in self.shelves.iter().filter(|s| p.can_see_library(s.id)) {
                let v = self.judge(&who, s, false);
                hold.sure.extend(v.hold);
                hold.doubt.extend(v.like);
                hold.near.extend(v.near);
                hold.doubt.extend(&v.doubt.items);
                if v.doubt.files > 0 {
                    let said = Verdict {
                        why: Some("hidden_titles"),
                        titles: v.doubt.names.into_iter().take(EXAMPLES).collect(),
                        count: v.doubt.files,
                        ..Verdict::default()
                    };
                    note(&s.name, (&u.name, "watch"), said, Some(&s.name), notes);
                }
            }
            // Nobody can say what the server left out of its list, so the admin hears that it did.
            for old in &self.unlisted {
                self.note(*old, (&u.name, "watch"), "not_listed", notes);
            }
            hold.any = self.keep(&who);
            let gone = self.missing(&who);
            let why = |l: &&Line| {
                let what = l.what.clone();
                Some((gone::key(l)?, Why { sort: l.sort, what }))
            };
            hold.why = gone.lines.iter().filter_map(why).collect();
            if gone.count > 0 {
                let titles = gone.names.iter().take(EXAMPLES);
                let said = Verdict {
                    why: Some("hidden_missing"),
                    titles: titles.map(|t| (*t).to_owned()).collect(),
                    count: gone.count,
                    ..Verdict::default()
                };
                note("", (&u.name, "watch"), said, None, notes);
            }
        }
        // Deleting asks only where a title lay: what they may not see they can not delete.
        let plain = Policy::default();
        let mut who = Who {
            score: None,
            sub: None,
            hidden: who.hidden,
            settled: who.settled,
            lax: who.lax,
            ..self.who(index, u, &plain, false)
        };
        let ids = &u.rights.deletion_folders;
        let ids: Vec<Id> = ids
            .iter()
            .filter(|l| !shut.contains(&self.first(**l)))
            .copied()
            .collect();
        p.enable_content_deletion_from_folders =
            self.grant(&mut who, &ids, (&u.name, "delete"), notes).0;
        if !ids.is_empty() {
            self.keep(&who);
        }
        hold
    }

    /// One note about these titles.
    pub fn note_titles(
        &self,
        why: &'static str,
        name: &str,
        all: &BTreeSet<Id>,
        stock: &Stock,
        users: &mut UsersReport,
    ) {
        let titles = all.iter().filter_map(|id| stock.items.get(id));
        let titles: BTreeSet<&str> = titles.map(|i| i.title.as_str()).collect();
        let titles = titles.into_iter().take(EXAMPLES);
        let v = Verdict {
            why: Some(why),
            titles: titles.map(str::to_owned).collect(),
            count: all.len(),
            ..Verdict::default()
        };
        note("", (name, "watch"), v, None, &mut users.library_access);
    }

    /// Names what this person sees here although no title of the old server is it. One of these may be
    /// a hidden one that nobody can recognize; the admin is only asked to look through them.
    pub fn note_new(&self, person: &Person<'_>, stock: &Stock, users: &mut UsersReport) {
        let mut all: BTreeSet<Id> = BTreeSet::new();
        for (proof, g) in self.shelves.iter().flat_map(|s| &s.groups) {
            let new = match proof {
                Proof::New { like, titled, .. } => like.is_empty() && !titled,
                p => *p == Proof::Unknown,
            };
            if new {
                all.extend(g.items.iter().filter(|id| stock.shows(&person.here, **id)));
            }
        }
        if !all.is_empty() {
            self.note_titles("not_known", &person.src.name, &all, stock, users);
        }
    }

    /// Later imports have to know which of what this person was kept from is here. Whether there is any.
    fn keep(&self, who: &Who<'_>) -> bool {
        let was = self.was.iter().enumerate();
        let hid = was.filter(|(_, w)| self.was_hidden(who, w));
        let hid: BTreeSet<usize> = hid.map(|(i, _)| i).collect();
        let any = !hid.is_empty();
        self.kept.borrow_mut().extend(hid);
        any
    }

    /// Collections and playlists are "folders" of the old server too: those are no library.
    fn is_real(&self, old: Id) -> bool {
        self.old.get(&old).is_some_and(|o| !o.1.is_empty()) || self.listed.contains_key(&old)
    }

    /// The libraries here that are the old one or a part of it, and whether titles or folders say so.
    fn stand_ins(&self, old: Id) -> Vec<(&Shelf, bool)> {
        let of = |s: &Shelf| s.holds.get(&old).copied().unwrap_or(0);
        let all = self.shelves.iter().map(of);
        let (total, max) = all.fold((0, 0), |(t, m), n| (t + n, m.max(n)));
        let part = |s: &&Shelf| {
            let n = of(s);
            n > 0 && (n == max || n * 100 >= total * MIN_SHARE_PERCENT) || s.stands.contains(&old)
        };
        let mine: Vec<(&Shelf, bool)> = self
            .shelves
            .iter()
            .filter(part)
            .map(|s| (s, true))
            .collect();
        if !mine.is_empty() {
            return mine;
        }
        self.by_name(old).map(|s| (s, false)).into_iter().collect()
    }

    /// Its folder is here, or every one of its titles. A few of them in another library are not it:
    /// the rest may come later.
    fn came_over(&self, old: Id) -> bool {
        let here: usize = self.shelves.iter().filter_map(|s| s.holds.get(&old)).sum();
        let there = self.listed.get(&old).copied().unwrap_or(0);
        let folder = |s: &Shelf| s.stands.contains(&old) || s.came.contains(&old);
        let whole = here >= there && !self.unlisted.contains(&old);
        (whole || self.shelves.iter().any(folder)) && !self.stand_ins(old).is_empty()
    }

    fn all_old(&self) -> Vec<Id> {
        let mut all: Vec<Id> = self.old.keys().copied().collect();
        all.retain(|l| !self.off.contains(l));
        all.sort();
        all
    }

    /// The libraries here behind `ids`, all of them old libraries the person has `right` to, and
    /// whether titles or folders say so.
    fn grant(
        &self,
        who: &mut Who<'_>,
        ids: &[Id],
        (user, right): (&str, &'static str),
        notes: &mut Vec<AccessNote>,
    ) -> (Vec<Id>, bool) {
        let mut olds: Vec<Id> = Vec::new();
        for id in ids {
            if self.unclear.contains_key(id) {
                self.note(*id, (user, right), "same_name", notes);
                continue;
            }
            let id = self.first(*id);
            if !olds.contains(&id) && !self.off.contains(&id) {
                olds.push(id);
            }
        }
        who.allowed = Some(olds.iter().copied().collect());
        let (mut out, mut sure) = (Vec::new(), false);
        for old in olds {
            let (mut got, mut refused) = (Vec::new(), false);
            for (s, known) in self.stand_ins(old) {
                let mut v = self.judge(who, s, right == "delete");
                let empty = s.groups.is_empty();
                if v.why.is_none() && empty && self.listed.contains_key(&old) {
                    // Its titles are not in here: not mounted, or not read.
                    v.why = Some("not_read");
                }
                if v.why.is_none() && !known && empty && !self.same_folder(old, s) {
                    v.why = Some("unknown_titles");
                }
                if v.why.is_none() {
                    got.push(s.id);
                    sure |= known;
                } else {
                    refused = true;
                    note(&self.name(old), (user, right), v, Some(&s.name), notes);
                }
            }
            if got.is_empty() && !refused && self.is_real(old) {
                self.note(old, (user, right), "not_here", notes);
            }
            for l in got {
                if !out.contains(&l) {
                    out.push(l);
                }
            }
        }
        (out, sure)
    }

    /// Why nobody can say what will be in a library without any title: it is none of the old ones,
    /// or one that was not empty there.
    fn not_empty_there(&self, s: &Shelf) -> Option<&'static str> {
        let is = |old: &Id| {
            let named = self.by_name(*old).is_some_and(|n| n.id == s.id);
            s.stands.contains(old) || named && self.same_folder(*old, s)
        };
        let olds: Vec<&Id> = self.old.keys().filter(|old| is(old)).collect();
        if olds.is_empty() || olds.iter().any(|old| self.off.contains(old)) {
            return Some("unknown_titles");
        }
        let had = olds.iter().any(|old| self.listed.contains_key(old));
        had.then_some("not_read")
    }

    /// The library here that has the old one's name, when nothing better is known.
    fn by_name(&self, old: Id) -> Option<&Shelf> {
        let key = |t: &str| t.trim().to_lowercase();
        let name = key(&self.old.get(&old)?.0);
        let mut same = self.shelves.iter().filter(|s| key(&s.name) == name);
        match (same.next(), same.next()) {
            (Some(s), None) => Some(s),
            _ => None,
        }
    }

    /// A library of the same name without any title to go by: its folder has to be called the same.
    fn same_folder(&self, old: Id, s: &Shelf) -> bool {
        let Some((_, folders)) = self.old.get(&old) else {
            return false;
        };
        let last = |r: &PathBuf| {
            let n = Path::file_name(r)?;
            Some(n.to_string_lossy().to_lowercase())
        };
        folders.is_empty()
            || s.roots
                .iter()
                .filter_map(last)
                .any(|n| folders.contains(&n))
    }

    fn name(&self, old: Id) -> String {
        self.old.get(&old).map(|o| o.0.clone()).unwrap_or_default()
    }

    fn note(
        &self,
        old: Id,
        who: (&str, &'static str),
        why: &'static str,
        notes: &mut Vec<AccessNote>,
    ) {
        let v = Verdict {
            why: Some(why),
            ..Verdict::default()
        };
        note(&self.name(old), who, v, None, notes);
    }

    /// The old libraries this person may see. `None` = all of them, also later ones.
    /// `BlockedMediaFolders` decides alone when there is one (Jellyfin `Folder.IsVisible`).
    fn seen(&self, u: &SrcUser, all: bool, notes: &mut Vec<AccessNote>) -> Option<Vec<Id>> {
        if !u.blocked_folders.is_empty() {
            let mut blocked: HashSet<Id> = HashSet::new();
            for b in &u.blocked_folders {
                match self.unclear.get(b) {
                    // One of them is meant: none is shown.
                    Some(any) => {
                        blocked.extend(any);
                        self.note(*b, (&u.name, "watch"), "same_name", notes);
                    }
                    None => {
                        blocked.insert(self.first(*b));
                    }
                }
            }
            let mut rest = self.all_old();
            rest.retain(|l| !blocked.contains(l) && !self.unclear.contains_key(l));
            return Some(rest);
        }
        (!all).then(|| u.folders.clone())
    }

    /// What kept the person there from something and does not keep the account `has` here from it.
    /// `may`: what the import would have given them, `hold`: what it would have hidden.
    pub fn lacks(
        &self,
        has: &Policy,
        may: &Policy,
        hold: &BTreeSet<Id>,
        stock: &Stock,
    ) -> Vec<&'static str> {
        let age = |p: &Policy| {
            p.parental_rating
                .as_deref()
                .map(|l| rating_age(l).unwrap_or(0))
        };
        let lower = |t: &[String]| -> BTreeSet<String> {
            t.iter().map(|t| t.trim().to_lowercase()).collect()
        };
        let not_in = |a: &[String], b: &[String]| !lower(a).is_subset(&lower(b));
        let (now, groups) = (has.unrated_groups(), may.unrated_groups());
        let extra = |s: &Shelf| has.can_see_library(s.id) && !may.can_see_library(s.id);
        let deletes = |p: &Policy, l: Id| {
            p.enable_content_deletion || p.enable_content_deletion_from_folders.contains(&l)
        };
        let shown = |id: &Id| {
            let there = stock.items.get(id);
            there.is_some_and(|i| has.can_see_library(i.library)) && !stock.stays_hidden(has, *id)
        };
        let all = [
            ("libraries", self.shelves.iter().any(extra)),
            (
                "age",
                age(may).is_some_and(|m| age(has).is_none_or(|h| h > m)),
            ),
            ("unrated", groups.iter().any(|g| !now.contains(g))),
            (
                "tags",
                not_in(&may.blocked_tags, &has.blocked_tags)
                    || !may.allowed_tags.is_empty()
                        && (has.allowed_tags.is_empty()
                            || not_in(&has.allowed_tags, &may.allowed_tags)),
            ),
            ("titles", hold.iter().any(shown)),
            (
                "hours",
                !may.access_schedules.is_empty()
                    && (has.access_schedules.is_empty()
                        || has
                            .access_schedules
                            .iter()
                            .any(|h| !may.access_schedules.contains(h))),
            ),
            (
                "delete",
                has.enable_content_deletion && !may.enable_content_deletion
                    || self
                        .shelves
                        .iter()
                        .any(|s| deletes(has, s.id) && !deletes(may, s.id)),
            ),
            ("disabled", may.is_disabled && !has.is_disabled),
            (
                "playback",
                !may.enable_media_playback && has.enable_media_playback,
            ),
            (
                "download",
                !may.enable_content_downloading && has.enable_content_downloading,
            ),
            (
                "live_tv",
                !may.enable_live_tv_access && has.enable_live_tv_access,
            ),
            (
                "remote",
                !may.enable_remote_access && has.enable_remote_access,
            ),
            ("devices", !may.enable_all_devices && has.enable_all_devices),
        ];
        all.into_iter()
            .filter(|(_, l)| *l)
            .map(|(n, _)| n)
            .collect()
    }

    /// The old server hid the group itself from the person.
    pub fn hides_collection(&self, jf: &SrcDb, person: &Person<'_>, c: &SrcCollection) -> bool {
        if !person.is_judged() {
            return false;
        }
        if let Some(saw) = jf.seen_by.get(&person.src.id) {
            return !saw.contains(&c.id);
        }
        let was = Was {
            place: BTreeSet::new(),
            group: UnratedItem::Movie,
            rating: Rating::of(&c.mark, self.scored),
            text: None,
            tags: c.mark.tags.clone(),
            hidden: Vec::new(),
            told: None,
        };
        let who = self.who(0, person.src, &person.there, false);
        Access::marked_there(&who, &was) != Seen::Yes
    }
}

fn lower(tag: &str) -> String {
    tag.trim().to_lowercase()
}

fn blocks(p: &Policy, tags: &[String]) -> bool {
    let blocked = |t: &String| p.blocked_tags.iter().any(|b| lower(b) == lower(t));
    tags.iter().any(blocked)
}

fn note(
    library: &str,
    (user, right): (&str, &'static str),
    v: Verdict,
    here: Option<&str>,
    notes: &mut Vec<AccessNote>,
) {
    let note = AccessNote {
        user: user.to_owned(),
        library: library.to_owned(),
        reason: v.why.unwrap_or_default(),
        here: here.map(str::to_owned),
        right,
        limits: Vec::new(),
        titles: v.titles,
        count: u32::try_from(v.count).unwrap_or(u32::MAX),
    };
    if !notes.contains(&note) {
        notes.push(note);
    }
}

/// What the new titles in these libraries are.
fn facts(x: &Inputs<'_>, shelves: &[Shelf]) -> HashMap<Id, Fact> {
    let new = |(proof, g): (&Proof, &Group)| {
        matches!(proof, Proof::New { .. }).then(|| g.items.iter().copied().collect::<Vec<_>>())
    };
    let all = shelves.iter().flat_map(|s| s.groups.iter()).filter_map(new);
    let fact = |id: Id| {
        let own = x.stock.items.get(&id)?;
        let mut top = (id, own);
        while let Some(up) = top.1.parent {
            let Some(i) = x.stock.items.get(&up) else {
                break;
            };
            if up == id || !matches!(i.kind, ItemKind::Season | ItemKind::Series) {
                break;
            }
            top = (up, i);
        }
        let fact = Fact {
            sort: sort_of(own.kind),
            title: own.title.clone(),
            files: own.files.max(1),
            what: What {
                series: matches!(top.1.kind, ItemKind::Series | ItemKind::Season),
                ids: x.ids.get(&top.0).cloned().unwrap_or_default(),
            },
        };
        Some((id, fact))
    };
    all.flatten().filter_map(fact).collect()
}

// ---- Tracing every file here back to the old server ----

struct Trace {
    olds: Vec<Old>,
    roots: Vec<Root>,
    /// Path below its library folder -> the old files there.
    by_rest: HashMap<String, Vec<usize>>,
    /// The last parts of those paths, to skip most lookups.
    lasts: HashSet<String>,
    /// Old folder (index) -> the folder it is here.
    pairs: Vec<(usize, String)>,
    /// Source item -> its old file.
    of_item: HashMap<Id, (Vec<usize>, usize)>,
    /// Old folders with one single title in them -> its old files. What else lies there belongs to it.
    alone: HashMap<String, Option<(Id, Vec<usize>)>>,
    /// Tags of old folders and albums, by path.
    tagged: HashMap<String, Vec<String>>,
    /// Every title and file of the old server, to see which of them are gone.
    lines: Vec<Line>,
}

/// A file there that the engine never reads: theme music, samples, hidden files.
fn is_never_read(rest: &str) -> bool {
    use swiftly_naming::{ExtraKind, RelPath, classify_extra, is_ignored_path};
    let path = RelPath::new(rest);
    let kind = classify_extra(&path, "");
    let kinds = [
        ExtraKind::ThemeSong,
        ExtraKind::ThemeVideo,
        ExtraKind::Sample,
    ];
    kind.is_some_and(|k| kinds.contains(&k)) || is_ignored_path(&path)
}

/// The folders around a path, the innermost last.
fn dirs(path: &[&str]) -> Vec<String> {
    (1..path.len()).map(|n| path[..n].join("/")).collect()
}

/// The old files a path here may be: `(old file, folder here that stands for its library folder)`.
fn hits<'a>(
    path: &'a str,
    by_rest: &HashMap<String, Vec<usize>>,
    lasts: &HashSet<String>,
) -> Vec<(usize, &'a str)> {
    // Where each part of the path starts.
    let starts: Vec<usize> = path
        .char_indices()
        .filter(|(_, c)| *c == '/')
        .map(|(i, _)| i + 1)
        .collect();
    let mut out = Vec::new();
    let n = starts.len();
    for up in 0..=DISC_DEPTH.min(n.saturating_sub(1)) {
        let Some(last) = starts.get(n - 1 - up) else {
            break;
        };
        let end = starts.get(n - up).map_or(path.len(), |s| s - 1);
        if !lasts.contains(&path[*last..end]) {
            continue;
        }
        for s in starts.iter().filter(|s| *s <= last) {
            for i in by_rest.get(&path[*s..end]).into_iter().flatten() {
                out.push((*i, &path[..s - 1]));
            }
        }
        if !out.is_empty() {
            break;
        }
    }
    out
}

impl Trace {
    fn new(x: &Inputs<'_>, a: &mut Access) -> Trace {
        let mut t = Trace {
            olds: Vec::new(),
            roots: Vec::new(),
            by_rest: HashMap::new(),
            lasts: HashSet::new(),
            pairs: Vec::new(),
            of_item: HashMap::new(),
            alone: HashMap::new(),
            tagged: HashMap::new(),
            lines: Vec::new(),
        };
        t.read_roots(x.jf);
        t.read_olds(x.jf, a);
        t.read_pairs(x);
        t
    }

    fn root(&mut self, path: Vec<String>, lib: Id) {
        if path.is_empty() {
            return;
        }
        match self.roots.iter_mut().find(|r| r.parts == path) {
            Some(r) => {
                r.libs.insert(lib);
            }
            None => self.roots.push(Root {
                parts: path,
                libs: BTreeSet::from([lib]),
                listed: 0,
            }),
        }
    }

    fn read_roots(&mut self, jf: &SrcDb) {
        for l in &jf.libraries {
            for r in &l.roots {
                self.root(owned(r), l.id);
            }
        }
    }

    /// Libraries whose folders the source does not name: the folder all their files share.
    fn guess_roots(&mut self, files: &[(String, BTreeSet<Id>)]) {
        let have: BTreeSet<Id> = self.roots.iter().flat_map(|r| r.libs.clone()).collect();
        let mut shared: HashMap<Id, Vec<String>> = HashMap::new();
        for (path, place) in files {
            let mut dir = owned(path);
            dir.pop();
            for l in place.difference(&have) {
                shared
                    .entry(*l)
                    .and_modify(|s| {
                        let same = s.iter().zip(&dir).take_while(|(a, b)| a == b).count();
                        s.truncate(same);
                    })
                    .or_insert_with(|| dir.clone());
            }
        }
        let mut shared: Vec<_> = shared.into_iter().collect();
        shared.sort();
        for (l, dir) in shared {
            self.root(dir, l);
        }
    }

    fn read_olds(&mut self, jf: &SrcDb, a: &mut Access) {
        let by_id: HashMap<Id, &SrcItem> = jf.items.iter().map(|i| (i.id, i)).collect();
        let marks = |id: Id| -> SrcMark {
            // Its own rating, else that of its season or series; tags add up.
            let mut out = jf.marks.get(&id).cloned().unwrap_or_default();
            let mut next = by_id.get(&id).copied();
            for _ in 0..2 {
                let Some(i) = next else { break };
                let up = i
                    .parent_id
                    .filter(|p| by_id.contains_key(p))
                    .or(i.series_id);
                let Some(up) = up.filter(|u| *u != i.id) else {
                    break;
                };
                if let Some(m) = jf.marks.get(&up) {
                    if out.rating.is_none() && out.score.is_none() {
                        out.rating.clone_from(&m.rating);
                        out.score = m.score;
                        out.sub = m.sub;
                    }
                    out.tag(m.tags.iter().map(String::as_str));
                }
                next = by_id.get(&up).copied();
            }
            out
        };
        // What it is by its numbers: a film's own, or those of the series. A version is what its film is.
        let what = |id: Id| {
            let film = jf.versions.get(&id).unwrap_or(&id);
            let own = by_id.get(film).or(by_id.get(&id)).copied();
            let series = own.and_then(|i| by_id.get(&i.series_id?).copied());
            let top = series.or(own);
            What {
                series: top.is_some_and(|i| i.kind != SrcKind::Movie),
                ids: top.map(|i| i.providers.clone()).unwrap_or_default(),
            }
        };
        // Path, libraries said, kind, marks, the item it is.
        struct Row {
            id: Option<Id>,
            path: Option<String>,
            said: Option<Id>,
            kind: ItemKind,
            group: UnratedItem,
            mark: SrcMark,
            /// The marks of the film it is a version of: they count beside its own.
            film: Option<SrcMark>,
            item: Option<Id>,
            of: Option<Id>,
            name: String,
        }
        let mut rows: Vec<Row> = Vec::new();
        for i in &jf.items {
            rows.push(Row {
                // The server only shows the film it is a version of.
                id: jf.versions.get(&i.id).copied().or(Some(i.id)),
                path: i.path.clone().filter(|_| i.kind.has_file()),
                said: folder_of(jf, &by_id, i.top_parent, i.parent_id, Some(i)),
                kind: kind_of(i.kind),
                group: match i.kind {
                    SrcKind::Movie => UnratedItem::Movie,
                    _ => UnratedItem::Series,
                },
                mark: marks(i.id),
                film: jf.versions.get(&i.id).map(|f| marks(*f)),
                item: Some(i.id),
                of: None,
                name: match i.series_id.and_then(|s| by_id.get(&s)) {
                    Some(s) if i.kind == SrcKind::Episode => s.name.clone(),
                    _ => i.name.clone(),
                },
            });
        }
        // The only film in a folder.
        let mut films: HashMap<String, Option<Id>> = HashMap::new();
        for i in jf.items.iter().filter(|i| i.kind == SrcKind::Movie) {
            if let Some(dir) = i.path.as_deref().and_then(|p| dirs(&parts(p)).pop()) {
                let at = films.entry(dir).or_insert(Some(i.id));
                at.take_if(|o| *o != i.id);
            }
        }
        for f in &jf.files {
            let path = parts(&f.path);
            // 10.8 keeps another version as a plain video beside the film, without a word about it.
            let beside = || {
                let dir = dirs(&path).pop()?;
                let root = self.roots.iter().any(|r| r.parts.join("/") == dir);
                (f.group == UnratedItem::Other && f.kind == ItemKind::Video && !root)
                    .then(|| films.get(&dir).copied().flatten())
                    .flatten()
            };
            let of = f.of.or_else(beside);
            let owner = of.and_then(|o| by_id.get(&o).copied());
            let mut mark = f.mark.clone();
            let mut film = of.map(marks);
            if mark.is_empty() {
                mark = film.take().unwrap_or_default();
            }
            rows.push(Row {
                id: f.id.or(f.of),
                path: Some(f.path.clone()),
                said: folder_of(jf, &by_id, f.top_parent, f.parent, owner),
                kind: f.kind,
                group: f.group,
                mark,
                film,
                item: None,
                of,
                name: match owner {
                    Some(o) => o.name.clone(),
                    None => path.last().copied().unwrap_or_default().to_owned(),
                },
            });
        }
        let guess: Vec<(String, BTreeSet<Id>)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    r.path.clone()?,
                    r.said.map(|s| a.first(s)).into_iter().collect(),
                ))
            })
            .collect();
        self.guess_roots(&guess);
        let asked = |u: &SrcUser| jf.seen_by.get(&u.id);
        let asked: Vec<(usize, &HashSet<Id>)> = jf
            .users
            .iter()
            .enumerate()
            .filter_map(|(i, u)| Some((i, asked(u)?)))
            .collect();
        // Tags of folders only matter to somebody with a rule about tags.
        let rules = |u: &SrcUser| u.rights.blocked_tags.len() + u.rights.allowed_tags.len() > 0;
        let mut library_tags: HashMap<Id, Vec<&str>> = HashMap::new();
        if jf.users.iter().any(rules) {
            for f in &jf.folder_tags {
                match (&f.path, f.library) {
                    (Some(p), _) => {
                        let at = self.tagged.entry(parts(p).join("/")).or_default();
                        at.extend(f.tags.iter().cloned());
                    }
                    (None, Some(l)) => {
                        let at = library_tags.entry(a.first(l)).or_default();
                        at.extend(f.tags.iter().map(String::as_str));
                    }
                    (None, None) => {}
                }
            }
        }
        let mut classes: HashMap<Was, usize> = HashMap::new();
        let mut versions: HashMap<Id, usize> = HashMap::new();
        for r in rows {
            let said = r.said.map(|s| a.first(s));
            let path = r.path.as_deref().map(parts).unwrap_or_default();
            // The library the server names, and the folder of it that is furthest inside; two
            // libraries may name the same folder. Only when the server does not say it, the
            // innermost folder around the file decides.
            let around = self.roots.iter().enumerate();
            let around = around.filter(|(_, r)| below(&path, &r.parts));
            let mine = around.filter(|(_, r)| said.is_none_or(|s| r.libs.contains(&s)));
            let root = mine.max_by_key(|(_, r)| r.parts.len()).map(|(i, _)| i);
            let mut place: BTreeSet<Id> = said.into_iter().collect();
            if let Some(i) = root {
                place.extend(&self.roots[i].libs);
            }
            let around = dirs(&path);
            let folder_tags = around.iter().filter_map(|d| self.tagged.get(d)).flatten();
            let of_library = place.iter().filter_map(|l| library_tags.get(l)).flatten();
            let inherited: BTreeSet<&str> = folder_tags
                .map(String::as_str)
                .chain(of_library.copied())
                .collect();
            let hidden = a.hidden.iter().enumerate();
            let hidden: Vec<usize> = hidden
                .filter(|(_, h)| below(&path, h))
                .map(|(i, _)| i)
                .collect();
            let told: Option<Vec<usize>> = r.id.filter(|_| !asked.is_empty()).map(|id| {
                let saw = asked.iter().filter(|(_, saw)| saw.contains(&id));
                saw.map(|(i, _)| *i).collect()
            });
            let mut class = |mark: &SrcMark, was: &mut Vec<Was>| {
                let mut mark = mark.clone();
                mark.tag(inherited.iter().copied());
                mark.tags.sort();
                let one = Was {
                    group: r.group,
                    rating: Rating::of(&mark, jf.scored),
                    text: mark.rating.as_deref().map(|t| t.trim().to_owned()),
                    told: told.clone(),
                    tags: mark.tags,
                    hidden: hidden.clone(),
                    place: place.clone(),
                };
                let next = classes.len();
                let i = *classes.entry(one.clone()).or_insert(next);
                if i == next {
                    was.push(one);
                }
                i
            };
            let i = class(&r.mark, &mut a.was);
            let film = r.film.as_ref().map(|m| class(m, &mut a.was));
            if let Some(o) = r.of {
                *versions.entry(o).or_default() += 1;
            }
            if let Some(id) = r.item {
                let all = std::iter::once(i).chain(film).collect();
                self.of_item
                    .insert(id, (all, usize::from(r.path.is_some())));
            }
            let is_title = matches!(
                r.kind,
                ItemKind::Movie | ItemKind::Episode | ItemKind::Series
            );
            let rest = match root {
                Some(i) => path[self.roots[i].parts.len()..].join("/"),
                None => path.join("/"),
            };
            let mut line = None;
            if r.path.is_some() && !is_never_read(&rest) || r.path.is_none() && is_title {
                line = Some(self.lines.len());
                let item = r.item.or(r.of);
                let version = item.is_some_and(|i| jf.versions.contains_key(&i));
                self.lines.push(Line {
                    was: std::iter::once(i).chain(film).collect(),
                    sort: sort_of(r.kind),
                    name: r.name,
                    head: r.kind == ItemKind::Series,
                    path: r.path.as_ref().map(|_| path.join("/")),
                    item,
                    series: item.and_then(|i| by_id.get(&i)?.series_id),
                    more: r.item.is_none() || version,
                    what: item.map(what).unwrap_or_default(),
                });
            }
            if r.path.is_none() {
                continue;
            }
            if let Some(dir) = around.last() {
                let owner = r.of.or(r.item).or(r.id).unwrap_or_default();
                let at = self.alone.entry(dir.clone());
                let at = at.or_insert_with(|| Some((owner, Vec::new())));
                at.take_if(|(o, _)| *o != owner || owner == Id::default());
                if let Some((_, was)) = at {
                    was.push(i);
                    was.extend(film);
                }
            }
            for l in &a.was[i].place {
                *a.listed.entry(*l).or_default() += 1;
            }
            if let Some(i) = root {
                self.roots[i].listed += 1;
            }
            if let Some(last) = path.last() {
                self.lasts.insert((*last).to_owned());
            }
            let at = self.by_rest.entry(rest).or_default();
            for was in [Some(i), film].into_iter().flatten() {
                at.push(self.olds.len());
                self.olds.push(Old { root, was, line });
            }
        }
        // Titles without any path still say whose library it was.
        for (item, (was, _)) in &self.of_item {
            if by_id.get(item).is_some_and(|i| i.path.is_none()) {
                for l in was.iter().flat_map(|w| &a.was[*w].place) {
                    a.listed.entry(*l).or_insert(0);
                }
            }
        }
        for (o, n) in versions {
            if let Some(i) = self.of_item.get_mut(&o) {
                i.1 += n;
            }
        }
        a.listed.retain(|l, _| a.old.contains_key(l));
    }

    /// The old files a path here may be. `true`: only those that lie in the folder that is the old one.
    fn near(&self, path: &str) -> (Vec<usize>, bool) {
        let near = hits(path, &self.by_rest, &self.lasts);
        let paired = |i: usize, dir: &str| {
            let root = self.olds[i].root;
            self.pairs.iter().any(|(r, d)| Some(*r) == root && d == dir)
        };
        let same: Vec<usize> = near
            .iter()
            .filter(|(i, dir)| paired(*i, dir))
            .map(|(i, _)| *i)
            .collect();
        if !same.is_empty() {
            return (same, true);
        }
        // A bare file name says little, a folder with it is enough.
        let deep = |dir: &str| path[dir.len() + 1..].contains('/');
        let here = |dir: &str| self.pairs.iter().any(|(_, d)| d == dir);
        let used = near.iter().filter(|(_, d)| deep(d) || here(d));
        (used.map(|(i, _)| *i).collect(), false)
    }

    /// What of the old server is not here, file by file.
    fn gone(&mut self, x: &Inputs<'_>) -> gone::Result {
        let hits: Vec<(Vec<usize>, bool)> = x
            .stock
            .files
            .iter()
            .map(|f| {
                let (olds, same) = self.near(&f.path);
                let mut lines: Vec<usize> =
                    olds.iter().filter_map(|o| self.olds[*o].line).collect();
                lines.sort_unstable();
                lines.dedup();
                (lines, same)
            })
            .collect();
        gone::search(&gone::Search {
            lines: &self.lines,
            stock: x.stock,
            hits: &hits,
            map: &|i| x.m.map.get(&i).map(|(e, _)| *e),
            seen: x.seen,
        })
    }

    /// Which folder here is which old one. The files prove it: at least half of what the old folder
    /// had lies at the same place below the new one. Only an old folder without any file is taken
    /// at its word. What an import has proved once stays so, also when most of it is deleted since.
    fn read_pairs(&mut self, x: &Inputs<'_>) {
        let mut found: HashMap<(usize, &str), HashSet<usize>> = HashMap::new();
        for f in &x.stock.files {
            for (i, dir) in hits(&f.path, &self.by_rest, &self.lasts) {
                if let Some(r) = self.olds[i].root {
                    found.entry((r, dir)).or_default().insert(i);
                }
            }
        }
        let mut pairs: Vec<(usize, String)> = found
            .into_iter()
            .filter(|((r, dir), n)| {
                let r = &self.roots[*r];
                n.len() * 2 >= r.listed || gone::is_known(x.seen, &r.parts, dir)
            })
            .map(|((r, dir), _)| (r, dir.to_owned()))
            .collect();
        for (from, to) in x.folders {
            let from = owned(from);
            let empty = |r: &(usize, &Root)| r.1.parts == from && r.1.listed == 0;
            if let Some((i, _)) = self.roots.iter().enumerate().find(empty) {
                pairs.push((i, to.to_string_lossy().trim_end_matches('/').to_owned()));
            }
        }
        pairs.sort();
        pairs.dedup();
        self.pairs = pairs;
    }

    /// The old path of `path`, for every pair of folders around it.
    fn before(&self, path: &str) -> Vec<Vec<String>> {
        let mut out: Vec<Vec<String>> = Vec::new();
        for (r, dir) in &self.pairs {
            let rest = path.strip_prefix(dir.as_str());
            if let Some(rest) = rest.and_then(|p| p.strip_prefix('/')) {
                let mut p = self.roots[*r].parts.clone();
                p.extend(owned(rest));
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }

    /// The old libraries around an old path, level by level. The innermost folder decides alone
    /// when the old server is known to have kept its titles apart.
    fn around(&self, path: &[String]) -> Vec<BTreeSet<Id>> {
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        let mut all: Vec<&Root> = self
            .roots
            .iter()
            .filter(|r| below(&path, &r.parts))
            .collect();
        all.sort_by_key(|r| std::cmp::Reverse(r.parts.len()));
        let own = all.first().is_some_and(|r| r.listed > 0);
        let n = if own { 1 } else { all.len() };
        all.into_iter().take(n).map(|r| r.libs.clone()).collect()
    }

    /// What is known about one file here. `was`: the old titles it was matched with.
    fn proof(&self, x: &Inputs<'_>, a: &Access, path: &str, t: Titles) -> Proof {
        let sorted = |mut v: Vec<usize>| {
            v.sort_unstable();
            v.dedup();
            v
        };
        let (near, same) = self.near(path);
        let near: Vec<usize> = near.iter().map(|i| self.olds[*i].was).collect();
        if same {
            return Proof::Same(sorted(near));
        }
        let before = self.before(path);
        let around: Vec<BTreeSet<Id>> = before.iter().flat_map(|p| self.around(p)).collect();
        let listed = |l: &BTreeSet<Id>| !l.iter().any(|l| x.jf.unlisted.contains(l));
        if x.jf.complete && !around.is_empty() && around.iter().all(listed) {
            let mut like = t.was.clone();
            // The same file below another old folder: somebody may have moved it here.
            like.extend(near);
            let mut hidden: Vec<usize> = Vec::new();
            let mut tags: BTreeSet<String> = BTreeSet::new();
            for p in &before {
                let p: Vec<&str> = p.iter().map(String::as_str).collect();
                let around = dirs(&p);
                // Another file in the folder of a single title: a version, a part or an extra of it.
                let own = around
                    .last()
                    .filter(|_| !self.roots.iter().any(|r| r.parts == p[..p.len() - 1]));
                let one = own.and_then(|d| self.alone.get(d)?.as_ref());
                like.extend(one.into_iter().flat_map(|(_, was)| was));
                tags.extend(
                    around
                        .iter()
                        .filter_map(|d| self.tagged.get(d))
                        .flatten()
                        .cloned(),
                );
                let in_it = a.hidden.iter().enumerate();
                hidden.extend(in_it.filter(|(_, h)| below(&p, h)).map(|(i, _)| i));
            }
            let titled = !t.was.is_empty();
            let mut around = around;
            around.sort();
            around.dedup();
            return Proof::New {
                around,
                hidden: sorted(hidden),
                like: sorted(like),
                titled,
                tags: tags.into_iter().collect(),
            };
        }
        t.proof(sorted)
    }

    /// `known`: old files whose title here an earlier import knew.
    fn shelves(&self, x: &Inputs<'_>, a: &Access, known: &[(usize, Id)]) -> Vec<Shelf> {
        let mut out: Vec<Shelf> = x
            .stock
            .libs
            .iter()
            .map(|l| Shelf {
                id: l.id,
                name: l.name.clone(),
                roots: l.roots.clone(),
                unread: x.stock.unread.contains(&l.id),
                stands: x
                    .targets
                    .iter()
                    .filter(|(_, t)| t.contains(&l.id))
                    .map(|(old, _)| *old)
                    .collect(),
                ..Shelf::default()
            })
            .collect();
        let at: HashMap<Id, usize> = out.iter().enumerate().map(|(i, s)| (s.id, i)).collect();
        // Every old title that was matched with this one.
        let mut titles: HashMap<Id, Titles> = HashMap::new();
        for i in &x.jf.items {
            if let Some((e, _)) = x.m.map.get(&i.id)
                && let Some((was, files)) = self.of_item.get(&i.id)
            {
                let t = titles.entry(*e).or_default();
                t.was.extend(was);
                t.there += files;
            }
        }
        for (line, e) in known {
            let t = titles.entry(*e).or_default();
            t.was.extend(&self.lines[*line].was);
            t.there += 1;
        }
        // `files`: how many it adds to the library. A slice of an album file is none of its own.
        let mut add = |lib: Id, name: String, item: Option<Id>, files: usize, proof: Proof| {
            let Some(s) = at.get(&lib).and_then(|i| out.get_mut(*i)) else {
                return;
            };
            let was: &[usize] = match &proof {
                Proof::Same(w) | Proof::Title { was: w, .. } => w,
                Proof::New { like, .. } => like,
                Proof::Unknown => &[],
            };
            let owners: BTreeSet<Id> = was
                .iter()
                .filter_map(|i| a.was.get(*i))
                .flat_map(|w| &w.place)
                .copied()
                .collect();
            for o in owners {
                *s.holds.entry(o).or_default() += files;
            }
            let g = s.groups.entry(proof).or_default();
            g.files += files;
            g.bare += usize::from(item.is_none());
            g.items.extend(item);
            if g.names.len() < EXAMPLES {
                g.names.insert(name);
            }
        };
        let of = |id: Id, here: usize| {
            let mut t = titles.get(&id).cloned().unwrap_or_default();
            t.here = here;
            t
        };
        for f in &x.stock.files {
            let item = f.item.and_then(|i| Some((i, x.stock.items.get(&i)?)));
            // An extra goes with its film.
            if item.is_some_and(|(_, i)| i.kind == ItemKind::Extra && i.parent.is_some()) {
                continue;
            }
            let t = item.map_or_else(Titles::default, |(id, i)| of(id, i.files));
            let name = item.map(|(_, i)| i.title.clone());
            let last = || f.path.rsplit('/').next().unwrap_or_default().to_owned();
            add(
                f.library,
                name.filter(|n| !n.is_empty()).unwrap_or_else(last),
                item.map(|(id, _)| id),
                usize::from(!f.cue),
                self.proof(x, a, &f.path, t),
            );
        }
        // Titles without a file: only the title itself can speak for them.
        for (id, i) in &x.stock.items {
            let shows = !matches!(
                i.kind,
                ItemKind::Collection | ItemKind::Folder | ItemKind::Extra | ItemKind::PhotoAlbum
            );
            if i.files == 0 && i.children == 0 && shows {
                add(
                    i.library,
                    i.title.clone(),
                    Some(*id),
                    1,
                    of(*id, 0).proof(|v| v),
                );
            }
        }
        // A list with gaps may have left out the series and not its episodes.
        let gaps = !a.unlisted.is_empty();
        for (id, i) in &x.stock.items {
            let known = titles.contains_key(id) || gaps && i.kind == ItemKind::Series;
            if let Some(s) = at.get(&i.library).filter(|_| known && i.children > 0) {
                out[*s].heads.push((*id, of(*id, 0).proof(|v| v)));
            }
        }
        for s in &mut out {
            self.surroundings(x, a, s);
        }
        out
    }

    /// What lies inside the folders of a library here.
    fn surroundings(&self, x: &Inputs<'_>, a: &Access, s: &mut Shelf) {
        // A folder belongs to the innermost library around it, or to none when it was closed.
        let ours = |p: &Path| {
            let depth = |r: &PathBuf| p.starts_with(r).then(|| r.components().count());
            let libs = x.stock.libs.iter().filter(|l| l.id != s.id);
            let others = libs.flat_map(|l| &l.roots).chain(&x.stock.closed);
            let own = s.roots.iter().filter_map(depth).max();
            own.is_some() && own > others.filter_map(depth).max()
        };
        // Where an old folder is here, by every pair of folders that kept its name: such a disk
        // looks as it did.
        let place = |old: &[String]| -> Vec<PathBuf> {
            let mut out = Vec::new();
            for (r, dir) in &self.pairs {
                let root = &self.roots[*r].parts;
                if root == old {
                    out.push(PathBuf::from(dir));
                    continue;
                }
                let to = owned(dir);
                let same = root.iter().rev().zip(to.iter().rev());
                let same = same.take_while(|(a, b)| a.eq_ignore_ascii_case(b)).count();
                let before = &root[..root.len() - same];
                if same > 0 && old.starts_with(before) {
                    let mut p = PathBuf::from("/");
                    p.extend(&to[..to.len() - same]);
                    p.extend(&old[before.len()..]);
                    out.push(p);
                }
            }
            out
        };
        let mut inner = Vec::new();
        // Files of a small library that were moved into the folder of another one look like it, too.
        let alone = |r: usize, dir: &String| {
            let mut same = self.pairs.iter().filter(|(_, d)| d == dir);
            same.all(|(o, _)| self.roots[*o].libs == self.roots[r].libs)
        };
        for (i, old) in self.roots.iter().enumerate() {
            let at = place(&old.parts);
            let mut own = self.pairs.iter().filter(|(r, _)| *r == i);
            if own.any(|(r, d)| ours(Path::new(d)) && alone(*r, d)) {
                s.came.extend(&old.libs);
            }
            if at.iter().any(|p| ours(p)) {
                inner.push(old.libs.clone());
            } else if at.is_empty() {
                // Without a file to prove it the name of the folder has to do.
                let name = old.parts.last().map(|n| n.to_lowercase());
                let last = |r: &PathBuf| Some(r.file_name()?.to_string_lossy().to_lowercase());
                if s.roots.iter().any(|r| name.is_some() && last(r) == name) {
                    inner.push(old.libs.clone());
                    s.came.extend(&old.libs);
                }
                // It lay inside an old library whose titles are in here: so will its own.
                let around =
                    |o: &&Root| o.parts.len() < old.parts.len() && old.parts.starts_with(&o.parts);
                let here = |l: &Id| s.holds.contains_key(l) || s.stands.contains(l);
                if self
                    .roots
                    .iter()
                    .filter(around)
                    .any(|o| o.libs.iter().any(here))
                {
                    inner.push(old.libs.clone());
                }
            }
            // An old library inside this one.
            for (r, dir) in &self.pairs {
                let out = &self.roots[*r].parts;
                if old.parts.len() <= out.len() || !old.parts.starts_with(out) {
                    continue;
                }
                let mut p = PathBuf::from(dir);
                p.extend(&old.parts[out.len()..]);
                if ours(&p) {
                    inner.push(old.libs.clone());
                }
            }
        }
        let hidden = a.hidden.iter().enumerate();
        s.hides = hidden
            .filter(|(_, h)| place(h).iter().any(|p| ours(p)))
            .map(|(i, _)| i)
            .collect();
        s.inner = inner;
    }
}

/// The old titles a title here was matched with.
#[derive(Clone, Default)]
struct Titles {
    was: Vec<usize>,
    /// Files they had, and files this one has.
    there: usize,
    here: usize,
}

impl Titles {
    fn proof(self, sorted: impl Fn(Vec<usize>) -> Vec<usize>) -> Proof {
        if self.was.is_empty() {
            return Proof::Unknown;
        }
        Proof::Title {
            was: sorted(self.was),
            more: self.here > self.there.max(1),
            files: self.there > 0,
        }
    }
}

fn kind_of(k: SrcKind) -> ItemKind {
    match k {
        SrcKind::Movie => ItemKind::Movie,
        SrcKind::Series => ItemKind::Series,
        SrcKind::Season => ItemKind::Season,
        SrcKind::Episode => ItemKind::Episode,
    }
}

/// Ids that only carry a library's name -> the library, and those whose name several have.
fn twins(jf: &SrcDb) -> (HashMap<Id, Id>, HashMap<Id, Vec<Id>>) {
    let (mut one, mut several) = (HashMap::new(), HashMap::new());
    for (id, name) in &jf.folders {
        if jf.libraries.iter().any(|l| l.id == *id) {
            continue;
        }
        let same = jf.libraries.iter().filter(|l| l.name == *name);
        let same: Vec<Id> = same.map(|l| l.id).collect();
        match same.as_slice() {
            [] => {}
            [only] => {
                one.insert(*id, *only);
            }
            _ => {
                several.insert(*id, same);
            }
        }
    }
    (one, several)
}

/// The library the old server itself names for a row. Jellyfin shows a title in the library of its
/// top folder and in no other, also when a library lies inside another one
/// (`LibraryManager.GetCollectionFolders`): that folder is on every item (`TopParentId`), and the
/// library lists it in `PhysicalFolderIds`. Without it the series' value or the parents say it.
fn folder_of(
    jf: &SrcDb,
    by_id: &HashMap<Id, &SrcItem>,
    top: Option<Id>,
    parent: Option<Id>,
    from: Option<&SrcItem>,
) -> Option<Id> {
    let look = |ids: [Option<Id>; 2]| {
        ids.into_iter().flatten().find_map(|t| {
            if jf.folders.contains_key(&t) {
                return Some(t);
            }
            jf.physical_folders.get(&t).copied()
        })
    };
    if let Some(f) = look([top, parent]) {
        return Some(f);
    }
    let mut cur = from.or_else(|| by_id.get(&parent?).copied())?;
    for _ in 0..16 {
        if let Some(f) = look([cur.top_parent, cur.parent_id]) {
            return Some(f);
        }
        cur = cur
            .series_id
            .filter(|s| *s != cur.id)
            .or(cur.parent_id)
            .and_then(|n| by_id.get(&n))?;
    }
    None
}

// ---- What keeps a title hidden for good ----

pub(crate) fn write_of(writes: &mut Writes, item: Id) -> &mut MarkWrite {
    writes.entry(item).or_insert_with(|| MarkWrite {
        item,
        ..MarkWrite::default()
    })
}

impl Access {
    /// Brings over the ratings and tags that decided there who saw a title, so that everybody with a
    /// limit sees here what they saw there, and locks what keeps somebody out: the metadata job does
    /// not loosen it. The stock is brought up to date. `others`: the rights of accounts the import does
    /// not change; nothing opens to them.
    pub fn marks(
        &self,
        jf: &SrcDb,
        people: &[Person<'_>],
        others: &[&Policy],
        stock: &mut Stock,
    ) -> Writes {
        let mut out = Writes::new();
        let judged: Vec<(Who<'_>, &Policy)> = people
            .iter()
            .enumerate()
            .filter(|(_, p)| p.is_judged())
            .map(|(i, p)| {
                let told = jf.seen_by.contains_key(&p.src.id);
                (self.who(i, p.src, &p.there, told), &p.here)
            })
            .collect();
        if judged.is_empty() {
            return out;
        }
        let mut wanted: HashSet<String> = HashSet::new();
        for (who, here) in &judged {
            for p in [who.policy, here] {
                let tags = p.blocked_tags.iter().chain(&p.allowed_tags);
                wanted.extend(tags.map(|t| t.trim().to_lowercase()));
            }
        }
        // A series before its seasons before their episodes: what it has counts for them too.
        let mut all: BTreeMap<(usize, Id), BTreeSet<usize>> = BTreeMap::new();
        let mut add = |id: Id, proof: &Proof| {
            if let Proof::Same(was) | Proof::Title { was, .. } = proof {
                all.entry((stock.line(id).count(), id))
                    .or_default()
                    .extend(was);
            }
        };
        for s in &self.shelves {
            s.heads.iter().for_each(|(id, proof)| add(*id, proof));
            for (proof, g) in &s.groups {
                g.items.iter().for_each(|id| add(*id, proof));
            }
        }
        // A tag somebody else is allowed to see would open the title to them.
        let opens = |key: &String| {
            let theirs = |p: &&Policy| p.allowed_tags.iter().any(|t| lower(t) == *key);
            others.iter().any(theirs)
        };
        for ((_, id), was) in all {
            let from: Vec<usize> = was.iter().copied().collect();
            let mut spared = false;
            let was: Vec<&Was> = was.iter().filter_map(|i| self.was.get(*i)).collect();
            let mut w = MarkWrite {
                item: id,
                ..MarkWrite::default()
            };
            // A field locked by hand is an administrator's word; `hold` does the rest.
            if !stock.is_locked(id, field::TAGS) {
                for t in was.iter().flat_map(|w| &w.tags) {
                    let key = t.trim().to_lowercase();
                    if wanted.contains(&key) && !stock.has_locked_tag(id, &key) {
                        if opens(&key) {
                            spared = true;
                            continue;
                        }
                        let own = stock.items.get(&id).into_iter().flat_map(|i| &i.tags);
                        let own = own.into_iter().find(|o| o.trim().to_lowercase() == key);
                        let t = own.unwrap_or(t);
                        if !w.tags.contains(t) {
                            w.tags.push(t.clone());
                        }
                    }
                }
            }
            if !stock.is_locked(id, field::OFFICIAL_RATING) {
                let free = rating(&judged, &was, &[], stock, id);
                (w.rating, w.hold) = rating(&judged, &was, others, stock, id);
                spared |= free != (w.rating.clone(), w.hold);
            }
            if spared {
                self.spared.borrow_mut().push((id, from));
            }
            if w.rating.is_some() || w.hold || !w.tags.is_empty() {
                stock.mark(&w);
                out.insert(id, w);
            }
        }
        wanted.retain(|key| !opens(key));
        self.heads(&wanted, stock, &mut out);
        out
    }

    /// Titles the person saw there and does not see here, because their rating or tag would have
    /// opened them to somebody else as well.
    pub fn spared(
        &self,
        index: usize,
        person: &Person<'_>,
        stock: &Stock,
        notes: &mut Vec<AccessNote>,
    ) {
        if !person.is_judged() {
            return;
        }
        let who = self.who(index, person.src, &person.there, false);
        let mut out = Group::default();
        for (id, was) in self.spared.borrow().iter() {
            let saw = |w: &usize| {
                let w = self.was.get(*w);
                w.is_some_and(|w| Access::marked_there(&who, w) == Seen::Yes)
            };
            let Some(item) = stock.items.get(id) else {
                continue;
            };
            if person.here.can_see_library(item.library)
                && was.iter().all(saw)
                && !stock.shows(&person.here, *id)
            {
                out.files += 1;
                out.names.insert(item.title.clone());
            }
        }
        if out.files > 0 {
            let v = Verdict {
                why: Some("hidden_titles"),
                titles: out.names.into_iter().take(EXAMPLES).collect(),
                count: out.files,
                ..Verdict::default()
            };
            note("", (&person.src.name, "watch"), v, None, notes);
        }
    }

    /// A tag that everything in an album or a series has got counts for the album itself: who may
    /// only see titles with it sees the album too, and who may not see it does not find an empty one.
    fn heads(&self, wanted: &HashSet<String>, stock: &mut Stock, out: &mut Writes) {
        let mut order: Vec<Id> = self.children.keys().copied().collect();
        order.sort_by_key(|id| (std::cmp::Reverse(stock.line(*id).count()), *id));
        for id in order {
            let inside = &self.children[&id];
            let all = |t: &&String| inside.iter().all(|c| stock.has_locked_tag(*c, t));
            let lacks = |t: &&String| !stock.has_locked_tag(id, t);
            let written = |key: &String| {
                let mut own = inside.iter().filter_map(|c| stock.items.get(c));
                let own = own.find_map(|i| i.tags.iter().find(|t| t.trim().to_lowercase() == *key));
                own.unwrap_or(key).clone()
            };
            let tags = wanted.iter().filter(all).filter(lacks).map(written);
            let mut tags: Vec<String> = tags.collect();
            if tags.is_empty() || stock.is_locked(id, field::TAGS) {
                continue;
            }
            tags.sort();
            let w = MarkWrite {
                item: id,
                tags,
                ..MarkWrite::default()
            };
            stock.mark(&w);
            write_of(out, id).tags.extend(w.tags);
        }
    }

    /// Keeps the titles `hide` from this one person, now and later, wherever a locked rating or tag
    /// does not do it already: each gets a tag that only they are blocked from. An album, a season or
    /// a series with nothing else in it goes along. `doubt`: nobody can say it, so it is written down for
    /// the next import.
    pub fn hold(
        &self,
        person: &mut Person<'_>,
        hide: BTreeSet<Id>,
        stock: &mut Stock,
        writes: &mut Writes,
        mut doubt: Option<&mut Doubt>,
    ) {
        let mut heads = HashSet::new();
        for s in &self.shelves {
            heads.extend(s.heads.iter().map(|(id, _)| *id));
        }
        let up = |stock: &Stock, id: &Id| stock.items.get(id).and_then(|i| i.parent);
        let mut all = hide;
        let mut next: BTreeSet<Id> = all.iter().filter_map(|id| up(stock, id)).collect();
        while !next.is_empty() {
            next.retain(|id| {
                let mut inside = self.children.get(id).into_iter().flatten();
                let gone = |c: &Id| all.contains(c) || stock.stays_hidden(&person.here, *c);
                !heads.contains(id) && !all.contains(id) && inside.all(gone)
            });
            all.extend(&next);
            next = next.iter().filter_map(|id| up(stock, id)).collect();
        }
        let mut order: Vec<Id> = all.into_iter().collect();
        order.sort_by_key(|id| (stock.line(*id).count(), *id));
        for id in order {
            if stock.stays_hidden(&person.here, id) {
                continue;
            }
            let tag = person.hold_tag();
            // It may be there from an account that is gone.
            if stock.stays_hidden(&person.here, id) {
                continue;
            }
            if let Some(d) = doubt.as_deref_mut() {
                d.note(id, &tag, stock);
            }
            let w = MarkWrite {
                item: id,
                tags: vec![tag.clone()],
                ..MarkWrite::default()
            };
            stock.mark(&w);
            write_of(writes, id).tags.push(tag.clone());
        }
    }
}

/// The rating a title needs, and whether it has to stay. One that is right for everybody comes
/// first, then one that hides nothing from people who saw the title there.
///
/// What stays is the title's own rating as it is now, even when it has none: whatever another job
/// writes until then is replaced. `others` get nothing by it.
fn rating(
    judged: &[(Who<'_>, &Policy)],
    was: &[&Was],
    others: &[&Policy],
    stock: &Stock,
    id: Id,
) -> (Option<String>, bool) {
    let Some(kind) = stock.items.get(&id).map(|i| i.kind) else {
        return (None, false);
    };
    let (mut shown, mut kept): (Vec<&Policy>, Vec<&Policy>) = (Vec::new(), Vec::new());
    let mut oldest = None;
    for (who, here) in judged {
        let max = here.parental_rating.as_deref().and_then(rating_age);
        let said: Vec<Option<bool>> = was.iter().map(|w| Access::rated_there(who, w)).collect();
        if said.contains(&Some(false)) {
            // Without a limit here no rating does it; `hold` does.
            if max.is_some() {
                kept.push(here);
                oldest = oldest.max(max);
            }
        } else if said.contains(&Some(true)) && (max.is_some() || here.hides_unrated(kind)) {
            shown.push(here);
        }
    }
    if shown.is_empty() && kept.is_empty() {
        return (None, false);
    }
    let sees = |p: &&Policy, r: &str| p.allows_external_title(kind, Some(r));
    let now = stock.rating(id);
    let own = stock.items.get(&id).and_then(|i| i.rating.clone());
    let library = stock.items.get(&id).map(|i| i.library).unwrap_or_default();
    let opens = |r: &str| {
        let mut others = others.iter().filter(|p| p.can_see_library(library));
        others.any(|p| sees(p, r) && !p.allows_external_title(kind, now))
    };
    let all_see = |r: &str| shown.iter().all(|p| sees(p, r)) && !opens(r);
    let fits = |r: &str| all_see(r) && rating_age(r).is_some() && !kept.iter().any(|p| sees(p, r));
    let mut texts: Vec<&str> = was.iter().filter_map(|w| w.text.as_deref()).collect();
    texts.retain(|t| rating_age(t).is_some());
    texts.sort_by_key(|t| std::cmp::Reverse(rating_age(t)));
    if now.is_some_and(fits) {
        // Right already; it only has to stay when it keeps somebody out.
        return if kept.is_empty() {
            (None, false)
        } else {
            (own, true)
        };
    }
    let above = oldest.map(|max| format!("FSK {}", max.saturating_add(1).min(99)));
    let best = texts
        .iter()
        .copied()
        .chain(above.as_deref())
        .find(|r| fits(r));
    if let Some(r) = best {
        return (Some(r.to_owned()), !kept.is_empty() || now.is_some());
    }
    if shown.iter().all(|p| p.allows_external_title(kind, now)) {
        return (None, false);
    }
    let milder = texts.into_iter().find(|r| all_see(r));
    (milder.map(str::to_owned), milder.is_some())
}
