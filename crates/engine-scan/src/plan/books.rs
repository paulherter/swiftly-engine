//! Books and audiobooks (ARCHITECTURE.md 11.3, logic after Audiobookshelf's folder rules): a folder
//! is one book, loose files in the root are one book each, `CD1`/`Disc 2` folders merge into the
//! book above them, a multi-file audiobook is ONE item whose files carry part numbers. Keys:
//! `isbn:` > `asin:` > `name:book:{author}:{title}`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use engine_domain::book::{normalize_asin, normalize_isbn};
use engine_domain::{BookMeta, Confidence, ItemKind};

use super::{Builder, Leaf, LeafFile};
use crate::keys;
use crate::walk::{DirListing, WalkFile};

/// What a book name carries besides the title.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Name {
    pub title: String,
    pub year: Option<i32>,
    pub seq: Option<f64>,
    pub asin: Option<String>,
    pub narrator: Option<String>,
}

/// A number at the start (`12`, `2.5`) and what follows it.
fn take_number(s: &str) -> Option<(f64, &str)> {
    let end = s
        .char_indices()
        .take_while(|(_, c)| c.is_ascii_digit() || *c == '.')
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    let mut num = &s[..end];
    // A trailing dot belongs to the separator (`Vol. 2. Title`).
    if num.ends_with('.') {
        num = &num[..num.len() - 1];
    }
    if num.is_empty() || !num.chars().next()?.is_ascii_digit() {
        return None;
    }
    Some((num.parse().ok()?, &s[num.len()..]))
}

/// `" - "` style separator at the start; the rest after it.
fn take_sep(s: &str) -> Option<&str> {
    let t = s.trim_start();
    for sep in ["-", "\u{2013}", "\u{2014}", ":", "."] {
        if let Some(r) = t.strip_prefix(sep) {
            return Some(r.trim_start());
        }
    }
    None
}

/// Takes `[..]` and `{..}` groups out of a name; `[ASIN]` and `{Narrator}` are kept apart.
fn strip_groups(raw: &str) -> (String, Option<String>, Option<String>) {
    let (mut out, mut asin, mut narrator) = (String::new(), None, None);
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        let close = match c {
            '[' => ']',
            '{' => '}',
            _ => {
                out.push(c);
                continue;
            }
        };
        let mut inner = String::new();
        let mut closed = false;
        for d in chars.by_ref() {
            if d == close {
                closed = true;
                break;
            }
            inner.push(d);
        }
        if !closed {
            out.push(c);
            out.push_str(&inner);
        } else if c == '[' {
            asin = asin.or_else(|| normalize_asin(&inner));
        } else if !inner.trim().is_empty() {
            narrator = narrator.or(Some(inner.trim().to_owned()));
        }
        out.push(' ');
    }
    (out, asin, narrator)
}

/// The parts of a book folder or file name: `Vol. 2 - 2001 - Title {Narrator} [B0ASIN1234]`.
pub(crate) fn parse_name(raw: &str) -> Name {
    let (stripped, asin, narrator) = strip_groups(raw);
    let mut s = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    let (mut year, mut seq) = (None, None);
    // A trailing `(2001)`.
    if let Some(open) = s.rfind('(')
        && s.ends_with(')')
        && let Ok(y) = s[open + 1..s.len() - 1].trim().parse::<i32>()
        && (1000..=2100).contains(&y)
        && open > 0
    {
        year = Some(y);
        s.truncate(open);
        s = s.trim_end().to_owned();
    }
    for _ in 0..3 {
        let lower = s.to_lowercase();
        let mut took = false;
        for p in ["volume", "vol", "book", "bk", "part", "#"] {
            if let Some(r) = lower.strip_prefix(p) {
                let r = r.trim_start_matches(['.', ' ']);
                if let Some((n, rest)) = take_number(r)
                    && seq.is_none()
                    && let Some(after) = take_sep(rest).or(rest.trim().is_empty().then_some(""))
                {
                    // The consumed prefix is the same characters in both strings (ASCII word,
                    // digits, separators), but lower-casing can change the byte length of the
                    // rest (ß, İ), so count characters, not bytes.
                    let eaten = lower[..lower.len() - after.len()].chars().count();
                    let cut = s.char_indices().nth(eaten).map_or(s.len(), |(i, _)| i);
                    seq = Some(n);
                    s = s[cut..].trim().to_owned();
                    took = true;
                    break;
                }
            }
        }
        if took {
            continue;
        }
        if let Some((n, rest)) = take_number(&s)
            && let Some(after) = take_sep(rest)
            && !after.is_empty()
        {
            let digits = s.len() - rest.len();
            if digits == 4 && year.is_none() && (1000.0..=2100.0).contains(&n) {
                year = Some(n as i32);
            } else if digits <= 5 && seq.is_none() {
                seq = Some(n);
            } else {
                break;
            }
            let cut = s.len() - after.len();
            s = s[cut..].trim().to_owned();
            continue;
        }
        break;
    }
    let mut title = s.trim_matches([' ', '-', '_']).to_owned();
    if title.is_empty() {
        title = raw.trim().to_owned();
    }
    Name {
        title,
        year,
        seq,
        asin,
        narrator,
    }
}

/// `CD1`, `Disc 2`, `Disk_03`, `Part 3`, `Teil 2`: the number, when the folder is such a part.
pub(crate) fn cd_number(name: &str) -> Option<u32> {
    let l = name.trim().to_lowercase();
    for p in ["cd", "disc", "disk", "part", "teil", "side"] {
        if let Some(r) = l.strip_prefix(p) {
            let r = r.trim_start_matches([' ', '.', '_', '-']);
            if !r.is_empty() && r.len() <= 3 && r.chars().all(|c| c.is_ascii_digit()) {
                return r.parse().ok();
            }
        }
    }
    None
}

/// Case-blind comparison where digit runs count by value (`2 < 10`).
pub(crate) fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(p), Some(q)) if p.is_ascii_digit() && q.is_ascii_digit() => {
                let mut n = String::new();
                while let Some(c) = x.next_if(char::is_ascii_digit) {
                    n.push(c);
                }
                let mut m = String::new();
                while let Some(c) = y.next_if(char::is_ascii_digit) {
                    m.push(c);
                }
                let (n, m) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let o = n.len().cmp(&m.len()).then_with(|| n.cmp(m));
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            (Some(p), Some(q)) => {
                let o = p.to_lowercase().cmp(q.to_lowercase());
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

const EBOOK: [&str; 9] = [
    "epub", "pdf", "mobi", "azw", "azw3", "cbz", "cbr", "cb7", "cbt",
];

/// An e-book or comic file name.
pub(crate) fn is_book_ext(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, e)| EBOOK.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// The folder a listing's files belong to: a `CD1` style folder with audio is part of its parent.
pub(crate) fn group_dir(path: &Path, has_audio: bool) -> PathBuf {
    match (path.file_name(), path.parent()) {
        (Some(n), Some(p)) if has_audio && cd_number(&n.to_string_lossy()).is_some() => {
            p.to_path_buf()
        }
        _ => path.to_path_buf(),
    }
}

fn has_audio(l: &DirListing) -> bool {
    l.files
        .iter()
        .any(|f| f.kind == swiftly_naming::FileKind::Audio)
}

fn is_ebook(f: &WalkFile) -> bool {
    f.kind == swiftly_naming::FileKind::Other && is_book_ext(&f.name)
}

fn read_small(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let md = std::fs::symlink_metadata(path).ok()?;
    if !md.is_file() || md.len() > 2 * 1024 * 1024 {
        return None;
    }
    let mut buf = Vec::new();
    std::fs::File::open(path).ok()?.read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// What the sidecar files of a book say (never any address inside them is followed).
fn sidecar(dir: &Path, stem: Option<&str>) -> Option<engine_meta::opf::Sidecar> {
    if let Some(b) = read_small(&dir.join("metadata.json"))
        && let Some(s) = engine_meta::opf::parse_metadata_json(&b)
    {
        return Some(s);
    }
    let mut names: Vec<String> = stem.map(|s| format!("{s}.opf")).into_iter().collect();
    names.extend(["metadata.opf".to_owned(), "content.opf".to_owned()]);
    names
        .iter()
        .find_map(|n| read_small(&dir.join(n)).and_then(|b| engine_meta::opf::parse_opf(&b)))
}

struct Group {
    audio: Vec<(u32, PathBuf, WalkFile)>,
    ebooks: Vec<(PathBuf, WalkFile)>,
}

pub(super) fn plan(b: &mut Builder, listings: &[&DirListing]) {
    let mut groups: BTreeMap<PathBuf, Group> = BTreeMap::new();
    for l in listings {
        let audio = has_audio(l);
        let gd = group_dir(&l.path, audio);
        let cd = if gd == l.path {
            0
        } else {
            l.path
                .file_name()
                .and_then(|n| cd_number(&n.to_string_lossy()))
                .unwrap_or(0)
        };
        let g = groups.entry(gd).or_insert_with(|| Group {
            audio: Vec::new(),
            ebooks: Vec::new(),
        });
        for f in &l.files {
            if f.kind == swiftly_naming::FileKind::Audio {
                g.audio.push((cd, l.path.clone(), f.clone()));
            } else if is_ebook(f) {
                g.ebooks.push((l.path.clone(), f.clone()));
            }
        }
    }
    for (dir, mut g) in groups {
        let comps = below_root(&b.roots, &dir);
        if g.audio.is_empty() && g.ebooks.is_empty() {
            continue;
        }
        if comps.is_empty() {
            // Loose files in the root: one book each (an audio file, or an e-book).
            for (_, d, f) in g.audio {
                let n = f.name.clone();
                one(b, &dir, &[], Some(&n), vec![(d, f)], false);
            }
            for (d, f) in g.ebooks {
                let n = f.name.clone();
                one(b, &dir, &[], Some(&n), vec![(d, f)], false);
            }
            continue;
        }
        let parents = &comps[..comps.len() - 1];
        if !g.audio.is_empty() {
            g.audio.sort_by(|x, y| {
                x.0.cmp(&y.0)
                    .then_with(|| natural_cmp(&x.2.name, &y.2.name))
            });
            let mut files: Vec<(PathBuf, WalkFile)> =
                g.audio.into_iter().map(|(_, d, f)| (d, f)).collect();
            let audio_n = files.len();
            files.extend(g.ebooks);
            one(b, &dir, parents, None, files, audio_n > 1);
            continue;
        }
        // Only e-books: one stem = the folder is the book; several = each file is a book of the
        // folder's author or series.
        let mut stems: BTreeMap<String, Vec<(PathBuf, WalkFile)>> = BTreeMap::new();
        for (d, f) in g.ebooks {
            let stem = f.name.rsplit_once('.').map_or(f.name.as_str(), |(s, _)| s);
            stems.entry(keys::norm(stem)).or_default().push((d, f));
        }
        if stems.len() == 1 {
            let files = stems.into_values().next().unwrap_or_default();
            one(b, &dir, parents, None, files, false);
        } else {
            for (_, files) in stems {
                let name = files[0].1.name.clone();
                one(b, &dir, &comps, Some(&name), files, false);
            }
        }
    }
}

fn below_root(roots: &[PathBuf], dir: &Path) -> Vec<String> {
    roots
        .iter()
        .filter(|r| dir.starts_with(r))
        .max_by_key(|r| r.as_os_str().len())
        .and_then(|r| dir.strip_prefix(r).ok())
        .map(|rest| {
            rest.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Author, series and the parsed name of a book from the folders above it and its own name:
/// `Author/Series/Title`. A root file `Author - Title` names its author itself.
fn identify(parents: &[String], raw: &str) -> (Name, Option<String>, Option<String>) {
    let mut name = parse_name(raw);
    let mut author = parents.first().cloned();
    let series = parents.get(1).cloned();
    if author.is_none()
        && name.seq.is_none()
        && let Some((a, t)) = name.title.split_once(" - ")
        && !a.trim().is_empty()
        && !t.trim().is_empty()
    {
        author = Some(a.trim().to_owned());
        name.title = t.trim().to_owned();
    }
    (name, author, series)
}

/// `isbn:` > `asin:` > `name:book:{author}:{title}`.
fn content_key(meta: &BookMeta, title: &str) -> String {
    if let Some(i) = &meta.isbn {
        format!("isbn:{i}")
    } else if let Some(a) = &meta.asin {
        format!("asin:{a}")
    } else {
        let na = keys::norm(meta.author.as_deref().unwrap_or(""));
        format!("name:book:{na}:{}", keys::norm(title))
    }
}

/// Makes one item. `file_name`: the book is named after this file (loose or one of many in a
/// folder), else after the folder `dir`. `parents`: the folders above (author, series).
fn one(
    b: &mut Builder,
    dir: &Path,
    parents: &[String],
    file_name: Option<&str>,
    files: Vec<(PathBuf, WalkFile)>,
    parts: bool,
) {
    let raw = match file_name {
        Some(n) => n.rsplit_once('.').map_or(n, |(s, _)| s).to_owned(),
        None => dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };
    let (name, author, mut series) = identify(parents, &raw);
    let stem = file_name.map(|n| n.rsplit_once('.').map_or(n, |(s, _)| s));
    let side = sidecar(dir, stem);
    let mut meta = BookMeta {
        author: author.clone(),
        narrator: name.narrator.clone(),
        series: series.take(),
        series_no: name.seq,
        asin: name.asin.clone(),
        ..BookMeta::default()
    };
    let mut title = name.title.clone();
    let mut year = name.year;
    let mut sure = false;
    if let Some(s) = side {
        sure = true;
        if let Some(t) = s.title.filter(|t| !t.trim().is_empty()) {
            title = t.trim().to_owned();
        }
        year = s.year.or(year);
        let m = s.meta;
        meta.author = m.author.or(meta.author);
        meta.narrator = m.narrator.or(meta.narrator);
        meta.series = m.series.or(meta.series);
        meta.series_no = m.series_no.or(meta.series_no);
        meta.isbn = m.isbn.and_then(|i| normalize_isbn(&i));
        meta.asin = m.asin.and_then(|a| normalize_asin(&a)).or(meta.asin);
        meta.language = m.language;
        meta.publisher = m.publisher;
    }
    let na = keys::norm(meta.author.as_deref().unwrap_or(""));
    let nt = keys::norm(&title);
    let logical = format!("book:{na}:{nt}");
    let legacy = keys::legacy_of(&logical, || {
        format!(
            "book:{}:{}",
            keys::norm(meta.author.as_deref().unwrap_or("")),
            keys::norm(&title)
        )
    });
    let content = content_key(&meta, &title);
    let is_audio = files
        .iter()
        .any(|(_, f)| f.kind == swiftly_naming::FileKind::Audio);
    let n_audio = files
        .iter()
        .filter(|(_, f)| f.kind == swiftly_naming::FileKind::Audio)
        .count();
    let mut part = 0;
    let lfs: Vec<LeafFile> = files
        .into_iter()
        .map(|(d, f)| {
            let numbered = parts && n_audio > 1 && f.kind == swiftly_naming::FileKind::Audio;
            if numbered {
                part += 1;
            }
            LeafFile {
                dir: d,
                file: f,
                part_no: numbered.then_some(part),
                version_label: None,
            }
        })
        .collect();
    b.leaf(
        format!("{content}|{}", dir.display()),
        Leaf {
            kind: if is_audio {
                ItemKind::AudioBook
            } else {
                ItemKind::Book
            },
            parent: None,
            logical,
            legacy,
            content,
            title,
            year,
            numbers: None,
            confidence: if sure || meta.author.is_some() {
                Confidence::Strict
            } else {
                Confidence::Optimistic
            },
            provider_ids: Vec::new(),
            files: lfs,
            book: Some(meta),
            has_lyrics: false,
            cue: None,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(raw: &str) -> (String, Option<i32>, Option<f64>) {
        let n = parse_name(raw);
        (n.title, n.year, n.seq)
    }

    #[test]
    fn lower_casing_that_changes_the_byte_length_does_not_cut_inside_a_character() {
        assert_eq!(t("Vol 1 - Über ẞ"), ("Über ẞ".into(), None, Some(1.0)));
        let many = "İ".repeat(40);
        assert_eq!(
            t(&format!("Vol 2 - {many}")),
            (many.clone(), None, Some(2.0))
        );
    }

    #[test]
    fn names_carry_series_year_asin_narrator() {
        assert_eq!(t("Dune"), ("Dune".into(), None, None));
        assert_eq!(
            t("Vol. 2 - Children of Dune"),
            ("Children of Dune".into(), None, Some(2.0))
        );
        assert_eq!(
            t("Book 3 - The Title"),
            ("The Title".into(), None, Some(3.0))
        );
        assert_eq!(
            t("2001 - A Space Odyssey"),
            ("A Space Odyssey".into(), Some(2001), None)
        );
        assert_eq!(
            t("Vol. 1 - 1999 - First"),
            ("First".into(), Some(1999), Some(1.0))
        );
        assert_eq!(t("1 - Pilot"), ("Pilot".into(), None, Some(1.0)));
        assert_eq!(
            t("Neuromancer (1984)"),
            ("Neuromancer".into(), Some(1984), None)
        );
        assert_eq!(t("#2.5 - Between"), ("Between".into(), None, Some(2.5)));
        assert_eq!(t("1984"), ("1984".into(), None, None));
        let n = parse_name("Title {Rob Inglis} [B08G9PRS1K]");
        assert_eq!(n.title, "Title");
        assert_eq!(n.narrator.as_deref(), Some("Rob Inglis"));
        assert_eq!(n.asin.as_deref(), Some("B08G9PRS1K"));
        assert_eq!(parse_name("Title [FLAC]").asin, None);
    }

    #[test]
    fn cd_folders_and_natural_order() {
        assert_eq!(cd_number("CD1"), Some(1));
        assert_eq!(cd_number("Disc 2"), Some(2));
        assert_eq!(cd_number("disk_03"), Some(3));
        assert_eq!(cd_number("Part 3"), Some(3));
        assert_eq!(cd_number("Discworld"), None);
        let mut v = ["track10.mp3", "Track2.mp3", "track1.mp3"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["track1.mp3", "Track2.mp3", "track10.mp3"]);
    }

    /// (folders above, folder or file stem) -> (author, series, title, series number, key).
    type Case = (
        &'static str,
        &'static str,
        Option<&'static str>,
        Option<&'static str>,
        &'static str,
        Option<f64>,
        &'static str,
    );

    #[test]
    fn golden_folder_and_file_names() {
        let cases: &[Case] = &[
            // Author/Title
            (
                "Frank Herbert",
                "Dune",
                Some("Frank Herbert"),
                None,
                "Dune",
                None,
                "name:book:frank herbert:dune",
            ),
            (
                "Andy Weir",
                "The Martian",
                Some("Andy Weir"),
                None,
                "The Martian",
                None,
                "name:book:andy weir:the martian",
            ),
            (
                "Andy Weir",
                "Project Hail Mary",
                Some("Andy Weir"),
                None,
                "Project Hail Mary",
                None,
                "name:book:andy weir:project hail mary",
            ),
            (
                "Douglas Adams",
                "The Hitchhiker's Guide to the Galaxy",
                Some("Douglas Adams"),
                None,
                "The Hitchhiker's Guide to the Galaxy",
                None,
                "name:book:douglas adams:the hitchhiker s guide to the galaxy",
            ),
            (
                "Terry Pratchett",
                "Mort",
                Some("Terry Pratchett"),
                None,
                "Mort",
                None,
                "name:book:terry pratchett:mort",
            ),
            (
                "Stephen King",
                "11_22_63",
                Some("Stephen King"),
                None,
                "11_22_63",
                None,
                "name:book:stephen king:11 22 63",
            ),
            (
                "George Orwell",
                "1984",
                Some("George Orwell"),
                None,
                "1984",
                None,
                "name:book:george orwell:1984",
            ),
            (
                "Ray Bradbury",
                "Fahrenheit 451",
                Some("Ray Bradbury"),
                None,
                "Fahrenheit 451",
                None,
                "name:book:ray bradbury:fahrenheit 451",
            ),
            (
                "Michael Ende",
                "Die unendliche Geschichte",
                Some("Michael Ende"),
                None,
                "Die unendliche Geschichte",
                None,
                "name:book:michael ende:die unendliche geschichte",
            ),
            (
                "Astrid Lindgren",
                "Pippi Langstrumpf",
                Some("Astrid Lindgren"),
                None,
                "Pippi Langstrumpf",
                None,
                "name:book:astrid lindgren:pippi langstrumpf",
            ),
            (
                "J. K. Rowling",
                "Harry Potter and the Philosopher's Stone",
                Some("J. K. Rowling"),
                None,
                "Harry Potter and the Philosopher's Stone",
                None,
                "name:book:j k rowling:harry potter and the philosopher s stone",
            ),
            (
                "Haruki Murakami",
                "Kafka on the Shore",
                Some("Haruki Murakami"),
                None,
                "Kafka on the Shore",
                None,
                "name:book:haruki murakami:kafka on the shore",
            ),
            // Author/Series/Title with a volume number
            (
                "Frank Herbert/Dune",
                "Vol. 2 - Dune Messiah",
                Some("Frank Herbert"),
                Some("Dune"),
                "Dune Messiah",
                Some(2.0),
                "name:book:frank herbert:dune messiah",
            ),
            (
                "Frank Herbert/Dune",
                "Vol. 3 - Children of Dune",
                Some("Frank Herbert"),
                Some("Dune"),
                "Children of Dune",
                Some(3.0),
                "name:book:frank herbert:children of dune",
            ),
            (
                "Frank Herbert/Dune",
                "Volume 4 - God Emperor of Dune",
                Some("Frank Herbert"),
                Some("Dune"),
                "God Emperor of Dune",
                Some(4.0),
                "name:book:frank herbert:god emperor of dune",
            ),
            (
                "Terry Pratchett/Discworld",
                "Book 1 - The Colour of Magic",
                Some("Terry Pratchett"),
                Some("Discworld"),
                "The Colour of Magic",
                Some(1.0),
                "name:book:terry pratchett:the colour of magic",
            ),
            (
                "Terry Pratchett/Discworld",
                "Book 2 - The Light Fantastic",
                Some("Terry Pratchett"),
                Some("Discworld"),
                "The Light Fantastic",
                Some(2.0),
                "name:book:terry pratchett:the light fantastic",
            ),
            (
                "Terry Pratchett/Discworld",
                "#3 - Equal Rites",
                Some("Terry Pratchett"),
                Some("Discworld"),
                "Equal Rites",
                Some(3.0),
                "name:book:terry pratchett:equal rites",
            ),
            (
                "Terry Pratchett/Discworld",
                "12 - Small Gods",
                Some("Terry Pratchett"),
                Some("Discworld"),
                "Small Gods",
                Some(12.0),
                "name:book:terry pratchett:small gods",
            ),
            (
                "Brandon Sanderson/Stormlight Archive",
                "01 - The Way of Kings",
                Some("Brandon Sanderson"),
                Some("Stormlight Archive"),
                "The Way of Kings",
                Some(1.0),
                "name:book:brandon sanderson:the way of kings",
            ),
            (
                "Brandon Sanderson/Stormlight Archive",
                "02 - Words of Radiance",
                Some("Brandon Sanderson"),
                Some("Stormlight Archive"),
                "Words of Radiance",
                Some(2.0),
                "name:book:brandon sanderson:words of radiance",
            ),
            (
                "Brandon Sanderson/Mistborn",
                "Book 0.5 - Secret History",
                Some("Brandon Sanderson"),
                Some("Mistborn"),
                "Secret History",
                Some(0.5),
                "name:book:brandon sanderson:secret history",
            ),
            (
                "Andrzej Sapkowski/The Witcher",
                "Part 1 - The Last Wish",
                Some("Andrzej Sapkowski"),
                Some("The Witcher"),
                "The Last Wish",
                Some(1.0),
                "name:book:andrzej sapkowski:the last wish",
            ),
            (
                "Patrick Rothfuss/Kingkiller Chronicle",
                "Bk 1 - The Name of the Wind",
                Some("Patrick Rothfuss"),
                Some("Kingkiller Chronicle"),
                "The Name of the Wind",
                Some(1.0),
                "name:book:patrick rothfuss:the name of the wind",
            ),
            (
                "Suzanne Collins/The Hunger Games",
                "1. The Hunger Games",
                Some("Suzanne Collins"),
                Some("The Hunger Games"),
                "The Hunger Games",
                Some(1.0),
                "name:book:suzanne collins:the hunger games",
            ),
            (
                "Joe Abercrombie/The First Law",
                "Vol 1: The Blade Itself",
                Some("Joe Abercrombie"),
                Some("The First Law"),
                "The Blade Itself",
                Some(1.0),
                "name:book:joe abercrombie:the blade itself",
            ),
            (
                "Dennis E. Taylor/Bobiverse",
                "Vol. 1 - We Are Legion (We Are Bob)",
                Some("Dennis E. Taylor"),
                Some("Bobiverse"),
                "We Are Legion (We Are Bob)",
                Some(1.0),
                "name:book:dennis e taylor:we are legion we are bob",
            ),
            // Year prefix or suffix
            (
                "Arthur C. Clarke",
                "2001 - A Space Odyssey",
                Some("Arthur C. Clarke"),
                None,
                "A Space Odyssey",
                None,
                "name:book:arthur c clarke:a space odyssey",
            ),
            (
                "Arthur C. Clarke",
                "2010 - Odyssey Two",
                Some("Arthur C. Clarke"),
                None,
                "Odyssey Two",
                None,
                "name:book:arthur c clarke:odyssey two",
            ),
            (
                "William Gibson",
                "Neuromancer (1984)",
                Some("William Gibson"),
                None,
                "Neuromancer",
                None,
                "name:book:william gibson:neuromancer",
            ),
            (
                "Neal Stephenson",
                "Snow Crash (1992)",
                Some("Neal Stephenson"),
                None,
                "Snow Crash",
                None,
                "name:book:neal stephenson:snow crash",
            ),
            (
                "Isaac Asimov/Foundation",
                "1951 - Foundation",
                Some("Isaac Asimov"),
                Some("Foundation"),
                "Foundation",
                None,
                "name:book:isaac asimov:foundation",
            ),
            (
                "Isaac Asimov/Foundation",
                "Vol. 2 - 1952 - Foundation and Empire",
                Some("Isaac Asimov"),
                Some("Foundation"),
                "Foundation and Empire",
                Some(2.0),
                "name:book:isaac asimov:foundation and empire",
            ),
            // ASIN in brackets
            (
                "Andy Weir",
                "Project Hail Mary [B08G9PRS1K]",
                Some("Andy Weir"),
                None,
                "Project Hail Mary",
                None,
                "asin:B08G9PRS1K",
            ),
            (
                "Ernest Cline",
                "Ready Player One [B004J4WKUQ]",
                Some("Ernest Cline"),
                None,
                "Ready Player One",
                None,
                "asin:B004J4WKUQ",
            ),
            (
                "Pierce Brown/Red Rising",
                "Vol. 1 - Red Rising [B00GLFWB7S]",
                Some("Pierce Brown"),
                Some("Red Rising"),
                "Red Rising",
                Some(1.0),
                "asin:B00GLFWB7S",
            ),
            (
                "Andy Weir",
                "The Martian [b00b5hy7qm]",
                Some("Andy Weir"),
                None,
                "The Martian",
                None,
                "asin:B00B5HY7QM",
            ),
            (
                "Anonymous",
                "Some Title [FLAC]",
                Some("Anonymous"),
                None,
                "Some Title",
                None,
                "name:book:anonymous:some title",
            ),
            (
                "Anonymous",
                "Some Title [2019]",
                Some("Anonymous"),
                None,
                "Some Title",
                None,
                "name:book:anonymous:some title",
            ),
            // Narrator in braces
            (
                "J. R. R. Tolkien",
                "The Hobbit {Rob Inglis}",
                Some("J. R. R. Tolkien"),
                None,
                "The Hobbit",
                None,
                "name:book:j r r tolkien:the hobbit",
            ),
            (
                "J. R. R. Tolkien",
                "The Hobbit {Andy Serkis} [B0BF7XZP3S]",
                Some("J. R. R. Tolkien"),
                None,
                "The Hobbit",
                None,
                "asin:B0BF7XZP3S",
            ),
            (
                "Neil Gaiman",
                "Neverwhere {Neil Gaiman}",
                Some("Neil Gaiman"),
                None,
                "Neverwhere",
                None,
                "name:book:neil gaiman:neverwhere",
            ),
            (
                "Stephen Fry/Mythos",
                "Vol. 1 - Mythos {Stephen Fry}",
                Some("Stephen Fry"),
                Some("Mythos"),
                "Mythos",
                Some(1.0),
                "name:book:stephen fry:mythos",
            ),
            (
                "Becky Chambers/Wayfarers",
                "Book 1 - The Long Way to a Small, Angry Planet {Rachel Dulude}",
                Some("Becky Chambers"),
                Some("Wayfarers"),
                "The Long Way to a Small, Angry Planet",
                Some(1.0),
                "name:book:becky chambers:the long way to a small angry planet",
            ),
            // Loose files in the root: "Author - Title" or just a title
            (
                "",
                "Loose Story",
                None,
                None,
                "Loose Story",
                None,
                "name:book::loose story",
            ),
            (
                "",
                "Ursula K. Le Guin - A Wizard of Earthsea",
                Some("Ursula K. Le Guin"),
                None,
                "A Wizard of Earthsea",
                None,
                "name:book:ursula k le guin:a wizard of earthsea",
            ),
            (
                "",
                "Kurt Vonnegut - Slaughterhouse-Five",
                Some("Kurt Vonnegut"),
                None,
                "Slaughterhouse-Five",
                None,
                "name:book:kurt vonnegut:slaughterhouse five",
            ),
            (
                "",
                "Frank Herbert - Dune [B00B7NPRY8]",
                Some("Frank Herbert"),
                None,
                "Dune",
                None,
                "asin:B00B7NPRY8",
            ),
            ("", "1984", None, None, "1984", None, "name:book::1984"),
            (
                "",
                "Vol. 7 - Seventh Book",
                None,
                None,
                "Seventh Book",
                Some(7.0),
                "name:book::seventh book",
            ),
            // Disc and part names inside a book folder do not change the book's identity
            (
                "Author Two",
                "Disc Story",
                Some("Author Two"),
                None,
                "Disc Story",
                None,
                "name:book:author two:disc story",
            ),
            (
                "Author Two/Saga",
                "Vol. 10 - Tenth",
                Some("Author Two"),
                Some("Saga"),
                "Tenth",
                Some(10.0),
                "name:book:author two:tenth",
            ),
            // Umlauts, punctuation, long names
            (
                "Cornelia Funke",
                "Tintenherz",
                Some("Cornelia Funke"),
                None,
                "Tintenherz",
                None,
                "name:book:cornelia funke:tintenherz",
            ),
            (
                "Jostein Gaarder",
                "Sofies Welt - Roman über die Geschichte der Philosophie",
                Some("Jostein Gaarder"),
                None,
                "Sofies Welt - Roman über die Geschichte der Philosophie",
                None,
                "name:book:jostein gaarder:sofies welt roman über die geschichte der philosophie",
            ),
            (
                "Marc-Uwe Kling/Känguru",
                "Vol. 1 - Die Känguru-Chroniken",
                Some("Marc-Uwe Kling"),
                Some("Känguru"),
                "Die Känguru-Chroniken",
                Some(1.0),
                "name:book:marc uwe kling:die känguru chroniken",
            ),
            (
                "Fyodor Dostoevsky",
                "Crime and Punishment",
                Some("Fyodor Dostoevsky"),
                None,
                "Crime and Punishment",
                None,
                "name:book:fyodor dostoevsky:crime and punishment",
            ),
            (
                "Liu Cixin/Remembrance of Earth's Past",
                "Book 1 - The Three-Body Problem",
                Some("Liu Cixin"),
                Some("Remembrance of Earth's Past"),
                "The Three-Body Problem",
                Some(1.0),
                "name:book:liu cixin:the three body problem",
            ),
        ];
        assert!(cases.len() >= 50, "{} cases", cases.len());
        for &(dirs, raw, author, series, title, seq, key) in cases {
            let parents: Vec<String> = dirs
                .split('/')
                .filter(|p| !p.is_empty())
                .map(str::to_owned)
                .collect();
            let (name, a, s) = identify(&parents, raw);
            let meta = BookMeta {
                author: a.clone(),
                series: s.clone(),
                asin: name.asin.clone(),
                ..BookMeta::default()
            };
            assert_eq!(
                (a.as_deref(), s.as_deref(), name.title.as_str(), name.seq),
                (author, series, title, seq),
                "{dirs} / {raw}"
            );
            assert_eq!(content_key(&meta, &name.title), key, "{dirs} / {raw}");
        }
    }

    #[test]
    fn book_extensions() {
        assert!(is_book_ext("a.EPUB") && is_book_ext("b.cbz") && !is_book_ext("c.mp3"));
    }
}
