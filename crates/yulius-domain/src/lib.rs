//! Deterministic Yulius domain: identifiers, permissions, task and attempt state machines,
//! subscription pool policy, capacity forecast and API prices, documentation-format validation, the default
//! workflow file format, schedules, delivery profiles, instance updates, the secrets vault's
//! rules, Yulius-run CI, which connection gives way at a full relay, numbered records, secret
//! redaction of transcripts, what starts an agent run (session mode, planned files), the stages
//! measured of tasks, CI and CD, the Claude Code versions Yulius installs, and the resource limits
//! sized from the host.
//!
//! This crate performs no I/O and reads no clock or environment. Callers inject time as
//! [`time::Timestamp`] values and identifiers as already-generated strings.

pub mod agent_cli;
pub mod agent_endpoint;
pub mod asari;
pub mod auto_choice;
pub mod automation_format;
pub mod billing;
pub mod branch_policy;
pub mod briefing;
pub mod capacity;
pub mod cd;
pub mod ci;
pub mod commands;
pub mod connection_health;
pub mod connections;
pub mod context_full;
pub mod cron;
pub mod delivery;
pub mod disk;
pub mod follow_up;
pub mod harness;
pub mod ids;
pub mod intake;
pub mod launch;
pub mod leftovers;
pub mod limits;
pub mod merge_queue;
pub mod notice;
pub mod notify;
pub mod numbering;
pub mod permission;
pub mod pricing;
pub mod rebalance;
pub mod redact;
pub mod request;
pub mod resources;
pub mod review;
pub mod rollback;
pub mod rotation;
pub mod rule;
pub mod scope;
pub mod spec_format;
pub mod stages;
pub mod staging;
pub mod staging_gate;
pub mod steps;
pub mod sweep;
pub mod task;
pub mod task_access;
pub mod time;
pub mod update;
pub mod usage;
pub mod vault;
pub mod watch;
pub mod workflow_format;
