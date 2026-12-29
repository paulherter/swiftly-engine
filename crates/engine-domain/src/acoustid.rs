//! AcoustID identification (D6): tracks the scan could not match well get an audio fingerprint,
//! the fingerprint is looked up at acoustid.org and the answer is a MusicBrainz recording (and
//! release) id. Files are never written to; results live in their own table and good tags are
//! never overridden.

use crate::{Id, MusicTags, Result};

/// Score from which a match is used without asking (Picard shows from 0.5).
pub const AUTO_SCORE: f64 = 0.85;
/// Below this an answer is not worth showing.
pub const SHOW_SCORE: f64 = 0.5;
/// A failed file is tried again after this long.
pub const RETRY_MS: i64 = 7 * 24 * 3600 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcoustState {
    /// Tags were good enough: never fingerprinted.
    Skipped,
    /// Score at or above [`AUTO_SCORE`]: the ids are in use.
    Matched,
    /// A candidate between [`SHOW_SCORE`] and [`AUTO_SCORE`]: waits for the admin.
    Unsure,
    /// The admin accepted the candidate: the ids are in use.
    Accepted,
    /// AcoustID knows nothing (or nothing good) for this file.
    NoMatch,
    /// The fingerprint could not be made; tried again after [`RETRY_MS`].
    Failed,
}

impl AcoustState {
    pub const fn as_str(self) -> &'static str {
        match self {
            AcoustState::Skipped => "skipped",
            AcoustState::Matched => "matched",
            AcoustState::Unsure => "unsure",
            AcoustState::Accepted => "accepted",
            AcoustState::NoMatch => "none",
            AcoustState::Failed => "failed",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "skipped" => AcoustState::Skipped,
            "matched" => AcoustState::Matched,
            "unsure" => AcoustState::Unsure,
            "accepted" => AcoustState::Accepted,
            "none" => AcoustState::NoMatch,
            "failed" => AcoustState::Failed,
            _ => return None,
        })
    }
}

/// One answer of AcoustID: a recording with the best score of its fingerprint.
#[derive(Debug, Clone, PartialEq)]
pub struct AcoustCandidate {
    pub score: f64,
    pub recording_id: String,
    pub release_id: Option<String>,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
}

/// What is stored per file.
#[derive(Debug, Clone, PartialEq)]
pub struct AcoustRow {
    pub file_id: Id,
    pub item_id: Id,
    pub state: AcoustState,
    pub candidate: Option<AcoustCandidate>,
    pub checked_at: i64,
    /// The file name, for the list.
    pub file_name: String,
}

/// A track file that has no result yet.
#[derive(Debug, Clone)]
pub struct AcoustTodo {
    pub item_id: Id,
    pub file_id: Id,
    pub file_name: String,
    pub duration_ms: Option<i64>,
    /// `media_info.probe_json` (holds the tags of the scan).
    pub probe_json: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AcoustCounts {
    pub matched: u32,
    pub accepted: u32,
    pub unsure: u32,
    pub no_match: u32,
    pub failed: u32,
    pub skipped: u32,
}

pub trait AcoustRepo: Send + Sync {
    /// Track files without a result (and failed ones older than [`RETRY_MS`]) that carry no
    /// MusicBrainz track id yet, at most `limit`.
    fn todo(&self, now: i64, limit: u32) -> Result<Vec<AcoustTodo>>;
    /// Stores the result. `Matched` and `Accepted` also write the ids as provider refs, and only
    /// where the item has none.
    fn save(&self, row: &AcoustRow) -> Result<()>;
    fn counts(&self) -> Result<AcoustCounts>;
    /// The uncertain ones, best score first.
    fn unsure(&self, limit: u32) -> Result<Vec<AcoustRow>>;
    /// Makes an uncertain result accepted. `false`: there is none for this file.
    fn accept(&self, file_id: Id, now: i64) -> Result<bool>;
}

/// True when the scan could not match this track well: no MusicBrainz ids in the tags and a
/// missing album, artist or title, or a title that is only the file name.
pub fn needs_identification(tags: Option<&MusicTags>, file_name: &str) -> bool {
    let Some(t) = tags else { return true };
    let has_id = [
        &t.mb_track_id,
        &t.mb_recording_id,
        &t.mb_album_id,
        &t.mb_release_group_id,
        &t.mb_artist_id,
    ]
    .iter()
    .any(|v| v.as_deref().is_some_and(|s| !s.trim().is_empty()));
    if has_id {
        return false;
    }
    let blank = |v: &Option<String>| v.as_deref().is_none_or(|s| s.trim().is_empty());
    blank(&t.title)
        || blank(&t.artist) && blank(&t.album_artist)
        || blank(&t.album)
        || t.title
            .as_deref()
            .is_some_and(|ti| title_is_file_name(ti, file_name))
}

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The title is the file name (with or without extension, with or without a leading number).
fn title_is_file_name(title: &str, file_name: &str) -> bool {
    let stem = file_name.rsplit_once('.').map_or(file_name, |(s, _)| s);
    let (t, s) = (squash(title), squash(stem));
    if t.is_empty() {
        return true;
    }
    if t == s {
        return true;
    }
    // "01 - Song" as file name, "Song" as title.
    let no_num = stem.trim_start_matches(|c: char| c.is_ascii_digit() || " -._".contains(c));
    t == squash(no_num)
}

/// The tags out of a stored `media_info.probe_json` (the scan stores the tags as that JSON).
pub fn tags_of_probe(json: Option<&str>) -> Option<MusicTags> {
    serde_json::from_str(json?).ok()
}

/// The decision for the answers of one lookup. Two different recordings that tie at the top are
/// not decided automatically.
pub fn decide(cands: &[AcoustCandidate]) -> (AcoustState, Option<AcoustCandidate>) {
    let mut sorted: Vec<&AcoustCandidate> = cands.iter().filter(|c| c.score.is_finite()).collect();
    sorted.sort_by(|a, b| b.score.total_cmp(&a.score));
    let Some(best) = sorted.first().copied() else {
        return (AcoustState::NoMatch, None);
    };
    if best.score < SHOW_SCORE {
        return (AcoustState::NoMatch, None);
    }
    let tie = sorted.get(1).is_some_and(|b2| {
        b2.recording_id != best.recording_id
            && best.score - b2.score < 0.01
            && (squash(&b2.title) != squash(&best.title)
                || squash(&b2.artist) != squash(&best.artist))
    });
    if best.score >= AUTO_SCORE && !tie {
        (AcoustState::Matched, Some(best.clone()))
    } else {
        (AcoustState::Unsure, Some(best.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(score: f64, rec: &str, title: &str) -> AcoustCandidate {
        AcoustCandidate {
            score,
            recording_id: rec.into(),
            release_id: None,
            title: title.into(),
            artist: "A".into(),
            album: None,
        }
    }

    fn full() -> MusicTags {
        MusicTags {
            title: Some("Song".into()),
            artist: Some("Band".into()),
            album: Some("Album".into()),
            ..Default::default()
        }
    }

    #[test]
    fn good_tags_are_left_alone() {
        assert!(!needs_identification(Some(&full()), "03 - Other.flac"));
    }

    #[test]
    fn missing_tags_and_file_name_titles_are_weak() {
        assert!(needs_identification(None, "a.mp3"));
        let mut t = full();
        t.album = None;
        assert!(needs_identification(Some(&t), "a.mp3"));
        let mut t = full();
        t.title = Some("track 07".into());
        assert!(needs_identification(Some(&t), "Track 07.mp3"));
        let mut t = full();
        t.title = Some("Song".into());
        assert!(needs_identification(Some(&t), "01 - Song.mp3"));
    }

    #[test]
    fn a_musicbrainz_id_in_the_tags_means_good() {
        let t = MusicTags {
            mb_track_id: Some("b1a9c0e9-d987-4042-ae91-78d6a3267d69".into()),
            ..MusicTags::default()
        };
        assert!(!needs_identification(Some(&t), "x.mp3"));
    }

    #[test]
    fn the_threshold_decides() {
        assert_eq!(decide(&[]).0, AcoustState::NoMatch);
        assert_eq!(decide(&[c(0.49, "r", "t")]).0, AcoustState::NoMatch);
        assert_eq!(decide(&[c(0.5, "r", "t")]).0, AcoustState::Unsure);
        assert_eq!(decide(&[c(0.849, "r", "t")]).0, AcoustState::Unsure);
        assert_eq!(decide(&[c(0.85, "r", "t")]).0, AcoustState::Matched);
        assert_eq!(decide(&[c(f64::NAN, "r", "t")]).0, AcoustState::NoMatch);
    }

    #[test]
    fn the_best_candidate_wins_and_a_tie_of_different_songs_waits() {
        let (s, best) = decide(&[c(0.6, "x", "Low"), c(0.95, "y", "High")]);
        assert_eq!(s, AcoustState::Matched);
        assert_eq!(best.unwrap().recording_id, "y");
        let (s, _) = decide(&[c(0.95, "x", "One"), c(0.95, "y", "Two")]);
        assert_eq!(s, AcoustState::Unsure);
        // The same song as two recordings is no conflict.
        let (s, _) = decide(&[c(0.95, "x", "One"), c(0.95, "y", "one")]);
        assert_eq!(s, AcoustState::Matched);
    }

    #[test]
    fn probe_tags_are_read() {
        let j = r#"{"title":"T","genres":[]}"#;
        assert_eq!(tags_of_probe(Some(j)).unwrap().title.as_deref(), Some("T"));
        assert!(tags_of_probe(Some("nope")).is_none());
        assert!(tags_of_probe(None).is_none());
    }
}
