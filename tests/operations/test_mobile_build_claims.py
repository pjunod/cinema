from __future__ import annotations

from pathlib import Path
import re
import subprocess
import tomllib
import unittest

from validation.doc_versions import check_repository, validate_documented_builds


ROOT = Path(__file__).resolve().parents[2]
# The status lines quote the workspace version, which every release cut moves.
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]


class MobileBuildClaimCase(unittest.TestCase):
    # client-fix: apple.build-49-documentation-alignment source=docs/apple-builds/history-through-build-78.md anchor="build `49`"
    # client-fix: apple.build-64-release-claims source=clients/apple/project.yml anchor="Set :CFBundleVersion ${number}"
    # client-fix: apple.build-65-release-claims source=docs/clients/APPLE-CLIENT-PARITY.md anchor="the Apple build number is derived at"
    # client-fix: apple.build-67-release-claims source=clients/apple/project.yml anchor="Set :CFBundleVersion ${number}"
    # client-fix: apple.build-98-m5b-release-claim source=clients/apple/project.yml anchor="Set :CFBundleVersion ${number}"
    # client-fix: apple.build-102-m5b-release-claim source=clients/apple/project.yml anchor="Set :CFBundleVersion ${number}"
    # client-fix: apple.build-103-m5b-release-claim source=clients/apple/project.yml anchor="Set :CFBundleVersion ${number}"
    # client-fix: clients.playback-info-release-documentation source=clients/android/README.md anchor="> Status: **v"
    # client-fix: clients.calm-library-release-claims source=clients/android/README.md anchor="> Status: **v"
    # client-fix: android.watch-preflight-build-claim source=clients/android/README.md anchor="Status: **v"
    # client-fix: android.build-152-baseline-claim source=clients/android/README.md anchor="> Status: **v"
    def test_repository_build_claims_match_release_inputs(self) -> None:
        self.assertEqual(check_repository(ROOT), ())

    # client-fix: clients.build-counters-claimed-by-their-generators source=clients/apple/project.yml anchor="Set :CFBundleVersion ${number}"
    def test_a_status_line_that_quotes_a_build_number_is_rejected(self) -> None:
        """Build numbers are derived by scripts/build-number, never mirrored."""
        for path, before, after in (
            ("clients/apple/README.md", f"**v{VERSION}**;", f"**v{VERSION}**, build `311`;"),
            ("clients/android/README.md", f"**v{VERSION}**;", f"**v{VERSION}**, build `211`;"),
            ("docs/clients/APPLE-CLIENT-PARITY.md", f"source is v{VERSION};",
             f"source is v{VERSION}, Apple build 311;"),
        ):
            with self.subTest(path):
                def read(name: str) -> str:
                    contents = (ROOT / name).read_text(encoding="utf-8")
                    if name == path:
                        self.assertIn(before, contents)
                        return contents.replace(before, after, 1)
                    return contents

                errors = validate_documented_builds(read)

                self.assertTrue(any(path in error and "scripts/build-number" in error
                                    for error in errors), errors)

    def test_a_status_line_must_name_the_build_number_script(self) -> None:
        def read(name: str) -> str:
            contents = (ROOT / name).read_text(encoding="utf-8")
            if name == "clients/android/README.md":
                return contents.replace("scripts/build-number", "a script")
            return contents

        errors = validate_documented_builds(read)

        self.assertTrue(any("clients/android/README.md" in error for error in errors), errors)


class StatusHistoricalBuildMentionCase(unittest.TestCase):
    """docs/STATUS.html must be able to narrate past builds.

    The page carries sentences like "build 52 corrected the iPad mini failure"
    that are true when written and stay true. Any other `Apple build <n>` is a
    current claim, and the repository stores none: build numbers are derived by
    scripts/build-number. Tense is invisible to the claim sweep, so a historical
    mention opts out explicitly with a `data-build-history` span. These cases
    pin both directions: the exemption works, and it is the only thing that
    grants it.
    """

    CURRENT = "<p>The current Apple build, not yet uploaded</p>"

    def _read(self, status_html: str):
        def read(path: str) -> str:
            if path == "docs/STATUS.html":
                return status_html
            return (ROOT / path).read_text(encoding="utf-8")

        return read

    def _status_errors(self, status_html: str) -> tuple[str, ...]:
        return tuple(
            error
            for error in validate_documented_builds(self._read(status_html))
            if "STATUS.html" in error
        )

    def test_a_marked_historical_mention_does_not_contradict_a_current_claim(
        self,
    ) -> None:
        status = (
            self.CURRENT +
            "<p><span data-build-history>Apple build 52</span> corrected the "
            "reported iPad mini failure.</p>"
        )

        self.assertEqual(self._status_errors(status), ())

    def test_a_current_build_number_claim_fails(self) -> None:
        status = "<p>Apple build 311 source, not yet uploaded</p>"

        errors = self._status_errors(status)

        self.assertTrue(errors, "a stored build number on the status page must be red")
        self.assertIn("311", errors[0])
        self.assertIn("scripts/build-number", errors[0])

    def test_an_unmarked_historical_mention_is_still_swept(self) -> None:
        """The exemption is opt-in; prose alone never earns it."""
        status = (
            self.CURRENT +
            "<p>Apple build 52 corrected the reported iPad mini failure.</p>"
        )

        errors = self._status_errors(status)

        self.assertTrue(errors, "an unmarked past build must still be checked")
        self.assertIn("52", errors[0])

    def test_a_marker_that_drifts_across_a_nested_span_fails_closed(self) -> None:
        """A marker that no longer wraps its sentence must not silently exempt."""
        status = (
            self.CURRENT +
            "<p><span data-build-history><span class='t'>Apple build 52</span>"
            " corrected the iPad mini failure.</span></p>"
        )

        errors = self._status_errors(status)

        self.assertTrue(errors, "a marker spanning a nested <span> must not exempt")
        self.assertIn("52", errors[0])

    # Markup that is *not* the marker, and so must never earn the exemption.
    # The first three silently exempted a stale claim before the opening tag was
    # parsed as attributes rather than scanned as raw text: `data-build-history`
    # appearing anywhere in the tag was enough, including inside another
    # attribute's value or as the prefix of a different attribute's name.
    IMPOSTORS = {
        "the marker as another attribute's value": '<span title="data-build-history">',
        "the marker inside a longer value": '<span title="see data-build-history">',
        "an attribute name that merely starts with it": "<span data-build-history-note>",
        "an attribute name that merely ends with it": "<span x-data-build-history>",
        "a self-closing tag": "<span data-build-history/>",
        "a marker carrying a value": '<span data-build-history="false">',
        "the marker on a different element": "<div data-build-history>",
        "no marker at all": '<span class="t">',
    }

    # Markup that *is* the marker. Attribute order, an empty boolean value,
    # attribute-name case, and whitespace are all insignificant in HTML, and a
    # quoted value may legally contain `>` — which the raw-text pattern used to
    # choke on, rejecting a correctly marked sentence.
    MARKER_FORMS = {
        "bare": "<span data-build-history>",
        'empty value ""': '<span data-build-history="">',
        "empty value ''": "<span data-build-history=''>",
        "after another attribute": '<span class="t" data-build-history>',
        "before another attribute": '<span data-build-history class="t">',
        "beside a value containing >": '<span title="a>b" data-build-history>',
        "uppercase": "<SPAN DATA-BUILD-HISTORY>",
        "extra whitespace": "<span   data-build-history   >",
        "wrapped across lines": "<span\n  data-build-history\n>",
    }

    def _page_with(self, opening_tag: str) -> str:
        closing = "</div>" if opening_tag.startswith("<div") else "</span>"
        return (
            self.CURRENT +
            f"<p>{opening_tag}Apple build 52{closing} corrected the reported "
            "iPad mini failure.</p>"
        )

    def test_only_the_real_marker_grants_the_exemption(self) -> None:
        """Markup that resembles the marker must not exempt a build mention.

        Each of these reads as an ordinary mention to a human, so treating one
        as an opt-out would let a stale current claim through the gate while
        looking like a deliberate history note in review.
        """
        for description, opening_tag in self.IMPOSTORS.items():
            with self.subTest(description):
                errors = self._status_errors(self._page_with(opening_tag))

                self.assertTrue(errors, f"{opening_tag} must not exempt build 52")
                self.assertIn("52", errors[0])

    def test_an_unclosed_marker_span_fails_closed(self) -> None:
        status = (
            self.CURRENT +
            "<p><span data-build-history>Apple build 52 corrected the failure.</p>"
        )

        errors = self._status_errors(status)

        self.assertTrue(errors, "a marker with no closing tag must not exempt")
        self.assertIn("52", errors[0])

    def test_the_marker_is_honored_in_every_equivalent_html_form(self) -> None:
        """Attribute order, case, and whitespace are insignificant in HTML.

        A correctly marked sentence must not turn the gate red because a
        formatter rewrote the tag, since the only remedy left to that author is
        to reword true prose — exactly the failure this issue exists to remove.
        """
        for description, opening_tag in self.MARKER_FORMS.items():
            with self.subTest(description):
                self.assertEqual(self._status_errors(self._page_with(opening_tag)), ())

    # Marker-shaped characters that are not an element at all. The tokenizer
    # never produces a tag here, so a human reading the diff sees a comment, an
    # attribute value, or script text — nothing that looks like an opt-out —
    # while the raw-text pattern this replaced accepted all three and deleted
    # the visible prose between them.
    NON_ELEMENTS = {
        "an HTML comment": (
            "<!-- <span data-build-history> --><p>Apple build 52 stale</p>"
            "<!-- </span> -->"
        ),
        "another element's attribute value": (
            '<div title="<span data-build-history>">Apple build 52 stale</span></div>'
        ),
        "script text": (
            '<script>var s = "<span data-build-history>";</script>'
            "<p>Apple build 52 stale</p></span>"
        ),
        "style text": (
            '<style>/* <span data-build-history> */</style>'
            "<p>Apple build 52 stale</p></span>"
        ),
    }

    def test_marker_shaped_text_outside_element_context_never_exempts(self) -> None:
        """The marker must be a real start tag, not characters that spell one.

        Each fragment leaves `Apple build 52` visible on the rendered page, so
        exempting it would hide a stale current claim behind markup that reads
        as ordinary to both a browser and a reviewer.
        """
        for description, fragment in self.NON_ELEMENTS.items():
            with self.subTest(description):
                status = (
                    self.CURRENT +
                    f"{fragment}"
                )

                errors = self._status_errors(status)

                self.assertTrue(errors, f"{description} must not exempt build 52")
                self.assertIn("52", errors[0])

    def test_the_exemption_ends_at_the_real_closing_tag(self) -> None:
        """A commented-out `</span>` neither closes the span nor extends it.

        The mirror of the case above: end-tag-shaped text must not end the
        exemption early, and the exemption must still stop at the author's own
        closing tag rather than running on into later prose.
        """
        status = (
            self.CURRENT +
            "<p><span data-build-history>Apple build 52 <!-- </span> --></span>"
            " corrected the iPad mini failure.</p>"
            "<p>Apple build 51 stale</p>"
        )

        errors = self._status_errors(status)

        self.assertTrue(errors, "prose after the marked span is still swept")
        self.assertIn("51", errors[0])
        self.assertNotIn("52", errors[0])

    def test_the_shipped_status_page_uses_the_exemption_for_its_history(self) -> None:
        """Guards the real page, not just synthetic fixtures.

        The shipped `docs/STATUS.html` narrates the build that carried the
        offline-location fix; that sentence stays exactly as written while the
        page quotes no current build number.
        """
        shipped = (ROOT / "docs/STATUS.html").read_text(encoding="utf-8")
        marked = re.findall(
            r"<span data-build-history>.*?</span>", shipped, re.DOTALL
        )
        self.assertTrue(marked, "the shipped page must mark its historical build")
        self.assertIn("Apple build 52", shipped)
        self.assertEqual(self._status_errors(shipped), ())


if __name__ == "__main__":
    unittest.main()

class AndroidToolchainClaimCase(unittest.TestCase):
    """Prose that names the Android toolchain must name the pinned one.

    `gradle/libs.versions.toml` is the only thing a build actually reads. Three
    documents quoted `AGP 9.3.1` for long enough after the catalog moved to
    9.3.2 that a build brief written from them named the wrong pin -- which is
    the cheap kind of wrong, right up until someone reproduces a build from a
    document instead of from the catalog.

    **`clients/android/Dockerfile` is deliberately excluded, and the exclusion
    is the interesting part.** The Android CI job pulls
    `noirr/android-build:$(sha256sum clients/android/Dockerfile | cut -c1-16)`,
    so editing that file -- even a comment -- is a tag miss: the next Android
    job falls through to a full `docker build` that re-downloads the whole SDK
    from Google, then pushes the new tag. One job pays for it, not every job,
    and on a runner whose registry access has already been seen to fail that is
    still a poor trade for a comment. So it stays until the image is rebuilt for
    a real reason.

    The check therefore names the exclusion rather than implying it, and a
    second case fails if the Dockerfile ever stops naming a version -- so the
    exclusion cannot outlive its reason.
    """

    CATALOG = "clients/android/gradle/libs.versions.toml"
    EXCLUDED = ("clients/android/Dockerfile",)
    AGP_MENTION = re.compile(r"\bAGP (\d+\.\d+\.\d+)")

    def pinned(self) -> str:
        catalog = (ROOT / self.CATALOG).read_text(encoding="utf-8")
        found = re.search(r'^agp = "([^"]+)"', catalog, re.MULTILINE)
        self.assertIsNotNone(found, f"{self.CATALOG} no longer pins agp")
        return found.group(1)

    def test_every_document_naming_agp_names_the_pinned_one(self) -> None:
        pinned = self.pinned()
        wrong: list[str] = []
        tracked = subprocess.run(
            ["git", "ls-files", "-z", "--", "*.md"],
            cwd=ROOT,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.split("\0")
        for relative in sorted(path for path in tracked if path):
            path = ROOT / relative
            for line, text in enumerate(
                path.read_text(encoding="utf-8", errors="replace").splitlines(), 1
            ):
                for named in self.AGP_MENTION.findall(text):
                    if named != pinned:
                        wrong.append(f"{relative}:{line} says AGP {named}, catalog says {pinned}")
        self.assertEqual(wrong, [], "\n".join(wrong))

    def test_the_dockerfile_exclusion_is_named_rather_than_implied(self) -> None:
        # If the Dockerfile ever stops naming a version, this exclusion has
        # outlived its reason and should go with it.
        for relative in self.EXCLUDED:
            contents = (ROOT / relative).read_text(encoding="utf-8")
            self.assertRegex(
                contents,
                self.AGP_MENTION,
                f"{relative} no longer names an AGP version; drop it from EXCLUDED",
            )
