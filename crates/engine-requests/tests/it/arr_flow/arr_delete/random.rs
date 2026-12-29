//! Made worlds from fixed seeds, with real files: requests, downloads, copies by hand, a second Radarr, new setups and broken answers
//! in any order. A ledger notes who brought each file at the moment it comes. After every delete the disk is compared with it.

use super::*;

const WORLDS: u64 = 100;
const FILM: (u32, u32) = (0, 0);

struct Dice(u64);
impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
    fn percent(&mut self, n: usize) -> bool {
        self.below(100) < n
    }
}

/// One file on the disk and who brought it.
#[derive(Debug, Clone)]
struct Line {
    path: String,
    film: bool,
    /// 0: the first Radarr and Sonarr, 1: the second Radarr.
    at: usize,
    parts: Vec<(u32, u32)>,
    /// The step its download began at; `None`: a person brought it.
    began: Option<usize>,
    /// Two services have it.
    shared: bool,
}

type Sending = (usize, BTreeSet<(u32, u32)>, i64);

#[derive(Debug, Clone)]
struct Wish {
    id: Id,
    film: bool,
    at: usize,
    seasons: Vec<u32>,
    declined: bool,
    gone: bool,
    /// The step it was last sent at, what was there, and when the settings were written.
    sent: Option<Sending>,
}

struct Tale {
    r: Rig,
    d: Disk,
    other: Option<Shared>,
    items: BTreeMap<(u32, u32), Id>,
    step: usize,
    ledger: Vec<Line>,
    wishes: Vec<Wish>,
    /// Downloads under way: film?, service, name, first step.
    loading: Vec<(bool, usize, &'static str, usize)>,
    /// The step of the last new setup or new address: the first Radarr, the second one, Sonarr.
    anew: [usize; 3],
    moved: bool,
    /// Files no title has: nothing ever takes them.
    extras: Vec<PathBuf>,
}

impl Tale {
    fn new(dice: &mut Dice) -> Tale {
        let r = rig();
        let other = match dice.below(3) {
            0 => Some(second_radarr(&r)),
            // For 4K the same Radarr once more.
            1 => {
                let again = input(ArrKind::Radarr, true, KEY);
                r.svc.arr_create(&r.admin, again).unwrap();
                None
            }
            _ => None,
        };
        let d = Disk::new(&r);
        let mut items = BTreeMap::from([(FILM, d.film(&r))]);
        let ids = json!({"tmdb": 95_396, "tvdb": 371_980});
        let show = d.item(&r, "series", "show", None, ids);
        for n in 1..=3u32 {
            let s = d.item(&r, "season", &format!("show-{n}"), Some(show), json!({}));
            sql(&r, move |c| {
                c.execute(
                    "INSERT INTO season(item_id,number) VALUES (?1,?2)",
                    rusqlite::params![raw(s), n],
                )
                .unwrap();
            });
            for e in 1..=2u32 {
                let i = d.item(&r, "episode", &format!("show-{n}-{e}"), Some(s), json!({}));
                sql(&r, move |c| {
                    c.execute(
                        "INSERT INTO episode(item_id,number,season_number) VALUES (?1,?2,?3)",
                        rusqlite::params![raw(i), e, n],
                    )
                    .unwrap();
                });
                items.insert((n, e), i);
            }
        }
        let extras: Vec<PathBuf> = [
            "Film/poster.jpg",
            "Show/Season 1/e1.srt",
            "Private/letter.txt",
        ]
        .iter()
        .map(|p| d.root.join(p))
        .collect();
        for p in &extras {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "mine").unwrap();
        }
        Tale {
            r,
            d,
            other,
            items,
            // `anew` 0 is "never": the first send comes after it.
            step: 1,
            ledger: Vec::new(),
            wishes: Vec::new(),
            loading: Vec::new(),
            anew: [0; 3],
            moved: false,
            extras,
        }
    }

    fn world(&self, at: usize) -> Shared {
        Arc::clone(if at == 1 {
            self.other.as_ref().unwrap()
        } else {
            &self.r.world
        })
    }

    fn number(&self, film: bool, at: usize) -> Option<i64> {
        let w = self.world(at);
        let w = w.lock().unwrap();
        let all = if film { &w.movies } else { &w.series };
        all.keys().next().copied()
    }

    fn ask(&mut self, dice: &mut Dice) {
        let film = dice.percent(50);
        let all = self.r.svc.arr_list(&self.r.admin).unwrap();
        let is_4k = film && all.iter().any(|s| s.is_4k) && dice.percent(40);
        let seasons: Vec<u32> = (1..=3).filter(|_| dice.percent(50)).collect();
        if !film && seasons.is_empty() {
            return;
        }
        let n = NewRequest {
            kind: Some(if film {
                RequestKind::Movie
            } else {
                RequestKind::Tv
            }),
            tmdb_id: if film { 603 } else { 95_396 },
            tvdb_id: (!film).then_some(371_980),
            is_4k,
            title: "T".into(),
            seasons: if film {
                vec![]
            } else {
                seasons.iter().map(|s| (*s, 2)).collect()
            },
            ..Default::default()
        };
        let Ok(q) = self.r.svc.create(&self.r.admin, n) else {
            return;
        };
        // Asked for already: the answer is the request there is, nothing is sent for it.
        if self.wishes.iter().any(|w| w.id == q.id) {
            return;
        }
        if q.state == RequestState::Pending {
            self.r.svc.approve(&self.r.admin, q.id).unwrap();
        }
        self.wishes.push(Wish {
            id: q.id,
            film,
            at: usize::from(is_4k && self.other.is_some()),
            seasons: self.r.get(q.id).seasons.iter().map(|s| s.season).collect(),
            declined: false,
            gone: false,
            sent: None,
        });
    }

    /// When the note of a send was written.
    fn noted(&self, id: Id) -> Option<i64> {
        let key = format!("requests.sent.{id}");
        self.r
            .store
            .db()
            .read_blocking(move |c| {
                let q = "SELECT updated_at FROM setting WHERE key = ?1";
                Ok(c.query_row(q, [key], |x| x.get(0)).ok())
            })
            .unwrap()
    }

    async fn round(&mut self) {
        self.r.round().await;
        for i in 0..self.wishes.len() {
            let w = self.wishes[i].clone();
            let at = self.noted(w.id);
            if w.gone || at.is_none() || at == w.sent.as_ref().map(|s| s.2) {
                continue;
            }
            let here = self
                .ledger
                .iter()
                .filter(|l| l.film == w.film && l.at == w.at);
            let had = here.flat_map(|l| l.parts.clone()).collect();
            self.wishes[i].sent = Some((self.step, had, at.unwrap()));
        }
    }

    fn file(&mut self, dice: &mut Dice) {
        let film = dice.percent(50);
        let at = usize::from(film && self.other.is_some() && dice.percent(40));
        let Some(number) = self.number(film, at) else {
            return;
        };
        let parts = if film {
            vec![FILM]
        } else {
            let (s, e) = (1 + dice.below(3) as u32, 1 + dice.below(2) as u32);
            match dice.below(8) {
                0 => vec![(s, 1), (s, 2)],
                1 if s < 3 => vec![(s, 2), (s + 1, 1)],
                _ => vec![(s, e)],
            }
        };
        let world = self.world(at);
        // It takes the place of what was there.
        let old =
            |l: &Line| l.film == film && l.at == at && l.parts.iter().any(|p| parts.contains(p));
        for l in self.ledger.iter().filter(|l| old(l) && !l.shared) {
            std::fs::remove_file(&l.path).unwrap();
        }
        let gone: Vec<String> = self
            .ledger
            .iter()
            .filter(|l| old(l))
            .map(|l| l.path.clone())
            .collect();
        self.ledger.retain(|l| !old(l));
        {
            let mut w = world.lock().unwrap();
            let left = |f: &Value| !gone.iter().any(|p| f["path"] == json!(p));
            let ids: Vec<Value> = w
                .files
                .iter()
                .filter(|f| !left(f))
                .map(|f| f["id"].clone())
                .collect();
            w.files.retain(left);
            for e in w
                .episodes
                .values_mut()
                .filter(|e| ids.contains(&e["episodeFileId"]))
            {
                e["hasFile"] = json!(false);
                e["episodeFileId"] = json!(0);
            }
        }
        let name = if film {
            format!("Film/f{}.mkv", self.step)
        } else {
            format!("Show/Season {}/e{}.mkv", parts[0].0, self.step)
        };
        let path = self.d.file(
            &self.r,
            self.items[&parts[0]],
            &name,
            100 + self.step as i64,
        );
        let mine = |l: &(bool, usize, &str, usize)| l.0 == film && l.1 == at;
        let under_way = self.loading.iter().find(|l| mine(l)).copied();
        let (how, began) = match (dice.below(10), under_way) {
            (0 | 1, _) => (How::ByHand, None),
            (2, _) => (How::Manual, None),
            (3..=5, Some(l)) => (How::Loaded(l.2), Some(l.3)),
            _ => (How::Fetched, Some(self.step)),
        };
        world.lock().unwrap().import(number, &parts, &path, how);
        self.ledger.push(Line {
            path,
            film,
            at,
            parts,
            began,
            shared: false,
        });
    }

    async fn event(&mut self, dice: &mut Dice) {
        self.step += 1;
        self.r.later(1000);
        match dice.below(20) {
            0..=3 => {
                self.ask(dice);
                self.round().await;
            }
            4..=11 => self.file(dice),
            12 | 13 => {
                let film = dice.percent(50);
                let at = usize::from(film && self.other.is_some() && dice.percent(40));
                if let Some(n) = self.number(film, at) {
                    let name: &'static str =
                        Box::leak(format!("early{}", self.step).into_boxed_str());
                    self.world(at)
                        .lock()
                        .unwrap()
                        .row(n, "grabbed", name, json!({}));
                    self.loading.push((film, at, name, self.step));
                }
            }
            14 | 15 if !self.wishes.is_empty() => {
                let i = dice.below(self.wishes.len());
                let w = &mut self.wishes[i];
                let state = *[
                    RequestState::Failed,
                    RequestState::Declined,
                    RequestState::Processing,
                ]
                .get(dice.below(3))
                .unwrap();
                let (id, s) = (raw(w.id), state.as_str());
                // One that failed or was declined does not come back while another of the film is open: the database refuses it.
                let done = self.r.store.db().write_blocking(move |tx| {
                    let q = "UPDATE OR IGNORE request SET state = ?2 WHERE id = ?1";
                    Ok(tx.conn().execute(q, rusqlite::params![id, s]).unwrap() == 1)
                });
                if done.unwrap() {
                    w.declined = state == RequestState::Declined;
                }
            }
            // Sent once more.
            16 if !self.wishes.is_empty() => {
                let i = dice.below(self.wishes.len());
                let _ = self
                    .r
                    .svc
                    .mark_unavailable(&self.r.admin, self.wishes[i].id);
                self.round().await;
            }
            // Somebody puts another file in the same place.
            17 if !self.ledger.is_empty() => {
                let i = dice.below(self.ledger.len());
                let l = &mut self.ledger[i];
                if l.shared {
                    return;
                }
                l.began = None;
                std::fs::write(&l.path, "y".repeat(5000)).unwrap();
                let w = self.world(self.ledger[i].at);
                let mut w = w.lock().unwrap();
                let path = json!(self.ledger[i].path);
                let f = w.files.iter_mut().find(|f| f["path"] == path).unwrap();
                f["size"] = json!(5000);
                f["dateAdded"] = json!("2026-03-01T12:00:00Z");
            }
            // The first ones are set up anew and find the files on the disk.
            18 if dice.percent(50) => {
                (self.anew[0], self.anew[2]) = (self.step, self.step);
                self.loading.retain(|l| l.1 == 1);
                for l in self.ledger.iter_mut().filter(|l| l.at == 0) {
                    l.began = None;
                }
                let mut w = self.r.world.lock().unwrap();
                w.setup += 1;
                w.history.clear();
            }
            18 if !self.moved => {
                self.moved = true;
                self.anew[0] = self.step;
                let i = ArrInput {
                    url: "http://192.168.1.6:7878".into(),
                    ..input(ArrKind::Radarr, false, KEY)
                };
                let all = self.r.svc.arr_list(&self.r.admin).unwrap();
                let radarr = all.iter().find(|s| s.kind == ArrKind::Radarr && !s.is_4k);
                let id: Id = radarr.unwrap().id.parse().unwrap();
                self.r.svc.arr_update(&self.r.admin, id, i).unwrap();
            }
            // The second Radarr takes a file of the first one in, too.
            19 if self.other.is_some() => {
                let mine = self
                    .ledger
                    .iter()
                    .position(|l| l.film && l.at == 0 && !l.shared);
                let has = self.ledger.iter().any(|l| l.film && l.at == 1);
                if let (Some(i), Some(n), false) = (mine, self.number(true, 1), has) {
                    let l = &mut self.ledger[i];
                    l.shared = true;
                    let copy = Line { at: 1, ..l.clone() };
                    let w = self.world(1);
                    w.lock()
                        .unwrap()
                        .import(n, &[FILM], &copy.path, How::ByHand);
                    self.ledger.push(copy);
                }
            }
            _ => {}
        }
    }

    /// The files that may go with these seasons of a request; requests in `together` hold nothing against it.
    fn may(&self, q: &Wish, seasons: &[u32], together: &[Id]) -> BTreeSet<String> {
        let Some((sent, had, _)) = &q.sent else {
            return BTreeSet::new();
        };
        let held = |s: u32| {
            self.wishes.iter().any(|o| {
                let live = !o.gone && !o.declined && o.id != q.id && !together.contains(&o.id);
                live && o.film == q.film && o.at == q.at && (o.film || o.seasons.contains(&s))
            })
        };
        let anew = self.anew[if q.film { q.at } else { 2 }];
        let ours = self.ledger.iter().filter(|l| {
            l.film == q.film
                && l.at == q.at
                && !l.shared
                && l.began.is_some_and(|b| b > *sent && *sent > anew)
                && l.parts.iter().all(|p| !had.contains(p) && !held(p.0))
                && (l.film || l.parts.iter().all(|p| seasons.contains(&p.0)))
        });
        ours.map(|l| l.path.clone()).collect()
    }

    /// Takes what is gone from the disk out of the ledger; the answer names it.
    fn vanished(&mut self) -> BTreeSet<String> {
        let out = self.ledger.iter().filter(|l| !there(&l.path));
        let out: BTreeSet<String> = out.map(|l| l.path.clone()).collect();
        self.ledger.retain(|l| !out.contains(&l.path));
        out
    }

    fn check_rest(&self, seed: u64) {
        assert!(self.extras.iter().all(|p| p.exists()), "seed {seed}");
        // What left the library is gone from the disk.
        let missing: Vec<String> = self
            .r
            .store
            .db()
            .read_blocking(|c| {
                let q = "SELECT d.path || '/' || f.name FROM file f JOIN dir d ON d.id = f.dir_id WHERE f.missing_since IS NOT NULL";
                let mut s = c.prepare(q).unwrap();
                let l = s.query_map([], |x| x.get(0)).unwrap();
                Ok(l.map(|x| x.unwrap()).collect())
            })
            .unwrap();
        for p in missing {
            assert!(!there(&p), "seed {seed}: {p}");
        }
    }
}

const FAULTS: [&str; 9] = [
    "GET /movie/1",
    "GET /series/1",
    "GET /moviefile",
    "GET /episodefile",
    "GET /episode",
    "GET /history/movie",
    "GET /history/series",
    "PUT /movie/1",
    "PUT /series/1",
];

/// (files that went by a call, files that went by the rule, refusals)
async fn world(seed: u64) -> [usize; 3] {
    let mut dice = Dice(seed);
    let d = &mut dice;
    let mut t = Tale::new(d);
    t.ask(d);
    t.round().await;
    let mut out = [0; 3];
    for _ in 0..2 {
        for _ in 0..4 + d.below(8) {
            t.event(d).await;
        }
        let live: Vec<usize> = (0..t.wishes.len()).filter(|i| !t.wishes[*i].gone).collect();
        if live.is_empty() {
            continue;
        }
        let i = live[d.below(live.len())];
        let q = t.wishes[i].clone();
        let part: Vec<u32> = q
            .seasons
            .iter()
            .filter(|_| d.percent(50))
            .copied()
            .collect();
        let seasons = if d.percent(50) { vec![] } else { part };
        let of = if seasons.is_empty() {
            &q.seasons
        } else {
            &seasons
        };
        let may = t.may(&q, of, &[]);
        let trouble = d.percent(25);
        if trouble {
            let mut w = t.r.world.lock().unwrap();
            match d.below(3) {
                0 => w.lost_deletes = true,
                1 => w.broken = Some((FAULTS[d.below(FAULTS.len())], 500)),
                _ => (w.lost_deletes, w.dies) = (true, true),
            }
        }
        let ask = (!seasons.is_empty()).then(|| seasons.clone());
        let answer = t.r.svc.delete_with_files(&t.r.admin, q.id, ask).await;
        {
            let mut w = t.r.world.lock().unwrap();
            (w.broken, w.lost_deletes, w.dies, w.down) = (None, false, false, false);
        }
        let went = t.vanished();
        let tell = format!(
            "seed {seed}: {q:?} {seasons:?}\n{answer:?}\nmay {may:?}\nwent {went:?}\n{:#?}\n{:#?}",
            t.ledger, t.wishes
        );
        assert!(went.is_subset(&may), "{tell}");
        match &answer {
            Ok(done) => {
                assert_eq!(went, may, "{tell}");
                assert_eq!(done.files, !went.is_empty(), "{tell}");
                t.wishes[i].gone = done.request;
                t.wishes[i].seasons.retain(|s| !seasons.contains(s));
            }
            Err(_) => {
                out[2] += 1;
                let nothing = format!("{answer:?}").contains("nichts gelöscht");
                assert!(!nothing || went.is_empty(), "{tell}");
                // Without trouble files that may go are only held back by another service.
                assert!(trouble || t.moved || may.is_empty(), "{tell}");
            }
        }
        out[0] += went.len();
        t.check_rest(seed);
    }

    // ---- the rule ----
    rule_on(&t.r);
    for q in t.wishes.iter().filter(|q| !q.gone && !q.declined) {
        let _ = t.r.svc.mark_available(&t.r.admin, q.id);
    }
    let seen: Vec<(u32, u32)> = t.items.keys().filter(|_| d.percent(80)).copied().collect();
    for p in &seen {
        let key = if *p == FILM {
            "film-603".into()
        } else {
            format!("show-{}-{}", p.0, p.1)
        };
        let at = *t.r.now.lock().unwrap() + DAY;
        watched(&t.r, Box::leak(key.into_boxed_str()), at);
    }
    t.r.later(10 * DAY);
    t.r.svc.run_cleanup().await.unwrap();
    let left: BTreeSet<Id> = t
        .wishes
        .iter()
        .filter(|q| !gone(&t.r, q.id))
        .map(|q| q.id)
        .collect();
    let went_with: Vec<Wish> = t
        .wishes
        .iter()
        .filter(|q| !q.gone && !left.contains(&q.id))
        .cloned()
        .collect();
    let ids: Vec<Id> = went_with.iter().map(|q| q.id).collect();
    let mut may = BTreeSet::new();
    for q in &went_with {
        may.extend(t.may(q, &q.seasons, &ids));
    }
    let unseen = |l: &&Line| !seen.contains(&l.parts[0]);
    for l in t.ledger.iter().filter(unseen) {
        may.remove(&l.path);
    }
    let ledger = t.ledger.clone();
    let went = t.vanished();
    assert!(
        went.is_subset(&may),
        "seed {seed}: the rule took {went:?} of {may:?}\n{ledger:#?}\n{:#?}",
        t.wishes
    );
    out[1] += went.len();
    t.check_rest(seed);
    out
}

async fn worlds(first: u64) {
    let mut sum = [0; 3];
    for seed in first..first + WORLDS {
        let one = world(seed).await;
        sum.iter_mut().zip(one).for_each(|(s, n)| *s += n);
    }
    println!(
        "seeds from {first}: by a call {}, by the rule {}, refused {}",
        sum[0], sum[1], sum[2]
    );
    assert!(
        sum.iter().all(|n| *n > 4),
        "seeds from {first}: too one-sided, {sum:?}"
    );
}

#[tokio::test]
async fn made_worlds_lose_only_what_came_through_the_request_1() {
    worlds(1_000).await;
}
#[tokio::test]
async fn made_worlds_lose_only_what_came_through_the_request_2() {
    worlds(2_000).await;
}
#[tokio::test]
async fn made_worlds_lose_only_what_came_through_the_request_3() {
    worlds(3_000).await;
}
#[tokio::test]
async fn made_worlds_lose_only_what_came_through_the_request_4() {
    worlds(4_000).await;
}
