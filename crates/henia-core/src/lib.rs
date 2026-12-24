//! Henia core: sessions, the agent loop, tools, permissions, storage and the local server.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

pub mod acp;
mod acp_v2;
pub mod agent;
mod agent_media;
pub(crate) mod agent_signin;
pub mod agents;
pub mod app;
pub mod app_eyes;
pub mod app_logs;
pub(crate) mod apps;
pub mod attachments;
pub mod attempts;
pub mod auto;
pub mod board;
pub mod branches;
pub mod bridge;
pub mod browser;
pub mod budget;
pub mod camera;
pub mod card;
pub mod catalog;
pub mod checkpoints;
pub mod clock;
pub mod compare;
pub mod computer;
pub mod cron;
pub mod data;
pub mod delegate;
pub(crate) mod deletion;
pub mod diagnostics;
pub mod engines;
mod event_hook;
pub(crate) mod events;
pub(crate) mod evidence;
pub(crate) mod evidence_command;
mod footprint;
pub mod gate;
pub mod generate;
pub mod github;
pub mod groups;
pub mod hardware;
pub(crate) mod history;
pub mod hooks;
pub mod inventory;
pub mod knowledge;
mod leftovers;
pub mod mcp;
pub mod mcp_icon;
mod mcp_protocol;
pub mod mdns;
pub mod media;
pub mod memory;
pub mod merge_queue;
pub mod meters;
pub mod mqtt;
pub mod network;
pub mod oauth;
pub mod office_update;
pub mod permissions;
pub mod plot;
pub mod pool;
pub mod process;
pub(crate) mod promises;
pub mod prompt;
pub(crate) mod pull_request;
pub(crate) mod push;
pub(crate) mod quality;
pub(crate) mod questions;
pub mod relocate;
pub mod remote;
mod removal;
pub mod research;
mod resource;
pub mod review;
pub mod rules;
pub mod safe_git;
pub mod sandbox;
pub mod schedule;
pub mod search;
mod second_opinion;
pub mod serial;
pub mod server;
pub mod skills;
mod space_runtime;
pub(crate) mod spaces;
pub mod ssh_space;
pub mod store;
pub mod styles;
pub mod support;
pub(crate) mod support_diagnostics;
pub(crate) mod targets;
pub mod telemetry;
pub mod toolchains;
pub mod tools;
pub mod usage;
pub mod vault;
pub mod visual;
pub mod wait;
pub mod web;
pub mod workspace;

pub use app::{App, Starting};

/// Locks a mutex, ignoring poisoning: the guarded data stays usable after a panic elsewhere.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
