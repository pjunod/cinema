"""The cluster-facade census may only tighten.

`crates/plurxd-http/src/cluster/census.rs` pins, per production file and class,
every place feature code reaches around `state.cluster` to the raw
membership, replication and serving handles (docs/cluster/
CLUSTER-FACADE-BUILD.md section 4.1). The Rust test keeps the pins equal to
the source; it cannot see history, so a change that adds a reach-around and
raises its pin in the same commit passes there. This test reads the census
at the merge base and at HEAD and refuses anything that loosens it:

* a `CEILING` above the base's;
* a (file, class) pin that is new, or above its base value — moving a site
  from one file to another is a new reach-around in the second file;
* an `EXEMPT` path the base did not exempt, in a crate the base counted;
* a daemon crate the base counted that HEAD does not (a crate added to
  `UNCOUNTED`, or a fixed sibling list that leaves one out);
* a name dropped from `TYPES`, `ROLE` or `ROSTER`, or one added to
  `NOT_CLUSTER`, either of which stops counting a spelling;
* a name dropped from `BACKEND_ONLY`, the cluster mechanisms the facade's
  standalone backend must not reach (`cluster.rs` names them only under
  `cfg(feature = "cluster")`).

The base is the merge base of HEAD and `PLURX_VALIDATION_BASE`, else of HEAD
and `PLURX_VALIDATION_MERGE_TARGET` or `origin/main`. The fast lane names
main's current tip there, so it is a commit to find the fork from, never the
baseline itself: a name main added after the branch was cut is not one the
branch dropped. A history with several merge bases is held to each.

That alone would miss a merge that restores what main removed: a branch that
moves a row main deleted merges cleanly with the row back. So the census of
HEAD merged into the target's tip (`PLURX_VALIDATION_MERGE_TARGET`, else the
named base, else `origin/main`) may not be looser than the tip's either. A
merge that conflicts cannot land, and its resolution is judged in turn.

Under CI (`CI` or `GITHUB_ACTIONS` set), or when a base was named, a base
that cannot be resolved fails; a local checkout without one skips, saying so.
A base without the census file (the pull request that adds it) has no baseline.

Scope. The census counts every `plurxd*` crate but those `UNCOUNTED` names.
Before that, a census in plurxd-http counted itself and a fixed
`CENSUS_SIBLINGS` list, and the legacy census in `crates/plurxd` counted the
whole daemon. A file can only gain an exemption by loosening if its crate was
counted: making a file of a crate the base did not count exempt, while
counting the rest of that crate, tightens the census.
"""

from __future__ import annotations

from dataclasses import dataclass
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[2]
CENSUS = "crates/plurxd-http/src/cluster/census.rs"
LEGACY_CENSUS = "crates/plurxd/src/cluster/census.rs"
CEILING = re.compile(r"^const CEILING: usize = (\d+);$", re.MULTILINE)
STRING = re.compile(r'"((?:[^"\\]|\\.)*)"')
PIN = re.compile(r'\(\s*"([^"]+)",\s*"([^"]+)",\s*(\d+)\s*,?\s*\)')


HTTP_CRATE = "plurxd-http"


@dataclass
class Census:
    ceiling: int
    pins: dict[tuple[str, str], int]
    exempt: set[str]
    names: dict[str, set[str]]
    # The fixed sibling list of an older census in plurxd-http; None when the
    # census counts every daemon crate but the uncounted.
    siblings: set[str] | None = None
    uncounted: frozenset[str] = frozenset()

    def counts(self, crate: str) -> bool:
        if self.siblings is not None:
            return crate == HTTP_CRATE or crate in self.siblings
        return crate not in self.uncounted


def crate_of(path: str) -> str:
    """The crate a census key names: `<crate>/<path>`, else plurxd-http."""
    first = path.split("/", 1)[0]
    return first if "/" in path and first.startswith("plurxd") else HTTP_CRATE


UNCOUNTED_DECLARATION = re.compile(
    r"^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?(?:const|static)[ \t]+UNCOUNTED\b", re.MULTILINE)
CANONICAL_UNCOUNTED = re.compile(r"^const UNCOUNTED: &\[\(&str, &str\)\] = &\[", re.MULTILINE)


def head_scope_errors(source: str) -> list[str]:
    """HEAD must declare its scope the one way this test reads: exactly one
    `const UNCOUNTED: &[(&str, &str)] = &[ … ];` and no fixed sibling list. A
    reshaped declaration would otherwise read as uncounting nothing."""
    found = []
    if len(UNCOUNTED_DECLARATION.findall(source)) != 1 or len(CANONICAL_UNCOUNTED.findall(source)) != 1:
        found.append("the census must declare scope as exactly one "
                     "`const UNCOUNTED: &[(&str, &str)] = &[ … ];`")
    if re.search(r"\bCENSUS_SIBLINGS\b", source):
        found.append("the census must count every daemon crate but UNCOUNTED, not a CENSUS_SIBLINGS list")
    return found


def daemon_crates() -> set[str]:
    crates = ROOT / "crates"
    if not crates.is_dir():
        return set()
    return {path.name for path in crates.iterdir()
            if path.name.startswith("plurxd") and (path / "src").is_dir()}


def ceiling(source: str) -> int:
    found = CEILING.findall(source)
    if len(found) != 1:
        raise ValueError(f"{CENSUS} must declare exactly one `const CEILING: usize = N;`")
    return int(found[0])


def block(source: str, name: str, strict: bool = True) -> str:
    """The body of `const NAME: … = &[ … ];`; at a base, an older census
    without the list reads as an empty one."""
    match = re.search(rf"^const {name}: [^=]+= &\[(.*?)\];", source, re.MULTILINE | re.DOTALL)
    if match is None and not strict:
        return ""
    if match is None:
        raise ValueError(f"{CENSUS} declares no `const {name}`")
    return match.group(1)


def first_strings(body: str) -> set[str]:
    """The first string of each `(…)` tuple, or every string of a flat list."""
    tuples = re.findall(r"\(\s*(\"(?:[^\"\\]|\\.)*\")", body)
    if tuples:
        return {STRING.match(item).group(1) for item in tuples}
    return set(STRING.findall(body))


def parse(source: str, strict: bool = True, legacy: bool = False) -> Census:
    siblings = None
    if not legacy and re.search(r"^const CENSUS_SIBLINGS:", source, re.MULTILINE):
        siblings = set(STRING.findall(block(source, "CENSUS_SIBLINGS")))
    return Census(
        ceiling=ceiling(source),
        pins={(f, c): int(n) for f, c, n in PIN.findall(block(source, "REACH_AROUNDS"))},
        exempt=first_strings(block(source, "EXEMPT")),
        names={
            name: first_strings(block(source, name, strict))
            for name in ("TYPES", "ROLE", "ROSTER", "NOT_CLUSTER", "BACKEND_ONLY")
        },
        siblings=siblings,
        uncounted=frozenset(first_strings(block(source, "UNCOUNTED", strict=False))),
    )


def loosened(base: Census | None, head: Census) -> list[str]:
    """Every way HEAD's census is looser than the base's."""
    if base is None:
        return []
    found = []
    if head.ceiling > base.ceiling:
        found.append(f"CEILING rose from {base.ceiling} to {head.ceiling}")
    for key, count in sorted(head.pins.items()):
        before = base.pins.get(key)
        if before is None:
            found.append(f"{key[0]} [{key[1]}]: a new pin ({count})")
        elif count > before:
            found.append(f"{key[0]} [{key[1]}]: pin rose from {before} to {count}")
    for path in sorted(head.exempt - base.exempt):
        if base.counts(crate_of(path)):
            found.append(f"EXEMPT gained {path}")
    known = daemon_crates() | base.uncounted | head.uncounted | (base.siblings or set()) \
        | (head.siblings or set()) | {crate_of(path) for path in base.exempt | head.exempt}
    for crate in sorted(known):
        if base.counts(crate) and not head.counts(crate):
            found.append(f"the census stopped counting {crate}")
    for name in ("TYPES", "ROLE", "ROSTER", "BACKEND_ONLY"):
        for dropped in sorted(base.names[name] - head.names[name]):
            found.append(f"{name} dropped {dropped}")
    for added in sorted(head.names["NOT_CLUSTER"] - base.names["NOT_CLUSTER"]):
        found.append(f"NOT_CLUSTER gained {added}")
    return found


def _git(*args: str) -> str:
    return subprocess.run(
        ["git", *args], cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout


class Unresolvable(Exception):
    pass


@dataclass
class Comparison:
    bases: list[str]
    tip: str
    merged: str | None  # the tree of HEAD merged into the tip; None on a conflict


def merged_tree(tip: str) -> str | None:
    command = ["git", "merge-tree", "--write-tree", tip, "HEAD"]
    merged = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
    if merged.returncode == 1:
        return None
    if merged.returncode != 0:
        # The base did resolve, so this is never a reason to skip the rule.
        raise Unresolvable(f"the merge with {tip} cannot be built: {merged.stderr.strip()}")
    return merged.stdout.split("\n", 1)[0].strip()


def resolve_comparison() -> Comparison | None:
    """What HEAD is judged against; None only on a local checkout that has no base."""
    named = os.environ.get("PLURX_VALIDATION_BASE")
    strict = bool(named or os.environ.get("CI") or os.environ.get("GITHUB_ACTIONS"))
    try:
        target = os.environ.get("PLURX_VALIDATION_MERGE_TARGET")
        bases = _git("merge-base", "--all", "HEAD", named or target or "origin/main").split()
        tip = _git("rev-parse", "--verify", f"{target or named or 'origin/main'}^{{commit}}").strip()
        return Comparison(bases, tip, merged_tree(tip))
    except (subprocess.CalledProcessError, FileNotFoundError) as error:
        if strict:
            raise Unresolvable(f"the census base cannot be resolved: {error}") from error
        return None


def base_census(base: str) -> Census | None:
    for path in (CENSUS, LEGACY_CENSUS):
        try:
            source = _git("show", f"{base}:{path}")
        except subprocess.CalledProcessError:
            continue
        return parse(source, strict=False, legacy=path == LEGACY_CENSUS)
    return None


def findings() -> list[str] | None:
    """What this checkout's census loosens; None when a local checkout has no base."""
    source = (ROOT / CENSUS).read_text(encoding="utf-8")
    head = parse(source)
    scope = head_scope_errors(source)
    against = resolve_comparison()
    if against is None:
        return None
    found = scope + [item for base in against.bases for item in loosened(base_census(base), head)]
    if not found and against.merged is not None:
        merged = base_census(against.merged)
        if merged is not None:
            found = [f"merged with main's tip: {item}" for item in loosened(base_census(against.tip), merged)]
    return list(dict.fromkeys(found))


SOURCE = """
const TYPES: &[&str] = &[
    "MembershipManager",
    "ServingFence",
];
const BACKEND_ONLY: &[&str] = &["hiqlite", "MembershipManager"];
const ROLE: &[&str] = &["is_replicated"];
const ROSTER: &[&str] = &["activity_peers", "media_peers"];
const NOT_CLUSTER: &[(&str, &str)] = &[
    ("status", "every HTTP response has one"),
];
const EXEMPT: &[(&str, &str)] = &[
    ("cluster.rs", "the facade itself"),
    (
        "serving_fence.rs",
        "the fence",
    ),
];
const REACH_AROUNDS: &[(&str, &str, usize)] = &[
    ("a.rs", "membership", 3),
    ("b.rs", "roster", 2),
];
const UNCOUNTED: &[(&str, &str)] = &[];
const CEILING: usize = 5;
"""


class ClusterFacadeRatchetTest(unittest.TestCase):
    def test_the_census_never_loosens_against_the_merge_base(self) -> None:
        found = findings()
        if found is None:
            self.skipTest("no merge base in this checkout (no origin/main); CI names one")
        self.assertEqual(found, [])

    def test_the_census_source_parses(self) -> None:
        census = parse(SOURCE)
        self.assertEqual(census.ceiling, 5)
        self.assertEqual(census.pins, {("a.rs", "membership"): 3, ("b.rs", "roster"): 2})
        self.assertEqual(census.exempt, {"cluster.rs", "serving_fence.rs"})
        self.assertEqual(census.names["ROSTER"], {"activity_peers", "media_peers"})
        self.assertEqual(census.names["NOT_CLUSTER"], {"status"})
        head = parse((ROOT / CENSUS).read_text(encoding="utf-8"))
        self.assertEqual(sum(head.pins.values()), head.ceiling)
        self.assertIn("MembershipManager", head.names["TYPES"])
        self.assertIn("hiqlite", head.names["BACKEND_ONLY"])

    def edited(self, old: str, new: str) -> Census:
        self.assertIn(old, SOURCE)
        return parse(SOURCE.replace(old, new))

    def test_a_raised_ceiling_is_refused_and_a_lowered_one_lands(self) -> None:
        base = parse(SOURCE)
        raised = self.edited("CEILING: usize = 5", "CEILING: usize = 6")
        self.assertEqual(loosened(base, raised), ["CEILING rose from 5 to 6"])
        lowered = self.edited('("b.rs", "roster", 2)', '("b.rs", "roster", 1)')
        self.assertEqual(loosened(base, lowered), [])
        self.assertEqual(loosened(None, raised), [], "a base without the census has no baseline")

    def test_a_moved_or_raised_pin_is_refused(self) -> None:
        base = parse(SOURCE)
        moved = self.edited('("b.rs", "roster", 2)', '("c.rs", "roster", 2)')
        self.assertEqual(loosened(base, moved), ["c.rs [roster]: a new pin (2)"])
        raised = self.edited('("a.rs", "membership", 3)', '("a.rs", "membership", 4)')
        self.assertIn("a.rs [membership]: pin rose from 3 to 4", loosened(base, raised))

    def test_a_grown_exemption_is_refused(self) -> None:
        base = parse(SOURCE)
        grown = self.edited('("cluster.rs", "the facade itself"),', '("cluster.rs", "the facade itself"),\n    ("live_tv.rs", "x"),')
        self.assertEqual(loosened(base, grown), ["EXEMPT gained live_tv.rs"])

    def test_an_exemption_in_a_crate_the_base_did_not_count_tightens(self) -> None:
        listed = 'const CEILING: usize = 5;'
        base = parse(SOURCE.replace(listed, 'const CENSUS_SIBLINGS: &[&str] = &["plurxd", "plurxd-app"];\n' + listed))
        widened = self.edited('("cluster.rs", "the facade itself"),',
                              '("cluster.rs", "the facade itself"),\n    ("plurxd-cluster/cluster.rs", "the facade"),')
        self.assertEqual(loosened(base, widened), [])
        grown = self.edited('("cluster.rs", "the facade itself"),',
                            '("cluster.rs", "the facade itself"),\n    ("plurxd-app/state.rs", "x"),')
        self.assertEqual(loosened(base, grown), ["EXEMPT gained plurxd-app/state.rs"])
        self.assertEqual(loosened(parse(SOURCE), widened), ["EXEMPT gained plurxd-cluster/cluster.rs"],
                         "once the base counts every crate, every gained exemption is refused")

    def test_a_narrowed_scope_is_refused(self) -> None:
        listed = 'const CEILING: usize = 5;'
        crates = {"plurxd", "plurxd-cluster", "plurxd-http", "plurxd-media"}
        with mock.patch(f"{__name__}.daemon_crates", return_value=crates):
            base = parse(SOURCE)
            uncounted = parse(SOURCE.replace(
                'const UNCOUNTED: &[(&str, &str)] = &[];', 'const UNCOUNTED: &[(&str, &str)] = &[("plurxd-media", "x")];'))
            self.assertEqual(loosened(base, uncounted), ["the census stopped counting plurxd-media"])
            self.assertEqual(loosened(uncounted, base), [], "counting a crate again tightens")
            fixed = parse(SOURCE.replace(
                listed, 'const CENSUS_SIBLINGS: &[&str] = &["plurxd", "plurxd-media"];\n' + listed))
            self.assertEqual(loosened(base, fixed), ["the census stopped counting plurxd-cluster"])
            self.assertEqual(loosened(fixed, base), [], "discovery counts every crate a list named")
            legacy = parse(SOURCE, legacy=True)
            self.assertIsNone(legacy.siblings)
            self.assertEqual(loosened(legacy, fixed), ["the census stopped counting plurxd-cluster"])

    def test_head_declares_scope_the_one_readable_way(self) -> None:
        canonical = 'const UNCOUNTED: &[(&str, &str)] = &[("plurxd-media", "x")];\n'
        self.assertEqual(head_scope_errors(canonical), [])
        self.assertEqual(head_scope_errors((ROOT / CENSUS).read_text(encoding="utf-8")), [])
        for reshaped in (
            'const UNCOUNTED: &[(&str, &str)] =\n    &[("plurxd-media", "x")];\n',
            'pub(crate) const UNCOUNTED: &[(&str, &str)] = &[("plurxd-media", "x")];\n',
            'static UNCOUNTED: &[(&str, &str)] = &[("plurxd-media", "x")];\n',
            'const UNCOUNTED: [(&str, &str); 1] = [("plurxd-media", "x")];\n',
            canonical + canonical,
            "",
        ):
            self.assertTrue(head_scope_errors(reshaped), reshaped)
        self.assertEqual(
            head_scope_errors(canonical + 'const CENSUS_SIBLINGS: &[&str] = &["plurxd"];\n'),
            ["the census must count every daemon crate but UNCOUNTED, not a CENSUS_SIBLINGS list"])

    def test_a_shrunk_name_list_is_refused(self) -> None:
        base = parse(SOURCE)
        self.assertEqual(
            loosened(base, self.edited('"activity_peers", ', "")),
            ["ROSTER dropped activity_peers"],
        )
        self.assertEqual(
            loosened(base, self.edited('    "ServingFence",\n', "")),
            ["TYPES dropped ServingFence"],
        )
        self.assertEqual(
            loosened(base, self.edited('("status", "every HTTP response has one"),', '("status", "x"),\n    ("heartbeat", "x"),')),
            ["NOT_CLUSTER gained heartbeat"],
        )
        self.assertEqual(
            loosened(base, self.edited('&["hiqlite", "MembershipManager"]', '&["hiqlite"]')),
            ["BACKEND_ONLY dropped MembershipManager"],
        )

    def test_a_merge_git_cannot_build_fails_even_locally(self) -> None:
        with mock.patch.dict(os.environ, {"PLURX_VALIDATION_MERGE_TARGET": "HEAD"}):
            for key in ("PLURX_VALIDATION_BASE", "CI", "GITHUB_ACTIONS"):
                os.environ.pop(key, None)
            broken = subprocess.CompletedProcess([], 128, "", "unable to write")
            real = subprocess.run
            with mock.patch("subprocess.run", side_effect=lambda command, **options: broken
                            if "merge-tree" in command else real(command, **options)):
                with self.assertRaisesRegex(Unresolvable, "unable to write"):
                    resolve_comparison()

    def test_an_unresolvable_base_fails_under_ci_and_skips_locally(self) -> None:
        saved = {key: os.environ.get(key) for key in ("PLURX_VALIDATION_BASE", "PLURX_VALIDATION_MERGE_TARGET", "CI", "GITHUB_ACTIONS")}
        try:
            for key in saved:
                os.environ.pop(key, None)
            os.environ["PLURX_VALIDATION_MERGE_TARGET"] = "refs/does/not/exist"
            self.assertIsNone(resolve_comparison(), "a local checkout without a base skips")
            os.environ["CI"] = "true"
            with self.assertRaises(Unresolvable):
                resolve_comparison()
            del os.environ["CI"]
            os.environ["PLURX_VALIDATION_BASE"] = "0" * 40
            with self.assertRaises(Unresolvable):
                resolve_comparison()
        finally:
            for key, value in saved.items():
                if value is None:
                    os.environ.pop(key, None)
                else:
                    os.environ[key] = value


class MergeBaseTest(unittest.TestCase):
    """Real diverged histories: what main did since the fork is not the branch's doing."""

    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.repo = Path(temporary.name)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Census base test")
        self.git("config", "user.email", "census@example.invalid")
        self.git("config", "commit.gpgsign", "false")
        self.git("config", "core.hooksPath", "/dev/null")
        self.shared = self.commit(SOURCE)
        self.git("branch", "pr")
        # Main tightens every way it can after the fork: a new counted name, a
        # removed reach-around and exemption, and the lower ceiling that follows.
        self.tightened = (
            SOURCE.replace('    "ServingFence",\n', '    "ServingFence",\n    "ServingProof",\n')
            .replace('("b.rs", "roster", 2)', '("b.rs", "roster", 1)')
            .replace('    ("cluster.rs", "the facade itself"),\n', "")
            .replace("CEILING: usize = 5", "CEILING: usize = 4")
        )
        self.tip = self.commit(self.tightened)
        self.git("switch", "-q", "pr")
        for patch in (
            mock.patch(f"{__name__}.ROOT", self.repo),
            mock.patch.dict(os.environ, {"PLURX_VALIDATION_BASE": self.tip,
                                         "PLURX_VALIDATION_MERGE_TARGET": "main"}),
        ):
            patch.start()
            self.addCleanup(patch.stop)

    def git(self, *args: str) -> str:
        return subprocess.run(["git", *args], cwd=self.repo, check=True,
                              capture_output=True, text=True).stdout.strip()

    def commit(self, source: str) -> str:
        path = self.repo / CENSUS
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source, encoding="utf-8")
        self.git("add", ".")
        self.git("commit", "-qm", "census")
        return self.git("rev-parse", "HEAD")

    def test_a_branch_behind_a_tightened_main_passes(self) -> None:
        (self.repo / "unrelated.txt").write_text("no census edit\n")
        self.git("add", ".")
        self.git("commit", "-qm", "unrelated")
        self.assertEqual(findings(), [])

    def test_a_branch_that_loosens_fails_though_main_tightened_meanwhile(self) -> None:
        self.commit(
            SOURCE.replace('    "ServingFence",\n', "")
            .replace('("a.rs", "membership", 3)', '("a.rs", "membership", 4)')
            .replace("CEILING: usize = 5", "CEILING: usize = 6")
        )
        self.assertEqual(findings(), [
            "CEILING rose from 5 to 6",
            "a.rs [membership]: pin rose from 3 to 4",
            "TYPES dropped ServingFence",
        ])

    def test_a_branch_that_merged_main_may_not_undo_what_main_tightened(self) -> None:
        self.git("merge", "-q", "--no-edit", self.tip)
        self.assertEqual(findings(), [])
        self.commit(SOURCE)
        self.assertEqual(findings(), [
            "CEILING rose from 4 to 5",
            "b.rs [roster]: pin rose from 1 to 2",
            "EXEMPT gained cluster.rs",
            "TYPES dropped ServingProof",
        ])

    def test_a_clean_merge_may_not_restore_what_main_removed(self) -> None:
        # The branch moves a row main deleted. Against the fork nothing is
        # gained, and Git keeps both edits, so only the merge shows it.
        row = '    ("heartbeat", "a fleet heartbeat"),\n'
        filler = "".join(f'    ("word{n}", "unrelated"),\n' for n in range(8))
        listed = '    ("status", "every HTTP response has one"),\n'
        self.git("switch", "-q", "main")
        self.commit(SOURCE.replace(listed, row + filler + listed))
        self.git("branch", "-f", "pr", "main")
        tip = self.commit(SOURCE.replace(listed, filler + listed))
        self.git("switch", "-q", "pr")
        self.commit(SOURCE.replace(listed, filler + listed + row))
        with mock.patch.dict(os.environ, {"PLURX_VALIDATION_BASE": tip}):
            self.assertEqual(findings(), ["merged with main's tip: NOT_CLUSTER gained heartbeat"])

    def test_every_merge_base_of_a_criss_cross_history_counts(self) -> None:
        # Each side merges the other's first commit, so both commits are best
        # common ancestors and `git merge-base` alone would name only one.
        ours = self.commit(SOURCE.replace('&["hiqlite", "MembershipManager"]',
                                          '&["hiqlite", "MembershipManager", "openraft"]'))
        self.git("merge", "-q", "--no-edit", self.tip)
        self.git("switch", "-q", "main")
        self.git("merge", "-q", "--no-edit", ours)
        (self.repo / "later.txt").write_text("main moved on\n")
        self.git("add", ".")
        self.git("commit", "-qm", "later")
        self.git("switch", "-q", "pr")
        with mock.patch.dict(os.environ, {"PLURX_VALIDATION_BASE": self.git("rev-parse", "main")}):
            self.assertEqual(len(self.git("merge-base", "--all", "HEAD", "main").split()), 2)
            self.assertEqual(findings(), [])
            merged = (self.repo / CENSUS).read_text(encoding="utf-8")
            self.commit(merged.replace('    "ServingProof",\n', ""))
            self.assertEqual(findings(), ["TYPES dropped ServingProof"])
            self.commit(merged.replace(', "openraft"', ""))
            self.assertEqual(findings(), ["BACKEND_ONLY dropped openraft"])


if __name__ == "__main__":
    unittest.main()
