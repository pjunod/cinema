# Shared playback over a constrained link

**Status:** open · Baseline and post-wave A real-title runs are pending.

T9 (E-F8BE5A28D5), finding F21. Each revision needs its own nine receipts.
This tests the hop between the Receiver and Source. Keep the viewer on the
Receiver's fast, separate client interface. A browser run measures web playback.
It gives no device, Dolby Vision display, NAT traversal or relay qualification.

## In-process check

```sh
cargo test --locked -p plurxd-http --features cluster --lib shaped_link
```

The HTTP test library imports the cluster store and membership fixtures.
Enable `cluster` for the library test target even when exercising a single hop.

The test-only hop listens on a fresh port on the fixture's IP. Put
`shaped_link::Link::between(&source_listener, profile).await?` before pairing,
advertise `link.endpoint.port()` and retain the link until both servers drain.
Keep the actual Source listener and certificate. All dials share one clock
per direction. `Profile` takes integer `mbps`, one-way `delay`, `loss_percent`
(0–99) and optional `outage: Some((offset, duration))` relative to link creation.
Use `link.set_mbps(20)` to lower the rate during playback. Already scheduled
bytes finish at the old rate. For throughput-only assertions choose zero loss.

Every hundredth virtual 1 KB packet at 1% loss costs its bytes again and a
round trip. The outage pauses pending and new work until the cut ends. This
deterministic TCP approximation preserves TLS bytes. Linux below exercises
actual packet loss. To run the existing pinned H1 and H2 Start/resource/End
test, use its disposable Linux CGNAT namespace with the approved fixture IP
and FFmpeg already provisioned. Leave the End replacement controls unshaped.

```sh
PLURX_SHARING_LINK_MBPS=20 cargo test --locked -p plurxd-http --features cluster --lib \
  http::shared_receiver_fixture::sharing_receiver_real_pinned_source_h1_b_h1_h2_start_resources_and_confirmed_end \
  -- --ignored --exact --nocapture
```

The opt-in rate selects a serialization ceiling. The fixed 80 ms one-way delay
and 1% modelled loss in this command add 160 ms per 100 KB across every stream
in that direction. At 20 and 100 Mb/s that gives about 4 and 4.8 Mb/s effective
throughput respectively. For tests comparing raw throughput, pass a Profile
with zero loss to the hop directly. Use the kernel recipe for the three lab
rates with true independent packet loss.

## Nine cases per build

| Selected source file | 20 Mb/s | 50 Mb/s | 100 Mb/s |
|---|---|---|---|
| 80 Mb/s Dolby Vision remux | dv80/20 | dv80/50 | dv80/100 |
| 50 Mb/s HDR10 | hdr50/20 | hdr50/50 | hdr50/100 |
| 9 Mb/s SDR | sdr9/20 | sdr9/50 | sdr9/100 |

Apply 80 ms delay, 1% packet loss and the indicated decimal rate to **each
direction**, for 160 ms nominal RTT. Start in Auto. An encode that the client
can play is eligible. Record actual delivery method and resolution. Verify
each distinct title against Source metadata first, including dynamic range,
average bitrate, a duration of at least 15 minutes and an available lower
height. Pin the same files, server and client builds, GPU, browser, viewer
capabilities and preparation/cache state for comparisons. Record any intentional
build differences. Run one viewer at a time.

| Action in each case | Pass condition |
|---|---|
| Cold start from zero | First presented frame within 20 s of launch and within the first 4 media seconds. |
| Leave controls alone | 600 s of advancing pictures, no frame gap over 1 s, global playhead within 2 s of elapsed time, no terminal error. |
| Far seek | Seek to 85% of runtime. A new frame appears within 20 s at the destination ±2 s. |
| Change quality | Pick a lower height. Within 20 s see an actual frame at or below it, within 2 s of the uninterrupted timeline. |
| Outage | Drop all traffic for 20 s both ways. Observe drops and subsequent Source bytes. Within 20 s of restoration the same session presents new frames, advances at least 2 s, with no restart or forward jump. |

Require a dedicated, quiet pair. The receipt gives the Source queue's byte
delta for each stage. During sustained playback and again after restoration,
Chromium must consume video bytes and the Source must send at least half the
consumed bytes, with a 64 KiB minimum per interval. Use the decoder's
compressed-byte count so a smaller converted stream has the right baseline.
The margin allows for bytes already buffered when the measurement begins.
Control traffic alone, a missing decoder meter or a recovery playing only
cached pictures disqualifies the cell. If the outage hits a fully buffered
interval, retain the invalid receipt and schedule a repeat on a fresh pair.
An inconclusive recovery needs the original session still advancing within
2 s of real time for the full 20 s, a picture in the last second, at least
2 s still buffered and no fatal error. A ten-second coast followed by a freeze,
an empty buffer or a changed session counts as a failure even when frames
advanced at first.
Use the reported cold gap for launch triage. The play-stage maximum starts
from zero at the steady measurement boundary.

A failed stage stops that cell. Later stages are unobserved. An invalid
setup or missing traffic never counts as a pass. Keep failures in the receipt.
Trace each with both peers' sanitized logs and the client event sequence.
Correlate cold gates with F11/F17, stalls with F3/F5/F18, switching with F12,
and termination during the cut with F1/F2/F4 **only if the trace confirms it**.
Otherwise report a new finding to the coordinator with the case, stage and
head. Record the confirmed finding or new report ID beside the receipt.

## A booked Linux run

1. Get a fleet claim and change intent for a disposable pair in a booked
   window. Run only isolated builds already staged in the lab. Have the lab
   provider connect two dedicated named Linux namespaces with a fresh,
   otherwise unused veth pair. Only the private Source–Receiver route goes over
   this pair. Pin the real sharing endpoints as in the existing CGNAT fixture.
   Confirm the browser can reach the Receiver separately. Keep production,
   host interfaces and administrative access out of this path.
2. Use Linux iproute2 with netem and JSON statistics, Python 3, Playwright
   and its Chromium with a working sandbox and the codecs the delivered stream
   needs. Run as the lab user with noninteractive permission for the exact
   `ip netns exec` inspection and qdisc commands in the script. Use a dedicated
   viewer, no title progress, no active sessions and a valid limited credential
   for the whole window. Allow up to three hours per serial matrix.
3. Keep the lab descriptor private. Supply the Receiver origin without a
   trailing slash, a [namespace, device] pair in each direction and the exact
   shared catalogue reference plus selected file ID for each title. The origin
   uses trusted HTTPS or an HTTP loopback tunnel. All IDs are strings. Use
   this shape, filling in the two remaining titles the same way.

```json
{
  "origin": "https://receiver.example",
  "source": ["source", "to-receiver"],
  "receiver": ["receiver", "to-source"],
  "titles": {
    "dv80": {
      "reference": {
        "import_id": "<uuid>", "server_id": "<uuid>", "catalogue_epoch": "<uuid>",
        "library_id": "<decimal>", "item_id": "<decimal>"
      },
      "file_id": "<decimal>"
    },
    "hdr50": {},
    "sdr9": {}
  }
}
```

4. Print the plan with `scripts/shared-link-matrix`. To run all nine cells,
   supply the approved viewer credential through the process environment
   (`PLURX_MATRIX_VIEWER_TOKEN`). The command writes a new JSON Lines receipt.
   Use a private receipt directory. Keep the descriptor and authenticated
   state outside Git. Supply the deployed effort commit as a full SHA.

```sh
scripts/shared-link-matrix --lab "$LAB_DESCRIPTOR" --head "$DEPLOYED_SHA" --output "$RECEIPT"
```

### Staging one title at a time

Use one private series manifest per build and window. Pin the three approved
file identities, both deployed builds, viewer capabilities, preparation state,
GPU, and lab settings there. Keep credentials out of the manifest. Put its
lowercase SHA-256 in a top-level `series` field in each lab descriptor.
Use identical shared fields and include only the staged title under `titles`.
Resolve its current catalogue reference after each scan. Verify that it
matches the pinned file before starting the browser.

Run the following once per title with a fresh output path. Each invocation
runs 20, 50 and 100 Mb/s in order. Close sessions, verify cleanup and remove
that temporary copy before staging the next file. Keep the receipts.

```sh
scripts/shared-link-matrix --title dv80 --lab "$LAB_DESCRIPTOR" --head "$DEPLOYED_SHA" --output "$DV_RECEIPT"
scripts/shared-link-matrix --title hdr50 --lab "$HDR_DESCRIPTOR" --head "$DEPLOYED_SHA" --output "$HDR_RECEIPT"
scripts/shared-link-matrix --title sdr9 --lab "$SDR_DESCRIPTOR" --head "$DEPLOYED_SHA" --output "$SDR_RECEIPT"
scripts/shared-link-matrix --merge "$DV_RECEIPT" "$HDR_RECEIPT" "$SDR_RECEIPT" --output "$RECEIPT"
```

The offline merge checks each rate sequence and requires one receipt per
title with a common head, browser version and shared descriptor digest.
The digest covers the series and all fields outside `titles`, so temporary
catalogue IDs can change between scans. Verify actual file identity against
the private manifest at staging. The merge writes nine rows in plan order
only after validation. A failed or invalid cell keeps its verdict and causes
exit 1. A malformed set creates no merged receipt.

### Queue cleanup

The runner adds a root netem queue with handle `9a:` only on default
`noqueue` veth peers in distinct non-host namespaces. It changes both queues
to 100% loss, restores the rate and 1% loss, then deletes only the queues
it successfully added, in reverse order. This includes ordinary failures,
Ctrl-C and SIGTERM. Check both interfaces with the following command per
namespace before releasing the slot. After a hard kill, verify the namespace
and handle against the booking before removing any surviving test queue.

```sh
sudo -n ip netns exec "$NS" tc -s -j qdisc show dev "$DEV"
# Only for a verified leftover owned by this run
sudo -n ip netns exec "$NS" tc qdisc del dev "$DEV" root handle 9a:
```

## Receipts

Exit 0 requires all selected cells to pass. Qualification requires all nine
cells on each build. A setup or teardown
exception stops the run and leaves any partial rows for investigation. Keep
the per-direction byte, packet and drop counts, first-frame and change times,
ten-minute progress, maximum frame gap and outage recovery alongside the
case, build and client. Compare identical cells at the two pinned revisions.
Attach the sanitized result paths and finding references to the task PR.
The baseline belongs on the effort branch before wave A promotion. Repeat
on the integrated build after wave A, once in each coordinated window.
The [shared-start qualifier](SHARED-START-QUALIFICATION.md) and the
[full topology checks](../features/SHARED-LIBRARIES-HANDOFF.md#52-run-the-complete-live-s2s8-matrix)
have separate receipts.
