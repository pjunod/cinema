"""The review demo's seed script, run against a stand-in server."""
import hashlib
import http.server
import importlib.util
import json
import re
import stat
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

DEMO = Path(__file__).resolve().parents[2] / "deploy" / "review-demo"


def load_seed():
    spec = importlib.util.spec_from_file_location("review_demo_seed", DEMO / "seed.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class FakeCinema(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, status, body):
        raw = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        state = self.server.state
        user = (self.headers.get("Authorization") or "").removeprefix("Bearer ")
        if self.path == "/readyz":
            return self.answer(200, {})
        if user not in state["users"]:
            return self.answer(401, {})
        if self.path == "/api/v1/me":
            return self.answer(200, {"username": user, "is_admin": state["users"][user][1]})
        if self.path == "/api/v1/users":
            return self.answer(200, [{"username": name} for name in state["users"]])
        if self.path == "/api/v1/libraries":
            return self.answer(200, state["libraries"])
        return self.answer(200, {"items": [{"title": title} for title in state["titles"]]})

    def do_POST(self):
        state = self.server.state
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        state["posts"].append(self.path)
        if self.path == "/api/v1/setup":
            if state["users"]:
                return self.answer(409, {})
            state["users"][body["username"]] = (body["password"], True)
            return self.answer(200, {"token": body["username"]})
        if self.path == "/api/v1/auth/login":
            if state["users"][body["username"]][0] != body["password"]:
                return self.answer(401, {})
            return self.answer(200, {"token": body["username"]})
        if self.path == "/api/v1/users":
            admin = body["is_admin"] or state["force_admin"]
            state["users"][body["username"]] = (body["password"], admin)
            return self.answer(200, {})
        library = {"id": 1, **body}
        state["libraries"].append(library)
        return self.answer(200, library)


class ReviewDemoSeed(unittest.TestCase):
    def setUp(self):
        self.seed = load_seed()
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FakeCinema)
        self.server.state = {"users": {}, "libraries": [], "posts": [], "force_admin": False,
                             "titles": [film[0] for film in self.seed.FILMS]}
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.seed.BASE = f"http://127.0.0.1:{self.server.server_port}"
        self.seed.STATE = root / "state"
        self.seed.MEDIA = root / "media" / "Open Films"
        self.seed.WAIT_SECONDS = 0
        fetch = mock.patch.object(self.seed, "fetch_film")
        self.fetch = fetch.start()
        self.addCleanup(fetch.stop)

    def test_seeds_a_non_admin_reviewer_and_repeats_safely(self):
        self.seed.main()
        self.seed.main()
        users = self.server.state["users"]
        self.assertEqual({name: admin for name, (_, admin) in users.items()},
                         {"demo-admin": True, "review": False})
        self.assertEqual(len(self.server.state["libraries"]), 1)
        self.assertEqual(self.server.state["posts"].count("/api/v1/users"), 1)
        self.assertNotEqual(users["demo-admin"][0], users["review"][0])
        for name in users:
            mode = (self.seed.STATE / f"{name}-password").stat().st_mode
            self.assertEqual(stat.S_IMODE(mode), 0o600)

    def test_a_film_is_published_only_when_its_checksum_matches(self):
        fetch_film = load_seed().fetch_film
        media = self.seed.MEDIA
        media.mkdir(parents=True)

        def run(command, check):
            if command[0] == "ffmpeg":
                return Path(command[-1]).write_bytes(b"poster")
            Path(command[command.index("-o") + 1]).write_bytes(b"film")

        namespace = fetch_film.__globals__
        good = hashlib.sha256(b"film").hexdigest()
        with mock.patch.dict(namespace, {"MEDIA": media}), \
                mock.patch.object(namespace["subprocess"], "run", run):
            with self.assertRaises(SystemExit):
                fetch_film(("Wrong", "2000", "x/wrong.mp4", "0" * 64, "Plot", 1))
            self.assertEqual(list(media.parent.glob("**/*.*")), [])
            fetch_film(("Right", "2000", "x/right.mp4", good, "A & B", 1))
        self.assertEqual((media / "Right.mp4").read_bytes(), b"film")
        self.assertEqual((media / "Right-poster.jpg").read_bytes(), b"poster")
        self.assertIn("A &amp; B", (media / "Right.nfo").read_text())

    def test_admin_is_claimed_before_the_downloads(self):
        self.fetch.side_effect = lambda film: self.assertIn("demo-admin", self.server.state["users"])
        self.seed.main()
        self.assertEqual(self.fetch.call_count, len(self.seed.FILMS))

    def test_refuses_an_admin_reviewer(self):
        self.server.state["force_admin"] = True
        with self.assertRaises(SystemExit):
            self.seed.main()

    def test_fails_when_a_film_never_appears(self):
        self.server.state["titles"].pop()
        with self.assertRaises(SystemExit):
            self.seed.main()


class ReviewDemoExposure(unittest.TestCase):
    def test_the_proxy_starts_only_after_seeding(self):
        script = (DEMO / "bootstrap.sh.tftpl").read_text()
        bind = script.index("PLURX_BIND=127.0.0.1:32400")
        install = script.index('install -y "$deb"')
        seed = script.index("python3 /root/cinema-demo/seed.py")
        self.assertLess(script.index("systemctl stop caddy"), install)
        self.assertLess(bind, install)
        # Without it 0.12.0 cannot create its database.
        self.assertLess(script.index("SQLITE_TMPDIR=/var/lib/plurx"), install)
        self.assertLess(install, seed)
        self.assertLess(seed, script.index("systemctl restart caddy"))

    def test_the_package_is_checked_before_it_is_installed(self):
        script = (DEMO / "bootstrap.sh.tftpl").read_text()
        self.assertLess(script.index("set -euo pipefail"), script.index("curl "))
        self.assertLess(script.index("curl "), script.index('"${sha256}  $deb" | sha256sum -c -'))
        self.assertLess(script.index("sha256sum -c -"), script.index('install -y "$deb"'))

    def test_only_web_ports_are_open_to_everyone(self):
        stack = (DEMO / "main.tf").read_text()
        rules = re.findall(r"port_info \{(.*?)\n  \}", stack, re.S)
        ports = {}
        for rule in rules:
            low, high = (re.search(rf"{k}\s*=\s*(\d+)", rule)[1] for k in ("from_port", "to_port"))
            self.assertEqual(low, high)
            ports[int(low)] = "cidrs     = [var.ssh_cidr]" in rule
        self.assertEqual(ports, {22: True, 80: False, 443: False})

    def test_the_access_log_drops_session_tokens(self):
        script = (DEMO / "bootstrap.sh.tftpl").read_text()
        self.assertRegex(script, r"request>uri query \{\s+delete token\s+\}")


if __name__ == "__main__":
    unittest.main()
