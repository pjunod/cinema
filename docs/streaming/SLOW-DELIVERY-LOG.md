# The slow delivery log line

**Status:** built · Added 2026-12-31 · **Code:**
[`slow_delivery.rs`](../../crates/plurxd-http/src/http/slow_delivery.rs),
[`connection_link.rs`](../../crates/plurxd-http/src/connection_link.rs)

When a video piece takes longer to reach a device than it plays for, the
player runs dry. The server then writes one WARN line, `a video piece reached
the device slower than it plays` (Settings → Logs, target
`plurxd::http::hls`). The node the device is connected to writes it, for films,
episodes and live TV, whether that node made the piece or relayed it.

## What makes a piece slow

- `connection_ms` is the time the device's link took. A piece is slow when this
  reaches `allowed_ms`.
- `allowed_ms` is the piece's own playing time, and at least 1 s. It is 6 s when
  the node does not know the playing time: a relayed piece, live TV, an init.
- `source_wait_ms` is time the body waited for storage, a producer or another
  node. It never makes a piece slow.
- At most one line a second is written; `also_suppressed` counts the rest.

## Reading the connection figures

On Linux the line also says what the kernel saw while the piece went out. On
HTTP/2 this includes whatever else the connection carried meanwhile.

| Figure | Points to |
|---|---|
| `device_not_reading_ms` near `connection_ms` | the device stopped taking data (busy, asleep, or its buffer is full) |
| `resent_packets` high against `sent_packets` | packets lost on the way, usually Wi-Fi |
| `rtt_ms` far above `min_rtt_ms` | a queue or a weak radio link between them |
| none of these, low `tcp_delivery_kbps` | a link that is simply that slow |

`device` is the player's address and `peer` the socket's. They differ behind a
trusted proxy, and the connection figures then describe the proxy's connection.
`session` matches the id in the playback events.

## What it cannot see

- A piece small enough to fit in the socket's send buffer is handed over at
  once and cannot be judged, so a low-bitrate stream on a slow link can go
  unlogged.
- Direct play is not covered: its player reads at its own pace.
