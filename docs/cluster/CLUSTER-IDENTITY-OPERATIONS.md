# Cluster identity operations — one server, or each node

**Status:** built — slice 1 of
[CLUSTER-IDENTITY-PRESENTATION.md](CLUSTER-IDENTITY-PRESENTATION.md), which
owns the design and the slices still open. **Written:** 2026-12-24.

A cluster presents itself to Plex-compatible clients as one server. An admin
can show its nodes instead, and change back at any time.

## The switch

Settings → Developer → Show individual nodes, or `cluster_present_nodes` in
`PUT /api/v1/settings` (stored as `cluster.present_nodes`). It is off by
default, replicated, and applies on every node without a restart. The public
`GET /api/v1/server` reports it as `present_nodes`.

## What each client sees

| Client or surface | Off (default) | On |
|---|---|---|
| Plex-compatible clients such as Kodi: GDM `Resource-Identifier`, and `machineIdentifier` at `/identity` and `/` | The cluster id on every node: one server | Each node's own id: the nodes, and no cluster row |
| Jellyfin-compatible clients | The cluster id | The same |
| Cinema's own apps, through Bonjour | One record per node, all with the cluster id | The same |
| Web UI | A sign-in for each node address | The same |

The cluster id is the replicated `instance.id`, which `GET /api/v1/server`
returns as `instance_id` in both positions. A member's GDM answer always
carries it as `Logical-Identifier`, with the node's own id as
`Node-Identifier`.

After a change, choose the server again in each Plex-compatible client: it now
sees a different identifier.

The cluster's first node keeps the server's own identifier, so clients already
using the server stay on that node. Only nodes that joined later change their
identifier with the switch.

## Renaming the server

- GDM's `Name:` follows a rename without a restart.
- A Bonjour record follows a rename only after that node's process restarts.

If a node cannot read its own copy of the settings, GDM keeps answering with
the last known name and switch position, and logs one warning until it recovers.

## A server that never joined a cluster

The switch changes nothing it presents. Its GDM answer keeps the legacy
single-record format with no `Logical-Identifier` or `Node-Identifier`. `Name:`
is the current server name, so those bytes change when the server is renamed.
