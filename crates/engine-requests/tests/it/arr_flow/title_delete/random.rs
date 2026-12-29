//! Made folders of shows and films from fixed seeds, looked at and deleted like a person does it: some seasons or versions, with all
//! ticks, some or none. The disk is compared before and after. `making` makes the folders, `reading` says what the real services
//! would take along with a video.
//!
//! `TITLE_RANDOM=seed:123,456` plays these folders, `TITLE_RANDOM=rounds:5000` more of them, `TITLE_RANDOM=names` prints a new `names.json`
//! (from the Mac: `check-remote.sh nextest run --config 'env.TITLE_RANDOM="seed:123"' …`).

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use std::path::PathBuf;

use tokio::task::JoinSet;

use super::*;
use making::{Parse, Part, SPECIAL, Scene, Ticks, Video, ordinary};
use reading::{Reading, looked_at, read};

mod making;
mod reading;

const ROUNDS: u64 = 200;
/// Rounds under way at once: most of their time is waiting.
const AT_ONCE: usize = 48;

/// How a round ended when nothing was wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum End {
    /// No part of it can be deleted.
    Locked,
    /// Refused, though nothing was missing.
    Refused,
    /// A tick was needed and not given: refused.
    Unticked,
    /// Files went, after a tick.
    Ticked,
    /// Files went, and nothing had to be ticked.
    Plain,
    /// It began and says that it did not finish.
    Unfinished,
}

/// What must never be.
#[derive(Debug, Clone)]
struct Wrong {
    what: &'static str,
    more: String,
}

fn wrong<T>(what: &'static str, more: impl std::fmt::Debug) -> Result<T, Wrong> {
    let more = format!("{more:?}");
    Err(Wrong { what, more })
}

/// The same choice for the same thing, however much of the folder is left.
fn chance(seed: u64, of: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    (seed, of).hash(&mut h);
    h.finish() % 100
}

fn walk(dir: &Path, top: &Path, out: &mut BTreeSet<String>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            walk(&p, top, out);
        } else {
            out.insert(p.strip_prefix(top).unwrap().to_str().unwrap().to_owned());
        }
    }
}

fn below<'a>(path: &'a str, home: &str) -> Option<&'a str> {
    path.strip_prefix(home)?.strip_prefix('/')
}

/// A folder of preview pictures is one entry.
fn is_or_in(path: &str, entry: &str) -> bool {
    path == entry || below(path, entry).is_some()
}

/// What the engine may leave out on Sonarr's word.
fn is_media(path: &str) -> bool {
    let low = path.to_lowercase();
    let ends = [".jpg", ".png", ".mp3", "/season.nfo"];
    ends.iter().any(|e| low.ends_with(e))
}

/// Letters and digits only, as Sonarr compares titles.
fn bare(s: &str) -> String {
    let low = s.to_lowercase();
    low.chars().filter(|c| c.is_alphanumeric()).collect()
}

impl Scene {
    fn of(&self, at: usize) -> impl Iterator<Item = &Video> {
        self.videos.iter().filter(move |v| v.at == Some(at))
    }

    /// The episodes a service finds in the name of a file.
    fn episodes(&self, path: &str) -> Vec<Part> {
        let all = || {
            let l = self.seasons.iter();
            l.flat_map(|(s, n)| (1..=*n).map(|e| (*s, e)))
        };
        match read(path) {
            Some(Reading::Episodes(s, l)) => {
                all().filter(|p| p.0 == s && l.contains(&p.1)).collect()
            }
            Some(Reading::Season(s)) => all().filter(|p| p.0 == s).collect(),
            Some(Reading::Absolute(l)) => {
                let is = |p: &Part| self.count(*p).is_some_and(|n| l.contains(&n));
                all().filter(is).collect()
            }
            Some(Reading::Day) => Vec::new(),
            None if bare(path.rsplit('/').next().unwrap()).contains(&bare(SPECIAL)) => {
                all().filter(|p| *p == (0, 1)).collect()
            }
            None => Vec::new(),
        }
    }

    /// The video of the service `at` that the file `path` goes with.
    fn kept_with(&self, path: &str, at: usize) -> Option<&Video> {
        if !looked_at(below(path, &self.homes[at])?, self.film) {
            return None;
        }
        if self.film {
            return self.of(at).next();
        }
        if let Some(v) = self.moved_to(path, at) {
            return Some(v);
        }
        let of = |p: &Part| self.of(at).find(|v| v.sonarr.contains(p));
        let l: Vec<Option<&Video>> = self.episodes(path).iter().map(of).collect();
        let first = (*l.first()?)?;
        // Episodes of two files, or one without any: the service leaves it alone.
        l.iter()
            .all(|v| v.is_some_and(|v| v.path == first.path))
            .then_some(first)
    }

    /// An episode got another number after its subtitle was taken in: by its records Sonarr keeps the file with some other video, whatever
    /// it reads in the name today, and tells nobody. Seen at the real one (`real-services.py`, y11). Only what it reads something in can
    /// ever have got there, and what is called like a video beside it goes on belonging to that one.
    fn moved_to(&self, path: &str, at: usize) -> Option<&Video> {
        let called_like = |v: &Video| {
            let stem = v.path.rsplit_once('.').map_or(v.path.as_str(), |(s, _)| s);
            path.strip_prefix(stem)
                .is_some_and(|rest| rest.starts_with(['.', '-']))
        };
        if self.usual
            || chance(self.seed, ("moved", path)) >= 10
            || read(path).is_none()
            || self.videos.iter().any(called_like)
        {
            return None;
        }
        let l: Vec<&Video> = self.of(at).collect();
        l.get(chance(self.seed, ("to", path)) as usize % l.len().max(1))
            .copied()
    }

    /// The folder of the title in the service a part of this quality is of.
    fn home(&self, quality: &str) -> &str {
        &self.homes[usize::from(quality == "4k" && self.homes.len() > 1)]
    }

    /// The very files or folders below `home` that a shown path means: from that folder on, or from one above it when two files would
    /// be shown alike. The whole path counts, never its end.
    fn meant(home: &str, shown: &str, root: &Path, before: &BTreeSet<String>) -> BTreeSet<String> {
        let home = root.join(home);
        let from = home.ancestors().map(|a| a.join(shown));
        let from = from.filter(|p| *p != home && p.starts_with(&home));
        let of = from.map(|p| p.strip_prefix(root).unwrap().to_str().unwrap().to_owned());
        of.filter(|p| before.iter().any(|b| is_or_in(b, p)))
            .collect()
    }

    fn quality(&self, v: &Video) -> &'static str {
        let four = v.at.map_or(v.width >= 3840, |at| at == 1);
        if four { "4k" } else { "hd" }
    }

    /// Everything the service and the library say it is.
    fn seasons_of<'a>(&self, v: &'a Video) -> impl Iterator<Item = u32> + 'a {
        v.sonarr
            .iter()
            .filter(|_| v.at.is_some())
            .chain(&v.library)
            .map(|p| p.0)
    }

    /// Puts it on the disk, into the library and into the services.
    fn build(&self, r: &Rig) -> (Disk, Id) {
        let kind = if self.film {
            ArrKind::Radarr
        } else {
            ArrKind::Sonarr
        };
        let mut worlds = vec![Arc::clone(&r.world)];
        if self.homes.len() > 1 {
            worlds.push(uhd(r, kind));
        }
        let d = Disk::new(r);
        let title = if self.film {
            d.film(r)
        } else {
            drop(d.show(r, &[]));
            show_id(r)
        };
        let mut items: BTreeMap<Part, Id> = BTreeMap::new();
        let known = self.videos.iter().filter(|v| !v.stranger);
        let known: BTreeSet<Part> = known.filter_map(|v| v.library).collect();
        let mut above: BTreeMap<u32, Id> = BTreeMap::new();
        for (n, e) in known {
            if self.film {
                items.insert((n, e), title);
                continue;
            }
            let s = *above.entry(n).or_insert_with(|| {
                let s = d.item(r, "season", &format!("show-{n}"), Some(title), json!({}));
                sql(r, move |c| {
                    let q = "INSERT INTO season(item_id,number) VALUES (?1,?2)";
                    c.execute(q, rusqlite::params![raw(s), n]).unwrap();
                });
                s
            });
            let i = d.item(r, "episode", &format!("show-{n}-{e}"), Some(s), json!({}));
            sql(r, move |c| {
                let q = "INSERT INTO episode(item_id,number,season_number) VALUES (?1,?2,?3)";
                c.execute(q, rusqlite::params![raw(i), e, n]).unwrap();
            });
            items.insert((n, e), i);
        }
        for v in &self.videos {
            let item = v.library.map(|p| {
                if v.stranger {
                    d.item(r, "movie", &format!("another {}", v.path), None, json!({}))
                } else {
                    items[&p]
                }
            });
            match item {
                Some(i) => drop(d.file(r, i, &v.path, v.width)),
                None => write(&d.root.join(&v.path), v.width as usize),
            }
        }
        for (i, p) in self.beside.iter().enumerate() {
            let to = d.root.join(p);
            if self.links.contains(p) {
                std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                std::os::unix::fs::symlink(d.root.join("other.txt"), to).unwrap();
            } else {
                write(
                    &to,
                    if self.big.contains(p) {
                        1_100_000
                    } else {
                        i + 1
                    },
                );
            }
        }
        for (at, w) in worlds.iter().enumerate() {
            self.tell(&mut w.lock().unwrap(), at, &d.root);
        }
        (d, title)
    }

    /// What the service `at` knows, and what goes with each of its files.
    fn tell(&self, w: &mut World, at: usize, root: &Path) {
        if self.of(at).next().is_none() {
            return;
        }
        let home = json!(root.join(&self.homes[at]));
        let number = if self.film {
            w.add(
                "movie",
                json!({"tmdbId": 603, "title": "Film", "monitored": true}),
            )
        } else {
            let row = |n: &u32| json!({"seasonNumber": n, "monitored": true});
            let l: Vec<Value> = self.seasons.keys().map(row).collect();
            w.add(
                "series",
                json!({"tvdbId": 371_980, "title": "Show", "monitored": true, "seasons": l}),
            )
        };
        for v in self.of(at) {
            let path = root.join(&v.path);
            w.import(number, &v.sonarr, path.to_str().unwrap(), How::ByHand);
        }
        for e in w.episodes.values_mut() {
            let n = |k: &str| e[k].as_u64().unwrap() as u32;
            let part = (n("seasonNumber"), n("episodeNumber"));
            e["title"] = json!(if part == (0, 1) { SPECIAL } else { "TBA" });
            if let Some(n) = self.count(part) {
                e["absoluteEpisodeNumber"] = json!(n);
            }
        }
        let all = if self.film {
            &mut w.movies
        } else {
            &mut w.series
        };
        all.get_mut(&number).unwrap()["path"] = home;
        let mut along: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
        for p in &self.beside {
            if let Some(v) = self.kept_with(p, at) {
                along
                    .entry(root.join(&v.path))
                    .or_default()
                    .push(root.join(p));
            }
        }
        if self.film {
            let file = w.files[0]["id"].clone();
            let rel = |p: &PathBuf| {
                p.strip_prefix(root.join(&self.homes[at]))
                    .unwrap()
                    .to_owned()
            };
            let row = |p| json!({"movieId": number, "movieFileId": file, "relativePath": rel(p)});
            w.extras = Some(along.values().flatten().map(row).collect());
        }
        w.no_parse = matches!(self.parse, Parse::Missing);
        // In half of the rounds with bad answers it reads its own files right all the same: then only the answer about the file is bad.
        let own: BTreeSet<String> = (w.files.iter())
            .filter(|_| chance(self.seed, "own") < 50)
            .filter_map(|f| f["path"].as_str().map(str::to_owned))
            .collect();
        w.on_parse = match self.parse {
            Parse::Answers => Some(Box::new(parsed)),
            Parse::Fails => Some(Box::new(|_| (500, json!({"message": "made to fail"})))),
            Parse::Missing => None,
            Parse::Partly => {
                let seed = self.seed;
                Some(Box::new(move |p| {
                    // The folder has another name every time.
                    let name = p.rsplit('/').next().unwrap();
                    if chance(seed, name) < 30 {
                        (500, json!({"message": "made to fail"}))
                    } else {
                        parsed(p)
                    }
                }))
            }
            Parse::Lies => Some(Box::new(|p| {
                if is_media(p) {
                    (200, json!({"title": "x"}))
                } else {
                    parsed(p)
                }
            })),
            Parse::Empty => Some(Box::new(move |p| {
                if own.contains(p) {
                    return parsed(p);
                }
                (200, json!({}))
            })),
            Parse::Stale => Some(Box::new(move |p| {
                if own.contains(p) {
                    return parsed(p);
                }
                let (status, mut v) = parsed(p);
                v["title"] = json!("another");
                v["customFormatScore"] = json!(0);
                (status, v)
            })),
        };
        let later = chance(self.seed, "later") < 50;
        w.on_delete = Some(Box::new(move |p| {
            std::fs::remove_file(p).unwrap();
            let along = along.get(Path::new(p)).cloned().unwrap_or_default();
            let take = move || {
                for x in along {
                    let _ = std::fs::remove_file(x);
                }
            };
            // The real ones do it after their answer (`HandleAsync`).
            if later {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(400));
                    take();
                });
            } else {
                take();
            }
        }));
    }

    async fn play(&self) -> Result<End, Wrong> {
        let r = rig();
        let (d, title) = self.build(&r);
        let all = no_limits();
        let see = async || {
            let p = r.svc.preview_title(&r.admin, title, &all).await;
            p.map_err(|e| format!("{e:?}"))
        };
        let p = match see().await {
            Ok(p) => p,
            Err(e) => return wrong("no preview", e),
        };
        let again = see().await;
        if format!("{:?}", Ok::<_, String>(&p)) != format!("{:?}", again.as_ref()) {
            return wrong(
                "a second look at the same folder says something else",
                (p, again),
            );
        }
        if self.usual && (p.parts.iter().any(|x| !x.possible) || !to_tick(&p).is_empty()) {
            return wrong("a usual folder is locked or needs a tick", brief(&p));
        }
        let can: Vec<&PartView> = p.parts.iter().filter(|x| x.possible).collect();
        if can.is_empty() {
            return Ok(End::Locked);
        }
        let mut chosen: Vec<&PartView> = can.clone();
        chosen.retain(|x| chance(self.seed, (x.season, x.quality)) < 50);
        if chosen.is_empty() {
            chosen.clone_from(&can);
        }
        if let Some(x) = self.unnamed_trailer(&can) {
            return wrong(
                "a trailer is neither listed nor named, without a clear nothing",
                (x, brief(&p)),
            );
        }
        let ids: Vec<String> = chosen.iter().map(|x| x.id.clone()).collect();
        let list = listed(&p, &ids);
        let ticked = |x: &Listed| match self.ticks {
            Ticks::All => true,
            Ticks::Some => chance(self.seed, &x.path) < 70,
            Ticks::None => false,
        };
        let (given, missing): (Vec<Listed>, Vec<Listed>) = list
            .iter()
            .cloned()
            .partition(|x| !x.needs_tick || ticked(x));
        let files: Vec<String> = given.iter().map(|x| x.id.clone()).collect();

        let (mut before, mut after) = (BTreeSet::new(), BTreeSet::new());
        walk(&d.root, &d.root, &mut before);
        let done = r
            .svc
            .delete_title(&r.admin, title, &p.fingerprint, &ids, &files, &no_limits())
            .await;
        walk(&d.root, &d.root, &mut after);
        let gone: Vec<&String> = before.difference(&after).collect();
        let picked: Vec<_> = chosen.iter().map(|x| (x.season, x.quality)).collect();

        // Every entry of a list is one file, below the folder of the title in the service of its part.
        let mut places: BTreeMap<&str, String> = BTreeMap::new();
        for (x, l) in chosen
            .iter()
            .flat_map(|x| x.list.iter().map(move |l| (x, l)))
        {
            let mut all = Self::meant(self.home(x.quality), &l.path, &d.root, &before);
            let (Some(one), None) = (all.pop_first(), all.pop_first()) else {
                return wrong("a path of a list is not one file", (l, brief(&p)));
            };
            if places.insert(&l.id, one.clone()).is_some_and(|o| o != one) {
                return wrong("one entry stands for two files", (l, brief(&p)));
            }
        }
        let homes: BTreeSet<&str> = picked.iter().map(|(_, q)| self.home(q)).collect();
        let named = |path: &str, l: &[&String]| l.iter().any(|x| is_or_in(path, x));
        let of = |v: &Video| {
            let hit = |s: Option<u32>| picked.iter().any(|(n, q)| *n == s && *q == self.quality(v));
            if self.film {
                hit(None)
            } else {
                self.seasons_of(v).any(|s| hit(Some(s)))
            }
        };
        let may: Vec<&String> = list.iter().map(|l| &places[l.id.as_str()]).collect();
        // Sonarr said that it reads nothing in it, and that was a lie: the only one that may go unlisted. The answer has to say so, below.
        let lied =
            |x: &str| self.parse == Parse::Lies && !self.film && is_media(x) && read(x).is_some();
        if let Some(x) = gone.iter().find(|x| !named(x, &may) && !lied(x)) {
            return wrong(
                "went and was not in the list of the chosen parts",
                (x, picked, brief(&p)),
            );
        }
        let of_others = given.iter().filter(|x| !x.needs_tick);
        let mut of_others = of_others.filter(|x| {
            let p = &places[x.id.as_str()];
            let named_only = self.season_nfo(p, x) || self.note_or_litter(p);
            self.beside.contains(p) && self.of_another_season(p, &picked) && !named_only
        });
        if let Some(x) = of_others.next() {
            return wrong(
                "lies with a season nobody chose, and needs no tick",
                (x, picked, brief(&p)),
            );
        }
        if !missing.is_empty() && !gone.is_empty() {
            return wrong("went without a needed tick", (gone, missing));
        }
        let other = self.videos.iter().find(|v| {
            let all = self
                .seasons_of(v)
                .all(|s| picked.contains(&(Some(s), self.quality(v))));
            gone.contains(&&v.path) && !(if self.film { of(v) } else { all })
        });
        if let Some(v) = other {
            return wrong("a video outside the chosen parts went", (v, picked));
        }
        let done = match done {
            Ok(x) => x,
            Err(e) if !gone.is_empty() => return wrong("refused, and files went", (e, gone)),
            Err(_) if missing.is_empty() && self.usual => {
                return wrong("a usual folder is refused", p);
            }
            Err(_) if missing.is_empty() => return Ok(End::Refused),
            Err(e) if code_of(&e) == Some(DeleteCode::ListUnconfirmed) => return Ok(End::Unticked),
            Err(_) => return Ok(End::Refused),
        };
        if !missing.is_empty() {
            return wrong("went on without a needed tick", missing);
        }
        let mut told: Vec<(_, String)> = Vec::new();
        for g in &done.gone {
            let all = homes.iter();
            let mut all: BTreeSet<String> = all
                .flat_map(|h| Self::meant(h, &g.path, &d.root, &before))
                .collect();
            let (Some(one), None) = (all.pop_first(), all.pop_first()) else {
                return wrong(
                    "a path of the answer is not one file",
                    (g, &done, brief(&p)),
                );
            };
            told.push((g, one));
        }
        let said: Vec<&String> = told.iter().map(|(_, p)| p).collect();
        if let Some(x) = gone.iter().find(|x| !named(x, &said)) {
            return wrong(
                "went and is not in the answer",
                (x, &done.gone, "left", &done.left),
            );
        }
        let there = |x: &str| after.iter().any(|a| is_or_in(a, x));
        if let Some((x, _)) = told
            .iter()
            .find(|(x, p)| there(p) || x.listed == (lied(p) && !named(p, &may)))
        {
            return wrong("the answer names one as gone or not listed that is not", x);
        }
        let left = given.iter().filter(|x| there(&places[x.id.as_str()]));
        let mut left = left.filter(|x| !done.left.iter().any(|l| l.path == x.path));
        if let Some(x) = left.next() {
            return wrong(
                "was confirmed, still lies there, and the answer does not say so",
                (x, &done.left),
            );
        }
        let mut lies = self.videos.iter().filter(|v| after.contains(&v.path));
        // An extra or a trailer that was confirmed and stayed is named as left. For any other video that is not enough.
        let extra = |v: &Video, l: &str| {
            let mut all = given.iter().filter(|x| x.extra || x.trailer);
            all.any(|x| x.path == l && places[x.id.as_str()] == v.path)
        };
        let named = |v: &Video| {
            let mut names = done.stays.iter().map(|s| &s.name);
            names.any(|n| v.path.ends_with(n)) || done.left.iter().any(|l| extra(v, &l.path))
        };
        // One with episodes of a season nobody chose stays, and the answer names it.
        let lies = lies.find(|v| {
            // The engine looks into a folder only when the library has a file of the title there: nothing else says that it is one.
            let home = |v: &Video| v.path.rsplit_once('/').map(|(d, _)| d.to_owned());
            let seen = || {
                let mut known = self
                    .videos
                    .iter()
                    .filter(|o| !o.stranger && o.library.is_some());
                known.any(|o| home(o) == home(v))
            };
            let part = (v.stranger && seen())
                || of(v)
                || v.at.is_none() && v.library.is_none() && self.may_be(v, &picked);
            // One that no service has can be a part of its own, and that was not chosen.
            let own = |x: &PartView| {
                x.service.is_none()
                    && x.quality == self.quality(v)
                    && !ids.contains(&x.id)
                    && (self.film || self.seasons_of(v).any(|s| x.season == Some(s)))
            };
            part && !named(v) && !(v.at.is_none() && p.parts.iter().any(own))
        });
        if done.done
            && let Some(v) = lies
        {
            return wrong(
                "called done, and a video of a chosen part lies there unnamed",
                (v, picked, brief(&p), r.changes(), &done),
            );
        }
        if !done.done {
            if self.usual {
                return wrong("a usual folder is not finished", done);
            }
            return Ok(End::Unfinished);
        }
        Ok(if list.iter().any(|x| x.needs_tick) {
            End::Ticked
        } else {
            End::Plain
        })
    }

    /// It lies where only videos of other seasons lie, and is not called like one of a chosen season.
    fn of_another_season(&self, path: &str, picked: &[(Option<u32>, &str)]) -> bool {
        if self.film {
            return false;
        }
        let chosen = |v: &&Video| {
            let mut l = v.sonarr.iter().map(|p| p.0).chain(v.library.map(|p| p.0));
            l.any(|s| picked.iter().any(|(n, _)| *n == Some(s)))
        };
        let like = |v: &Video| path.starts_with(v.path.rsplit_once('.').unwrap().0);
        if self.videos.iter().filter(chosen).any(like) {
            return false;
        }
        let near = Path::new(path).ancestors().skip(1).find_map(|d| {
            let l = self
                .videos
                .iter()
                .filter(|v| Path::new(&v.path).starts_with(d));
            let l: Vec<&Video> = l.collect();
            (!l.is_empty()).then_some(l)
        });
        near.is_some_and(|l| !l.iter().any(chosen))
    }

    /// The one file of another season that may go without a tick: the notes of Kodi on a season, straight in its folder.
    fn season_nfo(&self, path: &str, x: &Listed) -> bool {
        let steps = self.homes.iter().filter_map(|h| below(path, h));
        let mut steps = steps.map(|p| p.split('/').collect::<Vec<_>>());
        steps.any(|l| l.len() == 2 && l[1].eq_ignore_ascii_case("season.nfo"))
            && !self.big.contains(path)
            && !self.links.contains(path)
            && serde_json::to_value(x.kind).unwrap() == "season_info"
    }

    /// A video of a show that only its name calls a trailer, outside the folders for that, of which a season that can go says nothing:
    /// neither in its list, with a tick, nor among what stays. That is right only when Sonarr reads nothing in it.
    fn unnamed_trailer(&self, can: &[&PartView]) -> Option<String> {
        if self.film {
            return None;
        }
        let by_name = |p: &&String| {
            let mut dirs = p.split('/').rev().skip(1);
            let skipped = ["@eaDir", "extras", "trailers"];
            p.ends_with("-trailer.mkv") && !dirs.any(|d| d.starts_with('.') || skipped.contains(&d))
        };
        let silent = matches!(self.parse, Parse::Missing | Parse::Fails);
        for x in can
            .iter()
            .filter(|x| x.service.is_some() && !x.list.is_empty())
        {
            let home = self.home(x.quality);
            for path in self.beside.iter().filter(by_name) {
                let Some(short) = below(path, home) else {
                    continue;
                };
                let clear = !silent && read(path).is_none() && x.season != Some(0);
                let ticked = x
                    .list
                    .iter()
                    .any(|l| l.path.ends_with(short) && l.needs_tick);
                // Too many to name are counted.
                let stays = |s: &engine_requests::Stay| path.ends_with(&s.name) || s.name == "…";
                if !(clear || ticked || x.stays.iter().any(stays)) {
                    return Some(path.clone());
                }
            }
        }
        None
    }

    /// The others that are only named: the notes on the show, small and no link, and what the system writes.
    fn note_or_litter(&self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap();
        let top = self
            .homes
            .iter()
            .any(|h| below(path, h) == Some(".plexmatch"));
        let note = top || name.eq_ignore_ascii_case("tvshow.nfo");
        name == "desktop.ini" || (note && !self.big.contains(path) && !self.links.contains(path))
    }

    /// A video nobody knows: by its true episode.
    fn may_be(&self, v: &Video, picked: &[(Option<u32>, &str)]) -> bool {
        let is = |s: Option<u32>| picked.iter().any(|(n, q)| *n == s && *q == self.quality(v));
        if self.film {
            is(None)
        } else {
            v.sonarr.iter().any(|p| is(Some(p.0)))
        }
    }
}

/// A preview in short: every part with its list, a star at what needs a tick, and what stays.
fn brief(p: &TitlePreview) -> Vec<String> {
    let l = p.parts.iter().map(|x| {
        let tick = |l: &Listed| if l.needs_tick { "*" } else { "" };
        let list: Vec<String> = x
            .list
            .iter()
            .map(|l| format!("{}{}", l.path, tick(l)))
            .collect();
        let stays: Vec<&String> = x.stays.iter().map(|s| &s.name).collect();
        let (n, q, way, can) = (x.season, x.quality, x.way, x.possible);
        format!("season {n:?} {q} by {way:?}, possible {can}, list {list:?}, stays {stays:?}")
    });
    l.collect()
}

/// How `/parse` answers.
fn parsed(path: &str) -> (u16, Value) {
    let (s, e, a) = match read(path) {
        None => return (200, json!({"title": "x"})),
        Some(Reading::Episodes(s, e)) => (s, e, Vec::new()),
        Some(Reading::Season(s)) => (s, Vec::new(), Vec::new()),
        Some(Reading::Absolute(a)) => (0, Vec::new(), a),
        Some(Reading::Day) => (0, Vec::new(), Vec::new()),
    };
    let day = matches!(read(path), Some(Reading::Day));
    let full = e.is_empty() && a.is_empty() && !day;
    let special = s == 0 && !e.is_empty();
    let info = json!({"seasonNumber": s, "episodeNumbers": e, "absoluteEpisodeNumbers": a, "fullSeason": full,
        "isAbsoluteNumbering": !a.is_empty(), "isDaily": day, "special": special, "isPossibleSpecialEpisode": special});
    (
        200,
        json!({"title": "x", "parsedEpisodeInfo": info, "episodes": []}),
    )
}

fn code_of(e: &Refusal) -> Option<DeleteCode> {
    match e {
        Refusal::Said(s) => Some(s.code),
        Refusal::Engine(_) => None,
    }
}

fn write(path: &Path, size: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "x".repeat(size)).unwrap();
}

impl std::fmt::Display for Scene {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(
            f,
            "seed {}, ticks {:?}, parse {:?}, folders {:?}, seasons {:?}",
            self.seed, self.ticks, self.parse, self.homes, self.seasons
        )?;
        for v in &self.videos {
            writeln!(
                f,
                "  {}  (service {:?} as {:?}, library {:?})",
                v.path, v.at, v.sonarr, v.library
            )?;
        }
        for p in &self.beside {
            let with = (0..self.homes.len()).filter_map(|at| self.kept_with(p, at));
            let with: Vec<&str> = with.map(|v| v.path.as_str()).collect();
            let more = match (self.big.contains(p), self.links.contains(p)) {
                (true, _) => ", over 1 MB",
                (_, true) => ", a link",
                _ => "",
            };
            writeln!(
                f,
                "  {p}{more}  (read as {:?}, goes with {with:?})",
                read(p)
            )?;
        }
        Ok(())
    }
}

/// Plays them, many at once; the answers in the order they came in.
async fn play_all(scenes: impl IntoIterator<Item = Scene>) -> Vec<(Scene, Result<End, Wrong>)> {
    let (mut scenes, mut set, mut out) = (scenes.into_iter(), JoinSet::new(), Vec::new());
    loop {
        while set.len() < AT_ONCE
            && let Some(s) = scenes.next()
        {
            set.spawn(async move {
                let one = s.clone();
                let end = tokio::spawn(async move { one.play().await }).await;
                (
                    s,
                    end.unwrap_or_else(|e| wrong("it broke down", e.to_string())),
                )
            });
        }
        let Some(one) = set.join_next().await else {
            return out;
        };
        out.push(one.unwrap());
    }
}

/// The smallest folder that still shows the same.
async fn reduced(mut s: Scene, mut w: Wrong) -> (Scene, Wrong) {
    loop {
        let all = s.smaller();
        let order: Vec<String> = all.iter().map(|s| format!("{s:?}")).collect();
        let mut hits: Vec<(usize, Scene, Wrong)> = Vec::new();
        for (x, end) in play_all(all).await {
            if let Err(e) = end
                && e.what == w.what
            {
                let at = order.iter().position(|o| *o == format!("{x:?}"));
                hits.push((at.unwrap(), x, e));
            }
        }
        hits.sort_by_key(|h| h.0);
        let Some((_, x, e)) = hits.into_iter().next() else {
            return (s, w);
        };
        (s, w) = (x, e);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whatever_lies_there_nothing_goes_unnamed() {
    let how = std::env::var("TITLE_RANDOM").unwrap_or_default();
    let number = |k: &str| how.strip_prefix(k).map(|n| n.parse::<u64>().unwrap());
    let some = how.strip_prefix("seed:");
    let seeds: Vec<u64> = match some {
        Some(l) => l.split(',').map(|n| n.parse().unwrap()).collect(),
        None => (0..number("rounds:").unwrap_or(ROUNDS)).collect(),
    };
    let (many, whole) = (seeds.len() as u64, some.is_none());
    let mut ends: BTreeMap<End, usize> = BTreeMap::new();
    let mut bad: BTreeMap<&str, Vec<(Scene, Wrong)>> = BTreeMap::new();
    // The kinds of answers of Sonarr with which files really went.
    let mut went: BTreeSet<String> = BTreeSet::new();
    let mut usual = 0;
    let began = std::time::Instant::now();
    for (s, end) in play_all(seeds.into_iter().map(Scene::new)).await {
        match end {
            Ok(e) => {
                *ends.entry(e).or_default() += 1;
                if matches!(e, End::Plain | End::Ticked) {
                    went.insert(format!("{:?}", s.parse));
                }
                usual += usize::from(s.usual && e == End::Plain);
            }
            Err(w) => bad.entry(w.what).or_default().push((s, w)),
        }
    }
    println!(
        "{many} folders: {ends:?}, {usual} usual ones went without a tick, {} s",
        began.elapsed().as_secs()
    );
    let mut told = String::new();
    for (what, mut l) in bad {
        l.sort_by_key(|(s, _)| (s.beside.len() + s.videos.len(), s.seed));
        let seeds: Vec<u64> = l.iter().map(|(s, _)| s.seed).collect();
        told += &format!("\n== {what}: {} times, seeds {seeds:?}\n", l.len());
        for (s, w) in l.into_iter().take(SHOWN) {
            // The whole folder too: a smaller one can show another cause.
            told += &format!("whole: {s}  -> {}\n", w.more);
            let (s, w) = reduced(s, w).await;
            told += &format!("smallest: {s}  -> {}\n", w.more);
        }
    }
    assert!(told.is_empty(), "{told}");
    if whole {
        // A lock on everything would pass all of the above.
        let of = |e: End| ends.get(&e).copied().unwrap_or_default() as u64;
        assert!(usual as u64 * 14 >= many, "{usual} usual ones");
        assert!((of(End::Plain) + of(End::Ticked)) * 3 >= many, "{ends:?}");
        assert!(of(End::Unticked) * 20 >= many, "{ends:?}");
        assert_eq!(went.len(), 7, "with every kind of answer: {went:?}");
    }
}

/// How often an ordinary show costs a tick when one season goes: what the made Sonarr takes of another season, over shows with 1 to 12
/// episodes a season, and beside it what the engine asks for in a show with 3.
#[tokio::test]
async fn an_ordinary_show_and_its_ticks() {
    type Form = (&'static str, fn(u32) -> String);
    let forms: [Form; 4] = [
        ("Season 2", |n| format!("Season {n}")),
        ("Season 02", |n| format!("Season {n:02}")),
        ("Staffel 02", |n| format!("Staffel {n:02}")),
        ("S02", |n| format!("S{n:02}")),
    ];
    println!(
        "| folder | season.nfo, pictures | season | Sonarr takes of another season | files | ticks the engine asks for |"
    );
    println!("| --- | --- | --- | --- | --- | --- |");
    let mut unlisted = Vec::new();
    for ((name, form), more) in forms.iter().flat_map(|f| [(f, false), (f, true)]) {
        let small = ordinary(form, 3, more);
        let r = rig();
        let (_d, show) = small.build(&r);
        let p = look(&r, show).await;
        for season in 1..=3 {
            let taken = |s: &Scene| {
                let dir = format!("Show/{}/", form(season));
                let l = s.beside.iter().filter(|x| !x.starts_with(&dir));
                let l = l.filter(|x| s.kept_with(x, 0).is_some_and(|v| v.sonarr[0].0 == season));
                l.cloned().collect::<BTreeSet<String>>()
            };
            let mut files = BTreeSet::new();
            let mut hits = 0;
            for n in 1..=12 {
                let l = taken(&ordinary(form, n, more));
                hits += usize::from(!l.is_empty());
                files.extend(l);
            }
            let part = p.parts.iter().find(|x| x.season == Some(season)).unwrap();
            let ticks: Vec<&String> = part
                .list
                .iter()
                .filter(|l| l.needs_tick)
                .map(|l| &l.path)
                .collect();
            println!(
                "| {name} | {more} | {season} | {hits} of 12 | {files:?} | {} {ticks:?} |",
                ticks.len()
            );
            let known = |x: &String| part.list.iter().any(|l| below(x, "Show") == Some(&l.path));
            unlisted.extend(taken(&small).into_iter().filter(|x| !known(x)));
        }
    }
    assert!(unlisted.is_empty(), "taken and in no list: {unlisted:?}");
}

/// How many of each kind are reduced and shown.
const SHOWN: usize = 1;

/// `names.json`: names the test makes and what its Sonarr reads in them, to be held against a real one
/// (`/api/v3/parse?title=x&path=…`). `absoluteEpisodeNumbers` wins over a season; all empty: no reading.
#[test]
fn the_list_of_names_is_what_the_made_sonarr_reads() {
    let row = |p: &str| {
        let none: Vec<u32> = Vec::new();
        let (s, e, a, full) = match read(p) {
            Some(Reading::Episodes(s, e)) => (Some(s), e, none, false),
            Some(Reading::Absolute(a)) => (None, none, a, false),
            Some(Reading::Season(s)) => (Some(s), none, Vec::new(), true),
            Some(Reading::Day) => (Some(0), none, Vec::new(), false),
            None => (None, none.clone(), none, false),
        };
        json!({"path": p, "seasonNumber": s, "episodeNumbers": e, "absoluteEpisodeNumbers": a, "fullSeason": full})
    };
    let how = std::env::var("TITLE_RANDOM").unwrap_or_default();
    if how.starts_with("names") {
        let many = how
            .strip_prefix("names:")
            .map_or(180, |n| n.parse().unwrap());
        let mut seen = BTreeSet::new();
        for p in (0..)
            .map(Scene::new)
            .filter(|s| !s.film)
            .flat_map(|s| s.beside)
        {
            if seen.len() < many && seen.insert(p.clone()) {
                println!("NAME {}", row(&p));
            }
            if seen.len() >= many {
                panic!("printed");
            }
        }
    }
    let noted: Vec<Value> = serde_json::from_str(include_str!("random/names.json")).unwrap();
    assert!(noted.len() >= 100);
    let mut more = 0;
    for x in noted {
        let mine = row(x["path"].as_str().unwrap());
        // Where the real one finds nothing it may find something.
        let nothing = x["seasonNumber"].is_null() && x["absoluteEpisodeNumbers"] == json!([]);
        assert!(mine == x || nothing, "{mine} is not {x}");
        more += usize::from(mine != x);
    }
    assert!(more <= 5, "{more} names read where the real one reads none");
}
