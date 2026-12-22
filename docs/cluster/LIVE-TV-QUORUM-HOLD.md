# Live TV requests wait out a brief quorum loss

**Status:** built · **Written:** 2026-12-22 · **Code:**
`LiveTvAuthority` in `crates/plurxd-media-core/src/live_tv.rs`,
`owner_resource` in `crates/plurxd-http/src/http/live_tv.rs`,
`resource_authorized` in `crates/plurxd-http/src/http/internal_live_tv.rs`

Companion to [PLAYBACK-QUORUM-GAPS-RCA.md](PLAYBACK-QUORUM-GAPS-RCA.md) §4.2,
which designed this hold for rolling and VOD HLS and left Live TV as a
follow-up.

**What was wrong.** Live TV kept a session through a loss inside the grace,
but answered every request on it 503 at once. On 2026-12-22 a voter lost
authority for 3.2 s: the owner kept its running work, and the web player had
already stopped about 1 s after the first 503. A grace the client cannot
outlast protects nothing.

**The hold.** `LiveTvAuthority::serving_fence_loop` publishes an
`OutageResolution` (`Pending { expires_at }`, `Recovered`, `Expired`) from its
own `SessionGrace`, exactly as the manager does.
`LiveTvAuthority::hold_for_outage_resolution` waits on it, read-only, with the
same wait predicate as the VOD hold. The wait ends at the outage's
`expires_at` or one grace after arrival, whichever is first. Once an outage
has expired it stays `Expired` until authority returns, so later requests are
refused at once.

**Where it waits.** Before the request runs, in both places a session request
enters a node:

- the public handlers (`owner_resource`), for the ingress node's own loss;
- the peer route `/_internal/v1/live-tv/resource`, after the peer is
  authenticated, for the owner's own loss. The ingress may hold quorum
  throughout. Its 12 s exchange deadline is longer than one grace.

**What it covers.** Every request on an *existing* session: playlists, media
objects, `status` and `keepalive`. `keepalive` differs from VOD's
`POST …/control`, which is not held. Its handler does nothing but the idle
touch that every read also makes, it has not run when it waits, and it runs at
most once. The web player also ends the session when a keepalive is refused.
Start, activate, resume, retire
and stop are not held: a start is a new admission, which never gets the grace.

**What does not change.** Nothing is served and nothing runs while the node is
fenced. After `Recovered` a request is a fresh arrival and meets every
existing check. After `Expired` it gets the 503 it always got, and the session
has ended. The grace, the fence and the clients' retry policies are untouched.
A body already streaming when authority is lost behaves as before.
