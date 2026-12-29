//! The network the process lives in: its own address, and in a container the networks it is attached
//! to and their gateway.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// The network the process lives in.
#[derive(Clone, Debug, Default)]
pub struct Network {
    /// The address of the default route.
    pub own: Option<IpAddr>,
    /// A container with a network of its own (not the host's).
    pub isolated: bool,
    /// With `isolated`: the networks directly attached (address and prefix length).
    pub attached: Vec<(IpAddr, u8)>,
    pub gateway: Option<IpAddr>,
}

impl Network {
    /// Read from the system each time: addresses change while the server runs.
    pub fn read() -> Network {
        let own = own_ip();
        if !in_container() || shares_host_network() {
            return Network {
                own,
                ..Network::default()
            };
        }
        let routes = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
        let v6 = std::fs::read_to_string("/proc/net/if_inet6").unwrap_or_default();
        let (mut attached, gateway) = parse_routes(&routes);
        attached.extend(parse_inet6(&v6));
        Network {
            own,
            isolated: true,
            attached,
            gateway,
        }
    }

    /// Whether `ip` lies in a directly attached network.
    pub fn attached_to(&self, ip: IpAddr) -> bool {
        self.attached
            .iter()
            .any(|(net, len)| same_net(*net, ip, *len))
    }

    /// The own address when `peer` can use it. In a container that is so only when the peer sits
    /// in the same network (macvlan, ipvlan); Docker's gateway stands for everybody outside.
    pub fn own_for(&self, peer: Option<IpAddr>) -> Option<IpAddr> {
        let own = self.own?;
        if !self.isolated {
            return Some(own);
        }
        let peer = peer?.to_canonical();
        (self.attached_to(peer) && Some(peer) != self.gateway && peer != own).then_some(own)
    }
}

/// The local address the OS would pick for a LAN route. A UDP "connect" sends nothing; it only
/// asks the routing table.
fn own_ip() -> Option<IpAddr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:9").ok()?;
    let ip = sock.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

fn in_container() -> bool {
    std::path::Path::new("/.dockerenv").exists()
        || std::path::Path::new("/run/.containerenv").exists()
        || std::env::var_os("KUBERNETES_SERVICE_HOST").is_some()
        || std::fs::read_to_string("/proc/self/mountinfo").is_ok_and(|m| containerd_root(&m))
}

/// containerd (nerdctl) leaves no mark of its own, but the root file system of its containers is one of
/// its snapshots, and that name is in the mount table.
fn containerd_root(mountinfo: &str) -> bool {
    mountinfo
        .lines()
        .any(|l| l.split(' ').nth(4) == Some("/") && l.contains("/io.containerd.snapshotter."))
}

/// Host networking: the host's hardware cards or bridges are visible. A container with a network
/// of its own sees only virtual cards.
fn shares_host_network() -> bool {
    std::fs::read_dir("/sys/class/net").is_ok_and(|rd| {
        rd.flatten()
            .any(|e| e.path().join("device").exists() || e.path().join("bridge").exists())
    })
}

/// The gateway of the default route, in a container or not.
pub(crate) fn gateway() -> Option<IpAddr> {
    parse_routes(&std::fs::read_to_string("/proc/net/route").unwrap_or_default()).1
}

/// Attached networks and the default gateway from `/proc/net/route` (little-endian hex).
fn parse_routes(text: &str) -> (Vec<(IpAddr, u8)>, Option<IpAddr>) {
    let (mut nets, mut gateway) = (Vec::new(), None);
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        let hex = |i: usize| {
            f.get(i)
                .and_then(|v| u32::from_str_radix(v, 16).ok())
                .map(u32::swap_bytes)
        };
        let (Some(dest), Some(gw), Some(mask)) = (hex(1), hex(2), hex(7)) else {
            continue;
        };
        if gw != 0 {
            if mask == 0 {
                gateway = Some(Ipv4Addr::from(gw).into());
            }
        } else if mask != 0 {
            let len = u8::try_from(mask.count_ones()).unwrap_or(32);
            nets.push((Ipv4Addr::from(dest).into(), len));
        }
    }
    (nets, gateway)
}

/// Addresses and prefix lengths from `/proc/net/if_inet6`.
fn parse_inet6(text: &str) -> Vec<(IpAddr, u8)> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let ip = u128::from_str_radix(f.next()?, 16).ok()?;
            let len = u8::from_str_radix(f.nth(1)?, 16).ok()?;
            Some((Ipv6Addr::from(ip).into(), len))
        })
        .collect()
}

pub(crate) fn same_net(a: IpAddr, b: IpAddr, len: u8) -> bool {
    match (a, b) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            let shift = 32u32.saturating_sub(len.into());
            (u32::from(a) ^ u32::from(b))
                .checked_shr(shift)
                .unwrap_or(0)
                == 0
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            let shift = 128u32.saturating_sub(len.into());
            (u128::from(a) ^ u128::from(b))
                .checked_shr(shift)
                .unwrap_or(0)
                == 0
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn a_container_of_containerd_is_known_by_its_root() {
        const DIR: &str = "/var/lib/containerd/io.containerd.snapshotter.v1";
        let overlay = format!(
            "612 540 0:58 / / rw,relatime - overlay overlay rw,lowerdir=9/fs:8/fs,upperdir={DIR}.overlayfs/snapshots/12/fs\n\
             613 612 0:61 / /proc rw,nosuid - proc proc rw\n"
        );
        assert!(containerd_root(&overlay));
        let plain = format!("70 1 8:2 {DIR}.native/snapshots/12 / rw - ext4 /dev/sda2 rw\n");
        assert!(containerd_root(&plain));
        // The host itself sees the containers' roots further down.
        let host = format!(
            "29 1 8:2 / / rw,relatime - ext4 /dev/sda2 rw\n\
             90 29 0:58 / /run/containerd/x/rootfs rw - overlay overlay rw,upperdir={DIR}.overlayfs/snapshots/12/fs\n"
        );
        assert!(!containerd_root(&host));
    }

    #[test]
    fn the_kernels_tables_are_read() {
        let (nets, gw) = parse_routes(
            "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
             eth0\t00000000\t010011AC\t0003\t0\t0\t0\t00000000\t0\t0\t0\n\
             eth0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0\n",
        );
        assert_eq!(nets, [(ip("172.17.0.0"), 16)]);
        assert_eq!(gw, Some(ip("172.17.0.1")));
        assert_eq!(
            parse_inet6("fd000d0c000000000000000000000006 05 40 00 80     eth0\n"),
            [(ip("fd00:d0c::6"), 64)]
        );
    }
}
