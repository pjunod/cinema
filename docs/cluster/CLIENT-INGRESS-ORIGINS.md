# Client ingress origins — the node list apps are given

**Status:** built

Slice 2 of the cluster identity presentation design (pull request 2943). The
response shape is in [API.md](../API.md); running the cluster is in
[OPERATIONS.md](../OPERATIONS.md#cluster-ingress-drain-and-recovery).

## The list

`GET /api/v1/cluster/ingress` gives signed-in native clients the origins they
can use when one node is down:

- the answering node first, when it is a voter, even if it cannot read the
  roster;
- then the other committed voters heard from recently, at most eight in all;
- each with its host name as a label, never a node id.

Learners are never listed, and a standalone server answers with empty lists.
Two nodes that publish the same origin are listed once.

The list is never given to an unauthenticated caller: `/api/v1/server`, which
clients probe without a credential to identify an unknown server, does not
carry it.

## Each node's client origin

Every node publishes its own client origin when it starts:

- `cluster.client_url`, when set: an http(s) origin with no path;
- otherwise, with HTTPS enabled, `https://<advertise_host>:<HTTPS port>`, where
  the port is `PLURX_HTTPS_REDIRECT_PORT` when that is set;
- otherwise `http://<advertise_host>:<server port>`.

A node with neither `client_url` nor `advertise_host` publishes nothing and is
not listed. An `advertise_host` that forms no valid origin also publishes
nothing, and logs a warning at startup.

Set `client_url` when clients reach the node by another name or port than the
cluster does: `advertise_host` is a container name, a private interface or a
management VLAN, the HTTP port is remapped, or a supplied certificate names
something else. A change to any of these, HTTPS included, takes effect at the
node's next restart.

```toml
[cluster]
advertise_host = "10.42.1.5"
client_url = "https://media1.lan:32443"
```

`cluster.artwork_url` is no longer given to clients. It is only the base other
nodes use to fetch this node's artwork.

## The generated certificate

A generated certificate names the stored `sans` and, when it is set,
`cluster.advertise_host`, because the node's client origin does. The stored
`sans` do not show that extra name; the active certificate's names do, and its
common name records it. A host that cannot be a certificate name, or is longer
than 64 bytes, is not added. Neither is the host of `cluster.client_url`: list
it in `sans`.

Setting, changing or clearing `advertise_host` later never stops HTTPS and
never replaces the certificate. When the client origin is this node's HTTPS
listener and the generated certificate does not name its host, the node logs a
warning with the remedy at startup. Adding or removing a stored SAN does
require replacement.

Generated certificates retain the exact leaf and key through restart and
off/on. They last 365 days and never renew silently. To replace one, because it
expires, its SANs change or it predates the advertised host:

1. Stop the service.
2. If the SANs change, edit the stored SANs and any controlling environment
   value, and increment the local revision.
3. Securely back up and remove `https/identity.pem`, then restart. Removing
   only the identity recreates the stored SANs plus the current
   `cluster.advertise_host`.
4. Verify the replacement public fingerprint and explicitly re-trust its
   certificate.

Never install or distribute the combined private bundle as a public trust
certificate; the admin download exports only the loaded public chain.

## Upgrade order

Upgrade voters before learners, as for a schema change. Client origins live in
a new membership table, `cluster_node_client_origin`, that does not raise the
schema version. A learner that needs a membership table or column no voter has
installed yet refuses to start and names it in a warning; it starts once a
voter is upgraded.
