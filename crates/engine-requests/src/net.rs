//! Transport to ONE admin-entered Radarr/Sonarr origin (SECURITY.md 2.7): LAN addresses are fine
//! because the admin typed them, but requests go only to that origin, redirects are never
//! followed, answers are capped and timeouts are short.

use std::net::IpAddr;
use std::time::Duration;

use swiftly_net::{
    ErrorKind, HttpRequest, HttpResponse, HttpTransport, Method, TransportReason, Url,
};

/// Largest answer (a full queue or library list fits).
pub const MAX_BODY: usize = 5 * 1024 * 1024;

/// Checks an admin-entered base URL and returns it without a trailing slash.
pub fn parse_base_url(text: &str) -> Result<Url, String> {
    let mut url = Url::parse(text.trim()).map_err(|_| "not a valid address".to_owned())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("use http:// or https://".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("no user name or password in the address".into());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("no query or fragment in the address".into());
    }
    let host = url.host_str().ok_or("the address has no host")?;
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        check_ip(ip)?;
    }
    if url.port() == Some(0) {
        return Err("port 0 is not valid".into());
    }
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    Ok(url)
}

/// Loopback and private LAN ranges are allowed; addresses that never host a service (unspecified,
/// link-local such as the cloud metadata address, multicast) are not.
fn check_ip(ip: IpAddr) -> Result<(), String> {
    let bad = match ip {
        IpAddr::V4(v) => {
            v.is_unspecified() || v.is_link_local() || v.is_multicast() || v.is_broadcast()
        }
        IpAddr::V6(v) => {
            v.is_unspecified()
                || v.is_multicast()
                || (v.segments()[0] & 0xffc0) == 0xfe80
                // AWS IPv6 instance metadata (fd00:ec2::254).
                || v.segments() == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254]
                || v.to_ipv4_mapped()
                    .is_some_and(|m| m.is_link_local() || m.is_unspecified())
        }
    };
    if bad {
        Err("this address can not be a Radarr or Sonarr".into())
    } else {
        Ok(())
    }
}

/// Keeps the usable addresses of a name; the connection goes to exactly these, so a name that
/// answers with a metadata or link-local address one moment and a good one the next gets no
/// second chance (DNS rebinding). Loopback and private LAN ranges stay allowed.
pub fn usable_addrs(addrs: Vec<std::net::SocketAddr>) -> Result<Vec<std::net::SocketAddr>, String> {
    let ok: Vec<_> = addrs
        .into_iter()
        .filter(|a| check_ip(a.ip()).is_ok())
        .collect();
    if ok.is_empty() {
        Err("the name does not point to a usable address".into())
    } else {
        Ok(ok)
    }
}

/// Checks an admin-entered address of a file to download (M3U, XMLTV): http or https, no user
/// name or password, no unusable literal address. Unlike [`parse_base_url`] the path and the
/// query stay as they are (tuner and guide links carry both).
pub fn check_fetch_url(text: &str) -> Result<Url, String> {
    let url = Url::parse(text.trim()).map_err(|_| "not a valid address".to_owned())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("use http:// or https://".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("no user name or password in the address".into());
    }
    let host = url.host_str().ok_or("the address has no host")?;
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        check_ip(ip)?;
    }
    if url.port() == Some(0) {
        return Err("port 0 is not valid".into());
    }
    Ok(url)
}

/// Public addresses only (names that are not an address the admin typed): every answer in a
/// private, loopback or otherwise unusable range is dropped before the connection is made.
pub struct PublicResolver;

impl reqwest::dns::Resolve for PublicResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        resolve_if(name, |ip| !is_lan(ip))
    }
}

/// Public addresses and those of an overlay network ([`is_overlay`]), nothing else of the own network.
pub struct OverlayResolver;

impl reqwest::dns::Resolve for OverlayResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        resolve_if(name, |ip| !is_lan(ip) || is_overlay(ip))
    }
}

fn resolve_if(name: reqwest::dns::Name, keep: fn(IpAddr) -> bool) -> reqwest::dns::Resolving {
    let host = name.as_str().to_owned();
    Box::pin(async move {
        let found: Vec<std::net::SocketAddr> =
            tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
        let ok: Vec<_> = usable_addrs(found)?
            .into_iter()
            .filter(|a| keep(a.ip()))
            .collect();
        if ok.is_empty() {
            return Err("the name does not point to a public address".into());
        }
        Ok(Box::new(ok.into_iter()) as reqwest::dns::Addrs)
    })
}

/// 100.64/10, the range Tailscale and the like give their devices.
pub fn is_overlay(ip: IpAddr) -> bool {
    matches!(ip.to_canonical(), IpAddr::V4(v) if v.octets()[0] == 100 && v.octets()[1] & 0xc0 == 64)
}

/// Loopback, RFC 1918, 100.64/10 (Tailscale and the like), unique-local and link-local: addresses of
/// the own network.
pub fn is_lan(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => v.is_loopback() || v.is_private() || v.is_link_local() || is_overlay(ip),
        IpAddr::V6(v) => {
            let s = v.segments();
            v.is_loopback() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

/// Resolves a name once per connection and passes it through [`usable_addrs`].
pub struct PinnedResolver;

impl reqwest::dns::Resolve for PinnedResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let found: Vec<std::net::SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let ok = usable_addrs(found)?;
            Ok(Box::new(ok.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

pub struct ArrTransport {
    client: reqwest::Client,
    origin: Url,
}

impl ArrTransport {
    pub fn new(base: &Url) -> Result<Self, ErrorKind> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(PinnedResolver))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| {
                ErrorKind::Transport(TransportReason::Other(e.without_url().to_string()))
            })?;
        Ok(ArrTransport {
            client,
            origin: base.clone(),
        })
    }
}

fn failure(text: &str) -> ErrorKind {
    ErrorKind::Transport(TransportReason::Other(text.to_owned()))
}

impl HttpTransport for ArrTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, ErrorKind> {
        if !same_origin(&request.url, &self.origin) {
            return Err(ErrorKind::InvalidServerUrl);
        }
        let method = match request.method {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
            Method::Put => reqwest::Method::PUT,
            Method::Delete => reqwest::Method::DELETE,
        };
        let mut b = self.client.request(method, request.url.clone());
        for (n, v) in &request.headers {
            b = b.header(n, v);
        }
        if let Some(body) = &request.body {
            b = b.body(body.clone());
        }
        let mut resp = b
            .send()
            .await
            .map_err(|e| failure(&e.without_url().to_string()))?;
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .filter_map(|(n, v)| v.to_str().ok().map(|v| (n.to_string(), v.to_owned())))
            .collect();
        if resp.content_length().is_some_and(|n| n > MAX_BODY as u64) {
            return Err(failure("answer too large"));
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| failure(&e.without_url().to_string()))?
        {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(failure("answer too large"));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(HttpResponse {
            status,
            headers,
            body,
            url: Some(request.url),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_resolve_to_metadata_or_link_local_are_dropped() {
        let sa = |t: &str| -> std::net::SocketAddr { t.parse().unwrap() };
        let ok = usable_addrs(vec![
            sa("169.254.169.254:0"),
            sa("192.168.1.5:0"),
            sa("[fe80::1]:0"),
        ]);
        assert_eq!(ok.unwrap(), vec![sa("192.168.1.5:0")]);
        assert!(usable_addrs(vec![sa("169.254.169.254:0"), sa("0.0.0.0:0")]).is_err());
        assert!(usable_addrs(vec![sa("127.0.0.1:0"), sa("10.0.0.2:0")]).is_ok());
        assert!(usable_addrs(vec![sa("[::ffff:169.254.169.254]:0")]).is_err());
    }

    #[test]
    fn a_private_overlay_network_is_not_public() {
        let lan = |t: &str| is_lan(t.parse().unwrap());
        assert!(lan("100.64.0.1") && lan("100.127.255.254") && lan("::ffff:100.100.1.2"));
        assert!(!lan("100.63.255.255") && !lan("100.128.0.1") && !lan("192.0.2.1"));
        let overlay = |t: &str| is_overlay(t.parse().unwrap());
        assert!(overlay("100.64.0.1") && overlay("::ffff:100.100.1.2"));
        assert!(!overlay("192.168.1.1") && !overlay("127.0.0.1") && !overlay("100.128.0.1"));
    }

    #[test]
    fn base_url_rules() {
        assert_eq!(
            parse_base_url("http://192.168.1.5:7878/").unwrap().as_str(),
            "http://192.168.1.5:7878/"
        );
        assert!(parse_base_url("http://radarr:7878/radarr/").is_ok());
        assert!(parse_base_url("http://127.0.0.1:7878").is_ok());
        for bad in [
            "ftp://x",
            "http://u:p@host",
            "http://169.254.169.254/",
            "http://0.0.0.0:7878",
            "http://[fe80::1]/",
            "http://[fd00:ec2::254]/",
            "http://host/?a=1",
            "http://host/#f",
            "nonsense",
        ] {
            assert!(parse_base_url(bad).is_err(), "{bad}");
        }
    }
}
