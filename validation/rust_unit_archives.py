"""Keep the Rust unit test archives short-lived on the forge.

Each lane run builds one cargo-nextest archive of the test binaries it needs
(`rust-units-archive-<run>`, about 1 GB) and its shards download it. Nothing
else reads it: the merge-base check of failures builds its own. Left to the
artifact retention, every archive stayed on the forge for a day or more,
which on a busy day was 60-120 GB of the forge's disk.

Two commands bound that:

- `drop --run-id N` runs in the verdict once every planned test ran and none
  failed. No shard will be rerun, so the run's archive goes at once.
- `sweep` runs in every archive job and drops any archive older than
  MAX_AGE. That covers runs that failed, were cancelled or never reached
  their verdict, while still leaving time to rerun a failed shard.

Both use the job token and never fail the job: a forge that refuses a
delete only means the archive waits for its retention to expire.
"""

import argparse
import datetime
import json
import re
import sys
import urllib.error
import urllib.request

from validation import rust_units as ru

ARCHIVE = re.compile(r"rust-units-archive-[0-9]+")
# Long enough to rerun a failed shard; the user-set ceiling is "a couple of hours".
MAX_AGE = datetime.timedelta(hours=2)
# The upload asks for two days of retention, so nothing older can exist.
SCAN_BACK = datetime.timedelta(hours=50)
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


def sweep(forge, now, max_age=MAX_AGE, scan_back=SCAN_BACK):
    """Drop every unexpired archive older than max_age. Returns the dropped ids."""
    dropped = []
    page = 1
    while True:
        artifacts = _artifacts(forge.get("/actions/artifacts", {"limit": PAGE, "page": page}))
        if not artifacts:
            return dropped
        for artifact in artifacts:
            age = now - _created(artifact)
            if (ARCHIVE.fullmatch(artifact["name"]) and not artifact.get("expired")
                    and age > max_age):
                if forge.delete_artifact(artifact["id"]) in (200, 204):
                    dropped.append(artifact["id"])
        # The list is newest first: once a page reaches past the retention, stop.
        if now - _created(artifacts[-1]) > scan_back:
            return dropped
        page += 1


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
