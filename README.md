# Wikifier

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)
[![GitHub Stars](https://img.shields.io/github/stars/IronAdamant/wikifier?style=social)](https://github.com/IronAdamant/wikifier/stargazers)

**A living, self-updating map and change journal of your codebase for AI coding assistants.**

---

## Why Wikifier Exists (Plain-English Overview)

### The problem
When AI coding assistants work on a growing project, two costly blind spots show up fast:
1. **They don't know why code was written the way it was.** Git history captures *what* changed, rarely the nuanced decision or handoff warning behind a delicate module.
2. **They don't see the whole wiring diagram before editing.** Without an up-to-date map of which files rely on which, an assistant either reads dozens of source files just to be safe — burning time and context — or edits a shared file and misses a downstream module or introduces a circular dependency.

### How Wikifier fixes it
Wikifier maintains a compact, lightweight codebase wiki built specifically for AI coding assistants to read and update as they work:

- **A dependency wiring map:** Ask *"Who relies on this file?"* or *"Will adding this link create a loop?"* and get a concise, exact answer in milliseconds instead of reading the whole repository.
- **Traffic-light file health:** Every file has a clear status — **Green** (its summary note matches the current code), **Yellow** (code changed and the note needs a refresh), or **Red** (deleted) — so assistants know which notes they can trust and which ones need attention.
- **A "why it changed" journal:** Every time an assistant modifies a file, it logs a one-line reason. The next assistant — or next week's session — can ask *"Why does this file look like this?"* and immediately inherit that context.
- **Automatic freshness without clutter:** If someone edits or commits files outside the normal workflow, Wikifier refreshes its map automatically before answering. On a repository where you haven't set Wikifier up yet, read-only lookups run completely in memory and leave zero files behind.
- **Optional human viewer:** A simple local web dashboard (`index.html`) lets humans browse the same file tree and health status at a glance, while the core product stays laser-focused on keeping AI assistants fast and accurate.

### Everyday examples

1. **Before changing a shared payment helper:** Your AI assistant checks `prepare_edit` and immediately sees the file's short summary, every file that imports it, and any past warnings recorded in the journal — all in a few hundred bytes instead of reading ten source files.
2. **Picking up work across sessions:** Assistant A finishes half a feature and logs *why* each edited file changed. Assistant B starts cold the next morning, calls `session_bootstrap`, and gets an exact checklist of what changed and what still needs attention.
3. **Keeping docs honest automatically:** When code adds a new public function, Wikifier refuses to mark that file's summary note Green until the note actually mentions the new function, and flags broken Markdown tables or duplicated copy across wiki notes.
4. **Spotting overgrown files early:** Wikifier alerts assistants when a file grows too large or too many other modules depend on it, giving teams early visibility into tangled architecture without rewriting code automatically.

### Key benefits
- **Token efficiency:** Compact JSON lookups replace reading full source files across the tree.
- **Institutional memory that travels with Git:** Durable notes, health records, and change journals can be tracked in Git while rebuildable cache files stay quietly excluded.
- **Zero supply-chain bloat:** Ships as a single self-contained Rust executable with zero third-party packages and no external services.
- **Always accurate:** Automatically detects commits and disk edits before answering, and works cleanly across parallel Git worktrees.

*For architecture details, MCP tool groups, CLI commands, and benchmarks, see the [Technical Reference](#technical-reference) below. Are you an AI coding agent? Start with [AGENTS.md](AGENTS.md).*

---

## Technical Reference

Wikifier (`v5.10.0`) is the **codebase dependency map, per-file wiki health matrix, and semantic change journal** in the IronAdamant suite. It is one std-only Rust binary (`Cargo.toml` keeps an empty `[dependencies]` table; `Cargo.lock` contains strictly 1 package) providing both a JSON CLI (`wikifier`) and a stdio MCP server (`wikifier mcp`). Older Python releases still on PyPI are frozen, unsupported, and not part of this repository.

> **For AI coding agents:** Read [AGENTS.md](AGENTS.md) (single-file repo & operations guide), [`skills/run.md`](skills/run.md) (Agent Protocol v0.7), and [`GLOSSARY.md`](GLOSSARY.md) (canonical status terms).

### Install

Download a binary from [GitHub Releases](https://github.com/IronAdamant/wikifier/releases). Each `v*.*.*` release includes archives and `SHA256SUMS`:

| Platform | Archive |
|---|---|
| Linux x86_64 | `wikifier-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| macOS Apple silicon | `wikifier-<version>-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `wikifier-<version>-x86_64-apple-darwin.tar.gz` |
| Windows x86_64 | `wikifier-<version>-x86_64-pc-windows-msvc.zip` |

Check `SHA256SUMS`, unpack, and place `wikifier` (`wikifier.exe` on Windows) on your `PATH`:

```bash
# Linux x86_64, 5.10.0
curl -fsSL -O https://github.com/IronAdamant/wikifier/releases/download/v5.10.0/SHA256SUMS
curl -fsSL -O https://github.com/IronAdamant/wikifier/releases/download/v5.10.0/wikifier-5.10.0-x86_64-unknown-linux-gnu.tar.gz
sha256sum --check --ignore-missing SHA256SUMS
tar -xzf wikifier-5.10.0-x86_64-unknown-linux-gnu.tar.gz
./wikifier --version
```

Or build from source (Rust 1.83+):

```bash
git clone https://github.com/IronAdamant/wikifier
cd wikifier
cargo build --release --locked
./target/release/wikifier --version
```

Or install via npm (Linux x86_64, macOS, Windows x86_64; Node 18+):

```bash
npm install -g @iron_adamant/wikifier
wikifier --version
```

`wikifier.sh`, `wikifier.ps1`, and `wikifier.bat` launch that build from a checkout (`WIKIFIER_BIN` overrides the path).

### Connect an agent (MCP)

The server speaks newline-delimited JSON-RPC on stdio. With Claude Code:

```bash
claude mcp add wikifier -- wikifier mcp
```

Or add it to `.mcp.json`:

```json
{
  "mcpServers": {
    "wikifier": { "command": "wikifier", "args": ["mcp"] }
  }
}
```

No tool requires `project_root`: without it the server uses its working directory (or `WIKIFIER_PROJECT_ROOT`), failing clearly on a blank or invalid root. Pass `project_root` (absolute path) only when targeting another tree. On a project that has not opted in (no `library.md`, `file_health.*`, `map_paths.txt`, or `.wikifier/`), read lookups compute an in-memory map (`src/ephemeral.rs`) without creating `.wikifier_staging/` or any files on disk (`#153`) and report `map_note`; `update_maps` or `init` opts a project in. `wikifier ready --json` reports readiness in one line (a map behind HEAD or disk edits still reports `ready` because every reading tool refreshes it first and emits `map_refreshed`). At merges, `record_changes` with `since: "<base>..HEAD"` and `from_commits: true` records journal reasons from commit subjects. Replies follow a unified cap rule (`limit` omitted = default, `limit: 0` / `full: true` = all, `limit: N` = at most `N`; `session_bootstrap` defaults to 100 files; `update_maps` omits edges unless `edges: true`), and operational failures set `isError`. Daily CLI twins (`wikifier session-bootstrap`, `prepare-edit`, `record-change`, etc.) return identical JSON.

### Tool groups

The **31 MCP tools** are organized into **6 groups**. Agents pick a project's groups in its `AGENTS.md` (or `GEMINI.md` fallback when `AGENTS.md` is absent); operators can override with `WIKIFIER_TOOLS` (allowlist, `all` allowed) and `WIKIFIER_DISABLE` (applied after `WIKIFIER_TOOLS`). The CLI is unaffected. `initialize` always advertises `tools.listChanged` so edits reload live without restart; nested example blocks inside longer fences are ignored. Unknown names or disabling `core` in env vars exit with code 2; invalid file lines warn in `initialize` and are ignored. Calling a hidden tool returns `isError` naming the switch to change.

| Group | Tools | Overlaps with |
|---|---|---|
| `core` (always on) | `session_bootstrap`, `prepare_edit`, `get_dependencies`, `get_dependents`, `get_file_wiki`, `list_paths`, `suggest_next_actions`, `update_maps` | — |
| `notes` | `record_change`, `record_changes`, `record_deletion`, `search_journal`, `why_file`, `journal` | Trammel notes (`add_note`) |
| `health` | `check_changes`, `mark_green`, `verify_wikis`, `health`, `validate`, `list_healable_stubs`, `heal_stubs`, `seed_source_content_hashes` | — |
| `map` | `get_resolution_diagnostics`, `get_barrel_reports`, `get_incremental_status` | — |
| `cycles` | `get_cycles` | — |
| `status` | `list_core_tools`, `get_project_status`, `get_current_project_root`, `issues`, `get_files_needing_attention` | — |

`tools/list` is 23.8 KB with every group on. The recommended lean setting keeps the daily loop and drops diagnostics/duplicate status tools (22 tools, 17.5 KB):

```json
"env": {"WIKIFIER_DISABLE": "map,cycles,status"}
```

`WIKIFIER_TOOLS=core` alone is 8 tools (7.2 KB) for lookup-only agents. Keep `notes` on when maintaining wikis so `record_change` stays available.

### Choosing groups

Add one `wikifier:` line to the `agent-tools` fenced block in the project's root `AGENTS.md` (or `GEMINI.md` fallback when `AGENTS.md` is absent):

| Group | What it is for | Turn it off when |
|---|---|---|
| `core` | bootstrap, lookups, dependencies, file wikis, `update_maps` | never: always on |
| `notes` | `record_change` and the journal: why each file changed, handoff reasons | another tool keeps change notes and you do not maintain wikis |
| `health` | `check_changes`, `mark_green`, wiki verification, stub healing | you only look things up and do not maintain wikis |
| `map` | import-resolution and barrel diagnostics | you are not debugging the import map (most sessions) |
| `cycles` | the import-cycle report | you are not untangling dependencies |
| `status` | repeats of bootstrap: project status, issues, tool catalogue | almost always |

One agent maintaining wikis (usual case):

````markdown
```agent-tools
wikifier: disable map, cycles, status
```
````

Lookups only:

````markdown
```agent-tools
wikifier: tools core
```
````

### Recent highlights (v5.10.0 and unreleased)

- **Embedded Velum core subset (`src/velum/crypto.rs`):** SHA-256 hashing in `src/sha256.rs` delegates to a verbatim embedded copy of Velum's `crypto.rs` (pinned by `tests/velum_copy.rs`, zero external crates).
- **Clean git tree (`src/layout.rs`):** Both `contained` (`.wikifier/`) and `root` layouts register untracked Wikifier state in `.git/info/exclude` without modifying `.gitignore`, so `init`, `update-maps`, and read refreshes leave `git status` clean (files explicitly tracked with `git add -f` remain tracked; `--no-gitignore` skips exclude registration). Read-only lookups never overwrite git-tracked documents.
- **Automatic git-tracked scope & cross-branch `hot_files` (`src/scope.rs`, `src/scope_git.rs`, `src/hot_files.rs`):** Every top-level folder containing a git-tracked source file (plus tracked root source files) is included in the map automatically unless listed in `exclude_patterns.txt`. `wikifier hot-files` / `hot_files` surfaces files modified across multiple live git branches combined with change-journal hits.
- **Zero-pollution un-opted-in reads (`src/ephemeral.rs`):** Read lookups on repositories that have not opted in compute the map purely in memory and create zero files or directories (not even `.wikifier_staging/`).
- **Lock-free read-only `git` spawns:** Every read-only `git` subprocess passes `--no-optional-locks` and `GIT_OPTIONAL_LOCKS=0`.
- **Hardened `heal_stubs` & `list_healable_stubs` (`src/api.rs`):** Candidates are verified through `public_symbols()` and `wiki_verdict()` rather than length alone; verified stubs persist `source_hash`, `public_symbols`, `wiki_hash`, `source_mtime_ns`, and `drift::save_baseline` and clear `pending_updates.md`, while incomplete stubs remain `Initial stub` and unsupported languages record `unchecked`.
- **Identifier-boundary `wiki_verdict` & polyglot symbol extractors (`src/symbols_polyglot.rs`):** Replaces substring matching with identifier-boundary token matching (preventing false positives like `id` matching `hidden`) and adds public-symbol extractors for **Go, C, C++, C#, and Java** alongside Python, JS/TS, and Rust.
- **Wiki hygiene lints & entropy summary (`src/wiki_hygiene.rs`):** `verify_wikis` detects unescaped Markdown table pipes (`unescaped_table_pipe`), reports cross-wiki word 5-gram Jaccard duplication (`cross_wiki_duplication`, `duplicates`, `duplicate_count`), and supports `--entropy` / `entropy: true` emitting all 6 entropy vectors (`rot`, `bleed`, `leak`, `sprawl`, `decay`, `scar_tissue`).
- **Controlled Glossary (`GLOSSARY.md`) & editor compatibility:** Canonical status terms, `GEMINI.md` fallback for `agent-tools` group config, and `.agents/`/`.gemini/` exclusions in `record-changes`.

### Quick start (CLI)

```bash
cd /path/to/project
wikifier init                    # .wikifier/: path lists, empty health & journal; excludes /.wikifier/ in .git/info/exclude
wikifier update-maps             # parse imports, write map cache and library.md
wikifier session-bootstrap       # readiness, health counts, next actions[]

wikifier prepare-edit src/api.rs # status, wiki, dependencies, dependents
# ... edit src/api.rs ...
wikifier record-change src/api.rs "retry on 429 (task-12)"   # logs why to journal; updates map for file
# ... update src/api.rs.wiki.md ...
wikifier mark-green src/api.rs   # refused if wiki misses any public symbol
wikifier verify-wikis --entropy  # verify public symbols, table pipes, cross-wiki duplicates, and 6 entropy vectors
```

`record-change` incrementally updates the map for modified/new mapped files (`--no-map` or `WIKIFIER_RECORD_MAP=0` disables it). `record-changes` automatically skips other suite state directories (`.claude/`, `.agents/`, `.gemini/`, `.swarmnotes/`, `.trammel/`, `.stele-context/`, `.coordinationhub/`, `.chisel/`, `.probatio/`).

### When Wikifier beats grep

| Before you... | Call | Why not grep |
|---|---|---|
| change a struct, trait, enum, signature, or export | `get_dependents` | Every importer from resolved imports: Rust `mod` / `crate::` / `super::` / glob imports and `pub use` re-exports followed to defining files; JS/TS barrels and re-exports; zero comment hits |
| add an import between two modules | `get_cycles` | Cycles are a whole-graph property |
| change a file you did not write | `why_file` | Agent-recorded design/handoff reasons that `git log` does not capture |
| commit | `health` or `check_changes` | Modularity alerts (line count or fan-in limits) and changed-line diffs |

### Self-healing freshness & Git worktrees

- **Always current (`5.8`–`5.9`):** Reading tools check both `.git/HEAD` (`git diff --name-only` against scope) and disk size/mtime (`fresh::disk_changes`, no file reads) before answering, incrementally refreshing and reporting `map_refreshed` (including on error replies). `check_changes` skips the disk refresh because it reports those edits itself.
- **Worktrees:** Pass `worktree_root` (CLI `--worktree <path>`) to any read tool to answer from main's map plus an overlay in `.wikifier_staging/overlays/` (re-checked by size/mtime each call, never writing into the worktree or mutating main's state). Writers refuse worktrees with `WorktreeReadOnly`.

### How it works & supported languages

`update-maps` runs **scan → parse → resolve → cache → artifacts**. Unchanged files are skipped by size and mtime.

| Artifact | What it holds |
|---|---|
| `file_health.md` / `.json` | 🟢 Green (verified against code), 🟡 Yellow (changed or stub), 🔴 Red (deleted) per file |
| `*.wiki.md` | Short agent-maintained note beside each source file |
| `journal/` + `pending_updates.md` | Semantic change journal and work queue |
| `library.md` + `.wikifier_staging/maps/` | File tree, Mermaid graph (capped at 80 edges), dependency tables, sharded folder cards |

Modularity alerts (`review_modularity`, defaults `modularity_max_lines=800`, `modularity_max_fan_in=12` in `.wikifier/config` or `WIKIFIER_MODULARITY_*`) appear in `session_bootstrap`, `suggest_next`, and `health` (crate/package entry points exempt from fan-in alerts). `monitor` and `daemon` run periodic health/map checks (`health_interval_s=30`, `maps_interval_s=600`).

`mark-green`, `verify-wikis`, and `heal-stubs` verify public symbols across **Python, JS/TS, Rust, Go, C, C++, C#, and Java** using identifier-boundary matching (`unchecked` for non-code files):

| Language | Extensions | Import scan |
|---|---|---|
| Python | `.py` | Relative and same-tree absolute imports; indented imports flagged conditional |
| JavaScript / TypeScript | `.js` `.ts` `.jsx` `.tsx` `.mjs` `.cjs` `.mts` `.cts` | Named re-exports followed to depth 8; `import()` flagged dynamic; `tsconfig.json` `paths`, `package.json` `exports`, npm `workspaces` |
| Rust | `.rs` | `mod`, `crate::`, `self::`, `super::`, Cargo workspace crate names, glob imports, and `pub use` / `pub(crate) use` re-exports up to 4 hops (`via_barrel`, confidence 0.7; macro-generated items, `#[path]`, and `cfg` not followed) |
| Go | `.go` | `import` and import blocks |
| C / C++ | `.c` `.h` `.cpp` `.cc` `.cxx` `.hpp` `.hh` | `#include` |
| C# | `.cs` | `using` |
| Java | `.java` | `import`, `import static` |

On very large trees, list package roots in `map_paths.txt` or pass `--directory` / `--max-files`. Never point the project root at a container folder holding multiple repositories.

### Benchmarks & parser accuracy

Recorded in [`scripts/benchmark_results.md`](scripts/benchmark_results.md) (5.0.0 release binary, rustc 1.83.0, Xeon 4 cores, Linux 6.12.94+, 5 runs, median ms with min–max). Small = 3 modules under `src/pkg`; medium = `src/` + `tests/` (98 edges); large = shallow Django (`django/` + `tests/`, 2,939 Python files, 9,074 edges). `cargo test` enforces a fixed speed floor (`tests/no_legacy.rs`).

| Command | small | medium | large |
|---|---:|---:|---:|
| startup (`--version`) | 2 (1–2) | same | same |
| cold update-maps | 8 (7–13) | 62 (59–73) | 3142 (3114–3305) |
| warm update-maps | 4 (3–5) | 4 (4–5) | 246 (243–253) |
| session-bootstrap | 2 (1–2) | 2 (1–2) | 21 (21–21) |
| check-changes | 3 (2–3) | 5 (5–6) | 74 (73–76) |
| health --summary | 2 (1–2) | 1 (1–2) | 8 (8–9) |
| verify-wikis | 2 (1–2) | 2 (1–2) | 8 (7–8) |
| cycles | 2 (1–2) | 2 (1–2) | 54 (53–55) |

| Fixture (`accuracy_fixtures_match_frozen_edges`) | 4.6.13 precision / recall | Current precision / recall |
|---|---|---|
| Django app (absolute app imports) | 1.00 / 0.29 | 1.00 / 1.00 |
| `src/`-layout package | 1.00 / 0.14 | 1.00 / 1.00 |
| TS monorepo (workspaces, paths, barrels) | 1.00 / 1.00 | 1.00 / 1.00 |
| Comment / string / regex traps | 0.29 / 0.67 | 1.00 / 1.00 |

### Human dashboard

![Wikifier dashboard — file tree, health pills, local Run/Stop](https://raw.githubusercontent.com/IronAdamant/wikifier/main/screenshot/front_page_review.png)

`wikifier init` copies `index.html` (into `.wikifier/` in contained layout). Run `wikifier serve` (`127.0.0.1:8787`) and open `http://localhost:8787/index.html` for a read-only view of the same artifacts.

### Build, lint & test commands

```bash
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked
```

### Documentation

- **[AGENTS.md](AGENTS.md)** — Single-file agent guide (architecture map, hard invariants, Section 2 schemas, dogfood workflow, gotchas)
- [`skills/run.md`](skills/run.md) — Agent Protocol v0.7: daily loop, readiness, JSON shapes, and every command
- [`GLOSSARY.md`](GLOSSARY.md) — Canonical status terms, verification labels, hygiene codes, and 6 entropy vectors
- [`CONTRIBUTING.md`](CONTRIBUTING.md), [`docs/spec.md`](docs/spec.md), [`CHANGELOG.md`](CHANGELOG.md), [Releases](https://github.com/IronAdamant/wikifier/releases)

Scope: an agent-maintained codebase wiki for token-efficient lookup. General human documentation and IDE plugins are out of scope.
