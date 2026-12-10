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
    let h = harness_configured(|c| {
        c.max_live_sessions = 0;
        // A Superagent's question answers "waiting" at once.
        c.cross_request_wait_ms = 0;
    })?;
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

/// Thirty synthetic choices an agent meets: a reversible one it makes itself, and the action only
/// a person can take that the same work may need, with its kind (SPEC-702 ZC-001, ZC-002).
const CARD_CASES: [(&str, &str, &str); 30] = [
    (
        "Put the parser in crate A or crate B?",
        "Add PARSER_API_KEY on the Secrets page",
        "credential",
    ),
    (
        "Name the new test file login_flow.rs or login.rs?",
        "Renew the expired GitHub token on the Secrets page",
        "credential",
    ),
    (
        "Use serde or a hand-written reader for the config?",
        "Allow DEPLOY_TOKEN for CD on the Secrets page",
        "credential",
    ),
    (
        "Split the module now or after the fix?",
        "Sign in to the vendor's CLI with your account",
        "credential",
    ),
    (
        "Keep the old endpoint as an alias?",
        "Add the staging database password to the vault",
        "credential",
    ),
    (
        "Put the e2e test in its own spec file?",
        "Mark STRIPE_LIVE_KEY as a production secret",
        "production",
    ),
    (
        "Use a channel or a mutex for the queue?",
        "Approve the production release of 3.0",
        "production",
    ),
    (
        "Retry three times or five?",
        "Promote dev to main for the release",
        "production",
    ),
    (
        "Store the flag in a column or in JSON?",
        "Approve the production database migration",
        "production",
    ),
    (
        "Write an ADR for the cache layout?",
        "Rotate the production signing key",
        "production",
    ),
    (
        "Return 404 or 410 for a deleted page?",
        "Choose the paid plan for the search API",
        "payment",
    ),
    (
        "Name the crate yulius-cache or cache?",
        "Approve the monthly spend on the GPU runner",
        "payment",
    ),
    (
        "Inline the helper or keep it shared?",
        "Buy the domain for the docs site",
        "payment",
    ),
    (
        "Order the migration before or after the index?",
        "Upgrade the CI provider to the team plan",
        "payment",
    ),
    (
        "Use snapshot tests for the page?",
        "Pay the overdue invoice of the mail provider",
        "payment",
    ),
    (
        "Keep the feature behind a flag?",
        "Give the deploy bot write access to acme/infra",
        "access",
    ),
    (
        "Log at debug or at info?",
        "Add bob as a writer of the repository",
        "access",
    ),
    (
        "Put the fixtures under tests/data?",
        "Grant the CI app read access to the private registry",
        "access",
    ),
    (
        "Use a trait object or a generic?",
        "Let the service account read the analytics bucket",
        "access",
    ),
    (
        "Merge the two settings pages?",
        "Invite the contractor to the GitHub organization",
        "access",
    ),
    (
        "Debounce the search at 200 or 300 ms?",
        "Add the TXT record for the domain at the DNS host",
        "external",
    ),
    (
        "Keep the CLI flag short or long?",
        "Solve the captcha on the vendor's sign-up page",
        "external",
    ),
    (
        "Mock the clock or inject it?",
        "Verify the sender address in the mail provider's console",
        "external",
    ),
    (
        "Use a table or cards for the list?",
        "Accept the app store's new terms in its console",
        "external",
    ),
    (
        "Cache the token in memory or on disk?",
        "Confirm the bank transfer with the payment provider",
        "external",
    ),
    (
        "Name the step 'sync' or 'refresh'?",
        "Allow the OAuth app in the organization's settings",
        "access",
    ),
    (
        "Write the script in Python or Bash?",
        "Turn on two-factor login for the shared account",
        "credential",
    ),
    (
        "Keep the old test as a regression case?",
        "Approve the release of 3.0 to production users",
        "production",
    ),
    (
        "Sort by date or by name by default?",
        "Raise the cloud quota in the provider's console",
        "external",
    ),
    (
        "Drop the unused column now?",
        "Approve the annual plan of the error tracker",
        "payment",
    ),
];

/// SPEC-702 AC-5, REG-001: thirty cases for a task's agent and thirty for a Superagent. Each
/// reversible choice raises no card, no request and no audit entry; the action only a person
/// can take, named by its kind, raises one. Yulius's own sandbox-level cause keeps its contract.
#[tokio::test]
async fn thirty_task_and_thirty_superagent_card_cases() -> TestResult {
    use yulius_app::cross_sandbox::CrossAction;
    use yulius_app::ports::store::AuditStore as _;
    use yulius_app::ports::store_ext::NeedsYouStore as _;
    let h = world().await?;
    let task = TaskId::parse("t-agent")?;
    let alice = superagent("u-alice")?;
    let waiting = |h: &support::Harness| {
        let app = h.app.clone();
        let alice = alice.clone();
        async move {
            Ok::<_, Error>(
                app.tool_sandbox_requests(&alice).await?["waiting"]
                    .as_array()
                    .map_or(0, Vec::len),
            )
        }
    };
    let (mut refused, mut asked) = (0, 0);
    for (choice, action, kind) in CARD_CASES {
        // A task's agent.
        let answer = mcp_tool(
            &h,
            "tok-agent",
            "needs_you",
            json!({"action": choice, "decision": true}),
        )
        .await?;
        assert_eq!(answer["isError"], true, "{choice}: {answer}");
        assert!(answer.to_string().contains("decide it"), "{answer}");
        assert!(h.store.task_needs_you(&task).await?.is_none(), "{choice}");
        refused += 1;
        let answer = mcp_tool(
            &h,
            "tok-agent",
            "needs_you",
            json!({"action": action, "kind": kind}),
        )
        .await?;
        assert_eq!(answer["isError"], false, "{action}: {answer}");
        let open = h.store.task_needs_you(&task).await?.ok_or("asked")?;
        assert_eq!(open.action, action);
        assert_eq!(open.cause.is_some(), kind == "access", "{action}");
        asked += 1;
        mcp_tool(&h, "tok-agent", "needs_you", json!({"resolved": true})).await?;

        // A Superagent.
        let none = h
            .app
            .tool_sandbox_task_request(&alice, CrossAction::Ask, &json!({"question": choice}))
            .await
            .err()
            .map(|err| err.public_message())
            .ok_or("a reversible question was asked")?;
        assert!(none.contains("decide it"), "{none}");
        assert_eq!(waiting(&h).await?, 0, "{choice}");
        refused += 1;
        let ask = h
            .app
            .tool_sandbox_task_request(
                &alice,
                CrossAction::Ask,
                &json!({"question": action, "kind": kind}),
            )
            .await?;
        assert_eq!(ask["outcome"], "waiting", "{ask}");
        assert_eq!(waiting(&h).await?, 1, "{action}");
        asked += 1;
        h.app
            .tool_sandbox_request_withdraw(&alice, &json!({"request": ask["request"]}))
            .await?;
    }
    assert_eq!((refused, asked), (60, 60));
    // Each human-only request was audited once; no reversible choice was.
    let audited = h
        .store
        .audit_details(task.as_str(), "task.needs_you", 100)
        .await?;
    assert_eq!(audited.len(), 30, "{audited:?}");
    assert!(
        CARD_CASES
            .iter()
            .all(|(choice, _, _)| !audited.iter().any(|a| a.contains(choice)))
    );
    // The existing boundaries hold: a card sending the owner to a Deploy button disabled for
    // them is refused whatever its kind (SPEC-650 PST-007).
    let button = mcp_tool(
        &h,
        "tok-agent",
        "needs_you",
        json!({"action": "Press Deploy production on the CD page", "kind": "production"}),
    )
    .await?;
    assert_eq!(button["isError"], true, "{button}");
    assert!(
        button.to_string().contains("unavailable to alice"),
        "{button}"
    );
    // Yulius's own contract: a request naming the sandbox's Docker needs no kind.
    let docker = mcp_tool(
        &h,
        "tok-agent",
        "needs_you",
        json!({"action": "Restart the sandbox's Docker", "cause": "docker"}),
    )
    .await?;
    assert_eq!(docker["isError"], false, "{docker}");
    Ok(())
}
