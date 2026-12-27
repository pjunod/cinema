"""scripts/replace-server against a scripted Docker."""

from __future__ import annotations

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/replace-server"
CLUSTER = {"tv.plurx.plurxd-variant": "cluster", "tv.plurx.replacement-admission": "1"}

# State lives in one JSON file: `old` and `new` containers, which one is
# current, and what `admit-replacement` answers.
DOCKER = '''#!/usr/bin/env python3
import json, os, sys, time
path = os.environ["FAKE_DOCKER"]
world = json.load(open(path))
arguments = sys.argv[1:]
with open(path + ".calls", "a") as calls:
    calls.write(" ".join(arguments) + "\\n")
current = world.get("current")
if arguments[:2] == ["compose", "ps"]:
    print("\\n".join(world.get("listed", [current or ""])))
elif arguments[0] == "inspect":
    value = world[arguments[1]]
    print(json.dumps([{"Id": arguments[1], "RestartCount": value.get("restarts", 0),
        "State": {"Status": value.get("status", "running"), "Health": {"Status": value.get("health", "healthy")}},
        "Config": {"Labels": value.get("labels", {})}}]))
elif arguments[0] == "exec":
    if "--release" in arguments:
        sys.exit(0)
    if world.get("ask_hangs"):
        time.sleep(60)
    world[current].update(world.get("after_ask", {}))
    answers = world.get("answers", [world.get("answer", 0)])
    world["answers"] = answers[1:] or answers
    json.dump(world, open(path, "w"))
    print(world.get("words", ""), file=sys.stderr)
    sys.exit(answers[0])
elif arguments[:2] == ["compose", "up"]:
    if world.get("up_exit"):
        sys.exit(world["up_exit"])
    if "after_up" in world:
        world[current].update(world["after_up"])
        json.dump(world, open(path, "w"))
    if "new" in world:
        world["current"] = "new"
        json.dump(world, open(path, "w"))
    if world.get("up_waits"):
        time.sleep(60)
elif arguments[0] == "logs":
    print("the last words of the server")
else:
    sys.exit(99)
'''


class ReplaceServerCase(unittest.TestCase):
    def run_script(self, world, patience=0, interrupt=False, **environment):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "docker").write_text(DOCKER)
            (root / "docker").chmod(0o755)
            (root / "world").write_text(json.dumps(world))
            source = SCRIPT.read_text()
            for line, value in (("PATIENCE = 30", patience), ("ASK_AGAIN_SECONDS = 5", 0.1)):
                self.assertEqual(source.count(line + "\n"), 1)
                source = source.replace(line + "\n", f"{line.split()[0]} = {value}\n")
            (root / "replace-server").write_text(source)
            started = subprocess.Popen(
                [sys.executable, str(root / "replace-server"), "--no-build", "--pull", "never"],
                env={**os.environ, "PATH": f"{root}:{os.environ['PATH']}",
                     "FAKE_DOCKER": str(root / "world"), "PLURX_REPLACE_ANYWAY": "", **environment},
                text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                # A suite started as a shell's background job ignores Ctrl-C,
                # and its children inherit that.
                preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL))
            if interrupt:
                asked = root / "world.calls"
                while not (asked.exists() and "admit-replacement" in asked.read_text()):
                    self.assertIsNone(started.poll())
                    time.sleep(0.05)
                started.send_signal(signal.SIGINT)
            out, err = started.communicate(timeout=45)
            result = subprocess.CompletedProcess([], started.returncode, out, err)
            calls = (root / "world.calls").read_text().splitlines()
        up = [call for call in calls if call.startswith("compose up")]
        asked = [call for call in calls if call.endswith("admit-replacement")]
        released = [call for call in calls if call.endswith("--release")]
        return result, up, asked, released

    def test_an_admitted_server_is_replaced_and_awaited(self):
        result, up, asked, released = self.run_script(
            {"current": "old", "old": {"labels": CLUSTER}, "new": {"labels": CLUSTER}})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(up, ["compose up -d --no-build --pull never"])
        self.assertEqual(len(asked), 1)
        self.assertEqual(released, [])

    def test_a_refusal_leaves_the_server_alone_and_says_why(self):
        for answer in (1, 4, 125):
            with self.subTest(answer=answer):
                result, up, _, _ = self.run_script(
                    {"current": "old", "old": {"labels": CLUSTER}, "new": {},
                     "answer": answer, "words": "media1 is not ready."})
                self.assertEqual(result.returncode, 1)
                self.assertEqual(up, [])
                self.assertIn("media1 is not ready.", result.stderr)
                self.assertIn("PLURX_REPLACE_ANYWAY=1", result.stderr)

    def test_a_passing_refusal_is_asked_again(self):
        result, up, asked, _ = self.run_script(
            {"current": "old", "old": {"labels": CLUSTER}, "new": {}, "answers": [1, 1, 0]}, patience=20)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((len(up), len(asked)), (1, 3))
        self.assertNotIn("NOT replaced", result.stderr)

    def test_an_interrupted_question_reserves_nothing(self):
        result, up, _, released = self.run_script(
            {"current": "old", "old": {"labels": CLUSTER}, "ask_hangs": True}, interrupt=True)
        self.assertEqual((result.returncode, up, len(released)), (130, [], 1), result.stderr)
        self.assertNotIn("Traceback", result.stderr)

    def test_a_leftover_container_does_not_hide_the_running_server(self):
        result, up, asked, _ = self.run_script(
            {"current": "old", "listed": ["leftover", "old"], "answer": 1,
             "leftover": {"status": "created", "labels": CLUSTER}, "old": {"labels": CLUSTER}})
        self.assertEqual((result.returncode, up, len(asked)), (1, [], 1))

    def test_a_crash_loop_shows_although_docker_restarted_its_count(self):
        result, _, _, _ = self.run_script(
            {"current": "old", "old": {"status": "exited", "restarts": 40, "labels": CLUSTER},
             "after_up": {"status": "restarting", "health": "starting", "restarts": 3}, "up_waits": True})
        self.assertEqual(result.returncode, 1)
        self.assertIn("restarted 3 times", result.stderr)

    def test_a_server_that_is_already_down_is_replaced_without_asking(self):
        for old in (None, {"status": "exited"}, {"status": "restarting", "restarts": 40}):
            with self.subTest(old=old):
                world = {"new": {}}
                if old:
                    world.update(current="old", old={**old, "labels": CLUSTER})
                result, up, asked, _ = self.run_script(world)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual((len(up), asked), (1, []))

    def test_a_server_that_cannot_answer_because_it_never_started_is_replaced(self):
        starting = {"health": "starting", "labels": CLUSTER}
        for world in (
            {"answer": 4},
            # A crash loop caught between two restarts.
            {"answer": 137, "after_ask": {"restarts": 3}},
        ):
            with self.subTest(world=world):
                result, up, _, _ = self.run_script(
                    {"current": "old", "old": dict(starting), "new": {}, **world})
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(len(up), 1)

    def test_a_starting_server_that_refuses_is_still_obeyed(self):
        result, up, _, _ = self.run_script(
            {"current": "old", "old": {"health": "starting", "labels": CLUSTER}, "answer": 1})
        self.assertEqual((result.returncode, up), (1, []))

    def test_standalone_old_builds_and_the_override_are_not_asked(self):
        for labels, environment, warning in (
            ({"tv.plurx.plurxd-variant": "standalone"}, {}, None),
            ({"tv.plurx.plurxd-variant": "cluster"}, {}, "too old"),
            (CLUSTER, {"PLURX_REPLACE_ANYWAY": "1"}, "not asking the cluster"),
        ):
            with self.subTest(labels=labels, environment=environment):
                result, up, asked, _ = self.run_script(
                    {"current": "old", "old": {"labels": labels}, "new": {}, "answer": 1}, **environment)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual((len(up), asked), (1, []))
                if warning:
                    self.assertIn(warning, result.stderr)
                else:
                    self.assertEqual(result.stderr, "")

    def test_a_build_that_cannot_start_ends_the_rollout_with_its_log(self):
        for new in ({"status": "restarting", "health": "starting", "restarts": 3},
                    {"health": "unhealthy"}, {"status": "exited"}):
            with self.subTest(new=new):
                # Compose itself is still waiting for a health that never comes.
                result, _, _, _ = self.run_script(
                    {"current": "old", "old": {"labels": CLUSTER}, "new": new, "up_waits": True})
                self.assertEqual(result.returncode, 1)
                self.assertIn("the last words of the server", result.stderr)
                self.assertIn("Do not deploy another host", result.stderr)

    def test_a_reservation_that_replaced_nothing_is_given_back(self):
        for world, code in (({}, 0), ({"up_exit": 3}, 3)):
            with self.subTest(world=world):
                # Restarts from before this deploy are not this deploy's failure.
                result, _, _, released = self.run_script(
                    {"current": "old", "old": {"labels": CLUSTER, "restarts": 9}, **world})
                self.assertEqual(result.returncode, code, result.stderr)
                self.assertEqual(len(released), 1)


if __name__ == "__main__":
    unittest.main()
