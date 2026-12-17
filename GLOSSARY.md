# Wikifier Controlled Glossary

Canonical status terms, verification states, layout modes, hygiene issue codes, and entropy vectors across Wikifier CLI, MCP, and generated artifacts. All code (`src/api.rs`, `src/layout.rs`, `src/ready.rs`, `src/wiki_hygiene.rs`) is the source of truth for these exact strings.

## Health Statuses (`file_health.json` / `file_health.md`)

| Canonical Term | Exact Value | Meaning |
| :--- | :--- | :--- |
| Green | `🟢 Green` | Wiki matches current source (or accepted baseline). Read-only until source changes. |
| Yellow (actionable) | `🟡 Yellow` (`reason != "Initial stub"`) | Recorded edit (`record-change`) or detected byte drift (`check-changes`). Refresh wiki, then `mark_green`. |
| Yellow (Initial stub) | `🟡 Yellow` (`reason == "Initial stub"`) | Mapped source file without a wiki yet. Do not bulk-wiki; document when editing. |
| Red | `🔴 Red` | Tracked file missing on disk or retired via `record_deletion`. |

## Verification States (`HealthRow.verification`, `green_breakdown`)

| Canonical Term | Meaning |
| :--- | :--- |
| `verified` | Public symbols extracted (`Python`, `JS/TS`, `Rust`, `Go`, `C`, `C++`, `C#`, `Java`) and matched in the wiki at identifier boundaries (`wiki_verdict` passed). |
| `unchecked` | No symbol extractor exists for the file extension (e.g., Markdown, JSON, shell). Never labeled `verified`. |
| `no_wiki` | Marked Green with no wiki file present (allowed in map-first workflows). |
| `forced` | Overridden with `force: true` and an explicit reason despite `wiki_verdict` issues. |
| `legacy` | Marked Green by an older release before verification tracking existed. |
| `deleted` | Recorded deletion (`🔴 Red`). |

## Readiness Tiers (`session_bootstrap.readiness`, `autonomous-status`)

| Canonical Term | Meaning |
| :--- | :--- |
| `ready_for_daemon` | Complete map, lean scope, no Red rows, and no actionable Yellow rows. Safe for unattended monitoring. |
| `ready_with_agent_wiki_work` | Complete map and lean scope, no Red rows, but actionable Yellow rows await wiki refresh. |
| `not_ready` | One or more Red rows (missing/deleted files) exist in health. |
| `map_ok_scope_risk` | Container root, missing configured `map_paths.txt` folder, or unsafe scope warnings. |
| `blocked` | Map or health matrix is absent or empty. |

## Ready CLI States (`wikifier ready --json`, `state`)

| Canonical Term | Meaning |
| :--- | :--- |
| `ready` | Disk cache exists and answers immediately (auto-refreshing if behind git HEAD or disk edits), or a container root where lookups target the child project named by the file path or `project_root`. |
| `empty` | No disk cache yet; read lookups run in memory without writing files. |
| `damaged` | `map_paths.txt` names a non-existent folder. |

## Storage Layouts (`src/layout.rs`)

| Canonical Term | Meaning |
| :--- | :--- |
| `contained` | Default layout for new `init`. State lives under `.wikifier/` and `/.wikifier/` is registered in `.git/info/exclude` (never modifying `.gitignore`) so `git status` stays clean; per-file `*.wiki.md` beside sources stay Git-trackable and any `.wikifier/` file can be explicitly tracked with `git add -f`. |
| `root` | Legacy layout for repositories that already keep `file_health.*`, `library.md`, `map_paths.txt`, and `journal/` in the project root, with cache in `.wikifier_staging/` and untracked state excluded in `.git/info/exclude`. |
| un-opted-in read | Read lookup on a repository without `.wikifier/` or root state; executes purely in memory (`src/ephemeral.rs`) and creates zero files or directories. |

## Verification Issue Codes (`wiki_verdict`, `verify_wikis`)

| Code | Meaning |
| :--- | :--- |
| `undocumented_new_symbols` | Extracted public symbol missing from wiki at identifier boundaries (not a substring of another word). |
| `wiki_mentions_removed_symbols` | Removed baseline symbol still appears in backticks in the wiki. |
| `wiki_not_updated_for_api_change` | Public symbol surface changed since last mark-green while wiki bytes stayed identical. |
| `unescaped_table_pipe` | Unescaped `\|` inside a Markdown table row breaks GFM column count or inline code span (`#188`). |
| `cross_wiki_duplication` | Pair of checked wikis shares 5-gram prose Jaccard overlap `>= 0.25`. |

## Six Entropy Vectors (`verify_wikis --entropy`, `#18`)

Each vector reports `count`, `status` (`clean` when `0`, `elevated` when `> 0`), `oracle`, and `signals`:

| Vector | Definition | Deterministic Oracle |
| :--- | :--- | :--- |
| `rot` | Stale or drifted docs vs. live code | Failed Green wikis + content-changed Yellow rows |
| `bleed` | Cross-module coupling and cyclic dependencies | Tarjan import cycles + `fan_in` modularity alerts |
| `leak` | Format, scope, or resolution boundary leaks | Unescaped table pipes (`#188`) + uncovered dirs + actionable low-confidence edges |
| `sprawl` | Duplicated prose and oversized files | Cross-wiki Jaccard duplicate pairs + `line_count` modularity alerts |
| `decay` | Missing, unhealed, or unverified docs | Red missing rows + unhealed Initial stubs + `no_wiki`/`unchecked` Green rows |
| `scar_tissue` | Overrides, backlog, and repeated churn | `forced` Green overrides + `pending_updates.md` items + files with `>= 3` `record-change` journal entries |

## Retired / Non-Canonical Synonyms

| Avoid | Use Instead |
| :--- | :--- |
| `clean` / `ok` / `passing` (for a health row) | `🟢 Green` with explicit `verification` (`verified`, `unchecked`, `no_wiki`, `forced`, `legacy`) |
| `dirty` / `outdated` (for a health row) | `🟡 Yellow` (actionable) or `rot` entropy vector |
| `broken` / `missing` (for a health row) | `🔴 Red` |
| `unverified` (for `HealthRow.verification`) | `unchecked` (no extractor) or reject during `mark_green`/`heal_stubs` |
| `blank stub` / `todo row` | `🟡 Yellow` with `reason: "Initial stub"` |
| `gitignored .wikifier` (in `contained` layout) | Durability-split `.wikifier/staging/` in `.git/info/exclude` |
