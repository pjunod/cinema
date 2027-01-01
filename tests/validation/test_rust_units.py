"""The PR-time Rust unit stage: content keys, selection, receipts and shards.

Every selection case builds a real git history and computes keys from its
objects, the same way CI does; nothing here mocks a key or a boolean.
"""

from __future__ import annotations

from contextlib import chdir, redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from types import SimpleNamespace
import textwrap
import unittest
from unittest import mock
from xml.sax.saxutils import escape
import zipfile

from validation import rust_units as ru


ROOT = Path(__file__).resolve().parents[2]

def workflow_gate(**outputs):
    """Exercise the actual checked-in gate shell, not a copied predicate."""
    workflow = (ROOT / ".forgejo/workflows/rust-units.yml").read_text()
    gate = workflow.split("\n  gate:\n", 1)[1]
    run = gate.split("        run: |\n", 1)[1]
    script_lines = []
    for line in run.splitlines():
        if line.strip() and not line.startswith("          "):
            break
        script_lines.append(line)
    script = textwrap.dedent("\n".join(script_lines))
    values = dict(SELECT="success", BUILD="true", ARCHIVE="success", SHARDS="[1, 2]",
                  SHARD="success", VERDICT="success", COMPLETE="true", FAILURES="false", BASELINE="success")
    values.update(outputs)
    environment = os.environ.copy()
    for name, value in values.items():
        if value is None:
            environment.pop(name, None)
        else:
            environment[name] = value
    return subprocess.run(["bash", "-e", "-o", "pipefail", "-c", script], env=environment,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)


def main_promotion_gate(**outputs):
    """Exercise only the actual main promotion prerequisite shell block."""
    workflow = (ROOT / ".forgejo/workflows/main-fast-lane.yml").read_text()
    gate = workflow.split("\n  promotion_gate:\n", 1)[1]
    run = gate.split("        run: |\n", 1)[1]
    script_lines = []
    for line in run.splitlines():
        if line.strip() and not line.startswith("          "):
            break
        script_lines.append(line)
    values = dict(PAPERWORK_RESULT="success", SCOPE_RESULT="success", STRUCTURE_RESULT="success",
                  PREFLIGHT_RESULT="success",
                  WORKER_CONTROL_RESULT="success", WORKER_CONTROL_REQUIRED="true",
                  RUST_UNITS_REQUIRED="true", RUST_UNITS_RESULT="success",
                  RUST_REQUIRED="false", RUST_REUSE_RESULT="skipped", RUST_REUSED="",
                  RUST_RESULT="skipped", WEB_RESULT="skipped", ANDROID_RESULT="skipped",
                  APPLE_REQUIRED="false", DESKTOP_MACOS_REQUIRED="false", APPLE_RESULT="skipped",
                  APPLE_RECEIPTS_RESULT="skipped", APPLE_ALL_ADOPTED="")
    values.update(outputs)
    environment = os.environ.copy()
    for name, value in values.items():
        if value is None:
            environment.pop(name, None)
        else:
            environment[name] = value
    return subprocess.run(["bash", "-e", "-o", "pipefail", "-c", textwrap.dedent("\n".join(script_lines))],
                          env=environment, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)


CONFIG = """
version = 1
excluded_crates = ["harness"]
harness = ["validation/rust-unit-inputs.toml"]
exempt = ["manual/**", "tests/**", "validation/**", "**/*.md"]
"""


class Repo:
    def __init__(self, directory):
        self.root = Path(directory)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "test@example.invalid")
        self.git("config", "user.name", "test")

    def git(self, *arguments):
        return subprocess.run(["git", "-C", str(self.root), *arguments], check=True,
                              stdout=subprocess.PIPE, text=True).stdout.strip()

    def write(self, path, text):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)

    def commit(self, message="change"):
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", message)
        return self.git("rev-parse", "HEAD")


def crate(name, deps="", dev="", build="", source=""):
    manifest = f'[package]\nname = "{name}"\nversion = "0.1.0"\n'
    if deps:
        manifest += f"\n[dependencies]\n{deps}\n"
    if dev:
        manifest += f"\n[dev-dependencies]\n{dev}\n"
    if build:
        manifest += f"\n[build-dependencies]\n{build}\n"
    return manifest, source or f"pub fn {name.replace('-', '_')}() {{}}\n"


def workspace_repo(directory):
    """core <- app (workspace dep), devonly is core's dev-dependency, leaf reads
    an exempt fixture through a literal, harness is excluded from the lane."""
    repo = Repo(directory)
    repo.write("Cargo.toml", """[workspace]
members = ["crates/core", "crates/app", "crates/leaf", "crates/devonly", "crates/harness"]

[workspace.dependencies]
core = { path = "crates/core" }
""")
    repo.write("Cargo.lock", "# lock v1\n")
    repo.write("validation/rust-unit-inputs.toml", CONFIG)
    repo.write("manual/guide.md", "guide\n")
    repo.write("shared/fixture.json", "{}\n")
    repo.write("tests/data/leaf.json", "[1]\n")
    for name, spec in {
        "core": crate("core", dev='devonly = { path = "../devonly" }'),
        "app": crate("app", deps="core = { workspace = true }"),
        "leaf": crate("leaf", source='pub const DATA: &str = include_str!("../../../tests/data/leaf.json");\n'),
        "devonly": crate("devonly"),
        "harness": crate("harness", deps='core = { path = "../core" }'),
    }.items():
        repo.write(f"crates/{name}/Cargo.toml", spec[0])
        repo.write(f"crates/{name}/src/lib.rs", spec[1])
    return repo


def forwarding_workspace(repo, owner="core", *, dev_table="dev-dependencies", normal="", extra=""):
    """Mirror the split's test-support edit with direct path dependencies."""
    root = (repo.root / "Cargo.toml").read_text()
    if 'resolver = "2"' not in root:
        repo.write("Cargo.toml", root.replace("[workspace]", '[workspace]\nresolver = "2"'))
    repo.write("crates/devonly/Cargo.toml", crate("devonly")[0] + """
[features]
test-support = []
other = []
""")
    manifest = crate(owner)[0] + f"""
[features]
test-support = ["local"]
local = []

[dependencies]
devonly = {{ path = "../devonly"{normal} }}

[{dev_table}]
devonly = {{ path = "../devonly", features = ["test-support"] }}
{extra}
"""
    path = f"crates/{owner}/Cargo.toml"
    repo.write(path, manifest)
    return path, manifest.replace('["local"]', '["local", "devonly/test-support"]')


class SelectionTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.repo = workspace_repo(self.temporary.name)
        self.base = self.repo.commit("base")

    def tearDown(self):
        self.temporary.cleanup()

    def due_after(self, files):
        for path, text in files.items():
            self.repo.write(path, text)
        head = self.repo.commit()
        doc = ru.selection(head, self.base, repository=self.repo.root)
        return sorted(name for name, entry in doc["crates"].items() if entry["due"])

    def test_a_source_change_selects_the_crate_and_every_dependent(self):
        self.assertEqual(self.due_after({"crates/core/src/lib.rs": "pub fn core() { /* new */ }\n"}),
                         ["app", "core"])

    def test_a_dependents_feature_manifest_rekeys_every_workspace_crate(self):
        core = self.repo.root / "crates/core/Cargo.toml"
        self.repo.write("crates/core/Cargo.toml", core.read_text() + "\n[features]\nobserved = []\n")
        self.base = self.repo.commit("declare dependency feature")
        app = (self.repo.root / "crates/app/Cargo.toml").read_text()
        self.assertEqual(
            self.due_after({"crates/app/Cargo.toml": app.replace(
                "core = { workspace = true }", 'core = { workspace = true, features = ["observed"] }'
            )}),
            ["app", "core", "devonly", "leaf"],
        )

    def test_redundant_forwarding_rekeys_owner_and_consumers_but_preserves_unrelated_keys(self):
        path, forwarded = forwarding_workspace(self.repo)
        self.repo.write("crates/app/Cargo.toml", crate(
            "app", deps='core = { path = "../core", features = ["test-support"] }')[0])
        before = self.repo.commit()
        self.repo.write(path, forwarded)
        after = self.repo.commit()
        for head, base in ((after, before), (before, after)):
            doc = ru.selection(head, base, repository=self.repo.root)
            self.assertEqual({name for name, c in doc["crates"].items() if c["due"]}, {"core", "app"})
            previous = ru.Keys(ru.Tree(base, self.repo.root), ru.Config.load(CONFIG))
            self.assertNotEqual(doc["workspace"], previous.workspace_key())

    def test_forwarding_uses_the_declared_features_not_a_fixed_name(self):
        path, forwarded = forwarding_workspace(self.repo)
        def rename(text):
            return (text.replace("test-support =", "integration =")
                    .replace("devonly/test-support", "devonly/other")
                    .replace('features = ["test-support"]', 'features = ["other"]'))
        self.repo.write(path, rename((self.repo.root / path).read_text()))
        self.base = self.repo.commit()
        self.assertEqual(self.due_after({path: rename(forwarded)}), ["app", "core"])

    def test_redundant_forwarding_still_rekeys_literal_manifest_readers(self):
        path, forwarded = forwarding_workspace(self.repo)
        self.repo.write("crates/leaf/src/lib.rs", 'pub const M: &str = include_str!("../../core/Cargo.toml");')
        self.base = self.repo.commit()
        self.assertEqual(self.due_after({path: forwarded}), ["app", "core", "leaf"])

    def test_redundant_forwarding_selects_declared_manifest_readers_only(self):
        path, forwarded = forwarding_workspace(self.repo)
        self.repo.write("validation/rust-unit-inputs.toml", CONFIG + """
[[dynamic]]
crate = "leaf"
file = "crates/leaf/src/lib.rs"
function = "walk"
reads = ["crates/*/Cargo.toml"]
tests = ["walk::reads_manifests"]
reason = "reads member manifests"
""")
        base = self.repo.commit()
        self.repo.write(path, forwarded)
        doc = ru.selection(self.repo.commit(), base, repository=self.repo.root)
        self.assertEqual(doc["crates"]["leaf"]["only"], ["walk::reads_manifests"])
        self.assertIsNone(doc["crates"]["app"]["only"])

    def test_forwarding_a_different_feature_rekeys_every_crate(self):
        path, forwarded = forwarding_workspace(self.repo)
        self.base = self.repo.commit()
        changed = forwarded.replace("devonly/test-support", "devonly/other")
        self.assertEqual(self.due_after({path: changed}), ["app", "core", "devonly", "leaf"])

    def test_forwarding_without_an_unconditional_dev_feature_rekeys_every_crate(self):
        for options in ({"dev_table": 'target."cfg(windows)".dev-dependencies'},
                        {"normal": ", default-features = false"}, {"owner": "harness"},
                        {"extra": "[lib]\ntest = false"}):
            with self.subTest(options=options):
                path, forwarded = forwarding_workspace(self.repo, **options)
                self.base = self.repo.commit()
                self.assertEqual(self.due_after({path: forwarded}), ["app", "core", "devonly", "leaf"])

    def test_an_optional_member_dependency_is_refused_by_its_own_manifest(self):
        path, _ = forwarding_workspace(self.repo, normal=", optional = true")
        with self.assertRaisesRegex(ru.UnitsError, f"^{path}: member dependency devonly must not be optional"):
            ru.workspace(ru.Tree(self.repo.commit(), self.repo.root))

    def test_host_features_are_not_proven_by_a_target_dev_dependency(self):
        path, forwarded = forwarding_workspace(self.repo)
        self.repo.write("crates/app/Cargo.toml", crate(
            "app", build='core = { path = "../core", features = ["test-support"] }')[0])
        self.repo.write("crates/app/build.rs", "fn main() {}")
        self.base = self.repo.commit()
        self.assertEqual(self.due_after({path: forwarded}), ["app", "core", "devonly", "leaf"])

    def test_host_features_include_proc_macro_consumers_with_legacy_crate_type(self):
        path, forwarded = forwarding_workspace(self.repo)
        self.repo.write("crates/app/Cargo.toml", crate(
            "app", deps='core = { path = "../core", features = ["test-support"] }')[0]
            + '\n[lib]\ncrate_type = ["proc-macro"]\n')
        self.base = self.repo.commit()
        self.assertEqual(self.due_after({path: forwarded}), ["app", "core", "devonly", "leaf"])

    def test_an_unrelated_crate_change_selects_only_that_crate(self):
        self.assertEqual(self.due_after({"crates/app/src/lib.rs": "pub fn app() { /* new */ }\n"}), ["app"])

    def test_an_exempt_tree_selects_nothing(self):
        self.assertEqual(self.due_after({"manual/guide.md": "changed\n"}), [])

    def test_the_lock_file_selects_everything(self):
        self.assertEqual(self.due_after({"Cargo.lock": "# lock v2\n"}), ["app", "core", "devonly", "leaf"])

    def test_an_unexempted_shared_fixture_selects_everything(self):
        self.assertEqual(self.due_after({"shared/fixture.json": '{"a": 1}\n'}),
                         ["app", "core", "devonly", "leaf"])

    def test_the_harness_selects_everything(self):
        self.assertEqual(self.due_after({"validation/rust-unit-inputs.toml": CONFIG + "# touched\n"}),
                         ["app", "core", "devonly", "leaf"])

    def test_an_exempt_file_named_by_a_literal_selects_its_reader(self):
        self.assertEqual(self.due_after({"tests/data/leaf.json": "[2]\n"}), ["leaf"])

    def test_a_build_script_selects_the_crate_and_its_dependents(self):
        self.assertEqual(self.due_after({"crates/core/build.rs": "fn main() {}\n"}), ["app", "core"])

    def test_dev_dependencies_do_not_propagate_to_dependents(self):
        # app's tests link core's library, not core's dev-dependencies.
        self.assertEqual(self.due_after({"crates/devonly/src/lib.rs": "pub fn devonly() { /* x */ }\n"}),
                         ["core", "devonly"])

    def test_the_excluded_crate_is_never_selected(self):
        self.assertEqual(self.due_after({"crates/harness/src/lib.rs": "pub fn harness() { /* x */ }\n"}), [])

    def test_the_key_is_identical_for_identical_inputs_across_commits(self):
        first = ru.Keys(ru.Tree(self.base, self.repo.root), ru.Config.load(CONFIG)).key("app")
        self.repo.write("manual/guide.md", "other\n")
        second_commit = self.repo.commit()
        second = ru.Keys(ru.Tree(second_commit, self.repo.root), ru.Config.load(CONFIG)).key("app")
        self.assertEqual(first, second)

    def test_a_new_crate_is_due(self):
        self.repo.write("Cargo.toml", self.repo.root.joinpath("Cargo.toml").read_text().replace(
            '"crates/harness"]', '"crates/harness", "crates/fresh"]'))
        manifest, source = crate("fresh")
        self.assertIn("fresh", self.due_after({"crates/fresh/Cargo.toml": manifest,
                                              "crates/fresh/src/lib.rs": source}))

    def test_a_run_time_workspace_walk_must_be_declared(self):
        walker = ('pub fn walk() -> std::path::PathBuf {\n'
                  '    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))\n'
                  '        .parent()\n        .unwrap()\n        .join("manual")\n}\n')
        self.repo.write("crates/leaf/src/walk.rs", walker)
        head = self.repo.commit()
        keys = ru.Keys(ru.Tree(head, self.repo.root), ru.Config.load(CONFIG))
        self.assertEqual(ru.dynamic_site_drift(keys), ([("leaf", "crates/leaf/src/walk.rs", "walk")], []))
        declared = CONFIG + ('\n[[dynamic]]\ncrate = "leaf"\nfile = "crates/leaf/src/walk.rs"\n'
                             'function = "walk"\nreads = ["manual/**"]\ntests = ["walk::reads_the_manual"]\n'
                             'reason = "walks the manual"\n')
        self.repo.write("validation/rust-unit-inputs.toml", declared)
        self.base = self.repo.commit()
        keys = ru.Keys(ru.Tree(self.base, self.repo.root), ru.Config.load(declared))
        self.assertEqual(ru.dynamic_site_drift(keys), ([], []))
        # Once declared, the read paths are inputs: the manual now re-keys the
        # reader, and since nothing else of it changed only its reading test is due.
        self.assertEqual(self.due_after({"manual/guide.md": "read by leaf\n"}), ["leaf"])
        head = self.repo.git("rev-parse", "HEAD")
        doc = ru.selection(head, self.base, repository=self.repo.root)
        self.assertEqual(doc["crates"]["leaf"]["only"], ["walk::reads_the_manual"])
        # A change to the reader's own sources makes the whole crate due again.
        self.repo.write("crates/leaf/src/lib.rs", "pub const X: u8 = 1;\n")
        doc = ru.selection(self.repo.commit(), self.base, repository=self.repo.root)
        self.assertIsNone(doc["crates"]["leaf"]["only"])


class ReceiptAuthenticationTests(unittest.TestCase):
    """A historical receipt is believed only as far as the forge confirms it."""

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.repo = workspace_repo(self.temporary.name)
        self.commit = self.repo.commit("base")
        self.config = ru.Config.load(CONFIG)
        self.key = ru.Keys(ru.Tree(self.commit, self.repo.root), self.config).key("app")
        self.passes = ["app aa::first", "app aa::second"]

    def tearDown(self):
        self.temporary.cleanup()

    def forge(self, receipt=None, shard_log=None, publisher_log=None, run_commit=None,
              workflow="rust-units.yml", shard_job="shard", event="workflow_dispatch", receipt_listing=None):
        name = ru.receipt_name("app", self.key)
        receipt = receipt or {
            "schema": 1, "producer": "validation.rust_units", "crate": "app", "key": self.key,
            "commit": self.commit, "run": 41, "publisher": ru.JOB_VERDICT,
            "evidence_jobs": [ru.JOB_SHARD.format(index=1)],
            "listing": receipt_listing or {"count": 2, "sha256": "0" * 64},
            "passed": self.passes, "failed": []}
        buffer = io.BytesIO()
        with zipfile.ZipFile(buffer, "w") as archive:
            archive.writestr("receipt.json", json.dumps(receipt))
        if shard_log is None:
            shard_log = evidence_log(dict.fromkeys(self.passes, "PASS"), 0)
        publisher_log = publisher_log if publisher_log is not None else (
            f"Artifact {name} has been successfully uploaded! Final size is 300 bytes.\n")
        responses = {
            "/actions/artifacts": [{"id": 7, "name": name, "run_id": 41, "expired": False,
                                    "size_in_bytes": len(buffer.getvalue())}],
            "/actions/runs/41": {"id": 41, "commit_sha": run_commit or self.commit, "workflow_id": workflow},
            "/actions/runs/41/jobs": [
                {"id": 501, "name": ru.JOB_VERDICT, "status": "success"},
                {"id": 502, "name": ru.JOB_SHARD.format(index=1) + " (1)", "status": "success"}],
            "/actions/artifacts/7/zip": buffer.getvalue(),
            "/actions/jobs/501/logs": (self.task("verdict", event) + publisher_log).encode(),
            "/actions/jobs/502/logs": (self.task(shard_job, event) + shard_log).encode(),
        }

        class Forge:
            budget = 100

            def bytes(self, path, query=None, limit=0):
                value = responses[path]
                return value if isinstance(value, bytes) else json.dumps(value).encode()

            def get(self, path, query=None):
                return json.loads(self.bytes(path, query))

        return Forge()

    @staticmethod
    def task(job, event="workflow_dispatch"):
        return (f"2026-11-12T10:00:00.0Z Runner 1f (version:v13.2.0) received task 77 of job {job}, "
                f"triggered by event: {event}\n")

    def adopted(self, forge, head=None):
        authenticator = ru.Authenticator(forge, current_run=99, config=self.config,
                                         repository=str(self.repo.root), head=head)
        return ru.history(forge, authenticator, "app", self.key)["passed"]

    def test_an_authenticated_receipt_is_adopted(self):
        self.assertEqual(self.adopted(self.forge()), set(self.passes))

    def test_authenticated_passes_survive_only_redundant_unrelated_forwarding(self):
        path, forwarded = forwarding_workspace(self.repo, owner="leaf")
        self.commit = self.repo.commit()
        self.key = ru.Keys(ru.Tree(self.commit, self.repo.root), self.config).key("app")
        for feature, expected in (("test-support", set(self.passes)), ("other", set())):
            with self.subTest(feature=feature):
                self.repo.write(path, forwarded.replace("devonly/test-support", f"devonly/{feature}"))
                head = ru.Keys(ru.Tree(self.repo.commit(), self.repo.root), self.config)
                forge = self.forge()
                auth = ru.Authenticator(forge, current_run=99, config=self.config,
                                        repository=str(self.repo.root), workspace_key=head.workspace_key())
                self.assertEqual(ru.history(forge, auth, "app", head.key("app"))["passed"], expected)

    def manifest_revisions(self, *, static_change=False, forward=True):
        path, forwarded = forwarding_workspace(self.repo, owner="leaf")
        config = CONFIG + """
[[dynamic]]
crate = "app"
file = "crates/app/src/lib.rs"
function = "walk"
reads = ["crates/*/Cargo.toml"]
tests = ["aa::second"]
reason = "reads member manifests"
"""
        self.repo.write("validation/rust-unit-inputs.toml", config)
        self.config = ru.Config.load(config)
        self.commit = self.repo.commit("parent with manifest reader")
        previous = ru.Keys(ru.Tree(self.commit, self.repo.root), self.config)
        self.key = previous.key("app")
        if forward:
            self.repo.write(path, forwarded)
        if static_change:
            self.repo.write("crates/core/src/lib.rs", "pub fn changed() {}\n")
        current = ru.Keys(ru.Tree(self.repo.commit(), self.repo.root), self.config)
        self.assertEqual(current.key("app", dynamic=False) != previous.key("app", dynamic=False), static_change)
        self.assertEqual(current.key("app") != self.key, forward or static_change)
        return current, previous

    def previous_manifest_passes(self, *, static_change=False, forward=True, **forge_options):
        current, previous = self.manifest_revisions(static_change=static_change, forward=forward)
        forge = self.forge(**forge_options)
        auth = ru.Authenticator(forge, current_run=99, config=self.config,
                                repository=str(self.repo.root), workspace_key=current.workspace_key())
        return ru.previous_passes(forge, auth, "app", current, [previous])[0]

    def test_previous_passes_keep_only_non_readers_across_a_manifest_read_change(self):
        self.passes = ["app aa::first", "app::integration aa::second"]
        self.assertEqual(self.previous_manifest_passes(), {"app aa::first"})

    def test_previous_passes_reject_a_static_dependency_change_alongside_a_dynamic_change(self):
        self.assertEqual(self.previous_manifest_passes(static_change=True), set())

    def test_previous_passes_skip_the_already_identical_key(self):
        self.assertEqual(self.previous_manifest_passes(forward=False), set())

    def test_previous_passes_reject_a_claimed_pass_that_failed_in_the_shard(self):
        log = evidence_log({"app aa::first": "FAIL", "app aa::second": "PASS"}, 100)
        self.assertEqual(self.previous_manifest_passes(shard_log=log), set())

    def test_previous_passes_require_an_authenticated_upload(self):
        self.assertEqual(self.previous_manifest_passes(publisher_log="no upload"), set())

    def test_adopt_and_plan_keep_manifest_readers_and_current_failures_despite_parent_passes(self):
        base = self.commit
        current, _ = self.manifest_revisions()
        doc = ru.selection(current.tree.commit, base, repository=self.repo.root)
        self.assertIsNone(doc["crates"]["app"]["only"])
        self.passes = ["app aa::first", "app aa::second", "app aa::third"]
        stable = {"count": len(self.passes), "sha256": ru.digest_lines(sorted(self.passes))}
        forge = self.forge(receipt_listing=stable)
        history = ru.history

        def with_current_failure(forge, auth, crate, key):
            if crate == "app" and key == current.key("app"):
                return {"passed": set(), "failed": {"app aa::third"}, "listings": [stable], "runs": [42],
                        "complete": True}
            return history(forge, auth, crate, key)

        args = SimpleNamespace(selection="selection.json", output="pending.json")
        with chdir(self.repo.root), mock.patch.dict(os.environ, {"GITHUB_TOKEN": "fixture"}, clear=True), \
                mock.patch.object(ru, "forge_from_environment", return_value=forge), \
                mock.patch.object(ru, "history", side_effect=with_current_failure), mock.patch.object(ru, "emit"):
            ru.write_json(args.selection, doc)
            self.assertEqual(ru.command_adopt(args), 0)
            pending = ru.read_json(args.output)
        suites = {crate: [("other", False)] for crate in pending["crates"]}
        suites["app"] = [("aa::first", False), ("aa::second", False), ("aa::third", False)]
        planned = ru.make_plan(doc, pending, listing(**suites), self.config, run=99)["crates"]["app"]
        self.assertEqual(planned["listing"], stable)
        self.assertEqual(planned["adopted"], ["app aa::first"])
        self.assertEqual(planned["remaining"], ["app aa::second", "app aa::third"])

    def adopt_after_reader_only_run(self, *, complete=True, static_between=False):
        """Parent P ran everything; H changed only a read and ran the reader; H2 changes docs."""
        base = self.commit
        self.manifest_revisions()
        if static_between:
            source = self.repo.root / "crates/core/src/lib.rs"
            original = source.read_text()
            self.repo.write("crates/core/src/lib.rs", "pub fn changed() {}\n")
            self.repo.commit("static change")
            self.repo.write("crates/core/src/lib.rs", original)
        self.repo.write("manual/guide.md", "docs only\n")
        head = self.repo.commit("docs only")
        key = ru.Keys(ru.Tree(head, self.repo.root), self.config).key("app")
        self.passes = ["app aa::first", "app aa::second", "app aa::third"]
        stable = {"count": 3, "sha256": ru.digest_lines(sorted(self.passes))}
        forge = self.forge(receipt_listing=stable)
        history = ru.history

        def reader_run(forge, auth, crate, wanted):
            if crate == "app" and wanted == key:
                return {"passed": {"app aa::second"}, "failed": set(), "listings": [stable], "runs": [42],
                        "complete": complete}
            return history(forge, auth, crate, wanted)

        with chdir(self.repo.root), mock.patch.dict(os.environ, {"GITHUB_TOKEN": "fixture"}, clear=True), \
                mock.patch.object(ru, "forge_from_environment", return_value=forge), \
                mock.patch.object(ru, "history", side_effect=reader_run), mock.patch.object(ru, "emit"):
            ru.write_json("selection.json", ru.selection(head, base, repository=self.repo.root))
            ru.command_adopt(SimpleNamespace(selection="selection.json", output="pending.json"))
            return ru.read_json("pending.json")

    def test_a_docs_commit_after_a_reader_only_run_drops_the_crate(self):
        pending = self.adopt_after_reader_only_run()
        self.assertNotIn("app", pending["crates"])
        self.assertEqual(pending["adopted"]["app"]["passed"], 3)
        self.assertEqual(sorted(pending["adopted"]["app"]["runs"]), [41, 42])

    def test_earlier_passes_are_withheld_when_a_current_receipt_is_unreadable(self):
        pending = self.adopt_after_reader_only_run(complete=False)
        self.assertEqual(pending["crates"]["app"]["passed"], ["app aa::second"])

    def test_the_ancestor_walk_stops_at_a_static_change(self):
        pending = self.adopt_after_reader_only_run(static_between=True)
        self.assertEqual(pending["crates"]["app"]["passed"], ["app aa::second"])

    def test_a_nearer_failure_or_unreadable_receipt_outranks_an_older_pass(self):
        path = "manual/walked.md"
        self.manifest_revisions()
        self.repo.write("validation/rust-unit-inputs.toml", (self.repo.root / "validation/rust-unit-inputs.toml")
                        .read_text().replace('reads = ["crates/*/Cargo.toml"]', 'reads = ["manual/**"]'))
        config = ru.Config.load((self.repo.root / "validation/rust-unit-inputs.toml").read_text())
        keys = []
        for text in ("oldest", "nearer", "head"):
            self.repo.write(path, text)
            keys.append(ru.Keys(ru.Tree(self.repo.commit(text), self.repo.root), config))
        oldest, nearer, head = keys
        self.assertEqual(len({k.key("app") for k in keys}), 3)
        self.assertEqual(len({k.key("app", dynamic=False) for k in keys}), 1)

        def outcome(passed=(), failed=(), complete=True):
            return {"passed": set(passed), "failed": set(failed), "listings": [], "runs": [], "complete": complete}

        old = outcome(["app aa::first", "app aa::third"])
        for near, expected in ((outcome(["app aa::fourth"], ["app aa::third"]), {"app aa::first", "app aa::fourth"}),
                               (outcome(["app aa::fourth"], complete=False), {"app aa::fourth"})):
            found = {oldest.key("app"): old, nearer.key("app"): near}
            with self.subTest(near=near), \
                    mock.patch.object(ru, "history", side_effect=lambda f, a, c, key: found[key]):
                walk = ru.Ancestors(head.tree, config)
                self.assertEqual(ru.previous_passes(None, None, "app", head, walk)[0], expected)

    def test_history_is_incomplete_when_older_receipts_are_not_read(self):
        config = ru.Config.load(CONFIG)
        forge = self.forge()
        auth = ru.Authenticator(forge, current_run=99, config=config, repository=str(self.repo.root))
        with mock.patch.object(ru, "MAX_CANDIDATES", 0):
            self.assertIs(ru.history(forge, auth, "app", self.key)["complete"], False)

    def test_history_is_incomplete_when_the_lookup_or_a_receipt_is_unusable(self):
        config = ru.Config.load(CONFIG)
        for options, broken, expected in (({}, False, True), ({"publisher_log": "no upload"}, False, False),
                                          ({}, True, False)):
            with self.subTest(options=options, broken=broken):
                forge = self.forge(**options)
                auth = ru.Authenticator(forge, current_run=99, config=config, repository=str(self.repo.root))
                if broken:
                    forge.get = mock.Mock(side_effect=ru.NotAdopted("HTTP 502"))
                self.assertIs(ru.history(forge, auth, "app", self.key)["complete"], expected)

    def test_receipts_from_the_main_lane_reusable_stage_are_adopted(self):
        for event in ("workflow_call", "pull_request"):
            with self.subTest(event=event):
                self.assertEqual(
                    self.adopted(self.forge(workflow="main-fast-lane.yml", event=event)),
                    set(self.passes),
                )

    def test_dispatch_cannot_impersonate_the_main_lane_stage(self):
        self.assertEqual(self.adopted(self.forge(workflow="main-fast-lane.yml")), set())

    def test_receipts_from_a_ci_yml_caller_of_the_stage_are_adopted(self):
        # ci.yml is dispatched, but the jobs of a workflow it calls log the call.
        self.assertIn("ci.yml", ru.RECEIPT_WORKFLOWS)
        self.repo.write(ru.CI_PATH, "name: ci\n")
        self.commit = self.repo.commit("ci")
        self.key = ru.Keys(ru.Tree(self.commit, self.repo.root), self.config).key("app")
        self.assertEqual(self.adopted(self.forge(workflow="ci.yml", event="workflow_call"), head=self.commit),
                         set(self.passes))
        # A job of ci.yml itself, only named like the stage's.
        self.assertEqual(self.adopted(self.forge(workflow="ci.yml"), head=self.commit), set())

    def test_a_ci_yml_run_counts_only_if_it_ran_the_heads_ci_yml(self):
        # Any branch may dispatch ci.yml, and ci.yml is not a key input.
        self.repo.write(ru.CI_PATH, "name: ci\n")
        self.commit = self.repo.commit("ci")
        self.key = ru.Keys(ru.Tree(self.commit, self.repo.root), self.config).key("app")
        self.repo.write(ru.CI_PATH, "name: ci\n# fake verdict and shard jobs\n")
        head = self.repo.commit("another ci.yml")
        called = {"workflow": "ci.yml", "event": "workflow_call"}
        self.assertEqual(self.adopted(self.forge(**called), head=head), set())
        self.assertEqual(self.adopted(self.forge(**called)), set())

    def test_ci_yml_is_not_a_key_input(self):
        harness = ru.Config.load((ROOT / ru.CONFIG).read_text()).harness
        self.assertNotIn(".forgejo/workflows/ci.yml", harness)

    def test_malformed_artifact_lookup_json_runs_tests_instead_of_adopting(self):
        forge = ru.Forge("https://forge.invalid/api/v1", "owner/repo", "fixture-token")
        authenticator = mock.Mock()
        with mock.patch.object(forge, "bytes", return_value=b"{malformed"):
            result = ru.history(forge, authenticator, "app", self.key)
        self.assertEqual(result["passed"], set())
        self.assertEqual(result["runs"], [])
        authenticator.authenticate.assert_not_called()

    def test_malformed_artifact_lookup_shapes_run_tests_instead_of_adopting(self):
        for value in (None, 7, "bad", {}, {"artifacts": None}, {"artifacts": {}}, {"artifacts": "bad"}):
            with self.subTest(value=value):
                forge, authenticator = mock.Mock(), mock.Mock()
                forge.get.return_value = value
                result = ru.history(forge, authenticator, "app", self.key)
                self.assertEqual(result["passed"], set())
                self.assertEqual(result["runs"], [])
                authenticator.authenticate.assert_not_called()

    def test_malformed_artifact_run_ids_do_not_hide_valid_history(self):
        forge = self.forge()
        original_get = forge.get
        artifacts = original_get("/actions/artifacts")
        name = ru.receipt_name("app", self.key)
        malformed = [{"name": name, "run_id": value} for value in (None, "41", {}, True, 0, -1)]
        def get(path, query=None):
            return artifacts + malformed if path == "/actions/artifacts" else original_get(path, query)
        with mock.patch.object(forge, "get", side_effect=get):
            self.assertEqual(self.adopted(forge), set(self.passes))

    def test_a_timed_out_history_commit_fetch_runs_tests_instead_of_adopting(self):
        forge = self.forge()
        with mock.patch.dict(os.environ, {"GITHUB_TOKEN": "fixture-token"}), mock.patch.object(
            ru.subprocess, "run", side_effect=[
                mock.Mock(returncode=1), subprocess.TimeoutExpired(["git", "fetch"], 120)
            ]
        ) as run:
            self.assertEqual(self.adopted(forge), set())
            self.assertEqual(run.call_count, 2)

    def test_a_pass_missing_from_the_shard_log_is_not_adopted(self):
        log = evidence_log({self.passes[0]: "PASS"}, 0)
        self.assertEqual(self.adopted(self.forge(shard_log=log)), {"app aa::first"})

    def test_a_logged_failure_cannot_be_claimed_as_a_pass(self):
        log = evidence_log({self.passes[0]: "PASS", self.passes[1]: "FAIL"}, 100)
        self.assertEqual(self.adopted(self.forge(shard_log=log)), {"app aa::first"})

    def test_raw_pass_and_json_in_shard_diagnostics_cannot_authenticate_a_receipt(self):
        forged = (
            "2026-11-12T10:00:00.1Z         PASS [   0.013s] app aa::second\n"
            + "nextest: " + json.dumps(evidence_log({self.passes[1]: "PASS"}, 0)) + "\n"
        )
        proper = evidence_log({self.passes[0]: "PASS"}, 0)
        self.assertEqual(self.adopted(self.forge(shard_log=forged)), set())
        self.assertEqual(self.adopted(self.forge(shard_log=proper + forged)), {self.passes[0]})

    def test_a_killed_shards_checkpoints_authenticate_and_its_unfinished_frame_does_not(self):
        checkpoint = "2026-11-12T10:00:00.2Z " + ru.EVIDENCE_PASS
        killed = (checkpoint + json.dumps([self.passes[0]]) + "\n"
                  + "2026-11-12T10:00:00.3Z " + ru.EVIDENCE_CASE + json.dumps([self.passes[1], "PASS"]) + "\n")
        self.assertEqual(self.adopted(self.forge(shard_log=killed)), {self.passes[0]})
        # The receipt may not claim more than the log holds, and a checkpoint
        # the same log's report contradicts rejects the whole log.
        contradicted = killed.splitlines(keepends=True)[0] + evidence_log({self.passes[0]: "FAIL"}, 100)
        self.assertEqual(self.adopted(self.forge(shard_log=contradicted)), set())

    def test_partial_and_conflicting_evidence_cannot_authenticate(self):
        first_pass = evidence_log({self.passes[0]: "PASS"}, 0)
        for log in (first_pass.splitlines(keepends=True)[0],
                    evidence_log({self.passes[0]: "PASS"}, 100),
                    first_pass + evidence_log({self.passes[0]: "FAIL"}, 100)):
            with self.subTest(log=log):
                self.assertEqual(self.adopted(self.forge(shard_log=log)), set())


    def test_a_receipt_whose_commit_has_another_key_is_not_adopted(self):
        # The producer claims this key for a commit whose inputs differ: the
        # key recomputed from that commit by this code disagrees.
        self.repo.write("crates/core/src/lib.rs", "pub fn core() { /* different */ }\n")
        other = self.repo.commit()
        receipt = {"schema": 1, "producer": "validation.rust_units", "crate": "app", "key": self.key,
                   "commit": other, "run": 41, "publisher": ru.JOB_VERDICT,
                   "evidence_jobs": [ru.JOB_SHARD.format(index=1)], "listing": None,
                   "passed": self.passes, "failed": []}
        self.assertEqual(self.adopted(self.forge(receipt=receipt, run_commit=other)), set())

    def test_a_receipt_the_publisher_never_uploaded_is_not_adopted(self):
        self.assertEqual(self.adopted(self.forge(publisher_log="nothing uploaded\n")), set())

    def test_a_receipt_for_a_different_run_commit_is_not_adopted(self):
        self.assertEqual(self.adopted(self.forge(run_commit="f" * 40)), set())

    def test_a_run_of_another_workflow_is_not_adopted(self):
        self.assertEqual(self.adopted(self.forge(workflow="something-else.yml")), set())

    def test_evidence_from_a_job_that_is_not_the_stage_shard_is_not_adopted(self):
        self.assertEqual(self.adopted(self.forge(shard_job="impostor")), set())

    def test_a_complete_listing_lets_the_whole_crate_be_skipped(self):
        listing = {"count": 2, "sha256": ru.digest_lines(sorted(self.passes))}
        self.assertTrue(ru.fully_passed([listing], set(self.passes)))
        self.assertFalse(ru.fully_passed([listing], {self.passes[0]}))
        self.assertFalse(ru.fully_passed([], set(self.passes)))

    def test_authenticated_same_key_passes_are_not_replayed_by_the_strict_gate(self):
        adopted = self.adopted(self.forge())
        self.assertEqual(adopted, set(self.passes))
        current = listing(**{"app": [("aa::first", False), ("aa::second", False)]})
        plan = ru.make_plan({"head": self.commit, "base": self.commit},
                            {"crates": {"app": {"key": self.key, "passed": sorted(adopted)}}},
                            current, self.config, run=42)
        self.assertEqual(plan["crates"]["app"]["adopted"], sorted(adopted))
        self.assertEqual(plan["crates"]["app"]["remaining"], [])
        self.assertEqual(plan["crates"]["app"]["serial"], [])
        self.assertEqual(plan["shards"], 1)  # Planner shape is fixed; the producer emits no runnable shards.
        with mock.patch.object(ru, "read_json", side_effect=[
                {"head": self.commit, "base": self.commit},
                {"crates": {"app": {"key": self.key, "passed": sorted(adopted)}}}, current]), \
                mock.patch.object(ru.Config, "load", return_value=self.config), \
                mock.patch.object(ru, "write_json"), mock.patch.object(ru, "summarize"), \
                mock.patch.object(ru, "archive_identity", return_value={"bytes": 1, "sha256": "0" * 64}), \
                mock.patch.object(ru, "emit") as emitted:
            self.assertEqual(ru.command_plan(SimpleNamespace(selection="selection", pending="pending",
                              listing="listing", archive="archive", output="plan")), 0)
        produced = dict(call.args for call in emitted.call_args_list)
        self.assertEqual(produced["shards"], [])
        self.assertEqual(produced["tests"], "0")
        result = workflow_gate(SHARDS=json.dumps(produced["shards"]), SHARD="skipped", VERDICT="skipped", COMPLETE="", FAILURES="")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_valid_empty_selection_produces_explicit_false_without_a_workflow_default(self):
        real_tree = ru.Tree
        with mock.patch.object(ru, "read_json", return_value={"head": self.commit, "base": self.commit, "crates": {}}), \
                mock.patch.object(ru, "Tree", side_effect=lambda ref: real_tree(ref, self.repo.root)), \
                mock.patch.object(ru, "write_json"), mock.patch.object(ru, "emit") as emitted, \
                mock.patch.dict(os.environ, {}, clear=True):
            self.assertEqual(ru.command_adopt(SimpleNamespace(selection="selection", output="pending")), 0)
        produced = dict(call.args for call in emitted.call_args_list)
        self.assertEqual(produced["build"], "false")
        self.assertEqual(produced["crates"], [])


class WorkspaceScopeTests(unittest.TestCase):
    """scope=workspace selects every unit crate, whole; adopt=false adopts nothing."""

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.repo = workspace_repo(self.temporary.name)
        self.base = self.repo.commit("base")
        self.repo.write("crates/app/src/lib.rs", "pub fn app() { /* new */ }\n")
        self.head = self.repo.commit()

    def tearDown(self):
        self.temporary.cleanup()

    def test_workspace_scope_makes_every_unit_crate_due_and_keeps_the_diagnosis(self):
        selected = ru.selection(self.head, self.base, repository=self.repo.root)
        self.assertNotIn("scope", selected)
        self.assertEqual(sorted(n for n, e in selected["crates"].items() if e["due"]), ["app"])
        doc = ru.selection(self.head, self.base, repository=self.repo.root, scope="workspace")
        self.assertEqual(doc["scope"], "workspace")
        self.assertEqual(sorted(n for n, e in doc["crates"].items() if e["due"]), ["app", "core", "devonly", "leaf"])
        self.assertTrue(all(entry["only"] is None for entry in doc["crates"].values()))
        self.assertEqual(doc["crates"]["app"]["reason"], selected["crates"]["app"]["reason"])
        self.assertEqual(doc["crates"]["core"]["key"], doc["crates"]["core"]["base_key"])
        self.assertIn("unchanged since the merge-base", doc["crates"]["core"]["reason"][0])
        with self.assertRaises(ru.UnitsError):
            ru.selection(self.head, self.base, repository=self.repo.root, scope="everything")

    def test_workspace_scope_ignores_a_dynamic_only_subset(self):
        declared = CONFIG + ('\n[[dynamic]]\ncrate = "leaf"\nfile = "crates/leaf/src/walk.rs"\n'
                             'function = "walk"\nreads = ["manual/**"]\ntests = ["walk::reads_the_manual"]\n'
                             'reason = "walks the manual"\n')
        self.repo.write("validation/rust-unit-inputs.toml", declared)
        base = self.repo.commit()
        self.repo.write("manual/guide.md", "read by leaf\n")
        head = self.repo.commit()
        config = ru.Config.load(declared)
        self.assertEqual(ru.selection(head, base, self.repo.root, config)["crates"]["leaf"]["only"],
                         ["walk::reads_the_manual"])
        self.assertIsNone(ru.selection(head, base, self.repo.root, config, scope="workspace")["crates"]["leaf"]["only"])

    def adopt(self, doc, adopt, history):
        real_tree = ru.Tree
        with mock.patch.object(ru, "read_json", return_value=doc), \
                mock.patch.object(ru, "Tree", side_effect=lambda ref: real_tree(ref, self.repo.root)), \
                mock.patch.object(ru, "write_json") as written, mock.patch.object(ru, "emit"), \
                mock.patch.object(ru, "forge_from_environment", return_value=mock.Mock()), \
                mock.patch.object(ru, "history", side_effect=history) as looked_up, \
                mock.patch.dict(os.environ, {"GITHUB_TOKEN": "fixture-token", "GITHUB_RUN_ID": "60"}):
            self.assertEqual(ru.command_adopt(SimpleNamespace(selection="s", output="p", adopt=adopt)), 0)
        return written.call_args.args[1], looked_up

    def test_adopt_false_looks_nothing_up_and_runs_every_due_test(self):
        doc = ru.selection(self.head, self.base, repository=self.repo.root, scope="workspace")
        pending, looked_up = self.adopt(doc, "false", history=AssertionError("history read"))
        looked_up.assert_not_called()
        self.assertEqual(sorted(pending["crates"]), ["app", "core", "devonly", "leaf"])
        self.assertEqual(pending["adopted"], {})
        self.assertEqual((pending["scope"], pending["adopt"]), ("workspace", False))
        self.assertTrue(all(entry["passed"] == [] and entry["sources"] == {} for entry in pending["crates"].values()))

    def test_workspace_adoption_records_each_pass_and_listing_source(self):
        doc = ru.selection(self.head, self.base, repository=self.repo.root, scope="workspace")
        tests = ["core t::a", "core t::b"]
        listed = {"count": 2, "sha256": ru.digest_lines(tests)}

        def history(forge, authenticator, crate, key):
            if crate != "core":
                return {"passed": {f"{crate} t::a"}, "failed": set(), "listings": [], "runs": [41],
                        "sources": {f"{crate} t::a": 41}, "listed": []}
            return {"passed": set(tests), "failed": set(), "listings": [listed], "runs": [43, 41],
                    "sources": {"core t::a": 43, "core t::b": 41}, "listed": [(43, listed)]}

        pending, _ = self.adopt(doc, "true", history)
        self.assertEqual(pending["adopted"]["core"]["listing_run"], 43)
        self.assertEqual(pending["adopted"]["core"]["sources"], {"core t::a": 43, "core t::b": 41})
        self.assertEqual(pending["crates"]["app"]["sources"], {"app t::a": 41})
        # The receipt's view of the fully adopted crate (app's tests would run).
        receipt = ru.workspace_receipt(pending | {"crates": {}, "units": ["core"]}, 60)
        self.assertEqual(receipt["crates"]["core"]["adopted"],
                         [{"run": 41, "passed": ["core t::b"]}, {"run": 43, "passed": ["core t::a"]}])
        self.assertEqual(receipt["crates"]["core"]["listing_run"], 43)

    def test_workspace_scope_never_reuses_a_pass_from_an_earlier_key(self):
        # An earlier commit's pass has another key, which no workspace receipt can prove.
        found = lambda *a: {"passed": set(), "failed": set(), "listings": [], "runs": [], "sources": {},
                            "listed": [], "complete": True}
        for scope, reused in (("workspace", []), ("selected", ["app t::old"])):
            doc = ru.selection(self.head, self.base, repository=self.repo.root, scope=scope)
            with mock.patch.object(ru, "previous_passes", return_value=({"app t::old"}, [40])) as earlier:
                pending, _ = self.adopt(doc, "true", found)
            self.assertEqual(earlier.called, scope == "selected", scope)
            self.assertEqual(pending["crates"]["app"]["passed"], reused, scope)

    def test_selected_scope_pending_is_unchanged(self):
        doc = ru.selection(self.head, self.base, repository=self.repo.root)
        pending, _ = self.adopt(doc, "true", history=lambda *a: {
            "passed": set(), "failed": set(), "listings": [], "runs": [], "sources": {}, "listed": [],
            "complete": False})
        self.assertEqual(set(pending), {"schema", "head", "base", "crates", "adopted"})
        self.assertEqual(pending["crates"]["app"], {"key": doc["crates"]["app"]["key"], "passed": [], "only": None})


class WorkspaceReceiptTests(unittest.TestCase):
    """verify-workspace: a workspace receipt proves every unit crate at one head, or is refused."""

    forge = ReceiptAuthenticationTests.forge
    task = staticmethod(ReceiptAuthenticationTests.task)
    RUN = 60

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.repo = workspace_repo(self.temporary.name)
        self.commit = self.repo.commit("base")
        self.config = ru.Config.load(CONFIG)
        self.keys = ru.Keys(ru.Tree(self.commit, self.repo.root), self.config)
        self.key = self.keys.key("app")
        self.passes = ["app aa::first", "app aa::second"]

    def tearDown(self):
        self.temporary.cleanup()

    def receipt(self):
        """A run that executed every unit crate's two tests, built the way the verdict builds it."""
        tests = {crate: [f"{crate} aa::first", f"{crate} aa::second"] for crate in self.keys.units}
        pending = {"scope": "workspace", "adopt": False, "units": self.keys.units, "adopted": {},
                   "crates": {crate: {"key": self.keys.key(crate), "passed": [], "only": None, "sources": {}}
                              for crate in self.keys.units}}
        current = listing(**{crate: [(name.split(" ", 1)[1], False) for name in names]
                             for crate, names in tests.items()})
        plan = ru.make_plan({"head": self.commit, "base": self.commit}, pending, current, self.config, self.RUN)
        outcome = {test: "passed" for names in tests.values() for test in names}
        return ru.workspace_receipt(plan, self.RUN, outcome)

    def run_forge(self, receipt, history=None, shard_log=None, publisher=ru.JOB_VERDICT, upload=True,
                  commit=None, workflow="rust-units.yml", stated=None, attempts=(1, 1), event=None):
        """The forge's record of run 60, which published `receipt`; other paths go to `history`."""
        ran = {test: "PASS" for entry in receipt["crates"].values() for test in entry["passed"]}
        job_id = "verdict" if publisher == ru.JOB_VERDICT else "gate"
        event = event or ("workflow_call" if workflow == "ci.yml" else "workflow_dispatch")
        uploaded = (f"Artifact {ru.ARTIFACT_WORKSPACE.format(run=self.RUN)} has been successfully uploaded!\n"
                    if upload else "")
        uploaded = f"2026-11-12T10:00:00.1Z {ru.workspace_statement(stated or receipt)}\n" + uploaded
        responses = {
            f"/actions/runs/{self.RUN}": {"id": self.RUN, "commit_sha": commit or self.commit, "workflow_id": workflow},
            f"/actions/runs/{self.RUN}/jobs": [
                {"id": 601, "name": publisher, "status": "success", "attempt": attempts[0]},
                {"id": 602, "name": ru.JOB_SHARD.format(index=1) + " (1)", "status": "success",
                 "attempt": attempts[1]},
                {"id": 603, "name": ru.JOB_SHARD.format(index=2) + " (2)", "status": "cancelled"}],
            "/actions/jobs/601/logs": (self.task(job_id, event) + uploaded).encode(),
            "/actions/jobs/602/logs": (self.task("shard", event) + (shard_log if shard_log is not None
                                                             else evidence_log(ran, 0))).encode(),
        }

        class Forge:
            budget = 100

            def bytes(self, path, query=None, limit=0):
                if path in responses:
                    value = responses[path]
                    return value if isinstance(value, bytes) else json.dumps(value).encode()
                return history.bytes(path, query, limit)

            def get(self, path, query=None):
                return json.loads(self.bytes(path, query))

        return Forge()

    def verify(self, receipt, run=None, **options):
        options.setdefault("forge", self.run_forge(receipt))
        return ru.verify_workspace(receipt, self.commit, self.RUN if run is None else run,
                                   repository=str(self.repo.root), **options)

    def refused(self, receipt, message, **options):
        with self.assertRaisesRegex(ru.UnitsError, message):
            self.verify(receipt, **options)

    def test_a_complete_run_is_accepted_even_without_adoption(self):
        receipt = self.receipt()
        self.assertEqual(receipt["commit"], self.commit)
        self.assertEqual(set(receipt["crates"]), set(self.keys.units))
        self.assertEqual(self.verify(receipt, require_no_adoption=True), dict.fromkeys(self.keys.units, 2))
        self.refused(receipt, "needs the CI API", forge=None)

    def test_this_runs_own_passes_are_authenticated_against_its_shard_logs(self):
        receipt = self.receipt()
        logged = {t: "PASS" for e in receipt["crates"].values() for t in e["passed"] if t != "app aa::first"}
        self.refused(receipt, "shard logs do not prove 1 of its passes",
                     forge=self.run_forge(receipt, shard_log=evidence_log(logged, 0)))
        self.refused(receipt, "does not show this upload", forge=self.run_forge(receipt, upload=False))
        self.refused(receipt, "does not record run 60", forge=self.run_forge(receipt, commit="f" * 40))
        self.refused(receipt, "not of the stage's workflows", forge=self.run_forge(receipt, workflow="other.yml"))
        # A gate-published receipt is of a run that executed nothing: it proves no pass.
        gate = dict(receipt, publisher=ru.JOB_GATE)
        self.refused(gate, "adopted nothing has no verdict", forge=self.run_forge(gate, publisher=ru.JOB_GATE))
        gate["adopt"] = True
        self.refused(gate, "shard logs do not prove",
                     forge=self.run_forge(gate, publisher=ru.JOB_GATE, shard_log=evidence_log({}, 4)))
        # A ci.yml run's own ci.yml is the head's only if the head has one.
        self.refused(receipt, "ci.yml is absent", forge=self.run_forge(receipt, workflow="ci.yml"))

    def test_a_ci_yml_run_that_called_the_stage_is_accepted(self):
        self.repo.write(ru.CI_PATH, "name: ci\n")
        self.commit = self.repo.commit("ci")
        self.keys = ru.Keys(ru.Tree(self.commit, self.repo.root), self.config)
        receipt = self.receipt()
        self.assertEqual(self.verify(receipt, forge=self.run_forge(receipt, workflow="ci.yml")),
                         dict.fromkeys(self.keys.units, 2))
        self.refused(receipt, "was not the stage's verdict job",
                     forge=self.run_forge(receipt, workflow="ci.yml", event="workflow_dispatch"))

    def test_a_receipt_changed_after_its_job_wrote_it_is_refused(self):
        written, receipt = self.receipt(), self.receipt()
        # Drop one test and shorten the listing to match: consistent, but not what the run stated.
        entry = receipt["crates"]["app"]
        entry["passed"].remove("app aa::first")
        entry["listing"] = {"count": 1, "sha256": ru.digest_lines(entry["passed"])}
        self.refused(receipt, "does not state this receipt's digest",
                     forge=self.run_forge(receipt, stated=written))

    def test_the_publisher_states_the_digest_of_the_file_it_writes(self):
        path = Path(self.temporary.name) / "workspace" / "receipt.json"
        output = io.StringIO()
        with mock.patch.dict(os.environ, {"GITHUB_OUTPUT": ""}), redirect_stdout(output):
            ru.publish_workspace_receipt(path, self.receipt())
        written = json.loads(path.read_text(encoding="utf-8"))
        self.assertIn(ru.workspace_statement(written), output.getvalue().splitlines())
        self.assertEqual(self.verify(written), dict.fromkeys(self.keys.units, 2))

    def test_a_test_the_shard_logs_report_cannot_be_left_out(self):
        receipt = self.receipt()
        logged = {t: "PASS" for e in receipt["crates"].values() for t in e["passed"]}
        entry = receipt["crates"]["app"]
        entry["passed"].remove("app aa::first")
        entry["listing"] = {"count": 1, "sha256": ru.digest_lines(entry["passed"])}
        self.refused(receipt, "omits 1 tests", forge=self.run_forge(receipt, shard_log=evidence_log(logged, 0)))
        logged["app aa::first"] = "FAIL"
        self.refused(receipt, "report 1 tests that did not pass",
                     forge=self.run_forge(receipt, shard_log=evidence_log(logged, 100)))
        # Nor can a gate-published receipt say nothing ran when a shard did.
        for crate in receipt["crates"].values():
            crate.update(passed=[], listing={"count": 0, "sha256": ru.digest_lines([])})
        receipt.update(publisher=ru.JOB_GATE, adopt=True)
        self.refused(receipt, "report 1 tests that did not pass",
                     forge=self.run_forge(receipt, publisher=ru.JOB_GATE, shard_log=evidence_log(logged, 100)))

    def test_a_rerun_job_is_refused_only_without_adoption(self):
        receipt = self.receipt()
        for attempts in ((1, 2), (2, 1), (1, None)):
            with self.subTest(attempts=attempts):
                forge = self.run_forge(receipt, attempts=attempts)
                self.refused(receipt, "ran more than once", forge=forge, require_no_adoption=True)
                self.refused(receipt, "ran more than once", forge=forge)  # adopt is false
                adopting = dict(receipt, adopt=True)
                self.verify(adopting, forge=self.run_forge(adopting, attempts=attempts))

    def test_workspace_scope_never_plans_the_aws_fan_out(self):
        many = [(f"aa::case_{index:04}", False) for index in range(2 * ru.TESTS_PER_SHARD)]
        pending = {"crates": {"app": {"key": self.key, "passed": [], "only": None}}, "adopted": {}}
        head = {"head": self.commit, "base": self.commit}
        plan = ru.make_plan(head, pending, listing(app=many), self.config, self.RUN, fanout=True)
        self.assertEqual(plan["executor"], "fanout")
        pending.update(scope="workspace", adopt=False, units=["app"])
        plan = ru.make_plan(head, pending, listing(app=many), self.config, self.RUN, fanout=True)
        self.assertEqual(plan["executor"], "shards")
        self.assertGreater(plan["shards"], 1)

    def test_a_missing_crate_is_refused(self):
        receipt = self.receipt()
        del receipt["crates"]["leaf"]
        self.refused(receipt, "missing \\['leaf'\\]")

    def test_a_wrong_key_is_refused(self):
        receipt = self.receipt()
        receipt["crates"]["core"]["key"] = "0" * 64
        self.refused(receipt, "core: the key differs")

    def test_another_runs_receipt_or_commit_is_refused(self):
        self.refused(self.receipt(), "not run 61's", run=61)
        receipt = self.receipt()
        receipt["commit"] = "f" * 40
        self.refused(receipt, "the receipt is for")

    def test_an_unresolved_failure_is_refused(self):
        receipt = self.receipt()
        receipt["crates"]["app"]["failed"] = [receipt["crates"]["app"]["passed"].pop()]
        self.refused(receipt, "app: 1 tests failed")

    def test_a_listing_mismatch_is_refused(self):
        for change in ({"count": 3}, {"sha256": "0" * 64}):
            with self.subTest(change=change):
                receipt = self.receipt()
                receipt["crates"]["core"]["listing"].update(change)
                self.refused(receipt, "core: the passes")
        receipt = self.receipt()
        receipt["crates"]["core"]["passed"].pop()
        self.refused(receipt, "core: the passes")

    def adopted_app(self, receipt):
        """app's two passes adopted from run 41's authenticated receipt instead of run here."""
        receipt["adopt"] = True
        receipt["crates"]["app"]["passed"] = []
        receipt["crates"]["app"]["adopted"] = [{"run": 41, "passed": list(self.passes)}]
        receipt["crates"]["app"]["listing"] = {"count": 2, "sha256": ru.digest_lines(self.passes)}
        return receipt

    def test_an_adopted_pass_is_refused_when_no_adoption_is_required(self):
        self.refused(self.adopted_app(self.receipt()), "app: 2 passes or its listing were adopted",
                     require_no_adoption=True)
        # A run that did not adopt cannot carry adopted passes, whatever the caller asks.
        receipt = self.adopted_app(self.receipt())
        receipt["adopt"] = False
        self.refused(receipt, "app: 2 passes or its listing were adopted")
        del receipt["adopt"]
        self.refused(receipt, "whether its run adopted")

    def test_adopted_passes_are_reauthenticated(self):
        receipt = self.adopted_app(self.receipt())
        self.assertEqual(self.verify(receipt, forge=self.run_forge(receipt, self.forge()))["app"], 0)
        forged = evidence_log({self.passes[0]: "PASS"}, 0)
        self.refused(receipt, "run 41 does not prove 1 adopted passes",
                     forge=self.run_forge(receipt, self.forge(shard_log=forged)))
        receipt["crates"]["app"]["adopted"][0]["run"] = 42
        self.refused(receipt, "no receipt of run", forge=self.run_forge(receipt, self.forge()))

    def test_an_unusable_copy_of_an_adopted_receipt_does_not_hide_the_good_one(self):
        receipt = self.adopted_app(self.receipt())
        for copy in ({"id": 9999, "expired": True}, {"id": 9998}):
            with self.subTest(copy=copy):
                self.check_unusable_copy(receipt, copy)

    def check_unusable_copy(self, receipt, copy):
        forge = self.run_forge(receipt, self.forge())
        get, read = forge.get, forge.bytes

        def corrupt(path, query=None, limit=0):
            return b"not a zip" if "/9998" in path else read(path, query, limit)
        forge.bytes = corrupt

        def with_expired_copy(path, query=None):
            found = get(path, query)
            if path == "/actions/artifacts":
                listed = found["artifacts"] if isinstance(found, dict) else found
                return [dict(listed[0], **copy), *listed]
            return found
        forge.get = with_expired_copy
        self.assertEqual(self.verify(receipt, forge=forge)["app"], 0)

    def test_an_adopted_listing_must_be_the_source_receipts(self):
        receipt = self.adopted_app(self.receipt())
        receipt["crates"]["app"]["listing_run"] = 41
        # The fixture receipt's listing is not these two passes.
        self.refused(receipt, "run 41's receipt does not hold the listing",
                     forge=self.run_forge(receipt, self.forge()))
        self.refused(receipt, "listing were adopted", require_no_adoption=True)

    def test_a_run_that_executed_nothing_writes_its_receipt_from_the_pending_selection(self):
        listed = {"count": 2, "sha256": ru.digest_lines(self.passes)}
        pending = {"head": self.commit, "scope": "workspace", "adopt": True, "units": ["app"], "crates": {},
                   "adopted": {"app": {"key": self.key, "runs": [41], "passed": 2, "listing": listed,
                                       "listing_run": 41, "sources": dict.fromkeys(self.passes, 41)}}}
        receipt = ru.workspace_receipt(pending, self.RUN, publisher=ru.JOB_GATE)
        self.assertEqual(receipt["publisher"], ru.JOB_GATE)
        self.assertEqual(receipt["crates"]["app"]["adopted"], [{"run": 41, "passed": self.passes}])
        self.assertEqual(receipt["crates"]["app"]["passed"], [])
        with self.assertRaisesRegex(ru.UnitsError, "no plan was made"):
            ru.workspace_receipt(pending | {"crates": {"app": {}}}, self.RUN)
        with self.assertRaisesRegex(ru.UnitsError, "workspace-scope"):
            ru.workspace_receipt({k: v for k, v in pending.items() if k != "scope"}, self.RUN)


def evidence_log(outcomes, returncode):
    """The structured records rendered by a shard, with Forgejo timestamps."""
    lines = [ru.EVIDENCE_CASE + json.dumps([test, status]) for test, status in outcomes.items()]
    lines.append(ru.EVIDENCE_END + json.dumps([returncode, len(outcomes), ru.evidence_digest(outcomes)]))
    return "".join("2026-11-12T10:00:00.1Z " + line + "\n" for line in lines)


def listing(**suites):
    return {"rust-suites": {binary: {"testcases": {name: {"ignored": ignored} for name, ignored in cases}}
                            for binary, cases in suites.items()}}


class DevelopmentCheckReceiptTests(unittest.TestCase):
    """Receipts a development check (compile.yml `--units`) publishes, read by the lane's select."""

    COMPILE_ID = "20261209T160734Z-bbbbbbb-e5b04f"

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.repo = workspace_repo(self.temporary.name)
        self.repo.write(ru.COMPILE_PATH, "name: Compile\n")
        self.repo.write("validation/rust-unit-inputs.toml", CONFIG.replace(
            'harness = ["validation/rust-unit-inputs.toml"]',
            f'harness = ["validation/rust-unit-inputs.toml", "{ru.COMPILE_PATH}"]'))
        self.main = self.repo.commit("main")
        # The agent's snapshot: its own change to an unrelated crate, the same app inputs.
        self.repo.write("crates/leaf/src/lib.rs", "pub fn leaf() { /* work in progress */ }\n")
        self.snapshot = self.repo.commit("snapshot")
        self.config = ru.Config.load((self.repo.root / "validation/rust-unit-inputs.toml").read_text())
        self.key = ru.Keys(ru.Tree(self.snapshot, self.repo.root), self.config).key("app")
        self.passes = ["app aa::first", "app aa::second"]

    def tearDown(self):
        self.temporary.cleanup()

    def forge(self, receipt=None, log=None, inputs=None, status="success", run_commit=None, event="workflow_dispatch",
              prettyref="main", workflow=ru.COMPILE_WORKFLOW, job="compile", uploaded=True):
        receipt = receipt or {
            "schema": 1, "producer": "validation.rust_units", "crate": "app", "key": self.key,
            "commit": self.snapshot, "run": 41, "publisher": ru.JOB_COMPILE, "evidence_jobs": [ru.JOB_COMPILE],
            "listing": {"count": 2, "sha256": ru.digest_lines(sorted(self.passes))},
            "passed": self.passes, "failed": []}
        name = ru.receipt_name("app", receipt["key"])
        buffer = io.BytesIO()
        with zipfile.ZipFile(buffer, "w") as archive:
            archive.writestr("receipt.json", json.dumps(receipt))
        dispatched = {"id": self.COMPILE_ID, "source": "refs/compile/" + self.COMPILE_ID,
                      "commit": self.snapshot, "units": "app leaf", "units_scope": "workspace", "units_filter": ""}
        dispatched.update(inputs or {})
        if log is None:
            log = evidence_log(dict.fromkeys(self.passes, "PASS"), 0)
        upload = f"Artifact {name} has been successfully uploaded! Final size is 300 bytes.\n" if uploaded else ""
        responses = {
            "/actions/artifacts": [{"id": 7, "name": name, "run_id": 41, "expired": False,
                                    "size_in_bytes": len(buffer.getvalue())}],
            "/actions/runs/41": {"id": 41, "commit_sha": run_commit or self.main, "workflow_id": workflow,
                                 "trigger_event": event, "prettyref": prettyref,
                                 "event_payload": json.dumps({"inputs": dispatched, "ref": "refs/heads/" + prettyref})},
            "/actions/runs/41/jobs": [{"id": 601, "name": "compile", "status": status}],
            "/actions/artifacts/7/zip": buffer.getvalue(),
            "/actions/jobs/601/logs": (ReceiptAuthenticationTests.task(job, event) + log + upload).encode(),
        }

        class Forge:
            budget = 100

            def bytes(self, path, query=None, limit=0):
                value = responses[path]
                return value if isinstance(value, bytes) else json.dumps(value).encode()

            def get(self, path, query=None):
                return json.loads(self.bytes(path, query))

        return Forge()

    def workspace(self, commit=None):
        return ru.Keys(ru.Tree(commit or self.snapshot, self.repo.root), self.config).workspace_key()

    def history(self, forge, key=None, head=None):
        authenticator = ru.Authenticator(forge, current_run=99, config=self.config, repository=str(self.repo.root),
                                         workspace_key=self.workspace(head))
        return ru.history(forge, authenticator, "app", key or self.key)

    def adopted(self, forge):
        return self.history(forge)["passed"]

    def test_a_development_checks_passes_are_adopted_on_the_exact_key(self):
        found = self.history(self.forge())
        self.assertEqual(found["passed"], set(self.passes))
        # Its listing is the whole crate's, so the lane can skip the crate outright.
        self.assertTrue(ru.fully_passed(found["listings"], found["passed"]))

    def test_adoption_prints_that_the_pass_came_from_a_development_check(self):
        with mock.patch("builtins.print") as printed:
            self.history(self.forge())
        said = " ".join(str(call.args[0]) for call in printed.call_args_list)
        self.assertIn("adopted 2 passes from development check (compile) run 41 at " + self.snapshot[:12], said)

    def test_a_one_byte_input_change_makes_the_tests_run_again(self):
        self.repo.write("crates/core/src/lib.rs", "pub fn core() {}\n\n")
        changed = self.repo.commit("one byte")
        head_key = ru.Keys(ru.Tree(changed, self.repo.root), self.config).key("app")
        self.assertNotEqual(head_key, self.key)
        # The lane looks the head key up, under which the check published
        # nothing; a receipt that claims the new key for the checked snapshot
        # is refused by the key recomputed from that snapshot.
        forge = self.forge(receipt={
            "schema": 1, "producer": "validation.rust_units", "crate": "app", "key": head_key,
            "commit": self.snapshot, "run": 41, "publisher": ru.JOB_COMPILE, "evidence_jobs": [ru.JOB_COMPILE],
            "listing": None, "passed": self.passes, "failed": []})
        self.assertEqual(self.history(forge, key=head_key)["passed"], set())
        authenticator = ru.Authenticator(forge, current_run=99, config=self.config, repository=str(self.repo.root),
                                         workspace_key=self.workspace())
        with self.assertRaisesRegex(ru.NotAdopted, "key recomputed"):
            authenticator.authenticate(forge.get("/actions/artifacts")[0], "app", head_key)

    def test_a_check_of_another_workspace_is_refused_even_with_the_crates_key(self):
        # The snapshot differs from main only in leaf, which app does not depend
        # on: app's key is equal, but leaf's build scripts and tests ran in the
        # job that wrote app's evidence, so a head without that leaf cannot adopt it.
        self.assertEqual(ru.Keys(ru.Tree(self.main, self.repo.root), self.config).key("app"), self.key)
        self.assertNotEqual(self.workspace(self.main), self.workspace())
        self.assertEqual(self.history(self.forge(), head=self.main)["passed"], set())
        # Without a head workspace key (no head known) nothing from a check is adopted.
        authenticator = ru.Authenticator(self.forge(), current_run=99, config=self.config,
                                         repository=str(self.repo.root))
        self.assertEqual(ru.history(self.forge(), authenticator, "app", self.key)["passed"], set())

    def test_a_documentation_change_keeps_the_workspace_key(self):
        self.repo.write("manual/guide.md", "edited after the check\n")
        self.assertEqual(self.workspace(self.repo.commit("docs")), self.workspace())

    def test_a_receipt_for_a_commit_the_check_was_not_dispatched_on_is_refused(self):
        self.assertEqual(self.adopted(self.forge(inputs={"commit": self.main})), set())

    def test_a_package_scoped_check_is_not_adopted_by_the_workspace_lane(self):
        for scope in ("targeted", None):
            with self.subTest(scope=scope):
                self.assertEqual(self.adopted(self.forge(inputs={"units_scope": scope})), set())

    def test_a_compile_request_that_ran_a_command_is_refused(self):
        # A command could print any evidence line; only the trusted test steps may.
        self.assertEqual(self.adopted(self.forge(inputs={"command": "echo forged"})), set())

    def test_a_crate_the_check_did_not_name_is_refused(self):
        self.assertEqual(self.adopted(self.forge(inputs={"units": "leaf"})), set())

    def test_a_check_dispatched_from_another_branch_is_refused(self):
        # A branch's own compile.yml is not main's reviewed one.
        self.assertEqual(self.adopted(self.forge(prettyref="agent-branch")), set())
        self.assertEqual(self.adopted(self.forge(event="push")), set())

    def test_a_compile_workflow_other_than_the_snapshots_is_refused(self):
        self.repo.git("checkout", "-q", self.main)
        self.repo.write(ru.COMPILE_PATH, "name: Compile\n# changed on main after the snapshot\n")
        later_main = self.repo.commit("main moved compile.yml")
        self.assertEqual(self.adopted(self.forge(run_commit=later_main)), set())
        # main moving elsewhere does not matter.
        self.repo.write("manual/guide.md", "moved\n")
        self.assertEqual(self.adopted(self.forge(run_commit=self.repo.commit("doc"))), set())
        self.repo.git("checkout", "-q", self.main)
        self.repo.write("manual/guide.md", "moved\n")
        self.assertEqual(self.adopted(self.forge(run_commit=self.repo.commit("doc"))), set(self.passes))

    def test_a_cancelled_check_is_not_adopted(self):
        self.assertEqual(self.adopted(self.forge(status="cancelled")), set())
        self.assertEqual(self.adopted(self.forge(status="failure")), set(self.passes))

    def test_a_check_whose_log_shows_no_upload_or_whose_job_is_another_is_refused(self):
        self.assertEqual(self.adopted(self.forge(uploaded=False)), set())
        self.assertEqual(self.adopted(self.forge(job="impostor")), set())

    def test_a_receipt_naming_lane_jobs_is_refused(self):
        forged = {"schema": 1, "producer": "validation.rust_units", "crate": "app", "key": self.key,
                  "commit": self.snapshot, "run": 41, "publisher": ru.JOB_VERDICT,
                  "evidence_jobs": [ru.JOB_SHARD.format(index=1)], "listing": None,
                  "passed": self.passes, "failed": []}
        self.assertEqual(self.adopted(self.forge(receipt=forged)), set())

    def test_only_complete_frames_count_not_an_unfinished_invocations_checkpoints(self):
        checkpoint = "2026-11-12T10:00:00.2Z " + ru.EVIDENCE_PASS + json.dumps([self.passes[1]]) + "\n"
        log = evidence_log({self.passes[0]: "PASS"}, 0) + checkpoint
        self.assertEqual(self.adopted(self.forge(log=log)), {self.passes[0]})

    def test_a_forged_log_line_cannot_authenticate(self):
        forged = "nextest: " + json.dumps(evidence_log(dict.fromkeys(self.passes, "PASS"), 0)) + "\n"
        self.assertEqual(self.adopted(self.forge(log=forged)), set())


class DevelopmentCheckPlanTests(unittest.TestCase):
    def setUp(self):
        self.config = ru.Config.load(CONFIG + '\n[[serial_ignored]]\ncrate = "app"\ntests = ["slow::one"]\n')
        self.listing = listing(**{"app": [("t::a", False), ("t::b", False), ("slow::one", True)],
                                  "app::bin/app": [("m::c", False)]})
        self.keys = mock.Mock(units=["app", "core"], key=lambda crate: crate[0] * 64)

    def test_a_check_without_a_filter_runs_the_whole_crate_like_the_lane(self):
        plan = ru.devcheck_plan("a" * 40, ["app"], self.keys, self.listing, self.config, run=9)
        lane = ru.make_plan({"head": "a" * 40, "base": "a" * 40},
                            {"crates": {"app": {"key": "a" * 64, "passed": []}}}, self.listing, self.config, run=9)
        self.assertEqual(plan["crates"], lane["crates"])
        self.assertEqual((plan["shards"], plan["executor"]), (1, "shards"))

    def test_a_filtered_check_runs_only_what_it_named_and_keeps_the_crate_listing(self):
        matching = ru.filter_matches({"rust-suites": {"app": {"testcases": {
            "t::a": {"ignored": False, "filter-match": {"status": "matches"}},
            "t::b": {"ignored": False, "filter-match": {"status": "mismatch", "reason": "expression"}},
            "slow::one": {"ignored": True, "filter-match": {"status": "mismatch", "reason": "expression"}}}}}})
        self.assertEqual(matching, {"app t::a"})
        plan = ru.devcheck_plan("a" * 40, ["app"], self.keys, self.listing, self.config, run=9, matching=matching)
        self.assertEqual(plan["crates"]["app"]["remaining"], ["app t::a"])
        self.assertEqual(plan["crates"]["app"]["serial"], [])
        self.assertEqual(plan["crates"]["app"]["listing"]["count"], 4)
        plan["archive"] = {"bytes": 7, "sha256": "d" * 64}
        receipt = {"schema": 1, "run": 9, "head": "a" * 40, "shards": 1, "index": 1, "archive": "d" * 64,
                   "results": {"app": {"passed": ["app t::a"], "failed": [], "skipped": []}}}
        outcome, problems = ru.collect(plan, [receipt])
        made = ru.crate_receipt(plan, "app", outcome, 9, ru.JOB_COMPILE, [ru.JOB_COMPILE])
        self.assertEqual((made["passed"], made["publisher"], made["evidence_jobs"], problems),
                         (["app t::a"], "compile", ["compile"], []))

    def test_a_check_must_name_unit_crates_and_select_a_test(self):
        for text in ("", "nope", "app app"):
            with self.subTest(text=text), self.assertRaises(ru.UnitsError):
                ru.devcheck_crates(text, self.keys)
        with self.assertRaisesRegex(ru.UnitsError, "selects no test"):
            ru.devcheck_plan("a" * 40, ["app"], self.keys, self.listing, self.config, run=9, matching=set())

    def test_the_check_plan_states_its_archive_so_the_shard_accepts_it(self):
        with tempfile.TemporaryDirectory() as directory:
            archive = Path(directory) / "archive.tar.zst"
            archive.write_bytes(b"the check's archive")
            written = {}
            with mock.patch.object(ru.Config, "load", return_value=self.config), \
                    mock.patch.object(ru, "Tree", return_value=SimpleNamespace(commit="a" * 40)), \
                    mock.patch.object(ru, "Keys", return_value=self.keys), \
                    mock.patch.object(ru, "devcheck_crates", return_value=["app"]), \
                    mock.patch.object(ru, "read_json", return_value=self.listing), \
                    mock.patch.object(ru, "write_json", side_effect=lambda path, plan: written.update(plan)), \
                    mock.patch.object(ru, "summarize"):
                ru.command_devcheck_plan(SimpleNamespace(crates="app", listing="l", matching=None,
                                                         archive=archive, output="plan"))
            self.assertEqual(ru.require_archive(written, archive), written["archive"]["sha256"])
            archive.write_bytes(b"another build's archive")
            with self.assertRaises(ru.UnitsError):
                ru.require_archive(written, archive)


class CompileWorkflowContractTests(unittest.TestCase):
    """compile.yml's development check runs the lane shard's harness and nothing the request supplies."""

    @classmethod
    def setUpClass(cls):
        cls.compile = (ROOT / ru.COMPILE_PATH).read_text()
        cls.lane = (ROOT / ".forgejo/workflows/rust-units.yml").read_text()
        cls.config = ru.Config.load((ROOT / ru.CONFIG).read_text())
        cls.keys = ru.Keys(ru.Tree("HEAD", ROOT), cls.config)


    def test_the_compile_workflow_and_what_its_job_runs_before_the_tests_are_key_inputs(self):
        for path in (ru.COMPILE_PATH, ".github/actions/cargo-cache/action.yml", "scripts/ci-cargo-jobs",
                     ".github/actions/rust-native-deps/action.yml", ".github/actions/ffmpeg/action.yml",
                     ".github/actions/rust-toolchain/action.yml", ".github/actions/rust-toolchain/setup.sh"):
            self.assertTrue(ru.matches(path, tuple(self.config.harness)), path)
        cache = (ROOT / ".github/actions/cargo-cache/action.yml").read_text()
        for script in set(re.findall(r"scripts/[A-Za-z0-9_.-]+", cache)):
            self.assertTrue(ru.matches(script, tuple(self.config.harness)), script)

    def test_every_module_the_tools_import_from_the_snapshot_is_a_key_input(self):
        import ast
        seen, queue = set(), ["validation/__init__.py", "validation/rust_units.py"]
        while queue:
            path = queue.pop()
            if path in seen:
                continue
            seen.add(path)
            for node in ast.walk(ast.parse((ROOT / path).read_text())):
                names = ([alias.name for alias in node.names] if isinstance(node, ast.Import)
                         else [node.module] if isinstance(node, ast.ImportFrom) and node.module else [])
                for name in names:
                    if name.split(".")[0] == "validation":
                        module = ROOT / (name.replace(".", "/") + ".py")
                        queue.append(module.relative_to(ROOT).as_posix() if module.exists()
                                     else name.replace(".", "/") + "/__init__.py")
        for path in sorted(seen):
            self.assertTrue(ru.matches(path, tuple(self.config.harness)), path)

    def test_the_job_runs_its_steps_in_bash(self):
        self.assertIn("    defaults:\n      run:\n        shell: bash\n", self.compile)

    def test_the_memory_input_reaches_the_container_only_as_a_known_size(self):
        # ci-fleet boots the guest from the same memory input,
        # so the container size and the guest size cannot disagree, and no input
        # value can add a Docker flag to the options.
        size = ("${{ inputs.memory == '8' && '8g' || inputs.memory == '12' && '12g' "
                "|| inputs.memory == '16' && '16g' || '20g' }}")
        options, = re.findall(r"(?m)^      options: (.*)$", self.compile)
        self.assertEqual(options, f"--memory {size} --memory-swap {size} --cpus 4 --cpuset-cpus 0-3 "
                                  "--pids-limit 4096")
        self.assertIn('case "$MEMORY" in ""|8|12|16|20) ;;', self.compile)
        self.assertIn("      memory:\n", self.compile)
        self.assertIn("Report the build's memory use", self.compile)

    def test_a_check_reads_crate_sources_from_a_fresh_cargo_home(self):
        step = self.compile.split("      - name: Use a fresh Cargo home for crate sources\n", 1)[1]
        step = step.split("      - ", 1)[0]
        self.assertIn('echo "CARGO_HOME=$home" >> "$GITHUB_ENV"', step)
        # No Cargo configuration from outside the checkout, and no compiler wrapper.
        self.assertIn('"$dir/.cargo/config.toml"', step)
        self.assertIn('echo "RUSTC_WRAPPER=" >> "$GITHUB_ENV"', step)
        # After the cache action, which would otherwise point Cargo at the shared cache disk.
        self.assertLess(self.compile.index("uses: ./.github/actions/cargo-cache\n"),
                        self.compile.index("Use a fresh Cargo home for crate sources"))

    def test_the_job_policy_and_profile_still_match(self):
        self.assertIn("\n  compile:\n    name: compile\n", self.compile)
        self.assertIn("runs-on: [ci-fleet-plurx-compile-v1]", self.compile)
        self.assertEqual(ru.JOB_COMPILE, "compile")

    def test_the_check_uses_the_lane_shards_image_nextest_and_harness(self):
        image = re.search(r"noirr/plurx-ci@sha256:[0-9a-f]{64}", self.lane).group(0)
        self.assertIn(image, self.compile)
        for pin in (f'NEXTEST_VERSION: "{ru.NEXTEST_VERSION}"',
                    re.search(r"NEXTEST_SHA256: [0-9a-f]{64}", self.lane).group(0),
                    'RUST_MIN_STACK: "8388608"', "PLURX_BOUND_FFPROBE: /usr/local/lib/plurx/ffprobe",
                    "python3 -m validation.rust_units shard --archive target/rust-units/archive.tar.zst "
                    "--index 1 --threads 4",
                    "--workspace-remap . --profile ci --run-ignored all --message-format json",
                    # The shard refuses a plan that does not state its archive.
                    "--listing target/rust-units/listing.json --archive target/rust-units/archive.tar.zst"):
            self.assertIn(pin, self.compile)
        self.assertIn("plan --listing target/rust-units/listing.json \\\n"
                      "            --archive target/rust-units/archive.tar.zst", self.lane)

    def test_a_check_never_runs_the_requested_command(self):
        command = self.compile.split("      - name: Run the command\n", 1)[1].split("      - ", 1)[0]
        self.assertIn("if: ${{ inputs.command != '' }}", command)
        self.assertIn('[ -z "$COMMAND" ]', self.compile)

    def test_targeted_checks_limit_cargo_packages_before_nextest_filters_the_archive(self):
        build = self.compile.split("      - name: Build the named crates' tests into one nextest archive", 1)[1]
        build = build.split("      - name:", 1)[0]
        self.assertIn('packages+=(--package "$crate")', build)
        self.assertIn('RUST_MIN_STACK=33554432 cargo nextest archive --locked "${packages[@]}"', build)
        self.assertIn("-E \"$filter\"", build)

    def test_workspace_checks_build_the_archive_the_lane_builds(self):
        # A workspace receipt is adoptable, so its tests must be compiled as the lane compiles
        # them: the same packages, Cargo features (plurxd/cluster) and compiler stack.
        lane = re.search(r"\n\s*(RUST_MIN_STACK=\d+) cargo nextest archive --locked (--workspace[^\\\n]*?)\s*\\\n",
                         self.lane)
        stack, selector = lane.group(1), lane.group(2).split()
        build = self.compile.split("      - name: Build the named crates' tests into one nextest archive", 1)[1]
        build = build.split("      - name:", 1)[0]
        self.assertIn(f"workspace) packages=({' '.join(selector)}) ;;", build)
        self.assertIn(f'{stack} cargo nextest archive --locked "${{packages[@]}}"', build)

    def test_targeted_checks_build_each_named_crate_with_the_lanes_features(self):
        # The lane builds every crate with LANE_FEATURES. A targeted check cannot name
        # plurxd/cluster without plurxd, so it names each crate's own features that
        # LANE_FEATURES turn on; without them split crates' lib tests do not compile
        # (plurx_core::cluster::membership is behind hiqlite-store; compile run 17635).
        lane = re.search(r"cargo nextest archive --locked (--workspace[^\\\n]*?)\s*\\\n", self.lane)
        words = lane.group(1).split()
        self.assertEqual(tuple(words[i + 1] for i, w in enumerate(words) if w == "--features"),
                         ru.LANE_FEATURES)
        build = self.compile.split("      - name: Build the named crates' tests into one nextest archive", 1)[1]
        targeted = build.split("      - name:", 1)[0].split("            targeted)\n", 1)[1].split(";;", 1)[0]
        self.assertIn('features="$(python3 -m validation.rust_units devcheck-features --crates "$UNITS")"',
                      targeted)
        self.assertIn('for feature in $features; do packages+=(--features "$feature"); done', targeted)
        crates = ru.workspace(ru.Tree("HEAD", ROOT))
        on = ru.activated_features(crates, excluded=self.config.excluded)
        # The cluster root, and what the other members' dev-dependencies unify in
        # (claim_verdict_property.rs is cfg(feature = "fixtures")).
        self.assertEqual(on["plurx-core"], {"hiqlite-store", "fixtures", "scratch-fault-injection"})
        for crate in ("plurxd-http", "plurxd-media-core", "plurxd-admission", "plurxd-cluster"):
            self.assertEqual(on[crate], {"cluster", "test-support"}, crate)
        self.assertEqual(on["plurxd"], {"cluster"})
        # plurx-cluster-check is excluded from the lane, so its validation features are not.
        self.assertIn("plurx-cluster-check", self.config.excluded)
        self.assertNotIn("cluster-validation", on["plurx-core"])
        self.assertEqual(ru.devcheck_features(crates, ["plurx-core", "plurxd-media-core"], self.config.excluded),
                         ["plurx-core/fixtures", "plurx-core/hiqlite-store", "plurx-core/scratch-fault-injection",
                          "plurxd-admission/cluster", "plurxd-admission/test-support",
                          "plurxd-base/cluster", "plurxd-base/test-support",
                          "plurxd-cluster/cluster", "plurxd-cluster/test-support",
                          "plurxd-media-core/cluster", "plurxd-media-core/test-support",
                          "plurxd-media/test-support",
                          "plurxd-playback/cluster", "plurxd-playback/test-support",
                          "plurxd-telemetry/cluster", "plurxd-telemetry/test-support"])
        # A crate with no cluster feature forwards nothing to plurx-core, so its direct
        # member dependencies get the lane's features by name, or its tests would build
        # plurx-core without hiqlite-store.
        for crate in ("plurxd-media", "plurx-support", "plurx-compat-plex"):
            self.assertNotIn("cluster", crates[crate].features, crate)
            self.assertTrue({"plurx-core/hiqlite-store", "plurx-core/fixtures"}
                            <= set(ru.devcheck_features(crates, [crate], self.config.excluded)), crate)
        out = io.StringIO()
        with mock.patch("sys.stdout", out):
            self.assertEqual(ru.main(["devcheck-features", "--crates", "plurx-support"]), 0)
        self.assertEqual(out.getvalue().split(),
                         ["plurx-core/fixtures", "plurx-core/hiqlite-store", "plurx-core/scratch-fault-injection"])

    def test_a_targeted_check_names_direct_member_dependencies_by_key(self):
        def crate(name, features=None, aliases=None, deps=None):
            made = ru.Crate(name, f"crates/{name}")
            made.features, made.aliases = features or {}, aliases or {}
            for kind, members in (deps or {}).items():
                made.deps[kind] = set(members)
            return made
        crates = {
            "plurxd": crate("plurxd", {"cluster": ["core/store"]}, {"core": "plurx-core"},
                            {"normal": ["plurx-core"]}),
            "plurx-core": crate("plurx-core", {"store": []}),
            "leaf": crate("leaf", {"testing": []}, {"core-renamed": "plurx-core", "gen": "codegen"},
                          {"dev": ["plurx-core"], "build": ["codegen"]}),
            "codegen": crate("codegen", {"store": []}, deps={"normal": []}),
            "top": crate("top", aliases={"leaf": "leaf"}, deps={"normal": ["leaf"]}),
        }
        crates["codegen"].requests = set()
        # The lane turns on plurx-core/store; leaf reaches plurx-core by its renamed key,
        # its build-dependency is left alone, and top names only its direct member.
        self.assertEqual(ru.devcheck_features(crates, ["leaf"], ()), ["core-renamed/store"])
        self.assertEqual(ru.devcheck_features(crates, ["top"], ()), [])

    def test_the_feature_walk_follows_member_features_only(self):
        def crate(name, features, aliases=None):
            made = ru.Crate(name, f"crates/{name}")
            made.features, made.aliases = features, aliases or {}
            return made
        crates = {
            "plurxd": crate("plurxd", {"cluster": ["dep:hiqlite", "core/store", "app/cluster", "extra"],
                                       "extra": ["app?/more"], "idle": ["app/never"]},
                            {"core": "plurx-core", "app": "plurxd-app"}),
            "plurx-core": crate("plurx-core", {"store": ["dep:openraft", "hiqlite/x"], "unused": [],
                                               "fixtures": [], "validation": []}),
            "plurxd-app": crate("plurxd-app", {"cluster": ["core/store"], "more": [], "never": []},
                                {"core": "plurx-core"}),
            "checker": crate("checker", {}, {"core": "plurx-core"}),
        }
        # A member's dependency spec features unify in, unless the member is excluded;
        # an implicit feature its table does not define (`hiqlite`) activates nothing.
        crates["plurxd-app"].requests = {("plurx-core", "fixtures"), ("plurx-core", "default")}
        crates["checker"].requests = {("plurx-core", "validation")}
        self.assertEqual(ru.activated_features(crates, excluded=("checker",)), {
            "plurxd": {"cluster", "extra"}, "plurx-core": {"store", "fixtures"}, "plurxd-app": {"cluster", "more"}})
        self.assertIn("validation", ru.activated_features(crates)["plurx-core"])
        with self.assertRaises(ru.UnitsError):
            ru.activated_features(crates, ("plurxd/absent",))

    def test_workspace_receipts_do_not_use_the_fallback_compiler_cache(self):
        step = self.compile.split("        id: compiler-cache\n", 1)[1].split("        run: |", 1)[0]
        self.assertIn("inputs.units_scope != 'workspace' && steps.cargo-cache.outputs.compiler-cache-dir", step)
        cache = self.compile.split("        uses: ./.github/actions/cargo-cache\n", 1)[1].split("      - ", 1)[0]
        self.assertIn("compiler-cache: ${{ inputs.units_scope != 'workspace' }}", cache)

    def test_evidence_workflows_never_opt_in_to_the_compiler_cache(self):
        # Their checks refuse RUSTC_WRAPPER (require_unmodified_cargo_environment).
        for name in ("ci.yml", "rust-units.yml", "main-fast-lane.yml", "store-shards.yml"):
            text = (ROOT / ".forgejo/workflows" / name).read_text()
            self.assertNotIn("compiler-cache:", text, name)

    def test_the_check_publishes_a_receipt_for_every_unit_crate_under_the_lanes_name(self):
        published = re.findall(r"name: rust-units-([a-z0-9-]+)-\$\{\{ steps\.units\.outputs\.key_", self.compile)
        # One receipt shares its step with a command's artifacts (compile.yml says why).
        shared = re.findall(r"name: \$\{\{ inputs\.artifacts != '' && format\('compile-\{0\}', inputs\.id\) \|\| "
                            r"format\('rust-units-([a-z0-9-]+)-\{0\}', steps\.units\.outputs\.key_([a-z0-9_]+)\) \}\}",
                            self.compile)
        self.assertEqual([crate.replace("-", "_") for crate, _ in shared], [key for _, key in shared])
        self.assertEqual(len(shared), 1)
        published += [crate for crate, _ in shared]
        self.assertEqual(sorted(published), self.keys.units)
        # That is safe only while a request cannot be both, and only before the
        # step that fails a check, so a failing check still publishes every receipt.
        check = self.compile.split("      - name: Check the request\n", 1)[1].split("        run: |\n", 1)[1]
        check = textwrap.dedent(check.split("\n      - ", 1)[0])
        request = {"ID": "20261226T000000Z-0123abc-0123ab", "SOURCE": "refs/compile/20261226T000000Z-0123abc-0123ab",
                   "COMMIT": "a" * 40, "UNITS_SCOPE": "workspace", "UNITS_FILTER": "", "COMMAND": "", "ARTIFACTS": "",
                   "UNITS": "", "MEMORY": ""}
        for allowed, asked in ((True, {"UNITS": "plurx-plex"}), (True, {"COMMAND": "true", "ARTIFACTS": "Cargo.toml"}),
                               (False, {"UNITS": "plurx-plex", "COMMAND": "true"}),
                               (False, {"UNITS": "plurx-plex", "ARTIFACTS": "Cargo.toml"}),
                               (False, {"UNITS": "plurx-plex", "COMMAND": "true", "ARTIFACTS": "Cargo.toml"}),
                               (False, {})):
            with self.subTest(asked=asked):
                done = subprocess.run(["bash", "-eo", "pipefail", "-c", check], capture_output=True,
                                      env={"PATH": os.environ["PATH"], **request, **asked})
                self.assertEqual(done.returncode == 0, allowed, done.stderr)
        self.assertLess(self.compile.rindex("/upload-artifact@"),
                        self.compile.index("- name: Require every named test to pass"))
        self.assertEqual(self.compile.count("inputs.units_scope == 'workspace' && steps.units.outputs.key_"),
                         len(published))
        # Upload only after the run step finished: a cancelled or killed check publishes nothing.
        self.assertIn("steps.units-run.outcome == 'success'", self.compile)

    def test_the_docs_describe_the_rules_the_code_enforces(self):
        guide = (ROOT / "docs/ci/RUST-UNIT-DEV-CHECKS.md").read_text()
        fanout = (ROOT / "docs/ci/RUST-UNIT-FANOUT.md").read_text()
        self.assertIn("## 4a. Development checks count", fanout)
        self.assertIn("RUST-UNIT-DEV-CHECKS.md", fanout)
        inputs = (ROOT / "docs/ci/RUST-UNIT-KEYS.md").read_text()
        self.assertIn("`compile.yml` ([§4a](RUST-UNIT-FANOUT.md#4a-development-checks-count))", inputs)
        # The phrase a lane's select log prints, so a reader can find the evidence.
        self.assertIn("adopted N passes from development check\n(compile) run R", guide)
        self.assertIn('"development check (compile) run"', (ROOT / "validation/rust_units.py").read_text())
        for script in ("ci-cargo-jobs", "ci-require-disk", "ci-runner-cache-audit", "ci-cache-prune",
                       "ci-cargo-cache-prepare"):
            self.assertIn(script, guide)
            self.assertIn(f"scripts/{script}", self.config.harness)
        self.assertIn("retention-days: 14", self.compile)
        self.assertIn("14-day retention", guide)


class PlanTests(unittest.TestCase):
    def setUp(self):
        self.config = ru.Config.load(CONFIG + '\n[[serial_ignored]]\ncrate = "app"\ntests = ["slow::one"]\n')
        self.selection = {"head": "a" * 40, "base": "b" * 40}
        self.listing = listing(**{"app": [("t::a", False), ("t::b", False), ("slow::one", True),
                                          ("other::ignored", True)],
                                  "app::bin/app": [("m::c", False)],
                                  "core": [("c::d", False)]})

    def test_adopted_passes_are_not_planned_and_serial_ignored_tests_are(self):
        pending = {"crates": {"app": {"key": "1" * 64, "passed": ["app t::a"]}}}
        plan = ru.make_plan(self.selection, pending, self.listing, self.config, run=5)
        app = plan["crates"]["app"]
        self.assertEqual(app["remaining"], ["app t::b", "app::bin/app m::c"])
        self.assertEqual(app["serial"], ["app slow::one"])
        self.assertEqual(app["listing"]["count"], 4)
        self.assertEqual(plan["shards"], 1)
        self.assertNotIn("core", plan["crates"])

    def test_only_a_plan_needing_two_or_more_shards_fans_out_as_one(self):
        pending = {"crates": {"app": {"key": "1" * 64, "passed": []}}}
        small = ru.make_plan(self.selection, pending, self.listing, self.config, run=5, fanout=True)
        self.assertEqual((small["shards"], small["executor"]), (1, "shards"))
        with unittest.mock.patch.object(ru, "TESTS_PER_SHARD", 1):
            classic = ru.make_plan(self.selection, pending, self.listing, self.config, run=5)
            fanned = ru.make_plan(self.selection, pending, self.listing, self.config, run=5, fanout=True)
        self.assertEqual((classic["shards"], classic["executor"]), (3, "shards"))
        self.assertEqual((fanned["shards"], fanned["executor"]), (1, "fanout"))
        self.assertEqual(fanned["crates"], classic["crates"])

    def test_ignored_cases_outside_required_ids_do_not_create_gate_failures(self):
        plan = ru.make_plan(self.selection, {"crates": {"app": {"key": "1" * 64, "passed": []}}},
                            self.listing, self.config, run=5)
        required = plan["crates"]["app"]["remaining"] + plan["crates"]["app"]["serial"]
        self.assertNotIn("app other::ignored", required)
        self.assertIn("app slow::one", required)
        plan["archive"] = {"bytes": 7, "sha256": "d" * 64}
        receipt = {"schema": 1, "run": 5, "head": plan["head"], "shards": 1, "index": 1, "archive": "d" * 64,
                   "results": {"app": {"passed": required, "failed": [], "skipped": []}}}
        outcome, problems = ru.collect(plan, [receipt])
        self.assertEqual(problems, [])
        self.assertTrue(all(outcome[test] == "passed" for test in required))
        result = workflow_gate(SHARDS="[1]")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_malformed_listing_and_missing_pending_crate_cannot_become_zero_work(self):
        pending = {"crates": {"app": {"key": "1" * 64, "passed": []}}}
        for document in ({}, {"rust-suites": None}, {"rust-suites": []}, {"rust-suites": {}},
                         listing(other=[]), {"rust-suites": {"app": {}}},
                         {"rust-suites": {"app": {"testcases": []}}},
                         {"rust-suites": {"app": {"testcases": {"case": {}}}}},
                         {"rust-suites": {"app": {"testcases": {"case": {"ignored": "false"}}}}}):
            with self.subTest(document=document), self.assertRaises(ru.UnitsError):
                ru.make_plan(self.selection, pending, document, self.config, run=5)

    def test_explicit_zero_test_and_filtered_suites_remain_valid_zero_work(self):
        config = ru.Config.load(CONFIG)
        pending = {"crates": {"app": {"key": "1" * 64, "passed": []}}}
        for document in (listing(app=[]), {"rust-suites": {"app": {"testcases": {
                "excluded": {"ignored": False, "filter-match": {"status": "mismatch", "reason": "default-filter"}}
        }}}}):
            with self.subTest(document=document):
                plan = ru.make_plan(self.selection, pending, document, config, run=5)
                self.assertEqual(plan["crates"]["app"]["listing"]["count"], 0)
                self.assertEqual(plan["crates"]["app"]["remaining"], [])
                self.assertEqual(plan["crates"]["app"]["serial"], [])

    def test_filters_select_exactly_the_remaining_tests(self):
        pending = {"crates": {"app": {"key": "1" * 64, "passed": ["app t::a"]}}}
        plan = ru.make_plan(self.selection, pending, self.listing, self.config, run=5)
        self.assertEqual(plan["filters"],
                         ["binary_id(=app) & (test(=t::b)) | binary_id(=app::bin/app)"])

    def test_large_selections_split_into_bounded_filter_arguments(self):
        names = [f"module::case_{i:05}_" + "x" * 60 for i in range(4000)]
        suites = {"plurxd::bin/plurxd": {name: False for name in names + ["extra"]}}
        expressions = ru.filter_expressions([f"plurxd::bin/plurxd {n}" for n in names], suites)
        self.assertGreater(len(expressions), 1)
        self.assertTrue(all(len(e) <= ru.MAX_FILTER_BYTES for e in expressions))
        mentioned = re.findall(r"test\(=([^)]*)\)", " ".join(expressions))
        self.assertEqual(sorted(mentioned), sorted(names))

    def test_tests_the_default_filter_excludes_are_not_planned(self):
        listing = self.listing
        listing["rust-suites"]["app"]["testcases"]["child::body"] = {
            "ignored": False, "filter-match": {"status": "mismatch", "reason": "default-filter"}}
        pending = {"crates": {"app": {"key": "1" * 64, "passed": []}}}
        plan = ru.make_plan(self.selection, pending, listing, self.config, run=5)
        self.assertNotIn("app child::body", plan["crates"]["app"]["remaining"])
        self.assertEqual(plan["crates"]["app"]["listing"]["count"], 4)

    def test_a_reads_only_change_plans_just_the_declared_readers(self):
        config = ru.Config.load(CONFIG + '\n[[dynamic]]\ncrate = "app"\nfile = "x.rs"\nfunction = "f"\n'
                                'reads = ["manual/**"]\ntests = ["t::b"]\nreason = "r"\n')
        pending = {"crates": {"app": {"key": "1" * 64, "passed": [], "only": ["t::b"]}}}
        plan = ru.make_plan(self.selection, pending, self.listing, config, run=5)
        self.assertEqual(plan["crates"]["app"]["remaining"], ["app t::b"])
        self.assertEqual(plan["crates"]["app"]["serial"], [])

    def test_a_declared_reader_that_does_not_exist_fails_the_plan(self):
        config = ru.Config.load(CONFIG + '\n[[dynamic]]\ncrate = "app"\nfile = "x.rs"\nfunction = "f"\n'
                                'reads = ["manual/**"]\ntests = ["t::gone"]\nreason = "r"\n')
        pending = {"crates": {"app": {"key": "1" * 64, "passed": [], "only": ["t::gone"]}}}
        with self.assertRaises(ru.UnitsError):
            ru.make_plan(self.selection, pending, self.listing, config, run=5)

    def test_shard_count_follows_the_selection(self):
        self.assertEqual(ru.shard_count(1), 1)
        self.assertEqual(ru.shard_count(ru.TESTS_PER_SHARD), 1)
        self.assertEqual(ru.shard_count(ru.TESTS_PER_SHARD + 1), 2)
        self.assertEqual(ru.shard_count(10 ** 6), ru.MAX_SHARDS)

    def test_a_full_run_is_planned_in_shards_of_about_seven_hundred_tests(self):
        # The whole unit suite on 2026-12-02. A shard is what a timeout or a
        # lost runner costs, so the cap must not be what sizes a full run.
        full = 10_494
        count = ru.shard_count(full)
        self.assertEqual(count, 15)
        self.assertLess(count, ru.MAX_SHARDS)
        self.assertLessEqual(full / count, ru.TESTS_PER_SHARD)


class VerdictTests(unittest.TestCase):
    plan = {"run": 9, "shards": 2, "head": "a" * 40, "base": "b" * 40,
            "archive": {"bytes": 7, "sha256": "d" * 64}, "crates": {
        "app": {"key": "1" * 64, "listing": {"count": 3, "sha256": "2" * 64}, "adopted": [],
                "remaining": ["app t::a", "app t::b"], "serial": ["app s::c"]}}}

    def receipt(self, index, passed=(), failed=()):
        return {"schema": 1, "run": 9, "shards": 2, "head": "a" * 40, "index": index, "archive": "d" * 64,
                "results": {"app": {"passed": list(passed), "failed": list(failed), "skipped": []}}}

    def test_complete_coverage_has_no_problems(self):
        outcome, problems = ru.collect(self.plan, [self.receipt(1, ["app t::a", "app s::c"]),
                                                   self.receipt(2, failed=["app t::b"])])
        self.assertEqual(problems, [])
        self.assertEqual(outcome["app t::b"], "failed")

    def test_all_actual_planned_passes_allow_the_strict_gate(self):
        outcome, problems = ru.collect(self.plan, [self.receipt(1, ["app t::a", "app s::c"]),
                                                   self.receipt(2, ["app t::b"])])
        self.assertEqual(problems, [])
        self.assertEqual(set(outcome.values()), {"passed"})
        result = workflow_gate(COMPLETE="true", FAILURES="false")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_all_skipped_and_mixed_pass_skipped_cases_cannot_authorize(self):
        for first_passes in ([], ["app t::a"]):
            with self.subTest(first_passes=first_passes):
                first = self.receipt(1, first_passes)
                first["results"]["app"]["skipped"] = sorted({"app t::a", "app s::c"} - set(first_passes))
                second = self.receipt(2)
                second["results"]["app"]["skipped"] = ["app t::b"]
                outcome, problems = ru.collect(self.plan, [first, second])
                self.assertTrue(problems)
                self.assertEqual(outcome["app t::b"], "skipped")
                # There are no FAILs, but the required positive coverage is incomplete.
                self.assertNotEqual(workflow_gate(COMPLETE="false", FAILURES="false").returncode, 0)

    def test_a_missing_shard_is_reported_and_its_tests_are_missing(self):
        _outcome, problems = ru.collect(self.plan, [self.receipt(1, ["app t::a"])])
        self.assertEqual(len(problems), 2)

    def test_a_test_run_twice_is_an_integrity_failure(self):
        with self.assertRaises(ru.UnitsError):
            ru.collect(self.plan, [self.receipt(1, ["app t::a"]), self.receipt(2, ["app t::a"])])

    def test_a_receipt_is_held_to_the_archive_the_verdicts_plan_states(self):
        """A shard that ran another archive (a re-run archive job replaced it) is not this plan's."""
        other = self.receipt(2, ["app t::b"])
        for archive in ("e" * 64, None):
            with self.subTest(archive=archive):
                other["archive"] = archive
                with self.assertRaisesRegex(ru.UnitsError, "ran from archive"):
                    ru.collect(self.plan, [self.receipt(1, ["app t::a", "app s::c"]), other])
        del other["archive"]
        with self.assertRaisesRegex(ru.UnitsError, "ran from archive"):
            ru.collect(self.plan, [self.receipt(1, ["app t::a", "app s::c"]), other])
        unstated = {key: value for key, value in self.plan.items() if key != "archive"}
        with self.assertRaisesRegex(ru.UnitsError, "does not state its archive"):
            ru.collect(unstated, [self.receipt(1, ["app t::a", "app s::c"])])

    def shard_forge(self, logs, statuses=None, job="shard"):
        """The forge as the verdict sees its own run: shard jobs by index, and their logs."""
        task = (f"2026-11-12T10:00:00.0Z Runner 1f (version:v13.2.0) received task 77 of job {job}, "
                "triggered by event: workflow_dispatch\n")
        responses = {"/actions/runs/9": {"id": 9, "workflow_id": "rust-units.yml"},
                     "/actions/runs/9/jobs": [
                         {"id": 600 + index, "name": ru.JOB_SHARD.format(index=index) + f" ({index})",
                          "status": (statuses or {}).get(index, "failure")} for index in logs]}
        for index, log in logs.items():
            responses[f"/actions/jobs/{600 + index}/logs"] = (task + log).encode()

        class Forge:
            def bytes(self, path, query=None, limit=0):
                if path not in responses:
                    raise ru.NotAdopted(f"HTTP 404 at {path}")
                value = responses[path]
                return value if isinstance(value, bytes) else json.dumps(value).encode()

            def get(self, path, query=None):
                return json.loads(self.bytes(path, query))

        return Forge()

    @staticmethod
    def checkpoints(*tests):
        return "".join(f"2026-11-12T10:00:00.2Z {ru.EVIDENCE_PASS}{json.dumps([test])}\n" for test in tests)

    def claimed(self, forge, indexes=(2,), known=frozenset({"app t::a"})):
        return ru.checkpointed_passes(forge, self.plan, list(indexes), set(known), ru.Config.load(CONFIG))

    def test_a_killed_shards_checkpoints_are_claimed_from_its_log(self):
        log = self.checkpoints("app t::b", "app t::a", "app t::outside")
        # Planned and not already reported by a shard's own receipt; nothing else.
        self.assertEqual(self.claimed(self.shard_forge({2: log})), {2: {"app t::b": "passed"}})
        # A shard that finished but whose receipt was lost: its frame's failure is a failure.
        frame = evidence_log({"app t::b": "FAIL", "app s::c": "PASS", "app t::a": "FAIL"}, 100)
        self.assertEqual(self.claimed(self.shard_forge({2: frame})),
                         {2: {"app t::b": "failed", "app s::c": "passed"}})

    def test_a_shard_receipts_outcome_is_never_replaced_by_another_shards_log(self):
        # Shard 1's own receipt failed t::a; shard 2's log claims it passed.
        forge = self.shard_forge({2: self.checkpoints("app t::a", "app t::b")})
        receipt, _log = self.verdict([self.receipt(1, failed=["app t::a"])], forge)
        self.assertEqual((receipt["passed"], receipt["failed"]), (["app t::b"], ["app t::a"]))

    def test_reading_shard_logs_can_never_cost_the_receipts(self):
        class Broken:
            def get(self, path, query=None):
                return ["not a job"] if path.endswith("/jobs") else {"id": 9, "workflow_id": "rust-units.yml"}

            def bytes(self, path, query=None, limit=0):
                raise RuntimeError("unexpected")

        receipt, log = self.verdict([self.receipt(1, ["app t::a"])], Broken())
        self.assertEqual(receipt["passed"], ["app t::a"])
        self.assertIn("complete=false", log)
        with mock.patch.object(ru, "checkpointed_passes", side_effect=RuntimeError("boom")):
            receipt, log = self.verdict([self.receipt(1, ["app t::a"])], self.shard_forge({}))
        self.assertEqual(receipt["passed"], ["app t::a"])
        self.assertIn("shard logs not read (RuntimeError: boom)", log)
        # Past its time bound the verdict stops reading logs and publishes what it has.
        ticks = iter([0, ru.LOG_CLAIM_SECONDS + 1, ru.LOG_CLAIM_SECONDS + 2])
        forge = self.shard_forge({2: self.checkpoints("app t::b")})
        self.assertEqual(ru.checkpointed_passes(forge, self.plan, [2], set(), ru.Config.load(CONFIG),
                                                clock=lambda: next(ticks)), {})

    def test_a_shard_log_that_cannot_be_trusted_claims_nothing_and_costs_nothing(self):
        good = self.checkpoints("app t::b")
        for forge in (self.shard_forge({2: good}, statuses={2: "cancelled"}),     # not a terminal result
                      self.shard_forge({2: good}, statuses={2: "running"}),
                      self.shard_forge({2: good}, job="verdict"),                 # not the stage's shard job
                      self.shard_forge({2: good + good}),                         # a repeated checkpoint
                      self.shard_forge({}),                                       # the job never existed
                      self.shard_forge({2: evidence_log({"app t::b": "PASS"}, 0) + good})):  # contradicts itself
            with self.subTest(forge=forge):
                self.assertEqual(self.claimed(forge), {})
        # One unreadable shard does not take another shard's checkpoints with it.
        plan = {**self.plan, "shards": 3}
        forge = self.shard_forge({2: good, 3: self.checkpoints("app s::c")}, statuses={2: "cancelled"})
        self.assertEqual(ru.checkpointed_passes(forge, plan, [2, 3], set(), ru.Config.load(CONFIG)),
                         {3: {"app s::c": "passed"}})

    def verdict(self, receipts, forge=None):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "plan.json").write_text(json.dumps(self.plan))
            for receipt in receipts:
                target = root / "shards" / str(receipt["index"]) / "receipt.json"
                target.parent.mkdir(parents=True)
                target.write_text(json.dumps(receipt))
            (root / "shards").mkdir(exist_ok=True)
            environment = {"GITHUB_TOKEN": "token"} if forge else {}
            arguments = mock.MagicMock(plan=root / "plan.json", receipts=root / "shards", output=root / "out")
            with mock.patch.object(ru, "STATE", root / "state"), mock.patch.dict(os.environ, environment), \
                    mock.patch.object(ru, "forge_from_environment", return_value=forge), \
                    mock.patch.object(ru, "CONFIG", root / "config.toml"), \
                    mock.patch("sys.stdout", io.StringIO()) as out:
                os.environ.pop("GITHUB_OUTPUT", None)
                os.environ.pop("GITHUB_STEP_SUMMARY", None)
                if not forge:
                    os.environ.pop("GITHUB_TOKEN", None)
                (root / "config.toml").write_text(CONFIG)
                ru.command_verdict(arguments)
            return json.loads((root / "out" / "app" / "receipt.json").read_text()), out.getvalue()

    def test_the_verdict_publishes_a_killed_shards_passes_and_stays_incomplete(self):
        forge = self.shard_forge({2: self.checkpoints("app t::b")})
        receipt, log = self.verdict([self.receipt(1, ["app t::a"])], forge)
        self.assertEqual(receipt["passed"], ["app t::a", "app t::b"])
        self.assertEqual(receipt["evidence_jobs"], [ru.JOB_SHARD.format(index=1), ru.JOB_SHARD.format(index=2)])
        # The run is still missing a shard and a test: it stays red.
        self.assertIn("complete=false", log)
        self.assertIn("1 of the passed tests ran in shards that left no receipt", log)

    def test_a_workspace_scope_verdict_proves_only_what_its_shards_reported(self):
        self.plan = {**self.plan, "scope": "workspace", "adopt": True, "units": ["app"], "adopted_crates": {}}
        written, original = [], ru.workspace_receipt

        def record(*arguments):
            written.append(original(*arguments))
            return written[-1]

        forge = self.shard_forge({2: self.checkpoints("app t::b")})
        with mock.patch.object(ru, "workspace_receipt", side_effect=record):
            receipt, log = self.verdict([self.receipt(1, ["app t::a"])], forge)
        # The killed shard's checkpoint is published for later runs, not counted here.
        self.assertEqual(receipt["passed"], ["app t::a", "app t::b"])
        self.assertEqual(written[0]["crates"]["app"]["passed"], ["app t::a"])
        self.assertEqual(written[0]["run"], self.plan["run"])
        self.assertIn("workspace_receipt=rust-units-workspace-%d" % self.plan["run"], log)
        # A run with a failed test writes none: its failures take the upload step.
        written.clear()
        with mock.patch.object(ru, "workspace_receipt", side_effect=record):
            _receipt, log = self.verdict([self.receipt(1, ["app t::a"]), self.receipt(2, [], ["app t::b"])])
        self.assertEqual(written, [])
        self.assertIn("failures=true", log)
        self.assertNotIn("workspace_receipt=", log)
        # A selected-scope plan writes none.
        self.plan = {k: v for k, v in self.plan.items() if k not in ("scope", "adopt", "units", "adopted_crates")}
        with mock.patch.object(ru, "workspace_receipt", side_effect=record):
            _receipt, log = self.verdict([self.receipt(1, ["app t::a"])])
        self.assertEqual(written, [])
        self.assertNotIn("workspace_receipt=", log)

    def test_the_verdict_names_only_the_shards_whose_logs_hold_evidence(self):
        # Shard 2 was never picked up: naming it would void shard 1's passes at adoption.
        receipt, log = self.verdict([self.receipt(1, ["app t::a"])], self.shard_forge({}))
        self.assertEqual(receipt["passed"], ["app t::a"])
        self.assertEqual(receipt["evidence_jobs"], [ru.JOB_SHARD.format(index=1)])
        self.assertIn("complete=false", log)
        # Without a token the verdict still publishes what the receipts hold.
        receipt, _log = self.verdict([self.receipt(1, ["app t::a"])])
        self.assertEqual(receipt["evidence_jobs"], [ru.JOB_SHARD.format(index=1)])

    def test_a_test_outside_the_plan_is_an_integrity_failure(self):
        with self.assertRaises(ru.UnitsError):
            ru.collect(self.plan, [self.receipt(1, ["app t::zzz"]), self.receipt(2)])

    def test_classification_blocks_only_on_failures_that_pass_at_the_merge_base(self):
        with tempfile.TemporaryDirectory() as directory:
            failures = Path(directory, "failures.json")
            failures.write_text(json.dumps({"head": "a" * 40, "base": "b" * 40, "failures": {
                "app": ["app t::old", "app t::new", "app t::added"]}}))
            output = Path(directory, "merge-base.log")
            output.write_text("        FAIL [   0.010s] app t::old\n        PASS [   0.010s] app t::new\n")
            previous = os.getcwd()
            os.chdir(directory)
            try:
                status = ru.main(["classify", "--failures", str(failures), "--log", str(output)])
                result = json.loads(Path("target/rust-units/classification.json").read_text())
                self.assertEqual(status, 1)
                self.assertEqual(result["pre_existing"], {"app": ["app t::old"]})
                self.assertEqual(result["new"], {"app": ["app t::new", "app t::added"]})
                output.write_text("    SIGABRT [   0.010s] app t::old\n")
                failures.write_text(json.dumps({"head": "a" * 40, "base": "b" * 40,
                                                "failures": {"app": ["app t::old"]}}))
                self.assertEqual(ru.main(["classify", "--failures", str(failures), "--log", str(output)]), 0)
            finally:
                os.chdir(previous)

    def test_merge_base_filter_matches_a_renamed_binary_under_either_id(self):
        # Split S0 renamed the daemon harness `plurxd::bin/plurxd` -> `plurxd`.
        # nextest rejects a binary_id matching nothing, so an exact head id
        # cannot run at a merge-base from before (or after) the rename.
        self.assertEqual(ru.either_binary("plurxd"), r"binary_id(/^(?:plurxd|plurxd::bin\/plurxd)$/)")
        self.assertEqual(ru.either_binary("plurx-core"), "binary_id(=plurx-core)")
        pattern = re.compile(r"\^\(\?:(.*)\)\$").search(ru.either_binary("plurxd")).group(1).replace("\\/", "/")
        for binary in ("plurxd", "plurxd::bin/plurxd"):
            self.assertRegex(binary, "^(?:" + pattern + ")$")
        for binary in ("plurxd::sharing_daemon_restart", "plurxd::bin/plurxd2", "xplurxd"):
            self.assertNotRegex(binary, "^(?:" + pattern + ")$")
        # Head-side planning stays exact.
        self.assertEqual(ru.filter_expressions(["plurxd a::b"], {}), ["binary_id(=plurxd) & (test(=a::b))"])
        with tempfile.TemporaryDirectory() as directory:
            failures = Path(directory, "failures.json")
            failures.write_text(json.dumps({"head": "a" * 40, "base": "b" * 40, "failures": {
                "plurxd": ["plurxd a::b"], "plurx-core": ["plurx-core c::d"]}}))
            with mock.patch("sys.stdout", new_callable=io.StringIO) as out:
                self.assertEqual(ru.main(["baseline-filter", "--failures", str(failures)]), 0)
            self.assertEqual(out.getvalue().splitlines(), [
                r"binary_id(=plurx-core) & (test(=c::d)) | "
                r"binary_id(/^(?:plurxd|plurxd::bin\/plurxd)$/) & (test(=a::b))"])

    def test_classification_reads_a_pre_rename_merge_base_under_the_head_id(self):
        with tempfile.TemporaryDirectory() as directory:
            failures = Path(directory, "failures.json")
            failures.write_text(json.dumps({"head": "a" * 40, "base": "b" * 40, "failures": {
                "plurxd": ["plurxd t::old", "plurxd t::new"]}}))
            output = Path(directory, "merge-base.log")
            output.write_text("        FAIL [   0.010s] plurxd::bin/plurxd t::old\n"
                              "        PASS [   0.010s] plurxd::bin/plurxd t::new\n")
            previous = os.getcwd()
            os.chdir(directory)
            try:
                status = ru.main(["classify", "--failures", str(failures), "--log", str(output)])
                result = json.loads(Path("target/rust-units/classification.json").read_text())
            finally:
                os.chdir(previous)
            self.assertEqual(status, 1)
            self.assertEqual(result["pre_existing"], {"plurxd": ["plurxd t::old"]})
            self.assertEqual(result["new"], {"plurxd": ["plurxd t::new"]})

    @staticmethod
    def base_listing(directory, binaries):
        path = Path(directory, "merge-base-listing.json")
        path.write_text(json.dumps({"rust-suites": {b: {"testcases": {}} for b in binaries}}))
        return path

    def test_merge_base_filter_leaves_out_binaries_the_merge_base_does_not_build(self):
        # A crate new at head (S1b's plurxd-base) has no merge-base binary;
        # one such filter makes nextest reject the whole invocation (exit 94).
        with tempfile.TemporaryDirectory() as directory:
            failures = Path(directory, "failures.json")
            failures.write_text(json.dumps({"head": "a" * 40, "base": "b" * 40, "failures": {
                "plurxd": ["plurxd a::b"], "plurx-core": ["plurx-core c::d"],
                "plurxd-base": ["plurxd-base e::f"]}}))
            listing = self.base_listing(directory, ["plurx-core", "plurxd::bin/plurxd", "plurxd::sharing"])
            with mock.patch("sys.stdout", new_callable=io.StringIO) as out:
                self.assertEqual(ru.main(["baseline-filter", "--failures", str(failures),
                                          "--base-listing", str(listing)]), 0)
            self.assertEqual(out.getvalue().splitlines(), [
                "binary_id(=plurx-core) & (test(=c::d)) | binary_id(=plurxd::bin/plurxd) & (test(=a::b))"])
            # After the rename the merge-base has the new id itself.
            listing = self.base_listing(directory, ["plurxd"])
            with mock.patch("sys.stdout", new_callable=io.StringIO) as out:
                ru.main(["baseline-filter", "--failures", str(failures), "--base-listing", str(listing)])
            self.assertEqual(out.getvalue().splitlines(), ["binary_id(=plurxd) & (test(=a::b))"])
            # Nothing the merge-base builds: no filter, so the step runs nothing.
            listing = self.base_listing(directory, ["unrelated"])
            with mock.patch("sys.stdout", new_callable=io.StringIO) as out:
                self.assertEqual(ru.main(["baseline-filter", "--failures", str(failures),
                                          "--base-listing", str(listing)]), 0)
            self.assertEqual(out.getvalue(), "")

    def test_merge_base_listing_must_be_readable_and_name_binaries(self):
        with tempfile.TemporaryDirectory() as directory:
            failures = Path(directory, "failures.json")
            failures.write_text(json.dumps({"head": "a" * 40, "base": "b" * 40,
                                            "failures": {"plurxd": ["plurxd a::b"]}}))
            listing = Path(directory, "merge-base-listing.json")
            for content, message in (("{not json", "unreadable"),
                                     (json.dumps({"rust-suites": {}}), "names no test binaries"),
                                     (json.dumps({"suites": {}}), "rust-suites object")):
                with self.subTest(content=content):
                    listing.write_text(content)
                    with mock.patch("sys.stderr", new_callable=io.StringIO) as err, \
                            mock.patch("sys.stdout", new_callable=io.StringIO) as out:
                        self.assertEqual(ru.main(["baseline-filter", "--failures", str(failures),
                                                  "--base-listing", str(listing)]), 1)
                    self.assertIn(message, err.getvalue())
                    self.assertEqual(out.getvalue(), "")

    def test_partial_http_move_resolves_each_failure_by_qualified_base_case(self):
        with tempfile.TemporaryDirectory() as directory:
            failures = Path(directory, "failures.json")
            moved = "startup_tests::cold_start"
            retained = "tests::runtime_owner"
            unmapped = "http::tests::added"
            existing = "http::tests::existing"
            failures.write_text(json.dumps({"head": "a" * 40, "base": "b" * 40, "failures": {
                "plurxd": [f"plurxd {retained}"],
                "plurxd-http": [f"plurxd-http {case}" for case in (moved, unmapped, existing)],
            }}))
            listing = Path(directory, "merge-base-listing.json")
            listing.write_text(json.dumps({"rust-suites": {
                "plurxd": {"testcases": {case: {"ignored": False} for case in (moved, retained)}},
                "plurxd-http": {"testcases": {existing: {"ignored": False}}},
            }}))
            with mock.patch("sys.stdout", new_callable=io.StringIO) as out:
                self.assertEqual(ru.main(["baseline-filter", "--failures", str(failures),
                                          "--base-listing", str(listing)]), 0)
            self.assertEqual(out.getvalue().splitlines(), [
                f"binary_id(=plurxd) & (test(={moved}) | test(={retained})) | "
                f"binary_id(=plurxd-http) & (test(={existing}))",
            ])
            log = Path(directory, "merge-base.log")
            log.write_text(f"        FAIL [   0.010s] plurxd {moved}\n"
                           f"        PASS [   0.010s] plurxd {retained}\n"
                           f"        FAIL [   0.010s] plurxd-http {existing}\n")
            previous = os.getcwd()
            os.chdir(directory)
            try:
                self.assertEqual(ru.main(["classify", "--failures", str(failures), "--log", str(log),
                                          "--base-listing", str(listing)]), 1)
                classified = json.loads(Path("target/rust-units/classification.json").read_text())
            finally:
                os.chdir(previous)
            self.assertCountEqual(classified["pre_existing"]["plurxd-http"],
                                  [f"plurxd-http {moved}", f"plurxd-http {existing}"])
            self.assertEqual(classified["new"], {
                "plurxd": [f"plurxd {retained}"], "plurxd-http": [f"plurxd-http {unmapped}"],
            })

    def test_the_merge_base_step_fails_when_the_filter_command_fails(self):
        step = Path(".forgejo/workflows/rust-units.yml").read_text()
        self.assertNotIn("mapfile -t filters < <(", step)
        self.assertIn('> "$RUST_UNITS_TOOLS/merge-base-filters.txt"', step)
        self.assertIn('if [ "${#args[@]}" -eq 0 ]; then', step)

    def test_classification_names_a_binary_new_at_head(self):
        with tempfile.TemporaryDirectory() as directory:
            failures = Path(directory, "failures.json")
            failures.write_text(json.dumps({"head": "a" * 40, "base": "b" * 40, "failures": {
                "plurxd-base": ["plurxd-base e::f"], "plurxd": ["plurxd a::b"]}}))
            output = Path(directory, "merge-base.log")
            output.write_text("        FAIL [   0.010s] plurxd::bin/plurxd a::b\n")
            listing = self.base_listing(directory, ["plurxd::bin/plurxd"])
            previous = os.getcwd()
            os.chdir(directory)
            try:
                with mock.patch.object(ru, "summarize") as summary:
                    status = ru.main(["classify", "--failures", str(failures), "--log", str(output),
                                      "--base-listing", str(listing)])
                result = json.loads(Path("target/rust-units/classification.json").read_text())
            finally:
                os.chdir(previous)
            self.assertEqual(status, 1)
            self.assertEqual(result["pre_existing"], {"plurxd": ["plurxd a::b"]})
            self.assertEqual(result["new"], {"plurxd-base": ["plurxd-base e::f"]})
            self.assertIn("- NEW failure (`plurxd-base`, new at head: its test binary is absent at the merge-base):"
                          " `plurxd-base e::f`", summary.call_args.args[0])

    def classify_beside_the_head(self, failing, base_log, head_log):
        """`classify` over `failing`, as the merge-base job calls it: (exit, classification, summary lines)."""
        with tempfile.TemporaryDirectory() as directory:
            failures = Path(directory, "failures.json")
            failures.write_text(json.dumps({"head": "a" * 40, "base": "b" * 40, "failures": {"app": failing}}))
            base, head = Path(directory, "base.log"), Path(directory, "head.log")
            base.write_text(base_log)
            if head_log is not None:
                head.write_text(head_log)
            previous = os.getcwd()
            os.chdir(directory)
            try:
                with mock.patch.object(ru, "summarize") as summary:
                    status = ru.main(["classify", "--failures", str(failures), "--log", str(base),
                                      "--head-log", str(head)])
                result = json.loads(Path("target/rust-units/classification.json").read_text())
            finally:
                os.chdir(previous)
            return status, result, summary.call_args.args[0]

    def test_a_failure_both_commits_pass_on_one_machine_is_environment_sensitive_and_stays_red(self):
        # Lane run 17411 (#2691): a Source control test answered 503 after 106 s
        # on a 2-CPU shard and passed in 42 s at the merge-base on 4 CPUs.
        status, result, lines = self.classify_beside_the_head(
            ["app t::starved"], "        PASS [  42.112s] app t::starved\n",
            "        PASS [  43.000s] (1/1) app t::starved\n")
        self.assertEqual(status, 1)
        self.assertEqual(result, {"pre_existing": {}, "environment_sensitive": {"app": ["app t::starved"]}, "new": {}})
        text = "\n".join(lines)
        self.assertIn("- ENVIRONMENT-SENSITIVE failure (`app`, failed on its shard, passes on this machine at both the "
                      "head and the merge-base; 43.000 s at the head): `app t::starved`", text)
        self.assertIn("not a pass", text)
        self.assertIn("the change may have made the test slower or racier", text)
        # ci-fleet reads this phrase as "the change broke it".
        self.assertNotIn("NEW failure (", text)

    def test_only_a_pass_at_both_commits_is_not_called_new(self):
        ran = "        {} [   0.010s] app t::x\n"
        for base, head, kind, note in (
                ("PASS", "FAIL", "new", "passes at the merge-base; the head fails again on this machine"),
                ("PASS", "TIMEOUT", "new", "passes at the merge-base; the head fails again on this machine"),
                ("PASS", "", "new", "passes at the merge-base; the head was not rerun on this machine"),
                ("PASS", None, "new", "passes at the merge-base; the head was not rerun on this machine"),
                # A test the merge-base does not have is this change's own.
                ("", "PASS", "new", "or it did not build); the head passes on this machine"),
                ("FAIL", "FAIL", "pre_existing", "pre-existing on main"),
                ("FAIL", "PASS", "pre_existing", "pre-existing on main")):
            with self.subTest(base=base, head=head):
                status, result, lines = self.classify_beside_the_head(
                    ["app t::x"], ran.format(base) if base else "",
                    head if head is None else ran.format(head) if head else "")
                self.assertEqual({k: v for k, v in result.items() if v}, {kind: {"app": ["app t::x"]}})
                self.assertEqual(status, 1 if kind == "new" else 0)
                self.assertIn(note, "\n".join(lines))

    def test_a_new_failure_is_not_hidden_by_an_environment_sensitive_one(self):
        status, result, lines = self.classify_beside_the_head(
            ["app t::broken", "app t::starved"],
            "        PASS [   0.010s] app t::broken\n        PASS [   0.010s] app t::starved\n",
            "        FAIL [   0.010s] app t::broken\n        PASS [   0.010s] app t::starved\n")
        self.assertEqual(status, 1)
        self.assertEqual(result["new"], {"app": ["app t::broken"]})
        self.assertEqual(result["environment_sensitive"], {"app": ["app t::starved"]})
        self.assertEqual(sum("NEW failure (" in line for line in lines), 1)

    def recheck(self, failing, log):
        """`recheck` over `failing`: (exit, step outputs, summary text)."""
        with tempfile.TemporaryDirectory() as directory:
            failures = Path(directory, "failures.json")
            failures.write_text(json.dumps({"head": "a" * 40, "base": "b" * 40, "failures": {"app": failing}}))
            head = Path(directory, "head.log")
            if log is not None:
                head.write_text(log)
            with mock.patch.object(ru, "summarize") as summary, mock.patch.object(ru, "emit") as emit:
                status = ru.main(["recheck", "--failures", str(failures), "--log", str(head)])
            return status, dict(call.args for call in emit.call_args_list), "\n".join(summary.call_args.args[0])

    def test_only_a_second_run_that_passes_every_failure_skips_the_merge_base(self):
        passed, failed = ("        {} [   0.010s] (1/2) app t::{}\n".format(status, "{}") for status in ("PASS", "FAIL"))
        for log, reproduced in ((passed.format("a") + passed.format("b"), "false"),
                                (passed.format("a") + failed.format("b"), "true"),
                                (passed.format("a"), "true"),  # the rerun was stopped before t::b
                                ("", "true"), (None, "true")):
            with self.subTest(log=log):
                status, outputs, text = self.recheck(["app t::a", "app t::b"], log)
                # Never a pass, and never the phrase ci-fleet reads as "the change broke it".
                self.assertEqual((status, outputs), (1, {"reproduced": reproduced}))
                self.assertNotIn("NEW failure (", text)
                self.assertEqual("the merge-base was not built" in text, reproduced == "false")
        status, _outputs, text = self.recheck(["app t::a", "app t::b"], passed.format("a") + failed.format("b"))
        self.assertIn("- ENVIRONMENT-SENSITIVE failure (`app`, failed on its shard, passes when run again at the head; "
                      "0.010 s): `app t::a`", text)
        self.assertIn("- `app`, fails again at the head; the merge-base check classifies it: `app t::b`", text)

    def test_the_merge_base_check_waits_for_the_second_run_and_only_its_answer_skips_it(self):
        workflow = (ROOT / ".forgejo/workflows/rust-units.yml").read_text()
        recheck, rest = workflow.split("\n  rust_units_recheck:\n", 1)[1].split("\n  rust_units_baseline:\n", 1)
        baseline, gate = rest.split("\n  gate:\n", 1)
        # CI Fleet's shards policies admit only the shard job by name; there it would wait for ever.
        self.assertIn("    runs-on: [ci-fleet-plurx-light-v1]\n", recheck)
        self.assertIn("      reproduced: ${{ steps.recheck.outputs.reproduced }}\n", recheck)
        self.assertIn("needs.verdict.outputs.failures == 'true'", recheck.split("    steps:\n", 1)[0])
        header = baseline.split("    runs-on:", 1)[0]
        self.assertIn("needs: [verdict, rust_units_recheck]", header)
        # A missing answer (the job failed early or never ran) still builds the merge-base.
        self.assertIn("always() && needs.verdict.outputs.failures == 'true' && "
                      "needs.rust_units_recheck.outputs.reproduced != 'false'", header)
        rerun, say = (recheck.split(f"- name: {name}\n", 1)[1].split("\n      - name:", 1)[0] for name in
                      ("Run the failing tests again at the head", "Say which failures a second run reproduces"))
        self.assertIn("continue-on-error: true", rerun)
        self.assertNotIn("continue-on-error", say)
        # The gate names the second run in its log and decides nothing by it.
        self.assertEqual([line.strip() for line in gate.splitlines() if "RECHECK" in line],
                         ["RECHECK: ${{ needs.rust_units_recheck.result }}",
                          next(line.strip() for line in gate.splitlines() if "echo \"select=" in line)])

    def test_the_merge_base_builds_only_packages_that_can_hold_the_failures(self):
        members = ("plurx-core", "plurxd", "plurxd-http", "plurx-cluster-check")
        crates = {name: ru.Crate(name, "crates/" + name) for name in members}
        for tests, expected in (
                (["plurx-core a::b", "plurx-core::it c"], ["plurx-core"]),
                # The merge-base may still hold an HTTP test in the daemon.
                (["plurxd-http a::b"], ["plurxd", "plurxd-http"]),
                (["plurxd a::b"], ["plurxd"]),
                # A crate new at head is no member there: cargo would refuse it.
                (["plurxd-new a::b", "plurx-core a::b"], ["plurx-core"]),
                (["plurxd-new a::b"], []),
                (["plurx-cluster-check a::b"], [])):
            with self.subTest(tests=tests):
                self.assertEqual(ru.baseline_packages(tests, crates, ("plurx-cluster-check",)), expected)

    def test_the_merge_base_arguments_come_from_the_tree_named(self):
        with tempfile.TemporaryDirectory() as directory:
            failures = Path(directory, "failures.json")
            for failing, packages in ({"plurxd-media-core": ["plurxd-media-core a::b"]}, ["plurxd-media-core"]), \
                                     ({"gone": ["gone a::b"]}, []):
                failures.write_text(json.dumps({"failures": failing}))
                with mock.patch("sys.stdout", new_callable=io.StringIO) as out:
                    self.assertEqual(ru.main(["baseline-packages", "--failures", str(failures),
                                              "--tree", str(ROOT)]), 0)
                lines = out.getvalue().splitlines()
                pairs = list(zip(lines[::2], lines[1::2]))
                self.assertEqual([value for option, value in pairs if option == "--package"], packages)
                self.assertEqual({option for option, _value in pairs}, {"--package", "--features"} if packages else set())
                if packages:
                    self.assertIn(("--features", "plurxd-media-core/cluster"), pairs)

    def head_rerun(self, script, *, tamper=False, seconds=60):
        """`head-rerun` with `script` as cargo-nextest: (exit, log, stdout, arguments, stderr)."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / "bin").mkdir()
            tool = root / "bin" / "cargo-nextest"
            tool.write_text('#!/bin/sh\nprintf "%s\\n" "$@" > "$ARGUMENTS"\nprintf "%s" "$TMPDIR" > "$ARGUMENTS.tmp"\n'
                            # nextest extracts only into a directory that exists.
                            'while [ "$1" != --extract-to ]; do shift; done\n[ -d "$2" ] || exit 96\n'
                            + script)
            tool.chmod(0o755)
            archive = root / "archive.tar.zst"
            archive.write_bytes(b"what the shards ran")
            (root / "plan.json").write_text(json.dumps({"archive": ru.archive_identity(archive)}))
            if tamper:
                archive.write_bytes(b"what the shards RAN")
            (root / "failures.json").write_text(json.dumps({"failures": {"app": ["app t::b", "app t::a"]}}))
            arguments, previous = root / "arguments", os.getcwd()
            environment = {"PATH": f"{root / 'bin'}:{os.environ['PATH']}", "ARGUMENTS": str(arguments)}
            os.chdir(root)
            try:
                with mock.patch.dict(os.environ, environment), \
                        mock.patch.object(ru, "HEAD_RERUN_SECONDS", seconds), \
                        mock.patch("sys.stdout", new_callable=io.StringIO) as out, \
                        mock.patch("sys.stderr", new_callable=io.StringIO) as err:
                    status = ru.main(["head-rerun", "--failures", "failures.json", "--plan", "plan.json",
                                      "--archive", str(archive), "--log", "head.log"])
            finally:
                os.chdir(previous)
                tempfile.tempdir = None
            log = (root / "head.log").read_text() if (root / "head.log").exists() else None
            ran = arguments.read_text().splitlines() if arguments.exists() else None
            if ran is not None:
                scratch = Path((root / "arguments.tmp").read_text())
                self.assertTrue(scratch.is_relative_to(root / "target/rust-units"))
                self.assertFalse(scratch.parent.exists())
            return status, log, out.getvalue(), ran, err.getvalue()

    def test_the_head_rerun_runs_exactly_the_failures_from_the_shards_archive(self):
        passes = "echo '        PASS [   0.010s] (1/2) app t::a'\n"
        for code, expected in ((0, 0), (100, 0), (94, 1)):
            with self.subTest(code=code):
                status, log, out, ran, _err = self.head_rerun(passes + f"exit {code}\n")
                self.assertEqual(status, expected)
                self.assertEqual(ru.baseline_outcomes(log), {"app t::a": "PASS"})
                self.assertIn(f"head rerun nextest exited {code}", out)
                self.assertIn("--archive-file", ran)
                self.assertEqual([ran[i + 1] for i, a in enumerate(ran) if a == "-E"],
                                 ["binary_id(=app) & (test(=t::a) | test(=t::b))"])
                # The merge-base run's threads and ignored rule, and no retry.
                self.assertEqual(ran[ran.index("--test-threads") + 1], "2")
                self.assertEqual(ran[ran.index("--run-ignored") + 1], "all")
                self.assertEqual(ran[ran.index("--retries") + 1], "0")

    def test_the_head_rerun_refuses_an_archive_the_plan_does_not_state(self):
        status, log, _out, ran, err = self.head_rerun("exit 0\n", tamper=True)
        self.assertEqual((status, log, ran), (1, None, None))
        self.assertIn("SHA-256", err)

    def test_a_stopped_head_rerun_keeps_only_the_outcomes_it_reached(self):
        status, log, out, _ran, _err = self.head_rerun(
            # nextest stops its tests on SIGTERM; a SIGKILL would orphan them.
            "echo '        PASS [   0.010s] (1/2) app t::a'\ntrap 'echo stopped its tests; exit 1' TERM\n"
            "while :; do sleep 0.1; done\n", seconds=1)
        self.assertEqual(status, 1)
        self.assertIn("stopped its tests", log)
        self.assertIn("head rerun stopped after 1s", out)
        self.assertEqual(ru.baseline_outcomes(log), {"app t::a": "PASS"})

    def test_the_merge_base_job_compares_both_commits_and_cannot_clear_the_gate(self):
        workflow = (ROOT / ".forgejo/workflows/rust-units.yml").read_text()
        baseline, gate = workflow.split("\n  rust_units_baseline:\n", 1)[1].split("\n  gate:\n", 1)
        order = [baseline.index(marker) for marker in (
            "- name: Keep the head's tools outside the tree", "- name: Install the pinned cargo-nextest",
            "- name: Fetch the archive the shards ran", "- name: Run the failing tests again at the head",
            "- name: Check out the merge-base", "- name: Run the failing tests at the merge-base and classify them")]
        self.assertEqual(order, sorted(order))
        # The tree is the head's until the rerun is over.
        self.assertGreater(baseline.index("git checkout --quiet --force --detach"), order[3])
        fetch, rerun = baseline[order[2]:order[3]], baseline[order[3]:order[4]]
        self.assertIn("continue-on-error: true", fetch)
        self.assertIn("continue-on-error: true", rerun)
        self.assertIn("if: steps.head-archive.outcome == 'success'", rerun)
        self.assertIn('--log "$RUST_UNITS_TOOLS/head-nextest.log"', rerun)
        self.assertIn('--head-log "$RUST_UNITS_TOOLS/head-nextest.log"', baseline[order[5]:])
        self.assertIn("--test-threads 2 ", baseline[order[5]:])
        # Neither the check's own steps nor the gate let a classification stand in for a pass.
        self.assertNotIn("continue-on-error", baseline[order[5]:].split("\n      - name:", 1)[0])
        self.assertIn('[ "$FAILURES" = false ] || {', gate)
        self.assertNotIn("environment", gate.lower())
        # The verdict keeps the archive whenever a test failed.
        drop = workflow.split("- name: Drop this run's archive\n", 1)[1].split("run:", 1)[0]
        self.assertIn("steps.verdict.outputs.failures != 'true'", drop)

    def test_classification_refuses_a_test_logged_under_both_binary_ids(self):
        with tempfile.TemporaryDirectory() as directory:
            failures = Path(directory, "failures.json")
            failures.write_text(json.dumps({"head": "a" * 40, "base": "b" * 40,
                                            "failures": {"plurxd": ["plurxd a::b"]}}))
            output = Path(directory, "merge-base.log")
            output.write_text("        FAIL [   0.010s] plurxd::bin/plurxd a::b\n"
                              "        PASS [   0.010s] plurxd a::b\n")
            previous = os.getcwd()
            os.chdir(directory)
            try:
                with mock.patch("sys.stderr", new_callable=io.StringIO) as err:
                    self.assertEqual(ru.main(["classify", "--failures", str(failures), "--log", str(output)]), 1)
                self.assertIn("under both its old and new binary id", err.getvalue())
                self.assertFalse(Path("target/rust-units/classification.json").exists())
            finally:
                os.chdir(previous)

    def test_log_status_lines_parse_with_timestamps_and_counters(self):
        log = ("2026-11-12T10:00:00.1234567Z         PASS [   0.012s] plurxd::bin/plurxd a::b\n"
               "2026-11-12T10:00:00.1234567Z         FAIL [   1.500s] (3/9) plurx-core c::d\n"
               "2026-11-12T10:00:00.1234567Z         LEAK [   0.100s] plurx-core c::e\n"
               "2026-11-12T10:00:00.1234567Z     SIGSEGV [   0.100s] plurx-core c::f\n")
        self.assertEqual(ru.baseline_outcomes(log), {"plurxd::bin/plurxd a::b": "PASS",
                                                   "plurx-core c::d": "FAIL",
                                                   "plurx-core c::e": "PASS",
                                                   "plurx-core c::f": "FAIL"})


class ShardEvidenceTests(unittest.TestCase):
    @staticmethod
    def report(cases, tests, failures=0, errors=0):
        totals = f'tests="{tests}" failures="{failures}" errors="{errors}"'
        binary = 'app::bin/app'
        return f'<testsuites {totals}><testsuite name="{binary}" {totals}>{cases}</testsuite></testsuites>'

    @staticmethod
    def case(name, body=""):
        return f'<testcase classname="app::bin/app" name="{name}">{body}</testcase>'

    def run_report(self, report, exit_code, diagnostics="", stream="", planned=()):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "rust-units.xml")
            path.write_text(self.report(self.case("stale"), 1))
            process = mock.MagicMock()
            process.__enter__.return_value = process
            process.stdout = io.StringIO(stream)
            process.stderr = io.StringIO(diagnostics)
            process.wait.return_value = exit_code

            def start(*_args, **_kwargs):
                self.assertFalse(path.exists(), "the previous invocation's report must be removed")
                if report is not None:
                    path.write_text(report)
                return process

            with mock.patch.object(ru, "JUNIT_REPORT", path), \
                    mock.patch.object(ru.subprocess, "Popen", side_effect=start), \
                    mock.patch("sys.stdout", io.StringIO()) as out:
                try:
                    result = ru.run_nextest(["cargo-nextest", "nextest", "run"], planned)
                except ru.UnitsError as error:
                    error.log = out.getvalue()
                    raise
                return result, out.getvalue()

    @staticmethod
    def event(name, event="ok"):
        return json.dumps({"type": "test", "event": event, "name": name}) + "\n"

    def test_each_reported_pass_is_checkpointed_before_the_report_exists(self):
        planned = {"app::bin/app t::one", "app::bin/app t::two", "app t::lib", "app::it t::it"}
        stream = (self.event("app::app$t::one") + self.event("app::app$t::two", "failed")
                  + self.event("app::app$t::one") + self.event("app::app$t::unplanned")
                  + '{"type":"suite","event":"ok"}\n' + "not json\n")
        cases = self.case("t::one") + self.case("t::two")
        (code, outcomes), log = self.run_report(self.report(cases, 2), 0, stream=stream, planned=planned)
        lines = log.splitlines()
        self.assertEqual(lines.count(ru.EVIDENCE_PASS + '["app::bin/app t::one"]'), 1)
        self.assertEqual(sum(line.startswith(ru.EVIDENCE_PASS) for line in lines), 1)
        self.assertLess(lines.index(ru.EVIDENCE_PASS + '["app::bin/app t::one"]'),
                        min(i for i, line in enumerate(lines) if line.startswith(ru.EVIDENCE_CASE)))
        self.assertIn('nextest: "not json"', lines)
        self.assertIn("::warning::1 passed tests had no checkpoint", log)
        self.assertEqual(ru.logged_outcomes(log), outcomes)

    def test_stream_names_map_to_exactly_one_planned_test_or_to_none(self):
        index = ru.stream_index({"plurx-core t::a", "plurx-core::it_one t::a", "plurxd::bin/plurxd t::b",
                                 "plurx-core::it_one t::only", "plurx-core t::lib_only"})
        for name, expected in (
                ("plurx-core::it_one$t::only", "plurx-core::it_one t::only"),
                ("plurx-core::plurx_core$t::lib_only", "plurx-core t::lib_only"),
                ("plurxd::plurxd$t::b", "plurxd::bin/plurxd t::b"),
                # The same module compiled into the lib and an integration target (run 11757).
                ("plurx-core::it_one$t::a", "plurx-core::it_one t::a"),
                ("plurx-core::plurx_core$t::a", "plurx-core t::a"),
                ("plurxd::other$t::b", None),
                ("plurx-core::plurx_core$t::missing", None),
                ("other::other$t::b", None)):
            with self.subTest(name=name):
                self.assertEqual(ru.stream_pass(self.event(name), index), expected)
        # A lib and a binary of the crate's name with the same test: the name fits two, so neither.
        twice = ru.stream_index({"app t::x", "app::bin/app t::x"})
        self.assertIsNone(ru.stream_pass(self.event("app::app$t::x"), twice))
        for line in (self.event("plurxd::plurxd$t::b", "failed"), self.event("plurxd::plurxd$t::b", "started"),
                     '{"type":"suite","event":"ok","name":"plurxd::plurxd$t::b"}\n', "PASS plurxd t::b\n",
                     '["plurxd::plurxd$t::b"]\n', '{"type":"test","event":"ok","name":7}\n'):
            with self.subTest(line=line):
                self.assertIsNone(ru.stream_pass(line, index))

    def test_a_checkpoint_the_report_does_not_confirm_fails_the_shard_and_its_log(self):
        planned = {"app::bin/app t::one", "app::bin/app t::two"}
        for cases, count, failures, code in (
                (self.case("t::one"), 1, 0, 0),                                          # two never ran
                (self.case("t::one") + self.case("t::two", "<failure/>"), 2, 1, 100)):  # two failed
            stream = self.event("app::app$t::one") + self.event("app::app$t::two")
            with self.subTest(cases=cases), self.assertRaises(ru.UnitsError) as raised:
                self.run_report(self.report(cases, count, failures=failures), code, stream=stream, planned=planned)
            self.assertIn(ru.EVIDENCE_END, raised.exception.log)
            with self.assertRaises(ru.UnitsError):
                ru.logged_outcomes(raised.exception.log)

    def test_an_invocation_that_ended_without_a_usable_report_voids_its_checkpoints(self):
        planned = {"app::bin/app t::one"}
        stream = self.event("app::app$t::one")
        for report, code in ((None, 0), ("<testsuites", 0), (self.report(self.case("t::one"), 1), 100),
                             (self.report(self.case("t::one"), 1), 101)):
            with self.subTest(report=report, code=code), self.assertRaises(ru.UnitsError) as raised:
                self.run_report(report, code, stream=stream, planned=planned)
            self.assertIn(ru.EVIDENCE_PASS + '["app::bin/app t::one"]', raised.exception.log)
            # Without the closing summary a reader would take these for a killed invocation's passes.
            with self.assertRaises(ru.UnitsError):
                ru.logged_outcomes(raised.exception.log)

    def test_a_killed_invocation_keeps_its_checkpoints_and_nothing_else(self):
        first = evidence_log({"app t::done": "PASS", "app t::bad": "FAIL"}, 100)
        checkpoint = "2026-11-12T10:00:00.2Z " + ru.EVIDENCE_PASS
        killed = (checkpoint + '["app t::a"]\n' + checkpoint + '["app t::b"]\n'
                  + "2026-11-12T10:00:00.3Z " + ru.EVIDENCE_CASE + '["app t::partial","PASS"]\n'
                  + checkpoint + '["app t::cut')
        self.assertEqual(ru.logged_outcomes(first + killed),
                         {"app t::done": "PASS", "app t::bad": "FAIL", "app t::a": "PASS", "app t::b": "PASS"})
        self.assertEqual(ru.logged_outcomes(killed), {"app t::a": "PASS", "app t::b": "PASS"})
        for log in (checkpoint + '["app t::a"]\n' + checkpoint + '["app t::a"]\n',   # repeated
                    first + checkpoint + '["app t::bad"]\n',                           # contradicts a frame
                    first + checkpoint + '["app t::done"]\n',                          # already in a frame
                    checkpoint + '["app t::a"]\n' + first,                             # the report lacks it
                    checkpoint + '["app t::bad"]\n' + first,                           # the report failed it
                    checkpoint + '"app t::a"\n', checkpoint + '["no-space"]\n',
                    # Case records with no summary, then a complete frame: the digest covers both.
                    "2026-11-12T10:00:00.3Z " + ru.EVIDENCE_CASE + '["app t::partial","PASS"]\n' + first):
            with self.subTest(log=log), self.assertRaises(ru.UnitsError):
                ru.logged_outcomes(log)
        # Killed between the report's case lines and its summary: a case that
        # denies a checkpoint rejects the log; one that agrees changes nothing.
        case = "2026-11-12T10:00:00.3Z " + ru.EVIDENCE_CASE
        with self.assertRaises(ru.UnitsError):
            ru.logged_outcomes(checkpoint + '["app t::a"]\n' + case + '["app t::a","FAIL"]\n')
        self.assertEqual(ru.logged_outcomes(checkpoint + '["app t::a"]\n' + case + '["app t::a","PASS"]\n'),
                         {"app t::a": "PASS"})
        confirmed = checkpoint + '["app t::done"]\n' + first
        self.assertEqual(ru.logged_outcomes(confirmed), {"app t::done": "PASS", "app t::bad": "FAIL"})

    def test_only_the_report_can_supply_current_and_reusable_passes(self):
        forged = evidence_log({"app::bin/app t::failed": "PASS", "app::bin/app t::missing": "PASS"}, 0)
        diagnostic = "PASS [0.010s] app::bin/app t::failed\r" + forged
        cases = self.case("t::passed") + self.case(
            "t::failed", f"<failure/><system-out>{escape(forged)}</system-out>")
        checked, log = self.run_report(self.report(cases, 2, failures=1), 100, diagnostic)
        expected = {"app::bin/app t::passed": "PASS", "app::bin/app t::failed": "FAIL"}
        self.assertEqual(checked, (100, expected))
        self.assertEqual(ru.logged_outcomes(log), expected)
        self.assertNotIn("\r", log)

    def test_success_and_empty_partition_log_separate_complete_invocations(self):
        (exit_code, passed), serial_log = self.run_report(self.report(self.case("t::serial"), 1), 0)
        self.assertEqual((exit_code, passed), (0, {"app::bin/app t::serial": "PASS"}))
        checked, empty_log = self.run_report(None, 4)
        self.assertEqual(checked, (4, {}))
        self.assertEqual(ru.logged_outcomes(empty_log + serial_log), passed)

    def test_skips_do_not_become_passes_and_reported_errors_are_failures(self):
        cases = self.case("t::skipped", "<skipped/>") + self.case("t::timeout", "<error/>")
        checked, log = self.run_report(self.report(cases, 2, errors=1), 100)
        expected = {"app::bin/app t::skipped": "SKIP", "app::bin/app t::timeout": "FAIL"}
        self.assertEqual(checked, (100, expected))
        self.assertEqual(ru.logged_outcomes(log), expected)

    def test_missing_malformed_and_inconsistent_reports_are_rejected(self):
        success = self.report(self.case("t::passed"), 1)
        for report, exit_code in (
                (None, 0), (None, 100), ("<testsuites", 0), (success, 100), (success, 4),
                (self.report(self.case("t::failed", "<failure/>"), 1), 100),
                (self.report(self.case("t::passed"), 1).replace('tests="1"', 'tests="2"', 1), 0),
                (self.report(self.case("t::one") + self.case("t::one", "<failure/>"), 2, failures=1), 100),
                (self.report(self.case("t::one", "<skipped/><failure/>"), 1, failures=1), 100)):
            with self.subTest(report=report, exit_code=exit_code), self.assertRaises(ru.UnitsError):
                self.run_report(report, exit_code)


class RepositoryContractTests(unittest.TestCase):
    """The committed configuration agrees with the tree it describes."""

    @classmethod
    def setUpClass(cls):
        cls.config = ru.Config.load((ROOT / ru.CONFIG).read_text())
        cls.keys = ru.Keys(ru.Tree("HEAD", ROOT), cls.config)
        cls.workflow = (ROOT / ".forgejo/workflows/rust-units.yml").read_text()

    def test_daemon_edits_only_invalidate_dependents_and_source_guards(self):
        keys = self.keys
        baseline = {name: (keys.key(name, False), keys.key(name)) for name in keys.units}
        for path, expected in [
            ("crates/plurxd-app/src/watched.rs", {"plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-playback/src/playback_control.rs", {"plurxd-playback", "plurxd-app", "plurxd-media-core", "plurxd-http", "plurxd"}),
            ("crates/plurxd-telemetry/src/telemetry.rs", {"plurxd-telemetry", "plurxd-admission", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-media/src/decoder_health.rs", {"plurxd-media", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-media/src/media_tools.rs", {"plurxd-media", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-catalog-http/src/reading.rs", {"plurxd-catalog-http", "plurxd-http", "plurxd"}),
            ("crates/plurxd-catalog-http/src/items.rs", {"plurxd-catalog-http", "plurxd-http", "plurxd"}),
            ("crates/plurxd-catalog-http/src/libraries.rs", {"plurxd-catalog-http", "plurxd-http", "plurxd"}),
            ("crates/plurxd-media/src/subtitle_models.rs", {"plurxd-media", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-media/src/subtitle_ranges.rs", {"plurxd-media", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-media/src/playlist_text.rs", {"plurxd-media", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-media/src/hls_codecs.rs", {"plurxd-media", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-media/src/subtitle_names.rs", {"plurxd-media", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-media/src/pipeprobe.rs", {"plurxd-media", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-media/src/pipeprobe/signal.rs", {"plurxd-media", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-admission/src/admission.rs", {"plurxd-admission", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-admission/src/background_jobs.rs", {"plurxd-admission", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd/src/resource_runtime.rs", {"plurxd"}),
            ("crates/plurxd-http/src/background_jobs/daemon_tests.rs", {"plurxd-http", "plurxd"}),
            ("crates/plurxd-http/src/http/mod.rs", {"plurxd-http", "plurxd"}),
            ("crates/plurxd-media-core/src/media_sessions.rs", {"plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-media-core/src/dv_runtime.rs", {"plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"}),
            ("crates/plurxd-http/src/http/hls/create.rs", {"plurxd-http", "plurxd"}),
        ]:
            with self.subTest(path=path):
                entries = keys.tree.entries
                mode, oid = entries[path]
                try:
                    entries[path] = mode, "0" * len(oid)
                    full = {n for n in keys.units if keys.key(n, False) != baseline[n][0]}
                    due = {n for n in keys.units if keys.key(n) != baseline[n][1]}
                    self.assertEqual(full, expected)
                    self.assertEqual(due - full, {"plurx-core", "plurxd-base", "plurxd-http", "plurxd-media-core"} - full)
                finally:
                    entries[path] = mode, oid

    def test_media_source_guards_follow_cross_crate_edits_at_run_time(self):
        keys = self.keys
        self.assertIn("crates/plurxd-media-core/src/dv_runtime.rs", keys.dynamic_inputs("plurx-core"))
        self.assertIn("transcode::dv_processing::display_target::tests::"
                      "reconstructed_master_keeps_mastering_and_omits_base_layer_light_levels",
                      keys.dynamic_tests("plurx-core"))
        self.assertIn("crates/plurxd-http/src/http/mod.rs", keys.dynamic_inputs("plurxd-media-core"))
        due = keys.dynamic_tests("plurxd-media-core")
        # The HTTP package hosts the route census and depends on the media core.
        http = keys.inputs("plurxd-http")
        self.assertIn("tests/support/media_session_route_read_guard.rs", http)
        self.assertIn("crates/plurxd-http/src/http/mod.rs", http)
        self.assertIn("crates/plurxd-media-core/src/media_sessions.rs", http)
        self.assertIn("transcode::tests::every_vod_refusal_code_is_classified", due)

    def test_decoder_contract_is_compiled_into_media_http_and_the_daemon(self):
        path = "tests/playback/decoder-health/diagnostic-contracts.toml"
        keys = self.keys
        self.assertIn(path, keys.tree.entries)
        self.assertEqual({name for name in keys.units if path in keys.inputs(name, False)},
                         {"plurxd-media", "plurxd-media-core", "plurxd-app", "plurxd-http", "plurxd"})
        self.assertIn(path, keys.dynamic_inputs("plurx-core"))
        self.assertIn("transcode::tests::shipped_ffmpeg_deinterlace_fixture_matrix",
                      keys.dynamic_tests("plurx-core"))

    def test_tray_edit_keeps_both_http_cluster_checks(self):
        path = "crates/plurx-tray/src/core.rs"
        self.assertNotIn(path, self.keys.inputs("plurxd-http", False))
        self.assertIn(path, self.keys.dynamic_inputs("plurxd-http"))
        due = self.keys.dynamic_tests("plurxd-http")
        self.assertIn("cluster_census::reach_arounds_match_the_pinned_census", due)
        self.assertIn("cluster_census::every_dependency_source_parses", due)

    def test_sql_censuses_cover_each_source_root_and_both_tables(self):
        site, = [s for s in self.config.dynamic if s["function"] == "sql_source_roots"]
        self.assertEqual(site["crate"], "plurx-core")
        source = (ROOT / site["file"]).read_text().split("fn sql_source_roots()", 1)[1].split(".into_iter()", 1)[0]
        roots = re.findall(r'"(plurx[a-z-]+)"', source)
        self.assertIn("plurxd-playback", roots)
        self.assertEqual(sorted(site["reads"]), sorted(f"crates/{name}/src/**" for name in roots))
        for table in ("settings", "files"):
            for test in (f"{table}_trigger_tables_name_every_trigger_that_writes_{table}",
                         f"every_{table}_writer_is_floored_or_writes_no_replicated_row"):
                self.assertIn("store::applied_view::tests::" + test, site["tests"])

    def test_every_run_time_workspace_walk_is_declared(self):
        undeclared, stale = ru.dynamic_site_drift(self.keys)
        self.assertEqual(undeclared, [], "declare what these read in validation/rust-unit-inputs.toml")
        self.assertEqual(stale, [], "remove these declarations: the sites are gone")

    def test_the_workflow_publishes_a_receipt_for_every_unit_crate(self):
        published = re.findall(r"name: rust-units-([a-z0-9-]+)-\$\{\{ steps\.verdict\.outputs\.key_", self.workflow)
        # One receipt takes the shared step when nothing that must be kept needs it.
        shared = re.findall(r"\|\| format\('rust-units-([a-z0-9-]+)-\{0\}', steps\.verdict\.outputs\.key_([a-z0-9_]+)\) \}\}",
                            self.workflow)
        self.assertEqual(shared, [("plurx-plex", "plurx_plex")])
        self.assertEqual(sorted(published + [crate for crate, _ in shared]), self.keys.units)

    def test_serial_ignored_tests_are_the_ones_make_unit_runs(self):
        makefile = (ROOT / "Makefile").read_text()
        recipe = makefile.split("\nvodencode-restart-check:", 1)[1].split("\n\n", 1)[0]
        self.assertEqual(sorted(self.config.serial_ignored["plurxd-media-core"]),
                         sorted(re.findall(r"(vodserve::tests::\w+)", recipe)))

    def test_one_pinned_nextest_version(self):
        self.assertIn(f'NEXTEST_VERSION: "{ru.NEXTEST_VERSION}"', self.workflow)
        self.assertIn(f'nextest-version = {{ required = "{ru.NEXTEST_VERSION}" }}',
                      (ROOT / ".config/nextest.toml").read_text())

    def test_job_names_match_the_receipt_authenticator(self):
        for name in (ru.JOB_SELECT, ru.JOB_ARCHIVE, ru.JOB_VERDICT, ru.JOB_BASELINE):
            self.assertIn(f'name: "{name}"', self.workflow)
        self.assertIn('name: "' + ru.JOB_SHARD.format(index="${{ matrix.shard }}") + '"', self.workflow)

    def test_scope_and_adopt_inputs_default_to_the_selected_adopting_stage(self):
        triggers = self.workflow.split("\non:\n", 1)[1].split("\nenv:\n", 1)[0]
        for trigger in ("workflow_call", "workflow_dispatch"):
            inputs = triggers.split(f"  {trigger}:\n", 1)[1].split("\n  workflow_", 1)[0]
            with self.subTest(trigger=trigger):
                self.assertIn("      scope:\n", inputs)
                self.assertIn("        default: selected\n", inputs)
                self.assertIn("      adopt:\n", inputs)
                self.assertIn("        default: true\n        type: boolean", inputs)
        self.assertIn('select --base "$BASE" --scope "${SCOPE:-selected}"', self.workflow)
        self.assertIn('adopt --adopt "${ADOPT:-true}"', self.workflow)
        # The main lane passes neither, so it keeps the defaults.
        lane = (ROOT / ".forgejo/workflows/main-fast-lane.yml").read_text()
        call = lane.split("uses: ./.forgejo/workflows/rust-units.yml\n", 1)[1].split("secrets:", 1)[0]
        self.assertNotIn("scope:", call)
        self.assertNotIn("adopt:", call)

    def test_a_workspace_scope_run_publishes_its_workspace_receipt_once(self):
        verdict = self.workflow.split("\n  verdict:\n", 1)[1].split("\n  rust_units_recheck:\n", 1)[0]
        gate = self.workflow.split("\n  gate:\n", 1)[1]
        # One step carries the workspace receipt, else the failures, else the
        # plurx-plex receipt: the runner has no room for a 24th upload step.
        out = "steps.verdict.outputs."
        self.assertIn(f"if: always() && ({out}failures == 'true' || {out}workspace_receipt != '' || "
                      f"{out}key_plurx_plex != '')\n", verdict)
        self.assertIn(f"name: ${{{{ {out}workspace_receipt || ({out}failures == 'true' && "
                      "format('rust-units-failures-{0}', github.run_id)) || "
                      f"format('rust-units-plurx-plex-{{0}}', {out}key_plurx_plex) }}}}\n", verdict)
        self.assertIn(f"path: target/rust-units/${{{{ ({out}workspace_receipt != '' && 'workspace/receipt.json') || "
                      f"({out}failures == 'true' && 'failures.json') || 'receipts/plurx-plex/receipt.json' }}}}\n", verdict)
        self.assertIn(f"retention-days: ${{{{ {out}failures == 'true' && 7 || 90 }}}}\n", verdict)
        self.assertIn("name: rust-units-failures-${{ github.run_id }}", self.workflow.split("\n  rust_units_baseline:\n", 1)[1])
        self.assertIn("name: ${{ steps.workspace.outputs.workspace_receipt }}", gate)
        self.assertIn("python3 -m validation.rust_units workspace-receipt", gate)
        # The gate writes it only when no verdict ran, so a run publishes one.
        self.assertEqual(gate.count("if: inputs.scope == 'workspace' && needs.verdict.result == 'skipped'"), 4)
        self.assertEqual(ru.ARTIFACT_WORKSPACE.format(run=7), "rust-units-workspace-7")
        guide = (ROOT / "docs/ci/RUST-UNIT-FANOUT.md").read_text()
        self.assertIn("## 4b. Workspace scope and the workspace receipt", guide)
        self.assertIn("(RUST-UNIT-WORKSPACE-RECEIPT.md)", guide)
        self.assertIn("verify-workspace", (ROOT / "docs/ci/RUST-UNIT-WORKSPACE-RECEIPT.md").read_text())

    def test_the_main_lane_invokes_units_and_requires_their_result(self):
        lane = (ROOT / ".forgejo/workflows/main-fast-lane.yml").read_text()
        self.assertIn("uses: ./.forgejo/workflows/rust-units.yml", lane)
        self.assertIn("RUST_UNITS_RESULT: ${{ needs.rust_units.result }}", lane)
        self.assertIn('"$RUST_UNITS_RESULT"', lane)
        self.assertIn(".forgejo/workflows/main-fast-lane.yml", self.config.harness)

    def test_archive_listing_uses_the_same_ci_profile_as_shards(self):
        listing = self.workflow.split("      - name: Plan the shards\n", 1)[1].split("      - name:", 1)[0]
        self.assertIn("--profile ci", listing)
        self.assertIn("--run-ignored all", listing)

    def test_archive_uses_the_larger_stack_only_for_compilation(self):
        archive = self.workflow.split("      - name: Build the due crates' tests into one nextest archive\n", 1)[1]
        archive = archive.split("      - name:", 1)[0]
        self.assertIn('  RUST_MIN_STACK: "8388608"', self.workflow)
        self.assertIn("RUST_MIN_STACK=33554432 cargo nextest archive", archive)
        self.assertEqual(self.workflow.count("RUST_MIN_STACK=33554432"), 1)

    def test_unit_selection_is_independent_of_the_compile_surface_scope(self):
        lane = (ROOT / ".forgejo/workflows/main-fast-lane.yml").read_text()
        unit_job = lane.split("\n  rust_units:\n", 1)[1].split("\n  web_compile:", 1)[0]
        self.assertIn("needs.scope.outputs.rust_units == 'true'", unit_job)
        self.assertNotIn("needs.scope.outputs.rust ==", unit_job)
        self.assertIn("rust_units: ${{ steps.scope.outputs.rust_units }}", lane)

    def test_the_default_filter_covers_exactly_the_argv_detected_child_fixtures(self):
        children = set()
        for path in ROOT.joinpath("crates").rglob("*.rs"):
            children.update(re.findall(r'invoked_as_child\("([^"]+)"\)', path.read_text(errors="replace")))
        config = (ROOT / ".config/nextest.toml").read_text()
        prefix = re.search(r'default-filter = "not test\(/\^([^/]+)/\)"', config).group(1)
        self.assertTrue(children)
        self.assertTrue(all(child.startswith(prefix) for child in children), children)
        # ...and the filter excludes nothing else: every test it can match is one.
        probe = (ROOT / "crates/plurx-core/src/scan/probe.rs").read_text()
        named = {"scan::probe::tests::" + name for name in re.findall(r"fn (fixture_child_\w+)\(", probe)}
        self.assertEqual(named, {child for child in children if child.startswith(prefix)})

    def test_the_excluded_crates_match_make_unit(self):
        makefile = (ROOT / "Makefile").read_text()
        unit = makefile.split("\nunit: ", 1)[1].split("\n\n", 1)[0]
        self.assertEqual(list(self.config.excluded), re.findall(r"--exclude (\S+)", unit))


class StrictGateTests(unittest.TestCase):
    def test_actual_workflow_output_bindings_preserve_missing_producer_outputs(self):
        workflow = (ROOT / ".forgejo/workflows/rust-units.yml").read_text()
        select = workflow.split("\n  select:\n", 1)[1].split("\n  rust_units_archive:\n", 1)[0]
        archive = workflow.split("\n  rust_units_archive:\n", 1)[1].split("\n  shard:\n", 1)[0]
        build_binding = re.search(r"^      build: (.+)$", select, re.MULTILINE).group(1)
        shards_binding = re.search(r"^      shards: (.+)$", archive, re.MULTILINE).group(1)
        self.assertEqual(build_binding, "${{ steps.adopt.outputs.build }}")
        self.assertEqual(shards_binding, "${{ steps.plan.outputs.shards }}")
        adopt = select.split("        id: adopt\n", 1)[1].split("      - name:", 1)[0]
        self.assertNotRegex(adopt, r"(?m)^\s+if:")
        # Direct bindings propagate absent output as empty; neither may turn
        # a successful job with a missing producer result into an exemption.
        missing_build = workflow_gate(BUILD="", ARCHIVE="skipped", SHARDS="", SHARD="skipped",
                                      VERDICT="skipped", COMPLETE="", FAILURES="")
        self.assertNotEqual(missing_build.returncode, 0)
        missing_plan = workflow_gate(SHARDS="", SHARD="skipped", VERDICT="skipped", COMPLETE="", FAILURES="")
        self.assertNotEqual(missing_plan.returncode, 0)

    def test_an_empty_shard_plan_can_be_reported_as_skipped(self):
        workflow = (ROOT / ".forgejo/workflows/rust-units.yml").read_text()
        shard = workflow.split("\n  shard:\n", 1)[1].split("\n  verdict:\n", 1)[0]
        self.assertIn("needs.rust_units_archive.outputs.shards != '[]'", shard.split("runs-on:", 1)[0])
        self.assertIn(
            "fromJSON(needs.rust_units_archive.outputs.shards != '[]' "
            "&& needs.rust_units_archive.outputs.shards || '[0]')",
            shard,
        )
        result = workflow_gate(SHARDS="[]", SHARD="skipped", VERDICT="skipped", COMPLETE="", FAILURES="")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Every due test already passed", result.stdout)

    def test_baseline_failure_never_substitutes_for_a_positive_pass(self):
        for baseline in ("success", "failure", "skipped", ""):
            with self.subTest(baseline=baseline):
                result = workflow_gate(FAILURES="true", BASELINE=baseline)
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_missing_malformed_and_unknown_required_outputs_fail_closed(self):
        for name in ("SELECT", "BUILD", "ARCHIVE", "SHARD", "VERDICT", "COMPLETE", "FAILURES"):
            for value in (None, "", "unknown", "TRUE"):
                with self.subTest(name=name, value=value):
                    result = workflow_gate(**{name: value})
                    self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        too_many = json.dumps(list(range(1, ru.MAX_SHARDS + 2)))
        for value in (None, "", "null", "{}", "broken", "[0]", "[2]", "[1, true]", "[1, 1]", too_many):
            with self.subTest(shards=value):
                result = workflow_gate(SHARDS=value)
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_the_gate_accepts_every_shard_count_the_plan_can_produce(self):
        for count in (1, 15, ru.MAX_SHARDS):
            with self.subTest(count=count):
                result = workflow_gate(SHARDS=json.dumps(list(range(1, count + 1))))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_missing_partition_and_incomplete_verdict_cannot_authorize(self):
        for fields in ({"SHARD": "failure"}, {"VERDICT": "failure"}, {"COMPLETE": "false"}):
            with self.subTest(fields=fields):
                self.assertNotEqual(workflow_gate(**fields).returncode, 0)

    def test_no_due_cases_require_literal_false_and_skipped_downstream_jobs(self):
        fields = dict(BUILD="false", ARCHIVE="skipped", SHARDS="", SHARD="skipped", VERDICT="skipped",
                      COMPLETE="", FAILURES="")
        result = workflow_gate(**fields)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        fields["ARCHIVE"] = "failure"
        self.assertNotEqual(workflow_gate(**fields).returncode, 0)

    def test_all_adopted_cases_require_a_valid_empty_plan_and_no_downstream_results(self):
        # Parse the JSON instead of comparing its raw spelling to "[]".
        fields = dict(SHARDS="[ ]", SHARD="skipped", VERDICT="skipped", COMPLETE="", FAILURES="")
        result = workflow_gate(**fields)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for unexpected in ({"SHARD": "success"}, {"VERDICT": "success"},
                           {"COMPLETE": "true"}, {"FAILURES": "false"}):
            with self.subTest(unexpected=unexpected):
                self.assertNotEqual(workflow_gate(**{**fields, **unexpected}).returncode, 0)

    def test_no_build_selection_rejects_unexpected_outputs(self):
        fields = dict(BUILD="false", ARCHIVE="skipped", SHARDS="", SHARD="skipped", VERDICT="skipped",
                      COMPLETE="", FAILURES="")
        for unexpected in ({"SHARDS": "[]"}, {"COMPLETE": "true"}, {"FAILURES": "false"}):
            with self.subTest(unexpected=unexpected):
                self.assertNotEqual(workflow_gate(**{**fields, **unexpected}).returncode, 0)


class MainPromotionGateTests(unittest.TestCase):
    def test_successful_selected_rust_units_allow_promotion(self):
        workflow = (ROOT / ".forgejo/workflows/main-fast-lane.yml").read_text()
        gate = workflow.split("\n  promotion_gate:\n", 1)[1]
        self.assertIn("RUST_UNITS_REQUIRED: ${{ needs.scope.outputs.rust_units }}", gate)
        result = main_promotion_gate()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_selected_rust_units_must_succeed(self):
        for result in ("skipped", "failure", "cancelled", "", None):
            with self.subTest(result=result):
                self.assertNotEqual(main_promotion_gate(RUST_UNITS_RESULT=result).returncode, 0)

    def test_explicitly_unaffected_rust_units_may_be_skipped(self):
        result = main_promotion_gate(RUST_UNITS_REQUIRED="false", RUST_UNITS_RESULT="skipped")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotEqual(main_promotion_gate(RUST_UNITS_REQUIRED="false", RUST_UNITS_RESULT="failure").returncode, 0)

    def test_missing_or_unknown_rust_unit_scope_refuses_promotion(self):
        for required in (None, "", "unknown", "TRUE"):
            with self.subTest(required=required):
                self.assertNotEqual(main_promotion_gate(RUST_UNITS_REQUIRED=required).returncode, 0)

    def test_scope_structure_and_preflight_must_succeed(self):
        for stage in ("SCOPE_RESULT", "STRUCTURE_RESULT", "PREFLIGHT_RESULT"):
            for result in ("skipped", "failure", "cancelled", "", None):
                with self.subTest(stage=stage, result=result):
                    self.assertNotEqual(main_promotion_gate(**{stage: result}).returncode, 0)


class TestDiskTests(unittest.TestCase):
    """A shard refuses a runner whose temp filesystem is under the playback
    cache's floor instead of reporting the cache's refusals as test failures."""

    @staticmethod
    def filesystem(total, free, fragment=4096):
        return lambda _directory: os.statvfs_result(
            (fragment, fragment, total // fragment, free // fragment, free // fragment,
             0, 0, 0, 0, 255))

    def test_the_floor_is_the_playback_caches_own(self):
        source = (ROOT / "crates/plurxd-media/src/playback_cache.rs").read_text()
        self.assertIn("const GIB: u64 = 1024 * 1024 * 1024;", source)
        self.assertIn("GIB.max(self.total / 50)", source)
        self.assertEqual(ru.CACHE_FLOOR_MIN_BYTES, 1024 ** 3)
        self.assertEqual(ru.CACHE_FLOOR_FRACTION, 50)
        self.assertEqual(ru.cache_floor(10 * 2 ** 30), 2 ** 30)
        self.assertEqual(ru.cache_floor(1000 * 2 ** 30), 20 * 2 ** 30)

    def test_a_disk_under_the_cache_floor_stops_the_shard_and_names_the_runner(self):
        # 1 TiB with 2% free: every cache reservation would be refused.
        full = self.filesystem(1024 * 2 ** 30, 1024 * 2 ** 30 // 50)
        with mock.patch.dict(os.environ, {"RUNNER_NAME": "lab5-general-2"}):
            with self.assertRaisesRegex(ru.UnitsError, "lab5-general-2 cannot run unit tests"):
                ru.require_test_disk("/tmp", statvfs=full)
        # A small temp filesystem is held to the 1 GiB minimum, not to 2%.
        small = self.filesystem(900 * 2 ** 20, 890 * 2 ** 20)
        with self.assertRaises(ru.UnitsError):
            ru.require_test_disk("/tmp", statvfs=small)

    def test_a_disk_with_the_floor_and_headroom_free_runs(self):
        total = 1000 * 2 ** 30
        enough = self.filesystem(total, ru.cache_floor(total) + ru.TEST_DISK_HEADROOM_BYTES)
        with mock.patch("sys.stdout", io.StringIO()) as out:
            ru.require_test_disk("/tmp", statvfs=enough)
        self.assertIn("test disk:", out.getvalue())

    def test_more_threads_do_not_widen_the_cpus_the_tests_see(self):
        # A development check runs four threads. The daemon's software budget
        # follows the CPU count, so with a fourth CPU it could pass a test that
        # fails on a lane shard, and the lane would adopt that pass.
        plan = {"run": 9, "head": "a" * 40, "filters": ["all()"], "serial_filters": [], "crates": {}}
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(ru, "STATE", Path(directory)), \
                mock.patch.object(ru, "EXTRACT", Path(directory, "extract")), \
                mock.patch.object(ru, "require_test_disk"), \
                mock.patch.object(ru.os, "sched_getaffinity", return_value={0, 1, 2, 3}, create=True), \
                mock.patch.object(ru.os, "sched_setaffinity", create=True) as pinned, \
                mock.patch.object(ru, "run_nextest", return_value=(0, {})) as nextest, \
                mock.patch("sys.stdout", io.StringIO()):
            ru.run_shard_tests(plan, "archive.tar.zst", 1, 1, 4, Path(directory), checked="d" * 64)
        pinned.assert_called_once_with(0, [0, 1, 2])
        command = nextest.call_args.args[0]
        self.assertEqual(command[command.index("--test-threads") + 1], "4")

    def test_shards_slice_the_plan_and_ask_nextest_for_its_event_stream(self):
        plan = {"run": 9, "head": "a" * 40, "filters": ["all()"], "serial_filters": ["test(=s::c)"],
                "archive": {"bytes": 7, "sha256": "d" * 64},
                "crates": {"app": {"remaining": ["app t::a"], "serial": ["app s::c"]}}}
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(ru, "STATE", Path(directory)), \
                mock.patch.object(ru, "EXTRACT", Path(directory, "extract")), \
                mock.patch.object(ru, "require_test_disk"), mock.patch.object(ru, "bound_cpus"), \
                mock.patch.object(ru, "run_nextest", return_value=(0, {})) as nextest, \
                mock.patch("sys.stdout", io.StringIO()):
            ru.run_shard_tests(plan, "archive.tar.zst", 1, 3, 2, Path(directory), checked="d" * 64)
            receipt = json.loads(Path(directory, "shard", "receipt.json").read_text())
        # The receipt names the digest run_shard checked, for the verdict to hold to its plan.
        self.assertEqual(receipt["archive"], "d" * 64)
        partition, serial = [call.args[0] for call in nextest.call_args_list]
        self.assertEqual(partition[partition.index("--partition") + 1], "slice:1/3")
        self.assertNotIn("--partition", serial)
        # Every test the plan may run is offered to the checkpoint mapping.
        self.assertEqual(nextest.call_args_list[0].args[1], {"app t::a", "app s::c"})
        # The stream is run_nextest's own business: a caller that runs the
        # command itself (the reviewed continuation) gets plain nextest.
        self.assertNotIn("--message-format", ru.nextest_command("archive.tar.zst", ["all()"], []))

    def test_nextest_gets_the_stream_arguments_with_the_variable_that_enables_them(self):
        process = mock.MagicMock()
        process.__enter__.return_value = process
        process.stdout, process.stderr = io.StringIO(""), io.StringIO("")
        process.wait.return_value = 4
        with tempfile.TemporaryDirectory() as directory, \
                mock.patch.object(ru, "JUNIT_REPORT", Path(directory, "absent.xml")), \
                mock.patch.object(ru.subprocess, "Popen", return_value=process) as popen, \
                mock.patch("sys.stdout", io.StringIO()):
            ru.run_nextest(["cargo-nextest", "nextest", "run"])
        command, options = popen.call_args.args[0], popen.call_args.kwargs
        self.assertEqual(tuple(command[-len(ru.STREAM_ARGUMENTS):]), ru.STREAM_ARGUMENTS)
        self.assertEqual(options["env"]["NEXTEST_EXPERIMENTAL_LIBTEST_JSON"], "1")
        self.assertEqual((options["stdout"], options["stderr"]), (ru.subprocess.PIPE, ru.subprocess.PIPE))

    def test_the_verdict_job_can_read_shard_logs(self):
        workflow = (ROOT / ".forgejo/workflows/rust-units.yml").read_text()
        verdict = workflow.split("\n  verdict:\n", 1)[1].split("\n  rust_units_recheck:\n", 1)[0]
        step = verdict.split("        id: verdict\n", 1)[1].split("      - name:", 1)[0]
        self.assertIn("GITHUB_TOKEN: ${{ github.token }}", step)

    def test_the_merge_base_check_runs_tests_on_the_checkout_disk(self):
        # The container's /tmp is an overlay that custody refuses, so a
        # merge-base run there reports every custody test as failing on main.
        workflow = (ROOT / ".forgejo/workflows/rust-units.yml").read_text()
        baseline = workflow.split("\n  rust_units_baseline:\n", 1)[1].split("\n  gate:\n", 1)[0]
        step = baseline.split("Run the failing tests at the merge-base and classify them", 1)[1]
        step = step.split("      - name:", 1)[0]
        scratch = step.index('scratch_parent="$PWD/target/rust-units"')
        alias = step.index('python3 -m validation.rust_units test-tmp --under "$scratch_parent"')
        self.assertLess(scratch, alias)
        self.assertLess(alias, step.index("export TMPDIR"))
        self.assertLess(step.index("export TMPDIR"), step.index("cargo nextest run"))
        self.assertIn('rm -rf -- "$(dirname -- "$TMPDIR")"', step)

    @staticmethod
    def merge_base_step():
        workflow = (ROOT / ".forgejo/workflows/rust-units.yml").read_text()
        baseline = workflow.split("\n  rust_units_baseline:\n", 1)[1].split("\n  gate:\n", 1)[0]
        step = baseline.split("Run the failing tests at the merge-base and classify them", 1)[1]
        return step.split("      - name:", 1)[0]

    def test_the_merge_base_listing_selects_the_features_its_run_does(self):
        # Ported from #2691 (effort E-0EB3856BCA). A listing built without the
        # run's features does not compile plurxd-media-core's tests, so the
        # step could not classify a failure (lane run 17120).
        step = self.merge_base_step()
        self.assertEqual(step.count('whole=(--workspace --exclude plurx-cluster-check "${features[@]}")'), 1)
        self.assertEqual(step.count('cargo nextest list --locked "${build[@]}" '), 1)
        self.assertEqual(step.count('cargo nextest run --locked "${build[@]}" '), 1)
        self.assertEqual(step.count("--features plurxd/cluster"), 1)
        self.assertLess(step.index("features=()"), step.index("cargo nextest list"))
        self.assertEqual(ru.LANE_FEATURES, ("plurxd/cluster",))

    def test_the_merge_base_features_follow_the_merge_base_tree(self):
        # Read from the merge-base's own plurxd manifest: one with no cluster
        # feature (before the split) gets no --features argument at all.
        step = self.merge_base_step()
        start = step.index("          features=()\n")
        end = step.index("          fi\n", start) + len("          fi\n")
        snippet = textwrap.dedent(step[start:end])
        for manifest, expected in (("[features]\ncluster = [\"plurx-core/hiqlite-store\"]\n",
                                    ["--features", "plurxd/cluster"]),
                                   ("[features]\ndefault = []\n", [])):
            with tempfile.TemporaryDirectory() as tree:
                (Path(tree) / "crates/plurxd").mkdir(parents=True)
                (Path(tree) / "crates/plurxd/Cargo.toml").write_text(manifest)
                out = subprocess.run(["bash", "--noprofile", "--norc", "-e", "-o", "pipefail", "-c",
                                      snippet + 'printf "%s\\n" "${#features[@]}" "${features[@]}"'],
                                     cwd=tree, stdout=subprocess.PIPE, text=True, check=True).stdout
                count, *args = out.splitlines()
                self.assertEqual((int(count), args), (len(expected), expected), manifest)

    def test_the_merge_base_falls_back_to_the_whole_workspace(self):
        # The step's own shell up to the listing, with `cargo` and the helper replaced.
        step = self.merge_base_step()
        start = step.index("          features=()\n")
        snippet = textwrap.dedent(step[start:step.index("          base=()\n", start)])
        whole = "--workspace --exclude plurx-cluster-check"
        for helper, narrow_fails, expected in (("echo --package; echo app", False, ["--package app"]),
                                               ("echo --package; echo app", True, ["--package app", whole]),
                                               ("exit 1", False, [whole]), ("true", False, [whole])):
            with self.subTest(helper=helper, narrow_fails=narrow_fails), tempfile.TemporaryDirectory() as tree:
                (Path(tree) / "crates/plurxd").mkdir(parents=True)
                (Path(tree) / "crates/plurxd/Cargo.toml").write_text("[features]\n")
                (Path(tree) / "bin").mkdir()
                for name, body in (("python3", f'case "$*" in *baseline-packages*) {helper} ;; esac'),
                                   ("cargo", 'echo "$*" >> calls; case "$*" in *--package*) '
                                             f'exit {int(narrow_fails)} ;; esac')):
                    (Path(tree) / "bin" / name).write_text("#!/bin/sh\n" + body + "\n")
                    (Path(tree) / "bin" / name).chmod(0o755)
                result = subprocess.run(
                    ["bash", "--noprofile", "--norc", "-e", "-o", "pipefail", "-c", snippet + 'echo "listed=$listed"'],
                    cwd=tree, stdout=subprocess.PIPE, text=True, check=True,
                    env={"PATH": f"{tree}/bin:{os.environ['PATH']}", "RUST_UNITS_TOOLS": tree,
                         "GITHUB_WORKSPACE": tree, "listing": f"{tree}/listing"})
                calls = [line.removeprefix("nextest list --locked ").split(" --config-file", 1)[0]
                         for line in (Path(tree) / "calls").read_text().splitlines()]
                self.assertEqual(calls, expected)
                self.assertIn("listed=0", result.stdout)

    def test_test_scratch_is_named_through_a_symlink_on_the_same_disk(self):
        # Darwin reaches its temporary directory through /var -> /private/var
        # and fs_secure's no-follow walker refuses that component. The shard's
        # TMPDIR goes through a symlink too, so a fixture that forgets the
        # canonical temporary root fails in CI, not only on a developer Mac.
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory) / "checkout" / "target" / "rust-units"
            with mock.patch.object(ru, "STATE", state), mock.patch.dict(os.environ):
                scratch = ru.use_checkout_test_tmp()
                tmpdir = Path(os.environ["TMPDIR"])
                self.assertEqual(tempfile.gettempdir(), str(tmpdir))
            tempfile.tempdir = None
            self.assertEqual(scratch.parent, state.resolve())
            self.assertTrue(tmpdir.is_symlink())
            self.assertNotEqual(os.path.realpath(tmpdir), str(tmpdir))
            real = Path(os.path.realpath(tmpdir))
            self.assertEqual(real, (scratch / "real").resolve())
            self.assertEqual(real.stat().st_dev, scratch.stat().st_dev)
            # A no-follow open of the alias is refused, as fs_secure refuses /var.
            with self.assertRaises(OSError):
                os.open(tmpdir, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
            (real / "written").write_text("x")
            ru.shutil.rmtree(scratch)
            self.assertFalse(scratch.exists())
            self.assertTrue(state.exists())

    def test_the_test_tmp_command_prints_the_alias(self):
        with tempfile.TemporaryDirectory() as directory, \
                mock.patch("sys.stdout", io.StringIO()) as out:
            self.assertEqual(ru.main(["test-tmp", "--under", directory]), 0)
            alias = Path(out.getvalue().strip())
            self.assertTrue(alias.is_symlink())
            self.assertEqual(alias.parent.parent, Path(directory).resolve())

    def test_the_plan_states_its_archive_and_a_shard_refuses_any_other(self):
        with tempfile.TemporaryDirectory() as directory:
            archive = Path(directory) / "archive.tar.zst"
            archive.write_bytes(b"the archive the listing was read from")
            identity = ru.archive_identity(archive)
            self.assertEqual(identity, {"bytes": 37, "sha256": hashlib.sha256(archive.read_bytes()).hexdigest()})
            written = {}
            with mock.patch.object(ru, "read_json", return_value={}), \
                    mock.patch.object(ru.Config, "load"), \
                    mock.patch.object(ru, "make_plan", return_value={"crates": {}, "shards": 1, "executor": "shards"}), \
                    mock.patch.object(ru, "write_json", side_effect=lambda path, plan: written.update(plan)), \
                    mock.patch.object(ru, "summarize"), mock.patch.object(ru, "emit"):
                ru.command_plan(SimpleNamespace(selection="s", pending="p", listing="l", archive=archive,
                                                output="plan"))
            self.assertEqual(written["archive"], identity)
            self.assertEqual(ru.require_archive({"archive": identity}, archive), identity["sha256"])

            same_size = archive.read_bytes().replace(b"the", b"THE", 1)
            for stated, contents, message in (
                    (identity, archive.read_bytes()[:-1], "the archive is 36 bytes; the plan states 37"),
                    (identity, same_size, "the archive's SHA-256 is"),
                    (None, archive.read_bytes(), "does not state its archive"),
                    ({"bytes": 37}, archive.read_bytes(), "does not state its archive"),
                    ({"bytes": "37", "sha256": identity["sha256"]}, archive.read_bytes(), "does not state"),
                    ({"bytes": True, "sha256": identity["sha256"]}, archive.read_bytes(), "does not state"),
                    ({"bytes": 37, "sha256": identity["sha256"].upper()}, archive.read_bytes(), "does not state")):
                archive.write_bytes(contents)
                plan = {"shards": 1, "filters": ["all()"], "serial_filters": []}
                if stated is not None:
                    plan["archive"] = stated
                path = Path(directory) / "plan.json"
                path.write_text(json.dumps(plan))
                with self.subTest(message=message, stated=stated), \
                        mock.patch.object(ru, "run_shard_tests") as tests, \
                        mock.patch.object(ru, "use_checkout_test_tmp") as scratch:
                    with self.assertRaisesRegex(ru.UnitsError, message):
                        ru.run_shard(path, archive, 1, 2)
                    tests.assert_not_called()
                    scratch.assert_not_called()

    def test_the_shard_receipt_names_the_digest_it_measured(self):
        with tempfile.TemporaryDirectory() as directory:
            plan = Path(directory) / "plan.json"
            archive = Path(directory) / "archive.tar.zst"
            archive.write_bytes(b"archive")
            identity = ru.archive_identity(archive)
            plan.write_text(json.dumps({"shards": 1, "filters": ["all()"], "serial_filters": [],
                                        "archive": identity}))
            with mock.patch.object(ru, "use_checkout_test_tmp", return_value=Path(directory, "tmp")), \
                    mock.patch.object(ru, "run_shard_tests") as tests:
                ru.run_shard(plan, archive, 1, 2)
            self.assertEqual(tests.call_args.kwargs["checked"], identity["sha256"])

    def test_the_shard_checks_the_disk_before_it_runs_a_test(self):
        with tempfile.TemporaryDirectory() as directory:
            plan = Path(directory) / "plan.json"
            archive = Path(directory) / "archive.tar.zst"
            archive.write_bytes(b"archive")
            plan.write_text(json.dumps({"shards": 1, "filters": ["all()"], "serial_filters": [],
                                        "archive": ru.archive_identity(archive)}))
            state = Path(directory) / "checkout"
            with mock.patch.object(ru, "STATE", state), \
                    mock.patch.dict(os.environ), \
                    mock.patch.object(ru, "require_test_disk",
                                      side_effect=ru.UnitsError("full")) as check, \
                    mock.patch.object(ru, "run_nextest") as nextest:
                with self.assertRaises(ru.UnitsError):
                    ru.run_shard(plan, archive, 1, 2)
            tempfile.tempdir = None
            check.assert_called_once()
            test_tmp = check.call_args.args[0]
            self.assertEqual(test_tmp.parent, state.resolve())
            nextest.assert_not_called()
            self.assertFalse(test_tmp.exists())

    def test_the_shard_runs_its_tests_under_an_empty_checkout_temp_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            plan = Path(directory) / "plan.json"
            archive = Path(directory) / "archive.tar.zst"
            archive.write_bytes(b"archive")
            plan.write_text(json.dumps({"shards": 1, "filters": ["all()"], "serial_filters": [],
                                        "archive": ru.archive_identity(archive)}))
            state = Path(directory) / "checkout"
            state.mkdir()
            sibling = Path(directory) / "other-owner"
            sibling.mkdir()
            sentinel = sibling / "left-by-another-shard"
            sentinel.write_text("retain")
            stale_link = state / "tmp"
            stale_link.symlink_to(sibling, target_is_directory=True)
            seen = {}

            def disk(path):
                seen["scratch"] = path
                seen["tmpdir"] = os.environ["TMPDIR"]
                seen["gettempdir"] = tempfile.gettempdir()
                seen["entries"] = sorted(p.name for p in Path(os.environ["TMPDIR"]).iterdir())
                raise ru.UnitsError("stop after the temp directory is chosen")

            with mock.patch.object(ru, "STATE", state), \
                    mock.patch.dict(os.environ), \
                    mock.patch.object(ru, "require_test_disk", side_effect=disk):
                with self.assertRaises(ru.UnitsError):
                    ru.run_shard(plan, archive, 1, 2)
            tempfile.tempdir = None
            test_tmp = Path(seen["tmpdir"])
            scratch = Path(seen["scratch"])
            self.assertEqual(scratch.parent, state.resolve())
            self.assertEqual(test_tmp.parent, scratch)
            self.assertEqual(seen["gettempdir"], str(test_tmp))
            self.assertEqual(seen["entries"], [])
            self.assertFalse(scratch.exists())
            self.assertTrue(stale_link.is_symlink())
            self.assertEqual(sentinel.read_text(), "retain")


if __name__ == "__main__":
    unittest.main()
