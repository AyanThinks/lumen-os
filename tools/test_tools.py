#!/usr/bin/env python3
"""Regression tests for the Phase 0 validators (run: python3 -m unittest tools/test_tools.py)."""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PY = sys.executable


def run(*args):
    return subprocess.run([PY, *args], capture_output=True, text=True, cwd=ROOT)


class Shortcuts(unittest.TestCase):
    def test_shipped_presets_pass(self):
        r = run("tools/check_shortcuts.py", "config/shortcuts/windows.toml", "config/shortcuts/macos.toml")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_rules_fire(self):
        with tempfile.TemporaryDirectory() as d:
            shutil.copy(os.path.join(ROOT, "config/shortcuts/windows.toml"), d)
            bad = os.path.join(d, "bad.toml")
            with open(bad, "w") as f:
                f.write('[meta]\nid="bad"\nextends="windows"\n'
                        '[[binding]]\naction="session.secure_attention"\nkeys=["Ctrl+Alt+End"]\n'
                        '[[binding]]\naction="x.dup"\nkeys=["Super+E"]\nscope="system"\n'
                        '[[binding]]\naction="x.shadow"\nkeys=["Ctrl+C"]\nscope="system"\n'
                        '[[binding]]\naction="x.badkey"\nkeys=["Hyper+Q"]\nscope="app"\n')
            r = run("tools/check_shortcuts.py", bad)
            self.assertEqual(r.returncode, 1)
            for rule in ("R4", "R2", "R3", "unknown modifier"):
                self.assertIn(rule, r.stdout)


class Tokens(unittest.TestCase):
    def test_shipped_tokens_pass(self):
        r = run("tools/validate_tokens.py", "design/tokens/tokens.json")
        self.assertEqual(r.returncode, 0, r.stdout)

    def test_illegible_tint_fails(self):
        with open(os.path.join(ROOT, "design/tokens/tokens.json")) as f:
            t = json.load(f)
        t["glass"]["tint"]["dark"]["alpha"] = 0.30
        t["glass"]["tint"]["dark"]["adaptive_range"] = 0.05
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as f:
            json.dump(t, f)
        try:
            r = run("tools/validate_tokens.py", f.name)
            self.assertEqual(r.returncode, 1)
            self.assertIn("cannot reach", r.stdout)
        finally:
            os.unlink(f.name)


if __name__ == "__main__":
    unittest.main()
