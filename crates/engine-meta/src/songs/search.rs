//! The search for a song by what somebody typed. Two sources are asked side by side: the search of
//! ListenBrainz, which knows one recording of each song and forgives slips but tells ten of them only,
//! and MusicBrainz, which has everything and no idea what people listen to. Both bring candidates; what
//! was typed and how well known a song is puts them in order. Either of them is enough for an answer,
//! and a source that failed is never taken for "there is no such song".

use std::collections::VecDeque;

use engine_domain::outside_match::nearness;

use super::*;
use crate::musicbrainz::{SONG_PAGE, loose_words, song_query};

/// So long the first answer may wait for one that is surely right.
const A_LOOK: Duration = Duration::from_secs(1);
/// A search waits this long for ListenBrainz: it answers in a fifth of a second or not at all.
const LB_PATIENCE: Duration = Duration::from_secs(4);
/// What was found while a source was missing stands this long before the sources are asked again.
const HALF_STANDS: Duration = Duration::from_secs(20);
/// A song this near to the text and this well known is the one people mean.
const NEAR: f64 = 0.86;
const KNOWN: f64 = 9.0;
/// As well known as songs get: a million listens and a hundred releases.
const FAMOUS: f64 = 19.0;

/// At most `most` in any span of `span`, the first ones at once.
pub(super) struct Gate {
    most: usize,
    span: Duration,
    sent: Mutex<VecDeque<tokio::time::Instant>>,
}

impl Gate {
    pub(super) fn new(most: u32, span: Duration) -> Self {
        Gate {
            most: most.max(1) as usize,
            span,
            sent: Mutex::default(),
        }
    }

    pub(super) async fn wait(&self) {
        let at = {
            let now = tokio::time::Instant::now();
            let mut s = lock(&self.sent);
            while s.len() >= self.most && s.front().is_some_and(|t| *t + self.span <= now) {
                s.pop_front();
            }
            let free = s.len().checked_sub(self.most);
            let at = free.map_or(now, |i| (s[i] + self.span).max(now));
            s.push_back(at);
            at
        };
        tokio::time::sleep_until(at).await;
    }
}

/// A recording somebody may mean.
#[derive(Debug, Clone)]
pub(super) struct Hit {
    pub(super) song: OutSong,
    /// How often it was heard.
    pub(super) listens: u64,
    /// On how many releases it is; those of a song people know are many.
    pub(super) releases: usize,
    /// A live take, a remix and the like, as the catalogue notes beside the title.
    pub(super) version: bool,
    /// It stands on an official release under the name of its artist: what Lidarr can load.
    pub(super) loadable: bool,
}

/// One song: the recordings of it by the same people.
struct One {
    hit: Hit,
    near: f64,
    score: f64,
}

/// How well known, 0 to about 20. The listens of a famous recording may hang on an odd entry of it, its
/// releases do not, so both count.
fn fame(listens: u64, releases: usize) -> f64 {
    (listens as f64).ln_1p() + (releases.max(1) as f64).ln()
}

/// Five words and more that are no title are mostly a line of the song, and many songs are called like the
/// first words of theirs.
fn start_of_a_line(text: &str) -> Option<String> {
    let plain = plain_words(text);
    let words: Vec<&str> = plain.split(' ').collect();
    let two = words.get(..2).filter(|_| words.len() >= 5)?;
    let long = two.iter().map(|w| w.chars().count()).sum::<usize>() >= 8;
    Some(words[..if long { 2 } else { 3 }].join(" "))
}

/// Names of those who only play what others made.
fn plays_others(name: &str) -> bool {
    let name = name.to_lowercase();
    ["karaoke", "tribute", "made famous", "backing track"]
        .iter()
        .any(|w| name.contains(w))
}

/// Candidates as songs, the one that is meant first. What no release brings is not offered: asking for it
/// would fail later.
fn ordered(text: &str, hits: &[Hit]) -> Vec<One> {
    let asks_version = names_a_version(text);
    let mut by: HashMap<(String, String), usize> = HashMap::new();
    let mut all: Vec<Hit> = Vec::new();
    for h in hits {
        let who = h.song.artists.first();
        let who = who.map(|a| a.mbid.clone().unwrap_or_else(|| norm(&a.name)));
        let other = version_of(&h.song.title);
        let mut h = h.clone();
        h.version |= other.is_some();
        // Somebody who types "remix" looks for one: each is a song of its own then.
        let key = match other {
            Some(of) if !asks_version => of,
            _ => song_key(&h.song.title),
        };
        match by.entry((who.unwrap_or_default(), key)) {
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(all.len());
                all.push(h);
            }
            std::collections::hash_map::Entry::Occupied(e) => {
                let old = &mut all[*e.get()];
                let way_of = |h: &Hit| (!h.loadable, h.version, way(h.song.on.as_ref()).0);
                let better = (way_of(&h), old.releases) < (way_of(old), h.releases);
                let (listens, releases) = (old.listens + h.listens, old.releases.max(h.releases));
                if better {
                    std::mem::swap(old, &mut h);
                }
                // A version brings its listens, never its release.
                if h.version == old.version {
                    joined(&mut old.song, &h.song);
                }
                (old.listens, old.releases) = (listens, releases);
            }
        }
    }
    let mut all: Vec<One> = all
        .into_iter()
        .filter(|h| h.loadable)
        .map(|hit| {
            let who: Vec<&str> = hit.song.artists.iter().map(|a| &*a.name).collect();
            let near = nearness(text, &hit.song.title, &who);
            let known = (fame(hit.listens, hit.releases) / FAMOUS).min(1.0);
            let mut score = near * near * (0.15 + 0.85 * known);
            if (hit.version && !asks_version) || who.iter().any(|w| plays_others(w)) {
                score *= 0.6;
            }
            One { hit, near, score }
        })
        .collect();
    // Stable: what is equal stays as the sources put it.
    all.sort_by(|a, b| b.score.total_cmp(&a.score));
    all
}

/// Whether the first one is surely the one that is meant.
fn convincing(all: &[One]) -> bool {
    all.first().is_some_and(|o| {
        o.near >= NEAR && !o.hit.version && fame(o.hit.listens, o.hit.releases) >= KNOWN
    })
}

/// A search under way: what is there so far, and how it ended (`true`: every source answered).
#[derive(Debug, Clone, Default)]
pub(super) struct Look {
    songs: Vec<OutSong>,
    end: Option<std::result::Result<bool, Duration>>,
}

pub(super) type Looking = Mutex<HashMap<String, (watch::Receiver<Look>, Rank)>>;

/// The candidates of a search and who hears of them.
struct Table<'a> {
    text: &'a str,
    hits: Mutex<Vec<Hit>>,
    tell: &'a watch::Sender<Look>,
}

impl Table<'_> {
    fn add(&self, more: Vec<Hit>) {
        let mut all = lock(&self.hits);
        for h in more {
            match all.iter_mut().find(|o| o.song.mbid == h.song.mbid) {
                Some(o) => {
                    joined(&mut o.song, &h.song);
                    o.song.duration_ms = o.song.duration_ms.or(h.song.duration_ms);
                    o.listens = o.listens.max(h.listens);
                    o.releases = o.releases.max(h.releases);
                    o.version |= h.version;
                    o.loadable |= h.loadable;
                }
                None => all.push(h),
            }
        }
    }
    fn sure(&self) -> bool {
        convincing(&ordered(self.text, &lock(&self.hits)))
    }
    fn songs(&self) -> Vec<OutSong> {
        let all = ordered(self.text, &lock(&self.hits)).into_iter();
        all.map(|o| o.hit.song).take(FOUND).collect()
    }
    fn show(&self) {
        let songs = self.songs();
        if !songs.is_empty() {
            self.tell.send_modify(|l| l.songs = songs);
        }
    }
}

impl<T: HttpTransport + 'static> Inner<T> {
    /// The same search for the song itself, when the best it found is only another version of it.
    async fn canonical_twice(&self, text: &str) -> Got<Vec<Hit>> {
        let mut hits = self.canonical(text).await?;
        let most = hits.iter().max_by_key(|h| h.listens);
        let itself = most.filter(|h| !names_a_version(text) && version_of(&h.song.title).is_some());
        if let Some((title, who)) = itself.and_then(|h| {
            let title = h.song.title.split(['(', '[']).next()?.trim();
            Some((title, &h.song.artists.first()?.name))
        }) && !title.is_empty()
        {
            let more = self.canonical(&format!("{who} {title}")).await;
            hits.extend(more.unwrap_or_default());
        }
        Ok(hits)
    }

    /// What the search of ListenBrainz finds, with listens, people and the release of each.
    async fn canonical(&self, text: &str) -> Got<Vec<Hit>> {
        let ids = self.labs(text).await?.into_iter().map(|(id, _)| id);
        self.hits_of(ids.collect()).await
    }

    /// The recordings the search of ListenBrainz finds, with their titles.
    pub(super) async fn labs(&self, text: &str) -> Got<Vec<(String, String)>> {
        let url = address(LB_LABS_HOST, "/recording-search/json")?;
        let mut req = HttpRequest::new(Method::Post, url);
        req.set_header("Content-Type", "application/json");
        req.body = Some(json!([{ "query": text }]).to_string().into_bytes());
        let v = self.ask(req).await?.unwrap_or_default();
        let list = v.as_array().ok_or(Miss(None))?.iter();
        let named = |x: &Value| Some((uuid(&x["recording_mbid"])?, name(&x["recording_name"])?));
        Ok(list.filter_map(named).collect())
    }

    /// Who is on these recordings, what brings them and how often they are heard.
    pub(super) async fn hits_of(&self, ids: Vec<String>) -> Got<Vec<Hit>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut req = HttpRequest::new(Method::Post, address(LB_HOST, "/1/metadata/recording/")?);
        req.set_header("Content-Type", "application/json");
        let body = json!({ "recording_mbids": ids, "inc": "artist release" });
        req.body = Some(body.to_string().into_bytes());
        let (facts, counts) = tokio::join!(self.ask(req), self.counts(&ids));
        let (facts, counts) = (facts?.unwrap_or_default(), counts.unwrap_or_default());
        let hit = |id: String| {
            let song = song_of_facts(&id, &facts[&id])?;
            Some(Hit {
                listens: counts.get(&id).copied().unwrap_or(0),
                releases: 1,
                version: false,
                loadable: song.on.is_some(),
                song,
            })
        };
        Ok(ids.into_iter().filter_map(hit).collect())
    }

    /// A question to MusicBrainz, and whether it has more hits than were read.
    async fn candidates(&self, query: &str, words: bool, rank: &Rank) -> Got<(Vec<Hit>, bool)> {
        let page = self.recordings(query, 0, words, rank).await?;
        let ids: Vec<String> = page.songs.iter().map(|s| s.mbid.clone()).collect();
        let counts = tokio::time::timeout(LB_PATIENCE, self.counts(&ids)).await;
        // Without the counts the releases have to say what is known.
        let counts = counts.ok().and_then(Got::ok).unwrap_or_default();
        let more = page.all > SONG_PAGE;
        let hits = page.songs.into_iter().zip(page.facts).map(|(song, f)| Hit {
            listens: counts.get(&song.mbid).copied().unwrap_or(0),
            releases: f.releases,
            version: page.versions.contains(&song.mbid),
            loadable: f.loadable,
            song,
        });
        Ok((hits.collect(), more))
    }

    /// Asks MusicBrainz until the song that is meant is there: first the recordings that are on a single
    /// and on an album, as those of songs people know are; then with slips allowed; then any recording.
    async fn ask_musicbrainz(&self, table: &Table<'_>, rank: &Rank) -> Got<()> {
        let q = song_query(table.text, false);
        let (hits, more) = self.candidates(&q, false, rank).await?;
        table.add(hits);
        table.show();
        // A word half the world sang about: those that are on a sampler, too, are fewer.
        if more {
            let q = format!("{q} AND secondarytype:compilation"); // lint-security: allow SEC-55 a search at MusicBrainz, no SQL
            table.add(self.candidates(&q, false, rank).await?.0);
        }
        if table.sure() {
            return Ok(());
        }
        let later = rank.misspelled();
        if loose_words(table.text).contains('~') {
            let q = song_query(table.text, true);
            table.add(self.candidates(&q, false, &later).await?.0);
            table.show();
        }
        if !table.sure()
            && let Some(start) = start_of_a_line(table.text)
        {
            let q = song_query(&start, false);
            table.add(self.candidates(&q, false, &later).await?.0);
            table.show();
        }
        if !table.sure() {
            let words = plain_words(table.text);
            table.add(self.candidates(&words, true, &later).await?.0);
        }
        Ok(())
    }

    /// The whole search; `tell` hears of every step. `Ok(false)`: a source was missing.
    async fn look_for_song(
        &self,
        text: &str,
        rank: &Rank,
        tell: &watch::Sender<Look>,
    ) -> (Vec<OutSong>, std::result::Result<bool, Duration>) {
        let table = Table {
            text,
            hits: Mutex::default(),
            tell,
        };
        let quick = async {
            let got = tokio::time::timeout(LB_PATIENCE, self.canonical_twice(text)).await;
            table.add(got.ok().and_then(Got::ok).unwrap_or_default());
            if table.sure() {
                table.show();
            }
        };
        let work = async { tokio::join!(quick, self.ask_musicbrainz(&table, rank)) };
        tokio::pin!(work);
        let ((), whole) = tokio::select! {
            r = &mut work => r,
            () = tokio::time::sleep(A_LOOK) => {
                table.show();
                work.await
            }
        };
        let mut songs = table.songs();
        for s in &mut songs {
            self.agree(s).await;
        }
        let end = match whole {
            Ok(()) => Ok(true),
            Err(_) if !songs.is_empty() => Ok(false),
            // ListenBrainz knows nothing and MusicBrainz was not heard: that is not "no such song".
            Err(m) => Err(m.0.unwrap_or(HALF_STANDS)),
        };
        (songs, end)
    }

    /// The search for `text`; one at a time for the same words, and finished also when nobody waits.
    fn looking_for(
        self: &Arc<Self>,
        key: &str,
        text: &str,
        urgency: Urgency,
    ) -> watch::Receiver<Look> {
        let mut all = lock(&self.looking);
        if let Some((l, rank)) = all.get(key).filter(|l| l.0.has_changed().is_ok()) {
            self.mb.raise(rank, urgency);
            return l.clone();
        }
        let (tell, answer) = watch::channel(Look::default());
        let rank = Rank::from(urgency);
        all.insert(key.to_owned(), (answer.clone(), rank.clone()));
        let (me, key, text) = (Arc::clone(self), key.to_owned(), text.to_owned());
        tokio::spawn(async move {
            let (songs, end) = me.look_for_song(&text, &rank, &tell).await;
            if end == Ok(true) {
                me.found.put(&key, &songs).await;
            } else if !songs.is_empty() {
                keep(&me.halves, key.clone(), songs.clone());
            }
            lock(&me.looking).remove(&key);
            tell.send_modify(|l| {
                l.songs = songs;
                l.end = Some(end);
            });
        });
        answer
    }

    /// What is known for `key` without asking anybody. An old answer stands while it is renewed.
    async fn known_for(self: &Arc<Self>, key: &str, text: &str) -> Option<SongsSoFar> {
        if let Some((songs, young)) = self.found.get(key).await {
            if !young && self.found.may_renew(key) {
                drop(self.looking_for(key, text, Urgency::Background));
            }
            return Some(SongsSoFar { songs, whole: true });
        }
        let halves = lock(&self.halves);
        let (at, songs) = halves.get(key)?;
        (at.elapsed() < HALF_STANDS).then(|| SongsSoFar {
            songs: songs.clone(),
            whole: false,
        })
    }

    pub(super) async fn find_until_any(self: Arc<Self>, text: String) -> Result<SongsSoFar> {
        self.find_until(&text, Look::any).await
    }

    /// Waits until `enough`, or for the end.
    pub(super) async fn find_until(
        self: Arc<Self>,
        text: &str,
        enough: impl Fn(&Look) -> bool,
    ) -> Result<SongsSoFar> {
        let q = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !(2..=100).contains(&q.chars().count()) || plain_words(&q).is_empty() {
            return Err(EngineError::invalid("q", "2 to 100 characters"));
        }
        // The files are named so that they do not tell what somebody typed.
        let key = mark(&["find", &q.to_lowercase()]);
        if let Some(known) = self.known_for(&key, &q).await {
            return Ok(known);
        }
        let mut look = self.looking_for(&key, &q, Urgency::Search);
        let now = look.wait_for(|l| l.end.is_some() || enough(l)).await;
        let now = now.map(|l| l.clone()).map_err(|_| external())?;
        match now.end {
            Some(Err(after)) if now.songs.is_empty() => {
                Err(EngineError::Busy { retry_after: after })
            }
            end => Ok(SongsSoFar {
                songs: now.songs,
                whole: end == Some(Ok(true)),
            }),
        }
    }
}

impl Look {
    fn any(&self) -> bool {
        !self.songs.is_empty()
    }
}

/// A song as ListenBrainz keeps it: with the release people know it from.
fn song_of_facts(id: &str, v: &Value) -> Option<OutSong> {
    let artists = v["artist"]["artists"].as_array().into_iter().flatten();
    let release = &v["release"];
    let on = uuid(&release["release_group_mbid"]).and_then(|mbid| {
        Some(SongRelease {
            mbid,
            title: name(&release["name"])?,
            primary_type: None,
            year: release["year"].as_i64().and_then(|y| i32::try_from(y).ok()),
            grade: 0,
        })
    });
    Some(OutSong {
        mbid: id.to_owned(),
        title: name(&v["recording"]["name"])?,
        artists: artists
            .filter_map(|a| {
                Some(OutPerson {
                    mbid: uuid(&a["artist_mbid"]),
                    name: name(&a["name"])?,
                })
            })
            .collect(),
        duration_ms: v["recording"]["length"].as_u64().filter(|l| *l > 0),
        also: on.iter().map(|r| r.mbid.clone()).collect(),
        on,
        album: None,
        cover: uuid(&release["caa_release_mbid"]).filter(|_| !release["caa_id"].is_null()),
    })
}
