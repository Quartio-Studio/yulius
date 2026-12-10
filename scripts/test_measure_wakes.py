import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import measure_wakes

T0 = "2026-12-10T10:00:00Z"


def at(seconds: int) -> str:
    return f"2026-12-10T10:{seconds // 60:02d}:{seconds % 60:02d}Z"


def write(path: Path, records) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(json.dumps(r) + "\n" for r in records))


def block(seconds: int) -> dict:
    return {
        "type": "user",
        "isMeta": True,
        "timestamp": at(seconds),
        "message": {"content": "Stop hook feedback:\nThe goal is not met yet. SECRET"},
    }


def user(seconds: int, text: str) -> dict:
    return {"type": "user", "timestamp": at(seconds), "message": {"content": text}}


class MeasureWakesTests(unittest.TestCase):
    def run_on(self, home: Path) -> str:
        out = io.StringIO()
        argv = ["measure_wakes.py", "--home", str(home)]
        with mock.patch.object(sys, "argv", argv), contextlib.redirect_stdout(out):
            measure_wakes.main()
        return out.getvalue()

    def test_counts_every_harness_without_printing_content(self):
        with tempfile.TemporaryDirectory() as scratch:
            home = Path(scratch)
            write(
                home / ".claude/projects/p/s.jsonl",
                [
                    # A background `yulius wait`, three judge blocks while it runs, then its end
                    # and the same event typed by Yulius a minute later.
                    {
                        "type": "assistant",
                        "message": {
                            "content": [
                                {"type": "tool_use", "id": "u1", "input": {"command": "yulius wait"}}
                            ]
                        },
                    },
                    {
                        "type": "user",
                        "toolUseResult": {"backgroundTaskId": "b1"},
                        "message": {
                            "content": [
                                {"type": "tool_result", "tool_use_id": "u1", "content": "Check-in while it is open"}
                            ]
                        },
                    },
                    block(10),
                    user(15, "Please look at the run SECRET"),
                    block(20),
                    block(30),
                    user(100, "<task-notification><task-id>b1</task-id><status>completed</status>"),
                    user(160, "Yulius, about your pull request #7: Pull request #7 is merged. SECRET"),
                    block(170),
                    user(180, "Yulius, about your pull request #7: Pull request #7 is merged. SECRET"),
                ],
            )
            write(
                home / ".codex/sessions/2026/12/10/rollout-1.jsonl",
                [
                    # A line that is JSON but no object is skipped.
                    [1],
                    {
                        "timestamp": at(5),
                        "type": "response_item",
                        "payload": {
                            "type": "message",
                            "role": "user",
                            "content": [
                                {
                                    "type": "input_text",
                                    "text": "Continue the authorized goal. The next unfinished step is SECRET",
                                }
                            ],
                        },
                    }
                ],
            )
            write(
                home / ".gemini/antigravity-cli/brain/c1/.system_generated/logs/transcript.jsonl",
                [
                    {
                        "type": "USER_INPUT",
                        "created_at": at(7),
                        "content": "Yulius, about your pull request #3: Check-in while it is open.",
                    }
                ],
            )
            for path in home.rglob("*.jsonl"):
                os.utime(path)
            report = self.run_on(home)
        self.assertNotIn("SECRET", report)
        claude, codex, antigravity = report.split("## ")[1:]
        self.assertIn("     4  stop blocks\n", claude)
        self.assertIn("     3  stop blocks, background running: wait\n", claude)
        self.assertIn("     1  streak ended by: wait ended\n", claude)
        self.assertIn("     1  streak ended by: prompt\n", claude)
        self.assertIn("     1  wait end + notice within 5 min\n", claude)
        self.assertIn("     2  PR notices: merged\n", claude)
        self.assertIn("     1  notices typed 2 times in one session\n", claude)
        # A tool's result is no input, whatever it says.
        self.assertNotIn("check-in", claude)
        self.assertIn("     1  stop blocks, background running: unknown\n", codex)
        self.assertIn("     1  PR notices: check-in\n", antigravity)

    def test_a_home_without_transcripts_says_so(self):
        with tempfile.TemporaryDirectory() as scratch:
            report = self.run_on(Path(scratch))
        self.assertEqual(report.count("no transcripts"), 3)


if __name__ == "__main__":
    unittest.main()
