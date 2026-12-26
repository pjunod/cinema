//! The small form of a sharing invitation that only a QR code carries.
//!
//! The `cinema-connect-v1` text is base64 inside base64 and spells every address, pin and consent
//! link out. Here the same values are packed as bytes and written in base32, which a QR code stores
//! in its alphanumeric mode: about 850 characters for four serving nodes instead of 2,777.
//!
//! Only this module writes the layout. The web, Swift and Kotlin scanners read it and send servers
//! the `cinema-connect-v1` text it stands for, so a server never receives this form and a
//! recipient's older server still accepts what a newer app scanned. `invitation_qr.packed` in
//! `tests/sharing/protocol-cases.json` holds the rows all four implementations share.
//!
//! Layout after [`PREFIX`], integers big-endian: server ID, catalogue epoch and invitation ID (16
//! bytes each), secret (32), expiry in milliseconds (6), name (length byte, UTF-8), shared end of
//! the node names (length byte, ASCII), endpoint count (1), then for each endpoint: flags (1),
//! IPv4 (4), IPv6 without its Tailscale prefix (10, if flagged), port (2, if not 32443), pin (32),
//! start of the node name (length byte, ASCII) and consent code (length byte, then six bits a
//! character, if flagged).

use crate::error::StoreError;
use crate::secrets::Secret;
use crate::sharing::{
    invalid, ConnectionInvitation, Endpoint, Invitation, NetworkShare, SharingIdentity,
    INVITE_URL_PREFIX,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use uuid::Uuid;
use zeroize::Zeroizing;

const PREFIX: &str = "CINEMA2:";
/// The most alphanumeric characters one QR code holds at medium correction, which the icon needs.
const MAX_TEXT: usize = 3391;
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const CODE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const TAILNET_V6: [u8; 6] = [0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0];
const DEFAULT_PORT: u16 = 32443;
const HAS_IPV6: u8 = 1;
const HAS_PORT: u8 = 2;
const HAS_CODE: u8 = 4;

/// Regroup `from`-bit values into `to`-bit ones, most significant bit first. Bits left at the end
/// become one more value filled with zeros (`fill`, when writing) or are dropped (when reading).
fn regroup(input: &[u8], from: u32, to: u32, fill: bool) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::with_capacity(
        input.len() * from as usize / to as usize + 1,
    ));
    let (mut held, mut bits) = (0u32, 0u32);
    for value in input {
        held = (held << from) | u32::from(*value);
        bits += from;
        while bits >= to {
            bits -= to;
            out.push(((held >> bits) & ((1 << to) - 1)) as u8);
        }
        held &= (1 << bits) - 1;
    }
    if fill && bits > 0 {
        out.push(((held << (to - bits)) & ((1 << to) - 1)) as u8);
    }
    out
}

fn text(out: &mut Vec<u8>, value: &str) -> Option<()> {
    out.push(u8::try_from(value.len()).ok()?);
    out.extend_from_slice(value.as_bytes());
    Some(())
}

/// The end every node name shares, from a dot on; empty for names that share none.
fn shared_end(endpoints: &[Endpoint]) -> &str {
    let Some(first) = endpoints.first() else {
        return "";
    };
    first
        .ts_fqdn
        .match_indices('.')
        .map(|(at, _)| &first.ts_fqdn[at..])
        .find(|end| endpoints.iter().all(|e| e.ts_fqdn.ends_with(end)))
        .unwrap_or("")
}

/// The packed text, or `None` for an invitation it cannot restore exactly; callers then keep v1.
pub fn pack(invitation: &ConnectionInvitation) -> Option<Secret> {
    let original = invitation.encode().ok()?;
    let inner = Invitation::parse(&invitation.invitation).ok()?;
    let packed = write(&inner, &invitation.network)?;
    let restored = unpack(&packed).ok()?.encode().ok()?;
    (restored == original).then_some(packed)
}

fn write(invite: &Invitation, network: &[NetworkShare]) -> Option<Secret> {
    let mut out = Zeroizing::new(Vec::with_capacity(1024));
    out.extend_from_slice(invite.identity.server_id.as_bytes());
    out.extend_from_slice(invite.identity.catalogue_epoch.as_bytes());
    out.extend_from_slice(invite.id.as_bytes());
    let secret = Zeroizing::new(URL_SAFE_NO_PAD.decode(invite.secret.expose()).ok()?);
    out.extend_from_slice(&secret);
    let expiry = u64::try_from(invite.expires_at_ms).ok()?.to_be_bytes();
    if expiry[..2] != [0, 0] {
        return None;
    }
    out.extend_from_slice(&expiry[2..]);
    text(&mut out, &invite.name)?;
    let end = shared_end(&invite.endpoints);
    text(&mut out, end)?;
    out.push(u8::try_from(invite.endpoints.len()).ok()?);
    for endpoint in &invite.endpoints {
        let share = network.iter().find(|s| s.ts_fqdn == endpoint.ts_fqdn);
        let mut flags = 0;
        if endpoint.ipv6.is_some() {
            flags |= HAS_IPV6;
        }
        if endpoint.port != DEFAULT_PORT {
            flags |= HAS_PORT;
        }
        if share.is_some() {
            flags |= HAS_CODE;
        }
        out.push(flags);
        out.extend_from_slice(&endpoint.ipv4.octets());
        if let Some(ip) = endpoint.ipv6 {
            out.extend_from_slice(ip.octets().strip_prefix(&TAILNET_V6)?);
        }
        if endpoint.port != DEFAULT_PORT {
            out.extend_from_slice(&endpoint.port.to_be_bytes());
        }
        out.extend_from_slice(&hex::decode(&endpoint.spki_sha256).ok()?);
        text(&mut out, endpoint.ts_fqdn.strip_suffix(end)?)?;
        if let Some(share) = share {
            let code = share.invite_url.strip_prefix(INVITE_URL_PREFIX)?;
            out.push(u8::try_from(code.len()).ok()?);
            let symbols = code
                .bytes()
                .map(|b| CODE.iter().position(|c| *c == b).map(|at| at as u8))
                .collect::<Option<Vec<_>>>()?;
            out.extend_from_slice(&regroup(&symbols, 6, 8, true));
        }
    }
    let mut packed = String::with_capacity(PREFIX.len() + out.len() * 8 / 5 + 1);
    packed.push_str(PREFIX);
    packed.extend(
        regroup(&out, 8, 5, true)
            .iter()
            .map(|s| char::from(ALPHABET[usize::from(*s)])),
    );
    (packed.len() <= MAX_TEXT).then(|| Secret::from_cleartext(packed))
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], StoreError> {
        let (head, rest) = self.0.split_at_checked(count).ok_or_else(invalid)?;
        self.0 = rest;
        Ok(head)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], StoreError> {
        self.take(N)?.try_into().map_err(|_| invalid())
    }
    fn byte(&mut self) -> Result<u8, StoreError> {
        Ok(self.array::<1>()?[0])
    }
    fn text(&mut self) -> Result<&'a str, StoreError> {
        let length = usize::from(self.byte()?);
        std::str::from_utf8(self.take(length)?).map_err(|_| invalid())
    }
}

/// Expand packed text. `encode` on the result applies the same checks as to v1 text.
fn unpack(packed: &Secret) -> Result<ConnectionInvitation, StoreError> {
    let encoded = packed.expose().strip_prefix(PREFIX).ok_or_else(invalid)?;
    if encoded.len() > MAX_TEXT - PREFIX.len() {
        return Err(invalid());
    }
    let symbols = Zeroizing::new(
        encoded
            .bytes()
            .map(|b| ALPHABET.iter().position(|c| *c == b).map(|at| at as u8))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(invalid)?,
    );
    let bytes = regroup(&symbols, 5, 8, false);
    // One spelling only: no spare characters and no set filler bits.
    if regroup(&bytes, 8, 5, true) != symbols {
        return Err(invalid());
    }
    let mut reader = Reader(&bytes);
    let identity = SharingIdentity {
        server_id: Uuid::from_bytes(reader.array()?),
        catalogue_epoch: Uuid::from_bytes(reader.array()?),
        created_at_ms: 0,
    };
    let id = Uuid::from_bytes(reader.array()?);
    let secret = Secret::from_cleartext(URL_SAFE_NO_PAD.encode(reader.take(32)?));
    let mut expiry = [0; 8];
    expiry[2..].copy_from_slice(reader.take(6)?);
    let name = reader.text()?.to_owned();
    let end = reader.text()?;
    let count = reader.byte()?;
    if !(1..=4).contains(&count) {
        return Err(invalid());
    }
    let (mut endpoints, mut network) = (Vec::new(), Vec::new());
    for _ in 0..count {
        let flags = reader.byte()?;
        if flags & !(HAS_IPV6 | HAS_PORT | HAS_CODE) != 0 {
            return Err(invalid());
        }
        let ipv4 = reader.array::<4>()?.into();
        let ipv6 = if flags & HAS_IPV6 != 0 {
            let mut ip = [0; 16];
            ip[..6].copy_from_slice(&TAILNET_V6);
            ip[6..].copy_from_slice(reader.take(10)?);
            Some(ip.into())
        } else {
            None
        };
        let port = if flags & HAS_PORT != 0 {
            u16::from_be_bytes(reader.array()?)
        } else {
            DEFAULT_PORT
        };
        let spki_sha256 = hex::encode(reader.take(32)?);
        let ts_fqdn = format!("{}{end}", reader.text()?);
        if flags & HAS_CODE != 0 {
            let length = usize::from(reader.byte()?);
            let symbols = regroup(reader.take((length * 6).div_ceil(8))?, 8, 6, false);
            let code: String = symbols
                .iter()
                .take(length)
                .map(|s| char::from(CODE[usize::from(*s)]))
                .collect();
            network.push(NetworkShare {
                ts_fqdn: ts_fqdn.clone(),
                invite_url: format!("{INVITE_URL_PREFIX}{code}"),
            });
        }
        endpoints.push(Endpoint {
            ipv4,
            ipv6,
            ts_fqdn,
            port,
            spki_sha256,
        });
    }
    if !reader.0.is_empty() {
        return Err(invalid());
    }
    Ok(ConnectionInvitation {
        invitation: Invitation {
            identity,
            name,
            endpoints,
            id,
            secret,
            expires_at_ms: i64::from_be_bytes(expiry),
        }
        .encode()?,
        network,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invitation(nodes: usize, change: impl Fn(usize, &mut Endpoint)) -> ConnectionInvitation {
        let endpoints: Vec<_> = (0..nodes)
            .map(|i| {
                let mut endpoint = Endpoint {
                    ipv4: [100, 64, 7, i as u8 + 1].into(),
                    ipv6: Some(
                        format!("fd7a:115c:a1e0::ab{i}:17")
                            .parse()
                            .expect("address"),
                    ),
                    ts_fqdn: format!("cinema-node-{i}.example-tailnet.ts.net"),
                    port: 32443,
                    spki_sha256: hex::encode([i as u8 + 0x9c; 32]),
                };
                change(i, &mut endpoint);
                endpoint
            })
            .collect();
        let network = endpoints
            .iter()
            .enumerate()
            .map(|(i, e)| NetworkShare {
                ts_fqdn: e.ts_fqdn.clone(),
                invite_url: format!("{INVITE_URL_PREFIX}{i}_-{}", "aZ9k".repeat(12)),
            })
            .collect();
        let invite = Invitation {
            identity: SharingIdentity {
                server_id: Uuid::new_v4(),
                catalogue_epoch: Uuid::new_v4(),
                created_at_ms: 0,
            },
            name: "Kino \u{1f3ac} \"Den\"".into(),
            endpoints,
            id: Uuid::new_v4(),
            secret: crate::sharing::new_secret().expect("secret"),
            expires_at_ms: 1_800_000_000_123,
        };
        ConnectionInvitation {
            invitation: invite.encode().expect("invitation"),
            network,
        }
    }

    fn assert_round_trip(original: &ConnectionInvitation) -> usize {
        let packed = pack(original).expect("packed");
        assert!(packed.expose().starts_with(PREFIX));
        assert!(packed
            .expose()
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b':'));
        let restored = unpack(&packed).expect("restored");
        assert_eq!(
            restored.encode().expect("v1").expose(),
            original.encode().expect("v1").expose()
        );
        packed.expose().len()
    }

    #[test]
    fn a_packed_invitation_restores_the_same_text_in_a_third_of_the_room() {
        for nodes in 1..=4 {
            assert_round_trip(&invitation(nodes, |_, _| {}));
        }
        let four = invitation(4, |_, _| {});
        let v1 = four.encode().expect("v1").expose().len();
        let packed = assert_round_trip(&four);
        assert!(packed <= 900 && packed * 3 < v1, "{packed} of {v1}");
    }

    /// The rows the web, Swift and Kotlin scanners read. `scanned` is what they restore: the same
    /// invitation, with IPv6 addresses written out in full.
    #[test]
    fn packing_matches_the_rows_every_scanner_reads() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/sharing/protocol-cases.json"))
                .expect("synthetic sharing fixture");
        let rows = &fixture["invitation_qr"]["packed"];
        let secret = |value: &serde_json::Value| {
            Secret::from_cleartext(value.as_str().expect("row text").to_owned())
        };
        for row in rows["accepted"].as_array().expect("accepted rows") {
            let v1 = secret(&row["invitation"]);
            let invitation = ConnectionInvitation::parse(&v1).expect("v1");
            assert_eq!(
                pack(&invitation).expect("packed").expose(),
                row["qr"],
                "{}",
                row["id"]
            );
            let scanned = ConnectionInvitation::parse(&secret(&row["scanned"])).expect("scanned");
            let same = ConnectionInvitation {
                invitation: Invitation::parse(&scanned.invitation)
                    .expect("inner")
                    .encode()
                    .expect("inner"),
                network: scanned.network,
            };
            assert_eq!(
                same.encode().expect("v1").expose(),
                v1.expose(),
                "{}",
                row["id"]
            );
        }
        for row in rows["refused"].as_array().expect("refused rows") {
            let read = unpack(&secret(&row["qr"])).and_then(|invitation| invitation.encode());
            assert!(read.is_err(), "{}", row["id"]);
        }
    }

    #[test]
    fn unusual_endpoints_and_absent_shares_are_kept() {
        assert_round_trip(&invitation(4, |i, e| {
            e.port = 40000 + i as u16;
            e.ipv6 = (i % 2 == 0).then_some(e.ipv6).flatten();
            e.ts_fqdn = format!("n{i}.net-{i}.ts.net");
        }));
        for length in 1..=9 {
            let mut one = invitation(1, |_, _| {});
            one.network[0].invite_url = format!("{INVITE_URL_PREFIX}{}", "_".repeat(length));
            assert_round_trip(&one);
        }
        let mut partial = invitation(3, |_, _| {});
        partial.network.remove(1);
        assert_round_trip(&partial);
        partial.network.clear();
        assert_round_trip(&partial);
    }

    #[test]
    fn what_cannot_be_restored_exactly_is_not_packed() {
        let mut reordered = invitation(2, |_, _| {});
        reordered.network.swap(0, 1);
        assert!(pack(&reordered).is_none());
        let mut long = invitation(1, |_, _| {});
        long.network[0].invite_url = format!("{INVITE_URL_PREFIX}{}", "a".repeat(256));
        assert!(pack(&long).is_none());
    }

    #[test]
    fn damaged_packed_text_is_refused() {
        let packed = pack(&invitation(4, |_, _| {})).expect("packed");
        let text = packed.expose();
        let parse = |t: &str| unpack(&Secret::from_cleartext(t.to_owned()))?.encode();
        for end in 0..text.len() {
            assert!(parse(&text[..end]).is_err(), "cut at {end}");
        }
        for extra in ["A", "AAAAAAAA", " ", "="] {
            assert!(parse(&format!("{text}{extra}")).is_err());
        }
        assert!(parse(&text.to_lowercase()).is_err());
        assert!(parse(&format!("{PREFIX}{}", "A".repeat(MAX_TEXT))).is_err());
        // Random changes never panic, and whatever still reads passes the v1 checks.
        let mut state = 0x9e37_79b9_u32;
        for _ in 0..2_000 {
            let mut bytes = text.as_bytes().to_vec();
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let at = PREFIX.len() + state as usize % (bytes.len() - PREFIX.len());
            bytes[at] = ALPHABET[(state >> 27) as usize];
            if let Ok(read) = parse(std::str::from_utf8(&bytes).expect("ASCII")) {
                assert!(ConnectionInvitation::parse(&read).is_ok());
            }
        }
    }
}
