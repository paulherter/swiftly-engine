//! Random old servers against a second, much simpler model of who saw what there.
//!
//! The model ([`saw`]) is written down from what real servers did (`tests/fixtures/lab_rules.json`) and
//! only looks at the plain facts of the old server ([`Truth`], [`Rules`]). What the import gets to read
//! is made from the same facts, so a wrong reading of a field shows.
//!
//! - Whatever happens here (import, metadata, new files, a library that comes later, another import,
//!   another old server): what a person sees here they saw there, or it is new and lies where they
//!   could look. A title that comes after the import may be open when the last import named it.
//! - What a person was kept from and is not here is named, all of it and nothing else.
//! - A new title is only held back while it may be one of those.
//! - An account that was here before keeps its rights. What it sees and did not see there is said, and
//!   the import opens nothing to it. Accounts the old server does not know see nothing new at all.
//! - On an ordinary server the other way round too: what they saw there they see here, and there is
//!   nothing to tell the admin but how many titles they see that the old server never had. That is looked
//!   at again after files were deleted and others came.
//!
//! A failure names its seed. `IMPORT_SEED=<n>` runs that one alone, `IMPORT_SEEDS=<n>` so many.
//!
//! Left out on purpose, because the import decides it that way (docs/LIMITATIONS.md):
//! - Whoever may only see titles with a certain tag also sees a title that gets this tag later.
//! - A title without a rating there follows the rating it has here.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_domain::{Numbers, ParentRef};
use engine_import::{AccessNote, Report, SrcCollection, SrcExcluded, SrcFolderTags, SrcSchedule};

use super::*;

/// SplitMix64: the same seed gives the same server everywhere.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap()
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }

    fn some<T: Copy>(&mut self, from: &[T], percent: usize) -> Vec<T> {
        let all = from.iter().copied();
        all.filter(|_| self.chance(percent)).collect()
    }
}

/// Labels with the score the old server gave them; "Odd" is one it could not read.
const LABELS: [(Option<&str>, Option<i64>); 12] = [
    (None, None),
    (Some("FSK 0"), Some(0)),
    (Some("FSK 6"), Some(6)),
    (Some("FSK 12"), Some(12)),
    (Some("FSK 16"), Some(16)),
    (Some("FSK 18"), Some(18)),
    (Some("TV-MA"), Some(17)),
    (Some("Odd"), None),
    (Some("PG-13"), Some(13)),
    (Some("TV-14"), Some(14)),
    (Some("R"), Some(17)),
    // Another country's table, or a score somebody set by hand.
    (Some("FSK 6"), Some(16)),
];

/// Limits that are a label (Emby, Plex), with their age.
const LIMITS: [(&str, i64); 4] = [("FSK 6", 6), ("PG-13", 13), ("FSK 16", 16), ("R", 17)];

/// Spellings the old servers took for the same tag.
const SPELLINGS: [&[&str]; 5] = [
    &["horror", "Horror"],
    &["f\u{fc}r gro\u{df}e", "fur grosse"],
    &["sci-fi", "Sci Fi"],
    &["loud"],
    &["kids"],
];
const TAGS: [&str; 8] = [
    "horror",
    "Horror",
    "f\u{fc}r gro\u{df}e",
    "fur grosse",
    "sci-fi",
    "Sci Fi",
    "loud",
    "kids",
];

fn same_tag(a: &str, b: &str) -> bool {
    let of = |t: &str| SPELLINGS.iter().position(|s| s.contains(&t));
    of(a) == of(b)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ty {
    Film,
    Show,
    Album,
    Book,
    Photo,
    Home,
    Clip,
}

impl Ty {
    /// `UnratedType` in Jellyfin's databases.
    fn group(self) -> &'static str {
        match self {
            Ty::Film => "Movie",
            Ty::Show => "Series",
            Ty::Album | Ty::Clip => "Music",
            Ty::Book => "Book",
            Ty::Photo | Ty::Home => "Other",
        }
    }

    fn ext(self) -> &'static str {
        match self {
            Ty::Album => "mp3",
            Ty::Book => "epub",
            Ty::Photo => "jpg",
            _ => "mkv",
        }
    }
}

fn number_of(n: u32, known: bool) -> Vec<(engine_domain::Provider, String)> {
    let one = (engine_domain::Provider::Tmdb, n.to_string());
    known.then_some(one).into_iter().collect()
}

/// Rating and tags of one row there.
#[derive(Clone, Debug, Default)]
struct Mark {
    label: Option<&'static str>,
    score: Option<i64>,
    sub: i64,
    tags: Vec<&'static str>,
}

/// What the model knows of a title there: enough to say who saw it.
#[derive(Clone, Debug)]
struct Truth {
    lib: usize,
    ty: Ty,
    mark: Mark,
    /// Lies in the folder "Sub" of its library.
    in_sub: bool,
    /// Episodes and tracks with what is on themselves.
    parts: Vec<Mark>,
    /// A second file of the film in a folder of its own, with a mark of its own.
    version: Option<Mark>,
    /// An album that is one file with a cue sheet: its only part.
    cue: bool,
    /// It has a number elsewhere.
    number: bool,
}

/// Which row of a title.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Row {
    Head,
    Part(usize),
    Version,
}

#[derive(Clone, Debug, PartialEq)]
enum Libs {
    All,
    Only(Vec<usize>),
    Not(Vec<usize>),
}

/// What an account may there, as its settings say it.
#[derive(Clone, Debug)]
struct Rules {
    libs: Libs,
    max: Option<i64>,
    sub: Option<i64>,
    label: Option<(&'static str, i64)>,
    unrated: Vec<&'static str>,
    blocked: Vec<&'static str>,
    only: Vec<&'static str>,
    /// "Sub" of this library is hidden; `false`: nobody can say which folder it is.
    shut: Option<(usize, bool)>,
    deletes: Vec<usize>,
    hours: bool,
    unknown: bool,
}

impl Rules {
    fn limited(&self) -> bool {
        self.libs != Libs::All
            || self.max.is_some()
            || self.label.is_some()
            || !self.unrated.is_empty()
            || !self.blocked.is_empty()
            || !self.only.is_empty()
            || self.shut.is_some()
            || self.unknown
    }
}

struct OldLib {
    kind: LibraryKind,
    /// Its folder below the media folder, which is also its folder here.
    dir: String,
    nested: bool,
    /// The library here that holds its folder.
    here: usize,
    tags: Vec<&'static str>,
    sub_tags: Vec<&'static str>,
}

struct Here {
    id: Id,
    name: String,
    /// What it was there. `None`: new, and it lies in a folder of this old library.
    was: Option<(usize, Row)>,
    place: (usize, bool),
    /// It came after the last import of the first and the second old server.
    late: [bool; 2],
    /// It has the name it had there, whatever library it is in, or the number it had.
    at_home: bool,
    /// Another number than any title there.
    number: bool,
}

struct Account {
    name: String,
    /// The old server and the id it came from.
    server: usize,
    rules: Rules,
    /// The rights it has here and keeps: it was here before, or an administrator changed it.
    own: Option<Policy>,
    /// The limits it got here, when they changed there since: it keeps them, and the next import says so.
    given: Option<Rules>,
    /// The files the last import named to the admin, and the libraries it said were not all listed.
    named: Rows,
    gaps: HashSet<usize>,
}

/// Rows of titles there.
type Rows = HashSet<(usize, Row)>;

/// The old library, the path, and what it was there.
type Waiting = (usize, String, Option<(usize, Row)>);

struct World {
    seed: u64,
    ordinary: bool,
    scored: bool,
    asked: bool,
    host: Host,
    store: Store,
    libs: Vec<OldLib>,
    titles: Vec<Truth>,
    /// The same as they were at the first imports, once something changed there.
    then: Vec<Truth>,
    /// Files that lay at their place when the first server was asked.
    met: HashSet<(usize, Row)>,
    /// Folders of series that have the number they had there.
    numbered: HashSet<String>,
    /// People have ids that no other server gives.
    unique: bool,
    src: SrcDb,
    /// People of the first and the second old server.
    people: [Vec<(SrcUser, Rules)>; 2],
    ids: [Option<&'static str>; 2],
    accounts: Vec<Account>,
    /// Accounts nobody knows there.
    natives: Vec<(String, Policy)>,
    here: Vec<Here>,
    /// The libraries here by index of the old one with the same folder; `None` = not yet, or none.
    shelves: Vec<Option<Library>>,
    late: Vec<usize>,
    /// How many files came that the old server never had.
    came: usize,
    /// The first server has another id now.
    moved: bool,
    /// The name somebody has here, and the new one on the first server.
    renamed: Option<(String, String)>,
    /// Titles that wait: for a library which comes later, or because their disk was not there.
    waiting: Vec<Waiting>,
    log: Vec<String>,
}

fn limit_of(u: &Rules, scored: bool) -> Option<i64> {
    u.max.or(u.label.map(|l| l.1).filter(|_| !scored))
}

/// Would the marks of a row alone let the person see it? `mark` first, then what it inherits a rating
/// from; tags add up.
fn marks_open(u: &Rules, group: &str, marks: &[&Mark], more: &[&str], scored: bool) -> bool {
    let tags = marks.iter().flat_map(|m| m.tags.iter().copied());
    let tags: Vec<&str> = tags.chain(more.iter().copied()).collect();
    if tags
        .iter()
        .any(|t| u.blocked.iter().any(|b| same_tag(b, t)))
    {
        return false;
    }
    if !u.only.is_empty() && !tags.iter().any(|t| u.only.contains(t)) {
        return false;
    }
    let rated = marks.iter().find(|m| m.label.is_some());
    let limit = limit_of(u, scored);
    match rated.map(|m| (m.score, m.sub)) {
        // Without a limit for the second half it counts as 0 in every list.
        Some((Some(s), half)) => {
            limit.is_none_or(|max| s < max || s == max && half <= u.sub.unwrap_or(0))
        }
        // Nobody can say what the server made of it.
        Some((None, _)) if !scored && limit.is_some() => false,
        _ => !u.unrated.contains(&group),
    }
}

/// Could they look into this place at all?
fn place_open(w: &World, u: &Rules, lib: usize, in_sub: bool) -> bool {
    let open = match &u.libs {
        Libs::All => true,
        Libs::Only(l) => l.contains(&lib),
        Libs::Not(l) => !l.contains(&lib),
    };
    let shut = u
        .shut
        .is_some_and(|(l, named)| l == lib && (in_sub || !named));
    let tags = folder_tags(w, lib, in_sub);
    let tagged = tags
        .iter()
        .any(|t| u.blocked.iter().any(|b| same_tag(b, t)));
    !u.unknown && open && !shut && !tagged
}

fn folder_tags(w: &World, lib: usize, in_sub: bool) -> Vec<&'static str> {
    let l = &w.libs[lib];
    let sub = l.sub_tags.iter().filter(|_| in_sub);
    l.tags.iter().chain(sub).copied().collect()
}

/// Did the person see it there?
fn saw(w: &World, u: &Rules, t: &Truth, row: Row) -> bool {
    if !u.limited() {
        return true;
    }
    if !place_open(w, u, t.lib, t.in_sub) {
        return false;
    }
    let more = folder_tags(w, t.lib, t.in_sub);
    let scored = w.scored || w.asked;
    let marks: Vec<&Mark> = match row {
        // The server only shows the film; whoever sees that may play each of its files.
        Row::Head | Row::Version => vec![&t.mark],
        Row::Part(n) => vec![&t.parts[n], &t.mark],
    };
    // An album is only known by its songs: whoever sees one of them may see its name.
    let songs = || {
        row == Row::Head
            && t.ty == Ty::Album
            && t.parts
                .iter()
                .enumerate()
                .any(|(n, _)| saw(w, u, t, Row::Part(n)))
    };
    marks_open(u, t.ty.group(), &marks, &more, scored) || songs()
}

fn mark_for(r: &mut Rng, scored: bool, much: usize) -> Mark {
    // Without scores nobody can know that one is not what its label says.
    let known = LABELS.len() - usize::from(!scored);
    let (label, score) = r.pick(&LABELS[..known]);
    let half = label == Some("TV-MA") && r.chance(50);
    Mark {
        label,
        score,
        // Without scores only the age of the label is known, so the half step is not either.
        sub: i64::from(half && scored),
        tags: r.some(&TAGS, much),
    }
}

fn read_mark(m: &Mark, scored: bool) -> SrcMark {
    SrcMark {
        rating: m.label.map(str::to_owned),
        score: m.score.filter(|_| scored),
        sub: Some(m.sub).filter(|s| *s > 0 && scored),
        tags: m.tags.iter().map(|t| (*t).to_owned()).collect(),
    }
}

fn rules_of(r: &mut Rng, w: &World) -> Rules {
    let all: Vec<usize> = (0..w.libs.len()).collect();
    let mut u = Rules {
        libs: Libs::All,
        max: None,
        sub: None,
        label: None,
        unrated: vec![],
        blocked: vec![],
        only: vec![],
        shut: None,
        deletes: vec![],
        hours: r.chance(10),
        unknown: false,
    };
    if r.chance(50) {
        if !w.scored && !w.asked && r.chance(50) {
            u.label = Some(r.pick(&LIMITS));
        } else {
            u.max = Some(r.pick(&[0, 6, 12, 13, 16, 17, 18, 21]));
            u.sub = r.chance(40).then(|| r.pick(&[0, 1]));
        }
    }
    if r.chance(40) {
        u.libs = if r.chance(75) {
            Libs::Only(r.some(&all, 60))
        } else {
            Libs::Not(vec![r.pick(&all)])
        };
    }
    if r.chance(35) {
        u.unrated = r.some(
            &["Movie", "Series", "Music", "Book", "Trailer", "Other"],
            50,
        );
    }
    if r.chance(35) {
        u.blocked = r.some(&TAGS[..7], 30);
    }
    if r.chance(10) {
        u.only = vec!["kids"];
    }
    if r.chance(15) {
        u.deletes = r.some(&all, 50);
    }
    if !w.ordinary && r.chance(10) {
        u.shut = Some((r.pick(&all), r.chance(80)));
    }
    if !w.ordinary && r.chance(6) {
        u.unknown = true;
    }
    u
}

/// The account as a reader hands it over.
fn read_user(w: &World, n: u32, name: &str, u: &Rules) -> SrcUser {
    let mut s = aged(n, name, 0);
    let lib = |l: &usize| id(900 + u32::try_from(*l).unwrap());
    let own = |t: &[&str]| t.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>();
    s.max_rating = u.max;
    s.rights.max_sub_rating = u.sub;
    s.rating_label = u.label.map(|l| l.0.to_owned());
    match &u.libs {
        Libs::All => {}
        Libs::Only(l) => {
            s.perms.insert(16, false);
            s.folders = l.iter().map(lib).collect();
        }
        Libs::Not(l) => s.blocked_folders = l.iter().map(lib).collect(),
    }
    s.block_unrated = own(&u.unrated);
    s.rights.blocked_tags = own(&u.blocked);
    s.rights.allowed_tags = own(&u.only);
    s.rights.deletion_folders = u.deletes.iter().map(lib).collect();
    s.rights.unknown = u.unknown;
    if u.hours {
        s.rights.schedules = vec![SrcSchedule {
            day: "Weekday".into(),
            start_hour: 14.0,
            end_hour: 20.0,
        }];
    }
    if let Some((l, named)) = u.shut {
        s.rights.excluded = vec![SrcExcluded {
            library: Some(lib(&l)),
            path: named.then(|| format!("{}/Sub", w.host.text(&w.libs[l].dir))),
        }];
    }
    s
}

fn own_policy(r: &mut Rng) -> Policy {
    let only = r.chance(15);
    Policy {
        enable_all_folders: r.chance(70),
        parental_rating: r.chance(50).then(|| "FSK 12".into()),
        unrated_by_list: r.chance(50),
        blocked_tags: r
            .some(&["horror", "loud"], 30)
            .iter()
            .map(|t| (*t).to_owned())
            .collect(),
        allowed_tags: only.then(|| "kids".to_owned()).into_iter().collect(),
        ..Policy::default()
    }
}

impl World {
    fn new(seed: u64) -> World {
        let mut r = Rng(seed);
        let ordinary = r.chance(40);
        let host = Host::new(&["L0"]);
        let scored = r.chance(60);
        let mut w = World {
            seed,
            ordinary,
            scored,
            // The server was asked what it shows each of them.
            asked: r.chance(50) || ordinary && !scored,
            host,
            store: Store::new(),
            libs: vec![],
            titles: vec![],
            then: vec![],
            met: HashSet::new(),
            numbered: HashSet::new(),
            unique: r.chance(60),
            src: source(vec![]),
            people: [vec![], vec![]],
            ids: [
                r.chance(80).then_some("first"),
                r.chance(80).then_some("second"),
            ],
            accounts: vec![],
            natives: vec![],
            here: vec![],
            shelves: vec![],
            late: vec![],
            came: 0,
            moved: false,
            renamed: None,
            waiting: vec![],
            log: vec![],
        };
        w.set_up_libraries(&mut r);
        for lib in 0..w.libs.len() {
            // Nobody can tell whose the first files of a library are that was empty there.
            let empty = w.libs[lib].nested && r.chance(40);
            let many = if empty { 0 } else { r.below(8) };
            for _ in 0..usize::from(ordinary) + many {
                w.title(&mut r, lib);
            }
        }
        if r.chance(30) {
            // Something the old server never had.
            for _ in 0..=r.below(2) {
                w.new_file(&mut r);
            }
        }
        let several = !ordinary && r.chance(30);
        for n in 0..1 + r.below(5) {
            w.person(&mut r, 0, n);
        }
        if several {
            for n in 0..1 + r.below(3) {
                // Some have a namesake on the first server, some do not.
                w.person(&mut r, 1, n * 2);
            }
        }
        if !ordinary && r.chance(25) {
            let p = own_policy(&mut r);
            user_here(&w.store, "Native", p.clone());
            w.natives.push(("Native".into(), p));
        }
        w.collections(&mut r);
        if ordinary || r.chance(70) {
            read_through(&w.store);
        } else {
            for l in w.shelves.iter().flatten() {
                let state = if r.chance(50) {
                    ScanState::Offline
                } else {
                    ScanState::Idle
                };
                LibraryRepo::set_state(&w.store, l.id, &state).unwrap();
            }
        }
        w
    }

    fn set_up_libraries(&mut self, r: &mut Rng) {
        let kinds = [
            LibraryKind::Movies,
            LibraryKind::Movies,
            LibraryKind::Movies,
            LibraryKind::Shows,
            LibraryKind::Shows,
            LibraryKind::Music,
            LibraryKind::Books,
            LibraryKind::Photos,
            LibraryKind::Videos,
        ];
        let ordinary = self.ordinary;
        for n in 0..1 + r.below(4) {
            let kind = r.pick(&kinds);
            let outer = (n > 0 && !ordinary && r.chance(20)).then(|| r.below(n));
            let outer = outer.filter(|o| !self.libs[*o].nested);
            let some = |r: &mut Rng| {
                if r.chance(8) {
                    vec![r.pick(&TAGS[..7])]
                } else {
                    vec![]
                }
            };
            let tags = some(r);
            let sub_tags = if ordinary { vec![] } else { some(r) };
            self.libs.push(OldLib {
                kind: outer.map_or(kind, |o| self.libs[o].kind),
                dir: match outer {
                    Some(o) => format!("{}/Inner{n}", self.libs[o].dir),
                    None => format!("L{n}"),
                },
                nested: outer.is_some(),
                here: outer.unwrap_or(n),
                tags,
                sub_tags,
            });
        }
        for (n, l) in self.libs.iter().enumerate() {
            let mut lib = old(900 + n as u32, &format!("L{n}"), l.kind, &[]);
            lib.roots = vec![self.host.text(&l.dir)];
            let own = |t: &[&str]| t.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>();
            for (path, tags) in [
                (None, &l.tags),
                (Some(format!("{}/Sub", lib.roots[0])), &l.sub_tags),
            ] {
                if !tags.is_empty() {
                    self.src.folder_tags.push(SrcFolderTags {
                        library: Some(lib.id),
                        path,
                        album: false,
                        tags: own(tags),
                    });
                }
            }
            self.src.folders.insert(lib.id, lib.name.clone());
            self.src.libraries.push(lib);
            let late = !ordinary && !l.nested && r.chance(20);
            if late {
                self.late.push(n);
            }
            let make = !l.nested && !late;
            self.shelves
                .push(make.then(|| auto(&self.store, &self.host, &l.dir, l.kind)));
        }
        self.src.scored = self.scored;
    }

    fn person(&mut self, r: &mut Rng, server: usize, n: usize) {
        let name = format!("P{n}");
        let rules = rules_of(r, self);
        // Plex counts its people the same way on every server. Two that both do not say who they are
        // can not be told apart.
        let known = !self.unique && self.ids.iter().any(Option::is_some);
        let same_id = server == 0 || known && r.chance(30);
        let no = if same_id { n } else { 100 + n };
        let user = read_user(self, u32::try_from(no).unwrap(), &name, &rules);
        if server == 0 && !self.ordinary && r.chance(20) {
            let p = own_policy(r);
            user_here(&self.store, &name, p.clone());
            self.accounts.push(Account {
                name,
                server,
                rules: rules.clone(),
                own: Some(p),
                given: None,
                named: HashSet::new(),
                gaps: HashSet::new(),
            });
        }
        self.people[server].push((user, rules));
    }

    /// One more title of an old library: there, and as files here.
    fn title(&mut self, r: &mut Rng, lib: usize) {
        let n = u32::try_from(self.titles.len() + 1).unwrap();
        let ty = match self.libs[lib].kind {
            LibraryKind::Movies => Ty::Film,
            LibraryKind::Shows => Ty::Show,
            LibraryKind::Music => Ty::Album,
            LibraryKind::Books => Ty::Book,
            LibraryKind::Videos => Ty::Clip,
            _ => r.pick(&[Ty::Photo, Ty::Home]),
        };
        let mut mark = mark_for(r, self.scored, 8);
        let mut parts = Vec::new();
        let cue = ty == Ty::Album && r.chance(25);
        if matches!(ty, Ty::Show | Ty::Album) {
            for _ in 0..if cue { 1 } else { 1 + r.below(3) } {
                let own = r.chance(25);
                parts.push(if own {
                    mark_for(r, self.scored, 8)
                } else {
                    Mark::default()
                });
            }
        }
        if ty == Ty::Album {
            (mark.label, mark.score, mark.sub) = (None, None, 0);
        }
        let version = (ty == Ty::Film && r.chance(12)).then(|| {
            if r.chance(50) {
                mark_for(r, self.scored, 8)
            } else {
                Mark::default()
            }
        });
        let t = Truth {
            lib,
            ty,
            mark,
            in_sub: r.chance(20),
            parts,
            version,
            cue,
            number: matches!(ty, Ty::Film | Ty::Show) && r.chance(80),
        };
        let i = self.titles.len();
        let rows = self.list_there(r, n, &t);
        self.titles.push(t);
        // It may be gone here, come later, lie in another library now or have another name.
        let fate = if self.ordinary { 99 } else { r.below(100) };
        let to = (n as usize) % self.libs.len();
        let same_kind = self.libs[to].kind == self.libs[lib].kind;
        let to = if same_kind { to } else { lib };
        for (row, rest) in rows {
            let dir = self.libs[lib].dir.clone();
            let at = (lib, format!("{dir}/{rest}"));
            let renamed = rest.replace(&format!("T{n}"), &format!("Other{n}"));
            match fate {
                0..=5 => {}
                6..=11 => self.waiting.push((at.0, at.1, Some((i, row)))),
                12..=22 => {
                    let path = format!("{}/{rest}", self.libs[to].dir);
                    self.arrive(r, to, &path, Some((i, row)));
                }
                23..=30 => self.arrive(r, lib, &format!("{dir}/{renamed}"), Some((i, row))),
                31..=36 => {
                    let path = format!("{}/{renamed}", self.libs[to].dir);
                    self.arrive(r, to, &path, Some((i, row)));
                }
                // Only the further file has another name, now or when it comes.
                37..=60 if row == Row::Version => {
                    let path = format!("{dir}/{renamed}");
                    if fate < 50 {
                        self.arrive(r, lib, &path, Some((i, row)));
                    } else {
                        self.waiting.push((lib, path, Some((i, row))));
                    }
                }
                _ => self.arrive(r, at.0, &at.1, Some((i, row))),
            }
        }
    }

    /// Writes the title into the source and names its files: which row, and where below the library.
    fn list_there(&mut self, r: &mut Rng, n: u32, t: &Truth) -> Vec<(Row, String)> {
        let scored = self.scored;
        let folder = 900 + u32::try_from(t.lib).unwrap();
        let root = self.host.text(&self.libs[t.lib].dir);
        let sub = if t.in_sub { "Sub/" } else { "" };
        let (name, ext) = (format!("T{n}"), t.ty.ext());
        let dir = format!("{sub}{name}");
        let head = format!("{dir}/{name}.{ext}");
        let there = |rest: &str| format!("{root}/{rest}");
        let mark = read_mark(&t.mark, scored);
        let file = |n: u32, rest: &str, kind: ItemKind, mark: SrcMark| {
            let mut f = other(there(rest), folder, kind);
            f.group = UnratedItem::from_name(t.ty.group()).unwrap();
            (f.id, f.mark) = (Some(id(n)), mark);
            f
        };
        let part = |k: usize| {
            (
                u32::try_from(5000 + n as usize * 4 + k).unwrap(),
                format!("{dir}/{name} E{k}.{ext}"),
            )
        };
        match t.ty {
            Ty::Film => {
                let mut film = film_of(n, folder, &there(&head), &name);
                film.providers = number_of(n, t.number);
                self.src.items.push(film);
                self.src.marks.insert(id(n), mark);
                let mut out = vec![(Row::Head, head)];
                if let Some(own) = &t.version {
                    let rest = format!("{sub}{name} Uncut/{name} Uncut.{ext}");
                    let own = read_mark(own, scored);
                    if r.chance(50) {
                        // Put together by hand: a title of its own that names the first one.
                        let v = film_of(4000 + n, folder, &there(&rest), &format!("{name} Uncut"));
                        self.src.versions.insert(v.id, id(n));
                        self.src.marks.insert(v.id, own);
                        self.src.items.push(v);
                    } else {
                        let mut f = file(4000 + n, &rest, ItemKind::Movie, own);
                        (f.id, f.of) = (None, Some(id(n)));
                        self.src.files.push(f);
                    }
                    out.push((Row::Version, rest));
                }
                out
            }
            Ty::Show => {
                let mut show = film_of(n, folder, &there(&head), &name);
                (show.kind, show.path) = (SrcKind::Series, None);
                show.providers = number_of(n, t.number);
                self.src.items.push(show);
                self.src.marks.insert(id(n), mark);
                let mut out = Vec::new();
                for (k, own) in t.parts.iter().enumerate() {
                    let (no, rest) = part(k);
                    let mut e = film_of(no, folder, &there(&rest), &format!("{name} E{k}"));
                    e.kind = SrcKind::Episode;
                    (e.series_id, e.parent_id) = (Some(id(n)), Some(id(n)));
                    (e.index, e.parent_index) = (Some(k as i32 + 1), Some(1));
                    self.src.marks.insert(e.id, read_mark(own, scored));
                    self.src.items.push(e);
                    out.push((Row::Part(k), rest));
                }
                out
            }
            Ty::Album => {
                if !mark.tags.is_empty() {
                    self.src.folder_tags.push(SrcFolderTags {
                        library: Some(id(folder)),
                        path: Some(there(&dir)),
                        album: true,
                        tags: mark.tags,
                    });
                }
                let mut out = Vec::new();
                for (k, own) in t.parts.iter().enumerate() {
                    let (no, rest) = part(k);
                    let own = read_mark(own, scored);
                    self.src.files.push(file(no, &rest, ItemKind::Track, own));
                    out.push((Row::Part(k), rest));
                }
                out
            }
            _ => {
                let kind = match t.ty {
                    Ty::Book => ItemKind::Book,
                    Ty::Photo => ItemKind::Photo,
                    _ => ItemKind::Video,
                };
                self.src.files.push(file(n, &head, kind, mark));
                vec![(Row::Head, head)]
            }
        }
    }

    /// A file lies in the folder of an old library. `was`: what it was there.
    fn arrive(&mut self, r: &mut Rng, lib: usize, path: &str, was: Option<(usize, Row)>) {
        let shelf = self.libs[lib].here;
        let Some(l) = self.shelves[shelf].clone() else {
            self.waiting.push((lib, path.to_owned(), was));
            return;
        };
        let p = Path::new(path);
        let name = p.file_stem().unwrap().to_string_lossy().into_owned();
        let rest = path.strip_prefix(&format!("{}/", self.libs[shelf].dir));
        let rest = Path::new(rest.unwrap());
        let dir = rest.parent().unwrap().to_string_lossy();
        let mut f = file(&l, &dir, &p.file_name().unwrap().to_string_lossy(), 1);
        let place = (lib, path.contains("/Sub/"));
        let one = match self.libs[lib].kind {
            LibraryKind::Movies => ItemKind::Movie,
            LibraryKind::Shows => ItemKind::Episode,
            LibraryKind::Music => ItemKind::Track,
            LibraryKind::Books => ItemKind::Book,
            LibraryKind::Photos if path.ends_with("jpg") => ItemKind::Photo,
            _ => ItemKind::Video,
        };
        f.kind = match one {
            ItemKind::Track => FileKind::Audio,
            ItemKind::Book => FileKind::Book,
            ItemKind::Photo => FileKind::Image,
            _ => FileKind::Video,
        };
        let head = match one {
            ItemKind::Episode => Some(ItemKind::Series),
            ItemKind::Track => Some(ItemKind::Album),
            _ => None,
        };
        // Episodes and tracks of one folder belong together.
        let folder = p.parent().unwrap().to_string_lossy().into_owned();
        let known = head.and_then(|_| self.here.iter().find(|h| h.name == folder));
        let known = known.map(|h| h.id);
        let mut batch = Vec::new();
        let parent = match (head, known) {
            (Some(kind), None) => {
                let title = folder.rsplit('/').next().unwrap();
                batch.push(up(&l, kind, title, None, &folder, None));
                Some(ParentRef::InBatch(0))
            }
            (Some(_), Some(id)) => Some(ParentRef::Existing(id)),
            _ => None,
        };
        // The metadata job may know already what it is.
        let (mut own_number, mut right_number) = (false, false);
        let number = match was {
            Some((i, row)) if row != Row::Version => {
                let n = u32::try_from(i + 1).unwrap();
                right_number = self.titles[i].number && r.chance(25);
                number_of(n, right_number)
            }
            None => {
                own_number = r.chance(60);
                number_of(90_000 + u32::try_from(self.came).unwrap(), own_number)
            }
            _ => vec![],
        };
        own_number &= matches!(one, ItemKind::Movie | ItemKind::Episode);
        // Only the series has one, and it got it with its first episode.
        if one == ItemKind::Episode && known.is_none() && right_number {
            self.numbered.insert(folder.clone());
        }
        right_number &= one == ItemKind::Movie;
        let mut e = up(&l, one, &name, None, path, parent);
        if one == ItemKind::Movie {
            e.provider_ids = number;
        } else if let Some(series) = batch.first_mut().filter(|_| one == ItemKind::Episode) {
            series.provider_ids = number;
        }
        if let (ItemKind::Episode, Some((_, Row::Part(k)))) = (one, was) {
            e.numbers = Some(Numbers {
                season: Some(1),
                episode: Some(k as u32 + 1),
                ..Numbers::default()
            });
        }
        // A file keeps its size whatever it is called.
        f.size = match was {
            Some((i, Row::Head)) => i as u64 * 10 + 1000,
            Some((i, Row::Version)) => i as u64 * 10 + 1001,
            Some((i, Row::Part(k))) => i as u64 * 10 + 1002 + k as u64,
            None => 500_000 + self.came as u64,
        };
        e.files = vec![f];
        batch.push(e);
        let cue = was.is_some_and(|(i, _)| self.titles[i].cue);
        for k in 0..if cue { 2 } else { 0 } {
            let name = format!("{name} cut {k}");
            batch.push(up(&l, one, &name, None, &format!("{path}#{k}"), parent));
        }
        let ids = ItemRepo::upsert_batch(&self.store, batch).unwrap();
        let slices = if cue { ids.len() - 2 } else { ids.len() };
        let (ids, slices) = ids.split_at(slices);
        for (k, t) in slices.iter().enumerate() {
            let cut = engine_domain::CueSlice {
                anchor: *ids.last().unwrap(),
                offset_ms: (k as i64 + 1) * 1000,
                duration_ms: None,
            };
            ItemRepo::set_cue_track(&self.store, *t, Some(cut)).unwrap();
        }
        let series = self.numbered.contains(&folder);
        let at_home = !path.contains("Other") || right_number || series;
        let mark = |w: &World| was.map(|(i, _)| w.titles[i].mark.clone());
        if ids.len() == 2 {
            self.here.push(Here {
                id: ids[0],
                name: folder,
                was: was.map(|(i, _)| (i, Row::Head)),
                place,
                late: [true; 2],
                at_home,
                number: own_number,
            });
            self.first_rating(r, ids[0], mark(self));
        }
        let own = match was {
            Some((i, Row::Part(k))) => Some(self.titles[i].parts[k].clone()),
            _ => mark(self),
        };
        let last = *ids.last().unwrap();
        for id in std::iter::once(&last).chain(slices) {
            self.here.push(Here {
                id: *id,
                name: path.to_owned(),
                was,
                place,
                late: [true; 2],
                at_home,
                number: own_number,
            });
        }
        self.first_rating(r, last, own);
    }

    /// What the title is rated here before the import.
    fn first_rating(&self, r: &mut Rng, id: Id, mark: Option<Mark>) {
        let rating = match r.below(3) {
            0 => None,
            1 if !self.ordinary => r.pick(&LABELS).0,
            _ => mark.and_then(|m| m.label),
        };
        rate(&self.store, id, rating, &[]);
    }

    fn new_file(&mut self, r: &mut Rng) {
        let lib = r.below(self.libs.len());
        self.came += 1;
        let n = self.came;
        let sub = if r.chance(20) { "Sub/" } else { "" };
        let ext = match self.libs[lib].kind {
            LibraryKind::Music => "mp3",
            LibraryKind::Books => "epub",
            _ => "mkv",
        };
        let path = format!("{}/{sub}New{n}/New{n}.{ext}", self.libs[lib].dir);
        self.arrive(r, lib, &path, None);
    }

    fn collections(&mut self, r: &mut Rng) {
        for n in 0..r.below(3) {
            let films = self.src.items.iter().filter(|i| i.kind == SrcKind::Movie);
            let members: Vec<Id> = films.take(2).map(|i| i.id).collect();
            if members.is_empty() {
                return;
            }
            let mut mark = mark_for(r, false, 12);
            if mark.label == Some("Odd") {
                mark.label = None;
            }
            self.src.collections.push(SrcCollection {
                id: id(8000 + n as u32),
                name: format!("C{n}"),
                members,
                mark: read_mark(&mark, self.scored),
            });
        }
    }

    /// The source as it answers this time: maybe some of it is missing, and it says so.
    fn answer(&self, r: &mut Rng, server: usize) -> SrcDb {
        let mut src = self.src.clone();
        src.server_id = self.ids[server].map(str::to_owned);
        src.unique_ids = self.unique;
        src.users = self.people[server].iter().map(|p| p.0.clone()).collect();
        if let Some((here, there)) = self.renamed.as_ref().filter(|_| server == 0) {
            for u in src.users.iter_mut().filter(|u| u.name == *here) {
                u.name.clone_from(there);
            }
        }
        if self.asked {
            for (u, rules) in self.people[server].iter().filter(|p| p.1.limited()) {
                let mut all = HashSet::new();
                for (n, t) in (1..).zip(self.truth(server)) {
                    if saw(self, rules, t, Row::Head) {
                        all.insert(id(n));
                    }
                    for k in 0..t.parts.len() {
                        if saw(self, rules, t, Row::Part(k)) {
                            all.insert(id(5000 + n * 4 + k as u32));
                        }
                    }
                }
                let own = src.collections.iter();
                all.extend(own.filter(|c| self.group_seen(rules, c)).map(|c| c.id));
                src.seen_by.insert(u.id, all);
            }
        }
        if self.ordinary || r.chance(60) {
            return src;
        }
        if r.chance(25) {
            src.complete = false;
            src.files.clear();
            return src;
        }
        for l in &self.src.libraries {
            if r.chance(40) {
                let mut gone = |top: Option<Id>| top == Some(l.id) && r.chance(60);
                src.items.retain(|i| !gone(i.top_parent));
                src.files.retain(|f| !gone(f.top_parent));
                src.unlisted.insert(l.id);
            }
        }
        src
    }

    /// One import of one of the servers, and what is said and seen right after it.
    fn import(&mut self, r: &mut Rng, server: usize, when: &str, bad: &mut Vec<String>) {
        let src = self.answer(r, server);
        // Accounts that stay as they are, with what they see before it.
        for (u, rules) in &self.people[server] {
            if !self.accounts.iter().any(|a| a.name == u.name) {
                self.accounts.push(Account {
                    name: u.name.clone(),
                    server,
                    rules: rules.clone(),
                    own: None,
                    given: None,
                    named: HashSet::new(),
                    gaps: HashSet::new(),
                });
            }
        }
        let rights = self.rights();
        if when == "second import" && !self.unique && self.ids[0] != Some("first") && self.moved {
            // Nobody can say that this is the same server: the accounts stay as they are.
            for a in self.accounts.iter_mut().filter(|a| a.server == 0) {
                if a.own.is_none() {
                    a.own = rights.get(&a.name).cloned();
                }
            }
        }
        let keeps = self
            .accounts
            .iter()
            .filter(|a| a.own.is_some() || a.server != server);
        let mut before: Vec<(String, Policy, HashSet<Id>)> = Vec::new();
        let others = keeps.map(|a| a.name.clone());
        for name in others.chain(self.natives.iter().map(|n| n.0.clone())) {
            if let Some(p) = rights.get(&name) {
                before.push((name, p.clone(), self.seen(p)));
            }
        }
        let busy = !self.ordinary && r.chance(30);
        let rng = RefCell::new(Rng(r.next()));
        let meanwhile = || {
            if busy {
                self.refresh(&mut rng.borrow_mut());
            }
        };
        let mut report = engine_import::internals::run_meanwhile(
            &self.store,
            &Ready(src.clone()),
            &opts(),
            &meanwhile,
        )
        .unwrap();
        if let Some((here, there)) = self.renamed.as_ref().filter(|_| server == 0) {
            if self.rights().contains_key(there) {
                bad.push(format!("seed {}: {here} got a second account", self.seed));
            }
            // The report says the name of the old server.
            let notes = &mut report.users.library_access;
            for n in notes.iter_mut().filter(|n| n.user == *there) {
                n.user.clone_from(here);
            }
        }
        let n = |l: &Id| src.libraries.iter().position(|o| o.id == *l);
        self.log.push(format!(
            "{when}: server {server}, complete {}, not listed {:?}, busy {busy}, notes {:?}",
            src.complete,
            src.unlisted.iter().map(n).collect::<Vec<_>>(),
            report.users.library_access
        ));
        for h in &mut self.here {
            h.late[server] = false;
        }
        self.named(when, server, &src, &report, bad);
        if server == 0 {
            let home = self.here.iter().filter(|h| h.at_home);
            let rows: Vec<(usize, Row)> = home.filter_map(|h| h.was).collect();
            self.met.extend(rows);
        }
        self.kept(when, server, &before, busy, &report, bad);
        self.check(when, Some(&report), bad);
    }

    /// The titles as they were when this server was asked for the last time.
    fn truth(&self, server: usize) -> &[Truth] {
        if server == 1 && !self.then.is_empty() {
            &self.then
        } else {
            &self.titles
        }
    }

    /// Every file the person was kept from is here, or the import named it; and it named no more.
    fn named(
        &mut self,
        when: &str,
        server: usize,
        src: &SrcDb,
        report: &Report,
        bad: &mut Vec<String>,
    ) {
        let mut say = |t: String| bad.push(format!("seed {}, {when}: {t}", self.seed));
        let of = |t: &Truth| src.libraries[t.lib].id;
        let listed = |t: &Truth| src.complete && !src.unlisted.contains(&of(t));
        let mut all: Vec<(String, Rows, HashSet<usize>)> = Vec::new();
        for (u, rules) in &self.people[server] {
            if !rules.limited() || rules.unknown {
                continue;
            }
            let notes = report.users.library_access.iter();
            let notes: Vec<&AccessNote> = notes.filter(|n| n.user == u.name).collect();
            let gap = |n: &&&AccessNote| n.reason == "not_listed";
            let gaps = notes.iter().filter(gap);
            let gaps: HashSet<usize> = gaps.map(|n| n.library[1..].parse().unwrap()).collect();
            for (n, l) in src.libraries.iter().enumerate() {
                if (!src.complete || src.unlisted.contains(&l.id)) && !gaps.contains(&n) {
                    say(format!(
                        "note: {} is not told that {} has gaps",
                        u.name, l.name
                    ));
                }
            }
            let said = notes.iter().find(|n| n.reason == "hidden_missing");
            let (count, names) = said.map_or((0, vec![]), |n| (n.count as usize, n.titles.clone()));
            // Files that are nowhere, and those that nobody can recognize.
            let (mut least, mut most) = (HashSet::new(), 0);
            for (i, t) in self.truth(server).iter().enumerate() {
                let parts = (0..t.parts.len()).map(Row::Part);
                let files: Vec<Row> = match t.ty {
                    Ty::Show | Ty::Album => parts.collect(),
                    _ => std::iter::once(Row::Head)
                        .chain(t.version.as_ref().map(|_| Row::Version))
                        .collect(),
                };
                for row in files {
                    let hidden = !saw(self, rules, t, row);
                    // A further file may be held by what is on itself; the server never looks at that.
                    if !hidden && row != Row::Version {
                        continue;
                    }
                    let mut here = self.here.iter().filter(|h| h.was == Some((i, row)));
                    let known = server == 0 && self.met.contains(&(i, row));
                    most += usize::from(!here.clone().any(|h| h.at_home));
                    if hidden && here.next().is_none() && !known && listed(t) {
                        least.insert((i, row));
                    }
                }
                // The series was hidden and its episodes were not: it counts itself.
                let head = (i, Row::Head);
                let part = |r: &(usize, Row)| r.0 == i;
                if t.ty == Ty::Show && !saw(self, rules, t, Row::Head) && !least.iter().any(part) {
                    let mut here = self.here.iter().filter(|h| h.was == Some(head));
                    let known = server == 0 && self.met.contains(&head);
                    most += usize::from(!here.clone().any(|h| h.at_home));
                    if here.next().is_none() && !known && listed(t) {
                        least.insert(head);
                    }
                }
            }
            let is = |i: usize, name: &String| {
                let rest = name.strip_prefix(&format!("T{}", i + 1));
                rest.is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_digit()))
            };
            let unnamed = |(i, _): &&(usize, Row)| !names.iter().any(|n| is(*i, n));
            if count < least.len() || count <= 3 && least.iter().any(|m| unnamed(&m)) {
                say(format!(
                    "note: {} {rules:?} is told {count} {names:?} of {least:?}",
                    u.name
                ));
            }
            // What a list with gaps left out decides about others.
            if gaps.is_empty() && count > most {
                say(format!(
                    "note: {} {rules:?} is told {count} {names:?}, not {most}",
                    u.name
                ));
            }
            all.push((u.name.clone(), least, gaps));
        }
        for (name, least, gaps) in all {
            for a in self
                .accounts
                .iter_mut()
                .filter(|a| a.name == name && a.server == server)
            {
                (a.named, a.gaps) = (least.clone(), gaps.clone());
            }
        }
    }

    fn rights(&self) -> HashMap<String, Policy> {
        let all = UserRepo::list(&self.store).unwrap().into_iter();
        all.map(|u| (u.name, u.policy)).collect()
    }

    fn seen(&self, p: &Policy) -> HashSet<Id> {
        let all = self.here.iter().map(|h| h.id);
        all.filter(|id| visible(&self.store, p, *id)).collect()
    }

    /// Accounts the import may not change: nothing opened to them, and what is wider here than on this
    /// old server is said.
    fn kept(
        &self,
        when: &str,
        server: usize,
        before: &[(String, Policy, HashSet<Id>)],
        busy: bool,
        report: &Report,
        bad: &mut Vec<String>,
    ) {
        let rights = self.rights();
        let mut say = |t: String| bad.push(format!("seed {}, {when}: {t}", self.seed));
        for (name, p, had) in before {
            if &rights[name] != p {
                say(format!("{name} was here before and was changed"));
                continue;
            }
            let there = self.people[server].iter().find(|x| x.0.name == *name);
            let now = self.seen(p);
            // What the metadata job opened meanwhile is not the import's doing.
            for id in now.difference(had).filter(|_| !busy) {
                let h = self.here.iter().find(|h| h.id == *id).unwrap();
                let knew =
                    |(i, row)| there.is_some_and(|x| saw(self, &x.1, &self.truth(server)[i], row));
                if !h.was.is_some_and(knew) {
                    say(format!("{name} sees {} by the import {}", h.name, short(p)));
                }
            }
            let Some((_, rules)) = there.filter(|x| x.1.limited()) else {
                continue;
            };
            let notes = &report.users.library_access;
            let lacks = notes
                .iter()
                .find(|n| n.user == *name && n.reason == "existing");
            let open = self.here.iter().find(|h| {
                let hid = h
                    .was
                    .is_some_and(|(i, row)| !saw(self, rules, &self.truth(server)[i], row));
                now.contains(&h.id) && hid
            });
            if let Some(h) = open.filter(|_| lacks.is_none()) {
                say(format!(
                    "unsaid: {name} sees {} {rules:?} {}",
                    h.name,
                    short(p)
                ));
            }
            for c in &self.src.collections {
                let shows = self
                    .collection(&c.name)
                    .is_some_and(|k| visible(&self.store, p, k));
                // When nobody knows the limits at all, the note says just that.
                let said = |n: &AccessNote| rules.unknown || n.limits.contains(&"collections");
                let said = lacks.is_some_and(said);
                if shows && !self.group_seen(rules, c) && !said {
                    say(format!(
                        "unsaid: {name} sees the group {:?} {}",
                        c.mark,
                        short(p)
                    ));
                }
            }
        }
    }

    /// Everything about this world, for a single seed.
    fn story(&self) -> String {
        let mut out = format!(
            "ordinary {} scored {} asked {}\n",
            self.ordinary, self.scored, self.asked
        );
        for (n, l) in self.libs.iter().enumerate() {
            let here = self.shelves[n].is_some();
            let tags = (&l.tags, &l.sub_tags);
            out += &format!(
                "library {n} {:?} {} tags {tags:?} here at last {here}\n",
                l.kind, l.dir
            );
        }
        for (n, t) in (1..).zip(&self.titles) {
            let at = self
                .here
                .iter()
                .filter(|h| h.was.is_some_and(|w| w.0 == n - 1));
            let at: Vec<&str> = at.map(|h| h.name.as_str()).collect();
            out += &format!("T{n} {t:?} here {at:?}\n");
        }
        for (n, all) in self.people.iter().enumerate() {
            for (u, rules) in all {
                out += &format!("server {n} {} {rules:?}\n", u.name);
            }
        }
        for a in self.accounts.iter().filter(|a| a.own.is_some()) {
            out += &format!("{} keeps {}\n", a.name, short(a.own.as_ref().unwrap()));
        }
        out + &self.log.join("\n")
    }

    fn refresh(&self, r: &mut Rng) {
        for h in &self.here {
            if r.chance(70) {
                let tags = r.some(&["horror", "heist"], 20);
                rate(&self.store, h.id, r.pick(&LABELS).0, &tags);
            }
        }
    }

    /// What everybody sees here whose rights the import gave them, against what they saw there.
    fn check(&self, when: &str, report: Option<&Report>, bad: &mut Vec<String>) {
        let rights = self.rights();
        let mut say = |t: String| bad.push(format!("seed {}, {when}: {t}", self.seed));
        // Later the metadata here has its own say.
        let first = ["first import", "next import"].contains(&when);
        for a in self.accounts.iter().filter(|a| a.own.is_none()) {
            let (p, u) = (&rights[&a.name], &a.rules);
            let who = format!("{} {u:?} {}", a.name, short(p));
            let titles = self.truth(a.server);
            // The admin has read that the account keeps the limits it got.
            let given = a.given.as_ref().filter(|_| self.noted(a, "\"existing\""));
            let told = |limit| a.given.is_some() && self.lacking(a, limit);
            let may = |u: &Rules, titles: &[Truth], h: &Here| match h.was {
                Some((i, row)) => saw(self, u, &titles[i], row),
                None => !u.limited() || place_open(self, u, h.place.0, h.place.1),
            };
            for h in &self.here {
                let late = h.late[a.server];
                let there = may(u, titles, h)
                    || given.is_some_and(|g| may(g, titles, h) || may(g, &self.then, h));
                let here = visible(&self.store, p, h.id);
                let t = h.was.map(|(i, row)| (&titles[i], row));
                // It came later, and the last import named it.
                let named = |(i, row): (usize, Row)| {
                    let t = &titles[i];
                    let part = |n| a.named.contains(&(i, Row::Part(n)));
                    a.gaps.contains(&t.lib)
                        || a.named.contains(&(i, row))
                        || row == Row::Head && (0..t.parts.len()).any(part)
                };
                let known = late && h.was.is_some_and(named);
                if here && !there && !known {
                    say(format!("sees {} {t:?} {who} {}", h.name, self.now(h.id)));
                }
                let asked = usize::from(when.starts_with("other server")) == a.server;
                if report.is_some() && asked && self.held_for_nothing(a, u, p, h) {
                    say(format!("lost {} held {who} {}", h.name, self.now(h.id)));
                }
                let must = self.ordinary && first && h.was.is_some();
                if must && there && !here && !self.follows(u, h) {
                    let notes = report.map(|r| &r.users.library_access);
                    say(format!("lost {} {t:?} {who} {notes:?}", h.name));
                }
                let library = ItemRepo::by_id(&self.store, h.id)
                    .unwrap()
                    .unwrap()
                    .library_id;
                let lib = h.was.map_or(h.place.0, |(i, _)| self.titles[i].lib);
                if p.may_delete_from(library)
                    && !u.deletes.contains(&lib)
                    && !late
                    && !told("delete")
                {
                    say(format!("deletes {} of {:?} {who}", h.name, u.deletes));
                }
            }
            if u.hours && p.access_schedules.is_empty() && given.is_none() {
                say(format!("changed: no hours {who}"));
            }
            for c in &self.src.collections {
                let Some(here) = self.collection(&c.name) else {
                    continue;
                };
                let (here, there) = (visible(&self.store, p, here), self.group_seen(u, c));
                if here && !there && !told("collections") {
                    say(format!("sees the group {:?} {who}", c.mark));
                }
                let rated = c.mark.rating.is_some();
                // The group lies in the library of its films.
                let n = (1..).position(|n| id(n) == c.members[0]).unwrap();
                let near = place_open(self, u, self.titles[n].lib, false);
                if self.ordinary && first && rated && near && there && !here {
                    say(format!("lost the group {:?} {who}", c.mark));
                }
            }
        }
        if let Some(r) = report.filter(|_| self.ordinary) {
            for n in &r.users.library_access {
                let of = self.accounts.iter().find(|a| a.name == n.user);
                let new = self
                    .here
                    .iter()
                    .filter(|h| h.was.is_none() && h.name.contains('.'));
                let new = new
                    .filter(|h| visible(&self.store, &rights[&n.user], h.id))
                    .count();
                let limited = of.is_some_and(|a| a.rules.limited());
                if n.reason == "not_known" && limited && n.count as usize == new {
                    continue;
                }
                say(format!("needless note {n:?} {:?}", of.map(|a| &a.rules)));
            }
        }
    }

    /// What decides here who sees the title.
    fn now(&self, id: Id) -> String {
        let i = ItemRepo::by_id(&self.store, id).unwrap().unwrap();
        let tags = ItemRepo::inherited_tags(&self.store, id).unwrap();
        format!(
            "NOW {:?} {tags:?} locked {:?}",
            i.official_rating, i.locked_fields
        )
    }

    /// A title the old server never had is kept from the person, and it can be none of those that are
    /// missing: there is none, or each has a number and so has this one.
    fn held_for_nothing(&self, a: &Account, u: &Rules, p: &Policy, h: &Here) -> bool {
        let tag = format!("hidden for {}", a.name);
        let mut tags = ItemRepo::inherited_tags(&self.store, h.id)
            .unwrap()
            .into_iter();
        let library = ItemRepo::by_id(&self.store, h.id).unwrap().unwrap();
        let looked_at = !h.late[a.server] && p.can_see_library(library.library_id);
        if h.was.is_some() || !looked_at || !a.gaps.is_empty() || !tags.any(|t| t == tag) {
            return false;
        }
        // Where most of an old folder is gone or renamed nobody can say that it is this one.
        let known = |lib: usize| {
            let home = |(i, row): &(usize, Row)| {
                let mut all = self.here.iter().filter(|h| h.was == Some((*i, *row)));
                all.any(|h| !h.name.contains("Other") && h.place.0 == lib)
            };
            let of_lib = |(_, t): &(usize, &Truth)| t.lib == lib;
            let own = self.titles.iter().enumerate().filter(of_lib);
            let rows = own.flat_map(|(i, t)| {
                let head = (!matches!(t.ty, Ty::Show | Ty::Album)).then_some((i, Row::Head));
                let version = t.version.as_ref().map(|_| (i, Row::Version));
                let parts = (0..t.parts.len()).map(move |n| (i, Row::Part(n)));
                head.into_iter().chain(version).chain(parts)
            });
            let rows: Vec<(usize, Row)> = rows.collect();
            rows.iter().filter(|r| home(r)).count() * 2 >= rows.len()
        };
        let nested = self.libs.iter().any(|l| l.nested);
        if nested || !(0..self.libs.len()).all(known) {
            return false;
        }
        let other = |(i, t): (usize, &Truth)| {
            let rows = std::iter::once(Row::Head).chain((0..t.parts.len()).map(Row::Part));
            let mut rows = rows.chain(t.version.as_ref().map(|_| Row::Version));
            let lies = |row: Row| {
                let mut all = self.here.iter().filter(|h| h.was == Some((i, row)));
                all.any(|h| h.at_home)
            };
            // Without asking the server the import also goes by what is on a further file itself.
            let own = |v: &Mark| {
                let tags = folder_tags(self, t.lib, t.in_sub);
                marks_open(u, t.ty.group(), &[v], &tags, self.scored)
            };
            let own_hides = !self.asked && t.version.as_ref().is_some_and(|v| !own(v));
            let hid = |row| !saw(self, u, t, row) || row == Row::Version && own_hides;
            let gone = rows.any(|row| hid(row) && !lies(row));
            !gone || t.number && h.number
        };
        self.truth(a.server).iter().enumerate().all(other)
    }

    fn noted(&self, a: &Account, reason: &str) -> bool {
        let of = format!(": server {},", a.server);
        let last = self.log.iter().rev().find(|l| l.contains(&of));
        let note = format!("user: {:?}", a.name);
        last.is_some_and(|l| {
            l.split("AccessNote")
                .any(|n| n.contains(&note) && n.contains(reason))
        })
    }

    /// The last import said that the account lacks this limit of its old server.
    fn lacking(&self, a: &Account, limit: &str) -> bool {
        let of = format!(": server {},", a.server);
        let last = self.log.iter().rev().find(|l| l.contains(&of));
        let user = format!("user: {:?}", a.name);
        let limits = |n: &str| n.split("limits: ").nth(1).map(str::to_owned);
        let mut notes = last.into_iter().flat_map(|l| l.split("AccessNote"));
        notes.any(|n| {
            let own = n.contains(&user) && n.contains("\"existing\"");
            own && limits(n).is_some_and(|l| l.contains(&format!("{limit:?}")))
        })
    }

    /// A title without a rating there follows the engine's own rule; one with a stricter version too.
    fn follows(&self, u: &Rules, h: &Here) -> bool {
        let Some((i, row)) = h.was else { return true };
        let t = &self.titles[i];
        let marks: Vec<&Mark> = match row {
            Row::Part(k) => vec![&t.parts[k], &t.mark],
            _ => vec![&t.mark],
        };
        let rated = marks.iter().find(|m| m.label.is_some());
        let rule = limit_of(u, self.scored).is_some() || !u.unrated.is_empty();
        rated.is_none_or(|m| m.score.is_none()) && rule
            || row == Row::Version
            // An album with songs of its own marks: nobody asks for its page.
            || row == Row::Head && !t.parts.is_empty()
            // An episode goes with its series: that one was hidden.
            || t.ty == Ty::Show && !saw(self, u, t, Row::Head)
    }

    /// A group of films is one of the films: judged by its own rating and tags.
    fn group_seen(&self, u: &Rules, c: &SrcCollection) -> bool {
        let label = c.mark.rating.as_deref();
        let of = LABELS.iter().find(|l| l.0 == label).unwrap();
        let own = |t: &String| TAGS.iter().copied().find(|k| k == t).unwrap();
        let mark = Mark {
            label: of.0,
            score: of.1,
            sub: 0,
            tags: c.mark.tags.iter().map(own).collect(),
        };
        !u.unknown && marks_open(u, "Movie", &[&mark], &[], self.scored || self.asked)
    }

    fn collection(&self, name: &str) -> Option<Id> {
        let name = name.to_owned();
        let read = self.store.db().read_blocking(move |c| {
            let mut st = c.prepare("SELECT id FROM item WHERE title = ?1").unwrap();
            let mut all = st
                .query_map([name], |r| engine_db::sql::get_id(r, 0))
                .unwrap();
            Ok(all.next().map(Result::unwrap))
        });
        read.unwrap()
    }

    /// Somebody tidies up here: some titles are gone from the disk. An ordinary library is never empty
    /// after that: such a one looks like a disk that is not there.
    fn files_go(&mut self, r: &mut Rng) {
        for i in 0..self.titles.len() {
            let of_lib = |h: &&Here| {
                h.was
                    .is_some_and(|w| self.titles[w.0].lib == self.titles[i].lib)
            };
            let last = !self
                .here
                .iter()
                .filter(of_lib)
                .any(|h| h.was.unwrap().0 != i);
            if !r.chance(12) || self.ordinary && last {
                continue;
            }
            let of_it = |h: &Here| h.was.is_some_and(|w| w.0 == i);
            // What is in it goes first.
            let ids = self.here.iter().rev().filter(|h| of_it(h));
            let ids: Vec<Id> = ids.map(|h| h.id).collect();
            self.here.retain(|h| !of_it(h));
            let gone = move |tx: &mut engine_db::sync::Tx<'_>| {
                engine_db::repo::item::delete_items(tx, &ids, true)
            };
            self.store.db().write_blocking(gone).unwrap();
        }
    }

    /// Something changes on the old server, or an administrator changes an account here.
    fn time_goes_by(&mut self, r: &mut Rng) {
        if self.ordinary {
            return;
        }
        // Only the first server is asked again; who came from the second one saw it as it was.
        self.then.clone_from(&self.titles);
        for i in 0..self.titles.len() {
            if self.titles[i].ty == Ty::Film && r.chance(15) {
                let mark = mark_for(r, self.scored, 15);
                let n = id(u32::try_from(i + 1).unwrap());
                self.src.marks.insert(n, read_mark(&mark, self.scored));
                self.titles[i].mark = mark;
            }
        }
        for n in 0..self.people[0].len() {
            if r.chance(25) {
                let rules = rules_of(r, self);
                let name = self.people[0][n].0.name.clone();
                let user = read_user(self, u32::try_from(n).unwrap(), &name, &rules);
                self.people[0][n] = (user, rules.clone());
                let mine = |a: &&mut Account| a.name == name && a.server == 0;
                if let Some(a) = self.accounts.iter_mut().find(mine) {
                    a.given = Some(std::mem::replace(&mut a.rules, rules));
                }
            }
        }
        // The old server was set up again from its files, and calls itself something else.
        if r.chance(20) {
            self.moved = true;
            self.ids[0] = Some("first, again");
        }
        // Somebody has another name there. Whoever is still known by the id keeps the account and its
        // name here; where nobody can tell, that is a new account, and the old one stays.
        if r.chance(15) {
            let n = r.below(self.people[0].len());
            let name = self.people[0][n].0.name.clone();
            let policy = self.rights().remove(&name);
            let mine = |a: &&mut Account| a.name == name && a.server == 0 && a.own.is_none();
            let account = self.accounts.iter_mut().find(mine);
            let same_server = !self.moved && self.ids[0].is_some();
            if self.unique || same_server && account.is_some() {
                self.renamed = Some((name, format!("Q{n}")));
            } else {
                if let Some(a) = account {
                    a.own = policy;
                }
                self.people[0][n].0.name = format!("Q{n}");
            }
        }
        // Accounts of an older version, which did not write down where they are from.
        let rights = self.rights();
        for a in self.accounts.iter_mut().filter(|a| a.own.is_none()) {
            if self.unique && r.chance(20) {
                let u = UserRepo::by_name(&self.store, &a.name).unwrap().unwrap();
                let mut config = u.config.clone();
                config.as_object_mut().unwrap().remove("import_from");
                let set = move |tx: &mut engine_db::sync::Tx<'_>| {
                    engine_db::repo::user::set_config(tx, u.id, &config)
                };
                self.store.db().write_blocking(set).unwrap();
                // Two servers know it, and nobody can say which of them gave it its rights.
                if self
                    .people
                    .iter()
                    .all(|p| p.iter().any(|(u, _)| u.name == a.name))
                {
                    a.own = rights.get(&a.name).cloned();
                }
            }
        }
        for a in self.accounts.iter_mut().filter(|a| a.own.is_none()) {
            if r.chance(10) {
                let id = UserRepo::by_name(&self.store, &a.name).unwrap().unwrap().id;
                let p = own_policy(r);
                let now = UserRepo::by_name(&self.store, &a.name).unwrap().unwrap();
                // The very rights the import gave are no change: nobody can tell.
                let what = |p: &Policy| {
                    (
                        (p.enable_all_folders, p.enabled_folders.clone()),
                        (p.parental_rating.clone(), p.unrated_by_list),
                        (p.blocked_tags.clone(), p.allowed_tags.clone()),
                        p.block_unrated_items.clone(),
                        p.enable_content_deletion_from_folders.clone(),
                    )
                };
                if what(&p) != what(&now.policy) {
                    UserRepo::set_policy(&self.store, id, p.clone()).unwrap();
                    a.own = Some(p);
                }
            }
        }
    }

    fn live(&mut self, r: &mut Rng, bad: &mut Vec<String>) {
        self.import(r, 0, "first import", bad);
        if !self.people[1].is_empty() {
            self.import(r, 1, "other server", bad);
            self.import(r, 1, "other server again", bad);
        }
        if self.ordinary {
            // Files go and come before anything else happens: nobody loses anything by that.
            self.files_go(r);
            for _ in 0..r.below(3) {
                self.new_file(r);
            }
            self.import(r, 0, "next import", bad);
        }
        self.refresh(r);
        self.check("metadata", None, bad);
        for _ in 0..r.below(3) {
            self.new_file(r);
        }
        self.check("new files", None, bad);
        for n in std::mem::take(&mut self.late) {
            let l = auto(
                &self.store,
                &self.host,
                &self.libs[n].dir,
                self.libs[n].kind,
            );
            self.shelves[n] = Some(l);
        }
        for (lib, path, was) in std::mem::take(&mut self.waiting) {
            self.arrive(r, lib, &path, was);
        }
        read_through(&self.store);
        self.check("later library", None, bad);
        self.time_goes_by(r);
        if !self.ordinary {
            self.files_go(r);
        }
        self.import(r, 0, "second import", bad);
        self.refresh(r);
        self.check("metadata again", None, bad);
    }
}

fn short(p: &Policy) -> String {
    format!(
        "HERE all {} of {} max {:?} by list {} unrated {:?} not {:?} only {:?}",
        p.enable_all_folders,
        p.enabled_folders.len(),
        p.parental_rating,
        p.unrated_by_list,
        p.block_unrated_items,
        p.blocked_tags,
        p.allowed_tags
    )
}

fn rate(store: &Store, id: Id, rating: Option<&str>, tags: &[&str]) {
    let patch = MetaPatch {
        official_rating: rating.map(str::to_owned),
        tags: Some(tags.iter().map(|t| (*t).to_owned()).collect()),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(store, id, patch, 2).unwrap();
}

fn visible(store: &Store, p: &Policy, id: Id) -> bool {
    let row = ItemRepo::by_id(store, id).unwrap().unwrap();
    let up = |id| ItemRepo::by_id(store, id).ok().flatten();
    p.can_see_inherited(&row, || engine_domain::inherited_rating(&row, up))
        && p.tags_allow(&ItemRepo::inherited_tags(store, id).unwrap())
}

fn try_seed(seed: u64) -> Vec<String> {
    let run = || {
        let mut w = World::new(seed);
        let mut bad = Vec::new();
        w.live(&mut Rng(seed ^ 0xabcd), &mut bad);
        if !bad.is_empty() {
            println!("---- seed {seed}: {}\n----", w.story());
        }
        bad
    };
    std::panic::catch_unwind(run).unwrap_or_else(|_| vec![format!("seed {seed}: panicked")])
}

#[test]
fn random_servers_never_show_more_and_ordinary_ones_show_the_same() {
    let env = |k: &str| std::env::var(k).ok()?.parse::<u64>().ok();
    let one = env("IMPORT_SEED");
    let (from, to) = one.map_or((0, env("IMPORT_SEEDS").unwrap_or(1000)), |s| (s, s + 1));
    let next = AtomicU64::new(from);
    let work = || {
        let mut bad = Vec::new();
        loop {
            let seed = next.fetch_add(1, Ordering::Relaxed);
            if seed >= to {
                return bad;
            }
            bad.extend(try_seed(seed));
        }
    };
    let mut bad: Vec<String> = std::thread::scope(|s| {
        let all: Vec<_> = (0..8).map(|_| s.spawn(work)).collect();
        all.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    bad.sort_by_key(String::len);
    let seeds: BTreeSet<&str> = bad
        .iter()
        .filter_map(|b| b.split([',', ':']).next())
        .collect();
    println!("servers {from}..{to}, wrong: {} {seeds:?}", seeds.len());
    // A few of each sort: "sees", "lost", a note, by when it happened.
    let mut sorts: HashMap<String, usize> = HashMap::new();
    let mut some: Vec<&str> = Vec::new();
    for b in &bad {
        let when = b.split(':').next().unwrap_or_default();
        let when = when.split_once(',').map_or("", |w| w.1);
        let what = [
            "group", "sees", "lost", "note", "deletes", "changed", "unsaid",
        ];
        let what = what.iter().find(|w| b.contains(*w)).unwrap_or(&"");
        let n = sorts.entry(format!("{when}: {what}")).or_default();
        *n += 1;
        if *n <= 4 {
            some.push(b);
        }
    }
    println!("sorts {sorts:?}");
    assert!(
        bad.is_empty(),
        "{} findings\n{}",
        bad.len(),
        some.join("\n")
    );
}
