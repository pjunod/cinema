"""Small fake suites only: do not execute the repository suites here."""

import copy
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from validation import python_unit_receipts as receipts


SCOPE = {"repository": 7, "pr": 42, "branch": "codex/fix", "base": "effort/example"}
COMMIT = "a" * 40


class ForgejoRunJobsTest(unittest.TestCase):
    path = "/actions/runs/123/jobs"

    def setUp(self):
        self.api = receipts.API("https://forge.example/api/v1", "someone/repo", "test-token")

    def job(self, job_id=1, **fields):
        return {"id": job_id, "run_id": 123, "repo_id": 7, "owner_id": 4, **fields}

    def test_forgejo_reads_complete_run_jobs_without_pagination(self):
        for count in (50, 60):
            with self.subTest(count=count):
                jobs = [self.job(i) for i in range(1, count + 1)]
                with patch.object(self.api, "get", return_value=jobs) as get:
                    self.assertEqual(self.api.pages(self.path), jobs)
                    get.assert_called_once_with(self.path)

    def test_forgejo_rejects_foreign_duplicate_or_malformed_run_jobs(self):
        for jobs in (
            {}, [None], [self.job(True)], [self.job(), self.job()], [self.job(run_id=456)],
            [self.job(), self.job(2, repo_id=8)], [self.job(owner_id=None)],
            [self.job(i) for i in range(1, receipts.MAX_PAGES * 50 + 2)],
        ):
            with self.subTest(count=len(jobs)), patch.object(self.api, "get", return_value=jobs):
                with self.assertRaises(receipts.ReceiptError):
                    self.api.pages(self.path)

    def test_artifacts_still_use_the_bounded_paginator(self):
        path = "/actions/runs/123/artifacts"
        artifact = {"id": 1}
        with patch.object(self.api, "get", return_value=[artifact]) as get:
            self.assertEqual(self.api.pages(path), [artifact])
            get.assert_called_once_with(path, {"page": 1, "limit": 50})


def journal():
    return {"version": 1, "scope": dict(SCOPE), "run": 10,
            "commit": COMMIT, "complete": False, "passes": {}, "fixture_errors": []}


def Fake(name, events, outcome="pass"):
    class Fixture(unittest.TestCase):
        def id(self):
            return name

        def runTest(self):
            events.append(name)
            if outcome == "fail":
                self.fail("intentional fixture failure")
            if outcome == "skip":
                self.skipTest("intentional fixture skip")
    return Fixture()


class PythonReceiptCase(unittest.TestCase):
    def execute(self, state, suites):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "receipt.json"
            with patch("sys.stderr", new=io.StringIO()), patch("sys.stdout", new=io.StringIO()):
                result = receipts.execute(state, path, suites)
            self.assertEqual(json.loads(path.read_text()), state)
            return result

    def test_failed_only_retry_and_new_id_preserve_original_source(self):
        events, state = [], journal()
        self.assertEqual(self.execute(state, {
            "validation": [Fake("good", events), Fake("bad", events, "fail")],
            "operations": [Fake("ops", events)]}), 1)
        self.assertEqual(events, ["good", "bad", "ops"])
        old = dict(state["passes"]["validation:good"])
        state.update(commit="b" * 40, run=11, complete=False)
        events.clear()
        self.assertEqual(self.execute(state, {
            "validation": [Fake("good", events), Fake("bad", events), Fake("new", events)],
            "operations": [Fake("ops", events)]}), 0)
        self.assertEqual(events, ["bad", "new"])
        self.assertEqual(state["passes"]["validation:good"], old)

    def test_a_failed_run_ends_by_naming_the_failed_tests(self):
        """A first-suite failure is not left above the second suite's `OK`."""
        class Parts(unittest.TestCase):
            def test_parts(self):
                for part in range(3):
                    with self.subTest(part=part):
                        self.fail("each part")

            @unittest.expectedFailure
            def test_surprise(self):
                pass

        def last_line(validation, operations):
            output = io.StringIO()
            with tempfile.TemporaryDirectory() as root, \
                    patch("sys.stderr", new=output), patch("sys.stdout", new=output):
                receipts.execute(journal(), Path(root) / "receipt.json",
                                 {"validation": validation, "operations": operations})
            return output.getvalue().rstrip().rpartition("\n")[2]

        self.assertEqual(last_line([Fake("bad", [], "fail"), Fake("good", [])], [Fake("ops", [])]),
                         "Python units failed: 1: validation:bad")
        parts, surprise = Parts("test_parts"), Parts("test_surprise")
        self.assertEqual(last_line([parts, surprise], [Fake("unreviewed", [], "skip")]),
                         "Python units failed: 3: operations:unreviewed, "
                         f"validation:{parts.id()}, validation:{surprise.id()}")
        self.assertEqual(last_line([Fake(f"bad{n}", [], "fail") for n in range(7)], [Fake("ops", [])]),
                         "Python units failed: 7: validation:bad0, validation:bad1, validation:bad2, "
                         "validation:bad3, validation:bad4 and 2 more")
        self.assertNotIn("Python units failed", last_line([Fake("good", [])], [Fake("ops", [])]))

    def test_current_applicability_rejects_changed_bodies_and_retains_bound_candidates(self):
        """ONE fake-source control; never execute the repository test inventory."""
        import hashlib
        import os

        old_commit, current_commit = "a" * 40, "b" * 40
        module_path = "tests/validation/test_fixture.py"
        other_path = "tests/operations/test_ops.py"
        old_source = b'''import unittest
FLAG = True
def decorate(fn):
    return fn
class Helper:
    def helper(self):
        return 7
class Case(Helper, unittest.TestCase):
    def setUp(self):
        self.value = 7
    @decorate
    def test_changed(self):
        self.assertTrue(FLAG)
    def test_unchanged(self):
        self.assertEqual(self.helper(), self.value)
'''
        current_source = old_source.replace(b"self.assertTrue(FLAG)", b"self.assertFalse(FLAG)")
        other_source = b"import unittest\nclass Case(unittest.TestCase):\n    def test_other(self):\n        pass\n"
        changed = "validation:test_fixture.Case.test_changed"
        unchanged = "validation:test_fixture.Case.test_unchanged"
        other = "operations:test_ops.Case.test_other"
        sources = {(old_commit, module_path): old_source, (current_commit, module_path): current_source,
                   (old_commit, other_path): other_source, (current_commit, other_path): other_source}
        current_files = {module_path: current_source, other_path: other_source}
        reads = []

        def source_reader(commit, path):
            reads.append((commit, path))
            if (commit, path) not in sources:
                raise receipts.ReceiptError("intentional missing historical blob")
            return sources[commit, path]

        def guard():
            return receipts.SourceApplicability(current_commit, source_reader, current_files.__getitem__)

        old_pass = {"commit": old_commit, "run": 10}
        new_pass = {"commit": current_commit, "run": 11}
        same_guard = guard()
        self.assertFalse(same_guard(changed, old_pass))
        self.assertTrue(same_guard(unchanged, old_pass))
        self.assertTrue(same_guard(other, old_pass))
        before = list(reads)
        self.assertTrue(same_guard(unchanged, old_pass))
        self.assertEqual(reads, before, "each immutable source blob is cached")
        same_guard.finish({unchanged: old_pass, other: old_pass})

        # Sibling method edits/additions and line/comment movement do not
        # invalidate the unchanged method's actual assertions or fixtures.
        sources[current_commit, module_path] = b"# new comment\n\n" + current_source + b"    def test_sibling(self):\n        self.fail('new sibling')\n"
        current_files[module_path] = sources[current_commit, module_path]
        self.assertTrue(guard()(unchanged, old_pass))
        sources[current_commit, module_path] = current_source
        current_files[module_path] = current_source
        for changed_fixture in (
                old_source.replace(b"return 7", b"return 8"),
                old_source.replace(b"self.value = 7", b"self.value = 8"),
                old_source.replace(b"@decorate", b"@unittest.skip('new decorator')"),
                old_source.replace(b"Case(Helper, unittest.TestCase)", b"Case(unittest.TestCase, Helper)")):
            sources[current_commit, module_path] = changed_fixture
            current_files[module_path] = changed_fixture
            self.assertFalse(guard()(changed, old_pass))
        sources[current_commit, module_path] = current_source
        current_files[module_path] = current_source

        def archived(value):
            data = io.BytesIO()
            with zipfile.ZipFile(data, "w") as archive:
                archive.writestr("receipt.json", json.dumps(value))
            return data.getvalue()

        class FakeAPI:
            def __init__(self, current_passes=None, comments=None, old_passes=None):
                self.comments = comments or []
                self.zips, self.finals, self.markers = {}, [], {}
                for run, commit, passes in (
                        (10, old_commit, old_passes if old_passes is not None else
                         {changed: old_pass, unchanged: old_pass, other: old_pass}),
                        (11, current_commit, current_passes or {})):
                    final = {**journal(), "run": run, "commit": commit,
                             "complete": True, "passes": passes}
                    start = {**final, "complete": False, "passes": {}}
                    for identity, value, name in (
                            (run + 100, start, receipts.key(SCOPE) + "-start-" + str(run)),
                            (run + 200, final, receipts.key(SCOPE))):
                        raw = archived(value)
                        self.zips["/actions/artifacts/" + str(identity) + "/zip"] = raw
                        item = {"id": identity, "run_id": run, "name": name,
                                "expired": False, "size_in_bytes": len(raw)}
                        if value["complete"]:
                            self.finals.append(item)
                        else:
                            self.markers[name] = [item]

            def pages(self, path, query=None, field=None):
                if path == "/actions/artifacts":
                    return self.finals if query["name"] == receipts.key(SCOPE) else self.markers[query["name"]]
                if path == "/actions/runs":
                    return [{"id": 10, "commit_sha": old_commit},
                            {"id": 11, "commit_sha": current_commit}]
                if path.endswith("/jobs"):
                    return [{"name": receipts.job_name(SCOPE), "repo_id": 7,
                             "attempt": 1, "status": "success"}]
                if path == "/issues/42/comments":
                    return self.comments
                raise AssertionError("unexpected fake API path")

            def bytes(self, path, query=None):
                return self.zips[path]

            def get(self, path):
                return {"user": {"id": 2}, "permission": "write"}

        with tempfile.TemporaryDirectory() as root:
            previous = os.getcwd()
            os.chdir(root)
            try:
                restored = receipts.restore(FakeAPI(), SCOPE, 12, applicability=guard())
                self.assertEqual(restored, {unchanged: old_pass, other: old_pass})
                newest = receipts.restore(FakeAPI({changed: new_pass}), SCOPE, 12, applicability=guard())
                self.assertEqual(newest[changed], new_pass, "stale old journal cannot mask new applicable source")
                events = []
                state = {**journal(), "run": 12, "commit": current_commit,
                         "passes": dict(restored), "applicability_commit": current_commit}
                self.assertEqual(self.execute(state, {
                    "validation": [Fake(changed.split(":", 1)[1], events),
                                   Fake(unchanged.split(":", 1)[1], events)],
                    "operations": [Fake(other.split(":", 1)[1], events)]}), 0)
                self.assertEqual(events, [changed.split(":", 1)[1]])
                self.assertEqual(state["passes"][unchanged], old_pass)
                self.assertEqual(state["passes"][changed], {"commit": current_commit, "run": 12})

                directory = Path("validation/python-unit-local")
                directory.mkdir(parents=True)

                def local(file_bytes, test_id, source_commit=None, identity=5):
                    proof = {"version": 1, "repository": 7, "branch": "codex/fix", "suite": "validation",
                             "test_file": module_path, "test_file_sha256": hashlib.sha256(file_bytes).hexdigest(),
                             "test_ids": [test_id.split(":", 1)[1]], "command": "explicit fake command",
                             "output": "explicit fake outcome", "result": {"failed": 0, "errors": 0,
                             "skipped": 0, "expected_failures": 0, "unexpected_successes": 0, "count": 1}}
                    if source_commit is not None:
                        proof["source_commit"] = source_commit
                    raw = json.dumps(proof).encode()
                    digest = hashlib.sha256(raw).hexdigest()
                    (directory / (digest + ".json")).write_bytes(raw)
                    return {"id": identity, "user": {"id": 2, "login": "writer"}, "body":
                            "Python-Unit-Receipt: " + json.dumps({"repository": 7, "pr": 42,
                            "suite": "validation", "sha256": digest})}

                stale_local = local(old_source, changed)
                with patch("sys.stdout", new=io.StringIO()) as log:
                    stale = receipts.restore(FakeAPI(comments=[stale_local]), SCOPE, 12,
                                             applicability=guard())
                self.assertEqual(stale, {unchanged: old_pass, other: old_pass},
                                 "a changed null-source file is not adopted; it runs again")
                self.assertIn("Null-source unit file changed", log.getvalue())
                self.assertIn("  " + changed + "\n", log.getvalue())
                repaired = receipts.restore(FakeAPI({changed: new_pass}, [stale_local]),
                                            SCOPE, 12, applicability=guard())
                self.assertEqual(repaired[changed], new_pass)
                fresh_local = local(current_source, changed, current_commit, 6)
                locally_bound = receipts.restore(FakeAPI(comments=[fresh_local, stale_local]),
                                                 SCOPE, 12, applicability=guard())
                self.assertIsNone(locally_bound[changed]["run"])
                self.assertEqual(locally_bound[changed]["commit"], current_commit)
                self.assertTrue(locally_bound[changed]["provenance"].endswith("comment-6"))
                stale_claim = json.loads(stale_local["body"].split(": ", 1)[1])
                old_local_source = {"commit": None, "run": None, "provenance":
                    "attested-local:" + stale_claim["sha256"] + ":" +
                    hashlib.sha256(old_source).hexdigest() + ":comment-5"}
                inherited_local = receipts.restore(FakeAPI(
                    {changed: new_pass}, [fresh_local, stale_local],
                    {changed: old_local_source, unchanged: old_pass, other: old_pass}),
                    SCOPE, 12, applicability=guard())
                self.assertEqual(inherited_local[changed], locally_bound[changed],
                                 "old authenticated local attribution remains historical, not applicable")
                exact_null = local(current_source, unchanged, identity=7)
                bound = receipts.restore(FakeAPI(comments=[fresh_local, stale_local, exact_null]),
                                         SCOPE, 12, applicability=guard())
                self.assertIsNone(bound[unchanged]["commit"])
                self.assertIsNone(bound[unchanged]["run"])
            finally:
                os.chdir(previous)

        # Unknown input is never adopted: the method executes, nothing refuses.
        def unresolved(checker, passes=None):
            with patch("sys.stdout", new=io.StringIO()) as log:
                result = checker.finish(passes or {})
            return result, log.getvalue()
        for broken in (b"def load_tests(*args): pass\n" + current_source,
                       current_source.replace(b"Helper, unittest.TestCase", b"ForeignBase"),
                       current_source.replace(b"def setUp(self):", b"def run(self):")):
            sources[current_commit, module_path] = broken
            current_files[module_path] = broken
            unknown = guard()
            self.assertFalse(unknown(unchanged, old_pass))
            self.assertEqual(unresolved(unknown)[0], [unchanged])
        sources[current_commit, module_path] = current_source
        current_files[module_path] = current_source
        missing = guard()
        self.assertFalse(missing(unchanged, {"commit": "c" * 40, "run": 9}))
        self.assertFalse(missing(unchanged, {"commit": "c" * 40, "run": 9}))
        self.assertEqual(reads.count(("c" * 40, module_path)), 1,
                         "an absent historical blob is asked for once, not once per test")
        result, log = unresolved(missing)
        self.assertEqual(result, [unchanged])
        self.assertIn("missing historical", log)
        # A later authenticated candidate that proves the method resolves it.
        self.assertTrue(missing(unchanged, old_pass))
        self.assertEqual(unresolved(missing, {unchanged: old_pass})[0], [])
        # The current checkout differing from the dispatched commit is this
        # run's own integrity: it refuses instead of becoming "not adopted".
        current_files[module_path] = old_source
        dirty = guard()
        with self.assertRaisesRegex(receipts.IntegrityError, "worktree differs"):
            dirty(unchanged, old_pass)
        current_files[module_path] = current_source
        for limit, value in (("MAX_TEST_SOURCE", 1), ("MAX_SOURCE_CACHE_BYTES", 1),
                             ("MAX_SOURCE_AST_NODES", 1), ("MAX_SOURCE_CACHE_AST_NODES", 1),
                             ("MAX_SOURCE_CACHE_FILES", 0)):
            with patch.object(receipts, limit, value):
                bounded = guard()
                self.assertFalse(bounded(unchanged, old_pass))
                self.assertEqual(unresolved(bounded)[0], [unchanged])
        with patch.object(receipts, "discover") as discovery:
            with tempfile.TemporaryDirectory() as root:
                with self.assertRaisesRegex(receipts.ReceiptError, "CLI applicability"):
                    receipts.execute(journal(), Path(root) / "receipt.json")
            discovery.assert_not_called()
        # The run step re-proves every prepared pass. A pass that now differs,
        # or whose recheck cannot complete (a git timeout), is executed; it is
        # neither retained nor a refusal.
        timed_out = {"commit": "e" * 40, "run": 8}

        def slow_reader(commit, path):
            if commit == timed_out["commit"]:
                with patch.object(receipts.subprocess, "check_output",
                                  side_effect=subprocess.TimeoutExpired("git", 5)):
                    return receipts.read_git_test_source(commit, path)
            return source_reader(commit, path)
        raw_state = {**journal(), "commit": current_commit,
                     "applicability_commit": current_commit,
                     "passes": {changed: old_pass, unchanged: old_pass, other: timed_out}}
        events = []
        inventory = {"validation": [Fake(changed.split(":", 1)[1], events),
                                    Fake(unchanged.split(":", 1)[1], events)],
                     "operations": [Fake(other.split(":", 1)[1], events)]}
        with patch.object(receipts, "SourceApplicability", return_value=receipts.SourceApplicability(
                    current_commit, slow_reader, current_files.__getitem__)), \
                patch.object(receipts, "discover", side_effect=inventory.__getitem__), \
                patch("sys.stderr", new=io.StringIO()), patch("sys.stdout", new=io.StringIO()) as log:
            with tempfile.TemporaryDirectory() as root:
                self.assertEqual(receipts.execute(raw_state, Path(root) / "receipt.json"), 0)
        self.assertEqual(events, [changed.split(":", 1)[1], other.split(":", 1)[1]])
        self.assertEqual(raw_state["passes"][unchanged], old_pass)
        self.assertEqual(raw_state["passes"][other], {"commit": current_commit, "run": 10})
        self.assertIn("unavailable in this checkout", log.getvalue())
        source = Path(receipts.__file__).read_text()
        self.assertIn("applicability=SourceApplicability(commit)", source)
        self.assertIn('"applicability_commit": commit', source)

    def test_identical_revision_sources_share_the_bounded_ast_cache(self):
        raw = b"import unittest\nclass Case(unittest.TestCase):\n def test_kept(self): self.assertTrue(True)\n"
        path = "tests/validation/test_probe.py"
        key = "validation:test_probe.Case.test_kept"
        nodes = sum(1 for _ in receipts.ast.walk(receipts.ast.parse(raw)))
        checker = receipts.SourceApplicability(COMMIT, lambda commit, name: raw, lambda name: raw)
        with patch.object(receipts, "MAX_SOURCE_CACHE_AST_NODES", nodes):
            self.assertTrue(checker(key, {"commit": "b" * 40, "run": 1}))
        self.assertEqual(checker.node_count, nodes)
        self.assertEqual(checker.byte_count, len(raw))
        self.assertEqual(set(checker.files), {(COMMIT, path), ("b" * 40, path)})

    def test_changed_revision_sources_still_invalidate_and_obey_the_ast_bound(self):
        old = b"import unittest\nclass Case(unittest.TestCase):\n def test_kept(self): self.assertTrue(True)\n"
        current = old.replace(b"assertTrue(True)", b"assertTrue(False)")
        key = "validation:test_probe.Case.test_kept"
        def checker():
            return receipts.SourceApplicability(
                COMMIT, lambda commit, name: current if commit == COMMIT else old,
                lambda name: current)
        self.assertFalse(checker()(key, {"commit": "b" * 40, "run": 1}))
        nodes = sum(1 for _ in receipts.ast.walk(receipts.ast.parse(current)))
        with patch.object(receipts, "MAX_SOURCE_CACHE_AST_NODES", nodes):
            bounded = checker()
            self.assertFalse(bounded(key, {"commit": "b" * 40, "run": 1}))
        self.assertIn("aggregate AST bound", bounded.refusals[key])

    def test_historical_content_cache_never_skips_current_worktree_integrity(self):
        raw = b"import unittest\nclass Case(unittest.TestCase):\n def test_kept(self): pass\n"
        path = "tests/validation/test_probe.py"
        checker = receipts.SourceApplicability(
            COMMIT, lambda commit, name: raw, lambda name: raw + b"# dirty\n")
        checker.source("b" * 40, path)
        with self.assertRaisesRegex(receipts.IntegrityError, "worktree differs"):
            checker.source(COMMIT, path)
        self.assertNotIn((COMMIT, path), checker.files)

    def test_content_cache_preserves_commit_identity_and_source_path_bounds(self):
        raw = b"import unittest\nclass Case(unittest.TestCase):\n def test_kept(self): pass\n"
        path = "tests/validation/test_probe.py"
        checker = receipts.SourceApplicability(COMMIT, lambda commit, name: raw, lambda name: raw)
        for number in range(1, receipts.MAX_SOURCE_CACHE_FILES + 1):
            checker.source(f"{number:040x}", path)
        with self.assertRaisesRegex(receipts.ReceiptError, "source-cache file bound"):
            checker.source(f"{receipts.MAX_SOURCE_CACHE_FILES + 1:040x}", path)
        nodes = sum(1 for _ in receipts.ast.walk(receipts.ast.parse(raw)))
        separate = receipts.SourceApplicability(COMMIT, lambda commit, name: raw, lambda name: raw)
        with patch.object(receipts, "MAX_SOURCE_CACHE_AST_NODES", nodes):
            separate.source(COMMIT, path)
            with self.assertRaisesRegex(receipts.ReceiptError, "aggregate AST bound"):
                separate.source(COMMIT, "tests/validation/test_other.py")

    def test_sibling_definition_metadata_binds_fixture_without_replaying_bodies(self):
        """ONE new local fixture edge; earlier combined success stays retained."""
        prefix = b'''import unittest
FLAG = None
def configure(value):
    global FLAG
    FLAG = value
    return lambda fn: fn
class Case(unittest.TestCase):
    def test_kept(self):
        self.assertTrue(FLAG)
'''
        old_commit, current_commit = "a" * 40, "b" * 40
        path = "tests/validation/test_fixture.py"
        key = "validation:test_fixture.Case.test_kept"
        prior = {"commit": old_commit, "run": 10}
        for declaration, introspect in (
                (b"    @configure(True)\n    def test_sibling(self):\n", False),
                (b"    def test_sibling(self, value=configure(True)):\n", False),
                (b"    def test_sibling(self, *, value=configure(True)):\n", False),
                (b"    def test_sibling(self, value: configure(True)):\n", True),
                (b"    def test_sibling(self) -> configure(True):\n", True),
                (b"    @configure(True)\n    async def test_sibling(self):\n", False)):
            with self.subTest(declaration=declaration):
                old = prefix + declaration + b"        pass\n"
                changed = old.replace(b"configure(True)", b"configure(False)")
                # Execute only this controlled fixture's class definitions, not
                # any repository or fixture test method. Python may defer an
                # annotation until inspection; its fixture effect is still bound.
                for raw, expected in ((old, True), (changed, False)):
                    namespace = {}
                    exec(compile(raw, "owned-synthetic-fixture", "exec"), namespace)
                    if introspect:
                        namespace["Case"].test_sibling.__annotations__
                    self.assertIs(namespace["FLAG"], expected)
                source = {(old_commit, path): old, (current_commit, path): changed}
                def guard():
                    return receipts.SourceApplicability(
                        current_commit, lambda commit, name: source[commit, name],
                        lambda name: source[current_commit, name])
                invalidated = guard()
                self.assertFalse(invalidated(key, prior))
                invalidated.finish({})
                source[current_commit, path] = old.replace(
                    b"        pass\n", b"        raise AssertionError('body never executed')\n")
                preserved = guard()
                self.assertTrue(preserved(key, prior), "sibling body alone is not fixture metadata")
                preserved.finish({key: prior})

    def test_skip_never_counts_as_success(self):
        state, events = journal(), []
        self.assertEqual(self.execute(state, {
            "validation": [Fake("skip", events, "skip")],
            "operations": [Fake("ops", events)]}), 1)
        self.assertNotIn("validation:skip", state["passes"])

    def test_only_a_skip_reviewed_for_the_ci_image_is_not_a_failure(self):
        """An effort run failed with 2616 tests run, none failed and one reviewed skip."""
        self.assertIn("operations:test_dv_two_track_reader.TwoTrackReader.test_transport_stream",
                      receipts.reviewed_skips())
        with patch.object(receipts, "reviewed_skips", return_value={"operations:meant"}):
            for validation, operations, expected in (
                    ("pass", "skip", 0),   # reviewed
                    ("skip", "skip", 1),   # the validation skip of the same name is not
                    ("fail", "skip", 1)):  # a reviewed skip hides no failure
                with self.subTest(validation=validation):
                    state, events = journal(), []
                    suites = {"validation": [Fake("meant", events, validation)],
                              "operations": [Fake("meant", events, operations)]}
                    self.assertEqual(self.execute(state, suites), expected)
                    # Never a pass, so the next run tries it again.
                    self.assertNotIn("operations:meant", state["passes"])
                    self.assertTrue(state["complete"])

    def test_a_skip_of_the_numpy_control_fails_although_the_image_probe_expects_it(self):
        from validation import selected_python_dependencies as dependencies

        control = dependencies.CASE.split(":", 1)[1]
        self.assertIn("operations:" + control, receipts.reviewed_skips())
        for outcome, expected in (("skip", 1), ("pass", 0)):
            with self.subTest(outcome=outcome), tempfile.TemporaryDirectory() as root, \
                    patch.object(receipts, "SourceApplicability"), \
                    patch.object(receipts, "discover", side_effect={
                        "validation": [Fake("val", [])], "operations": [Fake(control, [])]}.__getitem__), \
                    patch.object(dependencies, "requirements_for_operations"), \
                    patch.object(dependencies, "stage"), patch.object(dependencies, "verify_staged"), \
                    patch.object(dependencies, "IsolatedRgb16Case", return_value=Fake(control, [], outcome)), \
                    patch("sys.stderr", new=io.StringIO()), patch("sys.stdout", new=io.StringIO()):
                state = {**journal(), "applicability_commit": COMMIT}
                self.assertEqual(receipts.execute(state, Path(root) / "receipt.json"), expected)

    def test_isolation_corruption_and_incomplete_refuse(self):
        state = journal()
        state["complete"] = True
        receipts.validate_journal(state, SCOPE, 10, COMMIT)
        for field in ("repository", "pr", "branch", "base"):
            other = dict(SCOPE)
            other[field] = "wrong"
            with self.assertRaises(receipts.ReceiptError):
                receipts.validate_journal(state, other, 10, COMMIT)
        state["complete"] = False
        with self.assertRaises(receipts.ReceiptError):
            receipts.validate_journal(state, SCOPE, 10, COMMIT)
        with self.assertRaises(receipts.ReceiptError):
            receipts.bounded_json(b'{"passes":{},"passes":{}}')

    def test_archive_paths_and_zero_discovery_refuse(self):
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, "w") as target:
            target.writestr("../receipt.json", "{}")
        with self.assertRaises(receipts.ReceiptError):
            receipts.artifact_json(archive.getvalue())
        with patch("unittest.TestLoader.discover", return_value=unittest.TestSuite()):
            with self.assertRaises(receipts.ReceiptError):
                receipts.discover("validation")

    def test_atomic_publication_and_workflow_serialization(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "receipt.json"
            receipts.atomic_json(path, journal())
            self.assertEqual(json.loads(path.read_text()), journal())
            self.assertEqual([p.name for p in path.parent.iterdir()], ["receipt.json"])
        workflow = (Path(__file__).resolve().parents[2] / ".forgejo/workflows/effort-ci.yml").read_text()
        self.assertNotIn("cancel-in-progress: true", workflow)
        self.assertIn("group: python-unit-${{ github.repository }}-${{ github.ref }}", workflow)
        self.assertLess(workflow.index("Publish Python attempt-start marker"),
                        workflow.index("python_unit_receipts run"))
        self.assertIn("if: always() && steps.receipts.outcome == 'success'", workflow)

    def test_missing_expired_and_concurrent_attempts_refuse_before_units(self):
        """History never refuses; this run's own published journal always does."""
        class FakeAPI:
            def __init__(self, mode):
                self.mode = mode

            def pages(self, path, query=None, field=None):
                if path == "/actions/artifacts":
                    if self.mode == "expired":
                        return [{"id": 1, "run_id": 9, "name": receipts.key(SCOPE),
                                 "expired": True, "size_in_bytes": 1}]
                    if self.mode == "current":
                        return [{"id": 1, "run_id": 10, "name": receipts.key(SCOPE),
                                 "expired": False, "size_in_bytes": 1}]
                    return []
                if path == "/actions/runs":
                    return [{"id": 9, "commit_sha": COMMIT}]
                return [{"name": receipts.job_name(SCOPE), "repo_id": 7,
                         "attempt": 1, "status": "running" if self.mode == "concurrent" else "failure"}]
        for mode in ("missing", "expired", "concurrent"):
            with patch("sys.stdout", new=io.StringIO()) as log:
                self.assertEqual(receipts.restore(FakeAPI(mode), SCOPE, 10), {})
            if mode == "expired":
                self.assertIn("Run 9: journal not adopted — final artifact 1 is expired", log.getvalue())
        with self.assertRaisesRegex(receipts.IntegrityError, "already published"):
            receipts.restore(FakeAPI("current"), SCOPE, 10)

    def test_manual_dispatch_rejects_wrong_repo_head_base_and_ambiguity(self):
        class FakeAPI:
            def __init__(self, pulls):
                self.pulls = pulls

            def get(self, path):
                return {"id": 7}

            def pages(self, path, query=None):
                # The unfiltered list takes the forge longer than the request timeout.
                assert (path, query) == ("/pulls", {"state": "open", "head": "codex/fix"})
                return self.pulls
        valid = {"number": 42, "head": {"ref": "codex/fix", "sha": COMMIT,
                                          "repo": {"id": 7}},
                 "base": {"ref": "effort/example", "repo": {"id": 7}}}
        self.assertEqual(receipts.identity(FakeAPI([valid]), "codex/fix", COMMIT), SCOPE)
        for pulls in ([], [valid, valid]):
            with self.assertRaises(receipts.ReceiptError):
                receipts.identity(FakeAPI(pulls), "codex/fix", COMMIT)
        for field, value in (("sha", "b" * 40), ("repo", {"id": 8})):
            wrong = json.loads(json.dumps(valid))
            wrong["head"][field] = value
            with self.assertRaises(receipts.ReceiptError):
                receipts.identity(FakeAPI([wrong]), "codex/fix", COMMIT)
        wrong = json.loads(json.dumps(valid))
        wrong["base"]["ref"] = "main"
        with self.assertRaises(receipts.ReceiptError):
            receipts.identity(FakeAPI([wrong]), "codex/fix", COMMIT)

    def test_local_receipt_requires_hash_bound_writer_attestation(self):
        import hashlib
        import os
        proof = {"version": 1, "repository": 7, "branch": "codex/fix",
                 "suite": "validation", "test_file": "tests/validation/test_fixture.py",
                 "test_file_sha256": "c" * 64, "test_ids": ["test_fixture.Case.test_ok"],
                 "command": "python3 -m unittest named_fixture", "output": "Ran 1 test; OK",
                 "result": {"failed": 0, "errors": 0, "skipped": 0,
                            "expected_failures": 0, "unexpected_successes": 0, "count": 1}}
        raw = json.dumps(proof).encode()
        digest = hashlib.sha256(raw).hexdigest()
        class FakeAPI:
            def __init__(self, permission="write", attested=True):
                self.permission, self.attested = permission, attested

            def pages(self, *args, **kwargs):
                return [{"id": 5, "user": {"id": 2, "login": "writer"},
                         "body": "Python-Unit-Receipt: " + json.dumps({
                             "repository": 7, "pr": 42, "suite": "validation", "sha256": digest})}] if self.attested else []

            def get(self, path):
                return {"user": {"id": 2}, "permission": self.permission}
        with tempfile.TemporaryDirectory() as root:
            directory = Path(root) / "validation/python-unit-local"
            directory.mkdir(parents=True)
            (directory / (digest + ".json")).write_bytes(raw)
            previous = os.getcwd()
            try:
                os.chdir(root)
                passed = receipts.local_receipts(FakeAPI(), SCOPE)
                self.assertIsNone(passed["validation:test_fixture.Case.test_ok"]["commit"])
                # A reader's attestation, or none at all, is not adopted: the
                # receipt's tests run again rather than wedging the PR.
                for api, reason in ((FakeAPI("read"), "not an authenticated repository writer"),
                                    (FakeAPI(attested=False), "no authenticated PR hash attestation")):
                    with patch("sys.stdout", new=io.StringIO()) as log:
                        self.assertEqual(receipts.local_receipts(api, SCOPE), {})
                    self.assertIn(reason, log.getvalue())
                self.assertEqual(receipts.local_receipts(FakeAPI(), {**SCOPE, "pr": 99,
                                                                  "branch": "codex/other"}), {})
            finally:
                os.chdir(previous)

    def test_http_diagnostics_reveal_only_status_and_normalized_path(self):
        import urllib.error
        api = receipts.API("https://forge.example.test/api/v1", "owner/repo", "secret-token")
        class FakeOpener:
            def open(self, request, timeout):
                raise urllib.error.HTTPError(request.full_url, 403, "secret-reason",
                                             {"Authorization": "secret-header"}, io.BytesIO(b"secret-body"))
        api.opener = FakeOpener()
        with self.assertRaises(receipts.ReceiptHTTPError) as caught:
            api.get("/collaborators/writer/permission", {"secret-query": "secret-value"})
        self.assertEqual(str(caught.exception),
                         "HTTP 403 at /repos/owner/repo/collaborators/writer/permission; evidence unavailable")
        self.assertNotIn("secret", str(caught.exception))

    def test_collaborator_403_accepts_only_explicit_verified_owner_enrollment(self):
        class FakeAPI:
            def __init__(self, status=403, permission=None):
                self.status, self.permission = status, permission
            def get(self, path):
                if self.permission is not None:
                    return {"user": {"id": 1}, "permission": self.permission}
                raise receipts.ReceiptHTTPError(self.status, "/repos/noirr/plurx" + path)
        scope = {**SCOPE, "repository": 1}
        owner = {"id": 1, "login": "pjunod"}
        with patch("sys.stderr", new=io.StringIO()):
            receipts.verify_attestor(FakeAPI(), scope, owner)
            for api, candidate_scope, candidate_owner in (
                (FakeAPI(401), scope, owner), (FakeAPI(404), scope, owner),
                (FakeAPI(), SCOPE, owner), (FakeAPI(), scope, {"id": 2, "login": "pjunod"}),
                (FakeAPI(), scope, {"id": 1, "login": "reader"}),
                (FakeAPI(permission="read"), scope, owner)):
                with self.assertRaises(receipts.ReceiptError):
                    receipts.verify_attestor(api, candidate_scope, candidate_owner)

    def test_literal_job_and_step_local_artifact_identity_do_not_need_job_outputs(self):
        workflow = (Path(__file__).resolve().parents[2] / ".forgejo/workflows/effort-ci.yml").read_text()
        preflight = workflow.split("  preflight:", 1)[1].split("  rust_compile:", 1)[0]
        self.assertIn("name: Python unit receipts", preflight)
        self.assertIn("group: python-unit-${{ github.repository }}-${{ github.ref }}", preflight)
        self.assertIn("name: ${{ steps.receipts.outputs.receipt_key }}-start-${{ github.run_id }}", preflight)
        self.assertIn("name: ${{ steps.receipts.outputs.receipt_key }}\n", preflight)
        self.assertNotIn("needs.scope.outputs.receipt_key", preflight)
        self.assertEqual(receipts.job_name(SCOPE), "Python unit receipts")
        self.assertNotEqual(receipts.key(SCOPE), receipts.key({**SCOPE, "pr": 99}))

    def test_effort_node_units_have_only_the_existing_web_lane(self):
        root = Path(__file__).resolve().parents[2]
        workflow = (root / ".forgejo/workflows/effort-ci.yml").read_text()
        preflight = workflow.split("  preflight:", 1)[1].split("  web_static:", 1)[0]
        self.assertNotIn("player-input-contract.test.js", preflight)
        self.assertNotIn("player-dom.test.js", preflight)
        web_lane = workflow.split("  web_static:", 1)[1].split("  apple_compile:", 1)[0]
        self.assertIn("run: make effort-web-static-check", web_lane)
        self.assertNotIn("run: make web-check", web_lane)
        makefile = (root / "Makefile").read_text()
        self.assertIn("player-input-contract.test.js", makefile)
        self.assertIn("player-dom.test.js", makefile)

    def test_real_api_transport_accepts_only_explicit_repository_root_or_safe_suffix(self):
        api = receipts.API("https://forge.example.test/api/v1", "owner/repo", "fixture-token")
        calls = []
        class FakeOpener:
            def open(self, request, timeout):
                calls.append((request.full_url, timeout))
                return io.BytesIO(b'{"id":7}')
        api.opener = FakeOpener()
        self.assertEqual(api.get(""), {"id": 7})
        self.assertEqual(calls, [("https://forge.example.test/api/v1/repos/owner/repo", 15)])
        for unsafe in ("../escape", "/../escape", "relative"):
            with self.assertRaises(receipts.ReceiptError):
                api.get(unsafe)
        self.assertEqual(len(calls), 1)

    def scripted_api(self, *answers):
        """A real client whose opener gives these answers, then repeats the last."""
        api = receipts.API("https://forge.example.test/api/v1", "owner/repo", "fixture-token")
        calls = []
        class FakeOpener:
            def open(self, request, timeout):
                answer = answers[min(len(calls), len(answers) - 1)]
                calls.append((request.full_url, timeout))
                if isinstance(answer, Exception):
                    raise answer
                return io.BytesIO(answer)
        api.opener = FakeOpener()
        return api, calls

    def test_one_slow_or_dropped_answer_does_not_refuse_the_job(self):
        import http.client
        import urllib.error
        for failure in (TimeoutError("read timed out"), urllib.error.URLError(TimeoutError("connect timed out")),
                        ConnectionResetError("reset"), http.client.RemoteDisconnected("closed"),
                        http.client.IncompleteRead(b"partial")):
            api, calls = self.scripted_api(failure, b'{"id":7}')
            with self.subTest(failure=repr(failure)), patch("time.sleep") as pause, \
                    patch("sys.stderr", new=io.StringIO()) as log:
                self.assertEqual(api.get("", {"secret-query": "secret-value"}), {"id": 7})
                self.assertEqual(log.getvalue(), f"{type(failure).__name__} at /api/v1/repos/owner/repo; "
                                                 "asking again (2 of 3)\n")
                self.assertEqual((len(calls), api.requests, pause.call_count), (2, 2, 1))

    def test_a_retry_through_a_proxy_keeps_the_https_scheme(self):
        import urllib.request
        schemes = []
        class Transport(urllib.request.HTTPSHandler):
            def https_open(self, request):
                schemes.append(request.type)
                raise TimeoutError("down")
            def http_open(self, request):
                schemes.append(request.type)
                raise TimeoutError("down")
        api = receipts.API("https://forge.example.test/api/v1", "owner/repo", "fixture-token")
        api.opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({"https": "http://proxy.example.test:8080"}), Transport())
        with patch("time.sleep"), patch.object(urllib.request, "proxy_bypass", return_value=False), \
                self.assertRaisesRegex(receipts.ReceiptError, "TimeoutError"):
            api.get("")
        self.assertEqual(schemes, ["https"] * 3)

    def test_a_short_body_is_asked_for_again(self):
        class Short(io.BytesIO):
            length = 4  # what http.client says is still missing
        short = Short(b'{"id"')
        api, _ = self.scripted_api(b"")
        answers = iter([short, io.BytesIO(b'{"id":7}')])
        api.opener.open = lambda request, timeout: next(answers)
        with patch("time.sleep"):
            self.assertEqual(api.get(""), {"id": 7})
        self.assertEqual(api.requests, 2)

    def test_answers_are_never_retried(self):
        import ssl
        import urllib.error
        def status(code):
            return urllib.error.HTTPError("https://forge.example.test", code, "reason", {}, io.BytesIO())
        for answer in (status(403), status(404), status(429), status(500),
                       urllib.error.URLError(ssl.SSLCertVerificationError("untrusted")),
                       receipts.ReceiptError("Receipt API redirect refused"),
                       b"x" * (receipts.MAX_BYTES + 1), b"not json"):
            api, calls = self.scripted_api(answer, b"{}")
            with self.subTest(answer=repr(answer)[:60]), patch("time.sleep") as pause:
                with self.assertRaises((receipts.ReceiptError, ValueError)):
                    api.get("")
                self.assertEqual((len(calls), pause.call_count), (1, 0))

    def test_retries_are_bounded_per_request_per_client_and_by_the_request_budget(self):
        api, calls = self.scripted_api(TimeoutError("down"))
        sent = []
        with patch("time.sleep"):
            for _ in range(5):
                before = len(calls)
                with self.assertRaisesRegex(receipts.ReceiptError, "TimeoutError at /repos/owner/repo"):
                    api.get("")
                sent.append(len(calls) - before)
            self.assertEqual(sent, [3, 3, 3, 1, 1])
            self.assertEqual(api.requests, len(calls))
            api, calls = self.scripted_api(TimeoutError("down"))
            api.requests = receipts.MAX_REQUESTS - 1
            with self.assertRaisesRegex(receipts.ReceiptError, "TimeoutError"):
                api.get("")
            with self.assertRaisesRegex(receipts.ReceiptError, "budget exhausted"):
                api.get("")
        self.assertEqual(len(calls), 1)

    def test_branch_tip_reads_one_encoded_branch(self):
        api, calls = self.scripted_api(json.dumps({"name": "codex/a+b", "commit": {"id": OLD}}).encode())
        self.assertEqual(receipts.branch_tip(api, "codex/a+b"), OLD)
        self.assertEqual([url for url, _ in calls],
                         ["https://forge.example.test/api/v1/repos/owner/repo/branches/codex%2Fa%2Bb"])
        with self.assertRaisesRegex(receipts.ReceiptError, "another branch"):
            receipts.branch_tip(api, "codex/other")
        for unsafe in ("/branches/%2E%2E%2Fescape", "/branches/.%2E", "/branches/%2", "/branches/%zz", "/a?b"):
            with self.subTest(path=unsafe), self.assertRaisesRegex(receipts.ReceiptError, "Unsafe API path"):
                api.get(unsafe)
        self.assertEqual(len(calls), 2)

    def test_branch_tip_is_none_only_when_the_forge_says_it_is_missing(self):
        class FakeAPI:
            def __init__(self, status):
                self.status = status
            def get(self, path):
                raise receipts.ReceiptHTTPError(self.status, path)
        self.assertIsNone(receipts.branch_tip(FakeAPI(404), "codex/gone"))
        for status in (401, 403, 500):
            with self.subTest(status=status), self.assertRaises(receipts.ReceiptHTTPError):
                receipts.branch_tip(FakeAPI(status), "codex/gone")

    def test_post_success_class_fixture_skip_is_not_silently_green(self):
        events, state = [], journal()
        class Fixture(unittest.TestCase):
            def test_method(self):
                events.append("method")
            @classmethod
            def tearDownClass(cls):
                raise unittest.SkipTest("intentional fixture skip")
        method = Fixture("test_method")
        self.execute(state, {"validation": [method], "operations": [Fake("ops", events)]})
        self.assertIn("validation:" + method.id(), state["passes"])
        self.assertEqual(len(state["fixture_errors"]), 1)
        with self.assertRaises(receipts.ReceiptError):
            receipts.validate_journal(state, SCOPE, 10, COMMIT)

    def test_post_success_class_fixture_error_is_persisted_and_blocks_reuse(self):
        events, state = [], journal()
        class Fixture(unittest.TestCase):
            def test_method(self):
                events.append("method")

            @classmethod
            def tearDownClass(cls):
                raise RuntimeError("intentional post-success fixture failure")
        method = Fixture("test_method")
        self.assertEqual(self.execute(state, {
            "validation": [method], "operations": [Fake("ops", events)]}), 1)
        self.assertIn("validation:" + method.id(), state["passes"])
        self.assertEqual(len(state["fixture_errors"]), 1)
        self.assertIn("tearDownClass", state["fixture_errors"][0])
        with self.assertRaises(receipts.ReceiptError):
            receipts.validate_journal(state, SCOPE, 10, COMMIT)
        with tempfile.TemporaryDirectory() as root:
            with self.assertRaises(receipts.ReceiptError):
                receipts.execute(state, Path(root) / "receipt.json", {
                    "validation": [Fixture("test_method")], "operations": [Fake("ops", events)]})
        self.assertEqual(events, ["method", "ops"])


def archived(value):
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as archive:
        archive.writestr("receipt.json", json.dumps(value))
    return data.getvalue()


class HistoryAPI:
    """Fake forge holding this PR's runs, jobs, markers and final journals."""

    def __init__(self):
        self.runs, self.jobs, self.finals, self.markers, self.zips = [], {}, [], {}, {}
        self.identities = iter(range(1000, 100000))

    def artifact(self, label, run, value, overrides):
        identity = next(self.identities)
        raw = archived(value)
        self.zips[f"/actions/artifacts/{identity}/zip"] = raw
        return {"id": identity, "run_id": run, "name": label, "expired": False,
                "size_in_bytes": len(raw), **(overrides or {})}

    def add(self, run, commit, passes=None, *, attempt=1, job=True, start=True, final=True,
            start_edit=None, final_edit=None, start_item=None, final_item=None, jobs_edit=None):
        """One effort-ci run; by default it published an authentic journal."""
        self.runs.append({"id": run, "commit_sha": commit})
        self.jobs[run] = [{"id": next(self.identities), "run_id": run, "owner_id": 4,
                           "name": receipts.job_name(SCOPE) if job else "", "repo_id": 7,
                           "attempt": attempt, "status": "failure"}]
        (jobs_edit or (lambda value: None))(self.jobs[run])
        passes = dict(passes or {})
        marker = {**journal(), "run": run, "commit": commit, "complete": False,
                  "applicability_commit": commit,
                  "passes": {k: v for k, v in passes.items() if v["run"] != run}}
        complete = {**marker, "complete": True, "passes": passes}
        (start_edit or (lambda value: None))(marker)
        (final_edit or (lambda value: None))(complete)
        if start:
            name = receipts.key(SCOPE) + f"-start-{run}"
            self.markers.setdefault(name, []).append(
                self.artifact(name, run, marker, start_item))
        if final:
            self.finals.append(self.artifact(receipts.key(SCOPE), run, complete, final_item))
        return self

    def pages(self, path, query=None, field=None):
        if path == "/actions/artifacts":
            if query["name"] == receipts.key(SCOPE):
                return list(self.finals)
            return list(self.markers.get(query["name"], []))
        if path == "/actions/runs":
            assert query == {"workflow_id": "effort-ci.yml", "ref": "refs/heads/codex/fix"}
            return list(self.runs)
        if path.startswith("/actions/runs/") and path.endswith("/jobs"):
            return list(self.jobs.get(int(path.split("/")[3]), []))
        if path == "/issues/42/comments":
            return []
        raise AssertionError("unexpected fake API path " + path)

    def bytes(self, path, query=None):
        return self.zips[path]

    def get(self, path):
        raise AssertionError("history needs no single-document reads: " + path)


OLD, NEW = "1" * 40, "2" * 40


def ok(name, run, commit):
    return {"validation:test_fixture.Case." + name: {"commit": commit, "run": run}}


class ReceiptHistoryCase(unittest.TestCase):
    """Earlier evidence is adopted only when authentic; it never refuses."""

    def restore(self, api, run=99, applicability=None):
        with tempfile.TemporaryDirectory() as root, patch("sys.stdout", new=io.StringIO()) as log:
            previous = os.getcwd()
            os.chdir(root)  # no committed local receipts: only the fake forge
            try:
                return receipts.restore(api, SCOPE, run, applicability), log.getvalue()
            finally:
                os.chdir(previous)

    def test_prepare_crash_without_marker_or_journal_does_not_block(self):
        api = HistoryAPI().add(20, OLD, ok("test_a", 20, OLD))
        # Run 21 crashed in prepare: receipt job exists, no marker, no journal.
        api.add(21, NEW, start=False, final=False)
        # Run 22 never reached the receipt job at all.
        api.add(22, NEW, job=False, start=False, final=False)
        api.add(23, NEW, {**ok("test_a", 20, OLD), **ok("test_b", 23, NEW)})
        restored, log = self.restore(api)
        self.assertEqual(restored, {**ok("test_a", 20, OLD), **ok("test_b", 23, NEW)})
        self.assertNotIn("not adopted", log)

    def test_journal_whose_commit_is_absent_locally_is_not_adopted(self):
        """A force-pushed-away journal commit: git cat-file fails for it."""
        def git(*args, cwd):
            return subprocess.check_output(
                ["git", "-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid",
                 "-c", "commit.gpgsign=false", *args], cwd=cwd, text=True,
                stderr=subprocess.DEVNULL).strip()
        source = (b"import unittest\nclass Case(unittest.TestCase):\n"
                  b"    def test_a(self):\n        pass\n    def test_b(self):\n        pass\n")
        with tempfile.TemporaryDirectory() as root:
            git("init", "-q", cwd=root)
            Path(root, "tests/validation").mkdir(parents=True)
            Path(root, "tests/validation/test_fixture.py").write_bytes(source)
            git("add", ".", cwd=root)
            git("commit", "-q", "-m", "old", cwd=root)
            old = git("rev-parse", "HEAD", cwd=root)
            Path(root, "unrelated").write_text("current\n")
            git("add", ".", cwd=root)
            git("commit", "-q", "-m", "current", cwd=root)
            current = git("rev-parse", "HEAD", cwd=root)
            gone = "d" * 40
            with self.assertRaises(subprocess.CalledProcessError):
                git("cat-file", "-e", gone + "^{commit}", cwd=root)
            api = HistoryAPI().add(30, old, ok("test_a", 30, old))
            api.add(31, gone, {**ok("test_a", 30, old), **ok("test_b", 31, gone)})
            previous = os.getcwd()
            os.chdir(root)
            try:
                with patch("sys.stdout", new=io.StringIO()) as log:
                    restored = receipts.restore(api, SCOPE, 99, receipts.SourceApplicability(current))
            finally:
                os.chdir(previous)
        self.assertEqual(restored, ok("test_a", 30, old),
                         "inherited record from an adopted run stays; the absent commit's pass runs again")
        self.assertIn(f"Unit source {gone}:tests/validation/test_fixture.py unavailable", log.getvalue())
        self.assertIn("  validation:test_fixture.Case.test_b\n", log.getvalue())

    # Each case is rejected by exactly one authentication proof.
    UNAUTHENTIC = {
        "start marker missing": dict(start=False),
        "start marker expired": dict(start_item={"expired": True}),
        "start marker for another source": dict(start_edit=lambda v: v.update(commit=OLD)),
        "start marker already complete": dict(start_edit=lambda v: v.update(complete=True)),
        "receipt job re-run": dict(attempt=2),
        "receipt job ambiguous": dict(jobs_edit=lambda jobs: jobs.append(dict(jobs[0]))),
        "receipt job in another repository": dict(jobs_edit=lambda jobs: jobs[0].update(repo_id=8)),
        "receipt job absent": dict(job=False),
        "receipt job still running": dict(jobs_edit=lambda jobs: jobs[0].update(status="running")),
        "final journal expired": dict(final_item={"expired": True}),
        "final journal under another name": dict(final_item={"name": receipts.key(SCOPE) + "-x"}),
        "final journal from another producer": dict(final_edit=lambda v: v.update(scope={**SCOPE, "pr": 43})),
        "final journal incomplete": dict(final_edit=lambda v: v.update(complete=False)),
        "final journal with fixture errors": dict(final_edit=lambda v: v.update(
            fixture_errors=["validation:test_fixture.Case.tearDownClass"])),
    }

    def unauthentic(self, case):
        api = HistoryAPI().add(40, OLD, ok("test_a", 40, OLD))
        api.add(41, NEW, {**ok("test_a", 40, OLD), **ok("test_b", 41, NEW)}, **self.UNAUTHENTIC[case])
        return api

    def test_unauthenticated_journal_is_not_adopted_while_its_sibling_is(self):
        for case in self.UNAUTHENTIC:
            with self.subTest(case=case):
                restored, log = self.restore(self.unauthentic(case))
                self.assertEqual(restored, ok("test_a", 40, OLD))
                self.assertRegex(log, r"Run 41: journal not adopted — .+; its tests run again")
        for edit in ("duplicate", "unlisted"):
            api = HistoryAPI().add(40, OLD, ok("test_a", 40, OLD)).add(41, NEW, ok("test_b", 41, NEW))
            if edit == "duplicate":
                api.finals.append(dict(api.finals[-1], id=api.finals[-1]["id"]))
            else:
                api.runs.pop()
            with self.subTest(edit=edit):
                restored, log = self.restore(api)
                self.assertEqual(restored, ok("test_a", 40, OLD))
                self.assertIn("Run 41: journal not adopted", log)

    def test_every_authentication_proof_is_load_bearing(self):
        """Mutation control: deleting any one proof lets an unauthentic journal in."""
        import ast
        import inspect
        import textwrap
        source = textwrap.dedent(inspect.getsource(receipts.authenticate_journal))
        tree = ast.parse(source)
        body = tree.body[0].body
        proofs = [index for index, node in enumerate(body) if isinstance(node, ast.Expr)
                  and isinstance(node.value, ast.Call) and isinstance(node.value.func, ast.Name)
                  and node.value.func.id in ("require", "validate_journal")]
        self.assertGreaterEqual(len(proofs), 8)
        for index in proofs:
            statement = ast.unparse(body[index])
            # Without a listed run there is no commit to bind; that lookup
            # still fails, so this proof only names the reason.
            if "no effort-ci run" in statement:
                continue
            mutant = copy.deepcopy(tree)
            mutant.body[0].body[index] = ast.Pass()
            namespace = dict(vars(receipts))
            exec(compile(ast.fix_missing_locations(mutant), "mutant", "exec"), namespace)
            with self.subTest(removed=statement), \
                    patch.object(receipts, "authenticate_journal", namespace["authenticate_journal"]):
                adopted = [case for case in self.UNAUTHENTIC
                           if "validation:test_fixture.Case.test_b" in self.restore(self.unauthentic(case))[0]]
                self.assertTrue(adopted, "no control notices this proof is missing")

    def test_inherited_record_from_an_unadopted_run_is_dropped(self):
        api = HistoryAPI().add(49, OLD, ok("test_x", 49, OLD))
        api.add(50, OLD, ok("test_y", 50, OLD), start=False)  # not adopted
        api.add(51, NEW, {**ok("test_x", 49, OLD), **ok("test_y", 50, OLD), **ok("test_z", 51, NEW)})
        restored, log = self.restore(api)
        self.assertEqual(restored, {**ok("test_x", 49, OLD), **ok("test_z", 51, NEW)})
        self.assertIn("Run 50: journal not adopted — start marker missing", log)
        self.assertIn("Run 51: 1 inherited record(s) not adopted — no adopted run recorded it as its own pass", log)

    def test_inherited_record_the_named_run_never_recorded_is_dropped(self):
        api = HistoryAPI().add(59, OLD, ok("test_r", 59, OLD))
        api.add(60, OLD, {**ok("test_p", 60, OLD), **ok("test_r", 59, OLD)})
        # Run 61 credits run 60 with a pass run 60 never recorded, and with
        # one that run 60 only inherited from run 59.
        api.add(61, NEW, {**ok("test_q", 60, OLD), **ok("test_r", 60, OLD),
                          **ok("test_p", 60, OLD), **ok("test_s", 61, NEW)})
        restored, log = self.restore(api)
        self.assertEqual(restored, {**ok("test_p", 60, OLD), **ok("test_r", 59, OLD),
                                    **ok("test_s", 61, NEW)})
        self.assertIn("Run 61: 2 inherited record(s) not adopted", log)

    def test_transport_failure_fetching_old_journal_is_not_adopted(self):
        """The real API transport: a reset or a truncated body never refuses."""
        import http.client
        import urllib.parse
        history = HistoryAPI().add(70, OLD, ok("test_a", 70, OLD))
        history.add(71, NEW, ok("test_b", 71, NEW))
        broken = f"/actions/artifacts/{history.finals[0]['id']}/zip"

        for failure in (ConnectionResetError("reset by fixture-token peer"),
                        http.client.IncompleteRead(b"partial-secret")):
            class Opener:
                def open(self, request, timeout):
                    self.headers = dict(request.header_items())
                    url = urllib.parse.urlsplit(request.full_url)
                    path = url.path.removeprefix("/api/v1/repos/owner/repo")
                    query = dict(urllib.parse.parse_qsl(url.query))
                    if path == broken:
                        raise failure
                    if path in history.zips:
                        return io.BytesIO(history.zips[path])
                    if path.startswith("/actions/runs/") and path.endswith("/jobs"):
                        assert not query
                        return io.BytesIO(json.dumps(history.pages(path)).encode())
                    page = int(query.pop("page"))
                    query.pop("limit")
                    if path == "/actions/runs":
                        body = {"workflow_runs": history.pages(path, query) if page == 1 else []}
                    else:
                        body = history.pages(path, query) if page == 1 else []
                    return io.BytesIO(json.dumps(body).encode())
            api = receipts.API("https://forge.example.test/api/v1", "owner/repo", "fixture-token")
            api.opener = Opener()
            with self.subTest(failure=type(failure).__name__), patch("time.sleep"):
                restored, log = self.restore(api)
                self.assertEqual(restored, ok("test_b", 71, NEW))
                self.assertIn(f"Run 70: journal not adopted — {type(failure).__name__} at "
                              f"/repos/owner/repo{broken}; evidence unavailable", log)
                self.assertNotIn("secret", log)
                self.assertNotIn("fixture-token", log)

    def test_current_run_integrity_still_refuses(self):
        api = HistoryAPI().add(40, OLD, ok("test_a", 40, OLD)).add(99, NEW, ok("test_b", 99, NEW))
        with self.assertRaisesRegex(receipts.IntegrityError, "already published"):
            self.restore(api, run=99)
        environment = {"GITHUB_API_URL": "https://forge.example.test/api/v1",
                       "GITHUB_SERVER_URL": "https://forge.example.test",
                       "GITHUB_REPOSITORY": "owner/repo", "GITHUB_TOKEN": "fixture-token",
                       "GITHUB_SHA": COMMIT, "GITHUB_RUN_ID": "99", "GITHUB_REF_NAME": "codex/fix"}
        for overrides, message in (({"GITHUB_RUN_ATTEMPT": "2"}, "never re-run"),
                                   ({"GITHUB_SERVER_URL": "https://other.example.test"},
                                    "refuse credential forwarding")):
            with self.subTest(message=message), tempfile.TemporaryDirectory() as root, \
                    patch.dict(os.environ, {**environment, **overrides}), \
                    patch.object(receipts.subprocess, "check_output", return_value=COMMIT + "\n"), \
                    patch.object(receipts, "identity", side_effect=AssertionError("no forge request")):
                previous = os.getcwd()
                os.chdir(root)
                try:
                    with self.assertRaisesRegex(receipts.ReceiptError, message):
                        receipts.main(["prepare"])
                finally:
                    os.chdir(previous)


if __name__ == "__main__":
    unittest.main()
