"""Write an exact-tree receipt for a completed effort qualification run."""

from __future__ import annotations

import argparse
import base64
import json
import os
import re
from pathlib import Path
import subprocess
import sys
from typing import Mapping
import urllib.parse
import urllib.request


class QualificationError(ValueError):
    """The workflow metadata cannot prove a complete qualification."""


REQUIRED_JOBS = frozenset(
    {
        "scope",
        "mobile_version",
        "preflight",
        "rust",
        "cluster_store",
        "cluster_topology",
        "cluster_transport_recovery",
        "cluster_wal",
        "cluster_daemon",
        "web_layout",
        "vod_web",
        "android_jvm",
        "apple",
        "android_device",
        "package_smoke",
    }
)
FIRST_WORKFLOW_RUN_ATTEMPT = "1"


def promotion_ref(ref: str) -> bool:
    """Only the established promotion branch families can bind qualification."""
    return bool(re.fullmatch(r"[A-Za-z0-9._/-]+", ref)) and (
        ref.startswith("effort/") and len(ref) > len("effort/")
        or ref.startswith("integration/")
        and ref.endswith("-into-main")
        and len(ref) > len("integration/-into-main")
    )


def manual_binding(
    environment: Mapping[str, str],
    pull_request: Mapping[str, object],
    head_tip: str,
    base_tip: str,
    tested_sha: str,
    base_is_ancestor: bool,
) -> dict[str, object]:
    """Validate authenticated API facts; inputs alone never establish PR context."""
    repository = environment.get("GITHUB_REPOSITORY", "")
    number = environment.get("PLURX_PROMOTION_PR", "")
    expected_head = environment.get("PLURX_PROMOTION_HEAD_SHA", "")
    expected_base = environment.get("PLURX_PROMOTION_BASE_SHA", "")
    if environment.get("GITHUB_EVENT_NAME") != "workflow_dispatch":
        raise QualificationError("manual qualification requires workflow_dispatch")
    if environment.get("GITHUB_RUN_ATTEMPT") != "1":
        raise QualificationError("manual qualification requires the first run attempt")
    if not number.isdecimal() or int(number) <= 0:
        raise QualificationError("promotion PR must be a positive integer")
    if not all(re.fullmatch(r"[0-9a-f]{40}", sha) for sha in (expected_head, expected_base)):
        raise QualificationError("promotion head and base must be immutable commit SHAs")
    try:
        head = pull_request["head"]
        base = pull_request["base"]
        assert isinstance(head, dict) and isinstance(base, dict)
        assert pull_request["number"] == int(number)
        assert pull_request["state"] == "open" and pull_request.get("merged") is False
        assert head["repo"]["full_name"] == repository
        assert base["repo"]["full_name"] == repository
        assert bool(re.fullmatch(r"[A-Za-z0-9._/-]+", head["ref"])) and base["ref"] == "main"
        assert environment.get("GITHUB_REF") == "refs/heads/" + head["ref"]
        assert head["sha"] == head_tip == expected_head == tested_sha == environment.get("GITHUB_SHA")
        assert base["sha"] == base_tip == expected_base
        assert base_is_ancestor
    except (KeyError, TypeError, AssertionError) as exc:
        raise QualificationError("promotion PR identity, route, immutable tips or ancestry mismatch") from exc
    return dict(schema=1 if promotion_ref(head["ref"]) else 2, repository=repository, pull_request=int(number),
                head_ref=head["ref"], base_ref="main", head_sha=head_tip, base_sha=base_tip)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, request, response, code, message, headers, new_url):
        raise QualificationError("qualification API redirect refused")


def api_document(environment: Mapping[str, str], path: str) -> dict[str, object]:
    """Use the runner's repository token only against its configured API origin."""
    from validation.python_unit_receipts import read_get

    root = environment.get("GITHUB_API_URL", "").rstrip("/")
    server = urllib.parse.urlsplit(environment.get("GITHUB_SERVER_URL", ""))
    parsed = urllib.parse.urlsplit(root)
    repository = environment.get("GITHUB_REPOSITORY", "")
    token = environment.get("GITHUB_TOKEN", "")
    if parsed.scheme not in {"http", "https"} or (parsed.scheme, parsed.netloc) != (server.scheme, server.netloc):
        raise QualificationError("qualification API origin must match the workflow server")
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository) or not token:
        raise QualificationError("authenticated repository API context is missing")
    request = urllib.request.Request(root + "/repos/" + repository + path,
                                     headers={"Authorization": "token " + token})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    raw = read_get(opener, request, 1024 * 1024 + 1)
    if len(raw) > 1024 * 1024:
        raise QualificationError("qualification metadata exceeds the bounded response")
    result = json.loads(raw)
    if not isinstance(result, dict):
        raise QualificationError("qualification API metadata must be an object")
    return result


def resolve_manual_binding(environment: Mapping[str, str], repository: Path, *,
                           main_may_move: bool = False) -> dict[str, object]:
    binding, _ = _resolve_manual_binding_and_pull(environment, repository, main_may_move=main_may_move)
    return binding


def is_ancestor(repository: Path, ancestor: str, descendant: str) -> bool:
    """Whether commit `ancestor` is in `descendant`'s history in this checkout."""
    if not all(isinstance(sha, str) and re.fullmatch(r"[0-9a-f]{40}", sha) for sha in (ancestor, descendant)):
        return False
    return subprocess.run(["git", "merge-base", "--is-ancestor", ancestor, descendant],
                          cwd=repository, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          timeout=15).returncode == 0


def _require_live_main_contains(environment: Mapping[str, str], repository: Path,
                                base: str, live_main: str) -> None:
    """Refuse unless live `main` provably contains `base`.

    `main` can move after the job's checkout, so its live tip may be no local
    object, and git then fails for a contained base exactly as for a missing
    one. Fetch that tip before judging it. A tip that cannot be had is refused.
    """
    if not all(isinstance(sha, str) and re.fullmatch(r"[0-9a-f]{40}", sha) for sha in (base, live_main)):
        raise QualificationError("qualified base and live main must be immutable commit SHAs")
    try:
        _ensure_task_history_tips(environment, repository, (live_main,))
        contained = is_ancestor(repository, base, live_main)
    except (QualificationError, subprocess.TimeoutExpired) as exc:
        raise QualificationError(
            f"cannot prove that main {live_main} contains the qualified base {base}") from exc
    if not contained:
        raise QualificationError(f"main {live_main} does not contain the qualified base {base}")


def _resolve_manual_binding_and_pull(
    environment: Mapping[str, str], repository: Path, *, main_may_move: bool = False,
) -> tuple[dict[str, object], dict[str, object]]:
    """Read live PR/branch facts and prove the qualified main is already in the head.

    At scope time (`main_may_move` false) live `main` must be exactly the
    dispatched base. At the final receipt an `effort/` or
    `integration/*-into-main` promotion (`main_may_move`) may find that `main`
    moved during the run: it keeps the dispatched base as long as live `main`
    still contains it (AGENTS.md, effort rules). The receipt binds the base the
    run tested, never the later `main`; `scripts/land` lands it on a `main`
    that contains that base, through a conflict-free merge. An ordinary
    pull request's source-gate binding stays exact.
    """
    number = environment.get("PLURX_PROMOTION_PR", "")
    if not number.isdecimal() or int(number) <= 0:
        raise QualificationError("promotion PR must be a positive integer")
    pr = api_document(environment, "/pulls/" + number)
    try:
        head_ref = pr["head"]["ref"]
        if not isinstance(head_ref, str) or not re.fullmatch(r"[A-Za-z0-9._/-]+", head_ref):
            raise QualificationError("promotion branch route refused")
        head_tip = api_document(environment, "/branches/" + urllib.parse.quote(head_ref, safe=""))["commit"]["id"]
        base_tip = api_document(environment, "/branches/main")["commit"]["id"]
        expected_base = environment.get("PLURX_PROMOTION_BASE_SHA", "")
        if main_may_move and promotion_ref(head_ref) and base_tip != expected_base:
            _require_live_main_contains(environment, repository, expected_base, base_tip)
            if pr["base"]["sha"] not in (base_tip, expected_base):
                raise QualificationError("promotion PR base differs from live main")
            pr = dict(pr, base=dict(pr["base"], sha=expected_base))
            base_tip = expected_base
        checkout = git_object(repository, "HEAD^{commit}")
        ancestry = is_ancestor(repository, base_tip, checkout)
    except (KeyError, TypeError) as exc:
        raise QualificationError("promotion API facts are incomplete") from exc
    binding = manual_binding(environment, pr, head_tip, base_tip, checkout, ancestry)
    return binding, pr


def bind_manual_scope(environment, repository):
    binding, pull = _resolve_manual_binding_and_pull(environment, repository)
    continuation = environment.get('PLURX_PREDECESSOR_RUN')
    if binding['schema'] != 2:
        if continuation:
            raise QualificationError('Only an enrolled ordinary PR may resume a prior source gate')
        return binding

    from validation import paperwork_continuation as paperwork
    from validation import promotion_unit_retention as retention
    from validation.python_unit_receipts import ReceiptError

    if paperwork.is_enrolled(pull.get('body')):
        try:
            enrollment = paperwork.enrollment(pull['body'])
            api = retention.runner_api(environment)
            if enrollment['version'] == 2:
                from validation import source_gate_repair
                _, _, verified, _ = source_gate_repair.runner_event(api, environment, repository)
            else:
                if continuation:
                    raise QualificationError('An ordinary Python enrollment cannot resume a prior source gate')
                verified, _ = paperwork.binding(api, enrollment, environment, repository, 'final')
        except (KeyError, ValueError, TypeError, ReceiptError) as error:
            raise QualificationError('Enrolled source gate requires its exact dispatched Python unit evidence') from error
        if verified != binding:
            raise QualificationError('Paperwork dispatch binding differs from live promotion scope')
    elif continuation:
        raise QualificationError('An ordinary PR must explicitly enroll to resume a prior source gate')
    return binding


def _require(condition: object) -> None:
    """An explicit check that Python's optimization mode cannot strip."""
    if not condition:
        raise AssertionError


def _ensure_task_history_tips(environment: Mapping[str, str], repository: Path,
                              tips: tuple[str, str]) -> None:
    """Full checkout normally has both API tips. Fetch exact objects if a ref advanced."""
    missing = [tip for tip in tips if subprocess.run(
        ["git", "cat-file", "-e", tip + "^{commit}"], cwd=repository,
        capture_output=True, timeout=15,
    ).returncode != 0]
    if not missing:
        return
    url = environment["GITHUB_SERVER_URL"].rstrip("/") + "/" + environment["GITHUB_REPOSITORY"] + ".git"
    authorization = base64.b64encode(("x-access-token:" + environment["GITHUB_TOKEN"]).encode()).decode()
    fetched = subprocess.run(
        ["git", "-c", "http.followRedirects=false", "-c", "credential.helper=",
         "--config-env=http." + url + ".extraHeader=PLURX_HISTORY_FETCH_AUTH",
         "fetch", "--quiet", "--no-tags", "--no-recurse-submodules", "--no-write-fetch-head", url, *missing],
        cwd=repository, timeout=60, capture_output=True,
        env={**os.environ, "GIT_TERMINAL_PROMPT": "0", "GIT_ALLOW_PROTOCOL": "http:https",
             "PLURX_HISTORY_FETCH_AUTH": "Authorization: Basic " + authorization},
    )
    if fetched.returncode:
        raise QualificationError("authenticated history Git objects unavailable")


def _unique_merge_base(repository: Path, left: str, right: str) -> str:
    result = subprocess.run(["git", "merge-base", "--all", left, right], cwd=repository,
                            capture_output=True, text=True, timeout=15)
    common = result.stdout.strip()
    if result.returncode or not re.fullmatch(r"[0-9a-f]{40}", common):
        raise QualificationError("effort history requires a unique local merge base")
    return common


def resolve_effort_history_binding(environment: Mapping[str, str], repository: Path) -> dict[str, object]:
    """Bind the exact dispatched task to its authenticated effort and main ancestry."""
    from validation.python_unit_receipts import API, ReceiptError, identity

    if (environment.get("GITHUB_EVENT_NAME") != "workflow_dispatch"
            or environment.get("GITHUB_RUN_ATTEMPT") != "1"):
        raise QualificationError("effort history requires a fresh manual task dispatch")
    branch = environment.get("GITHUB_REF_NAME", "")
    commit = environment.get("GITHUB_SHA", "")
    if (not re.fullmatch(r"[A-Za-z0-9._/-]+", branch)
            or environment.get("GITHUB_REF") != "refs/heads/" + branch
            or not re.fullmatch(r"[0-9a-f]{40}", commit)
            or git_object(repository, "HEAD^{commit}") != commit):
        raise QualificationError("effort history checkout identity mismatch")
    root = environment.get("GITHUB_API_URL", "").rstrip("/")
    server = urllib.parse.urlsplit(environment.get("GITHUB_SERVER_URL", ""))
    origin = urllib.parse.urlsplit(root)
    if (origin.scheme, origin.netloc) != (server.scheme, server.netloc):
        raise QualificationError("effort history API origin mismatch")
    try:
        api = API(root, environment.get("GITHUB_REPOSITORY", ""), environment.get("GITHUB_TOKEN", ""))
        scope = identity(api, branch, commit)
        pr = api_document(environment, "/pulls/" + str(scope["pr"]))
        head = pr["head"]
        base = pr["base"]
        _require(pr["number"] == scope["pr"] and pr["state"] == "open" and pr.get("merged") is False)
        _require(head["repo"]["id"] == base["repo"]["id"] == scope["repository"])
        _require(head["ref"] == branch and head["sha"] == commit)
        _require(base["ref"] == scope["base"] and base["ref"].startswith("effort/"))
        head_tip = api_document(environment, "/branches/" + urllib.parse.quote(branch, safe=""))["commit"]["id"]
        # Forgejo reports the effort tip and task fork in one PR snapshot.
        # A second read of the moving effort branch can see a later merge.
        base_tip = base["sha"]
        main_tip = api_document(environment, "/branches/main")["commit"]["id"]
        _require(head_tip == commit)
        task_base = pr["merge_base"]
        _require(all(re.fullmatch(r"[0-9a-f]{40}", sha) for sha in (base_tip, main_tip, task_base)))
        _ensure_task_history_tips(environment, repository, (base_tip, main_tip))
        _require(_unique_merge_base(repository, commit, base_tip) == task_base)
        # Audit the main history incorporated by this task's own effort fork.
        # Main and the effort can both receive other merges after dispatch.
        included_main = _unique_merge_base(repository, task_base, main_tip)
    except (ReceiptError, KeyError, TypeError, AssertionError, subprocess.TimeoutExpired) as exc:
        raise QualificationError("effort task identity, live tips or fork ancestry mismatch") from exc
    return dict(base_sha=included_main, main_sha=main_tip, effort_sha=task_base,
                head_sha=commit, pull_request=scope["pr"])


def build_receipt(
    environment: Mapping[str, str],
    results: Mapping[str, str],
    tested_sha: str,
    tested_tree: str,
) -> dict[str, object]:
    """Build a receipt only for a complete effort-to-main success."""

    environment = dict(environment)
    binding = None
    if environment.get("GITHUB_EVENT_NAME") == "workflow_dispatch":
        try:
            binding = json.loads(environment["PLURX_PROMOTION_BINDING"])
            assert binding["schema"] in (1, 2) and binding["repository"] == environment["GITHUB_REPOSITORY"]
            assert binding["head_sha"] == tested_sha == environment["GITHUB_SHA"]
            assert binding["head_sha"] == environment["PLURX_PROMOTION_HEAD_SHA"]
            assert binding["base_sha"] == environment["PLURX_PROMOTION_BASE_SHA"]
            assert str(binding["pull_request"]) == environment["PLURX_PROMOTION_PR"]
        except (KeyError, ValueError, TypeError, AssertionError) as exc:
            raise QualificationError("manual qualification binding is missing or inconsistent") from exc
        environment.update(GITHUB_HEAD_REF=binding["head_ref"], GITHUB_BASE_REF=binding["base_ref"],
                           PLURX_PULL_REQUEST=str(binding["pull_request"]), PLURX_HEAD_SHA=binding["head_sha"],
                           PLURX_BASE_SHA=binding["base_sha"], PLURX_CURRENT_HEAD_SHA=binding["head_sha"],
                           PLURX_CURRENT_BASE_SHA=binding["base_sha"])
    required_metadata = (
        "GITHUB_REPOSITORY",
        "GITHUB_SHA",
        "GITHUB_WORKFLOW_REF",
        "GITHUB_RUN_ID",
        "GITHUB_RUN_ATTEMPT",
        "PLURX_HEAD_SHA",
        "PLURX_BASE_SHA",
        "PLURX_CURRENT_HEAD_SHA",
        "PLURX_CURRENT_BASE_SHA",
    )
    missing_metadata = [
        name for name in required_metadata if not environment.get(name, "")
    ]
    if missing_metadata:
        raise QualificationError(
            "qualification metadata is missing: "
            + ", ".join(missing_metadata)
        )
    if environment["GITHUB_RUN_ATTEMPT"] != FIRST_WORKFLOW_RUN_ATTEMPT:
        raise QualificationError(
            "qualification must come from workflow run attempt "
            f"{FIRST_WORKFLOW_RUN_ATTEMPT}; found "
            f"{environment['GITHUB_RUN_ATTEMPT']!r}"
        )

    for label in ("HEAD", "BASE"):
        event_sha = environment[f"PLURX_{label}_SHA"]
        current_sha = environment[f"PLURX_CURRENT_{label}_SHA"]
        if current_sha != event_sha:
            raise QualificationError(
                f"qualification {label.lower()} moved after workflow start: "
                f"event {event_sha}, current {current_sha}"
            )

    head_ref = environment.get("GITHUB_HEAD_REF", "")
    base_ref = environment.get("GITHUB_BASE_REF", "")
    integration_prefix = "integration/"
    integration_suffix = "-into-main"
    is_effort_head = head_ref.startswith("effort/")
    is_integration_head = (
        head_ref.startswith(integration_prefix)
        and head_ref.endswith(integration_suffix)
        and len(head_ref) > len(integration_prefix) + len(integration_suffix)
    )
    if not (is_effort_head or is_integration_head or (binding and binding["schema"] == 2)):
        raise QualificationError(
            "qualification head must match effort/** or "
            f"integration/*-into-main; found {head_ref!r}"
        )
    if base_ref != "main":
        raise QualificationError(
            f"qualification base must be main; found {base_ref!r}"
        )
    missing = REQUIRED_JOBS - results.keys()
    if missing:
        raise QualificationError(
            "qualification results are missing required jobs: "
            + ", ".join(sorted(missing))
        )
    retained = None
    if environment.get('PLURX_RETAINED_UNITS'):
        try:
            retained = json.loads(environment['PLURX_RETAINED_UNITS'])
            assert binding is not None
            assert retained['version'] == 1
            assert retained['candidate_sha'] == tested_sha
            assert retained['base_sha'] == binding['base_sha']
            assert retained['pull_request'] == binding['pull_request']
            assert re.fullmatch(r'[0-9a-f]{64}', retained['sha256'])
            assert retained['attestation_comments']
            # Older authenticated retention proofs may still carry their
            # Windows waiver; Windows is no longer a required qualification job.
            assert set(retained['lanes']) <= {'rust', 'apple', 'android_jvm',
                                              'android_device', 'web_preflight', 'windows_compile'}
            assert all(row['mode'] == ('explicit-human-waiver' if lane == 'windows_compile'
                                      else 'retained-unit-evidence')
                       for lane, row in retained['lanes'].items())
        except (KeyError, ValueError, TypeError, AssertionError) as exc:
            raise QualificationError('retained unit verification binding invalid') from exc
    incomplete = {
        name: result for name, result in results.items()
        if result != "success" and not (result == "skipped" and retained
                                       and name in retained['lanes'])
    }
    if incomplete:
        detail = ", ".join(
            f"{name}={result}" for name, result in sorted(incomplete.items())
        )
        raise QualificationError(
            f"qualification requires every full-fan-out job to pass: {detail}"
        )

    event_sha = environment["GITHUB_SHA"]
    if event_sha != tested_sha:
        raise QualificationError(
            f"checked-out sha {tested_sha} does not match GITHUB_SHA {event_sha}"
        )

    pull_request = environment.get("PLURX_PULL_REQUEST", "")
    try:
        pull_request_number = int(pull_request)
    except ValueError as exc:
        raise QualificationError(
            f"pull request number must be an integer; found {pull_request!r}"
        ) from exc

    record = {
        "schema": 1,
        "kind": ("selected-pr-source-gate" if binding and binding["schema"] == 2 else "effort-qualification"),
        "repository": environment["GITHUB_REPOSITORY"],
        "pull_request": pull_request_number,
        "head_ref": head_ref,
        "base_ref": base_ref,
        "head_sha": environment["PLURX_HEAD_SHA"],
        "base_sha": environment["PLURX_BASE_SHA"],
        "tested_sha": tested_sha,
        "tested_tree": tested_tree,
        "workflow_ref": environment["GITHUB_WORKFLOW_REF"],
        "run_id": environment["GITHUB_RUN_ID"],
        "run_attempt": environment["GITHUB_RUN_ATTEMPT"],
        "jobs": dict(sorted(results.items())),
        "retained_unit_evidence": retained,
        "binding_mode": "authenticated-manual-promotion" if binding else "pull-request-event",
    }


    if binding and binding['schema'] == 2:
        from validation.python_unit_receipts import ReceiptError
        try:
            paperwork = json.loads(environment['PLURX_SOURCE_GATE_PAPERWORK'])
            fields = {'version', 'head', 'base', 'pr', 'passed', 'body_sha256', 'title_sha256'}
            assert paperwork['version'] in {1, 2}
            assert set(paperwork) == fields | ({'unit_coverage'} if paperwork['version'] == 2 else set())
            assert paperwork['head'] == tested_sha
            assert paperwork['base'] == binding['base_sha'] and paperwork['pr'] == binding['pull_request']
            assert paperwork['passed'] is True
            if paperwork['version'] == 2:
                from validation.paperwork_continuation import coverage_shape, current_rule_inventory
                coverage_shape(paperwork['unit_coverage'], binding, int(environment['GITHUB_RUN_ID']),
                               current_rule_inventory())
            assert all(re.fullmatch(r'[0-9a-f]{64}', paperwork[key]) for key in ('body_sha256', 'title_sha256'))
        except (KeyError, ValueError, TypeError, AssertionError, ReceiptError) as error:
            raise QualificationError('Current source-gate paperwork evidence missing or inconsistent') from error
        record['source_gate_paperwork'] = paperwork
    return record


def verify_source_gate_paperwork(environment, binding, pull, root):
    from validation import promotion_unit_retention as retention
    from validation import source_gate_landing as landing
    from validation.python_unit_receipts import ReceiptError

    try:
        claimed = json.loads(environment['PLURX_SOURCE_GATE_PAPERWORK'])
        expected = landing.expected_paperwork(retention.runner_api(environment), pull, binding, environment, root)
    except (KeyError, ValueError, TypeError, ReceiptError) as error:
        raise QualificationError('Current source-gate paperwork cannot be authenticated') from error
    if claimed != expected:
        raise QualificationError('Current source-gate paperwork or live PR enrollment differs')


def git_object(repository: Path, revision: str) -> str:
    """Resolve one Git object without accepting ambiguous output."""

    completed = subprocess.run(
        ["git", "rev-parse", "--verify", revision],
        cwd=repository,
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    return completed.stdout.strip()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="python3 -m validation.qualification",
        description="Write the exact-tree evidence for an effort qualification.",
    )
    parser.add_argument("--output", type=Path)
    parser.add_argument("--bind-manual", action="store_true")
    parser.add_argument("--repository", default=Path.cwd(), type=Path)
    args = parser.parse_args(argv)

    try:
        if args.bind_manual:
            binding = bind_manual_scope(os.environ, args.repository)
            print("promotion_binding=" + json.dumps(binding, sort_keys=True, separators=(",", ":")))
            print("promotion_pr=" + str(binding["pull_request"]))
            print("promotion_base_sha=" + str(binding["base_sha"]))
            return 0
        if args.output is None:
            raise QualificationError("receipt output is required")
        environment = dict(os.environ)
        if environment.get("GITHUB_EVENT_NAME") == "workflow_dispatch":
            live_binding, pull = _resolve_manual_binding_and_pull(environment, args.repository,
                                                                  main_may_move=True)
            if json.loads(environment.get("PLURX_PROMOTION_BINDING", "null")) != live_binding:
                raise QualificationError("promotion metadata moved after qualification start")
            if live_binding['schema'] == 2:
                verify_source_gate_paperwork(environment, live_binding, pull, args.repository)
        if environment.get('PLURX_RETAINED_UNITS'):
            from validation import promotion_unit_retention as retention
            from validation.python_unit_receipts import ReceiptError
            prior_proof = json.loads(environment['PLURX_RETAINED_UNITS'])
            try:
                api = retention.runner_api(environment)
                raw = retention.attachment_bytes(api, live_binding['pull_request'],
                    prior_proof['attachment_id'], prior_proof['attachment_uuid'], prior_proof['sha256'])
                refreshed = retention.verify_enrollment(api, raw, prior_proof['sha256'], live_binding,
                    git_object(args.repository, 'HEAD^{commit}'), prior_proof['attachment_id'],
                    prior_proof['attachment_uuid'])
            except ReceiptError as exc:
                raise QualificationError('retained unit proof refused at final gate: ' + str(exc)) from exc
            if refreshed != prior_proof:
                raise QualificationError('retained unit attestation changed after scope')
        raw_results = json.loads(os.environ["PLURX_QUALIFICATION_RESULTS"])
        if not isinstance(raw_results, dict) or not all(
            isinstance(key, str) and isinstance(value, str)
            for key, value in raw_results.items()
        ):
            raise QualificationError(
                "PLURX_QUALIFICATION_RESULTS must be a string-to-string object"
            )
        receipt = build_receipt(
            environment,
            raw_results,
            git_object(args.repository, "HEAD^{commit}"),
            git_object(args.repository, "HEAD^{tree}"),
        )
    except (KeyError, json.JSONDecodeError, QualificationError) as exc:
        print(f"qualification receipt failed: {exc}", file=sys.stderr)
        return 1

    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        json.dumps(receipt, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    print(
        f"qualified {receipt['head_ref']} tree {receipt['tested_tree']}",
        file=sys.stdout,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
