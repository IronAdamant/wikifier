//! End-to-end integration tests for the AGY field-review P0 deliverables in Wikifier:
//! 1. Dynamic git-root discovery & `$HOME` / filesystem-root refusal (`allow_home_root` override).
//! 2. Fast incremental `warm` / `--warm` (sync & background) + bounded `wait_ms` returning
//!    non-error `velum::health::indexing_progress_json` (`isError: false`).
//! 3. Compact-by-default MCP responses (`<= 4 KiB` via `velum::compact`) + `verbose: true`.
//! 4. Unambiguous 5-state `health` (`UNINDEXED | INDEXING | READY_EMPTY | READY | ERROR`)
//!    in `wikifier ready --json`, never emitting `PASS`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wikifier::api;
use wikifier::jsonutil::{self, Json};
use wikifier::velum::health::HealthState;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wikifier"))
}

fn scratch(name: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("wk-p0-{name}-{}-{n}-{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["--no-optional-locks", "-C"])
        .arg(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn git_repo(name: &str) -> PathBuf {
    let root = scratch(name);
    git(&root, &["init", "-q"]);
    write(
        &root,
        "src/main.rs",
        "mod core;\nfn main() { core::run(); }\n",
    );
    write(&root, "src/core.rs", "pub fn run() {}\n");
    write(&root, "map_paths.txt", "src/\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "init"]);
    root
}

fn cli_run(args: &[&str]) -> (bool, Json) {
    let out = Command::new(bin()).args(args).output().unwrap();
    let body = jsonutil::parse(String::from_utf8_lossy(&out.stdout).trim()).unwrap_or_else(|e| {
        panic!(
            "bad cli json ({e}): {} / {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.success(), body)
}

fn mcp_raw(cwd: &Path, name: &str, args: Json) -> Json {
    let mut child = Command::new(bin())
        .arg("mcp")
        .current_dir(cwd)
        .env_remove("WIKIFIER_PROJECT_ROOT")
        .env_remove("WIKIFIER_TOOLS")
        .env_remove("WIKIFIER_DISABLE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        let req = Json::obj(vec![
            ("jsonrpc", Json::String("2.0".into())),
            ("id", Json::Int(1)),
            ("method", Json::String("tools/call".into())),
            (
                "params",
                Json::obj(vec![
                    ("name", Json::String(name.into())),
                    ("arguments", args),
                ]),
            ),
        ]);
        writeln!(stdin, "{req}").unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .find(|l| l.contains("\"id\""))
        .unwrap_or_else(|| {
            panic!(
                "no mcp reply; stderr={}",
                String::from_utf8_lossy(&out.stderr)
            )
        })
        .to_string();
    jsonutil::parse(&line).unwrap()
}

fn result_body(reply: &Json) -> (bool, Json) {
    let result = reply.get("result").expect("result field");
    let is_error = result
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let body = result
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| reply.clone());
    (is_error, body)
}

fn str_field<'a>(val: &'a Json, key: &str) -> &'a str {
    val.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

#[test]
fn home_and_filesystem_roots_are_refused_unless_allow_home_root_is_set() {
    let repo = git_repo("home-guard");

    // CLI refuses structural `$HOME` and filesystem root paths cleanly without crawling.
    for (bad_root, expected_err) in [
        (r"C:\Users\alice", "HomeDirRefused"),
        ("/Users/bob", "HomeDirRefused"),
        ("/home/carol", "HomeDirRefused"),
        ("/", "FilesystemRootRefused"),
        (r"C:\", "FilesystemRootRefused"),
        (r"D:\repo\file.rs:Zone.Identifier", "UnsafePathError"),
    ] {
        let (ok, body) = cli_run(&["--project-root", bad_root, "ready", "--json"]);
        assert!(!ok, "{bad_root} should fail");
        assert_eq!(str_field(&body, "error_type"), expected_err, "{body}");
        assert_eq!(str_field(&body, "health"), "ERROR", "{body}");
        assert_eq!(body.get("ready"), Some(&Json::Bool(false)), "{body}");
    }

    // Real host `$HOME` / `USERPROFILE` is refused on both CLI and MCP unless overridden.
    let real_home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir());
    if let Some(home) = real_home {
        let home_str = home.to_string_lossy().into_owned();
        let (ok, body) = cli_run(&["--project-root", &home_str, "cache-status"]);
        assert!(!ok);
        assert_eq!(str_field(&body, "error_type"), "HomeDirRefused", "{body}");

        // Explicit `--allow-home-root` overrides refusal without crawling.
        let cli_allowed = Command::new(bin())
            .args([
                "--project-root",
                &home_str,
                "--allow-home-root",
                "cache-status",
            ])
            .output()
            .unwrap();
        assert!(cli_allowed.status.success(), "{cli_allowed:?}");

        // MCP launched with CWD = `$HOME` refuses unscoped calls, allows `allow_home_root: true`,
        // AND routes per-call `project_root` to a real git repo!
        let unscoped = mcp_raw(&home, "get_current_project_root", Json::obj(vec![]));
        let (is_err, body) = result_body(&unscoped);
        assert!(is_err, "{unscoped}");
        assert_eq!(str_field(&body, "error_type"), "HomeDirRefused", "{body}");

        let overridden = mcp_raw(
            &home,
            "get_current_project_root",
            Json::obj(vec![("allow_home_root", Json::Bool(true))]),
        );
        let (is_err, body) = result_body(&overridden);
        assert!(!is_err, "{overridden}");
        assert_eq!(body.get("success"), Some(&Json::Bool(true)), "{body}");

        let routed = mcp_raw(
            &home,
            "get_dependents",
            Json::obj(vec![
                (
                    "project_root",
                    Json::String(repo.to_string_lossy().into_owned()),
                ),
                ("file", Json::String("src/core.rs".into())),
            ]),
        );
        let (is_err, body) = result_body(&routed);
        assert!(!is_err, "{routed}");
        assert!(body.to_string().contains("src/main.rs"), "{body}");
    }

    // Non-string `project_root` values must fail closed instead of falling back to CWD.
    for bad in [Json::Int(123), Json::Bool(true)] {
        let resp = mcp_raw(
            &repo,
            "get_current_project_root",
            Json::obj(vec![("project_root", bad)]),
        );
        let (is_err, body) = result_body(&resp);
        assert!(is_err, "{resp}");
        assert_eq!(
            str_field(&body, "error_type"),
            "InvalidProjectRoot",
            "{body}"
        );
    }

    // Dynamic git-root discovery from a nested subdirectory and linked git worktree subdir.
    let sub = repo.join("src");
    let from_sub = mcp_raw(
        &sub,
        "get_dependents",
        Json::obj(vec![("file", Json::String("core.rs".into()))]),
    );
    let (is_err, body) = result_body(&from_sub);
    assert!(!is_err, "{from_sub}");
    assert!(body.to_string().contains("src/main.rs"), "{body}");

    let wt = repo.parent().unwrap().join(format!(
        "{}-wt",
        repo.file_name().unwrap().to_string_lossy()
    ));
    let _ = fs::remove_dir_all(&wt);
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "p0-wt", wt.to_str().unwrap()],
    );
    let from_wt_sub = mcp_raw(
        &wt.join("src"),
        "get_dependents",
        Json::obj(vec![("file", Json::String("core.rs".into()))]),
    );
    let (is_err, wt_body) = result_body(&from_wt_sub);
    assert!(!is_err, "{from_wt_sub}");
    assert!(wt_body.to_string().contains("src/main.rs"), "{wt_body}");

    let _ = fs::remove_dir_all(&wt);
    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn warm_cli_incremental_background_and_mcp_wait_ms_indexing_progress() {
    let repo = git_repo("warm-flow");
    let repo_s = repo.to_str().unwrap();

    // `wikifier --warm` builds the cache cleanly and leaves git status clean.
    let (ok, first_json) = cli_run(&["--project-root", repo_s, "--warm"]);
    assert!(ok, "{first_json}");
    assert_eq!(str_field(&first_json, "health"), "READY", "{first_json}");
    assert_eq!(first_json.get("warmed"), Some(&Json::Bool(true)));
    assert_eq!(first_json.get("files_mapped"), Some(&Json::Int(2)));
    assert!(
        git(&repo, &["status", "--porcelain"]).trim().is_empty(),
        "warm dirtied git status"
    );

    // Second `wikifier warm` hits the fast incremental up-to-date path (0 files parsed).
    let (ok, second_json) = cli_run(&["--project-root", repo_s, "warm"]);
    assert!(ok);
    assert_eq!(second_json.get("up_to_date"), Some(&Json::Bool(true)));
    assert_eq!(second_json.get("files_parsed"), Some(&Json::Int(0)));

    // After editing a file, `wikifier warm` incrementally parses only the changed file.
    write(
        &repo,
        "src/extra.rs",
        "use crate::core::run;\npub fn extra() { run(); }\n",
    );
    let (ok, third_json) = cli_run(&["--project-root", repo_s, "warm"]);
    assert!(ok);
    assert_eq!(third_json.get("up_to_date"), Some(&Json::Bool(false)));
    assert_eq!(third_json.get("files_parsed"), Some(&Json::Int(1)));
    assert_eq!(third_json.get("files_mapped"), Some(&Json::Int(3)));

    // Non-blocking `wikifier warm --background` returns non-error indexing progress immediately.
    let bg_repo = git_repo("warm-bg");
    let (ok, bg_json) = cli_run(&[
        "--project-root",
        bg_repo.to_str().unwrap(),
        "warm",
        "--background",
    ]);
    assert!(ok, "{bg_json}");
    assert_eq!(str_field(&bg_json, "status"), "indexing", "{bg_json}");
    assert_eq!(str_field(&bg_json, "health"), "INDEXING", "{bg_json}");
    assert!(!str_field(&bg_json, "job_id").is_empty(), "{bg_json}");
    // Wait for the detached worker PID and indexing marker to complete cleanly before cleanup.
    let bg_pid = match bg_json.get("pid") {
        Some(Json::Int(n)) if *n > 0 => Some(*n as i32),
        _ => None,
    };
    for _ in 0..200 {
        let pid_done = bg_pid.is_none_or(|pid| !wikifier::proc::pid_alive(pid));
        if pid_done
            && !wikifier::cache::all_paths(&bg_repo).is_empty()
            && wikifier::warm::active_indexing_job(&bg_repo).is_none()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if let Some(pid) = bg_pid {
        if wikifier::proc::pid_alive(pid) {
            let _ = wikifier::proc::signal_process(pid, 9);
        }
    }
    assert!(
        !wikifier::cache::all_paths(&bg_repo).is_empty(),
        "background warm did not populate cache"
    );

    // Cold-start MCP read with `wait_ms: 0` returns structured non-error indexing progress.
    let cold = git_repo("cold-wait0");
    let cold_reply = mcp_raw(
        &cold,
        "get_dependents",
        Json::obj(vec![
            ("file", Json::String("src/core.rs".into())),
            ("wait_ms", Json::Int(0)),
        ]),
    );
    let (is_err, body) = result_body(&cold_reply);
    assert!(
        !is_err,
        "cold-start indexing must NEVER be an MCP error: {cold_reply}"
    );
    assert_eq!(str_field(&body, "status"), "indexing", "{body}");
    assert_eq!(str_field(&body, "health"), "INDEXING", "{body}");
    assert_eq!(str_field(&body, "tool"), "wikifier", "{body}");
    assert!(!str_field(&body, "job_id").is_empty(), "{body}");
    assert!(!str_field(&body, "progress").is_empty(), "{body}");

    // Active `.indexing.json` marker causes bounded `wait_ms` MCP read to wait and return
    // non-error indexing progress (never `isError: true`).
    let staging = repo.join(".wikifier_staging");
    fs::create_dir_all(&staging).unwrap();
    let marker = staging.join(wikifier::warm::INDEXING_MARKER);
    fs::write(
        &marker,
        format!(
            r#"{{"job_id":"ext-job-42","pid":{},"progress":"parsing 500/1200 files"}}"#,
            std::process::id()
        ),
    )
    .unwrap();
    let active_reply = mcp_raw(
        &repo,
        "get_dependents",
        Json::obj(vec![
            ("file", Json::String("src/core.rs".into())),
            ("wait_ms", Json::Int(60)),
        ]),
    );
    let (is_err, body) = result_body(&active_reply);
    assert!(
        !is_err,
        "active indexing must NEVER be an MCP error: {active_reply}"
    );
    assert_eq!(str_field(&body, "status"), "indexing", "{body}");
    assert_eq!(str_field(&body, "health"), "INDEXING", "{body}");
    assert_eq!(str_field(&body, "job_id"), "ext-job-42", "{body}");
    assert_eq!(
        str_field(&body, "progress"),
        "parsing 500/1200 files",
        "{body}"
    );
    let _ = fs::remove_file(&marker);

    // Wait briefly so background thread on `cold` finishes before cleanup.
    for _ in 0..40 {
        if wikifier::warm::active_indexing_job(&cold).is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = fs::remove_dir_all(&repo);
    let _ = fs::remove_dir_all(&bg_repo);
    let _ = fs::remove_dir_all(&cold);
}

#[test]
fn compact_default_bounds_large_mcp_outputs_and_verbose_returns_full() {
    let repo = git_repo("compact-velum");
    let big_wiki = format!(
        "# src/core.rs\n\n`run` executes the core pipeline.\n\n{}",
        "Detailed architecture rationale paragraph for core module behavior.\n".repeat(160)
    );
    write(&repo, "src/core.rs.wiki.md", &big_wiki);
    assert_eq!(
        api::update_maps(&repo)
            .get("success")
            .and_then(|v| v.as_bool()),
        Some(true)
    );

    let compact = mcp_raw(
        &repo,
        "get_file_wiki",
        Json::obj(vec![("file", Json::String("src/core.rs".into()))]),
    );
    let (is_err, body) = result_body(&compact);
    assert!(!is_err, "{compact}");
    let compact_len = body.to_string().len();
    assert!(
        compact_len <= wikifier::mcp_compact::DEFAULT_MCP_COMPACT_BYTES,
        "compact reply exceeded 4 KiB: {compact_len} bytes"
    );
    assert!(body.get("truncated_count").is_some(), "{body}");
    assert!(body.get("verbose_hint").is_some(), "{body}");

    let verbose = mcp_raw(
        &repo,
        "get_file_wiki",
        Json::obj(vec![
            ("file", Json::String("src/core.rs".into())),
            ("verbose", Json::Bool(true)),
        ]),
    );
    let (is_err, vbody) = result_body(&verbose);
    assert!(!is_err, "{verbose}");
    assert!(
        vbody.to_string().len() > wikifier::mcp_compact::DEFAULT_MCP_COMPACT_BYTES,
        "verbose reply should remain unclipped"
    );
    assert_eq!(str_field(&vbody, "wiki"), big_wiki);
    assert!(vbody.get("truncated_count").is_none(), "{vbody}");

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn ready_emits_all_five_honest_health_states_and_never_pass() {
    let ready_json = |dir: &Path| -> Json {
        let (ok, val) = cli_run(&["--project-root", dir.to_str().unwrap(), "ready", "--json"]);
        assert!(ok, "ready failed: {val}");
        val
    };

    let assert_consistent = |val: &Json, expected: HealthState| {
        let raw = str_field(val, "health");
        assert_ne!(raw, "PASS", "never emit PASS as health: {val}");
        assert_eq!(raw, expected.as_str(), "{val}");
        assert_eq!(
            raw.parse::<HealthState>().expect("valid HealthState"),
            expected
        );
        assert_eq!(
            val.get("ready").and_then(|v| v.as_bool()),
            Some(expected.is_ready()),
            "ready must agree with health.is_ready(): {val}"
        );
    };

    // 1. UNINDEXED: fresh repo with no map built yet.
    let repo = git_repo("five-states");
    let unindexed = ready_json(&repo);
    assert_consistent(&unindexed, HealthState::Unindexed);
    assert_eq!(str_field(&unindexed, "state"), "empty");

    // 2. INDEXING: active `.indexing.json` marker with live PID.
    let staging = repo.join(".wikifier_staging");
    fs::create_dir_all(&staging).unwrap();
    let marker = staging.join(wikifier::warm::INDEXING_MARKER);
    fs::write(
        &marker,
        format!(
            r#"{{"job_id":"warm-live-1","pid":{},"progress":"scanning files"}}"#,
            std::process::id()
        ),
    )
    .unwrap();
    let indexing = ready_json(&repo);
    assert_consistent(&indexing, HealthState::Indexing);
    assert_eq!(str_field(&indexing, "state"), "indexing");
    assert_eq!(str_field(&indexing, "job_id"), "warm-live-1");
    fs::remove_file(&marker).unwrap();

    // Stale `.indexing.json` with a dead PID must NOT report INDEXING.
    fs::write(
        &marker,
        r#"{"job_id":"dead-job","pid":999999999,"progress":"crashed"}"#,
    )
    .unwrap();
    let stale_ignored = ready_json(&repo);
    assert_consistent(&stale_ignored, HealthState::Unindexed);
    fs::remove_file(&marker).unwrap();

    // 3. READY: built map with mapped files.
    assert_eq!(
        api::update_maps(&repo)
            .get("success")
            .and_then(|v| v.as_bool()),
        Some(true)
    );
    let ready_val = ready_json(&repo);
    assert_consistent(&ready_val, HealthState::Ready);
    assert_eq!(str_field(&ready_val, "state"), "ready");

    // 4. ERROR: damaged `map_paths.txt` referencing a missing directory.
    write(&repo, "map_paths.txt", "src/\ndoes_not_exist/\n");
    let damaged = ready_json(&repo);
    assert_consistent(&damaged, HealthState::Error);
    assert_eq!(str_field(&damaged, "state"), "damaged");

    // 5. READY_EMPTY: built map on a valid repo with zero parseable source files.
    let empty_repo = scratch("ready-empty");
    write(&empty_repo, "docs/readme.txt", "docs only\n");
    write(&empty_repo, "map_paths.txt", "docs/\n");
    let built = api::dispatch("update-maps", &empty_repo, &[], &BTreeMap::new());
    assert_eq!(built.get("success"), Some(&Json::Bool(true)), "{built}");
    let ready_empty = ready_json(&empty_repo);
    assert_consistent(&ready_empty, HealthState::ReadyEmpty);
    assert_eq!(str_field(&ready_empty, "state"), "ready_empty");

    let _ = fs::remove_dir_all(&repo);
    let _ = fs::remove_dir_all(&empty_repo);
}
