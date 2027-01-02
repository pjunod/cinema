//! Receiver-local observations of the authenticated Source hop. No sample
//! enters the store or confers authority to read an import.
use crate::sharing::decision_wire::LinkRate;
use plurxd_app::sharing_client::BodyReceipt;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;
use uuid::Uuid;

const WINDOW: usize = 5;
// Below a few full transport buffers, an init, caption or audio fragment
// mostly times copying from the kernel. A sub-5ms burst has similar bias.
const MIN_BYTES: u64 = 256 * 1024;
const MIN_SPAN: Duration = Duration::from_millis(5);
const MAX_IMPORTS: usize = 1024;
const MAX_AGE: Duration = Duration::from_secs(10 * 60);

#[derive(Default, Clone)]
pub(crate) struct Links(Arc<Mutex<HashMap<Uuid, VecDeque<Sample>>>>);

struct Sample {
    kbps: u32,
    at: Instant,
}

#[derive(Default, serde::Serialize, Debug, PartialEq)]
pub(crate) struct Estimate {
    down_kbps: Option<u32>,
    age_ms: Option<u64>,
    samples: u32,
}

impl Links {
    pub(crate) fn observer(
        &self,
        import: Uuid,
    ) -> impl FnOnce(BodyReceipt) + Send + Sync + 'static {
        let links = self.clone();
        move |receipt| links.record(import, receipt)
    }

    fn record(&self, import: Uuid, receipt: BodyReceipt) {
        // A one-frame response has no measurable interval. Never divide by
        // request latency: it includes the Source waiting for publication.
        let elapsed = receipt
            .last_byte_at
            .saturating_duration_since(receipt.first_byte_at);
        if !receipt.complete || receipt.bytes < MIN_BYTES || elapsed < MIN_SPAN {
            return;
        }
        let kbps = (u128::from(receipt.bytes) * 8_000_000 / elapsed.as_nanos())
            .clamp(1, u32::MAX.into()) as u32;
        let mut imports = self.0.lock().expect("sharing link observations");
        if imports.len() >= MAX_IMPORTS && !imports.contains_key(&import) {
            if let Some(oldest) = imports
                .iter()
                .min_by_key(|(_, samples)| samples.back().map(|s| s.at))
                .map(|(&id, _)| id)
            {
                imports.remove(&oldest);
            }
        }
        let samples = imports.entry(import).or_default();
        let at = receipt.last_byte_at;
        let index = samples.partition_point(|s| s.at <= at);
        samples.insert(index, Sample { kbps, at });
        if samples.len() > WINDOW {
            samples.pop_front();
        }
    }

    pub(crate) fn estimate(&self, import: Uuid) -> Estimate {
        let imports = self.0.lock().expect("sharing link observations");
        let Some(samples) = imports.get(&import) else {
            return Estimate::default();
        };
        let now = Instant::now();
        let mut rates = samples
            .iter()
            .filter(|s| now.saturating_duration_since(s.at) <= MAX_AGE)
            .map(|s| s.kbps)
            .collect::<Vec<_>>();
        if rates.is_empty() {
            return Estimate::default();
        }
        // A lower median tolerates a buffered burst or a single stalled reader.
        rates.sort_unstable();
        Estimate {
            down_kbps: Some(rates[(rates.len() - 1) / 2]),
            age_ms: samples
                .back()
                .map(|s| now.saturating_duration_since(s.at).as_millis() as u64),
            samples: rates.len() as u32,
        }
    }
}

impl Estimate {
    pub(crate) fn bottleneck(self, client: Option<LinkRate>) -> Option<LinkRate> {
        match (self.down_kbps, self.age_ms, client) {
            (Some(down_kbps), Some(_), Some(prior)) if prior.down_kbps < down_kbps => Some(prior),
            (Some(down_kbps), Some(age_ms), _) => Some(LinkRate { down_kbps, age_ms }),
            (_, _, prior) => prior,
        }
    }
}

pub(crate) fn start_body(
    canonical: &str,
    supported: bool,
    rate: Option<LinkRate>,
) -> Result<std::borrow::Cow<'_, str>, crate::sharing_client::PeerError> {
    use crate::sharing_client::PeerError;
    let Some(rate) = rate.filter(|_| supported) else {
        return Ok(std::borrow::Cow::Borrowed(canonical));
    };
    // The local wrapper has already passed the canonical Start decoder.
    let mut wrapper: serde_json::Value =
        serde_json::from_str(canonical).map_err(|_| PeerError::InvalidResponse)?;
    wrapper["link"] = serde_json::json!(rate);
    serde_json::to_string(&wrapper)
        .map(std::borrow::Cow::Owned)
        .map_err(|_| PeerError::InvalidResponse)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body, Bytes};
    use plurxd_app::sharing_client::{observed_relay, BodyBounds};

    #[test]
    fn sharing_link_start_legacy_bytes_and_negotiated_wrapper() {
        let original = serde_json::json!({
            "reference":{"file_id":"9007199254740993"},
            "session":{"request_id":Uuid::new_v4(),"start_seconds":1.25}
        });
        let canonical = original.to_string();
        let fixture = crate::sharing_protocol_fixture::fixture();
        for row in crate::sharing_protocol_fixture::rows(&fixture["link_rate_v1"], "T10") {
            let supported = row["features"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == plurxd_app::sharing_client::LINK_RATE_FEATURE);
            let rate: Option<LinkRate> = serde_json::from_value(row["estimate"].clone()).unwrap();
            assert_eq!(supported, row["affirm"]);
            let body = start_body(&canonical, supported, rate).unwrap();
            if row["link"].is_null() {
                assert_eq!(body, canonical);
            } else {
                let mut expected = original.clone();
                expected["link"] = row["link"].clone();
                assert_eq!(body, expected.to_string());
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn sharing_link_shaped_segments_exclude_production_and_isolate_imports() {
        let links = Links::default();
        let import = Uuid::new_v4();
        assert_eq!(
            serde_json::to_value(links.estimate(import)).unwrap(),
            serde_json::json!({"down_kbps":null,"age_ms":null,"samples":0})
        );
        for (index, wait) in [0, 5, 22].into_iter().enumerate() {
            // 100 chunks of 10 KB, one every 10 ms = 8,000 decimal kbps.
            let stream = futures_util::stream::unfold(0, move |frame| async move {
                if frame == 100 {
                    return None;
                }
                if frame == 0 {
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
                Some((
                    Ok::<_, std::io::Error>(Bytes::from_static(&[0; 10000])),
                    frame + 1,
                ))
            });
            let body = observed_relay(
                Body::from_stream(stream),
                BodyBounds {
                    head_deadline: Instant::now() + Duration::from_secs(30),
                    idle: Duration::from_secs(30),
                },
                1_000_000,
                Some(Box::new(links.observer(import))),
            );
            assert_eq!(to_bytes(body, 1_000_000).await.unwrap().len(), 1_000_000);
            let estimate = links.estimate(import);
            assert_eq!(estimate.samples, index as u32 + 1);
            assert!(
                estimate.down_kbps.unwrap().abs_diff(8000) <= 1600,
                "{estimate:?}"
            );
        }
        assert_eq!(links.estimate(Uuid::new_v4()), Estimate::default());
        tokio::time::advance(Duration::from_millis(123)).await;
        assert_eq!(links.estimate(import).age_ms, Some(123));
        tokio::time::advance(MAX_AGE).await;
        assert_eq!(links.estimate(import), Estimate::default());
    }

    #[test]
    fn sharing_link_falls_back_to_each_single_observed_hop() {
        let rate = LinkRate {
            down_kbps: 6000,
            age_ms: 42,
        };
        assert_eq!(Estimate::default().bottleneck(Some(rate)), Some(rate));
        let observation = Estimate {
            down_kbps: Some(rate.down_kbps),
            age_ms: Some(rate.age_ms),
            samples: 1,
        };
        assert_eq!(observation.bottleneck(None), Some(rate));
    }

    #[tokio::test(start_paused = true)]
    async fn sharing_link_filters_incomplete_and_unmeasurable_bodies_and_rolls_over() {
        let links = Links::default();
        let import = Uuid::new_v4();
        let now = Instant::now();
        let receipt = BodyReceipt {
            bytes: 1_000_000,
            first_byte_at: now - Duration::from_secs(1),
            last_byte_at: now,
            complete: true,
        };
        links.record(
            import,
            BodyReceipt {
                complete: false,
                ..receipt
            },
        );
        links.record(
            import,
            BodyReceipt {
                first_byte_at: now,
                ..receipt
            },
        );
        links.record(
            import,
            BodyReceipt {
                bytes: 0,
                ..receipt
            },
        );
        assert_eq!(links.estimate(import), Estimate::default());
        for bytes in [1, 100_000, MIN_BYTES - 1] {
            links.record(import, BodyReceipt { bytes, ..receipt });
        }
        links.record(
            import,
            BodyReceipt {
                first_byte_at: now - Duration::from_millis(1),
                ..receipt
            },
        );
        assert_eq!(links.estimate(import), Estimate::default());
        for bytes in [
            300_000,
            400_000,
            600_000,
            1_000_000,
            1_000_000,
            1_000_000,
            u64::MAX,
            400_000,
        ] {
            links.record(import, BodyReceipt { bytes, ..receipt });
        }
        let estimate = links.estimate(import);
        assert_eq!(estimate.samples, WINDOW as u32);
        assert_eq!(estimate.down_kbps, Some(8000));
        assert_eq!(
            estimate
                .bottleneck(Some(LinkRate {
                    down_kbps: 5000,
                    age_ms: 40
                }))
                .unwrap()
                .down_kbps,
            5000
        );
        assert_eq!(
            links
                .estimate(import)
                .bottleneck(Some(LinkRate {
                    down_kbps: 9000,
                    age_ms: 10
                }))
                .unwrap()
                .down_kbps,
            8000
        );
        assert!(Estimate::default().bottleneck(None).is_none());
    }
}
