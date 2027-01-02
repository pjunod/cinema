# The slow delivery log line

**Status:** built · Added 2026-12-31 · **Code:**
[`slow_delivery.rs`](../../crates/plurxd-http/src/http/slow_delivery.rs),
[`connection_link.rs`](../../crates/plurxd-http/src/connection_link.rs)

A player whose video pieces take longer to arrive than they play for runs dry.
When a piece does, the server writes one WARN line, `a video piece reached the
device slower than it plays` (Settings → Logs, target `plurxd::http::hls`). The
node the device is connected to writes it, for films, episodes and live TV,
whether that node made the piece or relayed it.

## What makes a piece slow

- `connection_ms` is the time the device's link took. A piece is slow when this
  reaches `allowed_ms`.
- `allowed_ms` is the piece's own playing time, and at least 1 s. The node that
  holds the segment sends it to the relaying node in `x-plurx-playing-time-ms`,
  which is removed before the answer reaches the device. It is 6 s when nobody
  says: an init, a title shared from another server, or a node still on an older
  version.
- `source_wait_ms` is time the body waited for storage, a producer or another
  node. It never makes a piece slow.
- `complete=false` means the device gave up on the piece, or it failed.
- At most one line a second is written; `also_suppressed` counts the rest.

A player that stops reading on purpose, because the viewer paused or its buffer
is full, looks the same from the server and is logged too. Read
`receive_window_limited_ms` before blaming the network.

## Reading the connection figures

On Linux the line also says what the kernel saw while the piece went out. On
HTTP/2 this includes whatever else the connection carried meanwhile. For the
speed, trust `acknowledged_kbps`: `taken_kbps` counts bytes still waiting in the
server's own send buffer.

| Figures | Point to |
|---|---|
| `resent_packets` high against `sent_packets` | packets lost on the way, usually Wi-Fi |
| `rtt_ms` far above `min_rtt_ms` | a queue or a weak radio link on the way, even when `receive_window_limited_ms` is high too |
| `receive_window_limited_ms` near `connection_ms`, `rtt_ms` near `min_rtt_ms` | the device stopped taking data: paused, busy, asleep or its buffer full |
| none of these, low `tcp_delivery_kbps` | a link that is simply that slow |

`device` is the player's address and `peer` the socket's. Behind a trusted proxy
they differ, and every time and figure then describes the proxy's connection: a
proxy that buffers hides a slow device entirely. For films and episodes
`session` matches the id in the playback events.

## What it cannot see

- The clock stops when the last bytes enter the server's send buffer, so up to a
  buffer's worth of each piece is not timed. A piece that fits in it is never
  judged, and a low-bitrate stream on a slow link can go unlogged.
- Direct play is not covered: its player reads at its own pace.
