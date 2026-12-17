# src/lib.rs

**Role:** Crate root for the std-only Wikifier core.

Public modules are `api`, `artifacts`, `cache`, `hints`, `hot_files`, `jsonutil`, `maps_out`, `mcp`, `mcp_groups` (MCP tool groups and their switches), `mcp_compact` (compact default MCP replies), `parse`, `ready`, `scope`, `sha256`, `symbols`, `text_out`, `timeutil`, and `velum` (verbatim embedded Velum core subset). `project_lock`, `cache_commit`, `cycle_report`, `daemon_svc`, `drift` (modularity alerts and changed-line ranges), `project_config` (`.wikifier/config` thresholds and intervals), `low_conf`, `pending_line`, `wiki_files`, and `proc` stay private. Re-exported names: `cache_status`, `check_changes`, `health`, `list_paths`, `load_dependencies`, `load_dependents`, `mapped_edges`, `mark_green`, `prepare_edit`, `read_health`, `read_journal`, `record_change`, `session_bootstrap`, `suggest_next_actions`, `update_maps`, `VERSION`, and `Json`.

5.5.0: adds the private `worktree` module.

5.6.0: adds the private `export_sigs` module (Rust export entries between map runs).

5.8.0: adds the private `fresh` module (is the map behind the last commit, and which tools read the map).

5.9.0: no new module; `fresh` gains `disk_changes` and `DiskChanges`.
