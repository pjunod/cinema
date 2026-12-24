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
  Programs    python3 on all three, and ffprobe on the clients.
  Disk        Below 100 MB on the export, and the test binary (some hundred MB)
              on each client.
  Time        About three hours for all six ways of mounting; the restarts take
              most of it, because an NFSv4 server waits after each. One way of
              mounting takes about half an hour.

How to run it
  1. On Linux, for the clients' architecture:
       cargo test -p plurxd-media-core --lib --no-run
  2. Export one empty directory to both clients with rw, sync and insecure (one
     case goes through a small proxy without a privileged port), and create an
     empty file `.plurx-dv-nfs-lab` in it. Without that file nothing is done.
  3. Copy dv-nfs-lab.example.json out of the repository and fill it in.
  4. scripts/dv-nfs-lab.py run --lab LAB.json [--mount v3] [--only frozen]

It only deletes its own directory in the export. `--keep` leaves that there.
`"simulate": true` runs all roles in one local folder with the simulated
refusal. That checks this script, and says nothing about NFS.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shlex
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


class Action:
    """One running test process on a client."""

    def __init__(self, client, order):
        self.client, self.order = client, order
        environment = f"PLURX_DV_LAB={shlex.quote(json.dumps(order))} TMPDIR={shlex.quote(client.work)}"
        self.process = subprocess.Popen(
            client.host.command(f"{environment} exec {shlex.quote(client.driver)} --exact {TEST} --ignored --nocapture 2>&1"),
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.output = []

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


class Client:
    def __init__(self, lab, number, settings):
        self.lab, self.number = lab, number
        self.host = Host(settings["run"])
        self.mount, self.work = settings["mount"], settings["work"]
        self.driver = lab.settings["binary"] if lab.simulate else f"{self.work}/driver"
        self.script = str(Path(__file__).resolve()) if lab.simulate else f"{self.work}/dv-nfs-lab.py"

    def install(self):
        if self.lab.simulate:
            return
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
        source, target = shlex.quote(f"{address}:{server['export']}"), shlex.quote(self.mount)
        self.host.run(f"mkdir -p {target} && mount -t nfs -o {shlex.quote(options)} {source} {target}", root=True)

    def detach(self):
        if not self.lab.simulate:
            target = shlex.quote(self.mount)
            self.host.run(f"! mountpoint -q {target} || umount {target}", root=True)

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

    def __init__(self, lab, name):
        self.lab, self.name = lab, name
        self.base = f"{lab.root}/{name}"
        self.folder = f"{self.base}/library"
        lab.clients[0].host.run(f"mkdir -p {shlex.quote(lab.clients[0].path(self.folder))}")
        lab.clients[0].do("create", self.folder)
        files = self.files()
        self.original = files["movie.mkv"]["sha256"]
        self.replacement = next(facts["sha256"] for name, facts in files.items() if name.endswith("/replacement.mkv"))

    def files(self):
        return self.lab.server_files(self.folder)

    def check(self, after):
        files = self.files()
        require(any(facts["sha256"] == self.original for facts in files.values()),
                f"{self.name}: THE ORIGINAL IS GONE after {after}: {json.dumps(files, indent=1)}")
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

    def server_files(self, folder):
        command = f"python3 -I {shlex.quote(self.script)} files {shlex.quote(folder)}"
        return json.loads(self.server.run(command, root=not self.simulate))

    def install(self):
        self.server.run(f"test -f {shlex.quote(f'{self.export}/{MARKER}')}")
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

    def restart_server(self):
        self.server.run(self.settings["server"]["restart"], root=True, timeout=600)


def refusal(lab, films):
    """What the filesystem answers, and what is chosen for it."""
    for client in lab.clients:
        answer = client.do("how", films("refusal").folder)
        print(f"    client {client.number}: {answer}")
        require(answer["refusal"] == EINVAL, "the client did not refuse the exclusive rename with EINVAL")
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


def link_held(lab, films):
    """A link by the open file, while its name leads to another one by now."""
    if lab.simulate and sys.platform != "linux":
        return print("    needs Linux")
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


def interrupted(film, client, step, meanwhile, action="publish", lost=False):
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

            reached, _ = interrupted(film, first, step, meanwhile, lost=lost)
            require(not lost or "movie.mkv" in film.files(), f"step {step}: no film at the path")
            # Unaware of its loss, a node may begin a rollback, as on any disk.
            film.finish(second, f"a freeze at step {step}", may_roll_back=not lost)
            return reached

        every_step(run)


def cleanup(lab, films):
    """Both clients clean up at once, with and without the kept original."""
    first, second = lab.clients
    for removed in (False, True):
        for step in range(3):
            film = films(f"cleanup-{'removed' if removed else 'kept'}-{step}")
            first.do("publish", film.folder)
            second.look(film.folder)
            if removed:
                path = shlex.quote(first.path(film.folder) + "/movie.mkv.p7.orig")
                first.host.run(f"rm {path}")
                film.check("removing the kept original while its parked names are there")
            interrupted(film, first, step, lambda: second.do("clean", film.folder), action="clean")
            if not removed:
                film.finish(second, "two cleanups")


def lost_replies(lab, films):
    """The server makes a link or a rename, but its reply never arrives, and the
    client sends it again over a new connection."""
    if lab.simulate:
        return print("    needs NFS")
    first, second = lab.clients
    server = lab.settings["server"]["address"]
    for operation in ("LINK", "RENAME"):
        for number in range(1, 5):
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
                said = proxy.stdout.read()
                proxy.wait(timeout=60)
                first.detach()
                first.attach(lab.options)
            require("lost" in said, f"the proxy lost no reply to {operation} {number}")
            print(f"    {operation} {number}: {said.split()} {answer}")
            film.finish(second, f"a lost reply to {operation} {number}", may_roll_back=True)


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
        return print("    needs two users")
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
        return print("    needs a server")
    first, second = lab.clients
    for step in range(6):
        film = films(f"restart-{step}")
        second.look(film.folder)
        _, answer = interrupted(film, first, step, lab.restart_server)
        print(f"    step {step}: {answer}")
        film.finish(second, f"a restart at step {step}")


CASES = {
    "refusal": refusal, "listings": listings, "link-held": link_held, "link-counts": link_counts,
    "records": records, "killed": killed, "frozen": frozen, "cleanup": cleanup,
    "lost-replies": lost_replies, "silly-renames": silly_renames, "other-owner": other_owner,
    "restarts": restarts,
}


def run_lab(arguments):
    lab = Lab(read_lab(arguments.lab))
    mounts = arguments.mount or (["v4.2"] if lab.simulate else list(MOUNTS))
    failed = []
    lab.install()
    try:
        for mount in mounts:
            lab.mount(MOUNTS[mount])
            for name in arguments.only or CASES:
                print(f"{mount} {name}", flush=True)
                started = time.monotonic()
                try:
                    CASES[name](lab, lambda film: Films(lab, f"{mount}-{film}"))
                    print(f"    passed in {time.monotonic() - started:.0f} s", flush=True)
                except (AssertionError, subprocess.SubprocessError, KeyError, ValueError) as error:
                    failed.append(f"{mount} {name}")
                    print(f"    FAILED: {error}", flush=True)
    finally:
        lab.remove(arguments.keep or bool(failed))
    if failed:
        print(f"FAILED: {', '.join(failed)}. The films stay in {lab.root} on the server.")
        return 1
    print("passed")
    return 0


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
                    elif calls and self.xid == xid:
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
    files = actions.add_parser("files", help="used on the server")
    files.add_argument("folder")
    proxy = actions.add_parser("proxy", help="used on a client")
    proxy.add_argument("server")
    proxy.add_argument("port", type=int)
    proxy.add_argument("operation", choices=["LINK", "RENAME"])
    proxy.add_argument("number", type=int)
    arguments = parser.parse_args(arguments)
    if arguments.action == "run":
        return run_lab(arguments)
    if arguments.action == "files":
        print(json.dumps(files_below(arguments.folder)))
    else:
        run_proxy(arguments.server, arguments.port, arguments.operation, arguments.number)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
