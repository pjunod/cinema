# Generate subtitles offline — operations

**Status:** current · **Updated:** 2027-01-01 · Moved from [Operations](../OPERATIONS.md#generate-subtitles-offline) to keep that page under its size ceiling.

Offline generation is optional and runs locally, on the CPU or the GPU
([which one](#speech-on-the-gpu)). In
**Settings → Maintenance → Generate subtitles**, open **Configure transcription**
and choose Managed mode. The service package supplies the recognizer; choose
**Base English** (`base.en`) for English speech or **Base multilingual**
(`base`) for its listed spoken languages. Save the enable choice and sweep interval. Saving is allowed
before any model is installed; readiness explains what work must wait for.

Choose named workers, then **Install**. Each accepted worker gets its own
Activity job. The job downloads the server-pinned model, checks its bytes and
runs a speech diagnostic automatically. Wait for **Verified** on a current
worker; a missing or stale observation means unknown readiness, not confirmed
absence. **Test** requests verification again. Restart retains model bytes but
requires automatic verification for the new boot before ready. There is no
model-removal control in this release.

Stop cancels the durable operation and prevents its success/readiness receipt.
Complete checksum-valid bytes may remain as unverified download cache after
Stop converges; this is not an installed/Verified model. Use a fresh explicit
Install or Test to finish setup. Restart may reverify an unchanged model that
already has a successful receipt; it cannot complete a cancelled first install
or replacement merely because its cache file exists. Stop does not uninstall
an unchanged model that was already accepted before the stopped operation.

In the web player, on a local title or while it is playing, choose **Generate subtitles**, select
the exact audio track and its spoken language, then submit. An untagged track
needs an explicit language; an English-only model cannot recognize another
language. The accepted request keeps this source/audio/language/model identity
even if Settings later changes. Activity shows the exact durable job and Stop.
Queued work explains missing model, media access, worker readiness or playback
capacity rather than inventing a progress percentage.

Web completion adds the matching track to the subtitle picker without reloading
the page or changing the current Off/track selection. Choose **Use** to enable
it. The video element and playback position remain owned by the current player.
Source replacement, a stale worker lease or Stop cannot publish for a different
source. Captions and provenance persist in the acquired-caption store; source
media stays unchanged. Android direct playback cannot yet attach an acquired or
newly generated external caption without rebuilding playback; native playback
qualification remains open in the [usability ledger](../features/SUBTITLE-GENERATION-USABILITY-IMPLEMENTATION.md#qualification-ledger--integration-snapshot-2026-10-15).

Interval zero permits manual requests only; a positive interval scans bounded
pages for captions missing in the configured known language. Disabling or
switching modes prevents new admission; an already-owned attempt can finish
unless Stop, shutdown or foreground resource pressure interrupts it. Shared
playback admission gives foreground work priority.

Advanced mode preserves the command and absolute model path for an operator's
existing installation. Saving it explicitly activates that mode and pauses
Managed admission. Managed activation preserves the Advanced values and
atomically pauses the legacy configuration. Older servers or stale legacy
settings pages are competing administrative writers: a conflicting legacy
write is visible and blocks new Managed work until Settings is reviewed and
saved. Do not assume universal mixed-version atomicity.

The admission ceiling is four hours of finite, probed audio/video. This is a
safety bound, not a qualified four-hour workload or throughput promise. Recognition
uses two CPU threads, or the GPU where that measured faster. Managed processing rejects exact digital
silence and bounds cue times to decoded media; it does not remove every
hallucination or guarantee accuracy. A silence refusal means choose another
audio track. Recognition language is the speech language, not a translation
target. See the [implementation and qualification ledger](../features/SUBTITLE-GENERATION-USABILITY-IMPLEMENTATION.md)
for the current platform, workload and client evidence; incomplete acceptance
is not a reason to overwrite the saved enable choice.

## Speech on the GPU

This covers AI subtitles made from the soundtrack as well as offline
generation. There is no switch: each node decides for itself, per model.

| Node | GPU engine | Needs |
|---|---|---|
| Linux x86_64 | Vulkan | A render node (`/dev/dri/renderD*`) the service may open, a Mesa Vulkan driver, Linux 6.2 or newer with Landlock, and a processor with AVX2 |
| macOS on Apple silicon | Metal | Nothing to install |
| Anything else | none | Runs on the CPU |

The Docker image carries the Vulkan loader and the Mesa drivers. The container
still needs the device and its group; `make docker-up` adds both when the host
has them ([GPU access](../../deploy/README.md)). The proprietary NVIDIA driver
is expected to fall back to the CPU, and AMD is unmeasured. Neither OpenVINO
nor an Intel or AMD NPU is used. Translating the text runs on the CPU.

**How a node chooses.** After each start it checks the CPU engine, then proves
the GPU engine on a short recording and times both. The GPU is used only where
it was strictly faster for that model and that kind of work: one window at a
time for captions being watched, a whole file for generation. A job also needs
a free hardware session. Playback takes the session first, and with none free
the job runs on the CPU.

**When the GPU fails.** The job is retried on the CPU engine, and that GPU
engine stays out of use for the model until the model is verified again
(**Test**) or the server restarts. If the CPU returns the same unusable output,
the recording was the cause and the GPU stays in use. The node log names the
reason:

```
speech engine did not finish  device=vulkan status=signal: 6 (SIGABRT) last=…
GPU speech engine failed; retrying on the CPU engine  device=vulkan model=small reason=accelerator_inference_failed
```

`accelerator_inference_killed` means something else ended it with SIGKILL: most
likely the system, because the server ran out of memory, or an admin from
Activity. The GPU is then tried again after 10 minutes. After the third kill
since the last successful verification or restart it stays out of use, as above.

**Seeing the choice.** No settings page shows it yet. As an admin, read the
`subtitle_speech_engine` item of `GET /api/v1/developer/readiness`: both
engines, both times for each model, and which one runs. A GPU engine that
cannot be used, or is not proved yet, has one of these reasons:

| Reason | Meaning |
|---|---|
| `gpu_verification_pending`, `interrupted` | The proof has not finished; it runs by itself |
| `hardware_session_unavailable` | Playback holds every hardware session; the proof is tried again later |
| `hardware_sessions_disabled` | The node allows no hardware sessions |
| `gpu_self_test_failed` | The engine or driver failed the proof; the log lines `speech engine did not finish` and `GPU speech engine failed its self-test` say how |
| `gpu_write_confinement_unavailable` | The kernel, or the container's seccomp profile, does not offer Landlock ABI 3 |

Design, measurements and open work:
[GPU and NPU acceleration](../features/AI-SUBTITLES-ACCELERATION-PLAN.md).
