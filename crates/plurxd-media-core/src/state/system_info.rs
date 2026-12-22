use plurx_core::transcode::EncoderCaps;
use serde::Serialize;
use std::sync::{Arc, OnceLock};

use crate::decode_facts::{DecodePlanFallbackReason, DecodeProbeIdentity};

/// One discovery result shared by diagnostics and the planner.
///
/// Discovery can finish after the node starts serving. The identity is part of
/// the rendition keys a session is issued and later recovered by, so work that
/// plans or keys a rendition takes it from [`Self::settled`]: "still
/// discovering" is never read as "missing", and the identity cannot change
/// underneath a retained source or cache key. Diagnostics read
/// [`Self::status`], which never waits.
#[derive(Clone, Debug, Default)]
pub struct DecodeProbeBinding(Option<Arc<DecodeProbeDiscovery>>);

#[derive(Debug, Default)]
struct DecodeProbeDiscovery {
    result: OnceLock<DecodeProbeResult>,
    settled: tokio::sync::Notify,
}

/// The discovering side. Dropping it without a result, as a panicked or
/// cancelled discovery does, settles the binding so that no waiter hangs.
#[derive(Debug)]
pub struct DecodeProbeDiscoverer(DecodeProbeBinding);

impl DecodeProbeDiscoverer {
    pub fn complete(self, result: Result<DecodeProbeIdentity, DecodePlanFallbackReason>) {
        self.0.settle(result);
    }
}

impl Drop for DecodeProbeDiscoverer {
    fn drop(&mut self) {
        // The first result wins, so this only reaches an abandoned discovery.
        self.0.settle(Err(DecodePlanFallbackReason::Cancelled));
    }
}

type DecodeProbeResult = Result<DecodeProbeIdentity, DecodePlanFallbackReason>;

#[derive(Serialize)]
pub struct DecodeProbeStatus {
    pub state: &'static str,
    pub reason: Option<&'static str>,
    pub build_digest: Option<String>,
}

impl DecodeProbeBinding {
    pub fn discovering() -> (Self, DecodeProbeDiscoverer) {
        let binding = Self(Some(Arc::default()));
        (binding.clone(), DecodeProbeDiscoverer(binding))
    }

    pub fn bound(identity: DecodeProbeIdentity) -> Self {
        let (binding, discoverer) = Self::discovering();
        discoverer.complete(Ok(identity));
        binding
    }

    fn settle(&self, result: DecodeProbeResult) {
        if let Some(discovery) = &self.0 {
            if discovery.result.set(result).is_ok() {
                discovery.settled.notify_waiters();
            }
        }
    }

    /// The identity if it is bound now. `None` can also mean that discovery is
    /// still running: planning and keying use [`Self::settled`].
    pub fn identity(&self) -> Option<&DecodeProbeIdentity> {
        self.0.as_ref()?.result.get()?.as_ref().ok()
    }

    /// The identity once discovery has finished; `None` only if this node has
    /// no identity for the rest of its life.
    pub async fn settled(&self) -> Option<&DecodeProbeIdentity> {
        let discovery = self.0.as_deref()?;
        // `notify_waiters` reaches this future from its creation on, so a
        // result set after the check below cannot be missed.
        let settled = discovery.settled.notified();
        if discovery.result.get().is_none() {
            settled.await;
        }
        self.identity()
    }

    pub fn status(&self) -> DecodeProbeStatus {
        let (state, reason, build_digest) =
            match self.0.as_deref().map(|discovery| discovery.result.get()) {
                Some(Some(Ok(identity))) => {
                    ("bound", None, Some(identity.build_digest().to_owned()))
                }
                Some(Some(Err(reason))) => ("missing", Some(reason.label()), None),
                Some(None) => ("missing", Some("discovering"), None),
                None => ("missing", Some("not_configured"), None),
            };
        DecodeProbeStatus {
            state,
            reason,
            build_digest,
        }
    }
}

impl Serialize for DecodeProbeBinding {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Fields {
            ffprobe_build_digest: Option<String>,
            decode_probe_identity: DecodeProbeStatus,
        }
        let status = self.status();
        Fields {
            ffprobe_build_digest: status.build_digest.clone(),
            decode_probe_identity: status,
        }
        .serialize(serializer)
    }
}

/// Settings key for a node's hardware-acceleration override.
pub fn node_hwaccel_key(node_id: &str) -> String {
    format!("node.{node_id}.transcode.hwaccel")
}

/// Encoders as their labels, for the settings page.
fn encoder_labels<S: serde::Serializer>(
    encoders: &[plurx_core::transcode::Encoder],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(encoders.iter().map(|encoder| encoder.label()))
}

/// Environment facts collected once at startup, shown on the settings page.
/// Everything here is admin-facing diagnostics — paths, tool versions,
/// detected hardware — not runtime state.
#[derive(Clone, Debug, Default, Serialize)]
pub struct SystemInfo {
    pub data_dir: String,
    pub ffmpeg: String,
    pub ffprobe: String,
    /// First line of `ffmpeg -version`, if ffmpeg ran at all.
    pub ffmpeg_version: Option<String>,
    #[serde(flatten)]
    pub decode_probe_identity: DecodeProbeBinding,
    /// Backend preference applied at startup, including any node override.
    pub hwaccel_pref: String,
    /// Node-specific choice applied at startup with the matching tone-map probe.
    #[serde(skip)]
    pub hwaccel_override: Option<String>,
    pub encoders: EncoderCaps,
    #[serde(skip)]
    pub transcoder_optimization: Option<crate::transcoder_optimization::Report>,
    /// Portable video decoders reported by this exact ffmpeg at boot.
    pub decoders: Vec<String>,
    /// Which decoder that ffmpeg was measured to select for each of them.
    pub measured_decoders: plurx_core::transcode::decoder_inventory::MeasuredDecoders,
    /// Human label of the encoder the transcoder will actually pick.
    pub encoder_selected: String,
    /// What the tone-map probe found at boot: the graph this node uses, and
    /// what each rejected candidate failed on.
    ///
    /// Here rather than in a field of its own because it is the same kind of
    /// fact as the encoder list — something measured about this machine at
    /// startup and true for the process's life. Worth surfacing rather than
    /// leaving in the log, because falling back to the CPU chain is *silent*:
    /// everything plays, 4K just stays slow. "This box has no GPU tone-map"
    /// and "the driver refused the graph" are the difference between shrugging
    /// and installing a package.
    pub tone_map: crate::pipeprobe::PipelineReport,
    /// Input-pacing flags proved against this exact ffmpeg binary at boot.
    pub pacing: crate::ffmpeg::PacingCaps,
    /// Whether this ffmpeg can strip a Dolby Vision configuration
    /// (`dovi_rpu`, 7.1+) — probed at boot, not inferred from the version
    /// line. It decides a *verdict*, not just a filter argument: without it a
    /// DV source has to be re-encoded for any browser that cannot decode DV,
    /// instead of remuxed to its HDR10 base. Surfaced because the symptom
    /// (a 4K film quietly playing at the Auto rung in Chrome and perfectly in
    /// Safari) is otherwise unattributable from outside the machine.
    pub dovi_rpu: bool,
    /// Whether this exact ffmpeg can run the software-decode → tonemapx
    /// Dolby Vision reshape → software-encode graph.
    pub dovi_reshape: bool,
    /// The hardware encoders boot proved that reshape graph with, by label.
    /// Every detected hardware encoder is probed once at boot, so a Profile 5
    /// session never starts a capability probe of its own.
    #[serde(serialize_with = "encoder_labels")]
    pub dovi_reshape_hardware: Vec<plurx_core::transcode::Encoder>,
    /// Whether this exact ffmpeg can run the HDR10 rung: the same software
    /// decode into `tonemapx`'s HDR *passthrough* mode at 10 bit, into
    /// libx265 Main10. Separate from `dovi_reshape` because it is a separate
    /// probe of a separate graph — the SDR one proves nothing about a PQ
    /// output, where an 8-bit format aborts the process outright.
    pub dovi_passthrough: bool,
    /// Whether this node proved the P010 upload → QSV Main10 half of the
    /// Dolby Vision HDR10 route. Kept separate so a working software rung
    /// never implies a working GPU driver.
    pub dovi_passthrough_qsv: bool,
    /// Whether this exact ffmpeg can re-encode an ordinary HDR source without
    /// tone-mapping it — a 10-bit scale straight into HEVC Main10 PQ. The
    /// route for HDR10, HDR10+ and a stripped Dolby Vision base layer, which
    /// is nearly every HDR title; separate from `dovi_passthrough` because it
    /// touches no RPU and needs no Dolby-aware filter.
    pub hdr10_passthrough: bool,
    /// Whether this node proved the QSV half of that route — P010 upload into
    /// `hevc_qsv` Main10. Separate from `dovi_passthrough_qsv`, which is
    /// gated behind a Dolby Vision filter this route does not use.
    pub hdr10_passthrough_qsv: bool,
    /// Independent plain-HDR10 P010/Main10 VAAPI graph proof (1080p).
    pub hdr10_passthrough_vaapi: bool,
    /// Whether this build converts Dolby Vision Profile 7 to Profile 8.1 on
    /// the way through a copy (PLAYBACK-CAPS-V2-PLAN §4.8).
    ///
    /// Not a probe: the conversion is plurx's own code, so the answer is
    /// "this binary has it" — which is always true — narrowed by the
    /// `playback.dv_convert` setting an operator can turn off. It sits with
    /// the probes because a client asking why a title played as HDR10 rather
    /// than Dolby Vision needs all four answers in one place.
    pub dolby_vision_convert: bool,
    /// Pinned on-disk conversion tools measured at boot. Queue admission uses
    /// this exact record, so a missing binary is named before any media work
    /// starts instead of after a 60–80 GB extraction.
    pub dv_disk: crate::dv_disk::DvDiskCapabilities,
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn decode_probe_binding_publishes_late_identity_and_failure_reason() {
        let (missing, discoverer) = DecodeProbeBinding::discovering();
        discoverer.complete(Err(DecodePlanFallbackReason::Deadline));
        assert!(missing.settled().await.is_none());
        assert_eq!(missing.status().reason, Some("deadline"));

        let (slot, discoverer) = DecodeProbeBinding::discovering();
        let system = SystemInfo {
            decode_probe_identity: slot.clone(),
            ..SystemInfo::default()
        };
        let pending = serde_json::to_value(&system).expect("serialize system information");
        assert_eq!(pending["decode_probe_identity"]["state"], "missing");
        assert_eq!(pending["decode_probe_identity"]["reason"], "discovering");
        assert!(pending["ffprobe_build_digest"].is_null());

        let temp = crate::test_tempdir().expect("test directory");
        let executable = temp.path().join("ffprobe");
        crate::write_test_executable(
            &executable,
            "#!/bin/sh\nprintf 'ffprobe version fixture\\n'\n",
            0o755,
        );
        let identity = DecodeProbeIdentity::discover_fixture(executable.to_str().expect("path"))
            .await
            .expect("fixture identity");
        let digest = identity.build_digest().to_owned();
        let waiting = tokio::spawn({
            let binding = slot.clone();
            async move {
                binding
                    .settled()
                    .await
                    .map(|identity| identity.build_digest().to_owned())
            }
        });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished(), "discovering is not missing");
        discoverer.complete(Ok(identity));
        assert_eq!(
            waiting.await.expect("planning waiter").as_deref(),
            Some(digest.as_str())
        );

        let planner_binding = system
            .decode_probe_identity
            .identity()
            .expect("late binding");
        assert_eq!(planner_binding.build_digest(), digest);
        let ready = serde_json::to_value(&system).expect("serialize system information");
        assert_eq!(ready["decode_probe_identity"]["state"], "bound");
        assert_eq!(ready["ffprobe_build_digest"], digest);
    }

    #[tokio::test]
    async fn an_abandoned_discovery_releases_its_waiters() {
        assert!(DecodeProbeBinding::default().settled().await.is_none());

        let (binding, discoverer) = DecodeProbeBinding::discovering();
        let discovery = tokio::spawn(async move {
            let _discoverer = discoverer;
            tokio::task::yield_now().await;
            panic!("discovery failed");
        });
        let settled = tokio::time::timeout(std::time::Duration::from_secs(5), binding.settled())
            .await
            .expect("a panicked discovery settles its binding");
        assert!(settled.is_none());
        assert!(discovery.await.expect_err("panicked").is_panic());
        assert_eq!(binding.status().reason, Some("cancelled"));
    }
}
