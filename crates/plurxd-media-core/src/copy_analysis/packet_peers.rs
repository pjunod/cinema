//! A finished packet proof, read from the cluster member that holds it.
//!
//! The demand key names the source object, track, clock and scanner and no
//! node, so members reading one shared file ask for the same key. A member
//! answers from its own cache only: it opens no source and starts no work.
#[cfg(unix)]
use sha2::{Digest, Sha256};
use std::path::Path;

pub const PEER_PATH_PREFIX: &str = "/internal/media/soundtrack-packets/";
/// The hex witness every body starts with.
#[cfg(unix)]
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

#[cfg(unix)]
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

/// Whether this node has a receipt for `demand`. Most askers get a "no", so it
/// is answered before anything large is read or admitted.
pub async fn holds(runtime: &Path, demand: &str) -> bool {
    #[cfg(unix)]
    {
        super::soundtrack_receipt::read(runtime, demand)
            .await
            .is_some_and(|result| result.starts_with("pkt1:"))
    }
    #[cfg(not(unix))]
    {
        let _ = (runtime, demand);
        false
    }
}

/// The proof in a member's answer, if it is whole and made for `demand`.
#[cfg(unix)]
pub(crate) fn accept<'a>(demand: &str, body: &'a [u8]) -> Option<&'a [u8]> {
    let (digest, proof) = body.split_at_checked(WITNESS)?;
    (witness(demand, proof).as_bytes() == digest).then_some(proof)
}

/// Ask the reachable media workers, quickest first and four at a time, and
/// take the first whole proof. Everything here, the roster included, ends at
/// `deadline`; a member without the proof, or without this route, is a miss.
#[cfg(unix)]
pub(super) async fn fetch<T: Send + 'static>(
    calls: &crate::cluster::calls::PeerTransport,
    directory: &crate::cluster::Directory,
    node: &str,
    demand: &str,
    max_bytes: usize,
    deadline: tokio::time::Instant,
    decode: fn(&[u8]) -> Option<T>,
) -> Option<T> {
    let asked = async {
        let mut peers: Vec<_> = directory
            .peers(crate::cluster::Purpose::MediaWorkers)
            .await
            .ok()?
            .reachable()
            .filter(|peer| peer.node_id != node)
            .filter_map(|peer| Some((peer.node_id.clone(), peer.http_base.clone()?)))
            .collect();
        peers.sort_by_cached_key(|(peer, base)| {
            calls.preference(peer, base, std::time::Duration::from_secs(8))
        });
        let path = &peer_path(demand);
        let send = |(peer, base): (String, String)| async move {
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
                .ok()?;
            response.status.is_success().then_some(response.body)
        };
        first_whole(demand, peers.into_iter().map(send), deadline, decode).await
    };
    let found = tokio::time::timeout_at(deadline, asked).await.ok()??;
    tracing::info!("soundtrack proof read from another node");
    Some(found)
}

/// The first answer that is whole and decodes. Verifying hashes megabytes, so
/// it stays off the threads that serve requests.
#[cfg(unix)]
async fn first_whole<T: Send + 'static>(
    demand: &str,
    requests: impl IntoIterator<Item = impl std::future::Future<Output = Option<Vec<u8>>>>,
    deadline: tokio::time::Instant,
    decode: fn(&[u8]) -> Option<T>,
) -> Option<T> {
    use futures_util::StreamExt;
    let answers = crate::cluster::calls::race_holders(requests, deadline);
    futures_util::pin_mut!(answers);
    while let Some(answer) = answers.next().await {
        let Some(body) = answer else { continue };
        let demand = demand.to_owned();
        let found = tokio::task::spawn_blocking(move || accept(&demand, &body).and_then(decode));
        if let Some(found) = found.await.ok().flatten() {
            return Some(found);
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
        assert_eq!(accept(&key, &body), Some(&*proof));
        assert_eq!(accept(&other, &body), None);
        assert_eq!(accept(&key, &body[..body.len() - 1]), None);
        assert_eq!(accept(&key, b"<!doctype html>"), None);
        assert_eq!(accept(&key, &[]), None);
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_whole_answer_wins_and_silence_ends_at_the_deadline() {
        type Answer = std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<u8>>>>>;
        let key = "a".repeat(64);
        let whole = [witness(&key, b"proof").into_bytes(), b"proof".to_vec()].concat();
        let ready = |body: Option<&[u8]>| -> Answer {
            Box::pin(std::future::ready(body.map(<[u8]>::to_vec)))
        };
        let silent = || -> Answer { Box::pin(std::future::pending()) };
        let started = tokio::time::Instant::now();
        let deadline = started + std::time::Duration::from_millis(500);
        let take = |bytes: &[u8]| Some(bytes.to_vec());
        // A refusal, a web page and a silent node do not hide the holder.
        let requests = [
            ready(None),
            ready(Some(b"<!doctype html>")),
            silent(),
            ready(Some(&whole)),
        ];
        assert_eq!(
            first_whole(&key, requests, deadline, take).await.as_deref(),
            Some(&b"proof"[..])
        );
        // Nobody has it: the answer is immediate.
        let requests = [ready(None), ready(None)];
        assert_eq!(first_whole(&key, requests, deadline, take).await, None);
        assert_eq!(tokio::time::Instant::now(), started);
        let requests = [ready(None), silent()];
        assert_eq!(first_whole(&key, requests, deadline, take).await, None);
        assert!(tokio::time::Instant::now() >= deadline);
        assert!(started.elapsed() < std::time::Duration::from_millis(600));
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
