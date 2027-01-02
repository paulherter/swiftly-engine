//! Reads the song lists other services and programs write: CSV (Exportify, TuneMyMusic and whatever has a title and an artist
//! column), the JSON of Spotify's own data export, M3U, and plain "Artist - Title" lines. What a file is, its content says,
//! not its name. The files come from outside: everything is cut to size, nothing is followed or opened.

use engine_domain::playlist_import::{WantedSong, clean_isrc};
use serde_json::Value;

/// Most characters a file may have.
pub const MAX_TEXT: usize = 12 * 1024 * 1024;
/// Most songs one playlist may bring.
pub const MAX_SONGS: usize = 20_000;
/// Most playlists in one file.
const MAX_LISTS: usize = 500;
/// Most characters of a title, an artist or an album.
const MAX_FIELD: usize = 300;
const MAX_ARTISTS: usize = 20;
const MAX_COLUMNS: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SongList {
    /// Empty: the file names none.
    pub name: String,
    pub songs: Vec<WantedSong>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadFile {
    TooBig,
    TooMany,
    /// No list of songs.
    Unknown,
}

/// The playlists of a file, in its order; never empty.
pub fn read(text: &str, file_name: &str) -> Result<Vec<SongList>, BadFile> {
    if text.len() > MAX_TEXT {
        return Err(BadFile::TooBig);
    }
    let text = text.trim_start_matches('\u{feff}');
    if text.contains('\0') {
        return Err(BadFile::Unknown);
    }
    let start = text.trim_start();
    let mut lists = if start.starts_with(['{', '[']) {
        json(start)?
    } else if start.starts_with('<') {
        return Err(BadFile::Unknown);
    } else if is_m3u(start, file_name) {
        vec![m3u(text)?]
    } else if let Some(l) = csv(text)? {
        l
    } else {
        vec![lines(text)?]
    };
    lists.retain(|l| !l.songs.is_empty());
    if lists.is_empty() {
        return Err(BadFile::Unknown);
    }
    if lists.len() == 1 && lists[0].name.is_empty() {
        lists[0].name = name_of_file(file_name);
    }
    Ok(lists)
}

/// "Liked_Songs (1).csv" is the list "Liked Songs".
pub fn name_of_file(file: &str) -> String {
    let base = file.rsplit(['/', '\\']).next().unwrap_or(file);
    let known = [".csv", ".json", ".m3u8", ".m3u", ".txt", ".tsv"];
    // Byte positions of the lower case name hold: these endings are ASCII.
    let stem = known
        .iter()
        .find_map(|e| {
            let at = base.len().checked_sub(e.len())?;
            (base.is_char_boundary(at) && base[at..].eq_ignore_ascii_case(e)).then(|| &base[..at])
        })
        .unwrap_or(base);
    let spaced = stem.replace('_', " ");
    let mut name = spaced.trim();
    // What a browser adds to the second download of one name.
    if let Some((front, n)) = name.strip_suffix(')').and_then(|n| n.rsplit_once(" ("))
        && !n.is_empty()
        && n.len() <= 3
        && n.chars().all(|c| c.is_ascii_digit())
    {
        name = front.trim_end();
    }
    field(name)
}

/// One text of the file, fit to be stored and shown.
fn field(t: &str) -> String {
    let plain: String = t
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        // What turns the direction of the text around would reach beyond its own row.
        .filter(|c| {
            !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200b}' | '\u{feff}')
        })
        .take(MAX_FIELD * 4)
        .collect();
    let words: Vec<&str> = plain.split_whitespace().collect();
    words.join(" ").chars().take(MAX_FIELD).collect()
}

fn sane(ms: u64) -> Option<u64> {
    (1_000..=24 * 3_600_000).contains(&ms).then_some(ms)
}

/// "3:45", "1:02:03", seconds, or milliseconds where the column says so or the number can be nothing else.
fn length(t: &str, millis: bool) -> Option<u64> {
    let t = t.trim();
    if t.len() > 12 {
        return None;
    }
    if t.contains(':') {
        let mut s = 0_u64;
        for p in t.split(':') {
            s = s.checked_mul(60)?.checked_add(p.parse::<u64>().ok()?)?;
        }
        return sane(s.checked_mul(1000)?);
    }
    let n: f64 = t.parse().ok()?;
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    let ms = if millis || n >= 20_000.0 {
        n
    } else {
        n * 1000.0
    };
    sane(ms as u64)
}

/// The artists of a file that keeps them apart with semicolons (Exportify). A comma or an "&" may be part of a name.
fn artists(t: &str) -> Vec<String> {
    t.split(';')
        .map(field)
        .filter(|a| !a.is_empty())
        .take(MAX_ARTISTS)
        .collect()
}

fn song(title: &str, artist: &str, album: &str) -> Option<WantedSong> {
    let title = field(title);
    if title.is_empty() {
        return None;
    }
    let artists = artists(artist);
    Some(WantedSong {
        title,
        artist: field(&artists.join(", ")),
        artists,
        album: field(album),
        isrc: None,
        duration_ms: None,
    })
}

// ---- CSV ----

/// The rows of a CSV text: fields in quotes may hold the separator, line breaks and doubled quotes.
struct Rows<'a> {
    rest: std::iter::Peekable<std::str::Chars<'a>>,
    sep: char,
}

impl Iterator for Rows<'_> {
    type Item = Vec<String>;
    fn next(&mut self) -> Option<Vec<String>> {
        self.rest.peek()?;
        let mut row = Vec::new();
        let mut cell = String::new();
        let mut quoted = false;
        // A quote opens a field only where the field begins.
        let mut fresh = true;
        while let Some(c) = self.rest.next() {
            if quoted {
                if c != '"' {
                    cell.push(c);
                } else if self.rest.peek() == Some(&'"') {
                    self.rest.next();
                    cell.push('"');
                } else {
                    quoted = false;
                }
                continue;
            }
            match c {
                '"' if fresh => {
                    quoted = true;
                    fresh = false;
                }
                '\r' => {}
                '\n' => break,
                c if c == self.sep => {
                    if row.len() < MAX_COLUMNS {
                        row.push(std::mem::take(&mut cell));
                    }
                    cell.clear();
                    fresh = true;
                }
                c => {
                    // Blanks before a quote do not count.
                    fresh = fresh && c == ' ';
                    cell.push(c);
                }
            }
        }
        if row.len() < MAX_COLUMNS {
            row.push(cell);
        }
        Some(row)
    }
}

#[derive(Default)]
struct Columns {
    title: Option<usize>,
    artist: Option<usize>,
    album: Option<usize>,
    isrc: Option<usize>,
    length: Option<(usize, bool)>,
    list: Option<usize>,
}

/// Which column holds what, by the names in the first row. The more exact name wins over the shorter one.
fn columns(head: &[String]) -> Columns {
    let names: Vec<String> = head
        .iter()
        .map(|h| {
            h.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect()
        })
        .collect();
    let find = |l: &[&str]| l.iter().find_map(|n| names.iter().position(|h| h == n));
    let millis = find(&[
        "durationms",
        "trackdurationms",
        "lengthms",
        "durationmillis",
        "msduration",
    ]);
    let other = find(&[
        "duration",
        "trackduration",
        "length",
        "time",
        "dauer",
        "länge",
        "seconds",
    ]);
    Columns {
        title: find(&[
            "trackname",
            "tracktitle",
            "songname",
            "songtitle",
            "title",
            "song",
            "track",
            "titel",
            "name",
        ]),
        artist: find(&[
            "artistnames",
            "artistname",
            "trackartists",
            "trackartist",
            "artists",
            "artist",
            "interpret",
            "interpreten",
            "künstler",
        ]),
        album: find(&["albumname", "albumtitle", "album"]),
        isrc: find(&["isrc", "trackisrc", "isrccode"]),
        length: millis.map(|c| (c, true)).or(other.map(|c| (c, false))),
        list: find(&["playlistname", "playlist"]),
    }
}

/// `None`: no table with a title and an artist column.
fn csv(text: &str) -> Result<Option<Vec<SongList>>, BadFile> {
    let head = text.lines().next().unwrap_or_default();
    let count = |c: char| head.matches(c).count();
    let Some(sep) = [',', ';', '\t']
        .into_iter()
        .filter(|c| count(*c) > 0)
        .max_by_key(|c| count(*c))
    else {
        return Ok(None);
    };
    let mut rows = Rows {
        rest: text.chars().peekable(),
        sep,
    };
    let c = columns(&rows.next().unwrap_or_default());
    let (Some(title), Some(artist)) = (c.title, c.artist) else {
        return Ok(None);
    };
    let mut lists: Vec<SongList> = Vec::new();
    let mut by_name = std::collections::HashMap::new();
    let mut all = 0;
    for row in rows {
        let cell = |i: Option<usize>| i.and_then(|i| row.get(i)).map_or("", String::as_str);
        let Some(mut s) = song(cell(Some(title)), cell(Some(artist)), cell(c.album)) else {
            continue;
        };
        s.isrc = clean_isrc(cell(c.isrc));
        s.duration_ms = c
            .length
            .and_then(|(i, millis)| length(cell(Some(i)), millis));
        all += 1;
        if all > MAX_SONGS {
            return Err(BadFile::TooMany);
        }
        let name = field(cell(c.list));
        let at = *by_name.entry(name.clone()).or_insert(lists.len());
        if at == lists.len() {
            if at >= MAX_LISTS {
                return Err(BadFile::TooMany);
            }
            lists.push(SongList {
                name,
                songs: Vec::new(),
            });
        }
        lists[at].songs.push(s);
    }
    Ok(Some(lists))
}

// ---- JSON of Spotify's data export ----

fn json(text: &str) -> Result<Vec<SongList>, BadFile> {
    let v: Value = serde_json::from_str(text).map_err(|_| BadFile::Unknown)?;
    let text_of = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let mut lists = Vec::new();
    let mut all = 0;
    // `Playlist1.json`: all playlists of the person. Podcasts have no `track`.
    for p in v["playlists"].as_array().into_iter().flatten() {
        let songs: Vec<WantedSong> = p["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| {
                let t = &i["track"];
                one_artist(
                    &text_of(&t["trackName"]),
                    &text_of(&t["artistName"]),
                    &text_of(&t["albumName"]),
                )
            })
            .collect();
        all += songs.len();
        lists.push(SongList {
            name: field(p["name"].as_str().unwrap_or_default()),
            songs,
        });
    }
    // `YourLibrary.json`: the liked songs.
    let liked: Vec<WantedSong> = v["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            one_artist(
                &text_of(&t["track"]),
                &text_of(&t["artist"]),
                &text_of(&t["album"]),
            )
        })
        .collect();
    all += liked.len();
    if !liked.is_empty() {
        lists.push(SongList {
            name: "Liked Songs".into(),
            songs: liked,
        });
    }
    if lists.len() > MAX_LISTS
        || lists.iter().any(|l| l.songs.len() > MAX_SONGS)
        || all > 10 * MAX_SONGS
    {
        return Err(BadFile::TooMany);
    }
    Ok(lists)
}

/// Where the file names one artist, a semicolon belongs to the name.
fn one_artist(title: &str, artist: &str, album: &str) -> Option<WantedSong> {
    let mut s = song(title, "", album)?;
    s.artist = field(artist);
    s.artists = if s.artist.is_empty() {
        Vec::new()
    } else {
        vec![s.artist.clone()]
    };
    Some(s)
}

// ---- M3U ----

fn is_m3u(start: &str, file: &str) -> bool {
    let lower = file.to_lowercase();
    start.starts_with("#EXTM3U")
        || start.starts_with("#EXTINF")
        || lower.ends_with(".m3u")
        || lower.ends_with(".m3u8")
}

/// A line of `#EXTINF` says length, artist and title; without one the path has to. The path is only read, never opened.
fn m3u(text: &str) -> Result<SongList, BadFile> {
    let mut out = SongList::default();
    let mut said: Option<WantedSong> = None;
    let mut album = String::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(info) = line.strip_prefix("#EXTINF:") {
            let (len, name) = split_info(info);
            said = artist_title(name).map(|mut s| {
                s.duration_ms = len.split_whitespace().next().and_then(|l| length(l, false));
                s
            });
        } else if let Some(n) = line.strip_prefix("#PLAYLIST:") {
            out.name = field(n);
        } else if let Some(a) = line.strip_prefix("#EXTALB:") {
            album = field(a);
        } else if !line.starts_with('#') {
            let by_path = of_path(line);
            let s = match (said.take(), by_path) {
                (Some(mut s), p) => {
                    if let Some(p) = p.filter(|p| s.artist.is_empty() || p.artist == s.artist) {
                        if s.artist.is_empty() {
                            (s.artist, s.artists) = (p.artist, p.artists);
                        }
                        s.album = p.album;
                    }
                    Some(s)
                }
                (None, p) => p,
            };
            if let Some(mut s) = s {
                if !album.is_empty() {
                    s.album = std::mem::take(&mut album);
                }
                out.songs.push(s);
                if out.songs.len() > MAX_SONGS {
                    return Err(BadFile::TooMany);
                }
            }
        }
    }
    Ok(out)
}

/// The name stands behind the first comma outside of quotes (`-1 logo="a,b",Name`).
fn split_info(info: &str) -> (&str, &str) {
    let mut quoted = false;
    for (i, c) in info.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => return (&info[..i], &info[i + 1..]),
            _ => {}
        }
    }
    info.split_once(',').unwrap_or((info, ""))
}

/// `Artist/Album/07 - Title.flac` or `Artist - Title.mp3`.
fn of_path(path: &str) -> Option<WantedSong> {
    if path.contains("://") {
        return None;
    }
    let parts: Vec<&str> = path
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .collect();
    let (file, folders) = parts.split_last()?;
    let stem = file.rsplit_once('.').map_or(*file, |(s, _)| s);
    let name = without_number(stem);
    if let Some(s) = artist_title(name).filter(|s| !s.artist.is_empty()) {
        return Some(s);
    }
    let [.., artist, album] = folders else {
        return song(name, "", "");
    };
    one_artist(name, artist, album)
}

/// "07 - Title", "1-07 Title" and "07. Title" without the number. A title that is a number stays.
fn without_number(name: &str) -> &str {
    let rest = name.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-' || c == '.');
    let digits = name.len() - rest.len();
    if (1..=6).contains(&digits)
        && name.starts_with(|c: char| c.is_ascii_digit())
        && let Some(t) = rest.strip_prefix(' ')
        && !t.trim_start_matches(['-', ' ']).is_empty()
        // "99 Luftballons" and "7 rings" carry no number in front of their name.
        && (name[..digits].contains(['-', '.']) || name.starts_with('0') || t.starts_with("- "))
    {
        t.trim_start_matches(['-', ' '])
    } else {
        name
    }
}

// ---- plain lines ----

fn artist_title(line: &str) -> Option<WantedSong> {
    let cut = [" - ", " – ", " — ", "\t"]
        .iter()
        .filter_map(|s| Some((line.find(s)?, s.len())))
        .min();
    match cut {
        Some((at, n)) if !line[..at].trim().is_empty() && !line[at + n..].trim().is_empty() => {
            one_artist(&line[at + n..], &line[..at], "")
        }
        _ => song(line, "", ""),
    }
}

/// One song a line. A text most lines of which name no artist is no list of songs.
fn lines(text: &str) -> Result<SongList, BadFile> {
    let mut out = SongList::default();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        // A line this long is no song.
        if line.len() > 4 * MAX_FIELD {
            return Err(BadFile::Unknown);
        }
        let mut line = without_number(line);
        let mut len = None;
        if let Some((front, t)) = line.rsplit_once([' ', '\t']) {
            let t = t.trim_matches(['(', ')', '[', ']']);
            if t.contains(':')
                && let Some(ms) = length(t, false)
            {
                (line, len) = (front.trim_end(), Some(ms));
            }
        }
        if let Some(mut s) = artist_title(line) {
            s.duration_ms = len;
            out.songs.push(s);
        }
        if out.songs.len() > MAX_SONGS {
            return Err(BadFile::TooMany);
        }
    }
    let named = out.songs.iter().filter(|s| !s.artist.is_empty()).count();
    if named * 2 < out.songs.len() || named == 0 {
        return Err(BadFile::Unknown);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str, file: &str) -> Vec<WantedSong> {
        let l = read(text, file).unwrap();
        assert_eq!(l.len(), 1, "{l:?}");
        l[0].songs.clone()
    }

    /// The column names stand in the public source of Exportify (`exportify.js`).
    #[test]
    fn exportify() {
        let t = "\u{feff}Track URI,ISRC,Track Name,Album Name,Artist Name(s),Release Date,Duration (ms),Popularity,Explicit\n\
            spotify:track:1,DEA123456789,\"Erster, \"\"Song\"\"\",\"Das Album\",\"Anna Aal;Ben, der Bär\",2020-01-01,201000,5,false\n\
            spotify:track:2,,\"Zwei\nZeilen\",\"\",\"Ömer\",2020,180500,5,true\n\
            ,,,,,,,,\n";
        let l = read(t, "Liked_Songs (1).csv").unwrap();
        assert_eq!(l[0].name, "Liked Songs");
        let s = &l[0].songs;
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].title, "Erster, \"Song\"");
        assert_eq!(s[0].artists, ["Anna Aal", "Ben, der Bär"]);
        assert_eq!(s[0].artist, "Anna Aal, Ben, der Bär");
        assert_eq!(s[0].album, "Das Album");
        assert_eq!(s[0].isrc.as_deref(), Some("DEA123456789"));
        assert_eq!(s[0].duration_ms, Some(201_000));
        assert_eq!(
            (s[1].title.as_str(), s[1].isrc.as_ref()),
            ("Zwei Zeilen", None)
        );
    }

    #[test]
    fn tunemymusic_with_more_than_one_playlist() {
        let t = "Track name,Artist name,Album,Playlist name,Type,ISRC,Spotify - id\r\n\
            Eins,Anna,A,Sommer,Playlist,DE-A12-34-56789,x\r\nZwei,Ben,B,Winter,Playlist,,y\r\nDrei,Cem,C,Sommer,Playlist,,z\r\n";
        let l = read(t, "My Spotify Library.csv").unwrap();
        let names: Vec<_> = l.iter().map(|l| (l.name.as_str(), l.songs.len())).collect();
        assert_eq!(names, [("Sommer", 2), ("Winter", 1)]);
        assert_eq!(l[0].songs[0].isrc.as_deref(), Some("DEA123456789"));
    }

    #[test]
    fn a_table_with_semicolons_tabs_or_minutes() {
        let s = one(
            "Titel;Interpret;Album;Dauer\nEins;\"Anna; Ben\";X;3:45\n",
            "a.csv",
        );
        assert_eq!(s[0].artists, ["Anna", "Ben"]);
        assert_eq!(s[0].duration_ms, Some(225_000));
        let s = one("Artist\tTitle\tTime\nAnna\tEins\t200\n", "a.txt");
        assert_eq!(
            (s[0].title.as_str(), s[0].duration_ms),
            ("Eins", Some(200_000))
        );
    }

    #[test]
    fn spotifys_own_export() {
        let t = r#"{"playlists":[{"name":"Sommer","items":[
            {"track":{"trackName":"Eins","artistName":"Anna; die Erste","albumName":"A","trackUri":"u"},"episode":null},
            {"track":null,"episode":{"episodeName":"Podcast"}}]},{"name":"Leer","items":[]}]}"#;
        let l = read(t, "Playlist1.json").unwrap();
        assert_eq!(
            (l.len(), l[0].name.as_str(), l[0].songs.len()),
            (1, "Sommer", 1)
        );
        assert_eq!(l[0].songs[0].artists, ["Anna; die Erste"]);
        let l = read(
            r#"{"tracks":[{"artist":"Anna","album":"A","track":"Eins","uri":"u"}],"albums":[]}"#,
            "YourLibrary.json",
        )
        .unwrap();
        assert_eq!(
            (l[0].name.as_str(), l[0].songs[0].title.as_str()),
            ("Liked Songs", "Eins")
        );
    }

    #[test]
    fn m3u_by_its_notes_and_by_its_paths() {
        let t = "#EXTM3U\n#PLAYLIST:Unterwegs\n#EXTINF:201 logo=\"a,b\",Anna - Eins\n/music/Anna/Album/01 Eins.mp3\n\
            ../Ben/Zwei Alben/07 - Zweites Lied.flac\nC:\\Musik\\Cem - Drittes.mp3\nhttp://radio.example/live\n";
        let l = read(t, "x.m3u8").unwrap();
        assert_eq!(l[0].name, "Unterwegs");
        let got: Vec<_> = l[0]
            .songs
            .iter()
            .map(|s| {
                (
                    s.artist.as_str(),
                    s.title.as_str(),
                    s.album.as_str(),
                    s.duration_ms,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("Anna", "Eins", "Album", Some(201_000)),
                ("Ben", "Zweites Lied", "Zwei Alben", None),
                ("Cem", "Drittes", "", None)
            ]
        );
    }

    #[test]
    fn plain_lines() {
        let s = one(
            "1. Anna - Eins (3:20)\r\nBen – 99 Luftballons\n\n03 Cem - Drei - Live\nAnna - 7 rings\n",
            "liste.txt",
        );
        let got: Vec<_> = s
            .iter()
            .map(|s| (s.artist.as_str(), s.title.as_str(), s.duration_ms))
            .collect();
        assert_eq!(
            got,
            [
                ("Anna", "Eins", Some(200_000)),
                ("Ben", "99 Luftballons", None),
                ("Cem", "Drei - Live", None),
                ("Anna", "7 rings", None)
            ]
        );
    }

    #[test]
    fn what_is_no_list_is_refused() {
        for t in [
            "",
            "   \n",
            "<html><body>Anna - Eins</body></html>",
            "PK\u{3}\u{4}\0\0",
            "{\"a\":1}",
            "[1,2]",
            "{kaputt",
            "Ein Brief.\nOhne Lieder.",
            "Track Name,Artist Name\n",
        ] {
            assert_eq!(read(t, "x.csv"), Err(BadFile::Unknown), "{t:?}");
        }
    }

    #[test]
    fn hostile_files_do_no_harm() {
        // Deeper than any stack.
        assert_eq!(
            read(&"[".repeat(2_000_000), "x.json"),
            Err(BadFile::Unknown)
        );
        // A quote nobody closes, a row of a million separators, a field of five million letters.
        let l = read("Title,Artist\n\"offen,Anna\nZwei,Ben\n", "x.csv");
        assert!(matches!(&l, Ok(l) if l[0].songs.len() == 1), "{l:?}");
        assert!(
            read(
                &format!("Title,Artist\nA,B\n{}\n", ",".repeat(1_000_000)),
                "x.csv"
            )
            .unwrap()[0]
                .songs
                .len()
                == 1
        );
        let s = one(
            &format!("Title,Artist\n{},B\n", "ä".repeat(5_000_000)),
            "x.csv",
        );
        assert_eq!(s[0].title.chars().count(), 300);
        assert_eq!(
            read(&"x".repeat(MAX_TEXT + 1), "x.csv"),
            Err(BadFile::TooBig)
        );
        let many = format!("Title,Artist\n{}", "A,B\n".repeat(MAX_SONGS + 1));
        assert_eq!(read(&many, "x.csv"), Err(BadFile::TooMany));
        // Signs that would run over other rows, numbers out of any range.
        let s = one(
            "Title,Artist,Duration (ms),ISRC\n\u{202e}Eins\u{7}<b>,A,99999999999,'; DROP\nB,A,NaN,\nC,A,-5,\n",
            "x.csv",
        );
        assert_eq!(s[0].title, "Eins <b>");
        assert!(
            s.iter()
                .all(|s| s.duration_ms.is_none() && s.isrc.is_none())
        );
        assert_eq!(name_of_file("../../etc/pass\u{202e}wd.csv"), "passwd");
    }
}
