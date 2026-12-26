//! One function per agent-facing operation. CLI and MCP both call these.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use crate::artifacts::{self, HealthRow, JournalEntry};
use crate::cache::{self, FileUpdate, Session};
use crate::hints;
use crate::jsonutil::Json;
use crate::scope::{self, Scope};
use crate::sha256::{content_sha256_prefixed, file_sha256_prefixed};
use crate::timeutil::local_stamp;

pub struct MapRun {
    pub full: bool,
    pub quiet: bool,
    pub directory: Option<String>,
    pub max_files: Option<usize>,
    pub stream: bool,
}

fn lock_or_fail(root: &Path) -> Result<crate::project_lock::ProjectLock, Json> {
    crate::project_lock::ProjectLock::acquire(root).map_err(|err| {
        let kind = if err.contains("locked") {
            "LockTimeoutError"
        } else {
            "LockError"
        };
        let mut value = fail(kind, err);
        if kind == "LockTimeoutError" {
            value.insert("timed_out", Json::Bool(true));
        }
        value
    })
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const MCP_TOOLS: &[&str] = &[
    "check_changes",
    "record_change",
    "record_deletion",
    "mark_green",
    "record_changes",
    "verify_wikis",
    "prepare_edit",
    "session_bootstrap",
    "suggest_next_actions",
    "list_core_tools",
    "list_paths",
    "search_journal",
    "why_file",
    "get_dependencies",
    "get_dependents",
    "get_cycles",
    "hot_files",
    "get_resolution_diagnostics",
    "get_file_wiki",
    "get_files_needing_attention",
    "get_project_status",
    "get_current_project_root",
    "get_barrel_reports",
    "get_incremental_status",
    "update_maps",
    "health",
    "validate",
    "list_healable_stubs",
    "heal_stubs",
    "seed_source_content_hashes",
    "journal",
    "issues",
];

fn ok(pairs: Vec<(&str, Json)>) -> Json {
    let mut all = vec![("success", Json::Bool(true))];
    all.extend(pairs);
    Json::obj(all)
}

fn fail(error_type: &str, error: impl Into<String>) -> Json {
    Json::obj(vec![
        ("success", Json::Bool(false)),
        ("error", Json::String(error.into())),
        ("error_type", Json::String(error_type.into())),
    ])
}

/// The scope as one phrase for an answer: `crates, games` or `whole tree`.
fn scope_phrase(scope: &Scope) -> String {
    if scope.full_tree || scope.prefixes.is_empty() {
        "whole tree".to_string()
    } else {
        scope.prefixes.join(", ")
    }
}

thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static LOOKUP_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    #[allow(clippy::missing_const_for_thread_local)]
    static REFRESHED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    #[allow(clippy::missing_const_for_thread_local)]
    static STALE_INFO: std::cell::RefCell<Option<(Option<i64>, Option<String>)>> =
        const { std::cell::RefCell::new(None) };
}

/// A reader that answers from the map brings it up to date first when the map is older than
/// the project: a commit changed a file the map is made from (see `fresh::check`), or a file
/// changed on disk since its row was written, committed or not (`fresh::disk_changes`; an
/// edit no `record-change` saw, a new file, a deleted one). Incremental: files whose size
/// and mtime match are skipped, so a few changed files cost a walk plus their parse. The
/// reply says it happened and how long it took (`map_refreshed`), also when the reply is an
/// error; a refresh that fails says so and the answer comes from the map as it was.
/// `check_changes` is left out of the disk check: it reports those very files.
fn refresh_if_behind(root: &Path, name: &str) {
    let behind = match crate::fresh::check(root, None) {
        crate::fresh::Verdict::Current => false,
        crate::fresh::Verdict::Unchanged(head) => {
            crate::fresh::record_head(root, &head);
            false
        }
        crate::fresh::Verdict::Behind => true,
    };
    let on_disk = if behind || matches!(name, "check-changes" | "check_changes") {
        None
    } else {
        crate::fresh::disk_changes(root).filter(|found| found.total() > 0)
    };
    if !behind && on_disk.is_none() {
        return;
    }
    let cause = match &on_disk {
        Some(found) => found.cause(),
        None => "The map was behind the last commit".to_string(),
    };
    let started = std::time::Instant::now();
    let run = MapRun {
        full: false,
        quiet: true,
        directory: None,
        max_files: None,
        stream: false,
    };
    // Files that changed on disk are the only ones to hash and parse; the walk still finds
    // the deleted ones and the rest keep their rows without another stat.
    let built = match on_disk.as_ref().filter(|found| !found.scope_error) {
        Some(found) => update_maps_inner(root, &run, Some(&found.parse), true),
        None => update_maps_lookup(root, &run),
    };
    let note = if built.get("success").and_then(|s| s.as_bool()) == Some(true) {
        let parsed = match built.get("files_parsed") {
            Some(Json::Int(n)) => *n,
            _ => 0,
        };
        format!(
            "{cause}; refreshed it in {} ms ({parsed} files parsed).",
            started.elapsed().as_millis()
        )
    } else {
        let why = built
            .get("error")
            .and_then(|s| s.as_str())
            .unwrap_or("the build failed");
        let cause = if on_disk.is_some() {
            cause
        } else {
            "The map is behind the last commit".to_string()
        };
        STALE_INFO.with(|c| {
            *c.borrow_mut() = Some((
                crate::fresh::behind_commits(root),
                crate::fresh::analysed_at(root),
            ));
        });
        format!(
            "{cause} and refreshing it failed: {why}. This answer may be out of date; to retry call {}.",
            crate::hints::call("update_maps", "", "wikifier update-maps")
        )
    };
    REFRESHED.with(|c| *c.borrow_mut() = Some(note));
}

fn note_lookup_only() {
    LOOKUP_ONLY.with(|c| c.set(true));
}

/// The one-line reply field for a call that built the map for lookups only.
pub fn lookup_only_note() -> String {
    format!(
        "Map built in memory for lookups only; no files written. {} writes library.md and file_health.",
        crate::hints::name("update_maps", "wikifier update-maps")
    )
}

/// C5: a reader asked for the map and there is none. Build it now (about 800 files take
/// seconds) instead of answering from nothing. A build that cannot run, or finds no
/// files, is an error-shaped answer that names the cause and the next call.
fn ensure_map(root: &Path) -> Result<(), Json> {
    if !cache::all_paths(root).is_empty() {
        return Ok(());
    }
    let scope = scope::detect_lean(root);
    if scope.container {
        return Err(fail("NotOneProject", scope::container_note(root, &scope)));
    }
    let built = update_maps_lookup(
        root,
        &MapRun {
            full: false,
            quiet: true,
            directory: None,
            max_files: None,
            stream: false,
        },
    );
    if built.get("success").and_then(|s| s.as_bool()) != Some(true) {
        let why = built
            .get("error")
            .and_then(|s| s.as_str())
            .unwrap_or("the build failed");
        return Err(fail(
            "MapUnavailable",
            format!(
                "There is no map of {} yet and building it failed: {why}. Fix the scope in map_paths.txt, then call {}.",
                root.display(),
                crate::hints::call("update_maps", "", "wikifier update-maps")
            ),
        ));
    }
    if cache::all_paths(root).is_empty() {
        let scope = scope::detect(root);
        return Err(fail(
            "EmptyMap",
            format!(
                "The map of {} holds no files after a build (scope: {}). Put the source folders in map_paths.txt, then call {}.",
                root.display(),
                scope_phrase(&scope),
                crate::hints::call("update_maps", "", "wikifier update-maps")
            ),
        ));
    }
    Ok(())
}

/// Why `rel` is not in the map, in one sentence with the call that fixes it where there is one.
fn not_in_map_note(root: &Path, rel: &str) -> String {
    let scope = scope::detect(root);
    let mut note = format!("{rel} is not in the map (scope: {})", scope_phrase(&scope));
    if let Some((dir, n)) = scope::uncovered_home(&scope, rel) {
        note.push_str(&format!(
            ". {dir}/ holds {n} source files outside the scope; to include it: {}",
            crate::hints::call(
                "update_maps",
                "{\"add_uncovered\":true}",
                "wikifier update-maps --add-uncovered"
            )
        ));
    } else if !scope::is_source(Path::new(rel)) {
        note.push_str(". It is not a source file type the map parses");
    } else {
        note.push_str(&format!(
            ". It is outside the scope or excluded by exclude_patterns.txt; {} shows what is mapped",
            hints::name("list_paths", "wikifier list-paths")
        ));
    }
    note
}

/// The `NotInMap` answer: the reason as `error` and as `why_empty` (the lookup's list would
/// be empty because the file is not mapped, not because nothing imports it), and the
/// folders that are in the map as `scope_prefixes`.
fn not_in_map(root: &Path, rel: &str) -> Json {
    let note = not_in_map_note(root, rel);
    let scope = scope::detect_lean(root);
    let mut value = fail("NotInMap", note.clone());
    value.insert("why_empty", Json::String(note));
    value.insert(
        "scope_prefixes",
        Json::Array(scope.prefixes.iter().cloned().map(Json::String).collect()),
    );
    value
}

/// Validates that a caller-supplied file path stays strictly within `root` (rejecting
/// `..` traversal, out-of-root absolute paths, escaping symlinks/junctions, and device paths).
fn checked_rel_file(root: &Path, file: &str) -> Result<String, Json> {
    crate::root_guard::validate_repo_file(root, file).map_err(|msg| fail("PathTraversalError", msg))
}

/// A lookup on a path that is not in the map. `strict` (dependents, dependencies) refuses
/// any path the map does not hold, even one on disk: an empty dependents list must only
/// ever mean "mapped, and nothing imports it". A lenient lookup lets a file that exists on
/// disk through (a new file, a wiki read) and fails only for a path found nowhere.
fn unknown_file(root: &Path, rel: &str, strict: bool) -> Option<Json> {
    let clean = match checked_rel_file(root, rel) {
        Ok(c) => c,
        Err(err) => return Some(err),
    };
    let rel = clean.as_str();
    if rel.is_empty() {
        return Some(fail(
            "ValueError",
            "file is required: pass a project-relative path such as src/main.rs",
        ));
    }
    if let Err(err) = ensure_map(root) {
        return Some(err);
    }
    if cache::all_paths(root).iter().any(|p| p == rel) {
        return None;
    }
    let on_disk = root.join(rel).exists();
    // A source file inside the scope that the map has not seen yet (new, or the map is
    // behind): bring the map up to date once, then look again.
    if on_disk && scope::is_source(Path::new(rel)) && scope::in_scope(&scope::detect(root), rel) {
        let _ = update_maps_lookup(
            root,
            &MapRun {
                full: false,
                quiet: true,
                directory: None,
                max_files: None,
                stream: false,
            },
        );
        if cache::all_paths(root).iter().any(|p| p == rel) {
            return None;
        }
    }
    if on_disk && !strict {
        return None;
    }
    if on_disk {
        return Some(not_in_map(root, rel));
    }
    Some(fail(
        "FileNotFound",
        format!(
            "{rel} is not on disk under {} and not in the map. Pass a path relative to the project root; {} shows the mapped files.",
            root.display(),
            hints::name("list_paths", "wikifier list-paths")
        ),
    ))
}

/// The one rule for every count cap (`limit`, `max_items`, `max_files`) on every tool,
/// CLI and MCP: absent means the tool's default, `0` means no cap (every item, the same
/// as MCP `full: true`), and `N` means at most N. A value that is not a whole number is
/// ignored, as if absent. Every cap is read through [`Cap::from_flags`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    Default,
    All,
    First(usize),
}

impl Cap {
    pub fn parse(raw: Option<&str>) -> Cap {
        match raw.map(str::trim).and_then(|s| s.parse::<usize>().ok()) {
            None => Cap::Default,
            Some(0) => Cap::All,
            Some(n) => Cap::First(n),
        }
    }

    /// The first of `keys` present in `flags`.
    pub fn from_flags(flags: &BTreeMap<String, String>, keys: &[&str]) -> Cap {
        Cap::parse(
            keys.iter()
                .find_map(|key| flags.get(*key))
                .map(|s| s.as_str()),
        )
    }

    /// The cap for a tool whose default is every item (the API and the CLI).
    pub fn max(self) -> Option<usize> {
        match self {
            Cap::First(n) => Some(n),
            Cap::Default | Cap::All => None,
        }
    }
}

/// `limit` caps the bootstrap `files` list and adds `files_total`. `0` or no limit keeps
/// every file. `map_index` and `list_paths` are the way to orient on a large tree.
fn cap_files(mut value: Json, flags: &BTreeMap<String, String>) -> Json {
    let limit = Cap::from_flags(flags, &["limit"]).max();
    if let (Some(limit), Some(Json::Array(files))) = (limit, value.get("files")) {
        if files.len() > limit {
            let total = files.len();
            let kept = files[..limit].to_vec();
            value.insert("files", Json::Array(kept));
            value.insert("files_total", Json::Int(total as i64));
        }
    }
    value
}

fn root_or_err(root: Option<&Path>) -> Result<PathBuf, Json> {
    let root = match root {
        Some(p) => p.to_path_buf(),
        None => std::env::current_dir().map_err(|e| fail("ProjectRootError", e.to_string()))?,
    };
    if !root.is_dir() {
        return Err(fail(
            "ProjectRootError",
            format!("project root does not exist: {}", root.display()),
        ));
    }
    Ok(root)
}

fn scope_json(scope: &Scope) -> Json {
    let mut value = Json::obj(vec![
        ("ok", Json::Bool(scope.ok)),
        ("container", Json::Bool(scope.container)),
        ("child_project_count", Json::Int(scope.child_count as i64)),
        (
            "child_project_sample",
            Json::Array(
                scope
                    .child_sample
                    .iter()
                    .cloned()
                    .map(Json::String)
                    .collect(),
            ),
        ),
        ("bare_dot_monitor", Json::Bool(scope.bare_dot)),
        ("full_tree", Json::Bool(scope.full_tree)),
        (
            "missing_dirs",
            Json::Array(
                scope
                    .missing_dirs
                    .iter()
                    .cloned()
                    .map(Json::String)
                    .collect(),
            ),
        ),
        (
            "prefixes",
            Json::Array(scope.prefixes.iter().cloned().map(Json::String).collect()),
        ),
        (
            "from_git",
            Json::Array(scope.from_git.iter().cloned().map(Json::String).collect()),
        ),
        (
            "warnings",
            Json::Array(scope.warnings.iter().cloned().map(Json::String).collect()),
        ),
    ]);
    if !scope.uncovered.is_empty() {
        value.insert(
            "uncovered",
            Json::Array(
                scope
                    .uncovered
                    .iter()
                    .map(|(dir, n)| {
                        Json::obj(vec![
                            ("dir", Json::String(dir.clone())),
                            ("source_files", Json::Int(*n as i64)),
                        ])
                    })
                    .collect(),
            ),
        );
    }
    value
}

/// One line naming the folders outside the scope and the call that adds them.
fn uncovered_note(scope: &Scope) -> Option<String> {
    if scope.uncovered.is_empty() {
        return None;
    }
    let list = scope
        .uncovered
        .iter()
        .map(|(d, n)| format!("{d}/ ({n} source files)"))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "source folders outside the scope ({}): {list}. Dependents of files there come back as not in the map. To include them: {}",
        scope.prefixes.join(", "),
        crate::hints::call("update_maps", "{\"add_uncovered\":true}", "wikifier update-maps --add-uncovered"),
    ))
}

fn is_red(status: &str) -> bool {
    status.contains("Red") || status.contains('🔴')
}

fn is_yellow(status: &str) -> bool {
    status.contains("Yellow") || status.contains('🟡')
}

fn is_green(status: &str) -> bool {
    status.contains("Green") || status.contains('🟢')
}

fn health_file_present(root: &Path) -> bool {
    crate::worktree::state(root, "file_health.json").is_file()
        || crate::worktree::state(root, "file_health.md").is_file()
}

fn readiness_of(
    scope: &Scope,
    has_map: bool,
    rows: &[crate::artifacts::HealthRow],
    has_health_file: bool,
) -> &'static str {
    // A container or a missing configured directory is a scope risk even when
    // there is no health matrix yet. Do not call that ready_for_daemon.
    if scope.container || !scope.missing_dirs.is_empty() {
        return "map_ok_scope_risk";
    }
    if !has_map || !has_health_file || rows.is_empty() {
        return "blocked";
    }
    if !scope.ok {
        return "map_ok_scope_risk";
    }
    if rows.iter().any(|r| is_red(&r.status)) {
        return "not_ready";
    }
    if rows
        .iter()
        .any(|r| is_yellow(&r.status) && r.reason != "Initial stub")
    {
        return "ready_with_agent_wiki_work";
    }
    "ready_for_daemon"
}

pub fn update_maps(root: &Path) -> Json {
    update_maps_opts(root, false, false)
}

/// `full` rehashes every file, including ones whose size and mtime still match.
/// `quiet` keeps `edges_persisted` and omits the edge list.
pub fn update_maps_opts(root: &Path, full: bool, quiet: bool) -> Json {
    update_maps_run(
        root,
        &MapRun {
            full,
            quiet,
            directory: None,
            max_files: None,
            stream: false,
        },
    )
}

pub fn update_maps_run(root: &Path, run: &MapRun) -> Json {
    update_maps_inner(root, run, None, false)
}

/// The map build a reader starts on first use or to catch up: the same build, but in a
/// project that has no Wikifier documents it writes the cache only (see [`layout::opted_in`]).
fn update_maps_lookup(root: &Path, run: &MapRun) -> Json {
    update_maps_inner(root, run, None, true)
}

/// Incremental cache warm used by `wikifier warm` / `--warm`: refreshes only files whose
/// mtime/size or git commit changed when a cache already exists, or builds the lookup-only
/// cache on first run without writing root docs if the project has not opted in.
pub(crate) fn warm_refresh_sync(root: &Path, full: bool) -> Json {
    let run = MapRun {
        full,
        quiet: true,
        directory: None,
        max_files: None,
        stream: false,
    };
    if !full && !cache::all_paths(root).is_empty() {
        let behind = matches!(
            crate::fresh::check(root, None),
            crate::fresh::Verdict::Behind
        );
        if !behind {
            if let Some(found) = crate::fresh::disk_changes(root)
                .filter(|found| !found.scope_error && found.total() > 0)
            {
                let res = update_maps_inner(root, &run, Some(&found.parse), true);
                if !crate::layout::opted_in(root) {
                    let _ = crate::layout::ensure_gitignore(root, INDEX_HTML);
                }
                return res;
            }
        }
    }
    let res = update_maps_lookup(root, &run);
    if !crate::layout::opted_in(root) && res.get("success").and_then(|v| v.as_bool()) == Some(true)
    {
        let _ = crate::layout::ensure_gitignore(root, INDEX_HTML);
    }
    res
}

/// `only`: parse just these files (when they are in scope and new or changed). The walk
/// still runs, so their imports resolve against every scoped file and deleted files leave
/// the map, but no other file is hashed or parsed. `record_change` uses this to put a new
/// file in the map without a separate `update-maps`.
fn update_maps_inner(
    root: &Path,
    run: &MapRun,
    only: Option<&BTreeSet<String>>,
    lookup: bool,
) -> Json {
    let _lock = match lock_or_fail(root) {
        Ok(lock) => lock,
        Err(err) => return err,
    };
    let full = run.full;
    let quiet = run.quiet;
    // Read before the walk: a commit that lands during it must not be counted as seen.
    let head_at_start = crate::fresh::head_sha(root);
    let mut scope = scope::detect(root);
    if scope.container {
        return ok(vec![
            ("readiness", Json::String("map_ok_scope_risk".into())),
            ("map_complete", Json::Bool(false)),
            ("full_tree", Json::Bool(false)),
            ("parseable_files", Json::Int(0)),
            ("files_parsed", Json::Int(0)),
            ("files_remaining_dirty", Json::Int(0)),
            ("edges", Json::Array(vec![])),
            ("scope", scope_json(&scope)),
            ("message", Json::String(scope::container_note(root, &scope))),
        ]);
    }
    if let Some(dir) = run
        .directory
        .as_ref()
        .map(|s| s.trim().trim_matches('/'))
        .filter(|s| !s.is_empty())
    {
        let path = root.join(dir);
        if !path.is_dir() {
            return fail("ScopeError", format!("missing map directory: {dir}"));
        }
        scope.prefixes = vec![dir.to_string()];
        scope.full_tree = false;
        scope.missing_dirs.clear();
        scope.ok = true;
    }
    if !scope.missing_dirs.is_empty() {
        return fail(
            "ScopeError",
            format!("missing map directory: {}", scope.missing_dirs.join(", ")),
        );
    }
    stream_event(
        run.stream,
        Json::obj(vec![
            ("event", Json::String("update_maps".into())),
            ("phase", Json::String("start".into())),
        ]),
    );
    let files = match scope::collect(root, &scope) {
        Ok(f) => f,
        Err(e) => return fail("ScopeError", e),
    };
    let mut session = match Session::open(root) {
        Ok(session) => session,
        Err(err) => {
            let kind = if err.contains("locked") {
                "CacheLocked"
            } else {
                "CacheError"
            };
            return fail_warnings(kind, err, &[]);
        }
    };
    let mut seen = BTreeSet::new();
    let mut skipped = 0i64;
    let mut hashed = 0i64;
    let mut to_parse: Vec<(PathBuf, String, u128, u64, String)> = Vec::new();
    for file in &files {
        let rel = scope::rel_of(root, file);
        seen.insert(rel.clone());
        if only.is_some_and(|set| !set.contains(&rel)) {
            continue;
        }
        let (mtime, size) = cache::stat_ns(file).unwrap_or((0, 0));
        let known = session.known(&rel);
        let reparse = session.needs_parse(&rel);
        let stat_hit = !full
            && !reparse
            && known
                .as_ref()
                .is_some_and(|(old_mtime, old_size, old_hash)| {
                    *old_mtime != 0
                        && *old_mtime == mtime
                        && *old_size == size
                        && old_hash.starts_with("sha256:")
                });
        if stat_hit {
            skipped += 1;
            continue;
        }
        let bytes = fs::read(file).unwrap_or_default();
        let hash = content_sha256_prefixed(&bytes);
        let (mtime, size) = if mtime == 0 && size == 0 {
            cache::stat_ns(file).unwrap_or((0, bytes.len() as u64))
        } else {
            (mtime, if size == 0 { bytes.len() as u64 } else { size })
        };
        hashed += 1;
        if let Some((_, _, old_hash)) = &known {
            if !reparse && old_hash == &hash && old_hash.starts_with("sha256:") {
                session.note_stat(&rel, mtime, size);
                continue;
            }
        }
        to_parse.push((file.clone(), rel, mtime, size, hash));
    }
    let mut files_remaining_dirty = 0i64;
    if let Some(limit) = run.max_files {
        if to_parse.len() > limit {
            files_remaining_dirty = (to_parse.len() - limit) as i64;
            to_parse.truncate(limit);
        }
    }
    let changed_paths: Vec<PathBuf> = to_parse
        .iter()
        .map(|(path, _, _, _, _)| path.clone())
        .collect();
    let mut analysis = if to_parse.is_empty() {
        crate::parse::Analysis {
            facts: BTreeMap::new(),
            scans: std::collections::HashMap::new(),
            warnings: Vec::new(),
        }
    } else if changed_paths.len() == files.len() && only.is_none() {
        crate::parse::analyze_files(root, &files)
    } else {
        crate::parse::analyze_changed(root, &files, &changed_paths)
    };
    let mut export_sigs = crate::export_sigs::Sigs::load(root);
    reparse_reexport_importers(
        root,
        &files,
        &seen,
        &session,
        &mut export_sigs,
        &mut analysis,
        &mut to_parse,
    );
    let mut warnings = analysis.warnings.clone();
    if run.directory.is_none() {
        warnings.extend(uncovered_note(&scope));
    }
    let mut low_conf_updates = Vec::new();
    for (path, rel, mtime, size, hash) in &to_parse {
        let _ = path;
        let fact = analysis.facts.get(rel);
        let dsts = fact.map(|f| f.dsts.clone()).unwrap_or_default();
        let scan = analysis.scans.get(rel);
        let barrel = scan
            .map(|s| {
                s.imports.iter().any(|i| {
                    matches!(
                        i.kind,
                        crate::parse::Kind::ExportFrom | crate::parse::Kind::ExportStar
                    )
                })
            })
            .unwrap_or(false);
        let imports: Vec<String> = scan
            .map(|s| s.imports.iter().map(|i| i.spec.clone()).collect())
            .unwrap_or_default();
        let barrel_dsts: Vec<String> = dsts.iter().cloned().collect();
        let edge_lines = fact
            .map(|f| {
                f.internal
                    .iter()
                    .map(|edge| {
                        cache::format_edge_line(
                            &edge.dst,
                            edge.line,
                            &edge.names,
                            edge.conditional,
                            edge.dynamic,
                            edge.via_barrel,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let low_count = fact
            .map(|f| {
                let flags: Vec<(bool, bool, bool)> = f
                    .internal
                    .iter()
                    .map(|edge| (edge.conditional, edge.dynamic, edge.via_barrel))
                    .collect();
                crate::low_conf::count_edges(&flags)
            })
            .unwrap_or(0);
        low_conf_updates.push((rel.clone(), low_count));
        let external = fact.map(|f| f.external.clone()).unwrap_or_default();
        let unresolved = fact.map(|f| f.unresolved.clone()).unwrap_or_default();
        if run.stream {
            stream_event(
                true,
                Json::obj(vec![
                    ("event", Json::String("update_maps".into())),
                    ("phase", Json::String("parsed".into())),
                    ("file", Json::String(rel.clone())),
                ]),
            );
        }
        session.upsert(&FileUpdate {
            rel: rel.clone(),
            mtime_ns: *mtime,
            size: *size,
            hash: hash.clone(),
            imports,
            dsts,
            edge_lines,
            external,
            unresolved,
        });
        if barrel {
            session.stage_barrel(rel, &barrel_dsts);
        }
    }
    let parsed = to_parse.len() as i64;
    let stale: Vec<String> = session
        .rels()
        .into_iter()
        .filter(|rel| !seen.contains(rel))
        .collect();
    for rel in &stale {
        session.remove(rel);
        export_sigs.forget(rel);
    }
    crate::low_conf::store_updates(root, &low_conf_updates, &stale);
    let mut edge_pairs: Vec<(String, String)> = Vec::new();
    if !quiet {
        for rel in &seen {
            for dst in session.dsts_of(rel) {
                edge_pairs.push((rel.clone(), dst));
            }
        }
    }
    let edge_n: i64 = if quiet {
        seen.iter()
            .map(|rel| session.dsts_of(rel).len() as i64)
            .sum()
    } else {
        edge_pairs.len() as i64
    };
    let cache_changed = session.has_changes();
    if let Err(err) = session.commit() {
        let kind = if err.contains("locked") {
            "CacheLocked"
        } else {
            "CacheError"
        };
        return fail_warnings(kind, err, &warnings);
    }
    if let Err(err) = export_sigs.save(root) {
        warnings.push(format!("rust export signatures: {err}"));
    }
    // A lookup that builds the map in a project with no Wikifier documents keeps to the
    // cache: it writes no `file_health.*` and no `library.md` (5.7.1). A lookup also never
    // overwrites git-tracked documents, so a read call cannot dirty `git status`.
    let documents =
        !lookup || (crate::layout::opted_in(root) && !crate::layout::has_tracked_docs(root));
    if lookup && !crate::layout::opted_in(root) {
        note_lookup_only();
    }
    if documents {
        let _ = seed_health_from_map(root, &stale);
    }
    // A worktree overlay builds library.md and the folder cards only when something asks
    // for them (session_bootstrap), then keeps them current when an edge changes. Writing
    // them on every overlay refresh cost 1.5 s on a large Rust workspace.
    let write_maps = if !documents {
        false
    } else if crate::worktree::is_overlay(root) {
        (parsed > 0 || !stale.is_empty()) && artifacts::folder_card(root, "").is_some()
    } else {
        cache_changed || !crate::maps_out::current(root)
    };
    if write_maps {
        if let Err(err) = crate::maps_out::write(root) {
            warnings.push(format!("map artifacts: {err}"));
        }
    }
    // Keep untracked generated files and `.wikifier_staging/` excluded in `.git/info/exclude`
    // so `update-maps` and read refreshes leave `git status` clean without modifying `.gitignore`.
    if !crate::worktree::is_overlay(root) {
        let _ = crate::layout::ensure_gitignore(root, INDEX_HTML);
    }
    let map_complete = files_remaining_dirty == 0;
    let mut status = Json::obj(vec![
        ("map_complete", Json::Bool(map_complete)),
        ("files_remaining_dirty", Json::Int(files_remaining_dirty)),
        ("files_parsed", Json::Int(parsed)),
        ("files_skipped", Json::Int(skipped)),
        (
            "directory",
            Json::String(run.directory.clone().unwrap_or_default()),
        ),
        ("parser", Json::String("regex+reexport".into())),
        ("analysed_at", Json::String(crate::timeutil::utc_iso())),
    ]);
    // The commit the whole map matches. A run limited to one folder or a file budget does not
    // move it: the older commit stays, so the next reader finishes the job.
    let complete_run = run.directory.is_none() && map_complete;
    let head = if complete_run {
        head_at_start
    } else {
        crate::maps_out::read_status(root)
            .get("head")
            .and_then(|h| h.as_str())
            .map(str::to_string)
    };
    if let Some(head) = head {
        status.insert("head", Json::String(head));
    }
    // A one-file run says nothing about the rest of the map, so it keeps the last status.
    if only.is_none() {
        if let Err(err) = crate::maps_out::write_status(root, &status) {
            warnings.push(format!("incremental status: {err}"));
        }
    }
    let edge_json = Json::Array(
        edge_pairs
            .into_iter()
            .map(|(src, dst)| {
                Json::obj(vec![("src", Json::String(src)), ("dst", Json::String(dst))])
            })
            .collect(),
    );
    stream_event(
        run.stream,
        Json::obj(vec![
            ("event", Json::String("update_maps".into())),
            ("phase", Json::String("done".into())),
            ("map_complete", Json::Bool(map_complete)),
            ("files_remaining_dirty", Json::Int(files_remaining_dirty)),
        ]),
    );
    let mut reply = ok(vec![
        ("map_complete", Json::Bool(map_complete)),
        ("files_remaining_dirty", Json::Int(files_remaining_dirty)),
        ("full_tree", Json::Bool(scope.full_tree)),
        ("parseable_files", Json::Int(files.len() as i64)),
        ("files_parsed", Json::Int(parsed)),
        ("files_hashed", Json::Int(hashed)),
        ("files_skipped", Json::Int(skipped)),
        ("rehash", Json::Bool(full)),
        ("edges_persisted", Json::Int(edge_n)),
        ("edges_omitted", Json::Bool(quiet)),
        ("edges", edge_json),
        ("scope", scope_json(&scope)),
        ("cache_backend", Json::String("wk_cache".into())),
        ("parser", Json::String("regex+reexport".into())),
        (
            "warnings",
            Json::Array(warnings.into_iter().map(Json::String).collect()),
        ),
    ]);
    if let Some(set) = only {
        let in_scope: Vec<Json> = set
            .iter()
            .filter(|rel| seen.contains(*rel))
            .map(|rel| Json::String(rel.clone()))
            .collect();
        reply.insert("only_in_scope", Json::Array(in_scope));
    }
    reply
}

/// Put `rels` in the map when they are scoped sources that are new or changed: one parse
/// each, no other file hashed. Returns, per file, `added`, `updated`, `unchanged` or
/// `out_of_scope`, plus a warning when the map could not be touched (a scope error).
fn map_recorded(root: &Path, rels: &[String]) -> (Vec<(String, &'static str)>, Option<String>) {
    let mut out = Vec::new();
    let sources: BTreeSet<String> = rels
        .iter()
        .filter(|rel| scope::is_source(Path::new(rel.as_str())))
        .cloned()
        .collect();
    for rel in rels {
        if !sources.contains(rel) {
            out.push((rel.clone(), "out_of_scope"));
        }
    }
    if sources.is_empty() {
        return (out, None);
    }
    let before = cache::index_by_path(root);
    let run = MapRun {
        full: false,
        quiet: true,
        directory: None,
        max_files: None,
        stream: false,
    };
    let reply = update_maps_inner(root, &run, Some(&sources), false);
    if reply.get("success").and_then(|v| v.as_bool()) != Some(true) {
        let err = reply
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("map update failed")
            .to_string();
        return (out, Some(format!("map not updated: {err}")));
    }
    let in_scope: BTreeSet<String> = match reply.get("only_in_scope") {
        Some(Json::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => BTreeSet::new(),
    };
    let after = cache::index_by_path(root);
    crate::fresh::advance_head_if_covered(root, &in_scope);
    for rel in &sources {
        let state = if !in_scope.contains(rel) {
            "out_of_scope"
        } else if !before.contains_key(rel) {
            "added"
        } else if before.get(rel).map(|r| &r.2) != after.get(rel).map(|r| &r.2) {
            "updated"
        } else {
            "unchanged"
        };
        out.push((rel.clone(), state));
    }
    let warning = reply
        .get("message")
        .and_then(|v| v.as_str())
        .map(|m| format!("map not updated: {m}"));
    (out, warning)
}

/// `record-change` maps the file unless `--no-map` or `WIKIFIER_RECORD_MAP=0`.
fn record_map_enabled(flag_off: bool) -> bool {
    !flag_off
        && std::env::var("WIKIFIER_RECORD_MAP")
            .map(|v| v.trim() != "0")
            .unwrap_or(true)
}

/// A Rust file whose `use` items or item names changed can move other files'
/// `via_barrel` edges: parse its importers again in this run (see `export_sigs`).
fn reparse_reexport_importers(
    root: &Path,
    files: &[PathBuf],
    seen: &BTreeSet<String>,
    session: &Session,
    sigs: &mut crate::export_sigs::Sigs,
    analysis: &mut crate::parse::Analysis,
    to_parse: &mut Vec<(PathBuf, String, u128, u64, String)>,
) {
    let parsed: BTreeSet<String> = to_parse.iter().map(|(_, rel, ..)| rel.clone()).collect();
    let changed = sigs.update(
        parsed
            .iter()
            .filter_map(|rel| analysis.scans.get(rel).map(|scan| (rel, scan))),
    );
    if changed.is_empty() {
        return;
    }
    let extra = crate::export_sigs::importers_to_reparse(
        root,
        changed,
        |rel| session.importers_of(rel),
        &parsed,
        seen,
    );
    if extra.is_empty() {
        return;
    }
    let paths: Vec<PathBuf> = files
        .iter()
        .filter(|file| extra.contains(&scope::rel_of(root, file)))
        .cloned()
        .collect();
    let more = crate::parse::analyze_changed(root, files, &paths);
    for path in paths {
        let rel = scope::rel_of(root, &path);
        let bytes = fs::read(&path).unwrap_or_default();
        let (mtime, size) = cache::stat_ns(&path).unwrap_or((0, bytes.len() as u64));
        to_parse.push((path, rel, mtime, size, content_sha256_prefixed(&bytes)));
    }
    sigs.update(more.scans.iter());
    analysis.facts.extend(more.facts);
    analysis.scans.extend(more.scans);
    analysis.warnings.extend(more.warnings);
}

fn stream_event(stream: bool, value: Json) {
    if stream {
        eprintln!("{value}");
    }
}

fn fail_warnings(error_type: &str, error: impl Into<String>, warnings: &[String]) -> Json {
    let mut value = fail(error_type, error);
    value.insert(
        "warnings",
        Json::Array(warnings.iter().cloned().map(Json::String).collect()),
    );
    value
}

fn attach_warning(mut value: Json, warning: Option<String>) -> Json {
    if let Some(warning) = warning {
        value.insert("warnings", Json::Array(vec![Json::String(warning)]));
    }
    value
}

fn seed_health_from_map(root: &Path, stale: &[String]) -> Result<(), String> {
    let mut rows = artifacts::read_health_checked(root)?;
    let mut changed = false;
    if !stale.is_empty() && !crate::worktree::is_overlay(root) {
        let stale_set: BTreeSet<&str> = stale.iter().map(String::as_str).collect();
        let before = rows.len();
        rows.retain(|r| !stale_set.contains(r.file.as_str()));
        if rows.len() != before {
            changed = true;
        }
    }
    let known: BTreeSet<String> = rows.iter().map(|r| r.file.clone()).collect();
    let stamp = local_stamp();
    let scoped = monitored_seed_prefixes(root);
    let indexed = cache::index_by_path(root);
    for rel in cache::all_paths(root) {
        if let Some(prefixes) = &scoped {
            if !prefixes.iter().any(|prefix| under_prefix(prefix, &rel)) {
                continue;
            }
        }
        if known.contains(&rel) {
            continue;
        }
        let path = root.join(&rel);
        let hash = cache::hash_if_unchanged(&path, indexed.get(&rel))
            .unwrap_or_else(|| file_sha256_prefixed(&path).unwrap_or_default());
        rows.push(HealthRow::new(
            rel,
            "🟡 Yellow",
            stamp.clone(),
            "Initial stub",
            hash,
            "no_wiki",
        ));
        changed = true;
    }
    if changed || !crate::worktree::state(root, "file_health.json").is_file() && !rows.is_empty() {
        artifacts::write_health(root, &rows)?;
    }
    Ok(())
}

/// `None` seeds every mapped file: `monitored_paths.txt` is absent, empty, or only a bare `.`.
/// A list of real paths seeds only those files and directories.
fn monitored_seed_prefixes(root: &Path) -> Option<Vec<String>> {
    if !crate::worktree::state(root, "monitored_paths.txt").is_file() {
        return None;
    }
    let entries = scope::read_path_list(root, "monitored_paths.txt");
    if entries.is_empty() {
        None
    } else {
        Some(entries)
    }
}

pub fn seed_source_hashes(root: &Path, force: bool, directory: Option<&str>) -> Json {
    let _lock = match lock_or_fail(root) {
        Ok(lock) => lock,
        Err(err) => return err,
    };
    let mut rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => return fail("CorruptStoreError", e),
    };
    let mut seeded = 0i64;
    let mut skipped_has_hash = 0i64;
    let mut skipped_not_green = 0i64;
    let mut skipped_missing = 0i64;
    for row in &mut rows {
        if let Some(dir) = directory
            .map(|d| d.trim_matches('/'))
            .filter(|d| !d.is_empty())
        {
            if !under_prefix(dir, &row.file) {
                continue;
            }
        }
        if !is_green(&row.status) {
            skipped_not_green += 1;
            continue;
        }
        if row.source_hash.starts_with("sha256:") && !force {
            skipped_has_hash += 1;
            continue;
        }
        let path = root.join(&row.file);
        if !path.is_file() {
            skipped_missing += 1;
            continue;
        }
        let hash = file_sha256_prefixed(&path).unwrap_or_default();
        if hash.is_empty() {
            skipped_missing += 1;
            continue;
        }
        row.source_hash = hash;
        row.source_mtime_ns = cache::stat_ns(&path)
            .map(|(mtime, _)| mtime.to_string())
            .unwrap_or_default();
        seeded += 1;
    }
    if seeded > 0 {
        if let Err(err) = artifacts::write_health(root, &rows) {
            return fail("HealthError", err);
        }
    }
    ok(vec![
        ("seeded", Json::Int(seeded)),
        ("skipped_has_hash", Json::Int(skipped_has_hash)),
        ("skipped_not_green", Json::Int(skipped_not_green)),
        ("skipped_missing", Json::Int(skipped_missing)),
        ("force", Json::Bool(force)),
    ])
}

pub fn mapped_edges(root: &Path) -> BTreeSet<(String, String)> {
    cache::edges(root)
}

pub fn load_dependencies(root: &Path, rel: &str) -> Json {
    dependency_report(root, rel, false)
}

fn missing_file_error(root: &Path, rel: &str) -> Json {
    fail(
        "FileNotFound",
        format!(
            "{rel} is not on disk under {} and not in the map. Pass a path relative to the project root; {} shows the mapped files.",
            root.display(),
            hints::name("list_paths", "wikifier list-paths")
        ),
    )
}

fn empty_file_error() -> Json {
    fail(
        "ValueError",
        "file is required: pass a project-relative path such as src/main.rs",
    )
}

fn render_dependency_report(
    rel: &str,
    view: &cache::DependencyView,
    full: bool,
    cycled: &BTreeSet<(String, String)>,
) -> Json {
    let internal: Vec<Json> = view
        .internal
        .iter()
        .map(|edge| {
            edge_record(
                edge,
                full,
                cycled.contains(&(rel.to_string(), edge.path.clone())),
            )
        })
        .collect();
    let mut pairs = vec![
        ("file", Json::String(rel.into())),
        (
            "detail",
            Json::String(if full { "full" } else { "compact" }.into()),
        ),
        ("internal", Json::Array(internal.clone())),
        (
            "external",
            Json::Array(view.external.iter().cloned().map(Json::String).collect()),
        ),
        (
            "needs_review",
            Json::Array(
                view.unresolved
                    .iter()
                    .cloned()
                    .map(|(raw, line, reason)| {
                        Json::obj(vec![
                            ("raw", Json::String(raw)),
                            ("line", Json::Int(line)),
                            ("reason", Json::String(reason)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ];
    if full {
        pairs.push(("imports", Json::Array(internal)));
    }
    ok(pairs)
}

pub fn dependency_report(root: &Path, rel: &str, full: bool) -> Json {
    let rel = match checked_rel_file(root, rel) {
        Ok(r) => r,
        Err(err) => return err,
    };
    let rel = rel.as_str();
    if rel.is_empty() {
        return empty_file_error();
    }
    if crate::ephemeral::is_unopted_empty(root) {
        let map = match crate::ephemeral::EphemeralMap::build(root) {
            Ok(map) => map,
            Err(err) => return err,
        };
        note_lookup_only();
        if !map.contains(rel) {
            return if root.join(rel).exists() {
                not_in_map(root, rel)
            } else {
                missing_file_error(root, rel)
            };
        }
        let view = map.dependency_view(rel);
        let cycled = if full {
            cycle_pairs_from(&map.edges)
        } else {
            BTreeSet::new()
        };
        return render_dependency_report(rel, &view, full, &cycled);
    }
    if let Some(err) = unknown_file(root, rel, true) {
        return err;
    }
    match cache::load_dependency_view(root, rel) {
        Ok(view) => {
            let cycled = if full {
                cycle_pairs(root)
            } else {
                BTreeSet::new()
            };
            render_dependency_report(rel, &view, full, &cycled)
        }
        Err(e) => fail("CacheError", e),
    }
}

fn edge_record(edge: &cache::InternalEdge, full: bool, in_cycle: bool) -> Json {
    let mut pairs = vec![
        ("path".into(), Json::String(edge.path.clone())),
        ("line".into(), Json::Int(edge.line)),
        (
            "names".into(),
            Json::Array(edge.names.iter().cloned().map(Json::String).collect()),
        ),
        ("conditional".into(), Json::Bool(edge.conditional)),
        ("dynamic".into(), Json::Bool(edge.dynamic)),
        ("via_barrel".into(), Json::Bool(edge.via_barrel)),
        ("confidence".into(), Json::Float(edge.confidence())),
    ];
    if full {
        pairs.push(("resolved_path".into(), Json::String(edge.path.clone())));
        pairs.push(("confidence_score".into(), Json::Float(edge.confidence())));
        pairs.push((
            "confidence_reasons".into(),
            Json::Array(vec![Json::String(edge.acs_reason().into())]),
        ));
        pairs.push(("acs".into(), Json::String(edge.acs_reason().into())));
        pairs.push(("is_dynamic".into(), Json::Bool(edge.dynamic)));
        pairs.push(("is_conditional".into(), Json::Bool(edge.conditional)));
        pairs.push(("in_cycle".into(), Json::Bool(in_cycle)));
    }
    Json::from_pairs(pairs)
}

pub fn load_dependents(root: &Path, rel: &str) -> Json {
    let rel = match checked_rel_file(root, rel) {
        Ok(r) => r,
        Err(err) => return err,
    };
    let rel = rel.as_str();
    if rel.is_empty() {
        return empty_file_error();
    }
    if crate::ephemeral::is_unopted_empty(root) {
        let map = match crate::ephemeral::EphemeralMap::build(root) {
            Ok(map) => map,
            Err(err) => return err,
        };
        note_lookup_only();
        if !map.contains(rel) {
            return if root.join(rel).exists() {
                not_in_map(root, rel)
            } else {
                missing_file_error(root, rel)
            };
        }
        let srcs = map.dependents(rel);
        let mut out = ok(vec![
            ("file", Json::String(rel.into())),
            (
                "dependents",
                Json::Array(srcs.iter().cloned().map(Json::String).collect()),
            ),
        ]);
        if srcs.is_empty() {
            let scope = scope::detect_lean(root);
            out.insert(
                "why_empty",
                Json::String(empty_dependents_note(&scope, map.len(), rel)),
            );
        }
        return out;
    }
    if let Some(err) = unknown_file(root, rel, true) {
        return err;
    }
    match cache::load_dependents(root, rel) {
        Ok(srcs) => {
            let mut out = ok(vec![
                ("file", Json::String(rel.into())),
                (
                    "dependents",
                    Json::Array(srcs.iter().cloned().map(Json::String).collect()),
                ),
            ]);
            if srcs.is_empty() {
                let scope = scope::detect_lean(root);
                let total = cache::all_paths(root).len();
                out.insert(
                    "why_empty",
                    Json::String(empty_dependents_note(&scope, total, rel)),
                );
            }
            out
        }
        Err(e) => fail("CacheError", e),
    }
}

fn empty_dependents_note(scope: &Scope, mapped_files: usize, rel: &str) -> String {
    let where_from = if scope.full_tree || scope.prefixes.is_empty() {
        "the whole tree".to_string()
    } else {
        scope.prefixes.join(", ")
    };
    format!("read {mapped_files} mapped files across {where_from}; no mapped file imports {rel}")
}

pub fn list_paths(root: &Path, prefix: &str) -> Json {
    list_paths_at(root, prefix, 1, None)
}

pub fn list_paths_at(root: &Path, prefix: &str, depth: i64, max_files: Option<usize>) -> Json {
    let pref = prefix.trim_matches('/');
    let mut paths = if crate::ephemeral::is_unopted_empty(root) {
        let all = match crate::ephemeral::collect_paths(root) {
            Ok(all) => all,
            Err(err) => return err,
        };
        note_lookup_only();
        all.into_iter()
            .filter(|line| pref.is_empty() || line == pref || line.starts_with(&format!("{pref}/")))
            .collect()
    } else {
        if let Err(err) = ensure_map(root) {
            return err;
        }
        cache::list_prefix(root, prefix).unwrap_or_default()
    };
    if paths.is_empty() && !pref.is_empty() {
        return not_in_map(root, pref);
    }
    if depth <= 0 {
        let mut truncated = false;
        if let Some(max) = max_files {
            if paths.len() > max {
                paths.truncate(max);
                truncated = true;
            }
        }
        let mut value = ok(vec![
            ("prefix", Json::String(pref.into())),
            ("depth", Json::Int(0)),
            (
                "files",
                Json::Array(paths.iter().cloned().map(Json::String).collect()),
            ),
            ("file_count", Json::Int(paths.len() as i64)),
            ("files_truncated", Json::Bool(truncated)),
        ]);
        if truncated {
            value.insert("files_complete", Json::Bool(false));
        }
        return value;
    }
    // depth-1: a path directly under prefix is a file; a longer path contributes to its first segment
    let mut direct_files = Vec::new();
    let mut dir_counts: BTreeMap<String, i64> = BTreeMap::new();
    for path in &paths {
        let rest = if pref.is_empty() {
            path.clone()
        } else if path == pref {
            continue;
        } else if let Some(r) = path.strip_prefix(&(pref.to_string() + "/")) {
            r.to_string()
        } else {
            continue;
        };
        if let Some((dir, _)) = rest.split_once('/') {
            *dir_counts.entry(format!("{dir}/")).or_insert(0) += 1;
        } else if !rest.is_empty() {
            direct_files.push(path.clone());
        }
    }
    let mut truncated = false;
    if let Some(max) = max_files {
        if direct_files.len() > max {
            direct_files.truncate(max);
            truncated = true;
        }
    }
    let mut value = ok(vec![
        ("prefix", Json::String(pref.into())),
        ("depth", Json::Int(1)),
        (
            "files",
            Json::Array(direct_files.into_iter().map(Json::String).collect()),
        ),
        (
            "dirs",
            Json::Array(
                dir_counts
                    .into_iter()
                    .map(|(p, n)| Json::obj(vec![("p", Json::String(p)), ("n", Json::Int(n))]))
                    .collect(),
            ),
        ),
        ("file_count", Json::Int(paths.len() as i64)),
        ("files_truncated", Json::Bool(truncated)),
    ]);
    if truncated {
        value.insert("files_complete", Json::Bool(false));
    }
    value
}

pub fn session_bootstrap(root: &Path) -> Json {
    session_bootstrap_scoped(root, None)
}

pub fn session_bootstrap_scoped(root: &Path, directory: Option<&str>) -> Json {
    session_bootstrap_with(root, directory, false)
}

/// `all_alerts` lists every modularity alert, as in [`suggest_next_with`].
pub fn session_bootstrap_with(root: &Path, directory: Option<&str>, all_alerts: bool) -> Json {
    let scope = scope::detect(root);
    if scope.container || !scope.missing_dirs.is_empty() {
        let actions = Json::Array(vec![Json::obj(vec![
            ("action", Json::String("fix_scope".into())),
            ("priority", Json::Int(1)),
            (
                "reason",
                Json::String(
                    scope
                        .warnings
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "scope risk".into()),
                ),
            ),
        ])]);
        return ok(vec![
            ("version", Json::String(VERSION.into())),
            (
                "readiness",
                Json::String(readiness_of(&scope, false, &[], false).into()),
            ),
            ("health_summary", health_summary(root)),
            ("actions", actions),
            ("files", Json::Array(vec![])),
            ("map_complete", Json::Bool(false)),
            ("scope", scope_json(&scope)),
        ]);
    }
    let unopted_ephemeral = crate::ephemeral::is_unopted_empty(root);
    let (mut file_names, map_index) = if unopted_ephemeral {
        let mut names: Vec<String> = scope::collect(root, &scope)
            .unwrap_or_default()
            .iter()
            .map(|p| scope::rel_of(root, p))
            .collect();
        names.sort();
        names.dedup();
        note_lookup_only();
        let card = crate::maps_out::folder_json("", &names);
        (names, card)
    } else {
        if cache::all_paths(root).is_empty() {
            let built = update_maps(root);
            if built.get("success").and_then(|s| s.as_bool()) != Some(true) {
                return built;
            }
        }
        if artifacts::folder_card(root, "").is_none() && !cache::all_paths(root).is_empty() {
            let _ = crate::maps_out::write(root);
        }
        let card = artifacts::folder_card(root, "")
            .and_then(|text| crate::jsonutil::parse(&text).ok())
            .unwrap_or_else(|| Json::obj(vec![]));
        (cache::all_paths(root), card)
    };
    let mut rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => return fail("CorruptStoreError", e),
    };
    if let Some(dir) = directory
        .map(|d| d.trim_matches('/'))
        .filter(|d| !d.is_empty())
    {
        file_names.retain(|rel| under_prefix(dir, rel));
        rows.retain(|row| under_prefix(dir, &row.file));
    }
    let files: Vec<Json> = file_names.iter().cloned().map(Json::String).collect();
    let actions = suggest_next_with(root, directory, all_alerts);
    let action_list = actions
        .get("actions")
        .cloned()
        .unwrap_or(Json::Array(vec![]));
    let modularity = actions
        .get("modularity")
        .cloned()
        .unwrap_or(Json::obj(vec![]));
    let mut value = ok(vec![
        ("version", Json::String(VERSION.into())),
        (
            "readiness",
            Json::String(
                readiness_of(&scope, !files.is_empty(), &rows, health_file_present(root)).into(),
            ),
        ),
        ("health_summary", health_summary_of(&rows)),
        ("actions", action_list),
        ("modularity", modularity),
        ("files", Json::Array(files)),
        ("map_index", map_index),
        (
            "map_complete",
            Json::Bool(scope.missing_dirs.is_empty() && !scope.container),
        ),
        ("scope", scope_json(&scope)),
    ]);
    let status = crate::maps_out::read_status(root);
    if let Some(Json::Int(n)) = status.get("files_remaining_dirty") {
        value.insert("files_remaining_dirty", Json::Int(*n));
        if *n > 0 {
            value.insert("map_complete", Json::Bool(false));
        }
    }
    value
}

fn health_summary(root: &Path) -> Json {
    health_summary_of(&artifacts::read_health(root))
}

fn health_summary_of(rows: &[HealthRow]) -> Json {
    let mut green = 0i64;
    let mut yellow = 0i64;
    let mut red = 0i64;
    for row in rows {
        if row.status.contains("Green") || row.status.contains('🟢') {
            green += 1;
        } else if row.status.contains("Red") || row.status.contains('🔴') {
            red += 1;
        } else {
            yellow += 1;
        }
    }
    let mut verified = 0i64;
    let mut forced = 0i64;
    let mut no_wiki = 0i64;
    let mut unchecked = 0i64;
    let mut legacy = 0i64;
    let mut other = 0i64;
    for row in rows {
        if !is_green(&row.status) {
            continue;
        }
        match row.verification.as_str() {
            "verified" => verified += 1,
            "forced" => forced += 1,
            "no_wiki" => no_wiki += 1,
            "unchecked" => unchecked += 1,
            "legacy" => legacy += 1,
            _ => other += 1,
        }
    }
    Json::obj(vec![
        ("total", Json::Int(rows.len() as i64)),
        ("green", Json::Int(green)),
        ("yellow", Json::Int(yellow)),
        ("red", Json::Int(red)),
        (
            "green_breakdown",
            Json::obj(vec![
                ("verified", Json::Int(verified)),
                ("forced", Json::Int(forced)),
                ("no_wiki", Json::Int(no_wiki)),
                ("unchecked", Json::Int(unchecked)),
                ("legacy", Json::Int(legacy)),
                ("other", Json::Int(other)),
            ]),
        ),
    ])
}

pub fn suggest_next_actions(root: &Path) -> Json {
    suggest_next_scoped(root, None)
}

pub fn suggest_next_scoped(root: &Path, directory: Option<&str>) -> Json {
    suggest_next_with(root, directory, false)
}

/// `all_alerts` lists every modularity alert; otherwise the first
/// [`crate::drift::LISTED`], alerts on files changed since mark-green first, then by how
/// far past the limit they are.
pub fn suggest_next_with(root: &Path, directory: Option<&str>, all_alerts: bool) -> Json {
    let health_rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => {
            let mut err = fail("CorruptStoreError", e);
            err.insert("health", Json::String("ERROR".into()));
            return err;
        }
    };
    let scope = scope::detect(root);
    let mut actions = Vec::new();
    if scope.container || !scope.missing_dirs.is_empty() {
        actions.push(Json::obj(vec![
            ("action", Json::String("fix_scope".into())),
            ("priority", Json::Int(1)),
            ("reason", Json::String("scope risk".into())),
        ]));
    }
    for row in health_rows {
        if let Some(dir) = directory
            .map(|d| d.trim_matches('/'))
            .filter(|d| !d.is_empty())
        {
            if !under_prefix(dir, &row.file) {
                continue;
            }
        }
        if row.status.contains("Red") || row.status.contains('🔴') {
            actions.push(Json::obj(vec![
                (
                    "action",
                    Json::String(hints::name("record_deletion", "file_deleted")),
                ),
                ("file", Json::String(row.file)),
                ("priority", Json::Int(1)),
                ("reason", Json::String(row.reason)),
            ]));
        } else if row.reason != "Initial stub"
            && (row.status.contains("Yellow") || row.status.contains('🟡'))
        {
            let mut action = Json::obj(vec![
                ("action", Json::String("prepare_edit".into())),
                ("file", Json::String(row.file.clone())),
                ("priority", Json::Int(2)),
                ("reason", Json::String(row.reason.clone())),
            ]);
            if !row.changed_lines.is_empty() {
                action.insert(
                    "changed_lines",
                    crate::drift::lines_json(&row.changed_lines),
                );
            }
            actions.push(action);
        }
    }
    let changed: BTreeSet<String> = artifacts::read_health(root)
        .into_iter()
        .filter(|row| is_yellow(&row.status) && row.reason.contains("content changed"))
        .map(|row| row.file)
        .collect();
    let mut modularity_alerts = crate::drift::alerts(root, directory);
    // A stable sort keeps the severity order inside each half.
    modularity_alerts.sort_by_key(|alert| !changed.contains(&alert.file));
    for alert in listed(&modularity_alerts, all_alerts) {
        actions.push(modularity_action(alert));
    }
    let low_conf = crate::low_conf::actionable_total(root, directory);
    if low_conf > 0 {
        actions.push(Json::obj(vec![
            ("action", Json::String("review_low_confidence_edges".into())),
            ("priority", Json::Int(4)),
            (
                "reason",
                Json::String(format!(
                    "{low_conf} actionable low-confidence project edges (see get_dependencies)"
                )),
            ),
        ]));
    }
    if actions.is_empty() {
        actions.push(Json::obj(vec![
            ("action", Json::String("lookup_only".into())),
            ("priority", Json::Int(5)),
            (
                "reason",
                Json::String(format!(
                    "Health clean. Use {} for lookup.",
                    hints::name("prepare_edit", "wikifier prepare-edit")
                )),
            ),
        ]));
    }
    actions.sort_by(|a, b| {
        let pa = match a.get("priority") {
            Some(Json::Int(n)) => *n,
            _ => 9,
        };
        let pb = match b.get("priority") {
            Some(Json::Int(n)) => *n,
            _ => 9,
        };
        pa.cmp(&pb)
    });
    let rows = artifacts::read_health(root);
    ok(vec![
        ("actions", Json::Array(actions)),
        (
            "modularity",
            modularity_summary(root, &modularity_alerts, all_alerts),
        ),
        (
            "readiness",
            Json::String(
                readiness_of(
                    &scope,
                    !cache::all_paths(root).is_empty(),
                    &rows,
                    health_file_present(root),
                )
                .into(),
            ),
        ),
    ])
}

fn modularity_action(alert: &crate::drift::Alert) -> Json {
    Json::obj(vec![
        ("action", Json::String("review_modularity".into())),
        ("file", Json::String(alert.file.clone())),
        ("priority", Json::Int(3)),
        ("kind", Json::String(alert.kind.into())),
        ("value", Json::Int(alert.value as i64)),
        ("threshold", Json::Int(alert.threshold as i64)),
        ("reason", Json::String(alert.reason())),
    ])
}

fn listed(alerts: &[crate::drift::Alert], all: bool) -> &[crate::drift::Alert] {
    if all {
        alerts
    } else {
        &alerts[..alerts.len().min(crate::drift::LISTED)]
    }
}

/// Totals plus the listed alerts. The full reason sentence stays on the actions; here an
/// alert is `file`, `kind`, `value`, `threshold`.
fn modularity_summary(root: &Path, alerts: &[crate::drift::Alert], all: bool) -> Json {
    let thresholds = crate::project_config::thresholds(root);
    let count = |kind: &str| alerts.iter().filter(|a| a.kind == kind).count() as i64;
    let shown = listed(alerts, all);
    let mut fields = vec![
        ("max_lines", Json::Int(thresholds.max_lines as i64)),
        ("max_fan_in", Json::Int(thresholds.max_fan_in as i64)),
        ("alert_count", Json::Int(alerts.len() as i64)),
        (
            "by_kind",
            Json::obj(vec![
                ("line_count", Json::Int(count("line_count"))),
                ("fan_in", Json::Int(count("fan_in"))),
            ]),
        ),
        ("alerts_listed", Json::Int(shown.len() as i64)),
        (
            "alerts",
            Json::Array(
                shown
                    .iter()
                    .map(|alert| {
                        Json::obj(vec![
                            ("file", Json::String(alert.file.clone())),
                            ("kind", Json::String(alert.kind.into())),
                            ("value", Json::Int(alert.value as i64)),
                            ("threshold", Json::Int(alert.threshold as i64)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ];
    if alerts.len() > crate::drift::LISTED {
        let mut keys = Vec::new();
        if count("line_count") > 0 {
            keys.push(format!(
                "modularity_max_lines (now {}; env WIKIFIER_MODULARITY_MAX_LINES)",
                thresholds.max_lines
            ));
        }
        if count("fan_in") > 0 {
            keys.push(format!(
                "modularity_max_fan_in (now {}; env WIKIFIER_MODULARITY_MAX_FAN_IN)",
                thresholds.max_fan_in
            ));
        }
        fields.push((
            "hint",
            Json::String(format!(
                "{} alerts. If a limit does not fit this project, set {} in .wikifier/config; 0 turns that alert off. full: true lists every alert.",
                alerts.len(),
                keys.join(" or ")
            )),
        ));
    }
    Json::obj(fields)
}

pub fn check_changes(root: &Path) -> Json {
    let early_rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => return fail("CorruptStoreError", e),
    };
    if crate::ephemeral::is_unopted_empty(root)
        && early_rows.is_empty()
        && scope::read_path_list(root, "monitored_paths.txt").is_empty()
    {
        let scope = scope::detect(root);
        if scope.container {
            return ok(vec![
                ("dirty_total", Json::Int(0)),
                ("map_complete", Json::Bool(false)),
                ("scope", scope_json(&scope)),
                ("files", Json::Array(vec![])),
            ]);
        }
        return ok(vec![
            ("dirty_total", Json::Int(0)),
            ("changes_detected", Json::Int(0)),
            ("files", Json::Array(vec![])),
            ("scope", scope_json(&scope)),
            ("modularity_alerts", Json::Int(0)),
            ("note", Json::String(NOTHING_CHANGED.into())),
        ]);
    }
    let _lock = match lock_or_fail(root) {
        Ok(lock) => lock,
        Err(err) => return err,
    };
    let scope = scope::detect(root);
    if scope.container {
        return ok(vec![
            ("dirty_total", Json::Int(0)),
            ("map_complete", Json::Bool(false)),
            ("scope", scope_json(&scope)),
            ("files", Json::Array(vec![])),
        ]);
    }
    let mut rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => return fail("CorruptStoreError", e),
    };
    let mut changed_rows = false;
    // Reconcile case-only renames on case-insensitive filesystems (e.g. macOS APFS):
    // if a tracked row's path exists on disk only under a different case (`src/Baz.rs`
    // -> `src/baz.rs`), migrate or deduplicate it to the true on-disk casing.
    let mut reconciled_rows: Vec<HealthRow> = Vec::with_capacity(rows.len());
    let mut exact_seen: BTreeSet<String> = rows
        .iter()
        .filter(|r| {
            artifacts::canonical_rel(root, &r.file)
                .as_deref()
                .is_none_or(|actual| actual == r.file)
        })
        .map(|r| r.file.clone())
        .collect();
    for mut r in rows {
        if let Some(actual) = artifacts::canonical_rel(root, &r.file) {
            if actual != r.file && actual.eq_ignore_ascii_case(&r.file) {
                changed_rows = true;
                if exact_seen.contains(&actual) {
                    continue;
                }
                r.file = actual.clone();
                exact_seen.insert(actual);
            }
        }
        reconciled_rows.push(r);
    }
    rows = reconciled_rows;
    let mut watched: BTreeSet<String> = rows.iter().map(|r| r.file.clone()).collect();
    for rel in cache::all_paths(root) {
        if let Some(actual) = artifacts::canonical_rel(root, &rel) {
            if actual != rel && actual.eq_ignore_ascii_case(&rel) {
                watched.insert(actual);
                continue;
            }
        }
        watched.insert(rel);
    }
    for entry in scope::read_path_list(root, "monitored_paths.txt") {
        if root.join(&entry).is_file() {
            watched.insert(entry);
        }
    }
    // Same rule as every cap: unset is the default (2000), 0 is no cap.
    let cap = match Cap::parse(std::env::var("WIKIFIER_CHECK_CHANGES_MAX").ok().as_deref()) {
        Cap::Default => Some(2000),
        Cap::All => None,
        Cap::First(n) => Some(n),
    };
    let mut watched: Vec<String> = watched.into_iter().collect();
    watched.sort();
    let truncated = cap.is_some_and(|cap| watched.len() > cap);
    if let Some(cap) = cap.filter(|_| truncated) {
        watched.truncate(cap);
    }
    let reason = "content changed since last mark-green (check-changes)";
    let mut dirty = Vec::new();
    // Journal entries and pending items are written once at the end, not once per file.
    let mut notes: Vec<(String, String)> = Vec::new();
    let mut pending_rels: Vec<String> = Vec::new();
    let indexed = cache::index_by_path(root);
    // For a worktree, a file the branch did not change keeps main's health row as it is.
    let base_view = crate::worktree::base_view(root);
    let mut row_at: HashMap<String, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| (row.file.clone(), i))
        .collect();
    for rel in watched {
        if base_view
            .as_ref()
            .is_some_and(|view| view.unchanged(root, &rel))
        {
            continue;
        }
        let path = root.join(&rel);
        let idx = row_at.get(&rel).copied();
        if !path.is_file() {
            dirty.push(rel.clone());
            let already = idx.map(|i| is_red(&rows[i].status)).unwrap_or(false);
            if !already {
                let mut row = HealthRow::new(
                    rel.clone(),
                    "🔴 Red",
                    local_stamp(),
                    "missing on disk (check-changes)",
                    idx.map(|i| rows[i].source_hash.clone()).unwrap_or_default(),
                    idx.map(|i| rows[i].verification.clone())
                        .unwrap_or_default(),
                );
                if let Some(i) = idx {
                    row.keep_baseline_from(&rows[i]);
                }
                if let Some(i) = idx {
                    rows[i] = row;
                } else {
                    row_at.insert(rel.clone(), rows.len());
                    rows.push(row);
                }
                notes.push((rel.clone(), "missing on disk".to_string()));
                changed_rows = true;
            }
            continue;
        }
        let baseline = idx.and_then(|i| {
            let h = rows[i].source_hash.clone();
            if h.starts_with("sha256:") {
                Some(h)
            } else {
                None
            }
        });
        let index_row = indexed.get(&rel);
        // Stat first: a file whose size and mtime still match its cache row has the content
        // hash recorded there (the rule update-maps skips by). Read and hash it only when
        // the stat moved or that hash is not the baseline being checked.
        let live = cache::hash_if_unchanged(&path, index_row)
            .filter(|hash| baseline.as_ref().is_none_or(|base| base == hash))
            .unwrap_or_else(|| file_sha256_prefixed(&path).unwrap_or_default());
        let drifted = match &baseline {
            Some(base) => live != *base,
            None => index_row.map(|r| r.2 != live).unwrap_or(false),
        };
        if !drifted {
            if baseline.is_some() {
                crate::drift::ensure_baseline(root, &rel);
            }
            continue;
        }
        dirty.push(rel.clone());
        let ranges = crate::drift::ranges_since_baseline(root, &rel)
            .unwrap_or_else(|| crate::drift::whole_file_range(root, &rel));
        let already = idx
            .map(|i| {
                is_yellow(&rows[i].status)
                    && rows[i]
                        .reason
                        .contains("content changed since last mark-green")
            })
            .unwrap_or(false);
        if !already {
            let keep_hash = baseline.unwrap_or(live);
            let verification = idx
                .map(|i| rows[i].verification.clone())
                .unwrap_or_default();
            let mut row = HealthRow::new(
                rel.clone(),
                "🟡 Yellow",
                local_stamp(),
                reason,
                keep_hash,
                verification,
            );
            row.changed_lines = ranges.clone();
            if let Some(i) = idx {
                row.keep_baseline_from(&rows[i]);
            }
            if let Some(i) = idx {
                rows[i] = row;
            } else {
                row_at.insert(rel.clone(), rows.len());
                rows.push(row);
            }
            let journal_reason = if ranges.is_empty() {
                reason.to_string()
            } else {
                format!("{reason}; lines {}", crate::drift::format_ranges(&ranges))
            };
            notes.push((rel.clone(), journal_reason));
            pending_rels.push(rel.clone());
            changed_rows = true;
        } else if let Some(i) = idx {
            if rows[i].changed_lines != ranges {
                rows[i].changed_lines = ranges;
                changed_rows = true;
            }
        }
    }
    let _ = artifacts::append_journal_many(root, "check-changes", &notes);
    if !pending_rels.is_empty() {
        let mut text = fs::read_to_string(crate::worktree::state(root, "pending_updates.md"))
            .unwrap_or_default();
        for rel in &pending_rels {
            text = crate::pending_line::append_item(&text, rel, crate::pending_line::CHECK_MESSAGE);
        }
        let _ = crate::confinement::confined_atomic_write(
            root,
            &crate::worktree::state_write(root, "pending_updates.md"),
            text.as_bytes(),
        );
    }
    if changed_rows {
        let _ = artifacts::write_health(root, &rows);
    }
    let modularity_alerts = crate::drift::refresh(root);
    let quiet = dirty.is_empty() && modularity_alerts.is_empty() && !truncated;
    let mut value = ok(vec![
        ("dirty_total", Json::Int(dirty.len() as i64)),
        ("changes_detected", Json::Int(dirty.len() as i64)),
        (
            "files",
            Json::Array(dirty.into_iter().map(Json::String).collect()),
        ),
        ("scope", scope_json(&scope)),
        (
            "modularity_alerts",
            Json::Int(modularity_alerts.len() as i64),
        ),
    ]);
    if truncated {
        value.insert("truncated", Json::Bool(true));
        value.insert(
            "warnings",
            Json::Array(vec![Json::String(format!(
                "check-changes stopped at {} files (WIKIFIER_CHECK_CHANGES_MAX; 0 means no cap)",
                cap.unwrap_or(0)
            ))]),
        );
    }
    if quiet {
        value.insert("note", Json::String(NOTHING_CHANGED.into()));
    }
    value
}

/// The one line a reply carries when it has nothing to act on, so a caller can stop
/// reading there (and need not call again to be sure).
const NOTHING_CHANGED: &str =
    "Nothing to report: no file changed since its last mark-green, no modularity alerts.";
const NOTHING_TRACKED: &str =
    "Nothing to report: no files in the health matrix yet, no modularity alerts.";

pub fn prepare_edit(root: &Path, file: &str) -> Json {
    let rel = match checked_rel_file(root, file) {
        Ok(r) => r,
        Err(err) => return err,
    };
    let rel = rel.as_str();
    if rel.is_empty() {
        return empty_file_error();
    }
    let (deps, importers, in_map) = if crate::ephemeral::is_unopted_empty(root) {
        let map = match crate::ephemeral::EphemeralMap::build(root) {
            Ok(map) => map,
            Err(err) => return err,
        };
        note_lookup_only();
        let in_map = map.contains(rel);
        if !in_map && !root.join(rel).exists() {
            return missing_file_error(root, rel);
        }
        (map.dependencies(rel), map.dependents(rel), in_map)
    } else {
        if let Some(err) = unknown_file(root, rel, false) {
            return err;
        }
        (
            cache::load_dependencies(root, rel).unwrap_or_default(),
            cache::load_dependents(root, rel).unwrap_or_default(),
            cache::all_paths(root).iter().any(|p| p == rel),
        )
    };
    let health_rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => return fail("CorruptStoreError", e),
    };
    let row = health_rows.into_iter().find(|r| r.file == rel);
    let mut value = ok(vec![
        ("file", Json::String(rel.into())),
        (
            "status",
            Json::String(row.as_ref().map(|r| r.status.clone()).unwrap_or_default()),
        ),
        (
            "line_count",
            Json::Int(crate::drift::line_count(root, rel) as i64),
        ),
        ("fan_in", Json::Int(importers.len() as i64)),
        (
            "dependencies",
            Json::Array(
                deps.into_iter()
                    .map(|path| {
                        Json::obj(vec![
                            ("path", Json::String(path.clone())),
                            ("resolved_path", Json::String(path)),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "dependents",
            Json::Array(importers.into_iter().map(Json::String).collect()),
        ),
        (
            "wiki",
            Json::String(crate::wiki_files::read_wiki(root, rel).1),
        ),
    ]);
    if let Some(row) = row.as_ref().filter(|row| !row.changed_lines.is_empty()) {
        value.insert(
            "changed_lines",
            crate::drift::lines_json(&row.changed_lines),
        );
    }
    if !in_map {
        value.insert("in_map", Json::Bool(false));
        value.insert("note", Json::String(not_in_map_note(root, rel)));
    }
    crate::fence::defang_json(value)
}

pub fn record_change(root: &Path, file: &str, reason: &str) -> Json {
    record_change_opts(root, file, reason, record_map_enabled(false))
}

/// `map`: also parse the file into the map when it is a new or changed scoped source.
pub fn record_change_opts(root: &Path, file: &str, reason: &str, map: bool) -> Json {
    let _lock = match lock_or_fail(root) {
        Ok(lock) => lock,
        Err(err) => return err,
    };
    let rel = match checked_rel_file(root, file) {
        Ok(r) => r,
        Err(err) => return err,
    };
    let rel = rel.as_str();
    if rel.is_empty() {
        return empty_file_error();
    }
    let path = root.join(rel);
    if !path.is_file() {
        return fail("FileNotFound", format!("file does not exist: {rel}"));
    }
    let prior_rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => return fail("CorruptStoreError", e),
    };
    let written = match artifacts::append_journal(root, "record-change", rel, reason) {
        Ok(written) => written,
        Err(e) => return fail("JournalError", e),
    };
    let hash = file_sha256_prefixed(&path).unwrap_or_default();
    let mut row = HealthRow::new(rel, "🟡 Yellow", written.stamp, reason, hash, "");
    if let Some(ranges) = crate::drift::ranges_since_baseline(root, rel) {
        row.changed_lines = ranges;
    }
    if let Some(old) = prior_rows.into_iter().find(|r| r.file == rel) {
        row.keep_baseline_from(&old);
    }
    if let Err(e) = artifacts::upsert_health_row(root, row) {
        return fail("HealthError", e);
    }
    let pending = crate::layout::path(root, "pending_updates.md");
    let text = fs::read_to_string(&pending).unwrap_or_default();
    let text =
        crate::pending_line::append_item(&text, rel, &crate::pending_line::record_message(reason));
    if crate::confinement::confined_atomic_write(root, &pending, text.as_bytes()).is_err() {
        return fail("PendingError", "could not write pending_updates.md");
    }
    let mut reply = ok(vec![
        ("file", Json::String(rel.into())),
        ("journaled", Json::Bool(written.journaled)),
        ("duplicate_skipped", Json::Bool(!written.journaled)),
    ]);
    if map {
        let (states, warning) = map_recorded(root, &[rel.to_string()]);
        if let Some((_, state)) = states.first() {
            reply.insert("map", Json::String((*state).into()));
        }
        if let Some(warning) = warning {
            reply.insert("warning", Json::String(warning));
        }
    }
    reply
}

pub fn mark_green(root: &Path, file: &str, reason: &str, force: bool) -> Json {
    let _lock = match lock_or_fail(root) {
        Ok(lock) => lock,
        Err(err) => return err,
    };
    let rel = match checked_rel_file(root, file) {
        Ok(r) => r,
        Err(err) => return err,
    };
    let rel = rel.as_str();
    if rel.is_empty() {
        return empty_file_error();
    }
    let path = root.join(rel);
    if !path.is_file() {
        return fail("FileNotFound", format!("file does not exist: {rel}"));
    }
    if force && reason.trim().is_empty() {
        return fail(
            "ValueError",
            "force=True needs a reason explaining why the wiki is still accurate",
        );
    }
    let prior_rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => return fail("CorruptStoreError", e),
    };
    let symbols = public_symbols(&path);
    let (found_wiki, wiki) = crate::wiki_files::read_wiki(root, rel);
    let wiki_path = found_wiki.unwrap_or_else(|| root.join(format!("{rel}.wiki.md")));
    let previous = prior_rows.into_iter().find(|r| r.file == rel);
    let verdict = wiki_verdict(&symbols, &wiki, previous.as_ref(), &wiki_path);
    if wiki.is_empty() {
        if let Err(e) = write_green_row(root, rel, &path, reason, "no_wiki", &symbols.names) {
            return crate::fence::defang_json(attach_warning(
                fail("HealthError", e),
                symbols.warning,
            ));
        }
        return crate::fence::defang_json(attach_warning(
            ok(vec![
                ("file", Json::String(rel.into())),
                ("verification", Json::String("no_wiki".into())),
            ]),
            symbols.warning,
        ));
    }
    if !verdict.issues.is_empty() && !force {
        return crate::fence::defang_json(attach_warning(
            Json::obj(vec![
                ("success", Json::Bool(false)),
                ("error", Json::String("wiki misses public symbols".into())),
                ("error_type", Json::String("WikiVerificationError".into())),
                ("file", Json::String(rel.into())),
                (
                    "issues",
                    Json::Array(verdict.issues.into_iter().map(Json::String).collect()),
                ),
            ]),
            symbols.warning.or(verdict.warning),
        ));
    }
    let verification = if !symbols.extractor {
        "unchecked"
    } else if !verdict.issues.is_empty() && force {
        "forced"
    } else {
        "verified"
    };
    if let Err(e) = write_green_row(root, rel, &path, reason, verification, &symbols.names) {
        return crate::fence::defang_json(attach_warning(fail("HealthError", e), symbols.warning));
    }
    crate::fence::defang_json(attach_warning(
        ok(vec![
            ("file", Json::String(rel.into())),
            ("verification", Json::String(verification.into())),
        ]),
        symbols.warning.or(verdict.warning),
    ))
}

struct SymbolScan {
    names: Vec<String>,
    warning: Option<String>,
    extractor: bool,
}

struct WikiVerdict {
    issues: Vec<String>,
    warning: Option<String>,
}

fn wiki_verdict(
    symbols: &SymbolScan,
    wiki: &str,
    previous: Option<&HealthRow>,
    wiki_path: &Path,
) -> WikiVerdict {
    let mut issues = Vec::new();
    let mut warning = None;
    if wiki.is_empty() || !symbols.extractor {
        return WikiVerdict { issues, warning };
    }
    for sym in &symbols.names {
        if !crate::symbols::wiki_mentions_symbol(wiki, sym) {
            issues.push(format!("undocumented_new_symbols: {sym}"));
        }
    }
    let baseline: Vec<String> = previous
        .map(|row| split_symbols(&row.public_symbols))
        .unwrap_or_default();
    let had_baseline =
        previous.is_some_and(|row| !row.public_symbols.is_empty() || !row.wiki_hash.is_empty());
    if !had_baseline {
        warning = Some("no_symbol_baseline".into());
    } else {
        for sym in &baseline {
            if !symbols.names.iter().any(|name| name == sym) && wiki.contains(&format!("`{sym}`")) {
                issues.push(format!("wiki_mentions_removed_symbols: {sym}"));
            }
        }
        let surface_changed = !same_symbols(&baseline, &symbols.names);
        let wiki_hash = file_sha256_prefixed(wiki_path).unwrap_or_default();
        let old_hash = previous
            .map(|row| row.wiki_hash.clone())
            .unwrap_or_default();
        if surface_changed && !old_hash.is_empty() && wiki_hash == old_hash {
            issues.push("wiki_not_updated_for_api_change".into());
        }
    }
    WikiVerdict { issues, warning }
}

fn split_symbols(text: &str) -> Vec<String> {
    text.split(['\n', ','])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn same_symbols(left: &[String], right: &[String]) -> bool {
    let mut a = left.to_vec();
    let mut b = right.to_vec();
    a.sort();
    b.sort();
    a.dedup();
    b.dedup();
    a == b
}

fn write_green_row(
    root: &Path,
    rel: &str,
    path: &Path,
    reason: &str,
    verification: &str,
    symbols: &[String],
) -> Result<(), String> {
    let wiki_path = crate::wiki_files::find_wiki(root, rel)
        .unwrap_or_else(|| root.join(format!("{rel}.wiki.md")));
    let mut row = HealthRow::new(
        rel,
        "🟢 Green",
        local_stamp(),
        if reason.is_empty() {
            if verification == "no_wiki" {
                "no wiki"
            } else {
                "mark-green"
            }
        } else {
            reason
        },
        file_sha256_prefixed(path).unwrap_or_default(),
        verification,
    );
    row.public_symbols = symbols.join("\n");
    row.wiki_hash = if wiki_path.is_file() {
        file_sha256_prefixed(&wiki_path).unwrap_or_default()
    } else {
        String::new()
    };
    row.source_mtime_ns = cache::stat_ns(path)
        .map(|(mtime, _)| mtime.to_string())
        .unwrap_or_default();
    artifacts::upsert_health_row(root, row)?;
    crate::drift::save_baseline(root, rel);
    drop_pending_line(root, rel);
    Ok(())
}

fn public_symbols(path: &Path) -> SymbolScan {
    let (text, warning) = crate::parse::read_utf8(path);
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "py" || ext == "pyi" {
        return SymbolScan {
            names: crate::symbols::python_public_symbols(&text),
            warning,
            extractor: true,
        };
    }
    if matches!(
        ext.as_str(),
        "js" | "ts" | "jsx" | "tsx" | "mjs" | "cjs" | "mts" | "cts"
    ) {
        return SymbolScan {
            names: crate::symbols::js_public_symbols(&text),
            warning,
            extractor: true,
        };
    }
    if ext == "rs" {
        return SymbolScan {
            names: crate::parse::rust_public_symbols(&text),
            warning,
            extractor: true,
        };
    }
    if ext == "go" {
        return SymbolScan {
            names: crate::symbols::go_public_symbols(&text),
            warning,
            extractor: true,
        };
    }
    if ext == "c" {
        return SymbolScan {
            names: crate::symbols::c_public_symbols(&text),
            warning,
            extractor: true,
        };
    }
    if matches!(
        ext.as_str(),
        "h" | "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx"
    ) {
        return SymbolScan {
            names: crate::symbols::cpp_public_symbols(&text),
            warning,
            extractor: true,
        };
    }
    if ext == "cs" {
        return SymbolScan {
            names: crate::symbols::csharp_public_symbols(&text),
            warning,
            extractor: true,
        };
    }
    if ext == "java" {
        return SymbolScan {
            names: crate::symbols::java_public_symbols(&text),
            warning,
            extractor: true,
        };
    }
    SymbolScan {
        names: Vec::new(),
        warning,
        extractor: false,
    }
}

pub fn health(root: &Path) -> Json {
    health_view(root, None, "json")
}

pub fn health_view(root: &Path, directory: Option<&str>, format: &str) -> Json {
    health_view_with(root, directory, format, false)
}

/// `all_alerts` lists every modularity alert (`full`), as in [`suggest_next_with`].
pub fn health_view_with(
    root: &Path,
    directory: Option<&str>,
    format: &str,
    all_alerts: bool,
) -> Json {
    if format == "healing-stats" {
        return healing_stats(root);
    }
    let mut rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => {
            let mut err = fail("CorruptStoreError", e);
            err.insert("health", Json::String("ERROR".into()));
            return err;
        }
    };
    if let Some(dir) = directory
        .map(|d| d.trim_matches('/'))
        .filter(|d| !d.is_empty())
    {
        rows.retain(|row| under_prefix(dir, &row.file));
    }
    let summary = health_summary_of(&rows);
    let alerts = crate::drift::alerts(root, directory);
    let empty = rows.is_empty() && alerts.is_empty();
    let mut value = if format == "summary" {
        let mut value = ok(vec![
            ("health_summary", summary),
            ("modularity", modularity_summary(root, &alerts, all_alerts)),
        ]);
        if let Some(dir) = directory {
            value.insert("directory", Json::String(dir.into()));
        }
        value
    } else {
        ok(vec![
            ("health_summary", summary),
            ("modularity", modularity_summary(root, &alerts, all_alerts)),
            (
                "entries",
                Json::Array(rows.into_iter().map(health_entry).collect()),
            ),
        ])
    };
    if empty {
        value.insert("note", Json::String(NOTHING_TRACKED.into()));
    }
    value
}

fn health_entry(row: HealthRow) -> Json {
    let mut entry = Json::obj(vec![
        ("file", Json::String(row.file)),
        ("status", Json::String(row.status)),
        ("last_updated", Json::String(row.last_updated)),
        ("reason", Json::String(row.reason)),
        ("source_content_hash", Json::String(row.source_hash)),
        ("verification", Json::String(row.verification)),
    ]);
    if !row.changed_lines.is_empty() {
        entry.insert(
            "changed_lines",
            crate::drift::lines_json(&row.changed_lines),
        );
    }
    entry
}

fn under_prefix(prefix: &str, rel: &str) -> bool {
    let prefix = prefix.trim_matches('/');
    prefix.is_empty() || rel == prefix || rel.starts_with(&format!("{prefix}/"))
}

pub fn read_health(root: &Path) -> Vec<HealthRow> {
    artifacts::read_health(root)
}

pub fn read_journal(root: &Path, date: Option<&str>) -> Vec<JournalEntry> {
    artifacts::read_journal(root, date)
}

pub fn cache_status(root: &Path) -> Json {
    let paths = cache::all_paths(root);
    ok(vec![
        (
            "cache_backend",
            Json::String(if paths.is_empty() { "none" } else { "wk_cache" }.into()),
        ),
        ("files", Json::Int(paths.len() as i64)),
        ("sha256", Json::Bool(true)),
    ])
}

pub fn validate(root: &Path) -> Json {
    if let Err(err) = cache::check_store_integrity(root) {
        let mut value = fail("CorruptStoreError", err);
        value.insert("health", Json::String("ERROR".into()));
        value.insert("cache_consistent", Json::Bool(false));
        return value;
    }
    let scope = scope::detect(root);
    let files = scope::collect(root, &scope).unwrap_or_default();
    let known: BTreeSet<String> = artifacts::read_health(root)
        .into_iter()
        .map(|r| r.file)
        .collect();
    let missing: Vec<String> = files
        .iter()
        .map(|p| scope::rel_of(root, p))
        .filter(|rel| !known.contains(rel))
        .collect();
    let check = cache::check_consistency(root);
    // Size and mtime can stay put while the bytes change. Hashing here is the
    // check that `update-maps` skips; repair with `update-maps --full`.
    let mut drift = Vec::new();
    for (rel, _, _, hash) in cache::indexed_rows(root) {
        if !hash.starts_with("sha256:") {
            continue;
        }
        let path = root.join(&rel);
        if !path.is_file() {
            continue;
        }
        if let Some(live) = file_sha256_prefixed(&path) {
            if live != hash {
                drift.push(rel);
            }
        }
    }
    let mut value = if !check.consistent {
        fail(
            "CacheInconsistent",
            "forward and reverse cache indexes disagree",
        )
    } else if !drift.is_empty() {
        fail(
            "StaleMap",
            format!(
                "cached hashes do not match file bytes (size and mtime did not change, so a refresh skips them); run {}",
                hints::call("update_maps", "{\"full\":true}", "wikifier update-maps --full")
            ),
        )
    } else {
        ok(vec![])
    };
    value.insert(
        "missing",
        Json::Array(missing.iter().cloned().map(Json::String).collect()),
    );
    value.insert("missing_count", Json::Int(missing.len() as i64));
    value.insert("cache_consistent", Json::Bool(check.consistent));
    value.insert("cache_incomplete", Json::Bool(check.incomplete));
    value.insert(
        "cache_mismatches",
        Json::Array(check.mismatches.into_iter().map(Json::String).collect()),
    );
    value.insert(
        "content_drift",
        Json::Array(drift.iter().cloned().map(Json::String).collect()),
    );
    value.insert("content_drift_count", Json::Int(drift.len() as i64));
    value
}

pub fn cycles(root: &Path) -> Json {
    cycles_view(root, true, None)
}

pub fn cycles_view(root: &Path, analysis: bool, max_items: Option<usize>) -> Json {
    if crate::ephemeral::is_unopted_empty(root) {
        let map = match crate::ephemeral::EphemeralMap::build(root) {
            Ok(map) => map,
            Err(err) => return err,
        };
        note_lookup_only();
        return cycles_from_edges(
            &map.edges,
            |files| map.edge_meta(files),
            analysis,
            max_items,
        );
    }
    if let Err(err) = ensure_map(root) {
        return err;
    }
    let edges = cache::edges(root);
    cycles_from_edges(&edges, |files| edge_meta(root, files), analysis, max_items)
}

fn cycles_from_edges<F>(
    edges: &BTreeSet<(String, String)>,
    load_meta: F,
    analysis: bool,
    max_items: Option<usize>,
) -> Json
where
    F: FnOnce(
        std::iter::Flatten<std::slice::Iter<'_, Vec<String>>>,
    ) -> BTreeMap<(String, String), cache::InternalEdge>,
{
    let mut graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (src, dst) in edges {
        graph.entry(src.clone()).or_default().push(dst.clone());
        graph.entry(dst.clone()).or_default();
    }
    let sccs = tarjan(&graph);
    let cyclic: Vec<Vec<String>> = sccs.into_iter().filter(|c| c.len() > 1).collect();
    let meta = load_meta(cyclic.iter().flatten());
    let value = ok(vec![
        ("count", Json::Int(cyclic.len() as i64)),
        (
            "cycles",
            Json::Array(
                cyclic
                    .into_iter()
                    .map(|files| {
                        let set: BTreeSet<String> = files.iter().cloned().collect();
                        let mut weakest: Option<(f64, String, String)> = None;
                        for src in &files {
                            for dst in graph.get(src).into_iter().flatten() {
                                if !set.contains(dst) {
                                    continue;
                                }
                                let score = meta
                                    .get(&(src.clone(), dst.clone()))
                                    .map(|edge| edge.confidence())
                                    .unwrap_or(0.9);
                                if weakest
                                    .as_ref()
                                    .map(|(have, _, _)| score < *have)
                                    .unwrap_or(true)
                                {
                                    weakest = Some((score, src.clone(), dst.clone()));
                                }
                            }
                        }
                        let outside = edges
                            .iter()
                            .filter(|(src, dst)| set.contains(src) && !set.contains(dst))
                            .count() as i64;
                        let mut obj = vec![
                            ("size".into(), Json::Int(files.len() as i64)),
                            (
                                "files".into(),
                                Json::Array(files.into_iter().map(Json::String).collect()),
                            ),
                            ("external_edges".into(), Json::Int(outside)),
                        ];
                        if let Some((score, src, dst)) = weakest {
                            obj.push((
                                "break_hint".into(),
                                Json::obj(vec![
                                    ("src", Json::String(src)),
                                    ("dst", Json::String(dst)),
                                    ("confidence", Json::Float(score)),
                                    (
                                        "reason",
                                        Json::String(
                                            "lowest-confidence edge inside the component".into(),
                                        ),
                                    ),
                                ]),
                            ));
                        }
                        Json::from_pairs(obj)
                    })
                    .collect(),
            ),
        ),
    ]);
    let listed: Vec<(String, String)> = edges.iter().cloned().collect();
    let mut value = crate::cycle_report::enrich(value, analysis, max_items);
    if analysis {
        value.insert(
            "reverse_dependencies",
            Json::Array(crate::cycle_report::rank_dependents(&listed)),
        );
    }
    value
}

/// Edge flags for the given source files only. `cycles` needs them for files inside a
/// cycle, so it no longer opens every mapped file's records.
fn edge_meta<'a>(
    root: &Path,
    files: impl Iterator<Item = &'a String>,
) -> BTreeMap<(String, String), cache::InternalEdge> {
    let mut out = BTreeMap::new();
    let files: BTreeSet<&String> = files.collect();
    for rel in files {
        for edge in cache::load_internal_edges(root, rel) {
            out.insert((rel.clone(), edge.path.clone()), edge);
        }
    }
    out
}

fn cycle_pairs(root: &Path) -> BTreeSet<(String, String)> {
    cycle_pairs_from(&cache::edges(root))
}

fn cycle_pairs_from(edges: &BTreeSet<(String, String)>) -> BTreeSet<(String, String)> {
    let mut graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (src, dst) in edges {
        graph.entry(src.clone()).or_default().push(dst.clone());
        graph.entry(dst.clone()).or_default();
    }
    let mut pairs = BTreeSet::new();
    for comp in tarjan(&graph).into_iter().filter(|c| c.len() > 1) {
        let set: BTreeSet<String> = comp.iter().cloned().collect();
        for src in &comp {
            for dst in graph.get(src).into_iter().flatten() {
                if set.contains(dst) {
                    pairs.insert((src.clone(), dst.clone()));
                }
            }
        }
    }
    pairs
}

struct Tarjan<'a> {
    graph: &'a BTreeMap<String, Vec<String>>,
    index: i64,
    stack: Vec<String>,
    on: BTreeSet<String>,
    idx: BTreeMap<String, i64>,
    low: BTreeMap<String, i64>,
    out: Vec<Vec<String>>,
}

impl Tarjan<'_> {
    fn strong(&mut self, node: &str) {
        self.idx.insert(node.to_string(), self.index);
        self.low.insert(node.to_string(), self.index);
        self.index += 1;
        self.stack.push(node.to_string());
        self.on.insert(node.to_string());
        let next: Vec<String> = self
            .graph
            .get(node)
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        for nxt in next {
            if !self.idx.contains_key(&nxt) {
                self.strong(&nxt);
                let ln = *self.low.get(node).unwrap_or(&0);
                let lnxt = *self.low.get(&nxt).unwrap_or(&0);
                self.low.insert(node.to_string(), ln.min(lnxt));
            } else if self.on.contains(&nxt) {
                let ln = *self.low.get(node).unwrap_or(&0);
                let inxt = *self.idx.get(&nxt).unwrap_or(&0);
                self.low.insert(node.to_string(), ln.min(inxt));
            }
        }
        if self.low.get(node) == self.idx.get(node) {
            let mut comp = Vec::new();
            while let Some(w) = self.stack.pop() {
                self.on.remove(&w);
                let done = w == node;
                comp.push(w);
                if done {
                    break;
                }
            }
            comp.sort();
            self.out.push(comp);
        }
    }
}

fn tarjan(graph: &BTreeMap<String, Vec<String>>) -> Vec<Vec<String>> {
    let mut search = Tarjan {
        graph,
        index: 0,
        stack: Vec::new(),
        on: BTreeSet::new(),
        idx: BTreeMap::new(),
        low: BTreeMap::new(),
        out: Vec::new(),
    };
    let nodes: Vec<String> = graph.keys().cloned().collect();
    for n in nodes {
        if !search.idx.contains_key(&n) {
            search.strong(&n);
        }
    }
    search.out
}

pub fn verify_wikis(root: &Path) -> Json {
    verify_wikis_under(root, None, None, false)
}

fn verify_wikis_under(
    root: &Path,
    prefix: Option<&str>,
    limit: Option<usize>,
    include_entropy: bool,
) -> Json {
    let all_rows = artifacts::read_health(root);
    let prefix = prefix
        .map(|p| p.trim_matches('/'))
        .filter(|p| !p.is_empty());
    let mut checked = 0i64;
    let mut failed = Vec::new();
    let mut failing_total = 0i64;
    let mut failed_symbol_rot = 0usize;
    let mut table_pipe_count = 0usize;
    let mut checked_wikis: Vec<(String, String)> = Vec::new();
    let mut warnings = Vec::new();
    for row in &all_rows {
        if !is_green(&row.status) {
            continue;
        }
        if let Some(prefix) = prefix {
            if row.file != prefix && !row.file.starts_with(&format!("{prefix}/")) {
                continue;
            }
        }
        let path = root.join(&row.file);
        if !path.is_file() {
            continue;
        }
        checked += 1;
        let (found_wiki, wiki) = crate::wiki_files::read_wiki(root, &row.file);
        let wiki_path = found_wiki.unwrap_or_else(|| root.join(format!("{}.wiki.md", row.file)));
        if wiki.is_empty() {
            continue;
        }
        let symbols = public_symbols(&path);
        if let Some(warning) = &symbols.warning {
            warnings.push(format!("{}: {warning}", row.file));
        }
        let mut verdict = wiki_verdict(&symbols, &wiki, Some(row), &wiki_path);
        if let Some(warning) = verdict.warning {
            warnings.push(format!("{}: {warning}", row.file));
        }
        if !verdict.issues.is_empty() {
            failed_symbol_rot += 1;
        }
        let pipe_issues = crate::wiki_hygiene::table_pipe_issues(&wiki);
        table_pipe_count += pipe_issues.len();
        verdict.issues.extend(pipe_issues);
        checked_wikis.push((row.file.clone(), wiki));
        if !verdict.issues.is_empty() {
            failing_total += 1;
            if limit.map(|max| failed.len() < max).unwrap_or(true) {
                failed.push(Json::obj(vec![
                    ("file", Json::String(row.file.clone())),
                    (
                        "issues",
                        Json::Array(verdict.issues.into_iter().map(Json::String).collect()),
                    ),
                ]));
            }
        }
    }
    let duplicates = crate::wiki_hygiene::cross_wiki_duplicates(&checked_wikis);
    for dup in &duplicates {
        warnings.push(format!(
            "cross_wiki_duplication: {} <-> {} (jaccard={:.3})",
            dup.file_a, dup.file_b, dup.jaccard
        ));
    }
    let duplicate_total = duplicates.len();
    let shown_dups: Vec<Json> = duplicates
        .iter()
        .take(limit.unwrap_or(duplicates.len()))
        .map(|dup| {
            Json::obj(vec![
                ("file_a", Json::String(dup.file_a.clone())),
                ("file_b", Json::String(dup.file_b.clone())),
                ("jaccard", Json::Float(dup.jaccard)),
                ("shared_shingles", Json::Int(dup.shared_shingles as i64)),
            ])
        })
        .collect();
    let warning_json = Json::Array(warnings.into_iter().map(Json::String).collect());
    let mut value = if failing_total == 0 {
        ok(vec![
            ("checked", Json::Int(checked)),
            ("failed", Json::Array(vec![])),
            ("failing_count", Json::Int(0)),
            ("table_pipe_issues", Json::Int(table_pipe_count as i64)),
            ("duplicates", Json::Array(shown_dups)),
            ("duplicate_count", Json::Int(duplicate_total as i64)),
            ("warnings", warning_json),
        ])
    } else {
        let err_msg = if failed_symbol_rot == 0 && table_pipe_count > 0 {
            "one or more Green wikis have unescaped Markdown table pipes"
        } else {
            "one or more Green wikis miss public symbols"
        };
        Json::obj(vec![
            ("success", Json::Bool(false)),
            ("error", Json::String(err_msg.into())),
            ("error_type", Json::String("WikiVerificationError".into())),
            ("checked", Json::Int(checked)),
            ("failed", Json::Array(failed)),
            ("failing_count", Json::Int(failing_total)),
            ("table_pipe_issues", Json::Int(table_pipe_count as i64)),
            ("duplicates", Json::Array(shown_dups)),
            ("duplicate_count", Json::Int(duplicate_total as i64)),
            ("warnings", warning_json),
        ])
    };
    if include_entropy {
        value.insert(
            "entropy",
            crate::wiki_hygiene::entropy_summary(
                root,
                &all_rows,
                failed_symbol_rot,
                table_pipe_count,
                duplicate_total,
            ),
        );
    }
    value
}

pub fn record_changes(root: &Path, reason_lines: &[String], default_reason: Option<&str>) -> Json {
    record_changes_opts(root, reason_lines, default_reason, &[], None, false, false)
}

pub fn record_changes_opts(
    root: &Path,
    reason_lines: &[String],
    default_reason: Option<&str>,
    only: &[String],
    since: Option<&str>,
    green: bool,
    dry_run: bool,
) -> Json {
    record_changes_from(
        root,
        reason_lines,
        default_reason,
        only,
        since,
        green,
        dry_run,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn record_changes_from(
    root: &Path,
    reason_lines: &[String],
    default_reason: Option<&str>,
    only: &[String],
    since: Option<&str>,
    green: bool,
    dry_run: bool,
    from_commits: bool,
) -> Json {
    if let Some(s) = since {
        if let Err(msg) = crate::confinement::validate_git_ref_or_range(s, "since") {
            return fail("InvalidArguments", msg);
        }
    }
    let _lock = if dry_run {
        None
    } else {
        match lock_or_fail(root) {
            Ok(lock) => Some(lock),
            Err(err) => return err,
        }
    };
    let changes = match git_changes(root, since) {
        Ok(changes) => changes,
        Err(err) => return fail("GitUnavailableError", err),
    };
    let reasons: Vec<(String, String)> = reason_lines
        .iter()
        .filter_map(|line| {
            line.split_once('=')
                .map(|(p, w)| (p.to_string(), w.to_string()))
        })
        .collect();
    let mut selected = Vec::new();
    let mut skipped_state = Vec::new();
    for change in changes {
        if artifact_path(&change.path) {
            continue;
        }
        if tool_state_path(&change.path) {
            skipped_state.push(change.path.clone());
            continue;
        }
        if !only_allows(&change.path, only) {
            continue;
        }
        selected.push(change);
    }
    let mut missing = Vec::new();
    let mut planned: Vec<(GitChange, String)> = Vec::new();
    let subjects = if from_commits {
        match commit_subjects(root, since) {
            Ok(map) => map,
            Err(err) => return fail("GitUnavailableError", err),
        }
    } else {
        BTreeMap::new()
    };
    for change in &selected {
        let why = reason_for(&change.path, &reasons)
            .or_else(|| subjects.get(&change.path).cloned())
            .or_else(|| default_reason.map(|s| s.to_string()));
        match why {
            Some(why) => planned.push((change.clone(), why)),
            None => missing.push(change.path.clone()),
        }
    }
    let unused: Vec<String> = reasons
        .iter()
        .filter(|(key, _)| {
            !selected
                .iter()
                .any(|change| reason_key_matches(key, &change.path))
        })
        .map(|(key, _)| key.clone())
        .collect();
    if !missing.is_empty() {
        return Json::obj(vec![
            ("success", Json::Bool(false)),
            (
                "error",
                Json::String("every changed file needs a reason".into()),
            ),
            ("error_type", Json::String("MissingReasons".into())),
            (
                "missing_reasons",
                Json::Array(missing.iter().cloned().map(Json::String).collect()),
            ),
            (
                "template",
                Json::String(
                    missing
                        .iter()
                        .map(|f| format!("{f}=WHY"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
            ),
            (
                "unused_reasons",
                Json::Array(unused.into_iter().map(Json::String).collect()),
            ),
            ("recorded", Json::Int(0)),
            ("skipped_tool_state", strings(&skipped_state)),
        ]);
    }
    if dry_run {
        return ok(vec![
            ("dry_run", Json::Bool(true)),
            ("recorded", Json::Int(planned.len() as i64)),
            (
                "files",
                Json::Array(
                    planned
                        .iter()
                        .map(|(c, _)| Json::String(c.path.clone()))
                        .collect(),
                ),
            ),
            (
                "unused_reasons",
                Json::Array(unused.into_iter().map(Json::String).collect()),
            ),
            ("skipped_tool_state", strings(&skipped_state)),
        ]);
    }
    let _lock = _lock;
    let mut recorded = 0i64;
    let mut files = Vec::new();
    let mut verification_failed = Vec::new();
    for (change, why) in &planned {
        let res = if change.deleted {
            record_deletion(root, &change.path, why)
        } else {
            record_change_opts(root, &change.path, why, false)
        };
        if res.get("success").and_then(|s| s.as_bool()) == Some(true) {
            recorded += 1;
            files.push(change.path.clone());
            if green && !change.deleted {
                let marked = mark_green(root, &change.path, why, false);
                if marked.get("success").and_then(|s| s.as_bool()) != Some(true) {
                    verification_failed.push(Json::obj(vec![
                        ("file", Json::String(change.path.clone())),
                        (
                            "error",
                            Json::String(
                                marked
                                    .get("error")
                                    .and_then(|s| s.as_str())
                                    .unwrap_or("wiki verification failed")
                                    .into(),
                            ),
                        ),
                        (
                            "issues",
                            marked.get("issues").cloned().unwrap_or(Json::Array(vec![])),
                        ),
                    ]));
                }
            }
        }
    }
    // One map pass for the whole batch: new and changed sources join the map here.
    let mut map_warning = None;
    let mut mapped = Vec::new();
    if record_map_enabled(false) {
        let live: Vec<String> = planned
            .iter()
            .filter(|(c, _)| !c.deleted && files.contains(&c.path))
            .map(|(c, _)| c.path.clone())
            .collect();
        if !live.is_empty() {
            let (states, warning) = map_recorded(root, &live);
            map_warning = warning;
            mapped = states
                .into_iter()
                .filter(|(_, state)| matches!(*state, "added" | "updated"))
                .map(|(rel, _)| rel)
                .collect();
        }
    }
    let mut reply = ok(vec![
        ("recorded", Json::Int(recorded)),
        (
            "files",
            Json::Array(files.into_iter().map(Json::String).collect()),
        ),
        ("verification_failed", Json::Array(verification_failed)),
        (
            "unused_reasons",
            Json::Array(unused.into_iter().map(Json::String).collect()),
        ),
        ("green", Json::Bool(green)),
        ("mapped", strings(&mapped)),
        ("skipped_tool_state", strings(&skipped_state)),
    ]);
    if let Some(warning) = map_warning {
        reply.insert("warning", Json::String(warning));
    }
    reply
}

fn strings(items: &[String]) -> Json {
    Json::Array(items.iter().cloned().map(Json::String).collect())
}

/// Directories other agent tools keep their own state in. A change there is the tool's
/// bookkeeping, not work that needs a reason, so `record_changes` skips it and says so.
const TOOL_STATE_DIRS: &[&str] = &[
    ".claude",
    ".agents",
    ".gemini",
    ".swarmnotes",
    ".trammel",
    ".stele-context",
    ".coordinationhub",
    ".chisel",
    ".probatio",
];

fn tool_state_path(path: &str) -> bool {
    let first = path.trim_end_matches('/').split('/').next().unwrap_or("");
    TOOL_STATE_DIRS.contains(&first)
}

#[derive(Clone)]
struct GitChange {
    path: String,
    deleted: bool,
}

fn git_readonly(root: &Path) -> std::process::Command {
    crate::proc::git_command(root)
}

/// The commit subjects that touched each path in `since` (a range `A..B`, or a single ref
/// meaning `ref..HEAD`), oldest first, joined with "; ". Renames are read as a delete and an add.
fn commit_subjects(root: &Path, since: Option<&str>) -> Result<BTreeMap<String, String>, String> {
    let Some(since) = since else {
        return Err("from_commits needs since: a range such as main..HEAD or HEAD~1..HEAD".into());
    };
    crate::confinement::validate_git_ref_or_range(since, "since")?;
    let range = if since.contains("..") {
        since.to_string()
    } else {
        format!("{since}..HEAD")
    };
    let out = git_readonly(root)
        .args([
            "log",
            "--no-renames",
            "--reverse",
            "--format=%x01%s",
            "--name-only",
            "--end-of-options",
            &range,
            "--",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "git log {range} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let mut per_path: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut subject = String::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(s) = line.strip_prefix('\u{1}') {
            subject = s.trim().to_string();
        } else if !line.trim().is_empty() {
            let subjects = per_path.entry(line.trim().to_string()).or_default();
            if !subjects.contains(&subject) {
                subjects.push(subject.clone());
            }
        }
    }
    Ok(per_path
        .into_iter()
        .map(|(path, subjects)| {
            let more = subjects.len().saturating_sub(3);
            let mut text = subjects[..subjects.len().min(3)].join("; ");
            if more > 0 {
                text.push_str(&format!(" (+{more} more commits)"));
            }
            (path, text)
        })
        .collect())
}

fn git_changes(root: &Path, since: Option<&str>) -> Result<Vec<GitChange>, String> {
    if let Some(s) = since {
        crate::confinement::validate_git_ref_or_range(s, "since")?;
    }
    if let Some(range) = since.filter(|s| s.contains("..")) {
        // A merge: exactly the files that range changed; the working tree is not consulted.
        let diff = git_readonly(root)
            .args(["diff", "--name-status", "--end-of-options", range, "--"])
            .output()
            .map_err(|e| e.to_string())?;
        if !diff.status.success() {
            return Err(format!(
                "git diff {range} failed: {}",
                String::from_utf8_lossy(&diff.stderr).trim()
            ));
        }
        return Ok(parse_name_status(&String::from_utf8_lossy(&diff.stdout)));
    }
    if let Some(since) = since {
        let diff = git_readonly(root)
            .args(["diff", "--name-status", "--end-of-options", since, "--"])
            .output()
            .map_err(|e| e.to_string())?;
        if !diff.status.success() {
            return Err("git is not available or this directory is not a repository".into());
        }
        let mut out = parse_name_status(&String::from_utf8_lossy(&diff.stdout));
        let untracked = git_readonly(root)
            .args(["ls-files", "--others", "--exclude-standard"])
            .output()
            .map_err(|e| e.to_string())?;
        if untracked.status.success() {
            for line in String::from_utf8_lossy(&untracked.stdout).lines() {
                let path = line.trim();
                if !path.is_empty() {
                    out.push(GitChange {
                        path: path.to_string(),
                        deleted: false,
                    });
                }
            }
        }
        return Ok(out);
    }
    let status = git_readonly(root)
        .args(["status", "--porcelain", "-uall"])
        .output()
        .map_err(|e| e.to_string())?;
    if !status.status.success() {
        return Err("git is not available or this directory is not a repository".into());
    }
    Ok(parse_porcelain(&String::from_utf8_lossy(&status.stdout)))
}

fn parse_porcelain(text: &str) -> Vec<GitChange> {
    let mut out = Vec::new();
    for line in text.lines() {
        if line.len() < 4 {
            continue;
        }
        let code = &line[..2];
        let path = line[3..].trim().trim_matches('"');
        if let Some((old, new)) = path.split_once(" -> ") {
            out.push(GitChange {
                path: old.trim().trim_matches('"').to_string(),
                deleted: true,
            });
            out.push(GitChange {
                path: new.trim().trim_matches('"').to_string(),
                deleted: false,
            });
            continue;
        }
        let deleted = code.contains('D');
        out.push(GitChange {
            path: path.to_string(),
            deleted,
        });
    }
    out
}

fn parse_name_status(text: &str) -> Vec<GitChange> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\t');
        let code = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("").trim();
        if path.is_empty() {
            continue;
        }
        if code.starts_with('R') || code.starts_with('C') {
            let new = parts.next().unwrap_or("").trim();
            out.push(GitChange {
                path: path.to_string(),
                deleted: true,
            });
            if !new.is_empty() {
                out.push(GitChange {
                    path: new.to_string(),
                    deleted: false,
                });
            }
            continue;
        }
        out.push(GitChange {
            path: path.to_string(),
            deleted: code.starts_with('D'),
        });
    }
    out
}

/// Wikifier's own generated files: wikis, `.wikifier/` (the whole state directory in the
/// contained layout), the staging directory and, in the root layout, health, pending, library
/// and journal. Scope lists and `index.html` in the root stay recordable: a project may
/// version them (this repository's `index.html` is the dashboard's source). `git status`
/// lists an untracked directory as `dir/`, so a bare directory name counts too.
fn artifact_path(path: &str) -> bool {
    let first = path.split('/').next().unwrap_or("");
    path.ends_with(".wiki.md")
        || first == crate::layout::STATE_DIR
        || first == crate::layout::ROOT_STAGING
        || path == "file_health.md"
        || path == "file_health.json"
        || path == "pending_updates.md"
        || path == "library.md"
        || first == "journal" && path.len() > "journal".len()
}

fn only_allows(path: &str, only: &[String]) -> bool {
    if only.is_empty() {
        return true;
    }
    only.iter().any(|item| reason_key_matches(item, path))
}

fn reason_for(path: &str, reasons: &[(String, String)]) -> Option<String> {
    if let Some((_, why)) = reasons.iter().find(|(key, _)| key == path) {
        return Some(why.clone());
    }
    let mut best: Option<(usize, &str)> = None;
    for (key, why) in reasons {
        if key.ends_with('/')
            && (path.starts_with(key.as_str()) || path == key.trim_end_matches('/'))
            && best.map(|(len, _)| key.len() > len).unwrap_or(true)
        {
            best = Some((key.len(), why));
        }
    }
    if let Some((_, why)) = best {
        return Some(why.to_string());
    }
    let mut glob_best: Option<(usize, &str)> = None;
    for (key, why) in reasons {
        if (key.contains('*') || key.contains('?'))
            && glob_match(key, path)
            && glob_best.map(|(len, _)| key.len() > len).unwrap_or(true)
        {
            glob_best = Some((key.len(), why));
        }
    }
    glob_best.map(|(_, why)| why.to_string())
}

fn reason_key_matches(key: &str, path: &str) -> bool {
    if key == path {
        return true;
    }
    if key.ends_with('/') && (path.starts_with(key) || path == key.trim_end_matches('/')) {
        return true;
    }
    (key.contains('*') || key.contains('?')) && glob_match(key, path)
}

fn glob_match(pattern: &str, text: &str) -> bool {
    crate::glob::wildcard_match(pattern, text)
}

pub fn record_deletion(root: &Path, file: &str, reason: &str) -> Json {
    let _lock = match lock_or_fail(root) {
        Ok(lock) => lock,
        Err(err) => return err,
    };
    let rel = match checked_rel_file(root, file) {
        Ok(r) => r,
        Err(err) => return err,
    };
    let rel = rel.as_str();
    if rel.is_empty() {
        return empty_file_error();
    }
    let prior_rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => return fail("CorruptStoreError", e),
    };
    let written = match artifacts::append_journal(root, "record-deletion", rel, reason) {
        Ok(written) => written,
        Err(e) => return fail("JournalError", e),
    };
    let mut row = HealthRow::new(
        rel,
        "🔴 Red",
        written.stamp.clone(),
        if reason.is_empty() {
            "recorded deletion"
        } else {
            reason
        },
        "",
        "deleted",
    );
    if let Some(old) = prior_rows.into_iter().find(|r| r.file == rel) {
        row.source_hash = old.source_hash.clone();
        row.keep_baseline_from(&old);
    }
    if let Err(e) = artifacts::upsert_health_row(root, row) {
        return fail("HealthError", e);
    }
    if let Err(e) = cache::remove_file(root, rel) {
        return fail("CacheError", e);
    }
    drop_pending_line(root, rel);
    ok(vec![
        ("file", Json::String(rel.into())),
        ("status", Json::String("🔴 Red".into())),
        ("journaled", Json::Bool(written.journaled)),
        ("duplicate_skipped", Json::Bool(!written.journaled)),
        ("removed_from_graph", Json::Bool(true)),
    ])
}

fn drop_pending_line(root: &Path, rel: &str) {
    let path = crate::layout::path(root, "pending_updates.md");
    let text = fs::read_to_string(&path).unwrap_or_default();
    if text.is_empty()
        || !text
            .lines()
            .any(|line| crate::pending_line::file_of(line) == Some(rel))
    {
        return;
    }
    let _ = crate::confinement::confined_atomic_write(
        root,
        &path,
        crate::pending_line::remove_item(&text, rel).as_bytes(),
    );
}

pub fn heal_stubs(root: &Path, min_len: usize, dry_run: bool) -> Json {
    let _guard = match lock_or_fail(root) {
        Ok(guard) => guard,
        Err(err) => return err,
    };
    let mut rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => return fail("CorruptStoreError", e),
    };
    let mut healed = 0i64;
    let mut verified_count = 0i64;
    let mut unchecked_count = 0i64;
    let mut rejected = Vec::new();
    let mut healed_files = Vec::new();
    for row in &mut rows {
        if row.reason != "Initial stub" {
            continue;
        }
        let (found_wiki, wiki) = crate::wiki_files::read_wiki(root, &row.file);
        if wiki.trim().len() < min_len {
            continue;
        }
        let path = root.join(&row.file);
        if !path.is_file() {
            continue;
        }
        let wiki_path = found_wiki.unwrap_or_else(|| root.join(format!("{}.wiki.md", row.file)));
        let symbols = public_symbols(&path);
        let verdict = wiki_verdict(&symbols, &wiki, Some(row), &wiki_path);
        if !verdict.issues.is_empty() {
            rejected.push(Json::obj(vec![
                ("file", Json::String(row.file.clone())),
                (
                    "issues",
                    Json::Array(verdict.issues.into_iter().map(Json::String).collect()),
                ),
            ]));
            continue;
        }
        let verification = if symbols.extractor {
            verified_count += 1;
            "verified"
        } else {
            unchecked_count += 1;
            "unchecked"
        };
        if !dry_run {
            row.status = "🟢 Green".into();
            row.reason = "healed stub".into();
            row.verification = verification.into();
            row.last_updated = local_stamp();
            row.source_hash = file_sha256_prefixed(&path).unwrap_or_default();
            row.public_symbols = symbols.names.join("\n");
            row.wiki_hash = if wiki_path.is_file() {
                file_sha256_prefixed(&wiki_path).unwrap_or_default()
            } else {
                String::new()
            };
            row.source_mtime_ns = cache::stat_ns(&path)
                .map(|(mtime, _)| mtime.to_string())
                .unwrap_or_default();
            row.changed_lines.clear();
            healed_files.push(row.file.clone());
        }
        healed += 1;
    }
    if healed > 0 && !dry_run {
        if let Err(err) = artifacts::write_health(root, &rows) {
            return fail("HealthError", err);
        }
        for rel in &healed_files {
            crate::drift::save_baseline(root, rel);
            drop_pending_line(root, rel);
        }
    }
    let rejected_count = rejected.len() as i64;
    ok(vec![
        ("healed_count", Json::Int(healed)),
        ("changed", Json::Int(if dry_run { 0 } else { healed })),
        ("verified_count", Json::Int(verified_count)),
        ("unchecked_count", Json::Int(unchecked_count)),
        ("rejected_count", Json::Int(rejected_count)),
        ("rejected", Json::Array(rejected)),
        ("dry_run", Json::Bool(dry_run)),
    ])
}

pub fn prune_health(root: &Path) -> Json {
    prune_health_opts(root, false)
}

pub fn prune_health_opts(root: &Path, deleted_missing: bool) -> Json {
    let _guard = match lock_or_fail(root) {
        Ok(guard) => guard,
        Err(err) => return err,
    };
    let scope = scope::detect(root);
    let watched = watched_files(root);
    let rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => return fail("CorruptStoreError", e),
    };
    let before = rows.len();
    let kept: Vec<_> = rows
        .into_iter()
        .filter(|row| {
            if !kept_path(&scope, &watched, &row.file) {
                return false;
            }
            if deleted_missing && !root.join(&row.file).is_file() {
                return false;
            }
            true
        })
        .collect();
    let changed = before - kept.len();
    if let Err(e) = artifacts::write_health(root, &kept) {
        return fail("HealthError", e);
    }
    if deleted_missing {
        let pending = crate::layout::path(root, "pending_updates.md");
        let text = fs::read_to_string(&pending).unwrap_or_default();
        let mut out = String::new();
        for line in text.lines() {
            let drop_line =
                crate::pending_line::file_of(line).is_some_and(|file| !root.join(file).is_file());
            if !drop_line {
                out.push_str(line);
                out.push('\n');
            }
        }
        let _ = crate::confinement::confined_atomic_write(root, &pending, out.as_bytes());
    }
    ok(vec![
        ("changed", Json::Int(changed as i64)),
        ("deleted_missing", Json::Bool(deleted_missing)),
    ])
}

pub fn prune_pending(root: &Path) -> Json {
    let _guard = match lock_or_fail(root) {
        Ok(guard) => guard,
        Err(err) => return err,
    };
    let scope = scope::detect(root);
    let watched = watched_files(root);
    let path = crate::layout::path(root, "pending_updates.md");
    let text = fs::read_to_string(&path).unwrap_or_default();
    let mut out = String::new();
    let mut changed = 0i64;
    for line in text.lines() {
        let keep = if let Some(file) = crate::pending_line::file_of(line) {
            if kept_path(&scope, &watched, file) {
                true
            } else {
                changed += 1;
                false
            }
        } else {
            true
        };
        if keep {
            out.push_str(line);
            out.push('\n');
        }
    }
    let _ = crate::confinement::confined_atomic_write(root, &path, out.as_bytes());
    ok(vec![("changed", Json::Int(changed))])
}

fn watched_files(root: &Path) -> Vec<String> {
    scope::read_path_list(root, "monitored_paths.txt")
        .into_iter()
        .filter(|rel| root.join(rel).is_file())
        .collect()
}

fn kept_path(scope: &Scope, watched: &[String], rel: &str) -> bool {
    if watched.iter().any(|path| path == rel) {
        return true;
    }
    if scope.full_tree || scope.prefixes.is_empty() {
        return true;
    }
    scope
        .prefixes
        .iter()
        .any(|prefix| rel == prefix || rel.starts_with(&format!("{prefix}/")))
}

pub fn stale_wikis(root: &Path) -> Json {
    stale_wikis_in(root, None, None)
}

pub fn stale_wikis_in(root: &Path, directory: Option<&str>, limit: Option<usize>) -> Json {
    let mut stale = Vec::new();
    for row in artifacts::read_health(root) {
        if let Some(dir) = directory
            .map(|d| d.trim_matches('/'))
            .filter(|d| !d.is_empty())
        {
            if !under_prefix(dir, &row.file) {
                continue;
            }
        }
        let wiki = crate::wiki_files::find_wiki(root, &row.file);
        if wiki.is_none() {
            continue;
        }
        let live = file_sha256_prefixed(&root.join(&row.file)).unwrap_or_default();
        let source_drift =
            row.source_hash.starts_with("sha256:") && !live.is_empty() && live != row.source_hash;
        let content_flag =
            is_yellow(&row.status) && row.reason.contains("content changed since last mark-green");
        if source_drift || content_flag {
            let mut reasons = Vec::new();
            if source_drift {
                reasons.push(Json::String("source_changed_since_mark_green".into()));
            }
            if content_flag {
                reasons.push(Json::String(
                    "content changed since last mark-green (check-changes)".into(),
                ));
            }
            stale.push(Json::obj(vec![
                ("file", Json::String(row.file)),
                ("is_stale", Json::Bool(true)),
                ("reasons", Json::Array(reasons)),
                ("status", Json::String(row.status)),
            ]));
        }
    }
    let total = stale.len() as i64;
    if let Some(max) = limit {
        stale.truncate(max);
    }
    ok(vec![
        ("stale", Json::Array(stale.clone())),
        (
            "files",
            Json::Array(
                stale
                    .iter()
                    .filter_map(|v| v.get("file").cloned())
                    .collect(),
            ),
        ),
        ("count", Json::Int(total)),
    ])
}

pub fn prune_barrels(root: &Path, max_age_days: f64, dry_run: bool) -> Json {
    let _guard = match lock_or_fail(root) {
        Ok(guard) => guard,
        Err(err) => return err,
    };
    match cache::prune_barrel_files(root, max_age_days, dry_run) {
        Ok(n) => ok(vec![
            ("pruned", Json::Int(n as i64)),
            ("changed", Json::Int(n as i64)),
            ("dry_run", Json::Bool(dry_run)),
            ("max_age_days", Json::Float(max_age_days)),
        ]),
        Err(e) => fail("CacheError", e),
    }
}

pub fn metrics_snapshot(root: &Path) -> Json {
    let _guard = match lock_or_fail(root) {
        Ok(guard) => guard,
        Err(err) => return err,
    };
    let rows = match artifacts::read_health_checked(root) {
        Ok(r) => r,
        Err(e) => return fail("CorruptStoreError", e),
    };
    let mut green = 0i64;
    let mut yellow = 0i64;
    let mut red = 0i64;
    for row in &rows {
        if is_green(&row.status) {
            green += 1;
        } else if is_red(&row.status) {
            red += 1;
        } else if is_yellow(&row.status) {
            yellow += 1;
        }
    }
    let snap = Json::obj(vec![
        ("ts", Json::String(local_stamp())),
        ("source", Json::String("cli".into())),
        ("total", Json::Int(rows.len() as i64)),
        ("green", Json::Int(green)),
        ("yellow", Json::Int(yellow)),
        ("red", Json::Int(red)),
        (
            "cache_files",
            Json::Int(cache::all_paths(root).len() as i64),
        ),
    ]);
    let staging = crate::worktree::staging(root);
    if crate::confinement::confined_create_dir_all(root, &staging).is_err() {
        return fail("MetricsError", "could not create staging dir");
    }
    let latest = staging.join("metrics_latest.json");
    let hist = staging.join("metrics_history.jsonl");
    if crate::confinement::confined_write(root, &latest, format!("{snap}\n").as_bytes()).is_err() {
        return fail("MetricsError", "could not write metrics_latest.json");
    }
    let prev = fs::read_to_string(&hist).unwrap_or_default();
    let mut body = prev;
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    body.push_str(&snap.to_string());
    body.push('\n');
    if crate::confinement::confined_write(root, &hist, body.as_bytes()).is_err() {
        return fail("MetricsError", "could not append metrics_history.jsonl");
    }
    ok(vec![
        ("appended", Json::Bool(true)),
        ("total", Json::Int(rows.len() as i64)),
        ("green", Json::Int(green)),
        ("yellow", Json::Int(yellow)),
        ("red", Json::Int(red)),
        ("metrics_latest", Json::String(latest.display().to_string())),
        ("metrics_history", Json::String(hist.display().to_string())),
    ])
}

pub fn healing_stats(root: &Path) -> Json {
    let rows = artifacts::read_health(root);
    let stubs = rows.iter().filter(|r| r.reason == "Initial stub").count() as i64;
    ok(vec![
        ("stub_count", Json::Int(stubs)),
        ("total", Json::Int(rows.len() as i64)),
    ])
}

pub fn resolution_diagnostics(root: &Path) -> Json {
    let mut notes = Vec::new();
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();
    let mut low = Vec::new();
    for rel in cache::all_paths(root) {
        let Ok(view) = cache::load_dependency_view(root, &rel) else {
            continue;
        };
        for name in &view.external {
            *counts.entry("external_or_bare".into()).or_insert(0) += 1;
            notes.push(Json::obj(vec![
                ("file", Json::String(rel.clone())),
                ("raw", Json::String(name.clone())),
                ("reason", Json::String("external_or_bare".into())),
            ]));
        }
        for (raw, line, reason) in &view.unresolved {
            *counts.entry(reason.clone()).or_insert(0) += 1;
            notes.push(Json::obj(vec![
                ("file", Json::String(rel.clone())),
                ("raw", Json::String(raw.clone())),
                ("line", Json::Int(*line)),
                ("reason", Json::String(reason.clone())),
            ]));
        }
        for edge in &view.internal {
            let code = edge.acs_reason();
            if code != "resolved_static" {
                *counts.entry(code.into()).or_insert(0) += 1;
                notes.push(Json::obj(vec![
                    ("file", Json::String(rel.clone())),
                    ("raw", Json::String(edge.path.clone())),
                    ("line", Json::Int(edge.line)),
                    ("reason", Json::String(code.into())),
                    ("confidence", Json::Float(edge.confidence())),
                ]));
            }
            if edge.confidence() < 0.6 && code != "external_or_bare" && code != "dynamic_literal" {
                low.push(Json::obj(vec![
                    ("file", Json::String(rel.clone())),
                    ("path", Json::String(edge.path.clone())),
                    ("confidence", Json::Float(edge.confidence())),
                    ("reason", Json::String(code.into())),
                ]));
            }
        }
    }
    ok(vec![
        ("notes", Json::Array(notes)),
        (
            "reason_code_counts",
            Json::from_pairs(counts.into_iter().map(|(k, n)| (k, Json::Int(n))).collect()),
        ),
        ("actionable_low_conf_edges", Json::Array(low)),
    ])
}

pub fn barrel_reports(root: &Path) -> Json {
    let dir = crate::worktree::staging(root)
        .join("wk_cache")
        .join("barrels");
    let mut barrels = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for ent in entries.flatten() {
            let text = fs::read_to_string(ent.path()).unwrap_or_default();
            if let Ok(parsed) = crate::jsonutil::parse(&text) {
                if parsed.get("src").is_some() {
                    barrels.push(parsed);
                }
            }
        }
    }
    barrels.sort_by(|a, b| {
        a.get("src")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .cmp(b.get("src").and_then(|s| s.as_str()).unwrap_or(""))
    });
    ok(vec![
        ("count", Json::Int(barrels.len() as i64)),
        ("barrels", Json::Array(barrels)),
    ])
}

pub fn incremental_status(root: &Path) -> Json {
    let mut status = match crate::maps_out::read_status_checked(root) {
        Ok(Some(s)) => s,
        Ok(None) => Json::obj(vec![]),
        Err(e) => return fail("CorruptStoreError", e),
    };
    if status.get("map_complete").is_none() {
        status = ok(vec![(
            "map_complete",
            Json::Bool(!cache::all_paths(root).is_empty()),
        )]);
    } else if status.get("success").is_none() {
        status.insert("success", Json::Bool(true));
    }
    status
}

pub fn serve_once(root: &Path) -> Json {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(e) => return fail("ServeError", e.to_string()),
    };
    let port = match listener.local_addr() {
        Ok(a) => a.port(),
        Err(e) => return fail("ServeError", e.to_string()),
    };
    let body = session_bootstrap(root).to_string();
    let port_copy = port;
    let client = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(30));
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port_copy)).ok()?;
        let req = b"GET /__wikifier/api/bootstrap HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
        stream.write_all(req).ok()?;
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).ok()?;
        Some(String::from_utf8_lossy(&buf).to_string())
    });
    let accepted = listener.accept();
    let served = match accepted {
        Ok((mut sock, _)) => {
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            sock.write_all(resp.as_bytes()).is_ok()
        }
        Err(_) => false,
    };
    let client_body = client.join().ok().flatten().unwrap_or_default();
    ok(vec![
        ("bound", Json::Bool(true)),
        ("port", Json::Int(port as i64)),
        ("served", Json::Bool(served && client_body.contains("200"))),
    ])
}

pub fn serve_loop(root: &Path, port: u16) -> Json {
    use std::net::TcpListener;
    let staging = crate::worktree::staging(root);
    if let Err(err) = crate::confinement::ensure_confined_path(root, &staging) {
        return fail("ServeError", err);
    }
    let addr = format!("127.0.0.1:{port}");
    let listener = match TcpListener::bind(&addr) {
        Ok(listener) => listener,
        Err(err) => return fail("ServeError", err.to_string()),
    };
    let bound = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    let token = crate::serve_http::generate_token();
    eprintln!("wikifier serve http://127.0.0.1:{bound}/index.html");
    let _ = crate::confinement::confined_write(
        root,
        &staging.join("serve.port"),
        bound.to_string().as_bytes(),
    );
    let _ =
        crate::confinement::confined_write(root, &staging.join("serve.token"), token.as_bytes());
    let once = std::env::var("WIKIFIER_SERVE_ONCE").ok().as_deref() == Some("1");
    for conn in listener.incoming() {
        let mut sock = match conn {
            Ok(sock) => sock,
            Err(_) => continue,
        };
        let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let req = crate::serve_http::read_http_request(&mut sock);
        if let Err(msg) = crate::serve_http::validate_loopback_host(&req, bound) {
            let body = fail("ForbiddenHost", msg).to_string();
            let _ = write_http(&mut sock, "403 Forbidden", "application/json", &body);
            if once {
                break;
            }
            continue;
        }
        if req.method == "POST" && req.path == "/__wikifier/shutdown" {
            if let Err(msg) = crate::serve_http::validate_mutating_post(&req, &token, bound) {
                let body = fail("Forbidden", msg).to_string();
                let _ = write_http(&mut sock, "403 Forbidden", "application/json", &body);
                if once {
                    break;
                }
                continue;
            }
            let _ = write_http(&mut sock, "200 OK", "application/json", r#"{"ok":true}"#);
            break;
        }
        if req.method == "POST" && req.path == "/__wikifier/run" {
            if let Err(msg) = crate::serve_http::validate_mutating_post(&req, &token, bound) {
                let body = fail("Forbidden", msg).to_string();
                let _ = write_http(&mut sock, "403 Forbidden", "application/json", &body);
                if once {
                    break;
                }
                continue;
            }
            let body = dashboard_run(root, &req.body);
            let _ = write_http(&mut sock, "200 OK", "application/json", &body);
            if once {
                break;
            }
            continue;
        }
        let (status, content_type, body) = serve_response(root, &req, &token);
        let _ = write_http(&mut sock, status, content_type, &body);
        if once {
            break;
        }
    }
    let _ = fs::remove_file(staging.join("serve.port"));
    let _ = fs::remove_file(staging.join("serve.token"));
    ok(vec![
        ("bound", Json::Bool(true)),
        ("port", Json::Int(bound as i64)),
        ("served", Json::Bool(true)),
    ])
}

fn write_http(
    sock: &mut std::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) -> std::io::Result<()> {
    use std::io::Write;
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    sock.write_all(resp.as_bytes())?;
    sock.write_all(body.as_bytes())
}

fn dashboard_run(root: &Path, body: &str) -> String {
    let cmd = crate::jsonutil::parse(body)
        .ok()
        .and_then(|value| {
            value
                .get("cmd")
                .and_then(|item| item.as_str())
                .map(|text| text.to_string())
        })
        .unwrap_or_default();
    let started = std::time::Instant::now();
    let result = match cmd.as_str() {
        "update-maps" => update_maps(root),
        "update-maps --full" => update_maps_run(
            root,
            &MapRun {
                full: true,
                quiet: true,
                directory: None,
                max_files: None,
                stream: false,
            },
        ),
        "check-changes" => check_changes(root),
        _ => fail("ValueError", "command is not available from the dashboard"),
    };
    let succeeded = result
        .get("success")
        .and_then(|flag| flag.as_bool())
        .unwrap_or(false);
    let error = if succeeded {
        String::new()
    } else {
        result
            .get("error")
            .and_then(|item| item.as_str())
            .unwrap_or("failed")
            .to_string()
    };
    Json::obj(vec![
        ("ok", Json::Bool(succeeded)),
        ("output", Json::String(result.to_string())),
        ("error", Json::String(error)),
        ("duration_s", Json::Float(started.elapsed().as_secs_f64())),
    ])
    .to_string()
}

fn serve_response(
    root: &Path,
    req: &crate::serve_http::HttpRequest,
    token: &str,
) -> (&'static str, &'static str, String) {
    let method = req.method.as_str();
    let path = req.path.as_str();
    let query = req.query.as_str();
    if method != "GET" && method != "HEAD" {
        return (
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            "method not allowed\n".into(),
        );
    }
    if path.contains("..") || query.contains("..") {
        return (
            "400 Bad Request",
            "application/json",
            fail("PathError", "path traversal refused").to_string(),
        );
    }
    let file_arg = query_param(query, "path")
        .or_else(|| query_param(query, "file"))
        .unwrap_or_default();
    if file_arg.contains("..") {
        return (
            "400 Bad Request",
            "application/json",
            fail("PathError", "path traversal refused").to_string(),
        );
    }
    match path {
        "/" | "/index.html" => (
            "200 OK",
            "text/html; charset=utf-8",
            crate::serve_http::inject_token_meta(&dashboard_html(root), token),
        ),
        "/__wikifier/api/bootstrap" => (
            "200 OK",
            "application/json",
            session_bootstrap(root).to_string(),
        ),
        "/__wikifier/api/dependencies" => (
            "200 OK",
            "application/json",
            load_dependencies(root, &file_arg).to_string(),
        ),
        "/__wikifier/api/dependents" => (
            "200 OK",
            "application/json",
            load_dependents(root, &file_arg).to_string(),
        ),
        "/__wikifier/api/cycles" => ("200 OK", "application/json", cycles(root).to_string()),
        "/__wikifier/api/journal" => {
            let entries = read_journal(root, None);
            let body = ok(vec![(
                "entries",
                Json::Array(
                    entries
                        .into_iter()
                        .map(|e| {
                            Json::obj(vec![
                                ("stamp", Json::String(e.stamp)),
                                ("action", Json::String(e.action)),
                                ("file", Json::String(e.file)),
                                ("reason", Json::String(e.reason)),
                            ])
                        })
                        .collect(),
                ),
            )]);
            ("200 OK", "application/json", body.to_string())
        }
        "/__wikifier/api/diagnostics" => (
            "200 OK",
            "application/json",
            resolution_diagnostics(root).to_string(),
        ),
        "/__wikifier/api/file" => serve_file(root, &file_arg),
        "/__wikifier/status" => {
            let project = root
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("project");
            let body = ok(vec![
                ("wikifier_serve", Json::Bool(true)),
                ("version", Json::String(VERSION.into())),
                ("project", Json::String(project.into())),
                ("root", Json::String(root.display().to_string())),
            ]);
            ("200 OK", "application/json", body.to_string())
        }
        _ => serve_project_file(root, path),
    }
}

fn serve_project_file(root: &Path, path: &str) -> (&'static str, &'static str, String) {
    let decoded = crate::serve_http::percent_decode(path);
    let rel = decoded.trim_start_matches(['/', '\\']);
    if rel.is_empty()
        || rel.contains("..")
        || rel
            .split(['/', '\\'])
            .any(crate::root_guard::is_forbidden_repo_segment)
    {
        return (
            "403 Forbidden",
            "application/json",
            fail("ForbiddenPath", "forbidden path").to_string(),
        );
    }
    // The dashboard asks for `library.md`, `file_health.json` and `.wikifier_staging/...`
    // by their root-layout names; a contained project keeps them under `.wikifier/`.
    let mapped = if !crate::layout::contained(root) {
        rel.to_string()
    } else if let Some(rest) = rel.strip_prefix(".wikifier_staging/") {
        format!("{}/{rest}", crate::layout::CONTAINED_STAGING)
    } else if crate::layout::is_relocated(rel) {
        format!("{}/{rel}", crate::layout::STATE_DIR)
    } else {
        rel.to_string()
    };
    let (status, _, body) = serve_file(root, &mapped);
    if !status.starts_with("200") {
        return (status, "application/json", body);
    }
    let content_type = if rel.ends_with(".json") {
        "application/json"
    } else if rel.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if rel.ends_with(".md") {
        "text/markdown; charset=utf-8"
    } else {
        "text/plain; charset=utf-8"
    };
    (status, content_type, body)
}

fn serve_file(root: &Path, rel: &str) -> (&'static str, &'static str, String) {
    crate::serve_http::read_safe_repo_file(root, rel)
}

fn dashboard_html(root: &Path) -> String {
    let path = crate::layout::path(root, "index.html");
    fs::read_to_string(path).unwrap_or_else(|_| INDEX_HTML.to_string())
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            return Some(crate::serve_http::percent_decode(v));
        }
    }
    None
}

pub(crate) const INDEX_HTML: &str = include_str!("../index.html");

pub fn monitor_loop(root: &Path, interval_s: u64) -> Json {
    let once = std::env::var("WIKIFIER_MONITOR_ONCE").ok().as_deref() == Some("1");
    loop {
        let report = monitor_pass(root);
        if once {
            return report;
        }
        let step = interval_s.max(1);
        std::thread::sleep(std::time::Duration::from_secs(step));
    }
}

/// Finite monitor loop for tests and for a caller that wants N cheap passes.
/// Never runs `update-maps`.
pub fn monitor_passes(root: &Path, passes: u64) -> Json {
    let mut health_passes = 0i64;
    for _ in 0..passes {
        let _ = monitor_pass(root);
        health_passes += 1;
    }
    ok(vec![
        ("passes", Json::Int(health_passes)),
        ("health_passes", Json::Int(health_passes)),
        ("map_passes", Json::Int(0)),
    ])
}

fn monitor_pass(root: &Path) -> Json {
    let report = check_changes(root);
    let dirty = report
        .get("dirty_total")
        .and_then(|v| match v {
            Json::Int(n) => Some(*n),
            _ => None,
        })
        .unwrap_or(0);
    let alerts = report
        .get("modularity_alerts")
        .and_then(|v| match v {
            Json::Int(n) => Some(*n),
            _ => None,
        })
        .unwrap_or(0);
    eprintln!("monitor dirty={dirty} modularity_alerts={alerts}");
    let ok_check = report
        .get("success")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    crate::daemon_svc::write_heartbeat(
        root,
        "modularity",
        ok_check,
        &format!("{alerts} modularity alerts"),
    );
    report
}

/// One daemon heartbeat schedule. `poll_s` is the cheap health pass.
/// `maps_every_s` is the full map, and it is not the same clock.
pub struct HeartbeatOptions {
    pub poll_s: u64,
    pub maps_every_s: u64,
    pub maps: bool,
    pub virtual_clock: bool,
    pub periodic_ticks: u64,
    pub follow_pid: bool,
}

impl HeartbeatOptions {
    pub fn from_root(root: &Path) -> Self {
        Self {
            poll_s: crate::project_config::health_interval_s(root),
            maps_every_s: crate::project_config::maps_interval_s(root),
            maps: crate::daemon_svc::maps_enabled(),
            virtual_clock: false,
            periodic_ticks: 0,
            follow_pid: true,
        }
    }
}

/// Run the daemon heartbeat. A virtual run sleeps nothing and advances the
/// map clock by `poll_s` per periodic tick, so a short health interval can be
/// tested without waiting out the map interval.
pub fn heartbeat_ticks(root: &Path, opts: HeartbeatOptions) -> Json {
    let pidfile = crate::daemon_svc::pid_path(root);
    let poll = opts.poll_s.max(1);
    let maps_every = opts.maps_every_s;
    crate::daemon_svc::append_log(
        root,
        &format!("daemon started (check every {poll}s; maps every {maps_every}s)"),
    );
    let mut health_passes = 0i64;
    let mut map_passes = 0i64;
    let mut virtual_since = 0u64;
    let mut last_maps = std::time::Instant::now();
    health_passes += run_health_pass(root, "check-changes:start");
    if opts.maps {
        map_passes += run_maps_pass(root, "update-maps:start", "update-maps (start)");
        last_maps = std::time::Instant::now();
        virtual_since = 0;
    }
    let mut ticks = 0u64;
    loop {
        if !opts.follow_pid && ticks >= opts.periodic_ticks {
            break;
        }
        if opts.follow_pid && !pidfile.is_file() {
            break;
        }
        if opts.virtual_clock {
            virtual_since = virtual_since.saturating_add(poll);
        } else if !sleep_poll(poll, opts.follow_pid, &pidfile) {
            break;
        }
        if opts.follow_pid && !pidfile.is_file() {
            break;
        }
        ticks += 1;
        health_passes += run_health_pass(root, "check-changes:periodic");
        let elapsed = if opts.virtual_clock {
            virtual_since
        } else {
            last_maps.elapsed().as_secs()
        };
        if opts.maps && maps_every > 0 && elapsed >= maps_every {
            map_passes += run_maps_pass(root, "update-maps:interval", "update-maps (interval)");
            last_maps = std::time::Instant::now();
            virtual_since = 0;
        }
        if !opts.follow_pid && ticks >= opts.periodic_ticks {
            break;
        }
    }
    crate::daemon_svc::append_log(root, "daemon stopped");
    ok(vec![
        ("running", Json::Bool(false)),
        ("action", Json::String("run".into())),
        ("health_passes", Json::Int(health_passes)),
        ("map_passes", Json::Int(map_passes)),
        ("periodic_ticks", Json::Int(ticks as i64)),
        ("poll_s", Json::Int(poll as i64)),
        ("maps_every_s", Json::Int(maps_every as i64)),
    ])
}

fn run_health_pass(root: &Path, event: &str) -> i64 {
    let checked = check_changes(root);
    let ok_check = checked
        .get("success")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let alerts = checked
        .get("modularity_alerts")
        .and_then(|v| match v {
            Json::Int(n) => Some(*n),
            _ => None,
        })
        .unwrap_or(0);
    crate::daemon_svc::write_heartbeat(root, event, ok_check, "");
    crate::daemon_svc::write_heartbeat(
        root,
        "modularity",
        ok_check,
        &format!("{alerts} modularity alerts"),
    );
    1
}

fn run_maps_pass(root: &Path, event: &str, log_line: &str) -> i64 {
    let mapped = update_maps(root);
    let ok_maps = mapped
        .get("success")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    crate::daemon_svc::write_heartbeat(root, event, ok_maps, "");
    crate::daemon_svc::append_log(root, log_line);
    1
}

fn sleep_poll(poll: u64, follow_pid: bool, pidfile: &Path) -> bool {
    let slices = (poll.max(1) * 5).max(1);
    for _ in 0..slices {
        if follow_pid && !pidfile.is_file() {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    !(follow_pid && !pidfile.is_file())
}

pub fn daemon_ctl(root: &Path, action: &str, force: bool) -> Json {
    daemon_command(root, action, force, 100, false)
}

pub fn daemon_command(
    root: &Path,
    action: &str,
    force: bool,
    log_lines: usize,
    follow: bool,
) -> Json {
    let pidfile = crate::daemon_svc::pid_path(root);
    match action {
        "run" => daemon_run(root, &pidfile),
        "start" => daemon_start(root, &pidfile, force),
        "restart" => {
            let _ = daemon_stop(root, &pidfile);
            daemon_start(root, &pidfile, force)
        }
        "status" => daemon_status(root, &pidfile),
        "stop" => daemon_stop(root, &pidfile),
        "logs" => daemon_logs(root, log_lines, follow),
        "install-service" | "install_service" => {
            let exe = match std::env::current_exe() {
                Ok(path) => path,
                Err(err) => return fail("DaemonError", err.to_string()),
            };
            crate::daemon_svc::install(root, &exe)
        }
        "uninstall-service" | "uninstall_service" => crate::daemon_svc::uninstall(root),
        other => fail("DaemonError", format!("unknown daemon action {other}")),
    }
}

fn daemon_run(root: &Path, pidfile: &Path) -> Json {
    for _ in 0..50 {
        if pidfile.is_file() || crate::daemon_svc::legacy_pid_path(root).is_file() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if !pidfile.is_file() {
        if let Ok(exe) = std::env::current_exe() {
            let _ =
                crate::daemon_pid::write_pidfile(root, pidfile, std::process::id() as i32, &exe);
        }
    }
    heartbeat_ticks(root, HeartbeatOptions::from_root(root))
}

fn daemon_start(root: &Path, pidfile: &Path, force: bool) -> Json {
    if let Some(pid) = running_pid(root) {
        return ok(vec![
            ("running", Json::Bool(true)),
            ("pid", Json::Int(pid)),
            ("action", Json::String("start".into())),
            ("message", Json::String("already running".into())),
        ]);
    }
    if let Err(err) = crate::confinement::ensure_confined_path(root, pidfile) {
        return fail("DaemonError", err);
    }
    let scope = scope::detect(root);
    let ready = readiness_of(
        &scope,
        !cache::all_paths(root).is_empty(),
        &artifacts::read_health(root),
        health_file_present(root),
    );
    if ready == "blocked" && !force {
        return fail(
            "NotReady",
            format!("readiness is {ready}; pass --force to start the daemon anyway"),
        );
    }
    if let Some(parent) = pidfile.parent() {
        if let Err(err) = crate::confinement::confined_create_dir_all(root, parent) {
            return fail("DaemonError", err);
        }
    }
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => return fail("DaemonError", err.to_string()),
    };
    match spawn_daemon(&exe, root) {
        Ok(child) => {
            if let Err(err) =
                crate::daemon_pid::write_pidfile(root, pidfile, child.id() as i32, &exe)
            {
                let _ = crate::proc::signal_process(child.id() as i32, 15);
                return fail("DaemonError", err);
            }
            ok(vec![
                ("running", Json::Bool(true)),
                ("pid", Json::Int(child.id() as i64)),
                ("action", Json::String("start".into())),
            ])
        }
        Err(err) => fail("DaemonError", err.to_string()),
    }
}

fn daemon_status(root: &Path, pidfile: &Path) -> Json {
    let pid = running_pid(root);
    ok(vec![
        ("running", Json::Bool(pid.is_some())),
        ("pid", pid.map(Json::Int).unwrap_or(Json::Null)),
        ("action", Json::String("status".into())),
        ("pid_file", Json::String(pidfile.display().to_string())),
        (
            "log",
            Json::String(crate::daemon_svc::log_path(root).display().to_string()),
        ),
    ])
}

fn daemon_stop(root: &Path, pidfile: &Path) -> Json {
    let mut mismatch: Option<String> = None;
    for path in [
        pidfile.to_path_buf(),
        crate::daemon_svc::legacy_pid_path(root),
    ] {
        if !path.is_file() {
            continue;
        }
        match crate::daemon_pid::read_pidfile(&path) {
            Some(rec) => match crate::daemon_pid::verify_record(&rec) {
                crate::daemon_pid::VerifyOutcome::Verified(pid) => {
                    let _ = crate::proc::signal_process(pid, 15);
                    let _ = fs::remove_file(&path);
                }
                crate::daemon_pid::VerifyOutcome::NotRunning => {
                    let _ = fs::remove_file(&path);
                }
                crate::daemon_pid::VerifyOutcome::Mismatch(reason) => {
                    mismatch = Some(reason);
                }
            },
            None => {
                let _ = fs::remove_file(&path);
            }
        }
    }
    if let Some(reason) = mismatch {
        return fail("DaemonError", reason);
    }
    ok(vec![
        ("running", Json::Bool(false)),
        ("action", Json::String("stop".into())),
    ])
}

fn daemon_logs(root: &Path, lines: usize, follow: bool) -> Json {
    if follow {
        let log = crate::daemon_svc::log_path(root);
        let mut seen = fs::read_to_string(&log).map(|text| text.len()).unwrap_or(0);
        while running_pid(root).is_some() {
            std::thread::sleep(std::time::Duration::from_millis(400));
            if let Ok(text) = fs::read_to_string(&log) {
                if text.len() > seen {
                    eprint!("{}", &text[seen..]);
                    seen = text.len();
                }
            }
        }
    }
    let text = crate::daemon_svc::read_log_tail(root, lines.max(1));
    ok(vec![
        ("action", Json::String("logs".into())),
        ("log", Json::String(text)),
        (
            "path",
            Json::String(crate::daemon_svc::log_path(root).display().to_string()),
        ),
    ])
}

fn running_pid(root: &Path) -> Option<i64> {
    for path in [
        crate::daemon_svc::pid_path(root),
        crate::daemon_svc::legacy_pid_path(root),
    ] {
        if let Some(pid) = crate::daemon_pid::verified_running_pid(&path) {
            return Some(pid);
        }
    }
    None
}

fn spawn_daemon(exe: &Path, root: &Path) -> std::io::Result<std::process::Child> {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["--target", &root.display().to_string(), "daemon", "run"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Windows CreateProcess copies every inheritable handle, including the
    // pipe `daemon start` is writing its JSON to. Clear that bit first so
    // `Command::output()` returns when start exits, not when the daemon does.
    #[cfg(windows)]
    {
        prevent_stdio_inheritance();
        crate::proc::configure_no_window(&mut cmd);
    }
    cmd.spawn()
}

#[cfg(windows)]
fn prevent_stdio_inheritance() {
    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
    const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;
    const HANDLE_FLAG_INHERIT: u32 = 0x1;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(id: u32) -> *mut core::ffi::c_void;
        fn SetHandleInformation(handle: *mut core::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    unsafe {
        for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let handle = GetStdHandle(id);
            if !handle.is_null() && handle != (-1isize as *mut core::ffi::c_void) {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

/// Run one command. `worktree` / `worktree_root` in `flags` (or a root that is a bare git
/// worktree of a mapped main checkout) answers for that tree from an overlay; see
/// `src/worktree.rs`. Without either, this is [`dispatch_main`] unchanged.
pub fn dispatch(
    name: &str,
    root: &Path,
    positional: &[String],
    flags: &BTreeMap<String, String>,
) -> Json {
    LOOKUP_ONLY.with(|c| c.set(false));
    REFRESHED.with(|c| *c.borrow_mut() = None);
    STALE_INFO.with(|c| *c.borrow_mut() = None);
    let allow_home = flag_on(flags, "allow-home-root") || flag_on(flags, "allow_home_root");
    // CLI container & 2-repo parent parity: route `proj_a/src/core.rs` in a container folder
    // or an absolute file path inside a child/other git repo just like MCP.
    // Never scan `$HOME` or a filesystem root for child projects unless explicitly allowed.
    let routed_root;
    let mut routed_pos;
    let unsafe_implicit = !allow_home && crate::root_guard::is_unsafe_implicit_root(root);
    let (eff_root, eff_pos): (&Path, &[String]) = if let Some(first) = positional.first() {
        if !unsafe_implicit {
            if let Some((child, rel)) = scope::child_project_for(root, first) {
                routed_root = child;
                routed_pos = positional.to_vec();
                routed_pos[0] = rel;
                (&routed_root, &routed_pos)
            } else if name != "init" {
                if let Some((proj, rel)) = scope::project_for_absolute(root, first) {
                    routed_root = proj;
                    routed_pos = positional.to_vec();
                    routed_pos[0] = rel;
                    (&routed_root, &routed_pos)
                } else {
                    (root, positional)
                }
            } else {
                (root, positional)
            }
        } else if name != "init" {
            if let Some((proj, rel)) = scope::project_for_absolute(root, first) {
                routed_root = proj;
                routed_pos = positional.to_vec();
                routed_pos[0] = rel;
                (&routed_root, &routed_pos)
            } else {
                (root, positional)
            }
        } else {
            (root, positional)
        }
    } else {
        (root, positional)
    };
    let guarded = match crate::root_guard::resolve_project_root(eff_root, allow_home) {
        Ok(res) => res,
        Err(err) => {
            return if name == "ready" {
                crate::ready::refused_json(&err)
            } else {
                crate::root_guard::root_error_json(&err)
            };
        }
    };
    let mut rebased_pos;
    let (eff_root, eff_pos): (&Path, &[String]) =
        if guarded.ascended_to_git_root && name != "init" && !eff_pos.is_empty() {
            rebased_pos = eff_pos.to_vec();
            rebased_pos[0] = crate::root_guard::rebase_file_for_root(
                &guarded.original,
                &guarded.root,
                &rebased_pos[0],
            );
            (&guarded.root, &rebased_pos)
        } else {
            (&guarded.root, eff_pos)
        };
    let mut reply = match crate::worktree::target(eff_root, name, flags) {
        crate::worktree::Target::Main => dispatch_main(name, eff_root, eff_pos, flags),
        crate::worktree::Target::Tree { main, tree } => {
            crate::worktree::run(name, &main, &tree, eff_pos, flags)
        }
        crate::worktree::Target::Fail(err) => err,
    };
    if LOOKUP_ONLY.with(|c| c.replace(false))
        && reply.get("success").and_then(|v| v.as_bool()) == Some(true)
    {
        reply.insert("map_note", Json::String(lookup_only_note()));
    }
    // On an error reply too: the first lookup after a refresh may be the one that fails
    // (a file the older commit did not have), and the reader still needs to know.
    if let Some(note) = REFRESHED.with(|c| c.borrow_mut().take()) {
        reply.insert("map_refreshed", Json::String(note));
    }
    if let Some((behind, analysed)) = STALE_INFO.with(|c| c.borrow_mut().take()) {
        reply.insert(
            "behind_commits",
            behind.map(Json::Int).unwrap_or(Json::Null),
        );
        reply.insert(
            "analysed_at",
            analysed.map(Json::String).unwrap_or(Json::Null),
        );
    }
    crate::fence::defang_json(reply)
}

pub(crate) fn dispatch_main(
    name: &str,
    root: &Path,
    positional: &[String],
    flags: &BTreeMap<String, String>,
) -> Json {
    let file_arg = positional
        .first()
        .map(|s| scope::rel_arg(root, s))
        .unwrap_or_default();
    let file = file_arg.as_str();
    let reason = if positional.len() > 1 {
        positional[1..].join(" ")
    } else {
        flags.get("reason").cloned().unwrap_or_default()
    };
    if crate::fresh::reads_map(name) {
        refresh_if_behind(root, name);
    }
    match name {
        "check-changes" | "check_changes" => check_changes(root),
        "record-change" | "record_change" => record_change_opts(
            root,
            file,
            &reason,
            record_map_enabled(flag_on(flags, "no-map") || flag_on(flags, "no_map")),
        ),
        "mark-green" | "mark_green" => mark_green(
            root,
            file,
            &reason,
            flags.get("force").map(|s| s == "true").unwrap_or(false),
        ),
        "record-deletion" | "record_deletion" => record_deletion(root, file, &reason),
        "session-bootstrap" | "bootstrap" | "session-start" | "session_bootstrap" => cap_files(
            session_bootstrap_with(root, flag_text(flags, "directory"), flag_on(flags, "full")),
            flags,
        ),
        "suggest-next" | "suggest" | "suggest-next-actions" | "suggest_next_actions" => {
            let mut value =
                suggest_next_with(root, flag_text(flags, "directory"), flag_on(flags, "full"));
            if let (Some(limit), Some(Json::Array(actions))) = (
                Cap::from_flags(flags, &["limit"]).max(),
                value.get("actions"),
            ) {
                if actions.len() > limit {
                    let total = actions.len();
                    let kept = actions[..limit].to_vec();
                    value.insert("actions", Json::Array(kept));
                    value.insert("actions_total", Json::Int(total as i64));
                }
            }
            value
        }
        "prepare-edit" | "prepare_edit" | "lookup" | "preflight" => prepare_edit(root, file),
        "dependencies" | "deps" | "get_dependencies" => {
            let low_only =
                flag_on(flags, "low-confidence-only") || flag_on(flags, "low_confidence_only");
            let unresolved_only =
                flag_on(flags, "unresolved-only") || flag_on(flags, "unresolved_only");
            let full = flag_on(flags, "full")
                || flags.get("detail").map(|s| s == "full").unwrap_or(false)
                || low_only
                || unresolved_only;
            let mut report = dependency_report(root, file, full);
            filter_dependency_report(&mut report, low_only, unresolved_only);
            report
        }
        "dependents" | "importers" | "get_dependents" => load_dependents(root, file),
        "list-paths" | "list_paths" => {
            let depth = if flag_on(flags, "recursive") {
                0
            } else {
                flags.get("depth").and_then(|s| s.parse().ok()).unwrap_or(1)
            };
            let max_files = Cap::from_flags(flags, &["max-files", "max_files"]).max();
            list_paths_at(
                root,
                flags.get("prefix").map(|s| s.as_str()).unwrap_or(file),
                depth,
                max_files,
            )
        }
        "update-maps" | "update_maps" => {
            if flag_on(flags, "warm") {
                return crate::warm::warm(root, flags);
            }
            let full = flag_on(flags, "full");
            let quiet = flag_on(flags, "quiet");
            let directory = flags.get("directory").cloned().filter(|s| s != "true");
            let max_files = Cap::from_flags(flags, &["max-files", "max_files"]).max();
            let stream = flag_on(flags, "stream");
            let mut added = Vec::new();
            if (flag_on(flags, "add-uncovered") || flag_on(flags, "add_uncovered"))
                && directory.is_none()
            {
                match scope::add_uncovered(root, &scope::detect(root)) {
                    Ok(dirs) => added = dirs,
                    Err(err) => return fail("ScopeError", err),
                }
            }
            let mut reply = update_maps_run(
                root,
                &MapRun {
                    full,
                    quiet,
                    directory,
                    max_files,
                    stream,
                },
            );
            if !added.is_empty() {
                reply.insert("added_to_scope", strings(&added));
            }
            reply
        }
        "health" => {
            let format = if flag_on(flags, "summary") {
                "summary"
            } else {
                flags.get("format").map(|s| s.as_str()).unwrap_or("json")
            };
            let mut value = health_view_with(
                root,
                flag_text(flags, "directory"),
                format,
                flag_on(flags, "full"),
            );
            let limit = Cap::from_flags(flags, &["limit"]).max();
            if let (Some(limit), Some(Json::Array(rows))) = (limit, value.get("entries")) {
                if rows.len() > limit {
                    let total = rows.len();
                    let kept = rows[..limit].to_vec();
                    value.insert("entries", Json::Array(kept));
                    value.insert("entries_total", Json::Int(total as i64));
                }
            }
            value
        }
        "cache-status" | "cache" => cache_status(root),
        "list-core-tools" | "list_core_tools" => ok(vec![
            (
                "core",
                Json::Array(
                    [
                        "session_bootstrap",
                        "check_changes",
                        "prepare_edit",
                        "suggest_next_actions",
                        "record_change",
                        "mark_green",
                        "update_maps",
                        "list_paths",
                    ]
                    .into_iter()
                    .map(|s| Json::String(s.into()))
                    .collect(),
                ),
            ),
            (
                "tools",
                Json::Array(
                    MCP_TOOLS
                        .iter()
                        .map(|s| Json::String((*s).into()))
                        .collect(),
                ),
            ),
        ]),
        "journal" => {
            let date = flags
                .get("date")
                .map(|s| s.as_str())
                .or(positional.first().map(|s| s.as_str()));
            let date_text = date
                .map(|s| s.to_string())
                .unwrap_or_else(|| crate::timeutil::local_stamp().chars().take(10).collect());
            let entries = match artifacts::read_journal_checked(root, date) {
                Ok(e) => e,
                Err(msg) => return fail("InvalidArguments", msg),
            };
            let mut entries: Vec<_> = entries
                .into_iter()
                .map(|e| {
                    Json::obj(vec![
                        ("stamp", Json::String(e.stamp)),
                        ("action", Json::String(e.action)),
                        ("file", Json::String(e.file)),
                        ("reason", Json::String(e.reason)),
                    ])
                })
                .collect();
            if let Some(limit) = Cap::from_flags(flags, &["limit"]).max() {
                entries.truncate(limit);
            }
            ok(vec![
                ("date", Json::String(date_text)),
                ("entries", Json::Array(entries)),
            ])
        }
        "why-file" | "why_file" | "why" => {
            let journal = match artifacts::read_journal_checked(root, None) {
                Ok(j) => j,
                Err(msg) => return fail("PathTraversalError", msg),
            };
            let journal_total = journal.len();
            let entries = journal
                .into_iter()
                .filter(|e| e.file == file)
                .collect::<Vec<_>>();
            let note = if !entries.is_empty() {
                None
            } else if journal_total == 0 {
                Some(format!(
                    "The journal is empty: nothing has been recorded yet, so this says nothing about {file}. After a merge, record why files changed with {}.",
                    hints::call("record_changes", "{\"since\":\"<base>..HEAD\",\"from_commits\":true}", "wikifier record-changes --since <base>..HEAD --from-commits")
                ))
            } else {
                Some(format!(
                    "No reason is recorded for {file} ({journal_total} entries exist for other files). Git history may still say why: git log -- {file}"
                ))
            };
            let mut reply = ok(vec![
                ("file", Json::String(file.into())),
                (
                    "entries",
                    Json::Array(
                        entries
                            .into_iter()
                            .map(|e| {
                                Json::obj(vec![
                                    ("stamp", Json::String(e.stamp)),
                                    ("reason", Json::String(e.reason)),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ]);
            if let Some(note) = note {
                reply.insert("note", Json::String(note));
            }
            reply
        }
        "search-journal" | "search_journal" => {
            let q = flags
                .get("query")
                .cloned()
                .or_else(|| positional.first().cloned())
                .unwrap_or_default();
            let file_filter = flags
                .get("file")
                .map(|s| s.as_str())
                .filter(|s| !s.is_empty() && *s != "true")
                .map(|s| scope::rel_arg(root, s));
            let all_journal = match artifacts::read_journal_checked(root, None) {
                Ok(j) => j,
                Err(msg) => return fail("PathTraversalError", msg),
            };
            let mut entries = all_journal
                .into_iter()
                .filter(|e| {
                    let text_ok = q.is_empty() || e.reason.contains(&q) || e.file.contains(&q);
                    let file_ok = file_filter.as_deref().map(|f| e.file == f).unwrap_or(true);
                    text_ok && file_ok
                })
                .collect::<Vec<_>>();
            if let Some(limit) = Cap::from_flags(flags, &["limit"]).max() {
                entries.truncate(limit);
            }
            ok(vec![(
                "entries",
                Json::Array(
                    entries
                        .into_iter()
                        .map(|e| {
                            Json::obj(vec![
                                ("file", Json::String(e.file)),
                                ("reason", Json::String(e.reason)),
                            ])
                        })
                        .collect(),
                ),
            )])
        }
        "validate" => validate(root),
        "rebuild-cache" | "rebuild_cache" => match cache::rebuild(root) {
            Ok(()) => ok(vec![("rebuilt", Json::Bool(true))]),
            Err(err) => fail("CacheError", err),
        },
        "issues" => suggest_next_with(root, flag_text(flags, "directory"), flag_on(flags, "full")),
        "cycles" | "get_cycles" => {
            let max_items = Cap::from_flags(flags, &["max-items", "max_items"]).max();
            cycles_view(root, !flag_on(flags, "no-analysis"), max_items)
        }
        "hot-files" | "hot_files" => {
            if let Some(raw_base) = flags.get("base") {
                if raw_base.trim().is_empty() {
                    return fail("InvalidArguments", "--base requires a branch or commit ref");
                }
            }
            let base = flags.get("base").map(String::as_str);
            let directory = flag_text(flags, "directory");
            let min_branches = flag_text(flags, "min-branches")
                .or_else(|| flag_text(flags, "min_branches"))
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(crate::hot_files::DEFAULT_MIN_BRANCHES);
            let limit = flag_text(flags, "limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(crate::hot_files::DEFAULT_LIMIT);
            crate::hot_files::report(root, base, min_branches, limit, directory)
        }
        "verify-wikis" | "verify_wikis" => {
            let prefix = flag_text(flags, "directory")
                .map(|s| s.to_string())
                .or_else(|| positional.first().filter(|s| !s.is_empty()).cloned());
            let limit = Cap::from_flags(flags, &["limit"]).max();
            verify_wikis_under(root, prefix.as_deref(), limit, flag_on(flags, "entropy"))
        }
        "autonomous-status" | "readiness" => {
            let scope = scope::detect(root);
            ok(vec![
                (
                    "readiness",
                    Json::String(
                        readiness_of(
                            &scope,
                            !cache::all_paths(root).is_empty(),
                            &artifacts::read_health(root),
                            health_file_present(root),
                        )
                        .into(),
                    ),
                ),
                ("scope", scope_json(&scope)),
            ])
        }
        "init" => init_project(
            root,
            flag_on(flags, "no-copy") || flag_on(flags, "no_copy"),
            flag_text(flags, "layout"),
            !(flag_on(flags, "no-gitignore") || flag_on(flags, "no_gitignore")),
        ),
        "get_project_status" => cap_files(
            session_bootstrap_with(root, flag_text(flags, "directory"), flag_on(flags, "full")),
            flags,
        ),
        "get_current_project_root" => ok(vec![
            ("project_root", Json::String(root.display().to_string())),
            (
                "layout",
                Json::String(crate::layout::of(root).name().into()),
            ),
        ]),
        "get_file_wiki" => {
            let clean = match checked_rel_file(root, file) {
                Ok(c) => c,
                Err(err) => return err,
            };
            let file = clean.as_str();
            if crate::ephemeral::is_unopted_empty(root) {
                if file.is_empty() {
                    return empty_file_error();
                }
                if !root.join(file).exists() {
                    return missing_file_error(root, file);
                }
            } else if let Some(err) = unknown_file(root, file, false) {
                return err;
            }
            let (path, wiki) = crate::wiki_files::read_wiki(root, file);
            ok(vec![
                ("file", Json::String(file.into())),
                ("wiki", Json::String(wiki)),
                (
                    "wiki_file",
                    Json::String(path.map(|p| p.display().to_string()).unwrap_or_default()),
                ),
            ])
        }
        "get_files_needing_attention" => suggest_next_with(root, None, flag_on(flags, "full")),
        "get_resolution_diagnostics" => resolution_diagnostics(root),
        "get_barrel_reports" => barrel_reports(root),
        "get_incremental_status" => incremental_status(root),
        "record-changes" | "record_changes" => {
            let lines = flags
                .get("reasons")
                .map(|s| {
                    s.split('\n')
                        .map(|x| x.to_string())
                        .filter(|x| !x.is_empty())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let only = flags
                .get("only")
                .map(|s| {
                    s.split('\n')
                        .map(|x| x.to_string())
                        .filter(|x| !x.is_empty())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            record_changes_from(
                root,
                &lines,
                flags.get("default").map(|s| s.as_str()),
                &only,
                flags.get("since").map(|s| s.as_str()),
                flag_on(flags, "green"),
                flag_on(flags, "dry-run"),
                flag_on(flags, "from-commits") || flag_on(flags, "from_commits"),
            )
        }
        "seed-health" => match seed_health_from_map(root, &[]) {
            Ok(()) => ok(vec![("seeded", Json::Bool(true))]),
            Err(err) => fail("HealthError", err),
        },
        "seed-source-hashes" | "seed_source_content_hashes" => {
            seed_source_hashes(root, flag_on(flags, "force"), flag_text(flags, "directory"))
        }
        "prune-pending" => prune_pending(root),
        "prune-health" => prune_health_opts(root, flag_on(flags, "deleted-missing")),
        "heal-stubs" | "heal_stubs" => heal_stubs(
            root,
            flags
                .get("min-wiki-length")
                .or_else(|| flags.get("min_wiki_length"))
                .and_then(|s| s.parse().ok())
                .unwrap_or(350),
            flag_on(flags, "dry-run"),
        ),
        "healable-stubs" | "list_healable_stubs" => {
            let min = flags
                .get("min-wiki-length")
                .or_else(|| flags.get("min_wiki_length"))
                .and_then(|s| s.parse().ok())
                .unwrap_or(350usize);
            let files: Vec<Json> = artifacts::read_health(root)
                .into_iter()
                .filter(|r| {
                    if r.reason != "Initial stub" {
                        return false;
                    }
                    let (found_wiki, wiki) = crate::wiki_files::read_wiki(root, &r.file);
                    if wiki.trim().len() < min {
                        return false;
                    }
                    let path = root.join(&r.file);
                    if !path.is_file() {
                        return false;
                    }
                    let wiki_path =
                        found_wiki.unwrap_or_else(|| root.join(format!("{}.wiki.md", r.file)));
                    let symbols = public_symbols(&path);
                    wiki_verdict(&symbols, &wiki, Some(r), &wiki_path)
                        .issues
                        .is_empty()
                })
                .map(|r| Json::String(r.file))
                .collect();
            ok(vec![("files", Json::Array(files))])
        }
        "healing-stats" | "stub-stats" => healing_stats(root),
        "stale-wikis" | "detect-stale" => stale_wikis_in(
            root,
            flag_text(flags, "directory").or(positional.first().map(|s| s.as_str())),
            Cap::from_flags(flags, &["limit"]).max(),
        ),
        "prune-barrels" | "prune-brc" | "gc-barrels" => {
            let days = positional
                .first()
                .and_then(|s| s.parse().ok())
                .or_else(|| {
                    flags
                        .get("max-age-days")
                        .or_else(|| flags.get("max_age_days"))
                        .and_then(|s| s.parse().ok())
                })
                .unwrap_or(90.0);
            let dry = flags.get("dry-run").map(|s| s == "true").unwrap_or(false);
            prune_barrels(root, days, dry)
        }
        "metrics-snapshot" | "metrics" => metrics_snapshot(root),
        "monitor" => {
            let interval = flags
                .get("interval")
                .and_then(|s| s.parse().ok())
                .unwrap_or_else(|| crate::project_config::health_interval_s(root));
            monitor_loop(root, interval)
        }
        "serve" => {
            let port = positional
                .first()
                .and_then(|s| s.parse().ok())
                .or_else(|| flags.get("port").and_then(|s| s.parse().ok()))
                .unwrap_or(8787);
            serve_loop(root, port)
        }
        "daemon" => {
            let follow =
                flag_on(flags, "follow") || positional.iter().any(|s| s == "-f" || s == "--follow");
            let lines = flags
                .get("lines")
                .and_then(|s| s.parse().ok())
                .unwrap_or(100);
            daemon_command(
                root,
                positional.first().map(|s| s.as_str()).unwrap_or("status"),
                flag_on(flags, "force"),
                lines,
                follow,
            )
        }
        "ready" => crate::ready::ready_with_options(
            root,
            flag_on(flags, "allow-home-root") || flag_on(flags, "allow_home_root"),
        ),
        "warm" => crate::warm::warm(root, flags),
        "help" => ok(vec![(
            "commands",
            Json::Array(
                CLI_COMMANDS
                    .iter()
                    .map(|s| Json::String((*s).into()))
                    .collect(),
            ),
        )]),
        other => fail("UnknownCommand", format!("unknown command {other}")),
    }
}

pub const CLI_COMMANDS: &[&str] = &[
    "check-changes",
    "record-change",
    "mark-green",
    "record-changes",
    "record-deletion",
    "session-bootstrap",
    "suggest-next",
    "prepare-edit",
    "dependencies",
    "dependents",
    "why-file",
    "search-journal",
    "list-paths",
    "cycles",
    "hot-files",
    "journal",
    "issues",
    "update-maps",
    "health",
    "validate",
    "rebuild-cache",
    "seed-health",
    "seed-source-hashes",
    "prune-pending",
    "prune-health",
    "heal-stubs",
    "healable-stubs",
    "healing-stats",
    "stale-wikis",
    "verify-wikis",
    "prune-barrels",
    "cache-status",
    "autonomous-status",
    "metrics-snapshot",
    "list-core-tools",
    "ready",
    "warm",
    "init",
    "monitor",
    "serve",
    "daemon",
    "help",
    "mcp",
];

fn flag_on(flags: &BTreeMap<String, String>, key: &str) -> bool {
    flags
        .get(key)
        .map(|s| s == "true" || s == "1")
        .unwrap_or(false)
}

fn flag_text<'a>(flags: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    flags
        .get(key)
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty() && *s != "true")
}

fn filter_dependency_report(value: &mut Json, low_only: bool, unresolved_only: bool) {
    if !low_only && !unresolved_only {
        return;
    }
    if unresolved_only && !low_only {
        value.insert("internal", Json::Array(vec![]));
        value.insert("external", Json::Array(vec![]));
        return;
    }
    if let Some(Json::Array(items)) = value.get("internal").cloned() {
        let kept: Vec<Json> = items
            .into_iter()
            .filter(|edge| {
                let score = match edge.get("confidence") {
                    Some(Json::Float(n)) => *n,
                    Some(Json::Int(n)) => *n as f64,
                    _ => 1.0,
                };
                let dynamic = edge
                    .get("dynamic")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                !dynamic && score < 0.65
            })
            .collect();
        value.insert("internal", Json::Array(kept));
    }
    if unresolved_only {
        value.insert("external", Json::Array(vec![]));
    }
}

fn path_list_has_entries(root: &Path, name: &str) -> bool {
    !scope::read_path_list(root, name).is_empty()
}

fn init_project(root: &Path, no_copy: bool, layout: Option<&str>, gitignore: bool) -> Json {
    use crate::layout::Layout;
    if let Err(err) = crate::confinement::ensure_confined_path(root, &root.join(".wikifier")) {
        return fail("InitError", err);
    }
    if let Err(err) =
        crate::confinement::ensure_confined_path(root, &root.join(crate::layout::ROOT_STAGING))
    {
        return fail("InitError", err);
    }
    let requested = match layout {
        None => None,
        Some(name) => match Layout::parse(name) {
            Some(layout) => Some(layout),
            None => {
                return fail(
                    "InitError",
                    format!("unknown layout {name:?}; use contained or root"),
                )
            }
        },
    };
    let layout = match crate::layout::init_choice(root, requested) {
        Ok(layout) => layout,
        Err(err) => return fail("InitError", err),
    };
    // The layout file comes first: the lock below lives in the layout's staging directory.
    let wrote_layout = match crate::layout::write_layout(root, layout) {
        Ok(wrote) => wrote,
        Err(err) => {
            return fail(
                "InitError",
                format!("could not write .wikifier/layout: {err}"),
            )
        }
    };
    let _lock = match lock_or_fail(root) {
        Ok(lock) => lock,
        Err(err) => return err,
    };
    let mut created: Vec<String> = Vec::new();
    if wrote_layout {
        created.push(crate::layout::LAYOUT_FILE.to_string());
    }
    let write_new = |rel: &str, text: &str, created: &mut Vec<String>| -> bool {
        let path = crate::layout::path(root, rel);
        if crate::confinement::ensure_confined_path(root, &path).is_err() {
            return false;
        }
        if path.exists() {
            return true;
        }
        if crate::confinement::confined_write(root, &path, text.as_bytes()).is_err() {
            return false;
        }
        created.push(crate::layout::display(root, rel));
        true
    };
    let roots = scope::default_map_roots(root)
        .into_iter()
        .map(|dir| format!("{dir}\n"))
        .collect::<String>();
    let map_body = format!(
        "# map_paths.txt — import-map package roots for update-maps\n# One directory per line. No bare \".\".\n{roots}"
    );
    let monitored_body = format!(
        "# monitored_paths.txt — wiki and health watch list\n# Mapped sources are watched even when they are not listed here.\n{roots}"
    );
    let exclude_body = "\
node_modules
.git
build
dist
__pycache__
*.pyc
target
";
    let health_body = "\
# Documentation Health Matrix

| File | Status | Last Updated | Reason / Intent |
|------|--------|--------------|-----------------|
";
    let pending_body = format!("# Pending Updates\n\n{}\n", crate::pending_line::EMPTY_NOTE);
    let library_body = "# Library & Imports Map\n\nRun `wikifier update-maps` to populate.\n";
    if !path_list_has_entries(root, "map_paths.txt")
        && !write_new("map_paths.txt", &map_body, &mut created)
    {
        return fail("InitError", "could not write map_paths.txt");
    }
    if !path_list_has_entries(root, "monitored_paths.txt")
        && !write_new("monitored_paths.txt", &monitored_body, &mut created)
    {
        return fail("InitError", "could not write monitored_paths.txt");
    }
    if !write_new("exclude_patterns.txt", exclude_body, &mut created) {
        return fail("InitError", "could not write exclude_patterns.txt");
    }
    if !write_new("file_health.md", health_body, &mut created) {
        return fail("InitError", "could not write file_health.md");
    }
    if !write_new("pending_updates.md", &pending_body, &mut created) {
        return fail("InitError", "could not write pending_updates.md");
    }
    if !write_new("library.md", library_body, &mut created) {
        return fail("InitError", "could not write library.md");
    }
    let config = format!(
        "\
project_root={}
# Cheap health and modularity pass, in seconds. A few seconds is allowed (minimum 1).
# WIKIFIER_POLL_INTERVAL overrides this. This is not the update-maps interval.
health_interval_s={}
# Full update-maps repeat, in seconds. 0 skips the periodic map. The start map still runs.
# WIKIFIER_DAEMON_MAPS_INTERVAL overrides this. WIKIFIER_DAEMON_MAPS=0 skips the map entirely.
maps_interval_s={}
# Alert when a mapped file has more physical lines than this. 0 disables.
# WIKIFIER_MODULARITY_MAX_LINES overrides this. Alerts do not split the file.
modularity_max_lines={}
# Alert when more mapped files import a file than this. 0 disables.
# WIKIFIER_MODULARITY_MAX_FAN_IN overrides this.
modularity_max_fan_in={}
",
        root.display(),
        crate::project_config::DEFAULT_HEALTH_INTERVAL_S,
        crate::project_config::DEFAULT_MAPS_INTERVAL_S,
        crate::project_config::DEFAULT_MAX_LINES,
        crate::project_config::DEFAULT_MAX_FAN_IN,
    );
    if !write_new(".wikifier/config", &config, &mut created) {
        return fail("InitError", "could not write .wikifier/config");
    }
    for dir in ["journal", "Logged_issues"] {
        let path = crate::layout::path(root, dir);
        if crate::confinement::ensure_confined_path(root, &path).is_err() {
            return fail("InitError", format!("could not create {dir}"));
        }
        if !path.is_dir() {
            if crate::confinement::confined_create_dir_all(root, &path).is_err() {
                return fail("InitError", format!("could not create {dir}"));
            }
            created.push(crate::layout::display(root, dir));
        }
    }
    let staging = crate::layout::staging(root);
    if crate::confinement::confined_create_dir_all(root, &staging).is_err() {
        return fail("InitError", "could not create the staging directory");
    }
    let index = crate::layout::path(root, "index.html");
    if crate::confinement::ensure_confined_path(root, &index).is_err() {
        return fail("InitError", "index.html path escapes project root");
    }
    let mut copied = false;
    if !no_copy && !index.is_file() {
        if crate::confinement::confined_write(root, &index, INDEX_HTML.as_bytes()).is_err() {
            return fail("InitError", "could not write index.html");
        }
        copied = true;
        created.push(crate::layout::display(root, "index.html"));
    }
    let marker = root.join(".wikifier");
    if crate::confinement::confined_write(
        root,
        &marker.join("marker"),
        format!("wikifier {VERSION}\n").as_bytes(),
    )
    .is_err()
    {
        return fail("InitError", "could not write .wikifier/marker");
    }
    let gitignore_note = if gitignore {
        crate::layout::ensure_gitignore(root, INDEX_HTML)
    } else {
        Json::String("skipped".into())
    };
    let created_json = Json::Array(created.iter().cloned().map(Json::String).collect());
    let seeded_text = if created.is_empty() {
        "kept".to_string()
    } else {
        created.join(",")
    };
    ok(vec![
        ("seeded", Json::String(seeded_text)),
        ("created", created_json),
        ("index_html", Json::Bool(index.is_file())),
        ("index_copied", Json::Bool(copied)),
        ("no_copy", Json::Bool(no_copy)),
        ("marker", Json::String(".wikifier".into())),
        ("layout", Json::String(layout.name().into())),
        (
            "state_dir",
            Json::String(
                if layout == Layout::Contained {
                    ".wikifier"
                } else {
                    "."
                }
                .into(),
            ),
        ),
        ("gitignore", gitignore_note),
    ])
}

pub fn ensure_root(root: Option<&Path>) -> Result<PathBuf, Json> {
    root_or_err(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dashboard_finds_a_contained_projects_files_by_their_root_names() {
        let root = std::env::temp_dir().join(format!("wk_serve_contained_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let init = init_project(&root, false, None, false);
        assert_eq!(
            init.get("layout"),
            Some(&Json::String("contained".into())),
            "{init}"
        );
        fs::write(root.join(".wikifier/staging/.last_check"), "now\n").unwrap();
        let (status, kind, body) = serve_project_file(&root, "/library.md");
        assert!(status.starts_with("200"), "{status} {body}");
        assert_eq!(kind, "text/markdown; charset=utf-8");
        assert!(body.contains("Library"), "{body}");
        let (status, _, body) = serve_project_file(&root, "/.wikifier_staging/.last_check");
        assert!(status.starts_with("200"), "{status} {body}");
        assert!(dashboard_html(&root).contains("<html"), "dashboard");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tool_state_path_skips_agy_and_agent_dirs() {
        assert!(tool_state_path(".agents/workflows/plan.md"));
        assert!(tool_state_path(".gemini/settings.json"));
        assert!(tool_state_path(".claude/settings.local.json"));
        assert!(tool_state_path(".agents/"));
        assert!(!tool_state_path("src/api.rs"));
        assert!(!tool_state_path("GEMINI.md"));
    }
}
