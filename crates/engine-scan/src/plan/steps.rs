//! The plan of a music library in steps: a large one reads its tags for an hour, and the first
//! artists and albums are there long before. The folders come in the order of their paths, and
//! all steps together make the plan that one step over all of them makes: whether an album is a
//! compilation is decided within a folder, and the steps never cut a folder.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use engine_domain::MusicTags;
use swiftly_naming::{self as naming, RelPath};

use super::{
    Builder, CueInput, LeafFile, Plan, album_norm, cue_slices, has_lyric_sidecar, music, music_cue,
    rel_path, various_albums,
};
use crate::walk::DirListing;

type Tags = HashMap<(PathBuf, String), MusicTags>;

/// One audio file of a music library.
pub(super) fn song(
    b: &mut Builder,
    rel: &RelPath,
    lf: LeafFile,
    listing: &DirListing,
    tags: &Tags,
    cues: &CueInput,
    various: &HashSet<(PathBuf, String)>,
) {
    let name = lf.file.name.clone();
    let t = tags.get(&(listing.path.clone(), name.clone()));
    let is_va = t.is_some_and(|t| various.contains(&(listing.path.clone(), album_norm(t))));
    let sidecar = has_lyric_sidecar(&name, &listing.files);
    match cue_slices(cues, listing, &name) {
        Some((sheet, slices)) => music_cue(b, rel, lf, t, &sheet, slices),
        None => music(b, rel, lf, t, sidecar, None, is_va),
    }
}

pub(crate) struct MusicSteps {
    /// Keeps every container and the keys of all tracks: a second copy of a track is known as one
    /// in a later step too.
    b: Builder,
}

impl MusicSteps {
    pub fn new(roots: &[PathBuf]) -> Self {
        MusicSteps {
            b: Builder {
                roots: roots.to_vec(),
                ..Builder::default()
            },
        }
    }

    /// The tracks of these folders, with the artists and albums that are new or got more ids.
    pub fn add(&mut self, listings: &[&DirListing], tags: &Tags, cues: &CueInput) -> Plan {
        let b = &mut self.b;
        let before: Vec<usize> = b
            .plan
            .containers
            .iter()
            .map(|c| c.provider_ids.len())
            .collect();
        let various = various_albums(listings, tags);
        let roots = b.roots.clone();
        for listing in listings {
            for f in &listing.files {
                if f.kind != naming::FileKind::Audio {
                    continue;
                }
                let Some(rel) = rel_path(&roots, &listing.path, &f.name) else {
                    continue;
                };
                if naming::is_ignored_path(&rel) {
                    continue;
                }
                let lf = LeafFile {
                    dir: listing.path.clone(),
                    file: f.clone(),
                    part_no: None,
                    version_label: None,
                };
                song(b, &rel, lf, listing, tags, cues, &various);
            }
        }
        let changed = b.plan.containers.iter().enumerate();
        let containers = changed
            .filter(|(i, c)| before.get(*i).is_none_or(|n| c.provider_ids.len() > *n))
            .map(|(_, c)| c.clone())
            .collect();
        Plan {
            containers,
            leaves: std::mem::take(&mut b.plan.leaves),
            extra_cands: std::mem::take(&mut b.plan.extra_cands),
            unmatched: std::mem::take(&mut b.plan.unmatched),
            extras: std::mem::take(&mut b.plan.extras),
        }
    }
}

/// How many audio files the first step holds, and the largest one. The first is small: something
/// shows after a few seconds.
pub(crate) const FIRST_STEP: usize = 60;
const LARGEST_STEP: usize = 1000;

/// Where the steps over these folders end. The discs of an album stay together.
pub(crate) fn cuts(listings: &[&DirListing], first: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let (mut most, mut songs) = (first, 0usize);
    for (i, l) in listings.iter().enumerate() {
        let audio = l.files.iter().filter(|f| f.kind == naming::FileKind::Audio);
        songs += audio.count();
        let same_album = listings.get(i + 1).is_some_and(|n| {
            let disc = |l: &DirListing| {
                l.path
                    .file_name()
                    .is_some_and(|n| naming::is_disc_dir(&n.to_string_lossy()))
            };
            disc(n)
                && (l.path.parent() == n.path.parent() || n.path.parent() == Some(l.path.as_path()))
        });
        if songs >= most && !same_album {
            out.push(i + 1);
            (most, songs) = ((most * 2).min(LARGEST_STEP), 0);
        }
    }
    if out.last() != Some(&listings.len()) && !listings.is_empty() {
        out.push(listings.len());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{self, Container, Leaf};
    use crate::walk::WalkFile;
    use engine_domain::LibraryKind;

    fn folder(path: &str, songs: &[&str]) -> DirListing {
        let file = |n: &&str| WalkFile {
            name: (*n).to_owned(),
            size: 1,
            mtime_ns: 1,
            created_ms: 1,
            inode: 0,
            kind: naming::FileKind::Audio,
        };
        DirListing {
            path: PathBuf::from(path),
            mtime_ns: 1,
            dev: 0,
            subdirs: 0,
            files: songs.iter().map(file).collect(),
            fingerprint: 1,
        }
    }

    fn tag(artist: &str, album: &str, no: u32) -> MusicTags {
        MusicTags {
            artist: Some(artist.into()),
            album: Some(album.into()),
            title: Some(format!("Song {no}")),
            track: Some(no),
            ..MusicTags::default()
        }
    }

    type Shown = (String, Option<String>, String, Vec<String>, usize);

    fn shown(c: &[Container], l: &[Leaf]) -> Vec<Shown> {
        let mut out: Vec<Shown> = c
            .iter()
            .map(|c| {
                let ids = c.provider_ids.iter().map(|p| p.1.clone()).collect();
                (c.content.clone(), c.parent.clone(), c.title.clone(), ids, 0)
            })
            .collect();
        out.extend(l.iter().map(|l| {
            let (content, parent) = (l.content.clone(), l.parent.clone());
            (content, parent, l.title.clone(), Vec::new(), l.files.len())
        }));
        out.sort();
        out
    }

    /// A sampler without an album artist, a box with a guest on its second disc, the same track
    /// twice, and an artist whose number is known only from the second album.
    #[test]
    fn steps_make_the_same_plan_as_one_read() {
        let all = [
            folder("/m/Abba/One", &["1.mp3", "2.mp3"]),
            folder("/m/Abba/Two", &["3.mp3"]),
            folder("/m/Box/CD1", &["4.mp3"]),
            folder("/m/Box/CD2", &["5.mp3", "6.mp3"]),
            folder("/m/Copy of One", &["7.mp3"]),
            folder("/m/Sampler", &["8.mp3", "9.mp3"]),
        ];
        let known = |mut t: MusicTags| {
            t.mb_artist_id = Some("abba-id".into());
            t
        };
        let boxed = |artist: &str, no| MusicTags {
            album_artist: Some("Queen".into()),
            ..tag(artist, "Box", no)
        };
        let tags: Vec<(&str, &str, MusicTags)> = vec![
            ("/m/Abba/One", "1.mp3", tag("Abba", "One", 1)),
            ("/m/Abba/One", "2.mp3", tag("Abba", "One", 2)),
            ("/m/Abba/Two", "3.mp3", known(tag("Abba", "Two", 1))),
            ("/m/Box/CD1", "4.mp3", boxed("Queen", 1)),
            ("/m/Box/CD2", "5.mp3", boxed("Queen", 1)),
            ("/m/Box/CD2", "6.mp3", boxed("David Bowie", 2)),
            ("/m/Copy of One", "7.mp3", tag("Abba", "One", 1)),
            ("/m/Sampler", "8.mp3", tag("Cher", "Hits", 1)),
            ("/m/Sampler", "9.mp3", tag("Sting", "Hits", 2)),
        ];
        let tags: Tags = tags
            .into_iter()
            .map(|(d, n, t)| ((PathBuf::from(d), n.to_owned()), t))
            .collect();
        let roots = [PathBuf::from("/m")];
        let refs: Vec<&DirListing> = all.iter().collect();
        let cues = CueInput::default();
        let whole = plan::build(LibraryKind::Music, true, &roots, &refs, &tags, &cues);
        let whole = shown(&whole.containers, &whole.leaves);
        assert_eq!(whole.iter().filter(|c| c.2 == "Various Artists").count(), 1);
        for size in 1..=all.len() {
            let mut steps = MusicSteps::new(&roots);
            let mut containers: HashMap<String, Container> = HashMap::new();
            let mut leaves = Vec::new();
            for part in refs.chunks(size) {
                let p = steps.add(part, &tags, &cues);
                containers.extend(p.containers.into_iter().map(|c| (c.content.clone(), c)));
                leaves.extend(p.leaves);
            }
            let containers: Vec<Container> = containers.into_values().collect();
            assert_eq!(shown(&containers, &leaves), whole, "{size} folders a step");
        }
    }

    #[test]
    fn steps_grow_and_never_cut_an_album() {
        let songs: Vec<String> = (0..10).map(|n| format!("{n}.mp3")).collect();
        let songs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let mut all: Vec<DirListing> = (0..400)
            .map(|n| folder(&format!("/m/A/{n:03}"), &songs))
            .collect();
        let refs =
            |all: &'_ [DirListing]| -> Vec<usize> { cuts(&all.iter().collect::<Vec<_>>(), 60) };
        assert_eq!(refs(&all), [6, 18, 42, 90, 186, 286, 386, 400]);
        // The sixth folder and those after it are the discs of one box.
        for (n, l) in all.iter_mut().enumerate().skip(4).take(20) {
            l.path = PathBuf::from(format!("/m/A/004/CD{}", n - 3));
        }
        assert_eq!(refs(&all)[0], 24);
        assert!(refs(&[]).is_empty());
        assert_eq!(refs(&all[..1]), [1]);
    }
}
