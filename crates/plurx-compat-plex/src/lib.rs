//! Plex Media Server API compatibility helpers.
//!
//! Tier 1 target (docs/CLIENTS.md §3): direct-connect clients — Composite for
//! Kodi, PlexKodiConnect, python-plexapi tooling, Home Assistant. This crate
//! is the pure Plex-protocol layer (XML `MediaContainer` building, domain →
//! Plex mapping, GDM discovery); plurxd mounts the HTTP routes and wires them
//! to plurx-core services. It never contacts plex.tv (REQ-PLEX-3).

use axum::http::{header::ACCEPT, HeaderMap};

pub mod gdm;
pub mod map;
pub mod xml;

pub use xml::Element;

/// HTTP framework re-export for executable compatibility fixtures.
///
/// This crate owns a production Axum dependency. Reusing that exact version
/// keeps separate-process validation fixtures on the shipped HTTP stack
/// without adding another direct dependency edge to the harness.
#[doc(hidden)]
pub use axum as validation_axum;

/// A friendly product string advertised to clients.
pub const PRODUCT: &str = "plurx";

/// Build the `/identity` container (unauthenticated liveness + identity).
pub fn identity_container(machine_identifier: &str, version: &str) -> Element {
    Element::new("MediaContainer")
        .attr_i("size", 0)
        .attr("claimed", "0")
        .attr("machineIdentifier", machine_identifier.to_owned())
        .attr("version", version.to_owned())
}

/// Whether a request to `/` came from a Plex client (vs a browser).
pub fn looks_like_plex(headers: &HeaderMap) -> bool {
    headers.contains_key("x-plex-token")
        || headers.contains_key("x-plex-client-identifier")
        || headers.contains_key("x-plex-product")
        || headers
            .get(ACCEPT)
            .and_then(|v| v.to_str().ok())
            .map(|a| a.contains("xml") && !a.contains("html"))
            .unwrap_or(false)
}

/// Build the root `/` capabilities container.
pub fn root_container(machine_identifier: &str, name: &str, version: &str) -> Element {
    Element::new("MediaContainer")
        .attr_i("size", 3)
        .attr("friendlyName", name.to_owned())
        .attr("machineIdentifier", machine_identifier.to_owned())
        .attr("version", version.to_owned())
        .attr("platform", std::env::consts::OS)
        .attr("product", PRODUCT)
        .attr("allowSync", "0")
        .attr("multiuser", "1")
        .child(
            Element::new("Directory")
                .attr("key", "/library/sections")
                .attr("title", "Library"),
        )
        .child(
            Element::new("Directory")
                .attr("key", "/hubs")
                .attr("title", "Hubs"),
        )
        .child(
            Element::new("Directory")
                .attr("key", "/search")
                .attr("title", "Search"),
        )
}

/// Wrap child elements in a `MediaContainer` with an accurate `size`.
pub fn container(children: Vec<Element>) -> Element {
    let size = children.len() as i64;
    Element::new("MediaContainer")
        .attr_i("size", size)
        .children(children)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_has_machine_id() {
        let doc = identity_container("m-123", "0.0.2").to_document();
        assert!(doc.contains("machineIdentifier=\"m-123\""));
        assert!(doc.contains("<MediaContainer"));
    }

    #[test]
    fn root_recognizes_plex_headers_and_xml_but_excludes_browser_accept() {
        use axum::http::HeaderValue;

        let mut headers = HeaderMap::new();
        assert!(!looks_like_plex(&headers));
        headers.insert(ACCEPT, HeaderValue::from_static("application/xml"));
        assert!(looks_like_plex(&headers));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("text/html,application/xhtml+xml"),
        );
        assert!(!looks_like_plex(&headers));
        for name in ["x-plex-token", "x-plex-client-identifier", "x-plex-product"] {
            headers.insert(name, HeaderValue::from_static(""));
            assert!(looks_like_plex(&headers), "{name}");
            headers.remove(name);
        }
    }

    #[test]
    fn root_lists_library_section() {
        let doc = root_container("m-123", "den", "0.0.2").to_document();
        assert!(doc.contains("friendlyName=\"den\""));
        assert!(doc.contains("key=\"/library/sections\""));
    }

    #[test]
    fn container_counts_children() {
        let c = container(vec![Element::new("Video"), Element::new("Video")]);
        assert!(c.to_document().contains("size=\"2\""));
    }
}
