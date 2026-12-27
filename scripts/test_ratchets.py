#!/usr/bin/env python3
"""Unit tests for `scripts/file-lines-ratchet.py`."""

from __future__ import annotations

import importlib.util
from pathlib import Path
import tempfile
import unittest


SCRIPTS_DIR = Path(__file__).resolve().parent


def load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    import sys

    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


lines_ratchet = load_module("file_lines_ratchet", SCRIPTS_DIR / "file-lines-ratchet.py")


class FileLinesRatchetTests(unittest.TestCase):
    def test_detects_growth_and_allows_shrinking(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "src/big.rs"
            target.parent.mkdir(parents=True)
            target.write_text("a\nb\nc\nd\n", encoding="utf-8")

            failures, improvements = lines_ratchet.check_lines(root, {"src/big.rs": 3})
            self.assertEqual(len(failures), 1)
            self.assertIn("[FILE-LINES-RATCHET FAIL]", failures[0])
            self.assertIn("修复指引", failures[0])
            self.assertEqual(improvements, [])

            failures2, improvements2 = lines_ratchet.check_lines(root, {"src/big.rs": 5})
            self.assertEqual(failures2, [])
            self.assertEqual(len(improvements2), 1)


if __name__ == "__main__":
    unittest.main()
