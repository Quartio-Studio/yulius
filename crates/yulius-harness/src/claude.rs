//! Claude Code JSONL transcripts (structure of Claude Code 2.1.292): observation of turns, usage
//! and limits (SPEC-002 §7.2).
//!
//! Records are JSON objects with a `type`. `user`/`assistant`/`system`/`attachment` records carry
//! `parentUuid`, `isSidechain`, `uuid`, `timestamp`, `userType`, `cwd`, `sessionId`, `version`
//! and `gitBranch`. Claude writes one line per content block of an API message, each repeating
//! `message.id` and `message.usage`.
//!
//! Goal mode (`/goal`, TSK-010/TSK-014) is recorded as `attachment` records whose
//! `attachment.type` is `goal_status`: `{"met":false,"sentinel":true,"condition":…}` while a goal
//! is active (a sentinel with `met:true` marks a goal cleared without being achieved),
//! `{"met":false,"condition":…,"reason":…}` when the evaluator keeps the agent working,
//! `{"met":true,…,"iterations":n,"durationMs":…,"tokens":…}` when it is achieved ("✓ Goal
//! achieved") and `{"met":false,"failed":true,…}` when it cannot be. The evaluator is a Stop hook,
//! so the record follows the Stop hooks of the turn, before the `system` records
//! `stop_hook_summary` and `turn_duration` ("Brewed for 51s") that close it.

use serde_json::{Map, Value};
use yulius_domain::agent_cli::QueueChange;
use yulius_domain::task::GoalOutcome;
use yulius_domain::time::Timestamp;
use yulius_domain::usage::{
    CREDITS_ALLOWANCE_CLAIM, LimitScope, ReportedLimit, SESSION_WINDOW_MINUTES, TokenUsage,
    WEEKLY_WINDOW_MINUTES,
};

use crate::json::{bool_of, obj_of, owned_str, parse_object, shorten, str_of, u64_of};
use crate::observe::Observed;
use crate::time::from_epoch_seconds;
use yulius_domain::time::parse_rfc3339;

/// Maximum bytes of provider limit text kept in [`Observed::LimitReached`].
const LIMIT_MESSAGE_BYTES: usize = 512;

/// Maximum bytes kept of the model a record names (SPEC-468 CCF-005): the agent writes its own
/// transcript, where a line may be megabytes, and the model is kept per run and shown. It is
/// the bound of a model a launch asks for. The version a record names is cut where every path
/// that reads it ends ([`crate::observe::UsageAccumulator::note_cli_version`]).
const MODEL_NAME_BYTES: usize = 128;

/// Model name Claude uses for locally generated (non-API) messages.
const SYNTHETIC_MODEL: &str = "<synthetic>";

/// Lower-case phrases that identify a usage-limit error text (older CLIs record only text).
const LIMIT_PHRASES: [&str; 5] = [
    "usage limit",
    "limit reached",
    "hit your limit",
    "session limit",
    "weekly limit",
];

/// `error` values of an API error record that say the credential itself no longer works (Claude
/// Code 2.1.311: a lapsed subscription is `oauth_org_not_allowed`, 403).
const ACCESS_ERRORS: [&str; 3] = [
    "oauth_org_not_allowed",
    "authentication_failed",
    "billing_error",
];

/// HTTP statuses of an API error record that refuse the credential: unauthorized, forbidden.
const ACCESS_STATUSES: [u64; 2] = [401, 403];

/// The statuses of an API refusal that is neither a Claude usage limit nor a refused credential
/// ([`Observed::ApiRefused`]): a rate limit and an unpaid balance.
const REFUSED_STATUSES: [u64; 2] = [402, 429];

/// Lower-case phrases of a model refused for its usage credits, for records that carry only text
/// (Claude Code 2.1.322's own list of its limit messages: "You're out of usage credits", "Fable 5
/// requires usage credits", "You're out of extra usage").
const CREDITS_PHRASES: [&str; 3] = [
    "out of usage credits",
    "requires usage credits",
    "out of extra usage",
];

/// Lower-case phrases by which such a text says the limit is one model's: Claude Code names the
/// model or a way to another one ("Fable 5 requires usage credits", "/model to switch models",
/// "Switch to another model"). Without one it is Claude Code's message for a subscription whose
/// window and usage credits are both used up ("You're out of usage credits · resets 3pm"), which
/// binds every model.
const MODEL_PHRASES: [&str; 3] = ["requires usage credits", "/model", "another model"];

/// Lower-case phrases of the same refusals, for records that carry only text.
const ACCESS_PHRASES: [&str; 3] = [
    "disabled claude subscription access",
    "oauth token has been revoked",
    "invalid api key",
];

/// The window a lower-case limit text names ("session limit", "5-hour limit", "weekly limit").
fn window_of_text(lower: &str) -> Option<u32> {
    if lower.contains("session limit") || lower.contains("5-hour") || lower.contains("five-hour") {
        Some(SESSION_WINDOW_MINUTES)
    } else if lower.contains("weekly") || lower.contains("7-day") {
        Some(WEEKLY_WINDOW_MINUTES)
    } else {
        None
    }
}

/// The user lines Claude Code 2.1.292 writes when the person interrupts a turn (Esc, or Ctrl+C
/// while the agent works): a text block with exactly one of these.
const INTERRUPT_MARKERS: [&str; 2] = [
    "[Request interrupted by user]",
    "[Request interrupted by user for tool use]",
];

/// `apiError` of the error record Claude Code writes when the account's usage limit rejects a
/// request (alongside `error: "rate_limit"` and HTTP 429).
const USAGE_LIMIT_API_ERROR: &str = "usage_limit_reached";

/// `apiError` of the error record Claude Code writes when the model runs on usage credits and
/// they are used up or off ("You're out of usage credits. /model to switch models.", SPEC-464).
/// It comes with `error: "rate_limit"` and HTTP 429 too, but Claude Code 2.1.311 writes it
/// without `rate_limit_info`; 2.1.322 adds it, with `rateLimitType`
/// `seven_day_overage_included` when the model's weekly allowance was used up.
const CREDITS_API_ERROR: &str = "model_requires_usage_credits";

/// Lower-case marks of a too-long prompt in an error record: Claude Code's own text ("Prompt is
/// too long", its `PROMPT_TOO_LONG` constant), the API's error (`errorDetails`) or its code.
const PROMPT_TOO_LONG_MARKS: [&str; 2] = ["prompt is too long", "prompt_too_long"];

/// The separator of the parts of Claude Code's goal notices (` · `).
const NOTICE_SEPARATOR: &str = " \u{b7} ";

/// How Claude Code 2.1.292's notice begins when it armed a goal retry after a turn an error
/// ended: `Goal still active · <cause> · retrying in <n> min (<k>/3) · send a message to retry now`.
const GOAL_RETRY_ARMED: &str = "Goal still active \u{b7} ";

/// How its notice begins when the retries are spent: `Goal paused after 3 automatic retries ·
/// <cause> · send a message to continue`.
const GOAL_RETRIES_SPENT: &str = "Goal paused after ";

/// How its notice begins when it paused the goal at once.
const GOAL_PAUSED: &str = "Goal paused \u{b7} ";

/// The causes of the goal pauses Claude Code 2.1.292 makes at once on an API error it does not
/// retry. A hook's stop, a goal check's timeout and a usage limit are not among them: Yulius's
/// own hooks, the evaluator and its limit pause (SPEC-072) own those.
const API_PAUSE_CAUSES: [&str; 3] = [
    "the API rejected the last request",
    "the last turn could not finish",
    "the request was rate limited",
];

/// Longest goal notice kept, in bytes.
const GOAL_NOTICE_BYTES: usize = 300;

/// What Claude Code reports when a compaction fails.
const COMPACT_ERROR_TEXT: &str = "Error during compaction";

/// The error output of a local command (`/compact`) in a transcript record.
const LOCAL_COMMAND_STDERR: &str = "<local-command-stderr>";

/// How the user records begin that Claude Code writes for itself, not as a prompt the model
/// answers (SPEC-085 STT-001): a slash command's echo, a local command's caveat and output, and
/// the shell mode's input and output (`!cmd`). A command that runs the model (`/goal`) is followed
/// by the model's own work, which shows the turn.
const OWN_RECORD_TAGS: [&str; 8] = [
    "<command-name>",
    "<command-message>",
    "<local-command-caveat>",
    "<local-command-stdout>",
    LOCAL_COMMAND_STDERR,
    "<bash-input>",
    "<bash-stdout>",
    "<bash-stderr>",
];

/// The longest a Monitor stream lives (Claude Code caps `timeoutMs` at 30 minutes; this bound
/// leaves room), and how long one lives when its record does not say.
const MONITOR_MAX_MS: u64 = 60 * 60 * 1000;
const MONITOR_DEFAULT_MS: u64 = 5 * 60 * 1000;

/// How the tool result of a Monitor start begins ("Monitor started (task b1, expires in 15m …").
const MONITOR_STARTED: &str = "Monitor started (task ";

/// The longest task id taken from a notification or a tool result.
const MAX_TASK_ID: usize = 128;
/// The most of a completed agent's `<result>` kept for its verdict: its end, where a reviewer
/// writes its verdict line (SPEC-633 RRE-002).
pub const MAX_REPORT_TAIL: usize = 4096;

/// How the `<note>` of a background agent's notification says, in Claude Code 2.1.292's words
/// (lower case, single spaces), that the agent stopped with background work of its own still
/// running: "This agent stopped with background work of its own still running. It may resume on
/// its own when that work completes or reports, and the same task-id notifies again if it does;
/// the result below may be interim." Its final note says it stopped "with no live background
/// children of its own" and matches neither (SPEC-079 BGW-006).
const RESUMABLE_NOTE_MARKS: [&str; 2] = [
    "stopped with background work of its own still running",
    "the result below may be interim",
];

/// Normalizes one Claude Code transcript line.
#[must_use]
pub fn observe_line(line: &str) -> Vec<Observed> {
    observe_versioned(line).0
}

/// [`observe_line`], and the Claude Code version the record names when it is one of the
/// session's own thread. Claude Code writes its version on every such record, so a session
/// resumed with nothing typed (it redoes an interrupted turn by itself) names the version it
/// runs with its first line, long before its next prompt record (SPEC-461 CCM-011). A
/// sub-agent's record names nothing for the session.
#[must_use]
pub fn observe_versioned(line: &str) -> (Vec<Observed>, Option<String>) {
    let Some(record) = parse_object(line) else {
        return (vec![Observed::Malformed], None);
    };
    let observed = match str_of(&record, "type") {
        Some("user") => observe_user(&record),
        Some("assistant") => observe_assistant(&record),
        Some("attachment") => observe_attachment(&record),
        Some("system") => observe_system(&record),
        Some("queue-operation") => observe_queue(&record),
        Some(_) => Vec::new(),
        None => return (vec![Observed::Malformed], None),
    };
    let version = if bool_of(&record, "isSidechain") {
        None
    } else {
        owned_str(&record, "version")
    };
    (observed, version)
}

/// The model a request of the session's own thread asked for, when `line` is the record Claude
/// Code writes before each request (`api-request`, Claude Code 2.1.325; its `params` name the
/// model, as an object or as JSON text). A refusal's own record names no model
/// (`"model":"<synthetic>"`), so this record is what says which model was refused: a person can
/// switch the model inside a session (`/model`), which no launch argument shows (SPEC-493
/// MDL-002). `None` for any other record, for a sub-agent's request (`agentId`) and for a
/// Claude Code that writes no such record.
#[must_use]
pub fn requested_model(line: &str) -> Option<String> {
    // Most lines are not this record: no parse for them.
    if !line.contains("api-request") {
        return None;
    }
    let record = parse_object(line)?;
    if str_of(&record, "type") != Some("api-request") || record.contains_key("agentId") {
        return None;
    }
    let model = match record.get("params")? {
        Value::Object(params) => owned_str(params, "model"),
        Value::String(text) => owned_str(&parse_object(text)?, "model"),
        _ => None,
    };
    model.filter(|model| !model.is_empty())
}

/// When a transcript line was recorded (its top-level `timestamp`), if it says. Records Claude
/// Code writes about the session itself (`last-prompt`, `mode`, …) carry no time.
#[must_use]
pub fn record_time(line: &str) -> Option<Timestamp> {
    parse_object(line)
        .as_ref()
        .and_then(|record| str_of(record, "timestamp"))
        .and_then(parse_rfc3339)
}

/// What a `queue-operation` record says happened to Claude Code's queue (SPEC-471 CCQ-001).
/// Claude Code 2.1.322 writes one when a prompt entered while a turn runs, or a notification of
/// its own, is put into the queue (`enqueue`, with its text), handed on to a turn of its own
/// once the running turn ended (`dequeue`, nothing else), or taken out without one: into the
/// running turn at a tool result, to another agent, dropped (`remove`, with a `reason`), or
/// back into the prompt box (`popAll`, `popOne`). The record carries no `isSidechain` and no
/// `version`: it is written to the session's own file only. An operation not known here is
/// read as nothing.
fn observe_queue(record: &Map<String, Value>) -> Vec<Observed> {
    // A notification of Claude Code's own: some it never takes out (SPEC-493 DEF-001).
    let notice = str_of(record, "content")
        .is_some_and(|text| text.trim_start().starts_with("<task-notification>"));
    let change = match (str_of(record, "operation"), notice) {
        (Some("enqueue"), false) => QueueChange::Added,
        (Some("enqueue"), true) => QueueChange::Notice,
        (Some("dequeue"), _) => QueueChange::HandedOn,
        (Some("remove" | "popAll" | "popOne"), false) => QueueChange::Taken,
        (Some("remove" | "popAll" | "popOne"), true) => QueueChange::NoticeTaken,
        _ => return Vec::new(),
    };
    let at = str_of(record, "timestamp").and_then(parse_rfc3339);
    vec![Observed::Queue { change, at }]
}

/// The conversation's last goal status and the condition Claude can restore from it.
///
/// Scans the complete records present when opened, with the live watch's line limit.
/// The condition is present only for an open goal on the conversation's main thread.
///
/// # Errors
/// File metadata or read errors.
pub fn last_goal(file: std::fs::File) -> std::io::Result<Option<(GoalOutcome, Option<String>)>> {
    use std::io::{BufRead as _, BufReader, Read as _};
    let size = file.metadata()?.len();
    let mut reader = BufReader::new(file.take(size));
    let limit = crate::tail::DEFAULT_MAX_LINE_BYTES as u64 + 1;
    let mut line = Vec::new();
    let mut last = None;
    loop {
        line.clear();
        if (&mut reader).take(limit).read_until(b'\n', &mut line)? == 0 {
            return Ok(last);
        }
        if !line.ends_with(b"\n") {
            reader.skip_until(b'\n')?;
            continue;
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            continue;
        };
        if !text.contains("\"goal_status\"") {
            continue;
        }
        if let Some(record) = parse_object(text)
            && str_of(&record, "type") == Some("attachment")
            && let [Observed::Goal { outcome, .. }] = observe_attachment(&record).as_slice()
        {
            let condition = match outcome {
                GoalOutcome::Set | GoalOutcome::NotMet => {
                    obj_of(&record, "attachment").and_then(|goal| owned_str(goal, "condition"))
                }
                GoalOutcome::Met | GoalOutcome::Failed | GoalOutcome::Cleared => None,
            };
            last = Some((*outcome, condition));
        }
    }
}

/// The session goal's state from a `goal_status` attachment (see the module docs).
fn observe_attachment(record: &Map<String, Value>) -> Vec<Observed> {
    let Some(attachment) = obj_of(record, "attachment") else {
        return Vec::new();
    };
    if bool_of(record, "isSidechain") {
        return Vec::new();
    }
    // A notification delivered while the agent works (SPEC-079 BGW-002).
    if str_of(attachment, "type") == Some("queued_command") {
        let at = str_of(record, "timestamp").and_then(parse_rfc3339);
        let own = from_notification(attachment);
        return str_of(attachment, "prompt")
            .map_or_else(Vec::new, |prompt| background_notified(prompt, at, own));
    }
    if str_of(attachment, "type") != Some("goal_status") {
        return Vec::new();
    }
    let met = bool_of(attachment, "met");
    let outcome = if bool_of(attachment, "sentinel") {
        if met {
            GoalOutcome::Cleared
        } else {
            GoalOutcome::Set
        }
    } else if met {
        GoalOutcome::Met
    } else if bool_of(attachment, "failed") {
        GoalOutcome::Failed
    } else {
        GoalOutcome::NotMet
    };
    let at = str_of(record, "timestamp").and_then(parse_rfc3339);
    vec![Observed::Goal { outcome, at }]
}

/// What a turn record says the session still waits for: its background agents
/// (`pendingBackgroundAgentCount`) and its dynamic workflows (`pendingWorkflowCount`, SPEC-486
/// WFL-003), which wake it the same way. `None` when it names neither.
fn pending_background(record: &Map<String, Value>) -> Option<u32> {
    let count = |key| u64_of(record, key).and_then(|n| u32::try_from(n).ok());
    match (
        count("pendingBackgroundAgentCount"),
        count("pendingWorkflowCount"),
    ) {
        (None, None) => None,
        (agents, workflows) => Some(agents.unwrap_or(0).saturating_add(workflows.unwrap_or(0))),
    }
}

/// The record Claude Code writes when a turn closes. `stop_hook_summary` is not one: it is also
/// written when a Stop hook blocks (a goal not met, a notice) and the turn goes on.
fn observe_system(record: &Map<String, Value>) -> Vec<Observed> {
    if bool_of(record, "isSidechain") {
        return Vec::new();
    }
    if str_of(record, "subtype") == Some("informational")
        && let Some(retry) = str_of(record, "content").and_then(goal_retry)
    {
        return vec![retry];
    }
    match str_of(record, "subtype") {
        Some("turn_duration") => vec![Observed::TurnEnded {
            background_agents: pending_background(record),
            at: str_of(record, "timestamp").and_then(parse_rfc3339),
            duration_ms: u64_of(record, "durationMs"),
        }],
        Some("compact_boundary") => vec![Observed::Compacted],
        _ if str_of(record, "content").is_some_and(|c| c.contains(COMPACT_ERROR_TEXT)) => {
            vec![Observed::CompactFailed]
        }
        _ => Vec::new(),
    }
}

/// Claude Code's goal notice after a turn an error ended (SPEC-333): a retry it armed, retries
/// it spent, or a pause on an API error it does not retry.
fn goal_retry(content: &str) -> Option<Observed> {
    let mut parts = content.split(NOTICE_SEPARATOR);
    let head = parts.next()?;
    let cause = parts.next()?;
    let armed = content.starts_with(GOAL_RETRY_ARMED);
    if armed {
        parts.next()?.starts_with("retrying in ").then_some(())?;
    } else {
        let spent = head.starts_with(GOAL_RETRIES_SPENT) && head.ends_with(" automatic retries");
        let paused = content.starts_with(GOAL_PAUSED) && API_PAUSE_CAUSES.contains(&cause);
        (spent || paused).then_some(())?;
    }
    let notice = format!("{head}{NOTICE_SEPARATOR}{cause}");
    Some(Observed::GoalRetry {
        armed,
        notice: shorten(&notice, GOAL_NOTICE_BYTES),
    })
}

/// A user record that carries a failed compaction's error output, not a prompt.
fn compact_failed(message: &Map<String, Value>) -> bool {
    let text = message_text(message);
    text.trim_start().starts_with(LOCAL_COMMAND_STDERR) && text.contains(COMPACT_ERROR_TEXT)
}

/// An error record that says the prompt is too long for the model's context (#213).
/// Only error records are asked, so an agent's answer that quotes the words is not one.
fn prompt_too_long(record: &Map<String, Value>, text: &str) -> bool {
    let says = |value: &str| {
        let lower = value.to_lowercase();
        PROMPT_TOO_LONG_MARKS
            .iter()
            .any(|mark| lower.contains(mark))
    };
    says(text)
        || ["errorDetails", "apiError"]
            .iter()
            .any(|key| str_of(record, key).is_some_and(says))
}

fn observe_user(record: &Map<String, Value>) -> Vec<Observed> {
    let Some(message) = obj_of(record, "message") else {
        return vec![Observed::Malformed];
    };
    if bool_of(record, "isSidechain") || bool_of(record, "isMeta") {
        return Vec::new();
    }
    if !is_prompt(message) {
        let mut out = background_started(record, message);
        // Where Claude Code takes what waits in its queue into the turn (SPEC-493 DEF-001).
        if let Some(Value::Array(blocks)) = message.get("content")
            && blocks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        {
            out.push(Observed::Queue {
                change: QueueChange::ToolResult,
                at: str_of(record, "timestamp").and_then(parse_rfc3339),
            });
        }
        return out;
    }
    if compact_failed(message) {
        return vec![Observed::CompactFailed];
    }
    let at = str_of(record, "timestamp").and_then(parse_rfc3339);
    let text = message_text(message);
    let session = owned_str(record, "sessionId").map(|session_id| Observed::SessionMeta {
        session_id,
        cwd: owned_str(record, "cwd"),
        model: None,
        version: owned_str(record, "version"),
    });
    // A record Claude Code writes for itself starts no turn: an idle compaction's summary made a
    // finished task read Working for good (SPEC-085 STT-001).
    if own_record(record, &text) {
        return session.into_iter().collect();
    }
    // A notification Claude Code writes for the transcript only (`queueTranscriptOnly`: a
    // resumed process's "Background workflow … didn't finish before the previous session
    // ended") starts no turn and asks the model nothing; what it says ended did (SPEC-486).
    if bool_of(record, "queueTranscriptOnly") {
        let mut out = background_notified(&text, at, from_notification(record));
        out.extend(session);
        // Claude Code hands it on from its queue like a prompt (`enqueue`, `dequeue`): the
        // hand-over ends here, with no turn.
        out.push(Observed::Queue {
            change: QueueChange::Written,
            at,
        });
        return out;
    }
    let turn = if is_interrupt(message) {
        Observed::TurnInterrupted { at }
    } else {
        Observed::UserTurn {
            at,
            wake: text.trim_start().starts_with("<task-notification>"),
        }
    };
    // A wake-up prompt says which background work ended.
    let mut out = background_notified(&text, at, from_notification(record));
    out.extend(session);
    out.push(turn);
    out
}

/// A user record with text that Claude Code wrote for itself, not a prompt for the model
/// (SPEC-085 STT-001): the summary a compaction continues from (`isCompactSummary`, shown in the
/// transcript only), a command's echo and output ([`OWN_RECORD_TAGS`]), or the compaction command
/// as typed (`/compact`, written before the compaction runs; no turn follows it, STT-005).
fn own_record(record: &Map<String, Value>, text: &str) -> bool {
    let text = text.trim_start();
    bool_of(record, "isCompactSummary")
        || bool_of(record, "isVisibleInTranscriptOnly")
        || OWN_RECORD_TAGS.iter().any(|tag| text.starts_with(tag))
        || yulius_domain::harness::is_compact_command(text)
}

/// A tool result that started background work the session is woken by (SPEC-079 BGW-002): a
/// Monitor stream (its text "Monitor started (task …", `toolUseResult` `{taskId, timeoutMs}`), a
/// background agent (`{status: "async_launched", agentId}`) or a dynamic workflow (`{status:
/// "async_launched", taskType: "local_workflow", taskId, runId}`, SPEC-486 WFL-003), which also
/// names its run.
fn background_started(record: &Map<String, Value>, message: &Map<String, Value>) -> Vec<Observed> {
    let Some(result) = obj_of(record, "toolUseResult") else {
        return Vec::new();
    };
    let task_id =
        |key| owned_str(result, key).filter(|id| !id.is_empty() && id.len() <= MAX_TASK_ID);
    let at = str_of(record, "timestamp").and_then(parse_rfc3339);
    let launched = str_of(result, "status") == Some("async_launched");
    let mut out = Vec::new();
    let started = if launched && str_of(result, "taskType") == Some("local_workflow") {
        let Some(task) = task_id("taskId") else {
            return out;
        };
        if let Some(run) = owned_str(result, "runId").filter(|run| is_run_id(run)) {
            out.push(Observed::WorkflowLaunched {
                task: task.clone(),
                run,
            });
        }
        Some((task, true, None))
    } else if launched {
        task_id("agentId").map(|id| (id, true, None))
    } else if tool_result_text(message).contains(MONITOR_STARTED) {
        let ms = u64_of(result, "timeoutMs").unwrap_or(MONITOR_DEFAULT_MS);
        task_id("taskId").map(|id| (id, false, Some(ms.min(MONITOR_MAX_MS))))
    } else {
        None
    };
    if let Some((id, agent, expires_in_ms)) = started {
        out.push(Observed::BackgroundStarted {
            id,
            agent,
            expires_in_ms,
            at,
        });
    }
    out
}

/// Whether `run` is a workflow run id as Claude Code writes one (`wf_3ebabdca-a5a`): short, and
/// only letters, digits, `_` and `-`. It is later named in a prompt, so nothing else passes.
fn is_run_id(run: &str) -> bool {
    !run.is_empty()
        && run.len() <= MAX_TASK_ID
        && run
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The text of a user line's tool results (string content or their text blocks).
fn tool_result_text(message: &Map<String, Value>) -> String {
    let Some(Value::Array(blocks)) = message.get("content") else {
        return String::new();
    };
    let mut out = String::new();
    for block in blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
    {
        match block.get("content") {
            Some(Value::String(text)) => out.push_str(text),
            Some(Value::Array(parts)) => {
                for text in parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                {
                    out.push_str(text);
                }
            }
            _ => {}
        }
    }
    out
}

/// What the `<task-notification>` blocks of `text` say of background work: a block with a
/// `<status>` (completed, failed, stopped) or a Monitor's expiry event ends it, unless its note
/// says the agent stopped with background work of its own still running, which resumes by itself
/// (SPEC-079 BGW-006). A Monitor's other events leave it running. When Claude Code wrote the
/// text as its own notification (`own`), a completed agent's `<result>` is also its report
/// ([`notified_report`], SPEC-633 RRE-002).
fn background_notified(text: &str, at: Option<Timestamp>, own: bool) -> Vec<Observed> {
    let mut out = Vec::new();
    if let Some((agent_id, report)) = notified_report(text).filter(|_| own) {
        out.push(Observed::SubagentReported {
            agent_id,
            report: report_tail(report).to_owned(),
            at,
        });
    }
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        let after = &rest[start + OPEN.len()..];
        let (block, next) = after.split_once(CLOSE).unwrap_or((after, ""));
        rest = next;
        let id = block
            .split_once("<task-id>")
            .and_then(|(_, tail)| tail.split_once("</task-id>"))
            .map(|(id, _)| id.trim())
            .filter(|id| !id.is_empty() && id.len() <= MAX_TASK_ID);
        let Some(id) = id.map(str::to_owned) else {
            continue;
        };
        let status = block.contains("<status>");
        if status && stopped_with_own_work(block) {
            out.push(Observed::BackgroundResumable { id });
        } else if status || block.contains("[Monitor expired") {
            out.push(Observed::BackgroundEnded { id });
        }
    }
    out
}

/// The `<task-notification>` tags Claude Code wraps a background task's news in.
const OPEN: &str = "<task-notification>";
const CLOSE: &str = "</task-notification>";

/// Whether a user record, or a `queued_command` attachment, is Claude Code's own notification
/// (`origin.kind`; every real one carries it since 2.1.292), not a prompt quoting one.
fn from_notification(record: &Map<String, Value>) -> bool {
    obj_of(record, "origin").and_then(|origin| str_of(origin, "kind")) == Some("task-notification")
}

/// The agent id and report of `text` when it is exactly one notification of a `completed`
/// agent with a non-empty, final `<result>`. Its id and status are read before the result, which is
/// the agent's own text and may quote any tag; the result runs to the last closing result tag.
fn notified_report(text: &str) -> Option<(String, &str)> {
    let body = text.trim().strip_prefix(OPEN)?.strip_suffix(CLOSE)?;
    let (head, tail) = body.split_once("<result>")?;
    let tag = |name: &str| {
        head.split_once(&format!("<{name}>"))
            .and_then(|(_, rest)| rest.split_once(&format!("</{name}>")))
            .map(|(value, _)| value.trim())
    };
    // An agent that stopped with work of its own running resumes: its result is interim.
    if tag("status")? != "completed" || stopped_with_own_work(head) {
        return None;
    }
    let id = tag("task-id").filter(|id| !id.is_empty() && id.len() <= MAX_TASK_ID)?;
    let (result, _) = tail.rsplit_once("</result>")?;
    (!result.trim().is_empty()).then(|| (id.to_owned(), result))
}

/// The last [`MAX_REPORT_TAIL`] bytes of `report`, cut at a character boundary.
fn report_tail(report: &str) -> &str {
    let mut start = report.len().saturating_sub(MAX_REPORT_TAIL);
    while !report.is_char_boundary(start) {
        start += 1;
    }
    &report[start..]
}

/// Whether a notification block's `<note>` says the agent stopped with background work of its own
/// still running ([`RESUMABLE_NOTE_MARKS`], any case and line breaks). Only notes before the
/// `<result>` count: the result is the agent's own text, which may quote anything.
fn stopped_with_own_work(block: &str) -> bool {
    let mut head = block.split_once("<result>").map_or(block, |(head, _)| head);
    while let Some((note, tail)) = head
        .split_once("<note>")
        .and_then(|(_, tail)| tail.split_once("</note>"))
    {
        let note = note
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if RESUMABLE_NOTE_MARKS.iter().any(|mark| note.contains(mark)) {
            return true;
        }
        head = tail;
    }
    false
}

/// A user line that only says the person interrupted the turn ([`INTERRUPT_MARKERS`]).
fn is_interrupt(message: &Map<String, Value>) -> bool {
    let marker = |text: &str| INTERRUPT_MARKERS.contains(&text.trim());
    match message.get("content") {
        Some(Value::String(text)) => marker(text),
        Some(Value::Array(blocks)) => {
            let mut texts = blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str));
            texts.next().is_some_and(marker) && texts.next().is_none()
        }
        _ => false,
    }
}

/// A user message is a prompt when it has text (string content or a text block), not only
/// tool results.
fn is_prompt(message: &Map<String, Value>) -> bool {
    match message.get("content") {
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .any(|b| b.get("type").and_then(Value::as_str) == Some("text")),
        _ => false,
    }
}

fn observe_assistant(record: &Map<String, Value>) -> Vec<Observed> {
    let Some(message) = obj_of(record, "message") else {
        return vec![Observed::Malformed];
    };
    let is_error =
        bool_of(record, "isApiErrorMessage") || record.get("error").is_some_and(|e| !e.is_null());
    if is_error {
        let text = message_text(message);
        let at = str_of(record, "timestamp").and_then(parse_rfc3339);
        if let Some(limit) = structured_limit(record, &text) {
            return vec![recorded_at(limit, at)];
        }
        // A sub-agent shares the session's credential, so its refusal is the session's too.
        if access_lost(record, &text) {
            let message = if text.trim().is_empty() {
                "the subscription's access was refused"
            } else {
                text.trim()
            };
            return vec![Observed::AccessLost {
                message: shorten(message, LIMIT_MESSAGE_BYTES),
                at,
            }];
        }
        if prompt_too_long(record, &text) {
            // A sub-agent's full context is its own; the session goes on.
            return if bool_of(record, "isSidechain") {
                Vec::new()
            } else {
                vec![Observed::ContextFull]
            };
        }
        if let Some(limit) = limit_signal(&text) {
            return vec![recorded_at(limit, at)];
        }
        return u64_of(record, "apiErrorStatus")
            .filter(|status| REFUSED_STATUSES.contains(status))
            .and_then(|status| u16::try_from(status).ok())
            .map(|status| Observed::ApiRefused {
                status,
                message: shorten(text.trim(), LIMIT_MESSAGE_BYTES),
                at,
            })
            .into_iter()
            .collect();
    }
    let model = str_of(message, "model")
        .filter(|model| *model != SYNTHETIC_MODEL)
        .map(|model| shorten(model, MODEL_NAME_BYTES));
    let mut out = Vec::new();
    if let Some(message_id) = owned_str(message, "id") {
        out.push(Observed::AssistantMessage {
            message_id,
            model,
            usage: obj_of(message, "usage").map_or(TokenUsage::UNKNOWN, usage_of),
        });
    }
    if str_of(message, "stop_reason") == Some("end_turn") {
        out.push(Observed::TurnComplete {
            duration_ms: None,
            at: (!bool_of(record, "isSidechain"))
                .then(|| str_of(record, "timestamp").and_then(parse_rfc3339))
                .flatten(),
        });
    } else if !bool_of(record, "isSidechain")
        && owned_str(message, "model").as_deref() != Some(SYNTHETIC_MODEL)
    {
        // A sub-agent's lines (sidechain) and the lines Claude Code writes itself ("No response
        // requested.", `<synthetic>`, `stop_sequence`) are not the session's work.
        out.push(Observed::AgentWork {
            at: str_of(record, "timestamp").and_then(parse_rfc3339),
        });
    }
    out
}

fn usage_of(usage: &Map<String, Value>) -> TokenUsage {
    TokenUsage {
        input: u64_of(usage, "input_tokens"),
        output: u64_of(usage, "output_tokens"),
        cache_read: u64_of(usage, "cache_read_input_tokens"),
        cache_write: u64_of(usage, "cache_creation_input_tokens"),
    }
}

/// Text of a message: string content or its text blocks joined by newlines.
fn message_text(message: &Map<String, Value>) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A limit observation with the time its record was written.
fn recorded_at(limit: Observed, when: Option<Timestamp>) -> Observed {
    match limit {
        Observed::LimitReached {
            resets_at,
            message,
            window_minutes,
            scope,
            ..
        } => Observed::LimitReached {
            resets_at,
            message,
            window_minutes,
            scope,
            at: when,
        },
        other => other,
    }
}

/// Recognizes the usage-limit error record of Claude Code 2.1.x by its structure, whatever its
/// wording ("You've hit your session limit · resets 10:20am"): `apiError: "usage_limit_reached"`
/// or a `rejected` rate-limit status, with `resetsAt` (epoch seconds) in
/// `apiErrorParams.rate_limit_info` or `quotaLimits`; and the refusal of a model for its usage
/// credits ([`CREDITS_API_ERROR`]), which is that model's limit also when the record names no
/// window (SPEC-464).
fn structured_limit(record: &Map<String, Value>, text: &str) -> Option<Observed> {
    let info = obj_of(record, "apiErrorParams")
        .and_then(|params| obj_of(params, "rate_limit_info"))
        .or_else(|| obj_of(record, "quotaLimits"));
    let rejected = info.and_then(|i| str_of(i, "status")) == Some("rejected");
    let api_error = str_of(record, "apiError");
    let credits = api_error == Some(CREDITS_API_ERROR);
    if api_error != Some(USAGE_LIMIT_API_ERROR) && !credits && !rejected {
        return None;
    }
    let kind = info.and_then(|i| str_of(i, "rateLimitType"));
    // What the record's claim binds, its window and its reset, by the rule the usage probe
    // reads a refused response with (`ReportedLimit::of_refusal`): a credits refusal is the
    // model's whichever window the response claimed, and only the allowance's own reset says
    // when the model runs again.
    let claimed = info
        .and_then(|i| i.get("resetsAt"))
        .and_then(Value::as_i64)
        .and_then(from_epoch_seconds);
    let limit = ReportedLimit::of_refusal(kind, credits, claimed);
    let (scope, resets_at) = (limit.scope, limit.resets_at);
    let window_minutes = limit.window_minutes.or_else(|| {
        window_of_text(&text.to_lowercase())
            .filter(|_| !credits || kind == Some(CREDITS_ALLOWANCE_CLAIM))
    });
    let message = if text.trim().is_empty() {
        "usage limit reached"
    } else {
        text.trim()
    };
    Some(Observed::LimitReached {
        resets_at,
        message: shorten(message, LIMIT_MESSAGE_BYTES),
        window_minutes,
        scope,
        at: None,
    })
}

/// Whether an API error record says the session's credential no longer works: by its `error`
/// code, its HTTP status (`apiErrorStatus`) or, for records with text only, its wording.
fn access_lost(record: &Map<String, Value>, text: &str) -> bool {
    if str_of(record, "error").is_some_and(|e| ACCESS_ERRORS.contains(&e))
        || u64_of(record, "apiErrorStatus").is_some_and(|s| ACCESS_STATUSES.contains(&s))
    {
        return true;
    }
    let lower = text.to_lowercase();
    ACCESS_PHRASES.iter().any(|p| lower.contains(p))
}

/// Recognizes Claude usage-limit error text such as `Claude AI usage limit reached|1760000000`
/// (epoch seconds after `|`) or `5-hour limit reached ∙ resets 3pm` (no absolute time), and the
/// text of a refusal for usage credits ([`CREDITS_PHRASES`]): the model's when the text names
/// the model or a way to another one ([`MODEL_PHRASES`]), else the subscription's.
fn limit_signal(text: &str) -> Option<Observed> {
    let lower = text.to_lowercase();
    if CREDITS_PHRASES.iter().any(|p| lower.contains(p)) {
        let scope = if MODEL_PHRASES.iter().any(|p| lower.contains(p)) {
            LimitScope::Model(None)
        } else {
            LimitScope::Account
        };
        return Some(Observed::LimitReached {
            resets_at: None,
            message: shorten(text.trim(), LIMIT_MESSAGE_BYTES),
            window_minutes: None,
            scope,
            at: None,
        });
    }
    if !LIMIT_PHRASES.iter().any(|p| lower.contains(p)) {
        return None;
    }
    let (human, resets_at) = match text.split_once('|') {
        Some((human, rest)) => {
            let digits: String = rest
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            let resets_at = digits.parse::<i64>().ok().and_then(from_epoch_seconds);
            (human, resets_at)
        }
        None => (text, None),
    };
    Some(Observed::LimitReached {
        resets_at,
        message: shorten(human.trim(), LIMIT_MESSAGE_BYTES),
        window_minutes: window_of_text(&lower),
        scope: LimitScope::Account,
        at: None,
    })
}

/// Reads a Claude Code transcript into the IR.
///
#[cfg(test)]
mod tests {
    use yulius_domain::time::Timestamp;
    use yulius_domain::usage::ModelFamily;

    /// Deterministic xorshift generator for randomized tests (no extra dependency).
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, bound: usize) -> usize {
            usize::try_from(self.next() % u64::try_from(bound.max(1)).unwrap_or(1)).unwrap_or(0)
        }

        /// Text made of `pieces`, random bytes (lossy UTF-8) and multi-byte characters.
        fn text(&mut self, pieces: &[&str], max_parts: usize) -> String {
            let mut out = String::new();
            for _ in 0..self.below(max_parts + 1) {
                match self.below(10) {
                    0 => {
                        let bytes: Vec<u8> = (0..self.below(8))
                            .map(|_| (self.next() & 0xff) as u8)
                            .collect();
                        out.push_str(&String::from_utf8_lossy(&bytes));
                    }
                    1 => out
                        .push_str(["é", "😀", "\u{0}", "\r", "\t", "ﬀ", "\u{200b}"][self.below(7)]),
                    _ => out.push_str(pieces[self.below(pieces.len())]),
                }
            }
            out
        }
    }

    /// Randomized transcript lines (#76): the observer never panics on malformed records.
    #[test]
    fn random_transcript_lines_never_panic() {
        let pieces = [
            "{",
            "}",
            "[",
            "]",
            ",",
            ":",
            "\"type\"",
            "\"assistant\"",
            "\"user\"",
            "\"message\"",
            "\"usage\"",
            "\"input_tokens\"",
            "\"output_tokens\"",
            "\"stop_reason\"",
            "\"end_turn\"",
            "\"isApiErrorMessage\"",
            "true",
            "false",
            "null",
            "\"apiError\"",
            "\"usage_limit_reached\"",
            "\"rate_limit_info\"",
            "\"resetsAt\"",
            "1760000000",
            "-1",
            "1e400",
            "\"rateLimitType\"",
            "\"five_hour\"",
            "\"content\"",
            "\"text\"",
            "\"session limit · resets 3pm\"",
            "\"timestamp\"",
            "\"2026-10-09T10:00:00Z\"",
            "\"attachment\"",
            "\"goal_status\"",
            "\"met\"",
            "\"sentinel\"",
            "\"failed\"",
            "\"system\"",
            "\"subtype\"",
            "\"turn_duration\"",
            "\"stop_hook_summary\"",
        ];
        let mut rng = Rng(0x0dd5_eed5_cafe_f00d);
        for _ in 0..6_000 {
            let line = rng.text(&pieces, 30);
            let _ = observe_line(&line);
        }
    }

    use super::*;

    #[test]
    fn limit_text_with_and_without_epoch() {
        assert_eq!(
            limit_signal("Claude AI usage limit reached|1760000000"),
            Some(Observed::LimitReached {
                resets_at: Some(Timestamp(1_760_000_000_000)),
                message: "Claude AI usage limit reached".into(),
                window_minutes: None,
                scope: LimitScope::Account,
                at: None,
            })
        );
        assert_eq!(
            limit_signal("5-hour limit reached ∙ resets 3pm"),
            Some(Observed::LimitReached {
                resets_at: None,
                message: "5-hour limit reached ∙ resets 3pm".into(),
                window_minutes: Some(300),
                scope: LimitScope::Account,
                at: None,
            })
        );
        assert_eq!(limit_signal("API Error: 500 internal server error"), None);
        assert_eq!(
            limit_signal("You've hit your session limit · resets 10:20am (Europe/Berlin)"),
            Some(Observed::LimitReached {
                resets_at: None,
                message: "You've hit your session limit · resets 10:20am (Europe/Berlin)".into(),
                window_minutes: Some(300),
                scope: LimitScope::Account,
                at: None,
            })
        );
        assert_eq!(
            limit_signal("You've hit your weekly limit · resets Oct 12"),
            Some(Observed::LimitReached {
                resets_at: None,
                message: "You've hit your weekly limit · resets Oct 12".into(),
                window_minutes: Some(10080),
                scope: LimitScope::Account,
                at: None,
            })
        );
    }

    /// TSK-014: `goal_status` attachments map to the goal's outcome whatever their wording;
    /// other attachments, sidechain goals and attachments without a body are ignored.
    #[test]
    fn goal_status_attachments() {
        let goal = |body: &str| {
            observe_line(&format!(
                r#"{{"type":"attachment","isSidechain":false,"attachment":{body}}}"#
            ))
        };
        let outcome = |o| {
            vec![Observed::Goal {
                outcome: o,
                at: None,
            }]
        };
        assert_eq!(
            goal(r#"{"type":"goal_status","met":false,"sentinel":true,"condition":"c"}"#),
            outcome(GoalOutcome::Set)
        );
        assert_eq!(
            goal(r#"{"type":"goal_status","met":true,"sentinel":true,"condition":"c"}"#),
            outcome(GoalOutcome::Cleared)
        );
        assert_eq!(
            goal(r#"{"type":"goal_status","met":false,"condition":"c","reason":"r"}"#),
            outcome(GoalOutcome::NotMet)
        );
        assert_eq!(
            goal(r#"{"type":"goal_status","met":true,"condition":"c","iterations":1}"#),
            outcome(GoalOutcome::Met)
        );
        assert_eq!(
            goal(r#"{"type":"goal_status","met":false,"failed":true,"condition":"c"}"#),
            outcome(GoalOutcome::Failed)
        );
        // When Claude Code recorded it, so a prompt sent before the verdict is ordered by it
        // (SPEC-346 LPH-002).
        assert_eq!(
            observe_line(
                r#"{"type":"attachment","isSidechain":false,"timestamp":"2026-10-10T05:38:01.385Z","attachment":{"type":"goal_status","met":true,"condition":"c"}}"#
            ),
            vec![Observed::Goal {
                outcome: GoalOutcome::Met,
                at: Some(Timestamp(1_791_610_681_385))
            }]
        );
        assert!(goal(r#"{"type":"todo_reminder"}"#).is_empty());
        assert!(goal(r#""goal_status""#).is_empty());
        assert!(observe_line(r#"{"type":"attachment"}"#).is_empty());
        assert!(
            observe_line(
                r#"{"type":"attachment","isSidechain":true,"attachment":{"type":"goal_status","met":true}}"#
            )
            .is_empty()
        );
        assert_eq!(
            observe_line(
                r#"{"type":"system","subtype":"turn_duration","durationMs":5,"timestamp":"2026-10-10T05:38:01.385Z"}"#
            ),
            vec![Observed::TurnEnded {
                background_agents: None,
                at: Some(Timestamp(1_791_610_681_385)),
                duration_ms: Some(5),
            }]
        );
        assert!(observe_line(r#"{"type":"system","subtype":"away_summary"}"#).is_empty());
        assert_eq!(
            observe_line(
                r#"{"type":"user","timestamp":"2026-10-10T05:38:01.385Z","message":{"content":"go"}}"#
            ),
            vec![Observed::UserTurn {
                at: Some(Timestamp(1_791_610_681_385)),
                wake: false
            }]
        );
    }

    /// STA-001, STA-005 (SPEC-032): only `turn_duration` is a turn's true end and it carries the
    /// background agents Claude Code still waits for; `stop_hook_summary` is also written when a
    /// Stop hook blocks and the turn goes on, so it is no observation. Lines in the shapes of the
    /// transcripts of tasks #23 and #24 (Claude Code 2.1.292).
    #[test]
    fn a_turn_end_says_how_many_background_agents_are_pending() {
        let at = Some(Timestamp(1_791_610_681_385));
        let end = |extra: &str| {
            observe_line(&format!(
                r#"{{"type":"system","subtype":"turn_duration","durationMs":94387,"messageCount":953{extra}}}"#
            ))
        };
        assert_eq!(
            end(r#","pendingBackgroundAgentCount":1"#),
            vec![Observed::TurnEnded {
                background_agents: Some(1),
                at: None,
                duration_ms: Some(94_387),
            }]
        );
        assert_eq!(
            end(r#","pendingBackgroundAgentCount":0"#),
            vec![Observed::TurnEnded {
                background_agents: Some(0),
                at: None,
                duration_ms: Some(94_387),
            }]
        );
        assert_eq!(
            end(""),
            vec![Observed::TurnEnded {
                background_agents: None,
                at: None,
                duration_ms: Some(94_387),
            }],
            "an older CLI does not say"
        );
        assert_eq!(
            end(r#","pendingBackgroundAgentCount":"x""#),
            vec![Observed::TurnEnded {
                background_agents: None,
                at: None,
                duration_ms: Some(94_387),
            }]
        );
        assert!(
            observe_line(
                r#"{"type":"system","subtype":"stop_hook_summary","hookCount":1,"preventedContinuation":false,"hasOutput":true}"#
            )
            .is_empty(),
            "a blocked stop is not the end of the turn"
        );
        // An assistant line that is not the turn's end shows the agent works; its end does not.
        let assistant = |stop: &str, sidechain: bool| {
            observe_line(&format!(
                r#"{{"type":"assistant","isSidechain":{sidechain},"timestamp":"2026-10-10T05:38:01.385Z","message":{{"id":"m1","model":"claude-opus-5-5","role":"assistant","content":[],"stop_reason":{stop}}}}}"#
            ))
        };
        let work = |lines: Vec<Observed>| lines.contains(&Observed::AgentWork { at });
        assert!(work(assistant(r#""tool_use""#, false)));
        assert!(work(assistant("null", false)));
        assert!(!work(assistant(r#""end_turn""#, false)));
        // Claude Code's own synthetic line ("No response requested.") is not work.
        let synthetic = observe_line(
            r#"{"type":"assistant","isSidechain":false,"timestamp":"2026-10-10T05:38:01.385Z","message":{"id":"m2","model":"<synthetic>","role":"assistant","content":[{"type":"text","text":"No response requested."}],"stop_reason":"stop_sequence"}}"#,
        );
        assert!(
            !synthetic
                .iter()
                .any(|o| matches!(o, Observed::AgentWork { .. }))
        );
        // Nor an answer of the session: a resumed session that only says so has not worked
        // (SPEC-469).
        assert!(
            !synthetic
                .iter()
                .any(|o| matches!(o, Observed::TurnComplete { .. }))
        );
        assert!(
            assistant(r#""end_turn""#, false)
                .iter()
                .any(|o| matches!(o, Observed::TurnComplete { at: Some(_), .. }))
        );
        // A sub-agent's lines are not the session's turn.
        assert!(!work(assistant(r#""tool_use""#, true)));
    }

    /// SPEC-486 WFL-003: a dynamic workflow's launch (the Workflow tool's result) is background
    /// work by its task id and names its run. Shape of Claude Code 2.1.323's record, written in
    /// a run against a local stand-in API (synthetic).
    #[test]
    fn a_workflow_s_launch_is_background_work_and_names_its_run() {
        let at = Some(Timestamp(1_794_587_277_749));
        let launch = |tur: &str| {
            observe_line(&format!(
                r#"{{"type":"user","isSidechain":false,"timestamp":"2026-11-13T16:27:57.749Z","message":{{"role":"user","content":[{{"tool_use_id":"toolu_1","type":"tool_result","content":"Workflow launched in background. Task ID: wtx0s195j\nSummary: Three agents in a row"}}]}},"toolUseResult":{tur}}}"#
            ))
            .into_iter()
            // The tool result as the queue reads it is told elsewhere.
            .filter(|o| !matches!(o, Observed::Queue { change: QueueChange::ToolResult, .. }))
            .collect::<Vec<_>>()
        };
        let started = Observed::BackgroundStarted {
            id: "wtx0s195j".into(),
            agent: true,
            expires_in_ms: None,
            at,
        };
        assert_eq!(
            launch(
                r#"{"status":"async_launched","taskId":"wtx0s195j","taskType":"local_workflow","workflowName":"probe-wave-1","runId":"wf_13b2b557-e88","summary":"Three agents in a row","transcriptDir":"/h/p/s/subagents/workflows/wf_13b2b557-e88","scriptPath":"/h/p/s/workflows/scripts/probe-wave-1-wf_13b2b557-e88.js"}"#
            ),
            vec![
                Observed::WorkflowLaunched {
                    task: "wtx0s195j".into(),
                    run: "wf_13b2b557-e88".into(),
                },
                started.clone(),
            ]
        );
        // A run id that is not one (it would be named in a prompt) is not passed on; the launch
        // still counts as background work.
        for run in [
            r#""wf_1\"}) and rm -rf""#,
            r#""""#,
            "7",
            &format!("\"{}\"", "w".repeat(129)),
        ] {
            assert_eq!(
                launch(&format!(
                    r#"{{"status":"async_launched","taskId":"wtx0s195j","taskType":"local_workflow","runId":{run}}}"#
                )),
                vec![started.clone()],
                "{run}"
            );
        }
        assert_eq!(
            launch(r#"{"status":"async_launched","taskType":"local_workflow","runId":"wf_1"}"#),
            Vec::new(),
            "no task id: nothing would end it"
        );
        // A workflow sent to the cloud is another kind of task.
        assert_eq!(
            launch(r#"{"status":"remote_launched","taskId":"r1","taskType":"remote_agent"}"#),
            Vec::new()
        );
    }

    /// SPEC-486 WFL-003: the turn record counts the workflows the session still waits for with
    /// its background agents.
    #[test]
    fn a_turn_end_counts_the_pending_workflows() {
        let pending = |extra: &str| {
            let observed = observe_line(&format!(
                r#"{{"type":"system","subtype":"turn_duration","durationMs":169,"messageCount":18{extra}}}"#
            ));
            match observed.as_slice() {
                [
                    Observed::TurnEnded {
                        background_agents, ..
                    },
                ] => *background_agents,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(pending(r#","pendingWorkflowCount":1"#), Some(1));
        assert_eq!(
            pending(r#","pendingBackgroundAgentCount":2,"pendingWorkflowCount":1"#),
            Some(3)
        );
        assert_eq!(pending(r#","pendingWorkflowCount":"x""#), None);
        assert_eq!(pending(""), None);
    }

    /// SPEC-633 RRE-002: a background reviewer's completed notification (Claude Code 2.1.x, the
    /// shape of task #615's round 2, its texts shortened) gives the end of its result as its
    /// report beside the end of its background work; a failed, interim or result-less one gives
    /// no report. A long result keeps only its end, cut at a character boundary.
    #[test]
    fn a_completed_agent_notification_carries_its_report() {
        let text = |status: &str, note: &str, result: &str| {
            format!(
                "<task-notification>\n<task-id>ab61345c6b2894101</task-id>\n<tool-use-id>toolu_01PV</tool-use-id>\n<output-file>/tmp/tasks/ab61345c6b2894101.output</output-file>\n<status>{status}</status>\n<summary>Agent \"Independent review\" finished</summary>\n<note>{note}</note>\n{result}\n<usage><subagent_tokens>178269</subagent_tokens></usage>\n</task-notification>"
            )
        };
        let user = |text: &str| {
            observe_line(
                &serde_json::json!({"parentUuid": "p", "isSidechain": false, "promptId": "q",
                    "type": "user", "timestamp": "2026-11-23T12:16:08.248Z",
                    "message": {"role": "user", "content": text},
                    "origin": {"kind": "task-notification", "producer": "session-task"},
                    "promptSource": "system", "queueSkipAttachments": true})
                .to_string(),
            )
        };
        let notice = |status: &str, note: &str, result: &str| user(&text(status, note, result));
        let note = "A task-notification fires each time this agent stops with no live background \
                    children of its own. The user can send it another message and resume it, so \
                    the same task-id may notify more than once.";
        let at = parse_rfc3339("2026-11-23T12:16:08.248Z");
        let reports = |observed: &[Observed]| -> Vec<(String, String, Option<Timestamp>)> {
            observed
                .iter()
                .filter_map(|o| match o {
                    Observed::SubagentReported {
                        agent_id,
                        report,
                        at,
                    } => Some((agent_id.clone(), report.clone(), *at)),
                    _ => None,
                })
                .collect()
        };
        let done = notice(
            "completed",
            note,
            "<result># Review\n\n<status>failed</status> quoted\n\nVerdict: request changes</result>",
        );
        assert_eq!(
            reports(&done),
            [(
                "ab61345c6b2894101".to_owned(),
                "# Review\n\n<status>failed</status> quoted\n\nVerdict: request changes".to_owned(),
                at
            )]
        );
        assert!(done.contains(&Observed::BackgroundEnded {
            id: "ab61345c6b2894101".into()
        }));
        for other in [
            notice("failed", note, "<result>Verdict: approve</result>"),
            notice("completed", note, ""),
            notice("completed", note, "<result>  </result>"),
        ] {
            assert!(reports(&other).is_empty(), "{other:?}");
        }
        let long = format!(
            "<result>{}\nVerdict: approve</result>",
            "é".repeat(MAX_REPORT_TAIL)
        );
        let [(_, report, _)] = reports(&notice("completed", note, &long))
            .try_into()
            .unwrap_or_else(|o: Vec<_>| panic!("{o:?}"));
        assert!(report.len() <= MAX_REPORT_TAIL && report.ends_with("\nVerdict: approve"));
        // Review round 1: the agent's own result may quote the notification's tags. The report
        // runs to the record's last closing result tag, so its verdict is the agent's own.
        let quoting = "# Review of the parser\n\nIt splits at `</task-notification>` and \
                       `</result>`.\n\nVerdict: request changes";
        let sample = format!(
            "# Review\n\nA sample:\n{}\n\nVerdict: request changes",
            text("completed", note, "<result>Verdict: approve</result>")
        );
        for result in [quoting, sample.as_str()] {
            let observed = notice("completed", note, &format!("<result>{result}</result>"));
            assert_eq!(
                reports(&observed),
                [("ab61345c6b2894101".to_owned(), result.to_owned(), at)],
                "{result}"
            );
        }
        // A report comes only from Claude Code's own notification: a person's prompt quoting
        // one (no task-notification origin) still says the work ended, as before, but reports
        // nothing.
        let done = text("completed", note, "<result>Verdict: approve</result>");
        let typed = observe_line(
            &serde_json::json!({"parentUuid": "p", "isSidechain": false, "promptId": "q",
                "type": "user", "timestamp": "2026-11-23T12:20:00.000Z",
                "message": {"role": "user", "content": done}})
            .to_string(),
        );
        assert!(reports(&typed).is_empty(), "{typed:?}");
        // Delivered while the agent works (a queued command, 326 of 1303 real reports): the
        // record's time.
        let queued = observe_line(
            &serde_json::json!({"type": "attachment", "isSidechain": false,
                "timestamp": "2026-11-23T12:39:36.595Z",
                "attachment": {"type": "queued_command", "commandMode": "task-notification",
                    "origin": {"kind": "task-notification", "producer": "session-task"},
                    "prompt": done.clone(), "timestamp": "2026-11-23T12:39:36.580Z"}})
            .to_string(),
        );
        assert_eq!(
            queued,
            vec![
                Observed::SubagentReported {
                    agent_id: "ab61345c6b2894101".into(),
                    report: "Verdict: approve".into(),
                    at: parse_rfc3339("2026-11-23T12:39:36.595Z"),
                },
                Observed::BackgroundEnded {
                    id: "ab61345c6b2894101".into()
                }
            ]
        );
        let unmarked = observe_line(
            &serde_json::json!({"type": "attachment", "isSidechain": false,
                "timestamp": "2026-11-23T12:39:36.595Z",
                "attachment": {"type": "queued_command", "prompt": done}})
            .to_string(),
        );
        assert!(reports(&unmarked).is_empty(), "{unmarked:?}");
    }

    /// SPEC-486: what a resumed process writes about a workflow the ended process left
    /// unfinished is for the transcript only (`queueTranscriptOnly`): it ends that background
    /// work and starts no turn (Claude Code 2.1.323 asks the model nothing after it).
    #[test]
    fn a_transcript_only_notification_starts_no_turn() {
        let notice = |only: &str| {
            observe_line(
                &serde_json::json!({"parentUuid": "p", "isSidechain": false, "promptId": "q",
                    "type": "user", "timestamp": "2026-11-13T16:29:30.522Z",
                    "message": {"role": "user", "content": "<task-notification>\n<task-id>wb4g8gwer</task-id>\n<tool-use-id>toolu_1</tool-use-id>\n<status>stopped</status>\n<summary>Background workflow \"probe-wave-1\" (run wf_a3bd88b4-007) didn't finish before the previous session ended</summary>\n<note>No completion record was found for it in the previous session. To pick up where it left off, relaunch with Workflow({scriptPath, resumeFromRunId}) using the run id from the summary.</note>\n</task-notification>"},
                    "origin": {"kind": "task-notification"}, "promptSource": "system",
                    "queueSkipAttachments": true, only: true})
                .to_string(),
            )
        };
        let ended = Observed::BackgroundEnded {
            id: "wb4g8gwer".into(),
        };
        // It ends the old launch and the hand-over Claude Code's queue made of it.
        assert_eq!(
            notice("queueTranscriptOnly"),
            vec![
                ended.clone(),
                Observed::Queue {
                    change: QueueChange::Written,
                    at: Some(Timestamp(1_794_587_370_522)),
                }
            ]
        );
        // The same words as a wake-up of the session's thread do start a turn.
        assert_eq!(
            notice("otherKey"),
            vec![
                ended,
                Observed::UserTurn {
                    at: Some(Timestamp(1_794_587_370_522)),
                    wake: true,
                }
            ]
        );
    }

    /// SPEC-486 WFL-002: the record a workflow's agent gets when the limit refuses it, in its
    /// own file (`subagents/workflows/<run>/agent-<id>.jsonl`), reads as a limit with its
    /// reset. Shape of Claude Code 2.1.323's record (synthetic).
    #[test]
    fn a_workflow_agent_s_refusal_reads_as_a_limit_with_its_reset() {
        let observed = observe_line(
            r#"{"isSidechain":true,"agentId":"a8a9fc5f53c4dd2f4","type":"assistant","timestamp":"2026-11-13T16:27:59.360Z","message":{"id":"aa7cf6b7","model":"<synthetic>","role":"assistant","stop_reason":"stop_sequence","stop_sequence":"","type":"message","usage":{"input_tokens":0,"output_tokens":0},"content":[{"type":"text","text":"You've hit your 5-hour limit · resets 7:27pm (UTC)"}]},"apiError":"usage_limit_reached","apiErrorParams":{"rate_limit_info":{"status":"rejected","resetsAt":1794598079,"rateLimitType":"five_hour","overageStatus":"rejected","overageDisabledReason":"org_level_disabled","isUsingOverage":false}},"quotaLimits":{"status":"rejected","resetsAt":1794598079,"rateLimitType":"five_hour"},"error":"rate_limit","isApiErrorMessage":true,"apiErrorStatus":429,"version":"2.1.323"}"#,
        );
        match observed.as_slice() {
            [
                Observed::LimitReached {
                    resets_at,
                    window_minutes,
                    at,
                    ..
                },
            ] => {
                assert_eq!(*resets_at, Some(Timestamp(1_794_598_079_000)));
                assert_eq!(*window_minutes, Some(300));
                assert_eq!(*at, Some(Timestamp(1_794_587_279_360)));
            }
            other => panic!("{other:?}"),
        }
    }

    /// SPEC-079 BGW-002: a Monitor's start and a background agent's launch (their tool results'
    /// `toolUseResult`), and the task notifications that end them, as prompt or queued command.
    /// Shapes of the sandbox transcripts (Claude Code 2.1.292).
    #[test]
    fn background_launches_and_their_ends_are_observed() {
        let at = Some(Timestamp(1_791_610_681_385));
        let result = |tur: &str, sidechain: bool| {
            observe_line(&format!(
                r#"{{"type":"user","isSidechain":{sidechain},"timestamp":"2026-10-10T05:38:01.385Z","message":{{"role":"user","content":[{{"tool_use_id":"toolu_1","type":"tool_result","content":"Monitor started (task bppf4z917, expires in 15m unless the source ends first)"}}]}},"toolUseResult":{tur}}}"#
            ))
            .into_iter()
            // The tool result as the queue reads it is told elsewhere.
            .filter(|o| !matches!(o, Observed::Queue { change: QueueChange::ToolResult, .. }))
            .collect::<Vec<_>>()
        };
        assert_eq!(
            result(
                r#"{"taskId":"bppf4z917","timeoutMs":900000,"persistent":false}"#,
                false
            ),
            vec![Observed::BackgroundStarted {
                id: "bppf4z917".into(),
                agent: false,
                expires_in_ms: Some(900_000),
                at
            }]
        );
        assert_eq!(
            result(r#"{"taskId":"b1","timeoutMs":99999999}"#, false),
            vec![Observed::BackgroundStarted {
                id: "b1".into(),
                agent: false,
                expires_in_ms: Some(MONITOR_MAX_MS),
                at
            }],
            "capped"
        );
        assert_eq!(
            result(
                r#"{"isAsync":true,"status":"async_launched","agentId":"a4ed8aab8c9658147","description":"Review"}"#,
                false
            ),
            vec![Observed::BackgroundStarted {
                id: "a4ed8aab8c9658147".into(),
                agent: true,
                expires_in_ms: None,
                at
            }]
        );
        // No `timeoutMs`: Claude Code's default of 5 minutes.
        assert_eq!(
            result(r#"{"taskId":"b3"}"#, false),
            vec![Observed::BackgroundStarted {
                id: "b3".into(),
                agent: false,
                expires_in_ms: Some(MONITOR_DEFAULT_MS),
                at
            }]
        );
        // Another tool's result of the same shape is no Monitor.
        let other = observe_line(
            r#"{"type":"user","isSidechain":false,"message":{"role":"user","content":[{"tool_use_id":"t","type":"tool_result","content":"Scheduled."}]},"toolUseResult":{"taskId":"b4","timeoutMs":1000}}"#,
        );
        assert_eq!(
            other,
            [Observed::Queue {
                change: QueueChange::ToolResult,
                at: None
            }]
        );
        // A foreground agent's result, a plain tool result and a sub-agent's launch are none.
        assert!(result(r#"{"status":"completed","agentId":"a1"}"#, false).is_empty());
        assert!(result(r#"{"stdout":"","stderr":""}"#, false).is_empty());
        assert!(result(r#"{"taskId":"b2","timeoutMs":1000}"#, true).is_empty());

        let ended = |id: &str| Observed::BackgroundEnded { id: id.into() };
        let notification =
            |body: &str| format!("<task-notification>\n<task-id>{body}</task-notification>");
        let end = notification(
            "bppf4z917</task-id>\n<status>completed</status>\n<summary>Monitor \"cargo check\" stream ended</summary>\n",
        );
        let event = notification(
            "bx</task-id>\n<summary>Monitor event: \"ci\"</summary>\n<event>step 1 ok</event>\n",
        );
        let expired = notification(
            "b71u1sesi</task-id>\n<summary>Monitor event: \"wait\"</summary>\n<event>[Monitor expired after 10m with no events delivered.]</event>\n",
        );
        // A wake-up prompt: the end, then the prompt's turn.
        let prompt = observe_line(
            &serde_json::json!({"type": "user", "isSidechain": false,
                "timestamp": "2026-10-10T05:38:01.385Z",
                "message": {"role": "user", "content": format!("{end}\n{event}\n{expired}")}})
            .to_string(),
        );
        assert_eq!(
            prompt,
            vec![
                ended("bppf4z917"),
                ended("b71u1sesi"),
                Observed::UserTurn { at, wake: true }
            ]
        );
        // Delivered while the agent works.
        let queued = |prompt: &str, sidechain: bool| {
            observe_line(
                &serde_json::json!({"type": "attachment", "isSidechain": sidechain,
                    "attachment": {"type": "queued_command", "commandMode": "task-notification",
                    "prompt": prompt}})
                .to_string(),
            )
        };
        let stopped = notification("a1</task-id>\n<status>stopped</status>\n");
        assert_eq!(queued(&stopped, false), vec![ended("a1")]);
        assert!(queued(&event, false).is_empty());
        assert!(queued(&stopped, true).is_empty());
        assert!(
            queued(
                "<task-notification><task-id></task-id><status>completed</status>",
                false
            )
            .is_empty()
        );
    }

    /// SPEC-079 BGW-006, task #74 (Claude Code 2.1.292, 2026-10-14; paths and ids shortened): a
    /// background agent that stopped with background work of its own still running notifies
    /// `completed` with a note that its result may be interim. That does not end it: the turn
    /// record after it no longer counts it, and the same task id notifies again once it stopped
    /// with no background work left, which ends it.
    #[test]
    fn an_agent_that_stopped_with_its_own_work_running_has_not_ended() {
        const INTERIM: &str = "This agent stopped with background work of its own still running. It may resume on its own when that work completes or reports, and the same task-id notifies again if it does; the result below may be interim.";
        const FINAL: &str = "A task-notification fires each time this agent stops with no live background children of its own. The user can send it another message and resume it, so the same task-id may notify more than once.";
        let id = "a994b4d8b2183ec8e";
        let notification = |note: &str, result: &str| {
            format!(
                "<task-notification>\n<task-id>{id}</task-id>\n<tool-use-id>toolu_01W</tool-use-id>\n<output-file>/tmp/claude-0/s/tasks/{id}.output</output-file>\n<status>completed</status>\n<summary>Agent \"Independent code review of diff\" finished</summary>\n<note>{note}</note>\n<result>{result}</result>\n<usage><subagent_tokens>59121</subagent_tokens><tool_uses>24</tool_uses><duration_ms>154887</duration_ms></usage>\n</task-notification>"
            )
        };
        let wake_up = |text: String, timestamp: &str| {
            observe_line(
                &serde_json::json!({"parentUuid": "p", "isSidechain": false, "promptId": "q",
                    "type": "user", "message": {"role": "user", "content": text}, "uuid": "u",
                    "timestamp": timestamp, "permissionMode": "bypassPermissions",
                    "origin": {"kind": "task-notification", "producer": "session-task",
                        "runId": "r"},
                    "promptSource": "system", "turnOrigin": "task_notification",
                    "queueSkipAttachments": true, "userType": "external", "entrypoint": "cli",
                    "cwd": "/w", "sessionId": "s1", "version": "2.1.292"})
                .to_string(),
            )
        };
        let session = Observed::SessionMeta {
            session_id: "s1".into(),
            cwd: Some("/w".into()),
            model: None,
            version: Some("2.1.292".into()),
        };
        let resumable = |id: &str| Observed::BackgroundResumable { id: id.into() };
        let ended = |id: &str| Observed::BackgroundEnded { id: id.into() };
        // 00:34:53: the interim result wakes the session.
        let interim = notification(
            INTERIM,
            "The Rust test suite is still running. I'll write the report when it finishes.",
        );
        assert_eq!(
            wake_up(interim.clone(), "2026-10-14T00:34:53.331Z"),
            vec![
                resumable(id),
                session.clone(),
                Observed::UserTurn {
                    at: Some(Timestamp(1_791_938_093_331)),
                    wake: true
                }
            ]
        );
        // 00:34:55: the turn record after it says no agent is pending.
        assert_eq!(
            observe_line(
                r#"{"parentUuid":"p","isSidechain":false,"type":"system","subtype":"turn_duration","durationMs":453250,"messageCount":155,"timestamp":"2026-10-14T00:34:55.411Z","uuid":"u","isMeta":false,"userType":"external","entrypoint":"cli","cwd":"/w","sessionId":"s1","version":"2.1.292"}"#
            ),
            vec![Observed::TurnEnded {
                background_agents: None,
                at: Some(Timestamp(1_791_938_095_411)),
                duration_ms: Some(453_250),
            }]
        );
        // 00:39:49: the final notification of the same task id ends it.
        assert_eq!(
            wake_up(
                notification(FINAL, "# Code review\n\n**Approve.**"),
                "2026-10-14T00:39:49.419Z"
            ),
            vec![
                // The interim result above gave no report; the final one does (SPEC-633).
                Observed::SubagentReported {
                    agent_id: id.into(),
                    report: "# Code review\n\n**Approve.**".into(),
                    at: Some(Timestamp(1_791_938_389_419)),
                },
                ended(id),
                session,
                Observed::UserTurn {
                    at: Some(Timestamp(1_791_938_389_419)),
                    wake: true
                }
            ]
        );
        // Delivered while the agent works (a queued command), the same.
        let queued = observe_line(
            &serde_json::json!({"type": "attachment", "isSidechain": false,
                "attachment": {"type": "queued_command", "commandMode": "task-notification",
                "prompt": interim}})
            .to_string(),
        );
        assert_eq!(queued, vec![resumable(id)]);
        // Claude Code's wording, whatever its case and line breaks.
        let reflowed = notification(&INTERIM.to_uppercase().replace(". ", ".\n  "), "Waiting.");
        assert_eq!(
            background_notified(&reflowed, None, true),
            vec![resumable(id)]
        );
        // Only the note counts: the agent's own result quoting it, another note or none ends it
        // as before.
        let quoted = notification(FINAL, INTERIM);
        let restarted = notification(
            "No completion record was found for it in the previous session. It may have been stopped, or it may have been running when the previous Claude Code process exited.",
            "",
        );
        let plain = format!(
            "<task-notification>\n<task-id>{id}</task-id>\n<status>completed</status>\n<result><note>{INTERIM}</note></result>\n</task-notification>"
        );
        // A completed one's result is its report too (SPEC-633); a stopped one has none.
        let report = |text: &str| Observed::SubagentReported {
            agent_id: id.into(),
            report: text.into(),
            at: None,
        };
        for (text, expected) in [
            (quoted, vec![report(INTERIM), ended(id)]),
            (restarted, vec![ended(id)]),
            (
                plain,
                vec![report(&format!("<note>{INTERIM}</note>")), ended(id)],
            ),
        ] {
            assert_eq!(background_notified(&text, None, true), expected, "{text}");
        }
    }

    /// Esc or Ctrl+C during a turn (Claude Code 2.1.292, shape seen on the deployed instance):
    /// the turn ends, it is not a new prompt.
    #[test]
    fn an_interrupt_line_ends_the_turn() {
        let at = Some(Timestamp(1_791_610_681_385));
        for text in INTERRUPT_MARKERS {
            let line = json_line(text);
            assert_eq!(
                observe_line(&line),
                vec![
                    Observed::SessionMeta {
                        session_id: "s1".into(),
                        cwd: None,
                        model: None,
                        version: None,
                    },
                    Observed::TurnInterrupted { at }
                ],
                "{text}"
            );
        }
        // A prompt that mentions an interruption is still a prompt.
        assert_eq!(
            observe_line(&json_line(
                "why did you stop? [Request interrupted by user]"
            ))
            .last(),
            Some(&Observed::UserTurn { at, wake: false })
        );
    }

    fn json_line(text: &str) -> String {
        serde_json::json!({
            "type": "user",
            "sessionId": "s1",
            "timestamp": "2026-10-10T05:38:01.385Z",
            "userType": "external",
            "isSidechain": false,
            "message": {"role": "user", "content": [{"type": "text", "text": text}]}
        })
        .to_string()
    }

    /// SPEC-704 ASR-005: a third-party endpoint's refusal as Claude Code 2.1.337 records it
    /// (probed against a local stub of Asari's route, `target/spec-704/probe-err`): no Claude
    /// limit structure, only the status. 429 and 402 are an API refusal the run's provider reads,
    /// 401 and 403 a refused key, and an overloaded API (529) is neither.
    #[test]
    fn a_third_party_429_or_402_is_an_api_refusal() {
        let at = parse_rfc3339("2026-12-10T17:40:00.000Z");
        let record = |status: u16, error: &str, text: &str| {
            format!(
                r#"{{"isSidechain":false,"type":"assistant","timestamp":"2026-12-10T17:40:00.000Z","error":"{error}","apiError":null,"apiErrorStatus":{status},"apiErrorCode":null,"apiErrorParams":null,"quotaLimits":null,"isApiErrorMessage":true,"version":"2.1.337","message":{{"model":"<synthetic>","role":"assistant","stop_reason":"stop_sequence","content":[{{"type":"text","text":"{text}"}}]}}}}"#
            )
        };
        let rate = "API Error: Request rejected (429) · Rate limit exceeded for this key. Try again later.";
        assert_eq!(
            observe_line(&record(429, "rate_limit", rate)),
            vec![Observed::ApiRefused {
                status: 429,
                message: rate.into(),
                at,
            }]
        );
        let balance = "API Error: 402 Insufficient balance.";
        assert_eq!(
            observe_line(&record(402, "unknown", balance)),
            vec![Observed::ApiRefused {
                status: 402,
                message: balance.into(),
                at,
            }]
        );
        for (status, text) in [
            (
                401,
                "Failed to authenticate. API Error: 401 The API key is not valid.",
            ),
            (
                403,
                "Failed to authenticate. API Error: 403 This key may not use this model.",
            ),
        ] {
            assert_eq!(
                observe_line(&record(status, "authentication_failed", text)),
                vec![Observed::AccessLost {
                    message: text.into(),
                    at,
                }]
            );
        }
        let overloaded = record(529, "server_error", "API Error: Overloaded");
        assert!(observe_line(&overloaded).is_empty());
    }

    /// A lapsed subscription, as Claude Code 2.1.311 records it (synthetic ids): the credential
    /// is refused for good, which is not a usage limit.
    #[test]
    fn a_refused_subscription_is_access_lost() {
        let lapsed = r#"{"isSidechain":false,"type":"assistant","timestamp":"2026-11-09T20:40:56.255Z","error":"oauth_org_not_allowed","isApiErrorMessage":true,"apiErrorStatus":403,"apiErrorCode":"oauth_not_allowed_for_organization","message":{"model":"<synthetic>","role":"assistant","stop_reason":"stop_sequence","content":[{"type":"text","text":"Your organization has disabled Claude subscription access for Claude Code · Use an Anthropic API key instead, or ask your admin to enable access"}]}}"#;
        assert_eq!(
            observe_line(lapsed),
            vec![Observed::AccessLost {
                message: "Your organization has disabled Claude subscription access for Claude Code · Use an Anthropic API key instead, or ask your admin to enable access".into(),
                at: parse_rfc3339("2026-11-09T20:40:56.255Z"),
            }]
        );
        // By status alone, and by wording alone.
        let unauthorized = r#"{"type":"assistant","isApiErrorMessage":true,"apiErrorStatus":401,"message":{"model":"<synthetic>","content":[]}}"#;
        assert!(matches!(
            observe_line(unauthorized).as_slice(),
            [Observed::AccessLost { message, at: None }] if message == "the subscription's access was refused"
        ));
        let worded = r#"{"type":"assistant","isApiErrorMessage":true,"message":{"model":"<synthetic>","content":[{"type":"text","text":"API Error: OAuth token has been revoked"}]}}"#;
        assert!(matches!(
            observe_line(worded).as_slice(),
            [Observed::AccessLost { .. }]
        ));
        // A usage limit stays a limit, an overloaded API is neither, and the agent quoting the
        // text in an answer is not an error record.
        let limit = r#"{"type":"assistant","isApiErrorMessage":true,"error":"rate_limit","apiError":"usage_limit_reached","apiErrorStatus":429,"message":{"model":"<synthetic>","content":[]}}"#;
        assert!(matches!(
            observe_line(limit).as_slice(),
            [Observed::LimitReached { .. }]
        ));
        let overloaded = r#"{"type":"assistant","isApiErrorMessage":true,"error":"server_error","apiErrorStatus":529,"message":{"model":"<synthetic>","content":[{"type":"text","text":"API Error: Overloaded"}]}}"#;
        assert!(observe_line(overloaded).is_empty());
        let quoted = r#"{"type":"assistant","message":{"id":"m1","model":"claude-opus-5-5","content":[{"type":"text","text":"It said: Your organization has disabled Claude subscription access for Claude Code"}],"usage":{"input_tokens":1,"output_tokens":1}}}"#;
        assert!(
            !observe_line(quoted)
                .iter()
                .any(|o| matches!(o, Observed::AccessLost { .. }))
        );
    }

    /// The record Claude Code 2.1.292 writes (synthetic values): structure wins over wording.
    #[test]
    fn structured_limit_record_with_reset_time() {
        let line = r#"{"type":"assistant","isApiErrorMessage":true,"error":"rate_limit","apiError":"usage_limit_reached","apiErrorStatus":429,"apiErrorParams":{"rate_limit_info":{"status":"rejected","resetsAt":1760000000,"rateLimitType":"five_hour"}},"quotaLimits":{"status":"rejected","resetsAt":1760000000},"message":{"model":"<synthetic>","id":"m","type":"message","role":"assistant","content":[{"type":"text","text":"Limit hit, see you soon"}],"stop_reason":"stop_sequence"}}"#;
        assert_eq!(
            observe_line(line),
            vec![Observed::LimitReached {
                resets_at: Some(Timestamp(1_760_000_000_000)),
                message: "Limit hit, see you soon".into(),
                window_minutes: Some(300),
                scope: LimitScope::Account,
                at: None,
            }]
        );
        // Only `quotaLimits` (older 2.1 builds) still carries the reset time.
        let quota = r#"{"type":"assistant","isApiErrorMessage":true,"error":"rate_limit","quotaLimits":{"status":"rejected","resetsAt":1760000000},"message":{"model":"<synthetic>","content":[]}}"#;
        assert_eq!(
            observe_line(quota),
            vec![Observed::LimitReached {
                resets_at: Some(Timestamp(1_760_000_000_000)),
                message: "usage limit reached".into(),
                window_minutes: None,
                scope: LimitScope::Account,
                at: None,
            }]
        );
        // A transient rate limit that was retried is not a usage limit.
        let transient = r#"{"type":"assistant","isApiErrorMessage":true,"error":"rate_limit","quotaLimits":{"status":"allowed_warning","resetsAt":1760000000},"message":{"model":"<synthetic>","content":[{"type":"text","text":"API Error: Request rejected (429) · retrying"}]}}"#;
        assert_eq!(observe_line(transient), Vec::<Observed>::new());
    }

    /// SPEC-493 MDL-002: the record before a request names its model (Claude Code 2.1.325,
    /// synthetic values), as an object or as JSON text; the records beside it, a sub-agent's
    /// request and other lines name none.
    #[test]
    fn a_request_record_names_the_model_asked_for() {
        let object = r#"{"type":"api-request","sessionId":"s1","id":"r1","timestamp":"2026-11-15T08:23:22.088Z","version":"2.1.325","querySource":"repl_main_thread","shapeHash":"63a2","params":{"model":"claude-fable-5-2","betas":["oauth-2025-04-20"],"max_tokens":64000},"keep":0}"#;
        assert_eq!(requested_model(object).as_deref(), Some("claude-fable-5-2"));
        let text = r#"{"type":"api-request","sessionId":"s1","id":"r2","timestamp":"2026-11-15T08:23:23.000Z","params":"{\"model\": \"claude-opus-5-5\", \"betas\": []}"}"#;
        assert_eq!(requested_model(text).as_deref(), Some("claude-opus-5-5"));
        for other in [
            // A sub-agent's request is its own model's, not the session's.
            r#"{"type":"api-request","sessionId":"s1","agentId":"a8a9","params":{"model":"claude-fable-5-2"}}"#,
            r#"{"type":"api-request-shape","sessionId":"s1","shape":"{\"model\": \"claude-fable-5-2\"}"}"#,
            r#"{"type":"api-request-blob","sessionId":"s1","hash":"c7e2","message":"api-request"}"#,
            r#"{"type":"api-request","sessionId":"s1","params":{"model":""}}"#,
            r#"{"type":"api-request","sessionId":"s1","params":{"betas":[]}}"#,
            r#"{"type":"api-request","sessionId":"s1","params":"not json"}"#,
            r#"{"type":"api-request","sessionId":"s1"}"#,
            r#"{"type":"user","message":{"role":"user","content":"what is an api-request?"}}"#,
            "api-request",
            "",
        ] {
            assert_eq!(requested_model(other), None, "{other}");
        }
    }

    /// SPEC-464, production 2026-11-11: the refusal of a model that runs on usage credits once
    /// they are used up ("You're out of usage credits. /model to switch models.") is a usage
    /// limit of that model. Claude Code 2.1.311 writes it without `rate_limit_info` (task #438's
    /// record, ids replaced); 2.1.322 adds the allowance's reset (task #443's).
    #[test]
    fn a_usage_credits_refusal_is_a_usage_limit() {
        let text = "You're out of usage credits. /model to switch models.";
        let old = r#"{"parentUuid":"p1","isSidechain":false,"type":"assistant","uuid":"u1","timestamp":"2026-11-11T14:49:49.800Z","message":{"diagnostics":null,"id":"m1","container":null,"model":"<synthetic>","role":"assistant","stop_details":null,"stop_reason":"stop_sequence","stop_sequence":"","type":"message","usage":{"input_tokens":0,"output_tokens":0},"content":[{"type":"text","text":"You're out of usage credits. /model to switch models."}],"context_management":null},"requestId":"req_1","apiError":"model_requires_usage_credits","error":"rate_limit","errorDetails":"429 {\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"This request would exceed your account's rate limit. Please try again later.\"},\"request_id\":\"req_1\"}","isApiErrorMessage":true,"apiErrorStatus":429,"perTurnEffort":null,"userType":"external","entrypoint":"cli","sessionId":"s1","version":"2.1.311"}"#;
        assert_eq!(
            observe_line(old),
            vec![Observed::LimitReached {
                resets_at: None,
                message: text.into(),
                window_minutes: None,
                scope: LimitScope::Model(None),
                at: parse_rfc3339("2026-11-11T14:49:49.800Z"),
            }]
        );
        let new = r#"{"parentUuid":"p2","isSidechain":false,"type":"assistant","uuid":"u2","timestamp":"2026-11-11T14:49:50.566Z","message":{"id":"m2","model":"<synthetic>","role":"assistant","stop_reason":"stop_sequence","type":"message","content":[{"type":"text","text":"You're out of usage credits. /model to switch models."}]},"requestId":"req_2","apiError":"model_requires_usage_credits","apiErrorParams":{"rate_limit_info":{"status":"rejected","resetsAt":1794556800,"rateLimitType":"seven_day_overage_included","overageStatus":"rejected","overageDisabledReason":"out_of_credits","isUsingOverage":false}},"error":"rate_limit","isApiErrorMessage":true,"apiErrorStatus":429,"version":"2.1.322"}"#;
        // The allowance is the bucket of the model the session runs: no family is named.
        let allowance = Observed::LimitReached {
            resets_at: Some(Timestamp(1_794_556_800_000)),
            message: text.into(),
            window_minutes: Some(WEEKLY_WINDOW_MINUTES),
            scope: LimitScope::Model(None),
            at: parse_rfc3339("2026-11-11T14:49:50.566Z"),
        };
        assert_eq!(observe_line(new), vec![allowance.clone()]);
        // A sub-agent shares the session's credential: its refusal is the session's too.
        let sidechain = new.replace(r#""isSidechain":false"#, r#""isSidechain":true"#);
        assert_eq!(observe_line(&sidechain), vec![allowance]);

        let record = |fields: serde_json::Value, text: &str| {
            let mut record = serde_json::json!({"type": "assistant", "isApiErrorMessage": true,
                "error": "rate_limit", "apiErrorStatus": 429,
                "message": {"model": "<synthetic>", "content": [{"type": "text", "text": text}]}});
            if let (Some(map), Some(more)) = (record.as_object_mut(), fields.as_object()) {
                map.extend(more.clone());
            }
            record.to_string()
        };
        let scope_and_reset = |line: &str| match observe_line(line).as_slice() {
            [
                Observed::LimitReached {
                    scope, resets_at, ..
                },
            ] => Some((*scope, *resets_at)),
            _ => None,
        };
        // The response claimed another window (the body said `credits_required`): the refusal
        // is still the model's, and that window's reset is not when the model runs again.
        let other_claim = record(
            serde_json::json!({"apiError": "model_requires_usage_credits", "apiErrorParams":
                {"rate_limit_info": {"status": "rejected", "resetsAt": 1_794_000_000,
                "rateLimitType": "five_hour", "errorCode": "credits_required"}}}),
            "Fable 5 requires usage credits. /model to switch models.",
        );
        assert_eq!(
            observe_line(&other_claim),
            vec![Observed::LimitReached {
                resets_at: None,
                message: "Fable 5 requires usage credits. /model to switch models.".into(),
                window_minutes: None,
                scope: LimitScope::Model(None),
                at: None,
            }]
        );
        // The typed kind alone, whatever the words (Claude Code's own advice: key on the kind,
        // the text may change).
        assert_eq!(
            scope_and_reset(&record(
                serde_json::json!({"apiError": "model_requires_usage_credits"}),
                "This model needs credits you do not have.",
            )),
            Some((LimitScope::Model(None), None))
        );
        // Only the text says so (a CLI without the typed kind). Claude Code names a way to
        // another model when the model's own allowance is the limit; the same words without
        // one are its message for a subscription whose window and credits are both used up,
        // which binds every model (review round 2).
        for (worded, scope) in [
            (text, LimitScope::Model(None)),
            (
                "Fable 5 requires usage credits. /model to switch models.",
                LimitScope::Model(None),
            ),
            // Each of the three ways alone: the model named, `/model`, "another model".
            ("Fable 5 requires usage credits.", LimitScope::Model(None)),
            (
                "You're out of usage credits. Run /usage-credits or /model.",
                LimitScope::Model(None),
            ),
            (
                "You're out of usage credits. Switch to another model to continue.",
                LimitScope::Model(None),
            ),
            (
                "You're out of usage credits · resets 3pm",
                LimitScope::Account,
            ),
            (
                "You're out of extra usage · resets 3pm",
                LimitScope::Account,
            ),
        ] {
            assert_eq!(
                scope_and_reset(&record(serde_json::json!({}), worded)),
                Some((scope, None)),
                "{worded}"
            );
        }
        // A per-model weekly cap is that model's; the 5-hour and weekly windows are the
        // subscription's, as is a limit of a kind Yulius does not know.
        for (kind, scope) in [
            ("seven_day_opus", LimitScope::Model(Some(ModelFamily::Opus))),
            (
                "seven_day_sonnet",
                LimitScope::Model(Some(ModelFamily::Sonnet)),
            ),
            ("seven_day_overage_included", LimitScope::Model(None)),
            ("seven_day", LimitScope::Account),
            ("five_hour", LimitScope::Account),
            ("overage", LimitScope::Account),
        ] {
            let limit = record(
                serde_json::json!({"apiError": "usage_limit_reached", "apiErrorParams":
                    {"rate_limit_info": {"status": "rejected", "resetsAt": 1_794_556_800,
                    "rateLimitType": kind}}}),
                "You've hit your limit",
            );
            assert_eq!(
                scope_and_reset(&limit),
                Some((scope, Some(Timestamp(1_794_556_800_000)))),
                "{kind}"
            );
        }
        // An agent's ordinary answer that quotes the words is no error record.
        let answer = r#"{"type":"assistant","message":{"model":"claude-fable-5-2","id":"m3","content":[{"type":"text","text":"You're out of usage credits. /model to switch models."}],"stop_reason":"end_turn"}}"#;
        assert!(
            !observe_line(answer)
                .iter()
                .any(|o| matches!(o, Observed::LimitReached { .. }))
        );
    }

    /// The record Claude Code 2.1.292 writes when the API rejects a prompt as too long (#213):
    /// its API-error helper with `error: "invalid_request"` and the `PROMPT_TOO_LONG` text.
    #[test]
    fn a_prompt_too_long_error_is_a_full_context() {
        let line = r#"{"type":"assistant","isSidechain":false,"isApiErrorMessage":true,"error":"invalid_request","errorDetails":"prompt is too long: 213000 tokens > 200000 maximum","message":{"model":"<synthetic>","id":"m","type":"message","role":"assistant","content":[{"type":"text","text":"Prompt is too long"}],"stop_reason":"stop_sequence"}}"#;
        assert_eq!(observe_line(line), vec![Observed::ContextFull]);
        // Only the API's own wording (another CLI build's text), or its error code.
        let details = r#"{"type":"assistant","isApiErrorMessage":true,"error":"invalid_request","errorDetails":"400 {\"error\":{\"message\":\"Prompt is too long: 201000 tokens\"}}","message":{"model":"<synthetic>","content":[{"type":"text","text":"API Error"}]}}"#;
        assert_eq!(observe_line(details), vec![Observed::ContextFull]);
        let code = r#"{"type":"assistant","isApiErrorMessage":true,"apiError":"prompt_too_long","message":{"model":"<synthetic>","content":[]}}"#;
        assert_eq!(observe_line(code), vec![Observed::ContextFull]);
        // Only the error text says so (an older or newer CLI's wording).
        let text = r#"{"type":"assistant","isApiErrorMessage":true,"message":{"model":"<synthetic>","content":[{"type":"text","text":"API Error: 400 {\"error\":{\"message\":\"prompt is too long: 201000 tokens > 200000 maximum\"}}"}]}}"#;
        assert_eq!(observe_line(text), vec![Observed::ContextFull]);
        // A sub-agent's full context is its own: the session goes on.
        let sidechain = line.replace(r#""isSidechain":false"#, r#""isSidechain":true"#);
        assert_eq!(observe_line(&sidechain), Vec::<Observed>::new());
        // An agent's ordinary answer that quotes the words is no error record.
        let answer = r#"{"type":"assistant","message":{"model":"claude","id":"m2","content":[{"type":"text","text":"Prompt is too long"}],"stop_reason":"end_turn"}}"#;
        assert!(!observe_line(answer).contains(&Observed::ContextFull));
        // Another API error is still nothing (or a limit).
        let other = r#"{"type":"assistant","isApiErrorMessage":true,"error":"invalid_request","message":{"model":"<synthetic>","content":[{"type":"text","text":"Credit balance is too low"}]}}"#;
        assert_eq!(observe_line(other), Vec::<Observed>::new());
    }

    /// Claude Code 2.1.292's goal notices after a turn an API error ended (SPEC-333): the retry it
    /// armed (task #116's line), the retries it spent, and a pause on an error it does not retry.
    #[test]
    fn goal_retry_notices_are_observed() {
        let notice = |content: &str| {
            serde_json::json!({"parentUuid": "d", "isSidechain": false, "type": "system",
                "subtype": "informational", "content": content, "isMeta": false,
                "timestamp": "2026-10-15T00:13:09.188Z", "uuid": "a", "level": "notice"})
            .to_string()
        };
        let armed = r#"{"parentUuid":"da289e3d","isSidechain":false,"type":"system","subtype":"informational","content":"Goal still active · the API was unavailable or the connection dropped · retrying in 1 min (1/3) · send a message to retry now","isMeta":false,"timestamp":"2026-10-15T00:13:09.188Z","uuid":"afbe5ffe","level":"notice","sessionId":"ff9d70a5","version":"2.1.292"}"#;
        assert_eq!(
            observe_line(armed),
            vec![Observed::GoalRetry {
                armed: true,
                notice: "Goal still active · the API was unavailable or the connection dropped"
                    .into(),
            }]
        );
        assert_eq!(
            observe_line(&notice(
                "Goal paused after 3 automatic retries · the API was unavailable or the connection dropped · send a message to continue"
            )),
            vec![Observed::GoalRetry {
                armed: false,
                notice: "Goal paused after 3 automatic retries · the API was unavailable or the connection dropped".into(),
            }]
        );
        for paused in [
            "Goal paused · the API rejected the last request · send a message to continue, or run /goal clear",
            "Goal paused · the last turn could not finish · send a message to continue",
            "Goal paused · the request was rate limited · send a message to retry",
        ] {
            assert!(
                matches!(
                    observe_line(&notice(paused)).as_slice(),
                    [Observed::GoalRetry { armed: false, .. }]
                ),
                "{paused}"
            );
        }
        // Pauses Yulius's own paths own, and other notices, are nothing.
        for other in [
            "Goal paused · a hook ended the turn · send a message to continue",
            "Goal paused · the goal check timed out · send a message to continue",
            "Goal paused · goal checks kept finding it unmet this turn · send a message to continue",
            "Goal paused · usage limit reached · continues automatically when it resets",
            "Goal paused · usage limit reached · send a message after it resets to continue",
            "Goal still active · the API was unavailable or the connection dropped",
            "Compacted while idle, before the prompt cache expired",
        ] {
            assert_eq!(
                observe_line(&notice(other)),
                Vec::<Observed>::new(),
                "{other}"
            );
        }
        // A failed goal check is retried too: the task goes on by itself.
        assert!(matches!(
            observe_line(&notice(
                "Goal still active · the goal check could not complete · retrying in 5 min (2/3) · send a message to retry now"
            ))
            .as_slice(),
            [Observed::GoalRetry { armed: true, .. }]
        ));
        // Only Claude Code's notices (`informational`), not another record quoting the words.
        let other_subtype = armed.replace(
            r#""subtype":"informational""#,
            r#""subtype":"local_command""#,
        );
        assert_eq!(observe_line(&other_subtype), Vec::<Observed>::new());
        // A sub-agent's notice is its own.
        let sidechain = armed.replace(r#""isSidechain":false"#, r#""isSidechain":true"#);
        assert_eq!(observe_line(&sidechain), Vec::<Observed>::new());
    }

    /// A compaction's boundary record and the error a failed `/compact` reports.
    #[test]
    fn compactions_and_their_failures_are_observed() {
        let boundary = r#"{"type":"system","subtype":"compact_boundary","content":"Conversation compacted","isMeta":false,"isSidechain":false,"level":"info","compactMetadata":{"trigger":"manual","preTokens":190000}}"#;
        assert_eq!(observe_line(boundary), vec![Observed::Compacted]);
        let sidechain = boundary.replace(r#""isSidechain":false"#, r#""isSidechain":true"#);
        assert_eq!(observe_line(&sidechain), Vec::<Observed>::new());
        let system = r#"{"type":"system","subtype":"local_command","content":"<local-command-stderr>Error: Error during compaction: Conversation too long. Press esc twice to go up a few messages and try again.</local-command-stderr>","isSidechain":false}"#;
        assert_eq!(observe_line(system), vec![Observed::CompactFailed]);
        let user = json_line(
            "<local-command-stderr>Error: Error during compaction: Error: API Error</local-command-stderr>",
        );
        assert_eq!(observe_line(&user), vec![Observed::CompactFailed]);
        // A person's prompt that quotes the error output is a prompt.
        let quoted = json_line(
            "why did this fail? <local-command-stderr>Error: Error during compaction</local-command-stderr>",
        );
        assert!(!observe_line(&quoted).contains(&Observed::CompactFailed));
        // A person's prompt about compaction is a prompt.
        let prompt = json_line("why did the Error during compaction happen?");
        let observed = observe_line(&prompt);
        assert!(
            observed
                .iter()
                .any(|o| matches!(o, Observed::UserTurn { .. }))
        );
        assert!(!observed.contains(&Observed::CompactFailed));
    }

    /// SPEC-085 STT-001: the user records Claude Code 2.1.292 writes for itself start no turn.
    /// Shapes from the sandbox transcripts of 2026-10-12/13 (texts shortened, ids made up): task
    /// #60's idle compaction ("Compacted while idle, before the prompt cache expired", 19:42 UTC,
    /// an hour after its goal was achieved), whose summary record made the Done task read Working
    /// until it was stopped; and the records of `/goal` and `/compact`. Each still names the
    /// session; a typed prompt and a wake-up still start a turn.
    #[test]
    fn records_claude_code_writes_for_itself_start_no_turn() {
        let at = Some(Timestamp(1_791_610_681_385));
        let session = Observed::SessionMeta {
            session_id: "f77c8148".into(),
            cwd: Some("/w".into()),
            model: None,
            version: Some("2.1.292".into()),
        };
        let user = |content: serde_json::Value, extra: serde_json::Value| {
            let mut record = serde_json::json!({"parentUuid": "p", "isSidechain": false,
                "promptId": "a4e3a8bf", "type": "user",
                "message": {"role": "user", "content": content}, "uuid": "u",
                "timestamp": "2026-10-10T05:38:01.385Z", "userType": "external",
                "entrypoint": "cli", "cwd": "/w", "sessionId": "f77c8148", "version": "2.1.292",
                "gitBranch": "feat/60-x"});
            if let (Some(record), Some(extra)) = (record.as_object_mut(), extra.as_object()) {
                record.extend(extra.clone());
            }
            observe_line(&record.to_string())
        };
        let none = serde_json::json!({});
        // The idle compaction: its boundary, the summary it continues from, the files it reads
        // again, its SessionStart hook and its notice.
        let boundary = r#"{"parentUuid":null,"logicalParentUuid":"l","isSidechain":false,"type":"system","subtype":"compact_boundary","content":"Conversation compacted","isMeta":false,"timestamp":"2026-10-13T19:42:51.383Z","uuid":"b","level":"info","compactMetadata":{"trigger":"auto","preTokens":400160,"durationMs":47527,"postTokens":8602},"sessionId":"f77c8148","version":"2.1.292"}"#;
        assert_eq!(observe_line(boundary), vec![Observed::Compacted]);
        let summary = user(
            serde_json::json!(
                "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation."
            ),
            serde_json::json!({"isVisibleInTranscriptOnly": true, "isCompactSummary": true,
                "turnPosition": {"promptIndex": 1, "turnIndex": 14}}),
        );
        assert_eq!(summary, vec![session.clone()], "the summary is no prompt");
        for attachment in [
            r#"{"isSidechain":false,"type":"attachment","timestamp":"2026-10-13T19:42:51.681Z","attachment":{"type":"file","filename":"/tmp/x/tasks/b.output","content":{"type":"text","file":{"filePath":"/tmp/x/tasks/b.output","content":"Waiting: checks running","numLines":6,"startLine":1,"totalLines":6}}}}"#,
            r#"{"isSidechain":false,"type":"attachment","timestamp":"2026-10-13T19:42:51.681Z","attachment":{"type":"compact_file_reference","filename":"/w/crates/yulius-app/src/finish.rs","displayPath":"crates/yulius-app/src/finish.rs"}}"#,
            r#"{"isSidechain":false,"type":"attachment","timestamp":"2026-10-13T19:42:51.794Z","attachment":{"type":"hook_success","hookName":"SessionStart:compact","hookEvent":"SessionStart","content":"","exitCode":0}}"#,
            r#"{"isSidechain":false,"type":"system","subtype":"informational","content":"Compacted while idle, before the prompt cache expired","isMeta":false,"timestamp":"2026-10-13T19:42:51.851Z","level":"notice"}"#,
        ] {
            assert_eq!(
                observe_line(attachment),
                Vec::<Observed>::new(),
                "{attachment}"
            );
        }
        // `/goal` and `/compact`: the command's echo and its output. The model's own work after
        // `/goal` shows its turn.
        let echo = user(
            serde_json::json!(
                "<command-name>/goal</command-name>\n            <command-message>goal</command-message>\n            <command-args>Everything requested is done.</command-args>"
            ),
            none.clone(),
        );
        assert_eq!(echo, vec![session.clone()]);
        let goal_set = user(
            serde_json::json!(
                "<local-command-stdout>Goal set: Everything requested is done.</local-command-stdout>"
            ),
            serde_json::json!({"turnOrigin": "human"}),
        );
        assert_eq!(goal_set, vec![session.clone()]);
        let compacted = user(
            serde_json::json!(
                "<local-command-stdout>\u{1b}[2mCompacted (ctrl+o to see full summary)\u{1b}[22m</local-command-stdout>"
            ),
            none.clone(),
        );
        assert_eq!(compacted, vec![session.clone()]);
        // STT-005: `/compact` as typed, the line Claude Code writes before it compacts (task #8,
        // 2026-10-12 04:22:29; no `origin`, unlike a typed prompt). No turn follows it.
        for typed in ["/compact", "/compact keep the plan and the failing test"] {
            assert_eq!(
                user(serde_json::json!(typed), none.clone()),
                vec![session.clone()],
                "{typed}"
            );
        }
        let shell = user(
            serde_json::json!([{"type": "text", "text": "<bash-input>git status</bash-input>"}]),
            none.clone(),
        );
        assert_eq!(shell, vec![session.clone()]);
        // A typed prompt, and Claude Code's wake-up, start a turn.
        let typed = user(
            serde_json::json!("close the issues once it merges"),
            serde_json::json!({"origin": {"kind": "human"}, "promptSource": "typed",
                "turnOrigin": "human"}),
        );
        assert_eq!(
            typed,
            vec![session.clone(), Observed::UserTurn { at, wake: false }]
        );
        let wake = user(
            serde_json::json!(
                "<task-notification>\n<summary>Goal check-in: background work still running</summary>\n</task-notification>"
            ),
            serde_json::json!({"origin": {"kind": "task-notification"}, "promptSource": "system"}),
        );
        assert_eq!(wake, vec![session, Observed::UserTurn { at, wake: true }]);
    }

    /// SPEC-471 CCQ-001: the records Claude Code 2.1.322 wrote about its queue when it ran
    /// against a stub of the model API (their ids shortened): each is one change of the queue,
    /// and nothing else is.
    #[test]
    fn queue_records_are_changes_of_the_queue() {
        // What changed, without the record's time.
        let change = |line: &str| {
            let (observed, version) = observe_versioned(line);
            let changes: Vec<Observed> = observed
                .into_iter()
                .map(|one| match one {
                    Observed::Queue { change, .. } => Observed::Queue { change, at: None },
                    other => other,
                })
                .collect();
            (changes, version)
        };
        let one = |change: QueueChange| (vec![Observed::Queue { change, at: None }], None);
        assert_eq!(
            change(
                r#"{"type":"queue-operation","operation":"enqueue","timestamp":"2026-11-12T05:56:52.726Z","sessionId":"b38662ec","content":"second"}"#
            ),
            one(QueueChange::Added)
        );
        // The record's own time is kept: a hand-over is told from the lines written before it.
        assert_eq!(
            observe_line(
                r#"{"type":"queue-operation","operation":"dequeue","timestamp":"2026-11-12T05:59:32.594Z","sessionId":"19203f97"}"#
            ),
            vec![Observed::Queue {
                change: QueueChange::HandedOn,
                at: parse_rfc3339("2026-11-12T05:59:32.594Z"),
            }]
        );
        assert!(parse_rfc3339("2026-11-12T05:59:32.594Z").is_some());
        assert_eq!(
            change(
                r#"{"type":"queue-operation","operation":"dequeue","timestamp":"2026-11-12T05:59:32.594Z","sessionId":"19203f97"}"#
            ),
            one(QueueChange::HandedOn)
        );
        assert_eq!(
            change(
                r#"{"type":"queue-operation","operation":"remove","timestamp":"2026-11-12T05:56:55.452Z","sessionId":"b38662ec","content":"second","reason":"absorbed_mid_turn","commandUuid":"052fb0ee","deliveryId":"3ba9db56"}"#
            ),
            one(QueueChange::Taken)
        );
        assert_eq!(
            change(
                r#"{"type":"queue-operation","operation":"popAll","timestamp":"2026-11-12T05:59:24.320Z","sessionId":"ba29703f","content":"second"}"#
            ),
            one(QueueChange::Taken)
        );
        // Read in the binary, not seen in a run: one waiting prompt taken back into the box.
        assert_eq!(
            change(r#"{"type":"queue-operation","operation":"popOne","content":"x"}"#),
            one(QueueChange::Taken)
        );
        // A notification of Claude Code's own is told apart, in and out (SPEC-493 DEF-001).
        assert_eq!(
            change(
                r#"{"type":"queue-operation","operation":"enqueue","sessionId":"s","content":"<task-notification>\n<task-id>b1</task-id>\n</task-notification>"}"#
            ),
            one(QueueChange::Notice)
        );
        assert_eq!(
            change(
                r#"{"type":"queue-operation","operation":"remove","sessionId":"s","content":"<task-notification>\n<task-id>b1</task-id>\n</task-notification>","reason":"absorbed_mid_turn"}"#
            ),
            one(QueueChange::NoticeTaken)
        );
        // A tool result of the session's own is where it takes what waits into the turn; a
        // sub-agent's is not, nor a prompt.
        let result = |sidechain: bool| {
            format!(
                r#"{{"type":"user","isSidechain":{sidechain},"timestamp":"2026-11-12T05:56:55.452Z","message":{{"role":"user","content":[{{"tool_use_id":"t","type":"tool_result","content":"ok"}}]}},"toolUseResult":{{"stdout":"ok"}}}}"#
            )
        };
        assert_eq!(change(&result(false)), one(QueueChange::ToolResult));
        assert_eq!(
            observe_line(&result(false)),
            vec![Observed::Queue {
                change: QueueChange::ToolResult,
                at: parse_rfc3339("2026-11-12T05:56:55.452Z"),
            }]
        );
        assert!(observe_line(&result(true)).is_empty());
        // An enqueue of something that is no text (an image) has no content.
        assert_eq!(
            change(r#"{"type":"queue-operation","operation":"enqueue","sessionId":"s"}"#),
            one(QueueChange::Added)
        );
        // What is not known changes nothing; neither does another record that names one.
        for line in [
            r#"{"type":"queue-operation","operation":"reorder","sessionId":"s"}"#,
            r#"{"type":"queue-operation","sessionId":"s"}"#,
            r#"{"type":"queue-operation","operation":7}"#,
            r#"{"type":"last-prompt","operation":"enqueue"}"#,
        ] {
            assert_eq!(change(line), (Vec::new(), None), "{line}");
        }
    }

    /// SPEC-468 CCF-005: the agent writes its own transcript, and a line may be 4 MiB. The
    /// model a record names is kept per run and shown, so it is cut to a few bytes on a
    /// character boundary (the version is cut where it is kept, `observe.rs`).
    #[test]
    fn the_model_a_record_names_is_capped() {
        let answer = |model: &str| {
            let record = serde_json::json!({"type": "assistant", "isSidechain": false,
                "timestamp": "2026-10-10T05:38:01.385Z",
                "message": {"id": "m1", "model": model, "role": "assistant", "content": [],
                    "stop_reason": "end_turn"}});
            observe_line(&record.to_string())
                .into_iter()
                .find_map(|observed| match observed {
                    Observed::AssistantMessage { model, .. } => model,
                    _ => None,
                })
        };
        assert_eq!(
            answer("claude-fable-5-2").as_deref(),
            Some("claude-fable-5-2")
        );
        let long = answer(&"m".repeat(4 * 1024 * 1024)).unwrap_or_default();
        assert_eq!(long, format!("{}…", "m".repeat(MODEL_NAME_BYTES)));
        // Claude Code's own messages still name no model.
        assert_eq!(answer(SYNTHETIC_MODEL), None);
    }
}
