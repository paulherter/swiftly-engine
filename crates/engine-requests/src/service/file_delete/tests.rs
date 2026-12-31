//! Made stocks, thousands of them, from a fixed seed. Each one is a story: files arrive one after the other, and whoever put a file
//! there is written down at that moment. What may go is judged from the story alone; [`decide`] sees only what the services say.
#![allow(clippy::unwrap_used, clippy::panic)]

use engine_domain::requests::RequestSeason;

use super::*;
use crate::arr::EpisodeRow;

const CASES: u64 = 150_000;
const SEED: u64 = 0x5EED_2026;
const NUMBER: i64 = 9;
const TITLE: i64 = 603;
const URL: &str = "http://192.168.1.5:7878";
/// Between two events of a story lies more time than an import takes.
const STEP: i64 = 5000;

/// splitmix64: the same numbers on every machine.
#[derive(Clone)]
struct Dice(u64);
impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    /// True `n` times out of 100.
    fn percent(&mut self, n: usize) -> bool {
        self.below(100) < n
    }
    fn some<T: Clone>(&mut self, all: &[T]) -> Vec<T> {
        all.iter().filter(|_| self.below(2) == 0).cloned().collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum By {
    /// Copied into the folder, or found there after a new setup.
    Hand,
    /// Imported by somebody in the pages of the service.
    Pages,
    /// Fetched by the service: the download began at this step.
    Service(i64),
}

#[derive(Debug, Clone)]
struct Real {
    id: i64,
    path: String,
    size: u64,
    parts: Vec<Part>,
    by: By,
    came: i64,
}

/// One request as the story knows it.
#[derive(Debug, Clone)]
struct Asked {
    seasons: Vec<u32>,
    /// The step it was last sent at, and what was there at that moment.
    sent: Option<(i64, BTreeSet<Part>)>,
    note: Option<Sent>,
    live: bool,
}

#[derive(Debug, Clone)]
struct Story {
    film: bool,
    step: i64,
    files: Vec<Real>,
    history: Vec<HistoryRow>,
    /// Downloads under way: name and the step they began at.
    loading: Vec<(String, i64)>,
    asked: Vec<Asked>,
    next_file: i64,
    next_row: i64,
    setup: i64,
    url: String,
    /// The step of the last new setup: requests sent before mean another service.
    anew: i64,
}

impl Story {
    fn row(&mut self, kind: &str, download: &str, f: Option<(&str, u64, i64)>, dice: &mut Dice) {
        self.next_row += 1 + dice.below(3) as i64;
        self.history.push(HistoryRow {
            id: Some(self.next_row),
            owner: Some(NUMBER),
            kind: Some(kind.into()),
            download: (!download.is_empty()).then(|| download.to_owned()),
            path: f.map(|f| f.0.to_owned()),
            size: f.map(|f| f.1).filter(|_| dice.percent(50)),
            file: f.map(|f| f.2).filter(|_| dice.percent(50)),
            at: Some(self.step * STEP + dice.below(30) as i64),
        });
    }

    fn parts(&self, dice: &mut Dice) -> Vec<Part> {
        if self.film {
            return vec![FILM];
        }
        let (s, e) = (dice.below(4) as u32, 1 + dice.below(3) as u32);
        match dice.below(10) {
            0 => vec![(s, e), (s, e + 1)],
            // The last of one season and the first of the next.
            1 => vec![(s, 3), (s + 1, 1)],
            _ => vec![(s, e)],
        }
    }

    /// A file for these parts takes the place of all that had one of them.
    fn put(&mut self, parts: Vec<Part>, by: By, dice: &mut Dice) -> (String, u64, i64) {
        self.files
            .retain(|f| !f.parts.iter().any(|p| parts.contains(p)));
        self.next_file += 1;
        let (s, e) = parts[0];
        let version = ["", "-b"][usize::from(dice.percent(20))];
        let path = if self.film {
            format!("/media/T/f{version}.mkv")
        } else {
            format!("/media/T/Season {s}/s{s}e{e}{version}.mkv")
        };
        let f = Real {
            id: self.next_file,
            path,
            size: 4 + dice.below(3) as u64,
            parts,
            by,
            came: self.step * STEP,
        };
        self.files.retain(|x| x.path != f.path);
        self.files.push(f.clone());
        (f.path, f.size, f.id)
    }

    fn event(&mut self, dice: &mut Dice) {
        self.step += 1;
        match dice.below(100) {
            0..=9 => {
                let parts = self.parts(dice);
                self.put(parts, By::Hand, dice);
            }
            10..=15 => {
                let parts = self.parts(dice);
                let f = self.put(parts, By::Pages, dice);
                self.row("downloadFolderImported", "", Some((&f.0, f.1, f.2)), dice);
            }
            16..=40 => {
                let d = format!("D{}", self.step);
                self.row("grabbed", &d, None, dice);
                self.loading.push((d, self.step));
            }
            41..=75 if !self.loading.is_empty() => {
                // Mostly a download brings one file, sometimes it stays for another.
                let i = dice.below(self.loading.len());
                let (d, began) = self.loading[i].clone();
                if dice.percent(70) {
                    self.loading.remove(i);
                }
                let parts = self.parts(dice);
                let f = self.put(parts, By::Service(began), dice);
                self.row("downloadFolderImported", &d, Some((&f.0, f.1, f.2)), dice);
            }
            76..=80 if !self.files.is_empty() => {
                let i = dice.below(self.files.len());
                let f = self.files.remove(i);
                self.row("movieFileDeleted", "", None, dice);
                // Somebody puts another one in the same place.
                if dice.percent(50) {
                    self.next_file += 1;
                    self.files.push(Real {
                        id: self.next_file,
                        by: By::Hand,
                        came: self.step * STEP,
                        size: 4 + dice.below(3) as u64,
                        ..f
                    });
                }
            }
            81..=82 => {
                // Set up anew: it finds the files on the disk, numbers start again.
                self.setup += 1;
                self.anew = self.step;
                self.history.clear();
                self.loading.clear();
                (self.next_file, self.next_row) = (0, 0);
                for f in &mut self.files {
                    self.next_file += 1;
                    (f.id, f.by, f.came) = (self.next_file, By::Hand, self.step * STEP);
                }
            }
            83 => self.url = format!("http://192.168.1.{}:7878", 5 + dice.below(2)),
            84..=99 => {
                let i = dice.below(self.asked.len());
                let had: BTreeSet<Part> = self.files.iter().flat_map(|f| f.parts.clone()).collect();
                self.asked[i].sent = Some((self.step, had.clone()));
                self.asked[i].note = Some(Sent {
                    url: self.url.clone(),
                    added: Some(self.added()),
                    parts: Some(had.into_iter().collect()),
                    history: Some(self.next_row),
                    any_picture: false,
                    ..Sent::default()
                });
            }
            _ => {}
        }
    }

    fn added(&self) -> String {
        format!("setup {}", self.setup)
    }

    fn tell(film: bool, dice: &mut Dice) -> Story {
        let asked = (0..1 + dice.below(3)).map(|_| Asked {
            seasons: if film {
                vec![]
            } else {
                dice.some(&[0, 1, 2, 3])
            },
            sent: None,
            note: None,
            live: dice.percent(50),
        });
        let mut s = Story {
            film,
            step: 0,
            files: Vec::new(),
            history: Vec::new(),
            loading: Vec::new(),
            asked: asked.collect(),
            next_file: 0,
            next_row: 0,
            setup: 0,
            url: URL.into(),
            anew: 0,
        };
        s.asked[0].live = true;
        for _ in 0..3 + dice.below(12) {
            s.event(dice);
        }
        s
    }

    fn holding(&self) -> Holding {
        let mut episodes = Vec::new();
        for s in 0..=4u32 {
            for e in 1..=4u32 {
                let f = self.files.iter().find(|f| f.parts.contains(&(s, e)));
                episodes.push(EpisodeRow {
                    id: Some(i64::from(1000 + s * 10 + e)),
                    owner: Some(NUMBER),
                    season: Some(s),
                    number: Some(e),
                    has_file: Some(f.is_some()),
                    file: Some(f.map_or(0, |f| f.id)),
                    ..Default::default()
                });
            }
        }
        Holding {
            number: Some(NUMBER),
            title: Some(TITLE),
            added: Some(self.added()),
            folder: Some("/media/T".into()),
            filled: Some(self.files.iter().map(|f| f.parts.len() as u64).sum()),
            files: Some(
                self.files
                    .iter()
                    .map(|f| FileRow {
                        id: Some(f.id),
                        owner: Some(NUMBER),
                        season: (!self.film).then_some(f.parts[0].0),
                        path: Some(f.path.clone()),
                        size: Some(f.size),
                        added: Some(f.came),
                    })
                    .collect(),
            ),
            episodes: (!self.film).then_some(episodes),
            history: Some(self.history.clone()),
            ..Default::default()
        }
    }
}

/// Something is left out of an answer, or says something else than before.
fn spoil(h: &mut Holding, dice: &mut Dice) {
    fn row<'a, T>(l: &'a mut Option<Vec<T>>, dice: &mut Dice) -> Option<&'a mut T> {
        let l = l.as_mut().filter(|l| !l.is_empty())?;
        let i = dice.below(l.len());
        l.get_mut(i)
    }
    fn cut<T>(l: &mut Option<Vec<T>>, dice: &mut Dice) {
        if let Some(l) = l.as_mut().filter(|l| !l.is_empty()) {
            l.remove(dice.below(l.len()));
        }
    }
    match dice.below(26) {
        0 => h.number = None,
        1 => h.number = Some(NUMBER + 1),
        2 => h.title = None,
        3 => h.title = Some(TITLE + 1),
        4 => h.added = None,
        5 => h.folder = None,
        6 => h.folder = Some("/media/Other".into()),
        7 => h.filled = None,
        8 => h.filled = h.filled.map(|n| if n == 0 { 1 } else { n - 1 }),
        9 => h.files = None,
        10 => h.episodes = None,
        11 => h.history = None,
        12 => cut(&mut h.files, dice),
        13 => cut(&mut h.episodes, dice),
        14 => cut(&mut h.history, dice),
        k => {
            if let Some(f) = row(&mut h.files, dice) {
                match k {
                    15 => f.id = None,
                    16 => f.owner = Some(NUMBER + 1),
                    17 => f.path = None,
                    18 => f.size = None,
                    19 => f.added = None,
                    20 => f.path = f.path.as_ref().map(|p| p.replace("/T/", "/T/../Other/")),
                    _ => {}
                }
            }
            if let Some(e) = row(&mut h.episodes, dice) {
                match k {
                    21 => e.file = None,
                    22 => e.season = None,
                    23 => e.has_file = None,
                    _ => {}
                }
            }
            if let Some(x) = row(&mut h.history, dice) {
                match k {
                    24 => x.id = None,
                    25 => x.kind = None,
                    _ => {}
                }
            }
        }
    }
}

/// How often each end was reached: a test in which nothing ever goes proves nothing.
#[derive(Debug, Default)]
struct Ends {
    deleted: usize,
    /// Of them with files that stay.
    in_part: usize,
    nothing_to_do: usize,
    refused: usize,
    /// The story allows files to go, and something about the answers forbids it.
    held_back: usize,
    by_the_rule: usize,
}

fn case(seed: u64, ends: &mut Ends) {
    let mut dice = Dice(seed);
    let d = &mut dice;
    let film = d.percent(35);
    let story = Story::tell(film, d);
    let me = &story.asked[0];

    // ---- what the story allows ----
    let chosen = d.some(&me.seasons);
    let picked: Vec<u32> = if d.percent(60) { vec![] } else { chosen };
    let mine: BTreeSet<u32> = if film {
        [0].into()
    } else if picked.is_empty() {
        me.seasons.iter().copied().collect()
    } else {
        picked.iter().copied().collect()
    };
    let others: Vec<&Asked> = story.asked[1..].iter().filter(|a| a.live).collect();
    let taken = |s: u32| {
        let holds = |a: &&Asked| film || a.seasons.is_empty() || a.seasons.contains(&s);
        others.iter().any(holds)
    };
    let came_through_me = |f: &Real| {
        let (Some((sent, had)), By::Service(began)) = (&me.sent, f.by) else {
            return false;
        };
        began > *sent
            && *sent > story.anew
            && f.parts
                .iter()
                .all(|p| !had.contains(p) && mine.contains(&p.0) && !taken(p.0))
    };
    let mut may: Vec<&Real> = story.files.iter().filter(|f| came_through_me(f)).collect();

    // ---- what the services and the library say ----
    let mut here = story.holding();
    let spoiled = d.percent(25);
    if spoiled {
        spoil(&mut here, d);
    }
    let mut elsewhere: Vec<Option<Vec<FileRow>>> = Vec::new();
    let (mut silent, mut listed) = (false, false);
    for _ in 0..d.below(3) {
        let mut l = vec![FileRow {
            id: Some(77),
            path: Some("/uhd/T/other.mkv".into()),
            size: Some(5),
            ..Default::default()
        }];
        // It has a file of ours, too, maybe under another folder.
        if d.percent(15) && !story.files.is_empty() {
            let f = &story.files[d.below(story.files.len())];
            let path = if d.percent(50) {
                f.path.clone()
            } else {
                f.path.replace("/media/", "/data/x/")
            };
            may.retain(|m| m.id != f.id);
            listed = true;
            l.push(FileRow {
                path: Some(path),
                size: Some(f.size),
                ..Default::default()
            });
        }
        match d.below(30) {
            0 => l[0].path = None,
            1 => l[0].size = None,
            _ => {}
        }
        silent |= l[0].path.is_none() || l[0].size.is_none();
        let says = !d.percent(5);
        silent |= !says;
        elsewhere.push(says.then_some(l));
    }
    let shared = may.len() < story.files.iter().filter(|f| came_through_me(f)).count();

    let mut library = Vec::new();
    let mut namesakes = Vec::new();
    let mut of_file: BTreeMap<i64, Id> = BTreeMap::new();
    let (other_mount, mut tidy) = (d.percent(30), true);
    let new = |d: &mut Dice| {
        let (a, b) = (d.next().to_le_bytes(), d.next().to_le_bytes());
        Id::from_bytes([a, b].concat().try_into().unwrap())
    };
    for f in &story.files {
        let row = |id: Id, path: String| LibraryFile {
            id,
            path: path.into(),
            size: f.size,
            season: (!film).then_some(f.parts[0].0),
            roots: vec!["/media".into()],
        };
        if d.percent(85) {
            let id = new(d);
            let path = if other_mount {
                f.path.replace("/media/", "/films/")
            } else {
                f.path.clone()
            };
            library.push(row(id, path));
            of_file.insert(f.id, id);
            namesakes.push(id);
        }
        // A copy of it, in the title or in another one.
        if d.percent(4) {
            let (id, inside) = (new(d), d.percent(50));
            if inside {
                library.push(row(id, f.path.replace("/T/", "/Copies/")));
            }
            namesakes.push(id);
            tidy = false;
        }
    }
    let by_rule = d.percent(35);
    let seen: BTreeSet<Id> = library
        .iter()
        .filter(|_| d.percent(85))
        .map(|l| l.id)
        .collect();
    let saw = |f: &&Real| of_file.get(&f.id).is_some_and(|id| seen.contains(id));

    let mut note = me.note.clone();
    let mut old_note = false;
    if let Some(n) = note.as_mut().filter(|_| d.percent(6)) {
        old_note = true;
        match d.below(3) {
            0 => n.added = None,
            1 => n.parts = None,
            _ => n.history = None,
        }
    }
    let held: Vec<Held> = others
        .iter()
        .map(|a| Held {
            seasons: a.seasons.clone(),
        })
        .collect();
    let is_4k = d.percent(3);
    let seasons = me.seasons.iter().map(|n| RequestSeason {
        season: *n,
        state: RequestState::Available,
        episodes: 3,
    });
    let request = Request {
        id: Id::from_bytes([1; 16]),
        user_id: Id::from_bytes([2; 16]),
        kind: if film {
            RequestKind::Movie
        } else {
            RequestKind::Tv
        },
        is_4k: false,
        tmdb_id: Some(if film { TITLE } else { 1 }),
        tvdb_id: Some(if film { 1 } else { TITLE }),
        title: "T".into(),
        year: None,
        poster: None,
        state: RequestState::Available,
        approved_by: None,
        arr_service_id: None,
        arr_id: Some(NUMBER),
        profile_id: None,
        root_folder: None,
        tags: vec![],
        series_type: None,
        language_profile_id: None,
        progress: None,
        created_at: 0,
        updated_at: 0,
        error: None,
        seasons: seasons.collect(),
    };
    let facts = Facts {
        request: &request,
        seasons: &picked,
        note: note.as_ref(),
        url: &story.url,
        is_4k,
        here: &here,
        elsewhere: &elsewhere,
        others: &held,
        library: &library,
        namesakes: &namesakes,
        seen: by_rule.then_some(&seen),
    };
    let answer = decide(&facts);

    // ---- never what the story does not allow ----
    let tell = || {
        format!(
            "seed {seed}\n{story:#?}\npicked {picked:?}, held {held:?}, by rule {by_rule}, spoiled {spoiled}\n{here:#?}\n{elsewhere:?}\n{answer:#?}"
        )
    };
    let touches = |f: &&Real| f.parts.iter().any(|p| mine.contains(&p.0));
    let moved = me.sent.is_some() && note.as_ref().is_some_and(|n| n.url != story.url);
    let foreign = me
        .sent
        .as_ref()
        .is_none_or(|(s, _)| *s <= story.anew && story.setup > 0);
    if let Ok(plan) = &answer {
        for x in &plan.files {
            let f = may.iter().find(|f| f.id == x.file && f.path == x.path);
            assert!(
                f.is_some_and(|f| f.size == x.size),
                "not allowed: {x:?}\n{}",
                tell()
            );
            assert!(!by_rule || saw(f.unwrap()), "nobody saw {x:?}\n{}", tell());
        }
        // The service stops looking only for what goes.
        for s in &plan.quiet.seasons {
            assert!(mine.contains(s) && !taken(*s), "season {s}\n{}", tell());
        }
        for e in &plan.quiet.episodes {
            let part = ((e - 1000) / 10, (e - 1000) % 10);
            let part = (part.0 as u32, part.1 as u32);
            assert!(
                may.iter().any(|f| f.parts.contains(&part)),
                "episode {e}\n{}",
                tell()
            );
        }
        if moved || foreign || is_4k || old_note {
            panic!("no doubt about the service\n{}", tell());
        }
        if !plan.files.is_empty() {
            assert!(!silent && !shared, "another service\n{}", tell());
        }
    }

    // ---- and nothing left behind that surely may go ----
    let doubt = moved || foreign || is_4k || old_note;
    let sure = !spoiled && !silent && !listed && tidy && !doubt;
    if sure {
        let touching: Vec<&Real> = story.files.iter().filter(touches).collect();
        let unproven = touching
            .iter()
            .any(|f| f.parts.iter().all(|p| mine.contains(&p.0) && !taken(p.0)));
        let stay = touching.len() - may.len();
        let nameless = mine.is_empty() && !story.files.is_empty();
        let refuse = nameless
            || (may.is_empty() && unproven)
            || (by_rule && (stay > 0 || !may.iter().all(saw)));
        match &answer {
            Err(why) => assert!(refuse, "refused without a reason: {why}\n{}", tell()),
            Ok(plan) => {
                assert!(!refuse, "should have refused\n{}", tell());
                let got: BTreeSet<i64> = plan.files.iter().map(|x| x.file).collect();
                let want: BTreeSet<i64> = may.iter().map(|f| f.id).collect();
                assert_eq!((got, plan.stay), (want, stay), "{}", tell());
            }
        }
    }
    match &answer {
        Ok(p) if p.files.is_empty() => ends.nothing_to_do += 1,
        Ok(p) => {
            ends.deleted += 1;
            ends.in_part += usize::from(p.stay > 0);
            ends.by_the_rule += usize::from(by_rule);
        }
        Err(_) => {
            ends.refused += 1;
            ends.held_back += usize::from(!may.is_empty());
        }
    }
}

#[test]
fn no_made_stock_loses_a_file_that_is_not_the_requests_own() {
    let mut ends = Ends::default();
    for n in 0..CASES {
        case(SEED + n, &mut ends);
    }
    let Ends {
        deleted,
        in_part,
        nothing_to_do,
        refused,
        held_back,
        by_the_rule,
    } = ends;
    let least = [
        deleted,
        in_part,
        nothing_to_do,
        refused,
        held_back,
        by_the_rule,
    ]
    .into_iter()
    .min();
    assert!(
        least > Some(300),
        "seed {SEED}: too one-sided, deleted {deleted}, in part {in_part}, nothing {nothing_to_do}, refused {refused}, held back {held_back}, by the rule {by_the_rule}"
    );
}

// ---- the disk ----

struct Folder(PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A film in a drive of its own below the folder of the library.
fn on_disk(name: &str) -> (Folder, Place) {
    let root = std::env::temp_dir().join(format!("swiftly-place-{name}-{}", std::process::id()));
    let path = root.join("4k/Film/film.mkv");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "x").unwrap();
    let place = Place::of(&LibraryFile {
        id: Id::from_bytes([1; 16]),
        path,
        size: 1,
        season: None,
        roots: vec![root.clone()],
    });
    (Folder(root), place.unwrap())
}

#[test]
fn a_file_is_gone_only_while_its_disk_is_there() {
    let (d, p) = on_disk("there");
    assert!(!p.gone());
    std::fs::remove_file(&p.path).unwrap();
    assert!(p.gone());
    // Its folder went with it.
    std::fs::remove_dir(d.0.join("4k/Film")).unwrap();
    assert!(p.gone());

    // The drive is away: an empty folder of the same name is left.
    let (d, p) = on_disk("away");
    std::fs::rename(d.0.join("4k"), d.0.join("drive")).unwrap();
    std::fs::create_dir(d.0.join("4k")).unwrap();
    assert!(!p.gone());

    // The whole library is away.
    let (d, p) = on_disk("root");
    std::fs::remove_dir_all(&d.0).unwrap();
    assert!(!p.gone());
}

#[test]
fn a_file_on_another_drive_than_the_folder_that_is_left_proves_nothing() {
    let (_d, mut p) = on_disk("other");
    std::fs::remove_file(&p.path).unwrap();
    p.device += 1;
    assert!(!p.gone());
}
