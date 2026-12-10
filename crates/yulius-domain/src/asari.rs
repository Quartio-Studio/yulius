//! Asari AI (SPEC-704, ADR-0489): open-weight models behind an Anthropic-compatible route, run in
//! Claude Code. A run is authenticated by the project's agent secret [`KEY_SECRET`], which reaches
//! the agent only as its placeholder; Yulius's egress proxy puts the value into requests to
//! [`API_HOST`] alone. Every constant is from Asari's documentation (`docs.asari.ai`,
//! 2026-12-10): the API reference's base URL and the Claude Code integration's settings.

/// The provider's name as people read it.
pub const NAME: &str = "Asari AI";

/// The host of Asari's serving API, the one host a person binds [`KEY_SECRET`] to.
pub const API_HOST: &str = "api.asari.ai";

/// Claude Code's `ANTHROPIC_BASE_URL` for Asari: the serving API's Anthropic Messages route.
pub const ANTHROPIC_BASE_URL: &str = "https://api.asari.ai/api/v1/serving/anthropic";

/// The agent secret holding the project's Asari API key.
pub const KEY_SECRET: &str = "ASARI_API_KEY";

/// The placeholder of [`KEY_SECRET`] an Asari run names as its key: the egress proxy replaces it in
/// requests to [`API_HOST`] alone.
#[must_use]
pub fn key_placeholder() -> String {
    format!("{}{KEY_SECRET}", crate::vault::PLACEHOLDER_PREFIX)
}

/// A model Asari serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Model {
    /// The id requests name.
    pub id: &'static str,
    /// The name people read.
    pub name: &'static str,
}

/// The models Asari's catalog lists (its models page and `GET /models`, 2026-12-10). Asari's fast
/// mode is a request tier, not a model, and is not offered on these yet.
pub const MODELS: [Model; 1] = [Model {
    id: "deepseek-v4.1-flash-1017",
    name: "DeepSeek V4.1 Flash",
}];

/// The Asari model `id` names (surrounding spaces ignored, as for every model id), if any.
#[must_use]
pub fn model(id: &str) -> Option<&'static Model> {
    let id = id.trim();
    MODELS.iter().find(|model| model.id == id)
}

/// Whether a run of `model` goes to Asari.
#[must_use]
pub fn runs_on_asari(model: Option<&str>) -> bool {
    model.and_then(self::model).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SPEC-704 ASR-001: only the catalog's exact ids are Asari's; no Fast variant is guessed.
    #[test]
    fn only_the_catalogs_ids_are_asari_models() {
        assert_eq!(
            model("deepseek-v4.1-flash-1017").map(|m| m.name),
            Some("DeepSeek V4.1 Flash")
        );
        assert!(runs_on_asari(Some(" deepseek-v4.1-flash-1017")));
        for other in [
            "deepseek-v4.1-flash-fast",
            "deepseek-v4.1-flash",
            "DEEPSEEK-V4.1-FLASH-1017",
            "claude-opus-5-5",
            "",
        ] {
            assert!(!runs_on_asari(Some(other)), "{other}");
        }
        assert!(!runs_on_asari(None));
        assert_eq!(key_placeholder(), "yulius-secret-ASARI_API_KEY");
        assert!(ANTHROPIC_BASE_URL.starts_with(&format!("https://{API_HOST}/")));
    }
}
