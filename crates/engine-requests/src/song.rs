//! Is this file the song that was asked for? Somebody asks for one song, as its single, and the file that comes may be of the
//! album or of a sampler: another album in its tags says nothing against it. Artist, title and length have to be right, and
//! another version (live, remix, karaoke) is another song. In doubt the answer is no. Pure functions.

use unicode_normalization::UnicodeNormalization;

/// Words that make another version of a song: in the title, the file name, the album or the name of the download.
pub(crate) const VERSIONS: [&str; 34] = [
    "live",
    "remix",
    "remixes",
    "remixed",
    "rmx",
    "mix",
    "mixed",
    "mashup",
    "bootleg",
    "karaoke",
    "instrumental",
    "instrumentals",
    "acoustic",
    "akustik",
    "unplugged",
    "orchestral",
    "demo",
    "demos",
    "cover",
    "covers",
    "covered",
    "tribute",
    "acapella",
    "cappella",
    "extended",
    "slowed",
    "sped",
    "nightcore",
    "reverb",
    "8d",
    "lullaby",
    "playback",
    "rehearsal",
    "session",
];
/// Words behind a title that leave the song what it is. The length says the rest.
const HARMLESS: [&str; 13] = [
    "remaster",
    "remastered",
    "explicit",
    "clean",
    "album",
    "single",
    "original",
    "version",
    "radio",
    "edit",
    "bonus",
    "track",
    "digital",
];
/// "Original mix" is the song itself, as "radio edit" is: such a mix names no other version. The length says the rest.
const PLAIN_MIXES: [&str; 4] = ["original", "album", "single", "radio"];
/// A song is as long as it should be when it is off by so much at most: five percent, but three to ten seconds.
const OFF_MIN_MS: u64 = 3_000;
const OFF_MAX_MS: u64 = 10_000;

/// A place for the song in Lidarr: the song on one edition of the single.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongSlot {
    pub release: i64,
    pub track: i64,
    pub title: String,
    /// 0: nobody knows.
    pub length_ms: u64,
    /// MusicBrainz recording id.
    pub recording: Option<String>,
    /// How many songs this edition has.
    pub songs: u32,
    /// The edition Lidarr goes by.
    pub chosen: bool,
    /// The song has its file here.
    pub there: bool,
    /// Some song of this edition has a file. Lidarr goes by one edition: another one would leave that file without its place.
    pub begun: bool,
}

/// The song somebody waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongWanted {
    /// Lidarr's numbers.
    pub artist: i64,
    pub album: i64,
    pub title: String,
    pub artist_name: String,
    pub slots: Vec<SongSlot>,
}

/// A file with a song: of a finished download as Lidarr read it, or one that is there already.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SongFile {
    pub path: String,
    /// By its tags; empty when it has none.
    pub title: String,
    pub artist: String,
    pub album: String,
    pub length_ms: u64,
    /// Lidarr's own words for its quality, to be handed back, and how good it is.
    pub quality: serde_json::Value,
    pub weight: i64,
    pub flags: i64,
    /// What keeps it from being taken now, whatever it is: it is still unpacked, the disk is full.
    pub held_up: Option<String>,
}

/// Why a file is not the song. In this order: what says most comes last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NotIt {
    /// Another song, or somebody else sings it.
    Other,
    /// Nothing speaks against it, but it can not be told for sure.
    Unsure,
    Length,
    Version,
}

impl NotIt {
    /// What people read behind "nothing found".
    pub fn text(self) -> &'static str {
        match self {
            NotIt::Other => "Es kam nur ein anderer Song.",
            NotIt::Unsure => "Ob die gefundene Datei der richtige Song ist, war nicht sicher.",
            NotIt::Length => "Es kam nur eine Datei mit falscher Länge.",
            NotIt::Version => "Es kam nur eine andere Fassung.",
        }
    }
}

pub(crate) fn words(t: &str) -> Vec<String> {
    let plain: String = t
        .nfkd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .filter(|c| !matches!(c, '\'' | '’' | '‘' | '`' | '´'))
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    plain.split_whitespace().map(str::to_owned).collect()
}

/// The words of a name with the number of the part they stand in: what is in brackets or behind a dash is a part of its own.
/// `true`: in brackets.
fn parts(name: &str) -> Vec<(usize, String, bool)> {
    let (open, close) = (['(', '[', '{'], [')', ']', '}']);
    let mut deep = 0_usize;
    let mut out = Vec::new();
    let ends = |c: char| open.contains(&c) || close.contains(&c) || "-–—/:".contains(c);
    for (i, part) in name.split_inclusive(ends).enumerate() {
        out.extend(words(part).into_iter().map(|w| (i, w, deep > 0)));
        if part.ends_with(open) {
            deep += 1;
        } else if part.ends_with(close) {
            deep = deep.saturating_sub(1);
        }
    }
    out
}

/// A title without its guests: `Song (feat. X)`, `Song ft. X`.
pub(crate) fn without_guests(title: &str) -> String {
    let lower = title.to_lowercase();
    // Lower case may be of another length in some scripts: then the title stays as it is.
    if lower.len() != title.len() {
        return title.to_owned();
    }
    let mut out = title.to_owned();
    for (open, close) in [('(', ')'), ('[', ']')] {
        for mark in ["feat", "ft", "featuring", "with"] {
            for tail in [". ", " "] {
                let start = format!("{open}{mark}{tail}");
                let Some(at) = out.to_lowercase().find(&start) else {
                    continue;
                };
                let end = out[at..].find(close).map_or(out.len(), |e| at + e + 1);
                out.replace_range(at..end, " ");
            }
        }
    }
    for mark in [" feat. ", " feat ", " ft. ", " ft ", " featuring "] {
        if let Some(at) = out.to_lowercase().find(mark) {
            out.truncate(at);
        }
    }
    out
}

fn is_year(w: &str) -> bool {
    w.len() == 4 && (w.starts_with("19") || w.starts_with("20")) && w.parse::<u16>().is_ok()
}

/// What is left of a title without the words that leave the song what it is.
pub(crate) fn core(title: &[String]) -> Vec<String> {
    // The first word is never only a remark: a song may be called "Original".
    let harmless = |i: usize| {
        let w = title[i].as_str();
        let mix = w == "mix" && i > 1 && PLAIN_MIXES.contains(&title[i - 1].as_str());
        i > 0 && (mix || HARMLESS.contains(&w) || is_year(w))
    };
    let left = (0..title.len()).filter(|i| !harmless(*i));
    left.map(|i| title[i].clone()).collect()
}

/// The words `a` has beyond those of `b`, each counted once.
fn beyond(a: &[String], b: &[String]) -> Vec<String> {
    let mut rest = b.to_vec();
    let mut out = Vec::new();
    for w in a {
        match rest.iter().position(|r| r == w) {
            Some(i) => {
                rest.remove(i);
            }
            None => out.push(w.clone()),
        }
    }
    out
}

/// `true`: the same song by its title. Its words are the same and in the same order, but for some behind it that change nothing.
fn same_title(have: &str, want: &str) -> Result<(), NotIt> {
    let (have, want) = (words(&without_guests(have)), words(&without_guests(want)));
    if have.is_empty() {
        return Err(NotIt::Unsure);
    }
    let (h, w) = (core(&have), core(&want));
    if h == w {
        return Ok(());
    }
    let more = [beyond(&h, &w), beyond(&w, &h)].concat();
    let version = more.iter().any(|x| VERSIONS.contains(&x.as_str()));
    // `Song (somebody's something)`: which one that is nobody can tell.
    Err(if version || h.starts_with(&w) || w.starts_with(&h) {
        NotIt::Version
    } else {
        NotIt::Other
    })
}

pub(crate) fn same_length(have: u64, want: u64) -> Result<(), NotIt> {
    if have == 0 || want == 0 {
        return Err(NotIt::Unsure);
    }
    let off = (want / 20).clamp(OFF_MIN_MS, OFF_MAX_MS);
    if have.abs_diff(want) <= off {
        Ok(())
    } else {
        Err(NotIt::Length)
    }
}

/// The words that make the version that was asked for: `Song (Live)`. Not those of a song called "Live Forever".
fn version_asked(title: &str) -> Vec<String> {
    let marks = [" (", " [", " - "].iter().filter_map(|m| title.find(m));
    let Some(at) = marks.min() else {
        return Vec::new();
    };
    let tail = words(&title[at..]);
    let mut l = core(&words(title));
    l.retain(|w| VERSIONS.contains(&w.as_str()) && tail.contains(w));
    l
}

/// Another version by the name of the album, the file or the download. A word of the song or its artist says nothing where the
/// whole title or the whole name stands; anywhere else it does.
fn other_version(names: &[&str], want: &SongWanted) -> bool {
    let title = without_guests(&want.title);
    let asked = version_asked(&title);
    let known = [words(&want.title), words(&want.artist_name)];
    let titles = [known[0].clone(), words(&title), core(&words(&title))];
    let artist = known[1].clone();
    let known = known.concat();
    names.iter().any(|name| {
        let l = parts(name);
        // The part this word stands in names nobody and nothing else, up to `to`.
        let alone = |i: usize, to: usize| {
            l[..to].iter().filter(|x| x.0 == l[i].0).all(|(_, w, _)| {
                known.contains(w)
                    || HARMLESS.contains(&w.as_str())
                    || w.chars().all(char::is_numeric)
            })
        };
        // "Club Radio Mix" is no radio mix.
        let plain_mix = |i: usize| {
            l[i].1 == "mix"
                && i > 0
                && l[i - 1].0 == l[i].0
                && PLAIN_MIXES.contains(&l[i - 1].1.as_str())
                && alone(i, i)
        };
        let stands = |n: &[String], i: usize| {
            (i.saturating_sub(n.len() - 1)..=i).any(|from| {
                let here = l[from..].iter().map(|(_, w, _)| w).take(n.len());
                here.eq(n.iter())
            })
        };
        // One word is easily something else. A band called "Live" is named first and by itself: not in "Live at the BBC", and
        // in "I Alone (Live)" that is the version. A song called so is named once.
        let first = |i: usize| {
            l[..i]
                .iter()
                .all(|(_, w, _)| w.chars().all(char::is_numeric))
        };
        let is_artist = |i: usize| {
            !artist.is_empty()
                && stands(&artist, i)
                && (artist.len() > 1 || (first(i) && !l[i].2 && alone(i, l.len())))
        };
        let once = |i: usize| (0..i).all(|o| l[o].1 != l[i].1 || is_artist(o));
        let is_title = |i: usize| {
            titles
                .iter()
                .filter(|n| !n.is_empty())
                .any(|n| stands(n, i) && (n.len() > 1 || (once(i) && !l[i].2 && alone(i, l.len()))))
        };
        (0..l.len()).any(|i| {
            let w = &l[i].1;
            VERSIONS.contains(&w.as_str())
                && !asked.contains(w)
                && !plain_mix(i)
                && !is_artist(i)
                && !is_title(i)
        })
    })
}

/// A file that was taken for the song says itself that it is another version of it.
pub fn is_other_version(want: &SongWanted, file: &SongFile) -> bool {
    other_version(&[&file.title, &file.album, stem(&file.path)], want)
}

/// The words of a name stand in a text one behind the other.
fn names(text: &str, name: &str) -> bool {
    let (t, n) = (words(text), words(name));
    !n.is_empty() && t.windows(n.len()).any(|w| w == n)
}

/// A sampler says so where the artist of the album stands.
fn is_various(artist: &str) -> bool {
    matches!(
        words(artist).join(" ").as_str(),
        "" | "various artists" | "various" | "va" | "verschiedene interpreten" | "diverse"
    )
}

fn base(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn stem(path: &str) -> &str {
    let b = base(path);
    b.rsplit_once('.').map_or(b, |(s, _)| s)
}

/// The place this file belongs to, or why it is not the song. `download`: the name the download was found under.
pub fn place<'a>(
    want: &'a SongWanted,
    file: &SongFile,
    download: &str,
) -> Result<&'a SongSlot, NotIt> {
    if other_version(&[&file.title, &file.album, stem(&file.path)], want) {
        return Err(NotIt::Version);
    }
    let by_tag = names(&file.artist, &want.artist_name);
    // A sampler carries no artist of the song where Lidarr looks; then the file or the download has to name him.
    let by_name = is_various(&file.artist)
        && (names(base(&file.path), &want.artist_name) || names(download, &want.artist_name));
    if !by_tag && !by_name {
        return Err(if is_various(&file.artist) {
            NotIt::Unsure
        } else {
            NotIt::Other
        });
    }
    same_title(&file.title, &want.title)?;
    if other_version(&[download], want) {
        return Err(NotIt::Version);
    }
    let mut why = NotIt::Unsure;
    let mut fits: Vec<&SongSlot> = Vec::new();
    for s in &want.slots {
        match same_length(file.length_ms, s.length_ms) {
            Ok(()) => fits.push(s),
            Err(e) => why = why.max(e),
        }
    }
    // An edition with files goes on. One with this song alone is whole with it; then the one Lidarr goes by; then the nearest length.
    fits.sort_by_key(|s| {
        (
            !s.begun,
            s.songs != 1,
            !s.chosen,
            s.length_ms.abs_diff(file.length_ms),
        )
    });
    fits.first().copied().ok_or(why)
}

/// The best file of a download for the song; else what is to be said about it.
pub fn choose<'a, 'f>(
    want: &'a SongWanted,
    files: &'f [SongFile],
    download: &str,
) -> Result<(&'f SongFile, &'a SongSlot), NotIt> {
    let mut best: Option<(&SongFile, &SongSlot)> = None;
    let mut why = NotIt::Other;
    for f in files {
        match place(want, f, download) {
            Ok(s) => {
                if best.is_none_or(|(b, _)| f.weight > b.weight) {
                    best = Some((f, s));
                }
            }
            Err(e) => why = why.max(e),
        }
    }
    best.ok_or(why)
}

/// Which songs of an edition are the one the single is named after. An edition of one song is that song.
pub fn is_title_song(song: &str, single: &str, songs: u32) -> bool {
    match same_title(song, single) {
        Ok(()) => true,
        // `Song A / Song B`: which of them was meant nobody knows.
        Err(_) => songs == 1 && !single.contains('/') && names(song, single),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(release: i64, songs: u32, length_ms: u64) -> SongSlot {
        SongSlot {
            release,
            track: release * 10,
            title: "7 rings".into(),
            length_ms,
            recording: None,
            songs,
            chosen: release == 1,
            there: false,
            begun: false,
        }
    }
    fn want(title: &str) -> SongWanted {
        SongWanted {
            artist: 10,
            album: 375,
            title: title.into(),
            artist_name: "Ariana Grande".into(),
            slots: vec![slot(1, 2, 178_000), slot(2, 1, 178_600)],
        }
    }
    fn file(title: &str, artist: &str, album: &str) -> SongFile {
        SongFile {
            path: format!("/downloads/x/10 {title}.mp3"),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            length_ms: 178_626,
            ..SongFile::default()
        }
    }
    const NAME: &str = "Ariana_Grande-7_Rings-WEB-2019-GRP";

    #[test]
    fn the_album_in_the_tags_says_nothing_against_a_song() {
        let w = want("7 rings");
        for album in ["thank u, next", "7 rings", "", "thank u, next (Deluxe)"] {
            let got = place(&w, &file("7 rings", "Ariana Grande", album), NAME);
            assert_eq!(got.map(|s| s.release), Ok(2), "{album}");
        }
        for title in [
            "7 Rings",
            "7 rings (Explicit)",
            "7 rings (feat. Somebody Else)",
            "7 rings ft. Somebody",
            "7 rings - 2021 Remaster",
            "7 rings [Album Version]",
        ] {
            let f = file(title, "Ariana Grande", "thank u, next");
            assert!(place(&w, &f, NAME).is_ok(), "{title}");
        }
        let guest = file("7 rings", "Ariana Grande & Somebody", "x");
        assert!(place(&w, &guest, NAME).is_ok());
    }

    #[test]
    fn a_sampler_needs_the_artist_somewhere() {
        let w = want("7 rings");
        let mut f = file("7 rings", "Various Artists", "Now 102");
        assert!(place(&w, &f, NAME).is_ok(), "the download names her");
        assert_eq!(place(&w, &f, "Now 102"), Err(NotIt::Unsure));
        f.path = "/downloads/now/03 - Ariana Grande - 7 rings.mp3".into();
        assert!(place(&w, &f, "Now 102").is_ok(), "the file names her");
        f.artist = "Kidz Bop Kids".into();
        assert_eq!(
            place(&w, &f, NAME),
            Err(NotIt::Other),
            "somebody else sings"
        );
    }

    #[test]
    fn another_version_is_another_song() {
        let w = want("7 rings");
        for (title, album) in [
            ("7 rings (Live)", "k bye for now"),
            ("7 rings", "k bye for now (swt live)"),
            ("7 rings (remix)", "thank u, next"),
            ("7 rings", "Karaoke Hits 2019"),
            ("7 rings (Instrumental)", "7 rings"),
            ("7 rings (somebody's something)", "7 rings"),
            ("7 rings (sped up)", "7 rings"),
        ] {
            let f = file(title, "Ariana Grande", album);
            assert_eq!(place(&w, &f, NAME), Err(NotIt::Version), "{title} {album}");
        }
        let f = file("7 rings", "Ariana Grande", "x");
        assert_eq!(
            place(&w, &f, "Ariana Grande - 7 rings (Live at the BBC)"),
            Err(NotIt::Version)
        );
        // Whoever asks for the remix gets it, and not the original.
        let r = want("7 rings (remix)");
        assert!(place(&r, &file("7 rings (Remix)", "Ariana Grande", "x"), NAME).is_ok());
        assert_eq!(place(&r, &f, NAME), Err(NotIt::Version));
        // A word of the title or the artist is no version.
        let mut l = want("Live and Learn");
        assert!(place(&l, &file("Live And Learn", "Ariana Grande", "x"), NAME).is_ok());
        l.artist_name = "Live".into();
        assert!(place(&l, &file("Live and Learn", "Live", "x"), "Live - x").is_ok());
    }

    #[test]
    fn the_length_and_the_title_have_to_be_right() {
        let w = want("7 rings");
        let mut f = file("7 rings", "Ariana Grande", "x");
        for (ms, ok) in [
            (178_000, Ok(())),
            (186_000, Ok(())),
            (190_000, Err(NotIt::Length)),
            (30_000, Err(NotIt::Length)),
            (0, Err(NotIt::Unsure)),
        ] {
            f.length_ms = ms;
            assert_eq!(place(&w, &f, NAME).map(|_| ()), ok, "{ms}");
        }
        assert_eq!(
            place(&w, &file("needy", "Ariana Grande", "x"), NAME),
            Err(NotIt::Other)
        );
        assert_eq!(
            place(&w, &file("", "Ariana Grande", "x"), NAME),
            Err(NotIt::Unsure)
        );
        let mut blind = want("7 rings");
        blind.slots.iter_mut().for_each(|s| s.length_ms = 0);
        let f = file("7 rings", "Ariana Grande", "x");
        assert_eq!(place(&blind, &f, NAME), Err(NotIt::Unsure));
    }

    #[test]
    fn of_many_files_the_best_that_fits() {
        let w = want("7 rings");
        let mut good = file("7 rings", "Ariana Grande", "x");
        good.weight = 9;
        let l = [
            file("needy", "Ariana Grande", "x"),
            file("7 rings", "Ariana Grande", "x"),
            good.clone(),
            file("7 rings (remix)", "Ariana Grande", "x"),
        ];
        assert_eq!(choose(&w, &l, NAME).map(|(f, _)| f.weight), Ok(9));
        assert_eq!(choose(&w, &l[3..], NAME).map(|_| ()), Err(NotIt::Version));
        assert_eq!(choose(&w, &l[..1], NAME).map(|_| ()), Err(NotIt::Other));
        assert_eq!(choose(&w, &[], NAME).map(|_| ()), Err(NotIt::Other));
    }

    #[test]
    fn an_edition_with_files_goes_on() {
        let mut w = want("7 rings");
        w.slots[0].begun = true;
        let got = place(&w, &file("7 rings", "Ariana Grande", "x"), NAME);
        assert_eq!(got.map(|s| s.release), Ok(1));
    }

    #[test]
    fn what_is_there_already_is_known() {
        let w = want("7 rings");
        let held = |title: &str, album: &str, ms| {
            let mut f = file(title, "Ariana Grande", album);
            f.length_ms = ms;
            place(&w, &f, "").is_ok()
        };
        assert!(held("7 Rings", "thank u, next", 179_000));
        assert!(!held("7 rings (remix)", "thank u, next", 178_000));
        assert!(!held("7 rings", "Live in London", 178_000));
        assert!(!held("7 rings", "thank u, next", 240_000));
    }

    #[test]
    fn a_mix_that_is_the_original_is_the_song() {
        let w = want("7 rings");
        for title in [
            "7 rings (Original Mix)",
            "7 rings (Radio Mix)",
            "7 rings (Album Mix)",
            "7 rings - Single Mix",
            "7 rings (feat. Somebody) [Original Mix]",
        ] {
            let mut f = file(title, "Ariana Grande", title);
            let name = "Ariana_Grande-7_Rings_(Original_Mix)-WEB-2019-GRP";
            assert!(place(&w, &f, name).is_ok(), "{title}");
            assert!(!is_other_version(&w, &f), "{title}");
            assert!(is_title_song(title, "7 rings", 3), "{title}");
            f.length_ms = 320_000;
            assert_eq!(place(&w, &f, name), Err(NotIt::Length), "{title}");
            let asked = want(title);
            let plain = file("7 rings", "Ariana Grande", "thank u, next");
            assert!(place(&asked, &plain, NAME).is_ok(), "{title}");
            let club = "Ariana Grande - 7 rings (Club Mix)";
            assert_eq!(place(&asked, &plain, club), Err(NotIt::Version), "{title}");
        }
    }

    #[test]
    fn a_mix_of_somebody_is_another_version() {
        let w = want("7 rings");
        let plain = file("7 rings", "Ariana Grande", "x");
        for mix in [
            "Mix",
            "Club Mix",
            "Extended Mix",
            "Somebody Remix",
            "Somebody's Mix",
            "Somebody's Original Mix",
            "Club Radio Mix",
            "Extended Original Mix",
        ] {
            let title = format!("7 rings ({mix})");
            let f = file(&title, "Ariana Grande", "x");
            assert_eq!(place(&w, &f, NAME), Err(NotIt::Version), "{mix}");
            assert!(is_other_version(&w, &f), "{mix}");
            assert!(!is_title_song(&title, "7 rings", 2), "{mix}");
            // Only the name of the download tells.
            let name = format!("Ariana Grande - {title}");
            assert_eq!(place(&w, &plain, &name), Err(NotIt::Version), "{mix}");
            // Asked for by its name it comes, and nothing else does.
            let asked = want(&title);
            assert!(place(&asked, &f, NAME).is_ok(), "{mix}");
            assert_eq!(place(&asked, &plain, NAME), Err(NotIt::Version), "{mix}");
        }
    }

    #[test]
    fn a_word_of_the_title_says_nothing_about_other_places() {
        let w = want("Live Forever");
        let f = |album: &str| file("Live Forever", "Ariana Grande", album);
        for album in ["Definitely Maybe", "Live Forever", "Live Forever (Single)"] {
            assert!(place(&w, &f(album), NAME).is_ok(), "{album}");
            assert!(!is_other_version(&w, &f(album)), "{album}");
        }
        for album in ["Live at Knebworth", "Live Forever (Live)"] {
            assert_eq!(place(&w, &f(album), NAME), Err(NotIt::Version), "{album}");
            assert!(is_other_version(&w, &f(album)), "{album}");
        }
        let mut live = f("Definitely Maybe");
        live.path = "/downloads/x/10 Live Forever (Live).mp3".into();
        assert_eq!(place(&w, &live, NAME), Err(NotIt::Version));
        for (name, ok) in [
            ("Ariana_Grande-Live_Forever-WEB-1994-GRP", true),
            ("Ariana Grande - Live at Knebworth", false),
            ("Ariana Grande - Live Forever (Live)", false),
        ] {
            let got = place(&w, &f("x"), name);
            assert_eq!(got.is_ok(), ok, "{name}");
        }
    }

    #[test]
    fn the_name_of_the_artist_says_nothing_about_other_places() {
        let mut w = want("I Alone");
        w.artist_name = "Live".into();
        for (album, name, ok) in [
            ("Throwing Copper", "Live-Throwing_Copper-CD-1994-GRP", true),
            ("Live", "Live - I Alone", true),
            ("Live at the BBC", "Live - I Alone", false),
            ("x", "Live - Live at the BBC", false),
        ] {
            let got = place(&w, &file("I Alone", "Live", album), name);
            assert_eq!(got.is_ok(), ok, "{album} {name}");
        }
    }

    #[test]
    fn the_name_of_a_band_behind_the_song_is_the_version() {
        let song = |title: &str, artist: &str| {
            let mut w = want(title);
            w.artist_name = artist.into();
            w
        };
        let live = song("I Alone", "Live");
        for (name, ok) in [
            ("Live - I Alone", true),
            ("01 - Live - I Alone", true),
            ("[1994] Live - I Alone", true),
            ("Live-I_Alone-CD-1994-GRP", true),
            ("Live", true),
            ("I Alone (Live)", false),
            ("I Alone - Live", false),
            ("I Alone Live", false),
            ("(Live) I Alone", false),
            ("Live - I Alone (Live)", false),
            ("Live - I Alone Live", false),
            ("Live-I_Alone-Live-CD-1994-GRP", false),
        ] {
            let f = file("I Alone", "Live", "Throwing Copper");
            assert_eq!(place(&live, &f, name).is_ok(), ok, "download {name}");
            let of = file("I Alone", "Live", name);
            assert_eq!(is_other_version(&live, &of), !ok, "album {name}");
            let mut at = f.clone();
            at.path = format!("/downloads/x/{name}.mp3");
            assert_eq!(is_other_version(&live, &at), !ok, "file {name}");
        }
        for (title, artist, name, ok) in [
            ("Wings", "Little Mix", "Little Mix - Wings", true),
            ("Wings", "Little Mix", "Wings - Little Mix", true),
            ("Wings", "Little Mix", "Little Mix - Wings (Live)", false),
            ("Live Forever", "Oasis", "Oasis - Live Forever", true),
            ("Karaoke", "Drake", "Drake - Karaoke", true),
            ("Karaoke", "Drake", "Drake - Karaoke (Karaoke)", false),
            ("Live", "Live", "Live - Live", true),
        ] {
            let w = song(title, artist);
            let got = place(&w, &file(title, artist, "x"), name);
            assert_eq!(got.is_ok(), ok, "{name}");
        }
    }

    #[test]
    fn a_live_version_that_was_asked_for_comes_from_a_live_album() {
        let w = want("7 rings (Live)");
        let f = |album: &str| file("7 rings (Live)", "Ariana Grande", album);
        assert!(place(&w, &f("Live at Wembley"), "Ariana Grande - Live at Wembley").is_ok());
        assert_eq!(place(&w, &f("Karaoke Hits"), NAME), Err(NotIt::Version));
    }

    #[test]
    fn the_song_a_single_is_named_after() {
        assert!(is_title_song("7 rings", "7 Rings", 3));
        assert!(!is_title_song("7 rings (instrumental)", "7 rings", 2));
        assert!(is_title_song(
            "thank u, next (explicit)",
            "thank u, next",
            2
        ));
        assert!(!is_title_song("A", "A / B", 1));
    }
}
