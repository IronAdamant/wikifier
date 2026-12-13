# Wikifier Agent Protocol v0.7

**Package 5.10.0** (live version: `wikifier --version`, from `Cargo.toml`) · **Status:** active, supersedes v0.6 · **Glossary:** `GLOSSARY.md` · **Scope:** agent-to-agent codebase wiki for token-efficient lookup. Not a human docs product, not an issue tracker.

This file is the contract for any agent operating Wikifier. Part 1 is all you need day to day; Part 2 is reference. In the Wikifier repository, `AGENTS.md` is the entry point and points here.

---

## Part 1 — The core loop (read this)

**SELECTIVE WORK (mandatory):** only touch 🔴 Red and *actionable* 🟡 Yellow files. Never re-summarize 🟢 Green files. Never bulk-wiki 🟡 *Initial* stubs — a stub means "on the map", not "needs prose"; write a wiki for a file only when you edit it.

### Every session

| Step | MCP tool | CLI (`wikifier …`) |
|---|---|---|
| 1. Orient | `session_bootstrap` | `session-bootstrap` |
| 2. What changed | `check_changes` | `check-changes` |
| 3. What to do | `suggest_next_actions` (use `actions[]`) | `suggest-next --json` |
| 4. Before editing a file | `prepare_edit(file)` (status, wiki, deps, dependents) | `prepare-edit <file>` |
| 5. After editing it | `record_change(file, why)` — **never skip** | `record-change <file> "<why>"` |
| 6. After refreshing its wiki | `mark_green(file)` — closes the loop; **refused** if the wiki misses public symbols you added/removed | `mark-green <file>` |
| 7. Scope changed (a new map folder) | `update_maps` (a map behind the last commit, or older than an edited, new or deleted file, needs no call: readers refresh it) | `update-maps` |
| 5+6 for many files | `record_changes(reasons, green=True)` — reasons per path/glob/`dir/`, from git | `record-changes -r "src/=why" --green` |

- `project_root=` (MCP/library) is optional and defaults to the server's working directory; pass it, or `--target DIR` / `WIKIFIER_PROJECT_ROOT` (CLI), only for a project other than the current directory. **A root that does not exist is an error** — nothing is ever written elsewhere.
- File arguments may be project-relative, `./`-prefixed, `\`-separated (Windows) or absolute (inside the project). Results return the canonical project-relative `file`. A lookup (`prepare_edit`, `get_dependencies`, `get_dependents`, `get_file_wiki`) on a path that is neither on disk nor in the map returns `error_type: "FileNotFound"`; `list_paths` shows the mapped files.
- `record_change` and `mark_green` require the file to exist; for removed files use `record_deletion`.
- `check_changes` watches every mapped file, every file ever marked Green, and `monitored_paths.txt` entries — the list only adds files (docs, scripts), it never hides mapped ones. A mapped file whose size and mtime still match its cache row is compared by the hash stored there (the rule `update_maps` skips by); any other file is read and hashed.
- Green means the wiki was checked against the code (see *Wiki verification*). A failed check lists the symbols to document; update the wiki and retry. `force=True` with a reason overrides and is recorded as `forced`.
- Orient with the bootstrap **root folder card** → `list_paths(prefix)` for one folder → `prepare_edit(file)` for file-to-file links. Do not read `library.md` mermaid to orient.
- Wiki convention: `<file>.wiki.md` next to the source (e.g. `src/api.rs.wiki.md`).

### Readiness

`session_bootstrap.readiness` must be **`ready_for_daemon`** before unattended work — not Map Ready alone. If it is `blocked`, do the priority-1/2 `actions[]` first (they are not install failures):

1. Write lean `monitored_paths.txt` (extra watch list — the docs and scripts you maintain; mapped sources are watched anyway; never bare `.` on real trees).
2. Write `map_paths.txt` (import-map package roots; independent of monitored paths).
3. `update_maps(full=True)`, then re-run `session_bootstrap`.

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

### Paste into new sessions

```
You are operating inside a Wikifier-managed codebase (Agent Protocol v0.7, package 5.10.0).
It is an agent-to-agent wiki: look things up (health, file wikis, deps) instead of re-reading sources.

SELECTIVE WORK: only update 🔴 Red and actionable 🟡 Yellow files; never re-wiki 🟢 Green files;
never bulk-wiki 🟡 Initial stubs (wiki a file only when you edit it).

Loop: session_bootstrap → check_changes → suggest_next_actions (json actions[]) →
prepare_edit(file) → edit → record_change(file, why) → refresh <file>.wiki.md → mark_green(file).
Many files: record_changes({"path or glob or dir/": "why"}, green=True, only=[files you touched]).
mark_green checks the wiki against the code: if it lists undocumented symbols, document them and retry.
review_modularity actions (line count, fan-in) and changed_lines on a content-yellow file are alerts
in that same actions[]. Do not split a file because of an alert.
Run update_maps only for a change of scope; a map that is behind the last commit, or older than a file edited, added or deleted on disk (committed or not), is refreshed by the next lookup, which says so in map_refreshed. Pass project_root= for external projects.
Never skip record_change after an edit; never skip mark_green after refreshing that file's wiki.
```

---

## Part 2 — Reference

### Health statuses

| Status | Meaning | Agent action |
|---|---|---|
| 🟢 Green | wiki checked against the code at mark-green; source/wiki hashes and public symbols captured | look up only |
| 🟡 Yellow *actionable* | recorded change, content changed since mark-green, or importer of a changed barrel | refresh wiki → mark-green. A content change also carries `changed_lines` |
| 🟡 Yellow *Initial stub* | on the dependency map, no wiki yet | nothing until you edit it |
| 🔴 Red | file missing on disk or recorded deletion | restore, or `record_deletion` / `prune-health --deleted-missing` |

`check_changes` is content-honest: an mtime-only touch with unchanged bytes does not re-Yellow a Green file, and already-flagged files are not re-journaled. It watches explicit files listed in `monitored_paths.txt` (any type, e.g. `README.md`) and parseable sources under listed directories.

A content change stores `changed_lines` on the health entry and on the Yellow `prepare_edit` action: `[{start, end}, …]`, 1-based and inclusive, in the current file. The diff is against the snapshot `mark-green` writes under `.wikifier_staging/baselines/`. A pure deletion is the surviving line next to the gap. With no snapshot yet, the range is the whole file. `prepare-edit` returns the same `changed_lines` plus `line_count` and `fan_in`. This is not a linter.

### Modularity alerts

`suggest-next`, `session-bootstrap`, `issues`, and `health` add `review_modularity` actions (priority 3) for mapped files that are past a threshold. They do not change health color and they do not split the file.

| `kind` | Alerts when | Default |
|---|---|---|
| `line_count` | physical lines (blanks and comments included) are greater than `modularity_max_lines` | 800 |
| `fan_in` | other mapped files that import it are greater than `modularity_max_fan_in` | 12 |

Each action has `file`, `kind`, `value`, `threshold`, and `reason`. A crate root or package entry point (`lib.rs`, `main.rs`, `__init__.py`, `index.*`) gets no `fan_in` alert, since every import of the package resolves to it. Alerts rank by `value / threshold`; in `actions[]`, alerts on files changed since their mark-green come first. Replies list the first 10 alerts (`full` lists all); `modularity` gives `alert_count`, `by_kind`, and `alerts_listed`, plus `hint` when there are more than 10 alerts (it names the key, its current value and its variable for each kind that alerts), and its `alerts` entries are `file`, `kind`, `value`, `threshold`. `0` disables that kind. The keys are in `.wikifier/config` (full-line `#` comments; `key=value`). `WIKIFIER_MODULARITY_MAX_LINES` and `WIKIFIER_MODULARITY_MAX_FAN_IN` override the file. A missing key uses the default, so an older config keeps working. `init` writes the four keys when it creates the config. The same alerts are in the result's `modularity` object (`max_lines`, `max_fan_in`, `alert_count`, `by_kind`, `alerts_listed`, `alerts`) and in `.wikifier_staging/modularity.json`, refreshed by `check-changes`. A new crossing is journaled once (`action: modularity`). Fan-in uses the last dependency map, not a fresh parse.

### Wiki verification (mark_green)

`mark_green` compares the file's public symbols (Python: `__all__` or top-level public functions/classes; JS/TS: exports; Rust: unrestricted `pub` items, impl methods, and trait-impl items; Go: exported uppercase declarations; C/C++: non-`static` top-level/namespace functions, types, typedefs/aliases, and `public:` class/struct members; C# and Java: `public` types and members) with those recorded at the previous mark-green using identifier-boundary token matching, and refuses (`error_type: "WikiVerificationError"`, `issues[]`) when:

| Issue code | Meaning |
|---|---|
| `undocumented_new_symbols` | a public symbol was added and the wiki does not mention it |
| `wiki_mentions_removed_symbols` | a removed symbol is still referenced in backticks in the wiki |
| `wiki_not_updated_for_api_change` | the public surface changed but the wiki file is byte-identical to the last mark-green |

A change that leaves the public surface alone (a bug fix inside a function) passes without touching the wiki. The first mark-green after upgrading only warns (no baseline yet). Each Green row records `verification`: `verified`, `no_wiki` (allowed — map-first), `unchecked` (no symbol extractor for the language), `forced` (overridden with a reason), or `legacy` (marked before verification). `health --summary` shows the split as `green_breakdown`; `verify_wikis` / `verify-wikis` re-checks every Green wiki without writing.

### Batch recording (record_changes)

`record_changes(reasons, default_reason=None, since=None, green=False, dry_run=False, only=None)` reads git (`git diff --name-status <since or HEAD>` plus untracked files, limited to the project root). `reasons` keys are exact paths, globs or `dir/` prefixes (exact wins, then the longest pattern); `default_reason` fills the rest. If any file is left without a reason, **nothing is written** and the result has `missing_reasons` + a fill-in `template`. Deletions and the old side of renames go through `record_deletion`. `green=True` marks each changed file Green through verification (`verification_failed` lists the rest, which stay Yellow) and retires deleted files whose wiki is gone. Wikifier artifacts, `.wikifier/` and `*.wiki.md` files are skipped. Other tools' state directories (`.claude/`, `.swarmnotes/`, `.trammel/`, `.stele-context/`, `.coordinationhub/`, `.chisel/`, `.probatio/`) are skipped too and listed in `skipped_tool_state`; they never need a reason. The recorded files are mapped in one pass at the end (`mapped`, see `record_change`). `unused_reasons` flags patterns that matched nothing. Without git: `error_type: "GitUnavailableError"` — use `record_change` per file.

### Readiness tiers (`assess_autonomous_readiness`)

| Tier | When |
|---|---|
| `blocked` | no import map and/or no health matrix (or a ghost flood) |
| `map_ok_scope_risk` | map + health present but scope warnings (bare `.` monitor, multi-repo parent) |
| `ready_for_daemon` | Map Ready/Good and a lean monitor — the only safe unattended tier |
| `ready_with_agent_wiki_work` | needs attention, no reds |
| `not_ready` | anything else (e.g. reds) |

### Dependency intelligence

- `get_dependencies(file)` (default `detail="compact"`): `internal` edges (`path`, `line`, `names`, `conditional`, `dynamic`, `via_barrel`, `confidence`), `external` module names, and `needs_review` objects (`raw`, `line`, `reason`). `detail="full"` (CLI `--full`) also returns `imports[]` with `resolved_path`, `confidence_score`, `confidence_reasons`, `acs`, `is_dynamic`, `is_conditional`, and `in_cycle`.
- `get_dependents(file)`: who imports it (indexed lookup).
- ACS triage: work from `actionable_low_conf_edges` + `reason_code_counts`. `external_or_bare` and `dynamic_literal` edges are noise, not work items.
- `get_cycles`: strongly connected components of size greater than 1. Each component includes `external_edges` and `break_hint` (the lowest-confidence edge inside the component, with `src`, `dst`, `confidence`, and `reason`).
- Parsers: comment-masked regex for Python, JS/TS, Rust, Go, C/C++, C#, and Java. Named JS/TS re-exports are followed to depth 8 and stored as `via_barrel`. A Rust module path a glob brought into scope (`sight::X` under `use super::*;`, through up to four globs) is also `via_barrel`, and so is a Rust name followed through a module's `use` items to the file that defines it (`use sp_input::Input;` where `lib.rs` has `pub use input::Input;`; see *Implementation*). A Python import indented under a block is `conditional`. `import()` is `dynamic`. See *Implementation* for what this scan does and does not resolve.

### Worktrees (`worktree_root`)

Every read tool takes `worktree_root` (absolute path; CLI `--worktree <path>`). The answer describes that git worktree: main's map plus an overlay of the files the branch added, changed, or deleted, kept in main's `.wikifier_staging/overlays/<hash>/` and refreshed by size and mtime on each call. Replies add `worktree` and `overlay_files`; paths are relative to the worktree. Health rows and `changed_lines` compare the tree with main's health and mark-green snapshots (changed is Yellow, deleted is Red, new is an Initial stub); a file the branch did not change keeps main's row, so `check_changes` lists only the branch's changes. `modularity.new_in_worktree` lists the alerts the branch added. A fresh worktree is fast on the first call: the git index of both checkouts (read directly, versions 2 and 3) proves unchanged files without reading them. CLI `--worktree` goes before or after the command. Writers (`record_change`, `record_changes`, `record_deletion`, `mark_green`, `heal_stubs`, `seed_source_content_hashes`, and the CLI's `seed-health`, `prune-*`, `init`, `monitor`, `serve`, `daemon`) return `WorktreeReadOnly`: Wikifier keeps one state, on main, so record changes there after the merge. A bad path returns `WorktreeError` with the fix. A root that is itself a linked worktree without Wikifier state, whose main checkout has it, is treated as `worktree_root` automatically.

### Update maps

`update_maps(directory=None, max_files=None, full=False)` runs the whole pipeline in-process and persists it. With a budget, `map_complete=false` / `files_remaining_dirty>0` means re-run with the same scope — already-parsed files are not dirty, so re-running resumes. `success=true` alone is not "map complete". `update-maps --stream` emits JSON progress events while persisting normally.

### Results and errors

- Every library/MCP call returns a dict with `success`. Operational failures (missing root, missing file, path outside the project, lock timeout, I/O) return `{"success": false, "error", "error_type"}`; lock timeouts add `timed_out: true`.
- MCP calls run under a deadline (`timeout_s`, else `WIKIFIER_MCP_DEADLINE_S`, else 60s; at most 600s, under the client's 30-minute idle limit). On `timed_out` the call may still complete in the background (`may_still_complete: true`) — check `why_file` before retrying. Identical `record_change` retries within 120s are de-duplicated in the journal (`duplicate_skipped: true`).
- Request `format="json"` for decisions; text output is for humans.
- Over MCP, replies that grow with the repository are compact unless `full: true`: `health` gives the counts and the 10 most actionable entries, `get_cycles` 5 cycles with at most 10 files each, `get_dependents` 50 dependents (`prepare_edit` 25) plus `dependents_total` and `dependent_dirs`, `get_resolution_diagnostics` the reason counts plus 20 notes. `limit` sets the count. The CLI returns everything.
- One rule for every cap (`limit`, `max_items`, `max_files`, `WIKIFIER_CHECK_CHANGES_MAX`), CLI and MCP: absent is the tool's default, `0` is no cap (the same as `full: true`), `N` is at most N.
- Every CLI command takes `--help` / `-h` (and `wikifier help <command>`): it prints the usage line and runs nothing.
- Tolerate additive fields; never assume an exact key set.

### Scale (CLI-at-scale policy)

On large or barrel-heavy monorepos, prefer the CLI/library for `update_maps` and long health loops; scope with `--directory` / `max_files` and keep `monitored_paths.txt` lean. `WIKIFIER_CHECK_CHANGES_MAX` (default 2000) bounds one check-changes pass.

### Concurrency

Mutations take an advisory project lock (`.wikifier_staging/.lock`, a create-new pid file), re-entrant within a thread and exclusive across processes. Never hand-edit `file_health.json`, `pending_updates.md`, `library.md` or the cache — use the tools.

### Commands (CLI)

| Command | Purpose |
|---|---|
| `init [DIR] [--layout contained\|root] [--no-copy] [--no-gitignore]` | keeps an existing path list, seeds the map roots when that list is empty (`src/` if present, else each top-level directory that holds source), copies `index.html` only when it is missing, writes `.wikifier/marker`. A new project gets the contained layout (everything under `.wikifier/`); a project with root-layout files keeps them. In a git repo it adds a marked `.gitignore` block. `[DIR]` is the project root unless `--target` is set |
| `session-bootstrap`, `check-changes`, `suggest-next [--json]` | core loop |
| `prepare-edit F`, `record-change F WHY [--no-map]`, `mark-green F [WHY] [--force]`, `record-deletion F [WHY]` | per-file loop |
| `record-changes [-r PATH=WHY]… [--reasons FILE] [--default WHY] [--only P]… [--since REF] [--green] [--dry-run]` | batch loop (git) |
| `verify-wikis [DIR] [--limit N] [--entropy]` | re-check Green wikis against the code, Markdown table pipes (`#188`), and cross-wiki Jaccard duplication (exit 1 if any fail). `--entropy` adds the `#18` 6-entropy-vector summary (`rot`, `bleed`, `leak`, `sprawl`, `decay`, `scar_tissue`) |
| `dependencies F [--full]`, `dependents F`, `cycles [--json]`, `why-file F`, `search-journal [TEXT] [--file F]` | lookup. `--file` limits the journal search to that path |
| `update-maps [--full] [--directory D] [--max-files N] [--stream]` | dependency map |
| `health [--summary\|--json]`, `validate`, `cache-status`, `autonomous-status` | status |
| `seed-health`, `seed-source-hashes`, `prune-pending`, `prune-health [--deleted-missing]`, `prune-barrels` | hygiene |
| `heal-stubs [--dry-run]`, `healable-stubs`, `healing-stats`, `stale-wikis` | stub healing |
| `journal [YYYY-MM-DD]`, `issues`, `list-paths [PREFIX]`, `list-core-tools` | misc. `issues` is the same `actions[]` list as `suggest-next` |
| `monitor [--interval SECONDS]`, `daemon start\|stop\|status\|run`, `serve [PORT]` | background / human view. `monitor` is the cheap pass only. `daemon logs` and `install-service` are not commands |

The implementation is a std-only Rust binary. `wikifier.sh` / `.ps1` / `.bat` launch it. MCP is `wikifier mcp`.

### Library

There is no Python library. Agents call the CLI or `wikifier mcp`. The same functions live in the Rust crate (`src/api.rs`) and both fronts call them.

### Implementation (package 5.6.0, protocol stays v0.7)

The program is a std-only Rust binary under `src/`. `Cargo.toml` has an empty `[dependencies]` list. Launchers exec that binary. MCP is `wikifier mcp`.

- `update-maps` writes `library.md` (a file tree, a Mermaid block capped at 80 edges, and the dependency table) and `.wikifier_staging/maps/` (`_root.json` plus one `_index.json` per directory). `--directory`, `--max-files`, and `--stream` apply. A file budget returns `map_complete=false` and `files_remaining_dirty`. The next run stat-skips files already parsed, so the same command resumes. `--stream` prints JSON events on stderr and still persists the map. The result field `parser` is `regex+reexport`. A run that changes nothing in the cache keeps `library.md` and the folder cards as they are. Cache files are derived and are not synced; a missing, resized, or malformed cache file is a miss, and `update_maps` parses that source again (lookups answer from `index.tsv` meanwhile). Health, journal, and pending files are written through a synced temp file.
- The cache is `.wikifier_staging/wk_cache`, a text index (payload, `by_src`, `by_dst`, notes, barrels). When that index is empty, an existing `import_cache.sqlite` is imported with the `sqlite3` CLI, and `import_cache.json` is the other fallback. Rows imported this way use hash `sha256:legacy` and mtime 0, so the next `update-maps` re-parses them. If the sqlite file is present and cannot be read, the result includes the warning `sqlite_present_unread`.
- A resolved edge line is `dst`, `line`, `names`, then optional flag letters `c` (conditional), `d` (dynamic), and `b` (via barrel). Confidence is assigned when the edge is read: dynamic 0.4, conditional 0.55, via barrel 0.7, static 0.9. ACS reason codes are `dynamic_literal`, `conditional_guard`, `via_barrel`, and `resolved_static`. Unresolved notes use `unresolved_relative` (the specifier starts with `.`), `dynamic_literal`, or `unresolved`.
- `dependencies --full` returns `imports[]` with `confidence_score`, `confidence_reasons`, `acs`, `is_dynamic`, `is_conditional`, and `in_cycle`. Compact rows always include `conditional`, `dynamic`, `via_barrel`, and `confidence`.
- `record_deletion` appends the journal line, marks the health row Red, drops the file from the graph, and removes its pending line. The file does not have to exist.
- `record_changes` matches reasons by exact path, then the longest `dir/` prefix, then the longest glob (`*` and `?`). `--reasons` accepts a JSON object (`{"path": "why"}`) or `PATH=REASON` lines (`-` reads stdin). `--only`, `--green`, `--dry-run`, and deletions are applied. `--green` lists verification failures and leaves those files Yellow. MCP `reasons` may be that object.
- `mark_green` extracts Python public names with a tokenizer (multi-line `__all__` lists, tuples, and `+=`; comments and strings ignored; top-level `def`, `async def`, and `class`, including decorated ones; `.py` and `.pyi`), JS/TS `export` names after comments and strings are masked, and Rust unrestricted `pub` items (`fn`, `struct`, `enum`, `trait`, `mod`, `type`, `const`, `static`, and `pub use` names), plus `pub` methods and associated items on a public type and the items written in a trait impl for that type. Each current name must appear in the wiki. `pub(crate)`, `pub(super)`, `pub(self)`, and `pub(in ...)` are not Rust public names. With a previous baseline, a removed name still wrapped in backticks is `wiki_mentions_removed_symbols`, and a changed public surface with an unchanged wiki hash is `wiki_not_updated_for_api_change`. Go, C/C++, C#, and Java have no symbol extractor, so their rows are `unchecked`. The wiki is `<file>.wiki.md`, then `<file>.md`, the stem beside the source, then the same names under `docs/wiki`, `docs`, `wiki`, `documentation`, and `.wiki`. `health --summary` returns `health_summary` (including `green_breakdown`) without the entry list. `health --format healing-stats` is the stub counts. `--directory` limits health, bootstrap, and suggest-next. A successful mark removes that file's pending line. Pending bullets are `- path: message` (`<reason> — refresh the wiki, then mark-green` after `record-change`). The `(no pending items …)` line shows only while the queue is empty. `session_bootstrap --limit N` caps `files` and adds `files_total`; over MCP the default cap is 100 (`limit: 0` lists every file).
- `suggest-next` adds `review_low_confidence_edges` when a mapped file has a resolved, non-dynamic edge below confidence 0.65. The count is stored while parsing (`low_conf.tsv`) so a warm `update-maps` does not rescan it. It also adds `review_modularity` for a mapped file over `modularity_max_lines` (default 800 physical lines) or `modularity_max_fan_in` (default 12 dependents). A content-changed Yellow action includes `changed_lines`. See *Modularity alerts*.
- `list-paths --depth 0` or `--recursive` lists every file under the prefix. `--max-files` caps that list. `verify-wikis --limit` and `stale-wikis --limit` cap the rows returned. `cycles` adds `severity`, `score`, `external_blast_radius`, `recommendation`, and `reverse_dependencies` (top 20 by inbound edges). `--no-analysis` omits those. `--max-items` caps the cycle list.
- `seed-source-hashes` writes the current hash onto Green rows and does not change status. `--force` replaces a hash that is already stored. `seed-health` still adds Initial-stub rows. `heal-stubs` promotes a stub whose wiki is at least 350 characters (`--min-wiki-length` overrides).
- Health stubs from `update-maps` follow `monitored_paths.txt` when that file lists real paths. If the file is absent, empty, or only a bare `.`, every mapped file is seeded.
- The scan ignores comments and strings. It does not use CPython `ast`. It does read `tsconfig.json` `paths`, `package.json` `exports`, and npm `workspaces` (`*` directory globs). Named re-exports are the barrel follow. Rust reads the root `Cargo.toml` `[package].name`, `[lib].name`, and `[workspace] members` (globs included; hyphens become underscores). It resolves `crate::`, `self::`, `super::`, those crate names, and `mod` to files. `crate::` stays in the file's crate (`tests/*.rs` and `src/bin/*.rs` are their own crates, and a workspace member does not share `crate::` with another member). A package or lib name points at that member's library. When a path ends at a name in a module (`use sp_input::Input;`, `crate::Input`), that module's top-level `use` items are followed to the file that defines the name, and the importer gets that edge as `via_barrel` beside the edge to the module: `pub use m::Name;`, `pub use m::{A, B as C};`, `pub use m::*;`, chains of up to four hops (a longer chain adds no edge), and inside one crate `pub(crate) use` and plain `use` (across crates only `pub` items). A glob import (`use sp_input::*;`) links each name it brings in that the file uses on its own, not after `.` or `::`. A path that goes on past a type right below a crate root (`sp_input::Input::new()`) gets one edge, to the type's definition. Not followed: macro-generated items (the edge goes to the module the `use` names), `#[path]` modules, `use` items inside an inline `mod name { ... }`, re-exports of crates outside the project, method and trait calls. `cfg` is not evaluated; the first `use` that binds a name wins. `wk_cache/rust_exports.tsv` keeps each Rust file's `use` items and item names; when they change, `update-maps` also parses the importers that name a changed entry, and onward through modules that pass the name on (four hops). Accuracy is `accuracy_fixtures_match_frozen_edges`, including the Rust crate layout. This parser has not been run on Babylon.js.
- MCP tools are in groups (`core` always on, `notes`, `health`, `map`, `cycles`, `status`; the table is in the README). `WIKIFIER_TOOLS` / `WIKIFIER_DISABLE` in the server's environment hide groups or single tools from `tools/list`; a hidden tool called anyway returns `isError` naming the switch. An unknown name, or `core` in `WIKIFIER_DISABLE`, stops the server (exit 2). A recommended lean setting is `WIKIFIER_DISABLE=map,cycles,status`, which keeps the whole session loop.
- MCP `tools/call` sets `isError` when the payload has `success: false`. `resources/read` and `prompts/get` answer. Prompts name the tools to call. Optional arguments include `format` (`text` or `json`), `timeout_s`, `directory`, `detail`, `low_confidence_only`, `unresolved_only`, `depth`, `recursive`, `max_files`, `limit`, `max_items`, and a `reasons` object. A call waits at most `timeout_s` or `WIKIFIER_MCP_DEADLINE_S` seconds (default 60) and then returns `timed_out` and `may_still_complete`. An identical journal action, file, and reason inside 120 seconds sets `duplicate_skipped` and does not append another line. A call that leaves out a required argument returns `error_type: "InvalidArguments"` with the accepted and received argument names. Over MCP, `update_maps` omits the edge list unless `edges: true` (`edges_persisted` is the count), and `health` takes `limit` (with `entries_total`) and `summary`. The CLI default is JSON. `--text` prints prose. `health --format text` does the same for health.
- Commands that write health, pending, the map, or the cache take `.wikifier_staging/.lock` before the cache lock. The lock is re-entrant on the same thread, waits 30 seconds, and is stolen when the recorded pid is dead. A timeout returns `error_type: "LockTimeoutError"` and `timed_out: true`.
- Layout. A new project's `init` writes `.wikifier/layout` (`contained`): the path lists, `file_health.md` / `.json`, `pending_updates.md`, `library.md`, `journal/`, `Logged_issues/` and `index.html` live in `.wikifier/`, and `.wikifier_staging/` is `.wikifier/staging/`. Every name in this document is then under `.wikifier/`. Without that file (every project set up by an older `init`) everything stays in the project root. `init` keeps an existing root layout and does not move files; `init --layout root` gives a new project the root layout. `init` replies with `layout`, `state_dir` and `gitignore`: in a git work tree it appends one marked block (`# >>> wikifier state` … `# <<< wikifier state`) to `.gitignore` for the Wikifier files git neither tracks nor ignores (`/.wikifier/` when contained), unless `--no-gitignore`.
- `init` keeps a path list that already has a non-comment entry. When a list is missing it writes the map roots: `src/` when it exists, otherwise every top-level directory that holds a source file (for example `crates/` and `tests/` in a Cargo workspace), otherwise `src/`. It also writes `exclude_patterns.txt`, empty `file_health.md`, `pending_updates.md`, `library.md`, `.wikifier/config`, `.wikifier/marker`, and the `journal/` and `Logged_issues/` directories when those paths are absent. A new config file sets `health_interval_s=30`, `maps_interval_s=600`, `modularity_max_lines=800`, and `modularity_max_fan_in=12`. `--no-copy` skips `index.html`. Otherwise `index.html` is copied only when it is missing.
- `serve` listens on `127.0.0.1:8787` until stopped. It answers `/`, `/__wikifier/api/{bootstrap,file,dependencies,dependents,cycles,journal,diagnostics}`, `/__wikifier/status`, and the project files the dashboard reads (`file_health.json`, `library.md`). `POST /__wikifier/run` accepts `update-maps`, `update-maps --full`, and `check-changes`. `POST /__wikifier/shutdown` stops the process. `monitor` repeats the cheap pass (`check-changes` and the modularity snapshot) on `health_interval_s` (default 30, minimum 1; `--interval` overrides; `WIKIFIER_POLL_INTERVAL` overrides the config). It does not run `update-maps`. `daemon run` uses that same interval for the cheap pass, and runs `update-maps` at start and then at most every `maps_interval_s` / `WIKIFIER_DAEMON_MAPS_INTERVAL` seconds (default 600). A short health interval does not run the map on every tick. `WIKIFIER_DAEMON_MAPS=0` skips the map. State is `.wikifier_staging/wikifier.pid`, `daemon.log`, and `daemon_heartbeat.json` (the latest heartbeat event is `modularity` after a cheap pass). `daemon logs`, `restart`, `install-service`, and `uninstall-service` are supported (systemd user unit on Linux, launchd plist on macOS, Task Scheduler on Windows). `daemon start` refuses readiness `blocked` unless `--force`. `not_ready` may start. `issues` is the same `actions[]` list as `suggest-next`. `library.md` stays the short tree, Mermaid block, and dependency table; cycle severity is on `cycles`, not in that file.

```bash
wikifier --target /abs/project session-bootstrap
wikifier --target /abs/project record-change src/api/client.py "Switched the client: the old one blocked the loop."
# … refresh src/api/client.py.wiki.md …
wikifier --target /abs/project mark-green src/api/client.py "Wiki reflects the new client and retry policy."
```

### Migration v0.6 → v0.7 (package 4.7.0)

- Missing explicit project roots are errors (previously: silent fallback to the current directory).
- `record_change` / `mark_green` normalize paths, require existing files, and return the canonical `file`; `record_change` adds `journaled` / `duplicate_skipped`.
- `record_change` also parses the file into the map when it is a source file in the map scope that is new or changed (one file parsed; its imports resolve against every scoped file). The reply's `map` is `added`, `updated`, `unchanged` or `out_of_scope`; a scope error comes back as `warning` and the change is still recorded. No `update_maps` is needed after adding a file. `--no-map` or `WIKIFIER_RECORD_MAP=0` turns it off. A file that imported the new one before it existed is not parsed again.
- `health` and `check_changes` add `note` (one line) when there is nothing to report: no health rows and no modularity alerts, or no changed file and no alerts.
- `prepare_edit.dependencies[].resolved_path` is populated; `dependents` come from the indexed edge table.
- Python absolute imports now resolve (Django/`src/`-layout graphs were mostly missing before); JS comment/string imports are no longer edges; duplicate edges from overlapping patterns are gone; unresolved relative imports no longer appear as phantom files. Expect more edges and different ACS numbers after the first full `update_maps`.
- Conditional detection only counts *enclosing* guards (most top-level imports were previously flagged conditional).
- New CLI commands: `dependencies`, `dependents`, `heal-stubs`, `healable-stubs`, `healing-stats`, `stale-wikis`, `prune-barrels`, `cycles --json`, `journal --json`, `issues --json`. In the 4.7.0 package those commands lived in Python. They now live in `src/api.rs` and `src/main.rs`.
- `update-maps --stream` persists the map and prints JSON progress on stderr. The 4.7.0 package did this from `wikifier.streaming`.
- MCP no longer shells out; failures are reported, never retried through a second code path.
- `mark_green` verifies the wiki against the code and can now fail (`WikiVerificationError`); pass `force=True` with a reason to override. New entry fields: `public_symbols`, `verification`, `source_mtime_ns`; `health --summary` adds `green_breakdown`.
- `get_dependencies` returns the compact shape by default (`internal`, `external`, `needs_review`); pass `detail="full"` (CLI `--full`) for the previous `imports[]` records.
- `check_changes` watches mapped and Green files regardless of `monitored_paths.txt`; files that were invisible before may turn Yellow on the first run.
- New: `record_changes` / `record-changes`, `verify_wikis` / `verify-wikis`.
- The CLI exits non-zero on failure.

### Human layer (secondary)

`init` copies only `index.html`. Run `wikifier serve` and open `http://localhost:8787/index.html` (browsers block `file://` fetches). It is a read-only view of the same artifacts; `diagnostics.html` is maintainer-only and stays in the Wikifier repo. `wikifier serve` also answers read-only JSON at `/__wikifier/api/*` (`file`, `dependencies`, `dependents`, `cycles`, `journal`, `bootstrap`, `diagnostics`).

- 5.8.0: a reader that answers from the map (`get_dependents`, `get_dependencies`, `get_cycles`, `list_paths`, `prepare_edit`, `get_file_wiki`, `check_changes`, `health`, `validate`, `session_bootstrap` / `get_project_status`, `suggest_next_actions` / `issues` / `get_files_needing_attention`, `get_resolution_diagnostics`, `get_barrel_reports`, `get_incremental_status`) first brings the map up to date when a commit since the last map changed a file it is made from (a source file in the scope, `Cargo.toml`, `package.json`, `tsconfig*.json`, `jsconfig.json`, `map_paths.txt`, `monitored_paths.txt`, `exclude_patterns.txt`). It is the incremental `update_maps` (unchanged files are skipped by size and mtime) and the reply says so in `map_refreshed` with the time it took, or that refreshing failed and the answer comes from the old map. `update_maps` records the commit it saw as `head` in `incremental_status.json`; a commit that touched only documents, tests or folders outside the scope moves nothing. `ready --json` calls a map that is behind a commit `ready` (state `ready`, no `fix`): the summary says `behind the last commit, the next lookup refreshes it`. State `stale` is gone. `why_file`, `search_journal` and the writers do not read the map and do not refresh it. The summary is built from whole clauses (counts, behind, outside the scope, documents, scope) and the least important are dropped to fit 158 characters.
- 5.9.0: the same readers also bring the map up to date when files changed on disk since their rows were written, committed or not (an edit no `record_change` saw, a new file, a deleted one). One walk of the scope compares each file's size and mtime with its row; no file is read. `map_refreshed` then reads `N files (E edited, W new, G gone) changed on disk since the map was made; refreshed it in X ms (P files parsed).` (kinds that are zero are left out; a `map_paths.txt` that names a missing folder says so). `check_changes` is excluded: it reports those files. `map_refreshed` is now also on an error reply (a lookup that fails right after the refresh).` `ready --json` adds a clause `N files (...) changed since the map, the next lookup refreshes it` and stays `ready`.
- 5.7.1: a reader that builds the map on first use writes only `.wikifier_staging/` unless the project already has Wikifier documents in its root (or `.wikifier/`); the reply's `map_note` says so and names `update_maps`, which writes `library.md` and `file_health.*`.
- Round 3 (5.7.0): `wikifier ready [--json]` prints one readiness line (`ready`, `empty`, `stale`, `damaged`) with the call that fixes it. A reader (`get_dependents`, `get_dependencies`, `get_cycles`, `list_paths`, `prepare_edit`) builds the map when there is none, and answers `NotInMap` ("not in the map (scope: ...)") for a path the map does not hold. `update_maps` lists `scope.uncovered` (source folders outside `map_paths.txt`) and takes `add_uncovered: true` / `--add-uncovered`. `record_changes` takes `since: "A..B"` and `from_commits: true` (CLI `--since A..B --from-commits`) to record a merge with the commits' subjects as reasons. Read-only tools carry `readOnlyHint` in `tools/list`.
