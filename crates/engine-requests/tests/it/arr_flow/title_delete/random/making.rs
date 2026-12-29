//! Makes the folders: one title, its videos and what lies beside them, all of it from one number.

use std::collections::{BTreeMap, BTreeSet};

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use swiftly_naming::{LibraryKind, NamingContext, RelPath, parse_video};

/// Season and episode; a film is `(0, 0)`.
pub(super) type Part = (u32, u32);

#[derive(Debug, Clone)]
pub(super) struct Video {
    /// Below the folder that holds all titles.
    pub path: String,
    pub width: i64,
    /// The service that has it, 1 is the one for 4K; `None`: neither knows it.
    pub at: Option<usize>,
    /// What the service has it as.
    pub sonarr: Vec<Part>,
    /// What the library has it as; `None`: not read yet.
    pub library: Option<Part>,
    /// The library took it for another film.
    pub stranger: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Ticks {
    All,
    Some,
    None,
}

/// What becomes of the question how Sonarr reads a name.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Parse {
    Answers,
    /// The route is not there.
    Missing,
    Fails,
    /// For some files only.
    Partly,
    /// It says of pictures and music that it reads nothing, and takes them all the same.
    Lies,
    /// 200 with nothing in it.
    Empty,
    /// The answer to another question.
    Stale,
}

#[derive(Debug, Clone)]
pub(super) struct Scene {
    pub seed: u64,
    pub film: bool,
    /// Named and filed as most people have it: nothing in it may need a tick or be locked.
    pub usual: bool,
    /// The folder of the title for each service there is.
    pub homes: Vec<String>,
    /// How many episodes each season has.
    pub seasons: BTreeMap<u32, u32>,
    pub videos: Vec<Video>,
    pub beside: BTreeSet<String>,
    /// Those of them over 1 MB, and those that are links to a file elsewhere.
    pub big: BTreeSet<String>,
    pub links: BTreeSet<String>,
    pub ticks: Ticks,
    pub parse: Parse,
}

/// The name of the first special; Sonarr finds it by that alone.
pub(super) const SPECIAL: &str = "Making of";

const WORDS: [&str; 5] = ["Zero", "One", "Two", "Three", "Four"];

struct Hand(StdRng);

impl Hand {
    fn percent(&mut self, n: u32) -> bool {
        self.0.random_range(0..100) < n
    }
    fn below(&mut self, n: usize) -> usize {
        self.0.random_range(0..n)
    }
    fn one<T: Clone>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())].clone()
    }
}

/// One of the ways to name an episode. `count`: its number through the whole show.
fn named(way: usize, title: &str, (s, e): Part, count: u32) -> String {
    let word = WORDS[e as usize % WORDS.len()];
    match way {
        0 => format!("{title} - S{s:02}E{e:02} - Titel"),
        1 => format!("{title}.S{s:02}E{e:02}.1080p"),
        2 => format!("{title} {s}x{e:02}"),
        3 => format!("{title} - {e:02}"),
        4 => format!("{title} - {count:02}"),
        5 => format!("[Grp] {title} S{s} - {e:02} (1080p) [ABCD1234]"),
        6 => format!("[Grp] {title} - {count:02} (1080p)"),
        7 => format!("{title} E{e:02}"),
        8 => format!("{title} Part {word}"),
        9 => format!("{e:02} - Titel"),
        10 => format!("{e:02}"),
        11 => format!("{}.s{s:02}e{e:02}", title.to_lowercase()),
        12 => format!("{title}.{s}{e:02}"),
        13 => format!("{title} Folge {e}"),
        14 => format!("E{e:02} - Titel"),
        15 => format!("{title} Episode {e}"),
        16 => format!("{title} - s{s}e{e}"),
        17 => format!("{} S{s:02}E{e:02}", title.to_uppercase()),
        18 => format!("{title} {e}of4"),
        // Two numbers: the group begins at 1 again with every season, and Sonarr takes that one, counted through the show.
        19 => format!("[Grp] {title} - {e:02} (S{s:02}E{e:02}) [1080p]"),
        20 => format!("[Grp] {title} - {count:02} (S{s:02}E{e:02}) [1080p]"),
        _ => format!("{title} – Épisode {e:02}"),
    }
}
const WAYS: usize = 22;

/// Two episodes in one file, for the ways that can say it.
fn doubled(way: usize, title: &str, (s, e): Part, to: Part) -> String {
    let n = to.1;
    match way {
        _ if to.0 != s => format!("{title} - S{s:02}E{e:02}-S{:02}E{n:02}", to.0),
        2 => format!("{title} {s}x{e:02}x{n:02}"),
        3 | 5 => format!("{title} - {e:02}-{n:02}"),
        1 => format!("{title}.S{s:02}E{e:02}E{n:02}.1080p"),
        _ => format!("{title} - S{s:02}E{e:02}-E{n:02}"),
    }
}

fn folder(way: usize, s: u32) -> String {
    match (way, s) {
        (0, 0) | (2, 0) => "Specials".into(),
        (0 | 1, _) => format!("Season {s}"),
        (2, _) => format!("Season {s:02}"),
        (3, _) => format!("Staffel {s}"),
        (4, _) => format!("Staffel {s:02}"),
        (5, _) => format!("S{s:02}"),
        (6, _) => format!("Saison {s}"),
        (7, _) => format!("SEASON {s}"),
        (8, _) => format!("Show S{s:02}"),
        (9, _) => format!("Season {s} (2020)"),
        // All seasons in one.
        (10, _) => "Anime".into(),
        _ => String::new(),
    }
}
const FOLDERS: usize = 12;

const TAILS: [&str; 10] = [
    ".srt",
    ".de.srt",
    ".en.forced.srt",
    ".DE.SRT",
    ".ger.ass",
    ".nfo",
    "-thumb.jpg",
    " Notizen.txt",
    ".trickplay/320 - 10x10/0.jpg",
    ".xyz",
];

const LOOSE: [&str; 38] = [
    "Notizen.txt",
    "poster.jpg",
    "folder.jpg",
    "cover.png",
    "season02-poster.jpg",
    "tvshow.nfo",
    "season.nfo",
    "Making of Part One - Notizen.txt",
    "Making of.txt",
    "Show Trailer.txt",
    "Show Trailer-trailer.txt",
    "2_German.srt",
    "German.srt",
    "1.srt",
    "02.srt",
    "desktop.ini",
    "README",
    "Show S02 Notizen.txt",
    "Übersicht – Große Folge.txt",
    "clip.f4v",
    "._x.srt",
    "Show S01E01-S02E01.txt",
    "Hintergrund (16x9).jpg",
    "cover [16x9].jpg",
    "cover [4x3].png",
    "Show - 03 [16x9].de.srt",
    "Show - 02 (24x7).srt",
    "Wallpaper 16x9.jpg",
    "[Grp] Show - 02 (S02E01).srt",
    "2019-03-05 Notizen.txt",
    "Show 2019-03-05.jpg",
    "logo.png",
    "landscape.jpg",
    "theme.mp3",
    ".plexmatch",
    "Show 2160p.rar",
    "Show-trailer.mkv",
    "Show S02E01-trailer.mkv",
];

fn join(steps: &[&str]) -> String {
    let l: Vec<&str> = steps.iter().copied().filter(|s| !s.is_empty()).collect();
    l.join("/")
}

/// What the library makes of a name, as it reads every new file.
fn as_the_library(path: &str, truth: Part) -> Part {
    let read = parse_video(&RelPath::new(path), &NamingContext::new(LibraryKind::Shows));
    read.season.zip(read.episode).unwrap_or(truth)
}

impl Scene {
    pub(super) fn new(seed: u64) -> Scene {
        let mut h = Hand(StdRng::seed_from_u64(seed));
        let usual = h.percent(20);
        let film = h.percent(30);
        let mut s = if film {
            a_film(&mut h, usual)
        } else {
            a_show(&mut h, usual)
        };
        s.seed = seed;
        s.ticks = h.one(&[Ticks::All, Ticks::All, Ticks::All, Ticks::Some, Ticks::None]);
        s.parse = match h.below(12) {
            _ if usual => Parse::Answers,
            0 => Parse::Missing,
            1 => Parse::Fails,
            2 | 3 => Parse::Partly,
            4 | 5 => Parse::Lies,
            6 => Parse::Empty,
            7 => Parse::Stale,
            _ => Parse::Answers,
        };
        s
    }

    /// Every way to make it a little smaller, the big steps first.
    pub(super) fn smaller(&self) -> Vec<Scene> {
        let mut out = Vec::new();
        let all: Vec<&String> = self.beside.iter().collect();
        let mut push = |f: &dyn Fn(&mut Scene)| {
            let mut s = self.clone();
            f(&mut s);
            out.push(s);
        };
        if all.len() > 2 {
            for half in all.chunks(all.len().div_ceil(2)) {
                push(&|s| s.beside = half.iter().copied().cloned().collect());
            }
        }
        if self.ticks != Ticks::All {
            push(&|s| s.ticks = Ticks::All);
        }
        if self.parse != Parse::Answers {
            push(&|s| s.parse = Parse::Answers);
        }
        if self.homes.len() > 1 && self.videos.iter().all(|v| v.at != Some(1)) {
            push(&|s| drop(s.homes.pop()));
        }
        for i in 0..self.videos.len() {
            push(&|s| {
                let v = s.videos.remove(i);
                let stem = v.path.rsplit_once('.').unwrap().0;
                // What belongs to a video that is not there is no usual folder any more.
                s.beside.retain(|p| !s.usual || !p.starts_with(stem));
            });
        }
        for one in &all {
            push(&|s| s.beside.retain(|x| x != *one));
        }
        out.retain(|s| s.videos.iter().any(|v| v.library.is_some() && !v.stranger));
        out
    }

    /// The number of an episode counted through the show; specials have none.
    pub(super) fn count(&self, (season, e): Part) -> Option<u32> {
        let before = self.seasons.range(1..season.max(1)).map(|(_, n)| n);
        (season > 0).then(|| before.sum::<u32>() + e)
    }
}

/// A show as Sonarr names it, seasons 1 to 3 with `n` episodes each, and a subtitle, a picture and notes for every one. `more`: what
/// Kodi and people put beside them.
pub(super) fn ordinary(folder: &dyn Fn(u32) -> String, n: u32, more: bool) -> Scene {
    let mut s = empty(false, true);
    s.homes.push("Show".into());
    for season in 1..=3 {
        s.seasons.insert(season, n);
        let dir = format!("Show/{}", folder(season));
        for e in 1..=n {
            let stem = format!("{dir}/Show - S{season:02}E{e:02} - Titel");
            for tail in [".de.srt", "-thumb.jpg", ".nfo"] {
                s.beside.insert(format!("{stem}{tail}"));
            }
            s.videos.push(Video {
                path: format!("{stem}.mkv"),
                width: 1280 + i64::from(season * 100 + e),
                at: Some(0),
                sonarr: vec![(season, e)],
                library: Some((season, e)),
                stranger: false,
            });
        }
        if more {
            for name in ["season.nfo", "poster.jpg", "folder.jpg"] {
                s.beside.insert(format!("{dir}/{name}"));
            }
            s.beside
                .insert(format!("Show/season{season:02}-poster.jpg"));
        }
    }
    s.beside.insert("Show/tvshow.nfo".into());
    if more {
        s.beside.insert("Show/poster.jpg".into());
    }
    s
}

fn empty(film: bool, usual: bool) -> Scene {
    Scene {
        seed: 0,
        film,
        usual,
        homes: Vec::new(),
        seasons: BTreeMap::new(),
        videos: Vec::new(),
        beside: BTreeSet::new(),
        big: BTreeSet::new(),
        links: BTreeSet::new(),
        ticks: Ticks::All,
        parse: Parse::Answers,
    }
}

/// Files that are called like the video.
fn beside(h: &mut Hand, out: &mut BTreeSet<String>, video: &str, usual: bool) {
    let stem = video.rsplit_once('.').unwrap().0;
    let tails: &[&str] = if usual { &TAILS[..3] } else { &TAILS };
    for _ in 0..h.below(3) {
        let tail = h.one(tails);
        let (dir, name) = stem.rsplit_once('/').unwrap();
        out.insert(match h.below(if usual { 1 } else { 6 }) {
            1 => format!("{dir}/Subs/{name}{tail}"),
            _ => format!("{stem}{tail}"),
        });
    }
    if usual {
        out.insert(format!("{stem}.nfo"));
    }
}

fn a_show(h: &mut Hand, usual: bool) -> Scene {
    let mut s = empty(false, usual);
    let title = if usual {
        "Show".into()
    } else {
        h.one(&["Show", "Show", "Shōw", "SHOW"]).to_owned()
    };
    let home = if usual {
        h.one(&["Show", "Show", "Show (2019) {tvdb-371980}"])
    } else {
        h.one(&[
            "Show",
            "Show",
            "Show (2019)",
            "Shōw",
            "Show 02",
            "Show (2019) {tvdb-371980}",
            "Show {imdb-tt12345678}",
        ])
    };
    s.homes.push(home.into());
    let two = !usual && h.percent(20);
    if two {
        s.homes.push(format!("4K/{home}"));
    }
    for n in 0..=3 {
        if h.percent(if n == 0 { 25 } else { 65 }) {
            let many = if h.percent(10) { 9 } else { 2 };
            s.seasons
                .insert(n, 2 + h.below(many) as u32 + u32::from(many > 2) * 2);
        }
    }
    if s.seasons.keys().all(|n| *n == 0) {
        s.seasons.extend([(1, 2), (2, 2)]);
    }
    // `season.nfo` of another season, and everything that is only nearly one.
    let near = !usual && h.percent(30);
    let (way, dirs) = match (usual, near) {
        (true, _) => (h.below(3), h.below(3)),
        (_, true) => (h.below(WAYS), h.one(&[2, 4])),
        _ => (h.below(WAYS), h.below(FOLDERS)),
    };
    let mut taken = BTreeSet::new();
    let all: Vec<Part> = s
        .seasons
        .iter()
        .flat_map(|(n, e)| (1..=*e).map(|e| (*n, e)))
        .collect();
    let mut dirs_used = BTreeSet::from([String::new()]);
    for (i, &part) in all.iter().enumerate() {
        if h.percent(30) {
            continue;
        }
        for at in 0..s.homes.len() {
            if at == 1 && h.percent(50) {
                continue;
            }
            let way = if !usual && h.percent(10) {
                h.below(WAYS)
            } else {
                way
            };
            let mut dir = folder(
                if !usual && h.percent(5) {
                    h.below(FOLDERS)
                } else {
                    dirs
                },
                part.0,
            );
            let mut sonarr = vec![part];
            let next = all.get(i + 1).copied().filter(|_| !usual && h.percent(10));
            let mut name = if let Some(next) = next.filter(|n| n.0 > 0 && part.0 > 0) {
                sonarr.push(next);
                doubled(way, &title, part, next)
            } else {
                named(way, &title, part, s.count(part).unwrap_or(part.1))
            };
            if !usual && h.percent(5) {
                dir = join(&[&dir, &name]);
            }
            dirs_used.insert(dir.clone());
            let ext = if h.percent(80) { "mkv" } else { "mp4" };
            if !usual && h.percent(5) {
                name = format!("{name} (2160p)");
            }
            let path = join(&[&s.homes[at], &dir, &format!("{name}.{ext}")]);
            // One episode of two files: the service has one of them.
            if sonarr.iter().any(|p| !taken.insert((at, *p)))
                || s.videos.iter().any(|v| v.path == path)
            {
                continue;
            }
            let mut v = Video {
                library: Some(as_the_library(&path, part)),
                width: if at == 1 {
                    3840
                } else {
                    1280 + s.videos.len() as i64
                },
                at: Some(at),
                sonarr,
                path,
                stranger: false,
            };
            if !usual {
                match h.below(40) {
                    0 | 1 => v.library = None,
                    2 | 3 => v.at = None,
                    4 => (v.library, v.at) = (None, None),
                    5 => v.library = Some(h.one(&all)),
                    _ => {}
                }
            }
            beside(h, &mut s.beside, &v.path, usual);
            s.videos.push(v);
        }
    }
    if s.videos.iter().all(|v| v.library.is_none()) {
        let path = format!("{home}/Season 1/{title} - S01E01.mkv");
        s.videos
            .retain(|v| v.path != path && !v.sonarr.contains(&(1, 1)));
        s.seasons.entry(1).or_insert(2);
        s.videos.push(Video {
            path,
            width: 1920,
            at: Some(0),
            sonarr: vec![(1, 1)],
            library: Some((1, 1)),
            stranger: false,
        });
    }
    if usual {
        s.beside.insert(format!("{home}/tvshow.nfo"));
        if h.percent(30) {
            s.beside.insert(format!("{home}/.plexmatch"));
        }
        // With the specials each of them needs a tick: it may be the title of one.
        if h.percent(50) && !s.seasons.contains_key(&0) {
            let all = ["poster.jpg", "logo.png", "landscape.jpg", "theme.mp3"];
            s.beside.extend(all.map(|n| format!("{home}/{n}")));
        }
        if h.percent(50) {
            let dirs = dirs_used.iter().filter(|d| !d.is_empty());
            s.beside
                .extend(dirs.map(|d| format!("{home}/{d}/season.nfo")));
        }
        return s;
    }
    let dirs_used: Vec<String> = dirs_used.into_iter().collect();
    for _ in 0..if near { 1 + h.below(4) } else { 0 } {
        let dir = h.one(&dirs_used);
        let way = h.below(9);
        let name = match way {
            0 => "Season.NFO",
            1 => "season.nfo.txt",
            2 => "Season 02.nfo",
            3 => "Subs/season.nfo",
            _ => "season.nfo",
        };
        let path = join(&[home, if way == 4 { "" } else { &dir }, name]);
        match way {
            5 => s.big.extend([path.clone()]),
            6 => s.links.extend([path.clone()]),
            _ => {}
        }
        s.beside.insert(path);
    }
    for _ in 0..h.below(6) {
        let home = h.one(&s.homes);
        let dir = h.one(&dirs_used);
        let more = h.one(&[
            "", "", "", "", "Subs", "trailers", "Sample", "extras", ".alt", "@eaDir",
        ]);
        let name = if h.percent(50) {
            h.one(&LOOSE).to_owned()
        } else {
            // The subtitle of an episode that is there, or not, or lies elsewhere.
            let part = h.one(&all);
            let way = if h.percent(50) { way } else { h.below(WAYS) };
            let count = s.count(part).unwrap_or(part.1);
            format!("{}{}", named(way, &title, part, count), h.one(&TAILS))
        };
        s.beside.insert(join(&[&home, &dir, more, &name]));
    }
    s
}

fn a_film(h: &mut Hand, usual: bool) -> Scene {
    let mut s = empty(true, usual);
    // A folder with the name in another language, or for several films.
    let home = if !usual && h.percent(20) {
        h.one(&["Der Pate", "Filme"])
    } else {
        "Film (1999)"
    };
    s.homes.push(home.into());
    if h.percent(40) {
        let same = !usual && h.percent(50);
        s.homes.push(if same {
            home.to_owned()
        } else {
            format!("4K/{home}")
        });
    }
    let names = [
        "Film (1999)",
        "Film",
        "Film.1999.1080p",
        "FILM (1999)",
        "Film – 1999",
    ];
    let name = if usual { "Film (1999)" } else { h.one(&names) };
    for at in 0..s.homes.len() {
        let four = if at == 1 { " - 2160p" } else { "" };
        let mut v = Video {
            path: format!("{}/{name}{four}.mkv", s.homes[at]),
            width: if at == 1 { 3840 } else { 1920 },
            at: Some(at),
            sonarr: vec![(0, 0)],
            library: Some((0, 0)),
            stranger: false,
        };
        if !usual && at == 1 && h.percent(10) {
            v.library = None;
        }
        beside(h, &mut s.beside, &v.path, usual);
        s.videos.push(v);
    }
    if usual {
        s.beside.insert("Film (1999)/poster.jpg".into());
        return s;
    }
    if h.percent(20) {
        // Another title of the library in the same folder: a film of its own, or a version nobody recognized.
        let name = h.one(&["Der Pate 2160p", "Anderer Film (2005)"]);
        let path = format!("{}/{name}.mkv", h.one(&s.homes));
        beside(h, &mut s.beside, &path, false);
        s.videos.push(Video {
            path,
            width: h.one(&[1281, 3842]),
            at: None,
            sonarr: Vec::new(),
            library: Some((0, 0)),
            stranger: true,
        });
    }
    let cuts = [
        "Film (1999) - Extended",
        "Film (1999) - Director's Cut",
        "Film Workprint",
        "Film (1999) cd2",
    ];
    if h.percent(35) {
        let path = format!("{}/{}.mkv", h.one(&s.homes), h.one(&cuts));
        let read = parse_video(
            &RelPath::new(&path),
            &NamingContext::new(LibraryKind::Movies),
        );
        beside(h, &mut s.beside, &path, false);
        s.videos.push(Video {
            stranger: read.title.to_lowercase() != "film",
            path,
            width: h.one(&[1280, 3841]),
            at: None,
            sonarr: Vec::new(),
            library: h.percent(70).then_some((0, 0)),
        });
    }
    for _ in 0..h.below(6) {
        let home = h.one(&s.homes);
        let dir = h.one(&[
            "", "", "", "Subs", "trailers", "Sample", "extras", ".alt", "Extended",
        ]);
        let file = h.one(&LOOSE).replace("Show", "Film");
        s.beside.insert(join(&[&home, dir, &file]));
    }
    s
}
