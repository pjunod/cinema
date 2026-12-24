"""The parts of the manual NFS test that need no host; never opens SSH."""
import importlib.util
import io
import json
from pathlib import Path
import socket
import struct
import tempfile
import threading
import unittest
from contextlib import redirect_stdout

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
        self.assertEqual(said.getvalue().split(), ["lost"])

    def test_the_client_it_starts_is_an_ignored_test(self):
        client = (ROOT / "crates/plurxd-media-core/src/dv_disk/nfs_lab.rs").read_text()
        module, _, name = LAB.TEST.rpartition("::")
        self.assertEqual(module, "dv_disk::nfs_lab")
        before, _, _ = client.partition(f"async fn {name}(")
        self.assertIn("#[ignore = ", before[-200:])


if __name__ == "__main__":
    unittest.main()
