//! Agents deliver their own work (SPEC-001 DLV-008, GIT-002; SPEC-002 ADR-19): `delivery_merge`,
//! `delivery_deploy` (integration environments only: production is a person's, ADR-0110), and
//! `issue_create` for what lies outside the change (pre-existing bugs, flaky tests it did not
//! cause, nits left after review; ADR-0141), refused unless the issue meets the Definition of Ready (one `type:` and one `priority:`
//! label, at least one `area:` label, and acceptance criteria as a checklist).
//!
//! An agent acts with the authority of the person who created its task, through the same
//! delivery paths and machine checks a person's action takes (the delivery profile, the PR's
//! checks on the exact head, a valid spec, a finished part of the plan (the steps still ahead wait
//! for a later pull request, SPEC-484), an up-to-date head, environments in order). On top of
//! them an agent's merge needs an independent review of the exact head it merges
//! (`reviewed_head`, the head commit the fresh-session reviewer approved) and checks that
//! passed, never merely "none" when the profile requires checks. An environment that a person
//! must verify (`verify = "manual"`, or no command) is never confirmed by an agent. Every agent
//! action is also audited as `task:<number>`.
//!
//! On GitHub an agent acts with its task owner's own token, so merges, promotions, issues and
//! labels are theirs; when they have no usable GitHub token (no linked account, an expired
//! sign-in), the App acts and the task's terminal says so once (F 2026-10-11).

use std::sync::Arc;

use serde_json::{Value, json};
use yulius_contracts::api::git::RunEnvironment;
use yulius_domain::steps::DeliveryAsk;

use crate::auth::AuthContext;
use crate::context::App;
use crate::coordination::AgentContext;
use crate::delivery::{AutoDelivery, MergeFailure};
use crate::error::{AppError, AppResult};
use crate::model::SandboxRecord;

/// Longest review summary kept in the audit.
const MAX_REVIEW_SUMMARY_CHARS: usize = 500;

/// Why an issue is not ready (Definition of Ready, DLV-008), or `None`.
#[must_use]
pub fn definition_of_ready_problem(labels: &[String], body: &str) -> Option<String> {
    let count = |prefix: &str| {
        labels
            .iter()
            .filter(|l| l.to_ascii_lowercase().starts_with(prefix))
            .count()
    };
    if count("type:") != 1 {
        return Some(
            "give exactly one `type:` label (bug, enhancement, docs, chore, performance)".into(),
        );
    }
    if count("priority:") != 1 {
        return Some("give exactly one `priority:` label (high, medium, low)".into());
    }
    if count("area:") == 0 {
        return Some("give at least one `area:` label".into());
    }
    let mut in_criteria = false;
    let mut items = 0;
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix('#') {
            in_criteria = heading
                .trim_start_matches('#')
                .trim()
                .eq_ignore_ascii_case("acceptance criteria");
        } else if in_criteria
            && (trimmed.starts_with("- [ ]") || trimmed.starts_with("- [x]"))
            && trimmed.len() > 5
        {
            items += 1;
        }
    }
    (items == 0)
        .then(|| "add a `## Acceptance criteria` section with at least one `- [ ]` item".to_owned())
}

fn str_arg<'a>(args: &'a Value, key: &str) -> AppResult<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| AppError::Invalid(format!("missing string argument `{key}`")))
}

/// Whether a full or abbreviated commit SHA names `head` (at least 7 hex characters).
pub(crate) fn same_commit(given: &str, head: &str) -> bool {
    let given = given.to_ascii_lowercase();
    given.len() >= 7
        && given.len() <= head.len()
        && given.bytes().all(|b| b.is_ascii_hexdigit())
        && head.to_ascii_lowercase().starts_with(&given)
}

impl App {
    /// The task owner's authority, under which an agent delivers (SPEC-070).
    async fn agent_authority(&self, ctx: &AgentContext) -> AppResult<AuthContext> {
        let user = self
            .deps
            .store
            .user(&ctx.task.owner)
            .await?
            .filter(|u| u.disabled_at.is_none())
            .ok_or_else(|| {
                AppError::Forbidden(
                    "the person who owns this task is no longer active; nobody can deliver for \
                     it until someone takes control of it in Yulius"
                        .into(),
                )
            })?;
        Ok(AuthContext {
            user,
            csrf_token: None,
            session_hash: None,
            token: None,
        })
    }

    async fn agent_audit(&self, ctx: &AgentContext, action: &str, target: &str, detail: &str) {
        if let Err(err) = self
            .deps
            .store
            .audit(self.now(), &ctx.actor(), action, Some(target), Some(detail))
            .await
        {
            tracing::warn!(error = %err, task = %ctx.task.id, "agent delivery audit failed");
        }
    }

    /// `delivery_merge`: merges this task's pull request on green (DLV-008).
    ///
    /// # Errors
    /// `Invalid` arguments; `Conflict` while the review does not cover the head or the checks
    /// have not passed; every refusal of the delivery path (`merge_task_pr`).
    pub async fn tool_delivery_merge(&self, ctx: &AgentContext, args: &Value) -> AppResult<Value> {
        crate::ports::github::for_purpose(
            crate::ports::github::GitHubPurpose::Merges,
            self.tool_delivery_merge_inner(ctx, args),
        )
        .await
    }

    async fn tool_delivery_merge_inner(
        &self,
        ctx: &AgentContext,
        args: &Value,
    ) -> AppResult<Value> {
        let mut since = String::new();
        let mut answer = self.delivery_merge_answer(ctx, args, &mut since).await?;
        // An accepted call past the reviewed head says what it counted (SPEC-493 APR-004).
        if let Some(map) = answer.as_object_mut()
            && !since.is_empty()
        {
            let said = since.trim().trim_start_matches('[').trim_end_matches(']');
            map.insert("review".to_owned(), Value::String(said.to_owned()));
        }
        Ok(answer)
    }

    /// `delivery_merge {delivered_by}` (SPEC-702 FB-002): another task's pull request, merged
    /// into the integration branch, delivered this task's result. Checked with GitHub and
    /// recorded; the task's unmet goal then asks nobody. Refused for a pull request that is not
    /// merged there, and for a task whose own pull request is still open.
    async fn record_delivered_by(&self, ctx: &AgentContext, pr: u64) -> AppResult<Value> {
        // Under the owner's authority, as every delivery of the task (SPEC-070).
        self.agent_authority(ctx).await?;
        let task = self
            .deps
            .store
            .task(&ctx.task.id)
            .await?
            .ok_or(AppError::NotFound)?;
        let sandbox = self.dlv_sandbox_of(&task).await?;
        let profile = crate::delivery::delivery_profile(&sandbox);
        let own = self.deps.store.delivery(&task.id).await?;
        if let Some(own) = own.filter(|d| d.stage == yulius_domain::delivery::DeliveryStage::PrOpen)
        {
            return Err(AppError::Conflict(format!(
                "this task's own pull request{} is still open: deliver it with reviewed_head, or close it first",
                own.pr_number.map(|n| format!(" #{n}")).unwrap_or_default()
            )));
        }
        let token = self.dlv_installation_token(&sandbox).await?;
        let pull = match self
            .deps
            .github
            .get_pull(&token, &sandbox.repo_owner, &sandbox.repo_name, pr)
            .await
        {
            Ok(pull) if pull.number == pr => pull,
            Ok(_) | Err(AppError::NotFound) => {
                return Err(AppError::Invalid(format!(
                    "pull request #{pr} was not found in {}/{}",
                    sandbox.repo_owner, sandbox.repo_name
                )));
            }
            Err(err) => return Err(err),
        };
        // The task's own pull request delivers with reviewed_head, never as another's.
        if task.branch.as_deref() == Some(pull.head.as_str()) {
            return Err(AppError::Invalid(format!(
                "pull request #{pr} is this task's own (branch `{}`): deliver it with reviewed_head",
                pull.head
            )));
        }
        if !pull.merged || pull.base != profile.integration_branch {
            return Err(AppError::Invalid(format!(
                "pull request #{pr} is {} into `{}`: only a pull request merged into `{}` delivers a task",
                if pull.merged { "merged" } else { "not merged" },
                pull.base,
                profile.integration_branch
            )));
        }
        let now = self.now();
        self.deps
            .store
            .set_delivered_by(&task.id, pr, pull.merge_commit_sha.as_deref(), now)
            .await?;
        let detail =
            json!({"number": task.number, "delivered_by": pr, "merged_sha": pull.merge_commit_sha});
        self.agent_audit(
            ctx,
            "task.delivered_by",
            task.id.as_str(),
            &detail.to_string(),
        )
        .await;
        self.publish_task(&task.id).await;
        Ok(json!({
            "delivered_by": pr,
            "merged_sha": pull.merge_commit_sha,
            "next": format!("Recorded: pull request #{pr}, merged into `{}`, delivered this task's result, so its goal asks nobody. Say so in your closing summary.", profile.integration_branch),
        }))
    }

    /// [`App::tool_delivery_merge`]'s answer; `since` gets what changed after the reviewed head
    /// when it is not this one.
    async fn delivery_merge_answer(
        &self,
        ctx: &AgentContext,
        args: &Value,
        since: &mut String,
    ) -> AppResult<Value> {
        if let Some(pr) = args.get("delivered_by").filter(|v| !v.is_null()) {
            let pr = pr.as_u64().ok_or_else(|| {
                AppError::Invalid("delivered_by is the number of a merged pull request".into())
            })?;
            return self.record_delivered_by(ctx, pr).await;
        }
        let reviewed = str_arg(args, "reviewed_head")?;
        // The agent marks its change the repair of the red after-merge gate (SPEC-676 RGS-005).
        let repair = args
            .get("repairs_gate")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mark = crate::merge_stop::repair_audit(repair, false);
        let mut summary: String = args
            .get("review_summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(MAX_REVIEW_SUMMARY_CHARS)
            .collect();
        let auth = self.agent_authority(ctx).await?;
        let task_id = ctx.task.id.to_string();
        let worktree = ctx
            .task
            .worktree_path
            .as_deref()
            .ok_or_else(|| AppError::Conflict("this task has no worktree".into()))?;
        let head = self
            .deps
            .git
            .log(std::path::Path::new(worktree), "HEAD", 1)
            .await?
            .into_iter()
            .next()
            .map(|c| c.sha)
            .ok_or_else(|| AppError::Conflict("the task branch has no commit".into()))?;
        // What changed since the reviewed head, when it is not this one: recorded with the
        // summary, in the audit entries and in the answer (SPEC-493 APR-004).
        if !same_commit(reviewed, &head) {
            // Git's own merges of the integration branch keep the review (SPEC-083 REV-001).
            let worktree_path = std::path::Path::new(worktree);
            if self
                .review_covers(&ctx.task, worktree_path, reviewed, &head)
                .await
            {
                *since = format!(
                    " [reviewed at {reviewed}; since then only clean merges of the integration \
                     branch]"
                );
            } else {
                // A small follow-up keeps the approval (SPEC-493 APR-001 to APR-004).
                match self
                    .follow_up_since_review(&ctx.task, worktree_path, reviewed, &head, None)
                    .await
                {
                    Ok(follow) => {
                        *since = format!(
                            " [reviewed at {reviewed}; since then {}]",
                            follow.describe()
                        );
                    }
                    Err(why) => {
                        return Err(AppError::Conflict(format!(
                            "the independent review covered {reviewed}, but the branch is at \
                             {head}: {why}; review the new head in a fresh session first"
                        )));
                    }
                }
            }
        }
        summary.push_str(since);
        // The call delivers the finished part of the plan: the steps still ahead stay open for a
        // later pull request, and the answer names them (SPEC-484 PLN-002, PLN-003). While the
        // merge is armed their work waits: a commit on the branch drops it.
        let steps = self.deps.store.steps(&ctx.task.id).await?;
        let armed_ahead = crate::delivery::steps_ahead_armed_note(&steps);
        // The agent hears this call's own answer: an earlier armed merge's outcome is old news.
        self.forget_merge_outcome(&ctx.task);
        // A playground has no pull request (SPEC-099): it squashes here on green, and arms while
        // Yulius CI tests the head merged into the integration branch (SPEC-163).
        if let Some(sandbox) = self
            .deps
            .store
            .sandbox(&ctx.task.sandbox_id)
            .await?
            .filter(SandboxRecord::is_playground)
        {
            let task = self
                .load_task(&auth, &task_id, yulius_domain::permission::Action::Work)
                .await?;
            let pass = self.armed_pass(&sandbox.id);
            let _pass = pass.lock().await;
            let target = format!("{}#{}", sandbox.slug, ctx.task.number);
            return match self
                .playground_merge(&auth.user, &task, Some(&head), true)
                .await?
            {
                crate::delivery::playground::PlaygroundMerge::Merged(view) => {
                    self.clear_armed(&ctx.task).await;
                    self.agent_audit(
                        ctx,
                        "delivery.agent.merge",
                        &target,
                        &format!(
                            "playground: squashed at head {head} reviewed independently{since}"
                        ),
                    )
                    .await;
                    // A playground squashes a task once, with its whole plan: nothing is ahead.
                    Ok(json!({"merged": true, "delivery": view}))
                }
                crate::delivery::playground::PlaygroundMerge::Testing(state, note) => {
                    self.arm_merge(&ctx.task, &head, reviewed, &summary, repair)
                        .await?;
                    self.agent_audit(
                        ctx,
                        "delivery.agent.merge_armed",
                        &target,
                        &format!(
                            "playground: armed at head {head} (checks {}); reviewed \
                             independently{since}",
                            state.as_str()
                        ),
                    )
                    .await;
                    Ok(json!({
                        "merged": false,
                        "armed": true,
                        "checks": state.as_str(),
                        "next": format!(
                            "{note}. Yulius squashes this exact head as soon as that run passes. \
                             Start `yulius wait` with run_in_background and end your turn: it says \
                             how the merge ended; do not call delivery_merge again for this head."
                        ),
                    }))
                }
            };
        }
        // Deliver the head first, as the end of a clean turn would: a goal task's evaluator may
        // keep every turn going, and without its pull request the merge would wait for nothing
        // (SPEC-116 DMG-001, task #101).
        let delivered = match self.try_auto_open_pr(&ctx.task.id, DeliveryAsk::Call).await {
            Ok(delivered) => delivered,
            // A refused push answers with the remedy `yulius wait` would say (never force), a pull
            // request that did not open after its push with that. Only the note this delivery
            // wrote: an older one is not this failure's (SPEC-139 PSH-003).
            Err(failed) => return Err(failed.note.map_or(failed.error, AppError::Conflict)),
        };
        match delivered {
            AutoDelivery::Blocked(reason) => {
                return Err(AppError::Conflict(format!(
                    "Yulius cannot deliver this head yet: {reason}"
                )));
            }
            AutoDelivery::Delivered(done) => self.runtime(&ctx.task.id).hub.notice(done),
            AutoDelivery::Unchanged => {}
        }
        // Merged already and nothing new since (work after the merge reopened the delivery
        // above): there is no pull request whose checks could ever arm a merge (SPEC-425 FUP-003).
        if let Some(record) = self
            .deps
            .store
            .delivery(&ctx.task.id)
            .await?
            .filter(|r| crate::delivery::past_merge(&r.stage))
        {
            self.clear_armed(&ctx.task).await;
            let pull = record.pr_number.map_or_else(
                || "this task's pull request".to_owned(),
                |n| format!("pull request #{n}"),
            );
            // Whoever merged it, what counts is whether its head passed (SPEC-441 MQ-009).
            let sandbox = self.deps.store.sandbox(&ctx.task.sandbox_id).await;
            let counts = match (record.pr_number, sandbox) {
                (Some(number), Ok(Some(sandbox))) => {
                    format!(
                        " {}",
                        self.merged_note(&ctx.task, &sandbox, number, true).await
                    )
                }
                _ => String::new(),
            };
            return Ok(json!({
                "merged": true,
                "armed": false,
                "next": format!(
                    "{pull} is already merged and this head adds nothing to it: there is nothing \
                     to deliver.{counts} Commit new work on this branch and Yulius opens a new pull \
                     request for it (at your turn's end once every step is finished, when its \
                     review starts, or when you call `delivery_merge` for a finished part)."
                ),
            }));
        }
        let before = self.task_delivery(&auth, &task_id).await?;
        let checks = before.pr.as_ref().map_or("none", |p| p.checks.as_str());
        let sandbox = self
            .deps
            .store
            .sandbox(&ctx.task.sandbox_id)
            .await?
            .ok_or(AppError::NotFound)?;
        let require_checks = crate::delivery::delivery_profile(&sandbox).require_checks;
        // A branch behind its base cannot be merged on green: arm it, and Yulius brings it up to
        // date and merges once the checks of what would be merged pass (DLV-203).
        let profile = crate::delivery::delivery_profile(&sandbox);
        // A merge the branch policy refuses is never armed (SPEC-069 BPL-004). The view has no
        // fork flag; `dlv_merge` checks again with GitHub's before it merges.
        if let Some(pull) = before.pr.as_ref() {
            // Nor one that does not go into the integration branch (SPEC-483 D3), whatever the
            // branch policy says.
            if pull.base != profile.integration_branch {
                return Err(AppError::Conflict(format!(
                    "pull request #{} goes into `{}`, not `{}`: a task's change merges into \
                     `{}` only; point the pull request back at it",
                    pull.number, pull.base, profile.integration_branch, profile.integration_branch
                )));
            }
            let facts = yulius_domain::branch_policy::PullFacts {
                title: &pull.title,
                head: &pull.head,
                base: &pull.base,
                from_fork: false,
            };
            self.dlv_check_policy(&sandbox, &profile, pull.number, &facts)
                .await?;
        }
        let behind = !self
            .deps
            .git
            .is_ancestor(
                std::path::Path::new(worktree),
                &format!("origin/{}", profile.integration_branch),
                "HEAD",
            )
            .await
            .unwrap_or(true);
        let checks = if behind && matches!(checks, "success" | "none") {
            "behind"
        } else {
            checks
        };
        match checks {
            "success" => {}
            "none" if !require_checks => {}
            "failure" => {
                return Err(AppError::Conflict(
                    "merge on green only: the checks at the head failed; read why (`ci_status`), \
                     fix it test-first and commit"
                        .into(),
                ));
            }
            other => {
                // Still running (or not known yet): Yulius merges this exact head by itself once
                // its checks pass (SPEC-011), so the agent never polls for them. Armed already:
                // it keeps its place (SPEC-441 MQ-006).
                if !self
                    .arm_merge(&ctx.task, &head, reviewed, &summary, repair)
                    .await?
                {
                    // Marked the repair on a merge armed already (SPEC-676 RGS-005).
                    if repair {
                        self.agent_audit(
                            ctx,
                            "delivery.agent.merge_armed",
                            &format!("{}#{}", sandbox.slug, ctx.task.number),
                            &format!("armed already at head {head}{mark}"),
                        )
                        .await;
                    }
                    return Ok(json!({
                        "merged": false,
                        "armed": true,
                        "checks": other,
                        "next": format!(
                            "This head is armed already and keeps its place in the merge queue: \
                             Yulius merges it as soon as it can, and `yulius wait` says where it \
                             stands. Start `yulius wait` with run_in_background and end your \
                             turn; do not call delivery_merge again for this head.{armed_ahead}"
                        ),
                    }));
                }
                self.agent_audit(
                    ctx,
                    "delivery.agent.merge_armed",
                    &format!("{}#{}", sandbox.slug, ctx.task.number),
                    &format!(
                        "armed at head {head} (checks {other}); reviewed independently{since}{mark}"
                    ),
                )
                .await;
                return Ok(json!({
                    "merged": false,
                    "armed": true,
                    "checks": other,
                    "next": format!(
                        "Yulius merges this exact head as soon as its checks pass. Start `yulius \
                         wait` with run_in_background and end your turn: it says how the merge \
                         ended (or why it could not merge); do not call delivery_merge again for \
                         this head.{armed_ahead}"
                    ),
                }));
            }
        }
        // A red after-merge gate holds every merge but its repair (SPEC-676 RGS-004): armed in
        // its place, and the queue merges it once the gate is green.
        let stop = self.merge_stop(&sandbox).await;
        if let (Some(stop), Some(pull)) = (stop.as_ref(), before.pr.as_ref())
            && !stop.lets_through(ctx.task.number, repair)
        {
            let note = stop.waiting_note(pull.number, &profile.integration_branch);
            self.arm_merge(&ctx.task, &head, reviewed, &summary, repair)
                .await?;
            self.agent_audit(
                ctx,
                "delivery.agent.merge_armed",
                &format!("{}#{}", sandbox.slug, ctx.task.number),
                &format!(
                    "armed at head {head} (checks {checks}; held by the red after-merge gate); \
                     reviewed independently{since}{mark}"
                ),
            )
            .await;
            return Ok(json!({
                "merged": false,
                "armed": true,
                "checks": checks,
                "next": format!(
                    "{note} Start `yulius wait` with run_in_background and end your turn: it \
                     says how the merge ended; do not call delivery_merge again for this head \
                     unless it is the repair.{armed_ahead}"
                ),
            }));
        }
        let merged = match self.merge_task_pr_for_task(&auth, &task_id).await {
            Ok(merged) => merged,
            Err(MergeFailure::Refused(err)) => return Err(err),
            // GitHub could not take the pull request's new title for now (SPEC-069 BPL-008):
            // armed, so Yulius merges this head on its next pass.
            Err(MergeFailure::Later(err)) => {
                self.arm_merge(&ctx.task, &head, reviewed, &summary, repair)
                    .await?;
                self.agent_audit(
                    ctx,
                    "delivery.agent.merge_armed",
                    &format!("{}#{}", sandbox.slug, ctx.task.number),
                    &format!(
                        "armed at head {head} (checks {checks}; {}); reviewed independently{since}{mark}",
                        err.public_message()
                    ),
                )
                .await;
                return Ok(json!({
                    "merged": false,
                    "armed": true,
                    "checks": checks,
                    "next": format!(
                        "{} Yulius merges this exact head by itself on its next pass. Start \
                         `yulius wait` with run_in_background and end your turn: it says how \
                         the merge ended; do not call delivery_merge again for this head.{armed_ahead}",
                        err.public_message()
                    ),
                }));
            }
        };
        // Merged now: nothing is left armed for this task.
        self.clear_armed(&ctx.task).await;
        self.agent_audit(
            ctx,
            "delivery.agent.merge",
            &format!("{}#{}", sandbox.slug, ctx.task.number),
            &format!(
                "merged at head {head} reviewed independently ({}); for {}{}",
                if summary.is_empty() {
                    "no summary"
                } else {
                    summary.as_str()
                },
                auth.user.label(),
                if stop.is_some() {
                    "; as the repair of the red gate"
                } else {
                    ""
                }
            ),
        )
        .await;
        let next = self
            .after_merge_of(&ctx.task, &sandbox, merged.number)
            .await;
        Ok(json!({
            "merged": true,
            "delivery": merged.view,
            "next": format!("{}. {next}", merged.receipt),
        }))
    }

    /// `delivery_deploy`: runs a command-verified environment of the profile (DLV-008).
    ///
    /// # Errors
    /// `Invalid` arguments; `Forbidden` for environments a person must verify; every refusal of
    /// the delivery path (`start_environment_run`).
    pub async fn tool_delivery_deploy(
        self: &Arc<Self>,
        ctx: &AgentContext,
        args: &Value,
    ) -> AppResult<Value> {
        let name = str_arg(args, "environment")?;
        let sandbox = self
            .deps
            .store
            .sandbox(&ctx.task.sandbox_id)
            .await?
            .ok_or(AppError::NotFound)?;
        let profile = crate::delivery::delivery_profile(&sandbox);
        let env = profile
            .environment(name)
            .ok_or_else(|| AppError::Invalid(format!("unknown environment '{name}'")))?;
        if env.after == yulius_domain::delivery::Stage::Production {
            return Err(AppError::Forbidden(format!(
                "environment '{name}' follows production, and only a person deploys production \
                 (ADR-0110): ask an administrator of this project with needs_you, naming them in \
                 `who`"
            )));
        }
        if env.command.is_none() || env.verify != yulius_domain::delivery::Verify::Command {
            return Err(AppError::Forbidden(format!(
                "environment '{name}' is verified by a person; give it a deploy command and \
                 `verify = \"command\"` in yulius.toml (skill infra-bootstrap) so agents can \
                 deliver it"
            )));
        }
        let auth = self.agent_authority(ctx).await?;
        let run = self
            .dlv_start_environment_run(
                &auth,
                sandbox.id.as_str(),
                name,
                &RunEnvironment {
                    confirm: true,
                    slug: None,
                },
                Some(&ctx.task),
            )
            .await?;
        self.agent_audit(
            ctx,
            "delivery.agent.deploy",
            &format!("{}/{name}", sandbox.slug),
            &format!("run {}", run.run_id),
        )
        .await;
        Ok(json!({"run": run}))
    }
}

impl App {
    /// `issue_create`: opens a GitHub issue that meets the Definition of Ready (DLV-008), and
    /// creates its missing labels, as the task's owner, else as the App (F 2026-10-11).
    ///
    /// # Errors
    /// `Invalid` input or an issue that is not ready; GitHub failures.
    pub async fn tool_issue_create(&self, ctx: &AgentContext, args: &Value) -> AppResult<Value> {
        let title = str_arg(args, "title")?.to_owned();
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let labels: Vec<String> = args
            .get("labels")
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .collect()
            })
            .unwrap_or_default();
        if let Some(problem) = definition_of_ready_problem(&labels, &body) {
            return Err(AppError::Invalid(format!(
                "the issue is not ready: {problem}"
            )));
        }
        let sandbox = self
            .deps
            .store
            .sandbox(&ctx.task.sandbox_id)
            .await?
            .ok_or(AppError::NotFound)?;
        crate::playground::refuse_in_playground(&sandbox, "Opening an issue")?;
        let token = match self.owner_github_token(&ctx.task).await {
            Some(token) => token,
            None => self.repository_installation_token(&sandbox).await?,
        };
        let issue = crate::ports::github::NewIssue {
            title,
            body: format!(
                "{body}\n\n---\nOpened by task #{} in Yulius.",
                ctx.task.number
            ),
            labels,
        };
        let opened = self
            .deps
            .github
            .create_issue(&token, &sandbox.repo_owner, &sandbox.repo_name, &issue)
            .await?;
        self.agent_audit(
            ctx,
            "issue.agent.create",
            &format!("{}#{}", sandbox.slug, opened.number),
            &issue.title,
        )
        .await;
        Ok(json!({"number": opened.number, "url": opened.html_url}))
    }
}

#[cfg(test)]
mod tests {
    use super::{definition_of_ready_problem, same_commit};

    #[test]
    fn issues_need_the_definition_of_ready() {
        let labels = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let ready = labels(&["type: bug", "priority: high", "area: backend"]);
        let body = "Flaky.\n\n## Acceptance criteria\n- [ ] Passes 100 runs under load\n";
        assert_eq!(definition_of_ready_problem(&ready, body), None);
        assert!(
            definition_of_ready_problem(&labels(&["priority: high", "area: x"]), body)
                .is_some_and(|p| p.contains("`type:`"))
        );
        assert!(
            definition_of_ready_problem(
                &labels(&["type: bug", "type: docs", "priority: low", "area: x"]),
                body
            )
            .is_some()
        );
        assert!(
            definition_of_ready_problem(&labels(&["type: bug", "area: x"]), body)
                .is_some_and(|p| p.contains("`priority:`"))
        );
        assert!(
            definition_of_ready_problem(&labels(&["type: bug", "priority: low"]), body)
                .is_some_and(|p| p.contains("`area:`"))
        );
        assert!(
            definition_of_ready_problem(&ready, "No criteria here.\n- [ ] loose item")
                .is_some_and(|p| p.contains("Acceptance criteria"))
        );
        assert!(definition_of_ready_problem(&ready, "### Acceptance Criteria\n- [ ]\n").is_some());
    }

    #[test]
    fn reviewed_heads_match_full_or_abbreviated_shas() {
        let head = "0123456789abcdef0123456789abcdef01234567";
        assert!(same_commit(head, head));
        assert!(same_commit("0123456", head));
        assert!(same_commit("0123456789ABCDEF", head));
        assert!(!same_commit("012345", head), "too short to be unambiguous");
        assert!(!same_commit("1234567", head));
        assert!(!same_commit("0123456z", head));
        assert!(!same_commit(&format!("{head}0"), head));
    }
}
