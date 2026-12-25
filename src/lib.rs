//! Std-only Wikifier core. CLI and MCP both call this crate.
//! No third-party dependencies.

pub mod api;
pub mod artifacts;
pub mod cache;
mod cache_commit;
mod confinement;
mod cycle_report;
mod daemon_pid;
mod daemon_svc;
mod drift;
mod drift_diff;
mod ephemeral;
mod export_sigs;
pub mod fence;
mod fresh;
mod git_autocrlf;
mod git_index;
mod glob;
pub mod hints;
pub mod hot_files;
mod journal_io;
pub mod jsonutil;
mod layout;
mod low_conf;
pub mod maps_out;
pub mod mcp;
pub mod mcp_compact;
pub mod mcp_groups;
pub mod parse;
mod pending_line;
pub mod proc;
mod project_config;
mod project_lock;
pub mod ready;
pub mod redact;
mod redact_pem;
mod redact_url;
pub mod root_guard;
pub mod scope;
mod scope_git;
mod serve_http;
pub mod sha256;
pub mod symbols;
mod symbols_js;
mod symbols_polyglot;
pub mod text_out;
pub mod timeutil;
pub mod velum;
pub mod warm;
mod wiki_files;
mod wiki_hygiene;
mod worktree;

pub use api::{
    cache_status, check_changes, health, list_paths, load_dependencies, load_dependents,
    mapped_edges, mark_green, prepare_edit, read_health, read_journal, record_change,
    session_bootstrap, suggest_next_actions, update_maps, VERSION,
};
pub use jsonutil::Json;
