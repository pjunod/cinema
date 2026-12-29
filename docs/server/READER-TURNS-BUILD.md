# Reader turns — share a full disk's background readers between kinds of work

**Status:** open, being built · **Effort:** E-FEC6AF02B6 · **Written:** 2026-12-23 ·
**Verified against:** `main @ 2648e008f`

Companion to [the lease table](SOURCE-LEASE-TABLE-AND-NODE-CAPACITY-BUILD.md)
(what a reader lease is) and [the local claim verdict](../cluster/CLAIM-LOCAL-VERDICT-BUILD.md)
(how a worker learns that a claim would be refused).

## 1. The problem

Background work may hold a limited number of source readers per storage root
or domain. When a reader frees, the first worker to poll takes it. Nothing
shares readers between kinds of work.

Measured on the fleet on 2026-12-23, on a domain limited to one reader:

| Observation | Value |
|---|---|
| Index backlog waiting on that domain | 931 files, 7.9 TB. All 27 sampled requests, spread over the queue, were refused `source_io_capacity` |
| Holder | one `dv_refit`, reading 22–36 MB/s |
| Index builds proposed on three nodes, 49 to 78 minutes after they started | 0 |
| Queued index builds, 11:16 to 16:32 | 537 → 645 |
| Other disks | no reads |

Dolby Vision workers poll about every 5 s and index workers back off to 30 s,
so the Dolby Vision lane nearly always wins the free reader. A full refit can
hold it for hours.

Two causes were ruled out. Interrupted requests that keep their lease to
expiry plus grace left readers idle for under 1 % of a two-hour sample. No
kind was starved on disks that had a reader free.

## 2. The rule

Three groups of the Activity page take turns: `analysis` (index requests,
chapter markers, index builds and soundtrack comparison, but not `media_probe`), `dv` (title scans,
refits, levels scans, HDR10+) and `subtitles` (extraction, transcription and
translation).

The other groups are neither charged nor refused. Library scans have a turn
mechanism of their own (`dispatch_turn_*`). Output preparation learns of work
only when a reader is already free, so it could not ask for its turn, and it
keeps today's first-come rule, except for its soundtrack checks (§2.1) and
while a read of §2.1 or §2.2 waits. A probe of a new file takes seconds and may
already interrupt Dolby Vision work, so it is outside too.

1. **Want.** A worker that is ready to run, and whose due work is refused only
   because readers are taken or it is not its turn, records a want for its
   group on the blocking key. A want lasts 60 s. It is rewritten only when it
   is older than 20 s, whichever node sees it. A node asks only for a job it
   can make itself. It looks through 128 waiting jobs per key in one pass and
   goes on from there in the next, so jobs no node can make any more (their
   recipe has changed) do not hide the ones behind them.
2. **Service.** While any other group wants a key, a group is charged for the
   time it holds a reader on it: 10 s at the start, then the time since the
   last renewal at each renewal. When no group wants the key, its service
   records are cleared.
3. **Turn.** A background claim by group G on a key is refused (`turn`) while
   another group wants that key and has been charged less than G. The same
   holds when a paused job of G asks for its reader back (rule 5).
4. **Slice.** A full `dv_refit` that has held its lease for 20 minutes yields
   when it is another group's turn, once it has kept at least one new scene.
   It resumes from there. The kept scenes are on that node's disk, so for two
   hours after any interruption that kept some, the other nodes leave the job
   to it. No other kind is interrupted.
5. **Paused work.** A job that stops for a viewer gives its reader up and keeps
   its process, its claim and its node's heavy lane. Once no viewer is in its
   way it asks for the reader back, about four times a second. While the reader
   is taken, or it is another group's turn, it stays paused and its group wants
   the key, as a queued job's does. A refusal is decided on the node's own copy
   of the store and writes nothing but that want. Going on is not a start, so
   it is not charged one. The read up to a pause is charged at the pause. The
   wait does not count against the job's own time limit. A soundtrack check
   (§2.1) does not hold a paused job back: it may be waiting for the very slot
   that job keeps. A play's copy index (§2.2) needs no slot and does, while its
   worker was at work on it within the last 60 s.

Work a viewer is waiting on ignores the rule. A job an administrator moved to
the front is still background work and waits its turn, within the bounds
below. The reader limits do not change.

### 2.1 Soundtrack checks

`audio_packet_prepare` and `split_true_hd_prepare` read a whole file once so
that later starts can copy its surround soundtrack instead of converting it.
A viewer's start queues them for one node. Measured on 2026-12-24: two checks
on the domain of §1 made no attempt in more than two hours.

They ask for a reader under a want group of their own, `soundtracks`. The
installed triggers do not know that group, so a check is never charged and its
claims are never refused. The group's charge is what the copy indexes of §2.2
have read. The rules that keep it from taking more than a turn
are therefore on the asking side:

- **Who asks.** Only the node a check is meant for, when the check is due and
  unpaused. It asks also while its own background slot is taken, because the
  job in that slot may be the one that holds the reader. It then queues for
  the slot and renews its want every 20 s, so the end of that job hands it
  both. A check writes a want only while the reader is taken
  or it is not its group's turn, so a node that
  cannot use the reader in time keeps it idle for at most 60 s before other
  work gets it.
- **Level.** When the group starts to wait on a key, it joins at the charge of
  the least-served group already waiting there, or of the most-served group
  when none waits, or at its own charge if that is higher. Refreshing the want
  does not move it. Once the groups at
  that level have read and been charged, it is the check's turn at the latest.
  The want and the level are one transaction. Joining at zero would hold every
  other group at the same 30-minute cap and erase their turns among themselves.
- **One at a time.** No check asks while another check reads from the key, so
  nothing is kept for a second one when the first ends. A second one may still
  win a free reader first, as output preparation always could.

After a play's index has read, the group is behind by that time, at most the
30-minute cap. A check then still takes a reader it finds free, but the other
groups give way to it only once they have been served as much.

A check is not sliced, so it holds the reader for one read of the file, within
the job's own wall limit.

### 2.2 The copy index a play asked for

A play whose title has no copy index asks for one under a coordination request
(`local-play…`). Its worker claims the request without a reader and then asks
for the reader, once for the read that fills the index and once for the
whole-file check. Until 2026-12-26 it recorded no want, so every reader that
freed went to work that had asked. Measured that day with nobody watching: 12
such requests for seven titles, refused up to 3,944 times in 31 hours. On the
domain limited to one reader, the reader passed from output preparation to
subtitles meanwhile.

It now asks in the group of §2.1, under the same rules (level, one at a time
across both kinds of read and all nodes), whenever the reader is refused and
playback does not hold the disk. Two rules are its own:

- **Its turn.** Its reads are charged to the group of §2.1, not to
  `analysis`. The installed triggers charge every request's lease to
  `analysis`, and their text cannot change, so the transaction that starts or
  renews the lease moves the charge: it puts `analysis` back to what it was
  and adds the same time to the group of §2.1. Until 2026-12-28 it stayed with
  `analysis`: on the domain limited to one reader, plays' indexes held the
  reader in 114 of 180 samples while two ordinary index builds finished and
  1,156 waited, because the plays had used up their turns.
- **It waits its turn.** While any other group wants the reader, `analysis`
  included, an index starts only if its group wants it too and is the
  least-served. One that did not wait asks once the reader is taken or
  its group is behind. It does not ask while the reader is free and it is not
  behind: a start refused for another reason would then keep the reader from
  everyone. It waits until one of the others reads, or at most 60 s
  and its own next look. The start of the read
  deletes the want, so a short read does not leave it to the next play.
- **Its charge stays.** When the group starts to wait again it joins at the
  level of §2.1 or at its own charge, whichever is higher. Without that, a row
  of plays would re-enter level with the least-served group every time.
- **Slices.** Both reads give the reader up after 20 minutes when it is
  another group's turn. The fill ends at the next segment boundary and keeps
  its rows in memory; the whole-file check goes on from its checkpoint on
  disk, and is not sliced on a node that has nowhere to keep one. The rest is
  read on a later turn, and no attempt is charged. Going on needs a seek. Where
  the file cannot be entered there, it is read once more from its start, in one
  read that, once begun, gives way to nothing, not even to requested subtitles.
- **Output preparation waits.** Preparation is never charged, so one job after
  another could keep the disk. While a read of this group wants the reader and
  it is its turn, a preparation without a viewer does not start on that disk.
  While the read waits for groups that were served less, a preparation may
  take a free reader first, as it may from those groups. Preparation needs
  no turn back: no want is written while a read of this group runs.

The worker polls every 5 to 30 s and leaves a busy request alone for the
configured interval, at most 20 s, so a want does not lapse while the request
waits.

## 3. Bounds

| Bound | Value |
|---|---|
| Turn unit | milliseconds of reader time per key |
| Turn bound | a wanting group gets the next free reader for which it is the least-served; the wait is the longest running hold (a 20-minute slice plus one scene, or one unsliced job) per group ahead of it, plus one poll of at most 30 s |
| A play's index (§2.2) | for each slice of its two reads: the hold running when it first asks, then until the groups that wait have been served as much as its own group, at most the 30-minute cap plus one hold for each, plus one poll of at most 30 s. Preparations that take a free reader before those groups do are not charged and add their reads to that wait, which has no bound of its own while they win every time. A slice is 20 minutes plus a poll of at most 30 s and one segment, and a read that nobody else waits for is not cut. A group that starts to wait later without any charge may read until it is level: up to the 30-minute cap plus one hold. Preparations do not fit in once it is its turn. The bound does not hold while a subtitle job a user asked for is due on the same reader: the index gives way to it before it asks, so its want can lapse. The reads of §2.1 and §2.2 share one place in the round and keep no order among themselves, so with k of them waiting the last may wait k rounds |
| An ordinary index build | the turn bound above. A play's index costs it nothing but the slice that is running (the whole read, for a file check on a node with nowhere to keep a checkpoint and for a file that cannot be entered where a slice ended), and is one group ahead of it at most |
| Idle bound | a free reader is withheld from a ready worker for at most 60 s, when the group it was kept for has stopped asking or cannot use it. That includes a job that needs a second key which stays full, possible only where a root allows fewer readers than its domain |
| Paused wait | a paused job goes on once the wanting groups that were charged less reach its group's charge: at most the 30-minute lead and one running hold for each. It waits at most 60 s for a group that has stopped asking. For a play's index (§2.2) it waits for one slice of its read, or 60 s if that read never starts. A play that did not ask within the last 60 s, as after a longer pause, does not hold it back. Its node's heavy lane does no other work meanwhile; giving the lane up would throw away what the job has read |
| Banked service | no group's charge stays more than 30 minutes above that of the least-served other group that waits. It is enforced for every group at each charge, so a long hold, or a group that starts waiting late, is not repaid with hours of exclusion |
| Failed start | a start that fails is charged 10 s and any renewals it reached; it renews its want only if a capacity refusal is again its only obstacle |
| Writes | at most one small write per group, key and 20 s, and one for each pause to charge its read, and only while a reader is contended |

A kind that is paused, not due, has no demand, or has no worker able to run it
records no want and so reserves nothing.

## 4. Storage

Two tables and two triggers, added by migration on SQLite and by an idempotent
install step on Hiqlite. The names start `reader_turn_`: older binaries
compare every object named `source_lease*` and `dispatch_turn_*` with their own
text and refuse to start on a difference.

- `reader_turn_wants(resource_key, grp, wanted_at_ms)`
- `reader_turn_service(resource_key, grp, served_ms)`
- `reader_turn_start` and `reader_turn_charge`, after a lease starts and after
  it is renewed. They use only the lease's own
  timestamps, so every replica computes the same result.

The generic `source_io` key overlaps every root and is exempt.

**Rolling upgrade.** Older binaries are charged, because the trigger runs for
any writer. They neither record wants nor obey turns until they are upgraded, and their
output preparation does not wait for a play's index (§2.2).
Binaries from before 2026-12-28 charge a play's index to `analysis`, do not
slice it, and put the group of §2.1 back to the least-served level when they
ask; until all are upgraded an ordinary build may wait as it did before.
Binaries from before rule 5 obey turns on a claim, but take a reader back
without one and record no want for paused work.
A voter installs the tables when it starts on the new binary. A learner that
starts on it first refuses to open the store until a voter has, as it does for
the HDR10+ extension.

## 5. Proof

- Store contract tests on both backends: a waiting group gets the next reader;
  service is charged by time; the cap; expiry of a want; a viewer's claim; a
  second key; no want from paused or not-due work.
- A soundtrack check gets a turn, one at a time, and the other groups keep
  theirs; its worker asks on a full disk, also while its node's slot is taken.
- A play's index gets the next reader after a preparation and one Dolby Vision
  job, and a second play's index does not pass over waiting work, also after a
  short read. A preparation with a viewer of its own does not wait.
- A play's index is charged to its own group at its start and at each renewal,
  also with nobody but an index build waiting, and leaves `analysis` as it was;
  it is due to stop after its slice only when another group's turn is due.
- A paused job waits for a play's index, also between two of its attempts, and
  not for a soundtrack check.
- The verdict and the claim agree on `turn`.
- A refit past its slice yields only with a new scene kept and another
  group's turn due.
- In production: `plurx_background_claim_skipped_total{reason="turn"}` moves,
  index builds complete on the limited domain while Dolby Vision work is
  queued, and the index queue falls.
