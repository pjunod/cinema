"""The parts of the manual NFS test that need no host; never opens SSH."""
import importlib.util
import io
import json
import os
from pathlib import Path
import socket
import struct
import tempfile
import threading
import unittest
from contextlib import redirect_stdout
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("dv_nfs_lab", ROOT / "scripts/dv-nfs-lab.py")
LAB = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(LAB)
EXAMPLE = ROOT / "scripts/dv-nfs-lab.example.json"


def opaque(data):
    return struct.pack(">I", len(data)) + data + b"\0" * (-len(data) % 4)


def call(version, procedure, arguments=b"", xid=7):
    head = struct.pack(">6I", xid, 0, 2, 100003, version, procedure)
    return head + struct.pack(">I", 1) + opaque(b"machine" * 3) + struct.pack(">I", 0) + opaque(b"") + arguments


def compound(*operations):
    return call(4, 1, opaque(b"tag") + struct.pack(">2I", 2, len(operations)) + b"".join(operations))


def framed(message):
    return struct.pack(">I", 0x80000000 | len(message)) + message


class NfsLabTests(unittest.TestCase):
    def test_only_a_complete_lab_with_safe_directories_is_accepted(self):
        example = json.loads(EXAMPLE.read_text())
        LAB.read_lab(EXAMPLE)
        changes = [
            lambda lab: lab.pop("binary"),
            lambda lab: lab.update(simulate="yes"),
            lambda lab: lab["clients"].pop(),
            lambda lab: lab["clients"][1].update(run=lab["clients"][0]["run"]),
            lambda lab: lab["server"].update(export="/"),
            lambda lab: lab["server"].update(export="/srv/../etc/x"),
            lambda lab: lab["clients"][0].update(mount="relative/mount"),
        ]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "lab.json"
            for number, change in enumerate(changes):
                lab = json.loads(json.dumps(example))
                change(lab)
                path.write_text(json.dumps(lab))
                with self.subTest(number), self.assertRaises(AssertionError):
                    LAB.read_lab(path)

    def test_links_and_renames_are_recognised_in_every_version(self):
        def operation(number, arguments=b""):
            return struct.pack(">I", number) + arguments

        sequence, handle = operation(53, b"\1" * 32), operation(22, opaque(b"handle"))
        save = operation(32)
        for message, expected in [
            (call(3, 15), "LINK"), (call(3, 14), "RENAME"), (call(3, 12), None),
            (compound(sequence, handle, save, handle, operation(11, opaque(b"name"))), "LINK"),
            (compound(sequence, handle, save, handle, operation(29, opaque(b"a") + opaque(b"b"))), "RENAME"),
            (compound(sequence, handle, operation(9, b"\0" * 12)), None),
            (compound(sequence, handle)[:-6], None),
        ]:
            self.assertEqual(LAB.operation_of(message), expected)

    def test_the_proxy_loses_only_the_asked_reply(self):
        listener = socket.create_server(("127.0.0.1", 0))
        proxy = LAB.Proxy("127.0.0.1", "LINK", 2)
        near, client = socket.socketpair()
        server, far = socket.socketpair()
        with listener, near, client, server, far, redirect_stdout(io.StringIO()) as said:
            workers = [threading.Thread(target=proxy.forward, args=arguments) for arguments in
                       ((client, server, True), (server, client, False))]
            for worker in workers:
                worker.start()
            near.settimeout(10)
            far.settimeout(10)
            for xid, procedure in ((1, 15), (2, 14), (3, 15)):
                message = framed(call(3, procedure, xid=xid))
                near.sendall(message)
                self.assertEqual(far.recv(4096), message)
                reply = framed(struct.pack(">2I", xid, 1))
                far.sendall(reply)
                self.assertEqual(near.recv(4096), b"" if xid == 3 else reply)
            for worker in workers:
                worker.join(10)
            # The client connects once more and repeats the call.
            near, client = socket.socketpair()
            server, far = socket.socketpair()
            with near, client, server, far:
                worker = threading.Thread(target=proxy.forward, args=(client, server, True))
                worker.start()
                near.sendall(message)
                far.settimeout(10)
                self.assertEqual(far.recv(4096), message)
                near.close()
                worker.join(10)
        self.assertEqual(said.getvalue().split(), ["lost", "sent-again"])

    def test_only_our_own_mount_is_taken_away(self):
        table = "\n".join([
            "30 1 0:26 / /mnt/a rw shared:1 - nfs4 192.0.2.10:/srv/dv\\040lab rw,vers=4.2",
            "31 1 0:27 / /mnt/b rw - nfs 192.0.2.10:/srv/films rw",
            "32 1 8:1 / /mnt/c rw - ext4 192.0.2.10:/srv/dv\\040lab rw",
            "33 1 0:28 / /mnt/d rw - nfs4 192.0.2.10:/srv/dv\\040lab rw",
            "34 1 0:29 / /mnt/d rw - tmpfs tmpfs rw",
        ])
        ours = ["192.0.2.10:/srv/dv lab", "127.0.0.1:/srv/dv lab"]
        for target, expected in (("a", True), ("b", False), ("c", False), ("d", False)):
            there = LAB.mounts_at(f"/mnt/{target}", table)
            with self.subTest(target), patch.object(LAB, "mounted", return_value=there), \
                    patch.object(LAB.subprocess, "run") as run:
                if expected:
                    LAB.unmount(f"/mnt/{target}", ours)
                    self.assertEqual(run.call_args.args[0], ["umount", "/mnt/a"])
                else:
                    with self.assertRaises(AssertionError):
                        LAB.unmount(f"/mnt/{target}", ours)
                    run.assert_not_called()
        self.assertEqual(LAB.mounts_at("/mnt/none", table), [])

    def test_a_used_mount_directory_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            target = os.path.realpath(directory) + "/mount"
            with patch.object(LAB, "mounted", return_value=[]) as mounted:
                LAB.check_mount_directory(target)
                os.mkdir(target)
                LAB.check_mount_directory(target)
                mounted.return_value = [("server:/other", "nfs4")]
                with self.assertRaises(AssertionError):
                    LAB.check_mount_directory(target)
                mounted.return_value = []
                os.symlink(target, target + "-link")
                with self.assertRaises(AssertionError):
                    LAB.check_mount_directory(target + "-link")
                with self.assertRaises(AssertionError):
                    LAB.check_mount_directory(target + "-link/not there yet")
                Path(target, "film.mkv").touch()
                with self.assertRaises(AssertionError):
                    LAB.check_mount_directory(target)

    def test_another_export_or_unsafe_options_are_refused(self):
        ours = "/srv/lab  192.0.2.0/24(sync,wdelay,hide,no_subtree_check,sec=sys,rw,insecure,root_squash)\n"
        LAB.check_exports(ours, "/srv/lab")
        for text in ("", ours + "/srv/films  *(sync,rw,insecure)\n", ours.replace("lab", "films"),
                     ours.replace("(sync", "(async"), ours + "/srv/lab  *(sync,ro,insecure)\n"):
            with self.subTest(text), self.assertRaises(AssertionError):
                LAB.check_exports(text, "/srv/lab")

    def test_nfs_is_not_restarted_beside_other_exports(self):
        lab = LAB.Lab(LAB.read_lab(EXAMPLE))
        commands = []

        def run(command, **_):
            commands.append(command)
            return "/srv/films  *(sync,rw,insecure)\n"

        with patch.object(lab.server, "run", run), self.assertRaises(AssertionError):
            lab.restart_server()
        self.assertEqual(commands, ["exportfs -s"])

    def clean_up(self, answers):
        """Run `cleanup` against a server that fails the commands in `answers`
        or gives that answer. Returns its code, its output and who was asked."""
        asked = []

        def run(host, command, **_):
            asked.append(host.prefix[-1])
            for part, answer in answers.items():
                if command.startswith(part):
                    if isinstance(answer, Exception):
                        raise answer
                    return answer
            return ""

        with patch.object(LAB.Host, "run", run), redirect_stdout(io.StringIO()) as said:
            code = LAB.main(["cleanup", "--lab", str(EXAMPLE)])
        return code, said.getvalue(), set(asked)

    def test_cleanup_does_nothing_unless_the_server_is_a_lab(self):
        server = "operator@nfs-server.example"
        ours = "/srv/dv-nfs-lab  *(sync,rw,insecure)\n"
        failed = AssertionError("failed")
        for case, answers in {
            "unreachable": {"true": failed, "exportfs": ours},
            "no marker": {"test -f": failed, "exportfs": ours},
            "a real share": {"exportfs": ours + "/srv/films  *(sync,rw,insecure)\n"},
            "no answer in time": {"true": LAB.subprocess.TimeoutExpired("ssh", 1), "exportfs": ours},
        }.items():
            with self.subTest(case):
                code, said, asked = self.clean_up(answers)
                self.assertEqual((code, asked), (1, {server}))
                self.assertIn("Nothing was done", said)
                self.assertEqual("cannot be reached" in said, "true" in answers)
        code, _, asked = self.clean_up({"exportfs": ours})
        self.assertEqual((code, len(asked)), (0, 3))

    def test_a_removed_library_name_is_proven_only_at_its_own_hidden_name(self):
        def names(*films):
            return {f"hidden-{number}": {"sha256": film} for number, film in enumerate(films)}

        before = names("a", "a", "b")
        self.assertTrue(LAB.freed_own_name(before, names("a"), "b"))
        self.assertFalse(LAB.freed_own_name(before, names("a", "a"), "a"))
        with self.assertRaises(AssertionError):
            LAB.freed_own_name(before, {}, "a")

        lab = Mock(clients=(Mock(), Mock()))
        library = {name: {"sha256": name} for name in ("movie.mkv", "movie.mkv.p7.orig")}
        film = Mock(files=Mock(return_value=library), check=Mock(return_value={}))
        with patch.object(LAB, "interrupted"), redirect_stdout(io.StringIO()):
            with patch.object(LAB, "freed_own_name", return_value=False), self.assertRaises(LAB.NotProven):
                LAB.library_name_removed(lab, lambda _: film)
            with patch.object(LAB, "freed_own_name", return_value=True):
                LAB.library_name_removed(lab, lambda _: film)

    def removed_film(self, *folders):
        film = Mock(original="old", replacement="new", folders=Mock(return_value=list(folders)))
        film.name = "removed"
        return film

    def files(self, **films):
        """`path`, `beside` and `hidden` as they are named in a library."""
        names = {"path": "movie.mkv", "beside": "movie.mkv.p7.orig", "hidden": "s/source.p7.original",
                 "record": "s/.plurx-move.1", "parked": "s/.plurx-parked-film-1"}
        return {names[name]: {"sha256": sha256, "inode": sha256} for name, sha256 in films.items()}

    def test_a_stop_is_recognised_by_what_is_on_the_server(self):
        film = self.removed_film()
        for files, found in (
            (self.files(path="old"), set()),
            (self.files(path="old", record="r"), {"recorded"}),
            (self.files(path="old", hidden="old", record="r"), {"half moved"}),
            (self.files(hidden="old", parked="old"), {"away"}),
            (self.files(hidden="old", record="r"), {"away", "recorded"}),
            (self.files(path="new", hidden="old"), {"converted"}),
        ):
            with self.subTest(files):
                self.assertEqual(LAB.found_after_stop(film, files), found)
        kept = [(what, True) for what in ("away", "recorded", "half moved", "converted", "settled", "reported")]
        seen = dict.fromkeys([*kept, ("away", False), ("half moved", False)], 1)
        self.assertEqual(LAB.never_stopped_so(seen), [])
        self.assertEqual(LAB.never_stopped_so(seen | {("recorded", True): 0}), ["recorded, original kept"])
        self.assertEqual(LAB.never_stopped_so(dict.fromkeys(kept, 1)),
                         ["away, original discarded", "half moved, original discarded"])

    def test_a_settled_film_is_the_right_one_and_leaves_nothing(self):
        settled = {"settled": True, "why": None}
        reported = {"settled": False, "why": "a film is at its path already, and more"}
        away, old, new = self.files(hidden="old"), self.files(path="old"), self.files(path="new", beside="old")
        converted = self.files(path="new", hidden="old")
        for before, answer, after in ((away, settled, old), (old, settled, old), (converted, settled, new),
                                      (converted, reported, converted)):
            LAB.check_settled(self.removed_film(), before, answer, after, "a kill")
        other = {"settled": False, "why": "it cannot be read"}
        for case, (before, answer, after) in enumerate((
            (away, settled, new), (away, settled, away), (away, reported, old), (old, settled, new),
            (converted, settled, old), (converted, settled, converted), (converted, other, converted),
            (converted, reported, new), (away, settled, old | self.files(parked="new")),
        )):
            with self.subTest(case), self.assertRaises(AssertionError):
                LAB.check_settled(self.removed_film(), before, answer, after, "a kill")
        with self.assertRaises(AssertionError):
            LAB.check_settled(self.removed_film("/empty"), away, settled, old, "a kill")
        # Only a node that did not know of its loss may still publish or go back.
        for before, after in ((away, new), (converted, old)):
            LAB.check_settled(self.removed_film(), before, settled, after, "a freeze", unaware=True)
        with self.assertRaises(AssertionError):
            LAB.check_settled(self.removed_film(), away, settled, converted, "a freeze", unaware=True)

    def test_two_clients_that_were_never_at_work_at_once_prove_nothing(self):
        def thaw(reached):
            old = self.files(path="old")
            film = self.removed_film()
            film.folder, film.check, film.files = "/f", Mock(return_value=old), Mock(return_value=old)
            running = Mock(expect=Mock(return_value={"pid": 1}), read=Mock(return_value=None))
            settled = {"settled": True, "why": None}
            second = Mock(do=Mock(return_value=settled))
            lab = Mock(clients=(Mock(start=Mock(return_value=running)), second))
            with patch.object(LAB, "interrupted", return_value=(reached, settled)), \
                    redirect_stdout(io.StringIO()):
                LAB.removed_and_thawed(lab, lambda _: film, [3, 4])

        thaw(True)
        with self.assertRaises(LAB.NotProven):
            thaw(False)

    def test_whole_second_timestamps_are_recognised(self):
        def whole_seconds(path):
            facts = stat(path)
            return Mock(st_ctime_ns=facts.st_ctime_ns // 10**9 * 10**9, st_mtime_ns=facts.st_mtime_ns // 10**9 * 10**9)

        stat = os.stat
        with tempfile.TemporaryDirectory() as directory, patch.object(LAB.os, "stat", whole_seconds):
            made = LAB.make_ticks(directory, 3)
        self.assertEqual(made["granularity_ns"] % 10**9, 0)
        self.assertGreater(made["granularity_ns"], 0)
        self.assertTrue(any(facts["same_time"] for facts in made["rounds"]))

    def test_cleanup_finds_only_its_own_processes_and_folders(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for number, words in enumerate([
                ["/w/driver", "--exact", "x"], ["python3", "-I", "/w/lab.py", "proxy", "s"],
                ["vim", "/w/driver"], ["/w/driver-2"], ["python3", "/w/lab.py", "run"], [""],
            ], 100):
                (root / "proc" / str(number)).mkdir(parents=True)
                (root / "proc" / str(number) / "cmdline").write_bytes("\0".join(words).encode())
            (root / "proc/self").mkdir()
            self.assertEqual(sorted(LAB.our_processes("/w/driver", "/w/lab.py", root / "proc")), [100, 101])

            export, copies = root / "export", root / "copies"
            for folder in ("run-0123456789ab", "run-mine", "films"):
                (export / folder).mkdir(parents=True)
            copies.mkdir()
            for name in (f"dv-nfs-lab-{'a' * 32}.py", "dv-nfs-lab-notes.py"):
                (copies / name).touch()
            with redirect_stdout(io.StringIO()):
                LAB.tidy_server(export, False, copies)
                self.assertTrue((export / "run-0123456789ab").exists())
                LAB.tidy_server(export, True, copies)
            self.assertEqual(sorted(path.name for path in export.iterdir()), ["films", "run-mine"])
            self.assertEqual([path.name for path in copies.iterdir()], ["dv-nfs-lab-notes.py"])

    def test_a_change_within_one_tick_must_be_listed(self):
        same, apart = {"same_time": True}, {"same_time": False}
        self.assertEqual(LAB.judge_ticks([same, same], [["tick-0-a", 9], ["tick-0-b", 9], ["tick-1-b", 9]]), 1)
        self.assertEqual(LAB.judge_ticks([apart], [["tick-0-a", 9], ["tick-0-b", 9]]), 0)
        self.assertEqual(LAB.judge_ticks([same], [["tick-0-a", 1]]), 0)
        with self.assertRaises(AssertionError):
            LAB.judge_ticks([same], [["tick-0-a", 9]])

    def test_only_a_complete_run_passes(self):
        passed = {(mount, case): "passed" for mount in LAB.MOUNTS for case in LAB.CASES}
        code, text = LAB.summary(passed)
        self.assertEqual(code, 0)
        for case in LAB.NOT_COVERED:
            self.assertIn(case, text)
        self.assertEqual(LAB.summary(passed, simulate=True)[0], 2)
        one = ("v3", "restarts")
        for outcome, expected in (("failed", 1), ("skipped", 2), ("not proven", 2), (None, 2)):
            results = {key: value for key, value in passed.items() if key != one}
            if outcome:
                results[one] = outcome
            code, text = LAB.summary(results)
            self.assertEqual(code, expected, outcome)
            self.assertIn(f"{outcome or 'not run'}: 1: v3 restarts", text)

    def run_with(self, cases, **changes):
        """A run of both v3 mounts with these cases and a lab that does nothing."""
        lab = Mock(simulate=False, root="/srv/dv-nfs-lab/run")
        lab.configure_mock(**changes)
        arguments = Mock(lab=EXAMPLE, mount=["v3", "v3-long-cache"], only=list(cases), keep=False)
        with patch.object(LAB, "Lab", return_value=lab), patch.object(LAB, "CASES", cases), \
                redirect_stdout(io.StringIO()) as said:
            return LAB.run_lab(arguments), said.getvalue(), lab

    def test_a_failure_does_not_end_the_other_cases_and_mounts(self):
        def fails(*_):
            raise AssertionError("wrong")

        cases = {"one": fails, "two": lambda *_: None, "three": lambda *_: None}
        code, said, lab = self.run_with(cases)
        self.assertEqual((code, said.count("passed in"), lab.after_failure.call_count), (1, 4, 2))
        # Its mount stays busy: that is a failure of the rest of this mount only.
        busy = AssertionError("device is busy")
        code, said, lab = self.run_with(cases, **{"after_failure.side_effect": [busy, None]})
        self.assertEqual((code, said.count("passed in")), (1, 2))
        self.assertIn("  failed: 4: v3 one, v3 two, v3 three, v3-long-cache one", said)
        code, said, lab = self.run_with(cases, **{"mount.side_effect": [busy, None]})
        self.assertEqual((code, said.count("passed in")), (1, 2))
        self.assertIn("  failed: 4: v3 one, v3 two, v3 three, v3-long-cache one", said)
        # Whatever goes wrong in a case, and also if it proved nothing.
        def breaks(*_):
            raise IndexError("list index out of range")

        def proves_nothing(*_):
            raise LAB.NotProven("never happened")

        for case, outcome, expected in ((breaks, "failed", 1), (proves_nothing, "not proven", 2)):
            code, said, lab = self.run_with({"one": case, "two": cases["two"]})
            self.assertEqual((code, said.count("passed in"), lab.after_failure.call_count), (expected, 2, 2))
            self.assertIn(f"  {outcome}: 2: v3 one, v3-long-cache one", said)
        passes = {"two": cases["two"]}
        code, said, lab = self.run_with(passes, **{"remove.side_effect": busy})
        self.assertEqual(code, 1)
        self.assertIn("Summary", said)

    def test_an_interrupted_run_still_says_what_it_did(self):
        def interrupts(*_):
            raise KeyboardInterrupt

        with redirect_stdout(io.StringIO()) as said, self.assertRaises(KeyboardInterrupt), \
                patch.object(LAB, "Lab", return_value=Mock(simulate=False)), \
                patch.object(LAB, "CASES", {"one": lambda *_: None, "two": interrupts}):
            LAB.run_lab(Mock(lab=EXAMPLE, mount=["v3"], only=None, keep=False))
        self.assertIn("  passed: 1", said.getvalue())

    def test_a_mount_whose_proxy_is_dead_is_taken_away_by_force(self):
        lab = LAB.Lab(LAB.read_lab(EXAMPLE))
        first = lab.clients[0]
        first.host = LAB.Host(["sh", "-c"])
        calls = []
        proxy = Mock(stdout=Mock(readline=Mock(return_value="ready"), read=Mock(return_value="lost")))
        with patch.object(LAB.subprocess, "Popen", return_value=proxy), \
                patch.object(first, "here", lambda *words, **_: calls.append(words)), \
                patch.object(first, "attach"), patch.object(first, "do", side_effect=AssertionError("failed")), \
                self.assertRaises(AssertionError):
            LAB.lost_replies(lab, Mock())
        self.assertEqual([words[:2] for words in calls], [("unmount", first.mount), ("unmount", "--force")])

    def test_a_film_linked_over_a_parked_one_must_not_change_the_time(self):
        def run(times):
            film = Mock(folder="/f", replacement="new")
            film.check.return_value = {"movie.mkv": {"sha256": "new"}}
            running = Mock(expect=Mock(return_value={"pid": 1}), read=Mock(return_value=None))
            order = []
            looking = Mock(expect=Mock(side_effect=order.append), go=Mock(side_effect=lambda: order.append("go")))
            running.resume.side_effect = lambda _: order.append("resume")
            second = Mock(start=Mock(return_value=looking))
            lab = Mock(clients=(Mock(start=Mock(return_value=running)), second), script="/s.py")
            answers = iter(times)

            def server(command, root):
                order.append("new second" if "--new-second" in command else "times")
                return next(answers)

            lab.server.run.side_effect = server
            with redirect_stdout(io.StringIO()):
                LAB.parked_over(lab, lambda _: film)
            self.assertEqual(order[:6], ["held", "new second", "go", "seen", "resume", "times"])
            return film.finish.call_count

        self.assertEqual(run(["1", "2"] + ["1", "1"] * 3), 4)
        with self.assertRaises(LAB.NotProven):
            run(["1", "2"] * 40)

    def test_a_folder_gets_the_time_of_a_new_second(self):
        with tempfile.TemporaryDirectory() as directory:
            mtime, _ = LAB.times_of(directory, new_second=True)
            self.assertLess(mtime % 10**9, 5 * 10**8)
            self.assertEqual(LAB.times_of(directory)[0], mtime)

    def test_a_failed_case_leaves_no_client_running(self):
        lab = LAB.Lab(LAB.read_lab(EXAMPLE))
        calls = []
        with tempfile.TemporaryDirectory() as directory, patch.object(lab, "mount") as mount:
            driver = Path(directory, "driver")
            driver.write_text("#!/bin/sh\nexec sleep 600\n")
            driver.chmod(0o700)
            lab.clients = [Mock(lab=lab, work="/w", driver=str(driver), script="/w/lab.py",
                                host=LAB.Host(["sh", "-c"])) for _ in range(2)]
            for client in lab.clients:
                client.here = lambda *words: calls.append(words)
            action = LAB.Action(lab.clients[1], {})
            self.assertIsNone(action.process.poll())
            lab.after_failure()
            self.assertIsNotNone(action.process.poll())
            mount.assert_called_once()
        for client in lab.clients:
            client.detach.assert_called_once_with(force=True)
        self.assertEqual(lab.running, [])
        self.assertEqual([words[0] for words in calls], ["stop", "stop"])

    def test_a_case_that_never_stopped_its_client_fails(self):
        class Running:
            order = {}

            def read(self):
                return None

            def end(self):
                pass

        client = Mock(start=Mock(return_value=Running()))
        film = Mock()
        with self.assertRaises(AssertionError):
            LAB.interrupted(film, client, 3, lambda: None)
        self.assertFalse(LAB.interrupted(film, client, 3, lambda: None, may_end=True)[0])

    def test_the_client_it_starts_is_an_ignored_test(self):
        client = (ROOT / "crates/plurxd-media-core/src/dv_disk/nfs_lab.rs").read_text()
        module, _, name = LAB.TEST.rpartition("::")
        self.assertEqual(module, "dv_disk::nfs_lab")
        before, _, _ = client.partition(f"async fn {name}(")
        self.assertIn("#[ignore = ", before[-200:])


if __name__ == "__main__":
    unittest.main()
