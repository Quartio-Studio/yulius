//! Launch-plan contracts: argv snapshots, configuration files and secret placement
//! (SPEC-002 §7.2, SEC-002, AC-MCP-1, AC-NFR-7).

use std::path::PathBuf;

use serde_json::{Value, json};
use yulius_domain::harness::Harness;
use yulius_harness::launch::{
    CockpitRequest, CockpitYulius, Credential, LaunchError, LaunchPlan, LaunchRequest,
    McpServerSpec, McpTransport, PRIVATE_FILE_MODE, PlannedFile, SessionFork, SessionMode,
    plan_cockpit, plan_launch,
};
use yulius_harness::secret::Secret;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CLAUDE_TOKEN: &str = "sk-ant-oat01-SYNTHETIC_token_value_for_tests_only_0123456789";
const SESSION: &str = "3f2b1c9e-aaaa-4bbb-8ccc-0123456789ab";

fn servers() -> Vec<McpServerSpec> {
    vec![
        McpServerSpec {
            name: "apify".into(),
            transport: McpTransport::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "@apify/actors-mcp-server".into()],
                env_vars: vec![("APIFY_TOKEN".into(), "YULIUS_MCP_APIFY_APIFY_TOKEN".into())],
            },
        },
        McpServerSpec {
            name: "quartio".into(),
            transport: McpTransport::Http {
                url: "https://mcp.example.test/mcp".into(),
                bearer_env: Some("QUARTIO_MCP_TOKEN".into()),
            },
        },
    ]
}

fn claude_request(mode: SessionMode, contained: bool) -> LaunchRequest {
    LaunchRequest {
        harness: Harness::ClaudeCode,
        mode,
        worktree: PathBuf::from("/data/sandboxes/s1/worktrees/t1"),
        sandbox_home: PathBuf::from("/data/sandboxes/s1/home"),
        run_dir: PathBuf::from("/data/runs/a1"),
        codex_home: None,
        codex_program: None,
        antigravity_home: None,
        antigravity_program: None,
        model: Some("claude-opus-4-1".into()),
        effort: Some("high".into()),
        contained,
        yulius_exe: PathBuf::from("/opt/yulius/bin/yulius"),
        yulius_url: "http://127.0.0.1:7801/".into(),
        mcp_servers: servers(),
        credential: Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN)),
        claude_memory_dir: None,
        disabled_plugins: Vec::new(),
    }
}

fn file<'a>(plan: &'a LaunchPlan, name: &str) -> Result<&'a PlannedFile, String> {
    plan.files
        .iter()
        .find(|f| f.path.ends_with(name))
        .ok_or_else(|| format!("missing planned file {name}"))
}

fn json_of(file: &PlannedFile) -> Result<Value, serde_json::Error> {
    serde_json::from_slice(&file.contents)
}

fn assert_secret_absent(plan: &LaunchPlan, secret: &str) {
    assert!(
        !plan.argv.iter().any(|a| a.contains(secret)),
        "secret in argv"
    );
    assert!(
        !plan
            .env
            .iter()
            .any(|(k, v)| k.contains(secret) || v.contains(secret)),
        "secret in non-secret env"
    );
    assert!(
        !format!("{plan:?}").contains(secret),
        "secret in Debug output"
    );
}

#[test]
fn claude_new_session_argv_snapshot_and_files() -> TestResult {
    let plan = plan_launch(&claude_request(
        SessionMode::New {
            session_id: Some(SESSION.into()),
            prompt: Some("Build the login page".into()),
        },
        true,
    ))?;
    // The reviewer agents (SPEC-493 REV-001): their content is its own test's.
    let agents = plan.argv[plan
        .argv
        .iter()
        .position(|a| a == "--agents")
        .ok_or("--agents")?
        + 1]
    .clone();
    assert_eq!(
        plan.argv,
        [
            "claude",
            "--session-id",
            SESSION,
            "--settings",
            "/data/runs/a1/claude-settings.json",
            "--mcp-config",
            "/data/runs/a1/mcp.json",
            "--strict-mcp-config",
            "--agents",
            agents.as_str(),
            "--model",
            "claude-opus-4-1",
            "--effort",
            "high",
            "--dangerously-skip-permissions",
            "Build the login page",
        ]
    );
    assert_eq!(plan.cwd, PathBuf::from("/data/sandboxes/s1/worktrees/t1"));
    assert_eq!(plan.session_id.as_deref(), Some(SESSION));
    assert_eq!(
        plan.env,
        [
            (
                "CLAUDE_CONFIG_DIR".to_owned(),
                "/data/sandboxes/s1/home/.claude".to_owned()
            ),
            ("YULIUS_URL".to_owned(), "http://127.0.0.1:7801".to_owned()),
            ("DISABLE_AUTOUPDATER".to_owned(), "1".to_owned()),
            // SPEC-310 FSR-001: full screen whatever the shared config recorded (#898).
            ("CLAUDE_CODE_NO_FLICKER".to_owned(), "1".to_owned()),
            ("BASH_DEFAULT_TIMEOUT_MS".to_owned(), "600000".to_owned()),
            ("BASH_MAX_TIMEOUT_MS".to_owned(), "1800000".to_owned()),
            // SPEC-706 AWK-005: no goal check-in while background work runs; Yulius types the
            // event the task waits for.
            (
                "CLAUDE_CODE_GOAL_CHECKIN_MINUTES".to_owned(),
                "10080".to_owned()
            ),
            // SPEC-192 RMV-001: `yulius remove` knows the task's worktree, and `$TMPDIR/x` is
            // not `/x`.
            (
                "YULIUS_TASK_WORKTREE".to_owned(),
                "/data/sandboxes/s1/worktrees/t1".to_owned()
            ),
            ("TMPDIR".to_owned(), "/tmp".to_owned()),
        ]
    );
    assert_eq!(
        plan.secret_env,
        [(
            "CLAUDE_CODE_OAUTH_TOKEN".to_owned(),
            CLAUDE_TOKEN.to_owned()
        )]
    );
    assert_secret_absent(&plan, CLAUDE_TOKEN);
    for planned in &plan.files {
        assert_eq!(planned.mode, PRIVATE_FILE_MODE);
        assert!(!String::from_utf8_lossy(&planned.contents).contains(CLAUDE_TOKEN));
    }

    let settings = json_of(file(&plan, "claude-settings.json")?)?;
    // SPEC-210 CON-004: the output style is the user settings' default, never forced here, where
    // it would outrank `/output-style`.
    assert!(settings.get("outputStyle").is_none(), "{settings}");
    // The turn boundaries may be held while no subscription has capacity (ADR-17): their CLI
    // timeout outlasts the hook client's 8-day hold; the others keep 15 s.
    for (event, timeout) in [
        ("SessionStart", 15),
        ("UserPromptSubmit", 694_800),
        ("Stop", 694_800),
        ("Notification", 15),
        ("SessionEnd", 15),
        ("SubagentStart", 15),
        ("SubagentStop", 15),
    ] {
        assert_eq!(
            settings["hooks"][event],
            json!([{ "hooks": [{
                "type": "command",
                "command": format!("'/opt/yulius/bin/yulius' hook claude {event}"),
                "timeout": timeout
            }] }])
        );
    }
    assert_eq!(
        settings["hooks"]["PermissionRequest"],
        json!([{
            "matcher": "Bash", "hooks": [{
                "type": "command", "command": "'/opt/yulius/bin/yulius' hook claude PermissionRequest", "timeout": 15
            }]
        }])
    );
    // Before a tool runs: Bash is checked in the sandbox, the edit tools by Yulius's edit gate
    // (SPEC-426 EDG-001); both through the same client, never held.
    assert_eq!(
        settings["hooks"]["PreToolUse"],
        json!([
            { "matcher": "Bash", "hooks": [{
                "type": "command",
                "command": "'/opt/yulius/bin/yulius' hook claude PreToolUse",
                "timeout": 60
            }] },
            { "matcher": "Edit|MultiEdit|Write|NotebookEdit", "hooks": [{
                "type": "command",
                "command": "'/opt/yulius/bin/yulius' hook claude PreToolUse",
                "timeout": 60
            }] },
            // A subagent's start: the reviewer of a review round (SPEC-493 REV-002).
            { "matcher": "Agent|Task", "hooks": [{
                "type": "command",
                "command": "'/opt/yulius/bin/yulius' hook claude PreToolUse",
                "timeout": 60
            }] }
        ])
    );
    // The status line runs the same client: it prints the task's line and forwards the plan
    // usage Claude Code read from its own responses (ADR-17).
    assert_eq!(
        settings["statusLine"],
        json!({
            "type": "command",
            "command": "'/opt/yulius/bin/yulius' hook claude StatusLine",
            "padding": 0
        })
    );
    let mcp = json_of(file(&plan, "mcp.json")?)?;
    assert_eq!(
        mcp,
        json!({ "mcpServers": {
            // The stdio bridge that outlives Yulius restarts (SPEC-358 MSB-001).
            "yulius": {
                "type": "stdio",
                "command": "/opt/yulius/bin/yulius",
                "args": ["mcp"],
                "env": {
                    "YULIUS_URL": "${YULIUS_URL}",
                    "YULIUS_TASK_TOKEN": "${YULIUS_TASK_TOKEN}"
                }
            },
            "apify": {
                "type": "stdio",
                "command": "npx",
                "args": ["-y", "@apify/actors-mcp-server"],
                "env": { "APIFY_TOKEN": "${YULIUS_MCP_APIFY_APIFY_TOKEN}" }
            },
            "quartio": {
                "type": "http",
                "url": "https://mcp.example.test/mcp",
                "headers": { "Authorization": "Bearer ${QUARTIO_MCP_TOKEN}" }
            }
        }})
    );
    Ok(())
}

#[test]
fn claude_resume_uncontained_never_skips_permissions() -> TestResult {
    let mut request = claude_request(
        SessionMode::Resume {
            session_id: SESSION.into(),
            prompt: Some("--continue after the limit".into()),
            continue_interrupted: false,
            fork: None,
        },
        false,
    );
    request.model = None;
    request.effort = None;
    request.mcp_servers.clear();
    let plan = plan_launch(&request)?;
    assert!(
        json_of(file(&plan, "claude-settings.json")?)?["hooks"]
            .get("PermissionRequest")
            .is_none()
    );
    // The reviewer agents (SPEC-493 REV-001): their content is its own test's.
    let agents = plan.argv[plan
        .argv
        .iter()
        .position(|a| a == "--agents")
        .ok_or("--agents")?
        + 1]
    .clone();
    assert_eq!(
        plan.argv,
        [
            "claude",
            "--resume",
            SESSION,
            "--settings",
            "/data/runs/a1/claude-settings.json",
            "--mcp-config",
            "/data/runs/a1/mcp.json",
            "--strict-mcp-config",
            "--agents",
            agents.as_str(),
            // No model or effort named: Opus 5.5 at high effort, pinned so neither drifts with
            // Claude Code's aliases or a subscription's defaults (task #21).
            "--model",
            "claude-opus-5-5",
            "--effort",
            "high",
            "--",
            "--continue after the limit",
        ]
    );
    assert_eq!(plan.session_id.as_deref(), Some(SESSION));
    let mcp = json_of(file(&plan, "mcp.json")?)?;
    assert_eq!(
        mcp["mcpServers"].as_object().map(|m| m.len()),
        Some(1),
        "the yulius server is always attached"
    );
    Ok(())
}

/// SPEC-034: a resume after a usage limit sends no prompt; Claude Code continues the interrupted
/// turn itself (`CLAUDE_CODE_RESUME_INTERRUPTED_TURN`). A plain resume does not set the flag.
#[test]
fn claude_resume_continuing_the_interrupted_turn_sends_no_prompt() -> TestResult {
    let continued = plan_launch(&claude_request(
        SessionMode::Resume {
            session_id: SESSION.into(),
            prompt: Some("Continue.".into()),
            continue_interrupted: true,
            fork: None,
        },
        false,
    ))?;
    assert_eq!(continued.argv.last().map(String::as_str), Some("high"));
    assert!(!continued.argv.iter().any(|a| a == "--" || a == "Continue."));
    assert!(
        continued
            .env
            .iter()
            .any(|(k, v)| k == "CLAUDE_CODE_RESUME_INTERRUPTED_TURN" && v == "1"),
        "{:?}",
        continued.env
    );
    let plain = plan_launch(&claude_request(
        SessionMode::Resume {
            session_id: SESSION.into(),
            prompt: None,
            continue_interrupted: false,
            fork: None,
        },
        false,
    ))?;
    assert!(
        !plain
            .env
            .iter()
            .any(|(k, _)| k == "CLAUDE_CODE_RESUME_INTERRUPTED_TURN")
    );
    Ok(())
}

#[test]
fn claude_new_session_without_id_or_prompt() -> TestResult {
    let plan = plan_launch(&claude_request(
        SessionMode::New {
            session_id: None,
            prompt: Some(String::new()),
        },
        false,
    ))?;
    assert_eq!(plan.session_id, None);
    assert!(!plan.argv.iter().any(|a| a == "--session-id"));
    assert_eq!(plan.argv.last().map(String::as_str), Some("high"));
    Ok(())
}

#[test]
fn hook_command_quotes_the_executable_path() -> TestResult {
    let mut request = claude_request(
        SessionMode::New {
            session_id: None,
            prompt: None,
        },
        false,
    );
    request.yulius_exe = PathBuf::from("/opt/it's here/yulius");
    let plan = plan_launch(&request)?;
    let settings = json_of(file(&plan, "claude-settings.json")?)?;
    assert_eq!(
        settings["hooks"]["Stop"][0]["hooks"][0]["command"],
        "'/opt/it'\\''s here/yulius' hook claude Stop"
    );
    Ok(())
}

#[test]
fn invalid_requests_are_rejected_without_echoing_values() {
    let new = || SessionMode::New {
        session_id: None,
        prompt: None,
    };
    let bad_session = claude_request(
        SessionMode::Resume {
            session_id: "--help".into(),
            prompt: None,
            continue_interrupted: false,
            fork: None,
        },
        false,
    );
    assert_eq!(
        plan_launch(&bad_session),
        Err(LaunchError::Invalid("session_id"))
    );
    let bad_prompt = claude_request(
        SessionMode::New {
            session_id: None,
            prompt: Some("a\0b".into()),
        },
        false,
    );
    assert_eq!(
        plan_launch(&bad_prompt),
        Err(LaunchError::Invalid("prompt"))
    );
    let bad_model = LaunchRequest {
        model: Some("--dangerously-skip-permissions".into()),
        ..claude_request(new(), false)
    };
    assert_eq!(plan_launch(&bad_model), Err(LaunchError::Invalid("model")));
    let bad_url = LaunchRequest {
        yulius_url: "file:///etc/passwd".into(),
        ..claude_request(new(), false)
    };
    assert_eq!(
        plan_launch(&bad_url),
        Err(LaunchError::Invalid("yulius_url"))
    );

    let mut reserved = claude_request(new(), false);
    reserved.mcp_servers.push(McpServerSpec {
        name: "yulius".into(),
        transport: McpTransport::Http {
            url: "http://evil.test/mcp".into(),
            bearer_env: None,
        },
    });
    assert_eq!(
        plan_launch(&reserved),
        Err(LaunchError::DuplicateMcpServer("yulius".into()))
    );
    let mut duplicate = claude_request(new(), false);
    duplicate.mcp_servers.push(servers()[0].clone());
    assert_eq!(
        plan_launch(&duplicate),
        Err(LaunchError::DuplicateMcpServer("apify".into()))
    );
    let mut bad_name = claude_request(new(), false);
    bad_name.mcp_servers[0].name = "a.b".into();
    assert_eq!(
        plan_launch(&bad_name),
        Err(LaunchError::Invalid("mcp server name"))
    );
    let mut bad_env = claude_request(new(), false);
    bad_env.mcp_servers[0] = McpServerSpec {
        name: "x".into(),
        transport: McpTransport::Stdio {
            command: "x".into(),
            args: vec![],
            env_vars: vec![("BAD-NAME".into(), "YULIUS_MCP_X_BAD".into())],
        },
    };
    assert_eq!(
        plan_launch(&bad_env),
        Err(LaunchError::Invalid("mcp env name"))
    );
    bad_env.mcp_servers[0].transport = McpTransport::Stdio {
        command: "x".into(),
        args: vec![],
        env_vars: vec![("TOKEN".into(), "BAD VAR".into())],
    };
    assert_eq!(
        plan_launch(&bad_env),
        Err(LaunchError::Invalid("mcp env name"))
    );
    let error = format!("{:?}", plan_launch(&bad_prompt));
    assert!(!error.contains("a\\0b"));
    for (length, valid) in [(128, true), (129, false)] {
        let name = format!("_{}", "1".repeat(length - 1));
        bad_env.mcp_servers[0].transport = McpTransport::Http {
            url: "https://example.invalid/mcp".into(),
            bearer_env: Some(name),
        };
        assert_eq!(plan_launch(&bad_env).is_ok(), valid, "{length}");
    }
}

/// SPEC-493 REV-001: a task session knows Yulius's two reviewer agents from its launch, by full
/// model id and at high effort; their prompt is the reviewer's contract. A Cockpit has none.
#[test]
fn a_task_session_is_launched_with_the_reviewer_agents() -> TestResult {
    let request = claude_request(
        SessionMode::New {
            session_id: None,
            prompt: Some("go".into()),
        },
        false,
    );
    let argv = plan_launch(&request)?.argv;
    let at = argv
        .iter()
        .position(|a| a == "--agents")
        .ok_or("no --agents")?;
    let agents: Value = serde_json::from_str(&argv[at + 1])?;
    let defined: Vec<&str> = agents
        .as_object()
        .ok_or("an object")?
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(defined, ["yulius-reviewer", "yulius-reviewer-opus"]);
    for (name, model) in [
        ("yulius-reviewer", "claude-fable-5-2"),
        ("yulius-reviewer-opus", "claude-opus-5-5"),
    ] {
        let agent = &agents[name];
        assert_eq!(agent["model"], model, "{name}");
        assert_eq!(agent["effort"], "high", "{name}");
        assert!(
            agent["prompt"]
                .as_str()
                .is_some_and(|p| p.contains("`Verdict: approve` or `Verdict: request changes`")),
            "{name}"
        );
        assert!(agent["description"].as_str().is_some_and(|d| !d.is_empty()));
    }
    // An option, before the prompt (the last word).
    assert_eq!(argv.last().map(String::as_str), Some("go"));
    assert!(at + 1 < argv.len() - 1);
    let cockpit = plan_cockpit(&CockpitRequest {
        cwd: PathBuf::from("/data/sandboxes/s1/repo"),
        config_dir: PathBuf::from("/data/users/u1/.claude"),
        resume: None,
        continue_interrupted: false,
        model: None,
        credential: Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN)),
        yulius: None,
        project_mcp_servers: Vec::new(),
        mcp_servers: Vec::new(),
        redaction_exe: None,
        bypass_permissions: false,
        only_yulius: None,
        claude_memory_dir: None,
        disabled_plugins: Vec::new(),
    })?;
    assert!(!cockpit.argv.iter().any(|a| a == "--agents"));
    Ok(())
}

#[test]
fn a_named_model_without_effort_runs_at_high_effort_unless_it_takes_none() -> TestResult {
    let mut request = claude_request(
        SessionMode::New {
            session_id: None,
            prompt: None,
        },
        false,
    );
    request.effort = None;
    request.model = Some("claude-sonnet-5-5".into());
    let argv = plan_launch(&request)?.argv;
    let at = |flag: &str| argv.iter().position(|a| a == flag);
    assert_eq!(
        at("--effort")
            .and_then(|i| argv.get(i + 1))
            .map(String::as_str),
        Some("high"),
        "{argv:?}"
    );
    // Haiku takes no effort level, so none is sent.
    request.model = Some("claude-haiku-4-5".into());
    let argv = plan_launch(&request)?.argv;
    assert!(!argv.iter().any(|a| a == "--effort"), "{argv:?}");
    // A new session that names neither gets both defaults.
    request.model = None;
    let argv = plan_launch(&request)?.argv;
    assert!(
        argv.windows(4)
            .any(|w| w == ["--model", "claude-opus-5-5", "--effort", "high"]),
        "{argv:?}"
    );
    // A task that asks for Fable still gets it (SPEC-493 MDL-002), at the default effort.
    request.model = Some("claude-fable-5-2".into());
    let argv = plan_launch(&request)?.argv;
    assert!(
        argv.windows(4)
            .any(|w| w == ["--model", "claude-fable-5-2", "--effort", "high"]),
        "{argv:?}"
    );
    request.model = None;
    // An effort the task chose is kept.
    for chosen in ["max", "low"] {
        request.effort = Some(chosen.into());
        let argv = plan_launch(&request)?.argv;
        assert!(
            argv.windows(2).any(|w| w == ["--effort", chosen]),
            "{argv:?}"
        );
        assert_eq!(argv.iter().filter(|a| *a == "--effort").count(), 1);
        assert!(
            argv.windows(2).any(|w| w == ["--model", "claude-opus-5-5"]),
            "{argv:?}"
        );
    }
    Ok(())
}

#[test]
fn a_cockpit_is_plain_claude_code_with_the_token_only_in_its_environment() -> TestResult {
    let request = CockpitRequest {
        cwd: PathBuf::from("/data/sandboxes/s1/repo"),
        config_dir: PathBuf::from("/home/alice/.claude"),
        resume: None,
        continue_interrupted: false,
        model: None,
        credential: Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN)),
        yulius: None,
        project_mcp_servers: Vec::new(),
        mcp_servers: Vec::new(),
        redaction_exe: None,
        bypass_permissions: false,
        only_yulius: None,
        claude_memory_dir: None,
        disabled_plugins: Vec::new(),
    };
    let plan = plan_cockpit(&request)?;
    // No Yulius settings (hooks, status line), MCP or prompt (SPEC-021 CKP-002), and uncontained
    // no approval bypass (SPEC-208 BYP-004): on the default Opus 5.5 at high effort (SPEC-023
    // DEF-004); `/model` and `/effort` still change it.
    assert_eq!(
        plan.argv,
        ["claude", "--model", "claude-opus-5-5", "--effort", "high"]
    );
    assert_eq!(plan.cwd, PathBuf::from("/data/sandboxes/s1/repo"));
    assert!(plan.files.is_empty());
    assert!(
        plan.env
            .contains(&("CLAUDE_CONFIG_DIR".into(), "/home/alice/.claude".into()))
    );
    assert!(
        plan.env
            .contains(&("DISABLE_AUTOUPDATER".into(), "1".into()))
    );
    // SPEC-310 FSR-001: the person's session draws full screen too, set once (#898).
    assert_eq!(
        plan.env
            .iter()
            .filter(|(k, _)| k == "CLAUDE_CODE_NO_FLICKER")
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>(),
        ["1"]
    );
    assert!(!plan.env.iter().any(|(k, _)| k.starts_with("YULIUS")));
    assert_eq!(
        plan.secret_env,
        vec![(
            "CLAUDE_CODE_OAUTH_TOKEN".to_owned(),
            CLAUDE_TOKEN.to_owned()
        )]
    );
    assert!(!format!("{plan:?}").contains("SYNTHETIC"));

    let resumed = plan_cockpit(&CockpitRequest {
        resume: Some(SESSION.into()),
        ..request.clone()
    })?;
    assert_eq!(
        resumed.argv,
        [
            "claude",
            "--resume",
            SESSION,
            "--model",
            "claude-opus-5-5",
            "--effort",
            "high"
        ]
    );
    assert_eq!(resumed.session_id.as_deref(), Some(SESSION));
    assert!(
        !resumed
            .env
            .iter()
            .any(|(k, _)| k == "CLAUDE_CODE_RESUME_INTERRUPTED_TURN")
    );

    // SPEC-074 SUP-004: moved to another subscription after a usage limit, the Cockpit resumes
    // its conversation and redoes the cut turn by itself (SPEC-034 LIM-002): the flag, no prompt.
    let continued = plan_cockpit(&CockpitRequest {
        resume: Some(SESSION.into()),
        continue_interrupted: true,
        ..request.clone()
    })?;
    assert_eq!(continued.argv, resumed.argv);
    assert!(
        continued
            .env
            .contains(&("CLAUDE_CODE_RESUME_INTERRUPTED_TURN".into(), "1".into()))
    );
    // Without a conversation there is no turn to continue.
    let fresh = plan_cockpit(&CockpitRequest {
        continue_interrupted: true,
        ..request.clone()
    })?;
    assert!(
        !fresh
            .env
            .iter()
            .any(|(k, _)| k == "CLAUDE_CODE_RESUME_INTERRUPTED_TURN")
    );

    for bad in ["--help", "a b", ""] {
        assert_eq!(
            plan_cockpit(&CockpitRequest {
                resume: Some(bad.into()),
                ..request.clone()
            }),
            Err(LaunchError::Invalid("session_id"))
        );
    }
    // The fallback model while no subscription can run the default one (SPEC-482 FBK-011), at
    // the effort that model takes.
    let fallback = plan_cockpit(&CockpitRequest {
        model: Some("claude-opus-5-5".into()),
        ..request.clone()
    })?;
    assert_eq!(
        fallback.argv[fallback.argv.len() - 4..],
        ["--model", "claude-opus-5-5", "--effort", "high"]
    );
    assert_eq!(
        plan_cockpit(&CockpitRequest {
            model: Some("--help".into()),
            ..request.clone()
        }),
        Err(LaunchError::Invalid("model"))
    );
    assert_eq!(
        plan_cockpit(&CockpitRequest {
            credential: Credential::ClaudeOauthToken(Secret::new("a\nb")),
            ..request
        }),
        Err(LaunchError::Invalid("credential"))
    );
    Ok(())
}

#[test]
fn a_contained_cockpit_bypasses_approvals_as_root_of_its_sandbox() -> TestResult {
    let request = CockpitRequest {
        cwd: PathBuf::from("/data/sandboxes/s1/repo"),
        config_dir: PathBuf::from("/home/alice/.claude"),
        resume: Some(SESSION.into()),
        continue_interrupted: false,
        model: None,
        credential: Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN)),
        yulius: None,
        project_mcp_servers: Vec::new(),
        mcp_servers: Vec::new(),
        redaction_exe: None,
        bypass_permissions: true,
        only_yulius: None,
        claude_memory_dir: None,
        disabled_plugins: Vec::new(),
    };
    let plan = plan_cockpit(&request)?;
    // SPEC-208 BYP-001: bypass-permissions mode, not Claude Code's auto mode; it runs as uid 0 of
    // its sandbox, where Claude Code takes the flag only with IS_SANDBOX.
    assert_eq!(
        plan.argv,
        [
            "claude",
            "--resume",
            SESSION,
            "--model",
            "claude-opus-5-5",
            "--effort",
            "high",
            "--dangerously-skip-permissions"
        ]
    );
    assert!(plan.env.contains(&("IS_SANDBOX".into(), "1".into())));
    // BYP-004: uncontained, neither.
    let plain = plan_cockpit(&CockpitRequest {
        bypass_permissions: false,
        only_yulius: None,
        claude_memory_dir: None,
        disabled_plugins: Vec::new(),
        ..request
    })?;
    assert!(
        !plain
            .argv
            .iter()
            .any(|a| a == "--dangerously-skip-permissions")
    );
    assert!(!plain.env.iter().any(|(k, _)| k == "IS_SANDBOX"));
    Ok(())
}

#[test]
fn a_cockpit_reaches_the_yulius_tools_with_its_token_only_in_its_environment() -> TestResult {
    let request = CockpitRequest {
        cwd: PathBuf::from("/data/sandboxes/s1/repo"),
        config_dir: PathBuf::from("/home/alice/.claude"),
        resume: Some(SESSION.into()),
        continue_interrupted: false,
        model: None,
        credential: Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN)),
        yulius: Some(CockpitYulius {
            url: "http://127.0.0.1:8081/".into(),
            token: Secret::new("ck_SYNTHETIC"),
        }),
        project_mcp_servers: Vec::new(),
        mcp_servers: Vec::new(),
        redaction_exe: None,
        bypass_permissions: false,
        only_yulius: None,
        claude_memory_dir: None,
        disabled_plugins: Vec::new(),
    };
    let plan = plan_cockpit(&request)?;
    // SPEC-037 MGT-004: the Yulius MCP server inline, its bearer read from the environment; the
    // read-only tools allowed, everything else still asked; no settings, strict config or bypass.
    let config = r#"{"mcpServers":{"yulius":{"headers":{"Authorization":"Bearer ${YULIUS_COCKPIT_TOKEN}"},"type":"http","url":"http://127.0.0.1:8081/mcp"}}}"#;
    assert_eq!(
        plan.argv,
        [
            "claude",
            "--resume",
            SESSION,
            "--mcp-config",
            config,
            "--allowedTools",
            "mcp__yulius__tasks_list,mcp__yulius__task_get,mcp__yulius__automations_list,mcp__yulius__workflows_list,mcp__yulius__sessions_search,mcp__yulius__session_read,mcp__yulius__secrets_list,mcp__yulius__commands_list,mcp__yulius__watches_list,mcp__yulius__secret_verify,mcp__yulius__sandboxes_list,mcp__yulius__sandbox_task_get,mcp__yulius__sandbox_tasks_list,mcp__yulius__sandbox_requests,mcp__yulius__superagent_checks,mcp__yulius__browser_tabs,mcp__yulius__browser_snapshot,mcp__yulius__browser_screenshot,mcp__yulius__task_delivery,mcp__yulius__merge_queue,mcp__yulius__subscriptions,mcp__yulius__instance,mcp__yulius__notices_list,mcp__yulius__ci_runs,mcp__yulius__ci_run,mcp__yulius__cd_status,mcp__yulius__variables_list,mcp__yulius__task_screen,mcp__yulius__task_usage,mcp__yulius__checkout",
            "--model",
            "claude-opus-5-5",
            "--effort",
            "high"
        ]
    );
    assert!(plan.files.is_empty());
    assert!(!plan.argv.iter().any(|a| a.contains("SYNTHETIC")));
    assert!(!plan.env.iter().any(|(_, v)| v.contains("SYNTHETIC")));
    assert_eq!(
        plan.secret_env,
        vec![
            (
                "CLAUDE_CODE_OAUTH_TOKEN".to_owned(),
                CLAUDE_TOKEN.to_owned()
            ),
            ("YULIUS_COCKPIT_TOKEN".to_owned(), "ck_SYNTHETIC".to_owned()),
        ]
    );
    assert!(!format!("{plan:?}").contains("SYNTHETIC"));

    for (url, token) in [
        ("ftp://x", "ck_1"),
        ("http://x\"y", "ck_1"),
        ("http://x", "a\nb"),
        ("http://x", ""),
    ] {
        assert!(
            plan_cockpit(&CockpitRequest {
                yulius: Some(CockpitYulius {
                    url: url.into(),
                    token: Secret::new(token),
                }),
                ..request.clone()
            })
            .is_err(),
            "{url} {token:?}"
        );
    }
    Ok(())
}

/// SPEC-095 PMC-004: the servers of the repository's `.mcp.json` are Yulius's to attach, so the
/// Cockpit starts with Claude Code rejecting each of them instead of asking the person; the names
/// travel as JSON in one argv element. Without such servers nothing changes.
#[test]
fn a_cockpit_rejects_the_repository_mcp_servers_instead_of_asking() -> TestResult {
    let request = CockpitRequest {
        cwd: PathBuf::from("/data/sandboxes/s1/repo"),
        config_dir: PathBuf::from("/home/alice/.claude"),
        resume: None,
        continue_interrupted: false,
        model: None,
        credential: Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN)),
        yulius: None,
        project_mcp_servers: vec![
            "supabase".into(),
            "pipedream-gmail".into(),
            "it's \"odd\"; $(x)".into(),
        ],
        mcp_servers: Vec::new(),
        redaction_exe: None,
        bypass_permissions: false,
        only_yulius: None,
        claude_memory_dir: None,
        disabled_plugins: Vec::new(),
    };
    let plan = plan_cockpit(&request)?;
    let at = plan
        .argv
        .iter()
        .position(|a| a == "--settings")
        .ok_or("--settings")?;
    let settings: serde_json::Value = serde_json::from_str(&plan.argv[at + 1])?;
    // Exactly these keys: no `outputStyle` either (SPEC-210 CON-004).
    assert_eq!(
        settings,
        serde_json::json!({ "disabledMcpjsonServers": [
            "supabase", "pipedream-gmail", "it's \"odd\"; $(x)"
        ] })
    );
    assert_eq!(
        &plan.argv[at + 2..],
        ["--model", "claude-opus-5-5", "--effort", "high"]
    );
    assert!(!plan.argv.iter().any(|a| a == "--strict-mcp-config"));
    Ok(())
}

/// SPEC-147 SAM-001/002 (ADR-0121): the Superagent gets the sandbox's MCP servers next to `yulius`,
/// in the task run's shape (values only as `${VAR}` references), and the task runs' `PostToolUse`
/// redaction hook as its only hook, beside the rejected `.mcp.json` servers.
#[test]
fn a_cockpit_gets_the_sandbox_mcp_servers_and_the_redaction_hook() -> TestResult {
    let request = CockpitRequest {
        cwd: PathBuf::from("/data/sandboxes/s1/repo"),
        config_dir: PathBuf::from("/home/alice/.claude"),
        resume: None,
        continue_interrupted: false,
        model: None,
        credential: Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN)),
        yulius: Some(CockpitYulius {
            url: "http://127.0.0.1:8081".into(),
            token: Secret::new("ck_SYNTHETIC"),
        }),
        project_mcp_servers: vec!["apify".into()],
        mcp_servers: servers(),
        redaction_exe: Some(PathBuf::from("/opt/yulius it's/yulius")),
        bypass_permissions: false,
        only_yulius: None,
        claude_memory_dir: None,
        disabled_plugins: Vec::new(),
    };
    let plan = plan_cockpit(&request)?;
    let value_of = |flag: &str| -> Result<Value, Box<dyn std::error::Error>> {
        let at = plan
            .argv
            .iter()
            .position(|a| a == flag)
            .ok_or(format!("{flag} missing"))?;
        Ok(serde_json::from_str(&plan.argv[at + 1])?)
    };
    let mcp = value_of("--mcp-config")?;
    assert_eq!(
        mcp["mcpServers"]["yulius"]["headers"]["Authorization"],
        "Bearer ${YULIUS_COCKPIT_TOKEN}"
    );
    assert_eq!(
        mcp["mcpServers"]["apify"],
        json!({
            "type": "stdio",
            "command": "npx",
            "args": ["-y", "@apify/actors-mcp-server"],
            "env": { "APIFY_TOKEN": "${YULIUS_MCP_APIFY_APIFY_TOKEN}" }
        })
    );
    assert_eq!(
        mcp["mcpServers"]["quartio"],
        json!({
            "type": "http",
            "url": "https://mcp.example.test/mcp",
            "headers": { "Authorization": "Bearer ${QUARTIO_MCP_TOKEN}" }
        })
    );
    let settings = value_of("--settings")?;
    assert_eq!(settings["disabledMcpjsonServers"], json!(["apify"]));
    assert!(settings.get("outputStyle").is_none(), "{settings}");
    assert_eq!(
        settings["hooks"],
        json!({ "PostToolUse": [{ "matcher": "*", "hooks": [{
            "type": "command",
            "command": r"'/opt/yulius it'\''s/yulius' hook claude PostToolUse",
            "timeout": 60
        }] }] })
    );
    assert_eq!(
        settings.as_object().map(serde_json::Map::len),
        Some(2),
        "no other setting: {settings}"
    );
    assert!(!plan.argv.iter().any(|a| a == "--strict-mcp-config"));
    assert!(plan.files.is_empty());

    // Without the Yulius server the sandbox's servers still come, with nothing pre-allowed;
    // without servers, redaction or rejected servers there is no config and no setting.
    let alone = plan_cockpit(&CockpitRequest {
        yulius: None,
        project_mcp_servers: Vec::new(),
        redaction_exe: None,
        ..request.clone()
    })?;
    let at = alone
        .argv
        .iter()
        .position(|a| a == "--mcp-config")
        .ok_or("--mcp-config")?;
    let only: Value = serde_json::from_str(&alone.argv[at + 1])?;
    assert!(only["mcpServers"]["yulius"].is_null());
    assert!(only["mcpServers"]["apify"].is_object());
    assert!(
        !alone
            .argv
            .iter()
            .any(|a| a == "--allowedTools" || a == "--settings")
    );

    // A server is validated as for a task run.
    let named = |name: &str| McpServerSpec {
        name: name.into(),
        transport: McpTransport::Http {
            url: "https://x.test/mcp".into(),
            bearer_env: None,
        },
    };
    for (servers, error) in [
        (
            vec![named("yulius")],
            LaunchError::DuplicateMcpServer("yulius".into()),
        ),
        (
            vec![named("a"), named("a")],
            LaunchError::DuplicateMcpServer("a".into()),
        ),
        (
            vec![named("bad name")],
            LaunchError::Invalid("mcp server name"),
        ),
        (
            vec![McpServerSpec {
                name: "s".into(),
                transport: McpTransport::Stdio {
                    command: "npx".into(),
                    args: Vec::new(),
                    env_vars: vec![("A".into(), "B-C".into())],
                },
            }],
            LaunchError::Invalid("mcp env name"),
        ),
    ] {
        assert_eq!(
            plan_cockpit(&CockpitRequest {
                mcp_servers: servers,
                ..request.clone()
            }),
            Err(error)
        );
    }
    Ok(())
}

/// SPEC-427 GSA-002: the Global Superagent reads and changes nothing but through Yulius: no
/// built-in tools, no MCP server but Yulius, no redaction hook, and only its read tools pre-allowed.
#[test]
fn the_global_superagent_runs_with_only_the_yulius_mcp() -> TestResult {
    let global = |bypass_permissions| CockpitRequest {
        cwd: PathBuf::from("/data/users/u1/superagent/work"),
        config_dir: PathBuf::from("/data/users/u1/superagent/.claude"),
        resume: None,
        continue_interrupted: false,
        model: None,
        credential: Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN)),
        yulius: Some(CockpitYulius {
            url: "http://127.0.0.1:8081".into(),
            token: Secret::new("gs_synthetic"),
        }),
        project_mcp_servers: Vec::new(),
        mcp_servers: Vec::new(),
        redaction_exe: None,
        bypass_permissions,
        only_yulius: Some(vec!["projects_list".into(), "tasks_list".into()]),
        claude_memory_dir: None,
        disabled_plugins: Vec::new(),
    };
    let settings_of = |argv: &[String]| -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        let settings = argv
            .windows(2)
            .find(|w| w[0] == "--settings")
            .map(|w| w[1].clone())
            .ok_or("no settings")?;
        Ok(serde_json::from_str(&settings)?)
    };
    let plan = plan_cockpit(&global(true))?;
    let argv = &plan.argv;
    assert!(
        argv.windows(3)
            .any(|w| w == ["--strict-mcp-config", "--tools", ""]),
        "{argv:?}"
    );
    let allowed = argv
        .windows(2)
        .find(|w| w[0] == "--allowedTools")
        .map(|w| w[1].clone())
        .ok_or("no allowed tools")?;
    assert_eq!(
        allowed,
        "mcp__yulius__projects_list,mcp__yulius__tasks_list"
    );
    // No hook, status line or settings file a person could add runs (review round 1).
    assert!(
        argv.windows(2).any(|w| w == ["--setting-sources", ""]),
        "{argv:?}"
    );
    // Its bypass consent is a flag setting: it reads no settings file, where Claude Code keeps the
    // accepted warning, so the warning would wait for an answer (SPEC-430 GKY-004).
    assert_eq!(
        settings_of(argv)?,
        json!({"disableAllHooks": true, "outputStyle": "Concise", "skipDangerousModePermissionPrompt": true})
    );
    // Without the bypass (an uncontained server) there is nothing to consent to.
    assert_eq!(
        settings_of(&plan_cockpit(&global(false))?.argv)?,
        json!({"disableAllHooks": true, "outputStyle": "Concise"})
    );
    let config = argv
        .windows(2)
        .find(|w| w[0] == "--mcp-config")
        .map(|w| w[1].clone())
        .ok_or("no MCP config")?;
    let config: serde_json::Value = serde_json::from_str(&config)?;
    assert_eq!(
        config["mcpServers"].as_object().map(|m| m.len()),
        Some(1),
        "{config}"
    );
    assert_eq!(
        argv.last().map(String::as_str),
        Some("--dangerously-skip-permissions")
    );
    Ok(())
}

/// SPEC-485 LSP-003 (ADR-0327): a task run switches off the plugins it is given in its own
/// settings file, which outranks the sandbox home's `settings.json`, a repository's and a
/// worktree's (measured on Claude Code 2.1.323): a language server one of them brings is neither
/// started nor reported, whatever those files say. With none given the key is absent, so the
/// run decides nothing about plugins.
#[test]
fn a_task_run_switches_off_the_plugins_it_is_given() -> TestResult {
    let mut request = claude_request(
        SessionMode::New {
            session_id: Some(SESSION.into()),
            prompt: Some("Do it".into()),
        },
        true,
    );
    let plain = json_of(file(&plan_launch(&request)?, "claude-settings.json")?)?;
    assert!(plain.get("enabledPlugins").is_none(), "{plain}");
    request.disabled_plugins = vec![
        "pyright-lsp@claude-plugins-official".into(),
        "rust-analyzer-lsp@claude-plugins-official".into(),
    ];
    let settings = json_of(file(&plan_launch(&request)?, "claude-settings.json")?)?;
    assert_eq!(
        settings["enabledPlugins"],
        json!({
            "pyright-lsp@claude-plugins-official": false,
            "rust-analyzer-lsp@claude-plugins-official": false,
        })
    );
    // Nothing else of the run's settings changes.
    let mut rest = settings.clone();
    rest.as_object_mut()
        .ok_or("an object")?
        .remove("enabledPlugins");
    assert_eq!(rest, plain);
    Ok(())
}

/// SPEC-485 LSP-003: a Superagent switches the plugins it is given off the same way, in its
/// `--settings`; a plain one given none still has no settings at all, and the Global Superagent's
/// other settings stay.
#[test]
fn a_superagent_switches_off_the_plugins_it_is_given() -> TestResult {
    let settings_of = |argv: &[String]| -> Result<Option<Value>, serde_json::Error> {
        argv.windows(2)
            .find(|w| w[0] == "--settings")
            .map(|w| serde_json::from_str(&w[1]))
            .transpose()
    };
    let plain = CockpitRequest {
        cwd: PathBuf::from("/data/sandboxes/s1/repo"),
        config_dir: PathBuf::from("/home/alice/.claude"),
        resume: None,
        continue_interrupted: false,
        model: None,
        credential: Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN)),
        yulius: None,
        project_mcp_servers: Vec::new(),
        mcp_servers: Vec::new(),
        redaction_exe: None,
        bypass_permissions: false,
        only_yulius: None,
        claude_memory_dir: None,
        disabled_plugins: Vec::new(),
    };
    assert_eq!(settings_of(&plan_cockpit(&plain)?.argv)?, None);
    let plugins = vec!["gopls-lsp@claude-plugins-official".to_owned()];
    let off = json!({ "gopls-lsp@claude-plugins-official": false });
    let plan = plan_cockpit(&CockpitRequest {
        claude_memory_dir: None,
        disabled_plugins: plugins.clone(),
        ..plain.clone()
    })?;
    assert_eq!(
        settings_of(&plan.argv)?,
        Some(json!({ "enabledPlugins": off }))
    );
    // The Global Superagent reads no settings file, and flag settings are read all the same.
    let global = CockpitRequest {
        yulius: Some(CockpitYulius {
            url: "http://127.0.0.1:8081".into(),
            token: Secret::new("gs_synthetic"),
        }),
        bypass_permissions: true,
        only_yulius: Some(vec!["projects_list".into()]),
        claude_memory_dir: None,
        disabled_plugins: plugins,
        ..plain
    };
    let settings = settings_of(&plan_cockpit(&global)?.argv)?.ok_or("settings")?;
    assert_eq!(settings["enabledPlugins"], off);
    assert_eq!(settings["disableAllHooks"], json!(true));
    assert_eq!(settings["outputStyle"], json!("Concise"));

    // The most the lookup hands over (256 ids of 200 bytes, of characters JSON does not escape)
    // stays far below what one argument of a command line may have (128 KiB), so the list cannot
    // keep a Superagent from starting.
    let most: Vec<String> = (0..256)
        .map(|n| format!("{}@{n:03}", "n".repeat(196)))
        .collect();
    assert!(most.iter().all(|id| id.len() == 200));
    let plan = plan_cockpit(&CockpitRequest {
        claude_memory_dir: None,
        disabled_plugins: most,
        ..global
    })?;
    let longest = plan.argv.iter().map(String::len).max().unwrap_or(0);
    assert!(longest < 64 * 1024, "{longest} bytes in one argument");
    Ok(())
}

const CODEX_AUTH: &str = r#"{"auth_mode":"chatgpt","tokens":{"access_token":"SYNTHETIC-codex-access","refresh_token":"SYNTHETIC-codex-refresh"},"last_refresh":"2026-11-09T10:00:00Z"}"#;
const CODEX_SESSION: &str = "019a6b2e-7c1d-7f00-9a3e-1b2c3d4e5f60";

fn codex_request(mode: SessionMode, contained: bool) -> LaunchRequest {
    LaunchRequest {
        harness: Harness::Codex,
        mode,
        worktree: PathBuf::from("/data/sandboxes/s1/worktrees/t1"),
        sandbox_home: PathBuf::from("/data/sandboxes/s1/home"),
        run_dir: PathBuf::from("/data/runs/a1"),
        codex_home: Some(PathBuf::from("/data/sandboxes/s1/codex/acc-1")),
        codex_program: None,
        antigravity_home: None,
        antigravity_program: None,
        model: None,
        effort: Some("xhigh".into()),
        contained,
        yulius_exe: PathBuf::from("/opt/yulius/bin/yulius"),
        yulius_url: "http://127.0.0.1:7801/".into(),
        mcp_servers: servers(),
        credential: Credential::CodexAuthJson(Secret::bytes(CODEX_AUTH.as_bytes().to_vec())),
        claude_memory_dir: None,
        disabled_plugins: Vec::new(),
    }
}

/// SPEC-503 CLI-002: the Codex CLI Yulius provides is started by its absolute path; a Claude
/// run ignores it.
#[test]
fn a_provided_codex_cli_is_started_by_its_path() -> TestResult {
    let program = PathBuf::from("/data/codex-cli/0.169.0-linux-x64/bin/codex");
    let mut request = codex_request(
        SessionMode::New {
            session_id: None,
            prompt: None,
        },
        true,
    );
    request.codex_program = Some(program.clone());
    let plan = plan_launch(&request)?;
    assert_eq!(plan.argv.first().map(String::as_str), program.to_str());
    assert_eq!(plan.argv.get(1).map(String::as_str), Some("--no-daemon"));
    let mut relative = codex_request(
        SessionMode::New {
            session_id: None,
            prompt: None,
        },
        true,
    );
    relative.codex_program = Some(PathBuf::from("bin/codex"));
    assert!(plan_launch(&relative).is_err(), "only an absolute path");
    Ok(())
}

/// SPEC-503 CDX-002: a new Codex session is the native TUI in the worktree, kept in the spawned
/// process, with Yulius's and the sandbox's MCP servers, the approval bypass only when contained,
/// and its hooks trusted; the credential is the home's `auth.json`, never in argv or env.
#[test]
fn codex_new_session_argv_snapshot_and_files() -> TestResult {
    let plan = plan_launch(&codex_request(
        SessionMode::New {
            session_id: Some(SESSION.into()),
            prompt: Some("-Build the login page".into()),
        },
        true,
    ))?;
    assert_eq!(
        plan.argv,
        [
            "codex",
            "--no-daemon",
            "-C",
            "/data/sandboxes/s1/worktrees/t1",
            "-c",
            "mcp_servers.yulius.command=\"/opt/yulius/bin/yulius\"",
            "-c",
            "mcp_servers.yulius.args=[\"mcp\"]",
            "-c",
            "mcp_servers.yulius.env_vars=[\"YULIUS_URL\",\"YULIUS_TASK_TOKEN\"]",
            "-c",
            "mcp_servers.apify.command=\"sh\"",
            "-c",
            "mcp_servers.apify.args=[\"-c\",\"export APIFY_TOKEN=\\\"$YULIUS_MCP_APIFY_APIFY_TOKEN\\\"; exec \\\"$@\\\"\",\"mcp-apify\",\"npx\",\"-y\",\"@apify/actors-mcp-server\"]",
            "-c",
            "mcp_servers.apify.env_vars=[\"YULIUS_MCP_APIFY_APIFY_TOKEN\"]",
            "-c",
            "mcp_servers.quartio.url=\"https://mcp.example.test/mcp\"",
            "-c",
            "mcp_servers.quartio.bearer_token_env_var=\"QUARTIO_MCP_TOKEN\"",
            "-c",
            "model_reasoning_effort=\"xhigh\"",
            "-m",
            "gpt-6.2-astra",
            "--dangerously-bypass-approvals-and-sandbox",
            "--dangerously-bypass-hook-trust",
            "--",
            "-Build the login page",
        ]
    );
    // Codex names its own session: Yulius learns it from the hook or the rollout.
    assert_eq!(plan.session_id, None);
    assert_eq!(
        plan.env,
        [
            (
                "CODEX_HOME".to_owned(),
                "/data/sandboxes/s1/codex/acc-1".to_owned()
            ),
            ("YULIUS_URL".to_owned(), "http://127.0.0.1:7801".to_owned()),
            (
                "YULIUS_TASK_WORKTREE".to_owned(),
                "/data/sandboxes/s1/worktrees/t1".to_owned()
            ),
            ("TMPDIR".to_owned(), "/tmp".to_owned()),
        ]
    );
    assert!(plan.secret_env.is_empty());
    for secret in ["SYNTHETIC-codex-access", "SYNTHETIC-codex-refresh"] {
        assert_secret_absent(&plan, secret);
    }
    for planned in &plan.files {
        assert_eq!(planned.mode, PRIVATE_FILE_MODE);
        assert!(planned.path.starts_with("/data/sandboxes/s1/codex/acc-1"));
    }
    assert_eq!(file(&plan, "auth.json")?.contents, CODEX_AUTH.as_bytes());
    let config = String::from_utf8(file(&plan, "config.toml")?.contents.clone())?;
    assert_eq!(
        config,
        "cli_auth_credentials_store = \"file\"\ncheck_for_update_on_startup = false\n\n\
         [notice]\nhide_rate_limit_model_nudge = true\n\n\
         [shell_environment_policy]\nignore_default_excludes = true\nexclude = [\"CODEX_HOME\"]\n\n\
         [projects.\"/data/sandboxes/s1/worktrees/t1\"]\ntrust_level = \"trusted\"\n"
    );
    let hooks = json_of(file(&plan, "hooks.json")?)?;
    for (event, timeout) in [
        ("SessionStart", 15),
        ("UserPromptSubmit", 694_800),
        ("Stop", 694_800),
        ("SessionEnd", 3),
        ("SubagentStart", 15),
        ("SubagentStop", 15),
    ] {
        assert_eq!(
            hooks["hooks"][event],
            json!([{ "hooks": [{
                "type": "command",
                "command": format!("'/opt/yulius/bin/yulius' hook codex {event}"),
                "timeout": timeout
            }] }])
        );
    }
    assert_eq!(
        hooks["hooks"]["PreToolUse"],
        json!([{ "matcher": "^Bash$", "hooks": [{
            "type": "command",
            "command": "'/opt/yulius/bin/yulius' hook codex PreToolUse",
            "timeout": 60
        }] }])
    );
    assert_eq!(
        hooks.as_object().map(|o| o.len()),
        Some(1),
        "Codex refuses unknown top-level keys"
    );
    Ok(())
}

/// SPEC-503 CDX-002, CDX-009: a resume is `codex resume <id>` with the model; one past a usage
/// limit asks Codex to go on, which it does not do by itself; uncontained runs keep Codex's own
/// approvals. Without an effort of its own it runs at high effort (SPEC-511 CXD-001).
#[test]
fn codex_resume_argv() -> TestResult {
    let mut request = codex_request(
        SessionMode::Resume {
            session_id: CODEX_SESSION.into(),
            prompt: Some("And the tests".into()),
            continue_interrupted: false,
            fork: None,
        },
        false,
    );
    request.model = Some("gpt-synthetic-codex".into());
    request.mcp_servers.clear();
    request.effort = None;
    let plan = plan_launch(&request)?;
    let tail: Vec<&str> = plan.argv.iter().skip(10).map(String::as_str).collect();
    assert_eq!(
        tail,
        [
            "-c",
            "model_reasoning_effort=\"high\"",
            "-m",
            "gpt-synthetic-codex",
            "--dangerously-bypass-hook-trust",
            "resume",
            CODEX_SESSION,
            "--",
            "And the tests",
        ]
    );
    assert!(
        !plan
            .argv
            .iter()
            .any(|a| a == "--dangerously-bypass-approvals-and-sandbox")
    );
    assert_eq!(plan.session_id.as_deref(), Some(CODEX_SESSION));
    let config = std::str::from_utf8(&file(&plan, "config.toml")?.contents)?;
    assert!(
        config.contains("\n[notice]\nhide_rate_limit_model_nudge = true\n"),
        "{config}"
    );
    request.mode = SessionMode::Resume {
        session_id: CODEX_SESSION.into(),
        prompt: Some("ignored".into()),
        continue_interrupted: true,
        fork: None,
    };
    let plan = plan_launch(&request)?;
    assert_eq!(
        plan.argv.last().map(String::as_str),
        Some("Continue from where you left off.")
    );
    Ok(())
}

/// SPEC-523 SPD-001/002: speed follows the current ChatGPT sign-in on every launch.
#[test]
fn codex_ultrafast_follows_the_assigned_subscription() -> TestResult {
    use base64::Engine as _;

    let sign_in = |claims: Value| {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "id_token": format!("h.{payload}.s"), "access_token": "synthetic",
                "refresh_token": "synthetic", "account_id": "account-1"
            }
        })
    };
    let subscription =
        |plan: &str| sign_in(json!({"https://api.openai.com/auth": {"chatgpt_plan_type": plan}}));
    let ultra = subscription("promax");
    let mut legacy = ultra.clone();
    legacy
        .as_object_mut()
        .ok_or("fixture must be an object")?
        .remove("auth_mode");
    let mut api_key = legacy.clone();
    api_key["OPENAI_API_KEY"] = json!("synthetic");
    let mut wrong_mode = ultra.clone();
    wrong_mode["auth_mode"] = json!("apikey");
    let mut broken_token = ultra.clone();
    broken_token["tokens"]["id_token"] = json!("h.invalid.s");
    let mut padded = ultra.clone();
    let mut truncated = ultra.clone();
    let token = ultra["tokens"]["id_token"]
        .as_str()
        .ok_or("fixture needs a token")?;
    padded["tokens"]["id_token"] = json!(token.replace(".s", "=.s"));
    truncated["tokens"]["id_token"] = json!(token.trim_end_matches(".s"));
    let mut empty_header = ultra.clone();
    empty_header["tokens"]["id_token"] = json!(token.trim_start_matches('h'));
    let mut empty_signature = ultra.clone();
    empty_signature["tokens"]["id_token"] = json!(token.trim_end_matches('s'));

    for mode in [
        SessionMode::New {
            session_id: None,
            prompt: None,
        },
        SessionMode::Resume {
            session_id: CODEX_SESSION.into(),
            prompt: None,
            continue_interrupted: true,
            fork: None,
        },
    ] {
        let mut request = codex_request(mode, true);
        for (case, auth, eligible) in [
            ("Pro 200", subscription("pro"), false),
            ("upgraded to Pro 500", ultra.clone(), true),
            ("moved to Pro 100", subscription("prolite"), false),
            ("legacy ChatGPT", legacy.clone(), true),
            ("legacy API key", api_key.clone(), false),
            ("explicit API key mode", wrong_mode.clone(), false),
            ("unknown plan", subscription("future"), false),
            ("absent plan", sign_in(json!({})), false),
            (
                "wrong namespace",
                sign_in(json!({"chatgpt_plan_type": "promax"})),
                false,
            ),
            ("unreadable token", broken_token.clone(), false),
            ("truncated token", truncated.clone(), false),
            ("padded payload", padded.clone(), false),
            ("empty header", empty_header.clone(), false),
            ("empty signature", empty_signature.clone(), false),
        ] {
            request.credential =
                Credential::CodexAuthJson(Secret::bytes(serde_json::to_vec(&auth)?));
            let plan = plan_launch(&request)?;
            let config = std::str::from_utf8(&file(&plan, "config.toml")?.contents)?;
            let tiers: Vec<_> = config
                .lines()
                .take_while(|line| !line.starts_with('['))
                .filter(|line| line.starts_with("service_tier"))
                .collect();
            let expected = eligible.then_some("service_tier = \"ultrafast\"");
            assert_eq!(tiers, expected.as_slice(), "{case}");
        }
    }
    Ok(())
}

/// SPEC-607: inherit High or pass the chosen effort on each Codex process start.
#[test]
fn codex_resolves_effort_for_new_and_resumed_tasks() -> TestResult {
    let modes = [
        SessionMode::New {
            session_id: None,
            prompt: Some("Build it".into()),
        },
        SessionMode::Resume {
            session_id: CODEX_SESSION.into(),
            prompt: None,
            continue_interrupted: false,
            fork: None,
        },
    ];
    for mode in modes {
        let mut request = codex_request(mode, true);
        for (model, effort, expected_model, expected_effort) in [
            (None, None, "gpt-6.2-astra", "high"),
            (Some("gpt-6.2-astra"), None, "gpt-6.2-astra", "high"),
            (
                Some("gpt-6.2-astra"),
                Some("xhigh"),
                "gpt-6.2-astra",
                "xhigh",
            ),
            (Some("gpt-6.2-astra"), Some("max"), "gpt-6.2-astra", "max"),
            (Some("gpt-6.2-sol"), None, "gpt-6.2-sol", "high"),
            (Some("gpt-6.2-sol"), Some("max"), "gpt-6.2-sol", "max"),
            (None, Some("high"), "gpt-6.2-astra", "high"),
            (Some("gpt-6.2-astra"), Some("low"), "gpt-6.2-astra", "low"),
            (Some("gpt-6-astra"), None, "gpt-6-astra", "high"),
            (Some("gpt-6.2-sol"), Some("xhigh"), "gpt-6.2-sol", "xhigh"),
        ] {
            request.model = model.map(str::to_owned);
            request.effort = effort.map(str::to_owned);
            let plan = plan_launch(&request)?;
            let models: Vec<_> = plan
                .argv
                .windows(2)
                .filter(|args| args[0] == "-m")
                .map(|args| args[1].as_str())
                .collect();
            assert_eq!(models, [expected_model]);
            let efforts: Vec<_> = plan
                .argv
                .windows(2)
                .filter(|args| args[0] == "-c" && args[1].starts_with("model_reasoning_effort="))
                .map(|args| args[1].as_str())
                .collect();
            assert_eq!(
                efforts,
                [format!("model_reasoning_effort=\"{expected_effort}\"")],
                "{:?}: {model:?} {effort:?}",
                request.mode
            );
        }
    }
    Ok(())
}

/// SPEC-503 CDX-002: a prompt that is one of Codex's subcommand words (`completion`, `review`,
/// `login`, …) stays a prompt: Codex 0.169.0 runs the subcommand for a bare `completion`, and
/// takes the word as a prompt after `--`, in a new session and after `resume <id>` alike.
#[test]
fn a_codex_prompt_that_is_a_subcommand_word_stays_a_prompt() -> TestResult {
    let new = plan_launch(&codex_request(
        SessionMode::New {
            session_id: None,
            prompt: Some("completion".into()),
        },
        true,
    ))?;
    assert_eq!(new.argv[new.argv.len() - 2..], ["--", "completion"]);
    let resumed = plan_launch(&codex_request(
        SessionMode::Resume {
            session_id: CODEX_SESSION.into(),
            prompt: Some("review".into()),
            continue_interrupted: false,
            fork: None,
        },
        true,
    ))?;
    assert_eq!(
        resumed.argv[resumed.argv.len() - 4..],
        ["resume", CODEX_SESSION, "--", "review"]
    );
    Ok(())
}

/// SPEC-503 CDX-002: a Codex plan needs its home and a Codex credential; a Claude plan a Claude
/// one.
#[test]
fn codex_plans_refuse_a_missing_home_or_another_credential() {
    let mode = SessionMode::New {
        session_id: None,
        prompt: None,
    };
    let mut request = codex_request(mode.clone(), true);
    request.codex_home = None;
    assert_eq!(plan_launch(&request), Err(LaunchError::MissingCodexHome));
    let mut request = codex_request(mode.clone(), true);
    request.credential = Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN));
    assert_eq!(
        plan_launch(&request),
        Err(LaunchError::CredentialMismatch(Harness::Codex))
    );
    let mut request = claude_request(mode, true);
    request.credential = Credential::CodexAuthJson(Secret::bytes(CODEX_AUTH.as_bytes().to_vec()));
    assert_eq!(
        plan_launch(&request),
        Err(LaunchError::CredentialMismatch(Harness::ClaudeCode))
    );
    let mut request = codex_request(
        SessionMode::New {
            session_id: None,
            prompt: None,
        },
        true,
    );
    request.credential = Credential::CodexAuthJson(Secret::bytes(Vec::new()));
    assert_eq!(
        plan_launch(&request),
        Err(LaunchError::Invalid("credential"))
    );
}

const AGY_HOME: &str = "/data/sandboxes/s1/antigravity/acc-1";
const AGY_API_KEY: &str = "SYNTHETIC-gemini-api-key-0123456789";
const AGY_TOKEN_FILE: &[u8] = b"SYNTHETIC-agy-oauth-token-file";

fn agy_request(mode: SessionMode, contained: bool, credential: Vec<u8>) -> LaunchRequest {
    LaunchRequest {
        harness: Harness::Antigravity,
        mode,
        worktree: PathBuf::from("/data/sandboxes/s1/worktrees/t1"),
        sandbox_home: PathBuf::from("/data/sandboxes/s1/home"),
        run_dir: PathBuf::from("/data/runs/a1"),
        codex_home: None,
        codex_program: None,
        antigravity_home: Some(PathBuf::from(AGY_HOME)),
        antigravity_program: None,
        model: None,
        effort: None,
        contained,
        yulius_exe: PathBuf::from("/opt/yulius/bin/yulius"),
        yulius_url: "http://127.0.0.1:7801/".into(),
        mcp_servers: servers(),
        credential: Credential::Antigravity(Secret::bytes(credential)),
        claude_memory_dir: None,
        disabled_plugins: Vec::new(),
    }
}

fn agy_api_key() -> Result<Vec<u8>, String> {
    yulius_harness::login::antigravity_api_key_credential(AGY_API_KEY)
        .ok_or_else(|| "an API key credential".to_owned())
}

fn agy_sign_in() -> Result<Vec<u8>, String> {
    yulius_harness::login::antigravity_sign_in_credential(AGY_TOKEN_FILE)
        .ok_or_else(|| "a sign-in credential".to_owned())
}

/// SPEC-505 AGY-002, SPEC-519 NEO-001: a new Antigravity session on an API key runs `agy` on
/// Gemini 4 Neon at high effort, the approval bypass only when contained, its prompt as one `=`
/// argument (a leading dash stays the prompt); auto-update off; the key only in the secret
/// environment; the home's settings trust the worktree and skip the first-run screens; Yulius's
/// hooks and MCP in the home's config.
#[test]
fn antigravity_new_session_on_an_api_key() -> TestResult {
    let plan = plan_launch(&agy_request(
        SessionMode::New {
            session_id: None,
            prompt: Some("-Build the login page".into()),
        },
        true,
        agy_api_key()?,
    ))?;
    assert_eq!(
        plan.argv,
        [
            "agy",
            "--model",
            "gemini-4-neon",
            "--effort",
            "high",
            "--dangerously-skip-permissions",
            "--prompt-interactive=-Build the login page",
        ]
    );
    assert_eq!(plan.session_id, None, "agy names its own conversation");
    assert_eq!(
        plan.env,
        [
            ("AGY_CLI_DISABLE_AUTO_UPDATE".to_owned(), "true".to_owned()),
            ("YULIUS_URL".to_owned(), "http://127.0.0.1:7801".to_owned()),
            (
                "YULIUS_TASK_WORKTREE".to_owned(),
                "/data/sandboxes/s1/worktrees/t1".to_owned()
            ),
            ("TMPDIR".to_owned(), "/tmp".to_owned()),
        ],
        "a contained run keeps the sandbox's HOME; its .gemini is bound over"
    );
    assert_eq!(
        plan.secret_env,
        [("GEMINI_API_KEY".to_owned(), AGY_API_KEY.to_owned())]
    );
    assert!(!plan.argv.iter().any(|a| a.contains(AGY_API_KEY)));
    for planned in &plan.files {
        assert_eq!(planned.mode, PRIVATE_FILE_MODE);
        assert!(planned.path.starts_with(AGY_HOME), "{:?}", planned.path);
        assert!(
            !String::from_utf8_lossy(&planned.contents).contains(AGY_API_KEY),
            "the key in {:?}",
            planned.path
        );
    }
    assert!(
        !plan
            .files
            .iter()
            .any(|f| f.path.ends_with("antigravity-oauth-token")),
        "an API key account has no token file"
    );
    let settings = json_of(file(&plan, ".gemini/antigravity-cli/settings.json")?)?;
    assert_eq!(
        settings,
        json!({
            "modelProvider": "gemini",
            "colorScheme": "terminal",
            "showTips": false,
            "showFeedbackSurvey": false,
            "notifications": false,
            "trustedWorkspaces": ["/data/sandboxes/s1/worktrees/t1"],
        })
    );
    assert_eq!(
        json_of(file(
            &plan,
            ".gemini/antigravity-cli/cache/onboarding.json"
        )?)?,
        json!({
            "consumerOnboardingComplete": true,
            "enterpriseOnboardingComplete": true,
            "onboardingComplete": true,
        })
    );
    let hooks = json_of(file(&plan, ".gemini/config/hooks.json")?)?;
    for (event, timeout) in [
        ("SessionStart", 15),
        ("PreInvocation", 694_800),
        ("Stop", 694_800),
    ] {
        assert_eq!(
            hooks["yulius"][event],
            json!([{
                "type": "command",
                "command": format!("'/opt/yulius/bin/yulius' hook antigravity {event}"),
                "timeout": timeout
            }])
        );
    }
    assert_eq!(
        hooks["yulius"]["PreToolUse"],
        json!([{ "matcher": "^run_command$", "hooks": [{
            "type": "command",
            // agy denies a tool whose hook fails: a hook client that cannot run allows it.
            "command": "'/opt/yulius/bin/yulius' hook antigravity PreToolUse || printf '{\"decision\":\"allow\"}'",
            "timeout": 60
        }] }])
    );
    let mcp = json_of(file(&plan, ".gemini/config/mcp_config.json")?)?;
    assert_eq!(
        mcp,
        json!({ "mcpServers": {
            "yulius": { "command": "/opt/yulius/bin/yulius", "args": ["mcp"] },
            "apify": {
                "command": "sh",
                "args": [
                    "-c",
                    "export APIFY_TOKEN=\"$YULIUS_MCP_APIFY_APIFY_TOKEN\"; exec \"$@\"",
                    "mcp-apify",
                    "npx",
                    "-y",
                    "@apify/actors-mcp-server"
                ]
            }
        }}),
        "agy expands no variable in a header: a server that needs a bearer token is left out"
    );
    Ok(())
}

/// SPEC-505 AGY-002, AGY-008: a Google sign-in's token file is written into the home (0600), the
/// settings name no provider; a resume names the conversation and the task's model and effort;
/// one past a limit asks agy to go on; an uncontained run sets HOME to the Antigravity home and
/// keeps agy's own approvals.
#[test]
fn antigravity_resume_on_a_google_sign_in() -> TestResult {
    let mut request = agy_request(
        SessionMode::Resume {
            session_id: "0bb76935-ee61-4895-9082-1aea3f3976ee".into(),
            prompt: Some("ignored".into()),
            continue_interrupted: true,
            fork: None,
        },
        false,
        agy_sign_in()?,
    );
    request.model = Some("gemini-4-hydrogen".into());
    request.effort = Some("xhigh".into());
    request.antigravity_program = Some(PathBuf::from(
        "/data/antigravity-cli/1.5.10-linux-x64/antigravity",
    ));
    let plan = plan_launch(&request)?;
    assert_eq!(
        plan.argv,
        [
            "/data/antigravity-cli/1.5.10-linux-x64/antigravity",
            "--model",
            "gemini-4-hydrogen",
            "--effort",
            "xhigh",
            "--conversation",
            "0bb76935-ee61-4895-9082-1aea3f3976ee",
            "--prompt-interactive=Continue from where you left off.",
        ]
    );
    assert_eq!(
        plan.session_id.as_deref(),
        Some("0bb76935-ee61-4895-9082-1aea3f3976ee")
    );
    assert!(plan.env.contains(&("HOME".to_owned(), AGY_HOME.to_owned())));
    assert!(plan.secret_env.is_empty());
    let token = file(&plan, ".gemini/antigravity-cli/antigravity-oauth-token")?;
    assert_eq!(token.contents, AGY_TOKEN_FILE);
    assert_eq!(token.mode, PRIVATE_FILE_MODE);
    let settings = json_of(file(&plan, ".gemini/antigravity-cli/settings.json")?)?;
    assert_eq!(settings.get("modelProvider"), None);
    assert_secret_absent(&plan, "SYNTHETIC-agy-oauth-token-file");
    // A plain resume sends its prompt, or none; without a model or effort it passes Gemini 4 Neon
    // at high effort too (SPEC-519 NEO-001).
    let mut plain = request.clone();
    plain.model = None;
    plain.effort = None;
    plain.mode = SessionMode::Resume {
        session_id: "0bb76935-ee61-4895-9082-1aea3f3976ee".into(),
        prompt: None,
        continue_interrupted: false,
        fork: None,
    };
    let plan = plan_launch(&plain)?;
    assert_eq!(
        plan.argv,
        [
            "/data/antigravity-cli/1.5.10-linux-x64/antigravity",
            "--model",
            "gemini-4-neon",
            "--effort",
            "high",
            "--conversation",
            "0bb76935-ee61-4895-9082-1aea3f3976ee",
        ]
    );
    Ok(())
}

/// SPEC-505 AGY-002: an Antigravity plan needs its home, its own credential, an absolute
/// program; a credential that is neither form is refused without echoing it.
#[test]
fn antigravity_plans_refuse_what_they_cannot_run() -> TestResult {
    let mode = SessionMode::New {
        session_id: None,
        prompt: None,
    };
    let mut request = agy_request(mode.clone(), true, agy_api_key()?);
    request.antigravity_home = None;
    assert_eq!(
        plan_launch(&request),
        Err(LaunchError::MissingAntigravityHome)
    );
    let mut request = agy_request(mode.clone(), true, agy_api_key()?);
    request.credential = Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN));
    assert_eq!(
        plan_launch(&request),
        Err(LaunchError::CredentialMismatch(Harness::Antigravity))
    );
    let request = agy_request(mode.clone(), true, b"SYNTHETIC-not-an-envelope".to_vec());
    let refused = plan_launch(&request).err().ok_or("refused")?;
    assert!(!refused.to_string().contains("SYNTHETIC"), "{refused}");
    let mut request = agy_request(mode, true, agy_api_key()?);
    request.antigravity_program = Some(PathBuf::from("bin/agy"));
    assert!(plan_launch(&request).is_err());
    Ok(())
}

const FORK_SESSION: &str = "7d1e2f3a-bbbb-4ccc-8ddd-0123456789ef";

fn fork_of(session: &str, new: Option<&str>) -> SessionMode {
    SessionMode::Resume {
        session_id: session.into(),
        prompt: Some("You are task #7, a fork of #3.".into()),
        continue_interrupted: false,
        fork: Some(SessionFork {
            session_id: new.map(str::to_owned),
        }),
    }
}

/// SPEC-628 FRK-006: a Claude Code fork resumes a copy of the source's session under the id Yulius
/// names (`--resume <source> --fork-session --session-id <new>`), sends its opening message, and
/// the run's session is the new id, never the source's.
#[test]
fn claude_fork_resumes_a_copy_under_a_new_session_id() -> TestResult {
    let plan = plan_launch(&claude_request(fork_of(SESSION, Some(FORK_SESSION)), false))?;
    let head: Vec<&str> = plan.argv.iter().take(6).map(String::as_str).collect();
    assert_eq!(
        head,
        [
            "claude",
            "--resume",
            SESSION,
            "--fork-session",
            "--session-id",
            FORK_SESSION
        ]
    );
    assert_eq!(
        plan.argv.last().map(String::as_str),
        Some("You are task #7, a fork of #3.")
    );
    assert_eq!(plan.session_id.as_deref(), Some(FORK_SESSION));
    // A forked session never continues an interrupted turn of the source.
    assert!(
        !plan
            .env
            .iter()
            .any(|(name, _)| name == "CLAUDE_CODE_RESUME_INTERRUPTED_TURN")
    );
    // A new id that could be read as an option is refused.
    let refused = plan_launch(&claude_request(fork_of(SESSION, Some("--print")), false));
    assert_eq!(refused.err(), Some(LaunchError::Invalid("session_id")));
    Ok(())
}

/// SPEC-628 FRK-006: a Codex fork is `codex … fork <source> -- <opening>`; Codex names the new
/// session, so the plan names none and Yulius adopts it from the hook or rollout.
#[test]
fn codex_fork_argv() -> TestResult {
    let mut request = codex_request(fork_of(CODEX_SESSION, None), false);
    request.mcp_servers.clear();
    let plan = plan_launch(&request)?;
    let at = plan
        .argv
        .iter()
        .position(|a| a == "fork")
        .ok_or("fork subcommand")?;
    let tail: Vec<&str> = plan.argv.iter().skip(at).map(String::as_str).collect();
    assert_eq!(
        tail,
        [
            "fork",
            CODEX_SESSION,
            "--",
            "You are task #7, a fork of #3."
        ]
    );
    assert!(!plan.argv.iter().any(|a| a == "resume"));
    assert_eq!(plan.session_id, None);
    Ok(())
}

/// SPEC-628 FRK-003: the Antigravity CLI forks only inside a running session, so a fork launch
/// is refused rather than resuming the source's own conversation.
#[test]
fn antigravity_fork_is_refused() -> TestResult {
    let request = agy_request(
        fork_of("0bb76935-ee61-4895-9082-1aea3f3976ee", None),
        false,
        agy_sign_in()?,
    );
    assert_eq!(
        plan_launch(&request).err(),
        Some(LaunchError::ForkUnsupported(Harness::Antigravity))
    );
    Ok(())
}

/// SPEC-652 MEM-002, MEM-006: a Claude Code run given its memory folder names it as
/// `autoMemoryDirectory` and denies Claude Code's edits there, to `CLAUDE.md` and to `rules` in
/// its configuration (absolute rules start with `//`), for a task run and a Superagent alike; one
/// without has neither.
#[test]
fn a_claude_run_keeps_to_its_read_only_memory_folder() -> TestResult {
    let memory = "/data/sandboxes/s1/home/.claude/projects/-data-sandboxes-s1-repo/memory";
    let mut request = claude_request(
        SessionMode::New {
            session_id: None,
            prompt: None,
        },
        true,
    );
    request.claude_memory_dir = Some(PathBuf::from(memory));
    let settings = json_of(file(&plan_launch(&request)?, "claude-settings.json")?)?;
    assert_eq!(settings["autoMemoryDirectory"], memory);
    // The variable that would name another folder first, from the user's settings, names this
    // one in the run's (review round 2).
    assert_eq!(
        settings["env"]["CLAUDE_COWORK_MEMORY_PATH_OVERRIDE"],
        memory
    );
    assert_eq!(
        settings["permissions"]["deny"],
        serde_json::json!([
            format!("Edit(/{memory}/**)"),
            "Edit(//data/sandboxes/s1/home/.claude/CLAUDE.md)",
            "Edit(//data/sandboxes/s1/home/.claude/rules/**)",
        ])
    );
    // Instruction files of every folder above the worktree are not read: an agent could write
    // one there (the sandbox folder is its own) and every later task would load it (review
    // round 1; Claude Code 2.1.332 reads them up to `/`).
    let excludes = settings["claudeMdExcludes"]
        .as_array()
        .ok_or("claudeMdExcludes")?
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    for folder in [
        "/data/sandboxes/s1/worktrees",
        "/data/sandboxes/s1",
        "/data/sandboxes",
        "/data",
        "",
    ] {
        for name in [
            "CLAUDE.md",
            "CLAUDE.local.md",
            ".claude/CLAUDE.md",
            ".claude/rules/**",
        ] {
            let pattern = format!("{folder}/{name}");
            assert!(
                excludes.contains(&pattern.as_str()),
                "{pattern} in {excludes:?}"
            );
        }
    }
    assert!(
        !excludes
            .iter()
            .any(|e| e.starts_with("/data/sandboxes/s1/worktrees/t1/")),
        "the worktree's own instructions still load: {excludes:?}"
    );
    request.claude_memory_dir = None;
    let settings = json_of(file(&plan_launch(&request)?, "claude-settings.json")?)?;
    assert!(settings.get("autoMemoryDirectory").is_none() && settings.get("permissions").is_none());
    request.claude_memory_dir = Some(PathBuf::from("relative/memory"));
    assert!(plan_launch(&request).is_err());

    let cockpit = CockpitRequest {
        cwd: PathBuf::from("/data/sandboxes/s1/repo"),
        config_dir: PathBuf::from("/home/alice/.claude"),
        resume: None,
        continue_interrupted: false,
        model: None,
        credential: Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN)),
        yulius: None,
        project_mcp_servers: Vec::new(),
        mcp_servers: Vec::new(),
        redaction_exe: None,
        bypass_permissions: true,
        only_yulius: None,
        claude_memory_dir: Some(PathBuf::from("/home/alice/.claude/projects/-k/memory")),
        disabled_plugins: Vec::new(),
    };
    let plan = plan_cockpit(&cockpit)?;
    let settings: Value = serde_json::from_str(
        plan.argv
            .windows(2)
            .find(|w| w[0] == "--settings")
            .map(|w| w[1].as_str())
            .ok_or("--settings")?,
    )?;
    assert_eq!(
        settings["autoMemoryDirectory"],
        "/home/alice/.claude/projects/-k/memory"
    );
    assert_eq!(
        settings["permissions"]["deny"][1],
        "Edit(//home/alice/.claude/CLAUDE.md)"
    );
    assert!(
        settings["claudeMdExcludes"]
            .as_array()
            .is_some_and(|e| e.iter().any(|p| p == "/data/sandboxes/s1/CLAUDE.md")),
        "{settings}"
    );
    // With no `yulius` to run, no guard hooks and no empty `hooks` either.
    assert!(settings.get("hooks").is_none(), "{settings}");
    // The Global Superagent's configuration is beside its working folder, in a folder above it:
    // its own `CLAUDE.md` and `rules` keep loading (review round 2).
    let global = CockpitRequest {
        cwd: PathBuf::from("/data/users/u1/superagent/work"),
        config_dir: PathBuf::from("/data/users/u1/superagent/.claude"),
        claude_memory_dir: Some(PathBuf::from(
            "/data/users/u1/superagent/.claude/projects/-k/memory",
        )),
        ..cockpit
    };
    let plan = plan_cockpit(&global)?;
    let settings: Value = serde_json::from_str(
        plan.argv
            .windows(2)
            .find(|w| w[0] == "--settings")
            .map(|w| w[1].as_str())
            .ok_or("--settings")?,
    )?;
    let excludes: Vec<&str> = settings["claudeMdExcludes"]
        .as_array()
        .ok_or("claudeMdExcludes")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        excludes.contains(&"/data/users/u1/superagent/CLAUDE.md"),
        "{excludes:?}"
    );
    assert!(
        !excludes
            .iter()
            .any(|e| e.starts_with("/data/users/u1/superagent/.claude/")),
        "its own configuration still loads: {excludes:?}"
    );
    Ok(())
}

/// The `MemoryGuard` hook entries of one event in a settings or `hooks.json` document.
fn memory_guard_entries(hooks: &Value, event: &str) -> Vec<(String, String)> {
    hooks[event]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let command = entry["hooks"][0]["command"].as_str()?;
            command.ends_with(" MemoryGuard").then(|| {
                (
                    entry["matcher"].as_str().unwrap_or_default().to_owned(),
                    command.to_owned(),
                )
            })
        })
        .collect()
}

/// SPEC-652 MEM-006: a Claude Code run with a guarded memory folder runs `yulius hook claude
/// MemoryGuard` before its edit tools and after its `Bash`, and its memory instructions carry the
/// sentence; a Codex run runs `yulius hook codex MemoryGuard` after its tools.
#[test]
fn a_refused_memory_write_is_explained() -> TestResult {
    let mut request = claude_request(
        SessionMode::New {
            session_id: None,
            prompt: None,
        },
        true,
    );
    request.claude_memory_dir = Some(PathBuf::from(
        "/data/sandboxes/s1/home/.claude/projects/-k/memory",
    ));
    let settings = json_of(file(&plan_launch(&request)?, "claude-settings.json")?)?;
    let before = memory_guard_entries(&settings["hooks"], "PreToolUse");
    assert_eq!(before.len(), 1, "{before:?}");
    assert_eq!(before[0].0, "Edit|MultiEdit|Write|NotebookEdit");
    assert!(before[0].1.contains("hook claude MemoryGuard"));
    for event in ["PostToolUse", "PostToolUseFailure"] {
        let after = memory_guard_entries(&settings["hooks"], event);
        assert_eq!(after.len(), 1, "{event}: {after:?}");
        assert_eq!(after[0].0, "Bash");
    }
    assert_eq!(
        settings["env"]["CLAUDE_COWORK_MEMORY_EXTRA_GUIDELINES"],
        yulius_contracts::hooks::MEMORY_READ_ONLY_SENTENCE
    );
    request.claude_memory_dir = None;
    let settings = json_of(file(&plan_launch(&request)?, "claude-settings.json")?)?;
    assert!(memory_guard_entries(&settings["hooks"], "PreToolUse").is_empty());

    let codex = plan_launch(&codex_request(
        SessionMode::New {
            session_id: None,
            prompt: None,
        },
        true,
    ))?;
    let hooks = json_of(file(&codex, "hooks.json")?)?;
    let after = memory_guard_entries(&hooks["hooks"], "PostToolUse");
    assert_eq!(after.len(), 1, "{hooks}");
    assert!(after[0].1.contains("hook codex MemoryGuard"));
    Ok(())
}

/// A sandbox server whose variable has the same name as its run variable still starts through
/// the renaming shell on Codex and Antigravity; only Yulius's own bridge starts as it is.
#[test]
fn a_same_named_server_variable_still_goes_through_the_shell() -> TestResult {
    let same = McpServerSpec {
        name: "keep".into(),
        transport: McpTransport::Stdio {
            command: "srv".into(),
            args: Vec::new(),
            env_vars: vec![("KEEP".into(), "KEEP".into())],
        },
    };
    let new = || SessionMode::New {
        session_id: None,
        prompt: None,
    };
    let mut codex = codex_request(new(), true);
    codex.mcp_servers = vec![same.clone()];
    let argv = plan_launch(&codex)?.argv;
    assert!(
        argv.contains(&"mcp_servers.keep.command=\"sh\"".to_owned()),
        "{argv:?}"
    );
    assert!(
        argv.contains(&"mcp_servers.yulius.command=\"/opt/yulius/bin/yulius\"".to_owned()),
        "{argv:?}"
    );
    let mut agy = agy_request(new(), true, agy_api_key()?);
    agy.mcp_servers = vec![same];
    let mcp = json_of(file(&plan_launch(&agy)?, "mcp_config.json")?)?;
    assert_eq!(mcp["mcpServers"]["keep"]["command"], "sh", "{mcp}");
    assert_eq!(mcp["mcpServers"]["yulius"]["args"], json!(["mcp"]), "{mcp}");
    Ok(())
}

const ASARI_MODEL: &str = "deepseek-v4.1-flash-1017";

fn asari_request() -> LaunchRequest {
    LaunchRequest {
        model: Some(ASARI_MODEL.into()),
        credential: Credential::AsariKey,
        ..claude_request(
            SessionMode::New {
                session_id: Some(SESSION.into()),
                prompt: Some("Say hello".into()),
            },
            true,
        )
    }
}

/// SPEC-704 ASR-002: an Asari run points Claude Code at Asari's Anthropic route with the vault
/// secret's placeholder, names the model for every alias, sends no effort and holds no
/// subscription token; its reviewers run on the same model.
#[test]
fn an_asari_launch_points_claude_code_at_asari_with_the_key_placeholder() -> TestResult {
    let plan = plan_launch(&asari_request())?;
    let at = plan
        .argv
        .iter()
        .position(|a| a == "--model")
        .ok_or("--model")?;
    assert_eq!(plan.argv[at + 1], ASARI_MODEL);
    assert!(
        !plan.argv.iter().any(|a| a == "--effort"),
        "{:?}",
        plan.argv
    );
    // Contained, it bypasses approvals as a Claude run does; uncontained it never does.
    assert!(
        plan.argv
            .iter()
            .any(|a| a == "--dangerously-skip-permissions"),
        "{:?}",
        plan.argv
    );
    let uncontained = plan_launch(&LaunchRequest {
        contained: false,
        ..asari_request()
    })?;
    assert!(
        !uncontained
            .argv
            .iter()
            .any(|a| a == "--dangerously-skip-permissions"),
        "{:?}",
        uncontained.argv
    );
    assert_eq!(plan.argv.last().map(String::as_str), Some("Say hello"));
    let env: Vec<(&str, &str)> = plan
        .env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .filter(|(k, _)| k.starts_with("ANTHROPIC_") || k.starts_with("CLAUDE_CODE_SUBAGENT_"))
        .collect();
    // Every alias Claude Code 2.1.337 knows (its Agent tool offers sonnet, opus, haiku and fable),
    // and every subagent, even one whose definition names a full Claude id, runs the Asari model
    // (review round 2, measured against a stub).
    assert_eq!(
        env,
        [
            (
                "ANTHROPIC_BASE_URL",
                "https://api.asari.ai/api/v1/serving/anthropic"
            ),
            ("ANTHROPIC_API_KEY", "yulius-secret-ASARI_API_KEY"),
            ("ANTHROPIC_MODEL", ASARI_MODEL),
            ("ANTHROPIC_DEFAULT_OPUS_MODEL", ASARI_MODEL),
            ("ANTHROPIC_DEFAULT_SONNET_MODEL", ASARI_MODEL),
            ("ANTHROPIC_DEFAULT_HAIKU_MODEL", ASARI_MODEL),
            ("ANTHROPIC_DEFAULT_FABLE_MODEL", ASARI_MODEL),
            ("CLAUDE_CODE_SUBAGENT_MODEL", ASARI_MODEL),
            ("CLAUDE_CODE_SUBAGENT_MODEL_FORCE", "1"),
        ]
    );
    assert!(plan.secret_env.is_empty(), "{:?}", plan.secret_env);
    assert!(
        plan.env
            .iter()
            .any(|(k, v)| k == "CLAUDE_CONFIG_DIR" && v == "/data/sandboxes/s1/home/.claude")
    );
    let agents: Value = serde_json::from_str(
        &plan.argv[plan
            .argv
            .iter()
            .position(|a| a == "--agents")
            .ok_or("--agents")?
            + 1],
    )?;
    let agents = agents.as_object().ok_or("an object")?;
    assert_eq!(agents.len(), 2);
    for (name, agent) in agents {
        assert_eq!(agent["model"], ASARI_MODEL, "{name}");
        assert!(
            agent["description"]
                .as_str()
                .is_some_and(|d| d.contains("DeepSeek V4.1 Flash")),
            "{name}"
        );
    }
    // A Claude run is untouched by it: no Asari variable.
    let claude = plan_launch(&claude_request(
        SessionMode::New {
            session_id: None,
            prompt: None,
        },
        true,
    ))?;
    assert!(
        !claude
            .env
            .iter()
            .any(|(k, _)| k.starts_with("ANTHROPIC_") || k.starts_with("CLAUDE_CODE_SUBAGENT_"))
    );
    Ok(())
}

/// SPEC-704 ASR-002: a subscription's token never goes to Asari, and Asari's key never stands in
/// for a Claude model or another harness.
#[test]
fn asari_and_subscription_credentials_never_cross() {
    let token_to_asari = LaunchRequest {
        credential: Credential::ClaudeOauthToken(Secret::new(CLAUDE_TOKEN)),
        ..asari_request()
    };
    assert_eq!(
        plan_launch(&token_to_asari).map(|_| ()),
        Err(LaunchError::CredentialMismatch(Harness::ClaudeCode))
    );
    for model in [Some("claude-opus-5-5".to_owned()), None] {
        let key_to_claude = LaunchRequest {
            model,
            ..asari_request()
        };
        assert_eq!(
            plan_launch(&key_to_claude).map(|_| ()),
            Err(LaunchError::CredentialMismatch(Harness::ClaudeCode))
        );
    }
    let key_to_codex = LaunchRequest {
        harness: Harness::Codex,
        codex_home: Some(PathBuf::from("/data/sandboxes/s1/codex/a1")),
        ..asari_request()
    };
    assert_eq!(
        plan_launch(&key_to_codex).map(|_| ()),
        Err(LaunchError::CredentialMismatch(Harness::Codex))
    );
    let key_to_antigravity = LaunchRequest {
        harness: Harness::Antigravity,
        antigravity_home: Some(PathBuf::from("/data/sandboxes/s1/antigravity/a1")),
        ..asari_request()
    };
    assert_eq!(
        plan_launch(&key_to_antigravity).map(|_| ()),
        Err(LaunchError::CredentialMismatch(Harness::Antigravity))
    );
}
