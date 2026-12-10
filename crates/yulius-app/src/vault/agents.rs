//! Managing agent secrets (VLT-004, VLT-009, SPEC-040, SPEC-245 MAN): project secrets by members
//! with write access, global ones by instance administrators (who also switch them on per
//! project), personal ones by their owner alone (who switches them on for projects they work in;
//! to everyone else they do not exist); members who can view a project list its project and
//! global secrets' names and bindings; the people who manage a secret read its value back after a
//! two-factor unlock. Agents never do.

use yulius_contracts::api::secrets::{
    AgentSecretInput, AgentSecretPatch, AgentSecretView, CopyRequestView, ReauthStatus,
    RevealRequest, SecretReveal, SecretRuleView,
};
use yulius_domain::ids::SandboxId;
use yulius_domain::permission::{AccessLevel, Action};
use yulius_domain::vault::dotenv::{flattened_key, key_block};
use yulius_domain::vault::hosts::{HostPattern, parse_hosts};
use yulius_domain::vault::rules::parse_rules;
use yulius_domain::vault::{
    Injection, ROTATE_AFTER_MS, SecretName, SecretRule, check_agent_value, placeholder,
};

use super::team::{pick, reveal_request, shown};
use super::{AgentPayload, Revealed, field, invalid};
use crate::auth::{AuthContext, rfc3339};
use crate::context::App;
use crate::error::{AppError, AppResult};
use crate::ports::vault::{AgentScope, VaultSecretRecord, VaultSection};
use zeroize::Zeroizing;

/// Longest description.
const MAX_DESCRIPTION: usize = 1000;
/// Agent secrets that may reach one sandbox (its own, and global and personal ones switched on).
pub(super) const MAX_AGENT_SECRETS: usize = 200;

pub(super) fn description(text: Option<&str>) -> AppResult<String> {
    let text = text.unwrap_or_default().trim();
    if text.chars().count() > MAX_DESCRIPTION {
        return Err(AppError::Invalid(format!(
            "the description is longer than {MAX_DESCRIPTION} characters"
        )));
    }
    Ok(text.to_owned())
}

fn username(text: Option<&str>) -> AppResult<Option<String>> {
    let value = field(text, "user name", true)?;
    if let Some(value) = &value
        && value.chars().any(char::is_control)
    {
        return Err(AppError::Invalid(
            "the user name cannot contain control characters".into(),
        ));
    }
    Ok(value)
}

/// Checks how a user name fits the injection: Basic needs one, and a new one is taken only for
/// Basic (older secrets keep theirs for website logins).
fn check_username(injection: &Injection, username: Option<&str>, set: bool) -> AppResult<()> {
    if *injection == Injection::Basic && username.is_none() {
        return Err(AppError::Invalid(
            "Basic credentials need a user name".into(),
        ));
    }
    if set && username.is_some() && *injection != Injection::Basic {
        return Err(AppError::Invalid(
            "a user name is only for Basic credentials: put a login's user name in the notes"
                .into(),
        ));
    }
    Ok(())
}

/// Validated metadata of an agent secret.
pub(super) struct Meta {
    pub(super) name: SecretName,
    pub(super) hosts: Vec<String>,
    pub(super) injection: Injection,
    /// Method and path rules (SPEC-627): a person's, set only on the Secrets page or the API.
    pub(super) rules: Vec<SecretRule>,
}

/// An agent secret to store ([`App::insert_agent_secret`]).
pub(super) struct NewAgentSecret<'a> {
    /// The sandbox it is created from (its capacity is checked; a global or personal secret is
    /// switched on there).
    pub(super) sandbox: &'a SandboxId,
    /// Its scope.
    pub(super) scope: AgentScope,
    pub(super) meta: Meta,
    pub(super) description: String,
    pub(super) payload: &'a AgentPayload,
    /// The person's user id, recorded as its creator.
    pub(super) by: &'a str,
    /// The audit actor.
    pub(super) actor: &'a str,
    /// How it came in, appended to the audit detail.
    pub(super) origin: Option<&'a str>,
    /// Agents set it up themselves (SPEC-216): a person's choice, never an agent's.
    pub(super) auto_allow: bool,
    /// Agents may copy it into `.env` files from the start (SPEC-256 LOB-004): a person's
    /// choice, made with the secret.
    pub(super) env_files: bool,
}

/// What a project's list says about a secret there (MAN-005).
#[derive(Default)]
pub(super) struct Here {
    /// It reaches the project's runs (a project secret always does).
    pub(super) enabled: bool,
    /// The scope of the secret of its name that wins there, when not itself.
    pub(super) shadowed_by: Option<&'static str>,
    /// The copy an agent of the project asked for (SPEC-440).
    pub(super) copy_request: Option<CopyRequestView>,
}

fn meta(name: &str, hosts: &[String], kind: Option<&str>, header: Option<&str>) -> AppResult<Meta> {
    let name = SecretName::parse(name).map_err(invalid)?;
    let hosts = parse_hosts(hosts).map_err(invalid)?;
    let injection = Injection::parse(kind.unwrap_or("none"), header).map_err(invalid)?;
    Ok(Meta {
        name,
        hosts: hosts.iter().map(ToString::to_string).collect(),
        injection,
        rules: Vec::new(),
    })
}

/// Validated rules of a create or edit (MPR-001): 422 naming the bad one.
fn rules_of(views: &[SecretRuleView]) -> AppResult<Vec<SecretRule>> {
    let pairs: Vec<(Vec<String>, String)> = views
        .iter()
        .map(|r| (r.methods.clone(), r.path.clone()))
        .collect();
    parse_rules(&pairs).map_err(invalid)
}

/// How rules are shown (MPR-007).
pub(super) fn rule_views(rules: &[SecretRule]) -> Vec<SecretRuleView> {
    rules
        .iter()
        .map(|r| SecretRuleView {
            methods: r.methods().to_vec(),
            path: r.path().to_owned(),
        })
        .collect()
}

impl App {
    /// Checks the two-factor unlock before the value of an agent secret people allow use by use
    /// (`auto_allow` off, production ones among them) may go somewhere new: a host it is not
    /// bound to, `.env` files, or wherever agents bind it themselves (SPEC-483 V5, ADR-0317).
    /// Sending a value to a server of one's choice reads it, so it needs what a reveal needs.
    /// Nothing is asked for a secret agents set up: they bind its hosts without a person.
    pub(crate) async fn fresh_to_widen(
        &self,
        ctx: &AuthContext,
        record: &VaultSecretRecord,
    ) -> AppResult<Option<ReauthStatus>> {
        if record.auto_allow {
            return Ok(None);
        }
        if ctx.session_hash.is_none() {
            return Err(AppError::Forbidden(format!(
                "{} is allowed use by use: where its value goes is changed on the Secrets page, \
                 after entering your two-factor code",
                record.name
            )));
        }
        self.fresh_or_status(ctx).await
    }

    /// Whether `ctx` may change, delete, reveal and answer for a secret of `scope` (MAN-001..003).
    pub(crate) async fn require_manage_agent(
        &self,
        ctx: &AuthContext,
        scope: &AgentScope,
    ) -> AppResult<()> {
        match scope {
            AgentScope::Project(sandbox) => self
                .require_for(ctx, sandbox, Action::Configure)
                .await
                .map(|_| ()),
            AgentScope::Global => {
                if ctx.user.is_admin() {
                    Ok(())
                } else {
                    Err(AppError::Forbidden(
                        "global secrets are managed by instance administrators".into(),
                    ))
                }
            }
            // Another person's answers like a missing secret (MAN-003).
            AgentScope::Personal(owner) if *owner == ctx.user.id => Ok(()),
            AgentScope::Personal(_) => Err(AppError::NotFound),
        }
    }

    pub(super) async fn agent_view(
        &self,
        record: &VaultSecretRecord,
        manage: bool,
    ) -> AppResult<AgentSecretView> {
        // Outside a project's list a project secret is on; a global or personal one reads off
        // (the list says where it is on).
        let here = Here {
            enabled: record.sandbox_id.is_some(),
            ..Here::default()
        };
        self.agent_view_in(record, manage, here).await
    }

    /// [`Self::agent_view`] in a project's list: whether it is switched on there and what
    /// shadows it (MAN-005).
    pub(super) async fn agent_view_in(
        &self,
        record: &VaultSecretRecord,
        manage: bool,
        here: Here,
    ) -> AppResult<AgentSecretView> {
        let injection = Injection::parse(&record.injection, record.header_name.as_deref())
            .unwrap_or(Injection::None);
        let name = SecretName::parse(&record.name).map_err(invalid)?;
        // Only its managers learn this about the value (SPEC-193 MLK-003). A payload that does
        // not open marks nothing: the list stays readable and a reveal reports the fault.
        let flattened = manage
            && self
                .open_payload::<AgentPayload>(record)
                .is_ok_and(|payload| flattened_key(&payload.value));
        Ok(AgentSecretView {
            id: record.id.clone(),
            name: record.name.clone(),
            description: record.description.clone(),
            scope: record.scope().as_str().into(),
            enabled: here.enabled,
            shadowed_by: here.shadowed_by.map(Into::into),
            hosts: record.hosts.clone(),
            requested_hosts: record.requested_hosts.clone(),
            rules: rule_views(&record.rules),
            requested_by: record.requested_by.clone(),
            env_files: record.env_files.as_str().into(),
            env_requested_by: record.env_requested_by.clone(),
            cd_prod: record.cd_prod,
            auto_allow: record.auto_allow,
            injection: injection.kind().into(),
            header_name: record.header_name.clone(),
            injection_text: injection.describe(),
            placeholder: placeholder(&name),
            has_username: record.fields.iter().any(|f| f == "username"),
            has_totp: record.fields.iter().any(|f| f == "totp"),
            created_by: self.login_of_id(&record.created_by).await,
            updated_at: rfc3339(record.updated_at),
            value_updated_at: rfc3339(record.value_updated_at),
            last_used_at: record.last_used_at.map(rfc3339),
            rotate_due: self.now().millis_since(record.value_updated_at) >= ROTATE_AFTER_MS,
            flattened,
            interpreter_name: manage && name.is_interpreter_setting(),
            can_manage: manage,
            copy_request: here.copy_request,
        })
    }

    /// `GET /api/sandboxes/{sid}/agent-secrets`: the sandbox's project secrets, every global
    /// secret and the caller's own personal secrets (metadata only), each saying whether it is
    /// switched on for the sandbox and what shadows it (MAN-002, MAN-003, MAN-005). Needs read
    /// access to the sandbox.
    ///
    /// # Errors
    /// `NotFound` for invisible sandboxes; store failures.
    pub async fn agent_secrets(
        &self,
        ctx: &AuthContext,
        sandbox: &str,
    ) -> AppResult<Vec<AgentSecretView>> {
        let sid = SandboxId::parse(sandbox).map_err(|_| AppError::NotFound)?;
        let (_, level) = self.require_for(ctx, &sid, Action::View).await?;
        let admin = ctx.user.is_admin();
        let me = &ctx.user.id;
        let store = &self.deps.store;
        let on: std::collections::HashSet<String> =
            store.vault_switched_on(&sid).await?.into_iter().collect();
        let listed: Vec<VaultSecretRecord> = store
            .vault_agent_all()
            .await?
            .into_iter()
            .filter(|r| match r.scope() {
                AgentScope::Project(s) => s == sid,
                AgentScope::Global => true,
                AgentScope::Personal(owner) => owner == *me,
            })
            .collect();
        let reaching: Vec<VaultSecretRecord> = listed
            .iter()
            .filter(|r| r.sandbox_id.is_some() || on.contains(&r.id))
            .cloned()
            .collect();
        let shadows = super::reach::shadowed(&reaching, super::Holder::Person(me));
        let mut copies = store.vault_copy_requests(&sid).await?;
        let mut out = Vec::with_capacity(listed.len());
        for record in &listed {
            let manage = match record.scope() {
                AgentScope::Project(_) => level >= AccessLevel::Write,
                AgentScope::Global => admin,
                AgentScope::Personal(_) => true,
            };
            // Answering also adds a project secret: write access to the project (SPEC-440).
            let copy_request = copies
                .iter()
                .position(|c| c.secret_id == record.id)
                .map(|at| {
                    super::copies::copy_view(
                        copies.swap_remove(at),
                        manage && level >= AccessLevel::Write,
                    )
                });
            let here = Here {
                enabled: record.sandbox_id.is_some() || on.contains(&record.id),
                shadowed_by: shadows.get(&record.id).copied(),
                copy_request,
            };
            out.push(self.agent_view_in(record, manage, here).await?);
        }
        Ok(out)
    }

    /// `PUT /api/sandboxes/{sid}/agent-secrets/{id}/enabled`: switches a global secret (instance
    /// administrators) or the caller's personal secret (in a sandbox they may work in) on or off
    /// for the sandbox; audited `vault.agent.enable` / `vault.agent.disable` (MAN-004).
    ///
    /// # Errors
    /// `NotFound` for invisible sandboxes and secrets, `Forbidden` for people who may not switch
    /// it, `Invalid` for a project secret.
    pub async fn switch_agent_secret(
        &self,
        ctx: &AuthContext,
        sandbox: &str,
        id: &str,
        on: bool,
    ) -> AppResult<AgentSecretView> {
        let sid = SandboxId::parse(sandbox).map_err(|_| AppError::NotFound)?;
        let (record_sandbox, _) = self.require_for(ctx, &sid, Action::View).await?;
        let record = self.agent_record(ctx, id).await?;
        match record.scope() {
            AgentScope::Project(_) => {
                return Err(AppError::Invalid(
                    "a project secret always applies to its project; only global and personal \
                     secrets are switched on or off"
                        .into(),
                ));
            }
            AgentScope::Global => self.require_manage_agent(ctx, &AgentScope::Global).await?,
            AgentScope::Personal(owner) => {
                self.require_manage_agent(ctx, &AgentScope::Personal(owner))
                    .await?;
                self.require_for(ctx, &sid, Action::Work).await?;
            }
        }
        let changed = self
            .deps
            .store
            .vault_switch(
                id,
                &sid,
                on,
                (ctx.user.id.as_str(), self.now()),
                MAX_AGENT_SECRETS,
            )
            .await?;
        if changed {
            self.vault.bump();
            self.vault_audit(
                &Self::vault_actor(ctx),
                if on {
                    "vault.agent.enable"
                } else {
                    "vault.agent.disable"
                },
                Some(id),
                &format!("{} → {}", record.name, record_sandbox.slug),
            )
            .await?;
            self.announce_request(&record);
            if !on {
                self.settle_secret_waits(Some(&sid)).await;
            }
        }
        let view = self
            .agent_secrets(ctx, sandbox)
            .await?
            .into_iter()
            .find(|v| v.id == id)
            .ok_or(AppError::NotFound)?;
        Ok(view)
    }

    /// `POST /api/sandboxes/{sid}/agent-secrets`.
    ///
    /// # Errors
    /// Access, validation and duplicate-name (`Conflict`) errors.
    pub async fn create_agent_secret(
        &self,
        ctx: &AuthContext,
        sandbox: &str,
        input: &AgentSecretInput,
    ) -> AppResult<AgentSecretView> {
        let sid = SandboxId::parse(sandbox).map_err(|_| AppError::NotFound)?;
        self.require_for(ctx, &sid, Action::View).await?;
        let scope = match input.scope.as_deref().unwrap_or("sandbox") {
            "sandbox" => AgentScope::Project(sid.clone()),
            "instance" => AgentScope::Global,
            "personal" => {
                // Switched on here at once: only where its person works (MAN-003).
                self.require_for(ctx, &sid, Action::Work).await?;
                AgentScope::Personal(ctx.user.id.clone())
            }
            _ => {
                return Err(AppError::Invalid(
                    "scope must be sandbox, instance or personal".into(),
                ));
            }
        };
        self.require_manage_agent(ctx, &scope).await?;
        let auto_allow = input.auto_allow.unwrap_or(true);
        let env_files = input.env_files == Some(true);
        // Allowed at creation only where a person could allow it later, and only for a secret
        // agents set up: one a person confirms is confirmed use by use (SPEC-256 LOB-004).
        if env_files && matches!(scope, AgentScope::Personal(_)) {
            return Err(AppError::Invalid(super::PERSONAL_SECRET_ENV.into()));
        }
        if env_files && !auto_allow {
            return Err(AppError::Invalid(
                "a secret you allow use by use (auto_allow off) cannot start allowed into .env \
                 files: let agents set it up, or allow its .env copies when a task asks"
                    .into(),
            ));
        }
        let mut meta = meta(
            &input.name,
            &input.hosts,
            input.injection.as_deref(),
            input.header_name.as_deref(),
        )?;
        meta.rules = rules_of(input.rules.as_deref().unwrap_or_default())?;
        check_agent_value(&input.value).map_err(invalid)?;
        let payload = AgentPayload {
            username: username(input.username.as_deref())?,
            value: input.value.clone(),
            totp: None,
        };
        check_username(&meta.injection, payload.username.as_deref(), true)?;
        let record = self
            .insert_agent_secret(NewAgentSecret {
                sandbox: &sid,
                scope,
                meta,
                description: description(input.description.as_deref())?,
                payload: &payload,
                by: ctx.user.id.as_str(),
                actor: &Self::vault_actor(ctx),
                origin: None,
                auto_allow,
                env_files,
            })
            .await?;
        // The open pages read it, and the sandboxes (their models follow a key, SPEC-704).
        self.announce_request(&record);
        // Switched on for the sandbox it was added in (SCP-003).
        let here = Here {
            enabled: true,
            ..Here::default()
        };
        self.agent_view_in(&record, true, here).await
    }

    /// Stores a new agent secret and audits it (`vault.agent.create`, `origin` appended to the
    /// detail); a global or personal one is switched on for `sandbox` (SCP-003). At most
    /// [`MAX_AGENT_SECRETS`] may reach a sandbox, and a name taken in its scope is a `Conflict`
    /// (the store checks both in the same transaction).
    ///
    /// # Errors
    /// `Capacity`, `Conflict`, sealing and store failures.
    pub(super) async fn insert_agent_secret(
        &self,
        new: NewAgentSecret<'_>,
    ) -> AppResult<VaultSecretRecord> {
        let record = self.new_agent_record(&new)?;
        self.deps
            .store
            .vault_insert_agent(
                &record,
                new.sandbox,
                (new.by, record.created_at),
                MAX_AGENT_SECRETS,
            )
            .await?;
        self.vault.bump();
        self.audit_agent_created(&record, &new).await?;
        Ok(record)
    }

    /// The row of a new agent secret, its payload sealed under a new id.
    pub(super) fn new_agent_record(
        &self,
        new: &NewAgentSecret<'_>,
    ) -> AppResult<VaultSecretRecord> {
        new.meta.name.check_assignment().map_err(invalid)?;
        let (sandbox_id, owner_id) = match &new.scope {
            AgentScope::Project(s) => (Some(s.clone()), None),
            AgentScope::Global => (None, None),
            AgentScope::Personal(owner) => (None, Some(owner.clone())),
        };
        let id = self.deps.crypto.new_id();
        let now = self.now();
        Ok(VaultSecretRecord {
            id: id.clone(),
            section: VaultSection::Agent,
            sandbox_id,
            owner_id,
            name: new.meta.name.to_string(),
            description: new.description.clone(),
            hosts: new.meta.hosts.clone(),
            rules: new.meta.rules.clone(),
            injection: new.meta.injection.kind().into(),
            header_name: match &new.meta.injection {
                Injection::Header(name) => Some(name.clone()),
                _ => None,
            },
            fields: new.payload.fields(),
            envelope: self.seal_payload(&id, VaultSection::Agent, new.payload)?,
            created_by: new.by.to_owned(),
            created_at: now,
            updated_by: new.by.to_owned(),
            updated_at: now,
            value_updated_at: now,
            last_used_at: None,
            requested_hosts: Vec::new(),
            requested_by: None,
            env_files: if new.env_files {
                crate::ports::vault::EnvFiles::Allowed
            } else {
                crate::ports::vault::EnvFiles::No
            },
            env_requested_by: None,
            cd_prod: false,
            auto_allow: new.auto_allow,
        })
    }

    /// Audits a stored new agent secret (`vault.agent.create`, `origin` appended to the detail).
    pub(super) async fn audit_agent_created(
        &self,
        record: &VaultSecretRecord,
        new: &NewAgentSecret<'_>,
    ) -> AppResult<()> {
        self.vault_audit(
            new.actor,
            "vault.agent.create",
            Some(&record.id),
            &format!(
                "{} ({}) → {}{}{}",
                record.name,
                match new.scope {
                    AgentScope::Project(_) => "this sandbox",
                    AgentScope::Global => "global",
                    AgentScope::Personal(_) => "personal",
                },
                if record.hosts.is_empty() {
                    "no hosts yet".to_owned()
                } else {
                    record.hosts.join(", ")
                },
                if record.auto_allow {
                    ", agents set it up"
                } else {
                    ""
                },
                new.origin.map(|o| format!(", {o}")).unwrap_or_default()
            ),
        )
        .await?;
        if new.env_files {
            self.vault_audit(
                new.actor,
                "vault.agent.env_allow",
                Some(&record.id),
                &format!("{} → .env files (at creation)", record.name),
            )
            .await?;
        }
        Ok(())
    }

    pub(super) async fn agent_record(
        &self,
        ctx: &AuthContext,
        id: &str,
    ) -> AppResult<VaultSecretRecord> {
        let record = self
            .deps
            .store
            .vault_get(id)
            .await?
            .filter(|r| r.section == VaultSection::Agent)
            .ok_or(AppError::NotFound)?;
        match record.scope() {
            // Invisible sandboxes answer like a missing secret.
            AgentScope::Project(sandbox) => {
                self.require_for(ctx, &sandbox, Action::View).await?;
            }
            AgentScope::Global => {}
            // So does another person's secret (MAN-003).
            AgentScope::Personal(owner) => {
                if owner != ctx.user.id {
                    return Err(AppError::NotFound);
                }
            }
        }
        Ok(record)
    }

    /// `PATCH /api/agent-secrets/{id}`.
    ///
    /// # Errors
    /// Access, validation and duplicate-name errors.
    pub async fn update_agent_secret(
        &self,
        ctx: &AuthContext,
        id: &str,
        patch: &AgentSecretPatch,
    ) -> AppResult<Revealed<AgentSecretView>> {
        let mut record = self.agent_record(ctx, id).await?;
        self.require_manage_agent(ctx, &record.scope()).await?;
        if record.cd_prod && patch.hosts.as_ref().is_some_and(|hosts| !hosts.is_empty()) {
            return Err(AppError::Conflict(super::PRODUCTION_SECRET.into()));
        }
        // SPEC-216 SSA-005 (review round 2): hosts edited from what the person saw, which an
        // agent may have changed since the dialog opened.
        // Agents bind hosts of a secret they set up at any time: its hosts change only against
        // those the editor saw (review round 4).
        if patch.hosts.is_some() && patch.expect_hosts.is_none() && record.auto_allow {
            return Err(AppError::Conflict(
                "agents bind this secret's hosts themselves: send expect_hosts, the hosts you saw, \
                 with the new hosts"
                    .into(),
            ));
        }
        if let Some(seen) = &patch.expect_hosts {
            let seen = parse_hosts(seen).map_err(invalid)?;
            let bound: Vec<HostPattern> = record
                .hosts
                .iter()
                .filter_map(|h| HostPattern::parse(h).ok())
                .collect();
            if seen.len() != bound.len() || !seen.iter().all(|h| bound.contains(h)) {
                return Err(AppError::Conflict(format!(
                    "its hosts changed since you opened it (now {}): reload and edit again",
                    if record.hosts.is_empty() {
                        "none".to_owned()
                    } else {
                        record.hosts.join(", ")
                    }
                )));
            }
        }
        // SPEC-216 SSA-004: a production-only secret is never set up by agents.
        if record.cd_prod && patch.auto_allow == Some(true) {
            return Err(AppError::Conflict(super::PRODUCTION_SECRET.into()));
        }
        let toggled = patch.auto_allow.filter(|on| *on != record.auto_allow);
        let seen = record.clone();
        let mut payload: AgentPayload = self.open_payload(&record)?;
        let meta = meta(
            patch.name.as_deref().unwrap_or(&record.name),
            patch.hosts.as_deref().unwrap_or(&record.hosts),
            Some(patch.injection.as_deref().unwrap_or(&record.injection)),
            patch
                .header_name
                .as_deref()
                .or(record.header_name.as_deref()),
        )?;
        if meta.name.as_str() != record.name {
            meta.name.check_assignment().map_err(invalid)?;
        }
        // A host it was not bound to, or agents binding it from now on: its value may go
        // somewhere new (ADR-0317).
        let bound: Vec<HostPattern> = record
            .hosts
            .iter()
            .filter_map(|h| HostPattern::parse(h).ok())
            .collect();
        let widens = toggled == Some(true)
            || patch.hosts.is_some()
                && meta
                    .hosts
                    .iter()
                    .filter_map(|h| HostPattern::parse(h).ok())
                    .any(|h| !bound.contains(&h));
        if widens && let Some(status) = self.fresh_to_widen(ctx, &record).await? {
            return Ok(Revealed::ReauthRequired(status));
        }
        let mut changed: Vec<&str> = Vec::new();
        if patch.name.is_some() {
            changed.push("name");
        }
        if patch.hosts.is_some() {
            changed.push("hosts");
        }
        if patch.injection.is_some() || patch.header_name.is_some() {
            changed.push("injection");
        }
        // A person's rules (MPR-006): they send the value to no new server, so no unlock.
        if let Some(rules) = &patch.rules {
            record.rules = rules_of(rules)?;
            changed.push("rules");
        }
        if let Some(text) = &patch.description {
            record.description = description(Some(text))?;
            changed.push("description");
        }
        if patch.username.is_some() {
            payload.username = username(patch.username.as_deref())?;
            changed.push("username");
        }
        let now = self.now();
        if let Some(value) = &patch.value {
            check_agent_value(value).map_err(invalid)?;
            payload.value.clone_from(value);
            record.value_updated_at = now;
            changed.push("value");
        }
        check_username(
            &meta.injection,
            payload.username.as_deref(),
            patch.username.is_some(),
        )?;
        record.name = meta.name.to_string();
        record.hosts = meta.hosts;
        record.injection = meta.injection.kind().into();
        record.header_name = match &meta.injection {
            Injection::Header(name) => Some(name.clone()),
            _ => None,
        };
        record.fields = payload.fields();
        record.envelope = self.seal_payload(&record.id, VaultSection::Agent, &payload)?;
        record.updated_by = ctx.user.id.as_str().to_owned();
        record.updated_at = now;
        if let Some(on) = toggled {
            record.auto_allow = on;
            changed.push(if on {
                "agents set it up"
            } else {
                "agents no longer set it up"
            });
        }
        if !self.deps.store.vault_update(&record, &seen).await? {
            let now = self.deps.store.vault_get(id).await?;
            return Err(update_refused(now.as_ref(), &record, &seen));
        }
        self.vault.bump();
        self.vault_audit(
            &Self::vault_actor(ctx),
            "vault.agent.update",
            Some(id),
            &format!("{} ({})", record.name, changed.join(", ")),
        )
        .await?;
        if let Some(on) = toggled {
            self.vault_audit(
                &Self::vault_actor(ctx),
                if on {
                    "vault.agent.auto_allow_on"
                } else {
                    "vault.agent.auto_allow_off"
                },
                Some(id),
                &record.name,
            )
            .await?;
        }
        self.announce_request(&record);
        Ok(Revealed::Values(self.agent_view(&record, true).await?))
    }

    /// `DELETE /api/agent-secrets/{id}`.
    ///
    /// # Errors
    /// Access errors, `NotFound`.
    pub async fn delete_agent_secret(&self, ctx: &AuthContext, id: &str) -> AppResult<()> {
        let record = self.agent_record(ctx, id).await?;
        self.require_manage_agent(ctx, &record.scope()).await?;
        if !self.deps.store.vault_delete(id).await? {
            return Err(AppError::NotFound);
        }
        self.vault.bump();
        self.vault_audit(
            &Self::vault_actor(ctx),
            "vault.agent.delete",
            Some(id),
            &record.name,
        )
        .await?;
        self.announce_request(&record);
        // Its requests went with it (SPEC-213).
        self.settle_secret_waits(record.sandbox_id.as_ref()).await;
        Ok(())
    }

    /// `POST /api/agent-secrets/{id}/reveal`: the value and the notes (its description) for a
    /// person who manages the secret, after a two-factor unlock; audited as
    /// `vault.agent.reveal` or `vault.agent.copy`.
    ///
    /// # Errors
    /// `NotFound` for invisible secrets, `Forbidden` for people who cannot manage it and for API
    /// tokens, `Invalid` requests, store failures.
    pub async fn reveal_agent_secret(
        &self,
        ctx: &AuthContext,
        id: &str,
        request: &RevealRequest,
    ) -> AppResult<Revealed<SecretReveal>> {
        let (purpose, wanted) = reveal_request(request)?;
        let record = self.agent_record(ctx, id).await?;
        self.require_manage_agent(ctx, &record.scope()).await?;
        if let Some(status) = self.fresh_or_status(ctx).await? {
            return Ok(Revealed::ReauthRequired(status));
        }
        let payload: AgentPayload = self.open_payload(&record)?;
        // Basic credentials are the user name and the value; older secrets also kept a website
        // login's user name and a TOTP seed: they lead the notes so their managers can read them.
        let user_line = payload
            .username
            .as_ref()
            .map(|u| Zeroizing::new(format!("User name: {u}")));
        let seed_line = payload
            .totp
            .as_ref()
            .map(|t| Zeroizing::new(format!("Two-factor seed: {t}")));
        let head = Zeroizing::new(
            [user_line.as_deref(), seed_line.as_deref()]
                .into_iter()
                .flatten()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let notes = Zeroizing::new(
            [head.as_str(), record.description.as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n"),
        );
        let notes = Zeroizing::new((!notes.is_empty()).then(|| notes.to_string()));
        // A key stored with literal `\n` comes back as its key file, as a `.env` copy writes it
        // (SPEC-431, ADR-0275); any other value as stored.
        let value = Zeroizing::new(Some(
            key_block(&payload.value).unwrap_or_else(|| payload.value.clone()),
        ));
        let revealed = pick(&wanted, &value, &notes);
        self.vault_audit(
            &Self::vault_actor(ctx),
            if purpose == "copy" {
                "vault.agent.copy"
            } else {
                "vault.agent.reveal"
            },
            Some(id),
            &format!("{} ({})", record.name, shown(&revealed)),
        )
        .await?;
        Ok(Revealed::Values(revealed))
    }
}

/// Why the store refused `record`, an edit of `seen`, from the row as it is `now`: gone; or its
/// hosts, switch or value changed meanwhile (an agent bound a host, a person switched or rotated
/// it), or it was
/// allowed for production, which agents never set up and which binds no new host (SPEC-262
/// VTR-001): nothing is undone unseen.
fn update_refused(
    now: Option<&VaultSecretRecord>,
    record: &VaultSecretRecord,
    seen: &VaultSecretRecord,
) -> AppError {
    match now {
        Some(now)
            if now.cd_prod
                && (record.auto_allow
                    || (record.hosts != seen.hosts && !record.hosts.is_empty())) =>
        {
            AppError::Conflict(super::PRODUCTION_SECRET.into())
        }
        Some(_) => AppError::Conflict(
            "the secret changed meanwhile (an agent bound a host, or someone changed it or its \
             value): reload and save again"
                .into(),
        ),
        None => AppError::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review of SPEC-262: an edit that binds hosts, refused because a person allowed the secret
    /// for production meanwhile, says so, rather than asking for a reload that fails again.
    #[test]
    fn an_edit_refused_by_a_production_allowance_meanwhile_says_so() {
        let mut seen = super::super::instance_vidoc_record();
        seen.hosts = Vec::new();
        let mut production = seen.clone();
        production.cd_prod = true;
        let production_secret = |err: &AppError| matches!(err, AppError::Conflict(m) if m == super::super::PRODUCTION_SECRET);
        let mut binds = seen.clone();
        binds.hosts = vec!["api.example.com".into()];
        assert!(production_secret(&update_refused(
            Some(&production),
            &binds,
            &seen
        )));
        let mut set_up = seen.clone();
        set_up.auto_allow = true;
        assert!(production_secret(&update_refused(
            Some(&production),
            &set_up,
            &seen
        )));
        let mut described = seen.clone();
        described.description = "edited".into();
        assert!(!production_secret(&update_refused(
            Some(&production),
            &described,
            &seen
        )));
        assert!(matches!(
            update_refused(None, &binds, &seen),
            AppError::NotFound
        ));
    }
}
