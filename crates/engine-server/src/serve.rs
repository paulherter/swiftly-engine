//! The accept loop with hyper limits (SECURITY.md 2.19): header read timeout 10 s, at most 100
//! headers, 16 KB of headers, 1,024 connections, graceful shutdown.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;

use crate::admit::{Door, Plain, admit, group};

/// `docker stop` (SIGTERM) or Ctrl-C. It listens from the moment it is made: a stop that comes while
/// the server still starts its background work is kept until somebody asks. A listener made only
/// then would miss it, and Docker kills the server with an open database.
#[cfg(unix)]
pub struct StopSignal {
    term: tokio::signal::unix::Signal,
    int: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl StopSignal {
    /// # Errors
    /// The system gives no signal handler.
    pub fn listen() -> std::io::Result<StopSignal> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(StopSignal {
            term: signal(SignalKind::terminate())?,
            int: signal(SignalKind::interrupt())?,
        })
    }

    /// Returns once a stop was asked for since `listen` (or since the last call).
    pub async fn asked(&mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.int.recv() => {}
        }
    }
}

#[cfg(not(unix))]
pub struct StopSignal;

#[cfg(not(unix))]
impl StopSignal {
    pub fn listen() -> std::io::Result<StopSignal> {
        Ok(StopSignal)
    }

    pub async fn asked(&mut self) {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// This part of the connections is for private addresses only.
const KEPT_FOR_HOME: usize = 16;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_connections: usize,
    /// Connections of one peer that is no trusted proxy, and requests in flight of one visitor, also
    /// behind a proxy ([`crate::admit`]).
    pub max_per_ip: usize,
    /// Requests in flight of everybody together as long as nobody asked who is signed in: the rest of the
    /// connections is for people who are, and for those at home.
    pub max_guests: usize,
    /// How long a request waits for a place when its visitor has too many in flight.
    pub place_timeout: Duration,
    /// The body of a request from outside must be complete within this, unless its sender is signed in.
    pub body_timeout: Duration,
    /// A body of which nothing comes for this long ends its request, whoever sends it.
    pub body_stall: Duration,
    /// The first request's headers must be complete within this (slowloris).
    pub header_timeout: Duration,
    /// How long an idle keep-alive connection may wait for its next request (Kestrel: 130 s).
    pub idle_timeout: Duration,
    /// A write that makes no progress this long closes the connection (a dead reader).
    pub write_stall: Duration,
    pub max_headers: usize,
    pub max_header_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_connections: 1024,
            max_per_ip: 64,
            max_guests: 768,
            place_timeout: Duration::from_secs(5),
            body_timeout: Duration::from_secs(10),
            body_stall: Duration::from_secs(15),
            header_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(130),
            write_stall: Duration::from_secs(60),
            max_headers: 100,
            max_header_bytes: 16 * 1024,
        }
    }
}

/// Open connections per client IP; the guard gives the slot back on drop.
#[derive(Clone, Default)]
struct PerIp(Arc<Mutex<HashMap<IpAddr, usize>>>);

struct IpSlot {
    map: PerIp,
    ip: IpAddr,
}

impl PerIp {
    fn take(&self, ip: IpAddr, max: usize) -> Option<IpSlot> {
        let ip = group(ip, engine_auth::is_private(ip));
        let mut m = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let n = m.entry(ip).or_insert(0);
        if *n >= max {
            return None;
        }
        *n += 1;
        Some(IpSlot {
            map: self.clone(),
            ip,
        })
    }
}

impl Drop for IpSlot {
    fn drop(&mut self) {
        let mut m = self.map.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = m.get_mut(&self.ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                m.remove(&self.ip);
            }
        }
    }
}

/// Fails a write that stalls: a client that stops reading can not hold a connection forever.
struct StallGuard<T> {
    inner: T,
    limit: Duration,
    timer: Pin<Box<tokio::time::Sleep>>,
    waiting: bool,
}

impl<T> StallGuard<T> {
    fn new(inner: T, limit: Duration) -> Self {
        StallGuard {
            inner,
            limit,
            timer: Box::pin(tokio::time::sleep(limit)),
            waiting: false,
        }
    }

    /// Passes on how far the write, the flush or the goodbye got, or fails it once it stalled too long.
    fn in_time<R>(
        &mut self,
        cx: &mut Context<'_>,
        got: Poll<std::io::Result<R>>,
    ) -> Poll<std::io::Result<R>> {
        if got.is_ready() {
            self.waiting = false;
            return got;
        }
        if !self.waiting {
            self.waiting = true;
            self.timer
                .as_mut()
                .reset(tokio::time::Instant::now() + self.limit);
        }
        if self.timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(std::io::ErrorKind::TimedOut.into()));
        }
        Poll::Pending
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for StallGuard<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for StallGuard<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let got = Pin::new(&mut self.inner).poll_write(cx, data);
        self.in_time(cx, got)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        // TLS takes what is written into a buffer of its own: a client that stops reading shows here.
        let got = Pin::new(&mut self.inner).poll_flush(cx);
        self.in_time(cx, got)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let got = Pin::new(&mut self.inner).poll_shutdown(cx);
        self.in_time(cx, got)
    }
}

/// Binds `[::]:port` (dual-stack where the kernel allows it) and falls back to `0.0.0.0`.
pub async fn bind(port: u16) -> std::io::Result<TcpListener> {
    match TcpListener::bind(("::", port)).await {
        Ok(l) => Ok(l),
        Err(e) => {
            tracing::info!(error = %e, "IPv6 is not available, listening on IPv4 only");
            TcpListener::bind(("0.0.0.0", port)).await
        }
    }
}

/// Answers a connection the server has no room for with `503` + `Retry-After`, then closes it.
/// The answer goes out at once; then what the client sent is read (bounded, 1 s) so closing does not reset it away.
async fn shed(mut stream: tokio::net::TcpStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let work = async {
        let _ = stream
            .write_all(
                b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nCache-Control: no-store\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        let _ = stream.shutdown().await;
        // Take what the client already sent, so closing does not reset the answer away.
        let mut buf = [0u8; 2048];
        let _ = stream.read(&mut buf).await;
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), work).await;
}

/// What a connection is read from and written to: the socket itself, or TLS on it.
trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

/// The TLS of a connection, in time. `None`: none came about, or the certificate authority only asked its
/// question, which the handshake alone answers.
async fn open_tls(
    tls: &TlsAcceptor,
    stream: tokio::net::TcpStream,
    limits: Limits,
) -> Option<Box<dyn Io>> {
    let shake = tokio::time::timeout(limits.header_timeout, tls.accept(stream));
    let stream = shake.await.ok()?.ok()?;
    (stream.get_ref().1.alpn_protocol() != Some(crate::outside::tls::ACME_ALPN))
        .then(|| Box::new(stream) as Box<dyn Io>)
}

/// Serves `router` until `shutdown` completes, then lets running requests finish (10 s).
/// Every request carries the peer address as `ConnectInfo<SocketAddr>`, as
/// `into_make_service_with_connect_info` would add it.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    limits: Limits,
    shutdown: impl Future<Output = ()>,
) {
    serve_at(listener, router, limits, Arc::new(Plain), shutdown).await;
}

/// [`serve`] with somebody who knows the trusted proxies and who is signed in.
pub async fn serve_at(
    listener: TcpListener,
    router: Router,
    limits: Limits,
    door: Arc<dyn Door>,
    shutdown: impl Future<Output = ()>,
) {
    serve_on(listener, router, limits, door, None, shutdown).await;
}

/// [`serve_at`] with the same limits, over TLS when a configuration is given: then every request carries
/// [`engine_auth::OverTls`].
pub async fn serve_on(
    listener: TcpListener,
    router: Router,
    limits: Limits,
    door: Arc<dyn Door>,
    tls: Option<Arc<ServerConfig>>,
    shutdown: impl Future<Output = ()>,
) {
    // Every request runs in its own task: a panicking handler costs that request only.
    // How many may run is decided in front of it, by who asks.
    let guard = crate::isolate::ReqLimits {
        max_in_flight: limits.max_connections,
        ..Default::default()
    };
    let router = crate::isolate::guard_with(router, guard);
    let router = admit(router, Arc::clone(&door), limits);
    // Outside of `admit`: it judges where a request comes from, and has to know by which port.
    let router = match &tls {
        Some(_) => router.layer(axum::Extension(engine_auth::OverTls)),
        None => router,
    };
    let tls = tls.map(TlsAcceptor::from);
    let permits = Arc::new(Semaphore::new(limits.max_connections));
    // Who comes from outside, also through a proxy, leaves some connections to the house. The own HTTPS port is
    // there for outside only and keeps none.
    let kept = limits.max_connections / KEPT_FOR_HOME;
    let outside = Arc::new(Semaphore::new(limits.max_connections - kept));
    let shedders = Arc::new(Semaphore::new(64));
    let per_ip = PerIp::default();
    let (stop_tx, stop_rx) = watch::channel(false);
    let mut conns = JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        let accepted = tokio::select! {
            () = &mut shutdown => break,
            a = listener.accept() => a,
        };
        let (stream, peer) = match accepted {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!(error = %e, "accept failed");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        // A proxy brings everybody over its own address: there the requests are counted, by visitor.
        // The own HTTPS port has no proxy in front: a trusted address there is a router or Docker.
        let proxy = tls.is_none() && door.is_proxy(peer.ip());
        let permit = if tls.is_some() || (engine_auth::is_private(peer.ip()) && !proxy) {
            Arc::clone(&permits).try_acquire_owned().map(|p| (p, None))
        } else {
            Arc::clone(&outside)
                .try_acquire_owned()
                .and_then(|o| Ok((Arc::clone(&permits).try_acquire_owned()?, Some(o))))
        };
        let Ok(permit) = permit else {
            // The 1,025th connection is not queued: it gets a short 503 with Retry-After (a
            // client that retries is served once room is free), and only while few such
            // answers are being written; beyond that the socket is just closed.
            if tls.is_none()
                && let Ok(p) = Arc::clone(&shedders).try_acquire_owned()
            {
                tokio::spawn(async move {
                    shed(stream).await;
                    drop(p);
                });
            }
            continue;
        };
        let slot = if proxy {
            None
        } else if let Some(slot) = per_ip.take(peer.ip(), limits.max_per_ip) {
            Some(slot)
        } else {
            drop(stream);
            continue;
        };
        let _ = stream.set_nodelay(true);
        // Set once the first request's headers are parsed; until then `header_timeout` rules.
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = Arc::clone(&started);
        let app = router
            .clone()
            .layer(axum::Extension(ConnectInfo::<SocketAddr>(peer)))
            .layer(axum::middleware::map_request(
                move |req: axum::http::Request<axum::body::Body>| {
                    seen.store(true, std::sync::atomic::Ordering::Relaxed);
                    std::future::ready(req)
                },
            ));
        let mut stop = stop_rx.clone();
        let tls = tls.clone();
        conns.spawn(async move {
            let (_permit, _slot) = (permit, slot);
            let stream: Box<dyn Io> = match tls {
                None => Box::new(stream),
                Some(tls) => match open_tls(&tls, stream, limits).await {
                    Some(s) => s,
                    None => return,
                },
            };
            let mut builder = http1::Builder::new();
            builder
                .timer(TokioTimer::new())
                // hyper 1.x also runs this timer while a keep-alive connection waits for its
                // next request, so it carries the idle time; the first request has its own
                // shorter guard below.
                .header_read_timeout(limits.idle_timeout.max(limits.header_timeout))
                .max_buf_size(limits.max_header_bytes)
                .max_headers(limits.max_headers);
            // `with_upgrades`: without it hyper closes the connection right after the `101`,
            // so every WebSocket (`/socket`) dropped at once.
            let conn = builder
                .serve_connection(
                    TokioIo::new(StallGuard::new(stream, limits.write_stall)),
                    TowerToHyperService::new(app),
                )
                .with_upgrades();
            tokio::pin!(conn);
            let first_request = async {
                tokio::time::sleep(limits.header_timeout).await;
                if started.load(std::sync::atomic::Ordering::Relaxed) {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                () = first_request => {
                    tracing::debug!("no complete first request in time; connection closed");
                }
                r = conn.as_mut() => {
                    if let Err(e) = r { tracing::debug!(error = %e, "connection ended"); }
                }
                _ = stop.changed() => {
                    conn.as_mut().graceful_shutdown();
                    let _ = conn.await;
                }
            }
        });
        while conns.try_join_next().is_some() {}
    }
    let _ = stop_tx.send(true);
    let drain = async { while conns.join_next().await.is_some() {} };
    let _ = tokio::time::timeout(Duration::from_secs(10), drain).await;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use axum::extract::ws::{Message, WebSocketUpgrade};
    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// One line outside has a whole /64; at home every device counts alone.
    #[test]
    fn connections_count_by_line() {
        let all = PerIp::default();
        let take = |ip: &str| all.take(ip.parse().unwrap(), 2);
        let first = take("2001:db8:1:2::1");
        let second = take("2001:db8:1:2:ffff::9");
        assert!(first.is_some() && second.is_some());
        assert!(take("2001:db8:1:2:3:4:5:6").is_none());
        assert!(take("2001:db8:1:3::1").is_some(), "the next line");
        drop(first);
        assert!(take("2001:db8:1:2:3:4:5:6").is_some());
        let home: Vec<_> = (1..5).map(|n| take(&format!("fe80::{n}"))).collect();
        assert!(home.iter().all(Option::is_some));
    }

    /// Takes every byte and gets none of them out, as TLS does when the other side stops reading.
    struct Full;

    impl AsyncWrite for Full {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            b: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Poll::Ready(Ok(b.len()))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Pending
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Pending
        }
    }

    #[tokio::test]
    async fn a_client_that_stops_reading_is_let_go_while_flushing_too() {
        let long = Duration::from_secs(5);
        let mut s = StallGuard::new(Full, Duration::from_millis(50));
        s.write_all(b"x").await.unwrap();
        let r = tokio::time::timeout(long, s.flush()).await.expect("held");
        assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        let mut s = StallGuard::new(Full, Duration::from_millis(50));
        let r = tokio::time::timeout(long, s.shutdown())
            .await
            .expect("held");
        assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    }

    /// The server starts its background work between two waits for the stop signal.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stop_that_comes_between_two_waits_is_not_lost() {
        let mut stop = StopSignal::listen().unwrap();
        // The first wait (while the database opens) ends without a stop.
        let early = tokio::time::timeout(Duration::from_millis(20), stop.asked()).await;
        assert!(early.is_err());
        rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::TERM)
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let late = tokio::time::timeout(Duration::from_secs(2), stop.asked()).await;
        assert!(late.is_ok(), "the stop was lost");
    }

    /// A WebSocket must survive the upgrade through the real `serve` (the `101` alone is not enough).
    #[tokio::test]
    async fn websocket_upgrade_stays_open() {
        let router = Router::new().route(
            "/ws",
            get(|ws: WebSocketUpgrade| async move {
                ws.on_upgrade(|mut s| async move {
                    let _ = s.send(Message::Text("hello".into())).await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                })
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(serve(listener, router, Limits::default(), async {
            let _ = rx.await;
        }));
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        let req = "GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                   Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
        c.write_all(req.as_bytes()).await.unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 512];
        let found = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let n = c.read(&mut buf).await.unwrap();
                assert!(n > 0, "connection closed after the 101: {got:?}");
                got.extend_from_slice(&buf[..n]);
                if got.ends_with(b"\x81\x05hello") {
                    break;
                }
            }
        })
        .await;
        assert!(found.is_ok(), "no frame arrived: {got:?}");
        assert!(String::from_utf8_lossy(&got).starts_with("HTTP/1.1 101"));
        let _ = stop.send(());
    }
}
