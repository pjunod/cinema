# Plex Source promotion: `const MIGRATIONS`

Claude reviewed this for E-F9EFF0DDC0, over several merges of `main` up to
2026-12-31. The entries are in the order they were written; a later one replaces
an earlier one where the migration numbers differ. This is a source review:
nothing was executed for it.

Plex source connector T1 drift on 018aed67c against 6b3b3e4a1. The only change
to const MIGRATIONS appends v153, which creates the unrelated plex_accounts
table. Every background-jobs schema entry the model cites, including the
RETENTION_SCHEMA anchor, is unchanged and still matches once. The model and
configuration semantics are unchanged. Claude reviewed the Plex source
connector T2 drift: const MIGRATIONS appends only v154 (sharing_plex_imports)
and v155 (sharing_plex_sessions), two tables unrelated to background jobs. The
cited background-jobs entries and their RETENTION_SCHEMA anchor are unchanged.
Plex source connector T3a drift: const MIGRATIONS appends only v156
(plex_server_epochs), a table unrelated to background jobs; the cited entries
and the RETENTION_SCHEMA anchor are unchanged. Plex fix(plex) start-gaps
drift: const MIGRATIONS appends only v157 (ADD COLUMN player_key on
sharing_plex_sessions), unrelated to background jobs; the cited entries and
the RETENTION_SCHEMA anchor are unchanged. Plex T3b-3c successors drift: const
MIGRATIONS appends only v158 (ADD COLUMN predecessor on
sharing_plex_sessions), unrelated to background jobs; the cited entries and
the RETENTION_SCHEMA anchor are unchanged. Plex T4b viewer-accounts drift:
const MIGRATIONS appends only v159 (ADD COLUMN playing_account_uuid on
sharing_plex_sessions), unrelated to background jobs; the cited entries and
the RETENTION_SCHEMA anchor are unchanged. Merging main into
effort/plex-source puts main's v152 (personal access tokens, reviewed above on
main) ahead of the Plex entries, so the Plex migrations described here are
renumbered v153-v159; const MIGRATIONS gains only those entries and no
background-jobs entry or RETENTION_SCHEMA anchor changes. Main sync for
E-F9EFF0DDC0 keeps main's command dispatch at v160 and the Activity later-run
indexes at v159, and appends the independent Plex accounts, imports, sessions,
epoch, player key, predecessor and playing-account migrations at v161-v167.
The background-job migration entries and retention anchor keep their order and
definitions. The Plex promotion keeps the published v165 waiter consumer index
and appends the seven Plex migrations at v166 through v172. Existing queue
statements and modeled transitions retain their prior order and semantics. The
latest Plex promotion preserves the published v166 Dolby Vision active-area
table and its file trigger and appends the seven Plex migrations at v168
through v174. The cited queue migrations keep their original order and
statements. This Plex promotion merge keeps main's published v168 through v179
(maintenance indexes, watch signals, binge plans, history sweep version 3,
device sign-ins, speech engine receipts, reader turns and queue upkeep) and
appends the seven Plex migrations at v181 through v187. No queue migration
entry or RETENTION_SCHEMA anchor changes.

The Plex promotion merge of main e784e43d11 keeps main's published v181 (the
analysis trigger reviewed above) and appends the seven Plex migrations at v182
through v188. They create or extend Plex tables only and name no
background-jobs table, waiter or trigger, so both reviews stand and the model
is unchanged.

The Plex promotion merge of main 7ee5ae144e keeps main's published v182
(dv_lost_conversions, reviewed above) and appends the seven Plex migrations at
v183 through v189. They create or extend Plex tables only and name no
background-jobs table, waiter or trigger, nor any library, item or file row
the v182 triggers read, so every review stands and the model is unchanged.
