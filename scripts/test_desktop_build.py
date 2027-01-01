"""Exercise the desktop version checks without building or starting Retty."""

import json
import os
from pathlib import Path
import re
import runpy
import unittest
from unittest import mock


SCRIPTS = Path(__file__).resolve().parent
DESKTOP_BUILD = runpy.run_path(str(SCRIPTS / "test-desktop.py"))["desktop_build"]


class DesktopBuildTests(unittest.TestCase):
    def setUp(self):
        versions = runpy.run_path(str(SCRIPTS / "check_skill_version.py"))
        self.release, errors = versions["parse_workspace_version"](SCRIPTS.parent / "Cargo.toml")
        self.assertFalse(errors)
        skill = (SCRIPTS.parent / "daemon/src/skill.rs").read_text(encoding="utf-8")
        self.protocol = int(re.search(r"^protocol: (\d+)$", skill, re.M)[1])
        self.build_id = f"{self.release}+protocol.{self.protocol}+{'a' * 64}"
        self.directory = SCRIPTS / "fixture"

    def check_package(self, daemon, *, protocol=None, override=None, payload=None):
        env = {"RETTY_TEST_BUILD_DIR": str(self.directory)}
        if payload:
            env["RETTY_TEST_EXPECT_DAEMON"] = payload
        skill = {"version": self.release, "protocol": protocol or self.protocol}
        outputs = [json.dumps(skill), daemon, f"retty {self.release}\ndaemon {self.build_id}\n"]
        with mock.patch.dict(os.environ, env, clear=True), mock.patch("builtins.print"), \
                mock.patch("subprocess.check_output", side_effect=outputs), \
                mock.patch("subprocess.run") as build:
            self.assertEqual(DESKTOP_BUILD(override), self.directory)
            build.assert_not_called()

    def test_entire_package_on_an_old_protocol_is_rejected(self):
        with self.assertRaisesRegex(RuntimeError, "Stale desktop"):
            self.check_package("old", protocol=self.protocol - 1)

    def test_protocol_match_alone_cannot_hide_a_different_daemon_build(self):
        self.check_package(self.build_id)
        with self.assertRaisesRegex(RuntimeError, "Mixed desktop and daemon"):
            self.check_package(self.build_id[:-1] + "b")

    def test_local_override_does_not_relax_remote_payload_validation(self):
        self.check_package("old", override="previous-daemon", payload=self.build_id)
        with self.assertRaisesRegex(RuntimeError, "Mixed desktop and daemon"):
            self.check_package("old", override="previous-daemon", payload=self.build_id[:-1] + "b")
