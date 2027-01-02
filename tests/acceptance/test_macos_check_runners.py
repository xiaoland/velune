"""A Mac check nobody can launch silently stops guarding the product."""
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REGISTRY = ROOT / "app/mac/Checks/DevelopmentCheck.swift"


class MacCheckRunnersTest(unittest.TestCase):
    def test_every_registered_check_has_a_runner(self):
        flags = set(re.findall(r'\.init\("(--check-[a-z0-9-]+)"', REGISTRY.read_text(encoding="utf-8")))
        self.assertTrue(flags)
        runners = "\n".join(path.read_text(encoding="utf-8") for path in (ROOT / "scripts").glob("*.py"))
        launched = set(re.findall(r"""["'](--check-[a-z0-9-]+)["'=]""", runners))
        self.assertEqual(sorted(flags - launched), [], "在 scripts/check-macos-composer.py 为这些检查登记入口")


if __name__ == "__main__":
    unittest.main()
