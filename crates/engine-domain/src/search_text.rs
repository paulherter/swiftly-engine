// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What somebody means with the words they type into the search. Pure: the store reads the titles
//! that share a word ([`TitleScope`]), this says which of them fit and how well.

use crate::enums::ItemKind;
use crate::model::fold_name;
use swiftly_proto::Id;

/// Which titles the store reads. It may read too many, never too few, except for
/// [`TitleScope::ALL_MOST`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TitleScope {
    /// One of these stands somewhere in the title, the original title or the artist tag. Each has
    /// at least three characters; case and accents do not count.
    Words(Vec<String>),
    /// The title or the sort title begins with this ([`fold_name`]); a person's name has a word
    /// that does.
    Start(String),
    /// Every title, at most [`TitleScope::ALL_MOST`] of a kind.
    All,
}

impl TitleScope {
    /// A misspelled word shares nothing with the index, so each title is compared. In a collection
    /// larger than this only the titles of a kind that were added last are.
    pub const ALL_MOST: usize = 50_000;
}

/// What the store knows about a title that a search reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleRow {
    pub id: Id,
    pub kind: ItemKind,
    pub title: String,
    pub original_title: Option<String>,
    pub sort_title: String,
    pub year: Option<i32>,
    /// The artist tag of a song when it says more than the album artist.
    pub artist: Option<String>,
    /// Titles of what it lies in: the season and the series, the album and its artist.
    pub above: Vec<String>,
}

/// A person's name, for the search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonName {
    pub id: Id,
    pub name: String,
    pub tmdb_id: Option<i64>,
}

const ARTICLES: &[&str] = &[
    "the", "a", "an", "der", "die", "das", "den", "dem", "des", "ein", "eine", "le", "la", "les",
    "el", "los", "las", "il", "lo",
];
/// Words that may be missing on either side.
const JOINING: &[&str] = &["and", "und", "et", "y"];
/// Closeness: the tier counts, inside it the shorter title.
const TIER: u32 = 2_000;
/// Found by its original title only.
const ORIGINAL: u32 = 1_000;
const LONGEST: usize = 900;

/// Lower case, no accents, `&` as a word, apostrophes gone, everything else between words a space.
pub(crate) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in fold_name(text).chars() {
        match c {
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            'ø' => out.push('o'),
            'ł' => out.push('l'),
            'đ' | 'ð' => out.push('d'),
            '\'' | '’' | '‘' | '`' | '´' | 'ʼ' => {}
            '&' | '+' => out.push_str(" and "),
            c if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "schoen" and "schön" are one word: both become "schon".
pub(crate) fn umlauts(text: &str) -> String {
    text.replace("ae", "a")
        .replace("oe", "o")
        .replace("ue", "u")
}

/// A text ready to be compared.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Words {
    line: String,
    /// Without the article it begins with.
    bare: String,
    /// Without spaces.
    tight: String,
}

impl Words {
    fn of(line: String) -> Self {
        let bare = match line.split_once(' ') {
            Some((first, rest)) if ARTICLES.contains(&first) => rest.to_owned(),
            _ => line.clone(),
        };
        let tight = line.replace(' ', "");
        Words { line, bare, tight }
    }

    fn iter(&self) -> impl Iterator<Item = &str> {
        self.line.split(' ').filter(|w| !w.is_empty())
    }

    /// The words that have to be found: all of them when there are no others.
    fn telling(&self) -> Vec<&str> {
        let some: Vec<&str> = self
            .iter()
            .filter(|w| !ARTICLES.contains(w) && !JOINING.contains(w))
            .collect();
        if some.is_empty() {
            self.iter().collect()
        } else {
            some
        }
    }

    /// How close the title `t` is to these words, 0 = the same; `None`: it is not meant.
    fn tier(&self, t: &Words) -> Option<u32> {
        if self.line.is_empty() || t.line.is_empty() {
            return None;
        }
        let begins = |t: &str, q: &str| t.strip_prefix(q).map(|rest| rest.starts_with(' '));
        if t.line == self.line {
            return Some(0);
        }
        if t.bare == self.bare || t.tight == self.tight {
            return Some(1);
        }
        match (begins(&t.line, &self.line), begins(&t.bare, &self.bare)) {
            (Some(true), _) | (_, Some(true)) => return Some(2),
            (Some(false), _) | (_, Some(false)) => return Some(3),
            (None, None) => {}
        }
        if t.line.contains(&format!(" {}", self.line)) {
            return Some(4);
        }
        let telling = self.telling();
        if telling.iter().all(|q| t.iter().any(|w| w.starts_with(q))) {
            return Some(5);
        }
        (t.line.contains(&self.line) || telling.iter().all(|q| t.line.contains(q))).then_some(6)
    }

    fn len(&self) -> u32 {
        u32::try_from(self.line.chars().count().min(LONGEST)).unwrap_or(0)
    }
}

/// How many letters may be wrong in a word of this length. A number is right or another one.
pub(crate) fn slips(word: &str) -> u32 {
    if word.chars().any(|c| c.is_ascii_digit()) {
        return 0;
    }
    match word.chars().count() {
        0..=3 => 0,
        4..=7 => 1,
        _ => 2,
    }
}

/// Wrong, missing, spare and swapped letters between the typed word and `word`. From five letters
/// on `word` may go on after them: somebody is still typing. `None`: more than `most`.
pub(crate) fn edits(typed: &str, word: &str, most: u32) -> Option<u32> {
    let (a, b): (Vec<char>, Vec<char>) = (typed.chars().collect(), word.chars().collect());
    let open = a.len() >= 5;
    let most_len = a.len() + most as usize;
    if b.len() + (most as usize) < a.len() || (!open && b.len() > most_len) {
        return None;
    }
    // What stands further on can only be the rest of the word.
    let b = &b[..b.len().min(most_len + 1)];
    let mut before: Vec<u32> = Vec::new();
    let mut last: Vec<u32> = (0..=b.len()).map(|n| n as u32).collect();
    for (i, x) in a.iter().enumerate() {
        let mut row = vec![i as u32 + 1];
        for (j, y) in b.iter().enumerate() {
            let mut n = (last[j] + u32::from(x != y))
                .min(last[j + 1] + 1)
                .min(row[j] + 1);
            if i > 0 && j > 0 && *x == b[j - 1] && a[i - 1] == *y {
                n = n.min(before[j - 1] + 1);
            }
            row.push(n);
        }
        before = std::mem::replace(&mut last, row);
    }
    let n = if open {
        last.iter().min().copied()
    } else {
        last.last().copied()
    };
    n.filter(|n| *n <= most)
}

/// A search, ready to be asked against many titles.
#[derive(Debug, Clone)]
pub struct TitleSearch {
    /// The text as typed, folded: for titles that are nothing but signs.
    raw: String,
    words: Words,
    /// The same with the umlauts of [`umlauts`].
    german: Words,
    /// The words before a year at the end, and that year.
    dated: Option<(Words, i32)>,
    terms: Vec<String>,
    /// The letters of each word that has to be found, and how many of them may be wrong.
    letters: Vec<(u32, u32)>,
}

/// The letters a to z of a text, without the `e` that [`umlauts`] takes away. `None`: the text has
/// signs that are more than they look like.
fn letters(text: &str) -> Option<u32> {
    text.is_ascii().then(|| {
        text.bytes().fold(0, |all, b| match b.to_ascii_lowercase() {
            b'e' => all,
            c @ b'a'..=b'z' => all | 1 << (c - b'a'),
            // `plain` writes them out.
            b'&' | b'+' => all | 1 | 1 << 13 | 1 << 3,
            _ => all,
        })
    })
}

impl TitleSearch {
    pub fn new(text: &str) -> Self {
        let text: String = text
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect::<String>()
            .trim()
            .to_owned();
        let line = plain(&text);
        let dated = line.rsplit_once(' ').and_then(|(rest, last)| {
            let year = last.parse::<i32>().ok()?;
            (last.len() == 4 && (1888..=2100).contains(&year))
                .then(|| (Words::of(rest.to_owned()), year))
        });
        let german = Words::of(umlauts(&line));
        let words = Words::of(line);
        let terms = terms(&text, dated.is_some());
        let letters = (german.telling().into_iter())
            // Nothing but articles: then another article is as good.
            .filter(|w| !ARTICLES.contains(w) && !JOINING.contains(w))
            .filter_map(|w| Some((letters(w)?, slips(w))))
            .collect();
        TitleSearch {
            raw: fold_name(&text),
            words,
            german,
            dated,
            terms,
            letters,
        }
    }

    /// What to read for [`TitleSearch::closeness`]. `typos`: also what is spelled differently.
    pub fn scope(&self, typos: bool) -> TitleScope {
        if typos {
            TitleScope::All
        } else if self.terms.is_empty() {
            TitleScope::Start(self.raw.clone())
        } else {
            TitleScope::Words(self.terms.clone())
        }
    }

    /// Whether looking for other spellings makes sense: two letters are not misspelled.
    pub fn may_be_misspelled(&self) -> bool {
        self.words.tight.chars().count() >= 4
    }

    /// More letters of a word are missing in all of `texts` than may be wrong. Cheap: a search for
    /// other spellings asks it of every title there is.
    fn lacks<'a>(&self, texts: impl Iterator<Item = &'a str>) -> bool {
        let mut there = 0;
        for text in texts {
            match letters(text) {
                Some(l) => there |= l,
                None => return false,
            }
        }
        (self.letters.iter()).any(|(word, slips)| (word & !there).count_ones() > *slips)
    }

    /// How well a title fits, the smaller the better; `None`: not at all.
    pub fn closeness(&self, t: &TitleRow, typos: bool) -> Option<u32> {
        let texts = std::iter::once(t.title.as_str())
            .chain(t.original_title.as_deref())
            .chain(t.artist.as_deref())
            .chain(t.above.iter().map(String::as_str));
        if typos && self.lacks(texts) {
            return None;
        }
        self.compared(t, typos)
    }

    fn compared(&self, t: &TitleRow, typos: bool) -> Option<u32> {
        if self.raw.is_empty() {
            return None;
        }
        let own = self.name(&t.title, false);
        let original = t
            .original_title
            .as_deref()
            .and_then(|o| self.name(o, false))
            .map(|n| n + ORIGINAL);
        let dated = self
            .dated
            .as_ref()
            .filter(|(_, year)| t.year == Some(*year))
            .and_then(|(words, _)| {
                let title = Words::of(plain(&t.title));
                // The year says which one of the same name.
                words.tier(&title).map(|n| n.max(1) * TIER + title.len())
            });
        [own, original, dated]
            .into_iter()
            .flatten()
            .min()
            .or_else(|| self.with_others(t, false))
            .or_else(|| {
                let sorted = fold_name(&t.sort_title);
                (!typos && self.terms.is_empty() && sorted.starts_with(&self.raw))
                    .then_some(6 * TIER)
            })
            .or_else(|| {
                typos
                    .then(|| {
                        self.name(&t.title, true)
                            .or_else(|| self.with_others(t, true))
                    })
                    .flatten()
            })
    }

    /// The same for something that has only a name: a person, a playlist.
    pub fn name(&self, name: &str, typos: bool) -> Option<u32> {
        if typos && self.lacks(std::iter::once(name)) {
            return None;
        }
        let line = plain(name);
        let german = Words::of(umlauts(&line));
        let title = Words::of(line);
        let exact = self.words.tier(&title).map(|n| n * TIER + title.len());
        let spelled = self
            .german
            .tier(&german)
            .map(|n| n * TIER + title.len() + 50);
        if let Some(n) = [exact, spelled].into_iter().flatten().min() {
            return Some(n);
        }
        // Nothing but signs ("$$$"), or a sign inside a word.
        if !self.raw.is_empty() && fold_name(name).contains(&self.raw) {
            return Some(6 * TIER + title.len());
        }
        if !typos {
            return None;
        }
        // "oceans" for "Ocean's", "spiderman 2" for "Spider-Man 2".
        if self.words.tight.chars().count() >= 5 && title.tight.contains(&self.words.tight) {
            return Some(6 * TIER + title.len());
        }
        let mut slipped = 0;
        for q in self.german.telling() {
            slipped += near(q, german.iter())?;
        }
        (slipped > 0).then(|| (8 + slipped) * TIER + title.len())
    }

    /// The words are spread over the title and what it belongs to: "radiohead creep". At least one
    /// has to be its own, or every song of an artist would come up with their name.
    fn with_others(&self, t: &TitleRow, typos: bool) -> Option<u32> {
        let own = umlauts(&plain(&t.title));
        let artist = umlauts(&plain(t.artist.as_deref().unwrap_or_default()));
        let above: Vec<String> = t.above.iter().map(|a| umlauts(&plain(a))).collect();
        let telling = self.german.telling();
        if telling.is_empty() {
            return None;
        }
        let mut slipped = 0;
        let mut mine = !artist.is_empty()
            && telling
                .iter()
                .all(|q| artist.split(' ').any(|w| w.starts_with(q)));
        for q in telling {
            let find = |line: &str| {
                if line.split(' ').any(|w| w.starts_with(q)) {
                    Some(0)
                } else if typos {
                    near(q, line.split(' '))
                } else {
                    None
                }
            };
            let here = find(&own);
            mine |= here.is_some();
            let there = std::iter::once(&artist)
                .chain(&above)
                .filter_map(|line| find(line))
                .min();
            slipped += [here, there].into_iter().flatten().min()?;
        }
        let tier = if slipped > 0 { 8 + slipped } else { 7 };
        mine.then(|| tier * TIER + u32::try_from(own.chars().count().min(LONGEST)).unwrap_or(0))
    }
}

/// The fewest slips between a typed word and one of `words`.
fn near<'a>(typed: &str, words: impl Iterator<Item = &'a str>) -> Option<u32> {
    let most = slips(typed);
    words
        .filter_map(|w| {
            if w.starts_with(typed) {
                Some(0)
            } else if most == 0 {
                None
            } else {
                edits(typed, w, most)
            }
        })
        .min()
}

/// The words of a search as they can stand in a title, for the index: it knows neither `ß` as `ss`
/// nor `ö` as `oe`.
fn terms(text: &str, dated: bool) -> Vec<String> {
    let lower = text.to_lowercase();
    let mut words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric() && !is_mark(c))
        .filter(|w| fold_name(w).chars().count() >= 3)
        .collect();
    // "the" and the year stand in too many titles; the other words are enough.
    let mut rare: Vec<&str> = words
        .iter()
        .copied()
        .filter(|w| !ARTICLES.contains(w) && !JOINING.contains(w))
        .collect();
    if dated && rare.len() > 1 {
        rare.pop();
    }
    if !rare.is_empty() {
        words = rare;
    }
    let mut out: Vec<String> = Vec::new();
    for w in words {
        let folded = fold_name(w);
        let written = fold_name(&w.replace('ä', "ae").replace('ö', "oe").replace('ü', "ue"));
        let letters = [
            folded.clone(),
            written,
            umlauts(&folded),
            folded.replace("ss", "ß"),
            folded.replace('ß', "ss"),
            umlauts(&folded).replace("ss", "ß"),
        ];
        for l in letters {
            if l.chars().count() >= 3 && !out.contains(&l) {
                out.push(l);
            }
        }
    }
    out
}

/// An accent typed as a sign of its own.
fn is_mark(c: char) -> bool {
    unicode_normalization::char::is_combining_mark(c)
}
