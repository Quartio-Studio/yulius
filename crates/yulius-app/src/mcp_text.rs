//! What a Yulius MCP tool tells the agent (SPEC-086): short text a person can read in Claude
//! Code's terminal, rendered from the tool's structured record.
//!
//! The text says what changed and what is next and carries what the agent acts on: numbers,
//! states, reasons and the ids it passes back. Bulky detail stays behind an explicit request
//! (`steps_get` for the whole plan, `ci_status` or `ci_run` with `run_id` and `job` for a job's
//! output). A tool without its own rendering is printed as an outline of its record. A record
//! whose shape a rendering does not recognise is printed as an outline too, so nothing is lost.

use serde::Deserialize;
use serde_json::{Map, Value};
use yulius_contracts::api::tasks::{PlanProgress, PlanRecord};

/// Characters of a job command shown in `ci_status`'s list of jobs.
const COMMAND_CHARS: usize = 120;
/// Bytes of failing tests' output `ci_status` shows across a run's jobs (SPEC-145); a job asked
/// for by name shows all of its own.
const FAILURES_SHOWN: usize = 32 * 1024;

/// The text of a tool's successful result: the tool's own rendering, or the outline of its record.
#[must_use]
pub fn render(tool: &str, args: &Value, value: &Value) -> String {
    let text = match tool {
        "steps_set" => plan_record(value).map(|record| plan(&record, true)),
        "steps_get" => plan_record(value).map(|record| plan(&record, false)),
        "step_update" => plan_record(value).and_then(|record| step_update(&record)),
        "ci_status" if arg(args, "run_id").is_some() => ci_run(value, arg(args, "job"), tool),
        // The person's ci_run (the Superagent, the remote MCP): the same failure-first text
        // (SPEC-686).
        "ci_run" => ci_run(value, arg(args, "job"), tool),
        "ci_status" => ci_status(value),
        "ci_rerun" => run_head(value).map(|head| {
            let mut out = format!("Queued again: {head}\n");
            out.push_str(&jobs_line(value).unwrap_or_default());
            out
        }),
        "delivery_status" => delivery_status(value),
        "tasks_list" => tasks_list(value),
        "task_get" => task_get(value),
        "project_context" => value
            .get("context")
            .and_then(Value::as_str)
            .map(str::to_owned),
        "session_read" => session_read(value),
        // The number, the file to create and what to do with it (SPEC-083).
        "record_number" => text(value, "next").map(str::to_owned),
        // CD (SPEC-134): the tool writes its own few lines.
        "cd_status" | "cd_deploy" | "cd_rollback" => text(value, "text").map(str::to_owned),
        "variables_list" => variables_list(value),
        _ => None,
    };
    finish(text.unwrap_or_else(|| outline(value)))
}

fn finish(mut text: String) -> String {
    text.truncate(text.trim_end().len());
    text
}

fn arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str).and_then(shown)
}

/// `text` unless it is blank.
fn shown(text: &str) -> Option<&str> {
    Some(text).filter(|s| !s.trim().is_empty())
}

/// A step's or a change's title, "(untitled)" when blank.
fn title(text: &str) -> &str {
    shown(text).unwrap_or("(untitled)")
}

fn push_line(out: &mut String, line: &str) {
    out.push_str(line);
    out.push('\n');
}

/// Project variables (SPEC-275) as `NAME=value` lines, each description on the line above.
fn variables_list(value: &Value) -> Option<String> {
    let variables = value.get("variables")?.as_array()?;
    if variables.is_empty() {
        return Some("The project has no variables.".into());
    }
    let mut out = String::new();
    for variable in variables {
        let name = text(variable, "name")?;
        if let Some(description) = text(variable, "description") {
            push_line(&mut out, &format!("# {description}"));
        }
        let value = variable.get("value").and_then(Value::as_str).unwrap_or("");
        push_line(&mut out, &format!("{name}={value}"));
    }
    Some(out)
}

// ---------------------------------------------------------------- outline

/// Any record as an indented outline: `key: value` lines, list items as `- `, multi-line text on
/// its own lines. Null, empty text and empty lists are left out.
#[must_use]
pub fn outline(value: &Value) -> String {
    let mut out = String::new();
    match value {
        Value::Object(map) => object(&mut out, map, 0),
        Value::Array(items) => list(&mut out, items, 0),
        other => out.push_str(&scalar(other)),
    }
    finish(out)
}

fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(items) => items.iter().all(is_blank),
        Value::Object(map) => map.values().all(is_blank),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

fn scalar(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn is_inline(value: &Value) -> bool {
    match value {
        Value::Bool(_) | Value::Number(_) => true,
        Value::String(s) => !s.contains('\n'),
        _ => false,
    }
}

fn object(out: &mut String, map: &Map<String, Value>, indent: usize) {
    for (key, value) in map.iter().filter(|(_, v)| !is_blank(v)) {
        field(out, key, value, indent);
    }
}

fn field(out: &mut String, key: &str, value: &Value, indent: usize) {
    let pad = " ".repeat(indent);
    match value {
        Value::Object(map) => {
            push_line(out, &format!("{pad}{key}:"));
            object(out, map, indent + 2);
        }
        Value::Array(items) => {
            let shown: Vec<&Value> = items.iter().filter(|v| !is_blank(v)).collect();
            let joined = shown
                .iter()
                .map(|v| scalar(v))
                .collect::<Vec<_>>()
                .join(", ");
            if shown.iter().all(|v| is_inline(v)) && joined.len() <= 100 {
                push_line(out, &format!("{pad}{key}: {joined}"));
            } else {
                push_line(out, &format!("{pad}{key}:"));
                list(out, items, indent + 2);
            }
        }
        Value::String(s) if s.contains('\n') => {
            push_line(out, &format!("{pad}{key}:"));
            for line in s.lines() {
                push_line(out, &format!("{pad}  {line}"));
            }
        }
        other => push_line(out, &format!("{pad}{key}: {}", scalar(other))),
    }
}

fn list(out: &mut String, items: &[Value], indent: usize) {
    let pad = " ".repeat(indent);
    for item in items.iter().filter(|v| !is_blank(v)) {
        let mut block = String::new();
        match item {
            Value::Object(map) => object(&mut block, map, indent + 2),
            Value::Array(inner) => list(&mut block, inner, indent + 2),
            Value::String(s) => {
                for line in s.lines() {
                    push_line(&mut block, &format!("{pad}  {line}"));
                }
            }
            other => push_line(&mut block, &format!("{pad}  {}", scalar(other))),
        }
        // The item's first line carries the dash.
        let body = block.get(indent + 2..).unwrap_or_default();
        out.push_str(&pad);
        out.push_str("- ");
        out.push_str(body);
    }
}

// ---------------------------------------------------------------- steps

fn status_mark(status: &str) -> &'static str {
    match status {
        "done" => "[x]",
        "in_progress" => "[>]",
        "skipped" => "[-]",
        "blocked" | DECIDED => "[!]",
        _ => "[ ]",
    }
}

/// A blocked step a person decided to leave undone (SPEC-702 FB-001), as a line shows it.
const DECIDED: &str = "blocked, left undone by a person's decision";

/// The status a step line shows: a decided blocked step says so.
fn shown_status(status: &str, decided: bool) -> &str {
    if decided && status == "blocked" {
        DECIDED
    } else {
        status
    }
}

fn status_words(status: &str) -> &str {
    match status {
        "in_progress" => "in progress",
        other => other,
    }
}

/// One step as a checklist line: `3 [>] Title (in progress, effort 2)` and its note.
fn step_line(
    out: &mut String,
    ordinal: u64,
    status: &str,
    title: &str,
    effort: u64,
    note: Option<&str>,
) {
    let mut extra = Vec::new();
    if matches!(status, "in_progress" | "skipped" | "blocked" | DECIDED) {
        extra.push(status_words(status).to_owned());
    }
    if effort > 1 {
        extra.push(format!("effort {effort}"));
    }
    let extra = if extra.is_empty() {
        String::new()
    } else {
        format!(" ({})", extra.join(", "))
    };
    push_line(
        out,
        &format!("{ordinal} {} {title}{extra}", status_mark(status)),
    );
    if let Some(note) = note {
        push_line(out, &format!("    note: {}", one_line(note)));
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The record of `steps_get`, `steps_set` and `step_update`, when `value` is one.
fn plan_record(value: &Value) -> Option<PlanRecord> {
    PlanRecord::deserialize(value).ok()
}

fn progress_line(progress: &PlanProgress) -> String {
    let PlanProgress {
        done,
        total,
        percent,
        ..
    } = progress;
    if *total == 0 {
        return "No steps yet: set the plan with steps_set.".to_owned();
    }
    let first = at_first(progress.first_total);
    format!("Progress: {done}/{total} steps done{first}, {percent}% by effort.")
}

/// " (N at first)" for a plan that grew since its first step was finished (`first_total`,
/// SPEC-484 PLN-010), so the count is not read as the plan it began with; empty otherwise.
fn at_first(first_total: Option<u32>) -> String {
    first_total.map_or_else(String::new, |first| format!(" ({first} at first)"))
}

fn nudges(out: &mut String, record: &PlanRecord) {
    let items: Vec<&str> = record
        .nudges
        .iter()
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .collect();
    match items.as_slice() {
        [] => {}
        [one] => push_line(out, &format!("Nudge: {one}")),
        many => {
            push_line(out, "Nudges:");
            for nudge in many {
                push_line(out, &format!("- {nudge}"));
            }
        }
    }
}

/// `steps_get` / `steps_set`: the plan as a checklist, the progress and the nudges. Step ids and
/// times are left out: steps are named by ordinal or title.
fn plan(record: &PlanRecord, set: bool) -> String {
    let mut out = String::new();
    let count = record.steps.len();
    if set {
        push_line(
            &mut out,
            &format!(
                "Plan set: {count} step{}.",
                if count == 1 { "" } else { "s" }
            ),
        );
    }
    push_line(&mut out, &progress_line(&record.progress));
    for step in &record.steps {
        step_line(
            &mut out,
            u64::from(step.ordinal),
            shown_status(&step.status, step.decided),
            title(&step.title),
            u64::from(step.effort),
            step.note.as_deref().and_then(shown),
        );
    }
    nudges(&mut out, record);
    out
}

/// `step_update`: the step that changed, the progress, what is next and the nudges.
fn step_update(record: &PlanRecord) -> Option<String> {
    let updated = record.updated.as_ref()?;
    let decided = record
        .steps
        .iter()
        .any(|step| step.ordinal == updated.ordinal && step.decided);
    let mut out = format!(
        "Step {} \"{}\" is {}.\n",
        updated.ordinal,
        title(&updated.title),
        status_words(shown_status(&updated.status, decided))
    );
    push_line(&mut out, &progress_line(&record.progress));
    let open = |wanted: &[&str]| {
        record
            .steps
            .iter()
            .find(|step| step.ordinal != updated.ordinal && wanted.contains(&step.status.as_str()))
    };
    let next = open(&["pending", "blocked"]).or_else(|| open(&["in_progress"]));
    match next {
        Some(step) => push_line(
            &mut out,
            &format!(
                "Next: {} \"{}\" ({}).",
                step.ordinal,
                title(&step.title),
                status_words(&step.status)
            ),
        ),
        None if matches!(updated.status.as_str(), "done" | "skipped") => {
            push_line(&mut out, "Every step is finished.");
        }
        None => {}
    }
    nudges(&mut out, record);
    Some(out)
}

// ---------------------------------------------------------------- CI

fn duration(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    match (secs / 3600, secs / 60 % 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// `<id> <label> <sha>: <state> in <duration> — <reason>`.
fn run_head(run: &Value) -> Option<String> {
    let id = text(run, "id")?;
    let state = text(run, "state")?;
    let mut head = format!(
        "{id} {} {}: {state}",
        text(run, "label").unwrap_or("?"),
        short_sha(text(run, "sha").unwrap_or("?"))
    );
    if let Some(ms) = run
        .get("duration_ms")
        .and_then(Value::as_i64)
        .filter(|ms| *ms > 0)
    {
        head.push_str(&format!(" in {}", duration(ms)));
    }
    if let Some(reason) = text(run, "reason") {
        head.push_str(&format!(" — {}", one_line(reason)));
    }
    if let Some(status) = text(run, "status").filter(|s| *s != "published") {
        head.push_str(&format!(" (commit status: {status})"));
    }
    Some(head)
}

fn job_name(job: &Value) -> String {
    let name = text(job, "name").unwrap_or("?");
    match text(job, "matrix") {
        Some(matrix) => format!("{name} [{matrix}]"),
        None => name.to_owned(),
    }
}

/// A job that waited at least this long before it started says so in a run's list (SPEC-435).
const WAIT_SHOWN_MS: i64 = 60_000;

/// One job: `quality failed (exit 1) in 6m 30s: reason`, or `websites passed, waited 39m 0s, ran
/// 44m 2s` when it waited a second or more before it started (SPEC-435 JTL-004); the run's own
/// reason is not repeated.
fn job_state(job: &Value, run_reason: Option<&str>) -> String {
    let state = text(job, "state").unwrap_or("?");
    let mut out = format!("{} {state}", job_name(job));
    if let Some(code) = job
        .get("exit_code")
        .and_then(Value::as_i64)
        .filter(|c| *c != 0)
    {
        out.push_str(&format!(" (exit {code})"));
    }
    let ran = job
        .get("duration_ms")
        .and_then(Value::as_i64)
        .filter(|ms| *ms > 0);
    match (waited(job).filter(|ms| *ms >= 1000), ran) {
        (Some(waited), Some(ran)) => out.push_str(&format!(
            ", waited {}, ran {}",
            duration(waited),
            duration(ran)
        )),
        (Some(waited), None) => out.push_str(&format!(", waited {}", duration(waited))),
        (None, Some(ran)) => out.push_str(&format!(" in {}", duration(ran))),
        (None, None) => {}
    }
    if let Some(reason) = text(job, "reason").filter(|r| Some(*r) != run_reason) {
        out.push_str(&format!(": {}", one_line(reason)));
    }
    out
}

fn waited(job: &Value) -> Option<i64> {
    job.get("waited_ms").and_then(Value::as_i64)
}

/// The run's jobs on one line; nothing when they all ended like the run and none waited a
/// minute or more before it started.
fn jobs_line(run: &Value) -> Option<String> {
    let jobs = run.get("jobs")?.as_array()?;
    if jobs.is_empty() {
        return None;
    }
    let state = text(run, "state");
    let reason = text(run, "reason");
    let plain = jobs.iter().all(|job| {
        text(job, "state") == state
            && job.get("exit_code").and_then(Value::as_i64).unwrap_or(0) == 0
            && text(job, "reason").is_none_or(|r| Some(r) == reason)
            && waited(job).is_none_or(|ms| ms < WAIT_SHOWN_MS)
    });
    if plain {
        return None;
    }
    let parts: Vec<String> = jobs.iter().map(|job| job_state(job, reason)).collect();
    Some(format!("  {}\n", parts.join(" · ")))
}

/// What a job in force sets beyond its command (SPEC-435 JTL-006): ` (limit 120 min, one run at
/// a time)`, or nothing.
fn job_rules(job: &Value) -> String {
    let mut rules = Vec::new();
    if let Some(minutes) = job.get("timeout_minutes").and_then(Value::as_u64) {
        rules.push(format!("limit {minutes} min"));
    }
    if job.get("exclusive").and_then(Value::as_bool) == Some(true) {
        rules.push("one run at a time".to_owned());
    }
    if rules.is_empty() {
        String::new()
    } else {
        format!(" ({})", rules.join(", "))
    }
}

/// `ci_status` without `run_id`: the jobs in force, the task's pull request and the recent runs,
/// a line each (and its jobs when they did not all end like the run), every command printed once.
fn ci_status(value: &Value) -> Option<String> {
    let runs = value.get("runs")?.as_array()?;
    let mut out = String::new();
    match value.get("ci").filter(|ci| !ci.is_null()) {
        Some(ci) => {
            let jobs = ci.get("jobs").and_then(Value::as_array);
            let source = text(ci, "source").unwrap_or("?");
            push_line(
                &mut out,
                &format!(
                    "CI ({source}): {} job{}",
                    jobs.map_or(0, Vec::len),
                    if jobs.map_or(0, Vec::len) == 1 {
                        ""
                    } else {
                        "s"
                    }
                ),
            );
            for job in jobs.into_iter().flatten() {
                push_line(
                    &mut out,
                    &format!(
                        "- {}: {}{}",
                        job_name(job),
                        clip(text(job, "command").unwrap_or(""), COMMAND_CHARS),
                        job_rules(job)
                    ),
                );
            }
        }
        None => push_line(&mut out, "No CI is configured."),
    }
    if let Some(problem) = text(value, "problem") {
        push_line(&mut out, &format!("Problem: {problem}"));
    }
    if let Some(workflows) = value
        .get("github_actions_workflows")
        .filter(|w| !is_blank(w))
    {
        push_line(
            &mut out,
            "GitHub Actions workflows still in the repository:",
        );
        push_line(&mut out, &outline(workflows));
    }
    let playground = value
        .get("playground")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match value.get("pull_request").and_then(Value::as_u64) {
        Some(number) => push_line(&mut out, &format!("Your pull request: #{number}.")),
        // SPEC-163: a playground's task is tested as its head merged into the integration branch.
        None if playground => push_line(
            &mut out,
            "This is a playground: `delivery_merge` tests your head merged into the integration \
             branch (the Task runs) before it squashes.",
        ),
        None => push_line(&mut out, "Your task has no pull request yet."),
    }
    if runs.is_empty() {
        push_line(&mut out, "No runs yet.");
    } else {
        push_line(&mut out, "Recent runs (yours first):");
    }
    for run in runs {
        let mine = run
            .get("this_task")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        push_line(
            &mut out,
            &format!("- {}{}", run_head(run)?, if mine { " (yours)" } else { "" }),
        );
        out.push_str(&jobs_line(run).unwrap_or_default());
    }
    if let Some(note) = text(value, "note") {
        push_line(&mut out, note);
    }
    Some(out)
}

/// `ci_status` with `run_id`, and the person's `ci_run` (`tool`, which the hints name): the run,
/// each job's state and, for the jobs that failed, errored or
/// were skipped (or the job asked for by `job` whatever its state), its failing tests' output
/// kept from all of its output, then the end of its output. A failed run also shows the partial
/// failure blocks retained by siblings stopped by fail-fast.
fn ci_run(value: &Value, wanted: Option<&str>, tool: &str) -> Option<String> {
    let jobs = value.get("jobs")?.as_array()?;
    let reason = text(value, "reason");
    let mut out = format!("Run {}\n", run_head(value)?);
    let named = |job: &Value| {
        wanted.is_some_and(|w| {
            text(job, "name") == Some(w) || job_name(job) == w || text(job, "id") == Some(w)
        })
    };
    if let Some(wanted) = wanted
        && !jobs.iter().any(&named)
    {
        let names: Vec<String> = jobs.iter().map(job_name).collect();
        push_line(
            &mut out,
            &format!(
                "This run has no job named \"{wanted}\"; its jobs: {}.",
                names.join(", ")
            ),
        );
    }
    let mut hidden = false;
    let mut failures_left = FAILURES_SHOWN;
    let lookup_position = out.len();
    let mut partial_jobs = Vec::new();
    for job in jobs {
        push_line(&mut out, &format!("- {}", job_state(job, reason)));
        // A skipped job's output says why nothing was checked (SPEC-162).
        let failed = matches!(text(job, "state"), Some("failed" | "error" | "skipped"));
        let show = if wanted.is_some() { named(job) } else { failed };
        let partial = text(value, "state") == Some("failed")
            && text(job, "state") == Some("cancelled")
            && !crate::ci::sibling_failure_names(
                text(job, "reason"),
                text(job, "failures").unwrap_or_default(),
            )
            .is_empty();
        if wanted.is_none() && partial {
            partial_jobs.push(job_name(job));
        }
        if show {
            push_line(
                &mut out,
                &format!("  $ {}", text(job, "command").unwrap_or("")),
            );
        }
        // A stopped sibling contributes only retained blocks to the default run detail.
        if (show || (wanted.is_none() && partial))
            && let Some(failures) = text(job, "failures").filter(|f| !f.trim().is_empty())
        {
            let label = if partial {
                "Partial failing tests"
            } else {
                "Failing tests"
            };
            if wanted.is_some() || failures.len() <= failures_left {
                failures_left = failures_left.saturating_sub(failures.len());
                push_line(
                    &mut out,
                    &format!(
                        "  {label} of {} (kept from all of its output):",
                        job_name(job)
                    ),
                );
                push_line(&mut out, failures.trim_end());
            } else {
                push_line(
                    &mut out,
                    &format!(
                        "  {label} of {}: not shown here; {tool} with this run_id and job set to its name.",
                        job_name(job)
                    ),
                );
            }
        }
        match text(job, "output") {
            Some(output) if show => {
                push_line(
                    &mut out,
                    &format!("  Output of {} (its end):", job_name(job)),
                );
                push_line(&mut out, output.trim_end());
            }
            Some(_) => hidden = true,
            None => {}
        }
    }
    // MCP may truncate long output tails. Keep every partial job's lookup ahead of them.
    if !partial_jobs.is_empty() {
        out.insert_str(lookup_position, &format!(
            "Partial failing tests in {}. For full details, set job to its name with this run_id.\n",
            partial_jobs.join(", ")
        ));
    }
    if hidden {
        push_line(
            &mut out,
            &format!("Another job's output: {tool} with this run_id and job set to its name."),
        );
    }
    Some(out)
}

// ---------------------------------------------------------------- delivery

/// `delivery_status`: the stage, the pull request, the spec, what blocks and what is next. The
/// delivery rules themselves are in the session briefing and the tools' descriptions.
fn delivery_status(value: &Value) -> Option<String> {
    let stage = text(value, "stage")?;
    let mut out = match text(value, "environment") {
        Some(env) => format!("Stage: {stage} ({env}).\n"),
        None => format!("Stage: {stage}.\n"),
    };
    // Another task's merged pull request delivered this task's result (SPEC-702 FB-002).
    if let Some(pr) = value.pointer("/delivered_by/pr").and_then(Value::as_u64) {
        let sha = value
            .pointer("/delivered_by/merged_sha")
            .and_then(Value::as_str)
            .map(|sha| format!(" (merged as {sha})"))
            .unwrap_or_default();
        push_line(&mut out, &format!("Delivered by pull request #{pr}{sha}."));
    }
    match value.get("pull_request").filter(|pr| !pr.is_null()) {
        Some(pr) => {
            push_line(
                &mut out,
                &format!(
                    "Pull request #{} {} into {}, checks {}: {}",
                    pr.get("number").and_then(Value::as_u64)?,
                    text(pr, "state").unwrap_or("?"),
                    text(pr, "base").unwrap_or("?"),
                    text(pr, "checks").unwrap_or("?"),
                    text(pr, "title").unwrap_or("")
                ),
            );
            if let Some(url) = text(pr, "url") {
                push_line(&mut out, &format!("  {url}"));
            }
        }
        None => push_line(&mut out, "No pull request yet."),
    }
    if let Some(evidence) = value.get("evidence").filter(|e| !e.is_null()) {
        use serde::Deserialize;
        let evidence = crate::delivery::evidence::MergeEvidence::deserialize(evidence).ok()?;
        push_line(
            &mut out,
            &format!(
                "Verification evidence for {} at {}: {}",
                evidence.branch, evidence.merged_sha, evidence.url
            ),
        );
        push_line(
            &mut out,
            "When the project accepts task evidence, cite the matching run IDs and link in the verification step's step_update note and closing summary. Keep required checks open until verified, including manual or hardware checks. Commit required source evidence and changelog work through review.",
        );
        if evidence.runs.is_empty() {
            push_line(&mut out, "No matching CI or environment run recorded.");
        }
        for run in evidence.runs {
            push_line(
                &mut out,
                &format!(
                    "  {} {} at {}: {} (run {})",
                    run.kind, run.reference, run.sha, run.state, run.run_id
                ),
            );
            if let Some(reason) = &run.reason {
                push_line(&mut out, reason);
            }
            for check in run.checks {
                let mut line = format!("    {}: {}", check.name, check.state);
                if let Some(reason) = check.reason.filter(|r| Some(r) != run.reason.as_ref()) {
                    line.push_str(&format!(" ({reason})"));
                }
                push_line(&mut out, &line);
            }
        }
        if let Some(cursor) = evidence.next_before {
            push_line(
                &mut out,
                &format!(
                    "Read older attempts with delivery_status {}.",
                    serde_json::json!({"merged_sha": evidence.merged_sha, "before": cursor})
                ),
            );
        }
    }
    // A merged task's staging request (SPEC-575 MFS-013).
    if let Some(staging) = text(value, "staging") {
        push_line(&mut out, staging);
    }
    let problems: Vec<&str> = value
        .get("spec_problems")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let valid = value
        .get("spec_valid")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match (text(value, "spec_path"), valid) {
        (Some(path), true) => push_line(&mut out, &format!("Spec {path}: valid.")),
        (Some(path), false) => push_line(&mut out, &format!("Spec {path}: not valid.")),
        (None, true) => {}
        (None, false) => push_line(&mut out, "Spec: missing."),
    }
    for problem in problems {
        push_line(&mut out, &format!("- {problem}"));
    }
    if let Some(open) = value
        .get("steps_open")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
    {
        push_line(&mut out, &format!("Open steps: {open}."));
    }
    // The current or just-delivered pull request's review rounds.
    let rounds = value.get("review_rounds").and_then(Value::as_array);
    if let Some(rounds) = rounds.filter(|r| !r.is_empty()) {
        push_line(&mut out, "Review rounds of this pull request:");
        for round in rounds {
            let model = text(round, "model_answered")
                .or_else(|| text(round, "model"))
                .unwrap_or("?");
            let model = if model.starts_with("claude-") {
                yulius_domain::harness::claude_model_name(model)
            } else {
                model.to_owned()
            };
            let state = match (text(round, "verdict"), round["reported"].as_bool()) {
                (Some(verdict), _) => verdict.replace('_', " "),
                (None, Some(true)) => "no verdict".to_owned(),
                _ if round["cut_off"].as_bool() == Some(true) => {
                    "cut off by a usage limit".to_owned()
                }
                // Its pull request merged: nothing waits for its report any more (SPEC-633).
                _ if text(round, "merged_at").is_some() => {
                    "unreported (the pull request merged without its report)".to_owned()
                }
                _ => "no report yet".to_owned(),
            };
            push_line(
                &mut out,
                &format!(
                    "- round {} on {model}: {state}",
                    round["round"].as_u64().unwrap_or(0)
                ),
            );
        }
    }
    let blocked = value.get("blocked").and_then(Value::as_array);
    if let Some(blocked) = blocked.filter(|b| !b.is_empty()) {
        push_line(&mut out, "Refused now:");
        for item in blocked {
            push_line(
                &mut out,
                &format!(
                    "- {}: {}",
                    text(item, "action").unwrap_or("?"),
                    text(item, "reason").unwrap_or("")
                ),
            );
        }
    }
    let lines = |key: &str| -> Vec<String> {
        value
            .get(key)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    for note in lines("notes") {
        push_line(&mut out, &format!("Note: {note}"));
    }
    let people = lines("next_actions_for_people");
    if !people.is_empty() {
        push_line(
            &mut out,
            &format!("Next for people: {}.", people.join(", ")),
        );
    }
    if let Some(access) = text(value, "checks_access") {
        push_line(&mut out, &format!("Checks access: {access}"));
    }
    if let Some(profile) = value.get("profile").filter(|p| !p.is_null()) {
        out.push_str(&profile_line(profile));
    }
    Some(out)
}

fn profile_line(profile: &Value) -> String {
    let flag = |key: &str| profile.get(key).and_then(Value::as_bool);
    let mut out = format!(
        "Profile {}: {} merge into {}, {} promotion to {}",
        text(profile, "preset").unwrap_or("?"),
        text(profile, "merge").unwrap_or("?"),
        text(profile, "integration_branch").unwrap_or("?"),
        text(profile, "promote").unwrap_or("?"),
        text(profile, "production_branch").unwrap_or("?"),
    );
    if flag("auto_promote") == Some(true) {
        out.push_str(" (automatic)");
    }
    match flag("require_checks") {
        Some(true) => out.push_str("; checks required"),
        Some(false) => out.push_str("; checks not required"),
        None => {}
    }
    out.push_str(".\n");
    for env in profile
        .get("environments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let mut line = format!(
            "- environment {} after {}, verified by {}",
            text(env, "name").unwrap_or("?"),
            text(env, "after").unwrap_or("?"),
            text(env, "verify").unwrap_or("?")
        );
        if let Some(command) = text(env, "command") {
            line.push_str(&format!(": {}", clip(command, COMMAND_CHARS)));
        }
        push_line(&mut out, &line);
    }
    out
}

// ---------------------------------------------------------------- tasks

/// `#63 Title · running (done) · branch b · steps 7/7, 100% · after #60 · spec p · created c ·
/// updated u`.
fn task_line(task: &Value) -> Option<String> {
    let number = task.get("number")?.as_u64()?;
    let mut parts = vec![format!("#{number} {}", text(task, "title").unwrap_or(""))];
    let status = text(task, "status").unwrap_or("?");
    parts.push(match text(task, "activity") {
        Some(activity) if activity != status => format!("{status} ({activity})"),
        _ => status.to_owned(),
    });
    // It runs alone in its project (SPEC-071), and what a queued task waits for (SPEC-689
    // QWT-003); `task_get` says the latter under "Waits for".
    if task.get("supertask").and_then(Value::as_bool) == Some(true) {
        parts.push("supertask".to_owned());
    }
    if task.get("waits_for").is_none()
        && let Some(reason) = text(task, "queue_reason")
    {
        parts.push(format!("waits: {reason}"));
    }
    if let Some(harness) = text(task, "harness").filter(|h| *h != "claude") {
        parts.push(format!("agent {harness}"));
    }
    if let Some(branch) = text(task, "branch") {
        parts.push(format!("branch {branch}"));
    }
    if let Some(number) = task.pointer("/parked_pr/number").and_then(Value::as_u64) {
        parts.push(format!("PR #{number}"));
    }
    if let Some(steps) = task
        .get("steps")
        .and_then(|steps| PlanProgress::deserialize(steps).ok())
        .filter(|steps| steps.total > 0)
    {
        let mut s = format!(
            "steps {}/{}{}, {}%",
            steps.done,
            steps.total,
            at_first(steps.first_total),
            steps.percent
        );
        // Open by a person's decision (SPEC-702 FB-001): shown, not asked about.
        match task.pointer("/steps/decided").and_then(Value::as_u64) {
            Some(n) if n > 0 => s.push_str(&format!(", {n} left by a decision")),
            _ => {}
        }
        if let Some(current) = steps.current.as_deref().and_then(shown) {
            s.push_str(&format!(", now \"{current}\""));
        }
        parts.push(s);
    }
    if let Some(after) = task.get("runs_after").and_then(Value::as_u64) {
        parts.push(format!("after #{after}"));
    }
    // The whole rule, as stored (SPEC-487 CHN-004).
    if let Some(rule) = text(task, "start_rule") {
        parts.push(format!("start rule `{rule}`"));
    }
    if let Some(blocked) = text(task, "start_blocked") {
        parts.push(format!("will not start by itself: {blocked}"));
    }
    // What it runs on (SPEC-487 SUB-002).
    if let Some(subscription) = text(task, "subscription") {
        parts.push(format!("on subscription \"{subscription}\""));
    }
    if let Some(model) = text(task, "model") {
        parts.push(format!("model {model}"));
    }
    if let Some(effort) = text(task, "effort") {
        parts.push(format!("effort {effort}"));
    }
    // Why it waits for a person or is held (SPEC-487 QST-001), in its page's words.
    parts.extend(waits_why(task));
    if let Some(spec) = text(task, "spec_path") {
        parts.push(format!("spec {spec}"));
    }
    // When it was created matters to an automation that reviews what merged since (docs).
    if let Some(created) = text(task, "created_at") {
        parts.push(format!("created {created}"));
    }
    if let Some(updated) = text(task, "updated_at") {
        parts.push(format!("updated {updated}"));
    }
    Some(parts.join(" · "))
}

/// Why a task waits for a person or is held, one part each: its agent's request, the reason
/// of its flag, a prompt Yulius held, a pause. The words after each colon are the agent's or
/// Claude Code's own.
fn waits_why(task: &Value) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some(stage) = text(task, "staging_wait") {
        parts.push(stage.to_owned());
    }
    if let Some(stage) = text(task, "staging_outcome") {
        parts.push(stage.to_owned());
    }
    // Its armed merge waits only for the red gate's repair (SPEC-688 GHW-004): nobody's to do.
    if let Some(tasks) = task.pointer("/gate_wait/tasks").and_then(Value::as_array) {
        parts.push(format!(
            "its armed merge waits for the repair of the integration branch's red gate ({}): \
             nobody is asked, it merges by itself",
            gate_repairers(tasks)
        ));
    }
    if text(task, "shows") == Some("needs_you") {
        parts.push("NEEDS ITS PERSON".to_owned());
        if let Some(reason) = text(task, "wait_reason") {
            parts.push(reason.to_owned());
        }
        if task.get("needs_you").and_then(Value::as_object).is_none()
            && task.get("attention").and_then(Value::as_object).is_none()
            && let Some(notice) = task.get("needs_you_notice").and_then(Value::as_object)
        {
            let notice_val = Value::Object(notice.clone());
            if text(task, "wait_reason").is_none()
                && let Some(happened) = text(&notice_val, "happened")
            {
                parts.push(happened.to_owned());
            }
            if let Some(action) = text(&notice_val, "action") {
                let mut part = format!("To do: {action}");
                if let Some(link) = text(&notice_val, "link") {
                    part.push_str(&format!(" (where: {link})"));
                }
                parts.push(part);
            }
        }
    }
    if let Some(asked) = task.get("needs_you").filter(|v| v.is_object()) {
        let verb = if asked.get("decision").and_then(Value::as_bool) == Some(true) {
            "decide"
        } else {
            "do"
        };
        // The task's own words, quoted as data.
        let mut part = format!(
            "asks its person to {verb}: \"{}\"",
            text(asked, "action").unwrap_or("?")
        );
        for (label, key) in [("what happened", "happened"), ("problem", "problem")] {
            if let Some(said) = text(asked, key) {
                part.push_str(&format!(" ({label}: \"{said}\")"));
            }
        }
        if let Some(link) = text(asked, "link") {
            part.push_str(&format!(" (where: {link})"));
        }
        // Whom it waits for besides its owner (SPEC-512 ANS-001): only they and the owner answer.
        if asked.get("named").and_then(Value::as_bool) == Some(true) {
            let who: Vec<String> = asked
                .get("who")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(|login| format!("@{login}"))
                        .collect()
                })
                .unwrap_or_default();
            if who.is_empty() {
                part.push_str(" (answered by its owner only)");
            } else {
                part.push_str(&format!(" (answered by its owner and {})", who.join(", ")));
            }
        }
        // A problem of the whole sandbox, shared with its other tasks that name it (SPEC-494).
        // The same access change asked by other tasks of its owner shares one request (SPEC-702
        // ZC-003): its key is a digest, said in words.
        if let Some(cause) = text(asked, "cause") {
            if cause.starts_with(crate::needs_you::ACCESS_CAUSE) {
                part.push_str(" (one request with the other tasks asking this access change)");
            } else {
                part.push_str(&format!(" (shared problem of the sandbox: {cause})"));
            }
        }
        if let Some(at) = text(asked, "at") {
            part.push_str(&format!(" (asked {at})"));
        }
        parts.push(part);
    }
    if let Some(flag) = task.get("attention").filter(|v| v.is_object()) {
        let terminal = text(flag, "kind") == Some("terminal");
        let by = if terminal {
            "Claude Code asks in its terminal"
        } else {
            "flagged by Yulius"
        };
        let said = [
            text(flag, "problem"),
            text(flag, "action"),
            text(flag, "link"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
        parts.push(match (said.is_empty(), terminal) {
            (true, _) => by.to_owned(),
            // Claude Code's own words, quoted as data.
            (false, true) => format!("{by}: \"{said}\""),
            (false, false) => format!("{by}: {said}"),
        });
    }
    if let Some(held) = task.get("held_prompt").filter(|v| v.is_object()) {
        let class = text(held, "class").unwrap_or("?");
        parts.push(match text(held, "excerpt") {
            Some(excerpt) => format!("holds a typed prompt ({class}): \"{excerpt}\""),
            None => format!("holds a typed prompt ({class}) for its person's decision"),
        });
    }
    if let Some(pause) = task.get("pause").filter(|v| v.is_object()) {
        let by = match (
            text(pause, "by"),
            pause.get("user").and_then(|u| text(u, "login")),
        ) {
            (Some("person"), Some(login)) => format!("paused by @{login}"),
            (Some("update"), _) => "held for an update of Yulius".to_owned(),
            _ => "paused".to_owned(),
        };
        parts.push(by);
    }
    parts
}

/// The tasks a red gate's failures are attributed to, as a line names them: `task #450`,
/// `tasks #3, #7`, or `no task named`.
pub(crate) fn gate_repairers(tasks: &[Value]) -> String {
    let numbers: Vec<String> = tasks
        .iter()
        .filter_map(Value::as_u64)
        .map(|number| format!("#{number}"))
        .collect();
    match numbers.as_slice() {
        [] => "no task named".to_owned(),
        [one] => format!("task {one}"),
        many => format!("tasks {}", many.join(", ")),
    }
}

/// `tasks_list`: one line per task, the caller's own first. Tasks are named by number in every
/// tool, so their ids are left out.
fn tasks_list(value: &Value) -> Option<String> {
    let tasks = value.get("tasks")?.as_array()?;
    let mut out = String::new();
    if let Some(wait) = text(value, "github_wait") {
        push_line(&mut out, wait);
    } else if let Some(note) = value.get("github_refresh_note").and_then(Value::as_str) {
        push_line(&mut out, note);
    }
    if let Some(you) = value.get("you").filter(|v| !v.is_null()) {
        push_line(&mut out, &format!("You: {}", task_line(you)?));
    }
    if tasks.is_empty() {
        push_line(&mut out, "No other tasks match.");
        return Some(out);
    }
    push_line(
        &mut out,
        &format!("Tasks ({}, most recently updated first):", tasks.len()),
    );
    for task in tasks {
        let mut line = format!("- {}", task_line(task)?);
        // A personal task's free text is withheld (SPEC-625 PSV-004): the row says so.
        if task.get("withheld").is_some_and(Value::is_string) {
            line.push_str(" · its texts withheld: it holds its owner's personal secrets");
        }
        push_line(&mut out, &line);
    }
    Some(out)
}

/// `task_get`: the task's line, its owner, delivery, claims and waits (SPEC-625), its steps as
/// a checklist, its prompt, its screen and what is withheld.
fn task_get(value: &Value) -> Option<String> {
    let mut out = format!("{}\n", task_line(value)?);
    peer_lines(&mut out, value);
    if let Some(steps) = value
        .get("steps_list")
        .and_then(Value::as_array)
        .filter(|s| !s.is_empty())
    {
        push_line(&mut out, "Steps:");
        for (index, step) in steps.iter().enumerate() {
            step_line(
                &mut out,
                index as u64 + 1,
                shown_status(
                    text(step, "status").unwrap_or("pending"),
                    step.get("decided").and_then(Value::as_bool) == Some(true),
                ),
                text(step, "title").unwrap_or("(untitled)"),
                0,
                text(step, "note"),
            );
        }
    }
    if let Some(history) = value
        .get("wait_history")
        .and_then(Value::as_array)
        .filter(|h| !h.is_empty())
    {
        push_line(&mut out, "Wait history:");
        for entry in history {
            let at = text(entry, "at").unwrap_or("?");
            let source = text(entry, "source").unwrap_or("system");
            let happened = text(entry, "happened").unwrap_or("");
            let action = text(entry, "action").unwrap_or("");
            let mut line = format!("- [{at}] ({source}) {happened}");
            if !action.is_empty() {
                line.push_str(&format!(" To do: {action}"));
            }
            if let Some(link) = text(entry, "link") {
                line.push_str(&format!(" ({link})"));
            }
            if let Some(resolved) = text(entry, "resolved_at") {
                line.push_str(&format!(" [resolved {resolved}]"));
            }
            push_line(&mut out, &line);
        }
    }
    if let Some(brief) = text(value, "brief") {
        push_line(&mut out, &format!("Brief: {}", one_line(brief)));
    }
    if let Some(prompt) = text(value, "prompt") {
        push_line(&mut out, "Prompt:");
        push_line(&mut out, prompt.trim_end());
    }
    // The agent's own words, quoted as data.
    if let Some(words) = text(value, "last_words") {
        push_line(&mut out, &format!("Last words: {}", one_line(words)));
    }
    if let Some(screen) = value.get("screen").filter(|s| s.is_object()) {
        let from = text(screen, "from").unwrap_or("none");
        match text(screen, "text").filter(|t| !t.trim().is_empty()) {
            Some(shown) => {
                push_line(&mut out, &format!("Screen ({from}):"));
                push_line(&mut out, shown.trim_end());
            }
            None => push_line(&mut out, &format!("Screen: nothing shown ({from})")),
        }
    }
    if let Some(why) = text(value, "withheld") {
        push_line(&mut out, &format!("Withheld: {why}"));
    }
    Some(out)
}

/// `Owner: @bob · PR #41 (pr_open) · merge armed`, then `Claims: …` and `Waits for: …`, each
/// when the answer has it (SPEC-625 PSV-001).
fn peer_lines(out: &mut String, value: &Value) {
    let mut head = Vec::new();
    if let Some(owner) = text(value, "owner") {
        head.push(format!("Owner: @{owner}"));
    }
    if let Some(delivery) = value.get("delivery").filter(|d| d.is_object()) {
        let stage = text(delivery, "stage").unwrap_or("none");
        head.push(match delivery.get("pr").and_then(Value::as_u64) {
            Some(pr) => format!("PR #{pr} ({stage})"),
            None if stage == "none" => "no pull request yet".to_owned(),
            None => format!("delivery {stage}"),
        });
        if delivery.get("merge_armed").and_then(Value::as_bool) == Some(true) {
            head.push("merge armed".to_owned());
        }
    }
    if !head.is_empty() {
        push_line(out, &head.join(" · "));
    }
    if let Some(claims) = value.get("claims").and_then(Value::as_array) {
        let shown: Vec<String> = claims
            .iter()
            .filter_map(|claim| {
                let pattern = text(claim, "pattern")?;
                // The task's own words, quoted as data.
                Some(
                    match text(claim, "note").map(one_line).filter(|n| !n.is_empty()) {
                        Some(note) => format!("{pattern} (\"{note}\")"),
                        None => pattern.to_owned(),
                    },
                )
            })
            .collect();
        push_line(
            out,
            &if shown.is_empty() {
                "Claims: none".to_owned()
            } else {
                format!("Claims: {}", shown.join(", "))
            },
        );
    }
    if let Some(waits) = value.get("waits_for").and_then(Value::as_array) {
        let waits: Vec<&str> = waits.iter().filter_map(Value::as_str).collect();
        if !waits.is_empty() {
            push_line(out, &format!("Waits for: {}", waits.join("; ")));
        }
    }
}

// ---------------------------------------------------------------- sessions

/// `session_read`: which session and range, then the transcript text as it was rendered.
fn session_read(value: &Value) -> Option<String> {
    let body = text(value, "text")?;
    let mut head = format!(
        "Session {} \"{}\"",
        text(value, "id")?,
        text(value, "title").unwrap_or("")
    );
    if let Some(number) = value.get("task_number").and_then(Value::as_u64) {
        head.push_str(&format!(" (task #{number})"));
    } else if let Some(author) = text(value, "author") {
        head.push_str(&format!(" (imported by @{author})"));
    }
    head.push_str(&format!(
        ", from line {}",
        value.get("from").and_then(Value::as_u64).unwrap_or(0)
    ));
    let next = value.get("next_from").and_then(Value::as_u64);
    if value.get("tail").and_then(Value::as_bool) == Some(true) {
        // The session's end (SPEC-487 QST-003).
        head.push_str(" to its end so far");
        if value.get("earlier").and_then(Value::as_bool) == Some(true) {
            head.push_str(" (earlier lines left out)");
        }
        if let Some(next) = next {
            head.push_str(&format!("; what comes later: from: {next}."));
        }
    } else {
        match next {
            Some(next) => head.push_str(&format!("; continue with from: {next}.")),
            None => head.push_str("; this is the end of the session."),
        }
    }
    Some(format!("{head}\n{}", body.trim_end()))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use yulius_contracts::api::ci::{CiJob, CiRun};
    use yulius_contracts::api::git::{BlockedAction, Delivery, PullView};

    use super::{outline, render};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn parked_task_text_names_the_verified_pull_beside_its_reason() {
        let task = json!({"number":325,"title":"Finish compatibility","status":"parked",
            "shows":"needs_you","parked_pr":{"number":1461,"open":true},"wait_reason":"Checks failed."});
        for output in [
            render("task_get", &json!({}), &task),
            render("tasks_list", &json!({}), &json!({"tasks":[task]})),
        ] {
            assert!(output.contains("PR #1461"), "{output}");
            assert!(output.contains("Checks failed."), "{output}");
        }
    }

    /// SPEC-633 RRE-003 (#1726): a round with no report whose pull request merged reads
    /// unreported, not as one still waiting for its report; a cut-off one keeps its reason.
    #[test]
    fn delivery_status_reads_a_round_its_merge_left_open_as_unreported() {
        let value = json!({"stage": "merged_integration", "review_rounds": [
            {"round": 1, "model": "claude-fable-5-2", "verdict": "approve", "reported": true,
             "cut_off": false, "merged_at": "2026-11-23T11:05:00Z"},
            {"round": 2, "model": "claude-fable-5-2", "verdict": null, "reported": false,
             "cut_off": false, "merged_at": "2026-11-23T11:05:00Z"},
            {"round": 3, "model": "claude-fable-5-2", "verdict": null, "reported": false,
             "cut_off": true, "merged_at": "2026-11-23T11:05:00Z"}
        ]});
        let text = render("delivery_status", &json!({}), &value);
        for line in [
            "- round 1 on Fable 5.2: approve",
            "- round 2 on Fable 5.2: unreported (the pull request merged without its report)",
            "- round 3 on Fable 5.2: cut off by a usage limit",
        ] {
            assert!(text.contains(line), "{line:?} in {text}");
        }
        assert!(!text.contains("no report yet"), "{text}");
    }

    /// SPEC-493 REV-005: `delivery_status` lists the review's rounds of the open pull request:
    /// the model that answered (else the one asked for) and how each stands.
    #[test]
    fn delivery_status_lists_the_review_rounds() {
        let value = json!({"stage": "pr_open", "review_rounds": [
            {"round": 1, "model": "claude-fable-5-2", "model_answered": "claude-fable-5-2",
             "verdict": "request_changes", "reported": true, "cut_off": false},
            {"round": 2, "model": "claude-fable-5-2", "verdict": null, "reported": false,
             "cut_off": true},
            {"round": 2, "model": "claude-fable-5-2", "verdict": null, "reported": false,
             "cut_off": false},
            {"round": 3, "model": "claude-opus-5-5", "verdict": null, "reported": true,
             "cut_off": false},
            {"round": 4, "model": "gpt-6.2-astra", "model_answered": "gpt-6.2-sol",
             "verdict": "approve", "reported": true}
        ]});
        let text = render("delivery_status", &json!({}), &value);
        for line in [
            "Review rounds of this pull request:",
            "- round 1 on Fable 5.2: request changes",
            "- round 2 on Fable 5.2: cut off by a usage limit",
            "- round 2 on Fable 5.2: no report yet",
            "- round 3 on Opus 5.5: no verdict",
            "- round 4 on gpt-6.2-sol: approve",
        ] {
            assert!(text.contains(line), "{line:?} in {text}");
        }
        let none = render(
            "delivery_status",
            &json!({}),
            &json!({"stage": "pr_open", "review_rounds": []}),
        );
        assert!(!none.contains("Review rounds"), "{none}");
    }

    const UUID: &str = "d528553f-0fa1-4966-b79f-0b7ea7799dfc";

    fn plan_record() -> Value {
        json!({
            "progress": {"done": 1, "total": 3, "percent": 40, "current": "Build the slice"},
            "steps": [
                {"id": UUID, "ordinal": 1, "title": "Write the spec", "status": "done", "effort": 1, "note": null, "started_at": "2026-10-13T11:34:59Z", "finished_at": "2026-10-13T11:36:06Z"},
                {"id": "bd3b4607-3e1c-4012-9034-6e00301802bb", "ordinal": 2, "title": "Build the slice", "status": "in_progress", "effort": 2, "note": null, "started_at": "2026-10-13T11:36:06Z", "finished_at": null},
                {"id": "af54fc7f-9474-4ff9-a831-ef1765d7e11d", "ordinal": 3, "title": "Review", "status": "pending", "effort": 1, "note": "waits for CI", "started_at": null, "finished_at": null}
            ],
            "nudges": ["Mark \"Review\" in_progress when you start it."]
        })
    }

    /// TOL-002: the plan reads as a checklist; ids and times are not printed.
    #[test]
    fn a_plan_reads_as_a_checklist_without_ids_or_times() {
        let text = render("steps_get", &json!({}), &plan_record());
        assert_eq!(
            text,
            "Progress: 1/3 steps done, 40% by effort.\n\
             1 [x] Write the spec\n\
             2 [>] Build the slice (in progress, effort 2)\n\
             3 [ ] Review\n    note: waits for CI\n\
             Nudge: Mark \"Review\" in_progress when you start it."
        );
        let set = render("steps_set", &json!({}), &plan_record());
        assert!(
            set.starts_with("Plan set: 3 steps.\nProgress: 1/3"),
            "{set}"
        );
        for text in [text, set] {
            assert!(
                !text.contains(UUID) && !text.contains("2026-10-13"),
                "{text}"
            );
            assert!(!text.contains('{'), "{text}");
        }
    }

    /// SPEC-484 PLN-010: where a plan grew since its first step was finished, the count says what
    /// it began with (task #465's "6/6" had been "4/4"); a plan that did not grow says nothing.
    #[test]
    fn a_plan_that_grew_says_what_it_had_at_first() {
        let mut record = plan_record();
        record["progress"] = json!({"done": 6, "total": 11, "percent": 54, "first_total": 4});
        for tool in ["steps_get", "steps_set", "step_update"] {
            record["updated"] = json!({"ordinal": 1, "title": "Write the spec", "status": "done"});
            let text = render(tool, &json!({}), &record);
            assert!(
                text.contains("Progress: 6/11 steps done (4 at first), 54% by effort.\n"),
                "{tool}: {text}"
            );
        }
        let task = |first: Value| {
            json!({
                "task_id": UUID, "number": 465, "title": "Audit", "harness": "claude",
                "status": "running", "activity": "working", "branch": "feat/465-x",
                "spec_path": null,
                "steps": {"done": 6, "total": 11, "percent": 54, "current": "Slice 7", "first_total": first},
                "runs_after": null, "created_at": "2026-11-12T22:12:35Z", "updated_at": "2026-11-13T16:23:07Z"
            })
        };
        let grown = render("task_get", &json!({"number": 465}), &task(json!(4)));
        assert!(
            grown.contains("· steps 6/11 (4 at first), 54%, now \"Slice 7\" ·"),
            "{grown}"
        );
        let listed = render(
            "tasks_list",
            &json!({}),
            &json!({"you": null, "tasks": [task(json!(4))]}),
        );
        assert!(listed.contains("steps 6/11 (4 at first), 54%"), "{listed}");
        let steady = render("task_get", &json!({"number": 465}), &task(Value::Null));
        assert!(
            steady.contains("· steps 6/11, 54%, now \"Slice 7\" ·") && !steady.contains("at first"),
            "{steady}"
        );
    }

    /// TOL-002: an update says which step changed, the progress and what is next.
    #[test]
    fn a_step_update_says_what_changed_and_what_is_next() {
        let mut record = plan_record();
        record["updated"] = json!({"ordinal": 1, "title": "Write the spec", "status": "done"});
        let text = render(
            "step_update",
            &json!({"ordinal": 1, "status": "done"}),
            &record,
        );
        assert_eq!(
            text,
            "Step 1 \"Write the spec\" is done.\n\
             Progress: 1/3 steps done, 40% by effort.\n\
             Next: 3 \"Review\" (pending).\n\
             Nudge: Mark \"Review\" in_progress when you start it."
        );
        assert!(
            !text.contains("Build the slice (in"),
            "the whole plan is not repeated"
        );

        let mut last = plan_record();
        for step in last["steps"].as_array_mut().into_iter().flatten() {
            step["status"] = json!("done");
        }
        last["nudges"] = json!([]);
        last["updated"] = json!({"ordinal": 3, "title": "Review", "status": "done"});
        let text = render("step_update", &json!({}), &last);
        assert!(text.ends_with("Every step is finished."), "{text}");
    }

    /// A blank note is no note and a blank title reads "(untitled)", in the plan, an update and
    /// a task's line, as the record's text always did.
    #[test]
    fn blank_notes_and_titles_read_as_absent() {
        for blank in ["", " "] {
            let mut record = plan_record();
            record["steps"][0]["note"] = json!(blank);
            record["steps"][1]["title"] = json!(blank);
            let text = render("steps_get", &json!({}), &record);
            assert_eq!(
                text,
                "Progress: 1/3 steps done, 40% by effort.\n\
                 1 [x] Write the spec\n\
                 2 [>] (untitled) (in progress, effort 2)\n\
                 3 [ ] Review\n    note: waits for CI\n\
                 Nudge: Mark \"Review\" in_progress when you start it.",
                "{blank:?}"
            );
            record["steps"][2]["title"] = json!(blank);
            record["steps"][2]["status"] = json!("done");
            record["updated"] = json!({"ordinal": 3, "title": blank, "status": "done"});
            let text = render("step_update", &json!({}), &record);
            assert!(
                text.starts_with("Step 3 \"(untitled)\" is done.\n")
                    && text.contains("Next: 2 \"(untitled)\" (in progress)."),
                "{blank:?}: {text}"
            );
            let task = json!({
                "task_id": UUID, "number": 7, "title": "Audit", "harness": "claude",
                "status": "running", "activity": "working", "branch": null, "spec_path": null,
                "steps": {"done": 1, "total": 2, "percent": 50, "current": blank, "first_total": null},
                "runs_after": null, "created_at": "2026-11-12T22:12:35Z", "updated_at": "2026-11-13T16:23:07Z"
            });
            let text = render("task_get", &json!({"number": 7}), &task);
            assert!(
                text.contains("steps 1/2, 50%") && !text.contains("now"),
                "{blank:?}: {text}"
            );
        }
    }

    /// TOL-006: a record a rendering does not recognise is printed whole, as an outline.
    #[test]
    fn an_unrecognised_record_falls_back_to_its_outline() {
        let odd = json!({"steps": "not a list", "extra": 1});
        assert_eq!(
            render("steps_get", &json!({}), &odd),
            "extra: 1\nsteps: not a list"
        );
    }

    /// TOL-001: the outline leaves out empty values and prints text on its own lines.
    #[test]
    fn the_outline_is_readable_text() {
        let value = json!({
            "armed": true,
            "merged": false,
            "checks": "pending",
            "nothing": null,
            "empty": [],
            "none": {"a": null, "b": []},
            "labels": ["type: bug", "priority: high"],
            "next": "Yulius merges this head\nwhen the checks pass.",
            "items": [{"kind": "worktree", "name": "/w/1", "safe": true}, {"kind": "local_branch", "name": "feat/x"}]
        });
        assert_eq!(
            outline(&value),
            "armed: true\nchecks: pending\n\
             items:\n  - kind: worktree\n    name: /w/1\n    safe: true\n  - kind: local_branch\n    name: feat/x\n\
             labels: type: bug, priority: high\nmerged: false\n\
             next:\n  Yulius merges this head\n  when the checks pass."
        );
        assert_eq!(outline(&json!("plain")), "plain");
        assert_eq!(outline(&json!(["a", "b\nc"])), "- a\n- b\n  c");
    }

    fn job(
        name: &str,
        state: &str,
        exit: Option<i32>,
        reason: Option<&str>,
        output: &str,
    ) -> CiJob {
        CiJob {
            id: format!("{name}-id"),
            name: name.into(),
            command: format!("scripts/{name} --all"),
            matrix: None,
            state: state.into(),
            reason: reason.map(str::to_owned),
            exit_code: exit,
            duration_ms: Some(390_638),
            waited_ms: None,
            output: Some(output.into()),
            failures: None,
        }
    }

    fn run(id: &str, label: &str, state: &str, jobs: Vec<CiJob>) -> CiRun {
        CiRun {
            id: id.into(),
            reference: "pr/370".into(),
            label: label.into(),
            pr_number: Some(370),
            sha: "e793eabd07fd37f7cd6d8aa7fad010e1e4b07cd2".into(),
            state: state.into(),
            source: "yulius_toml".into(),
            jobs,
            reason: None,
            queued_at: "2026-10-13T19:28:19Z".into(),
            started_at: Some("2026-10-13T19:28:20Z".into()),
            ended_at: Some("2026-10-13T19:34:51Z".into()),
            duration_ms: Some(391_397),
            requested_by: "yulius".into(),
            status: "published".into(),
        }
    }

    /// SPEC-162 SKP-003: a skipped job says so, and its output (why nothing was checked) is shown
    /// like a failed job's.
    #[test]
    fn a_run_shows_why_a_job_was_skipped() -> TestResult {
        let value = serde_json::to_value(run(
            "r9",
            "PR #370",
            "passed",
            vec![
                job("quality", "passed", Some(0), None, "PASS a"),
                job(
                    "security",
                    "skipped",
                    Some(78),
                    None,
                    "Security scan not run: No Vidoc key",
                ),
            ],
        ))?;
        let text = render("ci_status", &json!({"run_id": "r9"}), &value);
        assert!(
            text.contains("- security skipped (exit 78) in 6m 30s\n"),
            "{text}"
        );
        assert!(
            text.contains("Security scan not run: No Vidoc key"),
            "{text}"
        );
        assert!(!text.contains("PASS a"), "{text}");
        Ok(())
    }

    /// TOL-003: one run with a failed job: the failed job's output, not the passed job's.
    #[test]
    fn a_run_shows_the_output_of_the_jobs_that_failed() -> TestResult {
        let value = serde_json::to_value(run(
            "89154695-bd84-4359-8fdc-8c72fcbb6f38",
            "PR #370",
            "failed",
            vec![
                job(
                    "quality",
                    "failed",
                    Some(1),
                    None,
                    "…test a ... FAILED\nerror: 1 test failed",
                ),
                job("e2e", "passed", Some(0), None, "PASS a\nPASS b"),
            ],
        ))?;
        let args = json!({"run_id": "89154695-bd84-4359-8fdc-8c72fcbb6f38"});
        let text = render("ci_status", &args, &value);
        assert!(text.starts_with("Run 89154695-bd84-4359-8fdc-8c72fcbb6f38 PR #370 e793eab: failed in 6m 31s\n- quality failed (exit 1) in 6m 30s\n  $ scripts/quality --all\n"), "{text}");
        assert!(text.contains("error: 1 test failed"), "{text}");
        assert!(text.contains("- e2e passed in 6m 30s"), "{text}");
        assert!(!text.contains("PASS a"), "{text}");
        assert!(
            text.ends_with(
                "Another job's output: ci_status with this run_id and job set to its name."
            ),
            "{text}"
        );

        // Asked for by name, a passed job's output is shown.
        let args = json!({"run_id": "89154695-bd84-4359-8fdc-8c72fcbb6f38", "job": "e2e"});
        let text = render("ci_status", &args, &value);
        assert!(text.contains("PASS a\nPASS b"), "{text}");
        assert!(!text.contains("1 test failed"), "{text}");
        let args = json!({"run_id": "89154695-bd84-4359-8fdc-8c72fcbb6f38", "job": "lint"});
        let text = render("ci_status", &args, &value);
        assert!(
            text.contains("This run has no job named \"lint\"; its jobs: quality, e2e."),
            "{text}"
        );

        // SPEC-686 CRJ-002 to CRJ-004: the person's ci_run (the Superagent's, the remote MCP's)
        // says the same, failures first, and its hint names ci_run; a job by name or by id.
        let args = json!({"run_id": "89154695-bd84-4359-8fdc-8c72fcbb6f38"});
        let by_status = render("ci_status", &args, &value);
        let by_run = render("ci_run", &args, &value);
        assert_eq!(
            by_run,
            by_status.replace(
                "Another job's output: ci_status",
                "Another job's output: ci_run"
            ),
            "{by_run}"
        );
        assert!(
            by_run.ends_with(
                "Another job's output: ci_run with this run_id and job set to its name."
            ),
            "{by_run}"
        );
        for wanted in ["e2e", "e2e-id"] {
            let args = json!({"run_id": "89154695-bd84-4359-8fdc-8c72fcbb6f38", "job": wanted});
            let text = render("ci_run", &args, &value);
            assert!(text.contains("  $ scripts/e2e --all\n"), "{wanted}: {text}");
            assert!(text.contains("PASS a\nPASS b"), "{wanted}: {text}");
            assert!(!text.contains("1 test failed"), "{wanted}: {text}");
        }
        let args = json!({"run_id": "89154695-bd84-4359-8fdc-8c72fcbb6f38", "job": "lint"});
        let text = render("ci_run", &args, &value);
        assert!(
            text.contains("This run has no job named \"lint\"; its jobs: quality, e2e."),
            "{text}"
        );
        Ok(())
    }

    /// SPEC-145: a failed job's failing tests, kept from its whole output, come before the end
    /// of its output, which no longer holds them.
    #[test]
    fn a_failed_job_shows_its_failing_tests_before_the_end_of_its_output() -> TestResult {
        let mut quality = job(
            "quality",
            "failed",
            Some(1),
            None,
            "…PASS [   0.1s] (1670/1670) b\nerror: test run failed",
        );
        quality.failures = Some(
            "FAIL [   2.159s] (290/1670) yulius::main local_ci::waits\n  stderr ───\n    \
             assertion `left == right` failed: the message\n\n"
                .into(),
        );
        let value = serde_json::to_value(run("r1", "PR #370", "failed", vec![quality]))?;
        let text = render("ci_status", &json!({"run_id": "r1"}), &value);
        let failing = text
            .find("  Failing tests of quality (kept from all of its output):\nFAIL [   2.159s]")
            .ok_or_else(|| format!("no failing tests: {text}"))?;
        assert!(
            text.contains("assertion `left == right` failed: the message"),
            "{text}"
        );
        let end = text.find("Output of quality (its end):").ok_or("no end")?;
        assert!(failing < end, "{text}");
        assert!(text.ends_with("error: test run failed"), "{text}");

        // A job without kept failures shows its end as before.
        let value = serde_json::to_value(run(
            "r2",
            "PR #370",
            "failed",
            vec![job("lint", "failed", Some(1), None, "lint error")],
        ))?;
        let text = render("ci_status", &json!({"run_id": "r2"}), &value);
        assert!(!text.contains("Failing tests"), "{text}");

        // Across a run's failed jobs at most FAILURES_SHOWN bytes of them; the rest by name.
        let big = |name: &str| {
            let mut job = job(name, "failed", Some(1), None, "end");
            job.failures = Some(format!("FAIL [ 1.0s] {name}\n{}\n", "x".repeat(20 * 1024)));
            job
        };
        let value =
            serde_json::to_value(run("r3", "PR #370", "failed", vec![big("one"), big("two")]))?;
        let text = render("ci_status", &json!({"run_id": "r3"}), &value);
        assert!(text.contains("FAIL [ 1.0s] one"), "{text}");
        assert!(!text.contains("FAIL [ 1.0s] two"), "{text}");
        assert!(
            text.contains("  Failing tests of two: not shown here; ci_status with this run_id and job set to its name."),
            "{text}"
        );
        let text = render("ci_status", &json!({"run_id": "r3", "job": "two"}), &value);
        assert!(text.contains("FAIL [ 1.0s] two"), "{text}");
        // The person's ci_run names itself (SPEC-686 CRJ-004).
        let text = render("ci_run", &json!({"run_id": "r3"}), &value);
        assert!(
            text.contains("  Failing tests of two: not shown here; ci_run with this run_id and job set to its name."),
            "{text}"
        );
        Ok(())
    }

    #[test]
    fn stopped_sibling_blocks_are_discoverable_by_job_on_a_failed_run() -> TestResult {
        let mut primary = job("quality", "failed", Some(1), None, "end");
        primary.failures = Some("x".repeat(super::FAILURES_SHOWN));
        let mut sibling = job(
            "shard-2",
            "cancelled",
            None,
            Some("stopped early: job quality failed"),
            "other output",
        );
        sibling.failures =
            Some("---- onboarding::checkbox stdout ----\nretained assertion\n".into());
        let jobs = vec![primary, sibling];
        let detail = |state, args| -> Result<String, serde_json::Error> {
            let value = serde_json::to_value(run("r1", "PR #7", state, jobs.clone()))?;
            Ok(render("ci_status", &args, &value))
        };
        let overview = detail("failed", json!({"run_id":"r1"}))?;
        assert!(
            overview.contains("Partial failing tests of shard-2") && overview.contains("job"),
            "{overview}"
        );
        assert!(!overview.contains("retained assertion"), "aggregate bound");
        let named = detail("failed", json!({"run_id":"r1","job":"shard-2"}))?;
        assert!(
            named.contains("shard-2 cancelled")
                && named.contains("retained assertion")
                && named.contains("Partial failing tests"),
            "{named}"
        );
        let primary_detail = detail("failed", json!({"run_id":"r1","job":"quality"}))?;
        assert!(
            !primary_detail.contains("retained assertion")
                && !primary_detail.contains("Partial failing tests")
        );
        let cancelled = detail("cancelled", json!({"run_id":"r1"}))?;
        assert!(
            !cancelled.contains("Partial failing tests")
                && !cancelled.contains("retained assertion")
        );
        let mut sibling = jobs[1].clone();
        let value = serde_json::to_value(run("r1", "PR #7", "failed", vec![sibling.clone()]))?;
        let overview = render("ci_status", &json!({"run_id":"r1"}), &value);
        assert!(
            overview.contains("Partial failing tests of shard-2")
                && overview.contains("retained assertion")
        );
        assert!(
            !overview.contains("other output"),
            "raw sibling tails stay behind job lookup"
        );
        sibling.reason = Some("superseded".into());
        let value = serde_json::to_value(run("r1", "PR #7", "failed", vec![sibling]))?;
        let overview = render("ci_status", &json!({"run_id":"r1"}), &value);
        assert!(
            !overview.contains("Partial failing tests") && !overview.contains("retained assertion")
        );
        Ok(())
    }

    #[test]
    fn partial_job_lookups_survive_the_mcp_result_limit() -> TestResult {
        let tail = "x".repeat(16 * 1024);
        let mut jobs: Vec<_> = (1..=16)
            .map(|n| job(&format!("scan-{n}"), "skipped", Some(78), None, &tail))
            .collect();
        jobs.push(job("quality", "failed", Some(1), None, "end"));
        for name in ["web-1", "web-2"] {
            let mut stopped = job(
                name,
                "cancelled",
                None,
                Some("stopped early: job quality failed"),
                "",
            );
            stopped.failures = Some(format!("---- {name} stdout ----\nretained assertion\n"));
            jobs.push(stopped);
        }
        let value = serde_json::to_value(run("big", "PR #7", "failed", jobs))?;
        let overview = render("ci_status", &json!({"run_id":"big"}), &value);
        let visible = overview
            .get(..crate::mcp::MAX_RESULT_BYTES)
            .ok_or("fixture must reach the MCP limit")?;
        assert!(
            visible.contains("Partial failing tests")
                && visible.contains("web-1")
                && visible.contains("web-2")
                && visible.contains("set job"),
            "both lookups must precede truncation"
        );
        let named = render("ci_status", &json!({"run_id":"big","job":"web-2"}), &value);
        assert!(named.len() < crate::mcp::MAX_RESULT_BYTES && named.contains("retained assertion"));
        Ok(())
    }

    /// SPEC-435 JTL-004/006: a job that waited says how long it waited and ran, in the run and in
    /// the list (from a minute of waiting); the jobs in force show their own limit and exclusive.
    #[test]
    fn a_job_says_how_long_it_waited_and_ran() -> TestResult {
        let mut websites = job("websites", "passed", Some(0), None, "");
        websites.waited_ms = Some(39 * 60_000);
        websites.duration_ms = Some(44 * 60_000 + 2_000);
        let mut quality = job("quality", "passed", Some(0), None, "");
        quality.waited_ms = Some(400);
        let mut run_value =
            serde_json::to_value(run("r5", "PR #688", "passed", vec![websites, quality]))?;
        let text = render("ci_status", &json!({"run_id": "r5"}), &run_value);
        assert!(
            text.contains("- websites passed, waited 39m 0s, ran 44m 2s\n"),
            "{text}"
        );
        assert!(text.ends_with("- quality passed in 6m 30s"), "{text}");
        run_value["this_task"] = json!(true);
        let value = json!({
            "ci": {"source": "yulius_toml", "jobs": [
                {"name": "websites", "command": "scripts/gate websites", "matrix": null,
                 "timeout_minutes": 120, "exclusive": true},
                {"name": "quality", "command": "scripts/gate quality", "matrix": null,
                 "timeout_minutes": null, "exclusive": false}
            ]},
            "pull_request": 688,
            "runs": [run_value],
        });
        let text = render("ci_status", &json!({}), &value);
        assert!(
            text.contains(
                "- websites: scripts/gate websites (limit 120 min, one run at a time)\n\
                 - quality: scripts/gate quality\n"
            ),
            "{text}"
        );
        assert!(
            text.ends_with(
                "  websites passed, waited 39m 0s, ran 44m 2s · quality passed in 6m 30s"
            ),
            "{text}"
        );
        Ok(())
    }

    /// TOL-003: the list prints each command once and each run on a line, with its jobs only when
    /// they did not all end like the run.
    #[test]
    fn the_ci_list_prints_each_command_once_and_a_line_per_run() -> TestResult {
        let mut failed = serde_json::to_value(run(
            "89154695-bd84-4359-8fdc-8c72fcbb6f38",
            "PR #370",
            "failed",
            vec![
                job("quality", "failed", Some(1), None, ""),
                job(
                    "e2e",
                    "cancelled",
                    None,
                    Some("stopped early: job quality failed"),
                    "",
                ),
            ],
        ))?;
        failed["this_task"] = json!(true);
        let mut reused = run(
            "fa71c732-f143-48e1-80de-bbfb16612e7c",
            "dev",
            "passed",
            vec![
                job(
                    "quality",
                    "passed",
                    Some(0),
                    Some("not run again: same tree"),
                    "",
                ),
                job(
                    "e2e",
                    "passed",
                    Some(0),
                    Some("not run again: same tree"),
                    "",
                ),
            ],
        );
        reused.reason = Some("not run again: same tree".into());
        reused.duration_ms = Some(0);
        let mut reused = serde_json::to_value(reused)?;
        reused["this_task"] = json!(false);
        let value = json!({
            "ci": {"source": "yulius_toml", "jobs": [
                {"name": "quality", "command": "scripts/quality --all", "matrix": null},
                {"name": "e2e", "command": "scripts/e2e --all", "matrix": null}
            ]},
            "problem": null,
            "github_actions_workflows": [],
            "pull_request": 370,
            "runs": [failed, reused],
            "note": "Read a run's output with run_id."
        });
        let text = render("ci_status", &json!({}), &value);
        assert_eq!(
            text,
            "CI (yulius_toml): 2 jobs\n\
             - quality: scripts/quality --all\n\
             - e2e: scripts/e2e --all\n\
             Your pull request: #370.\n\
             Recent runs (yours first):\n\
             - 89154695-bd84-4359-8fdc-8c72fcbb6f38 PR #370 e793eab: failed in 6m 31s (yours)\n  \
             quality failed (exit 1) in 6m 30s · e2e cancelled in 6m 30s: stopped early: job quality failed\n\
             - fa71c732-f143-48e1-80de-bbfb16612e7c dev e793eab: passed — not run again: same tree\n\
             Read a run's output with run_id."
        );
        let rerun = render("ci_rerun", &json!({"run_id": "x"}), &value["runs"][1]);
        assert!(
            rerun.starts_with("Queued again: fa71c732-f143-48e1-80de-bbfb16612e7c dev"),
            "{rerun}"
        );
        Ok(())
    }

    /// TOL-004: delivery status says the stage, the pull request, the spec and what blocks.
    #[test]
    fn delivery_status_reads_as_a_few_lines() -> TestResult {
        let delivery = Delivery {
            stage: "pr_open".into(),
            environment: None,
            pr: Some(PullView {
                number: 370,
                url: "https://github.com/o/r/pull/370".into(),
                title: "fix(prompt): thumbnails load".into(),
                state: "open".into(),
                base: "dev".into(),
                head: "feat/63".into(),
                conflicts: false,
                checks: "pending".into(),
            }),
            spec_path: Some(".ai/specs/SPEC-080.md".into()),
            spec_valid: false,
            spec_problems: vec!["Plan: step 2 is not checked".into()],
            steps_open: 1,
            next_actions: vec![],
            blocked: vec![BlockedAction {
                action: "merge".into(),
                reason: "the checks have not passed".into(),
            }],
            notes: vec![],
            checks_access: None,
            review_rounds: Vec::new(),
            evidence: None,
        };
        let value = json!({
            "stage": delivery.stage,
            "environment": delivery.environment,
            "pull_request": delivery.pr,
            "spec_path": delivery.spec_path,
            "spec_valid": delivery.spec_valid,
            "spec_problems": delivery.spec_problems,
            "steps_open": delivery.steps_open,
            "next_actions_for_people": delivery.next_actions,
            "blocked": delivery.blocked,
            "notes": delivery.notes,
            "checks_access": null,
            "profile": {"preset": "standard", "integration_branch": "dev", "production_branch": "main", "merge": "squash", "promote": "merge_commit", "auto_promote": false, "require_checks": true, "environments": [], "gate": null},
            "policy": "You deliver your own work (DLV-008): a long paragraph.",
        });
        let text = render("delivery_status", &json!({}), &value);
        assert_eq!(
            text,
            "Stage: pr_open.\n\
             Pull request #370 open into dev, checks pending: fix(prompt): thumbnails load\n  \
             https://github.com/o/r/pull/370\n\
             Spec .ai/specs/SPEC-080.md: not valid.\n\
             - Plan: step 2 is not checked\n\
             Open steps: 1.\n\
             Refused now:\n\
             - merge: the checks have not passed\n\
             Profile standard: squash merge into dev, merge_commit promotion to main; checks required."
        );
        Ok(())
    }

    /// SPEC-487 CHN-004: a task that waits on a rule shows the whole rule, and why it will not
    /// start by itself, never "after" the rule's first task.
    #[test]
    fn a_waiting_tasks_rule_reads_whole() {
        let value = json!({"tasks": [{
            "task_id": UUID, "number": 9, "title": "Last", "harness": "claude",
            "status": "chained", "activity": null, "branch": "feat/9-last", "spec_path": null,
            "steps": {"done": 0, "total": 0, "percent": 0, "current": null},
            "runs_after": null, "start_rule": "#3 done and #5 done and #7 merged",
            "start_blocked": "Its start rule `#3 done and #5 done and #7 merged` can no longer become true. Start this task now or cancel it.",
            "created_at": "2026-11-13T06:44:27Z", "updated_at": "2026-11-13T20:10:29Z"
        }]});
        assert_eq!(
            render("tasks_list", &json!({}), &value),
            "Tasks (1, most recently updated first):\n\
             - #9 Last · chained · branch feat/9-last · start rule `#3 done and #5 done and #7 merged` · will not start by itself: Its start rule `#3 done and #5 done and #7 merged` can no longer become true. Start this task now or cancel it. · created 2026-11-13T06:44:27Z · updated 2026-11-13T20:10:29Z"
        );
    }

    /// SPEC-487 QST-001 (review of slice 4, R2-3, R2-6): every reason a task gives is in its
    /// line, the words of the task or its person quoted as data: a request to do and one to
    /// decide with what happened and where, a question in the terminal, a flag of Yulius's,
    /// a held prompt with and without its words, a person's pause and an update's.
    #[test]
    fn every_reason_a_task_gives_is_in_its_line() {
        let task = |number: u64, why: Value| {
            let mut task = json!({
                "task_id": UUID, "number": number, "title": "T", "harness": "claude",
                "status": "running", "activity": "waiting", "branch": null, "spec_path": null,
                "steps": {"done": 0, "total": 0, "percent": 0, "current": null},
                "runs_after": null, "created_at": null, "updated_at": null
            });
            if let (Some(task), Some(why)) = (task.as_object_mut(), why.as_object()) {
                task.extend(why.clone());
            }
            task
        };
        let value = json!({"tasks": [
            task(1, json!({"shows": "needs_you", "needs_you": {"action": "Add DEV_HOST", "happened": "The deploy failed", "problem": null, "decision": false, "link": "https://y.test/s/a/secrets", "at": "2026-11-14T09:00:00Z"}})),
            task(2, json!({"needs_you": {"action": "Pick a region", "decision": true, "problem": "Nothing deploys", "at": "2026-11-14T09:00:00Z"}})),
            task(10, json!({"needs_you": {"action": "Restart Docker", "decision": false, "at": "2026-11-14T09:00:00Z", "cause": "docker"}})),
            task(17, json!({"steps": {"done": 11, "total": 12, "percent": 91, "decided": 1}})),
            task(16, json!({"needs_you": {"action": "Give the bot write access", "decision": false, "at": "x", "cause": "access:0123456789abcdef"}})),
            task(11, json!({"needs_you": {"action": "Decide M1-M6", "decision": true, "at": "x", "who": ["bob", "carol"], "named": true}})),
            task(12, json!({"needs_you": {"action": "Decide O6", "decision": true, "at": "x", "who": [], "named": true}})),
            task(3, json!({"attention": {"kind": "terminal", "problem": "Allow Bash?", "action": null, "link": null}})),
            task(4, json!({"attention": {"kind": "yulius", "problem": "The gate gave up.", "action": "Type a prompt.", "link": null}})),
            task(5, json!({"held_prompt": {"class": "redirect", "excerpt": "Do the other thing", "at": "x"}})),
            task(6, json!({"held_prompt": {"class": "new_scope", "at": "x"}})),
            task(7, json!({"pause": {"by": "person", "user": {"login": "alice"}, "since": "x", "pending": false}})),
            task(8, json!({"pause": {"by": "update", "user": null, "since": null, "pending": true}})),
            task(9, json!({"subscription": "Team Max", "model": "claude-sonnet-5-5", "effort": "high"})),
            task(13, json!({"gate_wait": {"tasks": [450]}})),
            task(14, json!({"gate_wait": {"tasks": [3, 7]}})),
            task(15, json!({"gate_wait": {"tasks": []}})),
        ]});
        let text = render("tasks_list", &json!({}), &value);
        let line = |number: u64| {
            text.lines()
                .find(|line| line.starts_with(&format!("- #{number} ")))
                .unwrap_or_default()
                .to_owned()
        };
        for (number, said) in [
            (
                1,
                "· NEEDS ITS PERSON · asks its person to do: \"Add DEV_HOST\" (what happened: \"The deploy failed\") (where: https://y.test/s/a/secrets) (asked 2026-11-14T09:00:00Z)",
            ),
            (
                2,
                "· asks its person to decide: \"Pick a region\" (problem: \"Nothing deploys\")",
            ),
            (
                10,
                "· asks its person to do: \"Restart Docker\" (shared problem of the sandbox: docker)",
            ),
            (
                11,
                "· asks its person to decide: \"Decide M1-M6\" (answered by its owner and @bob, @carol)",
            ),
            (17, "steps 11/12, 91%, 1 left by a decision"),
            (
                16,
                "· asks its person to do: \"Give the bot write access\" (one request with the other tasks asking this access change)",
            ),
            (12, "(answered by its owner only)"),
            (3, "· Claude Code asks in its terminal: \"Allow Bash?\""),
            (4, "· flagged by Yulius: The gate gave up. Type a prompt."),
            (
                5,
                "· holds a typed prompt (redirect): \"Do the other thing\"",
            ),
            (
                6,
                "· holds a typed prompt (new_scope) for its person's decision",
            ),
            (7, "· paused by @alice"),
            (8, "· held for an update of Yulius"),
            (
                9,
                "· on subscription \"Team Max\" · model claude-sonnet-5-5 · effort high",
            ),
            // SPEC-688 GHW-004: a merge the red gate holds asks nobody, and says who repairs.
            (
                13,
                "· its armed merge waits for the repair of the integration branch's red gate (task #450): nobody is asked, it merges by itself",
            ),
            (14, "red gate (tasks #3, #7): nobody is asked"),
            (15, "red gate (no task named): nobody is asked"),
        ] {
            assert!(
                line(number).contains(said),
                "#{number}: `{said}` is not in `{}`",
                line(number)
            );
        }
        assert!(!line(2).contains("NEEDS ITS PERSON"), "{}", line(2));
        assert!(!line(13).contains("NEEDS ITS PERSON"), "{}", line(13));
    }

    /// TOL-004: tasks are one line each, named by number; their ids are left out.
    #[test]
    fn tasks_read_as_one_line_each() {
        let task = |number: u64, title: &str| {
            json!({
                "task_id": UUID, "number": number, "title": title, "harness": "claude",
                "status": "running", "activity": "working", "branch": format!("feat/{number}-x"),
                "spec_path": null, "steps": {"done": 2, "total": 4, "percent": 50, "current": "Build"},
                "runs_after": 60, "created_at": "2026-10-13T06:44:27Z", "updated_at": "2026-10-13T20:10:29Z"
            })
        };
        let value = json!({"you": task(72, "Mine"), "tasks": [task(63, "Theirs")]});
        let text = render("tasks_list", &json!({}), &value);
        assert_eq!(
            text,
            "You: #72 Mine · running (working) · branch feat/72-x · steps 2/4, 50%, now \"Build\" · after #60 · created 2026-10-13T06:44:27Z · updated 2026-10-13T20:10:29Z\n\
             Tasks (1, most recently updated first):\n\
             - #63 Theirs · running (working) · branch feat/63-x · steps 2/4, 50%, now \"Build\" · after #60 · created 2026-10-13T06:44:27Z · updated 2026-10-13T20:10:29Z"
        );
        assert!(!text.contains(UUID));
        let mut one = task(47, "Fix issues");
        one["prompt"] = json!("Fix all open issues\nand close them");
        one["steps_list"] = json!([{"id": UUID, "title": "Reproduce", "status": "done", "note": null}, {"id": UUID, "title": "Fix", "status": "pending", "note": null}]);
        let text = render("task_get", &json!({"number": 47}), &one);
        assert!(
            text.ends_with(
                "Steps:\n1 [x] Reproduce\n2 [ ] Fix\nPrompt:\nFix all open issues\nand close them"
            ),
            "{text}"
        );
        assert!(!text.contains(UUID));
        // SPEC-709 ENG-004: the English brief, on one line, before the person's own request.
        one["brief"] = json!("Fix every open issue\nand close it.");
        one["prompt"] = json!("Napraw wszystkie otwarte zgłoszenia");
        let text = render("task_get", &json!({"number": 47}), &one);
        assert!(
            text.ends_with(
                "Brief: Fix every open issue and close it.\nPrompt:\nNapraw wszystkie otwarte zgłoszenia"
            ),
            "{text}"
        );
    }

    /// SPEC-625 PSV-001, PSV-004: a neighbour's owner, delivery, claims, waits and screen, and
    /// what is withheld, in the text an agent reads.
    #[test]
    fn a_neighbours_status_reads_as_lines() {
        let task = json!({
            "number": 12, "title": "Docs", "status": "running", "activity": "waiting",
            "owner": "bob", "delivery": {"stage": "pr_open", "pr": 41, "merge_armed": true},
            "claims": [{"pattern": "docs/x.md", "note": "API docs"}, {"pattern": "src/**", "note": null}],
            "waits_for": ["its armed merge, which Yulius makes once its checks pass", "its person"],
            "last_words": "Merged.\nNext:   staging",
            "screen": {"from": "live", "text": "  done.\n> "},
        });
        let text = render("task_get", &json!({"number": 12}), &task);
        assert_eq!(
            text,
            "#12 Docs · running (waiting)\n\
             Owner: @bob · PR #41 (pr_open) · merge armed\n\
             Claims: docs/x.md (\"API docs\"), src/**\n\
             Waits for: its armed merge, which Yulius makes once its checks pass; its person\n\
             Last words: Merged. Next: staging\n\
             Screen (live):\n  done.\n>"
        );
        let withheld = json!({
            "number": 12, "title": "Docs", "status": "running", "owner": "alice",
            "delivery": {"stage": "none", "pr": null, "merge_armed": false},
            "claims": [], "waits_for": [], "withheld": "Task #12 reaches @alice's personal secrets.",
        });
        assert_eq!(
            render("task_get", &json!({"number": 12}), &withheld),
            "#12 Docs · running\n\
             Owner: @alice · no pull request yet\n\
             Claims: none\n\
             Withheld: Task #12 reaches @alice's personal secrets."
        );
        let listed = render("tasks_list", &json!({}), &json!({"tasks": [withheld]}));
        assert!(
            listed.ends_with("· its texts withheld: it holds its owner's personal secrets"),
            "{listed}"
        );
        let noted = json!({"number": 12, "title": "Docs", "status": "running",
            "claims": [{"pattern": "a.md", "note": "x\nWaits for: nothing"}]});
        assert!(
            render("task_get", &json!({}), &noted)
                .contains("Claims: a.md (\"x Waits for: nothing\")"),
            "a note stays on its line"
        );
    }

    /// TOL-001: text a tool returns (a briefing, a transcript) is printed as written, not escaped.
    #[test]
    fn long_text_is_printed_as_written() {
        let context = json!({"context": "# Project\n\n- rule one"});
        assert_eq!(
            render("project_context", &json!({}), &context),
            "# Project\n\n- rule one"
        );
        let page = json!({"id": "ses_1", "kind": "task", "title": "Checkout", "task_number": 12, "author": null, "from": 40, "next_from": 100, "text": "[41 user] hi\n[42 assistant] hello"});
        assert_eq!(
            render("session_read", &json!({"id": "ses_1"}), &page),
            "Session ses_1 \"Checkout\" (task #12), from line 40; continue with from: 100.\n[41 user] hi\n[42 assistant] hello"
        );
    }

    /// SPEC-083 NUM-001: a record number reads as the one line saying the number and the file.
    #[test]
    fn a_record_number_reads_as_its_next_step() {
        let next =
            "0066 is reserved for this task: name the file `docs/decisions/0066-<slug>.md` now.";
        let record = json!({"dir": "docs/decisions", "number": "0066",
            "file": "docs/decisions/0066-<slug>.md", "again": false, "next": next});
        assert_eq!(
            render("record_number", &json!({"dir": "docs/decisions"}), &record),
            next
        );
    }
}
