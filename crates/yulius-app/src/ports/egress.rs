//! Egress policy port (SPEC-002 ADR-20): what the credential-injecting proxy asks the
//! application. The proxy adapter owns sockets, TLS and HTTP; the application decides who is
//! calling, which hosts carry agent secrets and how a request to one is rewritten.

use std::sync::Arc;

use async_trait::async_trait;
use yulius_domain::ids::{SandboxId, TaskId, UserId};
use yulius_domain::vault::redact::PlainMatcher;

/// The run behind a proxy credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressClient {
    /// An agent run, a CI job or a person's Superagent.
    pub caller: EgressCaller,
    /// Its sandbox: the sandbox's secrets and the global ones switched on for it apply.
    pub sandbox_id: SandboxId,
}

/// Who holds a proxy credential. Whose personal secrets apply (SPEC-245 RES-002) is no field of
/// an agent run's: the policy reads its task's current holder per request, so a hand-over or a
/// deleted task applies also to credentials resolved before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EgressCaller {
    /// An agent run: every agent secret of its sandbox applies but a production-deploy one.
    Agent {
        /// The run (attempt) id.
        attempt_id: String,
        /// Its task.
        task_id: TaskId,
        /// Task number (audit actor `task:<n>`).
        task_number: u32,
    },
    /// A CI job (SPEC-142): only the secrets its integration branch's `[[ci.jobs]]` entry
    /// granted apply, never a production-deploy one.
    Ci {
        /// The CI run (audit actor `ci:<run>`).
        run_id: String,
        /// The job.
        job_id: String,
        /// The granted secret names.
        secrets: Vec<String>,
    },
    /// A person's Superagent (SPEC-186 SAV-001): every agent secret of its sandbox applies but a
    /// production-deploy one, as for an agent run.
    Superagent {
        /// Its shell (process), which its uses are audited once per.
        shell_id: String,
        /// Audit actor `cockpit:<login>`.
        actor: String,
        /// Its person, whose personal secrets switched on for the sandbox apply.
        person: UserId,
    },
}

impl EgressClient {
    /// The audit actor: `task:<n>`, `ci:<run>` or `cockpit:<login>`.
    #[must_use]
    pub fn actor(&self) -> String {
        match &self.caller {
            EgressCaller::Agent { task_number, .. } => format!("task:{task_number}"),
            EgressCaller::Ci { run_id, .. } => format!("ci:{run_id}"),
            EgressCaller::Superagent { actor, .. } => actor.clone(),
        }
    }

    /// What its uses are audited once per: the agent run, the CI job or the Superagent's shell.
    #[must_use]
    pub fn use_key(&self) -> &str {
        match &self.caller {
            EgressCaller::Agent { attempt_id, .. } => attempt_id,
            EgressCaller::Ci { job_id, .. } => job_id,
            EgressCaller::Superagent { shell_id, .. } => shell_id,
        }
    }

    /// Whether agent secret `name` (`cd_prod`: allowed for production deploys) applies to it.
    /// A production secret applies to no client of the proxy (ADR-0324): only a production
    /// deploy gets it, and that is no client. Of the others, a CI job has what it was granted.
    #[must_use]
    pub fn may_use(&self, name: &str, cd_prod: bool) -> bool {
        !cd_prod
            && match &self.caller {
                EgressCaller::Agent { .. } | EgressCaller::Superagent { .. } => true,
                EgressCaller::Ci { secrets, .. } => secrets.iter().any(|s| s == name),
            }
    }
}

/// A request to a bound host, as the proxy received it (lowercase header names).
#[derive(Clone, PartialEq, Eq)]
pub struct EgressRequest {
    /// Method, as sent (a secret's rules compare it exactly, SPEC-627).
    pub method: String,
    /// Destination host (lowercase, no brackets).
    pub host: String,
    /// Destination port.
    pub port: u16,
    /// Path and query.
    pub path_and_query: String,
    /// Headers in order (hop-by-hop headers already removed).
    pub headers: Vec<(String, Vec<u8>)>,
}

impl std::fmt::Debug for EgressRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(n, _)| n.as_str()).collect();
        f.debug_struct("EgressRequest")
            .field("method", &self.method)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("headers", &names)
            .finish_non_exhaustive()
    }
}

/// What to do with a request to a bound host.
#[derive(Clone, PartialEq, Eq)]
pub enum EgressDecision {
    /// Forward it over verified HTTPS with these parts.
    Forward {
        /// Path and query (placeholders replaced).
        path_and_query: String,
        /// Headers to send.
        headers: Vec<(String, Vec<u8>)>,
        /// Secret names applied (never values).
        used: Vec<String>,
    },
    /// Answer the client with this status and text.
    Refuse {
        /// HTTP status.
        status: u16,
        /// Plain-text explanation (no values).
        message: String,
    },
}

impl std::fmt::Debug for EgressDecision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Forward { used, .. } => f
                .debug_struct("Forward")
                .field("used", used)
                .finish_non_exhaustive(),
            Self::Refuse { status, message } => f
                .debug_struct("Refuse")
                .field("status", status)
                .field("message", message)
                .finish(),
        }
    }
}

/// What follows a run's proxy user to name the egress CA its bundle trusts newest (SPEC-693
/// PQK-002): `yulius.ca-0123456789abcdef`. Only unreserved URL characters, so every client sends
/// it as written; a release before SPEC-693 reads only the token and ignores it.
const PROXY_USER_CA: &str = ".ca-";

/// The proxy user of a run whose bundle trusts the egress CA `ca_id` newest (`None`: a run
/// without a bundle names none).
#[must_use]
pub fn proxy_user(base: &str, ca_id: Option<&str>) -> String {
    match ca_id {
        Some(id) => format!("{base}{PROXY_USER_CA}{id}"),
        None => base.to_owned(),
    }
}

/// The egress CA id a proxy user names: 16 lowercase hex digits after `.ca-`, else none.
#[must_use]
pub fn proxy_user_ca(user: &str) -> Option<&str> {
    let (_, id) = user.rsplit_once(PROXY_USER_CA)?;
    (id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(id)
}

/// The application side of the egress proxy.
#[async_trait]
pub trait EgressPolicy: Send + Sync {
    /// The live agent run whose task token this is; `None` refuses the client (407).
    async fn egress_client(&self, token: &str) -> Option<EgressClient>;
    /// Whether `host:port` is bound to an agent secret that applies to the client: the proxy
    /// then terminates TLS and rewrites requests; otherwise it only tunnels.
    async fn egress_intercepts(&self, client: &EgressClient, host: &str, port: u16) -> bool;
    /// Rewrites a request to a bound host (placeholders, injected header).
    async fn egress_apply(&self, client: &EgressClient, request: EgressRequest) -> EgressDecision;
    /// The values (and their encodings) to redact from responses the client receives; `None`
    /// when they cannot be read: the proxy then sends nothing, as it could not check the answer.
    async fn egress_redactor(&self, client: &EgressClient) -> Option<Arc<PlainMatcher>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SPEC-693 PQK-002: a proxy user names a CA id only in its own form (16 lowercase hex
    /// digits after `.ca-`); a user of a release before it, or any other text, names none. A
    /// run without a bundle sends its user as before.
    #[test]
    fn a_proxy_user_names_its_ca_in_one_form_only() {
        let named = proxy_user("yulius-ci", Some("0123456789abcdef"));
        assert_eq!(named, "yulius-ci.ca-0123456789abcdef");
        assert_eq!(proxy_user_ca(&named), Some("0123456789abcdef"));
        assert_eq!(proxy_user("yulius", None), "yulius");
        for none in [
            "yulius",
            "yulius-ci",
            "yulius.ca-",
            "yulius.ca-0123456789ABCDEF",
            "yulius.ca-0123456789abcde",
            "yulius.ca-0123456789abcdef0",
            "yulius.ca-0123456789abcdeg",
        ] {
            assert_eq!(proxy_user_ca(none), None, "{none}");
        }
    }

    /// SPEC-483 V6 (ADR-0324): a production secret applies to no client of the proxy, whoever
    /// it is; any other agent secret applies to an agent run and a Superagent, and to a CI job
    /// when the job was granted it.
    #[test]
    fn a_production_secret_applies_to_no_client() -> Result<(), Box<dyn std::error::Error>> {
        let client = |caller| -> Result<EgressClient, Box<dyn std::error::Error>> {
            Ok(EgressClient {
                caller,
                sandbox_id: SandboxId::parse("s1")?,
            })
        };
        let agent = client(EgressCaller::Agent {
            attempt_id: "a1".into(),
            task_id: TaskId::parse("t1")?,
            task_number: 1,
        })?;
        let superagent = client(EgressCaller::Superagent {
            shell_id: "sh".into(),
            actor: "cockpit:alice".into(),
            person: UserId::parse("u-alice")?,
        })?;
        let ci = client(EgressCaller::Ci {
            run_id: "r".into(),
            job_id: "j".into(),
            secrets: vec!["KEY".into()],
        })?;
        for who in [&agent, &superagent, &ci] {
            assert!(who.may_use("KEY", false), "{}", who.actor());
            assert!(!who.may_use("KEY", true), "{}", who.actor());
        }
        assert!(agent.may_use("OTHER", false) && superagent.may_use("OTHER", false));
        assert!(!ci.may_use("OTHER", false), "not granted");
        Ok(())
    }
}
