//! Application errors mapped to API error codes.

/// A use-case failure. Messages never contain secrets.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppError {
    /// No valid session or token.
    #[error("authentication required")]
    Unauthenticated,
    /// Authenticated but not allowed.
    #[error("{0}")]
    Forbidden(String),
    /// A cookie session's write without the session's CSRF token. Its own code tells a page that
    /// its token is stale (another tab signed in again) and can be read again (SPEC-337 CSR-001).
    #[error("missing or invalid CSRF token")]
    CsrfInvalid,
    /// Missing or invisible object.
    #[error("not found")]
    NotFound,
    /// State changed concurrently or the request conflicts with current state.
    #[error("{0}")]
    Conflict(String),
    /// Invalid input.
    #[error("{0}")]
    Invalid(String),
    /// A capacity bound was reached.
    #[error("{0}")]
    Capacity(String),
    /// An agent cannot start: no Claude account is usable (SPEC-246 CLA-002). The message says
    /// who connects one and where.
    #[error("{0}")]
    AccountRequired(String),
    /// A task on an Asari AI model cannot start: the project's agent secret `ASARI_API_KEY` is
    /// missing or not bound to Asari's API host (SPEC-704 ASR-004). The message says what to set
    /// up and where.
    #[error("{0}")]
    AsariKeyRequired(String),
    /// GitHub, a provider or another dependency failed.
    #[error("{0}")]
    Upstream(String),
    /// Unexpected internal failure (details are logged, not returned).
    #[error("internal error: {0}")]
    Internal(String),
}

impl AppError {
    /// Stable API error code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden(_) => "forbidden",
            Self::CsrfInvalid => "csrf_invalid",
            Self::NotFound => "not_found",
            Self::Conflict(_) => "conflict",
            Self::Invalid(_) => "invalid",
            Self::Capacity(_) => "capacity",
            Self::AccountRequired(_) => "claude_account_required",
            Self::AsariKeyRequired(_) => "asari_key_required",
            Self::Upstream(_) => "upstream",
            Self::Internal(_) => "internal",
        }
    }

    /// Message safe to return to clients.
    #[must_use]
    pub fn public_message(&self) -> String {
        match self {
            Self::Internal(_) => "internal error".to_owned(),
            other => other.to_string(),
        }
    }

    /// Shorthand for an internal error from any displayable cause.
    pub fn internal(cause: impl std::fmt::Display) -> Self {
        Self::Internal(cause.to_string())
    }
}

/// Result alias for application operations.
pub type AppResult<T> = Result<T, AppError>;
