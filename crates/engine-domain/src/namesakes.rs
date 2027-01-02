//! Artists that go by one name: what a library knows of them, for the scanner that tells them apart.

use std::path::PathBuf;

use swiftly_proto::Id;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use crate::upsert::MusicTags;

/// Confidence of an artist id from a lookup by name since namesakes are told apart. One with less is
/// from before: it is looked up once more.
pub const ARTIST_LOOKUP_CONFIDENCE: f64 = 0.85;

/// An artist of the library.
#[derive(Debug, Clone, PartialEq)]
pub struct Namesake {
    pub id: Id,
    pub logical_key: String,
    pub title: String,
    /// The title was set by hand.
    pub title_locked: bool,
    /// The MusicBrainz id with its confidence: none for a tag, 1.0 by hand, below from a lookup.
    pub mbid: Option<(String, Option<f64>)>,
}

/// Songs of one folder below one of them that say the same about artist and album.
#[derive(Debug, Clone, PartialEq)]
pub struct NamesakeSongs {
    /// The place of the artist in [`Namesakes::artists`].
    pub artist: usize,
    pub dir: PathBuf,
    /// What the album is called in the library.
    pub album: String,
    /// The artist a lookup found for the album (see `ItemRepo::settle_artist`).
    pub looked_up: Option<String>,
    /// Only the names and ids of the artists and the album.
    pub tags: MusicTags,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Namesakes {
    pub artists: Vec<Namesake>,
    pub songs: Vec<NamesakeSongs>,
}

/// What is right about an artist. See `ItemRepo::settle_artist`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArtistFix {
    /// The id and its confidence (`None` as in [`Namesake::mbid`]). `None`: they have no id.
    pub mbid: Option<(String, Option<f64>)>,
    /// `None`: the title stays.
    pub title: Option<String>,
}

/// A name without what people leave out or write otherwise: case, signs, spaces, and the marks on
/// Latin letters ("Beyoncé", "AC/DC"). Marks of other scripts make another letter and stay.
pub fn one_name(s: &str) -> String {
    letters(s).flat_map(|(c, _)| c.to_lowercase()).collect()
}

/// The letters and digits of a name as they are written, and whether each begins a word.
fn letters(s: &str) -> impl Iterator<Item = (char, bool)> + '_ {
    let mut latin = false;
    let mut first = true;
    s.nfd().filter_map(move |c| {
        if is_combining_mark(c) {
            // No letter of its own: part of the one before.
            return (!latin).then_some((c, false));
        }
        latin = c.is_ascii_alphabetic();
        let begins = std::mem::replace(&mut first, !c.is_alphanumeric());
        c.is_alphanumeric().then_some((c, begins))
    })
}

/// The letters and digits of a name as they are written, without marks: what tells two ways to write
/// one name apart in a key.
pub fn as_written(s: &str) -> String {
    letters(s).map(|l| l.0).collect()
}

/// Whether two ways to write one name differ in a way people mean: in upper and lower case inside a
/// word ("LISA", "LiSA"). At its beginning nobody means anything by it ("the Beatles").
pub fn written_apart(a: &str, b: &str) -> bool {
    if a == b {
        return false;
    }
    let (a, b): (Vec<_>, Vec<_>) = (letters(a).collect(), letters(b).collect());
    a.len() == b.len()
        && a.iter()
            .zip(&b)
            .any(|((x, first), (y, begins))| x != y && !first && !begins)
}

/// What the key of a song says (`name:track:name:album:<artist>[:<which>]:<album>:<disc>:<no>:<title>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SongKey<'a> {
    pub artist: &'a str,
    /// What tells the artist from others of that name.
    pub which: Option<&'a str>,
    pub album: &'a str,
    pub disc: &'a str,
    pub no: &'a str,
    pub title: &'a str,
}

/// An artist key part as name and what tells it from others. Names in keys have no signs.
pub fn artist_part(s: &str) -> (&str, Option<&str>) {
    match s.split_once(':') {
        Some((name, which)) => (name, Some(which)),
        None => (s, None),
    }
}

impl<'a> SongKey<'a> {
    /// `None` for a key that is not made from names.
    pub fn parse(key: &'a str) -> Option<SongKey<'a>> {
        let rest = key.strip_prefix("track:").unwrap_or(key);
        let mut parts = rest.strip_prefix("name:track:name:album:")?.split(':');
        let artist = parts.next()?;
        let mut next = parts.next()?;
        let which = (next.starts_with('=') || next.contains('-')).then_some(next);
        if which.is_some() {
            next = parts.next()?;
        }
        Some(SongKey {
            artist,
            which,
            album: next,
            disc: parts.next()?,
            no: parts.next()?,
            title: parts.next()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_name_written_in_many_ways() {
        for (a, b) in [
            ("Beyonce", "Beyoncé"),
            ("Beyonce\u{301}", "BEYONCÉ"),
            ("AC/DC", "ACDC"),
            ("the Beatles", "The Beatles"),
            ("LISA", "LiSA"),
        ] {
            assert_eq!(one_name(a), one_name(b), "{a} {b}");
        }
        for (a, b) in [("MØ", "MO"), ("バンド", "ハント"), ("Nova", "Novas")] {
            assert_ne!(one_name(a), one_name(b), "{a} {b}");
        }
        assert_eq!(one_name("!!!"), "");
    }

    #[test]
    fn case_inside_a_word_is_meant() {
        for (a, b) in [("LISA", "LiSA"), ("NOVA", "Nova"), ("Lisa", "LiSA")] {
            assert!(written_apart(a, b) && written_apart(b, a), "{a} {b}");
        }
        for (a, b) in [
            ("the Beatles", "The Beatles"),
            ("Daft punk", "Daft Punk"),
            ("lisa", "Lisa"),
            ("AC/DC", "ACDC"),
            ("Beyonce", "Beyoncé"),
            ("LISA", "LISA"),
            ("嵐", "嵐"),
        ] {
            assert!(!written_apart(a, b) && !written_apart(b, a), "{a} {b}");
        }
    }

    #[test]
    fn a_song_key_is_read_back() {
        let k = SongKey::parse("track:name:track:name:album:lisa:=LiSA:lander:1:2:homura:b flac");
        let k = k.unwrap();
        assert_eq!(
            (k.artist, k.which, k.album),
            ("lisa", Some("=LiSA"), "lander")
        );
        assert_eq!((k.disc, k.no, k.title), ("1", "2", "homura"));
        let k = SongKey::parse("name:track:name:album:lisa:lander:1:2:homura").unwrap();
        assert_eq!((k.which, k.album), (None, "lander"));
        assert!(SongKey::parse("tmdb:movie:1").is_none());
    }
}
