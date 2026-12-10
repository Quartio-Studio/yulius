//! HTTP API request and response DTOs (docs/api.md, SPEC-002 §7.9).
//!
//! One submodule per area. Timestamps are RFC 3339 UTC strings; identifiers are opaque strings.

pub mod admin;
pub mod analytics;
pub mod auth;
pub mod automations;
pub mod backlog;
pub mod cd;
pub mod ci;
pub mod commands;
pub mod common;
pub mod digest;
pub mod files;
pub mod git;
pub mod guests;
pub mod handoffs;
pub mod intake;
pub mod leftovers;
pub mod mcp;
pub mod migration;
pub mod notes;
pub mod notices;
pub mod sandboxes;
pub mod secrets;
pub mod sessions;
pub mod shells;
pub mod skills;
pub mod stages;
pub mod status;
pub mod tasks;
pub mod telegram;
pub mod updates;
pub mod variables;
pub mod watches;
pub mod workflows;
