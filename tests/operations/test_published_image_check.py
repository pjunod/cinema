"""Which published images `make docker-image-up` accepts, against real git history."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[2] / "scripts/published-image-check"
DOCKER = """#!/bin/sh
case "$1 $2" in
  "compose ps") [ -z "${RUNNING+x}" ] || echo container ;;
  "image inspect") echo "$BUILT" ;;
  "inspect container") echo "$RUNNING" ;;
  *) exit 2 ;;
esac
"""


class PublishedImageCheckCase(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name) / "checkout"
        self.stubs = Path(temporary.name) / "bin"
        self.stubs.mkdir()
        (self.root / "deploy").mkdir(parents=True)
        docker = self.stubs / "docker"
        docker.write_text(DOCKER)
        docker.chmod(0o755)
        self.git("init", "-q", "-b", "main")
        self.old = self.commit("crates/plurxd/src/main.rs")
        self.base = self.commit("crates/plurxd/src/main.rs")

    def git(self, *args):
        return subprocess.run(
            ["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
             "-c", "core.hooksPath=/dev/null", *args],
            cwd=self.root, check=True, text=True, capture_output=True).stdout.strip()

    def commit(self, path):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        with target.open("a") as handle:
            handle.write("line\n")
        self.git("add", "-A")
        self.git("commit", "-qm", path)
        return self.git("rev-parse", "HEAD")

    def check(self, built, running=None):
        env = dict(os.environ, PATH=f"{self.stubs}:{os.environ['PATH']}", BUILT=built)
        env.pop("RUNNING", None)
        if running is not None:
            env["RUNNING"] = running
        return subprocess.run([sys.executable, str(SCRIPT), "sha256:1", "registry.example/plurxd:main"],
                              cwd=self.root / "deploy", env=env, text=True, capture_output=True)

    def accepts(self, built, running=None):
        result = self.check(built, running)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def refuses(self, reason, built, running=None):
        result = self.check(built, running)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn(reason, result.stderr)

    def test_the_checked_out_commit_deploys_even_as_a_rollback(self):
        self.accepts(self.base)
        self.git("checkout", "-q", "--detach", self.old)
        self.accepts(self.old, running=self.base)

    def test_a_checkout_ahead_of_the_newest_build_deploys_that_build(self):
        # The case that failed on every node: pull, then deploy before CI has
        # built the newest merge.
        self.commit("crates/plurxd/src/main.rs")
        self.commit("deploy/README.md")
        self.commit("deploy/notes/more.md")
        for running in (self.old, self.base):
            with self.subTest(running=running):
                self.assertIn("3 merge(s) ahead", self.accepts(self.base, running))

    def test_an_older_image_never_replaces_a_newer_container(self):
        head = self.commit("crates/plurxd/src/main.rs")
        self.refuses("nothing newer is published yet", self.base, running=head)
        self.refuses("cannot tell which commit", self.base, running="")
        self.refuses("nothing newer is published yet", self.base, running="f" * 40)
        # After `docker compose down` nothing shows what the database last ran.
        self.refuses("no plurxd container", self.base)
        self.accepts(head)

    def test_a_changed_deploy_input_waits_for_its_own_build(self):
        for path in ("crates/plurx-core/src/config.rs",
                     "crates/plurx-core/src/cluster/migration.rs",
                     "crates/plurx-core/src/cluster/timing.rs",
                     "deploy/docker-compose.yml"):
            with self.subTest(path=path):
                before = self.git("rev-parse", "HEAD")
                after = self.commit(path)
                self.refuses("older than a change", before, running=before)
                self.accepts(after)

    def test_the_inputs_are_the_files_the_budget_check_reads(self):
        budget = (SCRIPT.parent / "validate-docker-startup-budget").read_text()
        body = budget.split("def load_source_limits", 1)[1].split("return SourceLimits(", 1)[0]
        read = {part.split('"', 1)[0] for part in body.split('root / "')[1:]}
        check = SCRIPT.read_text()
        self.assertEqual(len(read), 3)
        for path in read:
            self.assertIn(f'":/{path}"', check)

    def test_foreign_unlabelled_and_dirty_are_refused(self):
        self.refuses("not in the history", "f" * 40)
        self.refuses("no org.opencontainers.image.revision label", "")
        self.refuses("no org.opencontainers.image.revision label", "<no value>")
        (self.root / "untracked").write_text("ignored")
        self.accepts(self.base)
        (self.root / "crates/plurxd/src/main.rs").write_text("changed")
        self.refuses("tracked changes", self.base)


if __name__ == "__main__":
    unittest.main()
