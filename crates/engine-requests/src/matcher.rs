//! Picks the Soulseek folder that is the requested album (Soularr's logic, written fresh): one
//! user, one folder, every track present and unlocked, the track count and the summed length
//! of the album within 5 %, FLAC before MP3 320, a folder name that names the album. Pure
//! functions over parsed search responses, so golden result sets can pin the behaviour.

use std::collections::BTreeMap;

use crate::slskd::{PeerResponse, SearchFile, base_name};

/// The length of the summed tracks may differ this much from the album's (5 %).
pub const DURATION_TOLERANCE: f64 = 0.05;
/// An MP3 counts as "320" from this bit rate; VBR V0 lands around 245 and up.
const MP3_CBR_MIN: u32 = 320;
const MP3_VBR_MIN: u32 = 245;

/// What the album must look like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub title: String,
    pub artist: Option<String>,
    pub track_count: u32,
    /// Sum of the track lengths in ms; 0 = not known (the length check is skipped).
    pub total_ms: u64,
}

/// Which files may be taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    /// `flac`, `mp3`.
    pub formats: Vec<String>,
    /// Peers slower than this (bytes per second) are skipped; 0 = any.
    pub min_speed: u64,
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            formats: vec!["flac".into(), "mp3".into()],
            min_speed: 0,
        }
    }
}

/// Quality class of a folder; higher is better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Quality {
    Mp3 = 1,
    Flac = 2,
}

impl Quality {
    pub fn name(self) -> &'static str {
        match self {
            Quality::Mp3 => "mp3",
            Quality::Flac => "flac",
        }
    }
}

/// A folder of one user that matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub username: String,
    /// The folder as Soulseek names it.
    pub folder: String,
    pub quality: Quality,
    /// (Soulseek path, size) of every track, in track order.
    pub files: Vec<(String, u64)>,
    pub score: i64,
}

/// Why nothing matched, for the note and the wanted list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rejected {
    pub folders: u32,
    pub wrong_count: u32,
    pub wrong_length: u32,
    pub wrong_name: u32,
    pub wrong_format: u32,
    pub slow: u32,
    pub banned: u32,
    /// Single files outside the size limits (see [`TRACK_MAX_BYTES`]).
    pub wrong_size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Best first.
    pub picks: Vec<Pick>,
    pub rejected: Rejected,
    pub responses: usize,
}

/// A single track file bigger than this is never fetched (a FLAC track runs 20 to 60 MB; this
/// leaves room for hi-res and keeps a mislabelled file from filling the disk).
pub const TRACK_MAX_BYTES: u64 = 200 * 1024 * 1024;
/// A file smaller than this is no track.
pub const TRACK_MIN_BYTES: u64 = 100 * 1024;

/// What the one track must look like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackTarget {
    pub title: String,
    pub artist: Option<String>,
    /// 0 = not known (the length check is skipped).
    pub length_ms: u64,
}

fn norm(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_lowercase().collect::<String>()
            } else {
                " ".into()
            }
        })
        .collect::<String>()
}

fn words(s: &str) -> Vec<String> {
    norm(s)
        .split_whitespace()
        .filter(|w| !matches!(*w, "the" | "a" | "an" | "of" | "and" | "feat" | "ft"))
        .map(str::to_owned)
        .collect()
}

/// How many of the album's words appear in the folder path (0.0 to 1.0).
pub fn name_ratio(path: &str, title: &str) -> f64 {
    let want = words(title);
    if want.is_empty() {
        return 1.0;
    }
    let have: Vec<String> = words(path);
    let hit = want.iter().filter(|w| have.contains(w)).count();
    hit as f64 / want.len() as f64
}

fn quality_of(f: &SearchFile) -> Option<Quality> {
    match f.ext().as_str() {
        "flac" => Some(Quality::Flac),
        "mp3" => {
            let br = f.bit_rate?;
            let ok = if f.vbr == Some(true) {
                br >= MP3_VBR_MIN
            } else {
                br >= MP3_CBR_MIN
            };
            ok.then_some(Quality::Mp3)
        }
        _ => None,
    }
}

fn folder_of(path: &str) -> &str {
    path.rsplit_once(['\\', '/']).map_or("", |(d, _)| d)
}

/// `CD1`, `Disc 2`, `Disk 03`: a folder that is only a disc of its parent.
fn is_disc_folder(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    ["cd", "disc", "disk"].iter().any(|p| {
        n.strip_prefix(p).is_some_and(|rest| {
            let rest = rest.trim_start_matches([' ', '_', '-', '.']);
            !rest.is_empty() && rest.chars().take_while(char::is_ascii_digit).count() > 0
        })
    })
}

/// The folder that holds a file for grouping: a disc folder belongs to its parent.
fn group_of(path: &str) -> String {
    let d = folder_of(path);
    match d.rsplit_once(['\\', '/']) {
        Some((parent, last)) if is_disc_folder(last) => parent.to_owned(),
        _ => d.to_owned(),
    }
}

/// Track names sort in play order; disc folders come first by their own name.
fn order_key(path: &str) -> String {
    path.to_ascii_lowercase()
}

/// Scores every folder of every peer and returns the usable ones, best first.
pub fn rank(
    responses: &[PeerResponse],
    target: &Target,
    rules: &Rules,
    banned: &dyn Fn(&str) -> bool,
) -> Outcome {
    let mut rej = Rejected::default();
    let mut picks = Vec::new();
    for r in responses {
        if banned(&r.username) {
            rej.banned += 1;
            continue;
        }
        if r.upload_speed < rules.min_speed {
            rej.slow += 1;
            continue;
        }
        // Locked files of a folder make it unusable: the album is not whole for us.
        let mut folders: BTreeMap<String, Vec<&SearchFile>> = BTreeMap::new();
        let mut locked: BTreeMap<String, u32> = BTreeMap::new();
        for f in &r.files {
            folders.entry(group_of(&f.filename)).or_default().push(f);
        }
        for f in &r.locked {
            *locked.entry(group_of(&f.filename)).or_default() += 1;
        }
        for (folder, files) in folders {
            rej.folders += 1;
            let audio: Vec<&SearchFile> = files
                .into_iter()
                .filter(|f| matches!(f.ext().as_str(), "flac" | "mp3"))
                .collect();
            // One format per album: the best class that is allowed and has files.
            let best = audio
                .iter()
                .filter_map(|f| quality_of(f))
                .filter(|q| {
                    rules
                        .formats
                        .iter()
                        .any(|a| a.eq_ignore_ascii_case(q.name()))
                })
                .max();
            let Some(q) = best else {
                rej.wrong_format += 1;
                continue;
            };
            let mut chosen: Vec<&SearchFile> = audio
                .into_iter()
                .filter(|f| quality_of(f) == Some(q))
                .collect();
            // The same file name twice (a copy in a sub folder) is one track.
            chosen.sort_by_key(|f| order_key(&f.filename));
            chosen.dedup_by(|a, b| base_name(&a.filename) == base_name(&b.filename));
            let missing = locked.get(&folder).copied().unwrap_or(0);
            if missing > 0 || u32::try_from(chosen.len()).ok() != Some(target.track_count) {
                rej.wrong_count += 1;
                continue;
            }
            // Name: the artist or the album must be named by the folder or its parent path.
            let ratio = name_ratio(&folder, &target.title);
            if ratio < 0.6 {
                rej.wrong_name += 1;
                continue;
            }
            let lengths: Option<u64> = chosen
                .iter()
                .map(|f| f.length.map(|l| u64::from(l) * 1000))
                .sum();
            let mut deviation = 0.0;
            if target.total_ms > 0
                && let Some(sum) = lengths
            {
                deviation = (sum as f64 - target.total_ms as f64).abs() / target.total_ms as f64;
                if deviation > DURATION_TOLERANCE {
                    rej.wrong_length += 1;
                    continue;
                }
            }
            // Quality dominates, then a free slot and speed, a short queue, the best length fit,
            // and a known length over an unknown one.
            let mut score = i64::from(q as u8) * 100_000;
            score += if r.free_slot { 10_000 } else { 0 };
            score += i64::try_from(r.upload_speed / 1024)
                .unwrap_or(i64::MAX)
                .min(9_000);
            score -= i64::try_from(r.queue_length).unwrap_or(i64::MAX).min(5_000);
            score -= (deviation * 1000.0) as i64;
            if lengths.is_none() && target.total_ms > 0 {
                score -= 500;
            }
            score += (ratio * 100.0) as i64;
            // The better bit rate (or bit depth) first; it never outweighs the quality class.
            let rates: Vec<u32> = chosen.iter().filter_map(|f| f.bit_rate).collect();
            if !rates.is_empty() {
                let avg = rates.iter().map(|r| u64::from(*r)).sum::<u64>() / rates.len() as u64;
                score += i64::try_from(avg / 10).unwrap_or(0).min(150);
            }
            if chosen.iter().all(|f| f.bit_depth.is_some_and(|d| d >= 24)) {
                score += 20;
            }
            picks.push(Pick {
                username: r.username.clone(),
                folder,
                quality: q,
                files: chosen
                    .iter()
                    .map(|f| (f.filename.clone(), f.size))
                    .collect(),
                score,
            });
        }
    }
    picks.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.username.cmp(&b.username))
    });
    Outcome {
        picks,
        rejected: rej,
        responses: responses.len(),
    }
}

/// Words that make a file another version of the song; a file that has one the title lacks is
/// not taken.
const VERSION_WORDS: [&str; 8] = [
    "live",
    "remix",
    "karaoke",
    "instrumental",
    "acoustic",
    "demo",
    "cover",
    "tribute",
];

fn file_stem(path: &str) -> &str {
    let b = base_name(path);
    b.rsplit_once('.').map_or(b, |(s, _)| s)
}

/// Picks single files for a track request: one user, one unlocked file, the title named by the
/// file name, the artist named by the path, the length within 5 %, a size inside the limits,
/// FLAC before MP3 320. Each pick holds exactly one file; the same ordering as [`rank`].
pub fn rank_track(
    responses: &[PeerResponse],
    target: &TrackTarget,
    rules: &Rules,
    banned: &dyn Fn(&str) -> bool,
) -> Outcome {
    let mut rej = Rejected::default();
    let mut picks = Vec::new();
    let want_versions: Vec<String> = words(&target.title);
    for r in responses {
        if banned(&r.username) {
            rej.banned += 1;
            continue;
        }
        if r.upload_speed < rules.min_speed {
            rej.slow += 1;
            continue;
        }
        for f in &r.files {
            rej.folders += 1;
            let Some(q) = quality_of(f).filter(|q| {
                rules
                    .formats
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(q.name()))
            }) else {
                rej.wrong_format += 1;
                continue;
            };
            if f.size < TRACK_MIN_BYTES || f.size > TRACK_MAX_BYTES {
                rej.wrong_size += 1;
                continue;
            }
            let stem = file_stem(&f.filename);
            let ratio = name_ratio(stem, &target.title);
            let other_version = words(stem)
                .iter()
                .any(|w| VERSION_WORDS.contains(&w.as_str()) && !want_versions.contains(w));
            let artist_ok = target
                .artist
                .as_deref()
                .is_none_or(|a| name_ratio(&f.filename, a) >= 0.5);
            if ratio < 0.99 || other_version || !artist_ok {
                rej.wrong_name += 1;
                continue;
            }
            let mut deviation = 0.0;
            let mut known = false;
            if target.length_ms > 0
                && let Some(l) = f.length
            {
                known = true;
                deviation = (f64::from(l) * 1000.0 - target.length_ms as f64).abs()
                    / target.length_ms as f64;
                if deviation > DURATION_TOLERANCE {
                    rej.wrong_length += 1;
                    continue;
                }
            }
            let mut score = i64::from(q as u8) * 100_000;
            score += if r.free_slot { 10_000 } else { 0 };
            score += i64::try_from(r.upload_speed / 1024)
                .unwrap_or(i64::MAX)
                .min(9_000);
            score -= i64::try_from(r.queue_length).unwrap_or(i64::MAX).min(5_000);
            score -= (deviation * 1000.0) as i64;
            if !known && target.length_ms > 0 {
                score -= 500;
            }
            if let Some(br) = f.bit_rate {
                score += i64::from(br / 10).min(150);
            }
            picks.push(Pick {
                username: r.username.clone(),
                folder: folder_of(&f.filename).to_owned(),
                quality: q,
                files: vec![(f.filename.clone(), f.size)],
                score,
            });
        }
    }
    picks.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.username.cmp(&b.username))
            .then_with(|| a.files.cmp(&b.files))
    });
    Outcome {
        picks,
        rejected: rej,
        responses: responses.len(),
    }
}

/// The text Soulseek is asked: artist and album words, punctuation out (a leading `-` would
/// exclude a word in Soulseek's search syntax).
pub fn search_text(artist: Option<&str>, title: &str) -> String {
    let mut parts = Vec::new();
    if let Some(a) = artist {
        parts.push(norm(a));
    }
    parts.push(norm(title));
    parts
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect()
}

/// One sentence for the wanted list on why nothing matched.
pub fn why_not(o: &Outcome) -> (&'static str, String) {
    let r = &o.rejected;
    if o.responses == 0 {
        return ("no_results", "Soulseek found nothing for this album".into());
    }
    if r.folders == 0 && r.banned + r.slow > 0 {
        return (
            "no_match",
            "Only peers that are paused or too slow had it".into(),
        );
    }
    let mut parts = Vec::new();
    if r.wrong_count > 0 {
        parts.push(format!(
            "{} folders with the wrong track count or locked files",
            r.wrong_count
        ));
    }
    if r.wrong_length > 0 {
        parts.push(format!("{} with a different length", r.wrong_length));
    }
    if r.wrong_name > 0 {
        parts.push(format!("{} with another album name", r.wrong_name));
    }
    if r.wrong_format > 0 {
        parts.push(format!(
            "{} in a format that is not allowed",
            r.wrong_format
        ));
    }
    let detail = if parts.is_empty() {
        "no folder fits".to_owned()
    } else {
        parts.join(", ")
    };
    (
        "no_match",
        format!("Found {} peers, but {detail}", o.responses),
    )
}

/// One sentence for the wanted list on why no single file fit a track request.
pub fn why_not_track(o: &Outcome) -> (&'static str, String) {
    let r = &o.rejected;
    if o.responses == 0 {
        return ("no_results", "Soulseek found nothing for this track".into());
    }
    if r.folders == 0 && r.banned + r.slow > 0 {
        return (
            "no_match",
            "Only peers that are paused or too slow had it".into(),
        );
    }
    let mut parts = Vec::new();
    for (n, what) in [
        (r.wrong_name, "with another name or version"),
        (r.wrong_length, "with a different length"),
        (r.wrong_format, "in a format that is not allowed"),
        (r.wrong_size, "of an odd size"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {what}"));
        }
    }
    let detail = if parts.is_empty() {
        "no file fits".to_owned()
    } else {
        parts.join(", ")
    };
    (
        "no_match",
        format!("Found {} peers, but {detail}", o.responses),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disc_folders_and_names() {
        assert!(is_disc_folder("CD1"));
        assert!(is_disc_folder("Disc 02"));
        assert!(is_disc_folder("disk_3"));
        assert!(!is_disc_folder("Discovery"));
        assert!(!is_disc_folder("cd"));
        assert_eq!(group_of("a\\b\\CD2\\x.flac"), "a\\b");
        assert_eq!(group_of("a\\b\\x.flac"), "a\\b");
        assert!((name_ratio("Music\\Radiohead\\OK Computer", "OK Computer") - 1.0).abs() < 1e-9);
        assert!(name_ratio("Music\\Radiohead\\Pablo Honey", "OK Computer") < 0.6);
    }

    #[test]
    fn search_text_drops_punctuation() {
        assert_eq!(
            search_text(Some("AC/DC"), "Back In Black (Remastered)"),
            "ac dc back in black remastered"
        );
        assert_eq!(search_text(None, "-Weird- Title!"), "weird title");
    }
}
