#!/usr/bin/env python3
"""Counts the repeated wakes of task sessions in agent transcripts (SPEC-706 MEA-001).

A wake is a turn the agent did not start itself: a Stop hook that blocked (Claude Code's goal
judge or Yulius's gate), a check-in, a notice Yulius typed, a background task's end. This prints
counts and metadata only, never what a message says beyond the fixed prefixes Yulius and the CLIs
write, so it may run on private transcripts.

    python3 -I scripts/measure_wakes.py [--days 14] [--home ~]

It reads Claude Code (`~/.claude/projects/*/*.jsonl`), Codex (`~/.codex/sessions/**/rollout-*.jsonl`)
and Antigravity (`~/.gemini/antigravity-cli/brain/*/.system_generated/logs/transcript.jsonl`).
"""

from __future__ import annotations

import argparse
import collections
import datetime
import glob
import json
import os
import re
import time

NOTICE = "Yulius, about your pull request"
CONTINUATION = re.compile(r"Continue the authorized goal|The next unfinished step is")
CHECK_IN = re.compile(r"Goal check-in|Check-in while it is open")
TASK_ID = re.compile(r"<task-id>([^<]+)</task-id>")
ENDED = re.compile(r"<status>(completed|failed|stopped|killed)</status>")
PAIR_SECONDS = 300


def lines(path: str):
    with open(path, errors="replace") as file:
        yield from file


def stamp(record: dict) -> float | None:
    value = record.get("timestamp") or record.get("created_at")
    if not isinstance(value, str):
        return None
    try:
        return datetime.datetime.fromisoformat(value.replace("Z", "+00:00")).timestamp()
    except ValueError:
        return None


def strings(value, limit: int = 4000) -> str:
    """The text in a record's content, whatever its shape (bounded)."""
    out: list[str] = []

    def walk(v) -> None:
        if sum(map(len, out)) > limit:
            return
        if isinstance(v, str):
            out.append(v)
        elif isinstance(v, list):
            for item in v:
                walk(item)
        elif isinstance(v, dict):
            for key in ("text", "content", "input_text", "message", "user_input"):
                if key in v:
                    walk(v[key])

    walk(value)
    return " ".join(out)


def notice_kind(text: str) -> str:
    body = text[len(NOTICE):]
    for kind, marker in (
        ("check-in", "Check-in while"),
        ("stall", "has made no progress"),
        ("merge train hold", "in merge train"),
        ("merged", "is merged"),
        ("no merge armed", "no merge is armed"),
        ("failed", "failed"),
    ):
        if marker in body:
            return kind
    return "other"


class Tally:
    def __init__(self) -> None:
        self.c: collections.Counter = collections.Counter()
        self.streaks: list[int] = []
        self.notice_repeats: collections.Counter = collections.Counter()

    def session(self, events: list[tuple[float | None, str, str]]) -> None:
        """`events`: (time, kind, detail) in transcript order for one session."""
        self.c["sessions"] += 1
        streak = 0
        seen: collections.Counter = collections.Counter()
        for _, kind, detail in events:
            if kind == "block":
                streak += 1
                self.c["stop blocks"] += 1
                self.c[f"stop blocks, background running: {detail}"] += 1
                continue
            if streak:
                self.streaks.append(streak)
                self.c[f"streak ended by: {kind}"] += 1
                streak = 0
            if kind == "notice":
                self.c["PR notices"] += 1
                self.c[f"PR notices: {detail}"] += 1
            elif kind in ("check-in", "goal paused", "wait ended", "background ended"):
                self.c[kind] += 1
            if kind == "notice-text":
                seen[detail] += 1
        if streak:
            self.streaks.append(streak)
        for times in seen.values():
            if times > 1:
                self.notice_repeats[times] += 1
        timed = [(t, k, d) for t, k, d in events if t and k in ("notice", "wait ended")]
        timed.sort()
        for (t1, k1, d1), (t2, k2, d2) in zip(timed, timed[1:]):
            if k1 != k2 and t2 - t1 < PAIR_SECONDS:
                self.c["wait end + notice within 5 min"] += 1
                self.c[f"  … paired notice: {d1 if k1 == 'notice' else d2}"] += 1

    def report(self, harness: str) -> None:
        print(f"## {harness}")
        if not self.c["sessions"]:
            print("  no transcripts")
            return
        for key, value in sorted(self.c.items()):
            print(f"  {value:6d}  {key}")
        if self.streaks:
            print(f"  streaks of stop blocks: {sorted(self.streaks, reverse=True)[:20]}")
        for times, notices in sorted(self.notice_repeats.items()):
            print(f"  {notices:6d}  notices typed {times} times in one session")


def claude(path: str) -> list[tuple[float | None, str, str]]:
    events = []
    live: dict[str, str] = {}
    commands: dict[str, str] = {}
    for line in lines(path):
        try:
            r = json.loads(line)
        except ValueError:
            continue
        if not isinstance(r, dict) or r.get("isSidechain"):
            continue
        kind = r.get("type")
        message = r.get("message") if isinstance(r.get("message"), dict) else {}
        content = message.get("content")
        if kind == "assistant" and isinstance(content, list):
            for c in content:
                if isinstance(c, dict) and c.get("type") == "tool_use":
                    commands[c.get("id")] = json.dumps(c.get("input", {}))
        result = r.get("toolUseResult")
        if isinstance(result, dict) and isinstance(content, list):
            launched = result.get("backgroundTaskId") or (
                result.get("agentId") if result.get("status") == "async_launched" else None
            )
            if launched:
                use = next(
                    (c.get("tool_use_id") for c in content if isinstance(c, dict) and c.get("type") == "tool_result"),
                    None,
                )
                live[launched] = "wait" if "yulius wait" in commands.get(use, "") else "other"
        if kind in ("user", "queue-operation") and "<task-notification>" in line and ENDED.search(line):
            for tid in TASK_ID.findall(line):
                if tid in live:
                    ended = live.pop(tid)
                    events.append((stamp(r), "wait ended" if ended == "wait" else "background ended", ""))
        if kind == "system" and "Goal paused" in line:
            events.append((stamp(r), "goal paused", ""))
        if kind != "user":
            continue
        # A tool's result is the agent's own work, not an input.
        if isinstance(content, list) and any(
            isinstance(c, dict) and c.get("type") == "tool_result" for c in content
        ):
            continue
        text = strings(content)
        if r.get("isMeta") and "Stop hook feedback" in text[:200]:
            events.append((stamp(r), "block", ",".join(sorted(set(live.values()))) or "none"))
        elif text.startswith(NOTICE):
            events.append((stamp(r), "notice", notice_kind(text)))
            events.append((stamp(r), "notice-text", str(hash(text))))
        elif CHECK_IN.search(text[:300]):
            events.append((stamp(r), "check-in", ""))
        elif text.strip() and not text.lstrip().startswith("<") and not r.get("isMeta"):
            # Any other typed message ends a streak: a person's prompt, a message Yulius typed
            # that matched none of the kinds above, "[Request interrupted by user]" (tags mark
            # the CLI's own records: notifications, commands).
            events.append((stamp(r), "prompt", ""))
    return events


def codex(path: str) -> list[tuple[float | None, str, str]]:
    events = []
    for line in lines(path):
        try:
            r = json.loads(line)
        except ValueError:
            continue
        if not isinstance(r, dict):
            continue
        payload = r.get("payload")
        if r.get("type") != "response_item" or not isinstance(payload, dict):
            continue
        if payload.get("type") != "message" or payload.get("role") != "user":
            continue
        events.extend(typed(stamp(r), strings(payload.get("content"))))
    return events


def antigravity(path: str) -> list[tuple[float | None, str, str]]:
    events = []
    for line in lines(path):
        try:
            r = json.loads(line)
        except ValueError:
            continue
        if not isinstance(r, dict) or r.get("type") != "USER_INPUT":
            continue
        events.extend(typed(stamp(r), strings(r)))
    return events


def typed(at: float | None, text: str) -> list[tuple[float | None, str, str]]:
    """What a user-side input of Codex or Antigravity is: their Stop blocks arrive as input."""
    if CONTINUATION.search(text[:400]):
        return [(at, "block", "unknown")]
    if text.startswith(NOTICE):
        return [(at, "notice", notice_kind(text)), (at, "notice-text", str(hash(text)))]
    if CHECK_IN.search(text[:300]):
        return [(at, "check-in", "")]
    return [(at, "prompt", "")]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--days", type=float, default=14)
    parser.add_argument("--home", default=os.path.expanduser("~"))
    args = parser.parse_args()
    since = time.time() - args.days * 86400
    sources = {
        "Claude Code": (claude, f"{args.home}/.claude/projects/*/*.jsonl"),
        "Codex": (codex, f"{args.home}/.codex/sessions/**/rollout-*.jsonl"),
        "Antigravity": (
            antigravity,
            f"{args.home}/.gemini/antigravity-cli/brain/*/.system_generated/logs/transcript.jsonl",
        ),
    }
    print(f"Transcripts of the last {args.days:g} days under {args.home}")
    for harness, (read, pattern) in sources.items():
        tally = Tally()
        for path in glob.glob(pattern, recursive=True):
            if os.path.getmtime(path) >= since:
                tally.session(read(path))
        tally.report(harness)


if __name__ == "__main__":
    main()
