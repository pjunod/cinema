import importlib.machinery
import importlib.util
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


if __name__ == "__main__":
    unittest.main()
