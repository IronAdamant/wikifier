# Wikifier

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)
[![GitHub Stars](https://img.shields.io/github/stars/IronAdamant/wikifier?style=social)](https://github.com/IronAdamant/wikifier/stargazers)

**A zero-dependency codebase wiki for AI coding agents.** Wikifier keeps a small, queryable map of a project: a dependency graph, a health matrix that says which file notes are current, short per-file wiki notes, and a journal of why each file changed. An agent asks "who imports this file?" or "what changed since the last session, and why?" and gets a few hundred bytes of JSON instead of re-reading sources.

It is one std-only Rust binary (empty `[dependencies]`) with a CLI and an MCP server (`wikifier mcp`). Agents keep the map current as they work. A small HTML dashboard exists for humans, but the product is the agent loop, not a docs site.

## Install

Download a binary from the [GitHub releases](https://github.com/IronAdamant/wikifier/releases). Each `v*.*.*` release has these archives and a `SHA256SUMS` file:

| Platform | Archive |
|---|---|
| Linux x86_64 | `wikifier-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| macOS Apple silicon | `wikifier-<version>-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `wikifier-<version>-x86_64-apple-darwin.tar.gz` |
| Windows x86_64 | `wikifier-<version>-x86_64-pc-windows-msvc.zip` |

Check `SHA256SUMS`, unpack, and put `wikifier` (`wikifier.exe` on Windows) on your `PATH`:

```bash
# Linux x86_64, 5.10.0
curl -fsSL -O https://github.com/IronAdamant/wikifier/releases/download/v5.10.0/SHA256SUMS
curl -fsSL -O https://github.com/IronAdamant/wikifier/releases/download/v5.10.0/wikifier-5.10.0-x86_64-unknown-linux-gnu.tar.gz
sha256sum --check --ignore-missing SHA256SUMS
tar -xzf wikifier-5.10.0-x86_64-unknown-linux-gnu.tar.gz
./wikifier --version
```

Or build from source (Rust 1.83 or newer):

```bash
git clone https://github.com/IronAdamant/wikifier
cd wikifier
cargo build --release
./target/release/wikifier --version
```

Or install from npm (Linux x86_64, macOS, Windows x86_64; Node 18 or newer). The launcher runs the same release binary, which comes in a platform package npm picks for you:

```bash
npm install -g @iron_adamant/wikifier
wikifier --version
```

`wikifier.sh`, `wikifier.ps1`, and `wikifier.bat` run that build from a checkout (`WIKIFIER_BIN` overrides the path). This program is the Rust binary; older Python releases still on PyPI are frozen, unsupported and not part of this repository.

## Connect an agent (MCP)

The server speaks newline-delimited JSON-RPC on stdio. With Claude Code:

```bash
claude mcp add wikifier -- wikifier mcp
```

Or add it to a project's `.mcp.json`:

```json
{
  "mcpServers": {
    "wikifier": { "command": "wikifier", "args": ["mcp"] }
  }
}
```

No tool requires `project_root`: without it the server uses its working directory (set `WIKIFIER_PROJECT_ROOT` to change that), and a blank or wrong root fails with a message naming what was used. Pass `project_root` (an absolute path) only for a tree other than the server's own. The first read call builds the map when there is none. In a project that has not opted in (no `library.md`, `file_health.*`, `map_paths.txt` or `.wikifier/` in its root) read lookups build an in-memory map without creating `.wikifier_staging/` or any other files on disk and say so in `map_note`; `update_maps` writes the documents; a file the map does not cover answers "not in the map (scope: ...)" instead of an empty list, and `update_maps` names source folders that `map_paths.txt` leaves out (add them with `add_uncovered: true`). `wikifier ready --json` prints one line saying whether the map is ready; a map that is behind the last commit counts as ready, because every reading tool refreshes it before it answers (the reply says so in `map_refreshed`, with the time it took), and a commit that changed no file the map is made from does not count as behind. At a merge, `record_changes` with `since: "<base>..HEAD"` and `from_commits: true` records why every changed file changed, using the commit subjects. A call with a missing argument or an unknown file fails with a message that names the fix, and a failed call sets `isError`. To keep replies small, MCP `session_bootstrap` lists at most 100 files unless you pass `limit` (`files_total` gives the full count), the tools whose replies grow with the repository answer compactly, and every cap follows one rule: no `limit` is the tool's default, `limit: 0` is everything (the same as `full: true`), `limit: N` is at most N; and `update_maps` leaves out the edge list unless you pass `edges: true`. Then give the agent the short prompt in [`skills/run.md`](skills/run.md#paste-into-new-sessions). Any agent that can run shell commands can use the CLI instead: the daily tools have twins such as `wikifier session-bootstrap`, `prepare-edit`, and `record-change` that print the same JSON (the mapping is in `skills/run.md`).

### Tool groups

The 31 MCP tools are in six groups. The agent picks the groups a project needs with one line in the project's AGENTS.md (see Choosing groups below); an operator can override that in the MCP client's `env` block. The CLI is not affected. `WIKIFIER_TOOLS` is an allowlist and `WIKIFIER_DISABLE` hides groups or single tools after it; both take comma-separated group or tool names, ignore case and spaces, and `WIKIFIER_TOOLS` also accepts `all`. With neither set, the listing is exactly what it was; `initialize` always advertises `tools.listChanged`, so an edit to the AGENTS.md block takes effect without a restart. A block inside another fenced block (a docs example) is ignored. An unknown name, or `core` or one of its tools in `WIKIFIER_DISABLE`, stops the server with exit code 2 and a one-line message, so a mistake shows up as a failed server. An empty value counts as unset. A switched-off tool, if called, returns `isError` naming the switch to change.

| Group | Tools | Overlaps with |
|---|---|---|
| `core` (always on) | `session_bootstrap`, `prepare_edit`, `get_dependencies`, `get_dependents`, `get_file_wiki`, `list_paths`, `suggest_next_actions`, `update_maps` | — |
| `notes` | `record_change`, `record_changes`, `record_deletion`, `search_journal`, `why_file`, `journal` | Trammel notes (`add_note`) |
| `health` | `check_changes`, `mark_green`, `verify_wikis`, `health`, `validate`, `list_healable_stubs`, `heal_stubs`, `seed_source_content_hashes` | — |
| `map` | `get_resolution_diagnostics`, `get_barrel_reports`, `get_incremental_status` | — |
| `cycles` | `get_cycles` | — |
| `status` | `list_core_tools`, `get_project_status`, `get_current_project_root`, `issues`, `get_files_needing_attention` | — |

`tools/list` is 23.8 KB with every group on. The recommended lean setting keeps the whole daily loop and drops the diagnostics and the tools that repeat bootstrap: 22 tools, 17.5 KB.

```json
"env": {"WIKIFIER_DISABLE": "map,cycles,status"}
```

`WIKIFIER_TOOLS=core` alone is 8 tools and 7.2 KB, for an agent that only looks things up. Turning `notes` off also turns off `record_change`, which marks a file for its wiki refresh, so keep `notes` on unless another tool records the changes.

### Choosing groups

You, the agent, choose which Wikifier tool groups a project needs. Add one line for `wikifier` to the `agent-tools` block of the project's AGENTS.md: a fenced code block whose info string is `agent-tools`, in the project root the server uses (`WIKIFIER_PROJECT_ROOT`, else its working directory). The server re-reads the file when it changes and tells the client the tool list changed, so no restart is needed. `WIKIFIER_TOOLS` / `WIKIFIER_DISABLE` in the server's environment override the line, key by key. A mistake in the line is reported as a warning in the `initialize` instructions and the line is ignored.

| Group | What it is for | Turn it off when |
|---|---|---|
| `core` | bootstrap, lookups, dependencies, file wikis, `update_maps` | never: always on |
| `notes` | `record_change` and the journal: why each file changed, handoff reasons | another tool keeps the change notes (for example Trammel notes) and you do not maintain wikis |
| `health` | `check_changes`, `mark_green`, wiki verification | you only look things up and do not maintain wikis |
| `map` | import-resolution and barrel diagnostics | you are not debugging the import map (most sessions) |
| `cycles` | the import-cycle report | you are not untangling dependencies |
| `status` | repeats of bootstrap: project status, issues, the tool catalogue | almost always |

One agent maintaining wikis (the usual case):

```agent-tools
wikifier: disable map, cycles, status
```

Lookups only:

```agent-tools
wikifier: tools core
```

### When Wikifier beats grep

| Before you... | Call | Why not grep |
|---|---|---|
| change a struct, trait, enum, signature or export | `get_dependents` | every importer from resolved imports: Rust `mod` / `crate::` / `super::` / glob imports and `pub use` re-exports followed to the defining file, JS/TS barrels and re-exports; no comment hits |
| add an import between two modules | `get_cycles` | cycles are a property of the whole graph |
| change a file you did not write | `why_file` | the reasons agents recorded, which git log does not keep |
| commit | `health` or `check_changes` | modularity alerts: a file over the line or fan-in limit |

### A map that is never older than the files, or says so

Every reading tool (`get_dependents`, `get_dependencies`, `get_cycles`, `list_paths`, `prepare_edit`, `get_file_wiki`, `health`, `session_bootstrap`, ...) checks the map against the project before it answers. If a commit changed a file the map is made from, or a file was edited, added or deleted on disk since its map row was written (committed or not, with or without `record_change`), it brings the map up to date first (incremental: unchanged files are skipped by size and mtime) and adds `map_refreshed` to the reply, also when the reply is an error: `2 files (1 edited, 1 new) changed on disk since the map was made; refreshed it in 180 ms (2 files parsed).` The check reads no file: one walk of the scope compares each file's size and mtime with its row (about 10 ms more per lookup on 1,000 files, 50 to 85 ms on 10,000, Windows). `check_changes` skips it because it reports those files itself. `ready --json` stays `ready` and names the files in its summary.

### Worktrees

An agent that works in a git worktree passes `worktree_root` (an absolute path; CLI `--worktree <path>`) to any read tool, such as `get_dependents`, `get_dependencies`, `get_cycles`, `prepare_edit`, `health`, `check_changes` or `session_bootstrap`. The answer then describes that tree: main's map plus the files the branch added, changed or deleted, with paths relative to the worktree and `"worktree"` and `"overlay_files"` in the reply. The overlay lives in main's `.wikifier_staging/overlays/` and is refreshed by size and mtime on every call, so it stays as current as grep. On a fresh `git worktree add`, files are proven unchanged from the git index of both checkouts (read without running git), so the first call reads only the files the branch changed: under a second for `get_dependents` on a 662-file workspace. A file the branch did not change keeps main's health row and line count, so `check_changes` with a worktree lists only the branch's changes. `--worktree` may come before or after the command. In `health`, `session_bootstrap` and `suggest_next_actions`, `modularity.new_in_worktree` lists the files the branch made non-modular. Main's cache, health, journal and snapshots are never written, and nothing is written into the worktree. Writers (`record_change`, `record_changes`, `record_deletion`, `mark_green`, `heal_stubs`, `seed_source_content_hashes`) refuse a worktree with `WorktreeReadOnly`: record changes on main after the branch merges. A `worktree_root` that does not exist, or is not a worktree of the same repository (git common dir), fails with one line saying what to pass. Without `worktree_root` nothing changes, except that a root which is itself a linked worktree with no Wikifier state of its own, whose main checkout has one, is answered as that worktree instead of as an empty map.

## Quick start

```bash
cd /path/to/project
wikifier init                    # .wikifier/: path lists (src/, or the top-level dirs that hold source), empty health and journal
wikifier update-maps             # parse imports, write the map and library.md
wikifier session-bootstrap       # readiness, health counts, next actions[]

wikifier prepare-edit src/api.rs # before an edit: status, wiki, dependencies, dependents
# ... edit src/api.rs ...
wikifier record-change src/api.rs "retry on 429 (task-12)"   # the why goes to the journal; a new file joins the map
# ... update src/api.rs.wiki.md ...
wikifier mark-green src/api.rs   # refused while the wiki misses a public symbol
```

`init` on a new project puts everything it writes under `.wikifier/` (the `contained` layout): the path lists, health, pending list, `library.md`, `journal/`, `Logged_issues/`, `index.html`, and the cache in `.wikifier/staging/`. Only the `*.wiki.md` notes sit beside the sources. A project that already has these files in its root (from an older `init`) keeps them there: the layout is the file `.wikifier/layout`, and a project without it uses the root. `init --layout root` gives a new project the root layout. In a git repository `init` (contained layout) registers only rebuildable `/.wikifier/staging/` in `.git/info/exclude` (`--no-gitignore` skips it), leaving durable `.wikifier/journal/`, `file_health.json`, `map_paths.txt`, and `*.wiki.md` Git-trackable without editing `.gitignore` (the legacy `--layout root` still appends a marked `.gitignore` block). Paths in this README use the root names; in a contained project they are under `.wikifier/`.

`record-change` also parses the file into the map when it is a new or changed source in the map scope (one file, reply field `map`), so a hook that records each edit keeps the map current without `update-maps`. `--no-map` or `WIKIFIER_RECORD_MAP=0` turns that off. `record-changes` skips other tools' state directories (`.claude/`, `.swarmnotes/`, `.trammel/`, `.stele-context/`, `.coordinationhub/`, `.chisel/`, `.probatio/`) without asking for reasons. `health` and `check-changes` add a one-line `note` when there is nothing to report.

A second agent that starts cold runs `session-bootstrap`: files left Yellow come back as `actions[]` with the first agent's reason, and `search-journal` / `why-file` return the recorded reasons for any file. The full loop, JSON shapes, and every command are in [`skills/run.md`](skills/run.md).

## How it works

`update-maps` runs **scan → parse → resolve → cache → artifacts**. It walks the directories in `map_paths.txt`, parses imports with comment-masked scanners, resolves them to project files, and stores edges in a text index under `.wikifier_staging/` (`.wikifier/staging/` in the contained layout). Unchanged files are skipped by size and mtime, so a warm run is fast.

| Artifact | What it holds |
|---|---|
| `file_health.md` / `.json` | 🟢 Green (wiki checked against the code), 🟡 Yellow (changed, or no wiki yet), 🔴 Red (deleted) per file |
| `*.wiki.md` | Short agent-written note beside each source file |
| `journal/` + `pending_updates.md` | Why each file changed, and the work queue |
| `library.md` + `.wikifier_staging/maps/` | File tree and dependency tables; folder cards that `list-paths` returns |

`check-changes` compares files with their Green baselines. A file that goes Yellow because its bytes changed carries `changed_lines` on that action and on its health entry: 1-based inclusive ranges in the current file, diffed against the snapshot `mark-green` saved. A pure deletion is reported as the surviving line beside the gap. With no snapshot yet, the range is the whole file. This is a review aid for agents, not a linter.

`session-bootstrap`, `suggest-next`, and `health` also report modularity alerts (`review_modularity`, priority 3). A mapped file alerts when it has more physical lines than `modularity_max_lines` (default 800, blanks and comments included) or more dependents than `modularity_max_fan_in` (default 12, from the last map). `0` disables that alert. The keys live in `.wikifier/config`; `WIKIFIER_MODULARITY_MAX_LINES` and `WIKIFIER_MODULARITY_MAX_FAN_IN` override them. Alerts do not split or rewrite the file, and they do not change its health color. A crate root or package entry point (`lib.rs`, `main.rs`, `__init__.py`, `index.*`) has no fan-in alert: every import of the package resolves to it. Alerts are ranked by how far past the limit they are, with files changed since their mark-green first in `actions[]`; replies list the first 10 (`full` lists all) and give the totals in `modularity.alert_count` and `by_kind`. With more than 10 alerts, `modularity.hint` names the key and variable for each kind that alerts, with its current value. The same numbers are in `.wikifier_staging/modularity.json`, which `check-changes` refreshes, so a parent agent and its sub-agents read one picture.

`monitor` repeats that cheap pass. The interval is `health_interval_s` (default 30, minimum 1 second) or `--interval`, and `WIKIFIER_POLL_INTERVAL` overrides the config. `daemon` uses the same interval for the pass and still runs `update-maps` on `maps_interval_s` (default 600; `WIKIFIER_DAEMON_MAPS_INTERVAL` overrides; `0` skips the repeat; `WIKIFIER_DAEMON_MAPS=0` skips the map). A short health interval does not run `update-maps` on every tick.

`mark-green` and `heal-stubs` check that the wiki names the file's public Python, JS/TS, Rust, Go, C, C++, C#, or Java symbols using identifier-boundary matching. Other languages are mapped and recorded as `unchecked`. `map_paths.txt` lists the import-map roots; `monitored_paths.txt` adds extra files to watch, such as docs.

| Language | Extensions | Import scan |
|---|---|---|
| Python | `.py` | relative and same-tree absolute imports; an indented import is flagged conditional |
| JavaScript / TypeScript | `.js` `.ts` `.jsx` `.tsx` `.mjs` `.cjs` `.mts` `.cts` | named re-exports followed to depth 8; `import()` flagged dynamic; reads `tsconfig.json` `paths`, `package.json` `exports`, npm `workspaces` |
| Rust | `.rs` | `mod`, `crate::`, `self::`, `super::`, crate names from `Cargo.toml` and `[workspace] members`, module paths a glob (`use super::*;`) brought into scope, and `use` re-exports followed to the file that defines the name (see below) |
| Go | `.go` | `import` and import blocks |
| C / C++ | `.c` `.h` `.cpp` `.cc` `.cxx` `.hpp` `.hh` | `#include` |
| C# | `.cs` | `using` |
| Java | `.java` | `import`, `import static` |

### Rust re-exports

`use sp_input::Input;` resolves to `sp_input`'s `lib.rs`. When that file re-exports the name, the importer also gets an edge to the file that defines it, marked `via_barrel` (confidence 0.7). The edge to `lib.rs` stays. This works the same for `crate::`, `self::`, `super::` and module paths. What is followed:

- `pub use m::Name;`, `pub use m::{A, B as C};` and `pub use m::*;`, in any module a path ends at.
- A chain of such modules, up to four hops. A longer chain adds no edge.
- Inside one crate, `pub(crate) use` and plain `use` items too. Across crates, only items with `pub`.
- A glob import (`use sp_input::*;`): each name it brings in that the file uses on its own (not after `.` or `::`) gets an edge to its definition.
- A path that goes on past a type right below a crate root (`sp_input::Input::new()`): one edge, to the type's definition.

What is not followed: items a macro generates (the edge goes to the module the `use` names), `#[path]` modules, `use` items inside an inline `mod name { ... }`, and re-exports of crates outside the project (`pub use std::fmt::Debug;` is external). `cfg` is not evaluated: when two `use` items bind one name, the first wins. Methods and trait calls are not resolved. When a Rust file's `use` items or item names change, the same `update-maps` also parses the importers that name a changed entry.

The scanners are pragmatic regex, not compilers. On a very large tree, list package roots in `map_paths.txt`, or pass `--directory` / `--max-files` (a budgeted run returns `map_complete=false` and the next run resumes). Never point the project root at a folder that holds several repositories.

## Performance (measured)

Full / heavy runs (historical order-of-magnitude):

| Project | Scale | Full / heavy `update-maps` |
|---------|-------|----------------------------|
| llama_index | ~3.8k Python files | ~8.5s class full |
| Babylon.js | ~3.9k TS files, barrel-heavy | minutes full; scoped re-runs tens of seconds |
| Large trees (e.g. LLVM-scale) | tens of thousands of files | `map_paths` / `--directory` / `--max-files` — never unscoped one-shot |


## Benchmarks

The recorded numbers are in [`scripts/benchmark_results.md`](scripts/benchmark_results.md): the 5.0.0 binary (rustc 1.83.0) on an Intel Xeon, 4 cores, 15.6 GiB RAM, Linux 6.12.94+. 5 runs, median milliseconds (min–max). Cold deletes `.wikifier_staging` first. Warm is the next `update-maps`. Peak RSS is in that file. `cargo test` holds a fixed speed floor (`tests/no_legacy.rs`): startup, cold and warm `update-maps` and `check-changes` on a small tree each stay far above the recorded medians, so only a large regression fails it.

| Command | small | medium | large |
|---|---:|---:|---:|
| startup (`--version`) | 2 (1–2) | same | same |
| cold update-maps | 8 (7–13) | 62 (59–73) | 3142 (3114–3305) |
| warm update-maps | 4 (3–5) | 4 (4–5) | 246 (243–253) |
| session-bootstrap | 2 (1–2) | 2 (1–2) | 21 (21–21) |
| check-changes | 3 (2–3) | 5 (5–6) | 74 (73–76) |
| health --summary | 2 (1–2) | 1 (1–2) | 8 (8–9) |
| verify-wikis | 2 (1–2) | 1 (1–2) | 8 (7–8) |
| cycles | 2 (1–2) | 2 (2–2) | 54 (53–55) |

Resolved file edges after a warm map: small 2, medium (this repo) 98, large (Django `django/` + `tests/`, 2939 Python files) 9074. Cold `update-maps` peak RSS was 3384 / 4424 / 40012 kbytes. The release binary is 2197456 bytes.

Small is three modules under `src/pkg`. Medium is `src/` and `tests/`. Large is a shallow clone of Django.

### Parser accuracy

`cargo test` checks internal edges on the frozen accuracy layouts:

| Fixture | 4.6.13 precision / recall | 4.7.0 precision / recall |
|---------|---------------------------|--------------------------|
| Django app (absolute app imports) | 1.00 / 0.29 | 1.00 / 1.00 |
| `src/`-layout package | 1.00 / 0.14 | 1.00 / 1.00 |
| TS monorepo (workspaces, paths, barrels) | 1.00 / 1.00 | 1.00 / 1.00 |
| Comment / string / regex traps | 0.29 / 0.67 | 1.00 / 1.00 |

Tests: `cargo test` (std-only Rust; accuracy fixtures, cache lookups, and the agent-loop commands).

## Human dashboard

![Wikifier dashboard — file tree, health pills, local Run/Stop](https://raw.githubusercontent.com/IronAdamant/wikifier/main/screenshot/front_page_review.png)

`wikifier init` copies one `index.html` (into `.wikifier/` in the contained layout; `serve` finds it and the files it reads either way). Run `wikifier serve` and open http://localhost:8787/index.html. It is a read-only view of the same artifacts.

## Documentation

- [`skills/run.md`](skills/run.md): the agent protocol (v0.7): the daily loop, readiness, JSON shapes, and every command
- [`AGENTS.md`](AGENTS.md): start here when working on this repository
- [`CONTRIBUTING.md`](CONTRIBUTING.md): adding a command or a language
- [`docs/spec.md`](docs/spec.md): original requirements and core principles
- [`GLOSSARY.md`](GLOSSARY.md): canonical status terms, health labels, and entropy vectors
- [`CHANGELOG.md`](CHANGELOG.md) · [Releases](https://github.com/IronAdamant/wikifier/releases)

Scope: an agent-maintained codebase wiki for token-efficient lookup. General human documentation and IDE plugins are out of scope.
