//! A sandbox's Backlog (SPEC-703): things to do written down without starting a task.

use serde::{Deserialize, Serialize};

/// An item: `GET /api/sandboxes/{sid}/backlog` lists them, oldest first, and
/// `POST /api/sandboxes/{sid}/backlog` answers the one it stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklogItem {
    /// `bl_` and 16 hex digits.
    pub id: String,
    /// What is to be done (at most 2,000 characters).
    pub text: String,
    /// Who wrote it down (GitHub login, else display name).
    pub created_by: String,
    /// When (RFC 3339).
    pub created_at: String,
}

/// `POST /api/sandboxes/{sid}/backlog` body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewBacklogItem {
    /// What is to be done; trimmed, 1 to 2,000 characters.
    pub text: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_item_is_its_text_only() {
        assert!(serde_json::from_str::<NewBacklogItem>(r#"{"text":"x"}"#).is_ok());
        assert!(serde_json::from_str::<NewBacklogItem>(r#"{"text":"x","done":true}"#).is_err());
        assert!(serde_json::from_str::<NewBacklogItem>("{}").is_err());
    }
}
