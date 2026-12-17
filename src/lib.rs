//! Std-only Wikifier core. CLI and MCP both call this crate.
//! No third-party dependencies.

pub mod api;
pub mod artifacts;
pub mod cache;
mod cache_commit;
mod cycle_report;
mod daemon_svc;
mod drift;
mod ephemeral;
mod export_sigs;
mod fresh;
mod git_index;
pub mod hints;
pub mod hot_files;
pub mod jsonutil;
mod layout;
mod low_conf;
pub mod maps_out;
pub mod mcp;
pub mod mcp_compact;
pub mod mcp_groups;
pub mod parse;
mod pending_line;
mod proc;
mod project_config;
mod project_lock;
pub mod ready;
pub mod scope;
mod scope_git;
pub mod sha256;
pub mod symbols;
mod symbols_polyglot;
pub mod text_out;
pub mod timeutil;
pub mod velum;
mod wiki_files;
mod wiki_hygiene;
mod worktree;

pub use api::{
    cache_status, check_changes, health, list_paths, load_dependencies, load_dependents,
    mapped_edges, mark_green, prepare_edit, read_health, read_journal, record_change,
    session_bootstrap, suggest_next_actions, update_maps, VERSION,
};
pub use jsonutil::Json;
