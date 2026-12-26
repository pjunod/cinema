import json
import os
import tempfile
import unittest
from pathlib import Path
from subprocess import CalledProcessError
from unittest.mock import Mock, patch

from validation import workspace_rust_execute as workspace


class CompiledTargetTests(unittest.TestCase):
    def test_compile_stack_does_not_change_the_test_stack(self):
        environment = {"RUST_MIN_STACK": "8388608", "TMPDIR": "/checkout/test-scratch"}
        error = CalledProcessError(1, ["cargo", "test"])
        with patch.dict("os.environ", environment, clear=True), \
                patch.object(workspace.subprocess, "run", side_effect=error) as compile_run:
            with self.assertRaises(CalledProcessError):
                workspace.compiled_targets()
            self.assertIn("--no-run", compile_run.call_args.args[0])
            self.assertEqual(compile_run.call_args.kwargs["env"],
                             {**environment, "RUST_MIN_STACK": "33554432"})
            self.assertEqual(dict(os.environ), environment)

    def test_discovery_and_execution_respect_disabled_binary_harness(self):
        # Cargo --bins explicitly opts the daemon stub back in despite test=false.
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            metadata = {"packages": [{"id": "daemon", "manifest_path": str(root / "Cargo.toml")}]}
            library = root / "daemon-0123456789abcdef"
            library.touch()
            event = {"reason": "compiler-artifact", "profile": {"test": True},
                     "package_id": "daemon", "executable": str(library),
                     "target": {"src_path": str(root / "src/lib.rs"), "kind": ["lib"]}}
            with patch.object(workspace.subprocess, "run", return_value=Mock(stdout=json.dumps(event))) as run, \
                    patch.object(workspace.subprocess, "check_output", return_value=json.dumps(metadata)):
                self.assertEqual(workspace.compiled_targets(), {str(library): "daemon@src/lib.rs"})
            command = ["cargo", "test", *workspace.WORKSPACE, "--no-fail-fast", "--tests"]
            self.assertEqual(run.call_args.args[0], [*command, "--no-run", "--message-format=json"])
            self.assertEqual(workspace.test_command(), command)


if __name__ == "__main__":
    unittest.main()
