//! Route tables.

mod accounts;
mod address;
mod admin;
mod analytics;
mod automations;
mod backlog;
mod browser;
mod cd;
mod ci;
mod commands;
mod delivery;
mod digest;
mod events;
mod files;
mod git;
mod github_webhook;
mod guests;
mod handoffs;
mod imports;
mod internal;
mod leftovers;
mod limits;
mod mcp;
mod mcp_servers;
mod migration;
mod notes;
mod notices;
mod previews;
mod projects;
mod sandboxes;
mod secrets;
mod sessions;
mod setup_auth;
mod shells;
mod skills;
mod stages;
mod status;
mod tasks;
mod telegram;
mod terminal;
mod updates;
mod uploads;
mod variables;
mod watches;
mod workflows;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{get, patch, post, put};

use crate::AppState;

/// Public API routes.
pub fn public() -> Router<AppState> {
    Router::new()
        .merge(secrets::public())
        .merge(variables::public())
        .merge(guests::public())
        .route("/api/github/webhook", post(github_webhook::receive))
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/setup/status", get(setup_auth::setup_status))
        .route("/api/setup", post(setup_auth::setup))
        .route("/api/auth/password", post(setup_auth::password_login))
        .route("/api/auth/recovery", get(setup_auth::recovery_status))
        .route("/api/auth/recover", post(setup_auth::recover))
        .route(
            "/api/admin/recovery-code",
            post(setup_auth::regenerate_recovery),
        )
        .route("/api/auth/github/start", get(setup_auth::github_start))
        .route(
            "/api/auth/github/callback",
            get(setup_auth::github_callback),
        )
        .route("/api/auth/logout", post(setup_auth::logout))
        .route("/api/me", get(setup_auth::me))
        .route("/api/me/control", put(setup_auth::me_control))
        // The remote MCP for a person's own agent (SPEC-247); no server-sent stream. It reads
        // its body itself, after the token: a `project_change` carries up to 50 files of 256 KiB.
        .route(
            "/mcp",
            post(mcp::remote_post).get(mcp::get).delete(mcp::get),
        )
        // Personal API tokens for local agents and scripts (SPEC-247).
        .route(
            "/api/me/tokens",
            get(setup_auth::tokens).post(setup_auth::create_token),
        )
        .route(
            "/api/me/tokens/{id}",
            axum::routing::delete(setup_auth::revoke_token),
        )
        .route("/api/device/start", post(setup_auth::device_start))
        .route("/api/device/poll", post(setup_auth::device_poll))
        .route("/api/device/approve", post(setup_auth::device_approve))
        .route(
            "/api/admin/users",
            get(admin::list_users).post(admin::admit_user),
        )
        .route("/api/admin/users/{id}", patch(admin::update_user))
        .route("/api/admin/github", get(admin::github))
        .route("/api/admin/github/manifest", post(admin::github_manifest))
        .route(
            "/api/admin/github/manifest/callback",
            get(admin::github_manifest_callback),
        )
        .route("/api/sandboxes", get(sandboxes::list))
        .route("/api/sandboxes/{sid}", get(sandboxes::get_one))
        .route(
            "/api/sandboxes/{sid}/onboarding/plan",
            get(projects::onboarding_plan),
        )
        .route(
            "/api/sandboxes/{sid}/tasks",
            get(tasks::list).post(tasks::create),
        )
        .route("/api/tasks/{tid}/stop", post(tasks::stop))
        .route("/api/tasks/{tid}/pause", post(tasks::pause))
        .route("/api/tasks/{tid}/resume", post(tasks::unpause))
        .route("/api/tasks/{tid}/start-now", post(tasks::start_now))
        .route("/api/tasks/{tid}/schedule", put(tasks::schedule))
        .route("/api/tasks/{tid}/start", put(tasks::change_start))
        .route(
            "/api/tasks/{tid}/queued-messages",
            post(tasks::queue_message),
        )
        .route(
            "/api/tasks/{tid}/held-prompts/{hid}",
            post(tasks::held_prompt),
        )
        .route(
            "/api/sandboxes/{sid}/intake/check",
            post(tasks::intake_check),
        )
        .route(
            "/api/sandboxes/{sid}/intake/proposal",
            post(tasks::intake_proposal),
        )
        .route("/api/tasks/{tid}/continue", post(tasks::resume))
        .route("/api/tasks/{tid}/fork", post(tasks::fork))
        .route("/api/tasks/{tid}/switch", post(tasks::switch))
        .route("/api/archived-tasks", get(tasks::archived))
        .route("/api/tasks/{tid}", get(tasks::detail).delete(tasks::delete))
        .route("/api/tasks/{tid}/prompt", get(tasks::prompt))
        .route(
            "/api/tasks/{tid}/transcript",
            get(sessions::task_transcript),
        )
        .route(
            "/api/tasks/{tid}/prompt/attachments/{n}",
            get(tasks::prompt_attachment),
        )
        .route("/api/tasks/{tid}/archive", post(tasks::archive))
        .route("/api/tasks/{tid}/restore", post(tasks::restore))
        .route("/api/tasks/{tid}/feedback", post(tasks::feedback))
        .route(
            "/api/tasks/{tid}/control-request",
            post(tasks::request_control).delete(tasks::drop_control_request),
        )
        .route(
            "/api/tasks/{tid}/control-request/accept",
            post(tasks::accept_control),
        )
        .route(
            "/api/tasks/{tid}/control/take-back",
            post(tasks::take_back_control),
        )
        .route("/api/tasks/{tid}/control/take", post(tasks::take_control))
        .route(
            "/api/tasks/{tid}/needs-you/answer",
            post(tasks::answer_needs_you),
        )
        .route(
            "/api/tasks/{tid}/needs-you/withdraw",
            post(tasks::withdraw_needs_you),
        )
        .route("/api/tasks/{tid}/terminal", get(terminal::terminal))
        .route("/api/events", get(events::events))
        .route(
            "/api/sandboxes/{sid}/workflows",
            get(workflows::list).post(workflows::create),
        )
        .route(
            "/api/workflows/{id}",
            put(workflows::update).delete(workflows::delete),
        )
        .route(
            "/api/sandboxes/{sid}/automations",
            get(automations::list).post(automations::create),
        )
        .route(
            "/api/automations/{id}",
            put(automations::update).delete(automations::delete),
        )
        .route(
            "/api/sandboxes/{sid}/automation-templates",
            get(automations::templates),
        )
        .route(
            "/api/sandboxes/{sid}/automation-templates/{id}/enable",
            post(automations::enable_template),
        )
        .route("/api/automations/{id}/run", post(automations::run_now))
        .route("/api/automations/{id}/runs", get(automations::runs))
        .route("/api/sandboxes/{sid}/skills", get(skills::list))
        .route(
            "/api/sandboxes/{sid}/skills/{name}",
            get(skills::content).put(skills::set_enabled),
        )
        .route(
            "/api/sandboxes/{sid}/mcp",
            get(mcp_servers::list).post(mcp_servers::create),
        )
        .route(
            "/api/mcp/{id}",
            put(mcp_servers::update).delete(mcp_servers::delete),
        )
        .route("/api/mcp/{id}/test", post(mcp_servers::test))
        .route(
            "/api/admin/accounts",
            get(accounts::list).post(accounts::create),
        )
        .route(
            "/api/admin/accounts/{id}",
            patch(accounts::update).delete(accounts::delete),
        )
        .route(
            "/api/admin/accounts/{id}/billing",
            put(accounts::set_billing).delete(accounts::remove_billing),
        )
        .route("/api/admin/accounts/{id}/relogin", post(accounts::relogin))
        .route("/api/admin/accounts/{id}/import", post(accounts::import))
        .route(
            "/api/admin/accounts/{id}/token",
            put(accounts::replace_token),
        )
        .route(
            "/api/admin/accounts/{id}/usage",
            post(accounts::refresh_usage),
        )
        .route(
            "/api/admin/accounts/login/{lid}/terminal",
            get(accounts::login_terminal),
        )
        .route(
            "/api/admin/accounts/login/{lid}/cancel",
            post(accounts::cancel_login),
        )
        .route("/api/analytics/summary", get(analytics::summary))
        .route("/api/analytics/tasks", get(analytics::tasks))
        .route("/api/analytics/reviews", get(analytics::reviews))
        .route("/api/analytics/merge-queue", get(analytics::merge_queue))
        .route("/api/analytics/docker", get(analytics::docker))
        .route("/api/analytics/ci-load", get(analytics::ci_load))
        .route("/api/status/github-reset", get(status::github_reset))
        .route("/api/status", get(status::status))
        .route("/api/disk", get(status::disk))
        .route("/api/connections", get(status::connections))
        .route("/api/capacity", get(status::capacity))
        // Instance updates and the Jev key (SPEC-002 ADR-18).
        .route("/api/update", get(updates::view))
        .route("/api/admin/update", post(updates::start))
        .route("/api/admin/update/check", post(updates::check))
        .route("/api/admin/update/cancel", post(updates::cancel))
        .route("/api/admin/update/proceed", post(updates::proceed))
        .route("/api/admin/restart", post(updates::restart))
        // Leftovers on the server's disk (SPEC-215).
        .route("/api/admin/leftovers", get(leftovers::view))
        .route("/api/admin/leftovers/scan", post(leftovers::scan))
        .route("/api/admin/leftovers/delete", post(leftovers::delete))
        // Whether sandboxes get Docker, and the smoke test (SPEC-203).
        .route("/api/admin/sandbox-docker", get(updates::sandbox_docker))
        .route(
            "/api/admin/sandbox-docker/smoke",
            post(updates::sandbox_docker_smoke),
        )
        .route(
            "/api/admin/jev",
            get(updates::jev)
                .put(updates::set_jev)
                .delete(updates::remove_jev),
        )
        .route("/api/admin/jev/adopt", post(updates::adopt_jev))
        .route("/api/admin/jev/test", post(updates::test_jev))
        // The instance's address: whether GitHub accepts its sign-in callback, the last move
        // (SPEC-466).
        .route("/api/admin/instance/address", get(address::view))
        .route("/api/admin/instance/address/check", post(address::check))
        // A move to another host asked from Settings → Instance (SPEC-470).
        .route(
            "/api/admin/instance/migration",
            get(migration::view).post(migration::ask),
        )
        // The instance's resource limits (SPEC-459).
        .route("/api/admin/limits", get(limits::view))
        .route("/api/admin/limits/adapt", post(limits::adapt))
        .route("/api/admin/limits/keep", post(limits::keep))
        .route(
            "/api/admin/limits/{key}",
            put(limits::set).delete(limits::remove),
        )
        // The end-of-day digest (SPEC-512 DIG-001, DIG-005).
        .route(
            "/api/admin/digest",
            get(digest::setting).put(digest::set_setting),
        )
        .route("/api/me/digest", get(digest::mine))
        // A person's notices: keyed, expiring (SPEC-624).
        .route("/api/me/notices", get(notices::mine))
        .route(
            "/api/me/notices/{id}",
            axum::routing::delete(notices::dismiss),
        )
        // Tasks hand work to another sandbox (SPEC-512 HOF-001..HOF-005).
        .route(
            "/api/admin/handoffs",
            get(handoffs::setting).put(handoffs::set_setting),
        )
        .route(
            "/api/sandboxes/{sid}/handoffs",
            get(handoffs::sandbox).put(handoffs::set_sandbox),
        )
        .route(
            "/api/sandboxes/{sid}/commands",
            get(commands::list).post(commands::create),
        )
        .route(
            "/api/sandboxes/{sid}/commands/{id}",
            put(commands::update).delete(commands::delete),
        )
        .route("/api/sandboxes/{sid}/command-runs", get(commands::runs))
        .route(
            "/api/sandboxes/{sid}/command-runs/{id}",
            post(commands::answer),
        )
        // Script watches (SPEC-630 WCH-011).
        .route(
            "/api/sandboxes/{sid}/watches",
            get(watches::list).post(watches::create),
        )
        .route(
            "/api/watches/{id}",
            get(watches::get)
                .put(watches::update)
                .delete(watches::delete),
        )
        .route("/api/watches/{id}/run", post(watches::run))
        .route("/api/watches/{id}/pause", post(watches::pause))
        .route("/api/watches/{id}/resume", post(watches::resume))
        .route("/api/tasks/{tid}/handoffs", get(handoffs::task))
        .route("/api/tasks/{tid}/handoffs/{hid}", post(handoffs::answer))
        // The personal Telegram channel's bot (SPEC-498 TGC-001).
        .route(
            "/api/admin/telegram",
            get(telegram::bot)
                .put(telegram::set_bot)
                .delete(telegram::remove_bot),
        )
        // The instance Vidoc key (SPEC-195 VDK-002).
        .route(
            "/api/admin/vidoc",
            get(updates::vidoc)
                .put(updates::set_vidoc)
                .delete(updates::remove_vidoc),
        )
        .route("/api/admin/vidoc/adopt", post(updates::adopt_vidoc))
        // The instance Vidoc switch (SPEC-356 VIO-001).
        .route("/api/admin/vidoc/enabled", put(updates::set_vidoc_enabled))
        .route("/api/admin/vidoc/test", post(updates::test_vidoc))
        // The Claude Code sandboxes get (SPEC-461).
        .route("/api/admin/claude-code", get(updates::claude_code))
        .route(
            "/api/admin/claude-code/check",
            post(updates::check_claude_code),
        )
        .route(
            "/api/admin/claude-code/channel",
            put(updates::set_claude_channel),
        )
        .route("/api/github/repositories", get(projects::repositories))
        .route("/api/templates", get(projects::templates))
        .route("/api/sandboxes", post(projects::create))
        .route(
            "/api/sandboxes/{sid}",
            axum::routing::delete(projects::remove),
        )
        .route("/api/sandboxes/{sid}/purge", post(projects::purge))
        .route(
            "/api/sandboxes/{sid}/move-to-github",
            post(projects::move_to_github),
        )
        .route(
            "/api/sandboxes/{sid}/onboarding/skip",
            post(projects::skip_onboarding),
        )
        .route(
            "/api/sandboxes/{sid}/onboarding/approve",
            post(projects::approve_onboarding),
        )
        .route("/api/import", post(imports::create))
        .route("/api/import/{job}/files/{name}", imports::chunk_route())
        .route("/api/import/{job}/complete", post(imports::complete))
        .route("/api/onboard/plan", post(sessions::plan))
        .route("/api/sandboxes/{sid}/sessions", get(sessions::list))
        .route(
            "/api/sessions/{id}",
            get(sessions::detail).delete(sessions::delete),
        )
        .route("/api/sessions/{id}/transcript", get(sessions::transcript))
        .route(
            "/api/sessions/{id}/continue",
            post(sessions::continue_session),
        )
        .route("/api/sandboxes/{sid}", patch(delivery::update_sandbox))
        .route("/api/sandboxes/{sid}/vidoc", get(delivery::sandbox_vidoc))
        .route("/api/delivery/presets", get(delivery::presets))
        .route("/api/sandboxes/{sid}/git", get(git::overview))
        .route("/api/tasks/{tid}/delivery", get(delivery::task_delivery))
        .route(
            "/api/tasks/{tid}/delivery/evidence/{sha}",
            get(delivery::merge_evidence),
        )
        .route("/api/tasks/{tid}/changes", get(delivery::task_changes))
        .route("/api/tasks/{tid}/commits", get(delivery::task_commits))
        .route("/api/tasks/{tid}/delivery/pr", post(delivery::open_pr))
        .route("/api/tasks/{tid}/delivery/merge", post(delivery::merge))
        .route(
            "/api/sandboxes/{sid}/delivery/promote",
            post(delivery::promote),
        )
        .route(
            "/api/sandboxes/{sid}/delivery/environments/{env}/runs",
            post(delivery::run_environment),
        )
        .route(
            "/api/sandboxes/{sid}/delivery/environments/{env}/confirm",
            post(delivery::confirm_environment),
        )
        .route("/api/sandboxes/{sid}/delivery/runs", get(delivery::runs))
        .route("/api/sandboxes/{sid}/cd", get(cd::overview))
        .route("/api/sandboxes/{sid}/cd/{env}/deploy", post(cd::deploy))
        .route("/api/sandboxes/{sid}/cd/{env}/staging", post(cd::staging))
        .route("/api/sandboxes/{sid}/cd/{env}/rollback", post(cd::rollback))
        .route("/api/sandboxes/{sid}/cd/runs/{rid}", get(cd::run))
        .route(
            "/api/sandboxes/{sid}/cd/runs/{rid}/cancel",
            post(cd::cancel),
        )
        .route(
            "/api/sandboxes/{sid}/stages/timeline",
            get(stages::timeline),
        )
        .route("/api/sandboxes/{sid}/stages/summary", get(stages::summary))
        .route("/api/sandboxes/{sid}/stages/spans", get(stages::spans))
        .route("/api/sandboxes/{sid}/ci", get(ci::overview))
        .route("/api/sandboxes/{sid}/ci/sync", post(ci::sync))
        .route("/api/sandboxes/{sid}/ci/runs/{rid}", get(ci::run))
        .route(
            "/api/sandboxes/{sid}/ci/runs/{rid}/cancel",
            post(ci::cancel),
        )
        .route("/api/sandboxes/{sid}/ci/runs/{rid}/rerun", post(ci::rerun))
        .route("/api/sandboxes/{sid}/hygiene", get(ci::hygiene))
        .route("/api/sandboxes/{sid}/hygiene/scan", post(ci::hygiene_scan))
        .route(
            "/api/sandboxes/{sid}/hygiene/cleanup",
            post(ci::hygiene_cleanup),
        )
        .route(
            "/api/sandboxes/{sid}/delivery/runs/{run_id}",
            get(delivery::run),
        )
        .route("/api/sandboxes/{sid}/browser", get(browser::browser))
        .route(
            "/api/sandboxes/{sid}/browser/restart",
            post(browser::restart),
        )
        .route("/api/sandboxes/{sid}/previews", get(previews::info))
        .route("/api/previews/authorize", get(previews::authorize))
        .route(
            "/api/sandboxes/{sid}/shells",
            get(shells::list).post(shells::create),
        )
        .route(
            "/api/sandboxes/{sid}/shells/{id}",
            patch(shells::rename).delete(shells::remove),
        )
        // The user's Cockpit (SPEC-021): opened or started, never deleted.
        .route("/api/sandboxes/{sid}/cockpit", post(shells::cockpit))
        .route("/api/superagent", post(shells::global_superagent))
        // Superagent chats (SPEC-708).
        .route(
            "/api/superagent/chats",
            get(shells::chats).post(shells::chat_create),
        )
        .route("/api/superagent/chats/{id}", patch(shells::chat_update))
        .route("/api/superagent/chats/{id}/open", post(shells::chat_open))
        // Its link to Yulius, and its restart in place (SPEC-355).
        .route(
            "/api/sandboxes/{sid}/cockpit/link",
            get(shells::cockpit_link),
        )
        .route(
            "/api/sandboxes/{sid}/cockpit/restart",
            post(shells::cockpit_restart),
        )
        // What the user's Superagent asks them to approve (SPEC-335).
        .route(
            "/api/sandboxes/{sid}/superagent/requests",
            get(shells::superagent_requests),
        )
        .route(
            "/api/sandboxes/{sid}/superagent/requests/{id}",
            post(shells::superagent_request_answer),
        )
        .route(
            "/api/sandboxes/{sid}/files",
            get(files::list).post(files::create).delete(files::delete),
        )
        .route(
            "/api/sandboxes/{sid}/files/content",
            // JSON-escaped file content up to yulius_app::files::MAX_FILE_BYTES.
            get(files::read)
                .put(files::write)
                .layer(DefaultBodyLimit::max(6 << 20)),
        )
        .route("/api/shells/{id}/terminal", get(shells::terminal))
        // Auto-saved notes (SPEC-041): 256 KiB of text, JSON-escaped.
        .route(
            "/api/notes",
            get(notes::team)
                .put(notes::save_team)
                .layer(DefaultBodyLimit::max(2 << 20)),
        )
        .route(
            "/api/sandboxes/{sid}/notes",
            get(notes::sandbox)
                .put(notes::save_sandbox)
                .layer(DefaultBodyLimit::max(2 << 20)),
        )
        // A sandbox's Backlog (SPEC-703): items of at most 2,000 characters.
        .route(
            "/api/sandboxes/{sid}/backlog",
            get(backlog::list).post(backlog::add),
        )
        .route(
            "/api/sandboxes/{sid}/backlog/{id}",
            axum::routing::delete(backlog::remove),
        )
        // Who has a shared notepad open (SPEC-112): a selection, relayed and stored nowhere.
        .route("/api/notes/presence", put(notes::team_presence))
        .route(
            "/api/sandboxes/{sid}/notes/presence",
            put(notes::sandbox_presence),
        )
        // The caller's own Telegram chat (SPEC-498 TGC-010..TGC-020).
        .route(
            "/api/me/telegram",
            get(telegram::me).delete(telegram::unlink),
        )
        .route("/api/me/telegram/link", post(telegram::link))
        .route("/api/me/telegram/choices", put(telegram::choices))
        // The chat's intake (SPEC-512 TGI-001).
        .route("/api/me/telegram/intake", put(telegram::intake))
        // The caller's own notepad, the same in every sandbox (SPEC-103).
        .route(
            "/api/me/notes",
            get(notes::me)
                .put(notes::save_me)
                .layer(DefaultBodyLimit::max(2 << 20)),
        )
        // Who has a file open in the editor (SPEC-127): a selection, relayed and stored nowhere.
        .route("/api/sandboxes/{sid}/files/presence", put(files::presence))
        // The Editor's shared text (SPEC-411): a 2 MiB text, escaped in JSON, fits the body.
        .route(
            "/api/sandboxes/{sid}/files/live",
            get(files::live_catch_up)
                .post(files::live_join)
                .layer(DefaultBodyLimit::max(12 << 20)),
        )
        .route(
            "/api/sandboxes/{sid}/files/live/edit",
            post(files::live_edit).layer(DefaultBodyLimit::max(12 << 20)),
        )
        .route(
            "/api/sandboxes/{sid}/files/live/save",
            post(files::live_save),
        )
        .route(
            "/api/sandboxes/{sid}/files/live/disk",
            post(files::live_disk),
        )
        .route("/api/sandboxes/{sid}/files/roots", get(files::roots))
        // Dropped files (EDT-006, UI-048): raw streamed bodies, bounded by the upload limit.
        .route("/api/sandboxes/{sid}/files/upload", put(uploads::file))
        // A folder packed by the browser becomes a playground (SPEC-099).
        .route("/api/playgrounds", post(uploads::playground))
        .route(
            "/api/tasks/{tid}/attachments",
            post(uploads::task_attachment),
        )
        .route(
            "/api/sandboxes/{sid}/attachments",
            post(uploads::draft_attachment),
        )
        .route(
            "/api/sandboxes/{sid}/shells/{id}/attachments",
            post(uploads::shell_attachment),
        )
        .route(
            "/api/superagent/attachments",
            post(uploads::global_superagent_attachment),
        )
}

/// Internal (loopback) routes.
pub fn internal() -> Router<AppState> {
    Router::new()
        .merge(secrets::internal())
        .route("/internal/healthz", get(|| async { "ok" }))
        .route("/internal/version", get(updates::version))
        .route("/internal/leftovers", get(leftovers::cli_view))
        .route("/internal/leftovers/scan", post(leftovers::cli_scan))
        .route("/internal/leftovers/delete", post(leftovers::cli_delete))
        .route("/internal/github-callback", get(address::cli_callback))
        .route("/internal/preview-tls", get(previews::tls_ask))
        .route("/browser/welcome", get(internal::browser_welcome))
        .route(
            "/browser/welcome/ports",
            get(internal::browser_welcome_ports),
        )
        .route("/mcp", post(mcp::post).get(mcp::get))
        .route("/hooks/{harness}/{event}", post(internal::hook))
        .route("/internal/git-credential", post(internal::git_credential))
        .route("/internal/agent/wait", post(internal::agent_wait))
}
