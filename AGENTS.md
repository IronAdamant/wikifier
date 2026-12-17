# AGENTS.md

Single-file entry point for any AI coding agent working **in** this repository or **using** Wikifier on another project. The day-to-day operational contract is [`skills/run.md`](skills/run.md) (Agent Protocol v0.7, package 5.10.0) and canonical status terms live in [`GLOSSARY.md`](GLOSSARY.md). Read `skills/run.md` before substantive work.

## Purpose & single-owner role in the IronAdamant suite

Wikifier is the suite's **zero-dependency, agent-to-agent codebase wiki, import-dependency graph, file health matrix, and semantic change journal**. Agents query the health matrix, dependency edges, and per-file `*.wiki.md` notes instead of re-reading full sources. The local HTML dashboard (`index.html`, served on `127.0.0.1:8787`) is strictly a read-only human viewer.

- **Owns:** File-level import/re-export dependency graphs, cycle detection, per-file `*.wiki.md` symbol-verified health (`🟢 Green` / `🟡 Yellow` / `🔴 Red`), semantic change journals (`why_file`, `search_journal`), modularity alerts, and wiki documentation hygiene/entropy checks.
- **Does NOT own:** Full-text/BM25/HNSW code search or symbol call references (Stele Context), test impact selection or risk tiers (Chisel), or multi-file implementation plans / sandboxed verification (Trammel).
- The product is the std-only Rust binary under `src/` (`wikifier --version`, MCP via `wikifier mcp`). `wikifier.sh`, `wikifier.ps1`, and `wikifier.bat` only exec that binary. `.mcp.json` launches `wikifier` with `["mcp"]`. Older Python releases on PyPI are frozen, unsupported, and not part of this repository.

## Module & file architecture map

Pipeline: **scan → parse → resolve → cache → health → artifacts**. `src/main.rs` (CLI) and `src/mcp.rs` (stdio MCP) both dispatch into `src/api.rs`. Every call returns JSON with `"success": true|false` (operational failures return `{"success": false, "error", "error_type"}`).

| Path | Responsibility |
|---|---|
| `src/lib.rs`, `src/main.rs`, `src/api.rs` | Crate root, CLI dispatch, and core library API (`session_bootstrap`, `prepare_edit`, `check_changes`, `record_change`/`record_changes`, `mark_green`, `heal_stubs`, `verify_wikis`, `update_maps`, `dependency_report`, `load_dependents`, `cycles`, `init_project`, `serve_loop`, `monitor_loop`, `daemon_ctl`) |
| `src/mcp.rs`, `src/mcp_groups.rs`, `src/mcp_compact.rs`, `src/hints.rs` | Stdio JSON-RPC MCP server (`isError` tracks `success: false`), 32 tools across 6 groups (`AGENTS.md` / `GEMINI.md` fallback + `WIKIFIER_TOOLS`/`WIKIFIER_DISABLE`), compact reply capping, Mem-Harness prefix/disabled-tool-aware hints |
| `src/layout.rs` | `contained` (`.wikifier/`) vs legacy `root` layout resolution; registers untracked Wikifier state in `.git/info/exclude` without modifying `.gitignore` so `init` and refreshes leave `git status` clean |
| `src/ephemeral.rs` | Pure in-memory dependency map for un-opted-in repositories (zero files/dirs created on read lookups) |
| `src/fresh.rs`, `src/ready.rs` | Self-healing freshness check against `.git/HEAD` (`git --no-optional-locks diff --name-only`) and disk size/mtime (`fresh::disk_changes`), `map_refreshed` attachment, `wikifier ready --json` (including `behind_commits` and `analysed_at`) |
| `src/hot_files.rs` | Cross-branch contention report (`hot_files` / `wikifier hot-files`): files changed across multiple live git branches combined with change-journal hits |
| `src/scope.rs`, `src/git_index.rs`, `src/parse.rs`, `src/parse/rust_reexport.rs`, `src/export_sigs.rs` | Root/scope/container detection (`map_paths.txt` + all git-tracked source folders via `.git/index`, `monitored_paths.txt`, `exclude_patterns.txt`), comment-masked regex import scanners (Python, JS/TS, Rust, Go, C/C++, C#, Java), JS/TS barrel resolution (depth 8), Rust `pub use`/`pub(crate) use`/glob re-exports (depth 4) |
| `src/symbols.rs`, `src/symbols_polyglot.rs` | Public symbol extraction (Python, JS/TS, Rust, Go, C, C++, C#, Java) and identifier-boundary `wiki_verdict()` matching |
| `src/wiki_hygiene.rs` | Wiki lints (`#188` `unescaped_table_pipe`, cross-wiki word 5-gram Jaccard `cross_wiki_duplication`) and `#18` 6-entropy-vector summary (`rot`, `bleed`, `leak`, `sprawl`, `decay`, `scar_tissue`) |
| `src/cache.rs`, `src/cache_commit.rs` | Derived text cache `.wikifier_staging/wk_cache` (`sizes.tsv`, atomic rename, size/mtime skip) |
| `src/velum/crypto.rs`, `src/sha256.rs` | Verbatim embedded Velum core subset (`crypto.rs`, pinned by `tests/velum_copy.rs` and `velum embed-check`) backing `sha256::*` content identity helpers |
| `src/artifacts.rs`, `src/maps_out.rs`, `src/drift.rs`, `src/project_config.rs` | `file_health.json` (v2) / `file_health.md`, `pending_updates.md`, `journal/`, `library.md` + folder cards, changed-line diffs & modularity alerts, `.wikifier/config` |
| `src/worktree.rs`, `src/project_lock.rs` | Git worktree read overlay (`.wikifier_staging/overlays/<hash>/`, writers fail with `WorktreeReadOnly`), re-entrant advisory lock `.wikifier_staging/.lock` |
| `tests/section2_evolution.rs`, `tests/lookup_writes_nothing.rs`, `tests/cli_surface.rs`, `tests/tool_groups.rs`, `tests/no_legacy.rs`, `tests/dogfood.rs`, `tests/round6.rs` | Regression suites for hygiene/entropy/layout features, read-side non-creation, doc version parity, `agent-tools` parsing, legacy prohibition, speed floor, self-dogfooding, and Round 6 features |

## Hard invariants (never violate)

1. **Zero third-party crates:** `Cargo.toml` keeps `[dependencies]` empty (`Cargo.lock` contains strictly 1 package `wikifier`). Never add a crates.io crate, Python package, or Node module dependency.
2. **Zero-pollution un-opted-in reads (`#153`, 5.10.0):** A read tool on a project that has not opted in (no `file_health.*`, `library.md`, `pending_updates.md`, `map_paths.txt`, `monitored_paths.txt`, `journal/`, `.wikifier/`, or pre-existing cache) MUST compute the map purely in memory (`src/ephemeral.rs`) and create zero files or directories — not even `.wikifier_staging/`. Every `readOnlyHint` tool is verified by `tests/lookup_writes_nothing.rs`.
3. **Clean git tree (`src/layout.rs`):** `init` and refreshes register untracked Wikifier state in `.git/info/exclude` without modifying `.gitignore`, so `git status` stays clean. Read-only lookups never overwrite git-tracked documents.
4. **Lock-free read-only `git` spawns (`#144`):** Every read-only `git` invocation in `src/` MUST pass `--no-optional-locks` and `GIT_OPTIONAL_LOCKS=0`.
5. **Doc & version parity (`tests/cli_surface.rs`, `tests/tool_groups.rs`):**
   - `Cargo.toml`, `Cargo.lock`, `npm/*/package.json`, `skills/run.md`, `AGENTS.md` (`package 5.10.0)`), `CLAUDE.md`, `README.md` (`releases/download/v5.10.0/`), and `CHANGELOG.md` MUST agree on the exact crate version.
   - `GLOSSARY.md` MUST retain all canonical status, readiness, layout, hygiene, and entropy terms checked by `tests/section2_evolution.rs`.
   - This repository dogfoods all 31 MCP tools: **do NOT add a top-level ```` ```agent-tools ```` block to this file** (`tests/tool_groups.rs` asserts `AgentTools::parse` returns `found == false` while containing the text example `wikifier: disable map, cycles, status`).
6. **Generated artifacts & parser contract:**
   - Never hand-edit `library.md`, `file_health.md`, `file_health.json`, or `pending_updates.md` — mutate only through Wikifier commands (which hold `.wikifier_staging/.lock`).
   - This repo's map roots are `src/` and `tests/` (`map_paths.txt`); `monitored_paths.txt` watches docs and `wikifier.sh`.
   - Import scanning is comment-masked regex + JS/TS re-exports (depth 8) + Rust re-exports (depth 4, `src/parse/rust_reexport.rs`), guarded by `accuracy_fixtures_match_frozen_edges`. Do not describe it as a CPython `ast` walk or claim Babylon.js runs.
   - `init` deploys only `index.html` (`--no-copy` skips); `diagnostics.html`, `index.v2.html`, and `diagnostics.v2.html` stay repo-only.
   - `wikifier serve` binds `127.0.0.1:8787` (never port 8080). Never point project root at a container holding multiple repos.
   - Leave the existing README badges intact; honor Git hooks (never `--no-verify`).

## Core verification, hygiene & layout features (`v5.10.0`+)

- **Hardened `heal_stubs` / `list_healable_stubs`:** Evaluates stubs through `public_symbols()` and `wiki_verdict()` (identifier-boundary token matching, never substring `wiki.contains(sym)`). Verified stubs persist `source_hash`, `public_symbols`, `wiki_hash`, `source_mtime_ns`, and `drift::save_baseline`, and clear `pending_updates.md`. Missing symbols leave the file `Initial stub`; languages without an extractor record `unchecked`.
- **Polyglot public symbol extractors (`src/symbols_polyglot.rs`):** Python (tokenizer: `__all__`, top-level `def`/`class`, `.pyi`), JS/TS (exports after masking), Rust (unrestricted `pub` items/methods/trait-impls; excludes `pub(crate)`/`pub(super)`/`pub(self)`/`pub(in ...)`), Go (exported uppercase `func`/method/`type`/`const`/`var`), C/C++ (non-`static` functions/types/typedefs/`public:` members), C# and Java (`public` types/members + interface members). Wiki lookup order: sibling `.wiki.md`, `.md`, `docs/wiki`, `docs`, `wiki`, `documentation`, `.wiki`.
- **Wiki hygiene lints & `#18` entropy (`src/wiki_hygiene.rs`):** `verify_wikis` checks `table_pipe_issues` (`unescaped_table_pipe`, fails verification when unescaped `|` breaks Markdown tables), cross-wiki word 5-gram Jaccard duplication (`duplicates`, `duplicate_count`, `cross_wiki_duplication`), and optional `--entropy` / `entropy: true` returning `entropy.vectors.{rot, bleed, leak, sprawl, decay, scar_tissue}` with `{count, status, oracle, signals}`.
- **AGY compatibility:** `src/mcp.rs` falls back to `GEMINI.md` when `AGENTS.md` is absent for `agent-tools` config; `record-changes` ignores `.agents/` and `.gemini/` state folders.

## Daily loop & self-healing freshness

On this repo or any Wikifier-managed tree:

1. `wikifier session-bootstrap` (MCP: `session_bootstrap`; pass `--target DIR` or `WIKIFIER_PROJECT_ROOT` for external repos).
2. Act on `actions[]`: touch 🔴 Red, then actionable 🟡 Yellow; leave 🟢 Green and untouched 🟡 Initial stubs alone. `review_modularity` and `changed_lines` are review alerts — do not split a file solely for an alert.
3. `wikifier prepare-edit <file>` before substantial edits.
4. After edits: `wikifier record-change "<file>" "<why>"` (include a short subid). Many files: `wikifier record-changes -r "path/or/glob=why" --only <your files> --green`.
5. Refresh only `<file>.wiki.md`, then run `wikifier mark-green "<file>" "<why>"`.
6. **Stale maps heal automatically (`5.8`–`5.9`):** Every map-reading tool (`fresh::reads_map` in `src/fresh.rs`: `get_dependents`, `get_dependencies`, `get_cycles`, `list_paths`, `prepare_edit`, `get_file_wiki`, `check_changes`, `health`, `validate`, `session_bootstrap`, `suggest_next_actions`, `get_resolution_diagnostics`, `get_barrel_reports`, `get_incremental_status`) refreshes behind-HEAD commits and disk changes (`fresh::disk_changes`, skipped by `check_changes`) before answering and sets `map_refreshed` (even on error replies). Call `update-maps` only when changing scope. Any new map-reading tool MUST be registered in `fresh::reads_map`.
7. **Git worktrees:** Pass `worktree_root` (CLI `--worktree`) to read tools; writers refuse worktrees (`WorktreeReadOnly`) — record changes on main after merging.

## Choosing groups

Agents choose a target project's MCP groups by adding a `wikifier:` line to the `agent-tools` fenced block in the project's root `AGENTS.md` (or `GEMINI.md` fallback). `WIKIFIER_TOOLS` / `WIKIFIER_DISABLE` override matching keys; edits live-reload via `notifications/tools/list_changed`.

| Group | What it is for | Turn it off when |
|---|---|---|
| `core` | bootstrap, lookups, dependencies, file wikis, `update_maps` | never: always on |
| `notes` | `record_change` and the journal: why each file changed, handoff reasons | another tool keeps change notes and you do not maintain wikis |
| `health` | `check_changes`, `mark_green`, wiki verification, stub healing | you only look things up and do not maintain wikis |
| `map` | import-resolution and barrel diagnostics | you are not debugging the import map (most sessions) |
| `cycles` | the import-cycle report | you are not untangling dependencies |
| `status` | repeats of bootstrap: project status, issues, tool catalogue | almost always |

This repository has no `agent-tools` block so it keeps all 32 tools for dogfooding. Put these lines inside a ```` ```agent-tools ```` block in a target project:

One agent maintaining wikis (usual case):

```text
wikifier: disable map, cycles, status
```

Lookups only:

```text
wikifier: tools core
```

## Build, lint & test commands

```bash
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked
```

Parser changes must keep `accuracy_fixtures_match_frozen_edges` green. After source edits in this repo, also run `wikifier check-changes` and `wikifier health --summary`.

## History & safety gotchas

- **Historical files (do not rewrite or implement):** `Findings/`, `Findings/archive/MODULARIZATION_PLAN.md`, `Findings/archive/SIMPLIFICATION_PLAN_AND_LOG.md`, pre-Rust `journal/` entries, released sections of `CHANGELOG.md`, and the opening requirements narrative of `docs/spec.md` (living rules are under Core Principles).
- **Initial-stub files in this repo:** `src/jsonutil.rs`, `src/proc.rs`, `src/scope.rs`, `src/sha256.rs`, `src/timeutil.rs`, and several `tests/*.rs` are intentionally Initial-stub Yellow; wiki one only when you edit it.
- **Gitignored leftovers:** A checkout may contain gitignored `wikifier/`, `build/`, `dist/`, or bytecode — do not commit or delete them unless asked.
- **Legacy MCP warning:** If a client still launches `python3 -m wikifier.mcp.server` or `wikifier-mcp`, reconfigure it to `wikifier mcp`.
