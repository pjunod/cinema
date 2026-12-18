"""The unit-coverage preflight runs each pinned test from the crate that owns it.

store_result moved to plurxd-base in the plurxd crate split (S1b, #2418); the
preflight must run its tests from plurxd-base's lib harness and the sharing
test from plurxd-http's, and refuse before running anything if either harness lost
a required test.
"""

from pathlib import Path
import runpy
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS = ROOT / "scripts/unit_coverage"

SHARING = "http::tests::sharing_http_claim_approval_rotation_and_pending_catalogue_denial"
STORE = {
    "store_result::tests::production_store_results_never_use_bare_let_underscore",
    "store_result::tests::every_classified_failure_has_a_bounded_metric_row",
}


def load_campaign():
    sys.path.insert(0, str(SCRIPTS))
    try:
        return runpy.run_path(str(SCRIPTS / "campaign.py"), run_name="campaign_under_test")["Campaign"]
    finally:
        sys.path.remove(str(SCRIPTS))


class FakeCampaign:
    """Records what preflight asks for; lists `listings[package]` as the harness's tests."""

    def __init__(self, campaign_class, listings):
        self.campaign = campaign_class.__new__(campaign_class)
        self.listings = listings
        self.ran = []
        self.campaign.test_env = lambda metadata: {"plurxd-http": "/w/plurxd-http", "plurxd-base": "/w/plurxd-base"}
        self.campaign.artifact = lambda receipt, package, target, kind: f"/bin/{package}/{target}/{kind}"
        self.campaign.names = lambda tag, binary, cwd: set(self.listings[binary.split("/")[2]])
        self.campaign.run = lambda tag, command, *, cwd, bound: self.ran.append((tag, command, cwd, bound))

    def preflight(self):
        self.campaign.preflight({}, {})


class UnitCoveragePreflight(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.Campaign = load_campaign()

    def test_store_result_runs_from_plurxd_base_and_sharing_from_plurxd_http(self):
        extra = "store_result::tests::log_window_suppresses_until_the_interval_expires"
        fake = FakeCampaign(self.Campaign, {
            "plurxd-http": {SHARING, "http::tests::clock_route_refuses_household_and_forged_proofs_without_timing"},
            "plurxd-base": STORE | {extra, "trakt::tests::client_present_only_when_configured"},
        })
        fake.preflight()
        self.assertEqual([(tag, cwd, bound) for tag, _, cwd, bound in fake.ran],
                         [("daemon-preflight", "/w/plurxd-http", 300), ("base-preflight", "/w/plurxd-base", 300)])
        daemon, base = (command for _, command, _, _ in fake.ran)
        self.assertEqual(daemon, ["/bin/plurxd-http/plurxd_http/lib", SHARING, "--exact", "--test-threads=1"])
        # Every listed store_result test runs, not only the required two; nothing else does.
        self.assertEqual(base, ["/bin/plurxd-base/plurxd_base/lib", *sorted(STORE | {extra}),
                                "--exact", "--test-threads=1"])

    def test_a_missing_required_test_refuses_before_anything_runs(self):
        for package, listing in (("plurxd-http", {"http::tests::clock_route_refuses_household_and_forged_proofs_without_timing"}),
                                 ("plurxd-base", {next(iter(STORE))})):
            with self.subTest(missing_from=package):
                listings = {"plurxd-http": {SHARING}, "plurxd-base": set(STORE)}
                listings[package] = listing
                fake = FakeCampaign(self.Campaign, listings)
                with self.assertRaisesRegex(ValueError, "preflight tests are missing"):
                    fake.preflight()
                self.assertEqual(fake.ran, [])

    def test_store_result_tests_left_in_plurxd_http_do_not_satisfy_the_base_harness(self):
        fake = FakeCampaign(self.Campaign, {"plurxd-http": {SHARING} | STORE, "plurxd-base": set()})
        with self.assertRaisesRegex(ValueError, "preflight tests are missing"):
            fake.preflight()
        self.assertEqual(fake.ran, [])


if __name__ == "__main__":
    unittest.main()
