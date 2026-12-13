# AGENTS.md

Entry point for any coding agent working in this repository, or using Wikifier on another tree. The day-to-day contract is `skills/run.md` (Agent Protocol v0.7, package 5.10.0) and canonical status terms live in `GLOSSARY.md`. Read `skills/run.md` before substantive work. This file says what is live, what is history, and which rules are easy to miss.

## What this program is

Wikifier is a zero-dependency, agent-to-agent codebase wiki. Agents look up a health matrix, a dependency map, and short per-file wikis instead of re-reading full sources. The human dashboard (`index.html`) is a read-only view of the same artifacts.

The program is the std-only Rust binary under `src/`. Version is `Cargo.toml` (`wikifier --version`). `wikifier.sh`, `wikifier.ps1`, and `wikifier.bat` only exec that binary. MCP is `wikifier mcp` in the same binary. `.mcp.json` launches `wikifier` with args `["mcp"]`. Older Python releases on PyPI are frozen, unsupported and not part of this repository.

`src/main.rs` and `src/mcp.rs` both call `src/api.rs`. Every call returns JSON with `success`. An operational failure is `{"success": false, "error", "error_type"}`.

## Daily loop

On this repo, or on any Wikifier-managed tree:

1. `wikifier session-bootstrap` (MCP: `session_bootstrap`). For another project, pass `--target DIR` or `WIKIFIER_PROJECT_ROOT`. A missing root is an error.
2. Act on `actions[]`. Touch 🔴 Red, then actionable 🟡 Yellow. Leave 🟢 Green alone. Leave 🟡 Initial stubs alone until you edit that file. `review_modularity` (line count, fan-in) and `changed_lines` on a content-changed Yellow file are alerts in that same list. Do not split a file because of an alert.
3. `wikifier prepare-edit <file>` before a substantial edit.
4. After the edit: `wikifier record-change "<file>" "<why>"`. Include a short subid in the reason.
5. Refresh that file's `<file>.wiki.md` only.
6. `wikifier mark-green "<file>" "<why>"`.
7. `wikifier update-maps` only for a change to the scope. A map that is behind the last commit, or older than a file edited, added or deleted on disk (committed or not, `record-change` or not), needs no call: the next lookup refreshes it and says so in `map_refreshed`.

Many files: `wikifier record-changes -r "path/or/glob=why" --only <your files> --green`.

Working in a git worktree: pass `worktree_root` (CLI `--worktree`) to read tools, and the answer describes your tree, not main. Writers refuse a worktree; record changes on main after the merge.

If the connected MCP server is still `python3 -m wikifier.mcp.server` or `wikifier-mcp`, it is a frozen older release and its handshake fails: use the CLI, and reconfigure the client to `wikifier mcp`. Pass `project_root=` only for a tree that is not the server's cwd; it is optional otherwise.

## Choosing groups

You, the agent, choose which Wikifier tool groups a project needs. Add one line for `wikifier` to the `agent-tools` block of the project's AGENTS.md: a fenced code block whose info string is `agent-tools`, in the project root the server uses (`WIKIFIER_PROJECT_ROOT`, else its working directory). The server re-reads the file when it changes and tells the client the tool list changed, so no restart is needed. `WIKIFIER_TOOLS` / `WIKIFIER_DISABLE` in the server's environment override the line, key by key. A mistake in the line is reported as a warning in the `initialize` instructions and the line is ignored.

| Group | What it is for | Turn it off when |
|---|---|---|
| `core` | bootstrap, lookups, dependencies, file wikis, `update_maps` | never: always on |
| `notes` | `record_change` and the journal: why each file changed, handoff reasons | another tool keeps the change notes (for example Trammel notes) and you do not maintain wikis |
| `health` | `check_changes`, `mark_green`, wiki verification | you only look things up and do not maintain wikis |
| `map` | import-resolution and barrel diagnostics | you are not debugging the import map (most sessions) |
| `cycles` | the import-cycle report | you are not untangling dependencies |
| `status` | repeats of bootstrap: project status, issues, the tool catalogue | almost always |

This repository has no `agent-tools` block, so it keeps every tool for dogfooding. The lines below go inside a block fenced with ```` ```agent-tools ```` in the target project.

One agent maintaining wikis (the usual case):

```text
wikifier: disable map, cycles, status
```

Lookups only:

```text
wikifier: tools core
```

## Hard rules

- `Cargo.toml` keeps an empty `[dependencies]` list. Do not add a crates.io crate, a Python package, or a Node module.
- Do not hand-edit `library.md`, `file_health.md`, `file_health.json`, or `pending_updates.md`. `update-maps` rewrites `library.md`. Health and pending change only through the commands. They take `.wikifier_staging/.lock`.
- `init` copies `index.html` only when it is missing (`--no-copy` skips it), and it does not clobber an existing path list. It also creates `exclude_patterns.txt`, empty health, pending, and library files, `.wikifier/config`, `journal/`, and `Logged_issues/` when those paths are absent. `diagnostics.html` stays in this repo. `index.v2.html` and `diagnostics.v2.html` are comparison pages and are not deployed.
- This repo's map roots are `src/` and `tests/` (`map_paths.txt`). `monitored_paths.txt` is the extra watch list for docs and `wikifier.sh`.
- The import scan is comment-masked regex, plus named JS/TS re-exports to depth 8 (`parser: "regex+reexport"`). An indented Python import is conditional. `import()` is dynamic. JS/TS resolution reads `tsconfig.json` `paths`, `package.json` `exports`, and npm `workspaces` (`*` directory globs). Rust resolves `mod`, `crate::`, `self::`, `super::`, and package or lib names from the root `Cargo.toml` and from `[workspace] members` (globs included, `-` to `_`). `crate::` stays in that file's crate (`tests/*.rs`, `src/bin/*.rs`, and each workspace member). A package or lib name points at that member's library, which is how `src/main.rs` and `tests/*.rs` show up as dependents. A name a module re-exports (`pub use`, `pub use m::*`, `pub(crate) use` inside a crate, up to four hops) also gets a `via_barrel` edge to the file that defines it, and a glob import links the names the file uses; macro-generated items, `#[path]` modules and `cfg` are not followed (`src/parse/rust_reexport.rs`). The accuracy gate is `accuracy_fixtures_match_frozen_edges` (the frozen layouts, including a Cargo crate). Do not describe the scan as a CPython `ast` walk, and do not claim it has been run on Babylon.js.
- `mark_green`, `verify_wikis`, and `heal_stubs` check Python, JS/TS, Rust, Go, C, C++, C#, and Java public names against the wiki using identifier-boundary matching. Python names come from a tokenizer (`__all__`, top-level `def`/`class`, `.pyi`). JS/TS names are exports after comments and strings are masked. Rust names are unrestricted `pub` items, `pub` methods and associated items on a public type, and trait-impl items for a public type (`pub(crate)`, `pub(super)`, `pub(self)`, and `pub(in ...)` stay out). Go checks exported uppercase `func`/method/`type`/`const`/`var` declarations; C/C++ check non-`static` top-level/namespace functions, types, typedefs/aliases, and `public:` class/struct members; C# and Java check `public` types and members (plus implicitly public interface members). Non-code files such as Markdown come back `unchecked`. Wiki lookup is the sibling `.wiki.md`, then `.md`, then `docs/wiki`, `docs`, `wiki`, `documentation`, and `.wiki`.
- `wikifier serve` binds `127.0.0.1:8787`. Do not bind port 8080.
- Do not set the project root to a parent that contains several repos.
- Git: honor hooks. Do not use `--no-verify`. Do not commit `.cursor/`, `target/`, or gitignored leftovers (`wikifier/*.pyc`, `build/`, `dist/`, `.venv-build/`).
- Do not add a new license badge or new copy that announces a public release. Leave the existing README badge as it is. The opening paragraphs of `docs/spec.md` are the original requirements note. The living rules are the Core Principles section.

## Where to look

| Need | Path |
|---|---|
| Protocol, commands, JSON shapes | `skills/run.md` |
| Module map | `CLAUDE.md` architecture section |
| Build and language table | `README.md` |
| How to add a command | `CONTRIBUTING.md`: implement in `src/api.rs`, dispatch from `src/main.rs` |
| This repo's map | `library.md` (generated), `.wikifier_staging/maps/` |
| One file | `<file>.wiki.md`, then `prepare-edit` |

`update-maps` writes `library.md` as a file tree, a Mermaid block capped at 80 edges, and the dependency table. Folder cards are `.wikifier_staging/maps/_root.json` and `maps/{prefix}/_index.json`. The cache is the text index `.wikifier_staging/wk_cache`. An empty cache can be filled from `import_cache.sqlite` via the `sqlite3` CLI, or from `import_cache.json`.

## History, leave it

These files describe earlier work, before the Rust program. They are records. Do not implement them, and do not rewrite them to sound current.

- `Findings/archive/MODULARIZATION_PLAN.md`
- `Findings/archive/SIMPLIFICATION_PLAN_AND_LOG.md`
- `Findings/` and `Findings/archive/`
- `journal/` entries from before the Rust cutover
- Released sections of `CHANGELOG.md` (Unreleased is the live note)
- The original requirements narrative at the top of `docs/spec.md`

A checkout can still contain a gitignored `wikifier/` tree, `build/`, `dist/`, and bytecode. Those files are not the program. Do not delete them unless asked.

## Tests

`cargo test`. Parser changes keep `accuracy_fixtures_match_frozen_edges` green. After source edits here, also run `wikifier check-changes` and `wikifier health --summary`.

This repo currently has Initial-stub Yellow rows for mapped files that have no wiki yet (`src/jsonutil.rs`, `src/proc.rs`, `src/scope.rs`, `src/sha256.rs`, `src/timeutil.rs`, and several `tests/*.rs`). Wiki one of those only when you edit it.

## Lookups write nothing in the project (5.7.1, zero-file un-opted-in reads 5.10.0)

A read tool on a project that has not opted in to Wikifier (no `file_health.*`, `library.md`, `pending_updates.md`, `map_paths.txt`, `monitored_paths.txt`, `journal/`, `.wikifier/`, or pre-existing cache) computes the map purely in memory (`src/ephemeral.rs`) and creates zero files or directories (`#153`) — not even `.wikifier_staging/`. `update_maps` and `init` opt a project in and write state. In `contained` layout, `init` registers only rebuildable `.wikifier/staging/` in `.git/info/exclude`, keeping `.wikifier/journal/`, `file_health.json`, `map_paths.txt`, and `*.wiki.md` Git-trackable. Every `readOnlyHint` tool is walked by `tests/lookup_writes_nothing.rs`; a new one must pass it.

## A stale map heals itself (5.8.0, uncommitted files 5.9.0)

Every reading tool (`get_dependents`, `get_dependencies`, `get_cycles`, `list_paths`, `prepare_edit`, `get_file_wiki`, `check_changes`, `health`, `validate`, `session_bootstrap`, `suggest_next_actions`, `get_resolution_diagnostics`, `get_barrel_reports`, `get_incremental_status`) refreshes a map that is behind the last commit before it answers (`src/fresh.rs`), writes only what a lookup may write, and adds `map_refreshed` (what happened and how long it took). `ready --json` says `ready` for such a map. Since 5.9.0 the same refresh runs when files changed on disk since their map rows were written, committed or not (an edit nobody recorded, a new file, a deleted one): `fresh::disk_changes` walks the scope once and compares each file's size and mtime with its row, reading no file content. `check_changes` is left out of that check because it reports those files itself. The note then reads `2 files (1 edited, 1 new) changed on disk since the map was made; refreshed it in 180 ms (2 files parsed).` and is kept on an error reply too (a lookup that fails after the refresh still says the map was refreshed). `ready --json` names such files in its summary (`2 files (1 edited, 1 new) changed since the map, the next lookup refreshes it`) and stays `ready`. Do not advise an agent to run `update_maps` for a map that is only behind a commit or a file; a new tool that answers from the map goes into `fresh::reads_map` (`src/fresh.rs`).
