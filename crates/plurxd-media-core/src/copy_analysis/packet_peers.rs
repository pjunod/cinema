//! A finished packet proof, read from the cluster member that holds it.
//!
//! The demand key names the source object, track, clock and scanner and no
//! node, so members reading one shared file ask for the same key. A member
//! answers from its own cache only: it opens no source and starts no work.
use sha2::{Digest, Sha256};
use std::path::Path;

pub const PEER_PATH_PREFIX: &str = "/internal/media/soundtrack-packets/";
/// The hex witness every body starts with.
const WITNESS: usize = 64;

pub fn peer_path(demand: &str) -> String {
    format!("{PEER_PATH_PREFIX}{demand}")
}

/// Exactly one lowercase demand digest, nothing deeper or emptier.
pub fn peer_route_key(path: &str) -> Option<&str> {
    path.strip_prefix(PEER_PATH_PREFIX).filter(|key| {
        key.len() == 64
            && key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

pub(super) fn witness(key: &str, bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(key.as_bytes());
    hash.update(bytes);
    hex::encode(hash.finalize())
}

/// What this node answers a member asking for `demand`: the proof a completed
/// job left here, verified again, behind its witness.
pub async fn answer(runtime: &Path, demand: &str) -> Option<Vec<u8>> {
    #[cfg(unix)]
    {
        super::packet_work::stored(runtime, demand)
            .await
            .map(|(digest, proof)| [digest.into_bytes(), proof].concat())
    }
    #[cfg(not(unix))]
    {
        let _ = (runtime, demand);
        None
    }
}

/// The proof in a member's answer, if it is whole and made for `demand`.
#[cfg(unix)]
pub(crate) fn accept(demand: &str, body: &[u8]) -> Option<Vec<u8>> {
    let (digest, proof) = body.split_at_checked(WITNESS)?;
    (witness(demand, proof).as_bytes() == digest).then(|| proof.to_vec())
}

/// Ask every reachable media worker at once; the first whole proof wins. The
/// caller's own deadline bounds it, and a member without the proof, or
/// without this route, is only a miss.
#[cfg(unix)]
pub(super) async fn fetch(
    calls: &crate::cluster::calls::PeerTransport,
    directory: &crate::cluster::Directory,
    node: &str,
    demand: &str,
    max_bytes: usize,
    deadline: tokio::time::Instant,
) -> Option<Vec<u8>> {
    use futures_util::StreamExt;
    let peers: Vec<_> = directory
        .peers(crate::cluster::Purpose::MediaWorkers)
        .await
        .ok()?
        .reachable()
        .filter(|peer| peer.node_id != node)
        .filter_map(|peer| Some((peer.node_id.clone(), peer.http_base.clone()?)))
        .collect();
    let path = peer_path(demand);
    let requests = peers.into_iter().map(|(peer, base)| {
        let path = &path;
        async move {
            let response = calls
                .request(
                    &peer,
                    &base,
                    reqwest::Method::GET,
                    path,
                    Vec::new(),
                    deadline,
                    max_bytes + WITNESS,
                    crate::cluster::calls::PeerAuthMode::ExactRequest,
                )
                .await
                .ok()
                .filter(|response| response.status.is_success())?;
            let proof = accept(demand, &response.body)?;
            tracing::info!(
                peer,
                bytes = proof.len(),
                "soundtrack proof read from a peer"
            );
            Some(proof)
        }
    });
    let answers = crate::cluster::calls::race_holders(requests, deadline);
    futures_util::pin_mut!(answers);
    while let Some(answer) = answers.next().await {
        if answer.is_some() {
            return answer;
        }
    }
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_peer_answer_counts_only_whole_and_for_its_own_demand() {
        let (key, other) = ("a".repeat(64), "b".repeat(64));
        let proof = b"proof".to_vec();
        let body = [witness(&key, &proof).into_bytes(), proof.clone()].concat();
        assert_eq!(accept(&key, &body), Some(proof));
        assert_eq!(accept(&other, &body), None);
        assert_eq!(accept(&key, &body[..body.len() - 1]), None);
        assert_eq!(accept(&key, b"<!doctype html>"), None);
        assert_eq!(accept(&key, &[]), None);
    }

    #[test]
    fn the_peer_path_names_exactly_one_demand() {
        let key = "0a".repeat(32);
        assert_eq!(peer_route_key(&peer_path(&key)), Some(&*key));
        for path in [
            PEER_PATH_PREFIX.to_owned(),
            peer_path("abc"),
            peer_path(&"A".repeat(64)),
            format!("{}/extra", peer_path(&key)),
            peer_path(&format!("../{}", &key[3..])),
        ] {
            assert_eq!(peer_route_key(&path), None, "{path}");
        }
    }
}
