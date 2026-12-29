//! The bytes of a channel, fetched by the engine itself: one endless transport stream, or an HLS
//! playlist followed segment by segment. Every address (redirects, variants, segments) goes through
//! `guard::get_following`, so nothing behind it, ffmpeg least of all, opens a network address.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use swiftly_net::Url;
use tokio::sync::mpsc;

use crate::guard::{FetchError, Fetched, Reach, Source, get_following, parse_tuner_source};
use crate::tsinfo::{Codecs, TsReader, fmp4_codecs};
use crate::{Channel, Tuner};

/// A playlist bigger than this is refused.
const MAX_PLAYLIST: usize = 2 * 1024 * 1024;
/// Time to the first byte of an answer.
const ANSWER: Duration = Duration::from_secs(12);
/// A station that sends nothing for this long is gone.
const STALL: Duration = Duration::from_secs(15);
/// A live playlist without a new segment for this long is gone.
const STALL_LIST: Duration = Duration::from_secs(30);
/// A playlist is joined this many segments before its live edge, like a player would.
const LIVE_BACK: usize = 4;
/// Tries per playlist or segment.
const TRIES: u32 = 3;
/// Bytes read before a stream without any known codec is given up.
const SNIFF_BYTES: usize = 4 * 1024 * 1024;
const SNIFF_TIME: Duration = Duration::from_secs(10);
/// Chunks between the network and ffmpeg.
const QUEUE: usize = 64;

/// Why a channel could not be fed. No variant carries an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedError {
    /// An address may not be fetched.
    Refused,
    /// No or a broken answer.
    NoAnswer,
    /// An HDHomeRun without a free tuner.
    TunerBusy,
    /// Plays only as it comes: encrypted, byte ranges, sound in a playlist of its own, unknown format.
    AsItIs,
    /// The picture cannot be copied (the station changed its format).
    Picture,
    /// Too many feeds.
    Full,
}

impl From<FetchError> for FeedError {
    fn from(e: FetchError) -> Self {
        match e {
            FetchError::Refused(_) => FeedError::Refused,
            FetchError::NoAnswer(_) => FeedError::NoAnswer,
        }
    }
}

impl From<FeedError> for engine_domain::EngineError {
    fn from(e: FeedError) -> Self {
        use engine_domain::EngineError as E;
        match e {
            FeedError::Refused => E::Forbidden,
            FeedError::Full => E::Busy {
                retry_after: Duration::from_secs(10),
            },
            FeedError::TunerBusy => E::External {
                provider: crate::hdhomerun::BUSY_PROVIDER.into(),
            },
            FeedError::NoAnswer | FeedError::AsItIs | FeedError::Picture => E::External {
                provider: "tuner".into(),
            },
        }
    }
}

/// Where a channel comes from.
#[derive(Debug, Clone)]
pub struct Upstream {
    url: String,
    tuner: Source,
    reach: Reach,
    hdhomerun: bool,
    /// Seconds a playlist source delivers at once; 0 for a steady stream.
    burst: Arc<AtomicU32>,
}

impl Upstream {
    pub fn new(channel: &Channel, tuner: &Tuner) -> Self {
        Upstream {
            url: channel.url.clone(),
            tuner: parse_tuner_source(&tuner.source)
                .unwrap_or(Source::File(std::path::PathBuf::new())),
            reach: tuner.reach(),
            hdhomerun: crate::hdhomerun::is_source(&tuner.source),
            burst: Arc::default(),
        }
    }

    pub(crate) fn burst(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.burst)
    }

    async fn get(&self, url: &str) -> Result<Fetched, FeedError> {
        let got = get_following(url, &self.tuner, self.reach, ANSWER, None).await?;
        let status = got.response.status();
        if self.hdhomerun && crate::hdhomerun::is_busy_status(status.as_u16()) {
            return Err(FeedError::TunerBusy);
        }
        if !status.is_success() {
            return Err(FeedError::NoAnswer);
        }
        Ok(got)
    }
}

/// An open channel: its bytes in order, and what they hold.
pub struct Input {
    rx: mpsc::Receiver<Bytes>,
    end: tokio::task::JoinHandle<Result<(), FeedError>>,
    /// Read while looking for the codecs, not yet handed on.
    ahead: std::collections::VecDeque<Bytes>,
    reader: TsReader,
    codecs: Codecs,
    ts: bool,
}

impl Drop for Input {
    fn drop(&mut self) {
        self.end.abort();
    }
}

impl Input {
    /// Connects and reads until the codecs are known.
    pub async fn open(up: Upstream) -> Result<Input, FeedError> {
        let (tx, rx) = mpsc::channel(QUEUE);
        let mut input = Input {
            rx,
            end: tokio::spawn(async move { fetch(&up, &tx).await }),
            ahead: Default::default(),
            reader: TsReader::default(),
            codecs: Codecs::default(),
            ts: true,
        };
        let deadline = tokio::time::Instant::now() + SNIFF_TIME + ANSWER;
        tokio::time::timeout_at(deadline, input.sniff())
            .await
            .map_err(|_| FeedError::NoAnswer)??;
        Ok(input)
    }

    async fn sniff(&mut self) -> Result<(), FeedError> {
        let mut head: Vec<u8> = Vec::new();
        while let Some(b) = self.rx.recv().await {
            head.extend_from_slice(&b);
            self.ahead.push_back(b.clone());
            if self.reader.feed(&b)
                && let Some(c) = self.reader.codecs()
            {
                self.codecs = c.clone();
                return Ok(());
            }
            if head.get(4..8) == Some(b"ftyp")
                && let Some(c) = fmp4_codecs(&head)
            {
                self.codecs = c;
                self.ts = false;
                return Ok(());
            }
            if head.len() > SNIFF_BYTES {
                return Err(FeedError::AsItIs);
            }
        }
        match (&mut self.end).await {
            Ok(Err(e)) => Err(e),
            _ => Err(FeedError::AsItIs),
        }
    }

    pub fn codecs(&self) -> &Codecs {
        &self.codecs
    }

    pub fn is_ts(&self) -> bool {
        self.ts
    }

    /// The next bytes, `None` at the end. When they announce other codecs, `codecs()` has them and
    /// the bytes come again on the next call, so a new reader can start with them.
    pub async fn next(&mut self) -> Option<Result<Bytes, Changed>> {
        if let Some(b) = self.ahead.pop_front() {
            return Some(Ok(b));
        }
        let b = tokio::time::timeout(STALL_LIST + STALL, self.rx.recv())
            .await
            .ok()??;
        if self.ts
            && self.reader.feed(&b)
            && let Some(c) = self.reader.codecs()
            && *c != self.codecs
        {
            self.codecs = c.clone();
            self.ahead.push_back(b);
            return Some(Err(Changed));
        }
        Some(Ok(b))
    }
}

/// The station sends other codecs from here on.
#[derive(Debug, PartialEq, Eq)]
pub struct Changed;

/// Is this address a playlist by its path?
pub fn is_hls(url: &str) -> bool {
    url.split(['?', '#'])
        .next()
        .is_some_and(|p| p.to_ascii_lowercase().ends_with(".m3u8"))
}

/// Fetches the channel into `out` until it ends or nobody listens any more (`Ok`).
async fn fetch(up: &Upstream, out: &mpsc::Sender<Bytes>) -> Result<(), FeedError> {
    let mut got = up.get(&up.url).await?;
    let first = chunk(&mut got.response).await?.unwrap_or_default();
    // The bytes decide, not the name: some providers hide a playlist behind a plain address.
    if first.trim_ascii_start().starts_with(b"#EXTM3U") || first.starts_with(b"\xef\xbb\xbf#EXTM3U")
    {
        let text = rest_of_playlist(first, &mut got.response).await?;
        return follow_playlist(up, got.url, text, out).await;
    }
    let mut next = Some(first);
    while let Some(b) = next {
        if out.send(b).await.is_err() {
            return Ok(());
        }
        next = chunk(&mut got.response).await?;
    }
    Ok(())
}

async fn chunk(r: &mut reqwest::Response) -> Result<Option<Bytes>, FeedError> {
    match tokio::time::timeout(STALL, r.chunk()).await {
        Ok(Ok(b)) => Ok(b),
        _ => Err(FeedError::NoAnswer),
    }
}

async fn rest_of_playlist(first: Bytes, r: &mut reqwest::Response) -> Result<String, FeedError> {
    let mut body = first.to_vec();
    while let Some(b) = chunk(r).await? {
        body.extend_from_slice(&b);
        if body.len() > MAX_PLAYLIST {
            return Err(FeedError::NoAnswer);
        }
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

#[derive(Debug, PartialEq)]
enum Parsed {
    /// The best variant.
    Master(Url),
    Media(Media),
}

#[derive(Debug, PartialEq)]
struct Media {
    seq0: u64,
    target_s: f64,
    init: Option<Url>,
    segments: Vec<Url>,
    ended: bool,
}

/// One attribute of a tag's list (`A=1,B="x,y"`); a key inside another quoted value never matches.
fn attr<'a>(list: &'a str, key: &str) -> Option<&'a str> {
    let mut rest = list;
    while !rest.is_empty() {
        let eq = rest.find('=')?;
        let (k, after) = (rest[..eq].trim(), &rest[eq + 1..]);
        let (value, tail) = if let Some(q) = after.strip_prefix('"') {
            let end = q.find('"')?;
            (&q[..end], q[end + 1..].trim_start_matches(','))
        } else {
            let end = after.find(',').unwrap_or(after.len());
            (&after[..end], after.get(end + 1..).unwrap_or(""))
        };
        if k == key {
            return Some(value);
        }
        rest = tail;
    }
    None
}

fn parse(text: &str, base: &Url) -> Result<Parsed, FeedError> {
    let join = |line: &str| base.join(line.trim()).map_err(|_| FeedError::Refused);
    let mut best: Option<(u64, Url)> = None;
    let mut bandwidth: Option<u64> = None;
    let mut m = Media {
        seq0: 0,
        target_s: 6.0,
        init: None,
        segments: Vec::new(),
        ended: false,
    };
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            bandwidth = Some(
                attr(rest, "BANDWIDTH")
                    .and_then(|b| b.parse().ok())
                    .unwrap_or(0),
            );
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
            if attr(rest, "TYPE") == Some("AUDIO") && attr(rest, "URI").is_some() {
                return Err(FeedError::AsItIs);
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            m.seq0 = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            m.target_s = rest
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .unwrap_or(6.0);
        } else if line.starts_with("#EXT-X-ENDLIST") {
            m.ended = true;
        } else if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            if attr(rest, "METHOD").is_some_and(|v| v != "NONE") {
                return Err(FeedError::AsItIs);
            }
        } else if line.starts_with("#EXT-X-BYTERANGE") {
            return Err(FeedError::AsItIs);
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            if attr(rest, "BYTERANGE").is_some() {
                return Err(FeedError::AsItIs);
            }
            m.init = attr(rest, "URI").map(join).transpose()?;
        } else if line.starts_with('#') {
            // Other tags do not matter for the bytes.
        } else if let Some(bw) = bandwidth.take() {
            if best.as_ref().is_none_or(|(b, _)| bw > *b) {
                best = Some((bw, join(line)?));
            }
        } else {
            m.segments.push(join(line)?);
        }
    }
    Ok(best.map_or(Parsed::Media(m), |(_, u)| Parsed::Master(u)))
}

/// Index of the first segment not yet fetched. A sequence that restarted lower (the station's
/// encoder restarted) begins again with the first segment of the list.
fn start_index(next_seq: Option<u64>, seq0: u64, len: usize, ended: bool) -> usize {
    match next_seq {
        None if ended => 0,
        None => len.saturating_sub(LIVE_BACK),
        Some(n) if n > seq0 + len as u64 => 0,
        Some(n) => usize::try_from(n.saturating_sub(seq0)).unwrap_or(usize::MAX),
    }
}

async fn follow_playlist(
    up: &Upstream,
    mut base: Url,
    mut text: String,
    out: &mpsc::Sender<Bytes>,
) -> Result<(), FeedError> {
    // Always the address the playlist was asked by: its answer may redirect to another edge each time.
    let mut ask = base.clone();
    let mut next_seq: Option<u64> = None;
    let mut init: Option<Url> = None;
    let mut news = Instant::now();
    let mut masters = 0;
    loop {
        match parse(&text, &base)? {
            Parsed::Master(best) => {
                masters += 1;
                if masters > 2 {
                    return Err(FeedError::AsItIs);
                }
                ask = best;
            }
            Parsed::Media(m) => {
                up.burst
                    .store(m.target_s.clamp(0.0, 10.0).ceil() as u32, Ordering::Relaxed);
                let from = start_index(next_seq, m.seq0, m.segments.len(), m.ended);
                let fresh = m.segments.get(from..).unwrap_or(&[]);
                if !fresh.is_empty() {
                    news = Instant::now();
                    if m.init.is_some() && m.init != init {
                        init.clone_from(&m.init);
                        if let Some(i) = &init
                            && !segment(up, i, out).await?
                        {
                            return Ok(());
                        }
                    }
                    for s in fresh {
                        if !segment(up, s, out).await? {
                            return Ok(());
                        }
                    }
                    next_seq = Some(m.seq0 + (from + fresh.len()) as u64);
                }
                if m.ended {
                    return Ok(());
                }
                if news.elapsed() > STALL_LIST {
                    return Err(FeedError::NoAnswer);
                }
                let nap = Duration::from_secs_f64((m.target_s / 2.0).clamp(0.5, 5.0));
                tokio::time::sleep(nap).await;
                if out.is_closed() {
                    return Ok(());
                }
            }
        }
        let mut tries = 1;
        (base, text) = loop {
            let one = async {
                let mut got = up.get(ask.as_str()).await?;
                let first = chunk(&mut got.response).await?.unwrap_or_default();
                Ok::<_, FeedError>((got.url, rest_of_playlist(first, &mut got.response).await?))
            };
            match one.await {
                Err(FeedError::NoAnswer) if tries < TRIES => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                r => break r?,
            }
        };
    }
}

/// One segment, asked again only while none of its bytes went out (nothing is ever doubled).
/// `false` when nobody listens any more.
async fn segment(up: &Upstream, url: &Url, out: &mpsc::Sender<Bytes>) -> Result<bool, FeedError> {
    let mut tries = 1;
    loop {
        let mut sent = false;
        let one = async {
            let mut got = up.get(url.as_str()).await?;
            while let Some(b) = chunk(&mut got.response).await? {
                sent = true;
                if out.send(b).await.is_err() {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        match one.await {
            // A lost segment is a gap in the picture, not the end of the channel.
            Err(FeedError::NoAnswer) if sent => return Ok(true),
            Err(FeedError::NoAnswer) if tries < TRIES => {
                tries += 1;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            r => return r,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(p: &str) -> Result<Media, FeedError> {
        match parse(p, &Url::parse("http://h/live/a.m3u8").unwrap())? {
            Parsed::Media(m) => Ok(m),
            Parsed::Master(_) => panic!("a master"),
        }
    }

    #[test]
    fn segments_and_the_best_variant_are_found() {
        let m = media("#EXTM3U\n#EXT-X-TARGETDURATION:NaN\n#EXT-X-MEDIA-SEQUENCE:7\n#EXTINF:4,\ns1.ts\n#EXTINF:4,\n//other/s2.ts\n").unwrap();
        assert_eq!((m.seq0, m.target_s, m.ended), (7, 6.0, false));
        let urls: Vec<_> = m.segments.iter().map(Url::as_str).collect();
        assert_eq!(urls, ["http://h/live/s1.ts", "http://other/s2.ts"]);
        let p = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=900,CODECS=\"a,b\"\nhi.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=100\nlow.m3u8\n";
        let base = Url::parse("http://h/m.m3u8").unwrap();
        assert_eq!(
            parse(p, &base).unwrap(),
            Parsed::Master(Url::parse("http://h/hi.m3u8").unwrap())
        );
    }

    #[test]
    fn what_a_byte_copy_would_break_plays_as_it_is() {
        for tag in [
            "#EXT-X-KEY:URI=\"k?METHOD=NONE,z\",METHOD=AES-128",
            "#EXT-X-BYTERANGE:1000@0",
            "#EXT-X-MAP:URI=\"all.mp4\",BYTERANGE=\"700@0\"",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"a.m3u8\"",
        ] {
            let p = format!("#EXTM3U\n{tag}\n#EXTINF:4,\ns.ts\n");
            assert_eq!(media(&p), Err(FeedError::AsItIs), "{tag}");
        }
        assert!(media("#EXTM3U\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:4,\ns.ts\n").is_ok());
    }

    #[test]
    fn a_restarted_sequence_starts_again_from_the_first_segment() {
        assert_eq!(start_index(None, 10, 6, false), 2);
        assert_eq!(start_index(Some(5003), 0, 3, false), 0);
        assert_eq!(start_index(Some(13), 10, 3, false), 3);
        assert_eq!(start_index(Some(12), 10, 3, false), 2);
    }
}
