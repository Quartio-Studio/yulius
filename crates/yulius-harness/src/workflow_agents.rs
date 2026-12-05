//! Claude Code workflow agents' own files: the meta file beside each agent's transcript and the
//! transcript's name (SPEC-486 WFL-002, SPEC-493 REV-004).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use yulius_domain::usage::{LimitScope, ModelFamily};

use crate::tail;

/// Longest `agent-<id>.meta.json` read.
const AGENT_META_BYTES: u64 = 64 * 1024;

/// What an agent's `agent-<id>.meta.json` says of the model it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AgentMeta {
    /// The model the workflow's script gave the agent (`model`, an id or an alias).
    model: Option<String>,
    /// The agent is of the workflow's default type (`agentType: "workflow-subagent"`), which
    /// has no model of its own; another agent type may name one in its definition, which the
    /// meta file does not repeat.
    default_type: bool,
}

/// The meta file beside the workflow agent's transcript `agent`; `None` when it cannot be read
/// as one (the folder is the agent's to write: a link is not followed).
fn read_agent_meta(agent: &Path) -> Option<AgentMeta> {
    let file = tail::open_regular(&agent.with_extension("meta.json")).ok()?;
    let mut text = String::new();
    std::io::Read::read_to_string(&mut std::io::Read::take(file, AGENT_META_BYTES), &mut text)
        .ok()?;
    let meta: serde_json::Value = serde_json::from_str(&text).ok()?;
    let model = match meta.get("model") {
        None | Some(serde_json::Value::Null) => None,
        Some(model) => Some(model.as_str()?.to_owned()),
    };
    Some(AgentMeta {
        model,
        default_type: meta.get("agentType").and_then(serde_json::Value::as_str)
            == Some("workflow-subagent"),
    })
}

/// The models a session's workflow agents run, as far as their files say (SPEC-486 WFL-002).
/// A limit of "the model that runs" (`LimitScope::Model(None)`, a model's usage credits) met by
/// a workflow's agent is of that agent's model, which is not always the session's: the script
/// may give an agent a model, an agent type may have one, and the environment may give every
/// workflow agent one (`CLAUDE_CODE_WORKFLOW_SUBAGENT_MODEL`). Claude Code 2.1.323 writes the
/// first to the agent's meta file and none of the others anywhere but in the records the model
/// answered. Bounded by the workflow agents' files followed.
#[derive(Debug, Default)]
pub struct WorkflowAgents {
    /// Each agent's meta file, read once.
    metas: BTreeMap<PathBuf, Option<AgentMeta>>,
    /// The model each agent's own answered records name.
    answered: BTreeMap<PathBuf, String>,
    /// For each run's folder, the model an agent of the default type with no model of its own
    /// was answered by: what such an agent of that run runs.
    defaults: BTreeMap<PathBuf, String>,
}

impl WorkflowAgents {
    fn meta(&mut self, agent: &Path) -> Option<AgentMeta> {
        self.metas
            .entry(agent.to_path_buf())
            .or_insert_with(|| read_agent_meta(agent))
            .clone()
    }

    /// A record of `agent`'s transcript says `model` answered it.
    pub fn answered(&mut self, agent: &Path, model: &str) {
        if self.answered.get(agent).map(String::as_str) == Some(model) {
            return;
        }
        self.answered.insert(agent.to_path_buf(), model.to_owned());
        let plain = self
            .meta(agent)
            .is_some_and(|meta| meta.default_type && meta.model.is_none());
        if let (true, Some(run)) = (plain, agent.parent()) {
            self.defaults.insert(run.to_path_buf(), model.to_owned());
        }
    }

    /// What a limit of scope `scope`, met by the workflow agent whose transcript is `agent`,
    /// binds. A limit of the subscription or of a named family is what it says. A limit of
    /// "the model that runs" is of the family of the agent's model: the one its script gave
    /// it, else the one that answered it before, else, for an agent of the default type, the
    /// one that answered such agents of its run. With none of these such an agent runs the
    /// session's model (`Model(None)`). `None` when the model cannot be told (no meta file, an
    /// agent type of its own that was never answered) or is of no family with a limit of its
    /// own: such a limit is not reported.
    pub fn scope(&mut self, agent: &Path, scope: LimitScope) -> Option<LimitScope> {
        if scope != LimitScope::Model(None) {
            return Some(scope);
        }
        let meta = self.meta(agent)?;
        let known = meta
            .model
            .as_ref()
            .or_else(|| self.answered.get(agent))
            .or_else(|| {
                let run = agent.parent().filter(|_| meta.default_type)?;
                self.defaults.get(run)
            });
        match known {
            Some(model) => match ModelFamily::of(Some(model)) {
                ModelFamily::Any => None,
                family => Some(LimitScope::Model(Some(family))),
            },
            None => meta.default_type.then_some(LimitScope::Model(None)),
        }
    }
}

/// The id of the subagent whose transcript is `file` (`agent-<id>.jsonl`).
pub fn subagent_id(file: &Path) -> Option<String> {
    let name = file.file_name()?.to_str()?;
    let id = name.strip_prefix("agent-")?.strip_suffix(".jsonl")?;
    yulius_domain::harness::valid_session_id(id).then(|| id.to_owned())
}
