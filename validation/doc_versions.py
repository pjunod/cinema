"""Keep stored build numbers out of the status documents, and pin documented constants."""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from html.parser import HTMLParser
from pathlib import Path
import re

from validation.mobile_versions import BUILD_NUMBER_SCRIPT, REPO_ROOT


def _one(contents: str, pattern: str, label: str) -> int:
    matches = re.findall(pattern, contents, re.MULTILINE)
    if len(matches) != 1:
        raise ValueError(f"expected exactly one {label}, found {len(matches)}")
    return int(matches[0])


# A build number in docs/STATUS.html is a *current* claim by default, and a
# current claim is exactly what the repository no longer stores: build numbers
# are derived at build time by scripts/build-number, so the sweep in
# `validate_documented_builds` refuses every current mention. But the page also
# has to narrate history — "build 52 corrected the reported iPad mini failure"
# is true and stays true — and tense is invisible to a regex. A historical
# mention therefore opts out explicitly:
#
#     <span data-build-history>Apple build 52</span> corrects the reported ...
#
# Marking is deliberately the exception, not the rule, so the exemption is
# granted only by the real marker: a bare `data-build-history` attribute (or one
# with an empty value, which is how HTML formatters serialize a boolean
# attribute) on a real `<span>` element that closes around its own sentence.
#
# Both halves of that sentence are load-bearing, and neither survives a pattern
# match against the document's raw text. The attribute has to be read at
# attribute-name position, because the marker's *name* also appears in markup
# that is not the marker — `title="data-build-history"` carries it as a value,
# `data-build-history-note` is a different attribute that merely starts with it.
# And the tag has to be a tag: marker-shaped characters also occur where no
# element exists at all — inside an HTML comment, inside another element's
# quoted attribute value, inside `<script>` or `<style>` text. Each of those
# reads as ordinary markup to a human, so treating one as an opt-out would let a
# visible stale claim through a gate whose diff looked like nothing.
#
# The document is therefore parsed. `HTMLParser` reports a start tag only where
# the HTML tokenizer finds one, so comments, attribute values, and raw-text
# elements never produce a marker, and attribute names arrive already
# lowercased, which is exactly HTML's own ASCII case-insensitivity rather than a
# relaxed rule. Everything that is not an unambiguous marked span fails closed
# and returns the mention to the sweep: an unmarked mention, a marker on any
# other element, a marker carrying a value, a marker on a self-closing or
# otherwise malformed tag, an unclosed span, and a marker that drifts across a
# nested `<span>` and so no longer wraps its own sentence.
_MARKER = "data-build-history"


class _HistoricalSpanFinder(HTMLParser):
    """The document offsets that marked historical spans genuinely cover.

    Each open `<span>` is tracked as `[start, spoiled]`: `start` is the offset
    of its opening tag when that tag carries the marker and `None` otherwise,
    and `spoiled` records that another `<span>` opened inside it, which is the
    nesting case the marker does not cover. A span is exempt only when it closes
    with its own marker intact, so an unclosed one is dropped at EOF.
    """

    def __init__(self) -> None:
        super().__init__(convert_charrefs=False)

    def spans(self, contents: str) -> tuple[tuple[int, int], ...]:
        self.reset()
        # `getpos` reports (line, column); the sweep works in flat offsets.
        self._line_starts = [0]
        for line in contents.split("\n"):
            self._line_starts.append(self._line_starts[-1] + len(line) + 1)
        self._open: list[list] = []
        self._spans: list[tuple[int, int]] = []
        self.feed(contents)
        self.close()
        return tuple(self._spans)

    def _offset(self) -> int:
        line, column = self.getpos()
        return self._line_starts[line - 1] + column

    def _note_nesting(self) -> None:
        for entry in self._open:
            entry[1] = True

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if tag != "span":
            return
        self._note_nesting()
        marked = any(name == _MARKER and not value for name, value in attrs)
        self._open.append([self._offset() if marked else None, False])

    def handle_startendtag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        # `<span … />` opens nothing here: a marker on it fails closed, and it
        # still counts as nesting inside any span already open.
        if tag == "span":
            self._note_nesting()

    def handle_endtag(self, tag: str) -> None:
        if tag != "span" or not self._open:
            return
        start, spoiled = self._open.pop()
        if start is not None and not spoiled:
            self._spans.append((start, self._offset()))


def _current_claims_only(contents: str) -> str:
    """`contents` with every explicitly historical build span removed.

    The opening tag is removed with the content it wraps, so a build number in
    the marked span's own attributes goes with it. Marked spans never nest, so
    the removed regions are disjoint.
    """
    kept: list[str] = []
    cursor = 0
    for start, end in _HistoricalSpanFinder().spans(contents):
        kept.append(contents[cursor:start])
        kept.append(" ")
        cursor = end
    kept.append(contents[cursor:])
    return "".join(kept)


# The status lines that used to mirror a stored build counter. Each now names
# the script that derives the number instead, and none may quote a number.
STATUS_LINES = (
    ("clients/apple/README.md", r"^> Status:.*(?:\n>.*)*", "Apple README status line"),
    ("clients/android/README.md", r"^> Status:.*(?:\n>.*)*", "Android README status line"),
    ("docs/clients/APPLE-CLIENT-PARITY.md", r"^> Status .*(?:\n>.*)*", "Apple parity status line"),
)
_STORED_CLAIM = re.compile(r"build `[1-9]\d*`|Apple build [1-9]\d*|versionCode [1-9]\d*", re.IGNORECASE)


def _status_paragraph(contents: str, pattern: str, label: str) -> str:
    """The first paragraph of the one `> Status` blockquote."""
    matches = re.findall(pattern, contents, re.MULTILINE)
    if len(matches) != 1:
        raise ValueError(f"expected exactly one {label}, found {len(matches)}")
    return re.split(r"\n>\s*\n", matches[0], maxsplit=1)[0]


def validate_documented_builds(read: Callable[[str], str]) -> tuple[str, ...]:
    errors: list[str] = []
    for path, pattern, label in STATUS_LINES:
        paragraph = _status_paragraph(read(path), pattern, label)
        stored = sorted(set(_STORED_CLAIM.findall(paragraph)))
        if stored:
            errors.append(
                f"{path} status line quotes a build number ({', '.join(stored)}); build "
                f"numbers are derived at build time by {BUILD_NUMBER_SCRIPT} and never "
                "stored in source"
            )
        if BUILD_NUMBER_SCRIPT not in paragraph:
            errors.append(
                f"{path} status line must say the build number is derived by "
                f"{BUILD_NUMBER_SCRIPT}"
            )

    status_claims = sorted(
        {
            match.group(0)
            for match in re.finditer(
                r"Apple build [1-9]\d*",
                _current_claims_only(read("docs/STATUS.html")),
                re.IGNORECASE,
            )
        }
    )
    if status_claims:
        errors.append(
            "docs/STATUS.html quotes current Apple build numbers "
            f"({', '.join(status_claims)}); build numbers are derived by "
            f"{BUILD_NUMBER_SCRIPT}. Say \"the current build\", or wrap a "
            "historical mention in <span data-build-history>"
        )
    return tuple(errors)


@dataclass(frozen=True)
class _DocumentedConstant:
    source: str
    extractor: Callable[[str], int]


def _rust_integer(name: str) -> Callable[[str], int]:
    return lambda contents: _one(
        contents,
        rf"^\s*pub const {re.escape(name)}:\s*u32\s*=\s*(\d+)\s*;",
        f"{name} definition",
    )


def _duration_seconds(name: str) -> Callable[[str], int]:
    return lambda contents: _one(
        contents,
        rf"^\s*(?:pub(?:\(crate\))?\s+)?const {re.escape(name)}:[^=\n]+="
        rf"\s*(?:std::time::)?Duration::from_secs\((\d+)\)\s*;",
        f"{name} definition",
    )


def _array_value(array_name: str, flag: str) -> Callable[[str], int]:
    def extract(contents: str) -> int:
        blocks = re.findall(
            rf"^\s*const {re.escape(array_name)}:[^=\n]+=\s*&?\[(.*?)^\s*\];",
            contents,
            re.MULTILINE | re.DOTALL,
        )
        if len(blocks) != 1:
            raise ValueError(
                f"expected exactly one {array_name} array, found {len(blocks)}"
            )
        values = re.findall(r'^\s*"([^"]+)",\s*$', blocks[0], re.MULTILINE)
        matches = [values[index + 1] for index, value in enumerate(values[:-1]) if value == flag]
        if len(matches) != 1 or not matches[0].isdigit():
            raise ValueError(
                f"expected exactly one numeric {flag} value in {array_name}, "
                f"found {matches!r}"
            )
        return int(matches[0])

    return extract


def _web_asset_count(contents: str) -> int:
    blocks = re.findall(
        r"^pub const WEB_ASSETS:[^=\n]+=\s*&\[(.*?)^\];",
        contents,
        re.MULTILINE | re.DOTALL,
    )
    if len(blocks) != 1:
        raise ValueError(f"expected exactly one WEB_ASSETS slice, found {len(blocks)}")
    rows = re.findall(r'^\s*\("[^"]+",', blocks[0], re.MULTILINE)
    if not rows:
        raise ValueError("WEB_ASSETS has no rows")
    return len(rows)


# M1 installs the complete source-of-truth table, while presence remains
# optional until M2 rewrites ARCHITECTURE.md into the marked form. A marked
# value is still checked immediately: M1 cannot silently accept a wrong quote.
_DOCUMENTED_CONSTANTS = {
    "SEGMENT_SECONDS": _DocumentedConstant(
        "crates/plurx-core/src/transcode/mod.rs", _rust_integer("SEGMENT_SECONDS")
    ),
    "COPY_SEGMENT_SECONDS": _DocumentedConstant(
        "crates/plurx-core/src/transcode/mod.rs",
        _rust_integer("COPY_SEGMENT_SECONDS"),
    ),
    "COPY_FIRST_SEGMENT_SECONDS": _DocumentedConstant(
        "crates/plurx-core/src/transcode/mod.rs",
        _rust_integer("COPY_FIRST_SEGMENT_SECONDS"),
    ),
    "ACTOR_HARDWARE_STARTUP_BUDGET": _DocumentedConstant(
        "crates/plurxd-media-core/src/transcode.rs",
        _duration_seconds("ACTOR_HARDWARE_STARTUP_BUDGET"),
    ),
    "ACTOR_SOFTWARE_STARTUP_BUDGET": _DocumentedConstant(
        "crates/plurxd-media-core/src/transcode.rs",
        _duration_seconds("ACTOR_SOFTWARE_STARTUP_BUDGET"),
    ),
    "PROGRESS_STALL": _DocumentedConstant(
        "crates/plurxd-media-core/src/transcode.rs", _duration_seconds("PROGRESS_STALL")
    ),
    "EXCHANGE_DEADLINE": _DocumentedConstant(
        "crates/plurxd-playback/src/playback_control.rs",
        _duration_seconds("EXCHANGE_DEADLINE"),
    ),
    "DVR_TICK": _DocumentedConstant(
        "crates/plurxd-media-core/src/live_tv/dvr.rs", _duration_seconds("DVR_TICK")
    ),
    "LIVE_HLS_OUTPUT_ARGS_HLS_LIST_SIZE": _DocumentedConstant(
        "crates/plurxd-media-core/src/live_tv.rs",
        _array_value("LIVE_HLS_OUTPUT_ARGS", "-hls_list_size"),
    ),
    "LIVE_HLS_OUTPUT_ARGS_HLS_TIME": _DocumentedConstant(
        "crates/plurxd-media-core/src/live_tv.rs",
        _array_value("LIVE_HLS_OUTPUT_ARGS", "-hls_time"),
    ),
    "WEB_ASSETS": _DocumentedConstant(
        "crates/plurxd-http/src/http/web.rs", _web_asset_count
    ),
}
_REQUIRED_DOCUMENTED_CONSTANTS: frozenset[str] = frozenset(_DOCUMENTED_CONSTANTS)
_DOCUMENTED_VALUE = re.compile(r"`([A-Z][A-Z0-9_]*)`\s*=\s*(\d+)")
_WEB_ASSET_PROSE = (
    "crates/plurxd-http/src/http/web.rs",
    "tests/web/asset-graph.js",
    "tests/web/shell-source.js",
)


def _spell_cardinal(value: int) -> str:
    ones = (
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    )
    tens = ("", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety")
    if value < len(ones):
        return ones[value]
    if value < 100:
        quotient, remainder = divmod(value, 10)
        return tens[quotient] if remainder == 0 else f"{tens[quotient]}-{ones[remainder]}"
    if value < 1000:
        hundreds, remainder = divmod(value, 100)
        head = f"{ones[hundreds]} hundred"
        return head if remainder == 0 else f"{head} {_spell_cardinal(remainder)}"
    raise ValueError(f"cannot spell WEB_ASSETS row count {value}")


def validate_documented_constants(read: Callable[[str], str]) -> tuple[str, ...]:
    """Compare marked ARCHITECTURE.md values with their defining source.

    The fixed `` `NAME` = number `` spelling makes each quote reviewable and
    keeps unregistered constants from acquiring an unguarded second value.
    """
    architecture_path = "docs/ARCHITECTURE.md"
    architecture = read(architecture_path)
    occurrences: dict[str, list[int]] = {}
    errors: list[str] = []
    for name, value in _DOCUMENTED_VALUE.findall(architecture):
        if name not in _DOCUMENTED_CONSTANTS:
            errors.append(
                f"{architecture_path} quotes `{name}` = {value}, but the "
                "documented-constant table does not know that name"
            )
            continue
        occurrences.setdefault(name, []).append(int(value))

    for name in sorted(_REQUIRED_DOCUMENTED_CONSTANTS):
        if name not in occurrences:
            errors.append(f"{architecture_path} must quote `{name}` at least once")

    for name, values in sorted(occurrences.items()):
        specification = _DOCUMENTED_CONSTANTS[name]
        try:
            source_value = specification.extractor(read(specification.source))
        except ValueError as exc:
            errors.append(f"{specification.source}: {exc}")
            continue
        for documented_value in values:
            if documented_value != source_value:
                errors.append(
                    f"{architecture_path} quotes `{name}` = {documented_value}; "
                    f"{specification.source} defines {source_value}"
                )
        if name == "WEB_ASSETS":
            expected = _spell_cardinal(source_value)
            for prose_path in _WEB_ASSET_PROSE:
                if expected not in read(prose_path):
                    errors.append(
                        f'{prose_path} must say "{expected}" because '
                        f"{specification.source} defines {source_value} WEB_ASSETS rows"
                    )
    return tuple(errors)


def check_repository(root: Path = REPO_ROOT) -> tuple[str, ...]:
    read = lambda path: (root / path).read_text(encoding="utf-8")
    return (*validate_documented_builds(read), *validate_documented_constants(read))
