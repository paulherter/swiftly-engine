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

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_connections: usize,
    pub max_per_ip: usize,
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
        let ip = ip.to_canonical();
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
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_write(cx, data) {
            Poll::Ready(r) => {
                this.waiting = false;
                Poll::Ready(r)
            }
            Poll::Pending => {
                if !this.waiting {
                    this.waiting = true;
                    this.timer
                        .as_mut()
                        .reset(tokio::time::Instant::now() + this.limit);
                }
                if this.timer.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(Err(std::io::ErrorKind::TimedOut.into()));
                }
                Poll::Pending
            }
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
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

/// Serves `router` until `shutdown` completes, then lets running requests finish (10 s).
/// Every request carries the peer address as `ConnectInfo<SocketAddr>`, as
/// `into_make_service_with_connect_info` would add it.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    limits: Limits,
    shutdown: impl Future<Output = ()>,
) {
    // Every request runs in its own task: a panicking handler costs that request only.
    let router = crate::isolate::guard(router);
    let permits = Arc::new(Semaphore::new(limits.max_connections));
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
        let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
            // The 1,025th connection is not queued: it gets a short 503 with Retry-After (a
            // client that retries is served once room is free), and only while few such
            // answers are being written; beyond that the socket is just closed.
            if let Ok(p) = Arc::clone(&shedders).try_acquire_owned() {
                tokio::spawn(async move {
                    shed(stream).await;
                    drop(p);
                });
            }
            continue;
        };
        let Some(slot) = per_ip.take(peer.ip(), limits.max_per_ip) else {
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
        conns.spawn(async move {
            let (_permit, _slot) = (permit, slot);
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
