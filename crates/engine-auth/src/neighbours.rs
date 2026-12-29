//! The other containers next to this one. In a container network of its own the engine is reached by
//! viewers through the gateway (or with their real address); a peer from inside that network is
//! another container, in practice a reverse proxy.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::doubt::{HomeDoubt, LostProxies};
use crate::network::{Network, same_net};

/// One network card: `kind` is the kernel's word for it (`veth`, `macvlan`; empty for hardware, and for a
/// bridge that hardware is plugged into).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Link {
    pub name: String,
    pub kind: String,
    pub addrs: Vec<(IpAddr, u8)>,
}

/// What the system says about the network of a process in a container.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub kubernetes: bool,
    /// The network of the host: no card leads to other containers only.
    pub host: bool,
    /// The network cards; `None` when the kernel does not answer.
    pub links: Option<Vec<Link>>,
    pub gateways: Vec<IpAddr>,
    /// `/proc/net/arp`
    pub arp: String,
    /// `/etc/hosts`
    pub hosts: String,
}

/// One network of the container: the own address in it, with the prefix length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Net {
    own: IpAddr,
    len: u8,
    /// Proven to hold containers only. A mistake would shut out a whole home or let a quiet proxy in, so
    /// without a proof nobody in it is called a neighbour and nobody surely at home.
    proven: bool,
}

/// The container networks this process is attached to. Empty where the question does not come up (no
/// container, the host's network, macvlan or ipvlan): nobody is a neighbour.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Neighbours {
    nets: Vec<Net>,
    gateways: Vec<IpAddr>,
    /// Nothing is known of the ways to this process (Kubernetes, no answer from the kernel): no private
    /// address says that somebody is at home.
    blind: bool,
    /// Known once, but too long ago: there may be networks since then that nobody has seen.
    stale: bool,
    /// The networks in sight, when a container bridge is among them or they share addresses with [`POOLS`].
    ranges: Vec<Range>,
}

/// A network in sight: the own address in it, the prefix length, and whether it is a home network or the
/// bridge of containers (or virtual machines) on this host. Of others (a tunnel) neither is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    own: IpAddr,
    len: u8,
    home: bool,
    bridge: bool,
}

/// Networks of hardware and of cards that copy it are the home network, and so is the one with the router.
/// The bridges the host gives its containers are neither.
fn ranges(links: &[Link], gateways: &[IpAddr], containers: &[&str]) -> Vec<Range> {
    let one = |l: &Link, (own, len): (IpAddr, u8)| {
        let router = gateways.iter().any(|g| same_net(own, *g, len));
        Range {
            own,
            len,
            home: !containers.contains(&l.name.as_str())
                && (router || matches!(l.kind.as_str(), "" | "macvlan" | "ipvlan")),
            bridge: l.kind == "bridge" && !router,
        }
    };
    let all = links.iter().flat_map(|l| addrs_of(l).map(|a| one(l, a)));
    let mut all: Vec<Range> = all.collect();
    let touches = |r: &Range| {
        POOLS
            .iter()
            .any(|(net, len)| same_net((*net).into(), r.own, r.len.min(*len)))
    };
    if !all.iter().any(|r| r.bridge) {
        all.retain(touches);
    }
    all
}

impl Neighbours {
    pub fn judge(seen: &Seen) -> Neighbours {
        let blind = |nets| Neighbours {
            nets,
            gateways: seen.gateways.clone(),
            blind: true,
            ..Neighbours::default()
        };
        let sight = |containers: &[&str]| Neighbours {
            ranges: ranges(
                seen.links.as_deref().unwrap_or_default(),
                &seen.gateways,
                containers,
            ),
            ..Neighbours::default()
        };
        if seen.host && seen.links.is_some() {
            return sight(&[]);
        }
        // Its load balancers pass everybody on with the address of a pod (k3s: klipper-lb), perhaps of
        // another machine, whose network is next to this one.
        if seen.kubernetes {
            let cards = seen.links.iter().flatten();
            let addrs = cards.flat_map(addrs_of);
            let pods = addrs.map(|(own, len)| Net {
                own,
                len: len.min(if own.is_ipv4() { 16 } else { 56 }),
                proven: false,
            });
            return blind(pods.collect());
        }
        let Some(links) = &seen.links else {
            return blind(Vec::new());
        };
        let arp = arp_table(&seen.arp);
        // A gateway with the address of a real network device is the router, and the network is the home
        // network (a container bridge joined to it by hand).
        let at_home = |card: &str| {
            arp.iter()
                .any(|a| a.card == card && a.mac[0] & 2 == 0 && seen.gateways.contains(&a.ip))
        };
        let inner: Vec<&Link> = links
            .iter()
            .filter(|l| l.kind == "veth" && !at_home(&l.name))
            .collect();
        let names: Vec<&str> = inner.iter().map(|l| l.name.as_str()).collect();
        let cards: Vec<Vec<(IpAddr, u8)>> = inner.iter().map(|l| addrs_of(l).collect()).collect();
        if podman_says_host(&seen.hosts, &cards.concat()) {
            return sight(&[]);
        }
        let mut near = sight(&names);
        for card in cards {
            let nets = card.iter().map(|(own, len)| Net {
                own: *own,
                len: *len,
                proven: false,
            });
            let mut this = Neighbours {
                nets: nets.collect(),
                gateways: seen.gateways.clone(),
                ..Neighbours::default()
            };
            // Proof of a container network: the engine of the containers wrote the own address into
            // /etc/hosts, and the gateway answered with a made-up hardware address, as a bridge has it. A
            // router in a QEMU machine has one too, with a known beginning.
            let own_line = hosts_lines(&seen.hosts).any(|(ip, _)| card.iter().any(|n| n.0 == ip));
            let bridge = arp
                .iter()
                .any(|a| a.mac[0] & 2 != 0 && a.mac != [0x52, 0x54, 0x00] && this.is_door(a.ip));
            for n in &mut this.nets {
                n.proven = own_line && bridge;
            }
            near.nets.append(&mut this.nets);
        }
        if !near.nets.is_empty() {
            near.gateways = seen.gateways.clone();
        }
        near
    }

    fn read() -> Neighbours {
        let file = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
        let mut gateways: Vec<IpAddr> = crate::network::gateway().into_iter().collect();
        gateways.extend(parse_routes6(&file("/proc/net/ipv6_route")));
        Neighbours::judge(&Seen {
            kubernetes: std::env::var_os("KUBERNETES_SERVICE_HOST").is_some(),
            host: !Network::read().isolated,
            links: crate::netlink::links(),
            gateways,
            arp: file("/proc/net/arp"),
            hosts: file("/etc/hosts"),
        })
    }

    /// The rule for neighbour containers holds in at least one network.
    pub fn is_active(&self) -> bool {
        self.nets.iter().any(|n| n.proven)
    }

    /// In a container, and of some private addresses it can not be told whether they are viewers or proxies.
    pub fn is_unsure(&self) -> bool {
        self.blind || self.stale || self.nets.iter().any(|n| !n.proven)
    }

    /// What holds now that was `before`: a look that proves nothing (a forgotten hardware address) does not
    /// undo what was proven for the same network.
    fn after(mut self, before: Neighbours) -> Neighbours {
        for n in &mut self.nets {
            n.proven |= before
                .nets
                .iter()
                .any(|b| b.proven && (b.own, b.len) == (n.own, n.len));
        }
        self
    }

    /// The addresses whose hardware address `judge` needs to see.
    fn doors(&self) -> Vec<IpAddr> {
        let mut doors = Vec::new();
        for n in &self.nets {
            let known = self.known_gateways(n);
            if known.is_empty() {
                doors.extend(first_address(n.own, n.len));
            } else {
                doors.extend(known);
            }
        }
        doors
    }

    fn known_gateways(&self, net: &Net) -> Vec<IpAddr> {
        let here = |g: &&IpAddr| same_net(net.own, **g, net.len);
        self.gateways.iter().filter(here).copied().collect()
    }

    /// Lets the kernel ask for the hardware address of the doors: one empty packet to a port nobody
    /// listens on.
    fn ask_doors(&self) {
        let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") else {
            return;
        };
        for door in self.doors().into_iter().filter(IpAddr::is_ipv4) {
            let _ = s.send_to(&[], (door, 9));
        }
    }

    /// The networks `peer` lies in.
    fn nets_of(&self, peer: IpAddr) -> impl Iterator<Item = &Net> {
        self.nets
            .iter()
            .filter(move |n| same_net(n.own, peer, n.len))
    }

    /// Whether `peer` is another container in one of the attached networks.
    pub fn is_neighbour(&self, peer: IpAddr) -> bool {
        let peer = peer.to_canonical();
        self.nets_of(peer).any(|n| n.proven) && !self.is_door(peer)
    }

    /// The gateway, or the own address: with published ports everybody comes in with one of them
    /// (Docker's proxy, rootless podman), viewers at home too.
    pub fn is_door(&self, peer: IpAddr) -> bool {
        let peer = peer.to_canonical();
        (self.blind && self.gateways.contains(&peer))
            || self.nets_of(peer).any(|n| {
                peer == n.own
                    || self.known_gateways(n).contains(&peer)
                    // Not the network of the default route: the bridge has the first address.
                    || self.is_guessed_door(peer)
            })
    }

    /// A door only by its place in a network without a known gateway. Ports are published in the network
    /// of the default route, so no viewer comes in here, and where the bridge was given another address
    /// this one belongs to a container: nobody is surely at home behind it.
    fn is_guessed_door(&self, peer: IpAddr) -> bool {
        self.nets_of(peer).any(|n| {
            peer != n.own
                && first_address(n.own, n.len) == Some(peer)
                && self.known_gateways(n).is_empty()
        })
    }

    /// Whether an address a proxy named may be no single visitor: a gateway, a container (the proxy may see
    /// networks this process does not), or somebody in a network of which nothing is proven.
    pub fn stands_for_many(&self, named: IpAddr) -> bool {
        let named = named.to_canonical();
        let pool = matches!(named, IpAddr::V4(v)
            if POOLS.iter().any(|(net, len)| same_net(v.into(), (*net).into(), *len))
                && (v.octets()[3] == 1 || !self.range_of(named).is_some_and(|r| r.home)));
        self.stale
            || pool
            || self.is_behind_bridge(named)
            || self.is_door(named)
            || self.nets_of(named).any(|n| !n.proven)
    }

    /// The closest network in sight around `ip`.
    fn range_of(&self, ip: IpAddr) -> Option<&Range> {
        let around = self.ranges.iter();
        let around = around.filter(|r| same_net(r.own, ip, r.len));
        around.max_by_key(|r| (r.len, !r.home))
    }

    /// Whether `ip` is a container (or the gateway of containers) on this host: a viewer or a proxy.
    fn is_behind_bridge(&self, ip: IpAddr) -> bool {
        self.range_of(ip).is_some_and(|r| r.bridge)
    }

    /// Whether it can not be told if a private `peer` is a viewer at home.
    pub fn is_in_doubt(&self, peer: IpAddr) -> bool {
        let peer = peer.to_canonical();
        self.blind
            || self.stale
            || self.nets_of(peer).any(|n| !n.proven)
            || self.is_guessed_door(peer)
            || self.is_behind_bridge(peer)
    }
}

/// Where Docker and Podman make networks on their own. A proxy in one of them that is not the network of
/// this container names its gateway when the real address was lost there, or another container.
const POOLS: [(Ipv4Addr, u8); 2] = [
    (Ipv4Addr::new(172, 16, 0, 0), 12),
    (Ipv4Addr::new(10, 88, 0, 0), 15),
];

/// The addresses of a card that name a network. Every card has a link-local one; names never lead there.
fn addrs_of(link: &Link) -> impl Iterator<Item = (IpAddr, u8)> {
    link.addrs.iter().copied().filter(|(ip, _)| match ip {
        IpAddr::V4(v) => !v.is_loopback(),
        IpAddr::V6(v) => !v.is_loopback() && (v.segments()[0] & 0xffc0) != 0xfe80,
    })
}

fn first_address(own: IpAddr, len: u8) -> Option<IpAddr> {
    match own {
        IpAddr::V4(v) if (1..=30).contains(&len) => {
            let mask = u32::MAX << (32 - u32::from(len));
            Some(Ipv4Addr::from((u32::from(v) & mask) + 1).into())
        }
        IpAddr::V6(v) if (1..=126).contains(&len) => {
            let mask = u128::MAX << (128 - u32::from(len));
            Some(Ipv6Addr::from((u128::from(v) & mask) + 1).into())
        }
        _ => None,
    }
}

/// One answered line of `/proc/net/arp`, with the first half of the hardware address.
struct Arp<'a> {
    ip: IpAddr,
    mac: [u8; 3],
    card: &'a str,
}

fn arp_table(text: &str) -> Vec<Arp<'_>> {
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let [ip, _, flags, mac, _, card] = f.as_slice() else {
                return None;
            };
            let mut hex = mac.split(':').map(|b| u8::from_str_radix(b, 16).ok());
            let mac = [hex.next()??, hex.next()??, hex.next()??];
            // Flags 0x0: asked, not answered.
            (*flags != "0x0").then_some(Arp {
                ip: ip.parse().ok()?,
                mac,
                card,
            })
        })
        .collect()
}

/// The address and the names of each line of `/etc/hosts`.
fn hosts_lines(text: &str) -> impl Iterator<Item = (IpAddr, Vec<&str>)> {
    text.lines().filter_map(|l| {
        let mut f = l.split('#').next()?.split_whitespace();
        Some((f.next()?.parse().ok()?, f.collect()))
    })
}

/// Podman writes where the host is. With the host's network that is the container itself.
fn podman_says_host(hosts: &str, own: &[(IpAddr, u8)]) -> bool {
    hosts_lines(hosts).any(|(ip, names)| {
        names.contains(&"host.containers.internal")
            && (ip.is_loopback() || own.iter().any(|n| n.0 == ip))
    })
}

/// The gateways of the default routes in `/proc/net/ipv6_route`.
fn parse_routes6(text: &str) -> Vec<IpAddr> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let hex = |i: usize| f.get(i).and_then(|v| u128::from_str_radix(v, 16).ok());
            let (0, 0, gw) = (hex(0)?, hex(1)?, hex(4)?) else {
                return None;
            };
            (gw != 0).then(|| Ipv6Addr::from(gw).into())
        })
        .collect()
}

/// The neighbours, read again every few seconds on a thread of its own: networks come and go while the
/// server runs (`docker network connect`), and the kernel may take its time to answer. No request waits.
pub struct NeighbourWatch {
    /// When it was read; `None` for a fixed list.
    seen: Mutex<(Option<Instant>, Neighbours)>,
    read: fn() -> Neighbours,
    /// For the thread that reads; empty for a fixed list.
    me: Weak<Self>,
    thread: Mutex<Thread>,
    doubt: HomeDoubt,
    lost: LostProxies,
}

#[derive(Default)]
struct Thread {
    running: Option<JoinHandle<()>>,
    /// When it was started last, with or without success.
    tried: Option<Instant>,
    /// When the log heard last that this does not work.
    said: Option<Instant>,
}

impl Thread {
    /// Whether the log hears of it: once an hour is enough when it goes on.
    fn may_say(&mut self, now: Instant) -> bool {
        const HOUR: Duration = Duration::from_secs(3600);
        let soon = self.said.is_some_and(|t| now.duration_since(t) < HOUR);
        if !soon {
            self.said = Some(now);
        }
        !soon
    }
}

impl NeighbourWatch {
    const EVERY: Duration = Duration::from_secs(5);
    /// What is older opens nothing any more.
    const USABLE: Duration = Duration::from_secs(30);

    fn new(at: Option<Instant>, n: Neighbours, read: fn() -> Neighbours) -> Self {
        NeighbourWatch {
            seen: Mutex::new((at, n)),
            read,
            me: Weak::new(),
            thread: Mutex::default(),
            doubt: HomeDoubt::default(),
            lost: LostProxies::default(),
        }
    }

    /// Never read from the system (tests, tools).
    pub fn fixed(n: Neighbours) -> Self {
        Self::new(None, n, Neighbours::default)
    }

    /// Reads now, and again until the last holder lets go.
    pub fn live() -> Arc<Self> {
        let mut n = Neighbours::read();
        if n.is_unsure() {
            // Right after the start the gateway's hardware address is often not known yet.
            n.ask_doors();
            std::thread::sleep(Duration::from_millis(50));
            n = Neighbours::read();
        }
        let watch = Self::watched(Some(Instant::now()), n, Neighbours::read);
        watch.keep_reading();
        watch
    }

    fn watched(at: Option<Instant>, n: Neighbours, read: fn() -> Neighbours) -> Arc<Self> {
        Arc::new_cyclic(|me| NeighbourWatch {
            me: Weak::clone(me),
            ..Self::new(at, n, read)
        })
    }

    /// Starts the thread that reads, when there is none: without it what is known grows old, and then
    /// nobody is surely at home.
    fn keep_reading(&self) {
        let mut thread = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        let running = thread.running.as_ref().is_some_and(|t| !t.is_finished());
        if running || thread.tried.is_some_and(|t| t.elapsed() < Self::EVERY) {
            return;
        }
        let now = Instant::now();
        let again = thread.tried.replace(now).is_some();
        let me = Weak::clone(&self.me);
        let started = std::thread::Builder::new().name("neighbours".into());
        let started = started.spawn(move || {
            while let Some(watch) = me.upgrade() {
                watch.refresh();
                drop(watch);
                std::thread::sleep(Self::EVERY);
            }
        });
        match &started {
            Err(e) if thread.may_say(now) => tracing::warn!("the networks can not be read: {e}"),
            Ok(_) if again && thread.may_say(now) => {
                tracing::warn!("the networks were no longer read; starting that again");
            }
            _ => {}
        }
        thread.running = started.ok();
    }

    /// Who missed a rule for home because of it.
    pub fn doubt(&self) -> &HomeDoubt {
        &self.doubt
    }

    /// The proxy whose visitors can not be told apart.
    pub fn lost_proxies(&self) -> &LostProxies {
        &self.lost
    }

    /// Looks at what is known; never waits for the system.
    pub fn with<T>(&self, look: impl FnOnce(&Neighbours) -> T) -> T {
        // Missed twice: perhaps nobody reads any more.
        if self.is_older(2 * Self::EVERY) && self.me.strong_count() > 0 {
            self.keep_reading();
        }
        let seen = self.seen();
        if seen.0.is_none_or(|t| t.elapsed() < Self::USABLE) {
            return look(&seen.1);
        }
        let old = Neighbours {
            stale: true,
            ..seen.1.clone()
        };
        drop(seen);
        look(&old)
    }

    fn seen(&self) -> MutexGuard<'_, (Option<Instant>, Neighbours)> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_older(&self, than: Duration) -> bool {
        self.seen().0.is_some_and(|t| t.elapsed() >= than)
    }

    fn refresh(&self) {
        let n = (self.read)();
        if n.is_unsure() {
            n.ask_doors();
        }
        let mut seen = self.seen();
        if n.blind && !seen.1.blind {
            // No answer this time: what was known stays, and grows old.
            return;
        }
        let before = std::mem::take(&mut seen.1);
        *seen = (Some(Instant::now()), n.after(before));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn card(name: &str, kind: &str, addrs: &[(&str, u8)]) -> Link {
        Link {
            name: name.into(),
            kind: kind.into(),
            addrs: addrs.iter().map(|(a, l)| (ip(a), *l)).collect(),
        }
    }

    /// The bridge of the container network as gateway 172.18.0.1, own address 172.18.0.6.
    const BRIDGE: &str = "IP address HW type Flags HW address Mask Device\n\
        172.18.0.1 0x1 0x2 02:42:ac:12:00:01 * eth0\n";
    const HOSTS: &str = "127.0.0.1\tlocalhost\n172.18.0.6\t0123456789ab\n";

    fn seen(links: Vec<Link>, gateways: &[&str], arp: &str, hosts: &str) -> Seen {
        Seen {
            links: Some(links),
            gateways: gateways.iter().map(|g| ip(g)).collect(),
            arp: arp.into(),
            hosts: hosts.into(),
            ..Seen::default()
        }
    }

    fn docker() -> Seen {
        seen(
            vec![card("eth0", "veth", &[("172.18.0.6", 16)])],
            &["172.18.0.1"],
            BRIDGE,
            HOSTS,
        )
    }

    #[test]
    fn a_container_next_door_is_no_viewer() {
        let mut s = docker();
        s.links = Some(vec![
            card("lo", "", &[("127.0.0.1", 8)]),
            card(
                "eth0",
                "veth",
                &[("172.18.0.6", 16), ("fd00:d0c::6", 64), ("fe80::42", 64)],
            ),
            card("eth1", "veth", &[("10.89.3.7", 24)]),
        ]);
        s.gateways.push(ip("fd00:d0c::1"));
        // Each network has its own proof.
        s.arp += "10.89.3.1 0x1 0x2 5e:11:22:33:44:55 * eth1\n";
        s.hosts += "10.89.3.7\t0123456789ab\n";
        let n = Neighbours::judge(&s);
        assert!(n.is_active() && !n.is_unsure());
        for p in [
            "172.18.0.2",
            "::ffff:172.18.0.2",
            "fd00:d0c::2",
            "10.89.3.2",
        ] {
            assert!(n.is_neighbour(ip(p)), "{p}");
        }
        for p in [
            "172.18.0.1",   // the gateway: everybody, when the source address is lost
            "172.18.0.6",   // the own address: rootless podman
            "fd00:d0c::1",  // the gateway
            "10.89.3.1",    // the bridge of a second network
            "192.168.1.20", // a viewer whose address came through
            "127.0.0.1",
            "fe80::1",
        ] {
            assert!(!n.is_neighbour(ip(p)), "{p}");
        }
        assert!(n.is_door(ip("172.18.0.1")) && n.is_door(ip("172.18.0.6")));
        assert!(!n.is_door(ip("172.18.0.2")) && !n.is_door(ip("192.168.1.20")));
    }

    #[test]
    fn a_gateway_that_is_not_the_first_address_is_known_from_the_route() {
        let mut s = docker();
        s.gateways = vec![ip("172.18.255.254")];
        s.arp = BRIDGE.replace("172.18.0.1 ", "172.18.255.254 ");
        let n = Neighbours::judge(&s);
        assert!(!n.is_neighbour(ip("172.18.255.254")));
        assert!(n.is_neighbour(ip("172.18.0.1")), "here a container");
    }

    #[test]
    fn where_neighbours_are_real_devices_the_question_does_not_come_up() {
        let home = [("192.168.1.60", 24)];
        let arp = "head\n192.168.1.1 0x1 0x2 3c:a6:2f:11:22:33 * eth0\n";
        let hosts = "192.168.1.60 swiftly\n";
        let clear = |s: Seen, why: &str| {
            let n = Neighbours::judge(&s);
            assert_eq!(n, Neighbours::default(), "{why}");
        };
        // macvlan and ipvlan (Unraid "br0"), the host's card copied by pasta.
        for kind in ["macvlan", "ipvlan", "tun"] {
            let card = card("eth0", kind, &home);
            clear(seen(vec![card], &["192.168.1.1"], "", hosts), kind);
        }
        let veth = || vec![card("eth0", "veth", &home)];
        clear(
            seen(veth(), &["192.168.1.1"], arp, hosts),
            "a container bridge joined to the home network",
        );
        // Podman with the host's network, the host a Proxmox container behind a router in a machine.
        let arp = "head\n192.168.1.1 0x1 0x2 ba:11:22:33:44:55 * eth0\n";
        for host in ["127.0.0.1", "192.168.1.60"] {
            let hosts = format!("{hosts}{host} host.containers.internal host.docker.internal\n");
            clear(seen(veth(), &["192.168.1.1"], arp, &hosts), host);
        }
    }

    #[test]
    fn without_proof_nobody_is_a_neighbour_and_nobody_surely_at_home() {
        let is_unsure = |change: &dyn Fn(&mut Seen), why: &str| {
            let mut s = docker();
            change(&mut s);
            let n = Neighbours::judge(&s);
            assert!(n.is_unsure() && !n.is_active(), "{why}");
            assert!(!n.is_neighbour(ip("172.18.0.2")), "{why}");
            assert!(n.is_door(ip("172.18.0.1")), "{why}: the gateway is known");
        };
        assert!(Neighbours::judge(&docker()).is_active());
        is_unsure(&|s| s.kubernetes = true, "Kubernetes");
        is_unsure(&|s| s.links = None, "the kernel does not answer");
        is_unsure(&|s| s.arp.clear(), "the gateway is not known yet");
        is_unsure(
            &|s| s.arp = BRIDGE.replace("0x2 02:42:ac:12:00:01", "0x0 00:00:00:00:00:00"),
            "the gateway did not answer",
        );
        is_unsure(
            &|s| s.arp = BRIDGE.replace("02:42:ac", "52:54:00"),
            "a router in a virtual machine",
        );
        is_unsure(
            &|s| s.hosts = "127.0.0.1 localhost\n127.0.1.1 pve\n".into(),
            "the hosts file of the host: perhaps its network",
        );
    }

    /// Unraid "br0" or Synology: a card in the home network with the default route, and a container network.
    #[test]
    fn a_container_network_beside_the_home_network_is_proven_by_its_own_bridge() {
        for kind in ["macvlan", "ipvlan"] {
            let mut s = seen(
                vec![
                    card("eth0", kind, &[("192.168.1.60", 24)]),
                    card("eth1", "veth", &[("172.20.0.5", 16)]),
                ],
                &["192.168.1.1"],
                "head\n192.168.1.1 0x1 0x2 3c:a6:2f:11:22:33 * eth0\n",
                "192.168.1.60 0123456789ab\n172.20.0.5 0123456789ab\n",
            );
            let n = Neighbours::judge(&s);
            assert!(n.is_unsure(), "{kind}: the bridge did not answer yet");
            assert_eq!(n.doors(), [ip("172.20.0.1")], "{kind}: who is asked");
            s.arp += "172.20.0.1 0x1 0x2 5e:11:22:33:44:55 * eth1\n";
            let n = Neighbours::judge(&s);
            assert!(n.is_active(), "{kind}");
            assert!(n.is_neighbour(ip("172.20.0.2")), "{kind}");
            for p in ["192.168.1.20", "192.168.1.1", "172.20.0.1"] {
                assert!(!n.is_neighbour(ip(p)), "{kind} {p}");
                assert_eq!(n.is_guessed_door(ip(p)), p == "172.20.0.1", "{kind} {p}");
            }
        }
        assert_eq!(Neighbours::judge(&docker()).doors(), [ip("172.18.0.1")]);
    }

    #[test]
    fn a_look_that_proves_nothing_does_not_undo_a_proof() {
        let sure = Neighbours::judge(&docker());
        let mut s = docker();
        s.arp.clear();
        let doubt = Neighbours::judge(&s);
        assert_eq!(doubt.clone().after(sure.clone()), sure);
        assert_eq!(sure.clone().after(doubt.clone()), sure, "proof ends doubt");
        // Other networks than before: the old proof is not about them.
        let mut s = docker();
        s.links = Some(vec![card("eth0", "veth", &[("172.19.0.6", 16)])]);
        assert!(Neighbours::judge(&s).after(sure).is_unsure());
    }

    fn ago(seconds: u64) -> Option<Instant> {
        Instant::now().checked_sub(Duration::from_secs(seconds))
    }

    /// What a request learns while the kernel does not answer: is somebody of the home network surely at
    /// home, directly and named by a proxy, and is the container next door one.
    fn learns(w: &Arc<NeighbourWatch>) -> (bool, bool, bool) {
        let (w, (tell, told)) = (Arc::clone(w), std::sync::mpsc::channel());
        std::thread::spawn(move || {
            tell.send(w.with(|n| {
                let viewer = ip("192.168.1.20");
                let doubt = (n.is_in_doubt(viewer), n.stands_for_many(viewer));
                (!doubt.0, !doubt.1, n.is_neighbour(ip("172.18.0.2")))
            }))
        });
        told.recv_timeout(Duration::from_secs(1))
            .expect("no request waits for the kernel")
    }

    /// Requests run on threads that serve everybody: none of them ever waits. What was known counts for
    /// half a minute; then nobody is surely at home until there is an answer.
    #[test]
    fn a_slow_look_holds_up_no_request_and_old_knowledge_opens_nothing() {
        use std::sync::Barrier;
        static BEGUN: Barrier = Barrier::new(2);
        static ANSWER: Barrier = Barrier::new(2);
        fn slow() -> Neighbours {
            BEGUN.wait();
            ANSWER.wait();
            Neighbours::judge(&docker())
        }
        let known = || Neighbours::judge(&docker());
        for (age, home) in [(0, true), (6, true), (30, false), (600, false)] {
            let w = Arc::new(NeighbourWatch::new(ago(age), known(), slow));
            let looking = std::thread::spawn({
                let w = Arc::clone(&w);
                move || w.refresh()
            });
            BEGUN.wait();
            assert_eq!(learns(&w), (home, home, true), "{age} s old");
            ANSWER.wait();
            looking.join().unwrap();
            assert_eq!(learns(&w), (true, true, true), "answered");
        }
    }

    /// Nobody knows which bridges there are: whoever calls may come from one.
    #[test]
    fn silence_on_the_host_from_the_start_is_doubt() {
        let mut s = Seen {
            host: true,
            ..Seen::default()
        };
        let n = Neighbours::judge(&s);
        assert!(n.is_unsure());
        for peer in ["192.168.16.5", "192.168.1.20"] {
            assert!(
                n.is_in_doubt(ip(peer)) && !n.is_neighbour(ip(peer)),
                "{peer}"
            );
        }
        s.links = Some(vec![card("eth0", "", &[("192.168.1.30", 24)])]);
        let n = Neighbours::judge(&s);
        assert!(!n.is_unsure() && !n.is_in_doubt(ip("192.168.1.20")));
    }

    /// The server on the host: without an answer the bridges it knew are still there.
    #[test]
    fn silence_on_the_host_does_not_forget_the_bridges() {
        fn silent() -> Neighbours {
            Neighbours::judge(&Seen {
                host: true,
                ..Seen::default()
            })
        }
        let known = Neighbours::judge(&Seen {
            host: true,
            links: Some(vec![card("br-1", "bridge", &[("192.168.16.1", 20)])]),
            ..Seen::default()
        });
        for (age, home) in [(6, true), (30, false)] {
            let w = Arc::new(NeighbourWatch::new(ago(age), known.clone(), silent));
            w.refresh();
            assert!(w.with(|n| n.is_in_doubt(ip("192.168.16.5"))));
            assert_eq!(learns(&w), (home, home, false), "{age} s old");
        }
    }

    /// The thread could not be started, or it died: a request notices and starts it.
    #[test]
    fn whoever_stopped_reading_is_started_again() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static READS: AtomicU32 = AtomicU32::new(0);
        fn dies_once() -> Neighbours {
            assert!(READS.fetch_add(1, Ordering::SeqCst) > 0, "the first look");
            Neighbours::judge(&docker())
        }
        let w = NeighbourWatch::watched(ago(600), Neighbours::judge(&docker()), dies_once);
        let end = Instant::now() + Duration::from_secs(30);
        while learns(&w) != (true, true, true) {
            assert!(Instant::now() < end, "nobody reads");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(READS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_failure_that_goes_on_is_logged_once_an_hour() {
        let (mut t, start) = (Thread::default(), Instant::now());
        let said = (0..=7200)
            .step_by(5)
            .filter(|s| t.may_say(start + Duration::from_secs(*s)));
        assert_eq!(said.collect::<Vec<u64>>(), [0, 3600, 7200]);
    }

    /// The kernel says nothing any more: that does not make the old answer a new one.
    #[test]
    fn silence_does_not_renew_what_was_known() {
        fn silent() -> Neighbours {
            Neighbours::judge(&Seen::default())
        }
        for (age, home) in [(6, true), (30, false)] {
            let known = Neighbours::judge(&docker());
            let w = Arc::new(NeighbourWatch::new(ago(age), known, silent));
            w.refresh();
            assert_eq!(learns(&w), (home, home, true), "{age} s old");
        }
    }

    #[test]
    fn default_routes_of_ipv6_are_read() {
        let zero = "0".repeat(32);
        let gw = "fd000d0c000000000000000000000001";
        let text = format!(
            "fd000d0c000000000000000000000000 40 {zero} 00 {zero} 00000100 00000001 00000000 00000001 eth0\n\
             {zero} 00 {zero} 00 {gw} 00000400 00000001 00000000 00000003 eth0\n\
             {zero} 00 {zero} 00 {zero} ffffffff 00000001 00000000 00200200 lo\n"
        );
        assert_eq!(parse_routes6(&text), [ip("fd00:d0c::1")]);
    }
}
