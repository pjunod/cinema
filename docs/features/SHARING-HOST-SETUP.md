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
grows with the cluster. One QR code holds 2331 bytes at medium error correction
and 2953 at low; web, iOS and Android use low correction only for an invitation
that does not fit at medium. Long node names can still exceed 2953 bytes, and
then only the invitation text is offered.

### Compact QR payload — readers first, drawn in a later release

The v1 text wraps base64 in base64, which costs most of that room. A second
form exists only inside a QR code:

```
cinema-connect-qr1:<invitation JSON>
<network JSON>
```

It is the raw JSON of the `cinema-connect-v1` text on two lines. A synthetic
four-node invitation with 50-character Tailscale codes takes 1,731 bytes
instead of 2,854, so it fits at medium correction (`invitation_qr` in
`tests/sharing/protocol-cases.json`; no real invitation was measured).

**Built 2026-12-24: every scanner reads it.** Web, iOS and Android camera
scans and image uploads refuse more than 2,953 bytes (the most one QR code
holds), restore the v1 text and hand that to the existing v1 checks. The
draft, the copied text and every API request stay v1, and pasted text must be
v1. Only printable ASCII is accepted, because QR decoders guess differently
at the encoding of anything else. **Nothing draws the form yet.**

**Later release: draw it.** An app from before this reader refuses the compact
form, so switch only once the web, iOS and Android releases that read it are
the ones recipients run. Then, on each of the three clients:

1. Derive the QR text from the `cinema-connect-v1` text on the screen; never
   build the two separately. A `cinema-share-v1` text stays as it is.
2. Escape every character outside printable ASCII in the invitation JSON as
   `\uXXXX`. The server reads that as the same name.
3. Read the result back with the scanner's own function before drawing it.
   With nothing escaped, it must equal the v1 text exactly. With escapes, the
   two texts differ, so the JSON inside them must parse to equal values. If
   the check fails, draw the v1 text.
4. Keep the correction rule above, medium first, and keep copying v1.

The legacy `cinema-share-v1` format remains readable. Callers explicitly using
`include_network: false` retain the already-connected private-network path.
Focused tests cover the envelope's identity and URL boundaries, provider-device
matching, consent continuation/account retirement, and retained connectivity
across invitation and grant state changes. They do not certify real provider
permissions, policy, tagged-device compatibility or external playback.

Tailscale can omit false-valued `multiUse` and `allowExitNode` response fields.
The invitation parser uses false defaults and rejects explicit true or malformed
values; `provider_invite_accepts_omitted_false_flags` covers this compatibility.
