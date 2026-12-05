---
yulius-task: 9a58f734-d9f3-40ca-8123-c488b4f781ff
status: done
---

# SPEC-699: Cleanup: browser, fake-agent, server pump (audit L5)

## Goal

Carry out audit L5 (2026-11-25, runtime adapters) findings F6, F7, F10, F11, F12, F13 and F14 for
the repository owner's November cleanup: less code doing the same thing, in a shape a person can
read. One pull request per step, delivered in order.

## Context

The owner's cleanup charter governs this task: behaviour stays the same, no new features or
abstractions unless they replace at least two copies, move first then change, one concern per
pull request, tests kept (never weakened), security boundaries untouched, stay in the task's
paths. The charter asks for no spec; this file exists only because a task without a workflow gets
no Yulius CI run for a code change without one (docs/engineering/specifications.md), and it is
kept short.

Paths: `crates/yulius-browser/**`, `tools/fake-agent/**`, `crates/yulius-app/src/browser.rs`,
`crates/yulius-app/src/shells.rs`, `crates/yulius-server/src/routes/browser.rs`,
`crates/yulius-ptyhost/**`. Anything a finding needs outside them is listed under "Not done" in
its pull request. Out of scope: F1-F3, F8, F9, F15 (other tasks or the owner) and the TLS crypto
provider of #675.

## Requirements

- **CLN-001** Each change keeps behaviour: every existing test passes unchanged; a simplification
  that would change behaviour is reported, not made.
- **CLN-002** A file split moves code verbatim in its own commit (`git diff --color-moved`).
- **CLN-003** Each pull request names its finding, the product and test lines before and after,
  the behaviour statement, what was run and what was not done.

## Plan

- [x] F6: one helper ends a task's browser hand-off attention; one reconcile with a tab filter
- [x] F6: yulius-app unit tests and the browser integration tests pass
- [x] F6: pull request reviewed in a fresh session
- [x] F7a: instance.rs secret guard, policy probe and input moved verbatim into their own files
- [x] F7a: browser crate tests pass; pull request reviewed in a fresh session
- [x] F7b: type_text split into preflight, record, type and postflight
- [x] F7b: one key-event and one mouse-event builder
- [x] F7b: a target event read once; CDP reads that feed security checks kept lenient
- [x] F7b: browser crate tests pass (paste handling of #623 kept); pull request reviewed
- [x] F10: fake-agent options parsed by one declaration
- [x] F10: Codex and Antigravity transcript writers in their own files, one transcript kind
- [x] F10: fake-agent and its consumers' tests pass; pull request reviewed
- [x] F11: hand-rolled hex, constant-time compare and percent-encoding replaced in the task's paths
- [x] F11: tests pass; pull request reviewed
- [x] F12: ShellRuntime built by one constructor, Cockpit fields grouped
- [x] F12: tests pass; pull request reviewed
- [x] F13: test-only public API moved into tests in the browser and ptyhost crates
- [x] F13: tests pass; pull request reviewed
- [x] F14: pump split into a Viewer with one handler per source and a CopyOffer type
- [x] F14: server browser route tests pass; pull request reviewed

## Acceptance criteria

- **AC-1** (CLN-001) For each pull request the touched test binaries pass with their tests
  unchanged, and Yulius CI is green on its head.
- **AC-2** (CLN-002) The F7a commit shows only moved lines under `git diff --color-moved`.
- **AC-3** (CLN-003) Each pull request description carries the charter's four statements.

## Test plan

Existing tests are the proof of unchanged behaviour: `yulius-app` unit tests and the `yulius`
integration binary's `browser::`, `superagent_browser::` and `cockpit::` files for F6 and F14;
`yulius-browser` tests for F7 and F13; `fake-agent` tests and the integration files that launch it
for F10; `yulius-ptyhost` and `yulius-app` tests for F11 to F13. No test is weakened or deleted
except tests of deleted code.

## Decisions

- A short spec rather than none: without a workflow, Yulius runs no CI for a code change without a
  spec; the charter's intent (no design document) is kept by keeping this one minimal.
- No ADR: no build or run choice changes.
- F7b types no CDP message with serde: the remaining `Value` reads feed the secret guard
  (`Document`, `PageText`, frame targets, navigation announcements) or the URL deny list
  (`Fetch.requestPaused`), and a serde struct rejects a whole message for one ill-typed field
  where the `Value` reads skip only that field, which would change what those checks do with a
  malformed message (charter rules 1 and 7). The rest are one-field replies. The double parse
  of target events in `on_event` is removed instead.
- F10 keeps the scenario's declaration in the test support (`FakeAgentOptions` and its flag
  translator in `crates/yulius/tests/support/agents.rs`): a shared serde `Scenario` needs that
  file, which is outside this task's paths. Inside them the binary declares its options once
  (clap). Echo mode keeps its `match`: its arms are order-dependent guards (`state.limited`
  sits between commands) over the loop's local state, so a handler table would not be smaller.
- F11 replaces the hand-rolled helpers only where the crate's manifest is in the task's paths
  (ptyhost: `hex`, `subtle`). The app's `percent_encode` and `browser_tab_from_link` decoding stay:
  `percent-encoding` would need `crates/yulius-app/Cargo.toml`, and so would `hex` for
  `shells.rs` `hex_decode` (which also accepts a sign, `"+f"`, that `hex::decode` refuses; its
  callers pass only hex they wrote, so that difference is not reached). The shell row cap
  of 500 becomes 1000, as the task terminal's: the audit names it a fix.
- F12 builds every `ShellRuntime` through one constructor from the fields that set a shell apart
  (`ShellSeed`); adoption then restores its record's Cockpit state into the unshared runtime. The
  Cockpit fields stay on `ShellRuntime` (the Plan item's "Cockpit fields grouped" is not done):
  grouping them into an `Option<CockpitRuntime>` changes about 60 reads in `cockpit.rs`,
  `global_superagent.rs` and `superagent_checks.rs`, outside the task's paths.
- F13 deletes what only tests used (the wheel coalesce counter, the unbounded `tool_screenshot`,
  the `headless`, `extra_args` and periodic-keyframe options) and moves the ptyhost table
  counters into its tests; `background_shells` reads the one remaining probe. The viewer's paste
  and cleared action join the arms the viewer connection handles itself (the server's pump never
  forwards them). Left: the CDP WebSocket transport (`CdpClient::connect` also drives the
  `live_ui_*` tests of `crates/yulius/tests`), renaming `yulius_ptyhost::shells`
  (`crates/yulius/src/wiring/session.rs`), and the untested `/proc` scan fallback (no action
  named).
- F14 splits the viewer connection's `pump` into a `Viewer` with a handler per source returning
  `Flow` (go on or stop), a `CopyOffer` for the page's clipboard offer, and one same-page check.
  The notices map to viewer messages in a `match`: no total `From<BrowserNotice>` exists
  (`Disconnected` is an error and a close, and `AgentActivity` also resets the offer), and a
  partial one would serve one caller. The handlers take the viewer mutably across awaits: a
  shared borrow would ask the stream handles to be `Sync`. The file grows by 169 product lines
  (989 to 1158) against the Goal's "less code": `pump` goes from 311 lines to 69 and the largest
  function to 147, and the growth is handler signatures, the two named types and rustfmt
  laying out what the `select!` macro hid; the owner decides whether that price is right.

## Evidence

Each pull request was reviewed in a fresh session and merged into `dev` on green Yulius CI.

- F6, #1888: `yulius-app` unit tests and the `yulius` integration binary's `browser::`,
  `superagent_browser::` and `cockpit::` tests pass.
- F7a, #1893: a verbatim move (`git diff --color-moved` shows only moved lines); `yulius-browser`
  tests pass.
- F7b, #1897: 164 `yulius-browser` tests, 6 real-Chrome tests (`real_chromium`, Chrome
  `--no-sandbox`) and 148 integration tests pass; the paste tests of #623 unchanged.
- F10, #1902: `fake-agent` tests and the integration files that launch it pass.
- F11, #1912: 82 `yulius-ptyhost` and 783 `yulius-app` unit tests pass; the shell size test failed
  on the 500-row cap first.
- F12, #1916: 783 `yulius-app` unit tests and 147 shell, Cockpit and Superagent integration tests
  (adoption after a restart included) pass.
- F13, #1920: 245 `yulius-browser` and `yulius-ptyhost` tests, 6 real-Chrome tests and 173
  integration tests pass; `cargo check --workspace --all-targets --all-features` clean.
- F14, #1924: 29 `yulius-server` tests, 97 integration tests matching `browser|viewer` (48 of
  them drive the sandbox browser), and the opt-in
  `live_ui_browser::` tests with a real Chrome (4 headless, and the panel test with
  `YULIUS_LIVE_DISPLAY=1` on Xvfb showing video) pass; `clippy -D warnings` clean.

Not tested: the macOS paths (Yulius CI's `macos` job checks them build); the e2e suite runs on the
merged revisions.
