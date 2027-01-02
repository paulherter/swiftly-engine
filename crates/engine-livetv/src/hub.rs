//! Channels as HLS for players that cannot take the station's own stream: one ffmpeg per channel
//! (`engine_ffmpeg::live`), fed by one connection (`feed`), shared by everybody who watches it.
//! Many providers allow a single connection, so nothing here opens a second one to look.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use engine_domain::{Id, Result};
pub use engine_ffmpeg::live::is_live_file;
use engine_ffmpeg::live::{LIVE_PLAYLIST, live_command};
use engine_ffmpeg::{LiveCard, LivePicture, LiveSound, LiveSpec};
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;

use crate::feed::{FeedError, Input, Upstream};
use crate::tsinfo::Codecs;

/// Copy feeds at once. They cost next to no CPU; this bounds connections and disk.
pub const MAX_COPIES: usize = 8;
/// A feed nobody asks for ends after this long.
const IDLE: Duration = Duration::from_secs(30);
/// What a channel sends is remembered this long.
const KNOWN: Duration = Duration::from_secs(24 * 3600);
/// The first playlist answer waits until a player can start (`target`), at most this long.
const START: Duration = Duration::from_secs(20);
/// And this long for enough to bridge the bursts of a playlist source.
const BURST_WAIT: Duration = Duration::from_secs(3);
/// Restarts in a row before a feed is given up.
const RESTARTS: u32 = 3;
/// A run this long counts as healthy again.
const HEALTHY: Duration = Duration::from_secs(60);
/// A refusal this fast is asked again once.
const QUICK_NO: Duration = Duration::from_secs(3);
/// ffmpeg writes no new segment for this long: start it again.
const STUCK: Duration = Duration::from_secs(20);

/// What happens to the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    Copy,
    /// To H.264.
    Convert,
}

/// Holds a place in a limit until it is dropped.
pub type Slot = Box<dyn Any + Send>;

/// The card that converts a picture in this codec, if any.
pub type CardOf = Arc<dyn Fn(&str) -> Option<LiveCard> + Send + Sync>;

/// How a viewer gets the channel, decided from its codecs.
pub enum Way {
    /// The station's own stream.
    AsItIs,
    Feed(Mode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Runs,
    /// Nobody watched any more.
    Over,
    Failed(FeedError),
}

struct Feed {
    dir: PathBuf,
    state: Mutex<State>,
    asked: Mutex<Instant>,
    viewers: Mutex<HashSet<String>>,
    /// The segments behind a break seen so far, for the playlist's discontinuity number.
    breaks: Mutex<HashSet<String>>,
    burst: Arc<AtomicU32>,
    /// The target duration told to players; it must not change.
    target: OnceLock<u32>,
    end: Notify,
    /// The card wrote nothing for this feed: the CPU converts it from then on.
    no_card: AtomicBool,
}

struct Inner {
    ffmpeg: PathBuf,
    root: PathBuf,
    idle: Duration,
    feeds: Mutex<HashMap<(Id, Mode), Arc<Feed>>>,
    known: Mutex<HashMap<Id, (Instant, Codecs)>>,
    /// One look at a channel at a time, so two viewers never open two connections.
    gates: Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
    folder: AtomicU64,
    card: OnceLock<CardOf>,
}

#[derive(Clone)]
pub struct FeedHub(Arc<Inner>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FeedHub {
    /// `root` belongs to the hub alone: what an earlier run left there is removed.
    pub fn new(ffmpeg: PathBuf, root: PathBuf) -> Self {
        Self::with_idle(ffmpeg, root, IDLE)
    }

    pub fn with_idle(ffmpeg: PathBuf, root: PathBuf, idle: Duration) -> Self {
        let _ = std::fs::remove_dir_all(&root);
        FeedHub(Arc::new(Inner {
            ffmpeg,
            root,
            idle,
            feeds: Mutex::default(),
            known: Mutex::default(),
            gates: Mutex::default(),
            folder: AtomicU64::new(0),
            card: OnceLock::new(),
        }))
    }

    /// Converted pictures are made on the card `of` names.
    #[must_use]
    pub fn with_card(self, of: CardOf) -> Self {
        let _ = self.0.card.set(of);
        self
    }

    /// What the channel sends, when it was looked at in the last 24 hours.
    pub fn known(&self, channel: Id) -> Option<Codecs> {
        lock(&self.0.known)
            .get(&channel)
            .filter(|(at, _)| at.elapsed() < KNOWN)
            .map(|(_, c)| c.clone())
    }

    pub fn running(&self) -> usize {
        lock(&self.0.feeds).len()
    }

    /// Finds out what the channel sends (from memory, or over the connection the feed then uses)
    /// and starts a feed for `viewer` when `way` says so. `way` hears whether a connection is open.
    /// `slot` is asked once, when a converted picture starts.
    pub async fn open(
        &self,
        channel: Id,
        up: Upstream,
        viewer: &str,
        way: impl FnOnce(&Codecs, bool) -> Result<Way>,
        slot: impl FnOnce() -> Result<Slot>,
    ) -> Result<(Option<Codecs>, Option<Mode>)> {
        let gate = Arc::clone(lock(&self.0.gates).entry(channel).or_default());
        let _one = gate.lock().await;
        let (codecs, input) = match self.known(channel) {
            Some(c) => (c, None),
            None => {
                let begun = Instant::now();
                let mut i = Input::open(up.clone()).await;
                // A provider that allows one connection may still count the channel just left.
                if matches!(i, Err(FeedError::NoAnswer | FeedError::TunerBusy))
                    && begun.elapsed() < QUICK_NO
                {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    i = Input::open(up.clone()).await;
                }
                let i = match i {
                    Err(FeedError::AsItIs) => return Ok((None, None)),
                    i => i?,
                };
                self.remember(channel, i.codecs());
                (i.codecs().clone(), Some(i))
            }
        };
        let mode = match way(&codecs, input.is_some())? {
            Way::AsItIs => return Ok((Some(codecs), None)),
            Way::Feed(m) => m,
        };
        self.start(channel, mode, up, input, viewer, slot)?;
        Ok((Some(codecs), Some(mode)))
    }

    fn remember(&self, channel: Id, c: &Codecs) {
        let mut known = lock(&self.0.known);
        known.retain(|_, (at, _)| at.elapsed() < KNOWN);
        known.insert(channel, (Instant::now(), c.clone()));
    }

    /// The running feed of the channel with `viewer` added, or a new one. A viewer whose feed ended
    /// meanwhile (a long pause) comes back this way too.
    fn start(
        &self,
        channel: Id,
        mode: Mode,
        up: Upstream,
        input: Option<Input>,
        viewer: &str,
        slot: impl FnOnce() -> Result<Slot>,
    ) -> Result<Arc<Feed>> {
        let mut feeds = lock(&self.0.feeds);
        if let Some(f) = feeds.get(&(channel, mode)) {
            lock(&f.viewers).insert(viewer.to_owned());
            *lock(&f.asked) = Instant::now();
            return Ok(Arc::clone(f));
        }
        let slot = match mode {
            Mode::Convert => Some(slot()?),
            Mode::Copy if feeds.keys().filter(|k| k.1 == Mode::Copy).count() >= MAX_COPIES => {
                return Err(FeedError::Full.into());
            }
            Mode::Copy => None,
        };
        let n = self.0.folder.fetch_add(1, Ordering::Relaxed);
        let f = Arc::new(Feed {
            dir: self.0.root.join(n.to_string()),
            state: Mutex::new(State::Runs),
            asked: Mutex::new(Instant::now()),
            viewers: Mutex::new(HashSet::from([viewer.to_owned()])),
            breaks: Mutex::default(),
            burst: up.burst(),
            target: OnceLock::new(),
            end: Notify::new(),
            no_card: AtomicBool::new(false),
        });
        feeds.insert((channel, mode), Arc::clone(&f));
        let (hub, feed) = (self.clone(), Arc::clone(&f));
        tokio::spawn(async move {
            let _slot = slot;
            let error = hub.run(channel, mode, up, input, &feed).await;
            {
                let mut feeds = lock(&hub.0.feeds);
                if feeds
                    .get(&(channel, mode))
                    .is_some_and(|x| Arc::ptr_eq(x, &feed))
                {
                    feeds.remove(&(channel, mode));
                }
            }
            *lock(&feed.state) = error.map_or(State::Over, State::Failed);
            let _ = tokio::fs::remove_dir_all(&feed.dir).await;
        });
        Ok(f)
    }

    /// `viewer` stopped watching: a feed without viewers ends at once, so the provider's one
    /// connection is free for the next channel.
    pub fn leave(&self, viewer: &str) {
        for f in lock(&self.0.feeds).values() {
            let mut v = lock(&f.viewers);
            if v.remove(viewer) && v.is_empty() {
                f.end.notify_one();
            }
        }
    }

    /// The playlist for a viewer, every file name through `address`. The first one waits until a
    /// player can start with it.
    pub async fn playlist(
        &self,
        channel: Id,
        mode: Mode,
        up: Upstream,
        viewer: &str,
        slot: impl Fn() -> Result<Slot>,
        address: impl Fn(&str) -> String,
    ) -> Result<String> {
        let mut f = self.start(channel, mode, up.clone(), None, viewer, &slot)?;
        let begun = Instant::now();
        loop {
            let text = tokio::fs::read_to_string(f.dir.join(LIVE_PLAYLIST))
                .await
                .unwrap_or_default();
            let burst = f.burst.load(Ordering::Relaxed);
            let known = f.target.get().copied();
            if let Some(t) = known.or_else(|| target(&text, burst, begun.elapsed() > BURST_WAIT)) {
                let t = *f.target.get_or_init(|| t);
                let gone = breaks_gone(&mut lock(&f.breaks), &text);
                return Ok(rewrite(&text, t, gone, address));
            }
            let state = *lock(&f.state);
            match state {
                State::Runs => {}
                State::Failed(e) => return Err(e.into()),
                // It ended while this viewer arrived.
                State::Over => f = self.start(channel, mode, up.clone(), None, viewer, &slot)?,
            }
            if begun.elapsed() > START {
                return Err(FeedError::NoAnswer.into());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// A segment or the init segment of a running feed.
    pub fn file(&self, channel: Id, mode: Mode, name: &str) -> Option<PathBuf> {
        if !is_live_file(name) {
            return None;
        }
        let f = Arc::clone(lock(&self.0.feeds).get(&(channel, mode))?);
        *lock(&f.asked) = Instant::now();
        Some(f.dir.join(name))
    }

    /// Runs until nobody watches (`None`) or the channel gives up.
    async fn run(
        &self,
        channel: Id,
        mode: Mode,
        up: Upstream,
        mut input: Option<Input>,
        feed: &Feed,
    ) -> Option<FeedError> {
        if tokio::fs::create_dir_all(&feed.dir).await.is_err() {
            return Some(FeedError::NoAnswer);
        }
        let mut failed = 0;
        loop {
            let started = Instant::now();
            let one = self.one_run(channel, mode, &up, &mut input, feed);
            let why = tokio::select! {
                () = self.unwatched(feed) => return None,
                why = one => why,
            };
            if started.elapsed() > HEALTHY {
                failed = 0;
            }
            match why {
                // The station changed its format: the same connection goes on.
                Ok(()) => continue,
                Err(e @ (FeedError::Refused | FeedError::AsItIs | FeedError::Picture)) => {
                    return Some(e);
                }
                Err(e) if failed >= RESTARTS => return Some(e),
                Err(e) => {
                    failed += 1;
                    tracing::warn!(channel = %channel, ?e, failed, "live feed broke off, connecting again");
                    input = None;
                    tokio::select! {
                        () = self.unwatched(feed) => return None,
                        () = tokio::time::sleep(Duration::from_millis(500) * failed) => {}
                    }
                }
            }
        }
    }

    async fn unwatched(&self, feed: &Feed) {
        loop {
            let left = self.0.idle.saturating_sub(lock(&feed.asked).elapsed());
            if left.is_zero() {
                return;
            }
            tokio::select! {
                () = feed.end.notified() => {
                    if lock(&feed.viewers).is_empty() {
                        return;
                    }
                }
                () = tokio::time::sleep(left) => {}
            }
        }
    }

    /// One ffmpeg from start to end. `Ok` = the codecs changed and `input` goes on.
    async fn one_run(
        &self,
        channel: Id,
        mode: Mode,
        up: &Upstream,
        slot: &mut Option<Input>,
        feed: &Feed,
    ) -> std::result::Result<(), FeedError> {
        let input = match slot {
            Some(i) => i,
            None => slot.insert(Input::open(up.clone()).await?),
        };
        self.remember(channel, input.codecs());
        let mut spec = plan(input.codecs(), input.is_ts(), mode).ok_or(FeedError::Picture)?;
        if feed.dir.join(LIVE_PLAYLIST).exists() {
            spec.first_segment = None;
        }
        if mode == Mode::Convert && !feed.no_card.load(Ordering::Relaxed) {
            let codec = input.codecs().video.as_ref().map(|v| v.codec);
            spec.card = codec.and_then(|c| self.0.card.get()?(c));
        }
        let list = feed.dir.join(LIVE_PLAYLIST);
        let written = || std::fs::metadata(&list).and_then(|m| m.modified()).ok();
        let before = written();
        let command =
            live_command(&self.0.ffmpeg, &feed.dir, &spec).map_err(|_| FeedError::NoAnswer)?;
        let mut child = tokio::process::Command::from(command)
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| FeedError::NoAnswer)?;
        let mut stdin = child.stdin.take().ok_or(FeedError::NoAnswer)?;
        let mut why = Err(FeedError::NoAnswer);
        let mut gave_up = true;
        {
            let pump = async {
                loop {
                    match input.next().await {
                        Some(Ok(b)) => {
                            if stdin.write_all(&b).await.is_err() {
                                break (Err(FeedError::NoAnswer), true);
                            }
                        }
                        Some(Err(_)) => break (Ok(()), false),
                        None => break (Err(FeedError::NoAnswer), false),
                    }
                }
            };
            tokio::select! {
                r = pump => (why, gave_up) = r,
                () = stuck(&feed.dir) => tracing::warn!(channel = %channel, "live feed makes no segments"),
                _ = child.wait() => {}
            }
        }
        // The end of its input lets ffmpeg finish the last segment.
        drop(stdin);
        if tokio::time::timeout(Duration::from_secs(3), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
        // ffmpeg ended or stood still by itself, and nothing came out of it.
        if spec.card.is_some() && why.is_err() && written() == before && gave_up {
            tracing::warn!(channel = %channel, "the graphics card does not convert this channel, the processor does it");
            feed.no_card.store(true, Ordering::Relaxed);
        }
        if why.is_err() {
            let log = tokio::fs::read(feed.dir.join("ffmpeg.log")).await;
            let log = String::from_utf8_lossy(log.as_deref().unwrap_or_default()).into_owned();
            let last: Vec<&str> = log.lines().rev().take(3).collect();
            tracing::debug!(channel = %channel, ?last, "live feed: ffmpeg ended");
        }
        why
    }
}

/// Ends when the playlist was not written for `STUCK`.
async fn stuck(dir: &Path) {
    let list = dir.join(LIVE_PLAYLIST);
    let written = || std::fs::metadata(&list).and_then(|m| m.modified()).ok();
    let mut last = (written(), Instant::now());
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let now = written();
        if now != last.0 {
            last = (now, Instant::now());
        } else if last.1.elapsed() > STUCK {
            return;
        }
    }
}

/// How ffmpeg treats these codecs; `None` when the picture would have to be converted.
fn plan(c: &Codecs, ts: bool, mode: Mode) -> Option<LiveSpec> {
    let video = c.video.as_ref();
    let picture = match (video.map(|v| v.codec), mode) {
        (None, _) => LivePicture::None,
        (Some(_), Mode::Convert) => LivePicture::H264,
        (Some("h264"), Mode::Copy) => LivePicture::Copy { hevc: false },
        (Some("hevc"), Mode::Copy) => LivePicture::Copy { hevc: true },
        (Some(_), Mode::Copy) => return None,
    };
    let audio = c.main_audio();
    Some(LiveSpec {
        picture,
        sound: match audio.map(|a| a.codec) {
            None => LiveSound::None,
            Some("aac") => LiveSound::Copy,
            Some(_) => LiveSound::Aac,
        },
        video_pid: video.map(|t| t.pid).filter(|_| ts),
        audio_pid: audio.map(|t| t.pid).filter(|_| ts),
        ts,
        // Grows faster than segments are made, so a feed that starts again later never offers a
        // player a number it has seen.
        first_segment: SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs())
            .or(Some(0)),
        card: None,
    })
}

/// The target duration to tell players, once the playlist is long enough to start with: three times
/// that duration (RFC 8216; Chromium's own player refuses a shorter one). A player stays that far
/// behind the end, so it is at least a burst of the source, else the picture stops between two of
/// them. `patient`: waited long enough for that.
fn target(text: &str, burst: u32, patient: bool) -> Option<u32> {
    let own: u32 = text
        .lines()
        .find_map(|l| l.strip_prefix("#EXT-X-TARGETDURATION:"))?
        .trim()
        .parse()
        .ok()?;
    let long: Vec<f64> = text
        .lines()
        .filter_map(|l| l.strip_prefix("#EXTINF:")?.split(',').next()?.parse().ok())
        .collect();
    let third = (long.iter().sum::<f64>() / 3.0 + 0.05) as u32;
    if long.len() < 3 {
        None
    } else if third >= own.max(burst) {
        Some(own.max(burst))
    } else {
        // Short segments between long ones: three are enough for every player.
        patient.then(|| own.max(third))
    }
}

/// How many breaks left the window of the playlist. ffmpeg does not write that number, and without it
/// a player puts the segments behind a break on the wrong clock once the mark is gone.
fn breaks_gone(seen: &mut HashSet<String>, text: &str) -> usize {
    let mut here = 0;
    let mut mark = false;
    for line in text.lines() {
        if line == "#EXT-X-DISCONTINUITY" {
            mark = true;
        } else if !line.is_empty() && !line.starts_with('#') && std::mem::take(&mut mark) {
            here += 1;
            seen.insert(line.to_owned());
        }
    }
    seen.len().saturating_sub(here)
}

fn rewrite(
    text: &str,
    target: u32,
    breaks_gone: usize,
    address: impl Fn(&str) -> String,
) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for line in text.lines() {
        if let Some((a, rest)) = line.split_once("URI=\"")
            && let Some((name, b)) = rest.split_once('"')
        {
            out.push_str(&format!("{a}URI=\"{}\"{b}", address(name)));
        } else if let Some(own) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            let own = own.trim().parse().unwrap_or(target);
            out.push_str(&format!("#EXT-X-TARGETDURATION:{}", target.max(own)));
        } else if line.is_empty() || line.starts_with('#') {
            out.push_str(line);
        } else {
            out.push_str(&address(line));
        }
        out.push('\n');
        if breaks_gone > 0 && line.starts_with("#EXT-X-MEDIA-SEQUENCE:") {
            out.push_str(&format!("#EXT-X-DISCONTINUITY-SEQUENCE:{breaks_gone}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_gets_a_playlist_it_can_start_with() {
        let list = |own: u32, long: &[f64]| {
            let mut t = format!("#EXTM3U\n#EXT-X-TARGETDURATION:{own}\n");
            for (i, s) in long.iter().enumerate() {
                t.push_str(&format!("#EXTINF:{s:.6},\ns{i}.ts\n"));
            }
            t
        };
        // Chromium 159: "could not parse" with two segments, plays with three.
        assert_eq!(target(&list(2, &[2.0; 2]), 0, true), None);
        assert_eq!(target(&list(2, &[2.0; 3]), 0, false), Some(2));
        // A source that delivers four seconds at once: the player stays twelve behind.
        assert_eq!(target(&list(2, &[2.0; 5]), 4, false), None);
        assert_eq!(target(&list(2, &[2.0; 6]), 4, false), Some(4));
        assert_eq!(target(&list(2, &[2.0; 5]), 10, true), Some(3));
        assert_eq!(target("", 0, true), None);
        let out = rewrite(&list(2, &[2.0; 6]), 4, 0, str::to_owned);
        assert!(out.contains("#EXT-X-TARGETDURATION:4\n"), "{out}");
    }

    #[test]
    fn a_break_that_left_the_window_is_still_counted() {
        let mut seen = HashSet::new();
        let list = |first: u32, breaks: &[u32]| {
            let mut t = format!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:{first}\n");
            for n in first..first + 3 {
                if breaks.contains(&n) {
                    t.push_str("#EXT-X-DISCONTINUITY\n");
                }
                t.push_str(&format!("#EXTINF:2.0,\ns{n}.ts\n"));
            }
            t
        };
        for (first, gone) in [(1, 0), (2, 0), (3, 1), (4, 1), (5, 2)] {
            let text = list(first, &[2, 4]);
            assert_eq!(breaks_gone(&mut seen, &text), gone, "from {first}");
            let out = rewrite(&text, 2, gone, |n| format!("{n}?k=1"));
            let tag = format!("SEQUENCE:{first}\n#EXT-X-DISCONTINUITY-SEQUENCE:{gone}\n");
            assert_eq!(out.contains(&tag), gone > 0);
            assert!(out.contains(&format!("\ns{first}.ts?k=1\n")));
        }
    }
}
