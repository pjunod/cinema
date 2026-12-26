//! What this node has proved about its speech engines, and so which one an
//! attempt runs on.
use super::{artifacts, artifacts::CatalogModel};
use plurx_core::{
    error::StoreError,
    fs_secure::FileIdentity,
    store::background_jobs_transcription::{SubtitleEngineReceipt, SubtitleModelReceipt},
};
use plurxd_media::subtitle_models::{current_receipt, Engine, EngineIdentity, Engines};

/// The node's stored proofs: the model receipts, which the portable CPU
/// engine publishes, and one row per engine that passed.
#[derive(Default)]
pub(crate) struct Proofs {
    /// Every receipt that proves an engine, the model receipts first.
    pub receipts: Vec<SubtitleModelReceipt>,
    pub engines: Vec<SubtitleEngineReceipt>,
}

impl Proofs {
    pub async fn load(
        store: &dyn plurx_core::store::Store,
        node_id: &str,
    ) -> Result<Self, StoreError> {
        let receipts = store.subtitle_model_receipts(node_id).await?;
        let engines = store.subtitle_engine_receipts(node_id).await?;
        Ok(Self::new(receipts, engines))
    }

    pub fn new(
        mut receipts: Vec<SubtitleModelReceipt>,
        engines: Vec<SubtitleEngineReceipt>,
    ) -> Self {
        receipts.extend(engines.iter().map(|engine| engine.receipt.clone()));
        Self { receipts, engines }
    }

    /// Whether this node may run `spec` on `engine` now: a receipt of this
    /// boot proves it and no attempt on it has failed since.
    pub fn usable(
        &self,
        translation: &crate::subtitle_translation::Runtime,
        worker: crate::subtitle_translation::WorkerBoot<'_>,
        spec: &CatalogModel,
        engine: &Engine,
        model: FileIdentity,
    ) -> bool {
        !translation.accelerator_failed(&engine.binary_sha256, &spec.id)
            && current_receipt(
                &self.receipts,
                worker.node_id,
                worker.boot_id,
                spec,
                &EngineIdentity::of(engine),
                model,
            )
            .is_some()
    }

    /// What this kind of work costs on `engine`, as measured when it last
    /// proved `spec` here.
    fn cost(
        &self,
        worker: crate::subtitle_translation::WorkerBoot<'_>,
        spec: &CatalogModel,
        engine: &Engine,
        model: FileIdentity,
        work: Work,
    ) -> Option<u64> {
        let identity = EngineIdentity::of(engine);
        self.engines
            .iter()
            .find(|row| {
                current_receipt(
                    std::slice::from_ref(&row.receipt),
                    worker.node_id,
                    worker.boot_id,
                    spec,
                    &identity,
                    model,
                )
                .is_some()
            })
            .and_then(|row| work.cost(row.window_ms, row.compute_ms))
    }

    /// The engine `work` on `spec` runs on: the GPU engine only when it is
    /// usable and measured faster than the CPU engine at that kind of work
    /// for this model on this node. The caller still checks that the choice
    /// is usable.
    pub fn choose<'e>(
        &self,
        translation: &crate::subtitle_translation::Runtime,
        worker: crate::subtitle_translation::WorkerBoot<'_>,
        spec: &CatalogModel,
        engines: &'e Engines,
        model: FileIdentity,
        work: Work,
    ) -> &'e Engine {
        match &engines.accelerated {
            Some(engine)
                if engine.device != artifacts::RecognizerDevice::Cpu
                    && self.usable(translation, worker, spec, engine, model)
                    && gpu_measured_faster(
                        self.cost(worker, spec, &engines.cpu, model, work),
                        self.cost(worker, spec, engine, model, work),
                    ) =>
            {
                engine
            }
            _ => &engines.cpu,
        }
    }
}

/// The two ways speech work runs the recognizer, which cost differently.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Work {
    /// One process per window (translation ranges, live windows, language
    /// detection): the whole cold run is paid every time.
    Window,
    /// One process over a whole track (generation): start-up is paid once,
    /// so compute time decides.
    Track,
}

impl Work {
    pub fn cost(self, window_ms: Option<u64>, compute_ms: Option<u64>) -> Option<u64> {
        match self {
            Self::Window => window_ms,
            Self::Track => compute_ms,
        }
    }
}

/// A tie, or a missing measurement on either side, is the CPU engine's.
pub(crate) fn gpu_measured_faster(cpu_ms: Option<u64>, gpu_ms: Option<u64>) -> bool {
    matches!((cpu_ms, gpu_ms), (Some(cpu), Some(gpu)) if gpu < cpu)
}

/// A GPU engine runs only holding one of the node's hardware sessions; with
/// none free, this attempt runs on the CPU engine instead of waiting.
pub(crate) async fn admitted<'e>(
    capacity: &dyn crate::fragment_admission::SubtitleCapacity,
    admission: &crate::fragment_admission::FragmentAdmission,
    engines: &'e Engines,
    chosen: &'e Engine,
) -> &'e Engine {
    if chosen.device != artifacts::RecognizerDevice::Cpu
        && capacity.claim_speech_gpu(admission).await.is_err()
    {
        &engines.cpu
    } else {
        chosen
    }
}

/// What a proof's recognizer child cost, in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Timing {
    /// The child's whole wall time, from spawn to exit.
    pub window_ms: Option<u64>,
    /// whisper.cpp's `total time` less its `load time`. The rest of the wall
    /// time is start-up: process start and model load.
    pub compute_ms: Option<u64>,
}

tokio::task_local! {
    static RECOGNIZER_RUN: std::cell::Cell<Timing>;
}

/// Run a proof and report what the recognizer child it spawned cost.
pub(crate) async fn timed<T>(proof: impl std::future::Future<Output = T>) -> (T, Timing) {
    RECOGNIZER_RUN
        .scope(std::cell::Cell::default(), async {
            let output = proof.await;
            (output, RECOGNIZER_RUN.with(std::cell::Cell::get))
        })
        .await
}

/// The arguments a run adds when only its captions are wanted. A timed run
/// is measured by whisper.cpp's timing lines, which those arguments silence,
/// so it adds none, on every engine alike.
pub(crate) fn quiet_arguments(device: artifacts::RecognizerDevice) -> &'static [&'static str] {
    if RECOGNIZER_RUN.try_with(|_| ()).is_ok() {
        &[]
    } else {
        device.quiet_arguments()
    }
}

/// A recognizer that prints a captured run's diagnostics unless it was told to
/// be quiet, as whisper.cpp does, and writes `vtt` where it was told to.
#[cfg(all(test, unix))]
pub(crate) fn capture_recognizer(capture: &str, vtt: &str) -> String {
    let captures = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/subtitle-engine"
    );
    format!("#!/bin/sh\nset -eu\nout=\nquiet=\nwhile [ $# -gt 0 ]; do\n case \"$1\" in\n  --output-file) out=$2; shift 2;;\n  --no-prints) quiet=1; shift;;\n  *) shift;;\n esac\ndone\nif [ -z \"$quiet\" ]; then /bin/cat '{captures}/{capture}.stderr' >&2; fi\nif [ \"$out\" = - ]; then printf '%s' '{vtt}'; elif [ -n \"$out\" ]; then printf '%s' '{vtt}' > \"$out.vtt\"; fi\n")
}

/// One cold recognizer child, for [`timed`]: its wall time and its
/// diagnostics. A proof spawns one.
pub(crate) fn record_recognizer_run(wall: std::time::Duration, stderr: &[u8]) {
    let _ = RECOGNIZER_RUN.try_with(|run| {
        run.set(Timing {
            window_ms: Some(u64::try_from(wall.as_millis()).unwrap_or(u64::MAX).max(1)),
            compute_ms: whisper_compute_ms(stderr),
        });
    });
}

/// `whisper_print_timings` reports `load time` and `total time`, the total
/// counted from before the load.
fn whisper_compute_ms(stderr: &[u8]) -> Option<u64> {
    let text = String::from_utf8_lossy(stderr);
    let reported = |name: &str| {
        text.lines().find_map(|line| {
            line.trim()
                .strip_prefix("whisper_print_timings:")?
                .trim_start()
                .strip_prefix(name)?
                .trim_start()
                .strip_prefix('=')?
                .trim()
                .strip_suffix("ms")?
                .trim()
                .parse::<f64>()
                .ok()
        })
    };
    let compute = reported("total time")? - reported("load time")?;
    (compute.is_finite() && compute > 0.0).then(|| (compute.ceil() as u64).max(1))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::subtitle_models::catalog;

    // Byte-exact stderr of `small` runs on 2026-12-22 (i7-8850H, UHD 630,
    // repository image built from 76dcf85ae4).
    const WARM_VULKAN: &[u8] =
        include_bytes!("../../../../tests/fixtures/subtitle-engine/vulkan-uhd630-warm-30s.stderr");
    const CPU_AVX2: &[u8] =
        include_bytes!("../../../../tests/fixtures/subtitle-engine/cpu-avx2.stderr");

    fn engine(device: artifacts::RecognizerDevice, sha: &str) -> Engine {
        let file = || std::fs::File::open("/dev/null").expect("handle");
        let identity = plurx_core::fs_secure::local_file_identity(&file()).expect("identity");
        Engine {
            device,
            handle: file(),
            path: "/dev/null".into(),
            binary_sha256: sha.into(),
            adapter_contract: "contract".into(),
            platform: "test".into(),
            identity,
            self_test_handle: file(),
            self_test_identity: identity,
            self_test_sha256: "fixture".into(),
        }
    }

    #[test]
    fn the_gpu_engine_runs_only_when_it_measured_faster() {
        use artifacts::RecognizerDevice::{Cpu, Vulkan};
        let engines = Engines {
            cpu: engine(Cpu, "cpu"),
            accelerated: Some(engine(Vulkan, "gpu")),
            accelerated_unavailable: None,
        };
        let spec = &catalog().models[0];
        let model = engines.cpu.identity;
        let worker = crate::subtitle_translation::WorkerBoot {
            node_id: "node",
            boot_id: "boot",
        };
        let row = |engine: &Engine, (window_ms, compute_ms)| SubtitleEngineReceipt {
            receipt: SubtitleModelReceipt {
                node_id: "node".into(),
                boot_id: "boot".into(),
                model_id: spec.id.clone(),
                model_sha256: spec.sha256.clone(),
                adapter_contract: engine.adapter_contract.clone(),
                engine_sha256: engine.binary_sha256.clone(),
                model_file_identity: plurxd_media::subtitle_models::identity_key(model),
                engine_file_identity: plurxd_media::subtitle_models::identity_key(engine.identity),
                job_id: "job".into(),
                fence: 1,
                verified_at_ms: 1,
            },
            window_ms,
            compute_ms,
        };
        let translation = crate::subtitle_translation::Runtime::new();
        let chosen = |cpu, gpu, work| {
            let accelerated = engines.accelerated.as_ref().expect("packaged");
            Proofs::new(
                Vec::new(),
                vec![row(&engines.cpu, cpu), row(accelerated, gpu)],
            )
            .choose(&translation, worker, spec, &engines, model, work)
            .device
        };
        for work in [Work::Window, Work::Track] {
            let at = |ms| (ms, ms);
            assert_eq!(chosen(at(Some(900)), at(Some(300)), work), Vulkan);
            for (cpu_ms, gpu_ms) in [
                (Some(900), Some(900)),
                (Some(900), Some(901)),
                (None, Some(300)),
                (Some(900), None),
                (None, None),
            ] {
                assert_eq!(
                    chosen(at(cpu_ms), at(gpu_ms), work),
                    Cpu,
                    "{cpu_ms:?} {gpu_ms:?}"
                );
            }
        }
        // A GPU that starts slowly and computes quickly loses a window and
        // wins a whole track.
        let (cpu, gpu) = ((Some(900), Some(700)), (Some(1500), Some(200)));
        assert_eq!(chosen(cpu, gpu, Work::Window), Cpu);
        assert_eq!(chosen(cpu, gpu, Work::Track), Vulkan);
        translation.record_accelerator_failure("gpu", &spec.id);
        assert_eq!(chosen(cpu, gpu, Work::Track), Cpu);
    }

    #[tokio::test]
    async fn a_verification_proves_the_cpu_once_and_times_only_behind_a_gpu_proof() {
        use super::super::{run_verification, verification_rows, VerifyPart};
        use artifacts::RecognizerDevice::{Cpu, Vulkan};
        let engines = Engines {
            cpu: engine(Cpu, "cpu"),
            accelerated: Some(engine(Vulkan, "gpu")),
            accelerated_unavailable: None,
        };
        let ran = std::sync::Mutex::new(Vec::new());
        let run = |part, gpu_works: bool| {
            ran.lock().expect("runs").clear();
            let ran = &ran;
            run_verification(&engines, part, move |engine| async move {
                let mut ran = ran.lock().expect("runs");
                ran.push(engine.device);
                record_recognizer_run(
                    std::time::Duration::from_millis(100 * ran.len() as u64),
                    if engine.device == Vulkan {
                        WARM_VULKAN
                    } else {
                        CPU_AVX2
                    },
                );
                if engine.device == Vulkan && !gpu_works {
                    return Err(StoreError::Task("inference_failed".into()));
                }
                Ok(())
            })
        };
        let spec = &catalog().models[0];
        let model = engines.cpu.identity;

        let cpu_part = run(VerifyPart::Cpu, true).await.expect("CPU proof");
        assert_eq!(*ran.lock().expect("runs"), [Cpu]);
        let rows = verification_rows(spec, model, &cpu_part);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].receipt.engine_sha256, "cpu");
        assert_eq!((rows[0].window_ms, rows[0].compute_ms), (None, None));

        let Err(StoreError::Task(refused)) = run(VerifyPart::Gpu, false).await else {
            panic!("a failed GPU proof");
        };
        assert_eq!(refused, "inference_failed");
        assert_eq!(*ran.lock().expect("runs"), [Vulkan]);
        // The CPU engine's timed re-run failing says nothing about the GPU.
        let Err(StoreError::Task(refused)) =
            run_verification(&engines, VerifyPart::Gpu, |engine| async move {
                if engine.device == Cpu {
                    return Err(StoreError::Task("inference_timeout".into()));
                }
                Ok(())
            })
            .await
        else {
            panic!("a failed CPU re-run");
        };
        assert_eq!(refused, "cpu_rerun_failed:inference_timeout");

        let gpu_part = run(VerifyPart::Gpu, true).await.expect("GPU proof");
        assert_eq!(*ran.lock().expect("runs"), [Vulkan, Cpu, Vulkan]);
        let rows = verification_rows(spec, model, &gpu_part);
        assert_eq!(
            rows.iter()
                .map(|row| (
                    row.receipt.engine_sha256.as_str(),
                    row.window_ms,
                    row.compute_ms
                ))
                .collect::<Vec<_>>(),
            [
                ("cpu", Some(200), Some(7960)),
                ("gpu", Some(300), Some(12226))
            ]
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_refused_hardware_session_runs_the_attempt_on_the_cpu_engine() {
        use crate::fragment_admission::SubtitleCapacity;
        use artifacts::RecognizerDevice::{Cpu, Vulkan};
        use plurx_core::transcode::{EncoderCaps, Pipeline};
        let engines = Engines {
            cpu: engine(Cpu, "cpu"),
            accelerated: Some(engine(Vulkan, "gpu")),
            accelerated_unavailable: None,
        };
        let gpu = engines.accelerated.as_ref().expect("packaged");
        let store: std::sync::Arc<dyn plurx_core::store::Store> =
            std::sync::Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let work = crate::test_tempdir().expect("work");
        let manager = crate::transcode::TranscodeManager::new(
            std::sync::Arc::clone(&store),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        for (sessions, device) in [("0", Cpu), ("1", Vulkan)] {
            store
                .put_setting(plurx_core::store::keys::MAX_HW_SESSIONS, sessions)
                .await
                .expect("sessions");
            let admission = SubtitleCapacity::admit_speech(&manager)
                .await
                .expect("speech admission");
            let engine = admitted(&manager, &admission, &engines, gpu).await;
            assert_eq!(engine.device, device, "{sessions} sessions");
        }
    }

    #[tokio::test]
    async fn a_timed_run_separates_compute_from_start_up() {
        // load 188.66 ms, total 10318.94 ms.
        let log = include_bytes!("../../../../tests/fixtures/subtitle-engine/vulkan-uhd630.stderr");
        let wall = std::time::Duration::from_millis(10_500);
        let (_, timing) = timed(async { record_recognizer_run(wall, log) }).await;
        assert_eq!(
            timing,
            Timing {
                window_ms: Some(10_500),
                compute_ms: Some(10_131)
            }
        );
        let wall = std::time::Duration::from_millis(1200);
        // Without the engine's lines only the wall time is known.
        let (_, timing) = timed(async { record_recognizer_run(wall, b"") }).await;
        assert_eq!((timing.window_ms, timing.compute_ms), (Some(1200), None));
    }
}
