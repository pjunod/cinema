# Audio source-copy proof

**Status:** built — landed in parts under effort E-7C1CCB6AAD.

Part of [AUDIO-TRANSPORT-PARITY-PLAN.md](AUDIO-TRANSPORT-PARITY-PLAN.md) 3.1.
A companion rendition may copy a source soundtrack only when a census of its
packets proves the whole track. This page says where that proof comes from,
how long it lasts and when a start may do without it.

## Long-form sources

A timed-out two-second packet probe on a 46-minute
Matroska episode returned 2,468 of roughly 87,400 expected E-AC-3 packets.
A partial census cannot justify sending a source copy. When the bounded
probe has not finished at an advisory share of the startup deadline, or
overflows, a Unix cache node requests a local packet proof. Only a verified
proof replaces the bounded probe; a queued or failed job never does. The
foreground keeps its existing startup deadline and fallback. A fresh start
that can deliver another form also stops its probe early: once packets have
arrived for 250 ms, a pace at least four times too slow for the rest of the
window ends the read, because it would time out anyway. An issued layout has
no other form, so its read is never stopped early. A whole-file
read that exceeds the worker's wall limit fails for a day, not an hour. The
idle soundtrack worker shares one admission slot with TrueHD preparation.
It reads the held source under the background job budget and applies
the same whole-packet, edit, payload and clock checks. A compact record
stores each packet's hash and size under a 32 MiB per-track bound. The
normal 64 MiB per-title proof allowance still applies.

## Issued layouts reproduce

A layout that promises a source copy is sealed
to that proof, so recovery has no other form to deliver. The process keeps
each census it proves in the foreground (least recently used first out,
64 MiB in all), and a replay on the same node reads it back. A replay
without a kept proof loads the prepared one, or reads the packets, within its
own request deadline, not the two seconds a fresh start allows itself before
falling back. Requests for one track take turns, so they share one
finished read; one that was stopped or timed out leaves the next to try. A
read that fails part way proves nothing, even when the probe exits cleanly.
A long-form layout replayed when no reachable node holds a prepared proof can
still be refused.

## How long a stored proof lasts

A prepared proof lasts as long as its file stays in the playback cache. A
completed job writes a receipt beside its result, named by the demand key,
and a later start finds the result through it. The job's row is not enough:
the queue keeps settled rows for at most seven days, and drops the oldest
within hours once the table is full. The receipt authorizes nothing by
itself. The result it names is verified like one named by the row, and only
a completed job writes one. A receipt is removed once its result has left
the cache. TrueHD preparations keep receipts too.

The packet proof's key leaves out the source's device number, which belongs
to the mount: a remount or reboot changes it while the file stays the same.
The inode, size and nanosecond timestamps still have to match, and the
worker compares the full identity before and after it reads. A job queued
before a remount reads the same file under its new number.

## Proofs from another node

The key names no node, so members that read one shared file ask for the same
proof. A start that finds none in its own cache asks the reachable media
workers for it, four at a time, before it starts its own bounded probe. It
gives them at most a quarter of its window, 500 ms of a fresh start's two
seconds. When every node answers that it has none, that is one round trip. A
member answers only from its cache: it opens no source and starts no work. The
asking node checks the answer against its witness and keeps it in memory; the
encoder still verifies every packet it emits. A file whose inode or
timestamps differ between two nodes has a different key on each, and each
node then prepares its own proof. TrueHD preparations are not shared.

## What a stored proof must match

A later start checks the completed result, source object, stream ordinal and
index, codec, layout width, clock, origin, engine and digest. A different
source or damaged cache cannot supply proof. The encoder still verifies
the child and init before publication. An issued layout remains exact.
This does not qualify a new codec, an edited track or a new player.
