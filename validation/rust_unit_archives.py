"""Keep the Rust unit test archives short-lived on the forge.

Each lane run builds one cargo-nextest archive of the test binaries it needs
(`rust-units-archive-<run>`, about 1 GB) and its shards download it. When a
test failed, the merge-base check downloads it too, to run the failures again
at the head; it builds only the merge-base's tests itself. Left to the
artifact retention, every archive stayed on the forge for a day or more,
which on a busy day was 60-120 GB of the forge's disk.

Two commands bound that:

- `drop --run-id N` runs in the verdict once every planned test ran and none
  failed. No shard will be rerun, so the run's archive goes at once.
- `sweep` runs in every verdict and drops any archive older than
  MAX_AGE whose run has finished and stayed finished for RERUN_GRACE. That
  covers runs that failed or were cancelled. A run still in progress (shards
  queued for hours, or a failed shard being rerun) keeps its archive.

Both use the job token and never fail the job: a forge that refuses a
delete only means the archive waits for its retention to expire.
"""

import argparse
import datetime
import json
import re
import sys
import time
import urllib.error
import urllib.request

from validation import rust_units as ru

ARCHIVE = re.compile(r"rust-units-archive-[0-9]+")
# Long enough to rerun a failed shard; the user-set ceiling is "a couple of hours".
MAX_AGE = datetime.timedelta(hours=2)
# Every verdict sweeps, so on a working day an archive is seen several times before
# it is this old. One whose run settles later, or that no sweep reached in time,
# waits for its retention (about a day) instead.
SCAN_BACK = datetime.timedelta(hours=24)
# Seconds one sweep may take. The lane's result waits for the verdict job, and a
# busy forge has needed 6 s a page. What one sweep does not reach, a later one may.
DEADLINE = 90
# A run in one of these states is over; any other (waiting, blocked, running) is not.
FINISHED = {"success", "failure", "cancelled", "skipped"}
# After a run stops, the lane relabels and reruns its failed shards within
# minutes, which reopens the run; this is the margin before a sweep may act.
RERUN_GRACE = datetime.timedelta(minutes=30)
PAGE = 50
# Forge requests one invocation may make: listing pages plus deletes.
BUDGET = 400


class ArchiveForge(ru.Forge):
    """The read-only CI client plus the one write this module needs."""

    def __init__(self, root, repository, token, budget=BUDGET):
        super().__init__(root, repository, token, budget)

    def delete_artifact(self, artifact_id):
        ru.require(self.budget > 0, "CI API request budget exhausted", ru.NotAdopted)
        self.budget -= 1
        ru.require(isinstance(artifact_id, int) and artifact_id > 0, "invalid artifact id")
        request = urllib.request.Request(f"{self.root}/actions/artifacts/{artifact_id}",
                                         headers={"Authorization": "token " + self.token}, method="DELETE")
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                return response.status
        except urllib.error.HTTPError as error:
            if error.code == 404:
                return 404
            raise ru.NotAdopted(f"HTTP {error.code} deleting artifact {artifact_id}") from None
        except OSError as error:
            raise ru.NotAdopted(f"{type(error).__name__} deleting artifact {artifact_id}") from None


def forge_from_environment():
    import os
    return ArchiveForge(os.environ["GITHUB_API_URL"], os.environ["GITHUB_REPOSITORY"],
                        os.environ.get("GITHUB_TOKEN", ""))


def _created(artifact):
    return datetime.datetime.fromisoformat(artifact["created_at"].replace("Z", "+00:00"))


def _artifacts(body):
    # Forgejo answers with a list; GitHub's shape wraps it.
    return body if isinstance(body, list) else body.get("artifacts", [])


def _run_settled(forge, run_id, now):
    """True once the run finished long enough ago that the lane will not rerun a shard.

    A rerun of a failed shard reopens the run (it is waiting or running again),
    so an archive is never taken from under a shard that will still read it.
    Any doubt (an API error, an unknown status) keeps the archive.
    """
    try:
        run = forge.get(f"/actions/runs/{run_id}")
    except ru.NotAdopted:
        return False
    if run.get("status") not in FINISHED or not run.get("stopped"):
        return False
    stopped = datetime.datetime.fromisoformat(str(run["stopped"]).replace("Z", "+00:00"))
    return now - stopped > RERUN_GRACE


def sweep(forge, now, max_age=MAX_AGE, scan_back=SCAN_BACK, deadline=DEADLINE, clock=time.monotonic):
    """Drop unexpired archives older than max_age whose run has settled. Returns the dropped ids.

    Listing gets two thirds of the deadline, so what it found is still dropped.
    """
    started = clock()
    candidates = []
    page = 1
    while clock() - started < deadline * 2 / 3:
        try:
            artifacts = _artifacts(forge.get("/actions/artifacts", {"limit": PAGE, "page": page}))
        except ru.NotAdopted:
            if not candidates:
                raise
            break  # drop what the earlier pages showed
        if not artifacts:
            break
        for artifact in artifacts:
            if (ARCHIVE.fullmatch(artifact["name"]) and not artifact.get("expired")
                    and now - _created(artifact) > max_age):
                candidates.append(artifact)
        # The list is newest first: once a page reaches past scan_back, stop.
        if now - _created(artifacts[-1]) > scan_back:
            break
        page += 1
    # Listed first and deleted after, so deleting never shifts the pages being read.
    dropped = []
    # Oldest first: they leave the scanned window soonest.
    for artifact in reversed(candidates):
        if clock() - started >= deadline:
            break
        run_id = int(artifact["name"].rsplit("-", 1)[1])
        if _run_settled(forge, run_id, now) and forge.delete_artifact(artifact["id"]) in (200, 204):
            dropped.append(artifact["id"])
    return dropped


def drop(forge, run_id):
    """Drop the archive of one run. Returns the dropped ids."""
    ru.require(isinstance(run_id, int) and run_id > 0, "invalid run id")
    name = ru.ARTIFACT_ARCHIVE.format(run=run_id)
    dropped = []
    for artifact in _artifacts(forge.get("/actions/artifacts", {"name": name})):
        if artifact["name"] == name and not artifact.get("expired"):
            if forge.delete_artifact(artifact["id"]) in (200, 204):
                dropped.append(artifact["id"])
    return dropped


def main(argv=None, now=None, forge=None):
    parser = argparse.ArgumentParser(prog="python3 -m validation.rust_unit_archives",
                                     description=__doc__.split("\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("sweep", help=f"drop archives older than {MAX_AGE}")
    p = sub.add_parser("drop", help="drop one run's archive")
    p.add_argument("--run-id", type=int, required=True)
    args = parser.parse_args(argv)
    try:
        forge = forge or forge_from_environment()
        if args.command == "sweep":
            dropped = sweep(forge, now or datetime.datetime.now(datetime.timezone.utc))
        else:
            dropped = drop(forge, args.run_id)
    except (ru.UnitsError, ru.NotAdopted, KeyError, ValueError, json.JSONDecodeError) as error:
        # A refused delete leaves the archive to its retention; it never fails CI.
        print(f"::warning::rust_unit_archives {args.command}: {error}", file=sys.stderr)
        return 0
    print(f"rust_unit_archives {args.command}: dropped {len(dropped)} archive(s)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
