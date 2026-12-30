"""Cost math, VM scripts and command line of the spot fan-out driver (validation/fanout/driver.py)."""

import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from validation.fanout import driver  # noqa: E402


def bare_driver(spot=0.095):
    d = driver.Driver.__new__(driver.Driver)
    d.spot_price = lambda instance_type, zone, at: spot
    return d


def info(lifecycle, instance_type="m7a.xlarge"):
    return {"id": "i-1", "type": instance_type, "lifecycle": lifecycle, "zone": "us-east-1a",
            "launch": "2026-12-03T10:00:00.000Z"}


class CostTest(unittest.TestCase):
    def test_spot_hour_prices_compute_storage_and_address(self):
        cost = bare_driver().instance_cost(info("spot"), "2026-12-03T11:00:00+00:00", 60, 3000, 250)
        self.assertEqual(cost["billed_seconds"], 3600)
        self.assertAlmostEqual(cost["compute"], 0.095)
        self.assertAlmostEqual(cost["ebs"], (60 * 0.08 + 125 * 0.04) / 730, places=5)
        self.assertAlmostEqual(cost["ipv4"], 0.005)
        self.assertAlmostEqual(cost["total"], cost["compute"] + cost["ebs"] + cost["ipv4"], places=4)

    def test_on_demand_uses_the_list_price(self):
        cost = bare_driver().instance_cost(info("on-demand", "m7a.4xlarge"), "2026-12-03T10:30:00+00:00",
                                           150, 6000, 500)
        self.assertAlmostEqual(cost["compute"], driver.ON_DEMAND["m7a.4xlarge"] / 2, places=4)
        extra = 150 * 0.08 + 3000 * 0.005 + 375 * 0.04
        self.assertAlmostEqual(cost["ebs"], extra / 730 / 2, places=5)

    def test_a_minute_is_the_minimum_charge(self):
        cost = bare_driver().instance_cost(info("spot"), "2026-12-03T10:00:10+00:00", 60, 3000, 250)
        self.assertEqual(cost["billed_seconds"], 60)


class ScriptTest(unittest.TestCase):
    def test_scripts_format_and_parse_as_bash(self):
        scripts = {
            "bake": driver.BAKE_SCRIPT.format(log_url="https://s/l", mirror="m:5000", image="i@sha256:x", baked="b:baked",
                                              nextest_version="0.9.151", nextest_sha256="ab", sccache_version="0.20.1", sccache_sha256="cd"),
            "build": driver.BUILD_SCRIPT.format(rust_min_stack=8388608, source_url="https://s/x?a=1&b=2", bucket="bk", baked="b:baked",
                                                commit="c" * 40, jobs="", deadline=90, cache_args=""),
            "executor": driver.EXECUTOR_SCRIPT.format(rust_min_stack=8388608, slot_cpus=4, slot_memory='15g', source_url="https://s/x", bucket="bk", baked="b:baked",
                                                      run="r1", archive_key="archive/a.tar.zst",
                                                      archive_sha256="a", listing_key="build/c/listing.json",
                                                      threads=2, deadline=60, workspace="/workspace/o/r"),
        }
        for name, script in scripts.items():
            with self.subTest(name):
                self.assertTrue(script.startswith("#!/bin/bash\n"))
                self.assertIn("poweroff", script)
                self.assertNotIn("{", script.replace("${jobs:+", "").replace('{"insecure', "").replace("{print $2}", ""))
                subprocess.run(["bash", "-n"], input=script, text=True, check=True)
        self.assertIn('"https://s/x?a=1&b=2"', scripts["build"])
        self.assertIn("systemd-run --on-active=60m", scripts["executor"])
        self.assertIn("tar --no-same-permissions -xzf src.tar.gz", driver.PREAMBLE)
        self.assertIn("slot_memory=auto", driver.EXECUTOR_SCRIPT.format(
            rust_min_stack=1, slot_cpus=4, slot_memory="auto", source_url="u", bucket="b", baked="k", run="r",
            archive_key="a", archive_sha256="s", listing_key="l", threads=4, deadline=60, workspace="/w"))
        # Slots run where the archive was compiled, so compiled-in source paths resolve.
        self.assertIn("-v /work/slot$s:/workspace/o/r -w /workspace/o/r ", scripts["executor"])
        self.assertIn("zstd --version", scripts["bake"])  # the builder packs its sccache directory with it


class WorkflowEnvironmentTest(unittest.TestCase):
    def test_vms_get_the_stack_size_the_rust_units_workflow_sets(self):
        workflow = (ROOT / ".forgejo" / "workflows" / "rust-units.yml").read_text()
        self.assertIn(f'RUST_MIN_STACK: "{driver.RUST_MIN_STACK}"', workflow)
        self.assertIn("-e RUST_MIN_STACK={rust_min_stack}", driver.EXECUTOR_SCRIPT)
        self.assertIn("-e RUST_MIN_STACK={rust_min_stack}", driver.BUILD_SCRIPT)


class FakeEc2:
    """RunInstances that refuses the listed (template, type) pools and grants up to `limit` VMs elsewhere."""

    def __init__(self, refused, limit=100):
        self.refused, self.limit, self.calls, self.n = set(refused), limit, [], 0

    def ec2(self, action, params):
        import xml.etree.ElementTree as ET
        from validation.fanout import aws
        pool = (params["LaunchTemplate.LaunchTemplateName"], params["InstanceType"])
        self.calls.append((pool, int(params["MaxCount"])))
        if pool in self.refused:
            raise aws.AwsError(500, "InsufficientInstanceCapacity", "none")
        count = min(int(params["MaxCount"]), self.limit)
        self.limit -= count
        ids = "".join(f"<item><instanceId>i-{self.n + k}</instanceId></item>" for k in range(count))
        self.n += count
        return ET.fromstring(f"<r><instancesSet>{ids}</instancesSet></r>")


class LaunchTest(unittest.TestCase):
    def launch(self, fake, slots):
        d = driver.Driver.__new__(driver.Driver)
        d.client = fake
        return d.launch_spot("r", {"plurx-fanout-a": "2", "plurx-fanout-c": "2"}, slots,
                             ["m7a.xlarge", "m7a.2xlarge", "m7a.4xlarge"])

    def test_the_smallest_type_is_spread_evenly_across_the_subnets(self):
        fake = FakeEc2([])
        launched, errors = self.launch(fake, 8)
        self.assertEqual(sum(n for _, n in launched), 8)
        self.assertEqual(len(launched), 8)
        self.assertEqual(errors, [])
        self.assertEqual(fake.calls, [(("plurx-fanout-a", "m7a.xlarge"), 4), (("plurx-fanout-c", "m7a.xlarge"), 4)])

    def test_refused_pools_fall_back_to_larger_sizes_and_the_other_subnet(self):
        fake = FakeEc2([("plurx-fanout-a", "m7a.xlarge"), ("plurx-fanout-c", "m7a.xlarge"),
                        ("plurx-fanout-a", "m7a.2xlarge")])
        launched, errors = self.launch(fake, 8)
        self.assertEqual(sum(n for _, n in launched), 8)
        self.assertEqual([c for c in fake.calls if c[0] == ("plurx-fanout-a", "m7a.4xlarge")],
                         [(("plurx-fanout-a", "m7a.4xlarge"), 1)])
        self.assertEqual([c for c in fake.calls if c[0] == ("plurx-fanout-c", "m7a.2xlarge")],
                         [(("plurx-fanout-c", "m7a.2xlarge"), 2)])
        self.assertEqual(len(errors), 3)

    def test_a_refused_subnet_share_goes_to_the_other_subnet(self):
        fake = FakeEc2([("plurx-fanout-a", t) for t in ("m7a.xlarge", "m7a.2xlarge", "m7a.4xlarge")])
        launched, errors = self.launch(fake, 8)
        self.assertEqual(sum(n for _, n in launched), 8)
        self.assertEqual(len(errors), 3)  # each refused pool is asked once per launch

    def test_a_partial_grant_carries_the_rest_on(self):
        fake = FakeEc2([], limit=3)
        launched, _ = self.launch(fake, 8)
        self.assertEqual(sum(n for _, n in launched), 3)

FLEET_REPLY = """<CreateFleetResponse><fleetId>fleet-1</fleetId>
<errorSet><item><errorCode>InsufficientInstanceCapacity</errorCode><errorMessage>none here</errorMessage>
  <launchTemplateAndOverrides><overrides><instanceType>m7a.xlarge</instanceType><subnetId>subnet-a</subnetId>
  </overrides></launchTemplateAndOverrides><lifecycle>spot</lifecycle></item></errorSet>
<fleetInstanceSet>
  <item><instanceIds><item>i-1</item><item>i-2</item></instanceIds><instanceType>r7a.xlarge</instanceType>
    <lifecycle>spot</lifecycle></item>
  <item><instanceIds><item>i-3</item></instanceIds><instanceType>m7i.2xlarge</instanceType>
    <lifecycle>spot</lifecycle></item>
</fleetInstanceSet></CreateFleetResponse>"""


class FleetTest(unittest.TestCase):
    def launch(self, types=("m7a.xlarge", "r7a.xlarge", "m7i.2xlarge")):
        import xml.etree.ElementTree as ET
        sent = {}

        class Client:
            def ec2(self, action, params):
                sent.update(params, action=action)
                return ET.fromstring(FLEET_REPLY)

        d = driver.Driver.__new__(driver.Driver)
        d.client = Client()
        return d.launch_fleet("r", "7", 4, list(types), ["subnet-a", "subnet-d"], "price-capacity-optimized"), sent

    def test_every_type_in_every_subnet_is_a_pool_weighted_by_its_slots(self):
        _, sent = self.launch()
        self.assertEqual(sent["action"], "CreateFleet")
        self.assertEqual(sent["Type"], "instant")
        overrides = sent["LaunchTemplateConfigs"][0]["Overrides"]
        self.assertEqual(len(overrides), 6)
        self.assertIn({"InstanceType": "m7i.2xlarge", "SubnetId": "subnet-d", "WeightedCapacity": 2}, overrides)
        self.assertEqual(sent["TargetCapacitySpecification"]["TotalTargetCapacity"], 4)
        self.assertEqual(sent["SpotOptions"]["AllocationStrategy"], "price-capacity-optimized")

    def test_instances_carry_their_slots_and_refused_pools_are_reported(self):
        (launched, errors), _ = self.launch()
        self.assertEqual(launched, [("i-1", 1), ("i-2", 1), ("i-3", 2)])
        self.assertEqual(errors, [("subnet-a/m7a.xlarge", "InsufficientInstanceCapacity: none here")])

    def test_on_demand_fleets_ask_for_on_demand_capacity_at_the_lowest_price(self):
        import xml.etree.ElementTree as ET
        sent = {}

        class Client:
            def ec2(self, action, params):
                sent.update(params)
                return ET.fromstring(FLEET_REPLY)

        d = driver.Driver.__new__(driver.Driver)
        d.client = Client()
        d.launch_fleet("r", "7", 4, ["m7a.xlarge"], ["subnet-a"], "price-capacity-optimized", "on-demand")
        self.assertEqual(sent["TargetCapacitySpecification"],
                         {"TotalTargetCapacity": 4, "DefaultTargetCapacityType": "on-demand",
                          "OnDemandTargetCapacity": 4})
        self.assertEqual(sent["OnDemandOptions"], {"AllocationStrategy": "lowest-price"})
        self.assertNotIn("SpotOptions", sent)

    def test_every_executor_type_has_an_on_demand_price(self):
        for instance_type in driver.EXEC_TYPES.split(","):
            self.assertIn(instance_type, driver.ON_DEMAND)
        self.assertAlmostEqual(driver.ON_DEMAND["m7a.4xlarge"], 0.92736)

    def test_default_types_are_four_vcpu_multiples_the_policy_allows(self):
        stack = (ROOT / "validation" / "fanout" / "stack.yaml").read_text()
        for instance_type in driver.EXEC_TYPES.split(","):
            self.assertIn(instance_type, stack)
            self.assertIn(driver.slots_for(instance_type), (1, 2, 4))


class TopUpTest(unittest.TestCase):
    def test_reclaimed_slots_are_replaced_while_work_waits(self):
        self.assertTrue(driver.wants_topup(live=5, wanted=8, pending=40, launched=8, since_last=61))

    def test_no_top_up_without_waiting_work_or_too_soon(self):
        self.assertFalse(driver.wants_topup(live=5, wanted=8, pending=0, launched=8, since_last=61))
        self.assertFalse(driver.wants_topup(live=5, wanted=8, pending=40, launched=8, since_last=10))
        self.assertFalse(driver.wants_topup(live=8, wanted=8, pending=40, launched=8, since_last=61))

    def test_replacements_stop_at_the_cap(self):
        self.assertFalse(driver.wants_topup(live=0, wanted=8, pending=40,
                                            launched=driver.REPLACE_FACTOR * 8, since_last=61))


class CommandLineTest(unittest.TestCase):
    def test_run_needs_a_commit_and_an_executor_count(self):
        with self.assertRaises(SystemExit):
            driver.main(["run", "--commit", "abc"])


if __name__ == "__main__":
    unittest.main()
