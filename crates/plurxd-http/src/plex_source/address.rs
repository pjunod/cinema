//! Which viewer address a Plex session carries (owner decision D2, PF-20;
//! docs/features/PLEX-SOURCE-CONNECTOR-PLAYBACK.md §4).
//!
//! Plex decides whether a viewer is remote from `X-Forwarded-For` (T0 F6),
//! so Cinema must never present a remote viewer as local. The address is
//! decided once, at Start:
//!
//! - a globally routable viewer is forwarded on every Plex request;
//! - a private viewer is allowed only when Cinema dials the server on a
//!   `Local` connection and the viewer and that server share one of this
//!   node's attached subnets, and then nothing is forwarded;
//! - anything else is refused, including a request that carries forwarding
//!   headers from a peer that is not a configured trusted proxy (an
//!   unconfigured proxy would make every remote viewer look local).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use axum::http::HeaderMap;
use ipnet::IpNet;
use plurx_plex::net::ConnectionClass;
use plurx_plex::ServerTarget;

/// The address decision for one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewerAddress {
    /// Forward this address to Plex on every request.
    Forward(IpAddr),
    /// A viewer on the server's own subnet; later requests must come from it.
    Local { viewer: IpAddr, subnet: IpNet },
}

impl ViewerAddress {
    /// What Plex sees in `X-Forwarded-For`.
    pub(crate) fn forwarded(self) -> Option<IpAddr> {
        match self {
            Self::Forward(ip) => Some(ip),
            Self::Local { .. } => None,
        }
    }

    /// The address recorded on the session row.
    pub(crate) fn recorded(self) -> IpAddr {
        match self {
            Self::Forward(ip) | Self::Local { viewer: ip, .. } => ip,
        }
    }

    /// Whether a later request from `current` still fits the admission. A
    /// session admitted as local ends when a request arrives from outside
    /// the admitted subnet.
    pub(crate) fn still_admits(self, current: IpAddr) -> bool {
        match self {
            Self::Forward(_) => true,
            Self::Local { subnet, .. } => subnet.contains(&canonical(current)),
        }
    }
}

/// What a session that recorded `viewer` forwarded to Plex: only a globally
/// routable viewer is forwarded, so the sweep's stop carries what every
/// request of the session carried.
pub(crate) fn forwarded_for_recorded(viewer: IpAddr) -> Option<IpAddr> {
    let viewer = canonical(viewer);
    global(viewer).then_some(viewer)
}

/// `409 sharing_plex_viewer_address_unverified`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AddressUnverified;

const FORWARDING_HEADERS: [&str; 4] = ["x-forwarded-for", "forwarded", "x-real-ip", "via"];

/// Refuse a public request that carries forwarding headers from a peer that
/// is not a trusted proxy: it is evidence of an unconfigured proxy.
fn verified_peer(
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    trusted: &[IpNet],
) -> Result<(), AddressUnverified> {
    let peer = peer.ok_or(AddressUnverified)?;
    // The rule `client_ip` uses, so a proxy it believes is never refused here.
    let proxied = crate::http::is_trusted_proxy(trusted, peer.ip());
    if !proxied && FORWARDING_HEADERS.iter().any(|h| headers.contains_key(*h)) {
        return Err(AddressUnverified);
    }
    Ok(())
}

/// The viewer address of a public request after Start, computed once by the
/// node that received it (the edge). A forwarded request carries this value
/// to the owner over the authenticated cluster hop; nothing a client sends
/// on the hop's behalf is read.
pub(crate) fn request_viewer(
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    trusted: &[IpNet],
) -> Result<IpAddr, AddressUnverified> {
    verified_peer(headers, peer, trusted)?;
    Ok(canonical(crate::http::client_ip(headers, peer, trusted)))
}

/// Decide the viewer address at Start.
pub(crate) fn admit(
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    trusted: &[IpNet],
    viewer: IpAddr,
    dialled: &ServerTarget,
    attached: &[IpNet],
) -> Result<ViewerAddress, AddressUnverified> {
    verified_peer(headers, peer, trusted)?;
    let viewer = canonical(viewer);
    if viewer.is_unspecified()
        || viewer.is_loopback()
        || viewer.is_multicast()
        || link_local(viewer)
    {
        return Err(AddressUnverified);
    }
    if global(viewer) {
        return Ok(ViewerAddress::Forward(viewer));
    }
    if dialled.class != ConnectionClass::Local {
        return Err(AddressUnverified);
    }
    let server = dialled_address(dialled).ok_or(AddressUnverified)?;
    attached
        .iter()
        .find(|net| net.contains(&viewer) && net.contains(&server))
        .map(|net| ViewerAddress::Local {
            viewer,
            subnet: net.trunc(),
        })
        .ok_or(AddressUnverified)
}

fn dialled_address(target: &ServerTarget) -> Option<IpAddr> {
    if let Some((_, addr)) = &target.resolve {
        return Some(canonical(addr.ip()));
    }
    let rest = target.base_url.split_once("://")?.1;
    let authority = rest.split('/').next()?;
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next()?,
        None => authority.rsplit_once(':').map_or(authority, |(h, _)| h),
    };
    host.parse().ok().map(canonical)
}

fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    }
}

fn link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// Globally routable: what Plex would classify by itself as remote.
fn global(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => global_v4(v4),
        IpAddr::V6(v6) => global_v6(v6),
    }
}

fn global_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_unspecified()
        || a == 0
        || a >= 224
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 0 && c == 2)
        || (a == 198 && (18..20).contains(&b))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113))
}

fn global_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    (s[0] & 0xe000) == 0x2000 && !(s[0] == 0x2001 && s[1] == 0x0db8)
}

/// This node's attached networks, read from the interface table.
pub(crate) fn attached_networks() -> Vec<IpNet> {
    struct Addresses(*mut libc::ifaddrs);
    impl Drop for Addresses {
        fn drop(&mut self) {
            // SAFETY: the list came from a successful getifaddrs and is freed once.
            unsafe { libc::freeifaddrs(self.0) }
        }
    }
    let mut head = std::ptr::null_mut();
    // SAFETY: head is an initialised writable output pointer.
    if unsafe { libc::getifaddrs(&mut head) } != 0 || head.is_null() {
        return Vec::new();
    }
    let list = Addresses(head);
    let mut out = Vec::new();
    let mut current = list.0;
    while !current.is_null() {
        // SAFETY: current belongs to the live OS-provided linked list.
        let entry = unsafe { &*current };
        current = entry.ifa_next;
        if entry.ifa_addr.is_null() || entry.ifa_netmask.is_null() {
            continue;
        }
        // SAFETY: the OS supplies addresses with a readable family tag.
        let family = libc::c_int::from(unsafe { (*entry.ifa_addr).sa_family });
        let net = match family {
            libc::AF_INET => {
                // SAFETY: AF_INET identifies complete sockaddr_in values.
                let (addr, mask) = unsafe {
                    (
                        &*entry.ifa_addr.cast::<libc::sockaddr_in>(),
                        &*entry.ifa_netmask.cast::<libc::sockaddr_in>(),
                    )
                };
                let ip = Ipv4Addr::from(addr.sin_addr.s_addr.to_ne_bytes());
                let prefix = u32::from_be_bytes(mask.sin_addr.s_addr.to_ne_bytes()).count_ones();
                ipnet::Ipv4Net::new(ip, prefix as u8).ok().map(IpNet::V4)
            }
            libc::AF_INET6 => {
                // SAFETY: AF_INET6 identifies complete sockaddr_in6 values.
                let (addr, mask) = unsafe {
                    (
                        &*entry.ifa_addr.cast::<libc::sockaddr_in6>(),
                        &*entry.ifa_netmask.cast::<libc::sockaddr_in6>(),
                    )
                };
                let ip = Ipv6Addr::from(addr.sin6_addr.s6_addr);
                let prefix: u32 = mask.sin6_addr.s6_addr.iter().map(|b| b.count_ones()).sum();
                ipnet::Ipv6Net::new(ip, prefix as u8).ok().map(IpNet::V6)
            }
            _ => None,
        };
        if let Some(net) = net.filter(|n| !n.addr().is_loopback()) {
            out.push(net.trunc());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(base: &str, class: ConnectionClass, pinned: Option<&str>) -> ServerTarget {
        ServerTarget {
            base_url: base.into(),
            resolve: pinned.map(|a| ("h.plex.direct".into(), a.parse().expect("addr"))),
            class,
        }
    }

    fn net(s: &str) -> IpNet {
        s.parse().expect("net")
    }

    fn peer(s: &str) -> Option<SocketAddr> {
        Some(SocketAddr::new(s.parse().expect("ip"), 50000))
    }

    #[test]
    fn a_public_viewer_is_forwarded() {
        let local = target(
            "https://h.plex.direct:32400",
            ConnectionClass::Local,
            Some("10.42.0.5:32400"),
        );
        let got = admit(
            &HeaderMap::new(),
            peer("8.8.4.4"),
            &[],
            "8.8.4.4".parse().expect("fixture"),
            &local,
            &[net("10.42.0.0/24")],
        );
        assert_eq!(
            got,
            Ok(ViewerAddress::Forward("8.8.4.4".parse().expect("fixture")))
        );
        assert_eq!(
            got.expect("fixture").forwarded(),
            Some("8.8.4.4".parse().expect("fixture"))
        );
        // v4-mapped is the same viewer.
        let mapped = admit(
            &HeaderMap::new(),
            peer("::ffff:8.8.4.4"),
            &[],
            "::ffff:8.8.4.4".parse().expect("fixture"),
            &local,
            &[],
        );
        assert_eq!(
            mapped,
            Ok(ViewerAddress::Forward("8.8.4.4".parse().expect("fixture")))
        );
    }

    #[test]
    fn a_private_viewer_needs_a_local_connection_on_its_own_subnet() {
        let attached = [net("10.42.0.0/24"), net("10.42.9.0/24")];
        let local = target(
            "https://h.plex.direct:32400",
            ConnectionClass::Local,
            Some("10.42.0.5:32400"),
        );
        let ok = admit(
            &HeaderMap::new(),
            peer("10.42.0.77"),
            &[],
            "10.42.0.77".parse().expect("fixture"),
            &local,
            &attached,
        )
        .expect("same subnet");
        assert_eq!(ok.forwarded(), None);
        assert!(ok.still_admits("10.42.0.78".parse().expect("fixture")));
        assert!(
            !ok.still_admits("10.42.9.3".parse().expect("fixture")),
            "outside the admitted subnet"
        );
        // Another attached subnet than the server's.
        assert!(admit(
            &HeaderMap::new(),
            peer("10.42.9.3"),
            &[],
            "10.42.9.3".parse().expect("fixture"),
            &local,
            &attached
        )
        .is_err());
        // A remote connection never admits a private viewer.
        let remote = target(
            "https://h.plex.direct:32400",
            ConnectionClass::Remote,
            Some("10.42.0.5:32400"),
        );
        assert!(admit(
            &HeaderMap::new(),
            peer("10.42.0.77"),
            &[],
            "10.42.0.77".parse().expect("fixture"),
            &remote,
            &attached
        )
        .is_err());
        // Plain URL hosts count as the dialled address too.
        let plain = target("http://10.42.0.5:32400", ConnectionClass::Local, None);
        assert!(admit(
            &HeaderMap::new(),
            peer("10.42.0.77"),
            &[],
            "10.42.0.77".parse().expect("fixture"),
            &plain,
            &attached
        )
        .is_ok());
    }

    #[test]
    fn unverifiable_addresses_are_refused() {
        let attached = [net("10.42.0.0/24"), net("172.17.0.0/16")];
        let local = target(
            "https://h.plex.direct:32400",
            ConnectionClass::Local,
            Some("10.42.0.5:32400"),
        );
        for ip in [
            "127.0.0.1",
            "::1",
            "0.0.0.0",
            "169.254.1.1",
            "fe80::1",
            "100.64.1.1",
        ] {
            assert!(
                admit(
                    &HeaderMap::new(),
                    peer(ip),
                    &[],
                    ip.parse().expect("fixture"),
                    &local,
                    &attached
                )
                .is_err(),
                "{ip}"
            );
        }
        assert!(admit(
            &HeaderMap::new(),
            None,
            &[],
            "8.8.4.4".parse().expect("fixture"),
            &local,
            &attached
        )
        .is_err());
        // An unconfigured proxy: forwarding headers from an untrusted peer.
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "8.8.4.4".parse().expect("fixture"));
        assert!(admit(
            &headers,
            peer("10.42.0.9"),
            &[],
            "10.42.0.9".parse().expect("fixture"),
            &local,
            &attached
        )
        .is_err());
        let mut via = HeaderMap::new();
        via.insert("via", "1.1 proxy".parse().expect("fixture"));
        assert!(admit(
            &via,
            peer("10.42.0.9"),
            &[],
            "10.42.0.9".parse().expect("fixture"),
            &local,
            &attached
        )
        .is_err());
        // From a trusted proxy the resolved client address decides.
        assert_eq!(
            admit(
                &headers,
                peer("10.42.0.9"),
                &[net("10.42.0.9/32")],
                "8.8.4.4".parse().expect("fixture"),
                &local,
                &attached
            ),
            Ok(ViewerAddress::Forward("8.8.4.4".parse().expect("fixture")))
        );
    }

    #[test]
    fn a_later_request_is_refused_as_start_refuses_it() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "1.1.1.1".parse().expect("fixture"));
        // From an untrusted peer: refused, never read.
        assert_eq!(
            request_viewer(&headers, peer("8.8.4.4"), &[]),
            Err(AddressUnverified)
        );
        assert_eq!(
            request_viewer(&HeaderMap::new(), None, &[]),
            Err(AddressUnverified)
        );
        // Without them, the socket peer; through a trusted proxy, its client.
        assert_eq!(
            request_viewer(&HeaderMap::new(), peer("::ffff:8.8.4.4"), &[]),
            Ok("8.8.4.4".parse().expect("fixture"))
        );
        assert_eq!(
            request_viewer(&headers, peer("10.42.0.9"), &[net("10.42.0.9/32")]),
            Ok("1.1.1.1".parse().expect("fixture"))
        );
    }

    #[test]
    fn a_trusted_proxy_is_known_in_either_address_form() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "8.8.4.4".parse().expect("fixture"));
        let viewer: IpAddr = "8.8.4.4".parse().expect("fixture");
        for listed in ["10.0.0.0/8", "::ffff:10.0.0.0/104"] {
            assert_eq!(
                request_viewer(&headers, peer("::ffff:10.9.8.7"), &[net(listed)]),
                Ok(viewer),
                "{listed}"
            );
            assert_eq!(
                request_viewer(&headers, peer("::ffff:203.0.113.9"), &[net(listed)]),
                Err(AddressUnverified),
                "{listed} does not name this peer"
            );
        }
    }

    #[test]
    fn this_node_lists_its_networks() {
        // Every host running the tests has at least one non-loopback address.
        assert!(attached_networks().iter().all(|n| !n.addr().is_loopback()));
    }
}
