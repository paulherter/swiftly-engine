//! Who gets room: requests are counted by the address they really come from, also behind a proxy that brings
//! everybody over its own connections. What is in flight for one address never takes the room of another; people
//! at home, people who are signed in and the sign-in itself find room also when the rest is taken. A request without
//! a sign-in that does not send its body in time is ended, and so is every one whose body stops coming.

use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::Request;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::Response;
use engine_api_jellyfin::ci::Q;
use engine_api_jellyfin::extract::{Peer, any_token, client_addr, socket_ip};
use engine_core::Core;
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::serve::Limits;

/// Requests of signed-in people one address may have in flight, as a multiple of `max_per_ip`.
const SIGNED_IN: usize = 4;
/// Requests of one address that may wait for a place, as a multiple of `max_per_ip`.
const WAITING: usize = 1;
/// One address gets at most this part of what is free for everybody, so a few never have it all.
const SHARE: usize = 4;
/// Sign-ins of one address that find a place when there is none for everybody.
const SIGN_INS: usize = 4;

/// Who a request says it is from.
#[derive(Debug, Clone)]
pub enum Caller {
    Token(String),
    /// A music app sends its name and password with every call. Here only the name and where it comes from count:
    /// whoever asks learns nothing about the password.
    App {
        name: String,
        from: String,
    },
}

/// What the server knows about callers.
pub trait Door: Send + Sync + 'static {
    /// The peer is a proxy and brings others: its connections are not those of one visitor.
    fn is_proxy(&self, peer: IpAddr) -> bool;
    /// Where the request comes from, and whether that is surely at home.
    fn visitor(&self, parts: &Parts) -> (IpAddr, bool);
    fn caller(&self, parts: &Parts) -> Option<Caller> {
        any_token(parts).map(Caller::Token)
    }
    /// Whether that is somebody of this server. Reads the database.
    fn knows(&self, caller: &Caller) -> bool;
}

/// Every peer is a visitor, nobody is known.
pub struct Plain;

impl Door for Plain {
    fn is_proxy(&self, _: IpAddr) -> bool {
        false
    }
    fn visitor(&self, parts: &Parts) -> (IpAddr, bool) {
        let ip = socket_ip(parts);
        (ip, engine_auth::is_private(ip))
    }
    fn knows(&self, _: &Caller) -> bool {
        false
    }
}

/// The rules of the running server; until it is there, those of [`Plain`].
impl Door for OnceLock<Core> {
    fn is_proxy(&self, peer: IpAddr) -> bool {
        self.get().is_some_and(|c| c.is_trusted_proxy(peer))
    }
    fn visitor(&self, parts: &Parts) -> (IpAddr, bool) {
        let Some(core) = self.get() else {
            return Plain.visitor(parts);
        };
        let c = client_addr(parts, core);
        (c.ip, c.local && !c.unsure)
    }
    fn caller(&self, parts: &Parts) -> Option<Caller> {
        if let Some(token) = any_token(parts) {
            return Some(Caller::Token(token));
        }
        let core = self.get()?;
        if !parts.uri.path().starts_with("/rest/") {
            return None;
        }
        Some(Caller::App {
            name: Q::of(&parts.uri).get("u")?.to_owned(),
            from: Peer::from_client(client_addr(parts, core)).key,
        })
    }
    fn knows(&self, caller: &Caller) -> bool {
        self.get().is_some_and(|c| match caller {
            Caller::Token(t) => c.authenticate_seerr(t, None).is_ok(),
            Caller::App { name, from } => c.app_came_before(name, from),
        })
    }
}

/// IPv6 visitors count by their /64, one person has all of it. At home it is the whole house: there each counts alone.
pub(crate) fn group(ip: IpAddr, home: bool) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v) if !home => {
            let s = v.segments();
            IpAddr::from([s[0], s[1], s[2], s[3], 0, 0, 0, 0])
        }
        ip => ip,
    }
}

/// Answers at once and from memory; who watches the server always gets it.
fn is_health(path: &str) -> bool {
    path.eq_ignore_ascii_case("/health") || path.eq_ignore_ascii_case("/swiftly/v1/health")
}

/// The ways to sign in of every API.
fn is_sign_in(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    ["/users/authenticate", "/quickconnect/", "/auth/"]
        .iter()
        .any(|w| p.contains(w))
}

/// The places of one kind, by address.
struct Room {
    per_address: usize,
    waiting: usize,
    /// `None`: as many as there are connections.
    total: Option<usize>,
    taken: Mutex<(usize, HashMap<IpAddr, Spot>)>,
}

struct Spot {
    places: Arc<Semaphore>,
    seats: usize,
}

/// One request of an address, running or waiting; its end gives everything back.
struct Seat {
    room: Arc<Room>,
    ip: IpAddr,
    places: Arc<Semaphore>,
    place: Option<OwnedSemaphorePermit>,
}

impl Room {
    fn new(per_address: usize, waiting: usize, total: Option<usize>) -> Arc<Room> {
        Arc::new(Room {
            per_address,
            waiting,
            total,
            taken: Mutex::default(),
        })
    }

    fn enter(self: &Arc<Self>, ip: IpAddr) -> Option<Seat> {
        let mut t = self.taken.lock().unwrap_or_else(|p| p.into_inner());
        let mut most = self.per_address + self.waiting;
        if let Some(total) = self.total {
            let free = total.saturating_sub(t.0);
            if free == 0 {
                return None;
            }
            most = most.min((free / SHARE).max(1));
        }
        let spot = t.1.entry(ip).or_insert_with(|| Spot {
            places: Arc::new(Semaphore::new(self.per_address)),
            seats: 0,
        });
        if spot.seats >= most {
            return None;
        }
        spot.seats += 1;
        let places = Arc::clone(&spot.places);
        t.0 += 1;
        drop(t);
        Some(Seat {
            room: Arc::clone(self),
            ip,
            places,
            place: None,
        })
    }
}

impl Seat {
    fn now(mut self) -> Result<Seat, Seat> {
        match Arc::clone(&self.places).try_acquire_owned() {
            Ok(p) => {
                self.place = Some(p);
                Ok(self)
            }
            Err(_) => Err(self),
        }
    }

    async fn within(mut self, limit: Duration) -> Option<Seat> {
        let place = Arc::clone(&self.places).acquire_owned();
        self.place = tokio::time::timeout(limit, place).await.ok()?.ok();
        self.place.is_some().then_some(self)
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut t = self.room.taken.lock().unwrap_or_else(|p| p.into_inner());
        t.0 = t.0.saturating_sub(1);
        if let Some(s) = t.1.get_mut(&self.ip) {
            s.seats = s.seats.saturating_sub(1);
            if s.seats == 0 {
                t.1.remove(&self.ip);
            }
        }
    }
}

struct Desk {
    door: Arc<dyn Door>,
    guests: Arc<Room>,
    home: Arc<Room>,
    sign_ins: Arc<Room>,
    signed_in: Arc<Room>,
    limits: Limits,
}

/// Puts the rules of this module in front of `router`.
pub fn admit(router: Router, door: Arc<dyn Door>, limits: Limits) -> Router {
    let per = limits.max_per_ip.max(1);
    let guests = limits.max_guests.min(limits.max_connections / 4 * 3).max(1);
    let sign_ins = (limits.max_connections / 8).max(1);
    let desk = Arc::new(Desk {
        door,
        guests: Room::new(per, per * WAITING, Some(guests)),
        home: Room::new(per, per * WAITING, None),
        sign_ins: Room::new(SIGN_INS, 0, Some(sign_ins)),
        signed_in: Room::new(per * SIGNED_IN, per * WAITING, None),
        limits,
    });
    router.layer(axum::middleware::from_fn(
        move |req: Request<Body>, next: Next| {
            let desk = Arc::clone(&desk);
            async move { desk.pass(req, next).await }
        },
    ))
}

impl Desk {
    async fn known(&self, caller: Option<&Caller>) -> bool {
        let Some(caller) = caller.cloned() else {
            return false;
        };
        let door = Arc::clone(&self.door);
        tokio::task::spawn_blocking(move || door.knows(&caller))
            .await
            .unwrap_or(false)
    }

    /// A place for the request. Who is signed in is looked up only where there is none for everybody.
    async fn seat(
        &self,
        ip: IpAddr,
        home: bool,
        sign_in: bool,
        caller: Option<&Caller>,
    ) -> Option<Seat> {
        let ip = group(ip, home);
        let room = if home { &self.home } else { &self.guests };
        let waits = match room.enter(ip).map(Seat::now) {
            Some(Ok(seat)) => return Some(seat),
            Some(Err(seat)) => Some(seat),
            None => None,
        };
        if sign_in && let Some(Ok(seat)) = self.sign_ins.enter(ip).map(Seat::now) {
            return Some(seat);
        }
        let seat = if self.known(caller).await {
            drop(waits);
            self.signed_in.enter(ip)
        } else {
            waits
        };
        seat?.within(self.limits.place_timeout).await
    }

    async fn pass(&self, req: Request<Body>, next: Next) -> Response {
        if is_health(req.uri().path()) {
            return next.run(req).await;
        }
        let (parts, body) = req.into_parts();
        let (ip, home) = self.door.visitor(&parts);
        let caller = self.door.caller(&parts);
        let sign_in = is_sign_in(parts.uri.path());
        let Some(seat) = self.seat(ip, home, sign_in, caller.as_ref()).await else {
            return crate::isolate::overloaded();
        };
        let body = if body.is_end_stream() {
            body
        } else {
            Body::new(Patient {
                body,
                until: (!home).then(|| Box::pin(tokio::time::sleep(self.limits.body_timeout))),
                stall: self.limits.body_stall,
                silent: None,
                caller,
                door: Arc::clone(&self.door),
                asked: None,
            })
        };
        let res = next.run(Request::from_parts(parts, body)).await;
        // An answer that is still on its way is a request in flight, too.
        res.map(|body| {
            if body.is_end_stream() {
                return body;
            }
            Body::new(Seated { body, _seat: seat })
        })
    }
}

/// A request body that has to keep coming, and to be there in time unless somebody at home or signed in sends it.
struct Patient {
    body: Body,
    /// `None`: as long as it takes.
    until: Option<Pin<Box<tokio::time::Sleep>>>,
    stall: Duration,
    /// Runs while the reader waits for more.
    silent: Option<Pin<Box<tokio::time::Sleep>>>,
    caller: Option<Caller>,
    door: Arc<dyn Door>,
    asked: Option<tokio::task::JoinHandle<bool>>,
}

fn too_late() -> axum::Error {
    axum::Error::new(std::io::Error::from(std::io::ErrorKind::TimedOut))
}

impl HttpBody for Patient {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = &mut *self;
        if let Poll::Ready(f) = Pin::new(&mut this.body).poll_frame(cx) {
            this.silent = None;
            return Poll::Ready(f);
        }
        let stall = this.stall;
        let silent = this
            .silent
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(stall)));
        if silent.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Some(Err(too_late())));
        }
        if this.asked.is_none() {
            let Some(until) = &mut this.until else {
                return Poll::Pending;
            };
            ready!(until.as_mut().poll(cx));
            if let Some(caller) = this.caller.take() {
                let door = Arc::clone(&this.door);
                this.asked = Some(tokio::task::spawn_blocking(move || door.knows(&caller)));
            }
        }
        let known = match &mut this.asked {
            Some(asked) => ready!(Pin::new(asked).poll(cx)).unwrap_or(false),
            None => false,
        };
        this.asked = None;
        if !known {
            return Poll::Ready(Some(Err(too_late())));
        }
        this.until = None;
        Poll::Pending
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// An answer that keeps the place of its request until it is out.
struct Seated {
    body: Body,
    _seat: Seat,
}

impl HttpBody for Seated {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}
