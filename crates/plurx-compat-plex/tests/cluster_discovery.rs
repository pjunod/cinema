use plurx_compat_plex::gdm::{response_for, Advertisement};

#[test]
fn clustered_gdm_presents_one_server_unless_nodes_are_shown() {
    let responses = |present_nodes| {
        ["node-a", "node-b", "node-c"].map(|node_id| {
            let response = response_for(
                &Advertisement {
                    instance_id: "logical-server",
                    name: "Living Room",
                    node_id: Some(node_id),
                    present_nodes,
                },
                "0.2.0",
                32400,
            );
            let response = String::from_utf8(response).expect("GDM response is UTF-8");
            assert!(response.contains("Logical-Identifier: logical-server\r\n"));
            assert!(response.contains(&format!("Node-Identifier: {node_id}\r\n")));
            assert!(response.contains("Name: Living Room\r\n"));
            (node_id, response)
        })
    };
    for (_, response) in responses(false) {
        assert!(response.contains("Resource-Identifier: logical-server\r\n"));
    }
    for (node_id, response) in responses(true) {
        assert!(response.contains(&format!("Resource-Identifier: {node_id}\r\n")));
    }
}

#[test]
fn legacy_single_node_gdm_is_byte_for_byte_unchanged() {
    let expected = b"HTTP/1.0 200 OK\r\nContent-Type: plex/media-server\r\nResource-Identifier: abc123\r\nName: den\r\nPort: 32400\r\nVersion: 0.0.2\r\nServer-Class: \r\n\r\n";
    assert_eq!(
        plurx_compat_plex::gdm::response("abc123", "den", "0.0.2", 32400),
        expected
    );
}
