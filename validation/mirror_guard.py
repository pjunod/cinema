"""The public-mirror gate every Forgejo workflow job carries, and how to read past it.

The GitHub mirror receives the same tree as Forgejo. Forgejo and GitHub now
read separate workflow directories. Forgejo jobs also retain their job-level
server guard, and historical commits placed those jobs in .github/workflows.

Receipts and reviewed digests pin the bytes of a workflow's recipe. The gate is
not part of that recipe, so every read of a CI workflow for a digest, a
projection or a comparison goes through `strip`, which removes exactly the
four forms the gate takes and nothing else. A workflow read before the gate
existed passes through unchanged, so one reviewed digest names the same recipe
on both sides of the change.
"""

from functools import lru_cache
import re
import subprocess

GATE = b"github.server_url != 'https://github.com'"
GITHUB_RUN = frozenset({"github-release.yml", "desktop-qualification.yml", "media-runtime-public.yml"})
LEGACY_PREFIX = ".github/workflows/"
FORGEJO_PREFIX = ".forgejo/workflows/"
PREFIXES = (FORGEJO_PREFIX, LEGACY_PREFIX)
_MOVED_CALL = re.compile(
    rb"(?m)^(    uses: \./)\.forgejo/workflows/(publish-release|rust-units|store-shards)(\.yml)$"
)
_MOVED_SELECTOR = b"              .forgejo/workflows/main-fast-lane.yml)\n"
# The root layout cleanup moved files a reviewed recipe names, and changed
# nothing else about the steps that name them: each pair is the new spelling
# and the reviewed one.
_ROOT_LAYOUT_PATHS = (
    (b"sha256sum docker/Dockerfile.rust-gate ", b"sha256sum Dockerfile.rust-gate "),
    (b"was built from docker/Dockerfile.rust-gate ", b"was built from Dockerfile.rust-gate "),
    (b"--manifest-path tests/workspaces/hiqlite-m0/Cargo.toml", b"--manifest-path spikes/hiqlite-m0/Cargo.toml"),
    (b"sha256sum formal/worker-control/toolchain.json ", b"sha256sum verification/worker-control/toolchain.json "),
    (b"sha256sum formal/durable-jobs/toolchain.json ", b"sha256sum verification/durable-jobs/toolchain.json "),
)

# `    if: <gate>` alone; `    if: <gate> && (<x>)`; `    if: ${{ <gate> && (<x>) }}`;
# and a folded block `if: >-` whose first line is `<gate> && (` and whose last ends ` )`.
_ALONE = re.compile(rb"(?m)^    if: " + re.escape(GATE) + rb"\n")
_PLAIN = re.compile(rb"(?m)^    if: " + re.escape(GATE) + rb" && \((.*)\)$")
_DOLLAR = re.compile(rb"(?m)^    if: \$\{\{ " + re.escape(GATE) + rb" && \((.*)\) \}\}$")
_FOLDED = re.compile(
    rb"(?m)^(    if: >-?\n)      " + re.escape(GATE) + rb" && \(\n((?:      .*\n)*?)(      .*?) \)\n(?!      )"
)


def is_ci_workflow(path):
    if not isinstance(path, str):
        return False
    for prefix in PREFIXES:
        if path.startswith(prefix):
            name = path[len(prefix):]
            return name.endswith((".yml", ".yaml")) and "/" not in name and name not in GITHUB_RUN
    return False


def workflow_path(path, *, forgejo_layout):
    """Resolve the Forgejo workflow path using the source tree's layout."""
    if not is_ci_workflow(path):
        return path
    prefix = FORGEJO_PREFIX if forgejo_layout else LEGACY_PREFIX
    return prefix + path.rsplit("/", 1)[-1]


@lru_cache(maxsize=256)
def has_forgejo_layout(commit, repository="."):
    layout = subprocess.run(
        ["git", "cat-file", "-t", f"{commit}:{FORGEJO_PREFIX.rstrip('/')}"],
        cwd=repository, capture_output=True, timeout=10,
    )
    return layout.returncode == 0 and layout.stdout == b"tree\n"


def git_workflow_path(commit, path, repository="."):
    if not is_ci_workflow(path):
        return path
    return workflow_path(path, forgejo_layout=has_forgejo_layout(commit, repository))


def historical_recipe(content):
    """Project the relocated call and scope lines onto their reviewed spelling."""
    content = root_layout_recipe(_MOVED_CALL.sub(rb"\1.github/workflows/\2\3", strip(content)))
    return content.replace(_MOVED_SELECTOR, _MOVED_SELECTOR.replace(b".forgejo/", b".github/"))


def root_layout_recipe(content):
    """Project only the root layout cleanup's moved paths onto their reviewed spelling."""
    for moved, reviewed in _ROOT_LAYOUT_PATHS:
        content = content.replace(moved, reviewed)
    return content


def strip(content):
    """`content` without the mirror gate; bytes in, bytes out (str works too)."""
    if isinstance(content, str):
        return strip(content.encode()).decode()
    content = _ALONE.sub(b"", content)
    content = _FOLDED.sub(rb"\1\2\3\n", content)
    content = _PLAIN.sub(rb"    if: \1", content)
    content = _DOLLAR.sub(rb"    if: ${{ \1 }}", content)
    return content


def strip_if_workflow(path, content):
    return strip(content) if content is not None and is_ci_workflow(path) else content


def read_file(path, binary=False):
    """A CI workflow from the working tree, gate removed (for tests and tools)."""
    with open(path, "rb") as handle:
        raw = strip(handle.read())
    return raw if binary else raw.decode("utf-8")
