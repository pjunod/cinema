# Sharing host setup — configure the private connection when sharing is enabled

**Status:** native source implemented; broader qualification open · **Updated:** 2026-12-24

Companion to [the sharing implementation](SHARED-LIBRARIES-IMPLEMENTATION.md)
(peer authority and transport) and [operations](../OPERATIONS.md#sharing-cinema-addresses--set-up-before-creating-invitations)
(the current manual setup). This change makes host setup part of enabling
sharing. It preserves pinned TLS, scoped library authority and the saved switch.

## 1. Failure and outcome

A native Mac used the default Linux-only `tailscale0` binding. The source
Docker host had neither private TCP Serve nor a published sharing listener.
Its saved endpoint also carried a different node's certificate pin. All three
failures appeared as `sharing peer unavailable`.

Enabling sharing must discover the host's Tailscale identity, select valid
outbound binding, configure persistent private TCP forwarding, and publish
this node's observed certificate with its own addresses. An unavailable host
helper, sign-in, permission or conflicting port gets an actionable status;
it never rejects or reverses the saved enable choice.

## 2. Host ownership and deployment

Native hosts run bounded Tailscale operations as the Cinema process owner.
Modern managed installations and verified legacy macOS `--server-only`
LaunchAgents configure the native forward automatically. Legacy recognition
requires launchd's first-level service attributes to match this exact PID,
canonical executable and owned, non-writable-by-others LaunchAgent file.
Nested, duplicate or mismatched observations cannot establish service identity.

A manually launched native process is separate from a container. It observes
Tailscale identity and forwarding without changing Serve, retains its observed
native source address for private egress, and reports `native_setup_required`
when forwarding is absent. An existing exact manual forward can be used but
is never adopted as owned or removed on disable. A container runs its own node.

Docker no longer uses a host component. The container joins Tailscale as its
own device; see [Cinema's own sharing node](SHARING-OWN-NODE.md), which
supersedes the Docker host worker, bridge and handoff this guide described.

The only managed route is raw private TCP port 32443 to host loopback 32444.
The worker preserves other Serve rules, refuses conflicting/public rules, and
removes a route on disable only when its ownership record and current target
both match. Installation/sign-in and native host authorization remain explicit
user actions where required. No public proxy, Funnel or router changes belong
to this flow.

## 3. Implementation and acceptance

| Surface | Implementation | Acceptance |
|---|---|---|
| Native and daemon coordination | Discover native Tailscale identity; reconcile enable/disable; accept fresh process-bound Docker observations; publish local endpoint; select native egress. | Focused parser, ownership, disabled, stale-generation and manifest-preservation regressions; pinned Rust check, Clippy and format. |
| Docker host (removed) | Superseded by [own node](SHARING-OWN-NODE.md); `uninstall-sharing-host` removes earlier installs. | Fake Tailscale and filesystem lifecycle tests; exact-container/deployment checks; real host observation kept distinct from synthetic tests. |
| Web | Show setup progress and actionable host failures; advanced address editing remains available. | Focused sharing-management and Settings regressions, including saved enablement despite failed setup. |
| Integration | Preserve scoped pairing and certificate verification. | Native receiver to private Docker source identity/import/pairing; playback acceptance recorded separately. |

Native regressions use an injected local CLI fixture: empty Serve state must
produce only the fixed private forward, while unmanaged observation issues
only `status` and `serve status` commands. Setup-mode and state transitions
are logged without invitation secrets or account credentials.

### Docker: removed host component

The root host worker, its installer, the private bridge profile and the
`request.json`/`report.json` handoff were removed in favour of
[Cinema's own sharing node](SHARING-OWN-NODE.md). A host where the earlier
component is installed removes it once with
`python3 scripts/uninstall-sharing-host`; Settings → Sharing reports the
leftover helper until then.

Native Mac sockets bind both the discovered Tailnet source address and its
owning Darwin interface. Interface loss has no ordinary-interface fallback.
Only managed native installations invoke host setup; developer/test daemons
do not acquire host changes merely by starting.

## 4. Execution ledger

- 2026-10-28: Native receiver binding and Docker source ingress repaired on
  the owner's installations without changing either runtime image. Verified
  the source certificate through SSH, corrected its manifest using the admin
  API, replaced the invitation with the same library scope, and verified that
  the receiver import became active after the owner's pairing approval.
- Automated setup is implemented for managed native hosts with Tailscale
  permission and the explicitly installed supported Docker host component.
  Native sign-in/OS authorization, Docker component installation and broader
  two-home/device/playback acceptance remain explicit boundaries.
- Local focused evidence: seven daemon host-setup regressions, the Darwin
  source-interface socket regression, 20 Python host/installer cases, all
  Sharing/Settings web checks, and 20 documentation/index/name cases pass.
  Pinned compiler checks and merge-lane results are recorded on the pull request;
  these local unit results remain source-bound evidence.
- The adversarial review findings were corrected: reproduce the complete
  Compose service before replacement, refuse ambiguous configuration, preserve
  four selected ingress hosts, revalidate before mutations, authenticate host
  reports by root ownership with an unprivileged container, verify firewall
  execution order, and restart an isolated per-registration worker on update.
- Passing focused unit results are retained across a main rebase when their
  covered source is unchanged, following the owner's 2026-10-28 instruction.


## External recipients — one Cinema invitation

Source implementation added 2026-10-28; real cross-tailnet acceptance remains
open until exercised with two independently authorized accounts. Host setup
and same-tailnet catalogue browsing do not certify this flow.

Connect the publishing Cinema node's Tailscale account once in Settings →
Sharing → Private network. [Tailscale’s API](https://tailscale.com/api) requires a
user-owned API key; OAuth client credentials cannot create these shares. The
node verifies it against the fixed HTTPS control API, seals it under its local
credential key, and returns configuration facts only. Keys expire according
to the Tailscale account's chosen deadline; rotating a key verifies existing
provider IDs before replacing the encrypted cleanup credentials.

The serving nodes discover and publish their own Tailscale FQDN, private IPv4,
optional IPv6, listener port and observed Cinema certificate pin. A user need
not copy those values. Manual endpoint editing remains advanced recovery;
an open invitation editor refreshes discovery without replacing library choices.
The provider's device inventory must agree with each selected serving endpoint;
Cinema never shares an arbitrary device supplied by an invitation request.

Creating an invitation defaults to one `cinema-connect-v1` envelope containing
the unchanged pinned Cinema invitation and single-use Tailscale consent URLs.
Exit-node access and reusable shares are disabled. Cinema sends no provider
email. Device sharing permits network access according to the tailnet policy;
library authority still requires the existing explicit pairing approval and
viewer assignments. Restrict the serving device's network policy accordingly.

A recipient pastes that one invitation into Cinema. Choosing Import is the
recipient's consent: Cinema accepts the device shares with the saved API key
when that key's user owns the importing server's own Tailscale device
([own node](SHARING-OWN-NODE.md), `accept`). Otherwise it says why and presents
Tailscale's consent page, using the account of the **importing Cinema
server**, which can differ from the account on a phone. A bounded read-only
probe observes pinned reachability; success automatically continues import once.
Browser return alone grants nothing. Route/account/draft changes retire the
attempt; an uncertain import POST is never automatically replayed. Tailscale
installation and sign-in remain necessary.
Personal device shares cannot be consumed by externally tagged recipient nodes;
Cinema does not silently change either tailnet's policy or device ownership.

Per-invitation cleanup journals contain exact provider IDs and sealed issuing
credentials. Non-secret provider-ID ownership is replicated so another publishing node can
recognize a recipient’s other live Cinema grants. Cleanup retains connectivity
while such a grant or an independent manual share still authorizes that user.
Known provider invitations are removed after Cinema cancellation,
expiry or final grant revocation. Active grants retain network connectivity
beyond bootstrap expiry. Cleanup retries independently; Cinema revocation is
immediate even if the control API is unavailable. Account replacement cannot
turn another account's 404 into deletion evidence. Creation is owned beyond
HTTP cancellation, bounded to 22 seconds, and incomplete jobs are retired on
restart. If a provider creation times out without returning its ID, Cinema
retains an unconfirmed-outcome observation and never guesses ownership or
replays that provider mutation. Its unused provider URL was never published;
review such observations in Private network rather than claiming cleanup proof.

An invitation carries every published serving node, up to four, so its size
grows with the cluster. Its QR code carries the packed form below. For the v1
text, one QR code holds 2331 bytes at medium error correction and 2953 at low;
web, iOS and Android use low correction only for an invitation that does not
fit at medium. Without a packed form, an invitation over 2953 bytes is offered
as text only.

### Compact QR payload — what an invitation's QR code carries

The v1 text wraps base64 in base64 and spells every address, pin and consent
link out: 2,777 bytes for a real four-node invitation, so its QR code is 181
modules wide with its border. The values themselves are about 500 bytes.

**Packed form (`CINEMA2:`), drawn since 2026-12-26.** Creating an invitation
also returns `invitation_qr`: those values as bytes, in base32, which a QR code
stores in its compact character mode. A four-node code is 101 modules wide at
medium correction. `crates/plurx-core/src/sharing_invitation_pack.rs` is the
only writer and documents the layout.

- **Exact or absent.** The server unpacks what it packed and sends
  `invitation_qr` only if that restores the same invitation. A client draws it
  only if its own scanner reads it. Otherwise the v1 text is drawn as before.
- **Requests stay v1.** Web, iOS and Android expand a scan to the
  `cinema-connect-v1` text before anything else sees it, so a newer app still
  works with an older server. Copied and pasted text is always v1.
- **Icon.** The Cinema icon covers a square a fifth of the code wide, which
  medium correction restores. Only packed codes carry it.
- **Older recipients.** A Cinema from before this form refuses the small code.
  **Show the larger code** under it draws the v1 text instead.

The rows in `invitation_qr.packed` of `tests/sharing/protocol-cases.json` tie
the Rust writer to all three scanners.

**`cinema-connect-qr1:`** is an earlier, read-only form: the two JSON documents
without base64. Scanners still accept it, but nothing draws it, because a
four-node code would still take about 1,700 bytes.

The legacy `cinema-share-v1` format remains readable. Callers explicitly using
`include_network: false` retain the already-connected private-network path.
Focused tests cover the envelope's identity and URL boundaries, provider-device
matching, consent continuation/account retirement, and retained connectivity
across invitation and grant state changes. They do not certify real provider
permissions, policy, tagged-device compatibility or external playback.

Tailscale can omit false-valued `multiUse` and `allowExitNode` response fields.
The invitation parser uses false defaults and rejects explicit true or malformed
values; `provider_invite_accepts_omitted_false_flags` covers this compatibility.
