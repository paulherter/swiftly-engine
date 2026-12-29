//! Path-map suggestion (IMP-4, R3 WP7): compares the tail of up to 20 sample paths of the old
//! server with the engine's own file paths and proposes `(old prefix -> engine prefix)` pairs, so
//! the admin never types a mount name.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

/// How many sample paths are looked at.
pub const SAMPLES: usize = 20;
/// A pair needs this many equal trailing parts (file name plus one folder) to count.
const MIN_TAIL: usize = 2;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub from: String,
    pub to: String,
    /// How many samples agree on this pair.
    pub votes: u32,
    /// How many samples were looked at.
    pub sampled: u32,
}

fn parts(p: &str) -> Vec<&str> {
    p.split(['/', '\\']).filter(|c| !c.is_empty()).collect()
}

fn join(p: &[&str]) -> String {
    if p.is_empty() {
        String::new()
    } else {
        format!("/{}", p.join("/"))
    }
}

/// `samples`: paths from the old server (any order). `engine`: absolute file paths of the engine.
/// The most agreed pairs come first; a pair that changes nothing is dropped.
pub fn suggest(samples: &[String], engine: &[String]) -> Vec<Suggestion> {
    // Engine paths by lower-case file name.
    let mut by_name: HashMap<String, Vec<Vec<&str>>> = HashMap::new();
    for e in engine {
        let p = parts(e);
        if let Some(last) = p.last() {
            by_name.entry(last.to_lowercase()).or_default().push(p);
        }
    }
    // Evenly spread picks, so one folder does not decide alone.
    let n = samples.len().min(SAMPLES);
    let picked: Vec<&String> = (0..n)
        .map(|i| &samples[i * samples.len() / n.max(1)])
        .collect();
    let mut votes: BTreeMap<(String, String), u32> = BTreeMap::new();
    for s in &picked {
        let sp = parts(s);
        let Some(last) = sp.last() else { continue };
        let Some(cands) = by_name.get(&last.to_lowercase()) else {
            continue;
        };
        let mut best: Option<(usize, &Vec<&str>)> = None;
        let mut tie = false;
        for c in cands {
            let l = sp
                .iter()
                .rev()
                .zip(c.iter().rev())
                .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
                .count();
            if l < MIN_TAIL.min(sp.len()) {
                continue;
            }
            match best {
                Some((bl, _)) if l < bl => {}
                Some((bl, _)) if l == bl => tie = true,
                _ => {
                    best = Some((l, c));
                    tie = false;
                }
            }
        }
        let Some((l, c)) = best else { continue };
        if tie {
            continue;
        }
        let (from, to) = (join(&sp[..sp.len() - l]), join(&c[..c.len() - l]));
        if from != to {
            *votes.entry((from, to)).or_insert(0) += 1;
        }
    }
    let sampled = u32::try_from(picked.len()).unwrap_or(u32::MAX);
    let mut out: Vec<Suggestion> = votes
        .into_iter()
        .map(|((from, to), votes)| Suggestion {
            from,
            to,
            votes,
            sampled,
        })
        .collect();
    out.sort_by(|a, b| b.votes.cmp(&a.votes).then_with(|| a.from.cmp(&b.from)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn finds_the_mount_difference_per_library() {
        let src = v(&[
            "/media/movies/Heat (1995)/Heat.mkv",
            "/media/movies/Alien (1979)/Alien.mkv",
            "/media/tv/Show/Season 1/s01e01.mkv",
        ]);
        let eng = v(&[
            "/data/Filme/Heat (1995)/Heat.mkv",
            "/data/Filme/Alien (1979)/alien.mkv",
            "/data/Serien/Show/Season 1/s01e01.mkv",
        ]);
        let s = suggest(&src, &eng);
        assert_eq!(s[0].from, "/media/movies");
        assert_eq!(s[0].to, "/data/Filme");
        assert_eq!(s[0].votes, 2);
        assert_eq!(
            (s[1].from.as_str(), s[1].to.as_str()),
            ("/media/tv", "/data/Serien")
        );
    }

    #[test]
    fn same_paths_and_unknown_files_give_nothing() {
        let eng = v(&["/data/a/b.mkv"]);
        assert!(suggest(&v(&["/data/a/b.mkv"]), &eng).is_empty());
        assert!(suggest(&v(&["/x/y/zzz.mkv"]), &eng).is_empty());
        assert!(suggest(&[], &eng).is_empty());
    }
}
