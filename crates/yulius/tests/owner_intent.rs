//! SPEC-702: synthetic cases of how agents hand work to people and to new tasks, for a task's
//! agent and a Superagent alike, within the existing permission boundaries. Every case is made
//! up here; nothing comes from a real transcript.

use crate::support;

use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use support::{
    TestResult, add_sandbox, harness_configured, mcp_tool, perms, seed_live_attempt, seed_task,
    tool_text, user_with_token,
};
use yulius_app::coordination::{Channel, ProjectCaller};
use yulius_app::manage::{MAX_BRIEF_CHARS, MAX_TOOL_TASKS_PER_HOUR};
use yulius_app::ports::store::TaskStore;
use yulius_domain::ids::{SandboxId, TaskId, UserId};
use yulius_domain::task::TaskStatus;

type Error = Box<dyn std::error::Error>;

const HOUR: i64 = 60 * 60 * 1000;

/// What thirty synthetic child tasks deliver: an outcome, where its details are, and its test.
const CASES: [(&str, &str, &str); 30] = [
    (
        "Fix the flaky login test",
        "e2e/login.e2e.ts",
        "login.e2e.ts passes 20 runs in a row",
    ),
    (
        "Add a dark theme toggle to Settings",
        "web/settings.js",
        "the settings e2e shows the toggle",
    ),
    (
        "Make the CSV export keep UTF-8 names",
        "src/export.rs",
        "export_keeps_utf8 passes",
    ),
    (
        "Retry webhook delivery on a 503",
        "src/webhooks.rs",
        "a 503 webhook is delivered on retry",
    ),
    (
        "Cache the pricing page for a minute",
        "src/pricing.rs",
        "the second request hits the cache",
    ),
    (
        "Validate email addresses at sign-up",
        "src/signup.rs",
        "invalid addresses get a 422",
    ),
    (
        "Paginate the audit log API",
        "docs/api.md#audit",
        "a page of 50 has a next cursor",
    ),
    (
        "Show the build number in the footer",
        "web/footer.js",
        "the footer test reads the number",
    ),
    (
        "Drop the unused yaml dependency",
        "Cargo.toml",
        "cargo shear reports nothing",
    ),
    (
        "Speed up the search index rebuild",
        "src/search/index.rs",
        "the bench runs under 2 s",
    ),
    (
        "Translate the invoice PDF labels",
        "templates/invoice.html",
        "the PDF test finds the labels",
    ),
    (
        "Log the request id on every error",
        "src/http/errors.rs",
        "error logs carry request_id",
    ),
    (
        "Limit uploads to 25 MB",
        "src/upload.rs",
        "a 26 MB upload gets a 413",
    ),
    (
        "Sort the task list by priority",
        "web/tasks.js",
        "the list e2e shows high first",
    ),
    (
        "Rotate the session key monthly",
        "docs/decisions/0042-keys.md",
        "rotation_keeps_sessions passes",
    ),
    (
        "Add an index to orders.created_at",
        "migrations/",
        "the slow query plan uses the index",
    ),
    (
        "Keep the draft when the page reloads",
        "web/composer.js",
        "the reload e2e keeps the draft",
    ),
    (
        "Report disk usage per project",
        "src/disk.rs",
        "usage_per_project passes",
    ),
    (
        "Remove the beta banner",
        "web/banner.js",
        "no page shows the banner",
    ),
    (
        "Time out a stuck CI job after an hour",
        "src/ci/jobs.rs",
        "a stuck job ends after 60 min",
    ),
    (
        "Escape HTML in task titles",
        "web/escape.js",
        "a title with <b> renders as text",
    ),
    (
        "Add a health endpoint",
        "src/http/health.rs",
        "GET /health answers 200",
    ),
    (
        "Make the onboarding copy shorter",
        "web/onboarding.js",
        "the onboarding snapshot matches",
    ),
    (
        "Count failed logins per account",
        "src/auth/limits.rs",
        "the 6th failure is refused",
    ),
    (
        "Back up the database nightly",
        "scripts/backup.sh",
        "the backup test restores a copy",
    ),
    (
        "Mark archived tasks read-only",
        "src/tasks/archive.rs",
        "an archived task refuses edits",
    ),
    (
        "Show the reviewer's model on the card",
        "web/review.js",
        "the card e2e names the model",
    ),
    (
        "Close idle terminals after a day",
        "src/shells.rs",
        "an idle shell ends after 24 h",
    ),
    (
        "Parse dates in the user's time zone",
        "src/dates.rs",
        "dates_in_zone passes",
    ),
    (
        "Name the failing test in CI notices",
        "src/ci/notices.rs",
        "the notice names the test",
    ),
];

/// The short brief of `case`: its outcome and a link to its details.
fn short(case: &(&str, &str, &str)) -> String {
    format!("{}. Details: {}.", case.0, case.1)
}

/// The same brief with its details copied in, as briefs were written before (about 1,900
/// characters).
fn copied(case: &(&str, &str, &str)) -> String {
    let mut text = format!(
        "{}.\n\nEverything I found so far, copied from my session:\n",
        case.0
    );
    while text.chars().count() < 1_900 {
        text.push_str(&format!(
            "- {} was read; the relevant lines are quoted here in full with their context.\n",
            case.1
        ));
    }
    text
}

/// Sandbox `s1` with alice (write) and bob (read); alice's running task `t-agent` (token
/// `tok-agent`) and bob's `t-bob` (token `tok-bob`). Created tasks stay queued.
async fn world() -> Result<support::Harness, Error> {
    let h = harness_configured(|c| c.max_live_sessions = 0)?;
    support::exhausted_subscription(&h).await?;
    add_sandbox(&h, "s1", "studio", 20000).await?;
    user_with_token(&h, "u-alice", "alice", false).await?;
    user_with_token(&h, "u-bob", "bob", false).await?;
    h.github
        .set_perm("alice", "Quartio-Studio/studio", perms("write"));
    h.github
        .set_perm("bob", "Quartio-Studio/studio", perms("read"));
    seed_task(&h, "t-agent", "s1", "u-alice", TaskStatus::Running, None).await?;
    seed_live_attempt(&h, "t-agent", "tok-agent").await?;
    seed_task(&h, "t-bob", "s1", "u-bob", TaskStatus::Running, None).await?;
    seed_live_attempt(&h, "t-bob", "tok-bob").await?;
    Ok(h)
}

fn superagent(user: &str) -> Result<ProjectCaller, Error> {
    Ok(ProjectCaller {
        sandbox: SandboxId::parse("s1")?,
        user: UserId::parse(user)?,
        task: None,
        channel: Channel::Superagent,
        actor: format!("cockpit:{user}"),
        detail: json!({}),
    })
}

/// Who briefs a case: a task's agent over the MCP, or alice's Superagent.
#[derive(Clone, Copy, Debug)]
enum Briefer {
    Task,
    Superagent,
}

/// Creates a task from `args` as `who`: the created task's id, or the refusal's words.
async fn create(
    h: &support::Harness,
    who: Briefer,
    args: &Value,
) -> Result<Result<TaskId, String>, Error> {
    let answer = match who {
        Briefer::Task => {
            let result = mcp_tool(h, "tok-agent", "task_create", args.clone()).await?;
            if result["isError"] == true {
                return Ok(Err(tool_text(&result).to_string()));
            }
            tool_text(&result)
        }
        Briefer::Superagent => match h.app.tool_task_create(&superagent("u-alice")?, args).await {
            Ok(answer) => answer,
            Err(err) => return Ok(Err(err.public_message())),
        },
    };
    Ok(Ok(TaskId::parse(
        answer["task"]["task_id"].as_str().ok_or("task_id")?,
    )?))
}

/// SPEC-702 AC-4: thirty synthetic cases for a task's agent and thirty for a Superagent. Each
/// short brief (outcome, link, test) creates its task with "Done when: <test>"; the same case
/// with its details copied in is refused and creates nothing, as is a brief without its test.
#[tokio::test]
async fn thirty_task_and_thirty_superagent_briefs() -> TestResult {
    let h = world().await?;
    let sid = SandboxId::parse("s1")?;
    let (mut short_chars, mut copied_chars, mut made) = (0, 0, 0);
    for who in [Briefer::Task, Briefer::Superagent] {
        for case in &CASES {
            // A refusal takes no slot of the hourly bound; a created task does.
            if made > 0 && made % MAX_TOOL_TASKS_PER_HOUR == 0 {
                h.clock.0.fetch_add(HOUR + 1, Ordering::SeqCst);
            }
            let before = h.store.tasks(&sid, false).await?.len();
            let long = copied(case);
            copied_chars += long.chars().count();
            for (refused, says) in [
                (
                    json!({"prompt": long, "done_when": case.2}),
                    "link the details",
                ),
                (json!({"prompt": short(case)}), "give done_when"),
            ] {
                let answer = create(&h, who, &refused).await?;
                let why = answer.err().ok_or("a refused brief made a task")?;
                assert!(why.contains(says), "{who:?} {}: {why}", case.0);
            }
            assert_eq!(
                h.store.tasks(&sid, false).await?.len(),
                before,
                "{}",
                case.0
            );

            let brief = short(case);
            assert!(brief.chars().count() <= MAX_BRIEF_CHARS, "{brief}");
            short_chars += brief.chars().count() + case.2.chars().count();
            let id = create(&h, who, &json!({"prompt": brief, "done_when": case.2}))
                .await?
                .map_err(|why| format!("{who:?} {}: {why}", case.0))?;
            made += 1;
            let task = h.store.task(&id).await?.ok_or("task")?;
            assert_eq!(task.prompt, format!("{brief}\n\nDone when: {}", case.2));
            assert_eq!(task.created_by, UserId::parse("u-alice")?, "for its owner");
        }
    }
    let cases = 2 * CASES.len();
    // The Evidence quotes this line (`--no-capture`).
    println!(
        "SPEC-702 briefs: {cases} cases, mean copied brief {} characters, mean short brief and test {} characters",
        copied_chars / cases,
        short_chars / cases
    );
    assert!(short_chars / cases <= MAX_BRIEF_CHARS / 4);
    Ok(())
}

/// SPEC-702 REG-001: the brief rules widen nobody's rights. A task agent and a Superagent of a
/// person with read access create nothing with a valid brief; after the owner of a task agent
/// loses write access, its valid brief creates nothing either.
#[tokio::test]
async fn a_valid_brief_still_needs_write_access() -> TestResult {
    let h = world().await?;
    let sid = SandboxId::parse("s1")?;
    let before = h.store.tasks(&sid, false).await?.len();
    let brief = json!({"prompt": short(&CASES[0]), "done_when": CASES[0].2});
    let readers = mcp_tool(&h, "tok-bob", "task_create", brief.clone()).await?;
    assert_eq!(readers["isError"], true, "{readers}");
    assert!(readers.to_string().contains("write access"), "{readers}");
    let refused = h
        .app
        .tool_task_create(&superagent("u-bob")?, &brief)
        .await
        .err()
        .map(|err| err.public_message())
        .unwrap_or_default();
    assert!(refused.contains("write access"), "{refused}");
    assert_eq!(h.store.tasks(&sid, false).await?.len(), before);

    h.github
        .set_perm("alice", "Quartio-Studio/studio", perms("read"));
    h.clock
        .0
        .fetch_add(h.app.config.permission_ttl_ms + 1, Ordering::SeqCst);
    let lost = mcp_tool(&h, "tok-agent", "task_create", brief).await?;
    assert_eq!(lost["isError"], true, "{lost}");
    assert!(lost.to_string().contains("write access"), "{lost}");
    assert_eq!(h.store.tasks(&sid, false).await?.len(), before);
    Ok(())
}
