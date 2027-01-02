//! LAN discovery: the UDP 7359 answer Jellyfin apps (Findroid, Swiftfin, Android TV, Kodi) send
//! "who is JellyfinServer?" to. The reply is the one Jellyfin sends (`Address`, `Id`, `Name`,
//! `EndpointAddress`) plus `Product`, so the Swiftly Player can tell the engine from Jellyfin.
//! Only the address, id and name leave the server; nothing else is read from the request.

use std::net::{IpAddr, SocketAddr};

use engine_api_swiftly::lan::Network;
use serde_json::{Value, json};
use tokio::net::UdpSocket;

use crate::App;

/// The port Jellyfin clients broadcast to.
pub const PORT: u16 = 7359;

/// What the answer says about this server.
#[derive(Clone)]
pub struct Info {
    /// Asked for with every answer: an import may take over the id of the old server.
    pub id: std::sync::Arc<dyn Fn() -> String + Send + Sync>,
    /// Asked for with every answer: an administrator may rename the server while it runs.
    pub name: std::sync::Arc<dyn Fn() -> String + Send + Sync>,
    pub port: u16,
    /// `SWIFTLY_PUBLISHED_URL`, when set: answered as is instead of a guessed LAN address.
    pub published_url: Option<String>,
}

/// True for a datagram that asks for the server: Jellyfin matches the text case-insensitively
/// anywhere in the message.
pub fn is_probe(msg: &[u8]) -> bool {
    String::from_utf8_lossy(msg)
        .to_ascii_lowercase()
        .contains("who is jellyfinserver?")
}

/// The address this server has toward `peer` (the interface the probe came in on).
fn local_ip_toward(peer: SocketAddr) -> Option<IpAddr> {
    let bind: SocketAddr = if peer.is_ipv4() {
        ([0, 0, 0, 0], 0).into()
    } else {
        ([0u16; 8], 0).into()
    };
    let s = std::net::UdpSocket::bind(bind).ok()?;
    s.connect(peer).ok()?;
    s.local_addr().ok().map(|a| a.ip())
}

/// The reply JSON for a probe from `peer`; `None` when the server has no address the asker can use
/// (a container with published ports knows only its address inside Docker). An app that gets no
/// answer asks for the address; one that gets a dead address shows a server that never opens.
pub fn reply(info: &Info, peer: SocketAddr, net: &Network) -> Option<Value> {
    let own = || {
        if net.isolated {
            net.own_for(Some(peer.ip()))
        } else {
            local_ip_toward(peer)
        }
    };
    let address = match &info.published_url {
        Some(u) if !u.trim().is_empty() => u.trim().trim_end_matches('/').to_owned(),
        _ => match own() {
            None if net.isolated => return None,
            Some(IpAddr::V6(ip)) => format!("http://[{ip}]:{}", info.port),
            Some(ip) => format!("http://{ip}:{}", info.port),
            None => format!("http://localhost:{}", info.port),
        },
    };
    Some(json!({
        "Address": address,
        "Id": (info.id)(),
        "Name": (info.name)(),
        "EndpointAddress": null,
        "Product": "swiftly-engine",
    }))
}

/// Answers probes on `socket` until the task is dropped. A probe is one small datagram; the
/// answer goes only to its sender, so the socket can not be used to amplify traffic.
pub async fn serve(socket: UdpSocket, info: Info) {
    let mut buf = [0u8; 512];
    let mut told = false;
    loop {
        let Ok((n, peer)) = socket.recv_from(&mut buf).await else {
            continue;
        };
        if !is_probe(&buf[..n]) {
            continue;
        }
        let Some(answer) = reply(&info, peer, &Network::read()) else {
            if !std::mem::replace(&mut told, true) {
                tracing::warn!(
                    "an app looked for this server on the network, but the container does not know its address at home: set SWIFTLY_PUBLISHED_URL to the address the apps should use, for example http://192.168.1.10:8096"
                );
            }
            continue;
        };
        if let Ok(bytes) = serde_json::to_vec(&answer) {
            let _ = socket.send_to(&bytes, peer).await;
        }
    }
}

pub fn spawn(app: &App) {
    let (Some(core), Some(d)) = (&app.core, &app.discovery) else {
        return;
    };
    let info = Info {
        id: {
            let core = core.clone();
            std::sync::Arc::new(move || core.server_id().to_string())
        },
        name: {
            let core = core.clone();
            std::sync::Arc::new(move || core.server_name())
        },
        port: d.port,
        published_url: d.published_url.clone(),
    };
    let bind = d.bind;
    tokio::spawn(async move {
        match UdpSocket::bind(bind).await {
            Ok(s) => serve(s, info).await,
            Err(e) => tracing::warn!(
                "LAN discovery is off: can not listen on UDP {}: {e}. Apps can still be given the address by hand.",
                bind.port()
            ),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(published: Option<&str>) -> Info {
        Info {
            id: std::sync::Arc::new(|| "0123456789abcdef0123456789abcdef".into()),
            name: std::sync::Arc::new(|| "Home".into()),
            port: 8096,
            published_url: published.map(Into::into),
        }
    }

    async fn ask(info: Info, msg: &[u8]) -> Option<Value> {
        let server = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = server.local_addr().unwrap();
        let task = tokio::spawn(serve(server, info));
        let client = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
        client.send_to(msg, addr).await.unwrap();
        let mut buf = [0u8; 2048];
        let got = tokio::time::timeout(
            std::time::Duration::from_millis(600),
            client.recv_from(&mut buf),
        )
        .await;
        task.abort();
        let (n, from) = got.ok()?.unwrap();
        assert_eq!(from, addr);
        Some(serde_json::from_slice(&buf[..n]).unwrap())
    }

    #[tokio::test]
    async fn who_is_jellyfinserver_gets_the_jellyfin_reply_plus_product() {
        let v = ask(info(None), b"who is JellyfinServer?").await.unwrap();
        assert_eq!(v["Address"], "http://127.0.0.1:8096");
        assert_eq!(v["Id"], "0123456789abcdef0123456789abcdef");
        assert_eq!(v["Name"], "Home");
        assert!(v["EndpointAddress"].is_null());
        assert_eq!(v["Product"], "swiftly-engine");
        // Exactly these keys: Jellyfin's four plus ours.
        assert_eq!(v.as_object().unwrap().len(), 5);
    }

    #[tokio::test]
    async fn the_probe_is_matched_like_jellyfin_and_anything_else_gets_no_answer() {
        assert!(
            ask(info(None), b"hello WHO IS JELLYFINSERVER? please")
                .await
                .is_some()
        );
        assert!(ask(info(None), b"who is EmbyServer?").await.is_none());
        assert!(ask(info(None), &[0xff, 0xfe, 0x00]).await.is_none());
        assert!(ask(info(None), b"").await.is_none());
    }

    /// Published ports: Docker passes the broadcast on from its gateway, and the only address the
    /// container knows is one no phone can reach.
    #[test]
    fn a_container_behind_published_ports_does_not_answer_with_its_own_address() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let mut net = Network {
            own: Some(ip("172.17.0.6")),
            isolated: true,
            attached: vec![(ip("172.17.0.0"), 16)],
            gateway: Some(ip("172.17.0.1")),
        };
        let from = |s: &str| SocketAddr::new(ip(s), 40000);
        assert_eq!(reply(&info(None), from("172.17.0.1"), &net), None);
        assert_eq!(reply(&info(None), from("192.168.1.20"), &net), None);
        let set = reply(
            &info(Some("http://192.168.1.30:8096")),
            from("172.17.0.1"),
            &net,
        );
        assert_eq!(set.unwrap()["Address"], "http://192.168.1.30:8096");
        // macvlan: the container has an address at home and the asker is its neighbour.
        net.own = Some(ip("192.168.1.60"));
        net.attached = vec![(ip("192.168.1.0"), 24)];
        net.gateway = Some(ip("192.168.1.1"));
        let own = reply(&info(None), from("192.168.1.20"), &net);
        assert_eq!(own.unwrap()["Address"], "http://192.168.1.60:8096");
    }

    #[tokio::test]
    async fn a_published_address_is_answered_as_set() {
        let v = ask(
            info(Some("https://tv.example.org/")),
            b"who is JellyfinServer?",
        )
        .await
        .unwrap();
        assert_eq!(v["Address"], "https://tv.example.org");
    }
}
