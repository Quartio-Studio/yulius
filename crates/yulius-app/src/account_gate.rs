//! The Claude account gate (SPEC-246): a person's start of an agent is refused while no
//! account is usable, with the reason and where to connect one, instead of a job that fails or
//! waits without saying why.

use yulius_domain::asari;
use yulius_domain::harness::{Harness, Provider};
use yulius_domain::ids::SandboxId;
use yulius_domain::task::FailReason;
use yulius_domain::vault::hosts::HostPattern;

use crate::context::App;
use crate::error::{AppError, AppResult};
use crate::model::{AccountRecord, TaskRecord};

/// Where an instance administrator connects a Claude account (Subscriptions).
pub const CONNECT_PATH: &str = "/admin/accounts";

/// Whether the pool can run an agent of a provider (CLA-001).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentAccounts {
    /// An account has a credential and is `ok` or `limited`: a start runs or waits for capacity.
    Usable,
    /// Accounts are signed in, but every one must sign in again (or failed).
    NeedSignIn,
    /// No account of the provider has a credential.
    None,
}

/// The pool's own health rule (`account_views`): a credential, and `ok` or `limited`.
pub(crate) fn agent_accounts(accounts: &[AccountRecord], provider: Provider) -> AgentAccounts {
    let signed_in = accounts
        .iter()
        .filter(|a| a.provider == provider && a.credential.is_some());
    let mut any = false;
    for account in signed_in {
        if account.status.healthy() {
            return AgentAccounts::Usable;
        }
        any = true;
    }
    if any {
        AgentAccounts::NeedSignIn
    } else {
        AgentAccounts::None
    }
}

/// How people name a provider's accounts: "Claude", "Codex" (SPEC-503) or "Antigravity"
/// (SPEC-505).
#[must_use]
pub(crate) fn account_kind(provider: Provider) -> &'static str {
    match provider {
        Provider::Anthropic => "Claude",
        Provider::OpenAi => "Codex",
        Provider::Google => "Antigravity",
    }
}

/// [`account_kind`] with its article: "a Claude", "a Codex", "an Antigravity" (SPEC-505).
#[must_use]
pub(crate) fn a_kind(provider: Provider) -> String {
    let kind = account_kind(provider);
    let article = if kind.starts_with(['A', 'E', 'I', 'O', 'U']) {
        "an"
    } else {
        "a"
    };
    format!("{article} {kind}")
}

/// The refusal of a start of a `provider` agent for `state` (CLA-002), `None` when the start may
/// go on.
pub(crate) fn refusal(state: AgentAccounts, provider: Provider) -> Option<AppError> {
    let kind = account_kind(provider);
    let reason = match state {
        AgentAccounts::Usable => return None,
        AgentAccounts::None => format!("no {kind} account is connected"),
        AgentAccounts::NeedSignIn => format!("every {kind} account must sign in again"),
    };
    Some(AppError::AccountRequired(format!(
        "Connect {} account first: {reason}, so no agent can start. An instance \
         administrator connects one in Subscriptions ({CONNECT_PATH}).",
        a_kind(provider)
    )))
}

/// What a task started by itself (a chain, a rule, an automation, a time) says while it waits for
/// an account of `provider` (CLA-004); `None` while one is usable (it only waits for capacity).
pub(crate) fn waiting_notice(state: AgentAccounts, provider: Provider) -> Option<String> {
    let kind = account_kind(provider);
    match state {
        AgentAccounts::Usable => None,
        AgentAccounts::None => Some(format!(
            "Yulius is holding this task: no {kind} account is connected. An instance \
             administrator connects one in Subscriptions (/admin/accounts); the task then starts \
             by itself."
        )),
        AgentAccounts::NeedSignIn => Some(format!(
            "Yulius is holding this task: every {kind} account must sign in again. An instance \
             administrator signs one in in Subscriptions (/admin/accounts); the task then starts \
             by itself."
        )),
    }
}

/// The refusal of a start on an Asari AI model without the project's key (SPEC-704 ASR-004):
/// what to add, bound to which host, and where.
pub(crate) fn asari_key_required() -> AppError {
    AppError::AsariKeyRequired(format!(
        "Add {name}'s key first: a task on {name} runs on the project's agent secret {secret} \
         bound to {host}, and none is set up. A person who manages this project's secrets adds \
         it in Secrets.",
        name = asari::NAME,
        secret = asari::KEY_SECRET,
        host = asari::API_HOST,
    ))
}

/// Whether `task`'s next run is on Asari AI: a Claude Code task set to one of its models
/// (SPEC-704). Such a run is placed on no subscription.
pub(crate) fn task_on_asari(task: &TaskRecord) -> bool {
    task.harness == Harness::ClaudeCode && asari::runs_on_asari(task.model.as_deref())
}

/// Refuses a subscription a person names (or a move) for a task on an Asari AI model: it runs on
/// the project's key and on no subscription (SPEC-704 ASR-005).
///
/// # Errors
/// `Conflict` for a model of Asari AI.
pub(crate) fn no_subscription_on_asari(model: Option<&str>) -> AppResult<()> {
    if asari::runs_on_asari(model) {
        Err(AppError::Conflict(format!(
            "{name} runs this task on the project's key {secret}, never on a subscription: it \
             cannot be moved to one.",
            name = asari::NAME,
            secret = asari::KEY_SECRET,
        )))
    } else {
        Ok(())
    }
}

/// Why a start that failed ended (CLA-005): no usable account, a precondition, or the spawn.
pub(crate) fn fail_reason(err: &AppError) -> FailReason {
    match err {
        AppError::AccountRequired(_) => FailReason::NoAccount,
        AppError::Conflict(_)
        | AppError::Capacity(_)
        | AppError::Invalid(_)
        | AppError::AsariKeyRequired(_) => FailReason::Precondition,
        _ => FailReason::SpawnError,
    }
}

impl App {
    /// Whether an agent of `provider` can be started now (CLA-001).
    ///
    /// # Errors
    /// Store failures.
    pub(crate) async fn agent_accounts(&self, provider: Provider) -> AppResult<AgentAccounts> {
        let accounts = self.deps.store.accounts().await?;
        Ok(agent_accounts(&accounts, provider))
    }

    /// Whether a Claude account is usable (`GET /api/me` `claude_connected`). Onboarding, the
    /// Superagent, split proposals and the Cockpit run Claude, so a Codex account does not count
    /// (SPEC-503 CDX-014).
    ///
    /// # Errors
    /// Store failures.
    pub async fn claude_connected(&self) -> AppResult<bool> {
        Ok(self.agent_accounts(Provider::Anthropic).await? == AgentAccounts::Usable)
    }

    /// Whether a Codex account is usable (`GET /api/me` `codex_connected`, SPEC-503 CDX-014).
    ///
    /// # Errors
    /// Store failures.
    pub async fn codex_connected(&self) -> AppResult<bool> {
        Ok(self.agent_accounts(Provider::OpenAi).await? == AgentAccounts::Usable)
    }

    /// Whether an Antigravity account is usable (`GET /api/me` `antigravity_connected`, SPEC-505).
    ///
    /// # Errors
    /// Store failures.
    pub async fn antigravity_connected(&self) -> AppResult<bool> {
        Ok(self.agent_accounts(Provider::Google).await? == AgentAccounts::Usable)
    }

    /// Refuses a person's start of an agent while no account of `provider` is usable (CLA-002).
    ///
    /// # Errors
    /// `AccountRequired` without a usable account; store failures.
    pub(crate) async fn ensure_agent_account(&self, provider: Provider) -> AppResult<()> {
        match refusal(self.agent_accounts(provider).await?, provider) {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Whether runs of `holder` in `sandbox` get an agent secret `ASARI_API_KEY` bound to Asari
    /// AI's API host: the proxy puts the key in for its placeholder there, and nowhere else
    /// (SPEC-704 ASR-004).
    ///
    /// # Errors
    /// Store failures.
    pub(crate) async fn asari_key_bound(
        &self,
        sandbox: &SandboxId,
        holder: crate::vault::Holder<'_>,
    ) -> AppResult<bool> {
        let secrets = self.resolved_agent_secrets(sandbox, holder).await?;
        Ok(secrets.iter().any(|s| {
            s.name == asari::KEY_SECRET
                && s.hosts
                    .iter()
                    .any(|h| HostPattern::parse(h).is_ok_and(|p| p.matches(asari::API_HOST, 443)))
        }))
    }

    /// Refuses a person's start of an agent on `model` in `sandbox` for `holder`: a model of
    /// Asari AI needs the project's `ASARI_API_KEY` bound to Asari's host and no subscription
    /// (SPEC-704 ASR-004), any other a usable account of `harness`'s provider (CLA-002).
    ///
    /// # Errors
    /// `AsariKeyRequired` or `AccountRequired`; store failures.
    pub(crate) async fn ensure_agent_for(
        &self,
        sandbox: &SandboxId,
        holder: crate::vault::Holder<'_>,
        harness: Harness,
        model: Option<&str>,
    ) -> AppResult<()> {
        if !asari::runs_on_asari(model) {
            return self.ensure_agent_account(harness.provider()).await;
        }
        if self.asari_key_bound(sandbox, holder).await? {
            Ok(())
        } else {
            Err(asari_key_required())
        }
    }

    /// [`Self::ensure_agent_for`] for an existing task: its sandbox, holder, agent and model.
    ///
    /// # Errors
    /// As [`Self::ensure_agent_for`].
    pub(crate) async fn ensure_task_agent(&self, task: &TaskRecord) -> AppResult<()> {
        self.ensure_agent_for(
            &task.sandbox_id,
            crate::vault::Holder::of_task(task),
            task.harness,
            task.model.as_deref(),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AccountStatus, Sealed};
    use yulius_domain::ids::AccountId;
    use yulius_domain::time::Timestamp;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// SPEC-505: what a task of Antigravity is told names it with its article.
    #[test]
    fn antigravity_is_an_antigravity_account() {
        assert_eq!(a_kind(Provider::Google), "an Antigravity");
        assert_eq!(a_kind(Provider::OpenAi), "a Codex");
        assert_eq!(a_kind(Provider::Anthropic), "a Claude");
        let said = refusal(AgentAccounts::None, Provider::Google)
            .map(|err| err.to_string())
            .unwrap_or_default();
        assert!(
            said.contains("Connect an Antigravity account first"),
            "{said}"
        );
        assert!(
            crate::moves::no_subscription_action(Provider::Google)
                .starts_with("Sign an Antigravity subscription in again"),
        );
    }

    fn account(
        id: &str,
        credential: bool,
        status: AccountStatus,
    ) -> Result<AccountRecord, Box<dyn std::error::Error>> {
        Ok(AccountRecord {
            id: AccountId::parse(id)?,
            provider: Provider::Anthropic,
            label: id.into(),
            credential: credential.then(|| Sealed(vec![1])),
            status,
            usage_json: None,
            last_error: None,
            email: None,
            email_checked_at: None,
            email_typed: false,
            created_at: Timestamp(0),
            updated_at: Timestamp(0),
        })
    }

    #[test]
    fn an_account_with_a_credential_and_health_is_usable() -> TestResult {
        let ok = [account("a", true, AccountStatus::Ok)?];
        assert_eq!(
            agent_accounts(&ok, Provider::Anthropic),
            AgentAccounts::Usable
        );
        let limited = [
            account("a", true, AccountStatus::Relogin)?,
            account("b", true, AccountStatus::Limited)?,
        ];
        assert_eq!(
            agent_accounts(&limited, Provider::Anthropic),
            AgentAccounts::Usable,
            "a limited account waits for capacity, it is not missing"
        );
        Ok(())
    }

    #[test]
    fn no_signed_in_account_is_none_and_unhealthy_ones_need_a_sign_in() -> TestResult {
        assert_eq!(
            agent_accounts(&[], Provider::Anthropic),
            AgentAccounts::None
        );
        let pending = [account("a", false, AccountStatus::PendingLogin)?];
        assert_eq!(
            agent_accounts(&pending, Provider::Anthropic),
            AgentAccounts::None,
            "a sign-in never finished connects nothing"
        );
        let stale = [
            account("a", true, AccountStatus::Relogin)?,
            account("b", true, AccountStatus::Error)?,
        ];
        assert_eq!(
            agent_accounts(&stale, Provider::Anthropic),
            AgentAccounts::NeedSignIn
        );
        Ok(())
    }

    #[test]
    fn the_refusal_names_the_reason_and_where_to_connect() -> TestResult {
        assert_eq!(refusal(AgentAccounts::Usable, Provider::Anthropic), None);
        let none = refusal(AgentAccounts::None, Provider::Anthropic).ok_or("refused")?;
        assert_eq!(none.code(), "claude_account_required");
        let text = none.public_message();
        assert!(text.contains("no Claude account is connected"), "{text}");
        assert!(text.contains(CONNECT_PATH), "{text}");
        let stale = refusal(AgentAccounts::NeedSignIn, Provider::Anthropic)
            .ok_or("refused")?
            .public_message();
        assert!(stale.contains("must sign in again"), "{stale}");
        Ok(())
    }

    #[test]
    fn the_waiting_notice_tells_no_account_from_a_needed_sign_in() -> TestResult {
        assert_eq!(
            waiting_notice(AgentAccounts::Usable, Provider::Anthropic),
            None
        );
        let none = waiting_notice(AgentAccounts::None, Provider::Anthropic).ok_or("notice")?;
        assert!(none.contains("no Claude account is connected"), "{none}");
        let codex = waiting_notice(AgentAccounts::None, Provider::OpenAi).ok_or("notice")?;
        assert!(codex.contains("no Codex account is connected"), "{codex}");
        let stale =
            waiting_notice(AgentAccounts::NeedSignIn, Provider::Anthropic).ok_or("notice")?;
        assert!(stale.contains("must sign in again"), "{stale}");
        for text in [none, stale] {
            assert!(text.contains("/admin/accounts") && text.contains("starts by itself"));
        }
        Ok(())
    }

    #[test]
    fn a_start_refused_for_want_of_an_account_fails_as_no_account() {
        let refused = refusal(AgentAccounts::None, Provider::OpenAi);
        assert_eq!(
            refused.as_ref().map(fail_reason),
            Some(FailReason::NoAccount)
        );
        assert_eq!(
            fail_reason(&AppError::Conflict("not cloned".into())),
            FailReason::Precondition
        );
        assert_eq!(
            fail_reason(&AppError::Internal("spawn".into())),
            FailReason::SpawnError
        );
        // SPEC-704: a missing Asari key is a precondition of the project's, not a missing account.
        assert_eq!(fail_reason(&asari_key_required()), FailReason::Precondition);
    }

    /// SPEC-704 ASR-004: the refusal names the secret, its host and where it is added, and its
    /// own code, so a client tells it from a missing Claude account.
    #[test]
    fn an_asari_refusal_says_what_to_add_and_where() {
        let err = asari_key_required();
        assert_eq!(err.code(), "asari_key_required");
        let said = err.to_string();
        for part in ["Asari AI", "ASARI_API_KEY", "api.asari.ai", "Secrets"] {
            assert!(said.contains(part), "{said}");
        }
        assert!(!said.contains("  "), "{said}");
    }
}
