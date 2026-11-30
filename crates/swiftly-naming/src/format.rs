//! Builds canonical names; `parse(format(x))` gives `x` back for structured names.

use crate::Provider;

fn tag(p: Provider) -> &'static str {
    match p {
        Provider::Tmdb => "tmdbid",
        Provider::Imdb => "imdbid",
        Provider::Tvdb => "tvdbid",
        Provider::Anidb => "anidbid",
    }
}

/// `Title (Year) {edition-Name} [tmdbid-123]`, without extension.
pub fn format_movie(
    title: &str,
    year: Option<u16>,
    edition: Option<&str>,
    ids: &[(Provider, String)],
) -> String {
    let mut s = title.to_string();
    if let Some(y) = year {
        s.push_str(&format!(" ({y})"));
    }
    if let Some(e) = edition {
        s.push_str(&format!(" {{edition-{e}}}"));
    }
    for (p, v) in ids {
        s.push_str(&format!(" [{}-{v}]", tag(*p)));
    }
    s
}

/// `Series (Year) - S01E02` or `S01E02-E04`, without extension.
pub fn format_episode(
    series: &str,
    year: Option<u16>,
    season: u32,
    ep: u32,
    ep_end: Option<u32>,
) -> String {
    let mut s = series.to_string();
    if let Some(y) = year {
        s.push_str(&format!(" ({y})"));
    }
    s.push_str(&format!(" - S{season:02}E{ep:02}"));
    if let Some(e) = ep_end {
        s.push_str(&format!("-E{e:02}"));
    }
    s
}
