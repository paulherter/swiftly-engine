//! Which address other devices at home can use. The engine only knows the addresses of its own
//! network; in a container with published ports that network is Docker's, and an address in it is
//! useless to a phone. So the address the administrator's browser used comes first, and the own
//! one counts only when it lies in the home network.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use axum::http::HeaderMap;
pub use engine_auth::Network;

/// Endings home routers and mDNS give to names. A bare name (`nas`, `swiftly`) is left out: a
/// phone often can not resolve it, and inside Docker it is the name of a container.
const LOCAL_ENDINGS: [&str; 6] = [
    ".local",
    ".lan",
    ".home",
    ".home.arpa",
    ".fritz.box",
    ".box",
];

/// What the server adds to the v1 router as an `axum::Extension`.
#[derive(Clone, Debug, Default)]
pub struct LanConfig {
    /// The port the server listens on (right in the home network without port mapping).
    pub port: Option<u16>,
    /// `SWIFTLY_PUBLISHED_URL`.
    pub published_url: Option<String>,
}

fn home_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private(),
        IpAddr::V6(v6) => v6.is_unique_local(),
    }
}

/// `host[:port]` of a `Host` header or an address, taken apart and written anew, so nothing but
/// a checked address or name ever leaves here. `None`: not one of the home network.
fn home_host(text: &str) -> Option<(Host, Option<u16>)> {
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (ip, rest) = rest.split_once(']')?;
        let port = match rest {
            "" => None,
            _ => Some(rest.strip_prefix(':')?),
        };
        (ip.parse::<Ipv6Addr>().ok().map(IpAddr::V6)?.into(), port)
    } else {
        let (name, port) = match text.split_once(':') {
            Some((n, p)) => (n, Some(p)),
            None => (text, None),
        };
        let host = match name.parse::<Ipv4Addr>() {
            Ok(ip) => Host::from(IpAddr::V4(ip)),
            Err(_) => Host::Name(home_name(name)?),
        };
        (host, port)
    };
    let port = match port {
        Some(p) => Some(p.parse::<u16>().ok().filter(|p| *p != 0)?),
        None => None,
    };
    match &host {
        Host::Ip(ip) if !home_ip(*ip) => None,
        _ => Some((host, port)),
    }
}

fn home_name(name: &str) -> Option<String> {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    let label = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    (name.len() <= 253
        && name.split('.').all(label)
        && LOCAL_ENDINGS.iter().any(|e| name.ends_with(e)))
    .then_some(name)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Host {
    Ip(IpAddr),
    Name(String),
}

impl From<IpAddr> for Host {
    fn from(ip: IpAddr) -> Self {
        Host::Ip(ip.to_canonical())
    }
}

fn url(scheme: &str, host: &Host, port: Option<u16>) -> String {
    let host = match host {
        Host::Ip(IpAddr::V6(v6)) => format!("[{v6}]"),
        Host::Ip(ip) => ip.to_string(),
        Host::Name(n) => n.clone(),
    };
    match port.filter(|p| *p != if scheme == "https" { 443 } else { 80 }) {
        Some(p) => format!("{scheme}://{host}:{p}"),
        None => format!("{scheme}://{host}"),
    }
}

/// The published address when it is one of the home network.
fn published_home(published: &str) -> Option<String> {
    let (scheme, rest) = published.trim().split_once("://")?;
    let scheme = ["http", "https"]
        .into_iter()
        .find(|s| scheme.eq_ignore_ascii_case(s))?;
    let (host, port) = home_host(rest.split(['/', '?', '#']).next()?)?;
    Some(url(scheme, &host, port))
}

/// Headers a reverse proxy adds, or a browser that is on HTTPS (the engine speaks HTTP only).
fn through_proxy(h: &HeaderMap) -> bool {
    [
        "x-forwarded-for",
        "x-forwarded-proto",
        "x-forwarded-host",
        "x-real-ip",
        "forwarded",
        "via",
    ]
    .iter()
    .any(|n| h.contains_key(*n))
        || ["referer", "origin"].iter().any(|n| {
            h.get(*n)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.to_ascii_lowercase().starts_with("https://"))
        })
}

/// The address for other devices at home, or `None` when the server can not know it.
pub fn home_url(
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    cfg: &LanConfig,
    net: &Network,
) -> Option<String> {
    if let Some(u) = cfg.published_url.as_deref().and_then(published_home) {
        return Some(u);
    }
    let host = headers.get("host").and_then(|v| v.to_str().ok());
    let direct = !through_proxy(headers);
    if direct && let Some((host, port)) = host.and_then(home_host) {
        // An address of the container network works on the Docker host only.
        let inside = matches!(&host, Host::Ip(ip) if net.attached_to(*ip));
        if !inside || matches!(&host, Host::Ip(ip) if net.own_for(peer) == Some(*ip)) {
            return Some(url("http", &host, port));
        }
    }
    let port = cfg.port.or_else(|| {
        // Unknown only in tests: what the browser used.
        host.filter(|_| direct)?.rsplit_once(':')?.1.parse().ok()
    });
    net.own_for(peer)
        .map(|ip| url("http", &Host::from(ip), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(list: &[(&'static str, &str)]) -> HeaderMap {
        list.iter()
            .map(|(k, v)| {
                (
                    axum::http::HeaderName::from_static(k),
                    v.parse().expect("value"),
                )
            })
            .collect()
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().expect("ip")
    }

    /// Published ports: the container is 172.17.0.6, everybody comes in through 172.17.0.1.
    fn bridge() -> Network {
        Network {
            own: Some(ip("172.17.0.6")),
            isolated: true,
            attached: vec![(ip("172.17.0.0"), 16), (ip("fd00:d0c::6"), 64)],
            gateway: Some(ip("172.17.0.1")),
        }
    }

    fn cfg(published: Option<&str>) -> LanConfig {
        LanConfig {
            port: Some(8096),
            published_url: published.map(Into::into),
        }
    }

    fn ask(host: &str, net: &Network) -> Option<String> {
        home_url(
            &headers(&[("host", host)]),
            Some(ip("172.17.0.1")),
            &cfg(None),
            net,
        )
    }

    #[test]
    fn behind_published_ports_only_the_browsers_address_counts() {
        let b = bridge();
        let ok = |h: &str, want: &str| assert_eq!(ask(h, &b).as_deref(), Some(want), "{h}");
        ok("192.168.1.30:18096", "http://192.168.1.30:18096");
        ok("10.0.0.5", "http://10.0.0.5");
        ok("172.20.1.9:80", "http://172.20.1.9");
        ok("NAS.local:18096", "http://nas.local:18096");
        ok("swiftly.fritz.box:8096", "http://swiftly.fritz.box:8096");
        ok("[fd12::5]:8096", "http://[fd12::5]:8096");
        for bad in [
            "localhost:18096",
            "127.0.0.1:18096",
            "[::1]:18096",
            "[fe80::1]:18096",
            "172.17.0.6:18096", // the container itself
            "172.17.0.1:18096", // Docker's side of the host
            "[fd00:d0c::6]:8096",
            "0.0.0.0:8096",
            "169.254.3.4:8096",
            "8.8.8.8:8096",
            "tv.example.org",
            "swiftly-engine:8096", // a container name
            "nas.local.evil.example",
            "nas.local/x:8096",
            "a b.local",
            "u@nas.local",
            "-x.local",
            ".local",
            "nas.local:0",
            "nas.local:99999",
            "nas.local:8096:1",
            "",
        ] {
            assert_eq!(ask(bad, &b), None, "{bad}");
        }
    }

    #[test]
    fn a_proxied_host_is_not_the_home_address() {
        let host = ("host", "192.168.1.30:18096");
        for more in [
            ("x-forwarded-for", "192.168.1.20"),
            ("x-forwarded-proto", "http"),
            ("forwarded", "for=1.2.3.4"),
            ("referer", "https://tv.example.org/web/admin/remote"),
        ] {
            let h = headers(&[host, more]);
            assert_eq!(home_url(&h, None, &cfg(None), &bridge()), None, "{more:?}");
        }
    }

    #[test]
    fn a_published_home_address_wins_and_a_public_one_is_no_home_address() {
        let h = headers(&[("host", "192.168.1.30:18096")]);
        let ask = |p| home_url(&h, None, &cfg(Some(p)), &bridge());
        assert_eq!(
            ask("https://tv.home.arpa/").as_deref(),
            Some("https://tv.home.arpa")
        );
        assert_eq!(
            ask("http://192.168.1.5:8096").as_deref(),
            Some("http://192.168.1.5:8096")
        );
        assert_eq!(
            ask("https://tv.example.org").as_deref(),
            Some("http://192.168.1.30:18096")
        );
    }

    #[test]
    fn in_the_home_network_the_own_address_helps_out() {
        let host_net = Network {
            own: Some(ip("192.168.1.5")),
            ..Network::default()
        };
        assert_eq!(
            ask("localhost:9000", &host_net).as_deref(),
            Some("http://192.168.1.5:8096"),
            "a tunnel's port is not the server's"
        );
        let h = headers(&[("host", "tv.example.org"), ("x-forwarded-proto", "https")]);
        assert_eq!(
            home_url(&h, None, &cfg(None), &host_net).as_deref(),
            Some("http://192.168.1.5:8096")
        );
    }

    #[test]
    fn a_container_with_its_own_home_address_offers_it() {
        // macvlan (Unraid "br0"): the phone reaches the container directly.
        let n = Network {
            own: Some(ip("192.168.1.60")),
            isolated: true,
            attached: vec![(ip("192.168.1.0"), 24)],
            gateway: Some(ip("192.168.1.1")),
        };
        let h = headers(&[("host", "192.168.1.60:8096")]);
        assert_eq!(
            home_url(&h, Some(ip("::ffff:192.168.1.20")), &cfg(None), &n).as_deref(),
            Some("http://192.168.1.60:8096")
        );
        assert_eq!(n.own_for(Some(ip("192.168.1.20"))), n.own);
        assert_eq!(bridge().own_for(Some(ip("172.17.0.1"))), None);
        assert_eq!(bridge().own_for(Some(ip("192.168.1.20"))), None);
    }
}
