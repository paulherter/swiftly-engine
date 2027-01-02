//! The one place that decides who the client is and whether it is LOCAL or REMOTE
//! (SECURITY.md 2.12, ARCHITECTURE.md 2.8). Forward headers count only from a trusted proxy
//! (a configured CIDR list, plus loopback); everything else is ignored. A peer that is known to bring
//! others and does not say whom is REMOTE.

use std::net::IpAddr;
use std::str::FromStr;

use crate::doubt::Way;
use crate::neighbours::Neighbours;

/// At most this many hops in a forward header; more is treated as hostile.
const MAX_HOPS: usize = 20;

/// An address range such as `10.0.0.0/8`; a bare address is a /32 or /128.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    addr: IpAddr,
    prefix: u8,
}

impl Cidr {
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        match (self.addr, ip) {
            (IpAddr::V4(n), IpAddr::V4(a)) => mask_eq(
                u128::from(u32::from(n)),
                u128::from(u32::from(a)),
                32,
                self.prefix,
            ),
            (IpAddr::V6(n), IpAddr::V6(a)) => {
                mask_eq(u128::from(n), u128::from(a), 128, self.prefix)
            }
            _ => false,
        }
    }
}

fn mask_eq(a: u128, b: u128, bits: u8, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    let shift = u32::from(bits - prefix);
    (a >> shift) == (b >> shift)
}

impl FromStr for Cidr {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let s = s.trim();
        let (addr, prefix) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let addr: IpAddr = addr
            .parse::<IpAddr>()
            .map_err(|_| format!("`{s}` is not an address range"))?
            .to_canonical();
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) => p
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| format!("`{s}` has a bad prefix length"))?,
            None => max,
        };
        if prefix == 0 {
            return Err(format!("`{s}` would trust every address; refused"));
        }
        Ok(Cidr { addr, prefix })
    }
}

/// "Private" for LOCAL: RFC 1918, unique-local, link-local and loopback. `100.64.0.0/10`
/// (Tailscale, carrier NAT) is never private.
pub fn is_private(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => v.is_loopback() || v.is_private() || v.is_link_local(),
        IpAddr::V6(v) => {
            let s = v.segments();
            v.is_loopback() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

/// The client as the engine sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientAddr {
    pub ip: IpAddr,
    pub local: bool,
    /// Forward headers arrived from a source that is not trusted (and were ignored): the
    /// dashboard tells the owner to add the proxy.
    pub untrusted_forward: bool,
    /// LOCAL, but the server can not be sure that this is a viewer and no proxy
    /// ([`TrustedProxies::resolve_among`]). Who has a password notices nothing.
    pub unsure: bool,
    pub way: Way,
    /// `unsure` only because a range of `trusted_proxies` holds the named client.
    pub in_range: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TrustedProxies {
    nets: Vec<Cidr>,
    /// Single addresses an administrator confirmed in the settings, never a range.
    confirmed: Vec<IpAddr>,
}

impl TrustedProxies {
    /// Loopback only (the default).
    pub fn loopback_only() -> Self {
        TrustedProxies::default()
    }

    /// Loopback plus the configured ranges. A bad entry is an error naming it.
    pub fn parse<S: AsRef<str>>(list: &[S]) -> Result<Self, String> {
        let nets = list
            .iter()
            .map(|s| s.as_ref().parse::<Cidr>())
            .collect::<Result<_, _>>()?;
        Ok(TrustedProxies {
            nets,
            confirmed: Vec::new(),
        })
    }

    /// The same list with these confirmed addresses instead of the ones it had.
    pub fn with_confirmed(&self, list: &[IpAddr]) -> Self {
        TrustedProxies {
            nets: self.nets.clone(),
            confirmed: list.iter().map(IpAddr::to_canonical).collect(),
        }
    }

    pub fn is_trusted(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        ip.is_loopback() || self.is_confirmed(ip) || self.nets.iter().any(|n| n.contains(ip))
    }

    fn is_confirmed(&self, ip: IpAddr) -> bool {
        self.confirmed.contains(&ip.to_canonical())
    }

    /// Whether the list names exactly this address: a proxy. A range may hold viewers too.
    fn names(&self, ip: IpAddr) -> bool {
        self.is_confirmed(ip)
            || self.nets.iter().any(|n| {
                let full = if n.addr.is_ipv4() { 32 } else { 128 };
                n.prefix == full && !n.addr.is_loopback() && n.contains(ip)
            })
    }

    /// `resolve`, and two kinds of private clients are REMOTE as well, because neither is a viewer: another
    /// container in the engine's container network, and a proxy listed by its address. So it is for who
    /// comes directly and for whom a proxy names. A gateway that comes directly stays LOCAL: viewers at
    /// home come in with it too. A proxy that names one, or only other proxies, does not know its visitor:
    /// `unsure`. So is a private peer whose network the server can not tell.
    pub fn resolve_among(
        &self,
        near: &Neighbours,
        peer: IpAddr,
        forwarded: Option<&str>,
        x_forwarded_for: Option<&str>,
    ) -> ClientAddr {
        let mut c = self.resolve(peer, forwarded, x_forwarded_for);
        if !c.local {
            return c;
        }
        if near.is_neighbour(c.ip) || (self.names(c.ip) && !near.is_door(c.ip)) {
            c.local = false;
            c.unsure = false;
        } else if forwarded.is_some() || x_forwarded_for.is_some() {
            let many = near.stands_for_many(c.ip);
            c.in_range = c.unsure && !many && !c.ip.is_loopback();
            // A confirmed address that is a gateway brings others besides the proxy, and each of them can
            // write the header: it may say that somebody comes from outside, never that they are at home.
            c.unsure |= many || (self.is_confirmed(peer) && near.is_door(peer));
        } else {
            c.unsure = !c.ip.is_loopback() && near.is_in_doubt(c.ip);
        }
        c
    }

    /// Resolves the client of one request from the socket peer and the forward headers.
    pub fn resolve(
        &self,
        peer: IpAddr,
        forwarded: Option<&str>,
        x_forwarded_for: Option<&str>,
    ) -> ClientAddr {
        let peer = peer.to_canonical();
        let has_header = forwarded.is_some() || x_forwarded_for.is_some();
        let direct = ClientAddr {
            ip: peer,
            local: is_private(peer),
            untrusted_forward: false,
            unsure: false,
            way: Way::Direct,
            in_range: false,
        };
        if !has_header {
            return direct;
        }
        if !self.is_trusted(peer) {
            // A forward header from a source nobody trusted: the request may come from anywhere
            // behind that proxy, so the private socket peer proves nothing. REMOTE.
            return ClientAddr {
                untrusted_forward: true,
                local: false,
                ..direct
            };
        }
        // Both headers are read. If both are there and name different clients, one of them was
        // made up: REMOTE, and the proxy stays the address.
        let from_forwarded = forwarded.map(|f| self.pick(parse_forwarded(f)));
        let from_xff = x_forwarded_for.map(|x| self.pick(parse_xff(x)));
        let client = match (from_forwarded, from_xff) {
            (Some(a), Some(b)) if a == b => a,
            (Some(_), Some(_)) => None,
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => None,
        };
        let Some((ip, only_proxies)) = client else {
            // Unparsable, too long or contradicting: the proxy itself, and never LOCAL.
            return ClientAddr {
                local: false,
                ..direct
            };
        };
        ClientAddr {
            ip,
            local: is_private(ip),
            untrusted_forward: false,
            unsure: only_proxies && is_private(ip),
            way: Way::Proxy,
            in_range: false,
        }
    }
}

impl TrustedProxies {
    /// Right to left, skipping trusted hops; the first untrusted one is the client. A chain of
    /// only trusted hops ends at its leftmost entry, and the second value says so. `None` for an unusable
    /// list.
    fn pick(&self, hops: Option<Vec<IpAddr>>) -> Option<(IpAddr, bool)> {
        let hops = hops.filter(|h| !h.is_empty() && h.len() <= MAX_HOPS)?;
        let client = hops.iter().rev().find(|h| !self.is_trusted(**h));
        let ip = client.unwrap_or(&hops[0]).to_canonical();
        Some((ip, client.is_none()))
    }
}

fn parse_node(node: &str) -> Option<IpAddr> {
    let n = node.trim().trim_matches('"');
    if let Some(rest) = n.strip_prefix('[') {
        return rest.split_once(']')?.0.parse().ok();
    }
    if let Ok(ip) = n.parse::<IpAddr>() {
        return Some(ip);
    }
    // `1.2.3.4:5678`
    let (host, port) = n.rsplit_once(':')?;
    port.parse::<u16>().ok()?;
    host.parse::<IpAddr>().ok()
}

/// `X-Forwarded-For: a, b, c`; any entry that is not an address makes the whole header void.
fn parse_xff(v: &str) -> Option<Vec<IpAddr>> {
    v.split(',').map(parse_node).collect()
}

/// RFC 7239: `for=` of each element, in order; an obfuscated or unknown node voids it.
fn parse_forwarded(v: &str) -> Option<Vec<IpAddr>> {
    let mut out = Vec::new();
    for element in v.split(',') {
        let node = element.split(';').find_map(|pair| {
            let (k, val) = pair.split_once('=')?;
            k.trim().eq_ignore_ascii_case("for").then_some(val)
        })?;
        out.push(parse_node(node)?);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    /// (peer, forwarded, x-forwarded-for, client ip, local)
    type Row = (
        &'static str,
        Option<&'static str>,
        Option<&'static str>,
        &'static str,
        bool,
    );

    fn proxies() -> TrustedProxies {
        TrustedProxies::parse(&["172.18.0.0/16", "fd00::/8"]).unwrap()
    }

    /// The LOCAL/REMOTE table (ARCHITECTURE.md 2.8, 6.11): source x header x trusted -> client.
    #[test]
    fn local_remote_table() {
        // (peer, forwarded, x-forwarded-for, client ip, local)
        let rows: &[Row] = &[
            // direct
            ("192.168.1.20", None, None, "192.168.1.20", true),
            ("10.0.0.5", None, None, "10.0.0.5", true),
            ("127.0.0.1", None, None, "127.0.0.1", true),
            ("::1", None, None, "::1", true),
            ("fd12::5", None, None, "fd12::5", true),
            ("203.0.113.9", None, None, "203.0.113.9", false),
            ("100.64.1.2", None, None, "100.64.1.2", false),
            // trusted proxy (loopback or listed), client from the header
            (
                "127.0.0.1",
                None,
                Some("192.168.1.50"),
                "192.168.1.50",
                true,
            ),
            (
                "172.18.0.2",
                None,
                Some("192.168.1.50"),
                "192.168.1.50",
                true,
            ),
            (
                "172.18.0.2",
                None,
                Some("203.0.113.7"),
                "203.0.113.7",
                false,
            ),
            (
                "172.18.0.2",
                None,
                Some("100.100.1.1"),
                "100.100.1.1",
                false,
            ),
            (
                "172.18.0.2",
                Some("for=192.168.1.51;proto=https"),
                None,
                "192.168.1.51",
                true,
            ),
            (
                "172.18.0.2",
                Some("for=\"[2001:db8::1]:4711\""),
                None,
                "2001:db8::1",
                false,
            ),
            // Forwarded wins over X-Forwarded-For
            (
                "172.18.0.2",
                Some("for=192.168.1.9"),
                Some("203.0.113.7"),
                "172.18.0.2",
                false,
            ),
            // a spoofed left entry does not beat the proxy's own append
            (
                "172.18.0.2",
                None,
                Some("192.168.1.1, 203.0.113.7"),
                "203.0.113.7",
                false,
            ),
            // two proxies in a row, both trusted
            (
                "172.18.0.2",
                None,
                Some("203.0.113.7, 172.18.0.9"),
                "203.0.113.7",
                false,
            ),
            // only trusted hops: the leftmost, and not surely at home (below)
            (
                "172.18.0.2",
                None,
                Some("172.18.0.9, 172.18.0.3"),
                "172.18.0.9",
                true,
            ),
            // untrusted source: header ignored, REMOTE stays REMOTE
            (
                "203.0.113.9",
                None,
                Some("192.168.1.1"),
                "203.0.113.9",
                false,
            ),
            (
                "203.0.113.9",
                Some("for=127.0.0.1"),
                None,
                "203.0.113.9",
                false,
            ),
            // untrusted but private source with a forward header: the header is ignored, and the
            // request is REMOTE (an unlisted reverse proxy hides the real client)
            (
                "192.168.1.77",
                None,
                Some("203.0.113.7"),
                "192.168.1.77",
                false,
            ),
            // junk from a trusted proxy: the proxy, REMOTE
            ("127.0.0.1", None, Some("not-an-ip"), "127.0.0.1", false),
            ("127.0.0.1", Some("for=_hidden"), None, "127.0.0.1", false),
            (
                "127.0.0.1",
                None,
                Some("1.1.1.1, , 2.2.2.2"),
                "127.0.0.1",
                false,
            ),
        ];
        let p = proxies();
        for (peer, fwd, xff, want, local) in rows {
            let got = p.resolve(ip(peer), *fwd, *xff);
            assert_eq!(got.ip, ip(want), "ip for {peer} {fwd:?} {xff:?}");
            assert_eq!(got.local, *local, "local for {peer} {fwd:?} {xff:?}");
            let only_proxies = *xff == Some("172.18.0.9, 172.18.0.3");
            assert_eq!(
                got.unsure, only_proxies,
                "unsure for {peer} {fwd:?} {xff:?}"
            );
        }
    }

    #[test]
    fn private_proxy_not_in_trusted_proxies_is_remote() {
        // No trusted_proxies configured: only loopback is trusted.
        let p = TrustedProxies::loopback_only();
        let r = p.resolve(ip("192.168.1.10"), None, Some("203.0.113.7"));
        assert!(r.untrusted_forward);
        assert!(
            !r.local,
            "a forwarded request through an unlisted proxy is REMOTE"
        );
        assert_eq!(r.ip, ip("192.168.1.10"));
        let r = p.resolve(ip("172.18.0.1"), Some("for=203.0.113.7"), None);
        assert!(!r.local);
        // Without a forward header a private peer is still LOCAL.
        assert!(p.resolve(ip("192.168.1.10"), None, None).local);
    }

    #[test]
    fn a_confirmed_address_counts_alone_and_a_gateway_never_proves_home() {
        let p = TrustedProxies::loopback_only().with_confirmed(&[ip("172.18.0.1")]);
        assert!(p.is_trusted(ip("::ffff:172.18.0.1")) && !p.is_trusted(ip("172.18.0.2")));
        let r = p.resolve(ip("172.18.0.1"), None, Some("203.0.113.7"));
        assert_eq!((r.ip, r.local), (ip("203.0.113.7"), false));
        assert!(
            p.resolve(ip("172.18.0.2"), None, Some("203.0.113.7"))
                .untrusted_forward
        );
        let near = Neighbours::judge(&crate::Seen {
            links: Some(vec![crate::Link {
                name: "eth0".into(),
                kind: "veth".into(),
                addrs: vec![(ip("172.18.0.6"), 16)],
            }]),
            gateways: vec![ip("172.18.0.1")],
            arp: "head\n172.18.0.1 0x1 0x2 02:42:ac:12:00:01 * eth0\n".into(),
            hosts: "172.18.0.6 0123456789ab\n".into(),
            ..crate::Seen::default()
        });
        let c = p.resolve_among(&near, ip("172.18.0.1"), None, Some("192.168.1.20"));
        assert!(c.unsure, "anybody behind the gateway can write that");
        let c = p.resolve_among(&near, ip("172.18.0.1"), None, Some("203.0.113.7"));
        assert!(!c.local);
        let gone = p.with_confirmed(&[]);
        assert!(!gone.is_trusted(ip("172.18.0.1")));
    }

    #[test]
    fn who_brings_others_and_does_not_say_so_is_remote() {
        let card = crate::Link {
            name: "eth0".into(),
            kind: "veth".into(),
            addrs: vec![(ip("172.18.0.6"), 16)],
        };
        let mut seen = crate::Seen {
            links: Some(vec![card]),
            gateways: vec![ip("172.18.0.1")],
            arp: "head\n172.18.0.1 0x1 0x2 02:42:ac:12:00:01 * eth0\n".into(),
            hosts: "172.18.0.6 0123456789ab\n".into(),
            ..crate::Seen::default()
        };
        let near = Neighbours::judge(&seen);
        let p = TrustedProxies::parse(&["172.18.0.0/16", "192.168.1.10", "172.18.0.1"]).unwrap();
        let local = |peer: &str, xff| p.resolve_among(&near, ip(peer), None, xff).local;
        assert!(!local("172.18.0.2", None), "another container");
        assert!(!local("192.168.1.10", None), "listed by its address");
        assert!(local("172.18.0.1", None), "the gateway, listed or not");
        assert!(local("172.18.0.6", None), "the own address");
        assert!(local("127.0.0.1", None));
        assert!(local("192.168.1.20", None));
        // With the header the client counts, as before.
        assert!(local("172.18.0.2", Some("192.168.1.20")));
        assert!(!local("172.18.0.2", Some("203.0.113.7")));
        // No container network: only the listed address.
        let none = Neighbours::default();
        let local = |peer: &str| p.resolve_among(&none, ip(peer), None, None).local;
        assert!(local("172.18.0.2"), "a range may hold viewers");
        assert!(!local("192.168.1.10"));
        // The network can not be told: nobody is shut out, and nobody is surely at home.
        seen.kubernetes = true;
        let near = Neighbours::judge(&seen);
        let ask = |peer: &str, xff| {
            let c = p.resolve_among(&near, ip(peer), None, xff);
            (c.local, c.unsure)
        };
        for peer in ["172.18.0.2", "172.18.0.1", "192.168.1.20"] {
            assert_eq!(ask(peer, None), (true, true), "{peer}");
        }
        assert_eq!(ask("127.0.0.1", None), (true, false), "the own machine");
        assert_eq!(ask("192.168.1.10", None), (false, false), "listed");
        assert_eq!(ask("203.0.113.7", None), (false, false));
        assert_eq!(ask("172.18.0.2", Some("192.168.1.20")), (true, false));
    }

    /// (at home, not surely) of one request.
    fn judged(
        p: &TrustedProxies,
        near: &Neighbours,
        peer: &str,
        named: Option<&str>,
    ) -> (bool, bool) {
        let c = p.resolve_among(near, ip(peer), None, named);
        let element = named.map(|n| format!("for={n}"));
        let same = p.resolve_among(near, ip(peer), element.as_deref(), None);
        assert_eq!(c, same, "Forwarded says the same");
        (c.local, c.unsure)
    }

    fn docker() -> crate::Seen {
        crate::Seen {
            links: Some(vec![crate::Link {
                name: "eth0".into(),
                kind: "veth".into(),
                addrs: vec![(ip("172.18.0.6"), 16)],
            }]),
            gateways: vec![ip("172.18.0.1")],
            arp: "head\n172.18.0.1 0x1 0x2 02:42:ac:12:00:01 * eth0\n".into(),
            hosts: "172.18.0.6 0123456789ab\n".into(),
            ..crate::Seen::default()
        }
    }

    const HOME: (bool, bool) = (true, false);
    const UNSURE: (bool, bool) = (true, true);
    const OUTSIDE: (bool, bool) = (false, false);

    #[test]
    fn a_client_named_by_a_proxy_is_judged_like_a_direct_one() {
        let near = Neighbours::judge(&docker());
        let p = TrustedProxies::parse(&["172.18.0.2", "192.168.1.10"]).unwrap();
        for (named, want, why) in [
            ("192.168.1.20", HOME, "a viewer"),
            (
                "192.168.1.1",
                HOME,
                "the router, for a name of the internet asked at home",
            ),
            ("203.0.113.7", OUTSIDE, "a stranger"),
            ("172.18.0.5", OUTSIDE, "another container: a tunnel"),
            ("192.168.1.10", OUTSIDE, "a listed proxy"),
            ("172.18.0.1", UNSURE, "the gateway stands for everybody"),
            ("172.18.0.6", UNSURE, "so does the own address"),
            ("127.0.0.1", UNSURE, "nobody but proxies"),
        ] {
            assert_eq!(judged(&p, &near, "172.18.0.2", Some(named)), want, "{why}");
        }
        // Without a container network of its own.
        let none = Neighbours::default();
        for (named, want) in [
            ("192.168.1.20", HOME),
            ("192.168.1.1", HOME),
            ("127.0.0.1", UNSURE),
            ("172.19.0.1", UNSURE),
            ("10.89.0.1", UNSURE),
        ] {
            assert_eq!(judged(&p, &none, "127.0.0.1", Some(named)), want, "{named}");
        }
        assert_eq!(
            judged(&p, &none, "127.0.0.1", None),
            HOME,
            "the own machine"
        );
        let wide = TrustedProxies::parse(&["192.168.1.0/24"]).unwrap();
        let got = judged(&wide, &none, "192.168.1.10", Some("192.168.1.20"));
        assert_eq!(got, UNSURE, "every station is listed as a proxy");
        let pods = Neighbours::judge(&crate::Seen {
            kubernetes: true,
            ..docker()
        });
        assert_eq!(judged(&p, &pods, "172.18.0.2", Some("172.18.0.9")), UNSURE);
        assert_eq!(judged(&p, &pods, "172.18.0.2", Some("192.168.1.20")), HOME);
    }

    /// The host's network with Caddy, and a tunnel in a network of Docker; or a proxy in two networks, and
    /// the engine in one of them: an address nobody here has seen may be a container.
    #[test]
    fn a_container_of_a_network_out_of_sight_is_not_surely_at_home() {
        let p = TrustedProxies::parse(&["172.18.0.2"]).unwrap();
        let (host, docker) = (Neighbours::default(), Neighbours::judge(&docker()));
        for named in ["172.25.0.5", "172.31.255.9", "10.88.0.7", "10.89.3.2"] {
            assert_eq!(judged(&p, &host, "127.0.0.1", Some(named)), UNSURE);
            assert_eq!(judged(&p, &docker, "172.18.0.2", Some(named)), UNSURE);
        }
        assert_eq!(judged(&p, &host, "127.0.0.1", Some("172.18.0.5")), UNSURE);
        for named in ["192.168.1.20", "10.0.0.20", "172.15.0.5", "10.90.0.5"] {
            let want = is_private(ip(named));
            assert_eq!(judged(&p, &host, "127.0.0.1", Some(named)), (want, false));
        }
    }

    /// Homes have such addresses too.
    #[test]
    fn a_home_network_among_the_container_networks_stays_home() {
        let p = TrustedProxies::loopback_only();
        let card = |name: &str, kind: &str, own, len| crate::Link {
            name: name.into(),
            kind: kind.into(),
            addrs: vec![(ip(own), len)],
        };
        let nas = Neighbours::judge(&crate::Seen {
            links: Some(vec![
                card("eth0", "macvlan", "172.16.5.60", 24),
                card("eth1", "veth", "172.20.0.5", 16),
            ]),
            gateways: vec![ip("172.16.5.1")],
            arp: "head\n172.20.0.1 0x1 0x2 5e:11:22:33:44:55 * eth1\n".into(),
            hosts: "172.16.5.60 a\n172.20.0.5 a\n".into(),
            ..crate::Seen::default()
        });
        for (named, want) in [
            ("172.16.5.20", HOME),
            ("172.16.6.20", UNSURE),
            ("172.20.0.9", OUTSIDE),
            ("172.19.0.5", UNSURE),
        ] {
            assert_eq!(judged(&p, &nas, "127.0.0.1", Some(named)), want, "{named}");
        }
        assert_eq!(judged(&p, &nas, "172.16.5.20", None), HOME);
    }

    /// Without a container, or with the host's network: Docker's bridges are in sight too.
    #[test]
    fn on_the_host_the_network_with_the_router_is_home() {
        let p = TrustedProxies::loopback_only();
        let host = |cards: &[(&str, &str, u8)], gateway: &str| {
            let links = cards.iter().map(|(kind, own, len)| crate::Link {
                name: format!("{kind}-{own}"),
                kind: (*kind).into(),
                addrs: vec![(ip(own), *len)],
            });
            Neighbours::judge(&crate::Seen {
                host: true,
                links: Some(links.collect()),
                gateways: vec![ip(gateway)],
                ..crate::Seen::default()
            })
        };
        let docker = ("bridge", "172.18.0.1", 16);
        let podman = ("bridge", "10.88.0.1", 16);
        let plain = host(&[("", "192.168.1.30", 24), docker], "192.168.1.1");
        let hardware = host(&[("", "172.16.5.30", 24), docker], "172.16.5.1");
        let bridged = host(&[("bridge", "172.16.5.30", 24), docker], "172.16.5.1");
        let wide = host(&[("", "10.0.0.30", 8), podman], "10.0.0.1");
        for (near, named, want) in [
            (&plain, "192.168.1.20", HOME),
            (&plain, "172.18.0.5", UNSURE),
            (&hardware, "172.16.5.20", HOME),
            (&hardware, "172.18.0.5", UNSURE),
            (&hardware, "172.19.0.5", UNSURE),
            (&bridged, "172.16.5.20", HOME),
            (&bridged, "172.18.0.5", UNSURE),
            (&wide, "10.89.0.20", HOME),
            (&wide, "10.88.0.5", UNSURE),
        ] {
            let got = judged(&p, near, "127.0.0.1", Some(named));
            assert_eq!(got, want, "{named} {near:?}");
        }
        assert_eq!(
            judged(&p, &plain, "172.18.0.5", None),
            UNSURE,
            "a container"
        );
        assert_eq!(judged(&p, &hardware, "172.16.5.20", None), HOME);
        assert_eq!(judged(&p, &bridged, "172.16.5.20", None), HOME);
    }

    /// Any range may be given to a container network, and the server on the host sees its bridge.
    #[test]
    fn a_container_bridge_in_sight_is_no_home() {
        let p = TrustedProxies::loopback_only();
        let link = |name: &str, kind: &str, addrs: &[(&str, u8)]| crate::Link {
            name: name.into(),
            kind: kind.into(),
            addrs: addrs.iter().map(|(a, l)| (ip(a), *l)).collect(),
        };
        let near = Neighbours::judge(&crate::Seen {
            host: true,
            links: Some(vec![
                link("eth0", "", &[("192.168.1.30", 24), ("fd12::30", 64)]),
                link("eth1", "", &[("192.168.17.30", 24)]),
                link("wg0", "wireguard", &[("10.6.0.1", 24)]),
                link("br-1", "bridge", &[("192.168.16.1", 20), ("fd77:3::1", 64)]),
                link("docker0", "bridge", &[("172.17.0.1", 16)]),
            ]),
            gateways: vec![ip("192.168.1.1")],
            ..crate::Seen::default()
        });
        for (who, want) in [
            ("192.168.16.5", UNSURE),
            ("192.168.16.1", UNSURE),
            ("fd77:3::5", UNSURE),
            ("172.17.0.5", UNSURE),
            ("192.168.1.20", HOME),
            ("fd12::20", HOME),
            ("192.168.17.20", HOME),
            ("192.168.40.20", HOME),
            ("10.6.0.2", HOME),
            ("203.0.113.7", OUTSIDE),
        ] {
            assert_eq!(
                judged(&p, &near, "127.0.0.1", Some(who)),
                want,
                "named {who}"
            );
            assert_eq!(judged(&p, &near, who, None), want, "direct {who}");
        }
        assert_eq!(judged(&p, &near, "127.0.0.1", None), HOME);
    }

    #[test]
    fn doubt_about_one_network_is_no_doubt_about_the_others() {
        let p = TrustedProxies::loopback_only();
        let card = |name: &str, kind: &str, own, len| crate::Link {
            name: name.into(),
            kind: kind.into(),
            addrs: vec![(ip(own), len)],
        };
        // A NAS: the home network, and a bridge that did not answer.
        let nas = Neighbours::judge(&crate::Seen {
            links: Some(vec![
                card("eth0", "macvlan", "192.168.1.60", 24),
                card("eth1", "veth", "172.20.0.5", 16),
            ]),
            gateways: vec![ip("192.168.1.1")],
            arp: "head\n192.168.1.1 0x1 0x2 3c:a6:2f:11:22:33 * eth0\n".into(),
            hosts: "192.168.1.60 a\n172.20.0.5 a\n".into(),
            ..crate::Seen::default()
        });
        for (peer, want) in [
            ("192.168.1.20", HOME),
            ("192.168.1.1", HOME),
            ("172.20.0.2", UNSURE),
            ("172.20.0.1", UNSURE),
            ("203.0.113.7", OUTSIDE),
        ] {
            assert_eq!(judged(&p, &nas, peer, None), want, "{peer}");
        }
        // Two container networks, one of them proven.
        let mut seen = docker();
        if let Some(links) = &mut seen.links {
            links.push(card("eth1", "veth", "10.89.3.7", 24));
        }
        let two = Neighbours::judge(&seen);
        for (peer, want) in [
            ("172.18.0.2", OUTSIDE),
            ("172.18.0.1", HOME),
            ("10.89.3.2", UNSURE),
            ("192.168.1.20", HOME),
        ] {
            assert_eq!(judged(&p, &two, peer, None), want, "{peer}");
        }
    }

    #[test]
    fn untrusted_forward_is_flagged() {
        let p = proxies();
        assert!(
            p.resolve(ip("203.0.113.9"), None, Some("1.1.1.1"))
                .untrusted_forward
        );
        assert!(!p.resolve(ip("203.0.113.9"), None, None).untrusted_forward);
        assert!(
            !p.resolve(ip("127.0.0.1"), None, Some("1.1.1.1"))
                .untrusted_forward
        );
    }

    #[test]
    fn oversized_chain_is_the_proxy_and_remote() {
        let long = (0..30)
            .map(|_| "203.0.113.7")
            .collect::<Vec<_>>()
            .join(", ");
        let got = proxies().resolve(ip("127.0.0.1"), None, Some(&long));
        assert_eq!(got.ip, ip("127.0.0.1"));
        assert!(!got.local);
    }

    #[test]
    fn x_real_ip_style_headers_do_not_exist_here() {
        // Only Forwarded and X-Forwarded-For are inputs of `resolve`.
        let got = proxies().resolve(ip("203.0.113.9"), None, None);
        assert!(!got.local);
    }

    #[test]
    fn cidr_parsing() {
        assert!(TrustedProxies::parse(&["10.0.0.0/33"]).is_err());
        assert!(TrustedProxies::parse(&["nope"]).is_err());
        assert!(
            TrustedProxies::parse(&["10.1.2.3"])
                .unwrap()
                .is_trusted(ip("10.1.2.3"))
        );
        assert!(
            !TrustedProxies::parse(&["10.1.2.3"])
                .unwrap()
                .is_trusted(ip("10.1.2.4"))
        );
        assert!(TrustedProxies::loopback_only().is_trusted(ip("::ffff:127.0.0.1")));
    }

    #[test]
    fn forwarded_and_xff_that_disagree_are_remote() {
        let p = proxies();
        // a spoofed `Forwarded` next to the proxy's real X-Forwarded-For
        let got = p.resolve(
            ip("172.18.0.2"),
            Some("for=192.168.1.5"),
            Some("203.0.113.7"),
        );
        assert!(!got.local, "{got:?}");
        // the other way round
        let got = p.resolve(
            ip("172.18.0.2"),
            Some("for=203.0.113.7"),
            Some("192.168.1.5"),
        );
        assert!(!got.local, "{got:?}");
        // both agree: the client counts
        let got = p.resolve(
            ip("172.18.0.2"),
            Some("for=192.168.1.5"),
            Some("192.168.1.5"),
        );
        assert!(got.local);
        // one header unparsable next to a good one: REMOTE
        let got = p.resolve(ip("172.18.0.2"), Some("for=_x"), Some("192.168.1.5"));
        assert!(!got.local);
    }

    #[test]
    fn a_range_of_everything_is_refused() {
        for bad in ["0.0.0.0/0", "::/0", "10.0.0.0/0"] {
            assert!(TrustedProxies::parse(&[bad]).is_err(), "{bad}");
        }
        assert!(TrustedProxies::parse(&["10.0.0.0/8"]).is_ok());
    }
}
