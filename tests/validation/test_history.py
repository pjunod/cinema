from __future__ import annotations

import contextlib
import io
import json
import os
import subprocess
from pathlib import Path
import tempfile
import textwrap
import unittest
from unittest import mock

from validation.history import (
    CORRECTIVE_RE,
    ISSUE_RE,
    HistoryError,
    _audit_tips,
    _write_report,
    audit_history,
    authenticated_history_baseline,
    landing_commit_title,
    load_client_fixes,
    load_coverage,
    load_merge_ledger,
    verify_migration_fidelity,
)
from validation.runner import load_catalog


CATALOG = """
version = 1

[settings]
profiles = ["commit"]
always_checks = ["baseline"]

[[checks]]
id = "baseline"
title = "Baseline"
command = "true"
profiles = ["commit"]

[[points]]
id = "app"
title = "Application"
contract = "The app works."
paths = ["src/**", "crates/**", "clients/**", "tests/**", "docs/**"]
checks = ["baseline"]
"""


class RepositoryFixture(unittest.TestCase):
    """The fixture-repository harness, shared by every case in this file.

    A base class with no tests of its own: subclassing a case that has tests
    would re-run them under every subclass's name.
    """

    def repository(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        subprocess.run(["git", "init", "-q"], cwd=root, check=True)
        subprocess.run(["git", "config", "user.name", "History Test"], cwd=root, check=True)
        subprocess.run(
            ["git", "config", "user.email", "history@example.invalid"], cwd=root, check=True
        )
        (root / "src").mkdir()
        (root / "crates").mkdir()
        (root / "tests").mkdir()
        (root / "docs").mkdir()
        catalog_path = root / "points.toml"
        catalog_path.write_text(CATALOG, encoding="utf-8")
        coverage_dir = root / "regressions.d"
        coverage_dir.mkdir()
        return root, load_catalog(catalog_path), coverage_dir

    @staticmethod
    def write_coverage(coverage: Path, name: str, body: str) -> Path:
        """Write one `[[coverage]]` fragment, the way an author adds a mapping."""

        path = coverage / name
        path.write_text(
            "version = 1\n\n[[coverage]]\n" + textwrap.dedent(body).lstrip(),
            encoding="utf-8",
        )
        return path

    @staticmethod
    def commit(root: Path, subject: str):
        subprocess.run(["git", "add", "-A"], cwd=root, check=True)
        subprocess.run(["git", "commit", "-qm", subject], cwd=root, check=True)
        return subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=root, check=True, text=True,
            stdout=subprocess.PIPE
        ).stdout.strip()


class ClientFixSupplementsCase(RepositoryFixture):
    def fixture(self):
        root, catalog, coverage = self.repository()
        (root / "clients").mkdir()
        (root / "clients/app.swift").write_text("func primaryPolicy() {}\nfunc extraPolicy() {}\n")
        (root / "tests/client.swift").write_text("func testPrimaryPolicy() {}\nfunc testExtraPolicy() {}\n")
        sha = self.commit(root, "fix(client): restore policy and extra observation")
        path = root / "tests/client-fixes.toml"
        return root, catalog, coverage, path, sha

    @staticmethod
    def row(identifier, commits, supplements=None, extra=False):
        relation = "" if supplements is None else f'supplements = "{supplements}"\n'
        source = "extraPolicy" if extra else "primaryPolicy"
        test = "testExtraPolicy" if extra else "testPrimaryPolicy"
        return (
            f'[[fixes]]\nid = "{identifier}"\ncommits = {json.dumps(commits)}\n'
            + relation
            + f'source = "clients/app.swift"\nsource_anchor = "{source}"\n'
            + f'test = "tests/client.swift"\ntest_anchor = "{test}"\n'
        )

    def test_supplement_retains_live_obligations_and_one_commit_owner(self):
        root, catalog, coverage, path, sha = self.fixture()
        path.write_text("version = 1\n" + self.row("primary", [sha[:12]])
                        + self.row("extra", [], "primary", extra=True))
        ledger = load_client_fixes(path)
        self.assertEqual(ledger.fixes[1].supplements, "primary")
        report = audit_history(root, catalog, coverage)
        self.assertEqual(report.errors, ())
        self.assertEqual(report.anchored_count, 1)

    def test_supplement_relationship_rejects_missing_self_chain_empty_and_owned_commits(self):
        root, catalog, coverage, path, sha = self.fixture()
        primary = self.row("primary", [sha[:12]])
        cases = {
            "missing parent": primary + self.row("extra", [], "missing"),
            "self": primary + self.row("extra", [], "extra"),
            "chain": primary + self.row("extra", [], "primary") + self.row("next", [], "extra"),
            "cycle": self.row("one", [], "two") + self.row("two", [], "one"),
            "orphan empty": primary + self.row("extra", []),
            "owned commits": primary + self.row("extra", [sha[:12]], "primary"),
            "empty parent id": primary + self.row("extra", [], ""),
            "ambiguous parent": primary + primary + self.row("extra", [], "primary"),
        }
        for name, rows in cases.items():
            with self.subTest(relationship=name):
                path.write_text("version = 1\n" + rows)
                with self.assertRaises(HistoryError):
                    load_client_fixes(path)

    def test_supplement_lost_source_and_test_anchors_still_fail_audit(self):
        root, catalog, coverage, path, sha = self.fixture()
        path.write_text("version = 1\n" + self.row("primary", [sha[:12]])
                        + self.row("extra", [], "primary", extra=True))
        for target, kept, kind in (
            (root / "clients/app.swift", "func primaryPolicy() {}\n", "source"),
            (root / "tests/client.swift", "func testPrimaryPolicy() {}\n", "test"),
        ):
            with self.subTest(anchor=kind):
                original = target.read_text()
                target.write_text(kept)
                report = audit_history(root, catalog, coverage)
                self.assertTrue(any(f"lost {kind} anchor" in error for error in report.errors))
                target.write_text(original)

    def test_supplement_does_not_allow_duplicate_primary_commit_ownership(self):
        root, catalog, coverage, path, sha = self.fixture()
        path.write_text("version = 1\n" + self.row("primary", [sha[:8]])
                        + self.row("second", [sha[:12]])
                        + self.row("extra", [], "primary", extra=True))
        report = audit_history(root, catalog, coverage)
        self.assertTrue(any("anchored more than once" in error for error in report.errors))


class HistoryAuditCase(RepositoryFixture):
    def test_fix_with_a_direct_regression_test_needs_no_ledger_entry(self):
        root, catalog, coverage = self.repository()
        (root / "src/app.rs").write_text("pub fn answer() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/app.rs").write_text(
            "pub fn answer() -> u8 { 2 }\n\n#[test]\nfn fixed_answer() { assert_eq!(answer(), 2); }\n",
            encoding="utf-8",
        )
        self.commit(root, "fix: return the corrected answer")

        report = audit_history(root, catalog, coverage)

        self.assertEqual(report.errors, ())
        self.assertEqual(report.mapped_count, 0)
        self.assertEqual(report.ignored_count, 0)
        self.assertEqual(report.direct_count, 1)

    def test_issue_discovery_scans_only_needed_patches_and_preserves_point_order(self):
        from validation import history

        root, _, _ = self.repository()
        catalog_path = root / "points.toml"
        catalog_path.write_text(CATALOG + textwrap.dedent("""\

            [[points]]
            id = "a-detail"
            title = "Application detail"
            contract = "Application detail works."
            paths = ["src/**"]
            checks = ["baseline"]
            """), encoding="utf-8")
        catalog = load_catalog(catalog_path)
        (root / "src/app.rs").write_text("fn answer() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/app.rs").write_text("fn answer() -> u8 { 2 }\n", encoding="utf-8")
        (root / "tests/direct").write_text("test fixture\n", encoding="utf-8")
        direct = self.commit(root, "fix: add a regression fixture")
        (root / "src/old.rs").write_text("#[test]\n", encoding="utf-8")
        gone = self.commit(root, "fix: change a temporary source")
        (root / "src/app.rs").write_text("#[test]\nfn test_answer() {}\n", encoding="utf-8")
        inline = self.commit(root, "fix: add an inline regression")
        (root / "src/old.rs").unlink()

        with mock.patch.object(history, "_git", wraps=history._git) as git, \
             mock.patch.object(history, "_patches", wraps=history._patches) as patches, \
             mock.patch.object(history, "normalize_path", wraps=history.normalize_path) as classified, \
             mock.patch.object(history, "glob_regex", wraps=history.glob_regex) as compiled:
            issues = {issue.sha: issue for issue in history.discover_issues(root, catalog)}

        self.assertEqual(set(issues), {direct, gone, inline})
        self.assertTrue(issues[direct].direct_test_evidence)
        self.assertFalse(issues[gone].direct_test_evidence)
        self.assertTrue(issues[inline].direct_test_evidence)
        self.assertEqual(issues[direct].point_ids, ("app", "a-detail"))
        self.assertEqual(issues[inline].point_ids, ("app", "a-detail"))
        # Only the commit with no surviving test path needs its patch read,
        # and every commit's paths and patches come from one `git log` each:
        # a process per commit was most of the audit's running time.
        self.assertEqual([call.args[1] for call in patches.call_args_list], [[inline]])
        self.assertEqual(sum(call.args[1:3] == ("-c", "log.showRoot=true") for call in git.call_args_list), 2)
        self.assertFalse([call for call in git.call_args_list if call.args[1] in ("show", "diff-tree")])
        # Each path is classified once, and each catalog pattern compiled once
        # per audit, however many commits touch it.
        self.assertEqual(sum(call.args[0] == "src/app.rs" for call in classified.call_args_list), 1)
        self.assertEqual(
            sorted(call.args[0] for call in compiled.call_args_list),
            sorted(pattern for point in catalog.points for pattern in point.paths),
        )

    def test_fix_without_a_test_must_name_current_check_evidence(self):
        root, catalog, coverage = self.repository()
        (root / "src/app.rs").write_text("pub fn answer() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/app.rs").write_text("pub fn answer() -> u8 { 2 }\n", encoding="utf-8")
        sha = self.commit(root, "fix: return the corrected answer")

        missing = audit_history(root, catalog, coverage)
        self.assertTrue(any(sha[:8] in error for error in missing.errors))

        self.write_coverage(
            coverage,
            f"{sha[:8]}-app.toml",
            f"""
            commits = ["{sha[:8]}"]
            points = ["app"]
            checks = ["baseline"]
            reason = "The current baseline exercises this generated behavior."
            """,
        )
        covered = audit_history(root, catalog, coverage)
        self.assertEqual(covered.errors, ())

    def test_a_merge_in_progress_audits_both_parents(self):
        """The hook runs before the merge commit exists, so it must see both sides.

        `git log` from HEAD sees only the first parent, but the merged tree
        already carries the second parent's coverage fragments. Auditing from
        HEAD alone therefore reports every one of those mappings as describing a
        commit that does not exist -- refusing a merge in which nothing is
        wrong, and leaving no way to merge into an effort branch at all short of
        skipping the hook. The audited population is the history the resulting
        commit will actually have.
        """

        root, catalog, coverage = self.repository()
        (root / "src/app.rs").write_text("pub fn answer() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        base = subprocess.run(
            ["git", "rev-parse", "--abbrev-ref", "HEAD"],
            cwd=root, check=True, text=True, stdout=subprocess.PIPE,
        ).stdout.strip()

        def corrective(branch: str, value: str, module: str) -> str:
            subprocess.run(["git", "checkout", "-q", "-b", branch, base], cwd=root, check=True)
            # The other branch's fragment was the only file in `regressions.d`,
            # and git does not track an empty directory, so checking out the
            # base takes the directory with it.
            coverage.mkdir(parents=True, exist_ok=True)
            (root / "src" / module).write_text(
                "pub fn answer() -> u8 { %s }\n" % value, encoding="utf-8"
            )
            sha = self.commit(root, "fix: return the corrected answer from %s" % module)
            self.write_coverage(
                coverage,
                f"{sha[:8]}-app.toml",
                f"""
                commits = ["{sha[:8]}"]
                points = ["app"]
                checks = ["baseline"]
                reason = "The current baseline exercises this generated behavior."
                """,
            )
            # Two commits, the way a mapping is really made: the fix, then the
            # fragment naming it. So the tip the merge records is the mapping
            # commit, not the fix.
            return sha, self.commit(root, "validation: map %s" % sha[:8])

        corrective("ours", "2", "app.rs")
        theirs, theirs_tip = corrective("theirs", "3", "other.rs")

        subprocess.run(["git", "checkout", "-q", "ours"], cwd=root, check=True)
        merge = subprocess.run(
            ["git", "merge", "--no-commit", "--no-ff", "-q", "theirs"],
            cwd=root, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )
        self.assertEqual(merge.returncode, 0, merge.stdout)
        self.assertTrue((root / ".git/MERGE_HEAD").is_file(), "expected a merge in progress")

        self.assertEqual(_audit_tips(root), ("HEAD", theirs_tip))
        self.assertEqual(audit_history(root, catalog, coverage).errors, ())

        # The same tree, audited from HEAD alone, is what the hook was doing:
        # the other parent's mapping describes a commit it cannot see.
        (root / ".git/MERGE_HEAD").unlink()
        self.assertEqual(_audit_tips(root), ("HEAD",))
        one_sided = audit_history(root, catalog, coverage).errors
        self.assertTrue(
            any(f"{theirs[:8]} matches 0 audited commits" in error for error in one_sided),
            one_sided,
        )

    def test_explicit_ledger_survives_a_non_corrective_squash_title(self):
        root, catalog, coverage = self.repository()
        (root / "src/app.rs").write_text(
            "pub fn imported() -> bool { true }\n", encoding="utf-8"
        )
        sha = self.commit(root, "Import state into a fresh target (#119)")
        self.write_coverage(
            coverage,
            f"{sha[:8]}-app.toml",
            f"""
            commits = ["{sha[:8]}"]
            points = ["app"]
            checks = ["baseline"]
            reason = "The current import contract exercises the squash-merged behavior."
            """,
        )

        report = audit_history(root, catalog, coverage)

        self.assertEqual(report.errors, ())
        self.assertEqual(report.mapped_count, 1)

    def test_client_anchor_survives_a_non_corrective_squash_title(self):
        root, catalog, coverage = self.repository()
        (root / "clients").mkdir()
        (root / "clients/app.swift").write_text(
            "func restoredPolicy() {}\n", encoding="utf-8"
        )
        (root / "tests/client.swift").write_text(
            "func testRestoredPolicy() {}\n", encoding="utf-8"
        )
        subject = "Persist saved client policy (#120)"
        self.assertIsNone(ISSUE_RE.search(subject))
        sha = self.commit(root, subject)
        (root / "tests/client-fixes.toml").write_text(
            textwrap.dedent(
                f"""
                version = 1

                [[fixes]]
                id = "client.restored-policy"
                commits = ["{sha[:8]}"]
                source = "clients/app.swift"
                source_anchor = "restoredPolicy"
                test = "tests/client.swift"
                test_anchor = "testRestoredPolicy"
                """
            ),
            encoding="utf-8",
        )

        report = audit_history(root, catalog, coverage)

        self.assertEqual(report.errors, ())
        self.assertEqual(report.anchored_count, 1)

    def test_commit_prefixes_must_be_stable_lowercase_shas(self):
        root, catalog, coverage = self.repository()
        (root / "src/app.rs").write_text(
            "pub fn answer() -> u8 { 1 }\n", encoding="utf-8"
        )
        self.commit(root, "feat: seed")
        for prefix in ("", "a", "123456", "ABCDEF0", "123456g", "a" * 41):
            with self.subTest(prefix=prefix):
                self.write_coverage(
                    coverage,
                    "candidate-app.toml",
                    f"""
                    commits = ["{prefix}"]
                    points = ["app"]
                    checks = ["baseline"]
                    reason = "Invalid prefixes must fail before history inspection."
                    """,
                )
                with self.assertRaises(HistoryError) as raised:
                    audit_history(root, catalog, coverage)
                self.assertEqual(
                    str(raised.exception),
                    "candidate-app.toml commits must contain Git SHA prefixes",
                )

    def test_one_commit_cannot_use_two_client_anchor_prefixes(self):
        root, catalog, coverage = self.repository()
        (root / "clients").mkdir()
        (root / "clients/app.swift").write_text(
            "func restoredPolicy() {}\n", encoding="utf-8"
        )
        (root / "tests/client.swift").write_text(
            "func testRestoredPolicy() {}\n", encoding="utf-8"
        )
        sha = self.commit(root, "fix(client): restore saved policy")
        rows = []
        for identifier, prefix in (("short", sha[:8]), ("long", sha[:12])):
            rows.append(
                textwrap.dedent(
                    f"""
                    [[fixes]]
                    id = "client.{identifier}"
                    commits = ["{prefix}"]
                    source = "clients/app.swift"
                    source_anchor = "restoredPolicy"
                    test = "tests/client.swift"
                    test_anchor = "testRestoredPolicy"
                    """
                )
            )
        (root / "tests/client-fixes.toml").write_text(
            "version = 1\n" + "".join(rows), encoding="utf-8"
        )

        report = audit_history(root, catalog, coverage)

        self.assertTrue(any("anchored more than once" in error for error in report.errors))

    def test_unknown_checks_and_duplicate_commit_coverage_fail_loudly(self):
        root, catalog, coverage = self.repository()
        (root / "src/app.rs").write_text("pub fn answer() -> u8 { 1 }\n", encoding="utf-8")
        sha = self.commit(root, "fix: seed the corrected answer")
        self.write_coverage(
            coverage,
            f"{sha[:8]}-first.toml",
            f"""
            commits = ["{sha[:8]}"]
            points = ["app"]
            checks = ["missing"]
            reason = "First claim."
            """,
        )
        self.write_coverage(
            coverage,
            f"{sha[:8]}-second.toml",
            f"""
            commits = ["{sha[:8]}"]
            points = ["app"]
            checks = ["baseline"]
            reason = "Duplicate claim."
            """,
        )

        report = audit_history(root, catalog, coverage)

        self.assertTrue(any("unknown check missing" in error for error in report.errors))
        self.assertTrue(any("covered more than once" in error for error in report.errors))

    def test_documentation_correction_can_be_explicitly_ignored(self):
        root, catalog, coverage = self.repository()
        (root / "docs/plan.md").write_text("Correct explanation.\n", encoding="utf-8")
        sha = self.commit(root, "docs: correct the explanation")
        self.write_coverage(
            coverage,
            f"{sha[:8]}-non-runtime.toml",
            f"""
            commits = ["{sha[:8]}"]
            reason = "Documentation only; no executable behavior changed."
            ignore = true
            """,
        )

        report = audit_history(root, catalog, coverage)

        self.assertEqual(report.errors, ())
        self.assertEqual(report.mapped_count, 0)
        self.assertEqual(report.ignored_count, 1)

    def test_runtime_fix_cannot_hide_behind_an_unrelated_test_edit(self):
        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text(
            "pub fn answer() -> u8 { 1 }\n", encoding="utf-8"
        )
        base = self.commit(root, "feat: seed runtime")
        (root / "crates/app.rs").write_text(
            "pub fn answer() -> u8 { 2 }\n", encoding="utf-8"
        )
        (root / "tests/unrelated.rs").write_text(
            "#[test]\nfn unrelated() { assert_eq!(1, 1); }\n", encoding="utf-8"
        )
        (root / "tests/client-fixes.toml").write_text(
            textwrap.dedent(
                f"""
                version = 1
                enforce_after = "{base[:8]}"
                """
            ),
            encoding="utf-8",
        )
        sha = self.commit(root, "Address runtime review feedback")

        report = audit_history(root, catalog, coverage)

        self.assertTrue(
            any(
                sha[:8] in error and "needs an explicit" in error
                for error in report.errors
            ),
            report.errors,
        )

    @staticmethod
    def git(root: Path, *args: str) -> str:
        env = os.environ.copy()
        for name in (
            "GIT_COMMON_DIR",
            "GIT_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_PREFIX",
            "GIT_SHALLOW_FILE",
            "GIT_WORK_TREE",
        ):
            env.pop(name, None)
        return subprocess.run(
            ["git", *args], cwd=root, check=True, text=True,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            env=env,
        ).stdout.strip()

    def pending_merge(self, root: Path, *, client: bool = False):
        (root / "docs/base.md").write_text("seed\n", encoding="utf-8")
        base = self.commit(root, "feat: seed")
        self.git(root, "checkout", "-qb", "incoming")
        source = root / ("clients/app.swift" if client else "crates/app.rs")
        source.parent.mkdir(exist_ok=True)
        source.write_text("corrected behavior\n", encoding="utf-8")
        (root / "tests/unrelated.rs").write_text(
            "#[test]\nfn unrelated() {}\n", encoding="utf-8"
        )
        incoming = self.commit(root, "fix: retain corrected behavior")
        self.git(root, "checkout", "-qb", "current", base)
        (root / "docs/current.md").write_text("current\n", encoding="utf-8")
        self.commit(root, "docs: describe current branch")
        self.git(root, "merge", "--no-commit", "--no-ff", "incoming")
        return base, incoming

    def map_commit(self, coverage: Path, sha: str):
        self.write_coverage(
            coverage, f"{sha[:8]}-app.toml",
            f'''commits = ["{sha[:8]}"]
points = ["app"]
checks = ["baseline"]
reason = "Focused current regression evidence covers the incoming behavior."
''',
        )

    def test_pending_merge_accepts_mapping_only_for_its_actual_parents(self):
        root, catalog, coverage = self.repository()
        base, incoming = self.pending_merge(root)
        self.map_commit(coverage, incoming)
        (root / "tests/client-fixes.toml").write_text(
            f'version = 1\nenforce_after = "{base}"\n', encoding="utf-8"
        )
        report = audit_history(root, catalog, coverage)
        self.assertEqual(report.errors, ())
        self.assertEqual(report.covered_by_entry, (incoming,))

        # Once the merge is aborted, a merely existing branch is not evidence.
        self.git(root, "merge", "--abort")
        report = audit_history(root, catalog, coverage)
        self.assertTrue(any("matches 0 audited commits" in error for error in report.errors))

    def test_pending_merge_enforces_incoming_runtime_mapping(self):
        root, catalog, coverage = self.repository()
        base, incoming = self.pending_merge(root)
        (root / "tests/client-fixes.toml").write_text(
            f'version = 1\nenforce_after = "{base}"\n', encoding="utf-8"
        )
        report = audit_history(root, catalog, coverage)
        self.assertTrue(any(
            incoming[:8] in error and "needs an explicit" in error
            for error in report.errors
        ), report.errors)

    def test_pending_merge_enforces_incoming_client_anchor(self):
        root, catalog, coverage = self.repository()
        base, incoming = self.pending_merge(root, client=True)
        (root / "tests/client-fixes.toml").write_text(
            f'version = 1\nenforce_after = "{base}"\n', encoding="utf-8"
        )
        report = audit_history(root, catalog, coverage)
        self.assertTrue(any(
            incoming[:8] in error and "needs a tests/client-fixes.toml anchor row" in error
            for error in report.errors
        ), report.errors)

    def test_pending_merge_in_linked_worktree_uses_worktree_local_heads(self):
        root, catalog, coverage = self.repository()
        _, incoming = self.pending_merge(root)
        self.git(root, "merge", "--abort")
        with tempfile.TemporaryDirectory() as directory:
            linked = Path(directory) / "linked"
            self.git(root, "worktree", "add", "-b", "linked", str(linked), "HEAD")
            self.git(linked, "merge", "--no-commit", "--no-ff", "incoming")
            self.map_commit(coverage, incoming)
            self.assertEqual(audit_history(linked, catalog, coverage).errors, ())
            self.assertTrue(any(
                "matches 0 audited commits" in error
                for error in audit_history(root, catalog, coverage).errors
            ))

    def test_pending_merge_rejects_malformed_or_non_commit_heads(self):
        root, catalog, coverage = self.repository()
        self.pending_merge(root)
        merge_path = root / self.git(root, "rev-parse", "--git-path", "MERGE_HEAD")
        tree = self.git(root, "rev-parse", "HEAD^{tree}")
        for invalid in ("", "HEAD\n", "--all\n", "a" * 40 + "\n", tree + "\n", "\xff\n"):
            with self.subTest(invalid=invalid):
                merge_path.write_text(invalid, encoding="utf-8")
                with self.assertRaises(HistoryError):
                    audit_history(root, catalog, coverage)

    def test_pending_octopus_merge_audits_every_parent_once(self):
        root, catalog, coverage = self.repository()
        base, first = self.pending_merge(root)
        self.git(root, "merge", "--abort")
        self.git(root, "checkout", "-qb", "second", base)
        (root / "src/second.rs").write_text("second correction\n", encoding="utf-8")
        second = self.commit(root, "fix: retain second behavior")
        self.git(root, "checkout", "current")
        self.git(root, "merge", "--no-commit", "--no-ff", "incoming", "second")
        self.map_commit(coverage, first)
        self.map_commit(coverage, second)
        report = audit_history(root, catalog, coverage)
        self.assertEqual(report.errors, ())
        self.assertEqual(set(report.covered_by_entry), {first, second})
        self.assertEqual(len(report.issues), 2)


class CoverageDirectoryCase(unittest.TestCase):
    """The regression ledger must survive concurrent corrective changes.

    A shared append-only file made every merge to `main` conflict every other
    open pull request that carried a mapping, and clearing that conflict with a
    rebase stranded the reviewer's exact-SHA approval. One entry per file makes
    the collision impossible instead of merely rare.
    """

    @staticmethod
    def git(root: Path, *arguments: str) -> subprocess.CompletedProcess:
        return subprocess.run(
            ["git", *arguments], cwd=root, check=True, text=True, stdout=subprocess.PIPE
        )

    @staticmethod
    def fragment(root: Path, name: str, commit: str, reason: str) -> None:
        (root / "validation/regressions.d" / name).write_text(
            textwrap.dedent(
                f"""
                version = 1

                [[coverage]]
                commits = ["{commit}"]
                points = ["app"]
                checks = ["baseline"]
                reason = "{reason}"
                """
            ).lstrip(),
            encoding="utf-8",
        )

    def repository(self) -> Path:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.git(root, "init", "-q", "-b", "main")
        self.git(root, "config", "user.name", "Ledger Test")
        self.git(root, "config", "user.email", "ledger@example.invalid")
        (root / "validation/regressions.d").mkdir(parents=True)
        self.fragment(root, "0000aa11-seed.toml", "0000aa11", "Seeded before either branch.")
        self.git(root, "add", "-A")
        self.git(root, "commit", "-qm", "seed the ledger")
        return root

    def branch_adding(self, root: Path, name: str, fragment: str, commit: str) -> None:
        self.git(root, "checkout", "-q", "-b", name, "main")
        self.fragment(root, fragment, commit, f"Added independently on {name}.")
        self.git(root, "add", "-A")
        self.git(root, "commit", "-qm", f"fix: map {commit}")

    def merged(self, root: Path, name: str, first: str, second: str) -> tuple[str, ...]:
        self.git(root, "checkout", "-q", "-b", name, "main")
        for branch in (first, second):
            merge = subprocess.run(
                ["git", "merge", "--no-edit", "-q", branch],
                cwd=root,
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
            )
            self.assertEqual(
                merge.returncode,
                0,
                f"merging {branch} into {name} conflicted:\n{merge.stdout}",
            )
        entries = load_coverage(root / "validation/regressions.d")
        return tuple(entry.commits[0] for entry in entries)

    def test_independent_mappings_merge_cleanly_in_either_order(self):
        root = self.repository()
        self.branch_adding(root, "alpha", "1111bb22-app.toml", "1111bb22")
        self.branch_adding(root, "beta", "2222cc33-app.toml", "2222cc33")

        expected = ("0000aa11", "1111bb22", "2222cc33")
        self.assertEqual(self.merged(root, "alpha-first", "alpha", "beta"), expected)
        self.assertEqual(self.merged(root, "beta-first", "beta", "alpha"), expected)

    def test_a_shared_append_only_ledger_is_what_conflicted(self):
        root = self.repository()
        shared = root / "validation/shared.toml"
        shared.write_text("version = 1\n", encoding="utf-8")
        self.git(root, "add", "-A")
        self.git(root, "commit", "-qm", "seed a shared tail")
        for branch, commit in (("gamma", "3333dd44"), ("delta", "4444ee55")):
            self.git(root, "checkout", "-q", "-b", branch, "main")
            shared.write_text(
                shared.read_text(encoding="utf-8")
                + f'\n[[coverage]]\ncommits = ["{commit}"]\n',
                encoding="utf-8",
            )
            self.git(root, "add", "-A")
            self.git(root, "commit", "-qm", f"fix: map {commit}")

        self.git(root, "checkout", "-q", "gamma")
        merge = subprocess.run(
            ["git", "merge", "--no-edit", "-q", "delta"],
            cwd=root,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )

        self.assertNotEqual(merge.returncode, 0)
        self.assertIn("<<<<<<<", shared.read_text(encoding="utf-8"))

    def test_a_fragment_must_be_named_after_its_first_mapped_commit(self):
        root = self.repository()
        self.fragment(root, "unrelated-name.toml", "5555ff66", "Named after nothing.")

        with self.assertRaises(HistoryError) as raised:
            load_coverage(root / "validation/regressions.d")

        self.assertIn("5555ff66", str(raised.exception))

    def test_a_fragment_holds_exactly_one_entry(self):
        root = self.repository()
        path = root / "validation/regressions.d/6666aa77-app.toml"
        self.fragment(root, path.name, "6666aa77", "First.")
        path.write_text(
            path.read_text(encoding="utf-8")
            + '\n[[coverage]]\ncommits = ["7777bb88"]\nreason = "Second."\nignore = true\n',
            encoding="utf-8",
        )

        with self.assertRaises(HistoryError) as raised:
            load_coverage(root / "validation/regressions.d")

        self.assertIn("exactly one", str(raised.exception))

    def test_a_reintroduced_shared_ledger_is_refused(self):
        root = self.repository()
        (root / "validation/regressions.toml").write_text(
            "version = 1\n", encoding="utf-8"
        )

        with self.assertRaises(HistoryError) as raised:
            load_coverage(root / "validation/regressions.d")

        self.assertIn("no longer the regression ledger", str(raised.exception))

    def test_migration_fidelity_catches_a_dropped_multi_commit_member(self):
        root = self.repository()
        legacy = root / "legacy-regressions.toml"
        legacy.write_text(
            textwrap.dedent(
                """
                version = 1

                [[coverage]]
                commits = ["0000aa11", "1111bb22"]
                points = ["app"]
                checks = ["baseline"]
                reason = "Seeded before either branch."
                """
            ).lstrip(),
            encoding="utf-8",
        )

        with self.assertRaises(HistoryError) as raised:
            verify_migration_fidelity(legacy, root / "validation/regressions.d")
        self.assertIn("1 missing and 1 extra", str(raised.exception))

        (root / "validation/regressions.d/0000aa11-seed.toml").write_text(
            textwrap.dedent(
                """
                version = 1

                [[coverage]]
                commits = ["0000aa11", "1111bb22"]
                points = ["app"]
                checks = ["baseline"]
                reason = "Seeded before either branch."
                """
            ).lstrip(),
            encoding="utf-8",
        )
        verify_migration_fidelity(legacy, root / "validation/regressions.d")


class CorrectiveBoundaryCase(RepositoryFixture):
    """The freeze of §3.1/§3.2, proved on both sides of the boundary.

    Narrowing the corrective rule weakens the audit this repository has lived
    under, so the narrowing is bounded by a commit rather than applied to the
    whole history. Everything at or before the boundary keeps the rule it was
    written under and the `regressions.d/` fragments that answer it;
    everything past it is judged by `CORRECTIVE_RE` and answers with a
    `Regression-Test:` trailer on its landing commit. Both halves of that
    sentence need a test, because either one failing silently is the whole
    audit going quiet.
    """

    def ledger(self, root: Path, enforce_after=None, errata=()) -> Path:
        path = root / "merge-errata.toml"
        lines = ["version = 1", ""]
        if enforce_after:
            lines.append(f'enforce_after = "{enforce_after}"')
        if errata:
            for commit, reason in errata:
                lines.append("")
                lines.append("[[errata]]")
                lines.append(f'commit = "{commit}"')
                lines.append(f'reason = "{reason}"')
        else:
            lines.append("errata = []")
        path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        return path

    @staticmethod
    def commit_with_trailers(root: Path, subject: str, *trailers: str) -> str:
        subprocess.run(["git", "add", "-A"], cwd=root, check=True)
        message = subject + "\n\n" + "\n".join(trailers) + "\n"
        subprocess.run(["git", "commit", "-q", "-m", message], cwd=root, check=True)
        return subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=root, check=True, text=True,
            stdout=subprocess.PIPE,
        ).stdout.strip()

    @staticmethod
    def branch(root: Path) -> str:
        return subprocess.run(
            ["git", "rev-parse", "--abbrev-ref", "HEAD"], cwd=root, check=True,
            text=True, stdout=subprocess.PIPE,
        ).stdout.strip()

    def test_the_boundary_chooses_which_rule_judges_a_commit(self):
        """A commit before the boundary keeps its requirement; one after does not.

        `chore: keep the reader bounded` is corrective under `ISSUE_RE` -- the
        body-word alternatives match "keep" and "bound" -- and is not
        corrective under `CORRECTIVE_RE`. One such commit sits on each side of
        the boundary, so a single audit says which rule judged which commit.
        """

        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")

        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 2 }\n", encoding="utf-8")
        before = self.commit(root, "chore: keep the reader bounded")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        (root / "crates/other.rs").write_text("pub fn b() -> u8 { 1 }\n", encoding="utf-8")
        after = self.commit(root, "chore: keep the writer bounded")

        self.assertTrue(ISSUE_RE.search("chore: keep the reader bounded"))
        self.assertIsNone(CORRECTIVE_RE.match("chore: keep the writer bounded"))

        frozen = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        self.assertTrue(
            any(before[:8] in error for error in frozen.errors),
            f"the pre-boundary commit lost its requirement: {frozen.errors}",
        )
        self.assertFalse(
            any(after[:8] in error for error in frozen.errors),
            f"the post-boundary commit was judged by the legacy rule: {frozen.errors}",
        )
        judged = {issue.sha for issue in frozen.issues}
        self.assertIn(before, judged)
        self.assertNotIn(
            after, judged, "the post-boundary commit was judged by the legacy rule"
        )

        # Control: with no boundary the repository is in phase A and both
        # commits are judged by the legacy rule, exactly as before this change.
        phase_a = audit_history(root, catalog, coverage, merge_ledger_path=root / "absent.toml")
        self.assertTrue(any(before[:8] in error for error in phase_a.errors))
        self.assertTrue(any(after[:8] in error for error in phase_a.errors))

    def merge(self, root: Path, topic: str, message: str) -> str:
        subprocess.run(
            ["git", "merge", "--no-ff", "-q", "-m", message, topic], cwd=root, check=True
        )
        return subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=root, check=True, text=True,
            stdout=subprocess.PIPE,
        ).stdout.strip()

    def candidate_fixture(self):
        root, catalog, coverage = self.repository()
        subprocess.run(["git", "symbolic-ref", "HEAD", "refs/heads/master"], cwd=root, check=True)
        (root / "src/seed").write_text("seed")
        boundary = self.commit(root, "feat: seed")
        ledger = self.ledger(root, boundary)
        baseline = self.commit(root, "docs: record boundary")
        (root / "crates/app.rs").write_text("pub fn reader() {}")
        pending = self.commit(root, "fix(app): integrate pending reader")
        subprocess.run(["git", "checkout", "-q", "-b", "task"], cwd=root, check=True)
        (root / "tests/app_test.rs").write_text("#[test]\nfn focused_control() {}\n")
        self.commit(root, "fix(app): add reader control")
        subprocess.run(["git", "checkout", "-q", "master"], cwd=root, check=True)
        self.merge(root, "task", "Merge PR #2: fix(app): add reader control\n\nRegression-Test: tests/app_test.rs::focused_control")
        return root, catalog, coverage, ledger, baseline, pending

    def test_authenticated_candidate_keeps_preintegration_ancestry_pending(self):
        root, catalog, coverage, ledger, baseline, pending = self.candidate_fixture()
        ordinary = audit_history(root, catalog, coverage, merge_ledger_path=ledger)
        self.assertTrue(any(pending[:8] in error and "outside any landing" in error for error in ordinary.errors))
        candidate = audit_history(root, catalog, coverage, merge_ledger_path=ledger, landed_baseline=baseline)
        self.assertEqual(candidate.errors, ())
        self.assertIn(pending, candidate.pending)

    def test_candidate_baseline_preserves_real_main_and_task_landing_failures(self):
        root, catalog, coverage, ledger, baseline, pending = self.candidate_fixture()
        main_at_direct_fix = pending
        report = audit_history(root, catalog, coverage, merge_ledger_path=ledger, landed_baseline=main_at_direct_fix)
        self.assertTrue(any(pending[:8] in error and "outside any landing" in error for error in report.errors))
        subprocess.run(["git", "commit", "--amend", "-qm", "Merge PR #2: fix(app): add reader control"], cwd=root, check=True)
        report = audit_history(root, catalog, coverage, merge_ledger_path=ledger, landed_baseline=baseline)
        self.assertTrue(any("no Regression-Test:" in error for error in report.errors))

    def test_candidate_baseline_refuses_nonancestor_or_symbolic_identity(self):
        root, catalog, coverage, ledger, baseline, _ = self.candidate_fixture()
        subprocess.run(["git", "checkout", "-q", "--detach", baseline], cwd=root, check=True)
        (root / "src/foreign").write_text("foreign main movement")
        foreign = self.commit(root, "docs: move main independently")
        subprocess.run(["git", "checkout", "-q", "master"], cwd=root, check=True)
        for wrong in ("HEAD", foreign):
            with self.subTest(wrong=wrong), self.assertRaises(HistoryError):
                audit_history(root, catalog, coverage, merge_ledger_path=ledger, landed_baseline=wrong)

    def test_final_main_landing_introduces_entire_candidate_and_requires_fields(self):
        root, catalog, coverage, ledger, baseline, pending = self.candidate_fixture()
        subprocess.run(["git", "branch", "candidate"], cwd=root, check=True)
        subprocess.run(["git", "checkout", "-q", "--detach", baseline], cwd=root, check=True)
        self.merge(root, "candidate", "Merge PR #3: fix(app): promote candidate")
        report = audit_history(root, catalog, coverage, merge_ledger_path=ledger)
        self.assertTrue(any(pending[:8] in error and "no Regression-Test:" in error for error in report.errors))
        subprocess.run(["git", "commit", "--amend", "-qm", "Merge PR #3: fix(app): promote candidate\n\nRegression-Test: tests/app_test.rs::focused_control"], cwd=root, check=True)
        report = audit_history(root, catalog, coverage, merge_ledger_path=ledger)
        self.assertEqual(report.errors, ())
        self.assertNotIn(pending, report.pending)

    def test_a_fix_past_the_boundary_awaits_its_landing_then_needs_its_line(self):
        """The narrow rule has to bite, or the freeze is just an amnesty.

        Past the boundary a `fix(` commit is corrective. Until it lands it is
        on a pull request branch, where the description carries its field and
        the fast lane's field check judges it, so the history audit reports
        it as awaiting its landing rather than failing a branch whose author
        cannot yet write a landing commit. Once it lands, the landing commit
        must carry a line that resolves.
        """

        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        base = self.branch(root)
        ledger = self.ledger(root, boundary)

        subprocess.run(["git", "checkout", "-q", "-b", "topic"], cwd=root, check=True)
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 2 }\n", encoding="utf-8")
        (root / "tests/app_test.rs").write_text(
            "#[test]\nfn the_reader_stops_stalling() { assert!(true); }\n",
            encoding="utf-8",
        )
        fix = self.commit(root, "fix(app): stop the reader stalling")

        on_branch = audit_history(root, catalog, coverage, merge_ledger_path=ledger)
        self.assertIn(fix, {issue.sha for issue in on_branch.issues})
        self.assertEqual(on_branch.pending, (fix,))
        self.assertEqual(on_branch.errors, ())

        subprocess.run(["git", "checkout", "-q", base], cwd=root, check=True)
        bare = self.merge(
            root, "topic",
            "Merge pull request 'fix(app): stop the reader stalling' (#3) from topic into main",
        )
        landed_bare = audit_history(root, catalog, coverage, merge_ledger_path=ledger)
        self.assertEqual(landed_bare.pending, ())
        self.assertTrue(
            any(fix[:8] in error and bare[:8] in error for error in landed_bare.errors),
            f"a fix( that landed with no line escaped the audit: {landed_bare.errors}",
        )

        subprocess.run(["git", "reset", "-q", "--hard", "HEAD^"], cwd=root, check=True)
        self.merge(
            root, "topic",
            "Merge pull request 'fix(app): stop the reader stalling' (#3) from topic into main\n\n"
            "Regression-Test: tests/app_test.rs::the_reader_stops_stalling\n",
        )
        landed = audit_history(root, catalog, coverage, merge_ledger_path=ledger)
        self.assertEqual(landed.errors, ())
        self.assertEqual(landed.covered_by_trailer, (fix,))

    def test_a_runtime_fix_past_the_boundary_needs_no_fragment(self):
        """Phase B must not demand the evidence it forbids.

        Past the client-fix boundary a corrective commit under `crates/`
        needs "an explicit regressions.d mapping" -- and past the merge
        boundary a regressions.d mapping is refused. Without this the two
        rules together would make every runtime fix unlandable. The landing
        commit's `Regression-Test:` line is the explicit mapping now.
        """

        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        seed = self.commit(root, "feat: seed")
        (root / "tests/client-fixes.toml").write_text(
            f'version = 1\nenforce_after = "{seed[:8]}"\nfixes = []\n', encoding="utf-8"
        )
        boundary = self.commit(root, "docs: draw the boundary")
        base = self.branch(root)

        subprocess.run(["git", "checkout", "-q", "-b", "topic"], cwd=root, check=True)
        (root / "crates/app.rs").write_text(
            "pub fn a() -> u8 { 2 }\n#[test]\nfn a_is_two() { assert_eq!(a(), 2); }\n",
            encoding="utf-8",
        )
        fix = self.commit(root, "fix(app): return two")
        subprocess.run(["git", "checkout", "-q", base], cwd=root, check=True)
        self.merge(
            root, "topic",
            "Merge pull request 'fix(app): return two' (#4) from topic into main\n\n"
            "Regression-Test: crates/app.rs::a_is_two\n",
        )

        report = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        self.assertEqual(report.errors, ())
        self.assertEqual(report.covered_by_trailer, (fix,))

    def test_an_anchored_commit_that_is_not_corrective_needs_no_landing_line(self):
        """Both carriers call the same commits corrective.

        A `tests/client-fixes.toml` row pulls its commit into the audit
        whatever the subject says, so past the boundary a `refactor(` commit
        with an anchor row reached the landing-line demand. The pull request
        field check asks `CORRECTIVE_RE` alone and let that pull request merge
        with no field, so the landing audit then turned every later
        `make history-check` red (`d49a079b`, anchored at
        `tests/client-fixes.toml`, is that shape on `main`). The anchor row
        stays its evidence; a `fix(` commit with an anchor row still needs
        its line.
        """

        from validation.regression_field import corrective_subjects

        root, catalog, coverage = self.repository()
        (root / "clients").mkdir()
        (root / "clients/app.swift").write_text("func a() {}\n", encoding="utf-8")
        (root / "tests/client.swift").write_text("func testA() {}\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        base = self.branch(root)

        def land(subject: str, number: int) -> str:
            subprocess.run(["git", "checkout", "-q", "-b", f"topic{number}"], cwd=root, check=True)
            (root / "clients/app.swift").write_text(
                f"func a() {{}}\nfunc keptWire{number}() {{}}\n", encoding="utf-8"
            )
            (root / "tests/client.swift").write_text(
                f"func testA() {{}}\nfunc testKeptWire{number}() {{}}\n", encoding="utf-8"
            )
            sha = self.commit(root, subject)
            (root / "tests/client-fixes.toml").write_text(
                textwrap.dedent(
                    f"""
                    version = 1

                    [[fixes]]
                    id = "client.kept-wire-{number}"
                    commits = ["{sha[:8]}"]
                    source = "clients/app.swift"
                    source_anchor = "keptWire{number}"
                    test = "tests/client.swift"
                    test_anchor = "testKeptWire{number}"
                    """
                ),
                encoding="utf-8",
            )
            self.commit(root, "docs(client): anchor the kept wire")
            # What the fast lane's pre-merge check asks of this range.
            pre_merge = corrective_subjects(root, base, "HEAD")
            subprocess.run(["git", "checkout", "-q", base], cwd=root, check=True)
            self.merge(
                root, f"topic{number}",
                f"Merge pull request '{subject}' (#{number}) from topic{number} into main",
            )
            return sha, pre_merge

        refactor, pre_merge = land("refactor(client): delete the minter, keep the wire", 7)
        self.assertEqual(pre_merge, (), "the pull request check calls it corrective")
        report = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        self.assertEqual(report.errors, ())
        self.assertEqual(report.anchored_count, 1)
        self.assertNotIn(refactor, report.pending)

        # Control: the same shape as a `fix(` still needs its landing line,
        # and the pull request check agrees that it is corrective.
        subprocess.run(["git", "reset", "-q", "--hard", "HEAD^"], cwd=root, check=True)
        fix, pre_merge = land("fix(client): keep the wire", 8)
        self.assertEqual(pre_merge, ("fix(client): keep the wire",))
        report = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        self.assertTrue(
            any(fix[:8] in error and "no Regression-Test: line" in error for error in report.errors),
            report.errors,
        )

    def test_a_fix_that_reached_main_outside_a_landing_commit_is_an_error(self):
        """A direct push has no landing commit to carry its line.

        It is caught once a later landing commit has it as an ancestor, and
        an erratum naming the commit is the only way past it.
        """

        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        base = self.branch(root)
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 2 }\n", encoding="utf-8")
        pushed = self.commit(root, "fix(app): pushed straight to main")

        subprocess.run(["git", "checkout", "-q", "-b", "topic"], cwd=root, check=True)
        (root / "src/note.txt").write_text("later\n", encoding="utf-8")
        self.commit(root, "docs: a later change")
        subprocess.run(["git", "checkout", "-q", base], cwd=root, check=True)
        self.merge(
            root, "topic",
            "Merge pull request 'docs: a later change' (#5) from topic into main",
        )

        report = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        outside = [error for error in report.errors if pushed[:8] in error]
        self.assertTrue(outside, f"a direct push escaped the audit: {report.errors}")
        self.assertIn("outside any landing commit", outside[0])

        excused = audit_history(
            root, catalog, coverage,
            merge_ledger_path=self.ledger(
                root, boundary, errata=((pushed[:12], "pushed without a PR"),)
            ),
        )
        self.assertEqual(excused.errors, ())

    def test_an_integration_merge_carries_the_line_for_the_plan_it_brings(self):
        """`Merge plan/X (#N) at <sha>` is a landing commit too.

        Plans reach `main` through an integration branch: each plan PR is
        merged into it as `Merge plan/X (#N) at <sha>`, and the integration PR
        then lands. The line may sit on either merge.
        """

        self.assertEqual(
            landing_commit_title(
                "Merge plan/C-08 (#461) at 7218b96ce92c059ce4e9cea0d0538cbfc770c012"
            ),
            ("plan/C-08", "461"),
        )
        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        base = self.branch(root)
        subprocess.run(["git", "checkout", "-q", "-b", "integ"], cwd=root, check=True)
        subprocess.run(["git", "checkout", "-q", "-b", "plan/X"], cwd=root, check=True)
        (root / "tests/app_test.rs").write_text(
            "#[test]\nfn the_plan_holds() { assert!(true); }\n", encoding="utf-8"
        )
        fix = self.commit(root, "fix(app): the plan's repair")
        subprocess.run(["git", "checkout", "-q", "integ"], cwd=root, check=True)
        self.merge(
            root, "plan/X",
            f"Merge plan/X (#9) at {fix}\n\nRegression-Test: tests/app_test.rs::the_plan_holds\n",
        )
        subprocess.run(["git", "checkout", "-q", base], cwd=root, check=True)
        self.merge(
            root, "integ",
            "Merge pull request 'Integration wave' (#10) from integ into main",
        )
        report = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        self.assertEqual(report.errors, ())
        self.assertEqual(report.covered_by_trailer, (fix,))
        self.assertEqual({row.pull for row in report.merges}, {"9", "10"})

    def test_a_landing_line_is_read_wherever_the_message_carries_it(self):
        """The same parse as the pull request description.

        A merge tool may put the description's lines above its own trailer
        paragraph; Git's trailer parser would see only the last paragraph and
        call a correctly carried line absent.
        """

        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        base = self.branch(root)
        subprocess.run(["git", "checkout", "-q", "-b", "topic"], cwd=root, check=True)
        (root / "tests/app_test.rs").write_text(
            "#[test]\nfn it_holds() { assert!(true); }\n", encoding="utf-8"
        )
        fix = self.commit(root, "fix(app): hold")
        subprocess.run(["git", "checkout", "-q", base], cwd=root, check=True)
        self.merge(
            root, "topic",
            "Merge pull request 'fix(app): hold' (#6) from topic into main\n\n"
            "Regression-Test: tests/app_test.rs::it_holds\n\n"
            "Reviewed-on: http://forge.invalid/pulls/6\n",
        )
        report = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        self.assertEqual(report.errors, ())
        self.assertEqual(report.covered_by_trailer, (fix,))

    def test_the_freeze_refuses_a_later_commit_added_to_an_old_fragment(self):
        """Growing an existing fragment is growing the ledger too."""

        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 2 }\n", encoding="utf-8")
        early = self.commit(root, "fix(app): the first stall")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 3 }\n", encoding="utf-8")
        late = self.commit(root, "fix(app): the second stall")
        self.write_coverage(
            coverage,
            f"{early[:8]}-app.toml",
            f"""
            commits = ["{early[:8]}", "{late[:8]}"]
            points = ["app"]
            checks = ["baseline"]
            reason = "The baseline exercises both."
            """,
        )
        self.commit(root, "validation: map both stalls")
        report = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        frozen = [error for error in report.errors if "frozen boundary" in error]
        self.assertEqual(len(frozen), 1, report.errors)
        self.assertIn(late[:8], frozen[0])

    def test_the_report_carries_the_landing_commits_it_audited(self):
        """M3's acceptance: `jq '.merges | length'` counts the landing commits.

        Generated into target/, never tracked: landing a pull request adds no
        file to the repository.
        """

        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        base = self.branch(root)
        subprocess.run(["git", "checkout", "-q", "-b", "topic"], cwd=root, check=True)
        (root / "tests/app_test.rs").write_text(
            "#[test]\nfn it_holds() { assert!(true); }\n", encoding="utf-8"
        )
        fix = self.commit(root, "fix(app): hold")
        subprocess.run(["git", "checkout", "-q", base], cwd=root, check=True)
        landing = self.merge(
            root, "topic",
            "Merge pull request 'fix(app): hold' (#6) from topic into main\n\n"
            "Regression-Test: tests/app_test.rs::it_holds\n",
        )
        report = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        out = root / "target" / "history.json"
        _write_report(out, report)
        payload = json.loads(out.read_text(encoding="utf-8"))
        self.assertEqual(len(payload["merges"]), 1)
        self.assertEqual(payload["merges"][0]["landing"], landing)
        self.assertEqual(payload["merges"][0]["tests"], ["tests/app_test.rs::it_holds"])
        self.assertTrue(payload["merges"][0]["resolved"])
        self.assertEqual(payload["summary"]["landing_trailer"], 1)
        coverage_of = {row["commit"]: row["coverage"] for row in payload["commits"]}
        self.assertEqual(coverage_of[fix], "landing-trailer")

    def test_an_erratum_that_names_no_commit_past_the_boundary_is_an_error(self):
        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        seed = self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        report = audit_history(
            root, catalog, coverage,
            merge_ledger_path=self.ledger(root, boundary, errata=((seed[:12], "wrong"),)),
        )
        self.assertTrue(
            any("errata row" in error and seed[:12] in error for error in report.errors),
            report.errors,
        )

    def test_a_fragment_for_a_commit_past_the_boundary_is_refused(self):
        """Phase B: the directory is frozen, and the message says what replaces it."""

        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 2 }\n", encoding="utf-8")
        early = self.commit(root, "fix(app): stop the first stall")
        self.write_coverage(
            coverage,
            f"{early[:8]}-app.toml",
            f"""
            commits = ["{early[:8]}"]
            points = ["app"]
            checks = ["baseline"]
            reason = "The baseline exercises this behaviour."
            """,
        )
        boundary = self.commit(root, "validation: map the first stall")
        (root / "crates/other.rs").write_text("pub fn b() -> u8 { 2 }\n", encoding="utf-8")
        late = self.commit(root, "fix(app): stop the second stall")
        self.write_coverage(
            coverage,
            f"{late[:8]}-other.toml",
            f"""
            commits = ["{late[:8]}"]
            points = ["app"]
            checks = ["baseline"]
            reason = "The baseline exercises this behaviour too."
            """,
        )
        self.commit(root, "validation: map the second stall")

        report = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        frozen = [error for error in report.errors if "frozen boundary" in error]
        self.assertTrue(frozen, f"the freeze did not fire: {report.errors}")
        self.assertIn(late[:8], frozen[0])
        self.assertIn("Regression-Test", frozen[0])
        # The pre-boundary fragment is untouched: it is the only evidence that
        # range will ever have.
        self.assertFalse(
            any(early[:8] in error and "frozen boundary" in error for error in report.errors),
            f"the freeze reached back past the boundary: {report.errors}",
        )

    def test_a_corrective_landing_commit_past_the_boundary_needs_a_trailer(self):
        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        base = self.branch(root)

        subprocess.run(["git", "checkout", "-q", "-b", "topic"], cwd=root, check=True)
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 2 }\n", encoding="utf-8")
        self.commit(root, "fix(app): stop the stall")
        subprocess.run(["git", "checkout", "-q", base], cwd=root, check=True)
        subprocess.run(
            ["git", "merge", "--no-ff", "-q", "-m",
             "Merge pull request 'fix(app): stop the stall' (#7) from topic into main",
             "topic"],
            cwd=root, check=True,
        )
        landing = subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=root, check=True, text=True,
            stdout=subprocess.PIPE,
        ).stdout.strip()

        report = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        missing = [
            error for error in report.errors
            if landing[:8] in error and "Regression-Test" in error
        ]
        self.assertTrue(missing, f"the merge audit did not fire: {report.errors}")
        self.assertIn("(#7)", missing[0])
        row = next(merge for merge in report.merges if merge.landing == landing)
        self.assertTrue(row.corrective)
        self.assertFalse(row.resolved)
        self.assertEqual(row.tests, ())

    def test_a_trailer_is_judged_against_the_landing_commits_own_tree(self):
        """The exact-tree binding, which is the reason the field is not a SHA.

        The test the trailer names is deleted after the merge. The trailer
        still resolves, because the tree it is judged against is the landing
        commit's own and that tree is immutable. An audit that read today's
        worktree would call this a broken trailer, and a rebase or a rename
        would then invalidate evidence that was true when it was recorded.
        """

        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        base = self.branch(root)

        subprocess.run(["git", "checkout", "-q", "-b", "topic"], cwd=root, check=True)
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 2 }\n", encoding="utf-8")
        (root / "tests/app_test.rs").write_text(
            "#[test]\nfn the_reader_stops_stalling() { assert!(true); }\n",
            encoding="utf-8",
        )
        self.commit(root, "fix(app): stop the stall")
        subprocess.run(["git", "checkout", "-q", base], cwd=root, check=True)
        subprocess.run(
            ["git", "merge", "--no-ff", "-q", "-m",
             "Merge pull request 'fix(app): stop the stall' (#8) from topic into main\n\n"
             "Regression-Test: tests/app_test.rs::the_reader_stops_stalling\n",
             "topic"],
            cwd=root, check=True,
        )
        landing = subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=root, check=True, text=True,
            stdout=subprocess.PIPE,
        ).stdout.strip()

        ledger = self.ledger(root, boundary)
        report = audit_history(root, catalog, coverage, merge_ledger_path=ledger)
        row = next(merge for merge in report.merges if merge.landing == landing)
        self.assertEqual(row.tests, ("tests/app_test.rs::the_reader_stops_stalling",))
        self.assertTrue(row.resolved, report.errors)
        self.assertEqual(
            [error for error in report.errors if landing[:8] in error], []
        )

        (root / "tests/app_test.rs").unlink()
        self.commit(root, "chore: drop the suite")
        after_deletion = audit_history(root, catalog, coverage, merge_ledger_path=ledger)
        still = next(
            merge for merge in after_deletion.merges if merge.landing == landing
        )
        self.assertTrue(
            still.resolved,
            "the trailer was judged against today's worktree, not its own tree",
        )

    def test_a_trailer_naming_a_test_its_tree_does_not_define_is_an_error(self):
        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        base = self.branch(root)

        subprocess.run(["git", "checkout", "-q", "-b", "topic"], cwd=root, check=True)
        (root / "tests/app_test.rs").write_text(
            "#[test]\nfn the_reader_stops_stalling() { assert!(true); }\n",
            encoding="utf-8",
        )
        self.commit(root, "fix(app): stop the stall")
        subprocess.run(["git", "checkout", "-q", base], cwd=root, check=True)
        subprocess.run(
            ["git", "merge", "--no-ff", "-q", "-m",
             "Merge pull request 'fix(app): stop the stall' (#9) from topic into main\n\n"
             "Regression-Test: tests/app_test.rs::the_reader_stops_stallling\n",
             "topic"],
            cwd=root, check=True,
        )
        landing = subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=root, check=True, text=True,
            stdout=subprocess.PIPE,
        ).stdout.strip()

        report = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        misspelt = [error for error in report.errors if landing[:8] in error]
        self.assertTrue(misspelt, f"the misspelt trailer passed: {report.errors}")
        self.assertIn("does not define as a test", misspelt[0])

        # And the erratum is the only remedy, because the landing commit can
        # never be amended.
        excused = audit_history(
            root,
            catalog,
            coverage,
            merge_ledger_path=self.ledger(
                root, boundary, errata=((landing[:12], "trailer typo, PR #9"),)
            ),
        )
        self.assertEqual([error for error in excused.errors if landing[:8] in error], [])

    def test_both_landing_commit_shapes_are_recognised(self):
        self.assertEqual(
            landing_commit_title(
                "Merge pull request 'fix(app): stop the stall' (#7) from topic into main"
            ),
            ("fix(app): stop the stall", "7"),
        )
        self.assertEqual(
            landing_commit_title("fix(app): stop the stall (#7)"),
            ("fix(app): stop the stall", "7"),
        )
        self.assertIsNone(landing_commit_title("fix(app): stop the stall"))

    def test_manual_pr_merge_carries_its_corrective_regression(self):
        """A reviewed manual merge must not strand its fixes on main."""

        root, catalog, coverage = self.repository()
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        base = self.branch(root)

        subprocess.run(["git", "checkout", "-q", "-b", "topic"], cwd=root, check=True)
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 2 }\n", encoding="utf-8")
        (root / "tests/app_test.rs").write_text(
            "#[test]\nfn the_reader_stops_stalling() { assert!(true); }\n",
            encoding="utf-8",
        )
        fix = self.commit(root, "fix(app): stop the reader stalling")
        subprocess.run(["git", "checkout", "-q", base], cwd=root, check=True)
        self.merge(
            root,
            "topic",
            "Merge PR #569: stabilize browser handoff and Apple playback state\n\n"
            "Regression-Test: tests/app_test.rs::the_reader_stops_stalling\n",
        )

        report = audit_history(
            root, catalog, coverage, merge_ledger_path=self.ledger(root, boundary)
        )
        self.assertEqual(report.errors, ())
        self.assertEqual(report.covered_by_trailer, (fix,))

    def test_verified_api_landing_requires_exact_identity_and_own_tree_trailers(self):
        """Recognition recovers a real API merge, never exempts its evidence."""
        for variant in ("valid", "tree", "parents", "title", "bad_trailer", "missing_trailer"):
            with self.subTest(variant=variant):
                root, catalog, coverage = self.repository()
                (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n")
                self.commit(root, "feat: seed")
                (root / "src/boundary.txt").write_text("boundary\n")
                boundary = self.commit(root, "docs: draw the boundary")
                base = self.branch(root)
                subprocess.run(["git", "checkout", "-q", "-b", "topic"], cwd=root, check=True)
                (root / "crates/app.rs").write_text("pub fn a() -> u8 { 2 }\n")
                (root / "tests/app_test.rs").write_text(
                    "#[test]\nfn exact_api_fix() { assert!(true); }\n")
                fix = self.commit(root, "fix(app): exact API repair")
                subprocess.run(["git", "checkout", "-q", base], cwd=root, check=True)
                title = "fix(app): promote exact API repair"
                trailer = ("" if variant == "missing_trailer" else
                           "Regression-Test: tests/app_test.rs::" +
                           ("absent_test" if variant == "bad_trailer" else "exact_api_fix"))
                landing = self.merge(root, "topic", title + "\n\n" + trailer + "\n")
                tree = subprocess.check_output(["git", "show", "-s", "--format=%T", landing], cwd=root, text=True).strip()
                parents = subprocess.check_output(["git", "show", "-s", "--format=%P", landing], cwd=root, text=True).strip().split()
                ledger = self.ledger(root, boundary)
                # An unregistered raw title remains unrecognised; a trailer on
                # an arbitrary corrective subject is not itself PR provenance.
                unrecognised = audit_history(root, catalog, coverage, merge_ledger_path=ledger)
                self.assertFalse(unrecognised.merges)
                recorded_tree = "0" * 40 if variant == "tree" else tree
                recorded_parents = list(reversed(parents)) if variant == "parents" else parents
                recorded_title = title + " altered" if variant == "title" else title
                with ledger.open("a") as handle:
                    handle.write(
                        "\n[[landings]]\n"
                        f'commit = "{landing}"\n'
                        f'tree = "{recorded_tree}"\n'
                        f'parents = ["{recorded_parents[0]}", "{recorded_parents[1]}"]\n'
                        f'title = "{recorded_title}"\n'
                        'pull = "828"\nreason = "verified synthetic API merge"\n')
                report = audit_history(root, catalog, coverage, merge_ledger_path=ledger)
                if variant == "valid":
                    self.assertEqual(report.errors, ())
                    self.assertIn(fix, report.covered_by_trailer)
                    self.assertEqual(report.merges[0].pull, "828")
                    self.assertTrue(report.merges[0].resolved)
                elif variant in ("tree", "parents", "title"):
                    self.assertTrue(any("immutable merge identity mismatch" in error for error in report.errors), report.errors)
                    self.assertNotIn(fix, report.covered_by_trailer)
                else:
                    self.assertTrue(report.errors, "recognition cannot waive a bad or absent trailer")
                    self.assertFalse(report.merges[0].resolved)
                    self.assertNotIn(fix, report.covered_by_trailer)

    def test_the_merge_ledger_refuses_a_malformed_boundary(self):
        root, _catalog, _coverage = self.repository()
        path = root / "merge-errata.toml"
        path.write_text('version = 1\nenforce_after = "not a sha"\n', encoding="utf-8")
        with self.assertRaises(HistoryError) as raised:
            load_merge_ledger(path)
        self.assertIn("enforce_after", str(raised.exception))
        self.assertIsNone(load_merge_ledger(root / "absent.toml").enforce_after)


class AuthenticatedPromotionHistoryCase(unittest.TestCase):
    def test_only_authenticated_live_binding_can_select_baseline(self):
        environment = {"PLURX_PROMOTION_PR": "3", "PLURX_PROMOTION_BASE_SHA": "a" * 40}
        with mock.patch("validation.qualification.resolve_manual_binding", return_value={"base_sha": "b" * 40}) as resolve:
            self.assertEqual(authenticated_history_baseline(environment, Path("/source")), "b" * 40)
            resolve.assert_called_once_with(environment, Path("/source"), main_may_move=True)

    def test_rejected_or_partial_binding_never_falls_back_to_untrusted_baseline(self):
        from validation.qualification import QualificationError
        with mock.patch("validation.qualification.resolve_manual_binding", side_effect=QualificationError("mismatch")):
            with self.assertRaises(HistoryError):
                authenticated_history_baseline({"PLURX_PROMOTION_BASE_SHA": "a" * 40}, Path("/source"))

    def test_ordinary_audit_does_not_request_repository_credentials(self):
        with mock.patch("validation.qualification.resolve_manual_binding") as resolve:
            self.assertIsNone(authenticated_history_baseline({}, Path("/source")))
            resolve.assert_not_called()


class MergeTargetScopeCase(RepositoryFixture):
    """A pull request fails for its own history gaps and only reports main's.

    Run 7556 (PR #1550) failed `make history-check` on
    `corrective commit db1c581e landed in 90a1bf97 with no Regression-Test:`,
    PR #1542's landing, already on `main`; nothing that pull request could do
    turned it green, and 31 lane runs in ten days failed that way. With a
    merge target the audit fails only on what the change is responsible for
    and lists the rest under `inherited`; without one it is the full audit
    that judges `main` itself.
    """

    ledger = CorrectiveBoundaryCase.ledger
    merge = CorrectiveBoundaryCase.merge

    def main_with_a_gap(self):
        root, catalog, coverage = self.repository()
        subprocess.run(["git", "symbolic-ref", "HEAD", "refs/heads/main"], cwd=root, check=True)
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n", encoding="utf-8")
        boundary = self.commit(root, "docs: draw the boundary")
        ledger = self.ledger(root, boundary)
        self.commit(root, "chore: the merge ledger")
        subprocess.run(["git", "checkout", "-q", "-b", "landed-topic"], cwd=root, check=True)
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 2 }\n", encoding="utf-8")
        main_fix = self.commit(root, "fix(app): stop the reader stalling")
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        main_landing = self.merge(
            root, "landed-topic",
            "Merge pull request 'fix(app): stop the reader stalling' (#3) from landed-topic into main",
        )
        subprocess.run(["git", "checkout", "-q", "-b", "pr"], cwd=root, check=True)
        return root, catalog, coverage, boundary, ledger, main_fix, main_landing

    def test_a_gap_already_on_main_is_reported_not_failed(self):
        root, catalog, coverage, _, ledger, main_fix, main_landing = self.main_with_a_gap()
        (root / "src/feature.txt").write_text("a feature\n", encoding="utf-8")
        self.commit(root, "feat: an unrelated feature")

        full = audit_history(root, catalog, coverage, merge_ledger_path=ledger)
        gap = [error for error in full.errors if main_landing[:8] in error]
        self.assertTrue(
            any(main_fix[:8] in error for error in gap),
            f"the full audit must still fail on main's gap: {full.errors}",
        )
        self.assertEqual(full.errors, tuple(gap))

        scoped = audit_history(root, catalog, coverage, merge_ledger_path=ledger, merge_target="main")
        self.assertEqual(scoped.errors, (), "a gap only on main failed the pull request")
        self.assertEqual(scoped.inherited, tuple(gap), "main's gap must still be reported")
        self.assertEqual(scoped.merge_target, "main")

        # On main itself nothing is the change's own, so a scoped run there
        # would excuse everything: main is judged by the full audit.
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        on_main = audit_history(root, catalog, coverage, merge_ledger_path=ledger)
        self.assertTrue(any(main_fix[:8] in error for error in on_main.errors), on_main.errors)

        report = root / "history.json"
        _write_report(report, scoped)
        written = json.loads(report.read_text(encoding="utf-8"))
        self.assertEqual(written["inherited"], list(gap))
        self.assertEqual(written["summary"]["inherited_from_merge_target"], len(gap))
        self.assertEqual(written["merge_target"], "main")

    def test_a_gap_in_the_changes_own_commits_fails(self):
        root, catalog, coverage, _, ledger, main_fix, _ = self.main_with_a_gap()
        # The branch lands a corrective topic of its own (an integration
        # branch) with no line: that gap is the change's, not main's.
        subprocess.run(["git", "checkout", "-q", "-b", "own-topic"], cwd=root, check=True)
        (root / "crates/other.rs").write_text("pub fn b() -> u8 { 1 }\n", encoding="utf-8")
        own_fix = self.commit(root, "fix(other): stop the writer stalling")
        subprocess.run(["git", "checkout", "-q", "pr"], cwd=root, check=True)
        own_landing = self.merge(
            root, "own-topic",
            "Merge pull request 'fix(other): stop the writer stalling' (#4) from own-topic into pr",
        )

        scoped = audit_history(root, catalog, coverage, merge_ledger_path=ledger, merge_target="main")
        self.assertTrue(
            any(own_fix[:8] in error and own_landing[:8] in error for error in scoped.errors),
            f"the change's own landing gap escaped: {scoped.errors}",
        )
        self.assertFalse(any(main_fix[:8] in error for error in scoped.errors), scoped.errors)
        self.assertTrue(any(main_fix[:8] in error for error in scoped.inherited), scoped.inherited)

    def test_removing_mains_erratum_is_the_changes_own_gap(self):
        root, catalog, coverage, boundary, _, main_fix, main_landing = self.main_with_a_gap()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        ledger = self.ledger(root, boundary, errata=((main_landing[:12], "landed without its line"),))
        self.commit(root, "chore: excuse the bare landing")
        subprocess.run(["git", "checkout", "-q", "-B", "pr"], cwd=root, check=True)
        self.assertEqual(
            audit_history(root, catalog, coverage, merge_ledger_path=ledger, merge_target="main").errors,
            (),
        )
        # Editing the ledger is the change's own act: dropping the erratum
        # must fail it even though the gap's commits are all on main.
        self.ledger(root, boundary)
        self.commit(root, "chore: drop the erratum")
        scoped = audit_history(root, catalog, coverage, merge_ledger_path=ledger, merge_target="main")
        self.assertTrue(any(main_fix[:8] in error for error in scoped.errors), scoped.errors)

    def anchored_main(self, *, missing_anchor=False):
        root, catalog, coverage = self.repository()
        subprocess.run(["git", "symbolic-ref", "HEAD", "refs/heads/main"], cwd=root, check=True)
        (root / "clients").mkdir()
        (root / "clients/app.swift").write_text("func primaryPolicy() {}\n")
        (root / "tests/client.swift").write_text("func testPrimaryPolicy() {}\n")
        fix = self.commit(root, "fix(client): restore primary policy")
        (root / "tests/client-fixes.toml").write_text(
            "version = 1\n" + ClientFixSupplementsCase.row("primary", [fix[:12]])
        )
        if missing_anchor:
            (root / "clients/app.swift").write_text("func unrelatedPolicy() {}\n")
        self.commit(root, "chore: record the client anchor")
        subprocess.run(["git", "checkout", "-q", "-b", "pr"], cwd=root, check=True)
        return root, catalog, coverage

    def test_a_missing_anchor_already_on_main_is_reported_not_failed(self):
        root, catalog, coverage = self.anchored_main(missing_anchor=True)
        (root / "src/feature.txt").write_text("an unrelated feature\n")
        self.commit(root, "feat: add a feature")
        scoped = audit_history(root, catalog, coverage, merge_target="main")
        self.assertEqual(scoped.errors, ())
        self.assertTrue(any("lost source anchor" in error for error in scoped.inherited))
        full = audit_history(root, catalog, coverage)
        self.assertTrue(any("lost source anchor" in error for error in full.errors))

    def test_deleting_mains_anchor_is_fatal_in_dirty_staged_and_committed_trees(self):
        root, catalog, coverage = self.anchored_main()
        (root / "clients/app.swift").write_text("func unrelatedPolicy() {}\n")
        for state in ("dirty", "staged", "committed"):
            if state == "staged":
                subprocess.run(["git", "add", "clients/app.swift"], cwd=root, check=True)
            elif state == "committed":
                self.commit(root, "chore: remove primary policy")
            with self.subTest(state=state):
                scoped = audit_history(root, catalog, coverage, merge_target="main")
                self.assertTrue(any("lost source anchor" in error for error in scoped.errors))
                self.assertFalse(any("lost source anchor" in error for error in scoped.inherited))

    def test_renaming_mains_anchored_file_is_the_changes_own_gap(self):
        root, catalog, coverage = self.anchored_main()
        subprocess.run(
            ["git", "mv", "clients/app.swift", "clients/renamed.swift"], cwd=root, check=True
        )
        self.commit(root, "chore: rename the client source")
        scoped = audit_history(root, catalog, coverage, merge_target="main")
        self.assertTrue(any("missing source path clients/app.swift" in error for error in scoped.errors))
        self.assertFalse(any("missing source path clients/app.swift" in error for error in scoped.inherited))

    def test_removing_catalog_references_is_the_prs_own_error(self):
        for kind in ("point", "check"):
            with self.subTest(kind=kind):
                root, catalog, coverage = self.repository()
                subprocess.run(["git", "symbolic-ref", "HEAD", "refs/heads/main"], cwd=root, check=True)
                (root / "src/app.rs").write_text("pub fn answer() {}\n")
                fix = self.commit(root, "fix(app): restore answer")
                self.write_coverage(coverage, f"{fix[:8]}-app.toml",
                    f'commits = ["{fix[:8]}"]\npoints = ["app"]\nchecks = ["baseline"]\n'
                    'reason = "The baseline exercises the application."\n')
                self.commit(root, "chore: record coverage")
                subprocess.run(["git", "checkout", "-q", "-b", "pr"], cwd=root, check=True)
                changed = CATALOG.replace('id = "app"', 'id = "replacement"') if kind == "point" else CATALOG.replace('"baseline"', '"replacement"')
                catalog.path.write_text(changed)
                self.commit(root, "chore: change catalog")
                report = audit_history(root, load_catalog(catalog.path), coverage, merge_target="main")
                self.assertTrue(any("unknown " + kind in error for error in report.errors), report)
                self.assertFalse(any("unknown " + kind in error for error in report.inherited), report)

    def test_an_unknown_merge_target_is_an_error_not_a_pass(self):
        root, catalog, coverage, _, ledger, _, _ = self.main_with_a_gap()
        with self.assertRaises(HistoryError):
            audit_history(root, catalog, coverage, merge_ledger_path=ledger, merge_target="no-such-ref")


class MainSideViolationCase(RepositoryFixture):
    """The three ways main's own bookkeeping errors failed other pull requests.

    2026-12-01..06, six lane runs failed `make history-check` for errors
    already on main: #2177 (35676f0e, merged on the web while its lane was
    red) and #2239 (50d4f6ba, a title-only raw API merge) left corrective
    client commits without anchor rows, and every pull request that then
    edited tests/client-fixes.toml was blamed for them, because errors were
    attributed by the files a change touched. Three repairs (#2249, #2250,
    #2260) then each anchored #2239's commits, each right alone, and landed
    as duplicates. A pull request is now judged by the errors its merge
    candidate has beyond its merge target's, so each of these stays main's.
    """

    ledger = CorrectiveBoundaryCase.ledger
    merge = CorrectiveBoundaryCase.merge
    row = staticmethod(ClientFixSupplementsCase.row)

    def client_main(self):
        """main enforcing anchor rows, with a corrective client commit that has none."""

        root, catalog, coverage = self.repository()
        subprocess.run(["git", "symbolic-ref", "HEAD", "refs/heads/main"], cwd=root, check=True)
        (root / "clients").mkdir()
        (root / "clients/app.swift").write_text("func primaryPolicy() {}\n")
        (root / "tests/client.swift").write_text("func testPrimaryPolicy() {}\n")
        boundary = self.commit(root, "chore: seed the client")
        self.fixes = root / "tests/client-fixes.toml"
        self.fixes.write_text(f'version = 1\nenforce_after = "{boundary}"\n')
        self.commit(root, "chore: enforce client anchor rows")
        (root / "clients/app.swift").write_text("func primaryPolicy() {}\nfunc mainPolicy() {}\n")
        (root / "tests/client.swift").write_text("func testPrimaryPolicy() {}\nfunc testMainPolicy() {}\n")
        main_fix = self.commit(root, "fix(client): restore the main policy")
        return root, catalog, coverage, main_fix

    def anchor(self, identifier: str, commit: str, source: str, test: str) -> str:
        return (
            f'\n[[fixes]]\nid = "{identifier}"\ncommits = ["{commit[:12]}"]\n'
            f'source = "clients/app.swift"\nsource_anchor = "{source}"\n'
            f'test = "tests/client.swift"\ntest_anchor = "{test}"\n'
        )

    def own_client_fix(self, root: Path, *, with_row: bool) -> str:
        """A pull request fixing a client bug of its own, editing tests/client-fixes.toml."""

        with (root / "clients/app.swift").open("a") as handle:
            handle.write("func branchPolicy() {}\n")
        with (root / "tests/client.swift").open("a") as handle:
            handle.write("func testBranchPolicy() {}\n")
        fix = self.commit(root, "fix(client): restore the branch policy")
        if with_row:
            with self.fixes.open("a") as handle:
                handle.write(self.anchor("branch", fix, "branchPolicy", "testBranchPolicy"))
            self.commit(root, "chore: anchor the branch policy fix")
        return fix

    def test_mains_missing_anchor_row_does_not_fail_a_change_that_edits_the_ledger(self):
        # #2177 and #2239: a corrective client commit reached main with no row.
        root, catalog, coverage, main_fix = self.client_main()
        subprocess.run(["git", "checkout", "-q", "-b", "pr"], cwd=root, check=True)
        self.own_client_fix(root, with_row=True)

        full = audit_history(root, catalog, coverage)
        self.assertTrue(any(main_fix[:8] in error for error in full.errors), full.errors)
        scoped = audit_history(root, catalog, coverage, merge_target="main")
        self.assertEqual(scoped.errors, (), "main's missing row failed the pull request")
        self.assertTrue(any(main_fix[:8] in error and "anchor row" in error
                            for error in scoped.inherited), scoped.inherited)

    def test_a_changes_own_missing_anchor_row_still_fails_it_beside_mains(self):
        root, catalog, coverage, main_fix = self.client_main()
        subprocess.run(["git", "checkout", "-q", "-b", "pr"], cwd=root, check=True)
        own = self.own_client_fix(root, with_row=False)
        scoped = audit_history(root, catalog, coverage, merge_target="main")
        self.assertEqual(len(scoped.errors), 1, scoped.errors)
        self.assertIn(own[:8], scoped.errors[0])
        self.assertTrue(any(main_fix[:8] in error for error in scoped.inherited))

    def test_mains_bare_corrective_landing_does_not_fail_a_change_that_edits_the_merge_ledger(self):
        # #2239: a raw API merge lands a corrective topic with its title alone.
        root, catalog, coverage = self.repository()
        subprocess.run(["git", "symbolic-ref", "HEAD", "refs/heads/main"], cwd=root, check=True)
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n")
        boundary = self.commit(root, "docs: draw the boundary")
        ledger = self.ledger(root, boundary)
        self.commit(root, "chore: the merge ledger")
        subprocess.run(["git", "checkout", "-q", "-b", "topic"], cwd=root, check=True)
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 2 }\n")
        main_fix = self.commit(root, "fix(app): stop the reader stalling")
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        landing = self.merge(root, "topic",
                             "Merge pull request 'fix(app): stop the reader stalling' (#3) from topic into main")
        subprocess.run(["git", "checkout", "-q", "-b", "pr"], cwd=root, check=True)
        with ledger.open("a") as handle:
            handle.write("# The ledger records landings that cannot be amended.\n")
        self.commit(root, "docs: explain the merge ledger")

        scoped = audit_history(root, catalog, coverage, merge_ledger_path=ledger, merge_target="main")
        self.assertEqual(scoped.errors, (), "main's bare landing failed the pull request")
        self.assertTrue(any(main_fix[:8] in error and landing[:8] in error
                            for error in scoped.inherited), scoped.inherited)

    def test_duplicate_anchor_rows_on_main_are_mains_and_a_changes_own_duplicate_is_its(self):
        root, catalog, coverage, main_fix = self.client_main()
        with self.fixes.open("a") as handle:
            handle.write(self.anchor("first", main_fix, "mainPolicy", "testMainPolicy"))
            handle.write(self.anchor("second", main_fix, "mainPolicy", "testMainPolicy"))
        self.commit(root, "chore: anchor the main policy fix twice")
        subprocess.run(["git", "checkout", "-q", "-b", "pr"], cwd=root, check=True)
        self.own_client_fix(root, with_row=True)
        scoped = audit_history(root, catalog, coverage, merge_target="main")
        self.assertEqual(scoped.errors, (), "main's duplicate row failed the pull request")
        self.assertTrue(any("anchored more than once" in error for error in scoped.inherited))

        # A third row for the same commit is this change's own duplicate:
        # the same message as main's, one more of it.
        with self.fixes.open("a") as handle:
            handle.write(self.anchor("third", main_fix, "mainPolicy", "testMainPolicy"))
        self.commit(root, "chore: anchor the main policy fix again")
        scoped = audit_history(root, catalog, coverage, merge_target="main")
        self.assertEqual([error for error in scoped.errors if "anchored more than once" in error],
                         [f"client fix commit {main_fix[:12]} is anchored more than once"])

    def test_two_parallel_repairs_each_pass_alone_and_the_second_fails_once_the_first_lands(self):
        # #2249 and #2250: each anchored #2239's commit against the same main,
        # each in a tests/client-fixes.d/ fragment of its own, so they merge
        # cleanly and only an audit of the merge can see the duplicate.
        root, catalog, coverage, main_fix = self.client_main()
        for branch in ("repair-a", "repair-b"):
            subprocess.run(["git", "checkout", "-q", "-b", branch, "main"], cwd=root, check=True)
            fragment = root / "tests/client-fixes.d" / f"{branch}.toml"
            fragment.parent.mkdir(exist_ok=True)
            fragment.write_text(self.anchor(branch, main_fix, "mainPolicy", "testMainPolicy"))
            self.commit(root, f"chore: anchor the main policy fix ({branch})")
            alone = audit_history(root, catalog, coverage, merge_target="main")
            self.assertEqual(alone.errors, (), f"{branch} alone repairs main: {alone.errors}")
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        self.merge(root, "repair-a", "Merge pull request 'chore: anchor' (#4) from repair-a into main")

        # The second repair's merge candidate, judged with main as it now is,
        # which is what paperwork and scripts/land build.
        tree = subprocess.run(
            ["git", "merge-tree", "--write-tree", "main", "repair-b"], cwd=root, check=True,
            text=True, stdout=subprocess.PIPE,
        ).stdout.split("\n", 1)[0]
        candidate = subprocess.run(
            ["git", "commit-tree", tree, "-p", "main", "-p", "repair-b", "-m", "candidate"],
            cwd=root, check=True, text=True, stdout=subprocess.PIPE,
        ).stdout.strip()
        late = audit_history(root, catalog, coverage, merge_target="main", candidate=candidate)
        self.assertEqual(late.errors, (f"client fix commit {main_fix[:12]} is anchored more than once",))
        self.assertEqual(late.inherited, ())


class DifferentialEdgeCase(RepositoryFixture):
    """What the adversarial review of the differential audit found (2026-12-06)."""

    ledger = CorrectiveBoundaryCase.ledger
    merge = CorrectiveBoundaryCase.merge
    client_main = MainSideViolationCase.client_main
    anchor = MainSideViolationCase.anchor
    own_client_fix = MainSideViolationCase.own_client_fix

    def test_a_ledger_main_cannot_load_fails_a_change_closed_never_passes_it(self):
        root, catalog, coverage, _main_fix = self.client_main()
        broken = root / "tests/client-fixes.d/aaa-broken.toml"
        broken.parent.mkdir(exist_ok=True)
        broken.write_text("version = 1\n")
        self.commit(root, "chore: a fragment with no rows")
        subprocess.run(["git", "checkout", "-q", "-b", "pr"], cwd=root, check=True)
        self.own_client_fix(root, with_row=False)
        with self.assertRaisesRegex(HistoryError, "cannot be audited either.*unverified"):
            audit_history(root, catalog, coverage, merge_target="main")

    def test_a_corrective_commit_pushed_straight_to_main_is_mains_not_the_next_landings(self):
        root, catalog, coverage = self.repository()
        subprocess.run(["git", "symbolic-ref", "HEAD", "refs/heads/main"], cwd=root, check=True)
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 1 }\n")
        self.commit(root, "feat: seed")
        (root / "src/boundary.txt").write_text("the boundary\n")
        boundary = self.commit(root, "docs: draw the boundary")
        ledger = self.ledger(root, boundary)
        before = self.commit(root, "chore: the merge ledger")
        (root / "crates/app.rs").write_text("pub fn a() -> u8 { 2 }\n")
        direct = self.commit(root, "fix(app): pushed straight to main")
        subprocess.run(["git", "checkout", "-q", "-b", "pr"], cwd=root, check=True)
        (root / "src/feature.txt").write_text("a feature\n")
        head = self.commit(root, "feat: an unrelated feature")

        # main's own push check owns it, as new in the push that brought it.
        pushed = audit_history(root, catalog, coverage, merge_ledger_path=ledger,
                               merge_target=before, candidate=direct, landed_baseline=direct)
        self.assertTrue(any(direct[:8] in error and "outside any landing" in error
                            for error in pushed.errors), pushed)
        # The landing commit scripts/land would make for an unrelated pull
        # request is not refused for it.
        tree = subprocess.run(["git", "merge-tree", "--write-tree", "main", head], cwd=root,
                              check=True, text=True, stdout=subprocess.PIPE).stdout.split("\n", 1)[0]
        landing = subprocess.run(
            ["git", "commit-tree", tree, "-p", "main", "-p", head, "-m",
             "Merge pull request 'feat: an unrelated feature' (#5) from pr into main"],
            cwd=root, check=True, text=True, stdout=subprocess.PIPE,
        ).stdout.strip()
        landed = audit_history(root, catalog, coverage, merge_ledger_path=ledger,
                               merge_target="main", candidate=landing)
        self.assertEqual(landed.errors, (), "main's direct push refused an unrelated landing")
        self.assertTrue(any(direct[:8] in error for error in landed.inherited), landed.inherited)

    def test_a_tree_that_keeps_the_legacy_ledger_is_refused_in_tree_mode_too(self):
        root, catalog, coverage = self.repository()
        (root / "src/app.txt").write_text("app\n")
        self.commit(root, "feat: seed")
        (coverage.with_suffix(".toml")).write_text("version = 1\n")
        legacy = self.commit(root, "chore: bring the legacy ledger back")
        with self.assertRaisesRegex(HistoryError, "no longer the regression ledger"):
            audit_history(root, catalog, coverage, candidate=legacy)


class MainPushCheckCase(RepositoryFixture):
    """Main's own run owns its bookkeeping errors, so a pull request need not.

    `.forgejo/workflows/landing-check.yml` runs this on every push to main.
    It fails on any error at all, and names which ones the push brought.
    """

    def check(self, root: Path, before: str, after: str) -> tuple[int, str, str]:
        from validation.history import _check_push

        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = _check_push(before, after, None, root)
        return code, out.getvalue(), err.getvalue()

    def test_a_push_names_what_it_brought_apart_from_what_was_standing(self):
        root, _catalog, _coverage = self.repository()
        (root / "validation").mkdir()
        (root / "points.toml").rename(root / "validation/points.toml")
        (root / "clients").mkdir()
        (root / "clients/app.swift").write_text("func basePolicy() {}\n")
        boundary = self.commit(root, "chore: seed the client")
        (root / "tests/client-fixes.toml").write_text(f'version = 1\nenforce_after = "{boundary}"\n')
        clean = self.commit(root, "chore: enforce client anchor rows")
        (root / "clients/app.swift").write_text("func basePolicy() {}\nfunc standing() {}\n")
        standing = self.commit(root, "fix(client): restore the standing policy")
        (root / "clients/app.swift").write_text("func basePolicy() {}\nfunc standing() {}\nfunc new() {}\n")
        brought = self.commit(root, "fix(client): restore the new policy")

        self.assertEqual(self.check(root, boundary, clean)[0], 0)
        code, out, err = self.check(root, standing, brought)
        self.assertEqual(code, 1)
        self.assertIn(f"::error::new in this push: corrective client commit {brought[:8]}", out)
        self.assertIn(f"::error::standing on main: corrective client commit {standing[:8]}", out)
        self.assertIn("BOOKKEEPING ERRORS THIS PUSH BROUGHT TO MAIN", err)
        # A new branch (an all-zero before) is judged whole, every error standing.
        code, out, _err = self.check(root, "0" * 40, brought)
        self.assertEqual(code, 1)
        self.assertNotIn("new in this push", out)
        self.assertEqual(out.count("::error::standing on main"), 2)


class ClientFixFragmentCase(unittest.TestCase):
    """tests/client-fixes.d/ rows are read as part of the ledger."""

    def test_fragment_rows_join_the_ledger_and_a_bad_fragment_is_refused(self):
        from validation.history import HistoryError, load_client_fixes

        row = (
            '[[fixes]]\nid = "{id}"\ncommits = ["abcdef1"]\nsource = "s"\nsource_anchor = "a"\n'
            'test = "t"\ntest_anchor = "b"\n'
        )
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "client-fixes.d").mkdir()
            (root / "client-fixes.toml").write_text("version = 1\n" + row.format(id="ledger"), encoding="utf-8")
            (root / "client-fixes.d/new.toml").write_text(row.format(id="fragment"), encoding="utf-8")
            ledger = load_client_fixes(root / "client-fixes.toml")
            self.assertEqual([fix.id for fix in ledger.fixes], ["ledger", "fragment"])
            # A fragment row's errors belong to the pull request that touched the fragment.
            self.assertIsNone(ledger.fixes[0].file)
            self.assertEqual(ledger.fixes[1].file.name, "new.toml")
            (root / "client-fixes.d/bad.toml").write_text('version = 1\n' + row.format(id="x"), encoding="utf-8")
            with self.assertRaisesRegex(HistoryError, "bad.toml must hold only"):
                load_client_fixes(root / "client-fixes.toml")



MOVES_CATALOG = """
version = 1

[settings]
profiles = ["commit"]
always_checks = ["baseline"]

[[checks]]
id = "baseline"
title = "Baseline"
command = "true"
profiles = ["commit"]

[[points]]
id = "app"
title = "Application"
contract = "The app works."
paths = ["src/**", "tests/**", "docs/**"]
checks = ["baseline"]

[[points]]
id = "reader"
title = "Reader"
contract = "The reader reads."
paths = ["{reader}"]
checks = ["baseline"]
"""

OLD_READER = "crates/plurxd/src/reader.rs"
NEW_READER = "crates/plurxd-base/src/reader.rs"


class MoveTableCase(RepositoryFixture):
    """validation/moves.toml: a moved file keeps its points, and an unrecorded move fails.

    The audit maps a corrective commit to points by the paths it touched,
    with no rename detection. Before the table, the plurxd crate split's
    S1b (#2418) kept each moved file's former path in points.toml, and in
    `allow_unmatched_globs`, by hand; its gate run 14308 failed where one was
    missed, and a miss whose ledger row still intersected passed unseen.
    """

    def split_repository(self, since: bool = True):
        """A fix to the reader, then the reader moved to a new crate by `git mv`."""

        root, _, coverage = self.repository()
        subprocess.run(["git", "symbolic-ref", "HEAD", "refs/heads/main"], cwd=root, check=True)
        catalog_path = root / "points.toml"
        catalog_path.write_text(MOVES_CATALOG.format(reader=OLD_READER), encoding="utf-8")
        (root / "crates/plurxd/src").mkdir(parents=True)
        (root / OLD_READER).write_text("pub fn read() -> u8 { 1 }\n", encoding="utf-8")
        seed = self.commit(root, "feat: seed the reader")
        (root / OLD_READER).write_text(
            "pub fn read() -> u8 { 2 }\n\n#[test]\nfn reads_two() { assert_eq!(read(), 2); }\n",
            encoding="utf-8",
        )
        fix = self.commit(root, "fix(reader): read the second byte")
        moves = root / "moves.toml"
        moves.write_text(
            "version = 1\n"
            + (f'since = "{seed}"\n' if since else "")
            + 'watch = ["crates/plurxd/**", "crates/plurxd-*/**"]\n',
            encoding="utf-8",
        )
        self.commit(root, "chore: start the move table")
        subprocess.run(["git", "checkout", "-q", "-b", "split"], cwd=root, check=True)
        (root / "crates/plurxd-base/src").mkdir(parents=True)
        subprocess.run(["git", "mv", OLD_READER, NEW_READER], cwd=root, check=True)
        # What a split slice does to points.toml: the glob follows the file,
        # and the former path is NOT kept beside it.
        catalog_path.write_text(MOVES_CATALOG.format(reader=NEW_READER), encoding="utf-8")
        self.commit(root, "refactor(plurxd): move the reader to plurxd-base")
        return root, load_catalog(catalog_path), coverage, moves, fix

    def test_without_the_table_a_moved_file_loses_its_points(self):
        # The gap this table closes, shown on the same history: no table, so
        # the fix's only path matches no point and its inline test is unseen.
        root, catalog, coverage, moves, fix = self.split_repository()
        moves.unlink()
        report = audit_history(root, catalog, coverage, moves_path=moves)
        issue = next(issue for issue in report.issues if issue.sha == fix)
        self.assertEqual(issue.point_ids, ())
        self.assertFalse(issue.direct_test_evidence)

    def test_an_unrecorded_move_is_refused(self):
        root, catalog, coverage, moves, fix = self.split_repository()

        report = audit_history(root, catalog, coverage, moves_path=moves)

        self.assertEqual(
            report.errors,
            (
                f"{OLD_READER} is gone from the tree, and corrective commit {fix[:8]} touched it: "
                "record where it went in validation/moves.toml "
                "(`python3 -m validation.history --record-moves`), or retire it",
                # Its consequence, which the move table exists to prevent: the
                # fix's only path matches no point any more.
                f"corrective commit {fix[:8]} has no functionality point: "
                "fix(reader): read the second byte",
            ),
        )

    def test_an_unrecorded_move_fails_the_pull_request_that_makes_it(self):
        # In pull request mode the gap is the change's own: main has the file.
        root, catalog, coverage, moves, fix = self.split_repository()

        scoped = audit_history(root, catalog, coverage, moves_path=moves, merge_target="main")

        self.assertEqual(len(scoped.errors), 3, scoped.errors)
        self.assertIn(f"{OLD_READER} is gone from the tree", scoped.errors[0])
        self.assertIn(f"corrective commit {fix[:8]} loses point(s) reader that it has on main", scoped.errors[2])
        self.assertIn(fix[:8], scoped.errors[0])
        self.assertEqual(scoped.inherited, ())

    def test_a_recorded_move_keeps_the_fix_on_its_point_with_no_hand_edit(self):
        from validation.history import record_moves

        root, catalog, coverage, moves, fix = self.split_repository()
        catalog_text = (root / "points.toml").read_text(encoding="utf-8")

        rows = record_moves(root, moves)
        self.commit(root, "chore: record the reader's move")

        self.assertEqual(rows, [(OLD_READER, NEW_READER)])
        self.assertIn(f'from = "{OLD_READER}"\nto = "{NEW_READER}"\n', moves.read_text(encoding="utf-8"))
        # points.toml was not touched: it names only the reader's new path.
        self.assertEqual((root / "points.toml").read_text(encoding="utf-8"), catalog_text)
        self.assertNotIn(OLD_READER, catalog_text)
        for report in (
            audit_history(root, catalog, coverage, moves_path=moves),
            audit_history(root, catalog, coverage, moves_path=moves, merge_target="main"),
        ):
            self.assertEqual(report.errors, ())
            issue = next(issue for issue in report.issues if issue.sha == fix)
            self.assertEqual(issue.point_ids, ("reader",))
            # Its inline test is still found, in the file where it lives now.
            self.assertTrue(issue.direct_test_evidence)
        # Recording again finds nothing new.
        self.assertEqual(record_moves(root, moves), [])

    def test_recording_follows_a_chain_and_skips_a_path_born_after_the_base(self):
        from validation.history import record_moves

        root, _, _, moves, _ = self.split_repository()
        (root / "crates/plurxd-io/src").mkdir(parents=True)
        subprocess.run(["git", "mv", NEW_READER, "crates/plurxd-io/src/reader.rs"], cwd=root, check=True)
        (root / "crates/plurxd-base/src/scratch.rs").write_text("pub fn s() {}\n", encoding="utf-8")
        self.commit(root, "refactor(plurxd): move the reader again, add a scratch module")
        subprocess.run(["git", "mv", "crates/plurxd-base/src/scratch.rs", "crates/plurxd/src/scratch.rs"],
                       cwd=root, check=True)
        self.commit(root, "refactor(plurxd): move the scratch module")

        self.assertEqual(record_moves(root, moves), [(OLD_READER, "crates/plurxd-io/src/reader.rs")])

    def test_recording_finds_a_move_already_on_the_merge_target(self):
        # Rebasing #2421 onto S1b: the moves were in the merge base, and
        # excluding it as well as `since` recorded nothing.
        from validation.history import record_moves

        root, _, _, moves, _ = self.split_repository()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        subprocess.run(["git", "merge", "-q", "--ff-only", "split"], cwd=root, check=True)
        subprocess.run(["git", "checkout", "-q", "-b", "rows"], cwd=root, check=True)
        self.assertEqual(record_moves(root, moves, merge_target="main"), [(OLD_READER, NEW_READER)])

    def test_recording_without_since_reads_from_the_fork_point(self):
        # Fable's NB2 on #2421: a table without `since` records the moves
        # since HEAD's fork point with the merge target, and needs one.
        from validation.history import record_moves

        root, _, _, moves, _ = self.split_repository(since=False)
        self.assertEqual(record_moves(root, moves, merge_target="main"), [(OLD_READER, NEW_READER)])
        moves.write_text('version = 1\nwatch = ["crates/plurxd/**", "crates/plurxd-*/**"]\n', encoding="utf-8")
        with self.assertRaisesRegex(HistoryError, "needs the table's since or a merge target"):
            record_moves(root, moves)

    def test_a_fix_mapped_by_the_ledger_keeps_the_point_it_claims(self):
        # The case that used to pass silently: a ledger row claims the
        # reader's point, the move empties the fix's points, and an empty
        # set skipped the intersection check. With the move recorded, the
        # point is the fix's again and the claim is checked.
        root, catalog, coverage, moves, fix = self.split_repository()
        self.write_coverage(coverage, f"{fix[:8]}-reader.toml", f"""
            commits = ["{fix[:8]}"]
            points = ["app"]
            checks = ["baseline"]
            reason = "claims the wrong point"
            """)
        with moves.open("a", encoding="utf-8") as handle:
            handle.write(f'\n[[moves]]\nfrom = "{OLD_READER}"\nto = "{NEW_READER}"\n')
        report = audit_history(root, catalog, coverage, moves_path=moves)
        self.assertTrue(
            any(f"commit {fix[:8]} maps to reader; entry claims app" in error for error in report.errors),
            report.errors,
        )

    def test_a_folder_move_and_a_chain_resolve_to_the_current_path(self):
        from validation.history import load_moves

        root, _, _, moves, _ = self.split_repository()
        moves.write_text(
            'version = 1\nwatch = ["crates/**"]\n'
            '[[moves]]\nfrom = "crates/plurxd/src/"\nto = "crates/plurxd-base/src/"\n'
            '[[moves]]\nfrom = "crates/plurxd-base/src/reader.rs"\nto = "crates/plurxd-io/src/reader.rs"\n',
            encoding="utf-8",
        )
        table = load_moves(moves)
        self.assertEqual(table.resolve(OLD_READER)[0], "crates/plurxd-io/src/reader.rs")
        self.assertEqual(table.resolve("crates/plurxd/src/a/b.rs")[0], "crates/plurxd-base/src/a/b.rs")
        self.assertEqual(table.resolve("crates/other.rs"), ("crates/other.rs", None))

    def test_a_retired_path_needs_no_new_home(self):
        root, catalog, coverage, moves, _ = self.split_repository()
        (root / NEW_READER).unlink()
        self.commit(root, "refactor(plurxd): drop the reader")
        with moves.open("a", encoding="utf-8") as handle:
            handle.write(f'\n[[moves]]\nfrom = "{OLD_READER}"\nretired = "the reader was removed"\n')
        errors = audit_history(root, catalog, coverage, moves_path=moves).errors
        # Retiring answers the table; the fix, whose code is gone, still needs
        # its evidence by the ordinary rules.
        self.assertFalse([error for error in errors if "moves.toml" in error or "is gone" in error], errors)

    def test_a_row_that_points_outside_the_tree_is_refused(self):
        root, catalog, coverage, moves, _ = self.split_repository()
        with moves.open("a", encoding="utf-8") as handle:
            handle.write(f'\n[[moves]]\nfrom = "{OLD_READER}"\nto = "crates/plurxd-typo/src/reader.rs"\n')
        report = audit_history(root, catalog, coverage, moves_path=moves)
        self.assertEqual(
            report.errors[0],
            f"validation/moves.toml sends {OLD_READER} to crates/plurxd-typo/src/reader.rs, "
            "which is not in the tree",
        )
        self.assertFalse([error for error in report.errors if "is gone" in error], report.errors)

    def test_a_path_already_gone_at_since_is_outside_the_rule(self):
        root, _, coverage, moves, _ = self.split_repository()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        (root / "crates/plurxd/src/early.rs").write_text("pub fn e() {}\n", encoding="utf-8")
        self.commit(root, "feat: an early module")
        (root / "crates/plurxd/src/early.rs").write_text("pub fn e() { }\n", encoding="utf-8")
        early_fix = self.commit(root, "fix: an early fix")
        (root / "crates/plurxd/src/early.rs").unlink()
        since = self.commit(root, "refactor: drop the early module")
        catalog = load_catalog(root / "points.toml")
        moves.write_text(f'version = 1\nsince = "{since}"\nwatch = ["crates/plurxd/**"]\n', encoding="utf-8")
        report = audit_history(root, catalog, coverage, moves_path=moves)
        self.assertFalse([error for error in report.errors if "moves.toml" in error or "gone" in error],
                         report.errors)
        # Without `since`, the same path is in the rule.
        moves.write_text('version = 1\nwatch = ["crates/plurxd/**"]\n', encoding="utf-8")
        report = audit_history(root, catalog, coverage, moves_path=moves)
        self.assertTrue(any("crates/plurxd/src/early.rs is gone" in error and early_fix[:8] in error
                            for error in report.errors), report.errors)

    def test_a_path_recreated_after_since_and_moved_is_in_the_rule(self):
        # Fable's B1 probe on #2421: a path gone at `since` is exempt only while
        # no later fix touched it. Deleted before `since`, recreated, fixed and
        # moved after it, with the glob rewritten, it must still be recorded.
        root, _, coverage = self.repository()
        subprocess.run(["git", "symbolic-ref", "HEAD", "refs/heads/main"], cwd=root, check=True)
        catalog_path = root / "points.toml"
        catalog_path.write_text(MOVES_CATALOG.format(reader=OLD_READER), encoding="utf-8")
        (root / "crates/plurxd/src").mkdir(parents=True)
        (root / OLD_READER).write_text("pub fn read() -> u8 { 0 }\n", encoding="utf-8")
        self.commit(root, "feat: a first reader")
        (root / OLD_READER).write_text("pub fn read() -> u8 { 9 }\n", encoding="utf-8")
        self.commit(root, "fix(reader): an early fix")
        (root / OLD_READER).unlink()
        since = self.commit(root, "refactor: drop the first reader")
        moves = root / "moves.toml"
        moves.write_text(f'version = 1\nsince = "{since}"\nwatch = ["crates/plurxd/**", "crates/plurxd-*/**"]\n',
                         encoding="utf-8")
        (root / OLD_READER).write_text("pub fn read() -> u8 { 1 }\n", encoding="utf-8")
        self.commit(root, "feat: the reader again")
        (root / OLD_READER).write_text("pub fn read() -> u8 { 2 }\n", encoding="utf-8")
        late_fix = self.commit(root, "fix(reader): read the second byte")
        subprocess.run(["git", "checkout", "-q", "-b", "split"], cwd=root, check=True)
        (root / "crates/plurxd-base/src").mkdir(parents=True)
        subprocess.run(["git", "mv", OLD_READER, NEW_READER], cwd=root, check=True)
        catalog_path.write_text(MOVES_CATALOG.format(reader=NEW_READER), encoding="utf-8")
        self.commit(root, "refactor(plurxd): move the reader to plurxd-base")
        catalog = load_catalog(catalog_path)

        for report in (
            audit_history(root, catalog, coverage, moves_path=moves),
            audit_history(root, catalog, coverage, moves_path=moves, merge_target="main"),
        ):
            self.assertTrue(any(f"{OLD_READER} is gone from the tree" in error for error in report.errors),
                            report.errors)
            self.assertTrue(any(late_fix[:8] in error for error in report.errors), report.errors)

    def test_a_pull_request_may_not_delete_the_table(self):
        root, catalog, coverage, moves, _ = self.split_repository()
        from validation.history import record_moves

        record_moves(root, moves)
        self.commit(root, "chore: record the move")
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        subprocess.run(["git", "merge", "-q", "--ff-only", "split"], cwd=root, check=True)
        subprocess.run(["git", "checkout", "-q", "-b", "drop-table"], cwd=root, check=True)
        moves.unlink()
        self.commit(root, "chore: drop the move table")

        scoped = audit_history(root, catalog, coverage, moves_path=moves, merge_target="main")
        self.assertIn("moves.toml is in main and this change deletes it: without the table no move "
                      "is checked", scoped.errors)

    def test_a_nested_folder_cycle_is_refused_not_crashed(self):
        from validation.history import load_moves

        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "moves.toml"
            path.write_text(
                'version = 1\nwatch = ["crates/**"]\n'
                '[[moves]]\nfrom = "crates/b/"\nto = "crates/c/"\n'
                '[[moves]]\nfrom = "crates/b/c/"\nto = "crates/b/"\n',
                encoding="utf-8",
            )
            # Fable's nested pair (#2421 N4) is a valid chain, followed to its end.
            self.assertEqual(load_moves(path).resolve("crates/b/c/x.rs")[0], "crates/c/x.rs")
            # A cycle whose path grows each time round never revisits a path.
            path.write_text(
                'version = 1\nwatch = ["crates/**"]\n'
                '[[moves]]\nfrom = "crates/b/"\nto = "crates/c/b/"\n'
                '[[moves]]\nfrom = "crates/c/"\nto = "crates/b/"\n',
                encoding="utf-8",
            )
            with self.assertRaisesRegex(HistoryError, "cycle"):
                load_moves(path)

    def test_a_table_that_reuses_a_row_fails_closed_at_audit_time(self):
        # Fable's NB on #2421: some finite folder tables (b/ -> c/ with c/b/ ->
        # b/keep/) pass load_moves but send a path back through a row it used;
        # resolve refuses them as a cycle, and the audit reports, never crashes.
        root, catalog, coverage = self.repository()
        (root / "crates/b/b").mkdir(parents=True)
        (root / "crates/b/b/x.rs").write_text("pub fn x() {}\n", encoding="utf-8")
        self.commit(root, "feat: seed x")
        (root / "crates/b/b/x.rs").write_text("pub fn x() { }\n", encoding="utf-8")
        self.commit(root, "fix: x")
        (root / "crates/b/b/x.rs").unlink()
        self.commit(root, "refactor: x moves away")
        moves = root / "moves.toml"
        moves.write_text(
            'version = 1\nwatch = ["crates/**"]\n'
            '[[moves]]\nfrom = "crates/b/"\nto = "crates/c/"\n'
            '[[moves]]\nfrom = "crates/c/b/"\nto = "crates/b/keep/"\n',
            encoding="utf-8",
        )
        report = audit_history(root, catalog, coverage, moves_path=moves)
        self.assertIn("validation/moves.toml sends crates/b/b/x.rs round a cycle of moves", report.errors)

    def test_malformed_tables_are_refused(self):
        from validation.history import load_moves

        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "moves.toml"
            head = 'version = 1\nwatch = ["crates/**"]\n'
            for body, message in (
                ('[[moves]]\nfrom = "crates/a/**"\nto = "crates/b.rs"\n', "not a glob"),
                ('[[moves]]\nfrom = "crates/a.rs"\nto = "crates/b.rs"\nretired = "x"\n', "exactly one of"),
                ('[[moves]]\nfrom = "crates/a.rs"\n', "exactly one of"),
                ('[[moves]]\nfrom = "crates/a/"\nto = "crates/b.rs"\n', "only to a folder"),
                ('[[moves]]\nfrom = "crates/a.rs"\nto = "crates/b.rs"\n'
                 '[[moves]]\nfrom = "crates/a.rs"\nto = "crates/c.rs"\n', "a second time"),
                ('[[moves]]\nfrom = "crates/a.rs"\nto = "crates/b.rs"\n'
                 '[[moves]]\nfrom = "crates/b.rs"\nto = "crates/a.rs"\n', "cycle"),
                ('[[moves]]\nfrom = "crates/../a.rs"\nto = "crates/b.rs"\n', "not a glob"),
            ):
                path.write_text(head + body, encoding="utf-8")
                with self.assertRaisesRegex(HistoryError, message):
                    load_moves(path)
            path.write_text('version = 1\nwatch = []\n', encoding="utf-8")
            with self.assertRaisesRegex(HistoryError, "watch must be"):
                load_moves(path)
            path.write_text('version = 1\nsince = "abc1234"\nwatch = ["x/**"]\n', encoding="utf-8")
            with self.assertRaisesRegex(HistoryError, "since must be a full"):
                load_moves(path)

    def test_the_repository_table_loads(self):
        from validation.history import DEFAULT_MOVES, load_moves

        table = load_moves(DEFAULT_MOVES)
        self.assertIsNotNone(table)
        self.assertTrue(table.watches("crates/plurxd/src/main.rs"))
        self.assertTrue(table.watches("crates/plurxd-base/src/lib.rs"))
        self.assertFalse(table.watches("crates/plurx-core/src/lib.rs"))



class PointLossGuardCase(MoveTableCase):
    """The merge-target guard: a fix may not lose a point its merge target gives it.

    Fable's review of #2421 listed the ways around the move table, each a way
    for a moved file's fix to lose its point with no error: a shim kept at the
    old path while the glob moves on, the table deleted, `since` bumped past
    the move, `watch` narrowed, or the moved file retired. Each ends in a
    smaller point set, which is what the guard compares.
    """

    # Inheriting MoveTableCase's fixture would also re-run its tests here.
    for _name in [name for name in vars(MoveTableCase) if name.startswith("test_")]:
        locals()[_name] = None
    del _name

    def losses(self, root, coverage, moves):
        catalog = load_catalog(root / "points.toml")
        report = audit_history(root, catalog, coverage, moves_path=moves, merge_target="main")
        return [error for error in report.errors if " loses point(s) " in error]

    def assert_lost(self, root, coverage, moves, fix):
        losses = [loss for loss in self.losses(root, coverage, moves) if f"commit {fix[:8]} " in loss]
        self.assertEqual(len(losses), 1, losses)
        self.assertIn(f"corrective commit {fix[:8]} loses point(s) reader that it has on main", losses[0])

    def test_a_shim_left_at_the_old_path_loses_the_point(self):
        root, _, coverage, moves, fix = self.split_repository()
        (root / OLD_READER).write_text("pub use plurxd_base::reader::*;\n", encoding="utf-8")
        self.commit(root, "refactor(plurxd): keep a shim at the reader's old path")
        catalog = load_catalog(root / "points.toml")
        report = audit_history(root, catalog, coverage, moves_path=moves, merge_target="main")
        # The table has nothing to say (the old path is in the tree) ...
        self.assertFalse([error for error in report.errors if "is gone" in error], report.errors)
        # ... and the guard does.
        self.assert_lost(root, coverage, moves, fix)

    def test_deleting_the_table_loses_the_point(self):
        from validation.history import record_moves

        root, _, coverage, moves, fix = self.split_repository()
        record_moves(root, moves)
        self.commit(root, "chore: record the move")
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        subprocess.run(["git", "merge", "-q", "--ff-only", "split"], cwd=root, check=True)
        subprocess.run(["git", "checkout", "-q", "-b", "drop-table"], cwd=root, check=True)
        moves.unlink()
        self.commit(root, "chore: drop the move table")
        self.assert_lost(root, coverage, moves, fix)

    def test_bumping_since_past_the_move_loses_the_point(self):
        root, _, coverage, moves, fix = self.split_repository()
        head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=root, check=True, text=True,
                              stdout=subprocess.PIPE).stdout.strip()
        moves.write_text(f'version = 1\nsince = "{head}"\nwatch = ["crates/plurxd/**", "crates/plurxd-*/**"]\n',
                         encoding="utf-8")
        self.commit(root, "chore: start the table after the move")
        catalog = load_catalog(root / "points.toml")
        report = audit_history(root, catalog, coverage, moves_path=moves, merge_target="main")
        self.assertFalse([error for error in report.errors if "is gone" in error], report.errors)
        self.assert_lost(root, coverage, moves, fix)

    def test_narrowing_watch_loses_the_point(self):
        root, _, coverage, moves, fix = self.split_repository()
        moves.write_text(moves.read_text(encoding="utf-8").replace(
            'watch = ["crates/plurxd/**", "crates/plurxd-*/**"]', 'watch = ["crates/other/**"]'), encoding="utf-8")
        self.commit(root, "chore: watch elsewhere")
        self.assert_lost(root, coverage, moves, fix)

    def test_retiring_a_moved_file_loses_the_point(self):
        root, _, coverage, moves, fix = self.split_repository()
        with moves.open("a", encoding="utf-8") as handle:
            handle.write(f'\n[[moves]]\nfrom = "{OLD_READER}"\nretired = "said to be gone"\n')
        self.commit(root, "chore: retire the reader")
        self.assert_lost(root, coverage, moves, fix)

    def test_an_acknowledgement_new_in_the_change_admits_the_loss(self):
        root, _, coverage, moves, fix = self.split_repository()
        with moves.open("a", encoding="utf-8") as handle:
            handle.write(f'\n[[moves]]\nfrom = "{OLD_READER}"\nretired = "the old reader is gone"\n'
                         f'\n[[acknowledged_point_loss]]\npoint = "reader"\ncommits = ["{fix[:8]}"]\n'
                         'reason = "reviewed: the fix guarded code that no longer exists"\n')
        self.commit(root, "chore: retire the reader, acknowledging its point")
        self.assertEqual(self.losses(root, coverage, moves), [])

    def test_an_acknowledgement_already_on_the_target_admits_nothing_new(self):
        root, _, coverage, moves, fix = self.split_repository()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        with moves.open("a", encoding="utf-8") as handle:
            handle.write('\n[[acknowledged_point_loss]]\npoint = "reader"\n'
                         'reason = "an old loss, already landed"\n')
        self.commit(root, "chore: an old acknowledgement")
        subprocess.run(["git", "checkout", "-q", "split"], cwd=root, check=True)
        subprocess.run(["git", "merge", "-q", "--no-edit", "main"], cwd=root, check=True)
        self.assert_lost(root, coverage, moves, fix)

    def test_a_recorded_move_loses_nothing(self):
        from validation.history import record_moves

        root, _, coverage, moves, _ = self.split_repository()
        record_moves(root, moves)
        self.commit(root, "chore: record the move")
        self.assertEqual(self.losses(root, coverage, moves), [])

    def test_a_target_that_cannot_be_audited_fails_the_guard_closed(self):
        # Fable's B2: with the target unaudited the guard compared nothing and
        # the change passed with its loss. A shallow fetch does the same.
        from validation import history

        root, catalog, coverage, moves, _ = self.split_repository()
        main = subprocess.run(["git", "rev-parse", "main"], cwd=root, check=True, text=True,
                              stdout=subprocess.PIPE).stdout.strip()
        real = history._audit_tree

        def broken(*args, **kwargs):
            if args[6] == main:
                raise HistoryError("fatal: missing object")
            return real(*args, **kwargs)

        with mock.patch.object(history, "_audit_tree", side_effect=broken):
            report = audit_history(root, catalog, coverage, moves_path=moves, merge_target="main")
        self.assertIn("the point-loss guard could not run: main could not be audited "
                      "(fatal: missing object)", report.errors)

    def test_a_commit_that_stops_being_audited_loses_its_points(self):
        # Fable's N7: a commit audited only through its ledger row vanishes
        # when the row goes with the glob; absence is a loss.
        root, _, coverage, moves, _ = self.split_repository()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        (root / "crates/plurxd/src/reader.rs").write_text("pub fn read() -> u8 { 3 }\n", encoding="utf-8")
        mapped = self.commit(root, "chore(reader): tune the reader")
        self.write_coverage(coverage, f"{mapped[:8]}-reader.toml", f"""
            commits = ["{mapped[:8]}"]
            points = ["reader"]
            checks = ["baseline"]
            reason = "a chore that changed behaviour"
            """)
        self.commit(root, "chore: map the tuning")
        subprocess.run(["git", "checkout", "-q", "split"], cwd=root, check=True)
        subprocess.run(["git", "merge", "-q", "--no-edit", "main", "-X", "ours"], cwd=root, check=True)
        (coverage / f"{mapped[:8]}-reader.toml").unlink()
        self.commit(root, "chore: drop the tuning's mapping")
        losses = [loss for loss in self.losses(root, coverage, moves) if mapped[:8] in loss]
        self.assertEqual(len(losses), 1, self.losses(root, coverage, moves))
        self.assertIn("(it is no longer audited at all)", losses[0])

    def test_a_fix_new_in_the_change_is_judged_against_the_targets_mapping(self):
        # Fable's (c): a fix added and shimmed away in the same pull request
        # has no target audit; its baseline is its paths under the target's
        # catalog and table.
        root, _, coverage, moves, _ = self.split_repository()
        (root / OLD_READER).write_text("pub fn read() -> u8 { 4 }\n", encoding="utf-8")
        new_fix = self.commit(root, "fix(reader): read the fourth byte at the old path")
        self.assert_lost(root, coverage, moves, new_fix)

    def test_acknowledgements_must_name_commits_and_admit_a_loss(self):
        # Fable's N8 and (b): a row admitting nothing is an error; a row with
        # no commits is only for a point the catalog no longer has.
        root, _, coverage, moves, fix = self.split_repository()
        with moves.open("a", encoding="utf-8") as handle:
            handle.write('\n[[acknowledged_point_loss]]\npoint = "reader"\nreason = "everything"\n'
                         '\n[[acknowledged_point_loss]]\npoint = "nosuch"\ncommits = ["abcdef12"]\n'
                         'reason = "a typo"\n')
        self.commit(root, "chore: two bad acknowledgements")
        catalog = load_catalog(root / "points.toml")
        errors = audit_history(root, catalog, coverage, moves_path=moves, merge_target="main").errors
        self.assertIn("validation/moves.toml acknowledges losing reader for every commit, but the "
                      "catalog still has reader: name the commits", errors)
        self.assertIn("validation/moves.toml acknowledges losing nosuch for abcdef12, which names "
                      "0 audited commits", errors)
        self.assert_lost(root, coverage, moves, fix)

    def test_a_removed_point_may_be_acknowledged_for_every_commit(self):
        root, _, coverage, moves, fix = self.split_repository()
        catalog_path = root / "points.toml"
        text = catalog_path.read_text(encoding="utf-8")
        catalog_path.write_text(text[:text.index("[[points]]\nid = \"reader\"")], encoding="utf-8")
        # Removing the point is never an implicit pass: with no row, it is a loss ...
        self.commit(root, "chore: drop the reader point")
        self.assert_lost(root, coverage, moves, fix)
        # ... and only an explicit, reviewed row admits it.
        with moves.open("a", encoding="utf-8") as handle:
            handle.write('\n[[acknowledged_point_loss]]\npoint = "reader"\nreason = "the point was retired"\n')
        self.commit(root, "chore: retire the reader point")
        self.assertEqual(self.losses(root, coverage, moves), [])

    def test_rewording_a_landed_acknowledgement_admits_nothing(self):
        # Fable's (a): identity is (point, commits); the reason is outside it.
        root, _, coverage, moves, fix = self.split_repository()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        with moves.open("a", encoding="utf-8") as handle:
            handle.write(f'\n[[acknowledged_point_loss]]\npoint = "reader"\ncommits = ["{fix[:8]}"]\n'
                         'reason = "first wording"\n')
        self.commit(root, "chore: an acknowledgement on main")
        subprocess.run(["git", "checkout", "-q", "split"], cwd=root, check=True)
        subprocess.run(["git", "merge", "-q", "--no-edit", "main"], cwd=root, check=True)
        moves.write_text(moves.read_text(encoding="utf-8").replace("first wording", "second wording"),
                         encoding="utf-8")
        self.commit(root, "chore: reword it")
        self.assert_lost(root, coverage, moves, fix)

    def errors(self, root, coverage, moves):
        catalog = load_catalog(root / "points.toml")
        return list(audit_history(root, catalog, coverage, moves_path=moves, merge_target="main").errors)

    def landed_acknowledgement(self):
        # main carries a row for (reader, fix) and still maps fix to reader:
        # the point was restored after the loss the row acknowledged.
        root, _, coverage, moves, fix = self.split_repository()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        with moves.open("a", encoding="utf-8") as handle:
            handle.write(f'\n[[acknowledged_point_loss]]\npoint = "reader"\ncommits = ["{fix[:8]}"]\n'
                         'reason = "landed"\n')
        self.commit(root, "chore: an acknowledgement on main")
        subprocess.run(["git", "checkout", "-q", "split"], cwd=root, check=True)
        subprocess.run(["git", "merge", "-q", "--no-edit", "main"], cwd=root, check=True)
        return root, coverage, moves, fix

    def test_deleting_a_landed_acknowledgement_row_is_refused(self):
        # Fable's N13 on #2423: the rows are a record; dropping one was silent.
        root, coverage, moves, fix = self.landed_acknowledgement()
        text = moves.read_text(encoding="utf-8")
        moves.write_text(text[: text.index("\n[[acknowledged_point_loss]]")] + "\n", encoding="utf-8")
        self.commit(root, "chore: drop the landed row")
        losses = self.errors(root, coverage, moves)
        self.assertTrue(
            any(f"deletes or rewords the [[acknowledged_point_loss]] row for reader ({fix[:8]})" in loss
                for loss in losses), losses)

    def test_rewording_a_landed_acknowledgement_row_is_refused(self):
        root, coverage, moves, fix = self.landed_acknowledgement()
        moves.write_text(moves.read_text(encoding="utf-8").replace('"landed"', '"landed, said again"'),
                         encoding="utf-8")
        self.commit(root, "chore: reword the landed row")
        losses = self.errors(root, coverage, moves)
        self.assertTrue(any("deletes or rewords" in loss for loss in losses), losses)
        self.assert_lost(root, coverage, moves, fix)  # and the reworded row admits nothing

    def behind_an_acknowledgement(self):
        # main gains a row after the candidate forked from it.
        root, _, coverage, moves, fix = self.split_repository()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        with moves.open("a", encoding="utf-8") as handle:
            handle.write(f'\n[[acknowledged_point_loss]]\npoint = "reader"\ncommits = ["{fix[:8]}"]\n'
                         'reason = "landed"\n')
        self.commit(root, "chore: an acknowledgement on main")
        subprocess.run(["git", "checkout", "-q", "-b", "behind", "main~1"], cwd=root, check=True)
        return root, coverage, moves

    def test_a_candidate_behind_its_target_deletes_no_row(self):
        # Fable's B5 on #2429: rows main gained after the fork are not the candidate's to keep.
        root, coverage, moves = self.behind_an_acknowledgement()
        errors = self.errors(root, coverage, moves)
        self.assertFalse([error for error in errors if "deletes or rewords" in error], errors)

    def test_a_diverged_candidate_deletes_no_row_it_never_had(self):
        root, coverage, moves = self.behind_an_acknowledgement()
        (root / "unrelated.txt").write_text("unrelated\n", encoding="utf-8")
        self.commit(root, "chore: an unrelated change")
        errors = self.errors(root, coverage, moves)
        self.assertFalse([error for error in errors if "deletes or rewords" in error], errors)

    def criss_cross(self, dropped):
        # main and the candidate each merged rows "x" and "y" from two branches
        # in opposite orders, so they share two fork points, one per row.
        root, _, coverage, moves, fix = self.split_repository()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        both = moves.read_text(encoding="utf-8")
        for name in ("x", "y"):
            both += (f'\n[[acknowledged_point_loss]]\npoint = "reader"\ncommits = ["{fix[:8]}"]\n'
                     f'reason = "row {name}"\n')

        def row_branch(name):
            subprocess.run(["git", "checkout", "-q", "-b", name, "main"], cwd=root, check=True)
            with moves.open("a", encoding="utf-8") as handle:
                handle.write(f'\n[[acknowledged_point_loss]]\npoint = "reader"\n'
                             f'commits = ["{fix[:8]}"]\nreason = "row {name}"\n')
            self.commit(root, f"chore: row {name}")

        def merge(into, other):
            subprocess.run(["git", "checkout", "-q", into], cwd=root, check=True)
            subprocess.run(["git", "merge", "-q", "--no-commit", other], cwd=root,
                           capture_output=True)
            moves.write_text(both, encoding="utf-8")
            self.commit(root, f"merge {other} into {into}")

        row_branch("x")
        row_branch("y")
        subprocess.run(["git", "checkout", "-q", "-B", "main", "x"], cwd=root, check=True)
        merge("main", "y")
        subprocess.run(["git", "checkout", "-q", "-b", "candidate", "y"], cwd=root, check=True)
        merge("candidate", "x")
        bases = subprocess.run(["git", "merge-base", "--all", "candidate", "main"], cwd=root,
                               check=True, capture_output=True, text=True).stdout.split()
        self.assertEqual(len(bases), 2, bases)
        text = moves.read_text(encoding="utf-8")
        row = (f'\n[[acknowledged_point_loss]]\npoint = "reader"\ncommits = ["{fix[:8]}"]\n'
               f'reason = "row {dropped}"\n')
        self.assertIn(row, text)
        moves.write_text(text.replace(row, ""), encoding="utf-8")
        self.commit(root, f"chore: drop row {dropped}")
        return self.errors(root, coverage, moves)

    def test_a_criss_cross_candidate_keeps_every_fork_points_rows(self):
        # Fable's NB on #2429: `git merge-base` picks one of the fork points,
        # so dropping the other one's row passed.
        for dropped in ("x", "y"):
            with self.subTest(dropped=dropped):
                errors = self.criss_cross(dropped)
                self.assertTrue([error for error in errors if "deletes or rewords" in error], errors)

    def test_a_restored_point_lost_again_takes_a_new_row(self):
        # Fable's N14 on #2423: a landed pair could never be acknowledged again,
        # so a second real loss after a restore had no way through.
        root, coverage, moves, fix = self.landed_acknowledgement()
        self.assert_lost(root, coverage, moves, fix)  # the landed row admits nothing new
        with moves.open("a", encoding="utf-8") as handle:
            handle.write(f'\n[[acknowledged_point_loss]]\npoint = "reader"\ncommits = ["{fix[:8]}"]\n'
                         'reason = "lost again after the restore"\n')
        self.commit(root, "chore: acknowledge the second loss")
        self.assertEqual([loss for loss in self.losses(root, coverage, moves) if fix[:8] in loss], [])

    def test_a_candidate_behind_its_target_loses_nothing(self):
        # Fable's B3: a fix only the target has is not the candidate's to lose.
        root, _, coverage, moves, _ = self.split_repository()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        (root / OLD_READER).write_text("pub fn read() -> u8 { 5 }\n", encoding="utf-8")
        self.commit(root, "fix(reader): a fix only main has")
        subprocess.run(["git", "checkout", "-q", "-b", "behind", "HEAD~1"], cwd=root, check=True)
        catalog = load_catalog(root / "points.toml")
        report = audit_history(root, catalog, coverage, moves_path=moves, merge_target="main")
        self.assertEqual(report.errors, ())

    def test_respelling_a_landed_acknowledgement_admits_nothing(self):
        # Fable's N9: rows are read as (point, full commit) pairs, so a landed
        # pair is not re-armed by a longer prefix or a duplicate.
        root, _, coverage, moves, fix = self.split_repository()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        with moves.open("a", encoding="utf-8") as handle:
            handle.write(f'\n[[acknowledged_point_loss]]\npoint = "reader"\ncommits = ["{fix[:8]}"]\n'
                         'reason = "landed"\n')
        self.commit(root, "chore: an acknowledgement on main")
        subprocess.run(["git", "checkout", "-q", "split"], cwd=root, check=True)
        subprocess.run(["git", "merge", "-q", "--no-edit", "main"], cwd=root, check=True)
        moves.write_text(moves.read_text(encoding="utf-8").replace(
            f'commits = ["{fix[:8]}"]', f'commits = ["{fix}", "{fix[:10]}"]'), encoding="utf-8")
        self.commit(root, "chore: respell it")
        self.assert_lost(root, coverage, moves, fix)

    def test_an_unknown_commit_beside_a_valid_one_is_refused(self):
        # Fable's N10: each commit a row names must resolve and lose the point.
        root, _, coverage, moves, fix = self.split_repository()
        with moves.open("a", encoding="utf-8") as handle:
            handle.write(f'\n[[acknowledged_point_loss]]\npoint = "reader"\n'
                         f'commits = ["{fix[:8]}", "0000000f"]\nreason = "one real, one not"\n')
        self.commit(root, "chore: acknowledge with a stray commit")
        catalog = load_catalog(root / "points.toml")
        errors = audit_history(root, catalog, coverage, moves_path=moves, merge_target="main").errors
        self.assertIn("validation/moves.toml acknowledges losing reader for 0000000f, which names "
                      "0 audited commits", errors)
        self.assertEqual(self.losses(root, coverage, moves), [])

    def test_a_landed_acknowledgement_of_an_unaudited_commit_stays_quiet(self):
        # Fable's B4: the row lands with its pull request; once its commit is no
        # longer audited, its prefix names nothing, and the next pull request
        # must not be judged on it.
        root, _, coverage, moves, _ = self.split_repository()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        (root / OLD_READER).write_text("pub fn read() -> u8 { 3 }\n", encoding="utf-8")
        mapped = self.commit(root, "chore(reader): tune the reader")
        self.write_coverage(coverage, f"{mapped[:8]}-reader.toml", f"""
            commits = ["{mapped[:8]}"]
            points = ["reader"]
            checks = ["baseline"]
            reason = "a chore that changed behaviour"
            """)
        self.commit(root, "chore: map the tuning")
        subprocess.run(["git", "checkout", "-q", "split"], cwd=root, check=True)
        subprocess.run(["git", "merge", "-q", "--no-edit", "main", "-X", "ours"], cwd=root, check=True)
        (coverage / f"{mapped[:8]}-reader.toml").unlink()
        with moves.open("a", encoding="utf-8") as handle:
            handle.write(f'\n[[moves]]\nfrom = "{OLD_READER}"\nto = "{NEW_READER}"\n'
                         f'\n[[acknowledged_point_loss]]\npoint = "reader"\ncommits = ["{mapped[:8]}"]\n'
                         'reason = "the tuning is no longer audited"\n')
        self.commit(root, "chore: drop the tuning's mapping, acknowledged")
        catalog = load_catalog(root / "points.toml")

        def errors():
            coverage.mkdir(exist_ok=True)  # git drops the folder once its last fragment goes
            return audit_history(root, catalog, coverage, moves_path=moves, merge_target="main").errors

        self.assertEqual(errors(), ())  # its own pull request
        subprocess.run(["git", "checkout", "-q", "main"], cwd=root, check=True)
        subprocess.run(["git", "merge", "-q", "--ff-only", "split"], cwd=root, check=True)
        self.assertEqual(errors(), ())  # main itself, after it lands
        subprocess.run(["git", "checkout", "-q", "-b", "next"], cwd=root, check=True)
        (root / "src/feature.txt").write_text("unrelated\n", encoding="utf-8")
        self.commit(root, "feat: an unrelated change")
        self.assertEqual(errors(), ())  # the next, unrelated pull request

    def test_a_shallow_repository_fails_the_guard_closed(self):
        # Fable's N12: a cut graph would mark contained commits as behind.
        from validation import history

        root, catalog, coverage, moves, _ = self.split_repository()
        real = history._git

        def shallow(where, *args, **kwargs):
            if args == ("rev-parse", "--is-shallow-repository"):
                return "true\n"
            return real(where, *args, **kwargs)

        with mock.patch.object(history, "_git", side_effect=shallow):
            report = audit_history(root, catalog, coverage, moves_path=moves, merge_target="main")
        self.assertTrue(any(error.startswith("the point-loss guard could not run: the repository is shallow")
                            for error in report.errors), report.errors)

    def test_malformed_acknowledgements_are_refused(self):
        from validation.history import load_moves

        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "moves.toml"
            head = 'version = 1\nwatch = ["crates/**"]\n'
            for body, message in (
                ('[[acknowledged_point_loss]]\npoint = "reader"\n', "must contain point, reason"),
                ('[[acknowledged_point_loss]]\npoint = "reader"\nreason = ""\n', "reason must be"),
                ('[[acknowledged_point_loss]]\npoint = "reader"\nreason = "x"\ncommits = ["xyz"]\n',
                 "SHA prefixes"),
            ):
                path.write_text(head + body, encoding="utf-8")
                with self.assertRaisesRegex(HistoryError, message):
                    load_moves(path)


if __name__ == "__main__":
    unittest.main()
