#!/usr/bin/env python3
"""Manual test: publish Dolby Vision conversions from two real NFS clients.

Two Linux clients of one NFS server run the code that a plurxd worker runs, one
action at a time, as the ignored test `dv_disk::nfs_lab::nfs_client`. After
every action the films are read on the server itself, not through a client, and
the bytes of the original must be there. CI never runs this.

What it needs
  Machines    One Linux NFS server and two Linux clients, all of them yours and
              doing nothing else: the server's NFS service is restarted. Three
              small virtual machines will do. The server must offer v3 and v4.2.
  Privileges  `sudo -n` on all three: to mount, to stop and start the NFS
              service, and to give a file another owner. On the clients the
              films belong to the ordinary user that logs in; it must not be
              root. The export is written as that user, with the same uid on
              both clients.
  Programs    python3 on all three, ffprobe on the clients, and exportfs on
              the server.
  Disk        Below 100 MB on the export, and the test binary (some hundred MB)
              on each client.
  Time        About five hours for all six ways of mounting; the restarts take
              most of it, because an NFSv4 server waits after each. One way of
              mounting takes about 50 minutes, and its case library-removed
              alone about 7. These are estimates.

How to run it
  1. On Linux, for the clients' architecture:
       cargo test -p plurxd-media-core --lib --no-run
  2. Export one empty directory to both clients with rw, sync and insecure (one
     case goes through a small proxy without a privileged port), and create an
     empty file `.plurx-dv-nfs-lab` in it. Without that file nothing is done.
  3. Copy dv-nfs-lab.example.json out of the repository and fill it in.
  4. scripts/dv-nfs-lab.py run --lab LAB.json [--mount v3] [--only frozen]
     For the case one-tick, the server's file times must be coarser than a round
     trip. An ext4 filesystem with 128-byte inodes has whole seconds. Export it
     as a mount of its own, on the server:
       truncate -s 1G /var/tmp/dv-nfs-lab.ext4
       mkfs.ext4 -I 128 /var/tmp/dv-nfs-lab.ext4
       mkdir /srv/dv-nfs-lab
       mount -o loop /var/tmp/dv-nfs-lab.ext4 /srv/dv-nfs-lab
     and in /etc/exports, for each client:
       /srv/dv-nfs-lab CLIENT(rw,sync,insecure,no_subtree_check,mountpoint)
     `mountpoint` exports nothing if that mount is missing. Create the marker
     after mounting; `lost+found` may stay. mkfs warns about dates after 2038.
     The case library-removed is about films whose rows were deleted in the
     middle of a publication, and needs nothing special.
  5. If this script was killed: scripts/dv-nfs-lab.py cleanup --lab LAB.json
     Not while another run uses the same lab. It ends the processes of this
     test on the clients, frozen ones too, unmounts our export from the
     configured path, and with --films also deletes the films of old runs.
     It does nothing unless the server answers, has the marker, and exports
     only our directory; if its NFS is stopped, start that first.

The clients' mount directories must be empty and nothing may be mounted there.
The server may export nothing but our directory, or its NFS is not restarted.
It only deletes its own directory in the export. `--keep` leaves that there.

It exits with 0 only if every case passed on every kind of mount, with 1 if one
failed, and with 2 if any was skipped, not proven or not run.

`"simulate": true` runs all roles in one local folder with the simulated
refusal. That checks this script, and says nothing about NFS.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import random
import re
import shlex
import shutil
import signal
import socket
import struct
import subprocess
import sys
import threading
import time
import uuid

SCHEMA = "dv-nfs-lab-v1"
MARKER = ".plurx-dv-nfs-lab"
TEST = "dv_disk::nfs_lab::nfs_client"
MOUNTS = {
    f"{version}{suffix}": f"vers={number},{options}hard"
    for version, number in (("v3", "3"), ("v4.1", "4.1"), ("v4.2", "4.2"))
    for suffix, options in (("", ""), ("-long-cache", "actimeo=600,"))
}
EINVAL = 22
NEWER = b"a newer film that somebody put there"
NOT_COVERED = (
    "a node that runs on the server and uses its disk directly",
    "an export with `async` and a power cut of the server",
    "soft mounts",
)


class Skipped(Exception):
    """This lab cannot run the case."""


class NotProven(Exception):
    """The case ran, but what it is about never happened."""


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def read_lab(path):
    lab = json.loads(Path(path).read_text())
    require(set(lab) == {"schema", "simulate", "server", "clients", "binary"} and lab["schema"] == SCHEMA,
            f"lab fields must be exact ({SCHEMA})")
    require(isinstance(lab["simulate"], bool), "simulate must be true or false")
    server = lab["server"]
    require(set(server) == {"run", "address", "export", "restart"}, "server fields must be exact")
    require(len(lab["clients"]) == 2, "exactly two clients")
    for client in lab["clients"]:
        require(set(client) == {"run", "mount", "work"}, "client fields must be exact")
        for name in ("mount", "work"):
            require(safe_directory(client[name]), f"unsafe client directory {name}")
    require(safe_directory(server["export"]), "unsafe export")
    for host in [server, *lab["clients"]]:
        require(isinstance(host["run"], list) and host["run"]
                and all(isinstance(part, str) for part in host["run"]), "run must be a command prefix")
    require(lab["simulate"] or lab["clients"][0]["run"] != lab["clients"][1]["run"], "two different clients")
    return lab


def safe_directory(path):
    return isinstance(path, str) and os.path.isabs(path) and os.path.normpath(path) == path \
        and len(Path(path).parts) >= 3


class Host:
    def __init__(self, run):
        self.prefix = run

    def command(self, command, root=False):
        return [*self.prefix, f"sudo -n sh -c {shlex.quote(command)}" if root else command]

    def run(self, command, root=False, data=None, timeout=300):
        done = subprocess.run(self.command(command, root), input=data, capture_output=True, timeout=timeout)
        require(done.returncode == 0, f"{command}: {done.stderr.decode(errors='replace')[-2000:]}")
        return done.stdout.decode()


def mounts_at(target, table):
    """Source and type of every mount at a directory, from a mountinfo."""
    found = []
    for line in table.splitlines():
        before, _, after = line.partition(" - ")
        kind, source = after.split(" ")[:2]
        point, source = (re.sub(r"\\([0-7]{3})", lambda octal: chr(int(octal[1], 8)), text)
                         for text in (before.split(" ")[4], source))
        if point == target:
            found.append((source, kind))
    return found


def mounted(target):
    return mounts_at(target, Path("/proc/self/mountinfo").read_text())


def is_ours(there, sources):
    """Whether a directory has one mount, and that is our export."""
    return len(there) == 1 and there[0][0] in sources and there[0][1] in ("nfs", "nfs4")


def check_mount_directory(target):
    require(os.path.realpath(target) == target, f"{target} leads elsewhere, to {os.path.realpath(target)}")
    there = mounted(target)
    require(not there, f"{target} already has a mount: {there}")
    if os.path.lexists(target):
        require(os.path.isdir(target) and not os.path.islink(target), f"{target} is not a directory")
        require(not os.listdir(target), f"{target} is not empty")


def unmount(target, sources, force=False):
    there = mounted(target)
    if there:
        require(is_ours(there, sources), f"not unmounted, as this is not ours: {target} has {there}")
        # Behind a dead proxy or server only a lazy one returns.
        subprocess.run(["umount", *(["-f", "-l"] if force else []), target], check=True, timeout=120)


def our_processes(driver, script, proc="/proc"):
    """This test's clients and proxies, by their whole program paths."""
    found = []
    for entry in Path(proc).iterdir():
        if entry.name.isdigit():
            try:
                words = (entry / "cmdline").read_bytes().decode(errors="replace").split("\0")
            except OSError:
                continue
            if words[0] == driver or words[1:4] == ["-I", script, "proxy"]:
                found.append(int(entry.name))
    return found


def exports(text):
    """The options of each exported directory, from `exportfs -s`."""
    found = {}
    for line in text.splitlines():
        if line.strip():
            path, _, client = line.partition(" ")
            options = client.strip().rpartition("(")[2].rstrip(")").split(",")
            found.setdefault(path.replace("\\040", " "), []).append(set(options))
    return found


def check_exports(text, export):
    found = exports(text)
    require(set(found) == {export}, f"the server exports other things too, or not ours: {sorted(found)}")
    for options in found[export]:
        require({"rw", "sync", "insecure"} <= options, f"the export needs rw, sync and insecure: {sorted(options)}")


class Action:
    """One running test process on a client."""

    def __init__(self, client, order):
        self.client, self.order = client, order
        environment = f"PLURX_DV_LAB={shlex.quote(json.dumps(order))} TMPDIR={shlex.quote(client.work)}"
        self.process = subprocess.Popen(
            client.host.command(f"{environment} exec {shlex.quote(client.driver)} --exact {TEST} --ignored --nocapture 2>&1"),
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.output = []
        client.lab.running.append(self)

    def read(self):
        """The next answer, or None once the process has ended."""
        for line in self.process.stdout:
            self.output.append(line)
            if line.startswith("LAB "):
                return json.loads(line[4:])
        return None

    def go(self):
        self.process.stdin.write("\n")
        self.process.stdin.flush()

    def expect(self, name):
        answer = self.read()
        require(answer is not None and name in answer,
                f"{self.order}: no {name!r} but {answer}\n{''.join(self.output[-40:])}")
        return answer

    def resume(self, pid):
        self.client.host.run(f"kill -CONT {int(pid)}")

    def end(self):
        self.process.stdin.close()
        self.process.wait(timeout=60)
        self.process.stdout.close()
        self.client.lab.running.remove(self)


class Client:
    def __init__(self, lab, number, settings):
        self.lab, self.number = lab, number
        self.host = Host(settings["run"])
        self.mount, self.work = settings["mount"], settings["work"]
        self.driver = lab.settings["binary"] if lab.simulate else f"{self.work}/driver"
        self.script = str(Path(__file__).resolve()) if lab.simulate else f"{self.work}/dv-nfs-lab.py"
        server = lab.settings["server"]
        # The second is a mount through the proxy.
        self.sources = [f"{address}:{server['export']}" for address in (server["address"], "127.0.0.1")]

    def here(self, role, *arguments, root=False):
        """Run a part of this script there, whether it was copied or not."""
        command = f"python3 -I - {role} {shlex.join(map(str, arguments))}"
        return self.host.run(command, root=root, data=Path(__file__).read_bytes())

    def install(self):
        if self.lab.simulate:
            return
        self.here("check-client", self.mount, self.driver, self.script)
        self.host.run(f"mkdir -p {shlex.quote(self.work)} && command -v ffprobe python3 && test $(id -u) -ne 0")
        for path, target in ((__file__, self.script), (self.lab.settings["binary"], self.driver)):
            data = Path(path).read_bytes()
            self.host.run(f"cat > {shlex.quote(target)} && chmod 700 {shlex.quote(target)}", data=data, timeout=3600)

    def attach(self, options, port=None):
        if self.lab.simulate:
            return
        server = self.lab.settings["server"]
        address = server["address"]
        if port:
            # Only this mount goes through the proxy; v3 finds it by the port.
            options += f",port={port},proto=tcp,nosharecache"
            if "vers=3" in options:
                options += f",mountaddr={address},mountproto=tcp,nolock"
            address = "127.0.0.1"
        self.here("check-mount", self.mount)
        source, target = shlex.quote(f"{address}:{server['export']}"), shlex.quote(self.mount)
        self.host.run(f"mkdir -p {target} && mount -t nfs -o {shlex.quote(options)} {source} {target}", root=True)

    def detach(self, force=False):
        if not self.lab.simulate:
            self.here("unmount", *(["--force"] if force else []), self.mount, *self.sources, root=True)

    def path(self, folder):
        return folder if self.lab.simulate else self.mount + folder[len(self.lab.export):]

    def start(self, action, folder, **order):
        order.update({"do": action, "folder": self.path(folder), "simulate": self.lab.simulate})
        return Action(self, order)

    def do(self, action, folder, **order):
        running = self.start(action, folder, **order)
        answers = []
        while (answer := running.read()) is not None:
            answers.append(answer)
        running.end()
        require(answers, f"{action}: no answer\n{''.join(running.output[-40:])}")
        return answers[-1]

    def look(self, folder):
        """Fill this client's cache, which outlives the process."""
        self.do("look", folder)


class Films:
    """One conversion in a folder of its own, read on the server."""

    def __init__(self, lab, name, **create):
        self.lab, self.name = lab, name
        self.base = f"{lab.root}/{name}"
        self.folder = f"{self.base}/library"
        lab.clients[0].host.run(f"mkdir -p {shlex.quote(lab.clients[0].path(self.folder))}")
        lab.clients[0].do("create", self.folder, **create)
        files = self.files()
        self.original = files["movie.mkv"]["sha256"]
        self.replacement = next(facts["sha256"] for name, facts in files.items() if name.endswith("/replacement.mkv"))
        self.may_go, self.kept = False, set()

    def files(self):
        return self.lab.server_files(self.folder)

    def folders(self):
        """The folders in the library, which can be left without a file."""
        command = f"find {shlex.quote(self.folder)} -mindepth 1 -type d"
        return self.lab.server.run(command, root=not self.lab.simulate).split()

    def check(self, after):
        files = self.files()
        there = {facts["sha256"] for facts in files.values()}
        require(self.may_go or self.original in there,
                f"{self.name}: THE ORIGINAL IS GONE after {after}: {json.dumps(files, indent=1)}")
        require(self.kept <= there, f"{self.name}: A FILM IS GONE after {after}: {json.dumps(files, indent=1)}")
        return files

    def finish(self, client, after, may_roll_back=False):
        """What the later passes of a worker do, and what must be left."""
        for _ in range(4):
            result = client.do("take over", self.folder)["result"]
            files = self.check(f"{after}, next pass")
            if "published" in result or files.get("movie.mkv", {}).get("sha256") == self.original:
                client.do("clean", self.folder)
                files = self.check(f"{after}, cleanup")
            if not any("/" in name for name in files):
                break
        if may_roll_back and set(files) == {"movie.mkv"} and files["movie.mkv"]["sha256"] == self.original:
            return
        require(set(files) == {"movie.mkv", "movie.mkv.p7.orig"}, f"{self.name}: {after}: {result}: left {json.dumps(files, indent=1)}")
        require(files["movie.mkv"]["sha256"] == self.replacement, f"{self.name}: {after}: wrong film")
        require(files["movie.mkv.p7.orig"]["sha256"] == self.original, f"{self.name}: {after}: wrong original")


class Lab:
    def __init__(self, settings):
        self.settings, self.simulate = settings, settings["simulate"]
        self.server = Host(settings["server"]["run"])
        self.export = settings["server"]["export"]
        self.root = f"{self.export}/run-{uuid.uuid4().hex[:12]}"
        self.clients = [Client(self, number, client) for number, client in enumerate(settings["clients"])]
        self.script = str(Path(__file__).resolve()) if self.simulate else f"/var/tmp/dv-nfs-lab-{uuid.uuid4().hex}.py"
        self.options = ""
        self.running = []

    def server_files(self, folder):
        command = f"python3 -I {shlex.quote(self.script)} files {shlex.quote(folder)}"
        return json.loads(self.server.run(command, root=not self.simulate))

    def check_exports(self):
        if not self.simulate:
            check_exports(self.server.run("exportfs -s", root=True), self.export)

    def check_marker(self):
        self.server.run(f"test -f {shlex.quote(f'{self.export}/{MARKER}')}")

    def install(self):
        self.check_exports()
        self.check_marker()
        for client in self.clients:
            client.install()
        if not self.simulate:
            self.server.run(f"cat > {shlex.quote(self.script)}", data=Path(__file__).read_bytes())
            users = {client.host.run("id -u; id -g").split()[0] for client in self.clients}
            require(len(users) == 1, "the clients' users must have the same uid")
            self.owner = ":".join(self.clients[0].host.run("id -u; id -g").split())
            self.server.run(f"mkdir {shlex.quote(self.root)} && chown {self.owner} {shlex.quote(self.root)}", root=True)
        else:
            Path(self.root).mkdir()

    def remove(self, keep):
        for client in self.clients:
            client.detach()
        if not keep:
            self.server.run(f"rm -rf -- {shlex.quote(self.root)}", root=not self.simulate)
        if not self.simulate:
            self.server.run(f"rm -f -- {shlex.quote(self.script)}")

    def mount(self, options):
        self.options = options
        for client in self.clients:
            client.detach()
            client.attach(options)

    def after_failure(self):
        """A case that ended early can leave clients running, frozen ones too, and
        a mount through its proxy. End them, or they keep the mount busy, and
        mount again; by force, as the proxy no longer answers."""
        if not self.simulate:
            for client in self.clients:
                client.here("stop", client.driver, client.script)
        for action in self.running:
            action.process.kill()
            action.process.communicate(timeout=60)
        self.running.clear()
        for client in self.clients:
            client.detach(force=True)
        self.mount(self.options)

    def restart_server(self):
        self.check_exports()
        self.server.run(self.settings["server"]["restart"], root=True, timeout=600)


def refusal(lab, films):
    """What the filesystem answers, and what is chosen for it."""
    for client in lab.clients:
        answer = client.do("how", films("refusal").folder)
        print(f"    client {client.number}: {answer}")
        require(not answer["moved"] and answer["refusal"] == EINVAL, "the client did not refuse the exclusive rename with EINVAL")
        require(answer["moves"] == "ByLinks", "moves by links were not chosen")
        require(answer["nfs"] or lab.simulate, "this is not NFS")


def held(lab, film, text="film"):
    """A plain file in the folder, made on the server."""
    path = shlex.quote(film.folder + "/held")
    owner = "" if lab.simulate else f" && chown {lab.owner} {path}"
    lab.server.run(f"printf %s {shlex.quote(text)} > {path}{owner}", root=not lab.simulate)


def listings(lab, films):
    """A new listing after the other client's change, with the same inodes."""
    first, second = lab.clients
    film = films("listings")
    held(lab, film)
    for number in range(20):
        second.do("names", film.folder)
        path = shlex.quote(first.path(film.folder))
        first.host.run(f"ln {path}/held {path}/name-{number} && rm -f {path}/name-{number - 1}")
        truth = {name: facts["inode"] for name, facts in film.files().items() if "/" not in name}
        for client in (second, first):
            names = dict(map(tuple, client.do("names", film.folder)["names"]))
            seen = {name: names[name] for name in names if name in truth or name.startswith("name-")}
            require(seen == truth, f"client {client.number}, change {number}: {seen} is not {truth}")


def judge_ticks(rounds, seen):
    """How often a change was listed, and the next one, with the same time on
    the directory, was then listed too. Fails if a client missed that one,
    although it kept on listing: it has at least 0.2 s for that."""
    proven, listings = 0, dict(map(tuple, seen))
    for number, facts in enumerate(rounds):
        first, second = f"tick-{number}-a", f"tick-{number}-b"
        if facts["same_time"] and first in listings:
            require(second in listings or listings[first] < 5,
                    f"round {number}: {second} was never listed, but {first} {listings[first]} times")
            proven += second in listings
    return proven


def one_tick(lab, films):
    """Two changes that give the directory the same time, with a listing by the
    client in between: does its next one show the second? First without the
    client's own change before each listing, to see whether this server and this
    way of mounting need that; missing a change is no failure there."""
    client = lab.clients[1]

    def watch(name, rounds, renew):
        film = films(name)
        # It ends once it has the last name. The time is only for when that is
        # missed, so it can be far more than the rounds take.
        running = client.start("watch", film.folder, milliseconds=rounds * 1000 + 30_000, renew=renew,
                               last=f"tick-{rounds - 1}-b")
        running.expect("watching")
        command = f"python3 -I {shlex.quote(lab.script)} ticks {shlex.quote(film.folder)} {rounds}"
        made = json.loads(lab.server.run(command, root=not lab.simulate))
        answer = running.expect("seen")
        running.end()
        return made, answer

    made, answer = watch("one-tick-plain", 50, False)
    try:
        proven = judge_ticks(made["rounds"], answer["seen"])
        print(f"    without a change of its own the client missed nothing in {proven} such rounds")
    except AssertionError as missed:
        print(f"    without a change of its own the client is wrong here, as it may be: {missed}")
    rounds = 200
    made, answer = watch("one-tick", rounds, True)
    same = sum(facts["same_time"] for facts in made["rounds"])
    print(f"    the server's directory times differ by {made['granularity_ns'] / 1e6:.3f} ms or more; "
          f"{same} of {rounds} rounds within one; {answer['listings']} listings")
    proven = judge_ticks(made["rounds"], answer["seen"])
    if not proven:
        raise NotProven("the client never listed between two changes of the same time")
    print(f"    {proven} times listed between two changes of the same time")


def link_held(lab, films):
    """A link by the open file, while its name leads to another one by now."""
    if lab.simulate and sys.platform != "linux":
        raise Skipped("needs Linux")
    first, second = lab.clients
    film = films("link-held")
    held(lab, film)
    path = shlex.quote(first.path(film.folder))
    running = second.start("link held", film.folder)
    inode = running.expect("inode")["inode"]
    first.host.run(f"mv {path}/held {path}/moved && printf other > {path}/held")
    running.go()
    require(running.expect("linked")["linked"] == {"Ok": True}, "not linked")
    running.end()
    require(film.files()["linked"]["inode"] == inode, "THE WRONG FILE WAS LINKED")


def link_counts(lab, films):
    """The count of links while the other client changes it, by one open file."""
    first, second = lab.clients
    film = films("link-counts")
    held(lab, film)
    path = shlex.quote(first.path(film.folder))
    running = second.start("count", film.folder, times=60)
    for number in range(60):
        count = running.expect("links")
        truth = film.files()["held"]
        require((count["inode"], count["links"]) == (truth["inode"], truth["links"]),
                f"change {number}: {count}, but on the server {truth}")
        change = f"rm {path}/link-{number - 1}" if number % 3 == 2 else f"ln {path}/held {path}/link-{number}"
        first.host.run(change)
        running.go()
    running.expect("done")
    running.end()


def records(lab, films):
    """A record is seen at once, and is gone at once."""
    first, second = lab.clients
    film = films("records")
    reader = second.start("records", film.folder)
    require(reader.expect("records")["records"] == 0, "a record too early")
    for _ in range(10):
        writer = first.start("record", film.folder)
        writer.expect("written")
        reader.go()
        require(reader.expect("records")["records"] == 1, "a new record was not seen")
        writer.go()
        writer.expect("cleared")
        writer.end()
        reader.go()
        require(reader.expect("records")["records"] == 0, "a cleared record was still seen")
    reader.end()


def every_step(run):
    for step in range(200):
        if not run(step):
            require(step >= 15, f"only {step} steps")
            print(f"    {step} steps")
            return
    raise AssertionError("no end of steps")


def killed(lab, films):
    """The first client dies after every step; the second goes on, having seen
    all names before."""
    first, second = lab.clients

    def run(step):
        film = films(f"killed-{step}")
        second.look(film.folder)
        answer = first.do("publish", film.folder, step=step, interrupt="kill")
        film.check(f"a kill at step {step}")
        film.finish(second, f"a kill at step {step}")
        return "at_step" in answer

    every_step(run)


def interrupted(film, client, step, meanwhile, action="publish", lost=False, may_end=False):
    """Freeze an action at a step, and let it go on afterwards."""
    running = client.start(action, film.folder, step=step, interrupt="stop", lost=lost)
    answer = running.read()
    reached = answer is not None and "at_step" in answer
    if reached:
        film.check(f"{action} frozen at step {step}")
        try:
            meanwhile()
        finally:
            running.resume(answer["pid"])
        while (more := running.read()) is not None:
            answer = more
    running.end()
    film.check(f"{action} went on from step {step}")
    require(reached or may_end, f"{action} never came to step {step}: {answer}")
    return reached, answer


def frozen(lab, films):
    """The first client stands still at every step, also between its link and
    its park, until the second has published."""
    first, second = lab.clients
    for lost in (False, True):
        def run(step):
            film = films(f"frozen-{'lost' if lost else 'unaware'}-{step}")
            second.look(film.folder)

            def meanwhile():
                second.do("take over", film.folder)
                film.check(f"a takeover at step {step}")

            reached, _ = interrupted(film, first, step, meanwhile, lost=lost, may_end=True)
            require(not lost or "movie.mkv" in film.files(), f"step {step}: no film at the path")
            # Unaware of its loss, a node may begin a rollback, as on any disk.
            film.finish(second, f"a freeze at step {step}", may_roll_back=not lost)
            return reached

        every_step(run)


def parked_over(lab, films):
    """The second client has seen every name. Then the first parks the film and
    links the new one at its name, without a new time on the library, and dies.
    The old film lives on under its parked name, and the second client goes on.
    In `killed` and `frozen` this can happen as well, but nothing there shows
    that the time stayed the same."""
    first, second = lab.clients
    times = f"python3 -I {shlex.quote(lab.script)} times"
    proven = 0
    for number in range(40):
        film = films(f"parked-over-{number}")
        # From just before the film is parked, to just after the link.
        running = first.start("publish", film.folder, step=2, interrupt="stop", then_kill=4)
        stopped = running.expect("at_step")
        folder = shlex.quote(film.folder)
        # The library gets its time once the second client's process runs and has
        # looked, so that the move has nearly all of that second. A client drops
        # what it knew under an older time, so it looks again: that is quick.
        looking = second.start("look", film.folder, hold=True, again=True)
        looking.expect("held")
        before = lab.server.run(f"{times} --new-second {folder}", root=not lab.simulate)
        looking.go()
        looking.expect("seen")
        running.resume(stopped["pid"])
        running.expect("killed_after")
        require(running.read() is None, "the first client was not killed")
        running.end()
        looking.end()
        after = lab.server.run(f"{times} {folder}", root=not lab.simulate)
        files = film.check("a film was linked over a parked one")
        require(files["movie.mkv"]["sha256"] == film.replacement, "the new film is not at the path")
        proven += before == after
        film.finish(second, "a film was linked over a parked one")
        if proven >= 3:
            print(f"    {proven} of {number + 1} times without a new time on the library")
            return
    raise NotProven(f"only {proven} times without a new time on the library")


def cleanup(lab, films):
    """Both clients clean up at once, with and without the kept original."""
    first, second = lab.clients
    for removed in (False, True):
        for step in range(3):
            film = films(f"cleanup-{'removed' if removed else 'kept'}-{step}")
            first.do("publish", film.folder)
            second.look(film.folder)

            def meanwhile():
                if removed:
                    remove_name(lab, film, "movie.mkv.p7.orig")
                second.do("clean", film.folder)

            interrupted(film, first, step, meanwhile, action="clean")
            if not removed:
                film.finish(second, "two cleanups")


def remove_name(lab, film, name, cleaning=True):
    """Somebody else deletes a film from the library, on the server. If that
    leaves it one hidden name, a stopped cleaner that was about to delete that
    one still may: then its user has deleted the film. More stay."""
    sha256 = film.files()[name]["sha256"]
    lab.server.run(f"rm {shlex.quote(film.folder + '/' + name)}", root=not lab.simulate)
    left = sum(facts["sha256"] == sha256 for facts in film.files().values())
    if left > cleaning:
        film.kept.add(sha256)
    elif sha256 == film.original:
        film.may_go = True
    print(f"    {film.name}: {left} hidden names left of {name}")


def library_name_removed(lab, films):
    """Somebody deletes a film from the library after a cleaner has looked for
    it there, and before it deletes a hidden name. That one name may go; every
    other stays, and nothing comes back."""
    first, second = lab.clients
    missed = []
    for name in ("movie.mkv", "movie.mkv.p7.orig"):
        proven = 0
        # The server lists the hidden names in any order, so a step can stop at
        # the other film's.
        for number in range(12):
            if number >= 3 and proven:
                break
            film = films(f"library-{'original' if name.endswith('orig') else 'film'}-{number}")
            first.do("publish", film.folder)
            second.look(film.folder)
            sha256, before = film.files()[name]["sha256"], {}

            def meanwhile():
                remove_name(lab, film, name)
                before.update(film.files())

            interrupted(film, first, number % 3, meanwhile, action="clean")
            proven += freed_own_name(before, film.files(), sha256)
            for client in (second, first):
                client.do("clean", film.folder)
                files = film.check(f"a cleanup after the removal of {name}")
                require(name not in files, f"{name} came back")
        print(f"    {name}: {proven} times stopped at its own hidden name")
        if not proven:
            missed.append(name)
    if missed:
        raise NotProven(f"no cleaner was stopped at a hidden name of {', '.join(missed)}")


def freed_own_name(before, after, sha256):
    """Whether the stopped cleaner deleted a hidden name of the film that was
    removed. It looks for the film before each name, so that can only be the
    one that it had stopped at."""
    names = [name for name, facts in before.items() if facts["sha256"] == sha256 and name not in after]
    require(len(names) <= 1, f"more was deleted than the one name: {names}")
    return len(names) == 1


def deleted(lab, films):
    """The user deletes a published film before the cleanup: it stays deleted."""
    first, second = lab.clients
    for names in (["movie.mkv"], ["movie.mkv", "movie.mkv.p7.orig"]):
        film = films(f"deleted-{len(names)}")
        first.do("publish", film.folder)
        second.look(film.folder)
        for name in names:
            remove_name(lab, film, name, cleaning=False)
        for client in (second, first, second):
            client.do("clean", film.folder)
            files = film.check("a cleanup after the user deleted the film")
            require(not set(names) & set(files), f"{film.name}: came back: {sorted(files)}")


def lost_replies(lab, films):
    """The server makes a link or a rename, but its reply never arrives, and the
    client sends it again over a new connection."""
    if lab.simulate:
        raise Skipped("needs NFS")
    first, second = lab.clients
    server = lab.settings["server"]["address"]
    # A publication makes at least this many; the last round loses none.
    for operation, least in (("LINK", 3), ("RENAME", 6)):
        for number in range(1, 60):
            film = films(f"lost-{operation.lower()}-{number}")
            port = 20490 + number
            first.detach()
            proxy = subprocess.Popen(
                first.host.command(f"exec python3 -I {shlex.quote(first.script)} proxy {shlex.quote(server)} {port} {operation} {number}"),
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            try:
                require(proxy.stdout.readline().strip() == "ready", "the proxy did not start")
                first.attach(lab.options, port=port)
                answer = first.do("publish", film.folder)
                film.check(f"a lost reply to {operation} {number}")
                first.detach()
            finally:
                proxy.stdin.close()
                said = proxy.stdout.read().split()
                proxy.wait(timeout=60)
                # Still there after a failure, and nobody answers it any more.
                first.detach(force=True)
                first.attach(lab.options)
            print(f"    {operation} {number}: {said} {answer}")
            film.finish(second, f"a lost reply to {operation} {number}", may_roll_back=True)
            if "lost" not in said:
                require(number > least, f"only {number - 1} replies to {operation} were lost")
                break
        else:
            raise AssertionError(f"no end of {operation}")


def silly_renames(lab, films):
    """A player on the same client keeps every name open, so the client only
    hides what is deleted, as `.nfs` names, until the player ends."""
    first, second = lab.clients
    for holder in lab.clients:
        film = films(f"silly-{holder.number}")
        first.do("publish", film.folder)
        player = holder.start("look", film.folder, hold=True)
        player.expect("held")
        holder.do("clean", film.folder)
        files = film.check("a cleanup of open films")
        print(f"    hidden names: {[name for name in files if '.nfs' in name]}")
        player.go()
        player.expect("seen")
        player.end()
        film.finish(second, "the player's end")


def newer_film(lab, film, owner):
    path = shlex.quote(film.folder + "/movie.mkv")
    # A new file at the name, as a download manager makes it.
    command = f"rm -f {path} && printf %s {shlex.quote(NEWER.decode())} > {path} && chmod 644 {path}"
    lab.server.run(command + ("" if lab.simulate else f" && chown {owner} {path}"), root=not lab.simulate)


def other_owner(lab, films):
    """A film that this user may not link: not started, and if it turns up in
    the middle of a move, nothing is published over it."""
    if lab.simulate:
        raise Skipped("needs two users")
    first, second = lab.clients
    film = films("other-owner")
    path = shlex.quote(film.folder + "/movie.mkv")
    lab.server.run(f"chown 0:0 {path} && chmod 644 {path}", root=True)
    answer = second.do("how", film.folder)
    require(answer["moves"] == "Refused", f"moves by links were chosen for another user's film: {answer}")
    film.check("asking for a film of another user")

    film = films("other-owner-newer")
    digest = hashlib.sha256(NEWER).hexdigest()
    # Between the last look at the old name and its rename.
    _, answer = interrupted(film, first, 2, lambda: newer_film(lab, film, "0:0"))
    print(f"    {answer}")
    for client in (second, first):
        answer = client.do("take over", film.folder)
        files = film.check("a pass with a newer film that cannot be put back")
        require("error" in answer["result"], f"not held: {answer}")
        require("movie.mkv" not in files or files["movie.mkv"]["sha256"] == digest, "something was published over it")
        require(any(facts["sha256"] == digest for facts in files.values()), "THE NEWER FILM IS GONE")
    lab.server.run(f"chown -R {lab.owner} {shlex.quote(film.folder)}", root=True)
    second.do("take over", film.folder)
    files = film.check("giving the newer film to this user")
    require(files["movie.mkv"]["sha256"] == digest, "the newer film was not put back")


def restarts(lab, films):
    """The server restarts while the first client is in the middle of a move."""
    if lab.simulate:
        raise Skipped("needs a server")
    first, second = lab.clients
    for step in range(6):
        film = films(f"restart-{step}")
        second.look(film.folder)
        _, answer = interrupted(film, first, step, lab.restart_server)
        print(f"    step {step}: {answer}")
        film.finish(second, f"a restart at step {step}")


def film_at_path(files):
    return files.get("movie.mkv", {}).get("sha256")


def found_after_stop(film, files):
    """What the server has of a stopped publication, as far as it decides what
    happens once the film's rows are gone."""
    plain = [facts["inode"] for name, facts in files.items() if not Path(name).name.startswith(".plurx-")]
    has_record = any(Path(name).name.startswith(".plurx-move.") for name in files)
    found = set()
    if film_at_path(files) is None:
        found.add("away")
    elif film_at_path(files) == film.replacement:
        found.add("converted")
    if has_record:
        found.add("half moved" if len(set(plain)) < len(plain) else "recorded")
    return found


def settle(film, client, after, passes=3):
    """The passes for the record of a deleted film. It ends with the first
    that settles it: nobody looks at the folder any more after that."""
    for _ in range(passes):
        answer = client.do("settle", film.folder)
        files = film.check(f"{after}, settled")
        # A film that is in the way stays there, so another pass says the same.
        if answer["settled"] or "a film is at its path already" in answer["why"]:
            break
    return answer, files


def check_settled(film, before, answer, files, after, unaware=False):
    """The film that was at the path, or the original if there was none. A node
    that does not know yet that it lost its lease may still end its publication
    or roll it back: then either film is there, and with the converted one the
    original is in plain sight beside it or where it is reported."""
    said = f"{film.name}: {after}: {answer}: left {json.dumps(files, indent=1)}"
    expected = film_at_path(before) or film.original
    if unaware and film_at_path(files) in (film.original, film.replacement):
        expected = film_at_path(files)
    require(film_at_path(files) == expected, f"WRONG FILM AT THE PATH: {said}")
    if not answer["settled"]:
        require(expected != film.original, f"not settled: {said}")
        require("a film is at its path already" in answer["why"], f"another reason: {said}")
        hidden = [facts["sha256"] for name, facts in files.items() if "/source.p7." in name]
        require(film.original in hidden, f"the original is not where it was reported: {said}")
        return
    names = {"movie.mkv"} | ({"movie.mkv.p7.orig"} if expected != film.original else set())
    require(set(files) == names, f"something is left: {said}")
    require(not film.folders(), f"a folder is left: {said}: {film.folders()}")
    if expected != film.original:
        require(files["movie.mkv.p7.orig"]["sha256"] == film.original, f"wrong original: {said}")


def library_removed(lab, films):
    """The library is removed while the first client publishes, so only a record
    of the lost conversion is left. The second client, whose cache is from
    before, settles that: the film goes back to its path.

    Only the files are real. The driver calls `settle_lost_conversion` itself:
    no library, database, trigger, lease or rest takes part."""
    first, second = lab.clients
    seen, steps, moving = {}, [], []

    def killed_at(step, keep, name="removed"):
        film = films(f"{name}-{'kept' if keep else 'discarded'}-{step}", keep=keep)
        second.look(film.folder)
        answer = first.do("publish", film.folder, step=step, interrupt="kill")
        return film, film.check(f"a kill at step {step}"), "at_step" in answer

    def run(step, keep=True):
        film, before, reached = killed_at(step, keep)
        found = found_after_stop(film, before)
        answer, files = settle(film, second, f"a kill at step {step}")
        check_settled(film, before, answer, files, f"a kill at step {step}")
        for what in found | ({"settled"} if answer["settled"] else {"reported"}):
            seen[what, keep] = seen.get((what, keep), 0) + 1
        if keep and found & {"away", "recorded", "half moved"}:
            steps.append(step)
            if found & {"away", "half moved"}:
                moving.append(step)
        return reached

    every_step(run)
    # Asked to delete it, a worker keeps it all the same where it moves by
    # links. So this only repeats the steps where a film is under way.
    for step in moving:
        run(step, keep=False)
    for keep, setting in ((True, "kept"), (False, "discarded")):
        counts = [f"{what} {count}" for (what, kept), count in sorted(seen.items()) if kept == keep]
        print(f"    original {setting}: {', '.join(counts)}")
    missed = never_stopped_so(seen)
    if missed:
        raise NotProven(f"no publication was stopped so: {'; '.join(missed)}")

    removed_and_thawed(lab, films, steps)
    removed_and_replaced(lab, killed_at, steps)
    removed_and_deleted(lab, films)


def never_stopped_so(seen):
    """What no stop has shown. `away`: no film at the path. `recorded`: a move
    of which nothing was done, which is called off. `half moved`: a film with
    its old name and its new one."""
    wanted = [(what, True) for what in ("away", "recorded", "half moved", "converted", "settled", "reported")]
    wanted += [(what, False) for what in ("away", "half moved")]
    return [f"{what}, original {'kept' if keep else 'discarded'}" for what, keep in wanted if not seen.get((what, keep))]


def removed_and_thawed(lab, films, steps):
    """The first client goes on after its film was settled, or while it is: the
    second one then stands still at one of its own steps. The first knows that
    it has lost its lease, or does not know it yet."""
    first, second = lab.clients
    overlaps = {True: 0, False: 0}
    for number, step in enumerate(steps):
        # Every step both ways, and each way by turns with one and both at work.
        for lost in (True, False):
            overlap = lost == bool(number % 2)
            after = f"a freeze at step {step}, {'lost' if lost else 'unaware'}, {'both' if overlap else 'one'} at work"
            film = films(f"thawed-{step}-{lost}-{overlap}")
            second.look(film.folder)
            running = first.start("publish", film.folder, step=step, interrupt="stop", lost=lost)
            pid = running.expect("at_step")["pid"]
            before = film.check(after)

            def go_on():
                running.resume(pid)
                while running.read() is not None:
                    pass
                running.end()
                film.check(f"{after}, went on")

            if overlap:
                reached, answer = interrupted(film, second, number % 3, go_on, action="settle", may_end=True)
                overlaps[lost] += reached
                if not reached:
                    go_on()
                files = film.files()
                if not answer["settled"]:
                    answer, files = settle(film, second, after)
            else:
                answer, files = settle(film, second, after)
                go_on()
                if answer["settled"]:
                    require(film.files() == files, f"{film.name}: {after}: changed after it was settled")
                answer, files = (answer, files) if answer["settled"] else settle(film, second, after)
            check_settled(film, before, answer, files, after, unaware=overlap and not lost)
    print(f"    both at work: {overlaps[False]} times unaware, {overlaps[True]} times without its lease")
    if not all(overlaps.values()):
        raise NotProven("the two clients were never at work at once")


def removed_and_replaced(lab, killed_at, steps):
    """The second client has seen that the path is empty. Then the first one's
    user puts another film there. It is never replaced, and once it is deleted,
    or moved to another folder, the old one goes back. What the second client
    still remembers of the newer film must not decide that."""
    first, second = lab.clients
    digest, proven = hashlib.sha256(NEWER).hexdigest(), 0
    for step in steps:
        film, before, _ = killed_at(step, False, "replaced")
        if film_at_path(before) is not None:
            continue
        second.look(film.folder)
        path = shlex.quote(first.path(film.folder) + "/movie.mkv")
        first.host.run(f"printf %s {shlex.quote(NEWER.decode())} > {path}")
        after = f"another film at the path after a kill at step {step}"
        answer, files = settle(film, second, after)
        require(film_at_path(files) == digest, f"{film.name}: THE NEWER FILM WAS REPLACED: {answer}")
        require(not answer["settled"] and "a film is at its path already" in answer["why"], f"not reported: {answer}")
        aside = shlex.quote(first.path(film.folder) + "-newer.mkv")
        first.host.run(f"mv {path} {aside}" if proven % 2 else f"rm {path}")
        # Alone, as the next passes could hide a wrong answer.
        answer, files = settle(film, second, f"{after}, and gone", passes=1)
        require("another film appeared" not in (answer["why"] or ""), f"{film.name}: A CACHE DECIDED: {answer}")
        if not answer["settled"]:
            answer, files = settle(film, second, f"{after}, and gone")
        if proven % 2:
            left = first.host.run(f"cat {aside} && rm {aside}")
            require(left == NEWER.decode(), f"{film.name}: THE MOVED FILM CHANGED: {left!r}")
        check_settled(film, before, answer, files, after)
        proven += 1
    print(f"    {proven} times another film at the path")
    if proven < 2:
        raise NotProven("no newer film was both deleted and moved away")


def removed_and_deleted(lab, films):
    """The user has deleted the film, before its move or after it. It stays
    deleted. Hidden names of a film that had been moved are kept, as after a
    commit, and nothing else."""
    first, second = lab.clients
    both = ["movie.mkv", "movie.mkv.p7.orig"]
    for publishes, names in ((False, both[:1]), (True, both[:1]), (True, both)):
        film = films(f"user-deleted-{publishes}-{len(names)}")
        if publishes:
            first.do("publish", film.folder)
        second.look(film.folder)
        gone = {film.files()[name]["sha256"] for name in names}
        for name in names:
            remove_name(lab, film, name, cleaning=False)
        answer, files = settle(film, second, "the user deleted the film")
        said = f"{film.name}: {answer}: left {json.dumps(files, indent=1)}"
        require(answer["settled"], f"not settled: {said}")
        require(not set(names) & set(files), f"A DELETED FILM CAME BACK: {said}")
        require(all(name in files for name in both if publishes and name not in names), f"A FILM IS GONE: {said}")
        kept = [facts["sha256"] for name, facts in files.items() if Path(name).name.startswith(".plurx-settled-")]
        require(set(kept) <= gone, f"hidden names of another film are left: {said}")
        others = {name for name in files if "/" in name and not Path(name).name.startswith(".plurx-settled-")}
        require(all(name.endswith("/.plurx-dv-owner.json") for name in others) and bool(others) == bool(kept),
                f"something is left: {said}")
        require(kept or not film.folders(), f"a folder is left: {said}")


CASES = {
    "refusal": refusal, "listings": listings, "one-tick": one_tick, "link-held": link_held,
    "link-counts": link_counts, "records": records, "killed": killed, "frozen": frozen, "parked-over": parked_over,
    "cleanup": cleanup, "library-name-removed": library_name_removed, "deleted": deleted,
    "lost-replies": lost_replies, "silly-renames": silly_renames, "other-owner": other_owner,
    "library-removed": library_removed, "restarts": restarts,
}


def run_case(lab, mount, name):
    try:
        CASES[name](lab, lambda film, **create: Films(lab, f"{mount}-{film}", **create))
        return "passed", ""
    except Skipped as why:
        return "skipped", str(why)
    except NotProven as why:
        return "not proven", str(why)
    except Exception as error:
        return "failed", str(error) if isinstance(error, AssertionError) and str(error) else repr(error)


def summary(results, simulate=False):
    """What to print about every case on every kind of mount, and the exit code."""
    outcomes = {(mount, name): results.get((mount, name), "not run") for mount in MOUNTS for name in CASES}
    lines = ["", "SIMULATED: nothing below is about NFS." if simulate else "Summary"]
    for outcome in ("passed", "failed", "skipped", "not proven", "not run"):
        cases = [f"{mount} {name}" for (mount, name), said in outcomes.items() if said == outcome]
        lines.append(f"  {outcome}: {len(cases)}" + (f": {', '.join(cases)}" if cases and outcome != "passed" else ""))
    lines += ["  never covered by this test:", *(f"    - {case}" for case in NOT_COVERED)]
    said = set(outcomes.values())
    code = 1 if "failed" in said else 0 if said == {"passed"} and not simulate else 2
    lines.append({0: "PASSED", 1: "FAILED", 2: "INCOMPLETE: not every required case passed"}[code])
    return code, "\n".join(lines)


def run_mount(lab, mount, names, results):
    """Every case on one way of mounting. If that cannot be mounted, or not
    again after a case that ended early, what is left of its cases has failed."""
    try:
        lab.mount(MOUNTS[mount])
    except Exception as error:
        print(f"{mount}\n    failed to mount: {error}", flush=True)
        results.update({(mount, name): "failed" for name in names})
        return
    names = list(names)
    for number, name in enumerate(names):
        print(f"{mount} {name}", flush=True)
        started = time.monotonic()
        outcome, why = run_case(lab, mount, name)
        results[mount, name] = outcome
        print(f"    {outcome} in {time.monotonic() - started:.0f} s{why and ': ' + why}", flush=True)
        if outcome in ("failed", "not proven"):
            try:
                lab.after_failure()
            except Exception as error:
                print(f"    the rest of {mount} failed, as it cannot be mounted again: {error}", flush=True)
                results.update({(mount, name): "failed" for name in names[number + 1:]})
                return


def run_lab(arguments):
    lab = Lab(read_lab(arguments.lab))
    mounts = arguments.mount or (["v4.2"] if lab.simulate else list(MOUNTS))
    results = {}
    lab.install()
    try:
        for mount in mounts:
            run_mount(lab, mount, arguments.only or CASES, results)
    finally:
        keep = arguments.keep or "failed" in results.values()
        try:
            lab.remove(keep)
            removed = True
        except Exception as error:
            removed = False
            print(f"NOT REMOVED, use cleanup: {error}", flush=True)
        # Also if the run was interrupted.
        code, text = summary(results, lab.simulate)
        print(text)
        if keep:
            print(f"The films stay in {lab.root} on the server.")
    return code if removed else 1


def clean_up(arguments):
    """After this script was killed. Whatever is not clearly ours is left."""
    lab = Lab(read_lab(arguments.lab))
    require(not lab.simulate, "a simulated lab leaves only local files")
    # Only the server can tell that these are not somebody's real mounts.
    try:
        lab.server.run("true")
    except (AssertionError, subprocess.SubprocessError, OSError) as error:
        print(f"Nothing was done: the server cannot be reached: {error}")
        return 1
    try:
        lab.check_marker()
        lab.check_exports()
    except (AssertionError, subprocess.SubprocessError, OSError) as error:
        print(f"Nothing was done: this may not be a lab: {error}")
        return 1
    failed = False
    for client in lab.clients:
        try:
            # First the processes: a frozen one keeps the mount busy.
            print(f"client {client.number}: {client.here('stop', client.driver, client.script).strip()}")
            client.here("unmount", "--force", client.mount, *client.sources, root=True)
            client.host.run(f"rm -f -- {shlex.quote(client.driver)} {shlex.quote(client.script)}")
        except (AssertionError, subprocess.SubprocessError, OSError) as error:
            failed = True
            print(f"client {client.number}: FAILED: {error}")
    command = f"python3 -I - tidy-server {shlex.quote(lab.export)}" + (" --films" if arguments.films else "")
    print(lab.server.run(command, root=True, data=Path(__file__).read_bytes()).strip())
    return int(failed)


def stop_processes(driver, script):
    found = our_processes(driver, script)
    for process in found:
        os.kill(process, signal.SIGKILL)
    print(f"ended {len(found)} processes")


def old_runs(export):
    return sorted(str(path) for path in Path(export).iterdir()
                  if re.fullmatch(r"run-[0-9a-f]{12}", path.name) and path.is_dir() and not path.is_symlink())


def tidy_server(export, films, copies="/var/tmp"):
    for path in Path(copies).iterdir():
        if re.fullmatch(r"dv-nfs-lab-[0-9a-f]{32}\.py", path.name):
            path.unlink()
    for run in old_runs(export):
        if films:
            shutil.rmtree(run)
        print(f"{'deleted' if films else 'left, for --films'}: {run}")
    print("the server is clean")


def make_ticks(folder, rounds):
    """Give one file one name after another, two at a time and close together."""
    def changed():
        facts = os.stat(folder)
        return facts.st_mtime_ns, facts.st_ctime_ns

    name, times = os.path.join(folder, "tick-start"), set()
    open(name, "x").close()
    until = time.monotonic() + 2.5  # some filesystems only have whole seconds
    while time.monotonic() < until:
        os.utime(folder)
        times.add(os.stat(folder).st_ctime_ns)
    ordered = sorted(times)
    granularity = min((after - before for before, after in zip(ordered, ordered[1:])), default=0)
    made = []
    for number in range(rounds):
        time.sleep(0.1)
        facts = []
        for part in "ab":
            new = os.path.join(folder, f"tick-{number}-{part}")
            os.rename(name, new)
            name = new
            facts.append(changed())
            if part == "a":
                time.sleep(random.uniform(0, min(granularity / 1e9, 0.02)))
        made.append({"same_time": facts[0] == facts[1]})
        time.sleep(0.1)
    return {"granularity_ns": granularity, "rounds": made}


def times_of(folder, new_second=False):
    """The times of a folder; if asked, new ones from the start of a second."""
    if new_second:
        time.sleep(1.01 - time.time() % 1)
        os.utime(folder)
    facts = os.stat(folder)
    return [facts.st_mtime_ns, facts.st_ctime_ns]


def files_below(folder):
    """Every file below a folder, read where this runs."""
    found = {}
    for parent, _, names in os.walk(folder):
        for name in names:
            path = os.path.join(parent, name)
            facts = os.lstat(path)
            with open(path, "rb") as file:
                digest = hashlib.sha256(file.read()).hexdigest()
            found[os.path.relpath(path, folder)] = {"inode": facts.st_ino, "links": facts.st_nlink, "sha256": digest}
    return found


def operation_of(call):
    """LINK or RENAME, if an RPC call to an NFS server is one."""
    def word(at):
        return struct.unpack_from(">I", call, at)[0]

    def after_opaque(at):
        return at + 4 + (word(at) + 3) // 4 * 4

    try:
        _, kind, _, program, version, procedure = struct.unpack_from(">6I", call)
        if kind != 0 or program != 100003:
            return None
        at = after_opaque(after_opaque(24 + 4) + 4)
        if version == 3:
            return {14: "RENAME", 15: "LINK"}.get(procedure)
        if version != 4 or procedure != 1:
            return None
        at = after_opaque(at) + 4
        count, at = word(at), at + 4
        for _ in range(count):
            operation, at = word(at), at + 4
            if operation in (11, 29):
                return {11: "LINK", 29: "RENAME"}[operation]
            if operation == 53:  # SEQUENCE
                at += 32
            elif operation == 22:  # PUTFH
                at = after_opaque(at)
            elif operation not in (24, 31, 32):  # PUTROOTFH, RESTOREFH, SAVEFH
                return None
    except struct.error:
        pass
    return None


def fragments(connection):
    """The RPC messages of one direction, as received and as one message."""
    def exactly(count):
        data = b""
        while len(data) < count:
            part = connection.recv(count - len(data))
            if not part:
                raise EOFError
            data += part
        return data

    raw, message = b"", b""
    while True:
        mark = exactly(4)
        size = struct.unpack(">I", mark)[0]
        body = exactly(size & 0x7FFFFFFF)
        raw, message = raw + mark + body, message + body
        if size & 0x80000000:
            yield raw, message
            raw, message = b"", b""


class Proxy:
    """Forwards NFS, but once closes the connection instead of passing on the
    reply to the asked LINK or RENAME."""

    def __init__(self, server, operation, number):
        self.server, self.operation, self.number = server, operation, number
        self.seen, self.xid, self.lock = 0, None, threading.Lock()

    def serve(self, listener):
        while True:
            client, _ = listener.accept()
            server = socket.create_connection((self.server, 2049))
            for source, target, calls in ((client, server, True), (server, client, False)):
                threading.Thread(target=self.forward, args=(source, target, calls), daemon=True).start()

    def forward(self, source, target, calls):
        try:
            for raw, message in fragments(source):
                xid = message[:4]
                with self.lock:
                    if calls and operation_of(message) == self.operation and self.xid is None:
                        self.seen += 1
                        if self.seen == self.number:
                            self.xid = xid
                    elif calls and self.xid == b"lost" + xid:
                        print("sent-again", flush=True)
                    lost = not calls and self.xid == xid
                    if lost:
                        self.xid = b"lost" + xid
                if lost:
                    print("lost", flush=True)
                    break
                target.sendall(raw)
        except (EOFError, OSError):
            pass
        for connection in (source, target):
            try:
                connection.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


def run_proxy(server, port, operation, number):
    listener = socket.create_server(("127.0.0.1", port))
    threading.Thread(target=Proxy(server, operation, number).serve, args=(listener,), daemon=True).start()
    print("ready", flush=True)
    sys.stdin.read()


def main(arguments=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    actions = parser.add_subparsers(dest="action", required=True)
    run = actions.add_parser("run", help="run the test")
    run.add_argument("--lab", required=True)
    run.add_argument("--mount", action="append", choices=list(MOUNTS))
    run.add_argument("--only", action="append", choices=list(CASES))
    run.add_argument("--keep", action="store_true")
    clean = actions.add_parser("cleanup", help="end and unmount what a killed run left")
    clean.add_argument("--lab", required=True)
    clean.add_argument("--films", action="store_true", help="also delete the films of old runs")

    # The parts that run on the three machines.
    def part(name, *words, **options):
        parser = actions.add_parser(name)
        for word in words:
            parser.add_argument(word, **options.get(word, {}))
        return parser

    part("files", "folder")
    part("ticks", "folder", "rounds", rounds={"type": int})
    part("times", "folder").add_argument("--new-second", action="store_true")
    part("check-client", "target", "driver", "script")
    part("check-mount", "target")
    part("unmount", "target", "sources", sources={"nargs": "+"}).add_argument("--force", action="store_true")
    part("stop", "driver", "script")
    part("tidy-server", "export").add_argument("--films", action="store_true")
    part("proxy", "server", "port", "operation", "number",
         port={"type": int}, number={"type": int}, operation={"choices": ["LINK", "RENAME"]})
    given = parser.parse_args(arguments)
    if given.action == "run":
        return run_lab(given)
    if given.action == "cleanup":
        return clean_up(given)
    if given.action == "files":
        print(json.dumps(files_below(given.folder)))
    elif given.action == "ticks":
        print(json.dumps(make_ticks(given.folder, given.rounds)))
    elif given.action == "times":
        print(json.dumps(times_of(given.folder, given.new_second)))
    elif given.action == "check-client":
        check_mount_directory(given.target)
        found = our_processes(given.driver, given.script)
        require(not found, f"processes of an earlier run are left: {found}; use cleanup")
    elif given.action == "check-mount":
        check_mount_directory(given.target)
    elif given.action == "unmount":
        unmount(given.target, given.sources, given.force)
    elif given.action == "stop":
        stop_processes(given.driver, given.script)
    elif given.action == "tidy-server":
        tidy_server(given.export, given.films)
    else:
        run_proxy(given.server, given.port, given.operation, given.number)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
