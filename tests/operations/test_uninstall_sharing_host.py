import importlib.machinery
import importlib.util
import os
import tempfile
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
LOADER = importlib.machinery.SourceFileLoader("uninstall_sharing_host", str(ROOT / "scripts/uninstall-sharing-host"))
SPEC = importlib.util.spec_from_loader(LOADER.name, LOADER)
uninstall = importlib.util.module_from_spec(SPEC)
LOADER.exec_module(uninstall)


class UninstallSharingHost(unittest.TestCase):
    def test_only_the_workers_own_serve_rule_is_removed(self):
        self.assertTrue(uninstall.serve_forwards_to_cinema({"TCP": {"32443": {"TCPForward": "127.0.0.1:32444"}}}))
        for config in ({}, None, {"TCP": {"32443": {"TCPForward": "127.0.0.1:9999"}}},
                       {"TCP": {"443": {"HTTPS": True}}}):
            self.assertFalse(uninstall.serve_forwards_to_cinema(config))

    def test_only_guard_rules_of_the_inserted_shape_are_deleted(self):
        listing = "\n".join([
            "-N DOCKER-USER",
            "-A DOCKER-USER -s 172.30.44.2/32 -d 100.64.0.0/10 ! -o tailscale0 -j REJECT --reject-with icmp-port-unreachable",
            "-A DOCKER-USER -s 10.0.0.0/8 -d 100.64.0.0/10 ! -o tailscale0 -j REJECT",
            "-A DOCKER-USER -s 172.30.44.3/32 -d 100.64.0.0/10 -j REJECT",
            "-A DOCKER-USER -s 172.30.44.4/32 -d 100.64.0.0/10 ! -o tailscale0 -j ACCEPT",
            "-A DOCKER-USER -j RETURN",
        ])
        self.assertEqual(uninstall.guard_rules(listing), [
            ["DOCKER-USER", "-s", "172.30.44.2/32", "-d", "100.64.0.0/10", "!", "-o", "tailscale0", "-j", "REJECT"],
        ])

    def test_overlay_is_dropped_from_compose_file_and_nothing_else_changes(self):
        before = "PLURX_IMAGE=example\nCOMPOSE_FILE=/srv/c/docker-compose.yml:/srv/c/docker-compose.override.yml:/srv/c/docker-compose.sharing-host.json\nOTHER=1\n"
        self.assertEqual(
            uninstall.without_overlay(before),
            "PLURX_IMAGE=example\nCOMPOSE_FILE=/srv/c/docker-compose.yml:/srv/c/docker-compose.override.yml\nOTHER=1\n",
        )
        self.assertIsNone(uninstall.without_overlay("COMPOSE_FILE=docker-compose.yml\n"))
        self.assertEqual(
            uninstall.without_overlay("COMPOSE_PATH_SEPARATOR=;\nCOMPOSE_FILE=a.yml;docker-compose.sharing-host.json"),
            "COMPOSE_PATH_SEPARATOR=;\nCOMPOSE_FILE=a.yml",
        )

    def test_overlay_is_dropped_from_the_quoted_lines_the_installer_wrote(self):
        self.assertEqual(
            uninstall.without_overlay(
                "PLURX_IMAGE=example\nCOMPOSE_FILE='/srv/c/docker-compose.yml:/srv/c/docker-compose.sharing-host.json'\nCOMPOSE_PATH_SEPARATOR=':'\n"
            ),
            "PLURX_IMAGE=example\nCOMPOSE_FILE='/srv/c/docker-compose.yml'\nCOMPOSE_PATH_SEPARATOR=':'\n",
        )

    def test_recreate_advice_uses_the_checked_target_only_where_it_exists(self):
        with tempfile.TemporaryDirectory() as directory:
            deploy = Path(directory) / "deploy"
            deploy.mkdir()
            self.assertNotIn("make ", uninstall.recreate_advice(deploy))
            (Path(directory) / "Makefile").write_text("")
            self.assertIn("&& make docker-image-up\n", uninstall.recreate_advice(deploy))

    def test_overlay_removal_keeps_env_mode_and_never_follows_links(self):
        with tempfile.TemporaryDirectory() as directory:
            deploy = Path(directory)
            env = deploy / ".env"
            env.write_text("COMPOSE_FILE=a.yml:docker-compose.sharing-host.json\n")
            os.chmod(env, 0o600)
            (deploy / "docker-compose.sharing-host.json").write_text("{}")
            changed = uninstall.drop_overlay(deploy)
            self.assertEqual(len(changed), 2)
            self.assertEqual(env.read_text(), "COMPOSE_FILE=a.yml\n")
            self.assertEqual(os.stat(env).st_mode & 0o777, 0o600)
            self.assertEqual(sorted(p.name for p in deploy.iterdir()), [".env"])
            target = deploy / "elsewhere"
            target.write_text("COMPOSE_FILE=docker-compose.sharing-host.json\n")
            env.unlink()
            env.symlink_to(target)
            with self.assertRaises(OSError):
                uninstall.drop_overlay(deploy)
            self.assertEqual(target.read_text(), "COMPOSE_FILE=docker-compose.sharing-host.json\n")

    def test_bridge_files_are_not_reached_through_a_linked_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory) / "data"
            outside = Path(directory) / "outside"
            data.mkdir()
            outside.mkdir()
            (outside / "report.json").write_text("{}")
            (outside / "node.toml").write_text("")
            (data / "sharing-host").symlink_to(outside)
            with self.assertRaises(OSError):
                uninstall.old_bridge_files(data)
            self.assertTrue((outside / "report.json").exists())
            (data / "sharing-host").unlink()
            (data / "sharing-host").mkdir()
            (data / "sharing-host" / "node.toml").write_text("")
            self.assertEqual(uninstall.old_bridge_files(data), data / "sharing-host" / "node.toml")


if __name__ == "__main__":
    unittest.main()
