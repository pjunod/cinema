"""The runner roster and the label sets workflows request, parsed once.

`tests/operations/test_contracts.py` checks that every self-hosted `runs-on`
is satisfiable by `validation/runner-fleet.toml`. ci-fleet (its own repository,
noirr/ci-fleet) compares the same two things against the live fleet with a copy
of this module, `cifleet/runner_fleet.py`: when one changes, change the other,
so the contract test and the console cannot disagree about what a pool is.

Standard library only (Python 3.11+ for `tomllib`).
"""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
import json
import math
from pathlib import Path
import re
import shlex
import tomllib

# Existing GitHub-style rows inherit platform labels by default. Dedicated
# Forgejo rows set implicit_labels=false to preserve their exact API labels.
IMPLICIT = "self-hosted"
# These repository-scoped Forgejo workers advertise exact role labels, without
# GitHub's implicit generic labels. Only these reviewed local selector shapes
# are accepted; an unknown or mixed alias cannot disappear from fleet checks.
# Label sets only a scaler-launched VM carries (the roster's `scaler_pools`). No runner row may
# carry them: FORGEJO_ROLE_LABELS leaves them out, so `rostered_runners` refuses such a row.
SCALER_LABEL_SETS = frozenset({("ci-nonvoter-archive-amd64",)})
# `ci-nonvoter-heavy-amd64` is the multi-host heavy test pool;
# `ci-nonvoter-release-amd64` applies the same bounds to qualified publishing hosts.
FORGEJO_ROLE_LABEL_SETS = frozenset({
    ("ci-nonvoter-release-amd64",),
    ("ci-nonvoter-heavy-amd64",),
    ("ci-nonvoter-compile-amd64",),
    ("ci-nonvoter-store",),
    ("incus", "ci-nonvoter-heavy-amd64"),
}) | SCALER_LABEL_SETS
FORGEJO_ROLE_LABELS = frozenset({
    "ci-nonvoter-heavy-amd64", "ci-nonvoter-compile-amd64", "ci-nonvoter-store",
    "ci-nonvoter-release-amd64",
})


# The Rust unit archive job: the AWS archive pool or the compile pool, as a repository variable says.
ARCHIVE_RUNS_ON = re.compile(
    r"(?m)^ +runs-on: \$\{\{ fromJSON\(vars\.RUST_UNITS_ARCHIVE == 'aws'"
    r" && '(\[[^'\n]*\])' \|\| '(\[[^'\n]*\])'\) \}\}$"
)


def load_roster(source: str | Path) -> dict:
    """Parse runner-fleet.toml from a path or from its text."""
    if isinstance(source, Path):
        with source.open("rb") as handle:
            return tomllib.load(handle)
    return tomllib.loads(source)


def rostered_runners(roster: dict) -> tuple[tuple[str, frozenset[str]], ...]:
    """Each rostered runner with its provider's actual label projection."""
    result = []
    for runner in roster["runners"]:
        implicit = runner.get("implicit_labels", True)
        if type(implicit) is not bool:
            raise ValueError("implicit_labels must be a boolean")
        raw_labels = runner["labels"]
        if (not isinstance(raw_labels, list)
                or not all(isinstance(label, str) and label for label in raw_labels)
                or len(raw_labels) != len(set(raw_labels))):
            raise ValueError("runner labels must be unique nonempty strings")
        labels = frozenset(raw_labels)
        if any(label.startswith("ci-nonvoter-") and label not in FORGEJO_ROLE_LABELS
               for label in labels):
            raise ValueError("unknown dedicated Forgejo runner role")
        if implicit:
            labels |= {IMPLICIT, runner["os"], runner["arch"]}
        result.append((runner["name"], labels))
    return tuple(result)


def workflow_label_sets(block: str) -> list[tuple[str, ...]]:
    """Read literal labels, matrix label arrays and the Rust unit archive selector."""
    direct = [
        tuple(part.strip().strip("\"'") for part in literal.split(","))
        for literal in re.findall(r"(?m)^ +runs-on: \[([^]]+)\]$", block)
    ]
    matrix = [
        tuple(json.loads(literal))
        for literal in re.findall(r"(?m)^ +runs_on: '(\[[^']*\])'$", block)
    ]
    routed = [tuple(json.loads(literal))
              for branches in ARCHIVE_RUNS_ON.findall(block) for literal in branches]
    return direct + matrix + routed


def scaler_pools(roster: dict) -> tuple[dict, ...]:
    """The roster's `scaler_pools`: label sets no machine carries until a job asks for them.

    ci-fleet's AWS overflow scaler launches a VM for each waiting job that asks for exactly these
    labels. A pool names the one job that may ask, so nothing else can be routed to a label that
    has no runner to fall back to.
    """
    pools = []
    for pool in roster.get("scaler_pools", []):
        labels = pool.get("labels")
        if (set(pool) != {"name", "labels", "workflow", "job"}
                or not all(isinstance(pool[key], str) and pool[key] for key in ("name", "workflow", "job"))
                or not isinstance(labels, list) or not labels or len(labels) != len(set(labels))
                or not all(isinstance(label, str) for label in labels)
                or tuple(labels) not in SCALER_LABEL_SETS):
            raise ValueError("a scaler pool is {name, labels, workflow, job} with a reviewed scaler label set")
        pools.append(dict(pool))
    if len({pool["name"] for pool in pools}) != len(pools):
        raise ValueError("scaler pool names must be unique")
    return tuple(pools)


# A label class's runner label, as ci-fleet's placement accepts it.
CLASS_LABEL = re.compile(r"[a-zA-Z0-9_.-]{1,128}")
LABEL_CLASS_FIELDS = {"label", "max_vcpus", "max_memory_mib", "max_disk_gib", "guest_overhead_mib"}
# A declared container below this is not a usable job (ci-fleet's catalog ignores it too).
MIN_DECLARED_MIB = 128


def label_classes(roster: dict) -> tuple[dict, ...]:
    """The roster's `label_classes`: Firecracker label classes and the largest job each runs.

    ci-fleet places every job whose `runs-on` is exactly a class's label in a
    one-job VM no larger than the class's `max_profile` (its controller config),
    and refuses a job that needs more. A row repeats that ceiling here, with the
    memory the guest keeps for itself, so `class_ceiling_breaches` can refuse the
    workflow change that outgrows its class on the pull request that makes it.
    ci-fleet's drift reports a row that disagrees with the live controller.
    """
    rows = roster.get("label_classes", [])
    if not isinstance(rows, list):
        raise ValueError("label_classes is a list of [[label_classes]] rows")
    classes = []
    for row in rows:
        if (not isinstance(row, dict) or set(row) != LABEL_CLASS_FIELDS
                or not isinstance(row["label"], str) or not CLASS_LABEL.fullmatch(row["label"])
                or any(type(row[key]) is not int or not 0 < row[key] < 2**31
                       for key in LABEL_CLASS_FIELDS - {"label"})):
            raise ValueError("a label class is {label, max_vcpus, max_memory_mib, max_disk_gib, "
                             "guest_overhead_mib} with positive whole numbers")
        classes.append(dict(row))
    if len({row["label"] for row in classes}) != len(classes):
        raise ValueError("label class labels must be unique")
    return tuple(classes)


def _mib(value: str) -> int | None:
    match = re.fullmatch(r"(\d{1,8})([kmg]?)", value.lower())
    if not match:
        return None
    amount, unit = int(match[1]), match[2]
    numerator, denominator = {"": (1, 2**20), "k": (1, 1024), "m": (1, 1), "g": (1024, 1)}[unit]
    return (amount * numerator + denominator - 1) // denominator


def container_limits(options: str) -> dict:
    """`vcpus` (float) and `memory_mib` a job's container `options` declare, as
    ci-fleet's catalog reads them (`--cpus`, `--memory`); absent when undeclared."""
    limits = {}
    try:
        words = iter(shlex.split(options or ""))
        for word in words:
            flag, equals, value = word.partition("=")
            if flag in ("--cpus", "--memory"):
                limits[flag] = value if equals else next(words, "")
    except ValueError:
        return {}
    result = {}
    cpu, memory = limits.get("--cpus", ""), _mib(limits.get("--memory", ""))
    if re.fullmatch(r"\d{1,5}(?:\.\d{1,6})?", cpu) and float(cpu) > 0:
        result["vcpus"] = float(cpu)
    if memory:
        result["memory_mib"] = memory
    return result


def unreadable_container(options: str | None) -> str | None:
    """Why a job's container `options` cannot be judged, or None when they can.

    `None` options (an expression, a folded or inline mapping, an unbalanced
    quote) cannot be read; nor can a `--memory`/`-m`/`--cpus` the catalog would
    not read (bytes, `GB`, an expression). A class check passes such a job only
    by refusing it, so it says why."""
    if options is None:
        return "its container options are not one plain `options:` line or a simple folded `>-` value"
    if "${{" in options:
        return "its container options use an expression"
    try:
        words = shlex.split(options)
    except ValueError:
        return "its container options do not parse"
    read = container_limits(options)
    for word in words:
        flag = word.partition("=")[0]
        cluster = re.match(r"-([A-Za-z]+)", word) if not word.startswith("--") else None
        if cluster and "m" in cluster[1]:
            return "its container options set memory with -m; write --memory"
        if flag == "--memory" and "memory_mib" not in read:
            return "its container --memory is not a whole number with an optional k, m or g"
        if flag == "--cpus" and "vcpus" not in read:
            return "its container --cpus is not a number"
    return None


def declared_guest(job: WorkflowJob, overhead_mib: int) -> tuple[int, int]:
    """`(vCPUs, MiB)` of the smallest guest a job's declared container fits: whole
    vCPUs for `--cpus` and `--memory` plus the guest's own `overhead_mib`. An
    undeclared dimension is 0. ci-fleet sizes a class job with the same arithmetic."""
    limits = container_limits(job.container_options or "")
    memory = limits.get("memory_mib", 0)
    return (math.ceil(limits.get("vcpus", 0)), memory + overhead_mib if memory >= MIN_DECLARED_MIB else 0)


# The Cargo cache action refuses to start without this much free workspace disk
# (`disk-gb`, scripts/ci-require-disk), 25 GB unless the step says otherwise.
CARGO_CACHE_STEP = re.compile(
    r"""^\s*(?:- )?uses:\s*(["']?)\./\.github/actions/cargo-cache\1\s*(?:#.*)?$""")
CARGO_CACHE_MENTION = re.compile(r"actions/cargo-cache(?![\w-])")
CARGO_CACHE_DISK = re.compile(r"""^\s*disk-gb:\s*(?:"([^"]*)"|'([^']*)'|([^\s#"'][^#]*?))\s*(?:#.*)?$""")
CARGO_CACHE_DEFAULT_GB = 25
# What a class guest's disk budget holds before the job's free-space check: the
# 4 GiB VM root image, then on the scratch disk the unpacked job image (plurx-ci
# is about 7 GB), the checkout and the filesystem's own reserve. A 40 GiB guest
# measured 29 GB free at that check (run 9367); a 34 GiB one could not give the
# 25 GB default room (run 9390).
GUEST_DISK_RESERVE_GIB = 12


def required_free_disk_gb(job: WorkflowJob) -> int | None | str:
    """The free workspace disk a job's Cargo cache steps demand, in GB: None when it
    uses no Cargo cache, or a reason string when a step or `disk-gb` is written in
    a form this reader cannot parse."""
    lines = [line for line in job.block.splitlines() if not line.lstrip().startswith("#")]
    mentions = [line for line in lines if CARGO_CACHE_MENTION.search(line)]
    if not mentions:
        return None
    for line in mentions:
        if not CARGO_CACHE_STEP.match(line):
            return f"its Cargo cache step {line.strip()!r} is not one plain `uses:` line"
    needed, sized = 0, 0
    for line in lines:
        if "disk-gb" not in line:
            continue
        match = CARGO_CACHE_DISK.match(line)
        if not match:
            return f"its Cargo cache disk-gb {line.strip()!r} is not one plain `disk-gb:` line"
        value = next(group for group in match.groups() if group is not None)
        if not re.fullmatch(r"[1-9][0-9]{0,3}", value):
            return f"its Cargo cache disk-gb {value!r} is not a whole number"
        needed, sized = max(needed, int(value)), sized + 1
    return needed if sized >= len(mentions) else max(needed, CARGO_CACHE_DEFAULT_GB)


def class_ceiling_breaches(workflows: list[Workflow], roster: dict) -> list[str]:
    """Jobs whose declared container needs more than their label class's maximum.

    ci-fleet refuses such a job when it is queued, and it waits until someone
    acts, so the workflow change that makes it is refused here instead. Each
    entry names the job, what it needs, the class maximum and the fixes. A job
    that names a class label in a `runs-on` this reader cannot resolve, or whose
    container it cannot read, is refused too: the check fails closed. Disk is
    judged too: the Cargo cache's `disk-gb` is free space the job refuses to start
    without, and the guest's disk also holds the image (GUEST_DISK_RESERVE_GIB).
    """
    found = []
    fix = ("Shrink the container, move the job to a larger class, or raise this class's max_profile in "
           "the ci-fleet controller config (a reviewed ci-fleet change) and then its [[label_classes]] row "
           "in validation/runner-fleet.toml.")
    for row in label_classes(roster):
        label, ceiling = row["label"], (row["max_vcpus"], row["max_memory_mib"])
        mention = re.compile(r"(?<![\w.-])" + re.escape(label) + r"(?![\w.-])")
        for workflow in workflows:
            if mention.search(workflow.text) and not any(mention.search(job.block) for job in workflow.jobs):
                # Named outside every job this reader parsed: CRLF line endings, another indent.
                found.append(f"{workflow.file} names label class `{label}` outside any job this check can read "
                             f"(it reads two-space job keys and LF line endings), so its jobs cannot be checked.")
                continue
            for job in workflow.jobs:
                named = (label,) in job.literal_label_sets
                where = f"{workflow.file} job `{job.key}` ({job.name})"
                if not named:
                    if mention.search(job.block):
                        found.append(f"{where} names label class `{label}` in a form this check cannot read. "
                                     f"Write `runs-on: {label}` (or `[{label}]`) so its container is checked.")
                    continue
                disk = required_free_disk_gb(job)
                if isinstance(disk, str):
                    found.append(f"{where} runs on label class `{label}` but {disk}, so its disk cannot be "
                                 f"checked against the class maximum.")
                elif disk is not None and disk + GUEST_DISK_RESERVE_GIB > row["max_disk_gib"]:
                    found.append(
                        f"{where} runs on label class `{label}` and its Cargo cache demands {disk} GB free; with "
                        f"the guest's {GUEST_DISK_RESERVE_GIB} GiB for the VM and job images and the checkout that needs a "
                        f"{disk + GUEST_DISK_RESERVE_GIB} GiB disk, and the class maximum is {row['max_disk_gib']} "
                        f"GiB. ci-fleet would start every attempt and the job would refuse to run. Lower its "
                        f"disk-gb, move the job to a larger class, or raise this class's max_profile in the "
                        f"ci-fleet controller config and then its [[label_classes]] row.")
                if not job.has_container:
                    continue
                reason = unreadable_container(job.container_options)
                if reason:
                    found.append(f"{where} runs on label class `{label}` but {reason}, so its size cannot be "
                                 f"checked against the class maximum. Write one plain `options:` line with "
                                 f"--cpus and --memory.")
                    continue
                needed = declared_guest(job, row["guest_overhead_mib"])
                if all(need <= limit for need, limit in zip(needed, ceiling)):
                    continue
                found.append(
                    f"{where} runs on label class `{label}` and declares a container that needs {needed[0]} vCPU / "
                    f"{needed[1]} MiB (container --memory plus the guest's {row['guest_overhead_mib']} MiB); the "
                    f"class maximum is {ceiling[0]} vCPU / {ceiling[1]} MiB. ci-fleet would refuse every attempt. "
                    + fix)
    return found


def self_hosted_label_sets(block: str) -> list[tuple[str, ...]]:
    """Every self-hosted label set a job's `runs-on` can resolve to."""
    result = []
    for labels in workflow_label_sets(block):
        if not all(isinstance(label, str) and label for label in labels):
            raise ValueError("runner selector labels must be nonempty strings")
        dedicated = any(label.startswith("ci-nonvoter-") for label in labels)
        if dedicated:
            if labels not in FORGEJO_ROLE_LABEL_SETS:
                raise ValueError("unknown or ambiguous dedicated Forgejo selector")
            result.append(labels)
        elif IMPLICIT in labels:
            result.append(labels)
    return result


@dataclass(frozen=True)
class WorkflowJob:
    workflow: str
    key: str
    name: str
    label_sets: tuple[tuple[str, ...], ...]
    needs: tuple[str, ...]
    conditional: bool
    condition: str = ""
    uses: str = ""  # a reusable workflow this job calls, by file name
    # Every label set `runs-on` can name, a bare scalar label included (a label class's).
    literal_label_sets: tuple[tuple[str, ...], ...] = ()
    # The job container's plain `options:` line ("" without one), or None when the job has
    # a container whose options are not one plain line (folded, inline, an expression).
    container_options: str | None = ""
    has_container: bool = False
    block: str = field(default="", repr=False, compare=False)  # the job's own text

    @property
    def runs_after_failure(self) -> bool:
        """An `if:` that still runs when a need failed (always(), failure(), !cancelled())."""
        return bool(re.search(r"\b(always|failure)\(\)|!\s*cancelled\(\)", self.condition))

    def name_pattern(self) -> re.Pattern:
        """The display names this job's runs can carry (matrix expressions expand)."""
        parts = re.split(r"\$\{\{.*?\}\}", self.name)
        pattern = ".+".join(re.escape(part) for part in parts)
        if self.name == self.key:  # an unnamed matrix job is shown as "key (values)"
            pattern += r"(?: \(.+\))?"
        return re.compile(pattern + r"\Z")


@dataclass
class Workflow:
    file: str
    jobs: list[WorkflowJob] = field(default_factory=list)
    schedules: list[str] = field(default_factory=list)
    text: str = field(default="", repr=False)  # the file as read


def parse_workflow(file: str, text: str) -> Workflow:
    """Jobs (key, display name, label sets, needs, `if:`) and cron schedules.

    The repository writes workflows in one shape: two-space job keys under a
    top-level `jobs:`, four-space job attributes. That shape is what the
    contract tests already rely on, so this reads it with the same regexes
    rather than adding a YAML dependency to the collector host.
    """
    workflow = Workflow(file=file, text=text)
    workflow.schedules = re.findall(r"(?m)^\s*- cron: [\"']([^\"']+)[\"']", text)
    body = re.split(r"(?m)^jobs:\n", text, maxsplit=1)
    if len(body) != 2:
        return workflow
    starts = list(re.finditer(r"(?m)^  ([A-Za-z0-9_-]+):\s*$", body[1]))
    for index, start in enumerate(starts):
        end = starts[index + 1].start() if index + 1 < len(starts) else len(body[1])
        block = body[1][start.start():end]
        key = start.group(1)
        name = re.search(r"(?m)^    name: (.+)$", block)
        condition = re.search(r"(?m)^    if: ?(.*)\n((?:      .*\n)*)", block + "\n")
        uses = re.search(r"(?m)^    uses: \./\.(?:forgejo|github)/workflows/([^\s@]+)", block)
        scalar = re.search(r"""(?m)^    runs-on: +(["']?)([A-Za-z0-9_.-]+)\1(?: +#.*)? *$""", block)
        literal_label_sets = [*workflow_label_sets(block), *([(scalar[2],)] if scalar else [])]
        container = _container_options(block)
        workflow.jobs.append(
            WorkflowJob(
                workflow=file,
                key=key,
                name=name.group(1).strip().strip("\"'") if name else key,
                label_sets=tuple(self_hosted_label_sets(block)),
                needs=_needs(block),
                conditional=condition is not None,
                condition=" ".join((condition.group(1) + " " + condition.group(2)).split()) if condition else "",
                uses=uses.group(1) if uses else "",
                literal_label_sets=tuple(literal_label_sets),
                container_options=container[1],
                has_container=container[0],
                block=block,
            )
        )
    return workflow


# The keys a job container may set for the class check to read it; the nested ones hold mappings or lists.
CONTAINER_KEYS = frozenset({"image", "options", "credentials", "env", "volumes", "ports"})
NESTED_CONTAINER_KEYS = frozenset({"credentials", "env", "volumes", "ports"})


def _plain_value(value: str) -> str | None:
    """A one-line YAML value as written, unquoted, without a trailing comment;
    None for anything else (an alias, anchor, tag, block or flow value)."""
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in "'\"":
        inner = value[1:-1]
        return None if value[0] in inner else inner
    if not value or value[0] in "'\"*&!>|{[%@`":
        return None
    return re.sub(r"\s+#.*$", "", value)


def _container_options(block: str) -> tuple[bool, str | None]:
    """`(has a container, its options)` for one job's text.

    The class check reads one shape only, the one this repository writes: a
    `container:` block whose children sit two spaces deeper, are keys from
    CONTAINER_KEYS, and give `options:` on one plain line or as a folded
    (`>` or `>-`) value whose lines share one deeper indent, joined by spaces.
    Options are "" when the container sets none, and None for anything else
    (an inline mapping, an alias or merge key, a literal or continued value,
    another indent), which the check refuses rather than guess at.
    """
    head = re.search(r"(?m)^    container:(.*)$", block)
    if not head:
        return False, ""
    inline = head.group(1).strip()
    if inline and not inline.startswith("#"):
        # `container: image` sets no options; anything else inline is not read.
        image = _plain_value(inline)
        return True, "" if image is not None and re.fullmatch(r"[A-Za-z0-9_./:@-]+", image) else None
    options, nested = "", False
    seen_options = False
    folded: list[str] | None = None  # the lines of a folded (`>-`) options value being read
    fold_indent = 0
    for line in block[head.end():].splitlines()[1:]:
        indent = len(line) - len(line.lstrip(" "))
        if folded is not None:
            if line.strip() and indent > 6 and (not folded or indent == fold_indent):
                if line.lstrip().startswith("#") or "\t" in line:
                    return True, None  # text, not a comment, inside a folded value: not read
                fold_indent = indent
                folded.append(line.strip())
                continue
            if not line.strip() or not folded:
                return True, None  # a blank line keeps a newline in the value; an empty fold is not read
            options, folded = " ".join(folded), None
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if indent <= 4 and line[indent:indent + 1] != "\t":
            break
        if indent == 6:
            key = re.fullmatch(r"      ([a-z]+):(.*)", line)
            if not key or key[1] not in CONTAINER_KEYS:
                return True, None
            nested = key[1] in NESTED_CONTAINER_KEYS
            if key[1] == "options":
                if seen_options:
                    return True, None
                seen_options = True
                if re.fullmatch(r"\s*>-?\s*", key[2]):
                    folded = []  # a folded value: its lines joined by spaces
                    continue
                value = _plain_value(key[2])
                if value is None:
                    return True, None
                options = value
            continue
        if not nested:
            return True, None  # a deeper line under image or options: a continued or block value
    if folded is not None:
        if not folded:
            return True, None
        options = " ".join(folded)
    return True, options


def _needs(block: str) -> tuple[str, ...]:
    inline = re.search(r"(?m)^    needs: (.+)$", block)
    if inline:
        value = inline.group(1).strip()
        if value.startswith("["):
            return tuple(part.strip() for part in value.strip("[]").split(",") if part.strip())
        return (value,)
    listed = re.search(r"(?m)^    needs:\n((?:      - .+\n)+)", block)
    if listed:
        return tuple(line.strip()[2:].strip() for line in listed.group(1).splitlines())
    return ()


def parse_workflows(files: dict[str, str]) -> list[Workflow]:
    return [parse_workflow(name, text) for name, text in sorted(files.items())]


def requested_pools(workflows: list[Workflow]) -> dict[frozenset[str], list[WorkflowJob]]:
    """Each distinct self-hosted label set, with the jobs that request it."""
    pools: dict[frozenset[str], list[WorkflowJob]] = {}
    for workflow in workflows:
        for job in workflow.jobs:
            for labels in job.label_sets:
                pools.setdefault(frozenset(labels), []).append(job)
    return pools


def _cron_field(text: str, low: int, high: int) -> set[int]:
    values: set[int] = set()
    for part in text.split(","):
        step = 1
        if "/" in part:
            part, step_text = part.split("/", 1)
            step = int(step_text)
        if part == "*":
            first, last = low, high
        elif "-" in part:
            first, last = (int(value) for value in part.split("-", 1))
        else:
            first = last = int(part)
        values.update(range(first, last + 1, step))
    return values


def next_cron(expression: str, after: datetime) -> datetime | None:
    """The next UTC minute a five-field cron fires strictly after `after`."""
    fields = expression.split()
    if len(fields) != 5:
        return None
    minutes = _cron_field(fields[0], 0, 59)
    hours = _cron_field(fields[1], 0, 23)
    days = _cron_field(fields[2], 1, 31)
    months = _cron_field(fields[3], 1, 12)
    weekdays = {value % 7 for value in _cron_field(fields[4], 0, 7)}
    day_any, weekday_any = fields[2] == "*", fields[4] == "*"
    moment = after.astimezone(timezone.utc).replace(second=0, microsecond=0) + timedelta(minutes=1)
    for _ in range(366 * 24 * 60):
        cron_weekday = (moment.weekday() + 1) % 7
        if day_any or weekday_any:
            day_ok = moment.day in days and cron_weekday in weekdays
        else:
            day_ok = moment.day in days or cron_weekday in weekdays
        if moment.month in months and day_ok and moment.hour in hours and moment.minute in minutes:
            return moment
        moment += timedelta(minutes=1)
    return None


def eligible(runner_labels: frozenset[str] | set[str], requested: frozenset[str] | set[str]) -> bool:
    """The forge's rule: a runner may take a job when it carries every label."""
    return set(requested) <= set(runner_labels)
