//! Tone-map census identity, serialized results and live status.

use std::path::Path;

use plurx_core::transcode::Encoder;
use serde::{Deserialize, Serialize};

use super::signal::Distance;

/// What makes two census results comparable. A result is only ever shown for
/// the key the node has now; a new ffmpeg, a different encoder family or a
/// different GPU starts from no result rather than showing a stale one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CensusKey {
    /// First line of `ffmpeg -version`.
    pub ffmpeg_version: String,
    /// [`Encoder::family_name`] of the encoder the census paired graphs with.
    pub encoder_family: String,
    /// The hardware device the graphs ran on, with its PCI ids when readable.
    pub gpu_device: String,
}

impl CensusKey {
    pub fn for_node(ffmpeg_version: &str, encoder: Encoder) -> CensusKey {
        CensusKey {
            ffmpeg_version: ffmpeg_version.to_owned(),
            encoder_family: encoder.family_name().to_owned(),
            gpu_device: gpu_device(encoder),
        }
    }

    /// The directory name results for this key live in: a digest, because
    /// the version line is free text and must not become a path.
    pub fn slug(&self) -> String {
        use sha2::Digest;
        let canonical = serde_json::to_vec(self).expect("a key serialises");
        hex::encode(&sha2::Sha256::digest(canonical)[..8])
    }
}

/// The device the graphs for `encoder` run on. VA-API and QSV open the DRM
/// render node; its PCI vendor and device ids, when sysfs offers them, are
/// what tells one GPU from another behind the same path.
fn gpu_device(encoder: Encoder) -> String {
    match encoder {
        Encoder::Vaapi | Encoder::Qsv => {
            let node = plurx_core::transcode::vaapi_device();
            let ids = Path::new(&node)
                .file_name()
                .map(|name| Path::new("/sys/class/drm").join(name).join("device"))
                .and_then(|dir| {
                    let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok();
                    Some(format!(
                        "{}:{}",
                        read("vendor")?.trim().trim_start_matches("0x"),
                        read("device")?.trim().trim_start_matches("0x")
                    ))
                });
            match ids {
                Some(ids) => format!("{node} ({ids})"),
                None => node,
            }
        }
        Encoder::Nvenc => "cuda".to_owned(),
        Encoder::VideoToolbox => "videotoolbox".to_owned(),
        Encoder::Software => "none".to_owned(),
    }
}

/// One signal version as encoded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalInfo {
    pub name: String,
    pub max_cll: u32,
    pub max_fall: u32,
}

/// The CPU chain on one signal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaselineResult {
    pub signal: String,
    /// 8-bit luma of the brightest grid block.
    pub brightest_block_luma: f64,
    /// The CPU chain against itself across two runs: the noise floor every
    /// candidate's distance should be read against. Zero means deterministic.
    pub noise_floor: f64,
    pub still: Option<String>,
}

/// One candidate graph on one signal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateSignal {
    pub signal: String,
    /// Whether the graph produced a measurable frame at all.
    pub started: bool,
    /// Why not, when it did not (ffmpeg's own diagnostics, bounded).
    pub reason: Option<String>,
    /// Distance from the CPU chain on the same signal, per channel (Y, U, V).
    pub distance: Option<Distance>,
    pub brightest_block_luma: Option<f64>,
    pub still: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateResult {
    pub pipeline: String,
    pub label: String,
    /// Whether the boot probe selected this graph on this node.
    pub selected: bool,
    pub signals: Vec<CandidateSignal>,
}

/// A finished census, as stored and as served.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CensusResult {
    pub key: CensusKey,
    /// Unix milliseconds.
    pub finished_at: i64,
    /// The graph the boot probe selected, for context.
    pub selected: String,
    pub width: usize,
    pub height: usize,
    /// `[columns, rows]` of the measurement grid.
    pub grid: [usize; 2],
    pub signals: Vec<SignalInfo>,
    pub baseline: Vec<BaselineResult>,
    /// True when the CPU chain reproduced itself exactly on every signal. The
    /// bar for "visibly different" is then a margin chosen from the stills,
    /// not a derived number.
    pub noise_floor_zero: bool,
    pub candidates: Vec<CandidateResult>,
}

impl CensusResult {
    /// Every still this result names, so the still route can refuse any other
    /// file name without touching the filesystem.
    pub fn stills(&self) -> impl Iterator<Item = &str> {
        self.baseline
            .iter()
            .filter_map(|b| b.still.as_deref())
            .chain(
                self.candidates
                    .iter()
                    .flat_map(|c| c.signals.iter().filter_map(|s| s.still.as_deref())),
            )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CensusState {
    #[default]
    Idle,
    /// Asked for, waiting for a background permit: a viewer holds or wants
    /// the hardware, or the slots are full.
    Queued,
    Running,
    Finished,
    /// A live start wanted the hardware; the census killed its child and
    /// gave the slot back. Not a failure.
    Yielded,
    Stopped,
    Failed,
}

impl CensusState {
    pub fn active(self) -> bool {
        matches!(self, CensusState::Queued | CensusState::Running)
    }
}

/// What the census is doing now.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct CensusStatus {
    pub state: CensusState,
    /// The step in progress, in words ("vpp_qsv · maxcll-4000").
    pub step: Option<String>,
    /// The candidate graph in progress, when the step is one.
    pub candidate: Option<String>,
    /// Why it failed or stopped.
    pub reason: Option<String>,
    /// Unix milliseconds of the last state change.
    pub since: i64,
}

/// `tone_map.census` in `GET /api/v1/system`.
#[derive(Debug, Clone, Serialize)]
pub struct CensusView {
    #[serde(flatten)]
    pub status: CensusStatus,
    /// The key a result would be stored under on this node now.
    pub key: CensusKey,
    /// The stored result for that key, if a census has finished for it.
    pub result: Option<CensusResult>,
    /// The node that answered. The System row shows one node; behind a
    /// balanced ingress a poll or a Stop can reach another, and the row must
    /// not paint that node's census as this one's.
    pub node_id: String,
}
