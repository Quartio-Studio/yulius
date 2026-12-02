//! A red after-merge gate stops the merge queue (SPEC-676, ADR-0482): while the integration
//! branch's gate history has an open failure that is no quarantined test, and the project's
//! `[merge_queue] stop_on_red_gate` is on (by default beside a merge-first staging target), only
//! a repair merges. The armed-merge pass, `delivery_merge` and the merge trains ask
//! [`App::merge_stop`]; the decision is `yulius_domain::merge_queue::MergeStop`.
//!
//! Contract: the state is read from the gate history at the integration head as the clone has
//! it, at most every [`STOP_READ_MS`] per project and at once for a new head. A file or history
//! that cannot be read stops nothing: the queue merges as it did before the rule.

use yulius_domain::merge_queue::{MergeStop, OpenFailure};
use yulius_domain::spec_format::parse_yulius_toml_stop_on_red_gate;

use crate::context::App;
use crate::delivery::delivery_profile;
use crate::error::AppResult;
use crate::model::SandboxRecord;

/// How long a project's stop is kept before it is read again (ms).
pub(crate) const STOP_READ_MS: i64 = 15_000;

/// What a merge's audit adds about the stop (SPEC-676 RGS-005): a merge its agent `marked` the
/// repair, or one that went through a `stopped` queue as the breaker's.
pub(crate) const fn repair_audit(marked: bool, stopped: bool) -> &'static str {
    if marked {
        "; marked as the repair of the red gate"
    } else if stopped {
        "; as the repair of the red gate"
    } else {
        ""
    }
}

/// A project's stop as last read: the integration head, when, and the stop.
pub(crate) type StopRead = (String, i64, Option<MergeStop>);

impl App {
    /// The merge queue's stop in `sandbox` now (SPEC-676 RGS-002), `None` while merges go on;
    /// kept for [`STOP_READ_MS`] per integration head. Public for the integration tests.
    #[doc(hidden)]
    pub async fn merge_stop(&self, sandbox: &SandboxRecord) -> Option<MergeStop> {
        if sandbox.is_playground() {
            return None;
        }
        let branch = delivery_profile(sandbox).integration_branch;
        let repo = self.sandbox_repo(&sandbox.id);
        let head = self
            .deps
            .git
            .resolve_commit(&repo, &format!("refs/remotes/origin/{branch}"))
            .await
            .ok()
            .flatten()?;
        let now = self.now().0;
        if let Some((read_head, at, stop)) = self.stop_reads().get(&sandbox.id)
            && *read_head == head
            && now - at < STOP_READ_MS
        {
            return stop.clone();
        }
        let stop = self.read_merge_stop(sandbox).await;
        self.stop_reads()
            .insert(sandbox.id.clone(), (head, now, stop.clone()));
        stop
    }

    /// [`App::merge_stop`] read now, not from what was kept. A stop that cannot be read stops
    /// nothing for the queue (the module's contract).
    pub(crate) async fn read_merge_stop(&self, sandbox: &SandboxRecord) -> Option<MergeStop> {
        match self.try_read_merge_stop(sandbox).await {
            Ok(stop) => stop,
            Err(err) => {
                tracing::warn!(sandbox = %sandbox.slug, error = %err, "the merge queue's stop could not be read");
                None
            }
        }
    }

    /// The merge queue's stop in `sandbox`, read now, for a reader that must tell "no stop" from
    /// "not known" (the stop's routing, which would otherwise forget what it told; SPEC-688).
    ///
    /// # Errors
    /// The gate history or the project's file could not be read.
    pub(crate) async fn try_read_merge_stop(
        &self,
        sandbox: &SandboxRecord,
    ) -> AppResult<Option<MergeStop>> {
        if sandbox.is_playground() {
            return Ok(None);
        }
        // The history first: a branch that is not red needs no look at the file.
        let red = self.integration_red(sandbox).await?;
        // A red run to read and run again: the last one listed. That is the newest verdict the
        // history's replay reached, or, while a range is narrowed, the last one it holds back.
        let Some(run) = red.last().map(|notice| notice.run_id.clone()) else {
            return Ok(None);
        };
        let branch = delivery_profile(sandbox).integration_branch;
        let repo = self.sandbox_repo(&sandbox.id);
        let Some(text) = self
            .deps
            .git
            .show_file(&repo, &format!("origin/{branch}"), "yulius.toml")
            .await?
        else {
            return Ok(None);
        };
        if !parse_yulius_toml_stop_on_red_gate(&text).unwrap_or(false) {
            return Ok(None);
        }
        let quarantined = self.quarantined_names(sandbox).await;
        let names: Vec<&str> = quarantined.iter().map(String::as_str).collect();
        let failures = red
            .into_iter()
            .map(|notice| OpenFailure {
                test: notice.test,
                revision: notice.revision,
                merge_task: notice.merge_task,
            })
            .collect();
        Ok(MergeStop::of(failures, &names, &run))
    }

    /// Whether a gate run of `sandbox`'s integration branch is queued or running (a run of the
    /// branch, or of one of its merged revisions for staging): a verdict is on its way, which
    /// may end the stop, name its breaker or judge a repair (SPEC-688 GRR-003, GRR-004).
    ///
    /// # Errors
    /// Store failures.
    pub(crate) async fn gate_verdict_awaited(&self, sandbox: &SandboxRecord) -> AppResult<bool> {
        use yulius_domain::ci::CiRef;
        let branch = delivery_profile(sandbox).integration_branch;
        Ok(self.deps.store.active_ci_runs().await?.iter().any(|run| {
            run.sandbox_id == sandbox.id
                && match &run.reference {
                    CiRef::Branch(name) => *name == branch,
                    CiRef::Candidate(_) => true,
                    _ => false,
                }
        }))
    }

    /// Whether the own run of pull request `pr` at `head` passed, or the project requires no
    /// checks: what an armed merge needs before the gate, and not its own run, is what it waits
    /// for (SPEC-688 GHW-001).
    pub(crate) async fn armed_head_passed(
        &self,
        sandbox: &SandboxRecord,
        pr: u64,
        head: &str,
    ) -> bool {
        use yulius_domain::ci::{GateResult, RunState};
        match self.ci_gate_for_pull(sandbox, pr, head).await {
            GateResult::Run(Some(RunState::Passed | RunState::Skipped)) => true,
            GateResult::NotConfigured => !delivery_profile(sandbox).require_checks,
            _ => false,
        }
    }

    /// Whether `stop` holds `merge`, the armed merge of `task`'s pull request `pr` (SPEC-688
    /// GHW-001): the stop does not let it through (it is no marked repair and not a breaker's),
    /// its own run passed, and its head does not conflict with the integration branch (a
    /// conflict is its agent's to resolve, and the merge pass drops the arm). The one meaning
    /// of "held by the gate" for the pull request watch, the task's views and `merge_queue`.
    pub(crate) async fn gate_holds(
        &self,
        sandbox: &SandboxRecord,
        task: &crate::model::TaskRecord,
        pr: u64,
        merge: &crate::agent_wait::ArmedMerge,
        stop: &MergeStop,
    ) -> bool {
        self.armed_head_passed(sandbox, pr, &merge.head).await
            && self.gate_holds_passed(sandbox, task, merge, stop).await
    }

    /// [`Self::gate_holds`] for a merge whose own run the caller already read as passed.
    pub(crate) async fn gate_holds_passed(
        &self,
        sandbox: &SandboxRecord,
        task: &crate::model::TaskRecord,
        merge: &crate::agent_wait::ArmedMerge,
        stop: &MergeStop,
    ) -> bool {
        !stop.lets_through(task.number, merge.repair)
            && self.local_conflict(task, sandbox, &merge.head).await != Some(true)
    }

    /// [`Self::gate_holds`] for the merge `task` has armed now (also while a pass decides it).
    pub(crate) async fn held_by_gate(
        &self,
        sandbox: &SandboxRecord,
        task: &crate::model::TaskRecord,
        stop: &MergeStop,
    ) -> bool {
        let Some(merge) = self.armed_or_deciding(&task.id) else {
            return false;
        };
        let pull_request = self
            .deps
            .store
            .delivery(&task.id)
            .await
            .ok()
            .flatten()
            .filter(|record| record.stage == yulius_domain::delivery::DeliveryStage::PrOpen)
            .and_then(|record| record.pr_number);
        match pull_request {
            Some(pr) => self.gate_holds(sandbox, task, pr, &merge, stop).await,
            None => false,
        }
    }

    /// The stop as the CI/CD page shows it (SPEC-676 RGS-010): the failures, the run, and the
    /// armed merges it holds.
    pub(crate) async fn merge_stop_view(
        &self,
        sandbox: &SandboxRecord,
    ) -> crate::error::AppResult<Option<yulius_contracts::api::ci::MergeStop>> {
        use yulius_contracts::api::ci::{MergeStopFailure, MergeStopWaiting};
        let Some(stop) = self.merge_stop(sandbox).await else {
            return Ok(None);
        };
        let mut waiting = Vec::new();
        for task in self.deps.store.tasks(&sandbox.id, false).await? {
            // A task without a runtime has no armed merge (a restored one has its runtime).
            if self.existing_runtime(&task.id).is_none() {
                continue;
            }
            let Some(armed) = self.armed_or_deciding(&task.id) else {
                continue;
            };
            if stop.lets_through(task.number, armed.repair) {
                continue;
            }
            let pull_request = self
                .deps
                .store
                .delivery(&task.id)
                .await?
                .and_then(|record| record.pr_number);
            waiting.push((
                (armed.armed_at, task.number),
                MergeStopWaiting {
                    task: task.number,
                    pull_request,
                },
            ));
        }
        // In the order they were armed, as the merge queue lists them.
        waiting.sort_by_key(|(order, _)| *order);
        let waiting = waiting.into_iter().map(|(_, w)| w).collect();
        Ok(Some(yulius_contracts::api::ci::MergeStop {
            failures: stop
                .failures
                .into_iter()
                .map(|f| MergeStopFailure {
                    test: f.test,
                    revision: f.revision,
                    merge_task: f.merge_task,
                })
                .collect(),
            run_id: stop.run,
            waiting,
        }))
    }

    /// The project's quarantined flaky tests by name (ADR-0356); none when unreadable.
    pub(crate) async fn quarantined_names(&self, sandbox: &SandboxRecord) -> Vec<String> {
        self.deps
            .store
            .quarantined_tests(Some(&sandbox.id))
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|q| q.test)
            .collect()
    }

    fn stop_reads(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<yulius_domain::ids::SandboxId, StopRead>>
    {
        self.merge_stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
