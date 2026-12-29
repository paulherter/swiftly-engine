//! The network cards of the process as the kernel lists them (rtnetlink): name, kind and addresses.
//! Only the kind tells a container network (`veth`) from a container that sits in the home network
//! itself (`macvlan`, `ipvlan`); no file below `/sys` or `/proc` does.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::collections::BTreeMap;
use std::net::IpAddr;

use crate::neighbours::Link;

const DONE: u16 = 3;
const ERROR: u16 = 2;
const NEW_LINK: u16 = 16;
const GET_LINK: u16 = 18;
const NEW_ADDR: u16 = 20;
const GET_ADDR: u16 = 22;
/// The message header, and the fixed part of a link and of an address message.
const HEADER: usize = 16;
const LINK_INFO: usize = 16;
const ADDR_INFO: usize = 8;

/// All network cards, or `None` when the kernel does not say.
#[cfg(target_os = "linux")]
pub(crate) fn links() -> Option<Vec<Link>> {
    Some(parse(&dump(GET_LINK)?, &dump(GET_ADDR)?))
}

/// Containers run in a virtual machine there: no bridge of theirs is on this machine.
#[cfg(not(target_os = "linux"))]
pub(crate) fn links() -> Option<Vec<Link>> {
    Some(Vec::new())
}

/// One question to the kernel, answered from memory; it needs no rights.
#[cfg(target_os = "linux")]
fn dump(what: u16) -> Option<Vec<u8>> {
    use rustix::net::{
        AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, netlink::SocketAddrNetlink,
        recv, sendto, socket_with, sockopt,
    };
    // No protocol is protocol 0: NETLINK_ROUTE.
    let fd = socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::CLOEXEC,
        None,
    )
    .ok()?;
    // The kernel answers at once or not at all.
    let wait = std::time::Duration::from_millis(200);
    sockopt::set_socket_timeout(&fd, sockopt::Timeout::Recv, Some(wait)).ok()?;
    sendto(
        &fd,
        &question(what),
        SendFlags::empty(),
        &SocketAddrNetlink::new(0, 0),
    )
    .ok()?;
    let mut all = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let (n, _) = recv(&fd, &mut buf[..], RecvFlags::empty()).ok()?;
        let part = buf.get(..n).filter(|p| !p.is_empty())?;
        let kinds: Vec<u16> = messages(part).iter().map(|m| m.0).collect();
        if kinds.is_empty() || kinds.contains(&ERROR) {
            return None;
        }
        all.extend_from_slice(part);
        all.resize(aligned(all.len()), 0);
        if kinds.contains(&DONE) {
            return Some(all);
        }
    }
}

/// `nlmsghdr` with REQUEST and DUMP, and an empty fixed part (long enough for both questions).
fn question(what: u16) -> Vec<u8> {
    const REQUEST_DUMP: u16 = 0x301;
    let mut m = Vec::with_capacity(HEADER + LINK_INFO);
    m.extend_from_slice(&32u32.to_ne_bytes());
    m.extend_from_slice(&what.to_ne_bytes());
    m.extend_from_slice(&REQUEST_DUMP.to_ne_bytes());
    m.resize(HEADER + LINK_INFO, 0);
    m
}

fn parse(links: &[u8], addrs: &[u8]) -> Vec<Link> {
    const NAME: u16 = 3;
    const BRIDGE: u16 = 10;
    const INFO: u16 = 18;
    const INFO_KIND: u16 = 1;
    const ADDRESS: u16 = 1;
    const LOCAL: u16 = 2;
    let mut out = BTreeMap::new();
    let mut plugged = Vec::new();
    for (kind, m) in messages(links) {
        let (NEW_LINK, Some(index), Some(rest)) = (kind, u32_at(m, 4), m.get(LINK_INFO..)) else {
            continue;
        };
        let kind = attr(rest, INFO).and_then(|i| attr(i, INFO_KIND)).map(text);
        let hardware = matches!(
            kind.as_deref(),
            None | Some("" | "bond" | "team" | "vlan" | "dsa")
        );
        if let Some(bridge) = attr(rest, BRIDGE).and_then(|b| u32_at(b, 0))
            && hardware
        {
            plugged.push(bridge);
        }
        out.insert(
            index,
            Link {
                name: attr(rest, NAME).map(text).unwrap_or_default(),
                kind: kind.unwrap_or_default(),
                addrs: Vec::new(),
            },
        );
    }
    // Home servers put their card into a bridge that carries the address. Containers get bridges without.
    for index in plugged {
        if let Some(l) = out.get_mut(&index).filter(|l| l.kind == "bridge") {
            l.kind.clear();
        }
    }
    for (kind, m) in messages(addrs) {
        let (NEW_ADDR, Some(len), Some(index), Some(rest)) =
            (kind, m.get(1), u32_at(m, 4), m.get(ADDR_INFO..))
        else {
            continue;
        };
        let ip = attr(rest, LOCAL)
            .or_else(|| attr(rest, ADDRESS))
            .and_then(address);
        if let (Some(ip), Some(link)) = (ip, out.get_mut(&index)) {
            link.addrs.push((ip, *len));
        }
    }
    out.into_values().collect()
}

fn aligned(len: usize) -> usize {
    (len + 3) & !3
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The messages of a buffer: type and what follows the header.
fn messages(mut b: &[u8]) -> Vec<(u16, &[u8])> {
    let mut out = Vec::new();
    while let (Some(len), Some(kind)) = (u32_at(b, 0), u16_at(b, 4)) {
        let len = usize::try_from(len).unwrap_or(usize::MAX);
        let Some(body) = b.get(HEADER..len) else {
            break;
        };
        out.push((kind, body));
        b = b.get(aligned(len)..).unwrap_or_default();
    }
    out
}

/// The value of one attribute; the two top bits of its type are flags.
fn attr(mut b: &[u8], wanted: u16) -> Option<&[u8]> {
    loop {
        let len = usize::from(u16_at(b, 0)?);
        let kind = u16_at(b, 2)? & 0x3fff;
        let value = b.get(4..len)?;
        if kind == wanted {
            return Some(value);
        }
        b = b.get(aligned(len)..)?;
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).trim_end_matches('\0').to_owned()
}

fn address(b: &[u8]) -> Option<IpAddr> {
    if let Ok(v4) = <[u8; 4]>::try_from(b) {
        return Some(v4.into());
    }
    <[u8; 16]>::try_from(b).ok().map(IpAddr::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attribute(kind: u16, value: &[u8]) -> Vec<u8> {
        let mut a = u16::try_from(value.len() + 4)
            .unwrap()
            .to_ne_bytes()
            .to_vec();
        a.extend_from_slice(&kind.to_ne_bytes());
        a.extend_from_slice(value);
        a.resize(aligned(a.len()), 0);
        a
    }

    fn message(kind: u16, body: &[u8]) -> Vec<u8> {
        let mut m = u32::try_from(body.len() + HEADER)
            .unwrap()
            .to_ne_bytes()
            .to_vec();
        m.extend_from_slice(&kind.to_ne_bytes());
        m.resize(HEADER, 0);
        m.extend_from_slice(body);
        m
    }

    fn link(index: u32, name: &str, kind: Option<&str>) -> Vec<u8> {
        let mut b = vec![0u8; 4];
        b.extend_from_slice(&index.to_ne_bytes());
        b.resize(LINK_INFO, 0);
        b.extend(attribute(3, format!("{name}\0").as_bytes()));
        if let Some(k) = kind {
            // Nested, with the flag the kernel may set, and another attribute before it.
            b.extend(attribute(4, &[0xdc, 5, 0, 0]));
            b.extend(attribute(18 | 0x8000, &attribute(1, k.as_bytes())));
        }
        message(NEW_LINK, &b)
    }

    fn addr(index: u32, len: u8, ip: &[u8]) -> Vec<u8> {
        let mut b = vec![2, len, 0, 0];
        b.extend_from_slice(&index.to_ne_bytes());
        b.extend(attribute(1, ip));
        message(NEW_ADDR, &b)
    }

    #[test]
    fn the_kernels_answer_is_read() {
        let mut links = link(1, "lo", None);
        links.extend(link(2, "eth0", Some("veth\0")));
        links.extend(link(7, "br0", Some("macvlan")));
        links.extend(message(DONE, &[0; 4]));
        let v6 = [0xfd, 0, 0xd, 0xc, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6];
        let mut addrs = addr(2, 16, &[172, 17, 0, 6]);
        addrs.extend(addr(2, 64, &v6));
        addrs.extend(addr(7, 24, &[192, 168, 1, 60]));
        addrs.extend(addr(99, 24, &[10, 0, 0, 1]));
        let got = parse(&links, &addrs);
        let short: Vec<_> = got
            .iter()
            .map(|l| (l.name.as_str(), l.kind.as_str(), l.addrs.len()))
            .collect();
        assert_eq!(
            short,
            [("lo", "", 0), ("eth0", "veth", 2), ("br0", "macvlan", 1)]
        );
        assert_eq!(got[1].addrs[0], ("172.17.0.6".parse().unwrap(), 16));
        assert_eq!(got[1].addrs[1], ("fd00:d0c::6".parse().unwrap(), 64));
    }

    /// `link` with the bridge it is plugged into.
    fn port(index: u32, name: &str, kind: Option<&str>, bridge: u32) -> Vec<u8> {
        let mut m = link(index, name, kind).split_off(HEADER);
        m.extend(attribute(10, &bridge.to_ne_bytes()));
        message(NEW_LINK, &m)
    }

    #[test]
    fn a_bridge_with_a_network_card_in_it_is_like_that_card() {
        let mut links = link(2, "br0", Some("bridge"));
        links.extend(link(3, "docker0", Some("bridge")));
        links.extend(link(4, "br1", Some("bridge")));
        links.extend(link(5, "br2", Some("bridge")));
        links.extend(port(6, "eth0", None, 2));
        links.extend(port(7, "veth1", Some("veth"), 2));
        links.extend(port(8, "veth2", Some("veth"), 3));
        links.extend(port(9, "bond0.20", Some("vlan"), 4));
        links.extend(link(10, "br-lan", Some("bridge")));
        links.extend(port(11, "lan1", Some("dsa"), 10));
        let got = parse(&links, &[]);
        let kind = |name: &str| got.iter().find(|l| l.name == name).unwrap().kind.as_str();
        assert_eq!((kind("br0"), kind("br1")), ("", ""));
        assert_eq!((kind("docker0"), kind("br2")), ("bridge", "bridge"));
        assert_eq!(kind("br-lan"), "", "the switch in a router");
        assert_eq!(kind("veth1"), "veth");
    }

    #[test]
    fn a_cut_answer_does_no_harm() {
        let mut links = link(2, "eth0", Some("veth"));
        links.extend(link(3, "eth1", Some("veth")));
        for n in 0..links.len() {
            assert!(parse(&links[..n], &links[..n]).len() <= 2);
        }
        assert!(messages(&[0; 64]).is_empty(), "a length of 0 ends it");
        assert_eq!(attr(&[0; 64], 1), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn this_kernel_answers_without_rights() {
        let got = links().expect("rtnetlink");
        assert!(got.iter().any(|l| l.name == "lo"), "{got:?}");
    }
}
