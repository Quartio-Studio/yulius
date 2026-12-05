//! Whether the host's managed policy is in force in the browser, and the viewer input it gates.

use super::*;

/// A policy probe's wait for the id of its tab. Dropping it ends the wait: the id (when Chrome
/// gave one) marks the probe's tab, which is taken off the tab list should it be on it, and
/// what was announced meanwhile is listed, unless it is the probe's own or listed already by a
/// newer event.
struct ProbeWait<'a> {
    browser: &'a BrowserInstance,
    target: Option<TabId>,
}

impl Drop for ProbeWait<'_> {
    fn drop(&mut self) {
        // What a newer event listed while the others waited: a held announcement of it is
        // older than what is shown. What the replay itself lists takes its later ones too.
        let (held, listed) = {
            let mut state = lock(&self.browser.state);
            state.probing = false;
            if let Some(target) = &self.target {
                state.probe_tabs.insert(target.clone());
            }
            let listed: HashSet<TabId> = state.tabs.iter().map(|tab| tab.id.clone()).collect();
            (std::mem::take(&mut state.probe_held), listed)
        };
        if let Some(target) = &self.target {
            self.browser.forget_tab(target);
        }
        for event in held {
            let id = event
                .params
                .get("targetInfo")
                .and_then(page_entry)
                .map(|(id, _, _)| id);
            if !id.is_some_and(|id| listed.contains(&id)) {
                self.browser.on_event(&event);
            }
        }
    }
}

/// What the browser last answered about the host's managed policy, and when.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct PolicyCheck {
    in_force: bool,
    asked: Option<Instant>,
}

/// How long a "not in force" answer stands before a refused input asks again (the policy
/// appears while the browser runs when an administrator runs host setup: Chrome reloads it).
const POLICY_RECHECK: Duration = Duration::from_secs(5);
/// How long a "in force" answer stands before the next press asks again: the files can be
/// taken away under a running browser.
const POLICY_CONFIRM: Duration = Duration::from_secs(300);
/// The longest the probe's navigation is waited for: a viewer's connection waits with it.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

impl BrowserInstance {
    /// Whether a viewer's clicks and keys may reach this browser: always without a virtual
    /// display (a headless browser shows no window of its own), else only while the host's
    /// managed policy is in force (ADR-0318). A "no" is asked again after `POLICY_RECHECK`, a
    /// "yes" after `POLICY_CONFIRM` (Chrome reloads its policy files while it runs).
    pub async fn viewer_input_allowed(&self) -> bool {
        if self.display.is_none() {
            return true;
        }
        self.policy_in_force().await && !self.chooser_may_be_open()
    }

    /// Whether an agent's input before the policy may have left a native file chooser on the
    /// display (SPEC-493 DEF-002).
    fn chooser_may_be_open(&self) -> bool {
        self.chooser_may_be_open
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// What a viewer's refused click or key is answered with.
    pub(super) fn input_locked(&self) -> BrowserError {
        if self.chooser_may_be_open() && lock(&self.policy).in_force {
            BrowserError::InputLockedUntilRestart
        } else {
            BrowserError::InputLocked
        }
    }

    /// An agent's click or key goes to this browser: on a display, while the policy is not in
    /// force, it may open a native file chooser that stays when the policy comes (SPEC-493
    /// DEF-002). The policy is asked as for a viewer's press (again once its answer no longer
    /// stands, or for the first time): a browser that was never asked is not taken to run
    /// without it, and a "yes" from long ago is not taken to stand (review round 1 of fix
    /// 10b). An answer that cannot be had counts as "no".
    pub(super) async fn agent_input(&self) {
        // A marked browser stays so until its restart: nothing to ask.
        if self.display.is_none() || self.chooser_may_be_open() {
            return;
        }
        if !self.policy_in_force().await {
            self.chooser_may_be_open
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Whether the host's managed policy is in force in this browser, asked again when its
    /// last answer no longer stands.
    async fn policy_in_force(&self) -> bool {
        let fresh = |check: PolicyCheck| {
            let stands = if check.in_force {
                POLICY_CONFIRM
            } else {
                POLICY_RECHECK
            };
            check.asked.is_some_and(|at| at.elapsed() < stands)
        };
        let known = *lock(&self.policy);
        if fresh(known) {
            return known.in_force;
        }
        let _one = self.policy_lock.lock().await;
        let known = *lock(&self.policy);
        if fresh(known) {
            return known.in_force;
        }
        // A look that fails (Chrome busy) is made once more before it counts as "no": an
        // agent's input would mark the browser for it (review round 2 of fix 10b).
        let looked = match self.probe_policy().await {
            Err(_) => self.probe_policy().await,
            answer => answer,
        };
        let in_force = match looked {
            Ok(in_force) => in_force,
            Err(error) => {
                warn!(sandbox = %self.sandbox, %error, "the browser's policy could not be asked");
                false
            }
        };
        if !in_force {
            warn!(sandbox = %self.sandbox, "the host's browser policy is not in force: viewers' clicks and keys are refused (run `yulius host setup`)");
        } else if self.chooser_may_be_open() {
            warn!(sandbox = %self.sandbox, "the host's browser policy is in force, but an agent's input before it may have opened a file dialog that is still on the browser's display: viewers' clicks and keys stay refused until the browser restarts");
        }
        *lock(&self.policy) = PolicyCheck {
            in_force,
            asked: Some(Instant::now()),
        };
        in_force
    }

    /// Asks the browser whether it loaded the host's managed policy: a hidden tab is sent to
    /// the address the policy blocks, and the navigation fails as blocked, or otherwise.
    async fn probe_policy(&self) -> Result<bool, BrowserError> {
        lock(&self.state).probing = true;
        // Ends the wait for the tab's id however this future ends, a drop included (it runs in
        // a viewer's connection).
        let mut wait = ProbeWait {
            browser: self,
            target: None,
        };
        // The call lives in its own task, which closes the tab Chrome made unless this probe
        // takes its answer: after the probe gave up on it, or was dropped (it runs in a
        // viewer's connection), nobody else would.
        let (answer, answered) = tokio::sync::oneshot::channel();
        let cdp = self.cdp.clone();
        tokio::spawn(async move {
            let created = cdp
                .call(
                    "Target.createTarget",
                    json!({"url": crate::policy::PROBE_BLANK, "background": true}),
                )
                .await;
            if let Err(Ok(unclaimed)) = answer.send(created)
                && let Some(target) = unclaimed.get("targetId").and_then(Value::as_str)
            {
                let _ = cdp
                    .call("Target.closeTarget", json!({"targetId": target}))
                    .await;
            }
        });
        let created = match tokio::time::timeout(PROBE_TIMEOUT, answered).await {
            Ok(Ok(created)) => created.map_err(BrowserError::from),
            Ok(Err(_)) => Err(BrowserError::NavigationFailed(
                "the policy probe's tab could not be asked for".into(),
            )),
            Err(_) => Err(BrowserError::NavigationFailed(
                "the policy probe got no tab in time".into(),
            )),
        }
        .and_then(|created| {
            created
                .get("targetId")
                .and_then(Value::as_str)
                .and_then(|id| TabId::parse(id).ok())
                .ok_or_else(|| malformed("Target.createTarget", "missing targetId"))
        });
        wait.target = created.as_ref().ok().cloned();
        drop(wait);
        let target = created?;
        let asked = async {
            let attached = self
                .cdp
                .call(
                    "Target.attachToTarget",
                    json!({"targetId": target.as_str(), "flatten": true}),
                )
                .await?;
            let session = attached
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| malformed("Target.attachToTarget", "missing sessionId"))?;
            let answer = self
                .cdp
                .call_session(
                    session,
                    "Page.navigate",
                    json!({"url": crate::policy::probe_url()}),
                )
                .await?;
            Ok::<_, BrowserError>(
                answer
                    .get("errorText")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.contains(crate::policy::BLOCKED)),
            )
        };
        // No answer in time is a "no": the tab is closed either way.
        let asked = tokio::time::timeout(PROBE_TIMEOUT, asked)
            .await
            .unwrap_or(Ok(false));
        if let Err(error) = self
            .cdp
            .call("Target.closeTarget", json!({"targetId": target.as_str()}))
            .await
        {
            debug!(%error, "the policy probe's tab could not be closed");
        }
        asked
    }
}
