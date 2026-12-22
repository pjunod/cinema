"""Build the Rust unit nextest archive once, on a large disposable on-demand VM, and publish it.

Runs inside the plurx CI container from the source checkout, with the builder VM's role:

    python3 -m validation.fanout.builder --commit C --bucket B --pending-key source/C.pending.json

The archive is the same as CI's `Rust units: build archive` job builds for the pending crates
(`cargo nextest archive --workspace --exclude plurx-cluster-check -E <their packages>`), with
Cargo free to use every CPU. It is published under its SHA-256 (`archive/<sha256>.tar.zst`),
with the nextest listing and a build record of phase times and the container's peak memory.
"""

from __future__ import annotations

import argparse
import json
import os
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

from validation import rust_units
from validation.fanout import aws
from validation.fanout.executor import sha256_file

STATE = Path("target/rust-units")


def log(message):
    print(f"[{time.strftime('%H:%M:%S')}] {message}", flush=True)


def cgroup_value(name):
    try:
        return Path("/sys/fs/cgroup", name).read_text().strip()
    except OSError:
        return None


class MemorySampler(threading.Thread):
    """Samples the container's anonymous memory every 2 s; memory.peak also counts page cache."""

    def __init__(self):
        super().__init__(daemon=True)
        self.stop, self.anon_peak = threading.Event(), 0

    def run(self):
        while not self.stop.wait(2):
            stat = cgroup_value("memory.stat") or ""
            for line in stat.splitlines():
                if line.startswith("anon "):
                    self.anon_peak = max(self.anon_peak, int(line.split()[1]))


def timed(record, name, command, **kwargs):
    log(f"{name}: {' '.join(command)[:300]}")
    started = time.monotonic()
    subprocess.run(command, check=True, **kwargs)
    record["phases"][name] = round(time.monotonic() - started, 1)
    log(f"{name}: {record['phases'][name]}s")


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--commit", required=True)
    parser.add_argument("--bucket", required=True)
    parser.add_argument("--table", default="plurx-fanout")
    parser.add_argument("--region", default="us-east-1")
    parser.add_argument("--pending-key", required=True)
    parser.add_argument("--cache-url", default=None, help="presigned GET of a .tar.zst sccache directory")
    parser.add_argument("--cache-key", default=None, help="where to put the updated sccache directory")
    args = parser.parse_args(argv)

    client = aws.Client(args.region, aws.CredentialSource())
    instance = aws.imds_get("instance-id") or socket.gethostname()
    record = {"commit": args.commit, "instance": instance,
              "type": aws.imds_get("instance-type"),
              "zone": aws.imds_get("placement/availability-zone"),
              "cpus": os.cpu_count(), "cargo_build_jobs": os.environ.get("CARGO_BUILD_JOBS", "default"),
              "container_start": time.time(), "phases": {}}
    STATE.mkdir(parents=True, exist_ok=True)
    pending = json.loads(client.s3_get(args.bucket, args.pending_key))
    (STATE / "pending.json").write_text(json.dumps(pending))
    crates = sorted(pending["crates"])
    rust_units.require(crates and all(rust_units.CRATE_NAME.fullmatch(c) for c in crates), "no crates to archive")
    package_filter = " | ".join(f"package(={c})" for c in crates)

    cache_dir = Path("/sccache")
    if args.cache_url:
        started = time.monotonic()
        cache_dir.mkdir(parents=True, exist_ok=True)
        restore = subprocess.run(f"curl -fsS --retry 3 '{args.cache_url}' | zstd -dc | tar -x -C {cache_dir}",
                                 shell=True)
        record["phases"]["cache_restore"] = round(time.monotonic() - started, 1)
        record["cache_restored"] = restore.returncode == 0
        log(f"cache restore: {'ok' if restore.returncode == 0 else 'none (cold)'} "
            f"in {record['phases']['cache_restore']}s")
        os.environ.update(RUSTC_WRAPPER="sccache", SCCACHE_DIR=str(cache_dir), SCCACHE_CACHE_SIZE="30G",
                          CARGO_INCREMENTAL="0")
        subprocess.run(["sccache", "--start-server"], check=True)

    sampler = MemorySampler()
    sampler.start()
    timed(record, "toolchain", ["rustc", "--version"])
    archive = STATE / "archive.tar.zst"
    timed(record, "archive", ["cargo", "nextest", "archive", "--locked", "--workspace", "--exclude",
                              "plurx-cluster-check", "-E", package_filter, "--zstd-level", "3",
                              "--archive-file", str(archive)])
    listing_path = STATE / "listing.json"
    with open(listing_path, "w") as output:
        timed(record, "list", ["cargo-nextest", "nextest", "list", "--archive-file", str(archive),
                               "--workspace-remap", ".", "--profile", "ci", "--run-ignored", "all",
                               "--message-format", "json"], stdout=output)
    sampler.stop.set()
    record["memory_peak_bytes"] = int(cgroup_value("memory.peak") or 0)
    record["memory_anon_peak_bytes"] = sampler.anon_peak

    if args.cache_url:
        stats = subprocess.run(["sccache", "--show-stats", "--stats-format", "json"], stdout=subprocess.PIPE, text=True)
        try:
            record["sccache_stats"] = json.loads(stats.stdout).get("stats")
        except ValueError:
            record["sccache_stats"] = stats.stdout[-2000:]
        subprocess.run(["sccache", "--stop-server"])
    started = time.monotonic()
    digest = sha256_file(archive)
    record.update(archive_sha256=digest, archive_bytes=archive.stat().st_size,
                  archive_key=f"archive/{digest}.tar.zst", listing_key=f"build/{args.commit}/listing.json")
    client.s3_put(args.bucket, record["archive_key"], str(archive), "application/zstd")
    client.s3_put(args.bucket, record["listing_key"], str(listing_path), "application/json")
    record["phases"]["publish"] = round(time.monotonic() - started, 1)
    if args.cache_key:
        started = time.monotonic()
        packed = STATE / "sccache.tar.zst"
        subprocess.run(f"tar -C {cache_dir} -cf - . | zstd -T0 -3 -q -o {packed}", shell=True, check=True)
        client.s3_put(args.bucket, args.cache_key, str(packed), "application/zstd")
        record["cache_bytes"] = packed.stat().st_size
        record["phases"]["cache_save"] = round(time.monotonic() - started, 1)
        log(f"cache saved: {record['cache_bytes'] / 2**20:.0f} MiB in {record['phases']['cache_save']}s")
    record["finished"] = time.time()
    record["aws_requests"] = dict(client.counts)
    client.s3_put(args.bucket, f"build/{args.commit}/build-{instance}.json",
                  json.dumps(record, indent=2).encode(), "application/json")
    log(f"published {record['archive_key']} ({record['archive_bytes'] / 2**20:.0f} MiB); "
        f"phases {record['phases']}; memory peak {record['memory_peak_bytes'] / 2**30:.1f} GiB "
        f"(anonymous {record['memory_anon_peak_bytes'] / 2**30:.1f} GiB)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
