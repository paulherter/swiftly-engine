//! What the administrator should hear about addresses: people lately missed a rule for home because theirs
//! says nothing about where they are, or a proxy brings people the server can not tell apart.

use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard, PoisonError};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

/// Since when, and when last (milliseconds). In between nobody was surely at home.
pub type Span = (i64, i64);

/// How a visitor reaches the server. One way may show the addresses while the other loses them, so each has
/// its own doubt. A proxy may even name its visitors by IPv4 and lose those by IPv6 (it names a gateway
/// then), so nobody it names ends the doubt about it: that ends a week after the last visitor in doubt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Way {
    #[default]
    Direct,
    /// Named by a trusted proxy.
    Proxy,
}

/// By [`Way`].
pub type Spans = [Option<Span>; 2];

/// Kept in memory; [`HomeDoubt::to_store`] says when the database has to hear of it.
#[derive(Default)]
pub struct HomeDoubt(Mutex<Doubt>);

#[derive(Default)]
struct Doubt {
    spans: Spans,
    stored: Spans,
    stored_at: Option<i64>,
}

impl HomeDoubt {
    fn lock(&self) -> MutexGuard<'_, Doubt> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes over what was stored before the start.
    pub fn load(&self, spans: Spans) {
        let mut d = self.lock();
        (d.spans, d.stored) = (spans, spans);
    }

    /// Somebody who may be at home was not shown the accounts, or was refused without a password.
    pub fn missed(&self, way: Way, now: i64) {
        let mut d = self.lock();
        let span = &mut d.spans[way as usize];
        // A time ahead of the clock is from before the clock was put right.
        let since = match *span {
            Some((since, last)) if last <= now && now - last <= 7 * DAY => since,
            _ => now,
        };
        *span = Some((since, now));
    }

    /// An address arrived that proves a visitor at home.
    pub fn surely_home(&self, way: Way) {
        if way == Way::Direct {
            self.lock().spans[way as usize] = None;
        }
    }

    /// Nobody can miss anything any more: every account has a password.
    pub fn settled(&self) {
        self.lock().spans = Spans::default();
    }

    pub fn is_open(&self) -> bool {
        self.lock().spans != Spans::default()
    }

    /// For at least a day no address told anything on one of the ways, and somebody missed a rule there in
    /// the last seven days.
    pub fn shown(&self, now: i64) -> bool {
        let spans = self.lock().spans;
        spans
            .iter()
            .flatten()
            .any(|(since, last)| *last <= now && now - since >= DAY && now - last <= 7 * DAY)
    }

    /// What to write now, when there is something new and the last time was an hour ago.
    pub fn to_store(&self, now: i64) -> Option<Spans> {
        let mut d = self.lock();
        let soon = d.stored_at.is_some_and(|t| t <= now && now - t < HOUR);
        if soon || d.spans == d.stored {
            return None;
        }
        (d.stored, d.stored_at) = (d.spans, Some(now));
        Some(d.spans)
    }
}

/// Why visitors of a proxy can not be told apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    /// It names them, but `trusted_proxies` does not list it.
    Unlisted,
    /// It names nobody.
    Quiet,
    /// It named somebody at home who lies in a range of `trusted_proxies`, so perhaps another proxy.
    Range,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LostProxy {
    pub addr: IpAddr,
    pub why: Lost,
}

/// The last such proxy, in memory: the next request through it brings it back after a start.
#[derive(Default)]
pub struct LostProxies(Mutex<Option<(LostProxy, i64)>>);

impl LostProxies {
    fn lock(&self) -> MutexGuard<'_, Option<(LostProxy, i64)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn note(&self, proxy: LostProxy, now: i64) {
        *self.lock() = Some((proxy, now));
    }

    /// The proxy at `addr` is listed and names its visitors. That says nothing about a range: it is in the
    /// file until the next start.
    pub fn works(&self, addr: IpAddr) {
        self.lock()
            .take_if(|(p, _)| p.addr == addr && p.why != Lost::Range);
    }

    /// The proxy, when somebody came through it in the last day.
    pub fn shown(&self, now: i64) -> Option<LostProxy> {
        let (proxy, at) = (*self.lock())?;
        (at <= now && now - at <= DAY).then_some(proxy)
    }
}
