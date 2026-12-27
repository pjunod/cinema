# Live TV requests wait out a brief quorum loss

**Status:** built · **Written:** 2026-12-22 · **Code:**
`LiveTvAuthority` in `crates/plurxd-media-core/src/live_tv.rs`,
`owner_resource` in `crates/plurxd-http/src/http/live_tv.rs`,
`resource` and `hold_resource` in `crates/plurxd-http/src/http/internal_live_tv.rs`,
`relay_read` in `crates/plurxd-http/src/http/internal_media_sessions.rs`

Companion to [PLAYBACK-QUORUM-GAPS-RCA.md](PLAYBACK-QUORUM-GAPS-RCA.md) §4.2,
which designed this hold for rolling and VOD HLS and left Live TV as a
follow-up.

**What was wrong.** Live TV kept a session through a loss inside the grace,
but answered every request on it 503 at once. On 2026-12-22 a voter lost
authority for 3.2 s: the owner kept its running work, and the web player had
already stopped about 1 s after the first 503. The player retries a refused
playlist or segment, but every 10 s it also sends a keepalive and reads the
status, and one refusal of either ends playback. A grace the client cannot
outlast protects nothing.

**The hold.** `LiveTvAuthority::serving_fence_loop` publishes an
`OutageResolution` (`Pending { expires_at }`, `Recovered`, `Expired`) from its
own `SessionGrace`. It is the counterpart of the manager's, with its own budget.
`LiveTvAuthority::hold_for_outage_resolution` waits on it, read-only, with the
same wait predicate as the VOD hold. The wait ends at the outage's
`expires_at` or one grace after arrival, whichever is first. Once an outage
has expired it stays `Expired` until authority returns, so later requests are
refused at once. A node that starts without quorum is in its first outage and
follows the same rules.

**Where it waits.** Before the request runs, in both places a session request
enters a node:

- the public handlers (`owner_resource`), for the ingress node's own loss;
- the peer route `/_internal/v1/live-tv/resource`, for the owner's own loss.
  The ingress may hold quorum throughout. Its 12 s exchange deadline is longer
  than one grace.

A peer request is authorized in two halves around the wait. Its signature, age
and single-use nonce are checked on arrival and need no quorum, so only a peer
can wait. That the peer is still a committed member is a quorum read, so it is
made after authority returns and before anything is answered. Asking for it
first would refuse the request the wait is for. A sender that is not a member
gets 401, though one removed with its key intact can wait first. The age is
not judged again after the wait: the nonce is already spent. A membership read
that fails gets 503, which the player retries for a playlist or segment.

A request whose capability is malformed, or names this node as owner but no
session running on it, is refused at once. One that names another node is held,
because only that node knows whether the session exists.

When the ingress and the owner lose quorum one after the other, each may hold
for one grace, 10 s in all. That is the web player's limit for the first byte
of a playlist or segment, and it retries a timeout.

**Relayed VOD reads.** A rolling or VOD HLS read that an ingress relays to the
owner is authorized in the same two halves (`relay_read`), around the
manager's hold instead of Live TV's. The hold and the membership read both
stay inside the deadline the ingress sent, less 2 s for clock skew, so a
status read with a 5 s budget waits about 3 s at most. A membership read that
fails, or outlasts that deadline, gets the same retryable `serving_fenced` 503
as a loss longer than the grace. Until 2026-12-27 both halves came before the
hold, so once the sender's one-second membership proof had lapsed, an owner
without quorum answered 401 at once and never waited.
Relayed writes (`Delete`, passive presence) are not held and keep their
authorization.

**What it covers.** Every request on an *existing* session: playlists, media
objects, `status` and `keepalive`. `keepalive` differs from VOD's
`POST …/control`, which is not held. Its handler does nothing but the idle
touch that every read also makes, it has not run when it waits, and it runs at
most once. The web player also ends the session when a keepalive is refused.
Start, activate, resume, retire
and stop are not held: a start is a new admission, which never gets the grace.

**What does not change.** Nothing is served, and no session is touched, while
the node is fenced. After `Recovered` a request is a fresh arrival and meets every
existing check. After `Expired` it gets the 503 it always got, and the session
has ended. The grace, the fence and the clients' retry policies are untouched.
A body already streaming when authority is lost behaves as before.
