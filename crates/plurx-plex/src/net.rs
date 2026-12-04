//! Which advertised connections Cinema may dial, in what order, and how a
//! `*.plex.direct` name becomes an address.
//!
//! Rules (plan §5, review PF-12, T0 F1):
//! - HTTPS only. A `plex.direct` certificate is publicly trusted and is
//!   verified against its hostname; plain HTTP would let any LAN host that
//!   answers `/identity` with the public machine identifier receive the token.
//! - Never dial loopback, link-local (which covers cloud metadata),
//!   unspecified, multicast or broadcast addresses, whatever plex.tv says.
//! - A `local` connection of a server the account does not own is used only
//!   when plex.tv says the public addresses match, i.e. Cinema is on that
//!   server's network; otherwise "local" points into Cinema's own LAN.
//! - Many resolvers refuse `plex.direct` answers that point at private
//!   addresses (DNS-rebinding protection). The address is encoded in the
//!   name, so Cinema decodes it and pins the name to it; TLS still checks the
//!   hostname.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use serde::{Deserialize, Serialize};

use crate::tv::{Connection, Resource};

/// How a connection reaches the server; also what diagnostics show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionClass {
    Local,
    Remote,
    Relay,
}

/// A connection Cinema may dial: the URL, and the address its host name must
/// resolve to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub base_url: String,
    pub host: String,
    pub pinned: SocketAddr,
    pub class: ConnectionClass,
}

/// `a-b-c-d.<32 hex>.plex.direct` → `a.b.c.d`. IPv6 names
/// (`<hex groups>.<hash>.plex.direct`) are decoded too.
pub fn decode_plex_direct(host: &str) -> Option<IpAddr> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let mut labels = host.rsplitn(4, '.');
    let (tld, sld, hash, first) = (
        labels.next()?,
        labels.next()?,
        labels.next()?,
        labels.next()?,
    );
    if tld != "direct"
        || sld != "plex"
        || hash.len() != 32
        || !hash.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let parts: Vec<&str> = first.split('-').collect();
    if parts.len() == 4 {
        let mut octets = [0u8; 4];
        for (slot, part) in octets.iter_mut().zip(&parts) {
            if part.is_empty() || part.len() > 3 || (part.len() > 1 && part.starts_with('0')) {
                return None;
            }
            *slot = part.parse().ok()?;
        }
        return Some(IpAddr::V4(Ipv4Addr::from(octets)));
    }
    if parts.len() == 8 {
        let mut groups = [0u16; 8];
        for (slot, part) in groups.iter_mut().zip(&parts) {
            if part.is_empty() || part.len() > 4 {
                return None;
            }
            *slot = u16::from_str_radix(part, 16).ok()?;
        }
        return Some(IpAddr::V6(Ipv6Addr::from(groups)));
    }
    None
}

/// Addresses Cinema refuses to dial whatever plex.tv advertises.
pub fn dialable(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(v4) => {
            !(v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.octets()[0] == 0)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return dialable(IpAddr::V4(v4));
            }
            let link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            !(v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || link_local)
        }
    }
}

fn candidate(c: &Connection) -> Option<Candidate> {
    if !c.protocol.eq_ignore_ascii_case("https") {
        return None;
    }
    let url = reqwest::Url::parse(&c.uri).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let host = url.host_str()?.to_owned();
    let port = url.port_or_known_default()?;
    // The advertised address must agree with the name: a plex.direct name
    // decodes to its own address; any other name is pinned to `address`.
    let advertised: IpAddr = c.address.parse().ok()?;
    let ip = match decode_plex_direct(&host) {
        Some(decoded) if decoded == advertised || c.relay => decoded,
        Some(_) => return None,
        None => advertised,
    };
    if !dialable(ip) {
        return None;
    }
    let class = if c.relay {
        ConnectionClass::Relay
    } else if c.local {
        ConnectionClass::Local
    } else {
        ConnectionClass::Remote
    };
    Some(Candidate {
        base_url: url.as_str().trim_end_matches('/').to_owned(),
        host,
        pinned: SocketAddr::new(ip, port),
        class,
    })
}

impl Candidate {
    /// The same rules [`candidates`] applied, checked again on a stored
    /// candidate: HTTPS, a host and port that match the URL, a plex.direct
    /// name pinned to the address it encodes, and a dialable address.
    pub fn still_dialable(&self) -> bool {
        let Ok(url) = reqwest::Url::parse(&self.base_url) else {
            return false;
        };
        url.scheme() == "https"
            && url.host_str() == Some(self.host.as_str())
            && url.port_or_known_default() == Some(self.pinned.port())
            && url.path() == "/"
            && url.query().is_none()
            && url.username().is_empty()
            && decode_plex_direct(&self.host).is_none_or(|ip| ip == self.pinned.ip())
            && dialable(self.pinned.ip())
    }
}

/// Stored connections (an import's `connections_json`), keeping only those
/// that still pass [`Candidate::still_dialable`], in stored order.
pub fn stored_candidates(json: &str) -> Vec<Candidate> {
    serde_json::from_str::<Vec<Candidate>>(json)
        .unwrap_or_default()
        .into_iter()
        .filter(Candidate::still_dialable)
        .collect()
}

/// The connections Cinema may try for `server`, best first: local, then
/// remote, then relay; IPv4 before IPv6 within a class. Duplicates removed.
pub fn candidates(server: &Resource) -> Vec<Candidate> {
    let mut out: Vec<(Candidate, bool)> = server
        .connections
        .iter()
        .filter(|c| !(c.local && !c.relay && !server.owned && !server.public_address_matches))
        .filter_map(|c| candidate(c).map(|cand| (cand, c.ipv6)))
        .collect();
    out.sort_by_key(|(cand, v6)| (cand.class, *v6));
    let mut seen = std::collections::HashSet::new();
    out.into_iter()
        .map(|(cand, _)| cand)
        .filter(|cand| seen.insert(cand.base_url.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "00112233445566778899aabbccddeeff";

    fn conn(uri: &str, address: &str, local: bool, relay: bool) -> Connection {
        let url = reqwest::Url::parse(uri).expect("url");
        Connection {
            protocol: url.scheme().to_owned(),
            address: address.to_owned(),
            port: url.port_or_known_default().expect("port"),
            uri: uri.to_owned(),
            local,
            relay,
            ipv6: address.contains(':'),
        }
    }

    fn server(owned: bool, matches: bool, connections: Vec<Connection>) -> Resource {
        Resource {
            name: "s".into(),
            client_identifier: "c".into(),
            product_version: None,
            provides: "server".into(),
            owned,
            access_token: None,
            presence: true,
            https_required: false,
            public_address_matches: matches,
            dns_rebinding_protection: true,
            connections,
        }
    }

    #[test]
    fn stored_candidates_round_trip_and_are_checked_again() {
        let good = Candidate {
            base_url: format!("https://10-42-0-20.{HASH}.plex.direct:32400"),
            host: format!("10-42-0-20.{HASH}.plex.direct"),
            pinned: "10.42.0.20:32400".parse().expect("addr"),
            class: ConnectionClass::Local,
        };
        let json = serde_json::to_string(&vec![good.clone()]).expect("json");
        assert_eq!(stored_candidates(&json), vec![good.clone()]);
        let rebound = Candidate {
            pinned: "10.42.0.21:32400".parse().expect("addr"),
            ..good.clone()
        };
        let loopback = Candidate {
            base_url: "https://example.test:32400".into(),
            host: "example.test".into(),
            pinned: "127.0.0.1:32400".parse().expect("addr"),
            ..good.clone()
        };
        let plain = Candidate {
            base_url: format!("http://10-42-0-20.{HASH}.plex.direct:32400"),
            ..good.clone()
        };
        let json = serde_json::to_string(&vec![rebound, loopback, plain]).expect("json");
        assert!(stored_candidates(&json).is_empty());
        assert!(stored_candidates("not json").is_empty());
    }

    #[test]
    fn decodes_plex_direct_names() {
        assert_eq!(
            decode_plex_direct(&format!("10-42-0-20.{HASH}.plex.direct")),
            Some("10.42.0.20".parse().expect("ip"))
        );
        assert_eq!(
            decode_plex_direct(&format!("2001-db8-0-0-0-0-0-1.{HASH}.plex.direct")),
            Some("2001:db8::1".parse().expect("ip"))
        );
        for bad in [
            format!("10-42-0-20.{HASH}.plex.example"),
            "10-42-0-20.short.plex.direct".to_owned(),
            format!("10-42-0-256.{HASH}.plex.direct"),
            format!("10-42-00-20.{HASH}.plex.direct"),
            format!("10-42-0.{HASH}.plex.direct"),
        ] {
            assert_eq!(decode_plex_direct(&bad), None, "{bad}");
        }
    }

    #[test]
    fn refuses_dangerous_addresses() {
        for bad in [
            "127.0.0.1",
            "169.254.169.254",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "fe80::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!dialable(bad.parse().expect("ip")), "{bad}");
        }
        for ok in ["10.42.0.20", "198.51.100.7", "2001:db8::1"] {
            assert!(dialable(ok.parse().expect("ip")), "{ok}");
        }
    }

    #[test]
    fn https_only_and_name_must_match_address() {
        let s = server(
            true,
            true,
            vec![
                conn("http://10.42.0.20:32400", "10.42.0.20", true, false),
                conn(
                    &format!("https://10-42-0-21.{HASH}.plex.direct:32400"),
                    "10.42.0.99",
                    true,
                    false,
                ),
                conn(
                    &format!("https://127-0-0-1.{HASH}.plex.direct:32400"),
                    "127.0.0.1",
                    true,
                    false,
                ),
            ],
        );
        assert!(candidates(&s).is_empty());
    }

    #[test]
    fn orders_local_remote_relay_and_pins_the_decoded_address() {
        let s = server(
            true,
            false,
            vec![
                conn(
                    &format!("https://198-51-100-7.{HASH}.plex.direct:32400"),
                    "198.51.100.7",
                    false,
                    false,
                ),
                conn(
                    &format!("https://203-0-113-9.{HASH}.plex.direct:8443"),
                    "203.0.113.9",
                    false,
                    true,
                ),
                conn(
                    &format!("https://10-42-0-20.{HASH}.plex.direct:33400"),
                    "10.42.0.20",
                    true,
                    false,
                ),
            ],
        );
        let got = candidates(&s);
        let classes: Vec<_> = got.iter().map(|c| c.class).collect();
        assert_eq!(
            classes,
            [
                ConnectionClass::Local,
                ConnectionClass::Remote,
                ConnectionClass::Relay
            ]
        );
        assert_eq!(got[0].pinned, "10.42.0.20:33400".parse().expect("addr"));
        assert_eq!(got[0].host, format!("10-42-0-20.{HASH}.plex.direct"));
    }

    #[test]
    fn shared_server_local_needs_matching_public_address() {
        let local = conn(
            &format!("https://10-42-0-20.{HASH}.plex.direct:33400"),
            "10.42.0.20",
            true,
            false,
        );
        let remote = conn(
            &format!("https://198-51-100-7.{HASH}.plex.direct:32400"),
            "198.51.100.7",
            false,
            false,
        );
        let elsewhere = server(false, false, vec![local.clone(), remote.clone()]);
        assert_eq!(
            candidates(&elsewhere)
                .iter()
                .map(|c| c.class)
                .collect::<Vec<_>>(),
            [ConnectionClass::Remote]
        );
        let same_lan = server(false, true, vec![local, remote]);
        assert_eq!(candidates(&same_lan)[0].class, ConnectionClass::Local);
    }
}
