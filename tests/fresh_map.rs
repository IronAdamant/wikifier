//! A map that is behind the last commit heals itself: every reading tool brings it up to
//! date before it answers and says so, `ready` calls such a map ready (the next lookup
//! refreshes it), a commit that changed nothing the map is made from does not count as
//! behind, and the one-line summary is built from whole clauses.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use wikifier::api::{self, dispatch};
use wikifier::jsonutil::Json;

fn scratch(name: &str) -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("wk-fresh-{name}-{n}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn commit(root: &Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", message]);
}

/// Three Rust files, committed, and the map built (documents written, commit recorded).
fn mapped_repo(name: &str) -> PathBuf {
    let root = scratch(name);
    git(&root, &["init", "-q"]);
    write(
        &root,
        "src/main.rs",
        "mod util;\nmod model;\nfn main() {}\n",
    );
    write(
        &root,
        "src/util.rs",
        "use crate::model::M;\npub fn f(_: M) {}\n",
    );
    write(&root, "src/model.rs", "pub struct M;\n");
    write(&root, "map_paths.txt", "src/\n");
    write(&root, ".gitignore", ".wikifier_staging/\n");
    commit(&root, "init");
    assert!(ok(&api::update_maps(&root)));
    root
}

/// A commit that adds `src/extra.rs`, which imports `model`.
fn commit_new_importer(root: &Path) {
    write(
        root,
        "src/extra.rs",
        "use crate::model::M;\npub fn g(_: M) {}\n",
    );
    write(
        root,
        "src/main.rs",
        "mod util;\nmod model;\nmod extra;\nfn main() {}\n",
    );
    commit(root, "add extra");
}

fn call(name: &str, root: &Path, file: &str) -> Json {
    let positional: Vec<String> = if file.is_empty() {
        Vec::new()
    } else {
        vec![file.to_string()]
    };
    dispatch(name, root, &positional, &BTreeMap::new())
}

fn ok(value: &Json) -> bool {
    value.get("success").and_then(|v| v.as_bool()) == Some(true)
}

fn text(value: &Json, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn strings(value: &Json, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn ready(root: &Path) -> Json {
    wikifier::ready::ready(root)
}

#[test]
fn every_reading_tool_refreshes_a_map_that_is_behind_and_says_so() {
    let tools = [
        "get_dependents",
        "get_dependencies",
        "get_cycles",
        "list_paths",
        "prepare_edit",
        "get_file_wiki",
        "check_changes",
        "health",
        "validate",
        "session_bootstrap",
        "get_project_status",
        "suggest_next_actions",
        "issues",
        "get_files_needing_attention",
        "get_resolution_diagnostics",
        "get_barrel_reports",
        "get_incremental_status",
    ];
    for tool in tools {
        let root = mapped_repo(tool);
        commit_new_importer(&root);
        let reply = call(tool, &root, "src/model.rs");
        assert!(ok(&reply), "{tool}: {reply}");
        let note = text(&reply, "map_refreshed");
        assert!(
            note.contains("behind the last commit") && note.contains(" ms"),
            "{tool} did not say it refreshed: {reply}"
        );
        assert!(
            wikifier::cache::all_paths(&root).contains(&"src/extra.rs".to_string()),
            "{tool} answered without bringing the map up to date"
        );
        // The same call again: the map is current, nothing to report.
        let again = call(tool, &root, "src/model.rs");
        assert!(again.get("map_refreshed").is_none(), "{tool}: {again}");
    }
}

#[test]
fn the_answers_after_the_refresh_describe_the_new_commit() {
    let root = mapped_repo("answers");
    commit_new_importer(&root);
    let dependents = call("get_dependents", &root, "src/model.rs");
    assert_eq!(
        strings(&dependents, "dependents"),
        ["src/extra.rs", "src/main.rs", "src/util.rs"],
        "{dependents}"
    );

    let root = mapped_repo("answers-deps");
    commit_new_importer(&root);
    let deps = call("get_dependencies", &root, "src/extra.rs");
    assert!(ok(&deps), "{deps}");
    assert!(deps.to_string().contains("src/model.rs"), "{deps}");

    let root = mapped_repo("answers-paths");
    commit_new_importer(&root);
    let paths = call("list_paths", &root, "src");
    assert!(strings(&paths, "files").contains(&"src/extra.rs".to_string()));

    let root = mapped_repo("answers-prep");
    commit_new_importer(&root);
    let prep = call("prepare_edit", &root, "src/model.rs");
    assert!(strings(&prep, "dependents").contains(&"src/extra.rs".to_string()));

    // A commit that closes a loop is a cycle the first call after it reports.
    let root = mapped_repo("answers-cycle");
    assert_eq!(
        call("get_cycles", &root, "").get("count"),
        Some(&Json::Int(0))
    );
    write(
        &root,
        "src/model.rs",
        "use crate::util::f;\npub struct M;\n",
    );
    commit(&root, "close the loop");
    let cycles = call("get_cycles", &root, "");
    assert_eq!(cycles.get("count"), Some(&Json::Int(1)), "{cycles}");
    assert!(cycles.get("map_refreshed").is_some(), "{cycles}");
}

#[test]
fn a_tool_that_does_not_read_the_map_does_not_refresh_it() {
    let root = mapped_repo("why");
    commit_new_importer(&root);
    let reply = call("why_file", &root, "src/model.rs");
    assert!(ok(&reply), "{reply}");
    assert!(reply.get("map_refreshed").is_none(), "{reply}");
    assert!(!wikifier::cache::all_paths(&root).contains(&"src/extra.rs".to_string()));
}

#[test]
fn ready_calls_a_map_behind_a_commit_ready_and_says_the_next_lookup_refreshes_it() {
    let root = mapped_repo("ready-behind");
    let before = ready(&root);
    assert_eq!(before.get("ready"), Some(&Json::Bool(true)), "{before}");
    assert!(!text(&before, "summary").contains("behind"), "{before}");

    commit_new_importer(&root);
    let behind = ready(&root);
    assert_eq!(behind.get("ready"), Some(&Json::Bool(true)), "{behind}");
    assert_eq!(text(&behind, "state"), "ready", "{behind}");
    let summary = text(&behind, "summary");
    assert!(
        summary.contains("behind the last commit, the next lookup refreshes it"),
        "{summary}"
    );
    assert!(summary.starts_with("3 files mapped"), "{summary}");
    // Nothing to do by hand: no fix to name.
    assert_eq!(behind.get("fix"), Some(&Json::Null), "{behind}");

    call("get_dependents", &root, "src/model.rs");
    let after = ready(&root);
    assert!(
        !text(&after, "summary").contains("behind"),
        "still behind after a lookup: {after}"
    );
    assert!(text(&after, "summary").starts_with("4 files mapped"));
}

#[test]
fn a_commit_that_changed_no_file_in_the_scope_is_not_behind() {
    let root = mapped_repo("docs-only");
    write(&root, "README.md", "hello\n");
    write(&root, "tools/x.rs", "pub fn x() {}\n");
    write(&root, "tests/t.rs", "fn t() {}\n");
    commit(
        &root,
        "docs, a folder outside the scope, tests outside the scope",
    );
    let state = ready(&root);
    let summary = text(&state, "summary");
    assert!(!summary.contains("behind"), "{summary}");
    assert_eq!(state.get("ready"), Some(&Json::Bool(true)));
    // The folder left out is still reported, and still only added on request.
    assert!(
        summary.contains("outside the scope: tests/ (1 files), tools/ (1 files)"),
        "{summary}"
    );
    let reply = call("get_dependents", &root, "src/model.rs");
    assert!(reply.get("map_refreshed").is_none(), "{reply}");
    assert!(!wikifier::cache::all_paths(&root)
        .iter()
        .any(|p| p.starts_with("tools/")));
    // The reader remembered the commit: a later source commit is still seen.
    commit_new_importer(&root);
    let reply = call("get_dependents", &root, "src/model.rs");
    assert!(reply.get("map_refreshed").is_some(), "{reply}");
}

#[test]
fn a_changed_resolver_input_counts_as_behind() {
    let root = mapped_repo("cargo-toml");
    write(&root, "Cargo.toml", "[package]\nname = \"renamed\"\n");
    commit(&root, "rename the crate");
    let summary = text(&ready(&root), "summary");
    assert!(summary.contains("behind the last commit"), "{summary}");
    let reply = call("list_paths", &root, "");
    assert!(reply.get("map_refreshed").is_some(), "{reply}");
}

#[test]
fn a_map_built_before_commits_were_recorded_falls_back_to_the_log_time() {
    let root = mapped_repo("old-status");
    let status = root
        .join(".wikifier_staging")
        .join("incremental_status.json");
    let body = fs::read_to_string(&status).unwrap();
    assert!(body.contains("\"head\""), "{body}");
    let mut value = wikifier::jsonutil::parse(&body).unwrap();
    if let Json::Object(map) = &mut value {
        map.remove("head");
    }
    fs::write(&status, value.to_string()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(80));
    commit_new_importer(&root);
    let summary = text(&ready(&root), "summary");
    assert!(summary.contains("behind the last commit"), "{summary}");
    let reply = call("get_dependents", &root, "src/model.rs");
    assert!(reply.get("map_refreshed").is_some(), "{reply}");
}

#[test]
fn a_run_limited_to_one_folder_does_not_mark_the_whole_map_current() {
    let root = mapped_repo("partial");
    commit_new_importer(&root);
    let mut flags = BTreeMap::new();
    flags.insert("directory".to_string(), "src".to_string());
    flags.insert("max-files".to_string(), "1".to_string());
    let run = dispatch("update_maps", &root, &[], &flags);
    assert!(ok(&run), "{run}");
    assert_eq!(
        run.get("files_remaining_dirty"),
        Some(&Json::Int(1)),
        "{run}"
    );
    let reply = call("get_dependents", &root, "src/model.rs");
    assert!(reply.get("map_refreshed").is_some(), "{reply}");
    assert!(wikifier::cache::all_paths(&root).contains(&"src/extra.rs".to_string()));
}

#[test]
fn a_refresh_that_fails_says_so_and_still_answers_from_the_old_map() {
    let root = mapped_repo("fails");
    write(&root, "map_paths.txt", "src/\nnowhere/\n");
    commit(&root, "name a folder that is not there");
    let reply = call("get_dependents", &root, "src/model.rs");
    assert!(ok(&reply), "{reply}");
    let note = text(&reply, "map_refreshed");
    assert!(
        note.contains("refreshing it failed") && note.contains("nowhere"),
        "{reply}"
    );
    assert_eq!(
        strings(&reply, "dependents"),
        ["src/main.rs", "src/util.rs"],
        "{reply}"
    );
}

#[test]
fn a_project_that_is_not_a_git_checkout_is_never_behind() {
    let root = scratch("no-git");
    write(&root, "src/a.rs", "pub fn a() {}\n");
    write(&root, "map_paths.txt", "src/\n");
    assert!(ok(&api::update_maps(&root)));
    write(&root, "src/b.rs", "use crate::a::a;\n");
    let state = ready(&root);
    assert!(!text(&state, "summary").contains("behind"), "{state}");
    // No commit to be behind, but the new file is on disk: the note says that, not "commit".
    let reply = call("list_paths", &root, "");
    let note = text(&reply, "map_refreshed");
    assert!(
        note.contains("1 file (1 new) changed on disk") && !note.contains("commit"),
        "{reply}"
    );
}

#[test]
fn the_summary_names_whole_folders_and_keeps_the_clauses_that_matter() {
    let root = mapped_repo("long-summary");
    // Many source folders outside the scope, with long names.
    for i in 0..12 {
        write(
            &root,
            &format!("outside_folder_number_{i}/code.rs"),
            "pub fn c() {}\n",
        );
    }
    commit(&root, "folders outside the scope");
    commit_new_importer(&root);
    let state = ready(&root);
    let summary = text(&state, "summary");
    assert!(summary.len() <= 158, "{} chars: {summary}", summary.len());
    assert!(!summary.contains('…'), "{summary}");
    assert!(
        summary.contains("behind the last commit, the next lookup refreshes it"),
        "{summary}"
    );
    let outside = summary.split("outside the scope: ").nth(1).unwrap();
    let outside = outside.split("; ").next().unwrap();
    for item in outside.split(", ") {
        let whole = (item.starts_with("outside_folder_number_") && item.ends_with(" files)"))
            || (item.starts_with('+') && item.ends_with(" more"));
        assert!(whole, "cut item {item:?} in {summary}");
    }
    assert!(
        outside.contains("+"),
        "twelve folders cannot all fit: {summary}"
    );
    // The fix still names the call that adds the folders.
    assert_eq!(
        text(&state, "fix"),
        "`wikifier update-maps --add-uncovered`",
        "{state}"
    );
}

#[test]
fn a_short_summary_keeps_every_clause() {
    let root = mapped_repo("short-summary");
    let summary = text(&ready(&root), "summary");
    assert_eq!(
        summary, "3 files mapped, 3 edges; documents written; scope: src",
        "{summary}"
    );
}

/// Every file in the project outside `.git` and `.wikifier_staging`, with its bytes.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if rel == ".git" || rel == ".wikifier_staging" {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// Reads in a project that never opted in run purely in memory (`#153`), see newly
/// committed files immediately, and create zero files or directories.
#[test]
fn a_refresh_in_a_project_that_never_opted_in_writes_only_the_cache() {
    for tool in [
        "get_dependents",
        "get_cycles",
        "list_paths",
        "prepare_edit",
        "health",
    ] {
        let root = scratch(&format!("lookup-only-{tool}"));
        git(&root, &["init", "-q"]);
        write(&root, "src/main.rs", "mod model;\nfn main() {}\n");
        write(&root, "src/model.rs", "pub struct M;\n");
        commit(&root, "init");
        // The first lookup runs purely in memory without creating .wikifier_staging.
        let first = call("list_paths", &root, "src");
        assert!(ok(&first), "{first}");
        assert!(!root.join("library.md").exists());
        assert!(!root.join(".wikifier_staging").exists());
        write(&root, "src/extra.rs", "use crate::model::M;\n");
        commit(&root, "add extra");
        let before = snapshot(&root);
        let reply = call(tool, &root, "src/model.rs");
        assert!(ok(&reply), "{tool}: {reply}");
        if tool == "get_dependents" {
            assert!(
                strings(&reply, "dependents").contains(&"src/extra.rs".to_string()),
                "{tool}: {reply}"
            );
        }
        assert!(!root.join(".wikifier_staging").exists(), "{tool}");
        assert!(!root.join(".wikifier").exists(), "{tool}");
        let after = snapshot(&root);
        assert_eq!(after, before, "{tool} changed the project");
    }
}
