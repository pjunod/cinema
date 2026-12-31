"""`scripts/fold`: fragment folders fold into the pages every pull request used to edit."""

from __future__ import annotations

import importlib.machinery
import importlib.util
import shutil
import sys
from pathlib import Path
import subprocess
import tempfile
import unittest
import unittest.mock

ROOT = Path(__file__).resolve().parents[2]


def _load(name: str, path: str):
    loader = importlib.machinery.SourceFileLoader(name, str(ROOT / path))
    spec = importlib.util.spec_from_loader(name, loader)
    module = importlib.util.module_from_spec(spec)
    # Registered before it runs: a dataclass in it looks its module up
    # in sys.modules (Python 3.12 fails on an unregistered one).
    sys.modules[spec.name] = module
    loader.exec_module(module)
    return module


FOLD = _load("fold_script", "scripts/fold")


class StatusFoldCase(unittest.TestCase):
    def tree(self, entries: dict[str, str]) -> Path:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        (root / "docs/status").mkdir(parents=True)
        for name, text in entries.items():
            (root / "docs/status" / name).write_text(text, encoding="utf-8")
        return root

    def test_an_entry_left_in_the_retired_folder_is_refused_not_lost(self):
        root = self.tree({"2026-11-01-new.md": "- **2026-11-01 · New:** x.\n"})
        (root / "status.d").mkdir()
        (root / "status.d/2026-11-02-stray.md").write_text("- **2026-11-02 · Stray:** y.\n", encoding="utf-8")
        with self.assertRaisesRegex(FOLD.FoldError, r"status\.d/ moved to docs/status/.*2026-11-02-stray\.md"):
            FOLD.status_entries(root)

    def test_the_page_beside_the_entries_is_not_an_entry(self):
        root = self.tree({"2026-11-01-new.md": "- **2026-11-01 · New:** x.\n",
                          "STATUS.md": "# generated\n", "README.md": "# how\n"})
        self.assertEqual([entry.path.name for entry in FOLD.status_entries(root)], ["2026-11-01-new.md"])

    def test_entries_render_newest_first_bullets_before_sections(self):
        root = self.tree({
            "2026-11-01-old.md": "- **2026-11-01 · Old:** done.\n",
            "2026-11-20-new.md": "- **2026-11-20 · New:** going.\n",
            "2026-11-10-note.md": "## 2026-11-10 · A longer note\n\nParagraph.\n",
            "INDEX.md": "## Older efforts — where each one now lives\n",
            "README.md": "# not an entry\n",
        })
        page = FOLD.render_status(root)
        self.assertIn("**Updated:** 2026-11-20", page)
        self.assertLess(page.index("New:"), page.index("Old:"))
        self.assertLess(page.index("Old:"), page.index("## 2026-11-10"))
        self.assertGreater(page.index("[INDEX.md](INDEX.md)"), page.index("Paragraph."))
        self.assertNotIn("where each one now lives", page)
        self.assertNotIn("not an entry", page)

    def test_a_badly_named_or_shaped_entry_is_refused(self):
        for entries in ({"notes.md": "- x\n"}, {"2026-11-01-x.md": "plain text\n"}):
            with self.subTest(entries=entries), self.assertRaises(FOLD.FoldError):
                FOLD.status_entries(self.tree(entries))

    def test_two_branches_adding_entries_merge_without_conflict(self):
        """The property the folder exists for: concurrent entries never collide."""

        root = self.tree({"2026-11-01-base.md": "- **2026-11-01 · Base:** x.\n"})

        def git(*args: str) -> subprocess.CompletedProcess[str]:
            return subprocess.run(["git", *args], cwd=root, capture_output=True, text=True)

        for args in (("init", "-q", "-b", "main"), ("config", "user.name", "Fold Test"),
                     ("config", "user.email", "fold@example.invalid"), ("add", "-A"),
                     ("commit", "-qm", "base")):
            git(*args)
        for branch, day in (("a", "02"), ("b", "03")):
            git("checkout", "-q", "-b", branch, "main")
            (root / f"{FOLD.STATUS_DIR}/2026-11-{day}-{branch}.md").write_text(
                f"- **2026-11-{day} · {branch}:** y.\n", encoding="utf-8")
            git("add", "-A")
            git("commit", "-qm", branch)
        git("checkout", "-q", "main")
        self.assertEqual(git("merge", "-q", "--no-ff", "-m", "a", "a").returncode, 0)
        merged = git("merge", "-q", "--no-ff", "-m", "b", "b")
        self.assertEqual(merged.returncode, 0, merged.stdout + merged.stderr)
        self.assertEqual(len(FOLD.status_entries(root)), 3)


class PaperworkFoldCase(unittest.TestCase):
    PAPERWORK = _load("paperwork_script", "scripts/paperwork")

    def head(self) -> str:
        return subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, check=True,
                              capture_output=True, text=True).stdout.strip()

    def test_a_pull_request_may_not_edit_status_md_or_add_ledger_rows(self):
        base = self.head()
        if subprocess.run(["git", "cat-file", "-e", f"{base}:scripts/fold"], cwd=ROOT).returncode:
            self.skipTest("HEAD predates scripts/fold; the cutover pull request writes STATUS.md")
        row = '[[fixes]]\nid = "x"\n'
        texts = {
            "docs/status/STATUS.md": ("old page\n", "hand-edited page\n"),
            "tests/client-fixes.toml": ("version = 1\n" + row, "version = 1\n" + row + row),
            "Cargo.toml": ("", ""),
        }
        original = self.PAPERWORK._at

        def at(revision, path):
            if path in texts:
                return texts[path][0 if revision is not None else 1]
            return original(revision, path)

        self.PAPERWORK._at = at
        self.addCleanup(setattr, self.PAPERWORK, "_at", original)
        refused = self.PAPERWORK.check_folded_pages(
            base, ["docs/status/STATUS.md", "tests/client-fixes.toml"], "fix: something")
        self.assertFalse(refused.ok)
        self.assertIn("generated from docs/status/", refused.detail)
        self.assertIn("gained 1 [[fixes]] row", refused.detail)
        # A fold's title and paths are not enough: it must be exactly the fold of its base.
        hand_fold = self.PAPERWORK.check_folded_pages(
            base, ["docs/status/STATUS.md", "tests/client-fixes.toml"], "chore(fold): fold fragment folders")
        self.assertFalse(hand_fold.ok)
        self.assertIn("the fold of", hand_fold.detail)
        # The title alone does not exempt a pull request that also changes code.
        self.assertFalse(self.PAPERWORK.check_folded_pages(
            base, ["docs/status/STATUS.md", "crates/plurxd/src/main.rs"], "chore(fold): sneaky").ok)
        # Editing an existing ledger row (a re-anchor) is allowed.
        texts["tests/client-fixes.toml"] = ("version = 1\n" + row, "version = 1\n" + row.replace("x", "y"))
        self.assertTrue(self.PAPERWORK.check_folded_pages(base, ["tests/client-fixes.toml"], "fix: x").ok)

    def test_a_page_new_at_its_path_passes_only_as_the_fold_of_its_folder(self):
        """The root layout cleanup moved STATUS.md; the moved page is not a hand edit."""
        # Its own repository: this checkout's page lags its folder between folds.
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        repo = Path(temporary.name)

        def git(*arguments):
            subprocess.run(["git", *arguments], cwd=repo, check=True, capture_output=True)

        for folder in ("docs/status", "scripts", "tests"):
            (repo / folder).mkdir(parents=True)
        shutil.copy(ROOT / "scripts/fold", repo / "scripts/fold")
        (repo / FOLD.STATUS_DIR / "2026-11-01-new.md").write_text(
            "- **2026-11-01 · New:** x.\n", encoding="utf-8")
        (repo / FOLD.CLIENT_FIXES).write_text("version = 1\n", encoding="utf-8")
        git("init", "-q", "-b", "main")
        git("add", ".")
        git("-c", "user.name=Fold base test", "-c", "user.email=fold@example.invalid",
            "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", "commit", "-qm", "no page yet")
        self.addCleanup(setattr, self.PAPERWORK, "ROOT", self.PAPERWORK.ROOT)
        self.PAPERWORK.ROOT = repo
        page = repo / FOLD.STATUS_PAGE
        page.write_text(FOLD.render_status(repo), encoding="utf-8")
        moved = self.PAPERWORK.check_folded_pages("HEAD", [FOLD.STATUS_PAGE], "chore(layout): move")
        self.assertTrue(moved.ok, moved.detail)
        page.write_text(FOLD.render_status(repo) + "\nBy hand.\n", encoding="utf-8")
        edited = self.PAPERWORK.check_folded_pages("HEAD", [FOLD.STATUS_PAGE], "chore(layout): move")
        self.assertFalse(edited.ok)
        self.assertIn("is not the fold of", edited.detail)

    def test_a_hand_added_row_is_refused_though_main_folded_more_meanwhile(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        repo = Path(temporary.name)

        def git(*arguments):
            return subprocess.run(["git", *arguments], cwd=repo, check=True,
                                  capture_output=True, text=True).stdout.strip()

        def ledger(message, rows):
            page = repo / "tests/client-fixes.toml"
            page.parent.mkdir(exist_ok=True)
            page.write_text("version = 1\n" + "".join(f'[[fixes]]\nsha = "{row}"\n' for row in rows))
            git("add", ".")
            git("commit", "-qm", message)

        git("init", "-q", "-b", "main")
        git("config", "user.name", "Fold base test")
        git("config", "user.email", "fold@example.invalid")
        git("config", "commit.gpgsign", "false")
        git("config", "core.hooksPath", "/dev/null")
        (repo / "scripts").mkdir()
        shutil.copy(ROOT / "scripts/fold", repo / "scripts/fold")
        ledger("shared", ["a"])
        git("branch", "pr")
        ledger("main folds two rows", ["b", "c", "a"])
        tip = git("rev-parse", "HEAD")
        git("switch", "-q", "pr")
        ledger("a row by hand", ["a", "d"])
        self.addCleanup(setattr, self.PAPERWORK, "ROOT", self.PAPERWORK.ROOT)
        self.PAPERWORK.ROOT = repo
        refused = self.PAPERWORK.check_folded_pages(tip, ["tests/client-fixes.toml"], "fix: x")
        self.assertFalse(refused.ok)
        self.assertIn("gained 1 [[fixes]] row", refused.detail)

        # A criss-cross: the branch merged main's fold and main merged the
        # branch's first commit. Main's rows are not the branch's by hand.
        git("reset", "-q", "--hard", "main~1")
        (repo / "first.txt").write_text("branch work")
        git("add", ".")
        # The later date makes this the base a plain `git merge-base` picks.
        with unittest.mock.patch.dict("os.environ", {"GIT_COMMITTER_DATE": "2099-01-01T00:00:00Z"}):
            git("commit", "-qm", "branch work")
        first = git("rev-parse", "HEAD")
        git("merge", "-q", "--no-edit", tip)
        git("switch", "-q", "main")
        git("merge", "-q", "--no-edit", first)
        git("switch", "-q", "pr")
        self.assertEqual(len(git("merge-base", "--all", "main", "HEAD").split()), 2)
        crossed = self.PAPERWORK.check_folded_pages("main", ["tests/client-fixes.toml"], "fix: x")
        self.assertTrue(crossed.ok, crossed.detail)

    def synced_effort(self):
        """A task branch that merged main's fold into an effort that forked before it.

        Returns (repo, git); the checkout is the task branch, `effort` its base.
        """
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        repo = Path(temporary.name)

        def git(*arguments):
            return subprocess.run(["git", *arguments], cwd=repo, check=True,
                                  capture_output=True, text=True).stdout.strip()

        git("init", "-q", "-b", "main")
        git("config", "user.name", "Fold sync test")
        git("config", "user.email", "fold@example.invalid")
        git("config", "commit.gpgsign", "false")
        git("config", "core.hooksPath", "/dev/null")
        for folder in (FOLD.STATUS_DIR, FOLD.CLIENT_FIXES_DIR, "scripts"):
            (repo / folder).mkdir(parents=True)
        shutil.copy(ROOT / "scripts/fold", repo / "scripts/fold")
        (repo / FOLD.CLIENT_FIXES).write_text('version = 1\n[[fixes]]\nid = "a"\n', encoding="utf-8")
        (repo / FOLD.STATUS_PAGE).write_text(FOLD.render_status(repo), encoding="utf-8")
        git("add", ".")
        git("commit", "-qm", "shared")
        git("switch", "-qc", "effort")
        (repo / "effort.txt").write_text("effort work", encoding="utf-8")
        git("add", ".")
        git("commit", "-qm", "effort work")
        git("switch", "-q", "main")
        (repo / FOLD.STATUS_DIR / "2026-12-01-new.md").write_text(
            "- **2026-12-01 · New:** x.\n", encoding="utf-8")
        (repo / FOLD.CLIENT_FIXES_DIR / "b.toml").write_text('[[fixes]]\nid = "b"\n', encoding="utf-8")
        pages, removed = FOLD.changes(repo, everything=True)
        for page, text in pages.items():
            (repo / page).write_text(text, encoding="utf-8")
        for path in removed:
            (repo / path).unlink()
        git("add", "-A")
        git("commit", "-qm", "main folds")
        git("update-ref", "refs/remotes/origin/main", "main")
        git("switch", "-qc", "sync", "effort")
        git("merge", "-q", "--no-edit", "main")
        self.addCleanup(setattr, self.PAPERWORK, "ROOT", self.PAPERWORK.ROOT)
        self.PAPERWORK.ROOT = repo
        return repo, git

    def judge(self, base="effort"):
        return self.PAPERWORK.check_folded_pages(base, self.PAPERWORK.changed_paths(base), "chore: x")

    def test_a_sync_of_main_into_an_effort_may_carry_mains_folds(self):
        self.synced_effort()
        self.assertLessEqual({FOLD.STATUS_PAGE, FOLD.CLIENT_FIXES},
                             set(self.PAPERWORK.changed_paths("effort")))
        synced = self.judge()
        self.assertTrue(synced.ok, synced.detail)

    def test_a_sync_may_carry_a_page_the_effort_never_had(self):
        repo, git = self.synced_effort()
        git("switch", "-q", "effort")
        git("rm", "-q", FOLD.STATUS_PAGE)
        git("commit", "-qm", "predates the page")
        # Main's page lags its folder between folds, so it is not the fold here.
        git("switch", "-q", "main")
        (repo / FOLD.STATUS_DIR / "2026-12-02-later.md").write_text(
            "- **2026-12-02 · Later:** x.\n", encoding="utf-8")
        git("add", ".")
        git("commit", "-qm", "an entry not folded yet")
        git("update-ref", "refs/remotes/origin/main", "main")
        git("switch", "-qC", "sync", "effort")
        git("merge", "-q", "--no-commit", "-s", "ours", "main")
        git("checkout", "main", "--", "docs", "tests")
        git("commit", "-qm", "sync")
        synced = self.judge()
        self.assertTrue(synced.ok, synced.detail)

    def test_a_hand_edit_on_top_of_a_sync_is_refused(self):
        repo, git = self.synced_effort()
        ledger, page = repo / FOLD.CLIENT_FIXES, repo / FOLD.STATUS_PAGE
        merged = ledger.read_text(encoding="utf-8")
        ledger.write_text(merged + '[[fixes]]\nid = "hand"\n', encoding="utf-8")
        page.write_text(page.read_text(encoding="utf-8") + "\nBy hand.\n", encoding="utf-8")
        for state in ("uncommitted", "committed", "amended into the merge"):
            with self.subTest(state):
                if state == "committed":
                    git("commit", "-qam", "by hand")
                elif state != "uncommitted":
                    git("reset", "-q", "--soft", "HEAD~1")
                    git("commit", "-q", "--amend", "--no-edit")
                refused = self.judge()
                self.assertFalse(refused.ok)
                self.assertIn("gained 2 [[fixes]] rows", refused.detail)
                self.assertIn("generated from docs/status/", refused.detail)
        # A hand row in place of one main folded leaves main's row count, not main's page.
        ledger.write_text(merged.replace('"b"', '"hand"'), encoding="utf-8")
        self.assertIn("gained 1 [[fixes]] row", self.judge().detail)
        # So does a sync that dropped main's fold and kept a hand row instead.
        git("reset", "-q", "--hard", "effort")
        git("merge", "-q", "--no-edit", "-s", "ours", "main")
        ledger.write_text('version = 1\n[[fixes]]\nid = "hand"\n[[fixes]]\nid = "a"\n', encoding="utf-8")
        self.assertIn("gained 1 [[fixes]] row", self.judge().detail)

    def test_a_sync_may_carry_mains_rows_beside_one_the_effort_re_anchored(self):
        repo, git = self.synced_effort()
        ledger = repo / FOLD.CLIENT_FIXES
        ledger.write_text(ledger.read_text(encoding="utf-8").replace(
            'id = "a"', 'id = "a"\nsource_anchor = "moved"'), encoding="utf-8")
        git("commit", "-qam", "re-anchored")
        synced = self.judge()
        self.assertTrue(synced.ok, synced.detail)
        ledger.write_text(ledger.read_text(encoding="utf-8") + '[[fixes]]\nid = "b"\n', encoding="utf-8")
        self.assertFalse(self.judge().ok, "a row written twice")

    def test_an_odd_ledger_is_judged_not_a_crash(self):
        twice = '[[fixes]]\nid = "a"\n' * 2
        self.assertTrue(FOLD.client_fixes_merged(twice, twice, []))
        for odd in ("", "not toml", '[[fixes]]\nid = ["b"]\n', "fixes = [1]\n", '[fixes]\nid = "b"\n', twice):
            with self.subTest(odd):
                self.assertFalse(FOLD.client_fixes_merged(odd, '[[fixes]]\nid = "a"\n', []))

    def test_a_page_only_a_topic_branch_of_main_held_is_not_mains(self):
        repo, git = self.synced_effort()
        git("switch", "-qc", "topic", "main")
        for path, text in ((FOLD.CLIENT_FIXES, '[[fixes]]\nid = "hand"\n'), (FOLD.STATUS_PAGE, "\nBy hand.\n")):
            (repo / path).write_text((repo / path).read_text(encoding="utf-8") + text, encoding="utf-8")
        git("commit", "-qam", "by hand")
        held = git("rev-parse", "HEAD")
        git("revert", "--no-edit", "HEAD")
        git("switch", "-q", "main")
        git("merge", "-q", "--no-ff", "--no-edit", "topic")
        git("update-ref", "refs/remotes/origin/main", "main")
        git("switch", "-q", "sync")
        git("merge", "-q", "--no-edit", held)
        self.assertEqual(git("merge-base", "origin/main", "HEAD"), held)
        refused = self.judge()
        self.assertIn("gained 2 [[fixes]] rows", refused.detail)
        self.assertIn("generated from docs/status/", refused.detail)

    def test_a_release_merged_from_main_does_not_excuse_a_hand_edit(self):
        repo, git = self.synced_effort()
        cargo = repo / "Cargo.toml"
        for branch, version in (("effort", "0.8.0"), ("main", "0.9.0")):
            git("switch", "-q", branch)
            cargo.write_text(f'[workspace.package]\nversion = "{version}"\n', encoding="utf-8")
            git("add", ".")
            git("commit", "-qm", version)
        git("update-ref", "refs/remotes/origin/main", "main")
        git("switch", "-qC", "sync", "effort")
        git("merge", "-q", "--no-commit", "-s", "ours", "main")
        git("checkout", "main", "--", ".")
        git("commit", "-qm", "sync")
        self.assertTrue(self.judge().ok)
        page = repo / FOLD.STATUS_PAGE
        page.write_text(page.read_text(encoding="utf-8") + "\nBy hand.\n", encoding="utf-8")
        self.assertFalse(self.judge().ok)
        # The branch's own release still may write the pages.
        cargo.write_text('[workspace.package]\nversion = "0.10.0"\n', encoding="utf-8")
        self.assertTrue(self.judge().ok)

    def test_mains_newer_page_copied_without_merging_main_is_refused(self):
        repo, git = self.synced_effort()
        git("reset", "-q", "--hard", "effort")
        git("checkout", "main", "--", FOLD.CLIENT_FIXES, FOLD.STATUS_PAGE)
        git("commit", "-qm", "copied")
        self.assertFalse(self.judge().ok)

    def test_a_sync_without_the_main_ref_fails_closed_and_says_why(self):
        repo, git = self.synced_effort()
        git("update-ref", "-d", "refs/remotes/origin/main")
        # Neither the local branch nor a look-alike stands in for the remote's main.
        git("branch", "origin/main", "main")
        refused = self.judge()
        self.assertFalse(refused.ok)
        self.assertIn("git fetch origin main", refused.detail)

    def test_the_effort_paperwork_job_fetches_main(self):
        workflow = (ROOT / ".forgejo/workflows/paperwork.yml").read_text(encoding="utf-8")
        before = workflow.split("python3 scripts/paperwork --base", 1)[0]
        self.assertIn('"+refs/heads/main:refs/remotes/origin/main"', before)

    def test_only_a_raised_workspace_version_in_the_own_diff_is_a_release_cut(self):
        base = self.head()
        cargo = '[workspace.package]\nversion = "{}"\n'
        original = self.PAPERWORK._at
        versions = {"before": "0.8.0", "after": "0.8.0"}

        def at(revision, path):
            if path == "Cargo.toml":
                return cargo.format(versions["after" if revision is None else "before"])
            return original(revision, path)

        self.PAPERWORK._at = at
        self.addCleanup(setattr, self.PAPERWORK, "_at", original)
        self.assertFalse(self.PAPERWORK._is_release_cut(base, ["Cargo.toml"]))
        versions["after"] = "0.9.0"
        self.assertTrue(self.PAPERWORK._is_release_cut(base, ["Cargo.toml"]))
        self.assertFalse(self.PAPERWORK._is_release_cut(base, ["CHANGELOG.md"]))
        versions["after"] = "0.7.9"
        self.assertFalse(self.PAPERWORK._is_release_cut(base, ["Cargo.toml"]))


class ClientFixesFoldCase(unittest.TestCase):
    def test_rows_move_into_the_ledger_past_the_bound_or_at_a_release(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        (root / "tests/client-fixes.d").mkdir(parents=True)
        (root / "tests/client-fixes.toml").write_text(
            'version = 1\nenforce_after = "abcdef1"\n\n[[fixes]]\nid = "old"\n', encoding="utf-8")
        (root / "tests/client-fixes.d/a.toml").write_text('[[fixes]]\nid = "new"\n', encoding="utf-8")
        text, absorbed = FOLD.render_client_fixes(root, everything=False)
        self.assertEqual(absorbed, [])
        text, absorbed = FOLD.render_client_fixes(root, everything=True)
        self.assertEqual(absorbed, ["tests/client-fixes.d/a.toml"])
        self.assertLess(text.index('id = "new"'), text.index('id = "old"'))
        self.assertTrue(text.startswith('version = 1\nenforce_after = "abcdef1"\n'))
        for index in range(FOLD.CLIENT_FIXES_BOUND):
            (root / f"tests/client-fixes.d/b{index:02}.toml").write_text(
                f'[[fixes]]\nid = "b{index}"\n', encoding="utf-8")
        _, absorbed = FOLD.render_client_fixes(root, everything=False)
        self.assertEqual(len(absorbed), FOLD.CLIENT_FIXES_BOUND + 1)

class FoldTree(unittest.TestCase):
    """A committed tree with one status entry and a client-fix folder past its bound."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = root = Path(temporary.name)
        (root / "docs/status").mkdir(parents=True)
        (root / f"{FOLD.STATUS_DIR}/2026-11-01-base.md").write_text("- **2026-11-01 · Base:** x.\n", encoding="utf-8")
        (root / "tests/client-fixes.d").mkdir(parents=True)
        (root / "tests/client-fixes.toml").write_text(
            'version = 1\nenforce_after = "0"\n\n[[fixes]]\nid = "old"\nsource = "a"\n', encoding="utf-8")
        for number in range(FOLD.CLIENT_FIXES_BOUND + 1):
            (root / f"tests/client-fixes.d/row-{number:02}.toml").write_text(
                f'# row {number}\n[[fixes]]\nid = "row-{number:02}"\nsource = "s{number}"\n', encoding="utf-8")
        (root / "docs/status/STATUS.md").write_text(FOLD.render_status(root), encoding="utf-8")
        for args in (("init", "-q", "-b", "main"), ("config", "user.name", "Fold Test"),
                     ("config", "user.email", "fold@example.invalid"), ("add", "-A"),
                     ("commit", "-qm", "base")):
            subprocess.run(["git", *args], cwd=root, check=True, capture_output=True)

    def fold(self) -> list[str]:
        pages, removed = FOLD.changes(self.root)
        for page, text in pages.items():
            (self.root / page).write_text(text, encoding="utf-8")
        for path in removed:
            (self.root / path).unlink()
        return [*pages, *removed]


class VerifyFoldCase(FoldTree):
    """`verify`: the one check a fold lands on -- exactly a fold of its base, nothing lost."""

    def test_a_real_fold_verifies(self):
        paths = self.fold()
        self.assertIn("tests/client-fixes.toml", paths)
        self.assertEqual(FOLD.verify(self.root, "HEAD", paths), [])

    def test_a_fold_that_drops_or_alters_a_row_is_refused(self):
        paths = self.fold()
        ledger = self.root / "tests/client-fixes.toml"
        ledger.write_text(ledger.read_text(encoding="utf-8").replace('source = "s3"', 'source = "s33"'),
                          encoding="utf-8")
        problems = FOLD.verify(self.root, "HEAD", paths)
        self.assertEqual(problems, ["tests/client-fixes.toml is not the fold of HEAD's folder"])

    def test_an_incomplete_fold_is_refused(self):
        (self.root / "tests/client-fixes.d/row-00.toml").unlink()
        problems = FOLD.verify(self.root, "HEAD", ["tests/client-fixes.d/row-00.toml"])
        self.assertIn("tests/client-fixes.toml: the fold of HEAD changes it, but this does not", problems)

    def test_removing_a_status_entry_or_touching_another_file_is_refused(self):
        paths = self.fold()
        (self.root / f"{FOLD.STATUS_DIR}/2026-11-01-base.md").unlink()
        (self.root / "docs/status/STATUS.md").write_text(FOLD.render_status(self.root), encoding="utf-8")
        (self.root / "README.md").write_text("x\n", encoding="utf-8")
        problems = FOLD.verify(self.root, "HEAD", [*paths, f"{FOLD.STATUS_DIR}/2026-11-01-base.md", "README.md"])
        self.assertTrue(any(problem.startswith(f"{FOLD.STATUS_DIR}/2026-11-01-base.md") for problem in problems))
        self.assertTrue(any(problem.startswith("README.md") for problem in problems))

    def test_a_fold_that_adds_an_entry_of_its_own_is_refused(self):
        paths = self.fold()
        (self.root / f"{FOLD.STATUS_DIR}/2026-11-02-new.md").write_text("- **2026-11-02 · New:** y.\n", encoding="utf-8")
        (self.root / "docs/status/STATUS.md").write_text(FOLD.render_status(self.root), encoding="utf-8")
        problems = FOLD.verify(self.root, "HEAD", [*paths, f"{FOLD.STATUS_DIR}/2026-11-02-new.md"])
        self.assertIn(f"{FOLD.STATUS_DIR}/2026-11-02-new.md: changed, but the fold of HEAD does not change it", problems)

    def test_a_release_style_fold_of_everything_verifies(self):
        for path in sorted((self.root / "tests/client-fixes.d").glob("*.toml"))[1:]:
            path.unlink()
        subprocess.run(["git", "commit", "-qam", "under the bound"], cwd=self.root, check=True)
        self.assertEqual(FOLD.changes(self.root), ({}, []))
        pages, removed = FOLD.changes(self.root, everything=True)
        for page, text in pages.items():
            (self.root / page).write_text(text, encoding="utf-8")
        for path in removed:
            (self.root / path).unlink()
        self.assertEqual(FOLD.verify(self.root, "HEAD", [*pages, *removed]), [])
        # The same result is not the fold of an older base with more fragments.
        self.assertNotEqual(FOLD.verify(self.root, "HEAD~1", [*pages, *removed]), [])

    def test_a_page_with_other_line_endings_is_not_the_fold(self):
        paths = self.fold()
        page = self.root / "docs/status/STATUS.md"
        page.write_bytes(page.read_bytes().replace(b"\n", b"\r\n"))
        problems = FOLD.verify(self.root, "HEAD", sorted({*paths, "docs/status/STATUS.md"}))
        self.assertTrue(any(problem.startswith("docs/status/STATUS.md") for problem in problems), problems)

    def test_a_fragment_with_a_non_ascii_name_folds_and_verifies(self):
        (self.root / "tests/client-fixes.d/row-00.toml").rename(self.root / "tests/client-fixes.d/é.toml")
        subprocess.run(["git", "add", "-A"], cwd=self.root, check=True)
        subprocess.run(["git", "commit", "-qm", "rename"], cwd=self.root, check=True)
        self.assertEqual(FOLD.verify(self.root, "HEAD", self.fold()), [])


class PublishFoldCase(FoldTree):
    """`publish` lands only a verified fold, merged at the head it verified."""

    def publish(self, paths: list[str]) -> tuple[int, list[tuple[str, str, dict | None]]]:
        remote = self.root.parent / f"{self.root.name}-forge" / "noirr" / "plurx.git"
        remote.parent.mkdir(parents=True)
        subprocess.run(["git", "init", "-q", "--bare", str(remote)], check=True)
        self.addCleanup(lambda: subprocess.run(["rm", "-rf", str(remote.parent.parent)], check=True))
        calls = []

        def api(server, token, method, path, payload=None):
            calls.append((method, path, payload))
            if method == "GET":
                raise FOLD.ForgeStatus(404, "no pull request")
            return {"number": 7} if path.endswith("/pulls") else None

        environment = {"FOLD_BOT_TOKEN": "test-token", "GITHUB_REPOSITORY": "noirr/plurx",
                       "GITHUB_SERVER_URL": remote.parent.parent.as_uri()}
        original = FOLD._api
        FOLD._api = api
        try:
            with unittest.mock.patch.dict("os.environ", environment):
                return FOLD.publish(self.root, paths), calls
        finally:
            FOLD._api = original

    def test_a_verified_fold_merges_pinned_to_its_head(self):
        code, calls = self.publish(self.fold())
        self.assertEqual(code, 0)
        head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=self.root, check=True,
                              capture_output=True, text=True).stdout.strip()
        merge = calls[-1]
        self.assertTrue(merge[1].endswith("/pulls/7/merge"))
        self.assertEqual(merge[2]["head_commit_id"], head)
        self.assertNotIn("merge_when_checks_succeed", merge[2])
        self.assertIn("Changelog: none", merge[2]["MergeMessageField"])

    def test_without_the_bot_token_the_fold_fails_closed(self):
        paths = self.fold()
        head = lambda: subprocess.run(["git", "rev-parse", "HEAD"], cwd=self.root, check=True,  # noqa: E731
                                      capture_output=True, text=True).stdout
        before = head()
        environment = {"FOLD_BOT_TOKEN": "", "GITHUB_SERVER_URL": "x", "GITHUB_REPOSITORY": "noirr/plurx"}
        with unittest.mock.patch.dict("os.environ", environment), \
                unittest.mock.patch.object(FOLD, "_api", side_effect=AssertionError("called the forge")):
            self.assertEqual(FOLD.publish(self.root, paths), 2)
        self.assertEqual(head(), before, "nothing is committed without the token")

    def test_a_fold_that_does_not_verify_is_never_pushed(self):
        paths = self.fold()
        ledger = self.root / "tests/client-fixes.toml"
        ledger.write_text(ledger.read_text(encoding="utf-8") + '\n[[fixes]]\nid = "extra"\n', encoding="utf-8")
        code, calls = self.publish(paths)
        self.assertEqual(code, 1)
        self.assertEqual(calls, [])


if __name__ == "__main__":
    unittest.main()
