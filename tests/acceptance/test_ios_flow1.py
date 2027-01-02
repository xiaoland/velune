import json
import unittest
from copy import deepcopy

from ios_flow1 import FIXTURE, complete, safe_rows, visible_complete


class FlowVerdictTests(unittest.TestCase):
    def setUp(self):
        self.fixture = json.loads(FIXTURE.read_text())
        self.rows = [
            {"id": "1", "role": "user", "completed": True, "texts": [self.fixture["prompt"]]},
            {"id": "2", "role": "assistant", "completed": True, "texts": self.fixture["reply_texts"]},
        ]
        self.state = {"model": {"runState": "idle", "isNew": False, "transcript": self.rows},
                      "ui": {"panes": [{"focused": True, "conversation": {"transcript": {"visibleItems": [
                          {"messageID": "1"}, {"messageID": "2"}]}}}]}}

    def test_full_reply_requires_both_visible_rows(self):
        self.assertTrue(visible_complete(self.state, self.fixture))
        self.state["ui"]["panes"][0]["conversation"]["transcript"]["visibleItems"].pop()
        self.assertFalse(visible_complete(self.state, self.fixture))

    def test_idle_does_not_pass_truncated_duplicate_or_incomplete_reply(self):
        for defect in ("partial", "duplicate", "incomplete"):
            with self.subTest(defect=defect):
                rows = deepcopy(self.rows)
                if defect == "partial":
                    rows[1]["texts"] = [rows[1]["texts"][0][:5]]
                elif defect == "duplicate":
                    rows.append(rows[1])
                else:
                    rows[1]["completed"] = False
                self.assertFalse(complete(rows, self.fixture))

    def test_public_diagnostic_only_contains_fixture_text(self):
        self.rows[1]["texts"] = ["private-token", self.fixture["reply_texts"][0][:5]]
        diagnostic = safe_rows(self.rows, self.fixture)
        self.assertEqual(diagnostic[1]["texts"], ["[redacted]", self.fixture["reply_texts"][0][:5]])
        self.assertNotIn("private-token", json.dumps(diagnostic))
