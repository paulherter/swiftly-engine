//! What Sonarr 4.0.20 and Radarr 7.1.2 make of the name of a file beside the videos. Written from their public source
//! (`Parser.ParsePath`, `ExistingSubtitleImporter`, `ExistingOtherExtraImporter`, `XbmcMetadata`, `DiskScanService`), in words of
//! its own and never from the code of the engine: else the test only agrees with itself. It knows the names `making` makes, not
//! every name there is. In doubt it reads an episode where the real one reads none, never the other way round. The list in
//! `names.json` holds it to the real one.

/// What stands in a name.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Reading {
    /// Episodes of a season.
    Episodes(u32, Vec<u32>),
    /// Counted through the whole show, whatever folder it lies in.
    Absolute(Vec<u32>),
    /// A whole season.
    Season(u32),
    /// A day; no episode of the made shows has one.
    Day,
}

const VIDEO: [&str; 6] = ["mkv", "mp4", "avi", "m4v", "ts", "webm"];
const WORDS: [&str; 10] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
];
const SEASONS: [&str; 4] = ["season", "saison", "series", "stagione"];

/// Letters and digits by themselves; everything between them is a separator.
struct Text(Vec<char>);

impl Text {
    fn new(name: &str) -> Text {
        let mut s = name.to_lowercase();
        if let Some((stem, ext)) = s.rsplit_once('.')
            && VIDEO.contains(&ext)
        {
            s = stem.to_owned();
        }
        // The size of the picture says no episode.
        for w in ["2160p", "1080p", "720p", "480p", "x264", "x265"] {
            s = s.replace(w, "");
        }
        Text(s.chars().collect())
    }

    fn at(&self, i: usize) -> char {
        self.0.get(i).copied().unwrap_or(' ')
    }

    fn before(&self, i: usize) -> char {
        i.checked_sub(1).map_or(' ', |i| self.at(i))
    }

    /// The number at `i`, how many digits it has and where it ends.
    fn number(&self, i: usize) -> Option<(u32, usize, usize)> {
        let digits: String = (i..self.0.len())
            .map(|i| self.at(i))
            .take_while(char::is_ascii_digit)
            .collect();
        let n = digits.parse().ok()?;
        Some((n, digits.len(), i + digits.len()))
    }

    fn word(&self, i: usize, w: &str) -> Option<usize> {
        let all = w.chars().enumerate().all(|(n, c)| self.at(i + n) == c);
        (all && i + w.chars().count() <= self.0.len()).then(|| i + w.chars().count())
    }

    fn gap(&self, mut i: usize) -> usize {
        while i < self.0.len() && " ._-".contains(self.at(i)) {
            i += 1;
        }
        i
    }

    /// Every place a word or number can begin at.
    fn starts(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.0.len())
            .filter(|i| self.at(*i).is_alphanumeric() && !self.before(*i).is_alphanumeric())
    }

    /// Does anything a title could be stand before `i`?
    fn titled(&self, i: usize) -> bool {
        self.0.iter().take(i).any(|c| c.is_alphanumeric())
    }

    fn group(&self) -> bool {
        self.at(0) == '['
    }

    /// `S01E01`, `s1e1`, `1x01`, `S01.E01`, and those that go on: `-E02`, `E02`, `x02`, `-02`.
    fn numbered(&self) -> Option<Reading> {
        self.starts().find_map(|i| {
            let s = self.at(i) == 's';
            let (season, digits, mut at) = self.number(i + usize::from(s))?;
            if digits > 2 {
                return None;
            }
            // `(16x9)`: in brackets it is no episode. Without them it is one, S16E09.
            if !s && "([".contains(self.before(i)) {
                return None;
            }
            let sep = if s {
                at = if self.at(at) == '.' { at + 1 } else { at };
                'e'
            } else {
                'x'
            };
            // `Staffel 2 E02`: the folder in front of the name.
            let far = self.at(at) == ' ' && self.at(at + 1) == 'e';
            if far && self.number(at + 2).is_some_and(|(_, d, _)| d > 1) {
                return Some(Reading::Episodes(season, vec![self.number(at + 2)?.0]));
            }
            if self.at(at) != sep {
                return None;
            }
            let (first, _, mut end) = self.number(at + 1)?;
            let mut last = first;
            loop {
                let dash = usize::from(self.at(end) == '-');
                let mark = usize::from(self.at(end + dash) == sep);
                let Some((n, digits, e)) = self.number(end + dash + mark) else {
                    break;
                };
                if dash + mark == 0 || digits < 2 {
                    break;
                }
                (last, end) = (n, e);
            }
            // `S01E02-S02E01` is the first of them.
            Some(Reading::Episodes(
                season,
                (first..=last.max(first)).collect(),
            ))
        })
    }

    /// `01-02 Titel` says season 1 to it, when the name begins so.
    fn dashed(&self) -> Option<Reading> {
        let (season, digits, at) = self.number(0)?;
        let (n, two, _) = self.number(at + 1)?;
        (digits <= 2 && two == 2 && self.at(at) == '-').then(|| Reading::Episodes(season, vec![n]))
    }

    /// `[Group] Show S2 - 01`: the season is not looked at.
    fn of_group(&self) -> Option<Reading> {
        if !self.group() {
            return None;
        }
        let i = (0..self.0.len()).find(|i| {
            self.word(*i, " - ").is_some() && self.number(i + 3).is_some_and(|(_, d, _)| d > 1)
        })?;
        self.counted(i + 3)
    }

    /// `Show E01`, `Show Part 1`, `Show Part One`, `Show 1of6`: a mini series, always season 1.
    fn mini(&self) -> Option<Reading> {
        self.starts().filter(|i| self.titled(*i)).find_map(|i| {
            let n = if let Some(at) = self.word(i, "part") {
                let at = self.gap(at);
                let word = WORDS.iter().position(|w| {
                    let end = self.word(at, w);
                    end.is_some_and(|e| e < self.0.len() && !self.at(e).is_alphanumeric())
                });
                match self.number(at) {
                    Some((n, ..)) => n,
                    None => word? as u32,
                }
            } else if self.at(i) == 'e' {
                self.number(i + 1)?.0
            } else {
                let (n, _, at) = self.number(i)?;
                self.number(self.word(at, "of")?)?;
                n
            };
            Some(Reading::Episodes(1, vec![n]))
        })
    }

    /// `Show S02`, `Show Season 2`, `season02-poster`.
    fn whole(&self) -> Option<Reading> {
        self.starts().find_map(|i| {
            let (near, named) = SEASONS
                .iter()
                .find_map(|w| self.word(i, w))
                .map_or((i + 1, false), |at| (at, true));
            if !named && self.at(i) != 's' {
                return None;
            }
            let at = if named { self.gap(near) } else { near };
            let (n, digits, end) = self.number(at)?;
            let alone = !self.at(end).is_alphanumeric() && digits <= 2;
            // `Season 2 01-thumb`.
            let next = self.number(self.gap(end)).filter(|(_, d, _)| *d == 2);
            if alone
                && self.word(i, "season").is_some()
                && !self.titled(i)
                && let Some((e, ..)) = next
            {
                return Some(Reading::Episodes(n, vec![e]));
            }
            // `Season 2 Notizen` has no title in front.
            (alone && (self.titled(i) || at == near && named)).then_some(Reading::Season(n))
        })
    }

    /// `Show.201.srt` is season 2, episode 1.
    fn squeezed(&self) -> Option<Reading> {
        self.starts().filter(|i| self.titled(*i)).find_map(|i| {
            let (n, digits, end) = self.number(i)?;
            (digits == 3 && n >= 100 && self.before(i) == '.' && self.at(end) == '.')
                .then(|| Reading::Episodes(n / 100, vec![n % 100]))
        })
    }

    /// `Show Episode 1`, whose number may have one digit.
    fn spelled(&self) -> Option<Reading> {
        let at = self.starts().filter(|i| self.titled(*i));
        let mut at = at.filter_map(|i| self.word(i, "episode").map(|at| self.gap(at)));
        at.find_map(|at| self.number(at))
            .map(|(n, ..)| Reading::Absolute(vec![n]))
    }

    /// The number at `i` counted through the show, `01-02` too.
    fn counted(&self, i: usize) -> Option<Reading> {
        let (n, digits, end) = self.number(i)?;
        let v = self.at(end) == 'v' && self.number(end + 1).is_some();
        if !(2..=3).contains(&digits) || self.at(end).is_alphanumeric() && !v {
            return None;
        }
        // `01-02`, and `Staffel 00 02`, the number of the folder in front of the one of the name.
        let more = self
            .number(end + 1)
            .filter(|(m, digits, _)| "- ".contains(self.at(end)) && *digits > 1 && *m > n);
        Some(Reading::Absolute((n..=more.map_or(n, |m| m.0)).collect()))
    }

    fn absolute(&self) -> Option<Reading> {
        self.starts()
            .filter(|i| self.before(*i) != '(' && self.titled(*i))
            .find_map(|i| self.counted(i))
    }

    /// `2019-03-05`
    fn day(&self) -> Option<Reading> {
        self.starts().find_map(|i| {
            let (_, 4, at) = self.number(i)? else {
                return None;
            };
            let (_, 2, end) = self.number(at + 1).filter(|_| self.at(at) == '-')? else {
                return None;
            };
            let (_, two, _) = self.number(end + 1).filter(|_| self.at(end) == '-')?;
            (two == 2).then_some(Reading::Day)
        })
    }

    fn read(&self) -> Option<Reading> {
        // The fansubs count through, whatever season stands behind it.
        self.day()
            .or_else(|| self.of_group())
            .or_else(|| self.numbered())
            .or_else(|| self.dashed())
            .or_else(|| self.squeezed_season())
            .or_else(|| self.mini())
            .or_else(|| self.whole())
            .or_else(|| self.spelled())
            .or_else(|| self.squeezed())
            .or_else(|| self.absolute())
    }

    /// `Show.S02.01.srt`.
    fn squeezed_season(&self) -> Option<Reading> {
        self.starts().filter(|i| self.titled(*i)).find_map(|i| {
            let (season, digits, end) = self.number(i + 1).filter(|_| self.at(i) == 's')?;
            let (n, two, _) = self.number(end + 1)?;
            (digits == 2 && two == 2 && self.at(end) == '.' && self.before(i) == '.')
                .then(|| Reading::Episodes(season, vec![n]))
        })
    }
}

/// The season of a folder that is called like one: `Season 2`, `S02`, `Saison 2`; `Staffel 2` and `Specials` are none.
fn season_of_folder(name: &str) -> Option<u32> {
    let t = Text::new(name);
    let long = SEASONS.iter().find_map(|w| t.word(0, w));
    let at = t.gap(long.or_else(|| t.word(0, "s"))?);
    let (n, _, end) = t.number(at)?;
    let next = t.gap(end);
    let ends = end == t.0.len() || " ._".contains(t.at(end)) && t.number(next).is_none();
    ends.then_some(n)
}

/// `01.de.srt`, `01 - Titel.srt`, `e1.srt`, `2_German.srt`: the number a name begins with.
fn number_in_front(name: &str) -> Option<u32> {
    let t = Text::new(name);
    let at = usize::from("ex".contains(t.at(0)));
    let (n, digits, end) = t.number(at)?;
    let ends = end >= t.0.len() || " ._".contains(t.at(end)) && t.number(end + 1).is_none();
    (digits <= 3 && ends).then_some(n)
}

/// The file `path`, below the folder that holds all titles.
pub(super) fn read(path: &str) -> Option<Reading> {
    let mut steps = path.rsplit('/');
    let (name, folder) = (steps.next()?, steps.next().unwrap_or_default());
    let alone = Text::new(name).read();
    let weak = match &alone {
        Some(Reading::Episodes(..)) => Text::new(name).numbered().is_none(),
        Some(Reading::Season(_) | Reading::Day) => false,
        _ => true,
    };
    if weak
        && let Some(n) = number_in_front(name)
        && let Some(season) = season_of_folder(folder)
    {
        return Some(Reading::Episodes(season, vec![n]));
    }
    let stem = name.rsplit_once('.').map_or(name, |n| n.0);
    if alone.is_none()
        && let Ok(n) = stem.parse::<u32>()
        && let Some(Reading::Episodes(s, l)) = Text::new(folder).read()
        && l.contains(&n)
    {
        return Some(Reading::Episodes(s, vec![n]));
    }
    alone
        .or_else(|| Text::new(&format!("{folder} {name}")).read())
        .or_else(|| Text::new(folder).read())
}

/// Does the service look at this file (its path below the folder of the title) and keep it with a video?
pub(super) fn looked_at(path: &str, film: bool) -> bool {
    let low = path.to_lowercase();
    let mut steps: Vec<&str> = low.split('/').collect();
    let name = steps.pop().unwrap_or_default();
    let skipped = |d: &&str| {
        d.starts_with('.')
            || [
                "@eadir",
                "plex versions",
                "extras",
                "extrafanart",
                "behind the scenes",
            ]
            .contains(d)
            || [
                "deleted scenes",
                "featurettes",
                "interviews",
                "other",
                "scenes",
            ]
            .contains(d)
            || ["samples", "shorts", "trailers"].contains(d)
            || film && *d == "sample"
    };
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let marked = [
        "-trailer",
        "-other",
        "-behindthescenes",
        "-deleted",
        "-featurette",
        "-interview",
        "-scene",
        "-short",
    ];
    if steps.iter().any(skipped)
        || ext.is_empty()
        || VIDEO.contains(&ext)
        || marked.iter().any(|m| stem.ends_with(m))
        || name.starts_with("._")
        || name.starts_with(".unmanic")
        || ["thumbs.db", ".ds_store"].contains(&name)
        // `PlexMetadata`: the one of the show itself.
        || !film && path == ".plexmatch"
    {
        return false;
    }
    // Pictures and notes of the whole show or season are kept without an episode.
    let picture = ["png", "jpg"].contains(&ext);
    // `folder.jpg` stayed at a real Sonarr too.
    let of_show = ["poster", "banner", "fanart", "folder"].contains(&stem);
    let of_season = stem.strip_prefix("season").is_some_and(|s| {
        ["-poster", "-banner", "-fanart"]
            .iter()
            .any(|m| s.ends_with(m))
            || s.parse::<u32>().is_ok()
    });
    film || !(picture && (of_show || of_season) || name == "tvshow.nfo")
}
