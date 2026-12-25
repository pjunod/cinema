# Sign in a new device from a signed-in one

**Status:** in progress · **Owner:** effort E-9ACACE1524 (Claude) · **Started:** 2026-12-24

A Cinema app that is not signed in shows a QR code and a short code on its
sign-in screen. Someone already signed in on another Cinema app scans the QR
code (or types the short code), sees which device is asking, and approves. The
new device is then signed in as that account without a password being typed
on it. The password form stays where it is and keeps working.

This is the OAuth device authorization grant (RFC 8628) with the QR code as
its `verification_uri_complete`, built on the existing account and session
model: the result is an ordinary row in `tokens`, listed under the account's
devices and revoked like any other sign-in.

## 1. Who does what

| Role | Clients | What it does |
|---|---|---|
| New device | web, Apple TV, iPhone, iPad, Android TV, Android | Starts a request, shows the QR code and short code, polls until approved |
| Approver | iPhone, iPad, Android phone and tablet, web | Scans or types the code, shows the request, approves or declines |

The new device already knows its server: the connect step (discovery, typed
address or the server QR code) is unchanged and comes first. A device that has
no server yet cannot show a sign-in code; that is out of scope here.

## 2. The flow

```
new device                         server                         approver (signed in)
    │  POST /auth/device-sign-ins     │                                  │
    │────────────────────────────────▶│  row: id, hash(secret),          │
    │  id, code, secret, expires_in   │       hash(code), device, ip     │
    │◀────────────────────────────────│                                  │
    │  shows QR + code                │                                  │
    │                                 │   POST …/claim {code}            │
    │                                 │◀─────────────────────────────────│ scans QR
    │                                 │  binds the request to this       │
    │                                 │  sign-in; returns device, ip     │
    │                                 │─────────────────────────────────▶│ "Sign in Apple TV?"
    │  POST …/{id}/poll {secret}      │                                  │
    │────────────────────────────────▶│  status: scanned                 │
    │                                 │   POST …/{id}/approve            │
    │                                 │◀─────────────────────────────────│ taps Approve
    │  POST …/{id}/poll {secret}      │                                  │
    │────────────────────────────────▶│  one transaction: mark redeemed, │
    │  status: approved, token, user  │  insert the row in `tokens`      │
    │◀────────────────────────────────│                                  │
```

## 3. API

All under `/api/v1`. Bodies are JSON and capped at 8 KiB.

### `POST /auth/device-sign-ins` — start (no bearer)

Request `{ "device": "Apple TV" }` (optional, the same label rules as
`/auth/login`). Response `201`:

```json
{ "id": "<uuid>", "code": "K7QM-2XRD", "secret": "<43 base64url chars>",
  "expires_in": 300, "interval": 2 }
```

- `code` is 8 characters from `23456789ABCDEFGHJKLMNPQRSTUVWXYZ` (no 0, 1, I,
  O), shown as two groups of four. It is what the QR code carries and what a
  person can type. Input is normalized: case-insensitive, `-` and spaces ignored.
- `secret` never leaves the new device. It alone redeems the approval.
- Refused with `429 sign_in_requests_busy` when the caller's address already
  has 5 live requests or the server holds 512. An IPv6 caller counts as its
  /64. Callers seen only through a proxy's address (see `claim`) share a cap
  of 64 instead of 5.

### `POST /auth/device-sign-ins/{id}/poll` — the new device waits (no bearer)

Request `{ "secret": "…" }`. Response `200` with `status`:

| `status` | Meaning | Extra fields |
|---|---|---|
| `pending` | Nobody has scanned it | `expires_in` |
| `scanned` | An approver has it open | `expires_in` |
| `approved` | Signed in. Returned once. | `token`, `user` (as `/auth/login`) |
| `denied` | The approver declined | |
| `expired` | Too late, already redeemed, or the approver signed out | |

A wrong `id` or `secret` is `404`, and so is a request pruned after it
expired (rows are kept at least 10 minutes past expiry); clients treat that
like `expired`. Polling faster than `interval` is allowed but pointless. A
waiting poll only reads; nothing is written until the request is approved. The token is created by the poll that reports `approved`, in
the same transaction that marks the request redeemed, so it exists at most
once and only for the holder of `secret`. If that response is lost in transit
the request is spent all the same: the device has to start again, and the
session it never received stays listed under the account's devices until it is
revoked there or, when sign-ins expire, idles out.

### `POST /auth/device-sign-ins/claim` — the approver looks it up (bearer)

Request `{ "code": "K7QM-2XRD" }`. Response `200`:

```json
{ "id": "<uuid>", "device": "Apple TV", "address": "192.168.1.40",
  "same_network": true, "expires_in": 212 }
```

The claim binds the request to the calling sign-in: only that bearer can
approve or decline it, and a second account's claim is refused. `device` and
`address` are what the new device sent and where it connected from;
`same_network` is true when both callers have the same address or both are on
private (RFC 1918, link-local, unique-local) addresses. Loopback is near only
loopback. It is false whenever the address seen for either caller is a reverse
proxy's, which says nothing about where the device is: the request came from a
proxy in `trusted_proxies` that named no client in `X-Forwarded-For`, or it
carries `X-Forwarded-For`, `Forwarded`, `X-Real-IP` or `Via` from a proxy that
is not listed there.

A proxy that is neither listed nor adds any of those headers cannot be
detected. Everyone behind it appears to come from its own address, so
`same_network` can then be true for a device anywhere. Have the proxy add
`X-Forwarded-For` and list it in `trusted_proxies`.

Errors: `404 sign_in_code_unknown` (no live request has this code, or another
account holds it), `429 sign_in_code_backoff` after 5 failed claims by one
account in 10 minutes. A personal access token is refused
(`require_interactive`): only a real sign-in can make another.

### `POST /auth/device-sign-ins/{id}/approve` and `…/deny` (bearer)

No body. `204`. Only the bearer that claimed it; `404` otherwise; `410
sign_in_request_gone` when it has expired or was already decided.

## 4. The QR code

The payload is a link into the server's own web app, with the code in the
fragment so it is never sent in a request line or logged:

```
<origin>/#/link-device?code=K7QM2XRD&server=<instance_id>
```

- The Cinema apps' scanners read `code` and `server`. They call `claim` on the
  server they are signed in to, and refuse a code whose `server` is not their
  server's `instance_id` ("This code is for a different server").
- The phone's own camera opens the web app at that route, which shows the same
  approval page (after its normal sign-in if needed).
- `<origin>` is the address the new device reached the server on.

## 5. Safety rules

1. **Nothing without an approval.** A token is created only after a signed-in
   person approved this exact request, and only for the device that holds the
   request's secret.
2. **Short-lived, single use.** A request lives 300 seconds from start, and
   an approval must be redeemed inside that window. A redeemed, denied or
   expired request never works again. Rows are pruned by the existing
   housekeeping loop.
3. **Only digests are stored.** The code and the secret are stored as
   SHA-256, like login tokens.
4. **The code alone grants nothing.** Someone who reads the QR code off the
   screen can only offer to sign that screen in as *their own* account.
5. **The approval names the device.** The approver sees the device label, its
   address and whether it is on the same network, with a plain warning when it
   is not: approve only a device that is in front of you. This is the answer
   to the known weakness of device-code flows, a code forwarded by someone
   else.
6. **Bound to one approver.** The first claim binds the request to one
   sign-in. If that sign-in ends before the new device redeems, the request is
   dead.
7. **Guessing is throttled.** Claims need a bearer and are limited per
   account; starts are limited per address and overall.
8. **An independent session.** The new token is a normal sign-in: its own row
   under the account's devices, its own idle expiry, revoked on its own, and
   ended with all the others when the account's password changes.

## 6. Storage

One replicated extension table, `device_sign_ins`, installed like
`playback_handoffs` (a SQLite migration step and an idempotent hiqlite
install), so a request started through one cluster node can be approved and
redeemed through another. A node running a binary older than the table answers
`404` for these routes and the client keeps its password form.

## 7. Where it appears

- **New device:** the sign-in screen of every client, beside the password
  form. The code refreshes itself when it expires.
- **Approver:** "Sign in another device" under Account in Settings on iPhone,
  iPad and Android phones and tablets (camera scan plus typed code), and in
  the web app's profile menu (typed code, and the page the QR link opens).

## 8. Not in this change

- Opening the Cinema app straight from the phone's camera (needs registered
  app links).
- Handing the server address to a device that has not found its server yet.
- Approving from a TV.

## Nearby prompt

A signed-in phone, tablet or browser on the same home network offers the
sign-in without a scan. The new device shows a two-digit number; the signed-in
device shows a card with three numbers and the person picks the one on the new
device. The right pick opens the same approval step a scanned code opens.

### Contract

- `POST /auth/device-sign-ins` accepts `"nearby": true`. When the server can
  prompt for the request it answers with `"match": 47` (10 to 99) beside the
  existing fields; otherwise the field is absent and nothing else changes.
- `GET /auth/device-sign-ins/nearby` (bearer, interactive session) answers
  `{"requests":[{"id","device","expires_in","choices":[12,47,83]}],"poll_after":10}`.
  `requests` holds at most three pending, unclaimed requests the caller may
  be prompted for, oldest first, `choices` ascending. `poll_after` is seconds,
  or `null` when the caller's address can never be prompted and the client
  should stop asking until it next comes to the foreground.
- `POST /auth/device-sign-ins/{id}/claim` with `{"number": 47}` answers as
  `POST /auth/device-sign-ins/claim` does. A wrong number is `409
  sign_in_match_wrong` and closes the request to the nearby prompt for good
  (its QR code and typed code still work). A request the caller may not be
  prompted for, or one that is gone, answered, closed or claimed by another
  sign-in, is `404 sign_in_request_gone`. The sign-in that claimed it may send
  the number again and gets the same answer. The typed-code throttle (`429
  sign_in_code_backoff`) counts wrong numbers too.

### Rules

- The server may prompt only when neither address came through a proxy, neither
  is loopback, the two differ, and both are IPv4 private addresses, or IPv6
  unique-local ones, on one home network. Carrier-grade NAT (100.64.0.0/10),
  Tailscale and public addresses never qualify. Nor do link-local ones, which
  look alike on every link.
- Two addresses are on one home network when a subnet the server itself is on
  holds both. Only the server's own private addresses count, with the subnet
  size they are configured with, and a subnet wider than /16 (IPv6: /48) is
  ignored as too large to be one home. Point-to-point links, such as most VPNs,
  do not count. The interfaces are read at most once a minute.
- When no such subnet holds both, for example because the server runs in a
  container and sees only the container network, or its interfaces cannot be
  read, sharing one /24 (IPv6: one /64) is enough.
- "Through a proxy" includes a proxy in `trusted_proxies` that names the
  client in `X-Forwarded-For`. The prompt acts on the address alone, so it only
  believes the connection itself. Behind any proxy the QR code and the typed
  code are the way in.
- The number and its two decoys derive from the stored code hash, so they are
  stable for the request and nothing new is stored but the opt-in and the
  closed time.
- One guess per request, across the cluster: the claim checks that the prompt
  is open in the statement that makes it, so of several numbers sent at once
  the first to commit decides.
- The listing names the device and never an address.
- Only a wrong number counts against the throttle. A request that is gone, or
  was never on offer to the caller, does not.
- Televisions show the number and never the card. "Not me" hides the card on
  that one device for ten minutes and changes nothing on the server; a setting
  on each device turns the card off.

### Accepted risks

- **An address is all the server has to go on.** Someone on a VPN that hands
  out addresses from the home's own range, or behind a router that rewrites
  their address to a home one, looks like they are at home and cannot be told
  apart.
- **The number can be guessed.** A signed-in member of the household on the
  same network has a 1 in 3 chance per request without seeing the new device's
  screen, and could then sign that device in to *their own* account. The first
  wrong number closes the request to the prompt, wrong numbers are throttled,
  and the device's account menu or settings show whose account it is using.

### Storage

`device_sign_in_nearby (sign_in_id, closed_at)` sits beside `device_sign_ins`
(SQLite v177 and an idempotent hiqlite install) and its rows go with their
requests. A row is written with the request, and only when the server can
prompt for it; `closed_at` is set by the first wrong number.
