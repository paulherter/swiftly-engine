//! The synthetic library: movies (years, editions, several versions, extras, problem names), series
//! trees (seasons, multi-episode files, specials) and music (artist / album / track), as zero-byte
//! media files with tiny sidecars. Same seed and size, same tree, byte for byte.
//!
//! The work is split in two: [`plan`] is pure (no disk) and returns every file, the expected parse
//! result of every media file and the counts; [`write`] puts it on disk with the manifest.

use std::collections::{BTreeSet, HashSet};
use std::fmt::Write as _;
use std::io;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::names::{
    ADJECTIVES, EDITIONS, EXTRA_DIRS, EXTRA_NAMES, FIRST_NAMES, NOUNS, PROBLEM_MOVIES,
    RELEASE_TAGS, ROMAN,
};
use crate::rng::Rng;
use crate::tree::TreeHasher;

/// Bump when a word list or a rule changes: the same seed then gives a different library.
pub const GENERATOR_VERSION: u32 = 1;

/// Episodes per series (ARCHITECTURE.md 1: 400 series x 10 episodes at 10k).
pub const EPISODES_PER_SERIES: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    K10,
    K100,
}

impl Size {
    pub fn label(self) -> &'static str {
        match self {
            Self::K10 => "10k",
            Self::K100 => "100k",
        }
    }

    fn scale(self) -> usize {
        match self {
            Self::K10 => 1,
            Self::K100 => 10,
        }
    }
}

impl FromStr for Size {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "10k" => Ok(Self::K10),
            "100k" => Ok(Self::K100),
            other => Err(format!("unknown size `{other}` (use 10k or 100k)")),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GenConfig {
    pub size: Size,
    pub seed: u64,
}

/// What a placeholder file holds. Media files are empty; sidecars are a few bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Empty,
    Srt,
    /// An NFO with this title.
    Nfo(String),
    Jpg,
}

impl Content {
    pub fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Empty => Vec::new(),
            Self::Srt => b"1\n00:00:01,000 --> 00:00:02,000\nplaceholder\n".to_vec(),
            Self::Nfo(title) => {
                format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<movie><title>{title}</title></movie>\n")
                    .into_bytes()
            }
            // JPEG start and end markers only: enough for a sniffing scanner, not a real image.
            Self::Jpg => vec![0xFF, 0xD8, 0xFF, 0xD9],
        }
    }
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    /// Relative to the output folder, always `/`-separated.
    pub path: String,
    pub content: Content,
}

/// The expected parse result of one media file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expected {
    pub path: String,
    /// `movie`, `extra`, `episode` or `track`.
    pub kind: String,
    pub title: Option<String>,
    pub year: Option<u16>,
    /// Series name (episodes), parent movie (extras) or artist (tracks).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    /// Season (episodes) or disc (tracks).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    /// Episode numbers (more than one for a multi-episode file) or the track number.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub numbers: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
}

impl Expected {
    fn new(path: &str, kind: &str) -> Self {
        Self {
            path: path.to_owned(),
            kind: kind.to_owned(),
            title: None,
            year: None,
            series: None,
            season: None,
            numbers: Vec::new(),
            edition: None,
            version: None,
            album: None,
        }
    }
}

/// Counts the scanner must reproduce (distinct items, not files, unless the name says file).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    /// Movies + episodes: the "10k titles" of ARCHITECTURE.md 1.
    pub titles: usize,
    pub movies: usize,
    pub movies_multi_version: usize,
    pub movies_with_edition: usize,
    pub movies_with_extras: usize,
    pub movies_loose: usize,
    pub movies_problem_names: usize,
    pub series: usize,
    pub seasons: usize,
    pub episodes: usize,
    pub episode_files: usize,
    pub episode_files_multi: usize,
    pub episodes_special: usize,
    pub music_artists: usize,
    pub music_albums: usize,
    pub music_tracks: usize,
    pub extra_files: usize,
    pub movie_files: usize,
    pub media_files: usize,
    pub subtitle_files: usize,
    pub nfo_files: usize,
    pub image_files: usize,
    pub files: usize,
    pub dirs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub generator_version: u32,
    pub size: String,
    pub seed: u64,
    /// FNV-1a 64 over the sorted `path\0size` lines of the whole tree.
    pub tree_hash: String,
    pub counts: Counts,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub files: Vec<FileEntry>,
    pub expected: Vec<Expected>,
    pub manifest: Manifest,
}

struct Builder {
    rng: Rng,
    files: Vec<FileEntry>,
    expected: Vec<Expected>,
    counts: Counts,
}

/// Build the whole library in memory. Deterministic in `cfg`.
pub fn plan(cfg: GenConfig) -> Plan {
    let scale = cfg.size.scale();
    let mut b = Builder {
        rng: Rng::new(cfg.seed),
        files: Vec::new(),
        expected: Vec::new(),
        counts: Counts::default(),
    };
    b.movies(6000 * scale);
    b.series(400 * scale);
    b.music(100 * scale);
    b.finish(cfg)
}

impl Builder {
    fn finish(mut self, cfg: GenConfig) -> Plan {
        let mut dirs: BTreeSet<&str> = BTreeSet::new();
        let mut hasher = TreeHasher::new();
        for f in &self.files {
            hasher.add(&f.path, f.content.bytes().len() as u64);
            let mut p = f.path.as_str();
            while let Some(i) = p.rfind('/') {
                p = &p[..i];
                if !dirs.insert(p) {
                    break;
                }
            }
        }
        self.counts.files = self.files.len();
        self.counts.dirs = dirs.len();
        self.counts.titles = self.counts.movies + self.counts.episodes;
        let manifest = Manifest {
            generator_version: GENERATOR_VERSION,
            size: cfg.size.label().to_owned(),
            seed: cfg.seed,
            tree_hash: hasher.finish(),
            counts: self.counts,
        };
        Plan {
            files: self.files,
            expected: self.expected,
            manifest,
        }
    }

    fn add(&mut self, path: String, content: Content) {
        match &content {
            Content::Srt => self.counts.subtitle_files += 1,
            Content::Nfo(_) => self.counts.nfo_files += 1,
            Content::Jpg => self.counts.image_files += 1,
            Content::Empty => self.counts.media_files += 1,
        }
        self.files.push(FileEntry { path, content });
    }

    fn media(&mut self, expected: Expected) {
        self.add(expected.path.clone(), Content::Empty);
        self.expected.push(expected);
    }

    fn year(&mut self) -> u16 {
        // Biased to recent years, like a real library: 1940..=2025.
        let a = self.rng.below(86);
        let b = self.rng.below(86);
        2025 - (a * b / 85) as u16
    }

    fn title(&mut self) -> String {
        let a = *self.rng.pick(ADJECTIVES);
        let n = *self.rng.pick(NOUNS);
        let n2 = *self.rng.pick(NOUNS);
        match self.rng.below(8) {
            0 => format!("The {a} {n}"),
            1 => format!("{a} {n}"),
            2 => format!("{n} of the {n2}"),
            3 => format!("The {n} {n2}"),
            4 => format!("{n} and {n2}"),
            5 => format!("{a} {n} {}", self.rng.pick(ROMAN)),
            6 => format!("{n} - {a} {n2}"),
            _ => format!("{a} {n}s"),
        }
    }

    fn ext(&mut self) -> &'static str {
        match self.rng.below(100) {
            0..70 => "mkv",
            70..95 => "mp4",
            _ => "avi",
        }
    }

    /// Subtitle, NFO and poster sidecars next to the main file `stem` (a path without extension).
    fn sidecars(&mut self, stem: &str, title: &str, folder: Option<&str>) {
        if self.rng.chance(35) {
            self.add(format!("{stem}.en.srt"), Content::Srt);
        }
        if self.rng.chance(15) {
            self.add(format!("{stem}.de.srt"), Content::Srt);
        }
        if self.rng.chance(3) {
            self.add(format!("{stem}.en.forced.srt"), Content::Srt);
        }
        if self.rng.chance(25) {
            let nfo = match folder {
                Some(dir) if self.rng.chance(50) => format!("{dir}/movie.nfo"),
                _ => format!("{stem}.nfo"),
            };
            self.add(nfo, Content::Nfo(title.to_owned()));
        }
        if let Some(dir) = folder
            && self.rng.chance(20)
        {
            self.add(format!("{dir}/poster.jpg"), Content::Jpg);
        }
    }

    fn movies(&mut self, total: usize) {
        let mut used: HashSet<(String, u16)> = HashSet::new();
        for i in 0..total {
            let (title, year) = if let Some((t, y)) = PROBLEM_MOVIES.get(i) {
                self.counts.movies_problem_names += 1;
                ((*t).to_owned(), *y)
            } else {
                loop {
                    let t = self.title();
                    let y = self.year();
                    if !used.contains(&(t.clone(), y)) {
                        break (t, y);
                    }
                }
            };
            used.insert((title.clone(), year));
            self.movie(&title, year);
        }
    }

    fn movie(&mut self, title: &str, year: u16) {
        let base = format!("{title} ({year})");
        let loose = self.rng.chance(3);
        let tag = if !loose && self.rng.chance(8) {
            format!(" [tmdbid-{}]", 1000 + self.rng.below(900_000))
        } else {
            String::new()
        };
        let dir = format!("movies/{base}{tag}");
        let parent = if loose { "movies" } else { dir.as_str() }.to_owned();
        let ext = self.ext();
        let roll = if loose { 100 } else { self.rng.below(100) };
        let mut mains: Vec<(String, Option<String>, Option<String>)> = Vec::new(); // stem, version, edition
        if roll < 8 {
            let mut versions = vec!["1080p", "2160p"];
            if self.rng.chance(20) {
                versions.insert(0, "720p");
            }
            for v in versions {
                mains.push((format!("{base} - {v}"), Some(v.to_owned()), None));
            }
            self.counts.movies_multi_version += 1;
        } else if roll < 12 {
            let ed = (*self.rng.pick(EDITIONS)).to_owned();
            let stem = if self.rng.chance(70) {
                format!("{base} {{edition-{ed}}}")
            } else {
                format!("{base} - {ed}")
            };
            mains.push((stem, None, Some(ed)));
            self.counts.movies_with_edition += 1;
        } else if self.rng.chance(20) {
            let rel = *self.rng.pick(RELEASE_TAGS);
            mains.push((format!("{base} {rel}"), None, None));
        } else {
            mains.push((base.clone(), None, None));
        }
        self.counts.movies += 1;
        self.counts.movies_loose += usize::from(loose);
        let first_stem = format!("{parent}/{}", mains[0].0);
        for (stem, version, edition) in mains {
            let mut e = Expected::new(&format!("{parent}/{stem}.{ext}"), "movie");
            e.title = Some(title.to_owned());
            e.year = Some(year);
            e.version = version;
            e.edition = edition;
            self.counts.movie_files += 1;
            self.media(e);
        }
        self.sidecars(&first_stem, title, if loose { None } else { Some(&dir) });
        if loose {
            return;
        }
        if self.rng.chance(10) {
            let extra_dir = *self.rng.pick(EXTRA_DIRS);
            self.counts.movies_with_extras += 1;
            for n in 0..self.rng.range(1, 3) {
                let name = format!("{} {}", self.rng.pick(EXTRA_NAMES), n + 1);
                let mut e = Expected::new(&format!("{dir}/{extra_dir}/{name}.mkv"), "extra");
                e.title = Some(name);
                e.series = Some(title.to_owned());
                self.counts.extra_files += 1;
                self.media(e);
            }
        }
        if self.rng.chance(3) {
            let mut e = Expected::new(&format!("{dir}/{base}-trailer.mp4"), "extra");
            e.title = Some("trailer".to_owned());
            e.series = Some(title.to_owned());
            self.counts.extra_files += 1;
            self.media(e);
        }
    }

    fn series(&mut self, total: usize) {
        let mut used: HashSet<(String, u16)> = HashSet::new();
        for _ in 0..total {
            let (name, year) = loop {
                let n = self.title();
                let y = self.year().max(1980);
                if used.insert((n.clone(), y)) {
                    break (n, y);
                }
            };
            self.one_series(&name, year);
        }
    }

    fn one_series(&mut self, name: &str, year: u16) {
        let with_year = self.rng.chance(80);
        let stem = if with_year {
            format!("{name} ({year})")
        } else {
            name.to_owned()
        };
        let dir = format!("series/{stem}");
        let style = self.rng.below(100); // < 60 A, < 90 B, else C
        let ext = self.ext();
        let seasons = self.rng.range(1, 3);
        let mut per_season: Vec<usize> = (0..seasons)
            .map(|i| EPISODES_PER_SERIES / seasons + usize::from(i < EPISODES_PER_SERIES % seasons))
            .collect();
        let specials = self.rng.chance(10);
        if specials {
            per_season[0] -= 1;
        }
        self.counts.series += 1;
        if self.rng.chance(30) {
            self.add(format!("{dir}/tvshow.nfo"), Content::Nfo(name.to_owned()));
        }
        if self.rng.chance(30) {
            self.add(format!("{dir}/poster.jpg"), Content::Jpg);
        }
        let mut layout: Vec<(u32, usize)> = Vec::new();
        if specials {
            layout.push((0, 1));
        }
        for (i, n) in per_season.iter().enumerate() {
            layout.push((i as u32 + 1, *n));
        }
        for (season, count) in layout {
            let season_dir = if season == 0 {
                if self.rng.chance(70) {
                    "Season 00"
                } else {
                    "Specials"
                }
                .to_owned()
            } else if self.rng.chance(80) {
                format!("Season {season:02}")
            } else {
                format!("Season {season}")
            };
            self.counts.seasons += 1;
            self.counts.episodes_special += if season == 0 { count } else { 0 };
            let mut ep = 1usize;
            while ep <= count {
                let multi = style < 90 && ep < count && self.rng.chance(6);
                let numbers: Vec<u32> = if multi {
                    vec![ep as u32, ep as u32 + 1]
                } else {
                    vec![ep as u32]
                };
                let ept = if season == 1 && ep == 1 {
                    "Pilot".to_owned()
                } else {
                    self.ep_title()
                };
                let ss = format!("S{season:02}");
                let codes = match (style, numbers.as_slice()) {
                    (_, [a, b]) => format!("{ss}E{a:02}-E{b:02}"),
                    (_, [a]) => format!("{ss}E{a:02}"),
                    _ => String::new(),
                };
                let file_stem = if style < 60 {
                    format!("{stem} {codes} {ept}")
                } else if style < 90 {
                    format!("{name} - {codes} - {ept}")
                } else {
                    format!("{name} - {season}x{:02}", numbers[0])
                };
                let base = format!("{dir}/{season_dir}/{file_stem}");
                let mut e = Expected::new(&format!("{base}.{ext}"), "episode");
                e.title = (style < 90).then(|| ept.clone());
                e.year = with_year.then_some(year);
                e.series = Some(name.to_owned());
                e.season = Some(season);
                e.numbers = numbers.clone();
                self.counts.episodes += numbers.len();
                self.counts.episode_files += 1;
                self.counts.episode_files_multi += usize::from(multi);
                self.media(e);
                if self.rng.chance(30) {
                    self.add(format!("{base}.en.srt"), Content::Srt);
                }
                if self.rng.chance(20) {
                    self.add(format!("{base}.nfo"), Content::Nfo(ept));
                }
                ep += numbers.len();
            }
        }
    }

    fn ep_title(&mut self) -> String {
        let a = *self.rng.pick(ADJECTIVES);
        let n = *self.rng.pick(NOUNS);
        format!("{a} {n}")
    }

    fn music(&mut self, artists: usize) {
        let mut used: HashSet<String> = HashSet::new();
        for _ in 0..artists {
            let artist = loop {
                let n = *self.rng.pick(NOUNS);
                let candidate = if self.rng.chance(60) {
                    format!("{} {n}", self.rng.pick(FIRST_NAMES))
                } else {
                    format!("The {} {n}s", self.rng.pick(ADJECTIVES))
                };
                if used.insert(candidate.clone()) {
                    break candidate;
                }
            };
            self.counts.music_artists += 1;
            for _ in 0..3 {
                self.album(&artist);
            }
        }
    }

    fn album(&mut self, artist: &str) {
        let title = self.title();
        let year = 1965 + self.rng.below(61) as u16;
        let dir = format!("music/{artist}/{title} ({year})");
        let ext = if self.rng.chance(50) { "flac" } else { "mp3" };
        let discs = if self.rng.chance(5) { 2 } else { 1 };
        self.counts.music_albums += 1;
        for disc in 1..=discs {
            let tracks = 10 / discs;
            for n in 1..=tracks {
                let t = self.ep_title();
                let sub = if discs > 1 {
                    format!("{dir}/Disc {disc}")
                } else {
                    dir.clone()
                };
                let mut e = Expected::new(&format!("{sub}/{n:02} - {t}.{ext}"), "track");
                e.title = Some(t);
                e.year = Some(year);
                e.series = Some(artist.to_owned());
                e.album = Some(title.clone());
                e.season = (discs > 1).then_some(disc as u32);
                e.numbers = vec![n as u32];
                self.counts.music_tracks += 1;
                self.media(e);
            }
        }
        if self.rng.chance(70) {
            self.add(format!("{dir}/cover.jpg"), Content::Jpg);
        }
    }
}

/// Write the library below `out` plus `manifest.json` and `expected.jsonl` in `out` itself.
/// Refuses a symlink as `out` and a folder that already holds anything: nothing is ever deleted or overwritten here.
pub fn write(plan: &Plan, out: &Path) -> io::Result<()> {
    write_with(plan, out, None)
}

/// File extensions that count as media and need a template when `--template-dir` is used.
pub const TEMPLATE_EXTS: [&str; 5] = ["mkv", "mp4", "avi", "flac", "mp3"];

/// Like [`write`]; with `template_dir`, every empty media file becomes a hardlink to
/// `template_dir/template.<ext>` (same container), so scanners see real, probe-able files at near-zero disk cost.
/// Names, the tree hash and the manifest stay those of the plain run.
pub fn write_with(plan: &Plan, out: &Path, template_dir: Option<&Path>) -> io::Result<()> {
    match std::fs::symlink_metadata(out) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is a symlink; pick a real folder", out.display()),
            ));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} is not a folder", out.display()),
            ));
        }
        Ok(_) => {
            if std::fs::read_dir(out)?.next().is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is not empty; pick an empty folder", out.display()),
                ));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::create_dir_all(out)?;
    let mut made: HashSet<&str> = HashSet::new();
    for f in &plan.files {
        let target = out.join(&f.path);
        if let Some(parent_rel) = f.path.rsplit_once('/').map(|(p, _)| p)
            && made.insert(parent_rel)
        {
            std::fs::create_dir_all(out.join(parent_rel))?;
        }
        let template = match (&f.content, template_dir) {
            (Content::Empty, Some(dir)) => {
                let ext = f.path.rsplit_once('.').map_or("", |(_, e)| e);
                if TEMPLATE_EXTS.contains(&ext) {
                    Some(dir.join(format!("template.{ext}")))
                } else {
                    None
                }
            }
            _ => None,
        };
        match template {
            Some(src) => std::fs::hard_link(&src, &target).map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("hardlink {} -> {}: {e}", src.display(), target.display()),
                )
            })?,
            None => std::fs::write(target, f.content.bytes())?,
        }
    }
    let manifest = serde_json::to_string_pretty(&plan.manifest).map_err(io::Error::other)?;
    std::fs::write(out.join("manifest.json"), manifest + "\n")?;
    let mut lines = String::new();
    for e in &plan.expected {
        let line = serde_json::to_string(e).map_err(io::Error::other)?;
        let _ = writeln!(lines, "{line}");
    }
    std::fs::write(out.join("expected.jsonl"), lines)?;
    Ok(())
}
