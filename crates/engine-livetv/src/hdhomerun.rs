//! HDHomeRun tuners (LIVE-7): a network tuner that needs no playlist. The device answers
//! `discover.json` (name, tuner count) and `lineup.json` (channels); a channel streams from
//! `http://<ip>:5004/auto/v<number>`. A tuner of this kind is stored with the source
//! `hdhomerun:<host>[:<port>]`; its channels are read from the device like an M3U is read.
//! Finding devices: one UDP broadcast on port 65001 (outbound only), every reply names a device.
//! Logic follows what Jellyfin's HDHomeRun tuner host does, written from scratch.

use std::net::SocketAddr;
use std::time::Duration;

use engine_domain::Id;
use engine_requests::net::check_fetch_url;
use serde::Deserialize;
use swiftly_net::Url;
use tokio::net::UdpSocket;

use crate::guard::client;
use crate::m3u::M3uEntry;
use crate::store::{LiveTvStore, Tuner};

pub const SOURCE_PREFIX: &str = "hdhomerun:";
pub const DISCOVERY_PORT: u16 = 65001;
pub const STREAM_PORT: u16 = 5004;
/// The `External` provider name that stands for "every tuner of the device is in use".
pub const BUSY_PROVIDER: &str = "tuner_busy";
/// The text a person sees when no tuner is free.
pub const BUSY_TEXT: &str = "Alle Tuner belegt";

const MAX_ANSWER: usize = 4 * 1024 * 1024;
/// Most channels read from one device.
const MAX_CHANNELS: usize = 5_000;

/// The discovery request of the HDHomeRun protocol: type 2, device type and device id "any",
/// then the CRC.
pub const DISCOVER_PACKET: [u8; 20] = [
    0, 2, 0, 12, 1, 4, 255, 255, 255, 255, 2, 4, 255, 255, 255, 255, 115, 204, 125, 143,
];

/// What `discover.json` says about a device.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Device {
    pub friendly_name: String,
    pub model_number: String,
    #[serde(rename = "DeviceID")]
    pub device_id: String,
    #[serde(rename = "BaseURL")]
    pub base_url: String,
    #[serde(rename = "LineupURL")]
    pub lineup_url: String,
    pub tuner_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct LineupItem {
    pub guide_number: String,
    pub guide_name: String,
    #[serde(rename = "URL")]
    pub url: String,
    #[serde(rename = "DRM", deserialize_with = "flag")]
    pub drm: bool,
    #[serde(rename = "HD", deserialize_with = "flag")]
    pub hd: bool,
}

/// The device sends flags as `1` (some firmware as `true`).
fn flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum F {
        B(bool),
        N(i64),
    }
    Ok(match F::deserialize(d)? {
        F::B(b) => b,
        F::N(n) => n != 0,
    })
}

/// `192.168.1.50`, `192.168.1.50:80`, `http://name.local`, `hdhomerun:192.168.1.50` all name the
/// same kind of thing. Returns the base address of the device's web interface.
pub fn parse_address(text: &str) -> Result<Url, String> {
    let t = text.trim();
    let t = t.strip_prefix(SOURCE_PREFIX).unwrap_or(t);
    let t = t.strip_prefix("//").unwrap_or(t);
    let t = t.strip_prefix("http://").unwrap_or(t).trim_end_matches('/');
    if t.is_empty() || t.contains(['/', '?', '#', '@', ' ']) {
        return Err("use the address of the tuner, like 192.168.1.50".into());
    }
    let url = check_fetch_url(&format!("http://{t}"))?;
    if url.path() != "/" {
        return Err("use the address of the tuner, like 192.168.1.50".into());
    }
    Ok(url)
}

/// The stored form of a tuner address.
pub fn source_of(base: &Url) -> String {
    let host = base.host_str().unwrap_or_default();
    match base.port() {
        Some(p) => format!("{SOURCE_PREFIX}{host}:{p}"),
        None => format!("{SOURCE_PREFIX}{host}"),
    }
}

/// The device address of a stored tuner source; `None` for any other kind of tuner.
pub fn base_of(source: &str) -> Option<Url> {
    source
        .starts_with(SOURCE_PREFIX)
        .then(|| parse_address(source).ok())?
}

pub fn is_source(source: &str) -> bool {
    source.starts_with(SOURCE_PREFIX)
}

pub fn parse_discover(text: &str) -> Result<Device, String> {
    serde_json::from_str(text).map_err(|_| "this is not an HDHomeRun tuner".to_owned())
}

pub fn parse_lineup(text: &str) -> Result<Vec<LineupItem>, String> {
    let mut v: Vec<LineupItem> = serde_json::from_str(text)
        .map_err(|_| "the tuner's channel list cannot be read".to_owned())?;
    v.truncate(MAX_CHANNELS);
    Ok(v)
}

/// The channels as playlist entries, so they go through the same line-up as every other tuner.
/// Encrypted (DRM) channels are left out, they cannot be played. The stream address is the one
/// the device names when it lies on the device's own host, else `http://<host>:5004/auto/v<n>`.
pub fn entries(base: &Url, lineup: &[LineupItem]) -> Vec<M3uEntry> {
    let host = base.host_str().unwrap_or_default();
    let host = if host.contains(':') {
        format!("[{}]", host.trim_matches(['[', ']']))
    } else {
        host.to_owned()
    };
    lineup
        .iter()
        .filter(|c| !c.drm && !c.guide_number.trim().is_empty())
        .map(|c| {
            let number = c.guide_number.trim();
            let given = Url::parse(c.url.trim())
                .ok()
                .filter(|u| matches!(u.scheme(), "http") && u.host_str() == base.host_str());
            let url = given.map_or_else(
                || format!("http://{host}:{STREAM_PORT}/auto/v{number}"),
                |u| u.to_string(),
            );
            let name = c.guide_name.trim();
            M3uEntry {
                name: if name.is_empty() {
                    number.to_owned()
                } else {
                    name.to_owned()
                },
                url,
                tvg_id: None,
                number: Some(number.to_owned()),
                logo: None,
                group: None,
            }
        })
        .collect()
}

async fn get_text(url: Url) -> Result<String, String> {
    let c = client(true, Some(Duration::from_secs(20)))?;
    let r = c
        .get(url)
        .send()
        .await
        .map_err(|e| format!("not reachable: {}", e.without_url()))?;
    if !r.status().is_success() {
        return Err(format!("the tuner answered {}", r.status().as_u16()));
    }
    if r.content_length().is_some_and(|n| n > MAX_ANSWER as u64) {
        return Err("the answer is too large".into());
    }
    let mut r = r;
    let mut body = Vec::new();
    while let Some(chunk) = r
        .chunk()
        .await
        .map_err(|e| format!("download failed: {}", e.without_url()))?
    {
        if body.len() + chunk.len() > MAX_ANSWER {
            return Err("the answer is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

fn join(base: &Url, path: &str) -> Result<Url, String> {
    base.join(path)
        .map_err(|_| "not a valid address".to_owned())
}

/// Asks the device who it is (name, tuner count).
pub async fn device_info(base: &Url) -> Result<Device, String> {
    parse_discover(&get_text(join(base, "/discover.json")?).await?)
}

/// Reads the device's channels as playlist entries. A device without a free-of-DRM channel gives
/// an empty list (the caller decides whether that is an error).
pub async fn fetch_entries(base: &Url) -> Result<Vec<M3uEntry>, String> {
    let lineup = parse_lineup(&get_text(join(base, "/lineup.json")?).await?)?;
    Ok(entries(base, &lineup))
}

/// Sends one broadcast (or one datagram to `target`, for tests) and collects the senders of every
/// valid reply during `wait`. Outbound only: the socket takes a free port, nothing listens.
pub async fn discover_addresses(
    target: SocketAddr,
    wait: Duration,
) -> Result<Vec<std::net::IpAddr>, String> {
    let bind = if target.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let sock = UdpSocket::bind(bind)
        .await
        .map_err(|_| "cannot search the network".to_owned())?;
    sock.set_broadcast(true)
        .map_err(|_| "cannot search the network".to_owned())?;
    sock.send_to(&DISCOVER_PACKET, target)
        .await
        .map_err(|_| "cannot search the network".to_owned())?;
    let mut found = Vec::new();
    let mut buf = [0u8; 2048];
    let end = tokio::time::Instant::now() + wait;
    while let Ok(Ok((n, from))) = tokio::time::timeout_at(end, sock.recv_from(&mut buf)).await {
        // A reply is longer than 13 bytes and has type 3 (discover reply).
        if n > 13 && buf[1] == 3 && !found.contains(&from.ip()) && found.len() < 64 {
            found.push(from.ip());
        }
    }
    Ok(found)
}

/// A device found in the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub base: Url,
    pub device: Device,
}

/// Finds devices by broadcast, then asks each for its `discover.json`. A reply whose device does
/// not answer is left out. `web_port` is the port of the devices' web interface (80).
pub async fn discover(
    target: SocketAddr,
    wait: Duration,
    web_port: Option<u16>,
) -> Result<Vec<Found>, String> {
    let mut out = Vec::new();
    for ip in discover_addresses(target, wait).await? {
        let text = match (ip, web_port) {
            (ip, Some(p)) => format!("{}:{p}", host_text(ip)),
            (ip, None) => host_text(ip),
        };
        let Ok(base) = parse_address(&text) else {
            continue;
        };
        if let Ok(device) = device_info(&base).await {
            out.push(Found { base, device });
        }
    }
    Ok(out)
}

fn host_text(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V6(v) => format!("[{v}]"),
        v4 => v4.to_string(),
    }
}

/// The broadcast address of the discovery protocol.
pub fn broadcast_target() -> SocketAddr {
    SocketAddr::from(([255, 255, 255, 255], DISCOVERY_PORT))
}

/// The tuner row of a device.
pub fn new_tuner(name: &str, base: &Url) -> Tuner {
    let source = source_of(base);
    let h = blake3::hash(format!("swiftly-hdhomerun:{source}").as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&h.as_bytes()[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Tuner {
        id: Id::from_bytes(b),
        name: name.trim().chars().take(120).collect(),
        source,
        allow_private: false,
        allow_overlay: false,
        refresh_minutes: 720,
        last_ok: None,
        last_error: None,
        channel_count: 0,
        preset: None,
    }
}

/// Adds the device as a tuner unless one with the same address exists already; `Ok(false)` = it was there.
pub fn add_tuner(
    store: &dyn LiveTvStore,
    name: &str,
    base: &Url,
) -> engine_domain::Result<(Tuner, bool)> {
    let mut t = new_tuner(name, base);
    if let Some(old) = store.tuners()?.into_iter().find(|o| o.source == t.source) {
        return Ok((old, false));
    }
    t.id = crate::store::free_tuner_id(store, t.id)?;
    store.add_tuner(t.clone())?;
    Ok((t, true))
}

/// A tuner answers 503 when every tuner of the device is in use.
pub fn is_busy_status(status: u16) -> bool {
    status == 503
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let b = parse_address("192.168.1.50").unwrap();
        assert_eq!(source_of(&b), "hdhomerun:192.168.1.50");
        assert_eq!(
            base_of("hdhomerun:192.168.1.50:8080").unwrap().port(),
            Some(8080)
        );
        assert_eq!(
            parse_address("http://hdhr.local/").unwrap().host_str(),
            Some("hdhr.local")
        );
        assert!(parse_address("hdhomerun://10.0.0.2").is_ok());
        assert!(parse_address("").is_err());
        assert!(parse_address("10.0.0.2/evil").is_err());
        assert!(parse_address("u:p@10.0.0.2").is_err());
        assert!(parse_address("169.254.169.254").is_err());
        assert!(base_of("http://10.0.0.2/x.m3u").is_none());
    }

    #[test]
    fn lineup_becomes_entries() {
        let base = parse_address("192.168.1.50").unwrap();
        let items = parse_lineup(
            r#"[{"GuideNumber":"2.1","GuideName":"KABC","HD":1,"URL":"http://192.168.1.50:5004/auto/v2.1"},
                {"GuideNumber":"5.1","GuideName":"Pay","DRM":1,"URL":"http://192.168.1.50:5004/auto/v5.1"},
                {"GuideNumber":"6.1","GuideName":"Pay2","DRM":true},
                {"GuideNumber":"7","GuideName":"","URL":"http://other.example/x"}]"#,
        )
        .unwrap();
        let e = entries(&base, &items);
        assert_eq!(e.len(), 2);
        assert!(items[0].hd && !items[0].drm);
        assert_eq!(e[0].url, "http://192.168.1.50:5004/auto/v2.1");
        assert_eq!(e[0].number.as_deref(), Some("2.1"));
        // A foreign address from the device is never followed: built from the device host.
        assert_eq!(e[1].url, "http://192.168.1.50:5004/auto/v7");
        assert_eq!(e[1].name, "7");
    }

    #[test]
    fn discover_json() {
        let d = parse_discover(
            r#"{"FriendlyName":"HDHomeRun CONNECT","ModelNumber":"HDHR5-4US","DeviceID":"1234ABCD","BaseURL":"http://192.168.1.50:80","LineupURL":"http://192.168.1.50:80/lineup.json","TunerCount":4}"#,
        )
        .unwrap();
        assert_eq!((d.tuner_count, d.device_id.as_str()), (4, "1234ABCD"));
        assert!(parse_discover("<html>").is_err());
    }
}
