//! `logical_key`, `content_key` and `sort_title` of scanned items (ARCHITECTURE.md 2.2, G4).
//! Name-derived keys only: the `fp:` file fingerprint key is a TODO (needs head/tail reads).

use engine_domain::Provider;
use unicode_normalization::UnicodeNormalization;

/// Lower case, letters and digits only, single spaces: the form keys are built from. Names are
/// put in Unicode NFC first, so `Café` typed with a combining accent (macOS file names, some
/// taggers) and with the single letter `é` give one key. Before that, the combining mark counted
/// as a separator and the two names got different keys; [`legacy_of`] rebuilds those old keys.
pub fn norm(s: &str) -> String {
    let nfc: String = if LEGACY.with(std::cell::Cell::get) {
        s.to_owned()
    } else {
        s.nfc().collect()
    };
    let lower = swiftly_naming::normalize_title(&nfc).to_lowercase();
    let mut out = String::with_capacity(lower.len());
    let mut space = true;
    for c in lower.chars() {
        if c.is_alphanumeric() {
            out.push(c);
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    out.trim_end().to_owned()
}

thread_local! {
    static LEGACY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with [`norm`] working as it did before NFC normalisation: a combining mark counts as
/// a separator, a precomposed letter stays. Only for [`legacy_of`] and the plan's old keys.
pub fn legacy<T>(f: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            LEGACY.with(|l| l.set(self.0));
        }
    }
    let _reset = Reset(LEGACY.with(|l| l.replace(true)));
    f()
}

/// The key an engine before NFC normalisation stored for the same raw names: `build` is the code
/// that made `new`, run in legacy mode, so every segment is rebuilt from its own raw name (an NFC
/// segment stays `café`, an NFD one becomes `cafe`). `None` when the old key is the same. Used to
/// find items scanned before, so a rescan keeps their ids.
pub fn legacy_of(new: &str, build: impl FnOnce() -> String) -> Option<String> {
    Some(legacy(build)).filter(|old| old != new)
}

/// Display sort key: normalised, leading article dropped.
pub fn sort_title(title: &str) -> String {
    let n = norm(title);
    for article in ["the ", "a ", "an "] {
        if let Some(rest) = n.strip_prefix(article)
            && !rest.is_empty()
        {
            return rest.to_owned();
        }
    }
    n
}

pub fn year_or_dash(year: Option<i32>) -> String {
    year.map_or_else(|| "-".to_owned(), |y| y.to_string())
}

pub fn map_provider(p: swiftly_naming::Provider) -> Option<Provider> {
    match p {
        swiftly_naming::Provider::Tmdb => Some(Provider::Tmdb),
        swiftly_naming::Provider::Imdb => Some(Provider::Imdb),
        swiftly_naming::Provider::Tvdb => Some(Provider::Tvdb),
        swiftly_naming::Provider::Anidb => None,
    }
}

fn pick(ids: &[(Provider, String)], p: Provider) -> Option<&str> {
    ids.iter().find(|(q, _)| *q == p).map(|(_, v)| v.as_str())
}

pub fn movie_logical(title: &str, year: Option<i32>, ids: &[(Provider, String)]) -> String {
    match pick(ids, Provider::Tmdb) {
        Some(t) => format!("movie:{t}"),
        None => format!("movie:{}:{}", norm(title), year_or_dash(year)),
    }
}

pub fn movie_content(title: &str, year: Option<i32>, ids: &[(Provider, String)]) -> String {
    if let Some(t) = pick(ids, Provider::Tmdb) {
        format!("tmdb:movie:{t}")
    } else if let Some(i) = pick(ids, Provider::Imdb) {
        format!("imdb:{i}")
    } else {
        format!("name:movie:{}:{}", norm(title), year_or_dash(year))
    }
}

pub fn series_logical(title: &str, year: Option<i32>, ids: &[(Provider, String)]) -> String {
    if let Some(t) = pick(ids, Provider::Tvdb).or_else(|| pick(ids, Provider::Tmdb)) {
        format!("series:{t}")
    } else {
        format!("series:{}:{}", norm(title), year_or_dash(year))
    }
}

pub fn series_content(title: &str, year: Option<i32>, ids: &[(Provider, String)]) -> String {
    if let Some(t) = pick(ids, Provider::Tvdb) {
        format!("tvdb:series:{t}")
    } else if let Some(t) = pick(ids, Provider::Tmdb) {
        format!("tmdb:tv:{t}")
    } else {
        format!("name:series:{}:{}", norm(title), year_or_dash(year))
    }
}

pub fn season_key(series_key: &str, season: u32) -> String {
    format!("{series_key}:S{season}")
}

pub fn episode_key(series_key: &str, season: u32, episode: u32) -> String {
    format!("{series_key}:S{season}E{episode}")
}

/// `artist` is the [`norm`] of the name, with what tells this artist from others of that name.
pub fn artist_key(artist: &str) -> String {
    format!("name:artist:{artist}")
}

/// `artist` as in [`artist_key`].
pub fn album_key(artist: &str, album: &str) -> String {
    format!("name:album:{artist}:{}", norm(album))
}

pub fn track_key(album_key: &str, disc: u32, no: u32, title: &str) -> String {
    format!("name:track:{album_key}:{disc}:{no}:{}", norm(title))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_stable_and_name_based() {
        assert_eq!(norm("The  Matrix: Reloaded!"), "the matrix reloaded");
        assert_eq!(sort_title("The Matrix"), "matrix");
        assert_eq!(
            movie_content("Heat", Some(1995), &[]),
            "name:movie:heat:1995"
        );
        let ids = [(Provider::Tmdb, "603".to_owned())];
        assert_eq!(movie_content("x", None, &ids), "tmdb:movie:603");
        let s = series_content("The Office", None, &[]);
        assert_eq!(episode_key(&s, 2, 5), "name:series:the office:-:S2E5");
        assert!(episode_key(&s, 2, 5).starts_with(&s));
    }

    /// The key function as it was before NFC: the old behaviour the fallback must match.
    fn old_norm(s: &str) -> String {
        let lower = swiftly_naming::normalize_title(s).to_lowercase();
        let mut out = String::new();
        let mut space = true;
        for c in lower.chars() {
            if c.is_alphanumeric() {
                out.push(c);
                space = false;
            } else if !space {
                out.push(' ');
                space = true;
            }
        }
        out.trim_end().to_owned()
    }

    #[test]
    fn nfd_and_nfc_names_have_one_key() {
        let nfc = "Caf\u{e9} au Lait";
        let nfd = "Cafe\u{301} au Lait";
        assert_ne!(nfc, nfd);
        assert_eq!(norm(nfc), norm(nfd));
        assert_eq!(norm(nfc), "caf\u{e9} au lait");
        assert_eq!(sort_title(nfc), sort_title(nfd));
    }

    #[test]
    fn legacy_of_matches_the_old_key_segment_by_segment() {
        let plain = "Plain";
        for (artist, album) in [
            ("Cafe\u{301}", plain),
            ("Bjo\u{308}rk", "Caf\u{e9}"),
            ("Bj\u{f6}rk", "Cafe\u{301}"),
            ("Bjo\u{308}rk Gudmundsdo\u{301}ttir", plain),
            ("Beyonce\u{301} (2006)", plain),
            ("\u{3053}\u{3099} \u{3057}\u{3099}", plain),
            ("Zoe\u{308}: The Movie", "A\u{30a}ngstro\u{308}m"),
        ] {
            let build = || format!("album:{}:{}", norm(artist), norm(album));
            let old = format!("album:{}:{}", old_norm(artist), old_norm(album));
            let new = build();
            assert_eq!(
                legacy_of(&new, build).as_deref().unwrap_or(&new),
                old,
                "{artist:?} / {album:?}"
            );
        }
        // The mixed case: NFD parent, NFC child keep their own old form.
        let new = format!("album:{}:{}", norm("Bjo\u{308}rk"), norm("Caf\u{e9}"));
        let old = legacy_of(&new, || {
            format!("album:{}:{}", norm("Bjo\u{308}rk"), norm("Caf\u{e9}"))
        });
        assert_eq!(old.as_deref(), Some("album:bjo rk:caf\u{e9}"));
        // Nothing changes for names without marks, and the mode does not leak.
        assert_eq!(
            legacy_of("series:matrix:1999", || "series:matrix:1999".into()),
            None
        );
        assert_eq!(norm("Cafe\u{301}"), "caf\u{e9}");
    }
}
