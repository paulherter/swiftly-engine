//! The live hub (ARCHITECTURE.md 2.7a, 2.12; SECURITY.md 2.15). One per `Core`:
//! - fans engine events out to every socket (`broadcast`, a lagged receiver re-reads state);
//! - holds the commit wake-up (`Db::committed_seq`) that makes sockets pull `sync`;
//! - registers sockets with the per-user and global limits and closes them on revocation;
//! - registers running media answers (a film, a channel), so they can end with the right to them.
//!
//! No HTTP here: the adapters own the WebSocket frames.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use engine_domain::{Event, EventSink, Id};
use std::time::Duration;

use futures_util::{Sink, SinkExt};
use tokio::sync::{broadcast, mpsc, watch};

/// Close code for a revoked device (SEC-10).
pub const CLOSE_REVOKED: u16 = 4003;

/// How a socket is told to close.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Close {
    pub code: u16,
    pub reason: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub per_user: usize,
    pub global: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            per_user: 10,
            global: 1000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    PerUser,
    Global,
    /// The device was revoked between sign-in and registration (SEC-10).
    Revoked,
}

/// A message for one device's sockets (remote control): the Jellyfin `MessageType` and
/// its `Data`. The adapter wraps it in the frame its protocol uses.
#[derive(Debug, Clone, PartialEq)]
pub struct Direct {
    pub kind: String,
    pub data: serde_json::Value,
}

/// Messages waiting per socket; a socket that lets this many pile up is closed (slow consumer).
const DIRECT_QUEUE: usize = 64;

struct Entry {
    user: Id,
    device: Id,
    close: watch::Sender<Option<Close>>,
    direct: mpsc::Sender<Direct>,
    /// The commands this socket carries out right now, if it said so (see [`Slot::set_control`]).
    control: Option<Vec<String>>,
}

/// What a running answer sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Media {
    /// The file of an item, as it is or converted.
    Item(Id),
    /// A Live TV channel.
    Live,
}

/// One running answer (see [`Hub::open_stream`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stream {
    pub id: u64,
    pub user: Id,
    pub device: Id,
    pub media: Media,
}

#[derive(Default)]
struct Streams {
    next: u64,
    map: HashMap<u64, (Stream, watch::Sender<bool>)>,
}

#[derive(Default)]
struct Registry {
    next: u64,
    map: HashMap<u64, Entry>,
}

struct Inner {
    events: broadcast::Sender<Event>,
    wake: watch::Sender<u64>,
    sockets: Mutex<Registry>,
    streams: Mutex<Streams>,
    limits: Limits,
    /// Counts the changes of the library, see [`Hub::library_changes`].
    library: AtomicU64,
}

/// Cheap to clone.
#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

impl Default for Hub {
    fn default() -> Self {
        Hub::with_limits(Limits::default())
    }
}

impl Hub {
    pub fn with_limits(limits: Limits) -> Self {
        Hub {
            inner: Arc::new(Inner {
                events: broadcast::channel(256).0,
                wake: watch::channel(0).0,
                sockets: Mutex::new(Registry::default()),
                streams: Mutex::default(),
                limits,
                library: AtomicU64::new(0),
            }),
        }
    }

    fn reg(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.inner.sockets.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Engine events (scan, user data, sessions, jobs).
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// The highest committed `sync` position seen; sockets pull `sync` when it grows.
    pub fn wake(&self) -> watch::Receiver<u64> {
        self.inner.wake.subscribe()
    }

    /// Records a commit (the server forwards `Db::watch_committed_seq` here).
    pub fn bump(&self, seq: u64) {
        self.inner.wake.send_if_modified(|cur| {
            if seq > *cur {
                *cur = seq;
                true
            } else {
                false
            }
        });
    }

    /// Makes every `wake` receiver fire without a new position (tests, scan end).
    pub fn poke(&self) {
        self.inner.wake.send_modify(|v| *v += 1);
    }

    pub fn sessions_changed(&self) {
        self.emit(Event::SessionsChanged);
    }

    /// Registers a socket of `user` on `device`. Refused over the limits (SEC-58, SEC-87).
    pub fn register(&self, user: Id, device: Id) -> Result<Slot, Refused> {
        let mut reg = self.reg();
        if reg.map.len() >= self.inner.limits.global {
            return Err(Refused::Global);
        }
        if reg.map.values().filter(|e| e.user == user).count() >= self.inner.limits.per_user {
            return Err(Refused::PerUser);
        }
        reg.next += 1;
        let id = reg.next;
        let (tx, rx) = watch::channel(None);
        let (dtx, drx) = mpsc::channel(DIRECT_QUEUE);
        reg.map.insert(
            id,
            Entry {
                user,
                device,
                close: tx,
                direct: dtx,
                control: None,
            },
        );
        Ok(Slot {
            hub: self.clone(),
            id,
            closed: rx,
            direct: Some(drx),
        })
    }

    /// Sends `kind`/`data` to every socket of `device`. A socket whose queue is full is closed
    /// (1008, slow consumer) instead of waiting. Returns how many sockets took the message.
    pub fn send_to_device(&self, device: Id, kind: &str, data: &serde_json::Value) -> usize {
        let reg = self.reg();
        let mut n = 0;
        for e in reg.map.values().filter(|e| e.device == device) {
            let m = Direct {
                kind: kind.to_owned(),
                data: data.clone(),
            };
            match e.direct.try_send(m) {
                Ok(()) => n += 1,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    e.close.send_replace(Some(Close {
                        code: 1008,
                        reason: "slow consumer",
                    }));
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {}
            }
        }
        n
    }

    /// True while a socket of `device` is registered.
    pub fn device_online(&self, device: Id) -> bool {
        self.reg().map.values().any(|e| e.device == device)
    }

    /// What a socket of `device` carries out, while one that said so is open.
    pub fn device_control(&self, device: Id) -> Option<Vec<String>> {
        self.reg()
            .map
            .values()
            .filter(|e| e.device == device)
            .find_map(|e| e.control.clone())
    }

    fn running(&self) -> std::sync::MutexGuard<'_, Streams> {
        self.inner.streams.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Registers a media answer that starts now. Whoever writes its body keeps the slot and stops
    /// when it says so; dropping the slot unregisters.
    pub fn open_stream(&self, user: Id, device: Id, media: Media) -> StreamSlot {
        let mut s = self.running();
        s.next += 1;
        let id = s.next;
        let (tx, rx) = watch::channel(false);
        let entry = Stream {
            id,
            user,
            device,
            media,
        };
        s.map.insert(id, (entry, tx));
        StreamSlot {
            hub: self.clone(),
            id,
            ended: rx,
        }
    }

    /// The media answers running for `user`.
    pub fn streams(&self, user: Id) -> Vec<Stream> {
        let s = self.running();
        s.map
            .values()
            .map(|(e, _)| *e)
            .filter(|e| e.user == user)
            .collect()
    }

    /// Ends the running answers `which` picks (it must not call the hub).
    pub fn end_streams(&self, which: impl Fn(&Stream) -> bool) {
        for (e, end) in self.running().map.values() {
            if which(e) {
                end.send_replace(true);
            }
        }
    }

    /// Closes every socket of these device rows and ends what they play (sign-out, password
    /// change, device delete). Returns the number of sockets.
    pub fn close_devices(&self, devices: &[Id], close: Close) -> usize {
        self.end_streams(|e| devices.contains(&e.device));
        let reg = self.reg();
        let mut n = 0;
        for e in reg.map.values().filter(|e| devices.contains(&e.device)) {
            e.close.send_replace(Some(close.clone()));
            n += 1;
        }
        n
    }

    pub fn close_user(&self, user: Id, close: Close) -> usize {
        let reg = self.reg();
        let mut n = 0;
        for e in reg.map.values().filter(|e| e.user == user) {
            e.close.send_replace(Some(close.clone()));
            n += 1;
        }
        n
    }

    /// Grows with every change of the library. An answer kept for a while is kept with this number, taken before it was
    /// read, and is no longer used once the number is another: nobody is offered a title that was just deleted.
    pub fn library_changes(&self) -> u64 {
        self.inner.library.load(Ordering::SeqCst)
    }

    pub fn socket_count(&self) -> usize {
        self.reg().map.len()
    }
}

impl EventSink for Hub {
    fn emit(&self, event: Event) {
        if matches!(event, Event::LibraryChanged { .. }) {
            self.inner.library.fetch_add(1, Ordering::SeqCst);
        }
        // No receiver is fine.
        let _ = self.inner.events.send(event);
    }
}

/// A registered socket. Dropping it unregisters.
pub struct Slot {
    hub: Hub,
    id: u64,
    closed: watch::Receiver<Option<Close>>,
    direct: Option<mpsc::Receiver<Direct>>,
}

impl Slot {
    /// The queue of messages sent to this socket's device; the socket's loop takes it once.
    pub fn take_direct(&mut self) -> Option<mpsc::Receiver<Direct>> {
        self.direct.take()
    }

    /// This socket carries out `commands` from now on (`None`: no more). It holds for the socket, not for
    /// the device: a browser has one sign-in for all its tabs, and only the tab with a player can stop it.
    pub fn set_control(&self, commands: Option<Vec<String>>) {
        let changed = {
            let mut reg = self.hub.reg();
            let Some(e) = reg.map.get_mut(&self.id) else {
                return;
            };
            let changed = e.control != commands;
            e.control = commands;
            changed
        };
        if changed {
            self.hub.sessions_changed();
        }
    }

    /// Resolves when the hub asks this socket to close.
    pub fn closed(&self) -> impl Future<Output = Close> + Send + 'static {
        let mut rx = self.closed.clone();
        async move {
            match rx.wait_for(Option::is_some).await {
                Ok(v) => v.clone().unwrap_or(Close {
                    code: 1001,
                    reason: "going away",
                }),
                Err(_) => Close {
                    code: 1001,
                    reason: "going away",
                },
            }
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let gone = self.hub.reg().map.remove(&self.id);
        // The others hear at once that nobody carries out commands there any more.
        if gone.is_some_and(|e| e.control.is_some()) {
            self.hub.sessions_changed();
        }
    }
}

/// A running media answer. Dropping it unregisters.
pub struct StreamSlot {
    hub: Hub,
    id: u64,
    ended: watch::Receiver<bool>,
}

impl std::fmt::Debug for StreamSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("StreamSlot").field(&self.id).finish()
    }
}

impl StreamSlot {
    /// Resolves when the answer has to end.
    pub fn ended(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut rx = self.ended.clone();
        async move {
            if rx.wait_for(|end| *end).await.is_err() {
                // The slot is gone, and with it the answer.
                std::future::pending::<()>().await;
            }
        }
    }
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        self.hub.running().map.remove(&self.id);
    }
}

/// Why a writer ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PumpEnd {
    /// The queue closed: the connection ended in order.
    Done,
    /// One send took longer than `stall` (a slow consumer): drop the connection (close 4008).
    Stalled,
    /// The peer is gone.
    SinkFailed,
}

/// The socket writer: sends queued messages one by one, each within `stall`. The queue is a
/// bounded `mpsc` (64 messages, ARCHITECTURE.md 2.7a): a producer that finds it full closes the
/// socket with 4008 instead of waiting.
pub async fn pump<M, S>(rx: &mut mpsc::Receiver<M>, sink: &mut S, stall: Duration) -> PumpEnd
where
    S: Sink<M> + Unpin,
{
    while let Some(m) = rx.recv().await {
        match tokio::time::timeout(stall, sink.send(m)).await {
            Err(_) => return PumpEnd::Stalled,
            Ok(Err(_)) => return PumpEnd::SinkFailed,
            Ok(Ok(())) => {}
        }
    }
    PumpEnd::Done
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn id(n: u8) -> Id {
        Id::from_bytes([n; 16])
    }

    #[test]
    fn limits_per_user_and_global() {
        let hub = Hub::with_limits(Limits {
            per_user: 2,
            global: 3,
        });
        let a = hub.register(id(1), id(10)).unwrap();
        let _b = hub.register(id(1), id(11)).unwrap();
        assert_eq!(hub.register(id(1), id(12)).err(), Some(Refused::PerUser));
        let _c = hub.register(id(2), id(20)).unwrap();
        assert_eq!(hub.register(id(3), id(30)).err(), Some(Refused::Global));
        drop(a);
        assert!(hub.register(id(3), id(30)).is_ok());
    }

    #[tokio::test]
    async fn a_revoked_device_ends_only_what_it_plays() {
        let hub = Hub::default();
        let film = hub.open_stream(id(1), id(10), Media::Item(id(9)));
        let live = hub.open_stream(id(1), id(11), Media::Live);
        let other = hub.open_stream(id(2), id(20), Media::Live);
        assert_eq!(hub.streams(id(1)).len(), 2);
        let revoked = Close {
            code: CLOSE_REVOKED,
            reason: "revoked",
        };
        hub.close_devices(&[id(10)], revoked);
        let short = Duration::from_millis(50);
        assert!(tokio::time::timeout(short, film.ended()).await.is_ok());
        for s in [&live, &other] {
            assert!(tokio::time::timeout(short, s.ended()).await.is_err());
        }
        drop(film);
        assert_eq!(hub.streams(id(1)).len(), 1);
    }

    #[tokio::test]
    async fn close_devices_reaches_only_that_device() {
        let hub = Hub::default();
        let a = hub.register(id(1), id(10)).unwrap();
        let b = hub.register(id(1), id(11)).unwrap();
        let fut = a.closed();
        assert_eq!(
            hub.close_devices(
                &[id(10)],
                Close {
                    code: CLOSE_REVOKED,
                    reason: "revoked"
                }
            ),
            1
        );
        assert_eq!(fut.await.code, CLOSE_REVOKED);
        let pending = tokio::time::timeout(std::time::Duration::from_millis(50), b.closed()).await;
        assert!(pending.is_err());
    }

    /// A sink that never accepts anything stands for a client that does not read.
    #[tokio::test]
    async fn pump_stops_on_a_stalled_sink() {
        let (tx, mut rx) = mpsc::channel::<u8>(4);
        let mut sink = Box::pin(futures_util::sink::unfold((), |(), _m: u8| async {
            std::future::pending::<Result<(), ()>>().await
        }));
        tx.send(1).await.unwrap();
        let end = pump(&mut rx, &mut sink, Duration::from_millis(50)).await;
        assert_eq!(end, PumpEnd::Stalled);
    }

    #[tokio::test]
    async fn direct_reaches_only_that_device_and_closes_a_full_queue() {
        let hub = Hub::default();
        let mut a = hub.register(id(1), id(10)).unwrap();
        let mut b = hub.register(id(1), id(11)).unwrap();
        let mut rx_a = a.take_direct().unwrap();
        let mut rx_b = b.take_direct().unwrap();
        let v = serde_json::json!({"x": 1});
        assert_eq!(hub.send_to_device(id(10), "Play", &v), 1);
        assert_eq!(rx_a.recv().await.unwrap().kind, "Play");
        assert!(rx_b.try_recv().is_err());
        assert!(hub.device_online(id(10)));
        assert!(!hub.device_online(id(99)));
        let closed = b.closed();
        for _ in 0..=DIRECT_QUEUE {
            hub.send_to_device(id(11), "Play", &v);
        }
        assert_eq!(closed.await.reason, "slow consumer");
    }

    #[test]
    fn control_lasts_as_long_as_the_socket_that_said_it() {
        let hub = Hub::default();
        let mut ev = hub.subscribe();
        let player = hub.register(id(1), id(10)).unwrap();
        let other_tab = hub.register(id(1), id(10)).unwrap();
        assert_eq!(hub.device_control(id(10)), None, "connected is not enough");
        player.set_control(Some(vec!["PlayState".into()]));
        player.set_control(Some(vec!["PlayState".into()]));
        assert_eq!(hub.device_control(id(10)).unwrap(), ["PlayState"]);
        assert_eq!(hub.device_control(id(11)), None);
        drop(player);
        assert_eq!(
            hub.device_control(id(10)),
            None,
            "the tab with the player is gone"
        );
        assert!(hub.device_online(id(10)));
        drop(other_tab);
        // Told twice: it began, it ended. A repeat and a tab without a player say nothing.
        let mut told = 0;
        while ev.try_recv().is_ok() {
            told += 1;
        }
        assert_eq!(told, 2);
    }

    #[test]
    fn bump_only_grows() {
        let hub = Hub::default();
        let rx = hub.wake();
        hub.bump(5);
        hub.bump(3);
        assert_eq!(*rx.borrow(), 5);
    }
}
