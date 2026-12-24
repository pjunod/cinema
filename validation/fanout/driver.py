"""Drive the spot fan-out experiment and measure what it costs and how long it takes.

Runs from a workstation with the experiment operator's key in the environment
(AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY), against the resources of validation/fanout/stack.yaml:

    python3 -m validation.fanout.driver bake                       # once: the VM image
    python3 -m validation.fanout.driver source --commit <rev>     # upload the source and the crate list
    python3 -m validation.fanout.driver build --commit <rev> [--type m7a.4xlarge]
    python3 -m validation.fanout.driver run --commit <rev> --executors 30 [--target-seconds 240]

Every command writes its measurements under --results (default target/fanout-results) and to S3
under report/. Costs are computed from AWS's own records: each instance's launch time and the
time it was seen terminated, the spot price AWS charged in its zone at launch, on-demand list
prices, EBS and public IPv4 rates, and request counts for DynamoDB and S3.
"""

from __future__ import annotations

import argparse
import base64
import json
import subprocess
import sys
import time
import xml.etree.ElementTree as ET
from datetime import datetime, timedelta, timezone
from pathlib import Path

from validation import rust_units
from validation.fanout import aws, queue

REGION = "us-east-1"
ACCOUNT = "585790225703"
BUCKET = f"plurx-fanout-{ACCOUNT}"
TABLE = "plurx-fanout"
TEMPLATES = ("plurx-fanout-a", "plurx-fanout-c")   # overflow VPC: bake, builder, and the RunInstances fallback
EXEC_TEMPLATE = "plurx-fanout-exec"                # executor VPC, subnets in five zones (stack outputs ExecSubnet*)
# Executor types the operator policy allows (stack.yaml): same 4-vCPU slots, any of them in any of
# the five zones, so the fleet has about 135 spot pools to choose the least likely to be reclaimed from.
EXEC_TYPES = ",".join(f"{f}.{size}" for f in ("m7a", "r7a", "c7a", "m7i", "r7i", "c7i", "m6a", "c6a", "m6i")
                      for size in ("xlarge", "2xlarge", "4xlarge"))
MIRROR = "10.77.1.10:5000"
CI_IMAGE = "noirr/plurx-ci@sha256:6a989b4d92f55b29befa9eae08f9cd59940b3067d771629549ebf5ab1f4d433d"
BAKED_IMAGE = "plurx-fanout:baked"
IMAGE_FILE = Path(__file__).with_name("executor-image.json")   # the executor AMI CI launches (written by bake)
NEXTEST_VERSION = "0.9.151"
NEXTEST_SHA256 = "1d4ce302b820c41f4b89c5fb9bce45f0f0c94882c1cf08fc360caf08be6e7df4"
SCCACHE_VERSION = "0.20.1"   # mozilla/sccache release asset, x86_64 musl (Apache-2.0)
SCCACHE_SHA256 = "c9f6c5a3ae84d9da0956b28c357a365827bda33f3383647fc0b67484c74a5ea9"
# The workflow-wide environment of .github/workflows/rust-units.yml that tests depend on
# (8 MiB test thread stacks: debug-build plurxd futures overflow the default 2 MiB).
RUST_MIN_STACK = 8388608
UBUNTU = "/aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id"

# us-east-1 Linux on-demand list prices, USD per hour (AWS price list, checked 2026-12).
# On-demand list prices per hour, us-east-1 Linux, for the xlarge of each executor family; a size
# costs its slots times that (AWS prices these families linearly).
ON_DEMAND_XLARGE = {"m7a": 0.23184, "c7a": 0.20528, "r7a": 0.30428, "m7i": 0.2016, "c7i": 0.1785,
                    "r7i": 0.2646, "m6a": 0.1728, "c6a": 0.153, "m6i": 0.192}
ON_DEMAND = {f"{family}.{size}": round(price * slots, 5) for family, price in ON_DEMAND_XLARGE.items()
             for size, slots in (("xlarge", 1), ("2xlarge", 2), ("4xlarge", 4), ("8xlarge", 8))}
GP3_GB_MONTH, GP3_IOPS_MONTH, GP3_MBPS_MONTH = 0.08, 0.005, 0.04
IPV4_HOUR = 0.005
DYNAMODB_REQUEST = 0.625 / 1e6     # on-demand write request unit (upper bound for reads too)
S3_REQUEST = 0.005 / 1000          # PUT/LIST price (upper bound for GETs)
HOURS_PER_MONTH = 730
SIZE_SLOTS = {"xlarge": 1, "2xlarge": 2, "4xlarge": 4, "8xlarge": 8}   # executor slots (4 vCPUs each) per VM


def slots_for(instance_type):
    return SIZE_SLOTS[instance_type.split(".", 1)[1]]

TOPUP_SECONDS, TOPUP_INTERVAL = 15 * 60, 60   # keep asking for refused spot capacity this long, this often
REPLACE_FACTOR = 2   # a run launches at most this many times its slots, replacements included


def wants_topup(live, wanted, pending, launched, since_last):
    """Cattle: a slot spot never granted or later reclaimed is asked for again while work waits,
    up to REPLACE_FACTOR times the slots the run wanted and at most once a TOPUP_INTERVAL."""
    return live < wanted and pending > 0 and launched < REPLACE_FACTOR * wanted and since_last >= TOPUP_INTERVAL


def log(message):
    print(f"[{time.strftime('%H:%M:%S')}] {message}", flush=True)


def now_iso():
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


class Driver:
    def __init__(self, results):
        self.creds = aws.CredentialSource(aws.credentials_from_environment)
        self.client = aws.Client(REGION, self.creds)
        self.results = Path(results)
        self.results.mkdir(parents=True, exist_ok=True)
        self.cleanups = []

    # ------------------------------------------------------------- helpers

    def presign(self, key, hours=3, method="GET"):
        return aws.presign_s3(BUCKET, key, REGION, self.creds.get(), datetime.now(timezone.utc),
                              expires=hours * 3600, method=method)

    def save(self, name, value):
        path = self.results / name
        path.write_text(json.dumps(value, indent=2, sort_keys=True))
        self.client.s3_put(BUCKET, f"report/{name}", json.dumps(value, indent=2, sort_keys=True).encode(),
                           "application/json")
        log(f"wrote {path}")

    def instance(self, instance_id):
        """One instance's description; a just-launched instance can take seconds to appear."""
        for _ in range(12):
            found = self.instances({"instance-id": [instance_id]})
            if found:
                return found[0]
            time.sleep(5)
        raise SystemExit(f"{instance_id} never appeared in DescribeInstances")

    def instances(self, filters):
        params = {}
        for i, (name, values) in enumerate(filters.items(), 1):
            params[f"Filter.{i}.Name"] = name
            for j, value in enumerate(values, 1):
                params[f"Filter.{i}.Value.{j}"] = value
        found = []
        token = None
        while True:
            page = dict(params, **({"NextToken": token} if token else {}))
            root = self.client.ec2("DescribeInstances", page)
            for instance in root.iter("item"):
                if instance.find("instanceId") is None:
                    continue
                state = instance.find("instanceState/name")
                found.append({"id": instance.findtext("instanceId"), "type": instance.findtext("instanceType"),
                              "state": state.text if state is not None else None,
                              "launch": instance.findtext("launchTime"),
                              "zone": instance.findtext("placement/availabilityZone"),
                              "lifecycle": instance.findtext("instanceLifecycle") or "on-demand",
                              "reason": instance.findtext("stateReason/message")})
            token = root.findtext("nextToken")
            if not token:
                return found

    def spot_price(self, instance_type, zone, at):
        root = self.client.ec2("DescribeSpotPriceHistory", {
            "InstanceType.1": instance_type, "ProductDescription.1": "Linux/UNIX", "AvailabilityZone": zone,
            "StartTime": at, "EndTime": at, "MaxResults": "5"})
        prices = [float(p.findtext("spotPrice")) for p in root.iter("item") if p.findtext("spotPrice")]
        if prices:
            return prices[0]
        # No price change at that instant: the newest price before it is the one in force.
        launch = datetime.fromisoformat(at.replace("Z", "+00:00"))
        root = self.client.ec2("DescribeSpotPriceHistory", {
            "InstanceType.1": instance_type, "ProductDescription.1": "Linux/UNIX", "AvailabilityZone": zone,
            "StartTime": (launch - timedelta(days=1)).isoformat(), "EndTime": at})
        dated = sorted((p.findtext("timestamp"), float(p.findtext("spotPrice"))) for p in root.iter("item")
                       if p.findtext("spotPrice"))
        return dated[-1][1] if dated else None

    def list_keys(self, prefix):
        keys, token = [], None
        while True:
            query = {"list-type": "2", "prefix": prefix, **({"continuation-token": token} if token else {})}
            root = ET.fromstring(self.client._s3("GET", BUCKET, "", query=query).body)
            keys += [e.text for e in root.iter() if e.tag.endswith("}Key") or e.tag == "Key"]
            token = next((e.text for e in root.iter() if e.tag.endswith("NextContinuationToken")), None)
            if not token:
                return keys

    def user_data(self, script):
        return base64.b64encode(script.encode()).decode()

    # ---------------------------------------------------------------- bake

    def bake(self, args):
        started = time.time()
        if args.instance:
            instance, log_key, ubuntu = args.instance, args.log_key, None
        else:
            ubuntu = self.client.ssm_get_parameter(UBUNTU)
            log_key = f"logs/bake-{datetime.now(timezone.utc):%Y%m%d-%H%M%S}.log"
            log(f"bake log streams to s3://{BUCKET}/{log_key}")
            script = BAKE_SCRIPT.format(log_url=self.presign(log_key, method="PUT"), mirror=MIRROR,
                                        image=CI_IMAGE, baked=BAKED_IMAGE, nextest_version=NEXTEST_VERSION,
                                        nextest_sha256=NEXTEST_SHA256, sccache_version=SCCACHE_VERSION,
                                        sccache_sha256=SCCACHE_SHA256)
            root = self.client.ec2("RunInstances", {
                "LaunchTemplate.LaunchTemplateName": TEMPLATES[0], "ImageId": ubuntu, "InstanceType": "m7a.xlarge",
                "MinCount": "1", "MaxCount": "1", "InstanceInitiatedShutdownBehavior": "stop",
                "UserData": self.user_data(script),
                **aws.flatten("TagSpecification", [{"ResourceType": "instance", "Tag": [
                    {"Key": "plurx-fanout", "Value": "1"}, {"Key": "Name", "Value": "plurx-fanout-bake"}]}])})
            instance = root.findtext(".//instancesSet/item/instanceId")
            log(f"bake VM {instance} from {ubuntu}; waiting for it to stop")
        while True:
            info = self.instance(instance)
            if info["state"] == "stopped":
                break
            if info["state"] in ("terminated", "shutting-down") or time.time() - started > 3600:
                raise SystemExit(f"bake VM ended in state {info['state']} ({info['reason']})")
            time.sleep(15)
        text = (self.client.s3_get(BUCKET, log_key) or b"").decode(errors="replace")
        (self.results / f"bake-{instance}.log").write_text(text)
        if "FANOUT-BAKE-EXIT 0" not in text:
            # Left stopped for inspection; the stack's guard ends it within 2 hours.
            raise SystemExit(f"bake failed; log in {self.results}/bake-{instance}.log; {instance} left stopped")
        log(f"bake VM stopped after {time.time() - started:.0f}s; versions: " + "; ".join(
            line for line in text.splitlines() if line.startswith(("rustc ", "cargo-nextest ", "sccache ", "Python ", "ffmpeg version"))))
        name = f"plurx-fanout-{datetime.now(timezone.utc):%Y%m%d-%H%M%S}"
        image = self.client.ec2("CreateImage", {
            "InstanceId": instance, "Name": name, **aws.flatten("TagSpecification", [
                {"ResourceType": "image", "Tag": [{"Key": "plurx-fanout", "Value": "1"}]},
                {"ResourceType": "snapshot", "Tag": [{"Key": "plurx-fanout", "Value": "1"}]}])}).findtext("imageId")
        log(f"creating {image} ({name})")
        while True:
            time.sleep(20)
            state = self.client.ec2("DescribeImages", {"ImageId.1": image}).findtext(".//imageState")
            if state == "available":
                break
            if state == "failed":
                raise SystemExit("image creation failed")
        self.client.ec2("TerminateInstances", {"InstanceId.1": instance})
        record = {"image": image, "name": name, "base": ubuntu, "bake_instance": instance, "ci_image": CI_IMAGE,
                  "nextest": NEXTEST_VERSION, "sccache": SCCACHE_VERSION}
        self.save("image.json", dict(record, image_seconds=round(time.time() - started)))
        # Committed: CI launches this image, and the file is in every crate's content key.
        IMAGE_FILE.write_text(json.dumps(record, indent=2, sort_keys=True) + "\n")
        log(f"wrote {IMAGE_FILE}; commit it so CI uses the new image")

    def image(self):
        """The executor AMI, only if it was baked from the image the shards run in."""
        record = json.loads(IMAGE_FILE.read_text())
        if record["ci_image"] != CI_IMAGE:
            raise SystemExit(f"{record['image']} was baked from {record['ci_image']}, not the pinned {CI_IMAGE}: "
                             "run the bake and commit executor-image.json, or leave RUST_UNITS_FANOUT off")
        return record["image"]

    # -------------------------------------------------------------- source

    def source(self, args):
        commit = subprocess.run(["git", "rev-parse", args.commit], stdout=subprocess.PIPE, text=True,
                                check=True).stdout.strip()
        tree = rust_units.Tree(commit)
        config = rust_units.Config.load(tree.text(str(rust_units.CONFIG)))
        keys = rust_units.Keys(tree, config)
        pending = {"schema": rust_units.SCHEMA, "head": commit, "base": commit, "adopted": {},
                   "crates": {name: {"key": keys.key(name), "passed": [], "only": None} for name in keys.units}}
        archive = self.results / f"source-{commit}.tar.gz"
        subprocess.run(["git", "archive", "--format=tar.gz", "-o", str(archive), commit], check=True)
        self.client.s3_put(BUCKET, f"source/{commit}.tar.gz", str(archive), "application/gzip")
        self.client.s3_put(BUCKET, f"source/{commit}.pending.json", json.dumps(pending).encode(), "application/json")
        archive.unlink()
        log(f"uploaded source/{commit}.tar.gz and {len(pending['crates'])} unit crates")
        return commit

    # --------------------------------------------------------------- build

    def build(self, args):
        commit = args.commit
        cache_args = ""
        if args.cache:
            # One compressed sccache directory: read through a presigned link, written by the builder
            # role (which may put build/*). Pass --cache-write only for builds allowed to update it.
            key = f"build/sccache/{args.cache}.tar.zst"
            cache_args = f"--cache-url '{self.presign(key)}'" + (f" --cache-key {key}" if args.cache_write else "")
        script = BUILD_SCRIPT.format(rust_min_stack=RUST_MIN_STACK, source_url=self.presign(f"source/{commit}.tar.gz"),
                                     bucket=BUCKET, baked=BAKED_IMAGE, commit=commit, jobs=args.jobs or "",
                                     deadline=90, cache_args=cache_args)
        started = now_iso()
        root = self.client.ec2("RunInstances", {
            "LaunchTemplate.LaunchTemplateName": TEMPLATES[0], "ImageId": self.image(),
            "InstanceType": args.type, "MinCount": "1", "MaxCount": "1",
            "IamInstanceProfile.Name": "plurx-fanout-builder", "UserData": self.user_data(script),
            **aws.flatten("BlockDeviceMapping", [{"DeviceName": "/dev/sda1", "Ebs": {
                "VolumeSize": "150", "VolumeType": "gp3", "Iops": "6000", "Throughput": "500",
                "Encrypted": "true", "DeleteOnTermination": "true"}}]),
            **aws.flatten("TagSpecification", [{"ResourceType": "instance", "Tag": [
                {"Key": "plurx-fanout", "Value": "1"}, {"Key": "Name", "Value": f"plurx-fanout-build-{commit[:12]}"},
                {"Key": "plurx-fanout-build", "Value": commit}]}])})
        instance = root.findtext(".//instancesSet/item/instanceId")
        log(f"builder {instance} ({args.type}, on demand); waiting for its build record")
        record, ended = None, None
        deadline = time.time() + 100 * 60
        while time.time() < deadline:
            time.sleep(20)
            info = self.instance(instance)
            if record is None:
                data = self.client.s3_get(BUCKET, f"build/{commit}/build-{instance}.json")
                if data:
                    record = json.loads(data)
                    log(f"build record: phases {record['phases']}")
            if info["state"] == "terminated":
                ended = now_iso()
                break
        if ended is None:
            self.client.ec2("TerminateInstances", {"InstanceId.1": instance})
            raise SystemExit("builder did not finish in time; terminated")
        info = self.instance(instance)
        cost = self.instance_cost(info, ended, volume_gb=150, iops=6000, mbps=500)
        report = {"commit": commit, "instance": info, "requested": started, "ended": ended, "record": record,
                  "cost": cost}
        self.save(f"build-{commit[:12]}-{instance}.json", report)
        if not record:
            raise SystemExit(f"builder ended without publishing; see s3://{BUCKET}/logs/build-{instance}.log")
        return report

    def latest_build(self, commit):
        reports = sorted(self.results.glob(f"build-{commit[:12]}-*.json"), key=lambda p: p.stat().st_mtime)
        for path in reversed(reports):
            report = json.loads(path.read_text())
            if report.get("record"):
                return report["record"]
        raise SystemExit(f"no successful build of {commit} in {self.results}")

    # ----------------------------------------------------------------- run

    def planned_tests(self, record):
        listing = json.loads(self.client.s3_get(BUCKET, record["listing_key"]))
        pending = json.loads(self.client.s3_get(BUCKET, f"source/{record['commit']}.pending.json"))
        config = rust_units.Config.load(rust_units.Tree(record["commit"]).text(str(rust_units.CONFIG)))
        suites = rust_units.nextest_suites(listing)
        tests, serial = [], []
        for crate in sorted(pending["crates"]):
            normal, ignored = rust_units.crate_tests(suites, crate, set(config.serial_ignored.get(crate, ())))
            tests += normal
            serial += ignored
        return tests, serial

    def durations_from(self, run):
        table = queue.Queue(self.client, TABLE, run)
        durations = {}
        for result in table.results():
            for test, seconds in result.get("durations", {}).items():
                durations[test] = max(durations.get(test, 0.0), float(seconds))
        return durations

    def launch_version(self, template, image, script, instance_type):
        root = self.client.ec2("CreateLaunchTemplateVersion", {
            "LaunchTemplateName": template, "SourceVersion": "1",
            **aws.flatten("LaunchTemplateData", {
                "ImageId": image, "InstanceType": instance_type, "UserData": self.user_data(script),
                "IamInstanceProfile": {"Name": "plurx-fanout-executor"}})})
        return root.findtext(".//versionNumber")

    def launch_spot(self, run, versions, slots, types):
        """One-time spot instances for `slots` executor slots, spread across both subnets and `types`.

        Each subnet is first asked for its even share, smallest type first, so one zone's reclaims
        take only part of the wave (a wave of 8 m7a.xlarge all in us-east-1a lost all 8 in 20
        minutes). A VM of n x 4 vCPUs runs n executor slots, so a refused pool falls back to a
        larger size; what one subnet cannot give, the other is then asked for.
        The fallback when the executor subnets are missing or CreateFleet is refused (launch_fleet).
        Returns ([(instance id, slots)], errors).
        """
        launched, errors, refused = [], [], set()

        def attempt(template, instance_type, want):
            if want <= 0 or (template, instance_type) in refused:
                return 0
            per = slots_for(instance_type)
            try:
                root = self.client.ec2("RunInstances", {
                    "LaunchTemplate.LaunchTemplateName": template, "LaunchTemplate.Version": versions[template],
                    "InstanceType": instance_type, "MinCount": "1", "MaxCount": str(-(-want // per)),
                    "InstanceMarketOptions.MarketType": "spot",
                    "InstanceMarketOptions.SpotOptions.SpotInstanceType": "one-time",
                    "InstanceMarketOptions.SpotOptions.InstanceInterruptionBehavior": "terminate",
                    **aws.flatten("TagSpecification", [{"ResourceType": "instance", "Tag": [
                        {"Key": "plurx-fanout", "Value": "1"}, {"Key": "plurx-fanout-run", "Value": run},
                        {"Key": "Name", "Value": f"plurx-fanout-exec-{run}"}]}])})
                got = [i.text for i in root.iter("instanceId")]
            except aws.AwsError as problem:
                errors.append((f"{template}/{instance_type}", str(problem)[:200]))
                refused.add((template, instance_type))
                return 0
            launched.extend((i, per) for i in got)
            return len(got) * per

        want = slots
        for index, template in enumerate(TEMPLATES):
            share = -(-want // (len(TEMPLATES) - index))
            for instance_type in types:
                got = attempt(template, instance_type, share)
                share, want = share - got, want - got
        for template in TEMPLATES:
            for instance_type in types:
                want -= attempt(template, instance_type, want)
        return launched, errors

    def exec_subnets(self):
        root = self.client.ec2("DescribeSubnets", {"Filter.1.Name": "tag:plurx-fanout", "Filter.1.Value.1": "1",
                                                   "Filter.2.Name": "tag:Name", "Filter.2.Value.1": "plurx-fanout-exec-*"})
        return sorted(item.findtext("subnetId") for item in root.iter("item") if item.findtext("subnetId"))

    def launch_fleet(self, run, version, slots, types, subnets, allocation, market="spot"):
        """One instant EC2 Fleet of one-time VMs for `slots` executor slots.

        Every type in every executor subnet is a pool, weighted by the slots it runs; AWS picks the
        pools (`allocation`, by default price-capacity-optimized: deep pools, then price), so no
        one zone carries the wave. With `market` "on-demand" the VMs are on demand, which counts
        against the on-demand vCPU quota instead of the spot one, and AWS picks the cheapest
        pools per slot. Returns ([(instance id, slots)], errors).
        """
        overrides = [{"InstanceType": t, "SubnetId": subnet, "WeightedCapacity": slots_for(t)}
                     for subnet in subnets for t in types]
        root = self.client.ec2("CreateFleet", {
            "Type": "instant",
            "LaunchTemplateConfigs": [{"LaunchTemplateSpecification": {
                "LaunchTemplateName": EXEC_TEMPLATE, "Version": version}, "Overrides": overrides}],
            "TargetCapacitySpecification": {"TotalTargetCapacity": slots, "DefaultTargetCapacityType": market,
                                            ("SpotTargetCapacity" if market == "spot" else "OnDemandTargetCapacity"): slots},
            **({"SpotOptions": {"AllocationStrategy": allocation, "InstanceInterruptionBehavior": "terminate"}}
               if market == "spot" else {"OnDemandOptions": {"AllocationStrategy": "lowest-price"}}),
            "TagSpecification": [{"ResourceType": "instance", "Tag": [
                {"Key": "plurx-fanout", "Value": "1"}, {"Key": "plurx-fanout-run", "Value": run},
                {"Key": "Name", "Value": f"plurx-fanout-exec-{run}"}]}]})
        launched = []
        for item in root.iter("item"):
            ids = item.find("instanceIds")
            if ids is not None:
                per = slots_for(item.findtext("instanceType"))
                launched += [(i.text, per) for i in ids.iter("item")]
        errors = []
        for error in root.findall("./errorSet/item"):
            pool = error.find(".//overrides")
            where = f"{pool.findtext('subnetId')}/{pool.findtext('instanceType')}" if pool is not None else "fleet"
            errors.append((where, f"{error.findtext('errorCode')}: {error.findtext('errorMessage')}"[:200]))
        return launched, errors

    def run(self, args):
        record = self.latest_build(args.commit)
        run = f"{args.commit[:10]}-{args.executors}x-{datetime.now(timezone.utc):%Y%m%d%H%M%S}"
        tests, serial = self.planned_tests(record)
        durations = self.durations_from(args.durations_from) if args.durations_from else None
        batches = queue.make_batches(tests, serial, durations, args.target_seconds, args.batch_size)
        work = queue.Queue(self.client, TABLE, run)
        work.publish({"commit": args.commit, "archive": record["archive_key"], "tests": len(tests) + len(serial),
                      "executors": args.executors, "created": time.time()}, batches)
        log(f"run {run}: {len(tests) + len(serial)} tests in {len(batches)} batches for {args.executors} executors")
        source = args.source_commit or args.commit
        script = EXECUTOR_SCRIPT.format(
            rust_min_stack=RUST_MIN_STACK, slot_cpus=args.slot_cpus, slot_memory=args.slot_memory,
            source_url=self.presign(f"source/{source}.tar.gz"), bucket=BUCKET, baked=BAKED_IMAGE, run=run,
            archive_key=record["archive_key"], archive_sha256=record["archive_sha256"],
            listing_key=record["listing_key"], threads=args.threads, deadline=60, workspace=BUILD_WORKSPACE)
        types = args.types.split(",")
        versions = {}

        def version(template):
            # A version carries only this run's user data; it goes when the driver ends, however it ends.
            if template not in versions:
                versions[template] = self.launch_version(template, self.image(), script, types[0])
                self.cleanups.append(lambda: self.client.ec2("DeleteLaunchTemplateVersions", {
                    "LaunchTemplateName": template, "LaunchTemplateVersion.1": versions[template]}))
            return versions[template]

        subnets = self.exec_subnets()
        fleet = bool(subnets)
        if not fleet:
            log(f"no {EXEC_TEMPLATE} subnets (stack not updated?): launching per subnet with RunInstances")
        requested = now_iso()
        started = time.time()
        launched, slots, per_vm = [], 0, {}
        ended = {}

        def live_slots():
            return sum(n for i, n in per_vm.items() if i not in ended)

        def launch(label):
            nonlocal slots, fleet
            want = args.executors - live_slots()
            more, errors = [], []
            if fleet:
                try:
                    more, errors = self.launch_fleet(run, version(EXEC_TEMPLATE), want, types, subnets,
                                                     args.allocation)
                except aws.AwsError as problem:
                    if problem.code != "UnauthorizedOperation":
                        raise
                    reason = problem.message
                    encoded = reason.rsplit("Encoded authorization failure message:", 1)[-1].strip()
                    try:
                        reason = self.client.sts_decode(encoded)
                    except aws.AwsError as undecoded:
                        reason += f" (not decoded: {undecoded})"
                    log(f"CreateFleet refused; falling back to RunInstances per subnet: {reason[:3000]}")
                    fleet = False
            if not fleet:
                fallback = [t for t in types if t.startswith("m7a.")] or types
                more, errors = self.launch_spot(run, {t: version(t) for t in TEMPLATES}, want, fallback)
            launched.extend(i for i, _ in more)
            per_vm.update(more)
            slots += sum(n for _, n in more)
            launches.append({"at": round(time.time() - started, 1), "instances": more, "errors": errors})
            log(f"spot {label}: {slots} of {args.executors} slots on {len(launched)} VMs "
                f"({', '.join(sorted({e[0] + ' ' + e[1][:40] for e in errors}))})")
            return more

        launches = []
        launch("launch")
        topup_until, last_topup = started + TOPUP_SECONDS, time.time()
        while not launched and time.time() < topup_until:
            time.sleep(TOPUP_INTERVAL)
            launch("retry")
            last_topup = time.time()
        if not launched:
            raise SystemExit(f"no spot capacity for {args.types} in {TOPUP_SECONDS // 60} minutes")
        seen_running, first_result = {}, None
        last_progress = None
        deadline = time.time() + 75 * 60
        while time.time() < deadline:
            time.sleep(15)
            for info in self.instances({"tag:plurx-fanout-run": [run]}):
                if info["state"] == "running":
                    seen_running.setdefault(info["id"], now_iso())
                if info["state"] == "terminated":
                    ended.setdefault(info["id"], now_iso())
            counts = work.progress()
            if counts != last_progress:
                log(f"batches {counts}; executors running {len(seen_running) - len(ended)}, ended {len(ended)}")
                last_progress = counts
            if first_result is None and counts["done"]:
                first_result = time.time()
            if wants_topup(live_slots(), args.executors, counts["pending"], slots, time.time() - last_topup):
                launch("top-up")
                last_topup = time.time()
            if counts["pending"] == 0 and counts["leased"] == 0 and len(ended) >= len(launched):
                break
        else:
            log("deadline passed: terminating what is left")
            for instance in set(launched) - set(ended):
                self.client.ec2("TerminateInstances", {"InstanceId.1": instance})
                ended[instance] = now_iso()
        queue_done = time.time()
        rows, results = work.batches(with_tests=True), work.results()
        outcomes, flaky, problems = queue.verdict(tests + serial, rows, results)
        infos = self.instances({"tag:plurx-fanout-run": [run]})
        costs = [self.instance_cost(info, ended.get(info["id"], now_iso()), volume_gb=60, iops=3000, mbps=250)
                 for info in infos]
        summaries = []
        for key in self.list_keys(f"logs/{run}/"):
            if key.endswith("/summary.json"):
                summaries.append(json.loads(self.client.s3_get(BUCKET, key)))
        requests = sum(sum(s.get("aws_requests", {}).values()) for s in summaries)
        dynamo = sum(s.get("aws_requests", {}).get("dynamodb", 0) for s in summaries) + self.client.counts.get("dynamodb", 0)
        s3 = sum(s.get("aws_requests", {}).get("s3", 0) for s in summaries) + self.client.counts.get("s3", 0)
        compute = sum(c["total"] for c in costs)
        report = {
            "run": run, "commit": args.commit, "executors_requested": args.executors,
            "slots_launched": slots, "vms_launched": len(launched), "launches": launches, "types": types,
            "batches": len(batches), "tests": len(tests) + len(serial), "threads": args.threads,
            "slot_cpus": args.slot_cpus, "slot_memory": args.slot_memory,
            "target_seconds": args.target_seconds, "batch_size": args.batch_size,
            "durations_from": args.durations_from, "requested": requested,
            "wall_seconds": {"launch_to_queue_done": round(queue_done - started, 1),
                             "launch_to_first_result": round(first_result - started, 1) if first_result else None},
            "outcomes": {s: sum(v == s for v in outcomes.values()) for s in ("PASS", "FAIL", "SKIP")},
            "failed": sorted(t for t, v in outcomes.items() if v == "FAIL")[:50], "flaky": flaky,
            "problems": problems[:20], "batch_states": work.progress(),
            "lost_batches": sum(r["state"] == "lost" for r in rows),
            "retried_batches": sum(r.get("attempts", 1) > 1 for r in rows),
            "executor_summaries": summaries, "instances": costs,
            "cost": {"compute_and_storage": round(compute, 4),
                     "dynamodb_requests": dynamo, "s3_requests": s3,
                     "requests": round(dynamo * DYNAMODB_REQUEST + s3 * S3_REQUEST, 4),
                     "total": round(compute + dynamo * DYNAMODB_REQUEST + s3 * S3_REQUEST, 4)},
            "aws_requests_by_executors": requests}
        self.save(f"run-{run}.json", report)
        log(f"{run}: {report['outcomes']} in {report['wall_seconds']['launch_to_queue_done']:.0f}s, "
            f"${report['cost']['total']:.3f}; problems {len(problems)}")
        return report

    # ---------------------------------------------------------------- cost

    def instance_cost(self, info, ended, volume_gb, iops, mbps):
        launch = datetime.fromisoformat(info["launch"].replace("Z", "+00:00"))
        end = datetime.fromisoformat(ended)
        seconds = max(60.0, (end - launch).total_seconds())
        hours = seconds / 3600
        if info["lifecycle"] == "spot":
            price = self.spot_price(info["type"], info["zone"], info["launch"])
        else:
            price = ON_DEMAND.get(info["type"])
        compute = (price or 0) * hours
        storage = hours / HOURS_PER_MONTH * (volume_gb * GP3_GB_MONTH + max(0, iops - 3000) * GP3_IOPS_MONTH
                                             + max(0, mbps - 125) * GP3_MBPS_MONTH)
        ipv4 = IPV4_HOUR * hours
        return {"id": info["id"], "type": info["type"], "lifecycle": info["lifecycle"], "zone": info["zone"],
                "launch": info["launch"], "ended": ended, "billed_seconds": round(seconds),
                "price_per_hour": price, "compute": round(compute, 5), "ebs": round(storage, 5),
                "ipv4": round(ipv4, 5), "total": round(compute + storage + ipv4, 5)}


# --------------------------------------------------------------------------
# VM scripts (cloud-init user data). Each VM powers itself off at the end, and at a hard deadline
# whatever happens (a transient systemd timer); the launch template makes power-off terminate, and
# the stack's guard ends any experiment VM older than 2 hours. Success is judged from the log the
# VM streams to S3: EC2's console output lags about 30 s and is empty once the VM has stopped.

BAKE_SCRIPT = """#!/bin/bash
set -euxo pipefail
exec > >(tee -a /var/log/fanout.log) 2>&1
(journalctl -f -n 0 -o short-monotonic >> /var/log/fanout.log) &
(while sleep 3; do curl -fsS -X PUT --upload-file /var/log/fanout.log "{log_url}" || true; done) &
systemd-run --on-active=55m --unit=fanout-deadline /usr/bin/systemctl poweroff
trap 'rc=$?; echo "FANOUT-BAKE-EXIT $rc" > /dev/console; [ "$rc" = 0 ] || sleep 240' EXIT
(journalctl -f -n 0 -o short-monotonic | grep --line-buffered -i -E "shut|power|oom|killed|no space" > /dev/console) &
export DEBIAN_FRONTEND=noninteractive
apt-get update -o Acquire::Retries=3
apt-get install -y -o Acquire::Retries=3 docker.io zstd python3
cat > /etc/docker/daemon.json <<JSON
{{"insecure-registries": ["{mirror}"], "log-driver": "local"}}
JSON
systemctl restart docker
df -h / | tee /dev/console
docker pull {mirror}/{image} | grep --line-buffered -v -E "Pulling fs layer|Waiting|Verifying" || exit 1
df -h / | tee /dev/console
docker run --name bake --network host {mirror}/{image} bash -euxc '
  command -v rustup
  rustup toolchain install 1.97.1 --profile minimal -c rustfmt,clippy
  rustup default 1.97.1
  curl -fsSL --retry 3 -o /tmp/nextest.tar.gz https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-{nextest_version}/cargo-nextest-{nextest_version}-x86_64-unknown-linux-gnu.tar.gz
  echo "{nextest_sha256}  /tmp/nextest.tar.gz" | sha256sum --check
  tar -xzf /tmp/nextest.tar.gz -C /usr/local/bin
  rm /tmp/nextest.tar.gz
  curl -fsSL --retry 3 -o /tmp/sccache.tar.gz https://github.com/mozilla/sccache/releases/download/v{sccache_version}/sccache-v{sccache_version}-x86_64-unknown-linux-musl.tar.gz
  echo "{sccache_sha256}  /tmp/sccache.tar.gz" | sha256sum --check
  tar -xzf /tmp/sccache.tar.gz -C /tmp
  install -m 0755 /tmp/sccache-v{sccache_version}-x86_64-unknown-linux-musl/sccache /usr/local/bin/sccache
  rm -rf /tmp/sccache.tar.gz /tmp/sccache-v{sccache_version}-x86_64-unknown-linux-musl
  sccache --version
  command -v zstd || (apt-get update && apt-get install -y --no-install-recommends zstd)
  zstd --version
  command -v dbus-run-session || (apt-get update && apt-get install -y --no-install-recommends dbus-daemon)
  pkg-config --exists openssl || (apt-get update && apt-get install -y --no-install-recommends libssl-dev)
  pkg-config --exists "gtk4 >= 4.0" dbus-1 || (apt-get update && apt-get install -y --no-install-recommends libgtk-4-dev libdbus-1-dev)
  pkg-config --modversion openssl gtk4 dbus-1
  ffmpeg -version | head -1
  ls -l /usr/local/lib/plurx/ffprobe
  rustc --version
  cargo-nextest nextest --version
  python3 --version'
docker commit bake {baked}
docker rm bake
docker images
df -h /
sync
echo FANOUT-BAKE-OK | tee /dev/console
poweroff
"""

# Where BUILD_SCRIPT compiles, and so the path the executor slots of its archives are mounted at.
BUILD_WORKSPACE = "/work/src"

PREAMBLE = """#!/bin/bash
set -uxo pipefail
rm -f /var/log/fanout.log
exec > >(tee -a /var/log/fanout.log) 2>&1
systemd-run --on-active={deadline}m --unit=fanout-deadline /usr/bin/systemctl poweroff
date -u +%FT%TZ
mkdir -p /work/src
cd /work
curl -fsS --retry 5 -o src.tar.gz "{source_url}"
# git archive stores directories as 0775 and root's tar would keep that; plurxd refuses
# group-writable ancestors of its control directories, as a umask-022 checkout would.
tar --no-same-permissions -xzf src.tar.gz -C src
rm src.tar.gz
cd /work/src
"""

BUILD_SCRIPT = PREAMBLE + """
jobs="{jobs}"
docker run --rm --network host -v /work/src:/work/src -w /work/src ${{jobs:+-e CARGO_BUILD_JOBS=$jobs}} \\
  -e RUST_MIN_STACK={rust_min_stack} -e CARGO_TERM_COLOR=never -e PYTHONUNBUFFERED=1 \\
  {baked} python3 -m validation.fanout.builder --commit {commit} --bucket {bucket} \\
  --pending-key source/{commit}.pending.json {cache_args}
echo "builder exit $?"
id="$(cloud-init query ds.meta_data.instance_id 2>/dev/null || hostname)"
python3 -m validation.fanout.put {bucket} "logs/build-$id.log" /var/log/fanout.log || true
poweroff
"""

EXECUTOR_SCRIPT = PREAMBLE + """
# Each slot's checkout is mounted where the archive was compiled ({workspace}): tests that read the
# source tree use paths compiled in through env!("CARGO_MANIFEST_DIR") and file!(), which
# --workspace-remap does not move.
# One executor slot per 4 vCPUs, on its own 4 CPUs with its own checkout. The VM runs nothing else,
# so a slot uses its whole share (CI's 3-CPU shard cap is a rule for shared hosts, not for these).
slots=$(( $(nproc) / 4 )); [ "$slots" -ge 1 ] || slots=1
slot_memory={slot_memory}
[ "$slot_memory" != auto ] || slot_memory="$(( $(awk '/^MemTotal:/ {{print $2}}' /proc/meminfo) * 9 / 10 / slots / 1024 ))m"
for s in $(seq 0 $((slots - 1))); do
  mkdir -p /work/slot$s && cp -a /work/src/. /work/slot$s/
  docker run -d --name exec$s --network host --memory $slot_memory --memory-swap $slot_memory --cpus {slot_cpus} \\
    --cpuset-cpus $((4 * s))-$((4 * s + 3)) --pids-limit 4096 \\
    -v /work/slot$s:{workspace} -w {workspace} -e PLURX_BOUND_FFPROBE=/usr/local/lib/plurx/ffprobe \\
    -e RUST_MIN_STACK={rust_min_stack} -e CARGO_TERM_COLOR=never -e PYTHONUNBUFFERED=1 \\
    {baked} python3 -m validation.fanout.executor --run {run} --bucket {bucket} --slot $s \\
    --archive-key {archive_key} --archive-sha256 {archive_sha256} --listing-key {listing_key} --threads {threads} --cpus {slot_cpus}
done
for s in $(seq 0 $((slots - 1))); do
  echo "slot $s exit $(docker wait exec$s)"
  docker logs exec$s > /var/log/fanout-slot$s.log 2>&1
done
id="$(cloud-init query ds.meta_data.instance_id 2>/dev/null || hostname)"
python3 -m validation.fanout.put {bucket} "logs/{run}/$id/host.log" /var/log/fanout.log || true
for s in $(seq 0 $((slots - 1))); do
  python3 -m validation.fanout.put {bucket} "logs/{run}/$id-s$s/container.log" /var/log/fanout-slot$s.log || true
done
poweroff
"""


def main(argv=None):
    parser = argparse.ArgumentParser(prog="python3 -m validation.fanout.driver")
    parser.add_argument("--results", default="target/fanout-results")
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("bake")
    p.add_argument("--instance", help="image an already stopped bake VM instead of launching one")
    p.add_argument("--log-key", help="with --instance: its streamed log in S3")
    p = sub.add_parser("source")
    p.add_argument("--commit", default="HEAD")
    p = sub.add_parser("build")
    p.add_argument("--commit", required=True)
    p.add_argument("--type", default="m7a.4xlarge")
    p.add_argument("--jobs", type=int, default=0, help="CARGO_BUILD_JOBS (default: every CPU)")
    p.add_argument("--cache", default=None, help="sccache directory name to use, e.g. main")
    p.add_argument("--cache-write", action="store_true", help="upload the updated cache (main builds only)")
    p = sub.add_parser("run")
    p.add_argument("--commit", required=True)
    p.add_argument("--executors", type=int, required=True)
    p.add_argument("--allocation", default="price-capacity-optimized",
                   choices=("price-capacity-optimized", "capacity-optimized", "lowest-price"),
                   help="EC2 Fleet spot allocation strategy")
    p.add_argument("--types", default=EXEC_TYPES,
                   help="spot types to try, in order; a VM runs one executor slot per 4 vCPUs")
    # Defaults use each slot's whole share of the VM (Paul, 2026-12-03: the CI shard cap does not carry over).
    p.add_argument("--threads", type=int, default=4, help="nextest test threads per slot (CI shard: 3)")
    p.add_argument("--slot-cpus", type=int, default=4, choices=(3, 4), help="CPUs per slot of 4 (CI shard: 3)")
    p.add_argument("--slot-memory", default="auto",
                   help="memory per slot, or auto: 90%% of the VM's memory shared by its slots (CI shard: 7g)")
    p.add_argument("--batch-size", type=int, default=100)
    p.add_argument("--target-seconds", type=float, default=None)
    p.add_argument("--durations-from", default=None, help="an earlier run id whose per-test times balance batches")
    p.add_argument("--source-commit", default=None,
                   help="executors' checkout, when only validation/fanout changed since the build's commit")
    args = parser.parse_args(argv)
    driver = Driver(args.results)
    try:
        getattr(driver, args.command)(args)
    finally:
        for cleanup in driver.cleanups:
            try:
                cleanup()
            except aws.AwsError as problem:
                log(f"cleanup failed: {problem}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
