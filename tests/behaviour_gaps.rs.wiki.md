# tests/behaviour_gaps.rs

**Role:** Behaviour tests for paths that previously lacked coverage.

`mcp_deadline_stops_a_blocking_call_and_lets_a_fast_call_finish` runs `wikifier mcp` with `WIKIFIER_MCP_DEADLINE_S`. A `health` call finishes. A `monitor` call returns `DeadlineExceeded`, `timed_out`, and `may_still_complete`. A value of `0` still waits at least one second.

`check_changes_cap_stops_the_pass_and_names_the_env_var` sets `WIKIFIER_CHECK_CHANGES_MAX` to 1 and expects `truncated` plus the env var in the warning. A numeric cap above the file count, and a non-numeric value, leave the pass uncapped.

`actionable_low_conf_edges_keep_conditional_and_drop_dynamic` maps a conditional import and a dynamic `import_module`. Only the conditional edge is actionable, at confidence 0.55 with reason `conditional_guard`.

`impl_items_are_checked_and_restricted_visibility_is_not` marks a Rust file green when the wiki names `pub` methods, an associated const, and a trait-impl item, and refuses when one of those names is missing or a removed name stays in backticks. `pub(crate)`, `pub(super)`, private items, and impl items on a `pub(crate)` type stay out of the check.

`workspace_members_resolve_across_crates_and_keep_crate_paths_local` builds a workspace with explicit members and a `tools/*` glob, plus an excluded package. Cross-crate `use` reaches the named member. `crate::` inside an integration test stays in that test crate.
