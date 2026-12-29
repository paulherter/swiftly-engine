//! Checks a finished slskd download before it enters the library: is it the album that was
//! asked for? Pure over a probe port, so tests can answer for it. A folder that fails goes to
//! quarantine (see `slskd.rs`), never into the library.

use std::path::{Path, PathBuf};

use engine_domain::music_requests::AlbumTracks;
use engine_domain::{HeaderProbe, ProbeBudget};

use crate::matcher::{DURATION_TOLERANCE, name_ratio};

/// A file shorter than this is no track.
const MIN_TRACK_MS: i64 = 3_000;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Bad {
    /// Short code: `unreadable`, `wrong_count`, `too_short`, `fake_format`, `wrong_length`, `wrong_album`, `wrong_track`.
    pub code: &'static str,
    pub note: String,
}

fn bad(code: &'static str, note: String) -> Result<(), Bad> {
    Err(Bad { code, note })
}

fn base(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `quality` is what the search said (`flac` or `mp3`); the files must really be that.
pub(super) fn check(
    probe: &dyn HeaderProbe,
    files: &[PathBuf],
    quality: Option<&str>,
    expect: Option<&AlbumTracks>,
    mbid: &str,
    // A single track: its title, which the title tag must name.
    track_title: Option<&str>,
) -> Result<(), Bad> {
    if let Some(e) = expect
        && u32::try_from(files.len()).ok() != Some(e.track_count)
    {
        return bad(
            "wrong_count",
            format!(
                "The download has {} tracks, the album has {}",
                files.len(),
                e.track_count
            ),
        );
    }
    let mut total = 0i64;
    for f in files {
        let Ok(info) = probe.probe(f, ProbeBudget::local()) else {
            return bad(
                "unreadable",
                format!("{} could not be read as audio", base(f)),
            );
        };
        let ms = info.duration_ms.unwrap_or(0);
        if ms < MIN_TRACK_MS {
            return bad("too_short", format!("{} is only {ms} ms long", base(f)));
        }
        total += ms;
        if let Some(q) = quality
            && !info.container.to_ascii_lowercase().contains(q)
        {
            return bad(
                "fake_format",
                format!("{} is not really {q} (it is {})", base(f), info.container),
            );
        }
        if let Some(t) = &info.tags {
            if let (Some(rg), true) = (&t.mb_release_group_id, mbid.len() == 36)
                && !rg.eq_ignore_ascii_case(mbid)
                && t.mb_album_id
                    .as_deref()
                    .is_none_or(|a| !a.eq_ignore_ascii_case(mbid))
            {
                return bad(
                    "wrong_album",
                    format!("{} is tagged as another MusicBrainz album", base(f)),
                );
            }
            if let (Some(tag), Some(want)) = (&t.title, track_title)
                && name_ratio(tag, want) < 0.4
            {
                return bad(
                    "wrong_track",
                    format!("{} is tagged as the track “{tag}”", base(f)),
                );
            }
            if let (Some(album), Some(e)) = (&t.album, expect)
                && name_ratio(album, &e.title) < 0.4
            {
                return bad(
                    "wrong_album",
                    format!("{} is tagged with the album “{album}”", base(f)),
                );
            }
        }
    }
    if let Some(e) = expect
        && e.total_ms > 0
    {
        let dev = (total as f64 - e.total_ms as f64).abs() / e.total_ms as f64;
        if dev > DURATION_TOLERANCE {
            return bad(
                "wrong_length",
                format!(
                    "The tracks add up to {} s, the album is {} s",
                    total / 1000,
                    e.total_ms / 1000
                ),
            );
        }
    }
    Ok(())
}
