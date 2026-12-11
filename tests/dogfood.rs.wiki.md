# tests/dogfood.rs

**Role:** Dogfood checks against fixture trees and this repository's own sources.

`containers_are_refused_and_scoped_children_map` refuses a root that contains several child projects and still maps a scoped child. `prepare_edit_on_this_repo_lists_api_dependents` copies this repo's `Cargo.toml`, `src/`, and `tests/` into a temp root, runs `update_maps`, and checks `prepare_edit` on `src/api.rs`. The dependent set is `src/lib.rs`, `src/main.rs`, `src/mcp.rs`, `src/mcp_groups.rs`, and the test files that import `wikifier::api`: `agent_args`, `cli_surface`, `contract_gaps`, `drift_alerts`, `limit_rule`, `parity_fixes`, `protocol_v07`, `robustness`, `skip_maps`, `speed_paths`, `tool_groups`.

5.5.0: the `src/api.rs` dependents now include `src/worktree.rs`, `tests/m5_fixes.rs` and `tests/worktree_overlay.rs`.

5.6.0: the `src/api.rs` dependents also include `tests/behaviour_gaps.rs`, `tests/cache_and_artifacts.rs`, `tests/compact_replies.rs`, `tests/dogfood.rs`, `tests/parity.rs` and `tests/rust_reexports.rs`, which reach `api.rs` through `pub use api::{...}` in `src/lib.rs`.

5.8.0: the `src/api.rs` dependents also include `tests/fresh_map.rs`.

5.9.0: the `src/api.rs` dependents also include `tests/disk_changes.rs`.
