//! Stdio MCP (JSON-RPC) over the same functions as the CLI.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use crate::api::{self, MCP_TOOLS};
use crate::jsonutil::{self, Json};
use crate::mcp_groups::{AgentTools, Selection, DISABLE_VAR, TOOLS_VAR};

/// Tool-group state for this server: the selection, the block's warnings, and the AGENTS.md
/// stamp that [`refresh`] compares before every request.
#[derive(Clone)]
pub struct GroupState {
    pub selection: Selection,
    pub warnings: Vec<String>,
    /// A switch is set or AGENTS.md (or GEMINI.md) has an `agent-tools` block. Only then do
    /// `initialize` and `list_core_tools` carry the groups line.
    pub shaped: bool,
    root: Option<PathBuf>,
    active_file: Option<PathBuf>,
    stamp: Option<(std::time::SystemTime, u64)>,
    env_tools: Option<String>,
    env_disable: Option<String>,
}

static STATE: std::sync::Mutex<Option<GroupState>> = std::sync::Mutex::new(None);

/// The notification sent before a response when an AGENTS.md edit changed the tool list.
pub const LIST_CHANGED: &str = r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#;

/// The tools this server exposes. Every tool until [`configure`] runs.
pub fn active() -> Selection {
    groups_state().selection
}

pub fn groups_state() -> GroupState {
    STATE
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .unwrap_or_else(|| GroupState {
            selection: Selection::all(),
            warnings: Vec::new(),
            shaped: false,
            root: None,
            active_file: None,
            stamp: None,
            env_tools: None,
            env_disable: None,
        })
}

impl GroupState {
    fn load(
        root: Option<PathBuf>,
        env_tools: Option<String>,
        env_disable: Option<String>,
    ) -> Result<Self, String> {
        let (active_file, stamp) = match root.as_deref() {
            Some(dir) => {
                let (file, stamp) = resolve_config_file(dir);
                (Some(file), stamp)
            }
            None => (None, None),
        };
        let block = stamp
            .as_ref()
            .and(active_file.as_deref())
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| AgentTools::parse(&text))
            .unwrap_or_default();
        let (selection, warnings) =
            Selection::resolve(env_tools.as_deref(), env_disable.as_deref(), &block)?;
        Ok(GroupState {
            selection,
            warnings,
            shaped: block.found || env_tools.is_some() || env_disable.is_some(),
            root,
            active_file,
            stamp,
            env_tools,
            env_disable,
        })
    }

    /// Block warnings first, then the groups line. `initialize` adds [`GUIDE`] after them.
    pub fn instructions(&self) -> String {
        let mut lines = self.warnings.clone();
        lines.push(self.selection.summary());
        lines.join("\n")
    }
}

fn resolve_config_file(root: &std::path::Path) -> (PathBuf, Option<(std::time::SystemTime, u64)>) {
    let agents = root.join("AGENTS.md");
    if let Some(stamp) = stamp_of(&agents) {
        return (agents, Some(stamp));
    }
    let gemini = root.join("GEMINI.md");
    if let Some(stamp) = stamp_of(&gemini) {
        return (gemini, Some(stamp));
    }
    (agents, None)
}

fn stamp_of(path: &std::path::Path) -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((meta.modified().ok()?, meta.len()))
}

/// Read `WIKIFIER_TOOLS`, `WIKIFIER_DISABLE`, and the `agent-tools` block of AGENTS.md
/// (or GEMINI.md fallback) in the server's project root (`WIKIFIER_PROJECT_ROOT`, else the
/// working directory). `Err` is an environment mistake; the server prints it and exits 2.
pub fn configure() -> Result<(), String> {
    let env = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    let root = env("WIKIFIER_PROJECT_ROOT")
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .filter(|dir| !crate::root_guard::is_unsafe_implicit_root(dir));
    let state = GroupState::load(root, env(TOOLS_VAR), env(DISABLE_VAR))?;
    if let Ok(mut guard) = STATE.lock() {
        *guard = Some(state);
    }
    Ok(())
}

/// Stat AGENTS.md / GEMINI.md (mtime and size) and reload when it changed. True when the exposed
/// tool list changed, so the caller sends [`LIST_CHANGED`] before its response.
pub fn refresh() -> bool {
    let Ok(mut guard) = STATE.lock() else {
        return false;
    };
    let Some(state) = guard.as_mut() else {
        return false;
    };
    let Some(root) = state.root.clone() else {
        return false;
    };
    let (file, stamp) = resolve_config_file(&root);
    if state.active_file.as_deref() == Some(file.as_path()) && stamp == state.stamp {
        return false;
    }
    match GroupState::load(
        Some(root),
        state.env_tools.clone(),
        state.env_disable.clone(),
    ) {
        Ok(next) => {
            let changed = next.selection.enabled() != state.selection.enabled();
            *state = next;
            changed
        }
        Err(_) => {
            state.active_file = Some(file);
            state.stamp = stamp;
            false
        }
    }
}

fn extra_props(name: &str) -> Vec<(&'static str, Json)> {
    let boolean = |description: &str| {
        Json::obj(vec![
            ("type", Json::String("boolean".into())),
            ("description", Json::String(description.into())),
        ])
    };
    let integer = |description: &str| {
        Json::obj(vec![
            ("type", Json::String("integer".into())),
            ("description", Json::String(description.into())),
        ])
    };
    let mut props = vec![
        (
            "timeout_s",
            integer(
                "Stop this call after this many seconds (at most 600). Falls back to WIKIFIER_MCP_DEADLINE_S, then 60.",
            ),
        ),
        (
            "format",
            string_prop(
                "text or json. json is the default. text fills the content string with prose.",
            ),
        ),
        (
            "directory",
            string_prop("Limit the result to this project-relative prefix."),
        ),
        (
            "allow_home_root",
            boolean("Allow indexing $HOME or a filesystem root (refused by default)."),
        ),
        (
            "verbose",
            boolean("Return full unclipped output instead of the compact <=4 KiB default."),
        ),
    ];
    if crate::fresh::reads_map(name) {
        props.push((
            "wait_ms",
            integer(
                "Milliseconds to wait for a cold-start or incremental map refresh before returning non-error indexing progress. Default 5000.",
            ),
        ));
    }
    if takes_worktree(name) {
        props.push((
            "worktree_root",
            string_prop("Absolute path of your git worktree. The answer describes that tree: main's map plus the files your branch added, changed or deleted. Omit on main."),
        ));
    }
    match name {
        "get_dependencies" => props.extend([
            ("detail", string_prop("compact or full. full adds confidence reasons.")),
            ("low_confidence_only", boolean("Keep resolved edges below 0.65 that are not dynamic.")),
            ("unresolved_only", boolean("Keep only imports that did not resolve to a project file.")),
        ]),
        "list_paths" => props.extend([
            ("depth", integer("1 is the folder card. 0 lists every file under the prefix.")),
            ("recursive", boolean("Same as depth 0.")),
            ("max_files", integer("Cap the returned file list. Unset or 0 lists every file.")),
        ]),
        "get_cycles" => props.extend([
            ("max_items", integer("Cycles to list. Default 5; 0 lists every cycle, the same as full.")),
            ("analysis", boolean("Include severity and reverse-dependency ranking. Default true.")),
            ("full", boolean("Every cycle, every file in each cycle, and the whole reverse-dependency ranking.")),
        ]),
        "hot_files" => props.extend([
            ("base", string_prop("Base branch to compare live branches against. Defaults to main, master, or HEAD.")),
            ("min_branches", integer("Minimum number of live branches changing a file to include it. Default 2.")),
            ("limit", integer("Maximum hot files to list. Default 20; 0 lists all.")),
        ]),
        "health" => props.extend([
            ("limit", integer("Entries to return, most actionable first. Default 10; 0 returns every entry, the same as full. entries_total gives the full count.")),
            ("summary", boolean("Return only the green, yellow, and red counts.")),
            ("full", boolean("Every entry, with source hashes.")),
        ]),
        "get_dependents" | "prepare_edit" => props.extend([
            ("limit", integer("Dependents to list: default 50 for get_dependents, 25 for prepare_edit; 0 lists every dependent, the same as full. dependents_total and dependent_dirs summarise the rest.")),
            ("full", boolean("List every dependent.")),
        ]),
        "get_resolution_diagnostics" => props.extend([
            ("limit", integer("Notes and low-confidence edges to list. Default 20; 0 lists all, the same as full. *_total gives the counts.")),
            ("full", boolean("Every note and edge.")),
        ]),
        "session_bootstrap" | "get_project_status" => props.push((
            "limit",
            integer("Cap the files list. Default 100 over MCP; 0 lists every file. files_total gives the count. Orient with map_index and list_paths."),
        )),
        "verify_wikis" => props.extend([
            (
                "limit",
                integer("Failures to list. Unset or 0 lists every failure."),
            ),
            (
                "entropy",
                boolean("Include the 6-entropy-vector summary (rot, bleed, leak, sprawl, decay, scar_tissue)."),
            ),
        ]),
        "suggest_next_actions" => props.push((
            "limit",
            integer("Actions to list, highest priority first. Unset or 0 lists every action; actions_total gives the count when cut."),
        )),
        "journal" | "search_journal" => props.push((
            "limit",
            integer("Entries to list. Unset or 0 lists every entry."),
        )),
        "record_changes" => {
            props.push(("reasons", Json::obj(vec![
                ("type", Json::String("object".into())),
                ("description", Json::String("Map of path, glob, or dir/ to a reason. A string array of PATH=REASON lines also works.".into())),
            ])));
            props.extend([
                ("since", string_prop("Git ref or range. A range such as main..HEAD or HEAD~1..HEAD records the files that range changed (use it at a merge). A single ref records the changes since it. Omit for the working tree.")),
                ("from_commits", boolean("With a range: a file's reason is the subjects of the commits that touched it. Explicit reasons and default win over it.")),
                ("default", string_prop("Reason for every changed file that has none (and no commit subject).")),
                ("dry_run", boolean("List what would be recorded; write nothing.")),
            ]);
        }
        "heal_stubs" | "list_healable_stubs" => props.push(("min_wiki_length", integer("Minimum wiki length. Default 350."))),
        "mark_green" => props.push(("force", boolean("Override a failed wiki check. Requires a reason."))),
        "update_maps" => props.extend([
            ("full", boolean("Rehash every file instead of skipping unchanged size and mtime.")),
            ("max_files", integer("Parse at most this many changed files. Re-run while files_remaining_dirty > 0.")),
            ("add_uncovered", boolean("Add source folders that sit outside the scope (the update_maps reply lists them under scope.uncovered) to map_paths.txt and monitored_paths.txt, then map them.")),
            ("edges", boolean("Include the whole edge list. Off by default: it runs to hundreds of KB on a mid-size repo. Use get_dependencies for one file.")),
        ]),
        _ => {}
    }
    props
}

/// Tools that write main's state (or only list the catalogue) do not offer
/// `worktree_root`; passing it anyway is refused with a reason.
fn takes_worktree(name: &str) -> bool {
    !matches!(
        name,
        "record_change"
            | "record_deletion"
            | "mark_green"
            | "record_changes"
            | "heal_stubs"
            | "seed_source_content_hashes"
            | "list_core_tools"
    )
}

/// Longest `timeout_s` a call may ask for. Claude Code drops an MCP call that is idle for
/// 30 minutes, and then the answer never arrives; 10 minutes leaves room.
pub const MAX_TIMEOUT_S: u64 = 600;

/// Seconds an MCP call may run: `timeout_s`, else `WIKIFIER_MCP_DEADLINE_S`, else 60,
/// always between 1 and [`MAX_TIMEOUT_S`]. A call past it answers `DeadlineExceeded`.
pub fn deadline_s(timeout_arg: Option<u64>, env: Option<&str>) -> u64 {
    timeout_arg
        .or_else(|| env.and_then(|s| s.trim().parse().ok()))
        .unwrap_or(60)
        .clamp(1, MAX_TIMEOUT_S)
}

/// Files listed by an MCP `session_bootstrap` that passes no `limit`.
const MCP_BOOTSTRAP_FILES: usize = 100;

fn string_prop(description: &str) -> Json {
    Json::obj(vec![
        ("type", Json::String("string".into())),
        ("description", Json::String(description.into())),
    ])
}

fn tool_spec(
    name: &str,
) -> (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
) {
    match name {
        "check_changes" => (
            "Which mapped files changed since their last mark-green, plus the modularity alert count. Run before you commit; with worktree_root it compares your branch with main.",
            &["project_root"],
            &[],
        ),
        "record_change" => (
            "Record why one file changed (journal and health). Call after each edit. A new or changed source file joins the map too. Main checkout only.",
            &["project_root", "file", "reason"],
            &[],
        ),
        "record_deletion" => (
            "Record that a mapped file was deleted so it leaves the health matrix. Main checkout only.",
            &["project_root", "file", "reason"],
            &[],
        ),
        "mark_green" => (
            "Mark a file Green once its wiki names the file's public symbols. Main checkout only.",
            &["project_root", "file"],
            &["reason"],
        ),
        "record_changes" => (
            "At a merge, record why these files changed, in one call: since=\"<base>..HEAD\" with from_commits=true uses each file's commit subjects as the reasons. Or pass reasons per file. Other tools' state folders are skipped. Main checkout only.",
            &["project_root"],
            &[],
        ),
        "verify_wikis" => (
            "Check every Green wiki against the public symbols currently in the source.",
            &["project_root"],
            &[],
        ),
        "prepare_edit" => (
            "One call before editing a file: health, changed lines, wiki, what it imports and what imports it (first 25). Cheaper than reading the file and grepping for its importers.",
            &["project_root", "file"],
            &[],
        ),
        "session_bootstrap" => (
            "Start here: readiness, health counts, prioritized actions (including modularity alerts) and the folder map. Pass worktree_root when you work in a git worktree.",
            &["project_root"],
            &[],
        ),
        "suggest_next_actions" => (
            "Return the next agent actions, highest priority first.",
            &["project_root"],
            &[],
        ),
        "list_core_tools" => (
            "List the daily core tools and the full MCP tool catalogue.",
            &["project_root"],
            &[],
        ),
        "list_paths" => (
            "List the mapped files under a prefix, or per-folder counts. A prefix with no mapped files is an error that says why. Faster than walking a large tree.",
            &["project_root"],
            &["prefix"],
        ),
        "search_journal" => (
            "Search the recorded reasons for changes, by file or text: why files changed, which git log does not keep.",
            &["project_root", "query"],
            &["text"],
        ),
        "why_file" => (
            "Why was this file changed: every reason recorded for it, which git log does not keep. Read it before you change a file you did not write, or at a merge conflict.",
            &["project_root", "file"],
            &[],
        ),
        "get_dependencies" => (
            "What a file imports: the project files it resolves to (line, confidence), external crates or packages, and imports that did not resolve. The answer is current: files edited, added or deleted since the map was made (committed or not) are re-read first, and map_refreshed says how many.",
            &["project_root", "file"],
            &[],
        ),
        "get_dependents" => (
            "Who breaks if I change this file: every mapped file that imports it, from resolved imports (Rust mod, crate::, super::, glob imports and pub use re-exports followed to the defining file; JS/TS barrels). Grep misses those and matches comments. Call it before you change a struct, trait, enum, signature or export. First 50, then per-directory counts. The answer is current: files edited, added or deleted since the map was made (committed or not) are re-read first, and map_refreshed says how many. A file the map does not cover is an error, not an empty list.",
            &["project_root", "file"],
            &[],
        ),
        "get_cycles" => (
            "Import cycles in the mapped graph, ranked by severity, with the edge to break. Grep cannot see cycles; call it before you add an import between modules. 5 cycles by default, full for all.",
            &["project_root"],
            &[],
        ),
        "hot_files" => (
            "Files changed across multiple live git branches since the base branch, ranked by branch count and change-journal hits. Call at lane start to spot shared registry files that conflict at merge.",
            &["project_root"],
            &[],
        ),
        "get_resolution_diagnostics" => (
            "Return resolution diagnostics: reason counts plus the first 20 notes and low-confidence edges (full for all).",
            &["project_root"],
            &[],
        ),
        "get_file_wiki" => (
            "The wiki summary kept beside a source file: its role and public surface, shorter than the source.",
            &["project_root", "file"],
            &[],
        ),
        "get_files_needing_attention" => (
            "Files whose health is Red or an actionable Yellow, and modularity alerts, highest priority first.",
            &["project_root"],
            &[],
        ),
        "get_project_status" => (
            "Return the same readiness snapshot as session bootstrap.",
            &["project_root"],
            &[],
        ),
        "get_current_project_root" => (
            "Return the absolute project root this call is using.",
            &["project_root"],
            &[],
        ),
        "get_barrel_reports" => (
            "Return barrel and incremental-resolution status for the current map.",
            &["project_root"],
            &[],
        ),
        "get_incremental_status" => (
            "Return whether the map is incremental and which barrels are recorded.",
            &["project_root"],
            &[],
        ),
        "update_maps" => (
            "Rebuild or refresh the import map. Readers build it on first use and bring it up to date before they answer (map_refreshed in the reply), so call this only to force a full pass, or with add_uncovered=true to include source folders the scope left out.",
            &["project_root"],
            &[],
        ),
        "health" => (
            "Health counts, the 10 most actionable entries (full for all) and modularity alerts: files over the line or fan-in limit. Before you commit from a worktree, pass worktree_root; modularity.new_in_worktree lists files your branch made non-modular.",
            &["project_root"],
            &[],
        ),
        "validate" => (
            "Check health coverage and that the forward and reverse cache indexes agree.",
            &["project_root"],
            &[],
        ),
        "list_healable_stubs" => (
            "List Initial-stub files whose wiki is long enough to heal.",
            &["project_root"],
            &[],
        ),
        "heal_stubs" => (
            "Promote Initial stubs that already have a long enough wiki.",
            &["project_root"],
            &[],
        ),
        "seed_source_content_hashes" => (
            "Seed health rows from the current map without rewriting wikis.",
            &["project_root"],
            &[],
        ),
        "journal" => (
            "Return journal entries, optionally for one date.",
            &["project_root"],
            &[],
        ),
        "issues" => (
            "Return the same prioritized actions as suggest_next_actions.",
            &["project_root"],
            &[],
        ),
        _ => (
            "Run one Wikifier agent operation against project_root.",
            &["project_root"],
            &[],
        ),
    }
}

pub fn tool_schema(name: &str) -> Json {
    let (description, required, optional) = tool_spec(name);
    let mut props = vec![(
        "project_root".into(),
        string_prop("Absolute project root. Optional: defaults to the server's working directory (or WIKIFIER_PROJECT_ROOT)."),
    )];
    let mut fields: Vec<&str> = required
        .iter()
        .copied()
        .chain(optional.iter().copied())
        .filter(|field| *field != "project_root")
        .collect();
    fields.sort();
    fields.dedup();
    for field in fields {
        let desc = match field {
            "file" => "Project-relative source path.",
            "reason" => "Why the file changed, or why a forced mark-green is still accurate.",
            "prefix" => "Project-relative directory prefix. Omit to list the whole map.",
            "query" => "Substring matched against journal file paths and reasons.",
            "text" => "Alias of query.",
            _ => "String argument.",
        };
        props.push((field.into(), string_prop(desc)));
    }
    for (field, schema) in extra_props(name) {
        props.push((field.into(), schema));
    }
    let mut spec = Json::obj(vec![
        ("name", Json::String(name.into())),
        ("description", Json::String(description.into())),
        (
            "inputSchema",
            Json::obj(vec![
                ("type", Json::String("object".into())),
                ("properties", Json::from_pairs(props)),
                (
                    "required",
                    Json::Array(
                        required
                            .iter()
                            .filter(|field| **field != "project_root")
                            .map(|field| Json::String((*field).into()))
                            .collect(),
                    ),
                ),
            ]),
        ),
    ]);
    if READ_ONLY_TOOLS.contains(&name) {
        spec.insert(
            "annotations",
            Json::obj(vec![("readOnlyHint", Json::Bool(true))]),
        );
    }
    spec
}

/// Tools that change nothing outside Wikifier's own rebuildable cache (a reader may build
/// the map on first use). The harness builds its "safe for a reviewer" list from this.
pub const READ_ONLY_TOOLS: &[&str] = &[
    "get_dependencies",
    "get_dependents",
    "get_cycles",
    "hot_files",
    "list_paths",
    "why_file",
    "search_journal",
    "journal",
    "get_file_wiki",
    "prepare_edit",
    "get_resolution_diagnostics",
    "get_barrel_reports",
    "get_incremental_status",
    "list_core_tools",
    "get_current_project_root",
    "list_healable_stubs",
    "suggest_next_actions",
    "issues",
    "get_files_needing_attention",
    "health",
    "validate",
    "verify_wikis",
];

fn jsonrpc_error(id: Json, code: i64, message: impl Into<String>) -> Json {
    Json::obj(vec![
        ("jsonrpc", Json::String("2.0".into())),
        ("id", id),
        (
            "error",
            Json::obj(vec![
                ("code", Json::Int(code)),
                ("message", Json::String(message.into())),
            ]),
        ),
    ])
}

pub fn handle_message(msg: &Json) -> Option<Json> {
    let id = msg.get("id").cloned();
    if let Some(ref id_val) = id {
        if !crate::mcp_compact::is_valid_jsonrpc_id(id_val) {
            return Some(jsonrpc_error(
                Json::Null,
                -32600,
                "Invalid Request: id must be a string, number, or null",
            ));
        }
    }
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    id.as_ref()?;
    let result = match method {
        "initialize" => initialize(),
        "ping" => Json::obj(vec![]),
        "tools/list" => Json::obj(vec![(
            "tools",
            Json::Array(
                MCP_TOOLS
                    .iter()
                    .filter(|n| active().allows(n))
                    .map(|n| tool_schema(n))
                    .collect(),
            ),
        )]),
        "resources/list" => resources_list(),
        "prompts/list" => prompts_list(),
        "resources/read" => resource_read(msg),
        "prompts/get" => prompt_get(msg),
        "tools/call" => call_tool(msg),
        _ => {
            return Some(jsonrpc_error(
                id.unwrap_or(Json::Null),
                -32601,
                format!("Method not found: {method}"),
            ));
        }
    };
    Some(Json::obj(vec![
        ("jsonrpc", Json::String("2.0".into())),
        ("id", id.unwrap_or(Json::Null)),
        ("result", result),
    ]))
}

fn initialize() -> Json {
    let state = groups_state();
    // listChanged is always advertised: an agent may add an agent-tools block mid-session.
    // It is the one field that differs from 5.1.0 when no switch and no block are set.
    let tools = Json::obj(vec![("listChanged", Json::Bool(true))]);
    let mut value = Json::obj(vec![
        ("protocolVersion", Json::String("2024-11-05".into())),
        (
            "capabilities",
            Json::obj(vec![
                ("tools", tools),
                ("resources", Json::obj(vec![])),
                ("prompts", Json::obj(vec![])),
            ]),
        ),
        (
            "serverInfo",
            Json::obj(vec![
                ("name", Json::String("wikifier".into())),
                ("version", Json::String(api::VERSION.into())),
            ]),
        ),
    ]);
    let instructions = if state.shaped {
        crate::fence::defang_untrusted(&format!("{}\n{GUIDE}", state.instructions()))
    } else {
        GUIDE.to_string()
    };
    value.insert("instructions", Json::String(instructions));
    value
}

/// When Wikifier beats grep, in the `initialize` instructions. Agents in M5 used grep
/// for everything because nothing said this.
pub const GUIDE: &str = "Wikifier answers from a resolved import map, not text matches. Prefer it to grep for: get_dependents before you change a struct, trait, enum, signature or export (every importer, including those that reach it through Rust globs or pub use re-exports and JS/TS barrels, which grep misses); get_cycles before you add an import between modules; why_file before you change a file you did not write; health or check_changes before you commit (modularity alerts: a file over the line or fan-in limit). In a git worktree, pass worktree_root (absolute path) to read tools so answers describe your tree, not main. Writers (record_change, mark_green) run on main only. A reply with map_refreshed means the map was older than the files on disk and was brought up to date first (an unrecorded edit, a new or deleted file, a commit); read it, the answer already includes the change.";

fn resources_list() -> Json {
    Json::obj(vec![(
        "resources",
        Json::Array(
            [
                "wikifier://library",
                "wikifier://health",
                "wikifier://pending",
                "wikifier://journal",
            ]
            .into_iter()
            .map(|u| {
                Json::obj(vec![
                    ("uri", Json::String(u.into())),
                    ("name", Json::String(u.into())),
                ])
            })
            .collect(),
        ),
    )])
}

fn prompts_list() -> Json {
    Json::obj(vec![(
        "prompts",
        Json::Array(
            [
                "review_pending_changes",
                "audit_project_health",
                "plan_refactoring",
                "find_architectural_smells",
                "understand_codebase_structure",
                "review_recent_changes",
                "generate_project_health_report",
                "onboard_to_module",
            ]
            .into_iter()
            .map(|n| Json::obj(vec![("name", Json::String(n.into()))]))
            .collect(),
        ),
    )])
}

/// The project root for one call and where it came from: the `project_root` argument, else
/// `WIKIFIER_PROJECT_ROOT`, else the server's working directory. Blank/whitespace strings and
/// non-string values (excluding `null`) fail closed with `InvalidProjectRoot`.
fn resolve_root(args: Option<&Json>) -> Result<(PathBuf, &'static str), Json> {
    if let Some(raw) = args.and_then(|a| a.get("project_root")) {
        match raw {
            Json::Null => {}
            Json::String(given) => {
                let trimmed = given.trim();
                if trimmed.is_empty() {
                    return Err(Json::obj(vec![
                        ("success", Json::Bool(false)),
                        (
                            "error",
                            Json::String(format!(
                                "project root {given:?} (the project_root argument) must be a non-empty path string"
                            )),
                        ),
                        ("error_type", Json::String("InvalidProjectRoot".into())),
                    ]));
                }
                return Ok((PathBuf::from(trimmed), "the project_root argument"));
            }
            _ => {
                return Err(Json::obj(vec![
                    ("success", Json::Bool(false)),
                    (
                        "error",
                        Json::String("project_root must be a string path".into()),
                    ),
                    ("error_type", Json::String("InvalidProjectRoot".into())),
                ]));
            }
        }
    }
    if let Some(var) = std::env::var("WIKIFIER_PROJECT_ROOT")
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        return Ok((PathBuf::from(var), "WIKIFIER_PROJECT_ROOT"));
    }
    Ok((
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        "the server's working directory",
    ))
}

fn call_tool(msg: &Json) -> Json {
    let params = msg.get("params");
    let name = params
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();
    let args = file_alias(&name, params.and_then(|p| p.get("arguments")).cloned());
    if !active().allows(&name) {
        let refusal = Json::obj(vec![
            ("success", Json::Bool(false)),
            ("error", Json::String(active().refusal(&name))),
            ("error_type", Json::String("ToolDisabled".into())),
        ]);
        return tool_result(refusal, false, &name, true, None);
    }
    if let Some(err) = missing_required(&name, args.as_ref()) {
        return tool_result(err, false, &name, true, None);
    }
    let allow_home_root =
        arg_on(args.as_ref(), "allow_home_root") || arg_on(args.as_ref(), "allow-home-root");
    let verbose_arg = arg_on(args.as_ref(), "verbose");
    let max_bytes = args
        .as_ref()
        .and_then(|a| a.get("max_bytes").or_else(|| a.get("max-bytes")))
        .and_then(|value| match value {
            Json::Int(n) if *n > 0 => Some(*n as usize),
            Json::String(s) => s.trim().parse::<usize>().ok().filter(|n| *n > 0),
            _ => None,
        });
    let explicit_root = args
        .as_ref()
        .and_then(|a| a.get("project_root"))
        .and_then(|r| r.as_str())
        .is_some_and(|s| !s.trim().is_empty());
    let textual_early = args
        .as_ref()
        .and_then(|a| a.get("format"))
        .and_then(|v| v.as_str())
        == Some("text");
    let (mut root, mut root_source) = match resolve_root(args.as_ref()) {
        Ok(pair) => pair,
        Err(err) => return tool_result(err, textual_early, &name, true, None),
    };
    let mut flags = BTreeMap::new();
    if allow_home_root {
        flags.insert("allow-home-root".into(), "true".into());
    }
    let mut positional = Vec::new();
    let raw_file = args
        .as_ref()
        .and_then(|a| a.get("file"))
        .and_then(|f| f.as_str())
        .map(str::to_string);
    // When `project_root` was NOT explicitly passed, an absolute `file` inside a valid git
    // repo redirects to that checkout before checking CWD (so launching MCP from `$HOME`
    // still works when the caller passes an absolute repo file path).
    let mut routed_file: Option<String> = None;
    if !explicit_root {
        if let Some(file) = raw_file.as_deref() {
            if let Some((proj, rel)) = crate::scope::project_for_absolute(&root, file) {
                root = proj;
                root_source = "the git repository containing the file path";
                routed_file = Some(rel);
            }
        }
    }
    let resolved_root = match crate::root_guard::resolve_project_root(&root, allow_home_root) {
        Ok(res) => res,
        Err(err) => {
            return tool_result(
                crate::root_guard::root_error_json_with_source(&root, root_source, &err),
                textual_early,
                &name,
                true,
                None,
            );
        }
    };
    let original_root = resolved_root.original;
    let ascended = resolved_root.ascended_to_git_root;
    root = resolved_root.root;
    if let Some(rel) = routed_file {
        positional.push(rel);
    } else if let Some(file) = raw_file.as_deref() {
        // From a folder of projects (already verified not `$HOME`/root), a file path starting
        // with a child project's folder targets that child project.
        match crate::scope::child_project_for(&root, file) {
            Some((child, rel)) => {
                root = child;
                root_source = "the project folder the file path starts with";
                positional.push(rel);
            }
            None => {
                let rebased = if ascended {
                    crate::root_guard::rebase_file_for_root(&original_root, &root, file)
                } else {
                    file.to_string()
                };
                positional.push(rebased);
            }
        }
    }
    if let Some(reason) = args
        .as_ref()
        .and_then(|a| a.get("reason"))
        .and_then(|f| f.as_str())
    {
        positional.push(reason.to_string());
    }
    copy_str(&args, &mut flags, "prefix");
    if let Some(q) = args
        .as_ref()
        .and_then(|a| a.get("query").or_else(|| a.get("text")))
        .and_then(|f| f.as_str())
    {
        flags.insert("query".into(), q.into());
    }
    copy_str(&args, &mut flags, "directory");
    copy_str(&args, &mut flags, "worktree_root");
    copy_str(&args, &mut flags, "since");
    copy_str(&args, &mut flags, "default");
    copy_str(&args, &mut flags, "detail");
    copy_str(&args, &mut flags, "format");
    copy_str(&args, &mut flags, "prefix");
    copy_str(&args, &mut flags, "base");
    if let Some(min_b) = args
        .as_ref()
        .and_then(|a| a.get("min_branches").or_else(|| a.get("min-branches")))
    {
        if let Some(text) = json_text(min_b) {
            flags.insert("min-branches".into(), text);
        }
    }
    if let Some(depth) = args.as_ref().and_then(|a| a.get("depth")) {
        if let Some(text) = json_text(depth) {
            flags.insert("depth".into(), text);
        }
    }
    if let Some(limit) = args
        .as_ref()
        .and_then(|a| a.get("limit").or_else(|| a.get("max_items")))
    {
        if let Some(text) = json_text(limit) {
            flags.insert("limit".into(), text.clone());
            flags.insert("max-items".into(), text);
        }
    }
    if let Some(min) = args.as_ref().and_then(|a| {
        a.get("min_wiki_length")
            .or_else(|| a.get("min-wiki-length"))
    }) {
        if let Some(text) = json_text(min) {
            flags.insert("min-wiki-length".into(), text);
        }
    }
    if arg_on(args.as_ref(), "recursive") {
        flags.insert("recursive".into(), "true".into());
    }
    if arg_on(args.as_ref(), "low_confidence_only") || arg_on(args.as_ref(), "low-confidence-only")
    {
        flags.insert("low-confidence-only".into(), "true".into());
    }
    if arg_on(args.as_ref(), "unresolved_only") || arg_on(args.as_ref(), "unresolved-only") {
        flags.insert("unresolved-only".into(), "true".into());
    }
    if args
        .as_ref()
        .and_then(|a| a.get("analysis"))
        .and_then(|v| v.as_bool())
        == Some(false)
    {
        flags.insert("no-analysis".into(), "true".into());
    }
    if let Some(max) = args
        .as_ref()
        .and_then(|a| a.get("max_files").or_else(|| a.get("max-files")))
    {
        if let Some(text) = json_text(max) {
            flags.insert("max-files".into(), text);
        }
    }
    for key in [
        "full",
        "quiet",
        "stream",
        "green",
        "force",
        "dry_run",
        "dry-run",
        "summary",
        "add_uncovered",
        "from_commits",
        "entropy",
    ] {
        if arg_on(args.as_ref(), key) {
            let stored = key.replace('_', "-");
            flags.insert(stored, "true".into());
        }
    }
    if let Some(only) = args.as_ref().and_then(|a| a.get("only")) {
        match only {
            Json::String(text) => {
                flags.insert("only".into(), text.clone());
            }
            Json::Array(items) => {
                let joined = items
                    .iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                flags.insert("only".into(), joined);
            }
            _ => {}
        }
    }
    if let Some(reasons) = args.as_ref().and_then(|a| a.get("reasons")) {
        match reasons {
            Json::String(text) => {
                flags.insert("reasons".into(), text.clone());
            }
            Json::Array(items) => {
                let joined = items
                    .iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                flags.insert("reasons".into(), joined);
            }
            Json::Object(map) => {
                let joined = map
                    .iter()
                    .filter_map(|(key, value)| {
                        value.as_str().map(|reason| format!("{key}={reason}"))
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                flags.insert("reasons".into(), joined);
            }
            _ => {}
        }
    }
    // Over MCP the edge list is opt-in. Its size grows with the repo and every byte lands in
    // the agent's context; `edges_persisted` still reports the count.
    if name == "update_maps" && !arg_on(args.as_ref(), "edges") {
        flags.insert("quiet".into(), "true".into());
    }
    // The bootstrap file list grows with the repo (about 21 KB at 587 files). Over MCP it
    // is capped unless the caller asks; map_index already gives the folder counts.
    if matches!(name.as_str(), "session_bootstrap" | "get_project_status")
        && !flags.contains_key("limit")
    {
        if verbose_arg {
            flags.insert("limit".into(), "0".into());
        } else {
            flags.insert("limit".into(), MCP_BOOTSTRAP_FILES.to_string());
        }
    }
    let explicit_zero_cap = matches!(
        api::Cap::from_flags(&flags, &["limit", "max-items", "max-files"]),
        api::Cap::All
    );
    let verbose_effective = verbose_arg || arg_on(args.as_ref(), "full") || explicit_zero_cap;
    // Tools whose reply grows with the repository answer compactly unless `full` / `verbose`.
    let compact_limit = if verbose_effective {
        None
    } else {
        // `limit: 0` is "no cap", the same as `full: true` (api::Cap).
        crate::mcp_compact::default_limit(&name).and_then(|default| {
            match api::Cap::from_flags(&flags, &["limit"]) {
                api::Cap::Default => Some(default),
                api::Cap::All => None,
                api::Cap::First(n) => Some(n),
            }
        })
    };
    if let Some(limit) = compact_limit {
        match name.as_str() {
            // The compact form ranks every entry first, so the API must return them all.
            "health" => {
                flags.remove("limit");
                flags.remove("max-items");
            }
            "get_cycles" => {
                flags.insert("max-items".into(), limit.to_string());
            }
            _ => {}
        }
    }
    let textual = flags.get("format").map(|s| s == "text").unwrap_or(false);
    let tool_name = name.clone();
    let from_arg = args
        .as_ref()
        .and_then(|a| a.get("timeout_s"))
        .and_then(|value| match value {
            Json::Int(n) if *n > 0 => Some(*n as u64),
            Json::Float(n) if *n > 0.0 => Some(*n as u64),
            Json::String(text) => text.parse::<u64>().ok().filter(|n| *n > 0),
            _ => None,
        });
    let deadline = deadline_s(
        from_arg,
        std::env::var("WIKIFIER_MCP_DEADLINE_S").ok().as_deref(),
    );
    let wait_ms_arg = crate::warm::parse_wait_ms_json(
        args.as_ref()
            .and_then(|a| a.get("wait_ms").or_else(|| a.get("wait-ms"))),
    );
    let is_read_tool = crate::fresh::reads_map(&tool_name);
    let effective_wait_ms = wait_ms_arg
        .unwrap_or_else(|| crate::warm::DEFAULT_WAIT_MS.min(deadline.saturating_mul(1000)));

    if !root.is_dir() {
        let missing = Json::obj(vec![
            ("success", Json::Bool(false)),
            (
                "error",
                Json::String(format!(
                    "project root {:?} ({root_source}) is not a directory. Omit project_root to use the server's working directory, or pass an absolute path.",
                    root.display().to_string()
                )),
            ),
            ("error_type", Json::String("ProjectRootError".into())),
        ]);
        return tool_result(missing, textual, &tool_name, true, None);
    }

    if is_read_tool {
        if let Some(job) = crate::warm::wait_for_active_job(&root, effective_wait_ms) {
            let progress = crate::warm::indexing_progress_as_json(&job.job_id, &job.progress);
            return tool_result(progress, textual, &tool_name, true, None);
        }
    }

    let needs_build = is_read_tool && crate::warm::needs_build_or_refresh(&root, &tool_name);
    let indexing_job_id = needs_build.then(|| crate::warm::next_job_id("index"));
    if needs_build && effective_wait_ms == 0 {
        let job_id = indexing_job_id
            .clone()
            .unwrap_or_else(|| crate::warm::next_job_id("index"));
        let bg_root = root.clone();
        let bg_job = job_id.clone();
        let opted = crate::layout::opted_in(&bg_root);
        std::thread::spawn(move || {
            let _guard =
                crate::warm::IndexingGuard::enter(&bg_root, bg_job, "building import map", opted);
            if opted {
                let _ = api::warm_refresh_sync(&bg_root, false);
            } else {
                let _ = api::dispatch(&name, &bg_root, &positional, &flags);
            }
        });
        let progress = crate::warm::indexing_progress_as_json(&job_id, "building import map");
        return tool_result(progress, textual, &tool_name, true, None);
    }

    let (tx, rx) = mpsc::channel();
    let worker_job = indexing_job_id.clone();
    std::thread::spawn(move || {
        let _guard = worker_job.map(|job_id| {
            let opted = crate::layout::opted_in(&root);
            crate::warm::IndexingGuard::enter(&root, job_id, "building import map", opted)
        });
        let value = api::dispatch(&name, &root, &positional, &flags);
        let _ = tx.send(value);
    });
    let wait_budget = if needs_build {
        Duration::from_millis(effective_wait_ms)
    } else {
        Duration::from_secs(deadline)
    };
    let value = match rx.recv_timeout(wait_budget) {
        Ok(value) => value,
        Err(mpsc::RecvTimeoutError::Timeout) if needs_build => {
            let job_id = indexing_job_id.unwrap_or_else(|| crate::warm::next_job_id("index"));
            let progress = crate::warm::indexing_progress_as_json(
                &job_id,
                &format!("building import map (exceeded wait_ms={effective_wait_ms})"),
            );
            return tool_result(progress, textual, &tool_name, true, None);
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Json::obj(vec![
            ("success", Json::Bool(false)),
            (
                "error",
                Json::String("mcp worker terminated unexpectedly before producing a reply".into()),
            ),
            ("error_type", Json::String("WorkerDisconnected".into())),
        ]),
        Err(mpsc::RecvTimeoutError::Timeout) => Json::obj(vec![
            ("success", Json::Bool(false)),
            (
                "error",
                Json::String(format!("mcp call exceeded {deadline}s deadline")),
            ),
            ("error_type", Json::String("DeadlineExceeded".into())),
            ("timed_out", Json::Bool(true)),
            ("may_still_complete", Json::Bool(true)),
        ]),
    };
    // Redact high-confidence secrets BEFORE compact byte-budget shaping so
    // truncation can never slice a secret in half before redaction (`MR2-L-6`).
    let value = crate::redact::redact_json(value);
    let value = crate::mcp_compact::shape_mcp_reply(
        &tool_name,
        value,
        compact_limit,
        verbose_effective,
        max_bytes,
    );
    let value = if tool_name == "list_core_tools" && groups_state().shaped {
        with_active_groups(value)
    } else {
        value
    };
    tool_result(value, textual, &tool_name, verbose_effective, max_bytes)
}

/// `list_core_tools` under `WIKIFIER_TOOLS` / `WIKIFIER_DISABLE`: only the tools this
/// server exposes, plus the one-line group summary.
fn with_active_groups(mut value: Json) -> Json {
    for key in ["core", "tools"] {
        if let Some(Json::Array(items)) = value.get(key) {
            let kept: Vec<Json> = items
                .iter()
                .filter(|item| item.as_str().is_some_and(|name| active().allows(name)))
                .cloned()
                .collect();
            value.insert(key, Json::Array(kept));
        }
    }
    value.insert("groups", Json::String(groups_state().instructions()));
    value
}

/// Other spellings of `file` that agents send (`path` is what most tools call it): read as
/// `file` when `file` itself is absent, so the first call answers instead of failing on a
/// name. `file` wins when both are given.
const FILE_ALIASES: &[&str] = &["path", "file_path", "filepath", "filename"];

fn file_alias(name: &str, args: Option<Json>) -> Option<Json> {
    let mut args = args?;
    let takes_file = MCP_TOOLS.contains(&name)
        && tool_schema(name)
            .get("inputSchema")
            .and_then(|s| s.get("properties"))
            .and_then(|p| p.get("file"))
            .is_some();
    if !takes_file {
        return Some(args);
    }
    let has_file = matches!(args.get("file"), Some(Json::String(t)) if !t.trim().is_empty());
    if !has_file {
        let alias = FILE_ALIASES.iter().find_map(|key| match args.get(key) {
            Some(Json::String(t)) if !t.trim().is_empty() => Some(t.clone()),
            _ => None,
        });
        if let Some(value) = alias {
            args.insert("file", Json::String(value));
        }
    }
    Some(args)
}

/// A required argument the client left out fails the call and names the accepted fields,
/// so an agent that guessed `file_path` or `path` can retry at once. Without this the tool
/// ran with an empty path and answered `success: true` with every field empty.
/// `project_root` is exempt: it falls back to WIKIFIER_PROJECT_ROOT, then the cwd.
fn missing_required(name: &str, args: Option<&Json>) -> Option<Json> {
    if !MCP_TOOLS.contains(&name) {
        return None;
    }
    let (_, required, _) = tool_spec(name);
    let present = |key: &str| {
        let value = args.and_then(|a| a.get(key)).or_else(|| {
            (key == "query")
                .then(|| args.and_then(|a| a.get("text")))
                .flatten()
        });
        matches!(value, Some(Json::String(text)) if !text.trim().is_empty())
    };
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|field| *field != "project_root" && !present(field))
        .collect();
    if missing.is_empty() {
        return None;
    }
    let names = |value: Option<&Json>| {
        value
            .and_then(|v| v.as_object())
            .map(|map| map.keys().cloned().collect::<Vec<_>>().join(", "))
            .unwrap_or_default()
    };
    let schema = tool_schema(name);
    let accepted = names(schema.get("inputSchema").and_then(|s| s.get("properties")));
    let given = names(args);
    let given = if given.is_empty() {
        "none".to_string()
    } else {
        given
    };
    Some(Json::obj(vec![
        ("success", Json::Bool(false)),
        (
            "error",
            Json::String(format!(
                "{name} needs {} as a non-empty string. Accepted arguments: {accepted}. Received: {given}.",
                missing.join(", ")
            )),
        ),
        ("error_type", Json::String("InvalidArguments".into())),
    ]))
}

fn tool_result(
    value: Json,
    textual: bool,
    tool_name: &str,
    verbose: bool,
    max_bytes: Option<usize>,
) -> Json {
    let value = crate::fence::defang_json(crate::redact::redact_json(value));
    let is_error = value.get("success").and_then(|s| s.as_bool()) == Some(false);
    let text = if textual {
        let prose = crate::text_out::render(tool_name, &value).unwrap_or_else(|| value.to_string());
        let safe_prose = crate::redact::redact_secrets(&prose);
        crate::fence::defang_untrusted(&crate::mcp_compact::shape_mcp_text(
            &safe_prose,
            verbose,
            max_bytes,
        ))
    } else {
        value.to_string()
    };
    Json::obj(vec![
        (
            "content",
            Json::Array(vec![Json::obj(vec![
                ("type", Json::String("text".into())),
                ("text", Json::String(text)),
            ])]),
        ),
        ("structuredContent", value),
        ("isError", Json::Bool(is_error)),
    ])
}

fn copy_str(args: &Option<Json>, flags: &mut BTreeMap<String, String>, key: &str) {
    if let Some(text) = args
        .as_ref()
        .and_then(|a| a.get(key))
        .and_then(|v| v.as_str())
    {
        flags.insert(key.into(), text.into());
    }
}

fn json_text(value: &Json) -> Option<String> {
    match value {
        Json::String(text) => Some(text.clone()),
        Json::Int(n) => Some(n.to_string()),
        _ => None,
    }
}

fn arg_on(args: Option<&Json>, key: &str) -> bool {
    match args.and_then(|a| a.get(key)) {
        Some(Json::Bool(v)) => *v,
        Some(Json::String(text)) => text == "true" || text == "1",
        _ => false,
    }
}

fn read_confined_resource(root: &std::path::Path, rel: &str) -> Result<String, Json> {
    let path = crate::layout::path(root, rel);
    if let Err(err) = crate::confinement::ensure_confined_path(root, &path) {
        return Err(Json::obj(vec![
            ("success", Json::Bool(false)),
            ("error", Json::String(err)),
            ("error_type", Json::String("PathTraversalError".into())),
        ]));
    }
    if path.exists() || crate::root_guard::is_symlink_or_junction(&path, None) {
        if !crate::worktree::path_allowed(root, &path) {
            return Err(Json::obj(vec![
                ("success", Json::Bool(false)),
                (
                    "error",
                    Json::String(format!(
                        "resource path escapes project root: {}",
                        path.display()
                    )),
                ),
                ("error_type", Json::String("PathTraversalError".into())),
            ]));
        }
        return Ok(std::fs::read_to_string(&path).unwrap_or_default());
    }
    Ok(String::new())
}

fn resource_read(msg: &Json) -> Json {
    let params = msg.get("params");
    let uri = params
        .and_then(|p| p.get("uri"))
        .and_then(|u| u.as_str())
        .unwrap_or("");
    let allow_home_root = arg_on(params, "allow_home_root") || arg_on(params, "allow-home-root");
    let (raw_root, _) = match resolve_root(params) {
        Ok(pair) => pair,
        Err(err) => return err,
    };
    let root = match crate::root_guard::resolve_project_root(&raw_root, allow_home_root) {
        Ok(res) => res.root,
        Err(err) => return crate::root_guard::root_error_json(&err),
    };
    let raw_text = match uri {
        "wikifier://library" => match read_confined_resource(&root, "library.md") {
            Ok(t) => t,
            Err(e) => return e,
        },
        "wikifier://health" => match read_confined_resource(&root, "file_health.md") {
            Ok(t) => t,
            Err(e) => return e,
        },
        "wikifier://pending" => match read_confined_resource(&root, "pending_updates.md") {
            Ok(t) => t,
            Err(e) => return e,
        },
        "wikifier://journal" => {
            let jdir = crate::worktree::state(&root, "journal");
            if let Err(err) = crate::confinement::ensure_confined_path(&root, &jdir) {
                return Json::obj(vec![
                    ("success", Json::Bool(false)),
                    ("error", Json::String(err)),
                    ("error_type", Json::String("PathTraversalError".into())),
                ]);
            }
            let entries = match crate::artifacts::read_journal_checked(&root, None) {
                Ok(e) => e,
                Err(err) => {
                    return Json::obj(vec![
                        ("success", Json::Bool(false)),
                        ("error", Json::String(err)),
                        ("error_type", Json::String("PathTraversalError".into())),
                    ])
                }
            };
            let mut text = String::new();
            for entry in entries {
                let _ = std::fmt::Write::write_fmt(
                    &mut text,
                    format_args!(
                        "## [{}] {}\n**File:** {}\n**Reason:** {}\n",
                        entry.stamp, entry.action, entry.file, entry.reason
                    ),
                );
            }
            text
        }
        _ => {
            return Json::obj(vec![
                ("success", Json::Bool(false)),
                ("error", Json::String(format!("unknown resource {uri}"))),
                ("error_type", Json::String("ResourceNotFound".into())),
            ])
        }
    };
    let redacted = crate::redact::redact_secrets(&raw_text);
    let fenced = crate::fence::fence_resource_body(&redacted);
    Json::obj(vec![(
        "contents",
        Json::Array(vec![Json::obj(vec![
            ("uri", Json::String(uri.into())),
            ("mimeType", Json::String("text/markdown".into())),
            ("text", Json::String(fenced)),
        ])]),
    )])
}

fn prompt_get(msg: &Json) -> Json {
    let name = msg
        .get("params")
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .unwrap_or("");
    if name.is_empty() {
        return Json::obj(vec![
            ("success", Json::Bool(false)),
            ("error", Json::String("missing prompt name".into())),
            ("error_type", Json::String("PromptNotFound".into())),
        ]);
    }
    let text = prompt_text(name).to_string();
    Json::obj(vec![
        ("description", Json::String(name.into())),
        (
            "messages",
            Json::Array(vec![Json::obj(vec![
                ("role", Json::String("user".into())),
                (
                    "content",
                    Json::obj(vec![
                        ("type", Json::String("text".into())),
                        ("text", Json::String(text)),
                    ]),
                ),
            ])]),
        ),
    ])
}

fn prompt_text(name: &str) -> &'static str {
    match name {
        "review_pending_changes" => "Review pending documentation work.\n1. session_bootstrap() for actions[].\n2. For each actionable file: prepare_edit(file), get_file_wiki(file), get_dependents(file).\n3. Refresh the wiki, then mark_green(file). Never skip record_change after code edits.",
        "audit_project_health" => "Audit documentation health.\n1. get_project_status.\n2. get_files_needing_attention.\n3. search_journal for recent activity.\n4. suggest_next_actions and report priorities from actions[].",
        "plan_refactoring" => "Plan a refactor of the target file.\n1. get_dependents for the blast radius.\n2. get_dependencies with detail=full and read confidence.\n3. get_cycles and use severity plus the break hint when the file is in a cycle.",
        "find_architectural_smells" => "Find architectural smells.\nCycles: get_cycles and rank by severity and external_blast_radius.\nFragile edges: get_dependencies with low_confidence_only=true.\nHubs: files with many get_dependents results.",
        "understand_codebase_structure" => "Onboard to this codebase.\n1. session_bootstrap, then list_paths for the folders you need.\n2. prepare_edit, get_dependencies, and get_dependents for the key files.\n3. get_cycles for structural risks.",
        "review_recent_changes" => "Review recent activity.\n1. search_journal and journal for record-change entries.\n2. why_file on each changed file: is it Green again?\n3. Report files that were recorded but not marked green.",
        "generate_project_health_report" => "Write a project health report.\nInclude green, yellow, and red counts, the files needing attention, the most depended-on modules, and cycle severity.",
        "onboard_to_module" => "Understand one module.\n1. get_file_wiki.\n2. get_dependencies with detail=full.\n3. get_dependents.\n4. get_cycles when the file is in a cycle.\nSummarize its role, fragile edges, and blast radius.",
        _ => "Use Wikifier. Call session_bootstrap, then check_changes, then act only on Red and actionable Yellow files.",
    }
}

pub fn serve_stdio() -> Result<(), String> {
    // A typo in WIKIFIER_TOOLS / WIKIFIER_DISABLE stops the server, so the MCP client
    // shows it as failed instead of serving a silently different tool set.
    // A block mistake in AGENTS.md only warns: an agent wrote it and reads the warning.
    crate::hints::set_mcp_server();
    if let Err(message) = configure() {
        eprintln!("{message}");
        std::process::exit(2);
    }
    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = std::io::stdout().lock();
    let mut raw_buf = Vec::new();
    loop {
        match crate::mcp_compact::read_bounded_line(
            &mut reader,
            &mut raw_buf,
            crate::mcp_compact::MAX_MCP_LINE_BYTES,
        )
        .map_err(|e| e.to_string())?
        {
            crate::mcp_compact::LineRead::Eof => break,
            crate::mcp_compact::LineRead::TooLarge(id) => {
                let err = jsonrpc_error(
                    id.unwrap_or(Json::Null),
                    -32600,
                    "Invalid Request: line exceeds maximum size",
                );
                writeln!(stdout, "{err}").map_err(|e| e.to_string())?;
                stdout.flush().map_err(|e| e.to_string())?;
                continue;
            }
            crate::mcp_compact::LineRead::Line => {}
        }
        let line = match std::str::from_utf8(&raw_buf) {
            Ok(s) => s,
            Err(_) => {
                let err = jsonrpc_error(Json::Null, -32700, "Parse error: invalid UTF-8");
                writeln!(stdout, "{err}").map_err(|e| e.to_string())?;
                stdout.flush().map_err(|e| e.to_string())?;
                continue;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg = match jsonutil::parse(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = jsonrpc_error(Json::Null, -32700, format!("Parse error: {e}"));
                writeln!(stdout, "{err}").map_err(|e| e.to_string())?;
                stdout.flush().map_err(|e| e.to_string())?;
                continue;
            }
        };
        if !matches!(msg, Json::Object(_)) {
            let err = jsonrpc_error(Json::Null, -32600, "Invalid Request: expected JSON object");
            writeln!(stdout, "{err}").map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
            continue;
        }
        if refresh() {
            writeln!(stdout, "{LIST_CHANGED}").map_err(|e| e.to_string())?;
        }
        if let Some(resp) = handle_message(&msg) {
            writeln!(stdout, "{resp}").map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
