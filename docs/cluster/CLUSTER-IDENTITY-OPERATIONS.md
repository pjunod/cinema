# Cluster identity operations — one server, or each node

**Status:** built. The design, and what is not proven, are in
[CLUSTER-IDENTITY-PRESENTATION.md](CLUSTER-IDENTITY-PRESENTATION.md).
**Written:** 2026-12-24.

A cluster presents itself to clients as one server, and can have one address
for the web app. An admin can show its nodes instead, and
change back at any time.

## The switch

Settings → Cluster → Cluster settings → Show individual nodes, or `cluster_present_nodes` in
`PUT /api/v1/settings` (stored as `cluster.present_nodes`). It is off by
default, replicated, and applies on every node without a restart. The public
`GET /api/v1/server` reports it as `present_nodes`.

## What each client sees

| Client or surface | Off (default) | On |
|---|---|---|
| Plex-compatible clients such as Kodi: GDM `Resource-Identifier`, and `machineIdentifier` at `/identity` and `/` | The cluster id on every node: one server | Each node's own id: the nodes, and no cluster row |
| Jellyfin-compatible clients | The cluster id | The same |
| Cinema for iPhone, iPad, Apple TV and Android | One row for the cluster | The same row, with *Choose a node* |
| Bonjour | One record per node, all with the cluster id | The same |
| Web UI | With a public address, that address; without one, each node's own address | Each node's own address |

The cluster id is the replicated `instance.id`, which `GET /api/v1/server`
returns as `instance_id` in both positions. A member's GDM answer always
carries it as `Logical-Identifier`, with the node's own id as
`Node-Identifier`.

After a change, choose the server again in each Plex-compatible client: it now
sees a different identifier.

The cluster's first node keeps the server's own identifier, so clients already
using the server stay on that node. Only nodes that joined later change their
identifier with the switch.

The browser keeps a sign-in per address, so a person signs in once at the
public address, and once more at each node address they use directly.

On a cluster member the web app's header names the node that answered while the
page loaded, by its short hostname, to signed-in users only and in both switch
positions. It is never a node id. A server is a member here exactly when its
GDM answer names a node, so a server outside a cluster shows no label, even
with an `advertise_host`.

## The apps when a node stops

The apps save the cluster, not a node. They also save the node list that
`GET /api/v1/cluster/ingress` gives a signed-in app: committed voters only,
each with the address it publishes for clients ([API.md](../API.md)).

- A read that cannot reach its node moves to another node that answers with the
  same cluster id. A change is never sent twice, so the person may have to
  repeat it.
- An open stream keeps its own recovery; the app does not change node under it.
- A server saved with an `https` address is never recovered over `http`. Give
  every voter HTTPS, or that app has no other node to go to.
- An app pinned with *Choose a node* does not fail over, and names that node
  when it fails. Choosing the server again removes the pin. Turning Show
  individual nodes off stops the pin from applying.

The sign-in token goes only to the address the person signed in to, or to one
that answered with the saved cluster id since the app started. A cluster id is
public, so on an untrusted network enter the address instead of choosing an
announced server.

## The public address

Settings → Cluster → Public address, or `cluster_public_url` in
`PUT /api/v1/settings` (stored as `cluster.public_url`). It is empty by
default, replicated, and applies on every node without a restart. The public
`GET /api/v1/server` reports it as `public_url` while it is set.

It is an `http` or `https` address with an optional port and nothing after it:
`https://cinema.example`. Anything else is refused. An empty value clears it.

**It names an address; it does not create one.** A DNS name, a proxy or a
shared IP must already lead to a node. The patterns are in
[`deploy/cluster-routing/`](../../deploy/cluster-routing/README.md).

### What is redirected

While the address is set and Show individual nodes is off, a browser that opens
the web app at any other host name gets a temporary redirect (302) to the
public address, with the same path and query.

- Only a page load is redirected: a `GET` for the web app's page that accepts
  `text/html`. The API, media, assets, health checks and the Plex and Jellyfin
  facades never are, nor is the book reader inside the native apps.
- **Host names are compared without their ports.** A proxy may pass the public
  port, its own, or none, and the node cannot tell which. A page load at the
  public name on another port or scheme is therefore served where it is, and
  two addresses that differ only by port cannot be told apart.
- **A proxy in front must pass the original `Host` header.** If it sends the
  node's own address instead, the node sends every visitor back to the proxy,
  in a loop. nginx needs `proxy_set_header Host $host;`; HAProxy, Caddy and
  Traefik pass it by default.
- If a node cannot read the setting, it serves the page itself.

### After a save

The card then says whether the address answered as this server, and warns when
its page keeps redirecting to itself because a proxy does not pass the original
`Host`. That warning needs the redirect to be active, so it cannot appear while
Show individual nodes is on; the card then says that the address is not
redirecting. The page asks again on Refresh and after that switch is saved.

The question is asked by the node, not by the browser, so it can differ from
what people see: a self-signed certificate, or a name that resolves only
elsewhere, reads as no answer. The node follows a redirect only to the same
host name, and never from `https` to `http`; an address that moves visitors
anywhere else reads as not answering as this server. It is advice. The address
is saved whatever it says.

### When the address does not work

The redirect hides Settings behind an address that does not open. The API is
not redirected, so clear the address from any running node, with an admin token
in an owner-only file:

```bash
plurxd cluster clear-public-url --token-file /run/secrets/plurx-admin
```

`--server` names another node (default `http://127.0.0.1:32400`), and
`--show-nodes` also turns on Show individual nodes, which stops the redirect
even if an address is saved again. The command needs a running server that can
save settings. To get a token, sign in through `POST /api/v1/auth/login`, which
works at a node's address too.

On a node with built-in HTTPS, run the command on the node, as the server's
user and with the server's `--config`. It follows the node's own redirect on
the loopback address and trusts the certificate the node generated, which it
reads from the data directory. With a certificate you supplied, or where the
published HTTPS port differs from the one on this machine, pass `--server` an
`https://` address that this machine can reach and trust. Neither of those two
cases has been tested.

### Certificates

The server does not add the public host name to the certificate it generates.
Serve an `https` public address in one of these ways:

- a proxy that holds a certificate for the name, which is the usual choice;
- a certificate you supply on every node (`cert_file` and `key_file`);
- the generated certificate, with the public name in the HTTPS card's list of
  names on every node before HTTPS is first switched on. Each node then has its
  own self-signed certificate, and each must be trusted separately.

[OPERATIONS.md](../OPERATIONS.md) covers HTTPS and replacing a certificate.

## Renaming the server

- GDM's `Name:` follows a rename without a restart.
- A Bonjour record follows a rename only after that node's process restarts.

If a node cannot read its own copy of the settings, GDM keeps answering with
the last known name and switch position, and logs one warning until it recovers.

## A server that never joined a cluster

A public address works there too. That server's Cluster page holds its card and
Show individual nodes, which changes no identifier there but still stops the
redirect. Its GDM answer keeps the legacy
single-record format with no `Logical-Identifier` or `Node-Identifier`. `Name:`
is the current server name, so those bytes change when the server is renamed.
