//! GDM ("G'Day Mate") local discovery responder logic.
//!
//! Plex clients multicast `M-SEARCH * HTTP/1.0` to 239.0.0.250:32414; the
//! server unicasts back an HTTP-like descriptor. This module is the pure
//! request-classify + response-build half; the UDP socket lives in plurxd and
//! must only bind LAN interfaces (never answer discovery from the WAN —
//! GDM/SSDP has been abused for reflection DDoS).

pub const GDM_MULTICAST_ADDR: &str = "239.0.0.250";
pub const GDM_PORT: u16 = 32414;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advertisement<'a> {
    /// Replicated identity of the logical plurx server.
    pub instance_id: &'a str,
    pub name: &'a str,
    /// Stable identity of this cluster node. Absent keeps the legacy
    /// single-node wire response byte-for-byte unchanged.
    pub node_id: Option<&'a str>,
    /// The `cluster.present_nodes` switch.
    pub present_nodes: bool,
}

/// The identifier this node presents on the Plex-family surfaces: GDM's
/// `Resource-Identifier` and the facade's `machineIdentifier`, which must
/// agree or a client cannot match the server it found to the one it reached.
///
/// The server a person signs in to is the cluster; a node is an address and a
/// label inside it. So the answer is the cluster id, unless this node is a
/// cluster member (`member_node_id` is present only then) and the operator
/// chose to show individual nodes.
pub fn presented_identifier<'a>(
    instance_id: &'a str,
    member_node_id: Option<&'a str>,
    present_nodes: bool,
) -> &'a str {
    match member_node_id {
        Some(node_id) if present_nodes => node_id,
        _ => instance_id,
    }
}

/// Does this datagram look like a GDM server search?
pub fn is_search(payload: &[u8]) -> bool {
    let text = String::from_utf8_lossy(payload);
    text.starts_with("M-SEARCH")
}

/// Build the GDM response advertising this server. `port` is where the Plex
/// API is actually served (plurx uses one port for everything).
pub fn response(machine_identifier: &str, name: &str, version: &str, port: u16) -> Vec<u8> {
    response_for(
        &Advertisement {
            instance_id: machine_identifier,
            name,
            node_id: None,
            present_nodes: false,
        },
        version,
        port,
    )
}

/// Build a response for one node under a logical server identity.
pub fn response_for(advertisement: &Advertisement<'_>, version: &str, port: u16) -> Vec<u8> {
    // Plex clients deduplicate GDM records on Resource-Identifier. Every voter
    // presents the cluster id there, so a client that hears all of them shows
    // one row: the cluster is the server a person signs in to, and any voter
    // that answered can serve it. `cluster.present_nodes` puts the node id
    // there instead, which restores one row per node. The Plex `/identity`
    // facade takes its answer from the same function. Both ids always travel
    // in the extra headers, which Plex clients ignore and ours can read.
    let resource_id = presented_identifier(
        advertisement.instance_id,
        advertisement.node_id,
        advertisement.present_nodes,
    );
    let cluster = advertisement.node_id.map_or_else(String::new, |node_id| {
        format!(
            "Logical-Identifier: {}\r\nNode-Identifier: {node_id}\r\n",
            advertisement.instance_id
        )
    });
    let body = format!(
        "HTTP/1.0 200 OK\r\n\
         Content-Type: plex/media-server\r\n\
         Resource-Identifier: {}\r\n\
         {cluster}\
         Name: {}\r\n\
         Port: {port}\r\n\
         Version: {version}\r\n\
         Server-Class: \r\n\r\n",
        resource_id, advertisement.name,
    );
    body.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_search() {
        assert!(is_search(b"M-SEARCH * HTTP/1.0\r\n\r\n"));
        assert!(!is_search(b"HELLO"));
        assert!(!is_search(b""));
    }

    #[test]
    fn response_carries_identity_and_port() {
        let r = response("abc123", "den", "0.0.2", 32400);
        let text = String::from_utf8(r).expect("utf8");
        assert!(text.starts_with("HTTP/1.0 200 OK"));
        assert!(text.contains("Content-Type: plex/media-server"));
        assert!(text.contains("Resource-Identifier: abc123"));
        assert!(text.contains("Name: den"));
        assert!(text.contains("Port: 32400"));
    }

    #[test]
    fn only_a_member_with_the_switch_on_presents_its_node_id() {
        for (member_node_id, present_nodes, expected) in [
            (None, false, "logical"),
            (None, true, "logical"),
            (Some("node-b"), false, "logical"),
            (Some("node-b"), true, "node-b"),
        ] {
            assert_eq!(
                presented_identifier("logical", member_node_id, present_nodes),
                expected,
                "{member_node_id:?} present_nodes={present_nodes}"
            );
        }
    }

    #[test]
    fn a_member_response_follows_the_switch_and_always_names_both_ids() {
        for (present_nodes, resource) in [(false, "logical"), (true, "node-b")] {
            let response = response_for(
                &Advertisement {
                    instance_id: "logical",
                    name: "Living Room",
                    node_id: Some("node-b"),
                    present_nodes,
                },
                "0.2.0",
                32400,
            );
            let text = String::from_utf8(response).expect("utf8");
            assert!(
                text.contains(&format!("Resource-Identifier: {resource}\r\n")),
                "{text}"
            );
            assert!(text.contains("Logical-Identifier: logical\r\n"));
            assert!(text.contains("Node-Identifier: node-b\r\n"));
            assert!(text.contains("Name: Living Room\r\n"));
        }
    }

    #[test]
    fn single_node_wrapper_preserves_the_original_wire_bytes() {
        let expected = b"HTTP/1.0 200 OK\r\nContent-Type: plex/media-server\r\nResource-Identifier: abc123\r\nName: den\r\nPort: 32400\r\nVersion: 0.0.2\r\nServer-Class: \r\n\r\n";
        assert_eq!(response("abc123", "den", "0.0.2", 32400), expected);
    }
}
