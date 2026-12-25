//! Fast incremental `--warm`, background map pre-warming, active indexing job tracking,
//! and bounded `wait_ms` non-error `"indexing"` progress responses.
//!
//! Why this exists: cold-start indexing or stale map refreshes on large repositories must
//! never fail an agent's read call with an MCP error (`isError: true`). Instead:
//! - `wikifier warm` / `wikifier --warm` performs a fast incremental `mtime` + `git diff` +
//!   `git status` cache refresh (or spawns a detached background worker under `--background`
//!   so `SessionStart` hooks never block).
//! - Read MCP tools accept `wait_ms` (default 5000 ms) so incremental refreshes finish in
//!   one turn. When a cold-start or background build genuinely exceeds `wait_ms`, they
//!   return `velum::health::indexing_progress_json` (`status: "indexing"`, `health: "INDEXING"`)
//!   with `isError: false`.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::jsonutil::{self, Json};
use crate::velum::health::{indexing_progress_json, HealthState};
use crate::velum::root::strip_verbatim_prefix;

/// Default bounded wait for read MCP calls during cold-start or refresh builds (5 seconds).
pub const DEFAULT_WAIT_MS: u64 = 5000;

/// Maximum configurable `wait_ms` (10 minutes, matching `MAX_TIMEOUT_S`).
pub const MAX_WAIT_MS: u64 = 600_000;

/// Marker file inside the project's staging dir recording an active cross-process warm/build.
pub const INDEXING_MARKER: &str = ".indexing.json";

static JOB_SEQ: AtomicU64 = AtomicU64::new(1);
static ACTIVE_JOBS: Mutex<Option<HashMap<PathBuf, IndexingJob>>> = Mutex::new(None);

/// Active warm or index build metadata visible to `ready --json` and concurrent readers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexingJob {
    pub job_id: String,
    pub pid: i32,
    pub progress: String,
}

/// RAII guard that registers an active build in process memory (and optionally in
/// `.indexing.json` on disk) and cleans up automatically when the build finishes.
pub struct IndexingGuard {
    key: PathBuf,
    job_id: String,
    marker: Option<PathBuf>,
}

impl IndexingGuard {
    /// Registers an active indexing job for `root`. Pass `write_marker: false` on
    /// un-opted-in read-only queries so zero files are created in the repository.
    pub fn enter(root: &Path, job_id: String, progress: &str, write_marker: bool) -> Self {
        let key = normalize_key(root);
        let job = IndexingJob {
            job_id: job_id.clone(),
            pid: std::process::id() as i32,
            progress: progress.to_string(),
        };
        if let Ok(mut guard) = ACTIVE_JOBS.lock() {
            guard
                .get_or_insert_with(HashMap::new)
                .insert(key.clone(), job.clone());
        }
        let marker = write_marker.then(|| {
            if !crate::worktree::is_overlay(root) {
                let _ = crate::layout::ensure_gitignore(root, crate::api::INDEX_HTML);
            }
            let path = marker_path(root);
            let _ = write_marker_file(root, &path, &job);
            path
        });
        Self {
            key,
            job_id,
            marker,
        }
    }
}

impl Drop for IndexingGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = ACTIVE_JOBS.lock() {
            if let Some(map) = guard.as_mut() {
                if map.get(&self.key).is_some_and(|j| j.job_id == self.job_id) {
                    map.remove(&self.key);
                }
            }
        }
        if let Some(path) = &self.marker {
            remove_marker_if_matching(path, &self.job_id);
        }
    }
}

/// Generates a unique, monotonic job identifier for a warm or indexing run.
pub fn next_job_id(prefix: &str) -> String {
    let seq = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{seq}", std::process::id())
}

/// Parses a `wait_ms` JSON value (0..=`MAX_WAIT_MS`). Returns `None` if absent or invalid.
pub fn parse_wait_ms_json(value: Option<&Json>) -> Option<u64> {
    let raw = match value? {
        Json::Int(n) if *n >= 0 => Some(*n as u64),
        Json::Float(n) if *n >= 0.0 && n.is_finite() => Some(*n as u64),
        Json::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }?;
    Some(raw.min(MAX_WAIT_MS))
}

/// Parses a CLI `--wait-ms` string value (0..=`MAX_WAIT_MS`).
pub fn parse_wait_ms_str(raw: Option<&str>) -> Option<u64> {
    raw.and_then(|s| s.trim().parse::<u64>().ok())
        .map(|n| n.min(MAX_WAIT_MS))
}

/// Returns the active indexing job for `root`, checking both the in-process registry and
/// the cross-process `.indexing.json` staging marker (ignoring stale dead PIDs).
pub fn active_indexing_job(root: &Path) -> Option<IndexingJob> {
    let key = normalize_key(root);
    if let Ok(guard) = ACTIVE_JOBS.lock() {
        if let Some(job) = guard.as_ref().and_then(|m| m.get(&key)) {
            return Some(job.clone());
        }
    }
    let job = read_marker_file(&marker_path(root))?;
    (job.pid > 0 && crate::proc::pid_alive(job.pid)).then_some(job)
}

/// Waits up to `wait_ms` milliseconds for an already-running indexing job on `root` to
/// finish. Returns `None` once idle, or `Some(job)` if still running after `wait_ms`.
pub fn wait_for_active_job(root: &Path, wait_ms: u64) -> Option<IndexingJob> {
    let initial = active_indexing_job(root)?;
    if wait_ms == 0 {
        return Some(initial);
    }
    let clamped = wait_ms.min(MAX_WAIT_MS);
    let Some(deadline) = Instant::now().checked_add(Duration::from_millis(clamped)) else {
        return Some(initial);
    };
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(remaining.min(Duration::from_millis(25)));
        active_indexing_job(root)?;
    }
    active_indexing_job(root)
}

/// Returns `true` when reading `tool_name` against `root` will need a cold-start build or
/// an incremental refresh before answering.
pub fn needs_build_or_refresh(root: &Path, tool_name: &str) -> bool {
    if crate::cache::all_paths(root).is_empty() {
        let built_empty = crate::maps_out::read_status(root)
            .get("map_complete")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        return !built_empty;
    }
    if matches!(
        crate::fresh::check(root, None),
        crate::fresh::Verdict::Behind
    ) {
        return true;
    }
    !matches!(tool_name, "check-changes" | "check_changes")
        && crate::fresh::disk_changes(root).is_some_and(|found| found.total() > 0)
}

/// Builds the canonical non-error indexing progress JSON using
/// `velum::health::indexing_progress_json`.
pub fn indexing_progress_as_json(job_id: &str, progress: &str) -> Json {
    crate::mcp_compact::velum_to_json(indexing_progress_json("wikifier", job_id, progress))
}

/// Executes `wikifier warm` / `wikifier --warm` with fast incremental detection or
/// non-blocking background pre-warming.
pub fn warm(root: &Path, flags: &BTreeMap<String, String>) -> Json {
    let full = flag_on(flags, "full");
    let worker = flag_on(flags, "worker");
    let background = flag_on(flags, "background") || flag_on(flags, "async");
    let allow_home = flag_on(flags, "allow-home-root") || flag_on(flags, "allow_home_root");
    let wait_ms = parse_wait_ms_str(
        flags
            .get("wait-ms")
            .or_else(|| flags.get("wait_ms"))
            .map(String::as_str),
    );
    let explicit_job_id = flags
        .get("job-id")
        .or_else(|| flags.get("job_id"))
        .filter(|s| !s.is_empty() && *s != "true")
        .cloned();

    let staging = crate::worktree::staging(root);
    if let Err(err) = crate::confinement::ensure_confined_path(root, &staging) {
        return warm_err("ConfinementError", err);
    }
    let scope = crate::scope::detect_lean(root);
    if scope.container {
        return warm_err("NotOneProject", crate::scope::container_note(root, &scope));
    }
    if !scope.missing_dirs.is_empty() {
        return warm_err(
            "ScopeError",
            format!("missing map directory: {}", scope.missing_dirs.join(", ")),
        );
    }
    if let Err(err) = crate::cache::check_store_integrity(root) {
        return warm_err("CorruptStoreError", err);
    }
    if worker {
        return warm_sync(
            root,
            full,
            explicit_job_id.unwrap_or_else(|| next_job_id("warm")),
        );
    }
    // Fast path: map exists and neither git HEAD nor disk stamps moved.
    if !full && is_map_up_to_date(root) {
        return warm_ready_json(crate::cache::all_paths(root).len(), 0, true, true, 0);
    }
    if background {
        return start_background_or_attach(root, allow_home, full);
    }
    if let Some(budget_ms) = wait_ms {
        let started = Instant::now();
        let bg = start_background_or_attach(root, allow_home, full);
        if bg.get("success").and_then(|v| v.as_bool()) != Some(true) {
            return bg;
        }
        if let Some(job) = wait_for_active_job(root, budget_ms) {
            let mut progress = indexing_progress_as_json(&job.job_id, &job.progress);
            progress.insert("success", Json::Bool(true));
            progress.insert("background", Json::Bool(true));
            progress.insert("wait_ms", Json::Int(budget_ms as i64));
            return progress;
        }
        return warm_ready_json(
            crate::cache::all_paths(root).len(),
            0,
            !full,
            false,
            started.elapsed().as_millis() as i64,
        );
    }
    warm_sync(
        root,
        full,
        explicit_job_id.unwrap_or_else(|| next_job_id("warm")),
    )
}

fn warm_ready_json(
    mapped: usize,
    parsed: i64,
    incremental: bool,
    up_to_date: bool,
    elapsed_ms: i64,
) -> Json {
    let health = if mapped == 0 {
        HealthState::ReadyEmpty
    } else {
        HealthState::Ready
    };
    Json::obj(vec![
        ("success", Json::Bool(true)),
        ("status", Json::String(health.as_state_str().into())),
        ("health", Json::String(health.as_str().into())),
        ("warmed", Json::Bool(true)),
        ("incremental", Json::Bool(incremental)),
        ("up_to_date", Json::Bool(up_to_date)),
        ("files_mapped", Json::Int(mapped as i64)),
        ("files_parsed", Json::Int(parsed)),
        ("elapsed_ms", Json::Int(elapsed_ms)),
    ])
}

fn warm_err(error_type: &str, error: String) -> Json {
    Json::obj(vec![
        ("success", Json::Bool(false)),
        ("health", Json::String(HealthState::Error.as_str().into())),
        ("error", Json::String(error)),
        ("error_type", Json::String(error_type.into())),
    ])
}

fn is_map_up_to_date(root: &Path) -> bool {
    let paths = crate::cache::all_paths(root);
    if paths.is_empty() {
        let built_empty = crate::maps_out::read_status(root)
            .get("map_complete")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !built_empty {
            return false;
        }
        let scope = crate::scope::detect_lean(root);
        return crate::scope::collect(root, &scope)
            .map(|files| files.is_empty())
            .unwrap_or(false);
    }
    match crate::fresh::check(root, None) {
        crate::fresh::Verdict::Behind => return false,
        crate::fresh::Verdict::Unchanged(head) => crate::fresh::record_head(root, &head),
        crate::fresh::Verdict::Current => {}
    }
    if crate::fresh::disk_changes(root).is_some_and(|found| found.total() > 0) {
        return false;
    }
    !git_has_unmapped_source_changes(root, &paths)
}

fn git_has_unmapped_source_changes(root: &Path, mapped_paths: &[String]) -> bool {
    if crate::git_index::git_dir(root).is_none() {
        return false;
    }
    let Ok(out) = crate::proc::git_command(root)
        .args(["status", "--porcelain", "-z", "--untracked-files=normal"])
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let scope = crate::scope::detect_lean(root);
    String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|entry| entry.len() >= 4)
        .map(|entry| entry[3..].trim())
        .any(|rel| {
            crate::scope::is_source(Path::new(rel))
                && crate::scope::in_scope(&scope, rel)
                && !mapped_paths.iter().any(|p| p == rel)
                && root.join(rel).is_file()
        })
}

fn warm_sync(root: &Path, full: bool, job_id: String) -> Json {
    let started = Instant::now();
    let _guard = IndexingGuard::enter(root, job_id, "warming import map", true);
    let built = crate::api::warm_refresh_sync(root, full);
    let elapsed_ms = started.elapsed().as_millis() as i64;
    if built.get("success").and_then(|v| v.as_bool()) != Some(true) {
        let mut err = built;
        err.insert("health", Json::String(HealthState::Error.as_str().into()));
        err.insert("elapsed_ms", Json::Int(elapsed_ms));
        return err;
    }
    let parsed = match built.get("files_parsed") {
        Some(Json::Int(n)) => *n,
        _ => 0,
    };
    warm_ready_json(
        crate::cache::all_paths(root).len(),
        parsed,
        !full,
        false,
        elapsed_ms,
    )
}

fn start_background_or_attach(root: &Path, allow_home: bool, full: bool) -> Json {
    if let Some(existing) = active_indexing_job(root) {
        let mut resp = indexing_progress_as_json(&existing.job_id, &existing.progress);
        resp.insert("success", Json::Bool(true));
        resp.insert("background", Json::Bool(true));
        resp.insert("already_running", Json::Bool(true));
        return resp;
    }
    let job_id = next_job_id("warm");
    match spawn_background_warm(root, allow_home, full, &job_id) {
        Ok(pid) => {
            let mut resp = indexing_progress_as_json(&job_id, "warming map in background");
            resp.insert("success", Json::Bool(true));
            resp.insert("background", Json::Bool(true));
            resp.insert("pid", Json::Int(pid as i64));
            resp
        }
        Err(err) => warm_err("WarmError", err),
    }
}

fn spawn_background_warm(
    root: &Path,
    allow_home: bool,
    full: bool,
    job_id: &str,
) -> Result<u32, String> {
    let staging = crate::worktree::staging(root);
    crate::confinement::ensure_confined_path(root, &staging)?;
    // Register `.wikifier_staging/` in `.git/info/exclude` BEFORE spawning the worker or
    // writing `.wikifier_staging/.indexing.json` so `git status` stays clean immediately.
    let _ = crate::layout::ensure_gitignore(root, crate::api::INDEX_HTML);
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut cmd = Command::new(&exe);
    cmd.arg("--target").arg(root);
    if allow_home {
        cmd.arg("--allow-home-root");
    }
    cmd.args(["warm", "--worker", "--job-id", job_id]);
    if full {
        cmd.arg("--full");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        prevent_stdio_inheritance();
        crate::proc::configure_no_window(&mut cmd);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn background warm: {e}"))?;
    let pid = child.id();
    let path = marker_path(root);
    write_marker_file(
        root,
        &path,
        &IndexingJob {
            job_id: job_id.to_string(),
            pid: pid as i32,
            progress: "warming map in background".to_string(),
        },
    )?;
    // Avoid leaving a stale marker if the worker already completed before we wrote it.
    if let Ok(Some(_)) = child.try_wait() {
        remove_marker_if_matching(&path, job_id);
    }
    Ok(pid)
}

#[cfg(windows)]
fn prevent_stdio_inheritance() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(id: u32) -> *mut core::ffi::c_void;
        fn SetHandleInformation(handle: *mut core::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    unsafe {
        for id in [0xFFFF_FFF6u32, 0xFFFF_FFF5u32, 0xFFFF_FFF4u32] {
            let handle = GetStdHandle(id);
            if !handle.is_null() && handle != (-1isize as *mut core::ffi::c_void) {
                SetHandleInformation(handle, 0x1, 0);
            }
        }
    }
}

fn normalize_key(root: &Path) -> PathBuf {
    fs::canonicalize(root)
        .map(|p| strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| strip_verbatim_prefix(root))
}

fn marker_path(root: &Path) -> PathBuf {
    crate::worktree::staging(root).join(INDEXING_MARKER)
}

fn remove_marker_if_matching(path: &Path, job_id: &str) {
    let matches = read_marker_file(path)
        .map(|j| j.job_id == job_id)
        .unwrap_or(true);
    if matches {
        let _ = fs::remove_file(path);
    }
}

fn write_marker_file(root: &Path, path: &Path, job: &IndexingJob) -> Result<(), String> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let body = Json::obj(vec![
        ("job_id", Json::String(job.job_id.clone())),
        ("pid", Json::Int(job.pid as i64)),
        ("progress", Json::String(job.progress.clone())),
        (
            "started_at",
            Json::String(crate::timeutil::format_utc_iso(secs)),
        ),
    ]);
    crate::confinement::confined_write(root, path, format!("{body}\n").as_bytes())
}

fn read_marker_file(path: &Path) -> Option<IndexingJob> {
    let val = jsonutil::parse(&fs::read_to_string(path).ok()?).ok()?;
    let job_id = val.get("job_id")?.as_str()?.to_string();
    let pid = match val.get("pid")? {
        Json::Int(n) => *n as i32,
        _ => return None,
    };
    let progress = val
        .get("progress")
        .and_then(|v| v.as_str())
        .unwrap_or("indexing")
        .to_string();
    Some(IndexingJob {
        job_id,
        pid,
        progress,
    })
}

fn flag_on(flags: &BTreeMap<String, String>, key: &str) -> bool {
    flags
        .get(key)
        .map(|s| s == "true" || s == "1")
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexing_progress_uses_velum_health_schema() {
        let v = indexing_progress_as_json("warm-1-1", "parsing 42 files");
        assert_eq!(v.get("status").and_then(|x| x.as_str()), Some("indexing"));
        assert_eq!(v.get("health").and_then(|x| x.as_str()), Some("INDEXING"));
        assert_eq!(v.get("tool").and_then(|x| x.as_str()), Some("wikifier"));
        assert_eq!(v.get("job_id").and_then(|x| x.as_str()), Some("warm-1-1"));
        assert_eq!(
            v.get("progress").and_then(|x| x.as_str()),
            Some("parsing 42 files")
        );
    }

    #[test]
    fn parse_wait_ms_accepts_zero_and_clamps_upper_bound() {
        assert_eq!(parse_wait_ms_json(Some(&Json::Int(0))), Some(0));
        assert_eq!(parse_wait_ms_json(Some(&Json::Int(2500))), Some(2500));
        assert_eq!(
            parse_wait_ms_json(Some(&Json::Int(999_999))),
            Some(MAX_WAIT_MS)
        );
        assert_eq!(parse_wait_ms_json(Some(&Json::Int(-5))), None);
        assert_eq!(parse_wait_ms_str(Some("1500")), Some(1500));
    }

    #[test]
    fn wait_for_active_job_returns_none_when_job_clears_before_deadline() {
        let root =
            std::env::temp_dir().join(format!("wikifier-warm-wait-clear-{}", std::process::id()));
        let _ = fs::create_dir_all(&root);
        let root_bg = root.clone();
        let handle = std::thread::spawn(move || {
            let _guard = IndexingGuard::enter(&root_bg, "job-clear-1".into(), "test", false);
            std::thread::sleep(Duration::from_millis(30));
        });
        while active_indexing_job(&root).is_none() {
            std::thread::sleep(Duration::from_millis(2));
        }
        let still_running = wait_for_active_job(&root, 500);
        handle.join().unwrap();
        let _ = fs::remove_dir_all(&root);
        assert!(still_running.is_none(), "job finished before deadline");
    }
}
