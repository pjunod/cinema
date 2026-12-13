#![cfg(test)]

use super::writer_pressure;
use std::time::Duration;

/// Drive the public segment handler, not only telemetry admission. A fresh
/// process contains fixture tasks and the real keyed sink registration;
/// neither the production registry nor another test's metrics are reset.
#[test]
fn hls_segment_delivery_stays_bounded_under_slow_and_failed_writer() {
    const CHILD: &str = "PLURX_C06_HANDLER_TEST_CHILD";
    const TEST: &str =
        "telemetry::tests::hls_segment_delivery_stays_bounded_under_slow_and_failed_writer";
    if std::env::var_os(CHILD).is_none() {
        struct OwnedChild(Option<std::process::Child>);
        impl Drop for OwnedChild {
            fn drop(&mut self) {
                if let Some(child) = self.0.as_mut() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
        let mut owned = OwnedChild(Some(
            std::process::Command::new(std::env::current_exe().expect("test executable"))
                .args(["--exact", TEST, "--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("isolated handler fixture"),
        ));
        let deadline = std::time::Instant::now() + Duration::from_secs(35);
        loop {
            let child = owned.0.as_mut().expect("owned child");
            if child.try_wait().expect("poll child").is_some() {
                let output = owned
                    .0
                    .take()
                    .expect("finished child")
                    .wait_with_output()
                    .expect("collect child");
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert!(
                    output.status.success(),
                    "fixture failed: {stdout}\n{stderr}"
                );
                assert!(
                    stdout.contains("C06 handler assertions completed"),
                    "exact fixture did not complete: {stdout}"
                );
                print!("{stdout}");
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "handler child exceeded 35s"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        return;
    }

    async fn samples(fixture: &crate::transcode::HlsDeliveryFixture, bytes: &[u8]) -> Vec<u128> {
        use axum::extract::{Path, State};
        let mut elapsed = Vec::with_capacity(8);
        for _ in 0..8 {
            let started = std::time::Instant::now();
            tokio::time::timeout(Duration::from_millis(500), async {
                let response = crate::http::hls::segment(
                    State(fixture.state.clone()),
                    Path(("c06-pressure".to_owned(), "seg00001.m4s".to_owned())),
                    axum::http::HeaderMap::new(),
                )
                .await
                .expect("actual segment handler");
                assert_eq!(response.status(), axum::http::StatusCode::OK);
                let body = axum::body::to_bytes(response.into_body(), bytes.len() + 1)
                    .await
                    .expect("fully drain actual body");
                assert_eq!(body.as_ref(), bytes);
            })
            .await
            .expect("delivery must not await the blocked writer");
            elapsed.push(started.elapsed().as_micros());
        }
        elapsed
    }

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(25), async {
                let dir = crate::test_tempdir().expect("fixture directory");
                let fixture = crate::transcode::HlsDeliveryFixture::publish_without_process(
                    dir.path(),
                    "c06-pressure",
                )
                .await;
                fixture.make_segment_window_servable().await;
                let bytes = vec![7_u8; 12 * 1024];
                tokio::fs::write(dir.path().join("seg00001.m4s"), &bytes)
                    .await
                    .expect("segment bytes");
                writer_pressure::exercise(&fixture.store, || samples(&fixture, &bytes)).await;
                println!("C06 handler assertions completed");
            })
            .await
            .expect("bounded complete handler scenario");
        });
}
