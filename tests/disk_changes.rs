//! A map is never older than the files on disk without saying so (5.9.0). An edit that no
//! `record-change` saw, a new file or a deleted one, committed or not, makes the next
//! reading tool bring the map up to date and say how many files moved (`map_refreshed`); a
//! tree nothing changed in costs no refresh and no note; `ready` names the files that
//! changed; and a refresh note is kept on an error reply too.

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
fn an_uncommitted_import_is_in_the_next_answer_and_the_answer_says_the_map_was_refreshed() {
    let root = mapped_repo("edit-deps");
    // Not committed, and no record-change: only the file on disk knows.
    write(
        &root,
        "src/model.rs",
        "use crate::util::f;\npub struct M;\npub fn h() { f(M); }\n",
    );
    let deps = call("get_dependencies", &root, "src/model.rs");
    assert!(ok(&deps), "{deps}");
    let note = text(&deps, "map_refreshed");
    assert!(
        note.contains("1 file (1 edited) changed on disk since the map was made")
            && note.contains("refreshed it in")
            && note.contains(" ms"),
        "{deps}"
    );
    assert!(
        deps.to_string().contains("\"path\":\"src/util.rs\""),
        "{deps}"
    );

    let root = mapped_repo("edit-dependents");
    write(
        &root,
        "src/extra.rs",
        "use crate::model::M;\npub fn g(_: M) {}\n",
    );
    write(
        &root,
        "src/main.rs",
        "mod util;\nmod model;\nmod extra;\nfn main() {}\n",
    );
    let dependents = call("get_dependents", &root, "src/model.rs");
    assert_eq!(
        strings(&dependents, "dependents"),
        ["src/extra.rs", "src/main.rs", "src/util.rs"],
        "{dependents}"
    );
    let note = text(&dependents, "map_refreshed");
    assert!(
        note.contains("2 files (1 edited, 1 new) changed on disk"),
        "{dependents}"
    );
    // The same call again: the map is current, nothing to report.
    let again = call("get_dependents", &root, "src/model.rs");
    assert!(again.get("map_refreshed").is_none(), "{again}");
}

#[test]
fn a_deleted_file_leaves_the_map_and_is_counted() {
    let root = mapped_repo("deleted");
    fs::remove_file(root.join("src/util.rs")).unwrap();
    write(&root, "src/main.rs", "mod model;\nfn main() {}\n");
    let reply = call("get_dependents", &root, "src/model.rs");
    assert!(ok(&reply), "{reply}");
    assert_eq!(strings(&reply, "dependents"), ["src/main.rs"], "{reply}");
    assert!(
        text(&reply, "map_refreshed").contains("2 files (1 edited, 1 gone) changed on disk"),
        "{reply}"
    );
    assert!(!wikifier::cache::all_paths(&root).contains(&"src/util.rs".to_string()));
}

#[test]
fn every_reading_tool_refreshes_after_an_unrecorded_edit() {
    let tools = [
        "get_dependents",
        "get_dependencies",
        "get_cycles",
        "list_paths",
        "prepare_edit",
        "get_file_wiki",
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
        write(
            &root,
            "src/extra.rs",
            "use crate::model::M;\npub fn g(_: M) {}\n",
        );
        let reply = call(tool, &root, "src/model.rs");
        assert!(ok(&reply), "{tool}: {reply}");
        assert!(
            text(&reply, "map_refreshed").contains("changed on disk"),
            "{tool} did not say it refreshed: {reply}"
        );
        let again = call(tool, &root, "src/model.rs");
        assert!(again.get("map_refreshed").is_none(), "{tool}: {again}");
    }
}

#[test]
fn a_tree_nothing_changed_in_is_not_refreshed_and_check_changes_still_sees_the_edit() {
    let root = mapped_repo("quiet");
    for tool in ["get_dependents", "get_dependencies", "list_paths", "health"] {
        let reply = call(tool, &root, "src/model.rs");
        assert!(reply.get("map_refreshed").is_none(), "{tool}: {reply}");
    }
    // check_changes reports the edit itself; it does not refresh first.
    write(&root, "src/model.rs", "pub struct M;\npub struct N;\n");
    let changes = call("check_changes", &root, "");
    assert!(changes.get("map_refreshed").is_none(), "{changes}");
    assert!(changes.to_string().contains("src/model.rs"), "{changes}");
}

#[test]
fn a_file_touched_without_a_change_costs_one_refresh() {
    let root = mapped_repo("touched");
    let path = root.join("src/model.rs");
    let text_now = fs::read_to_string(&path).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    fs::write(&path, text_now).unwrap();
    let first = call("get_dependents", &root, "src/model.rs");
    assert!(first.get("map_refreshed").is_some(), "{first}");
    let second = call("get_dependents", &root, "src/model.rs");
    assert!(second.get("map_refreshed").is_none(), "{second}");
}

#[test]
fn the_note_survives_when_the_first_lookup_after_a_refresh_fails() {
    // W2: a file the older commit does not have.
    let root = mapped_repo("error-note");
    write(
        &root,
        "src/late.rs",
        "use crate::model::M;\npub fn l(_: M) {}\n",
    );
    write(
        &root,
        "src/main.rs",
        "mod util;\nmod model;\nmod late;\nfn main() {}\n",
    );
    commit(&root, "add late");
    assert!(ok(&call("get_dependents", &root, "src/late.rs")));
    git(&root, &["checkout", "-q", "-f", "HEAD~1"]);
    let reply = call("get_dependents", &root, "src/late.rs");
    assert!(!ok(&reply), "{reply}");
    assert_eq!(text(&reply, "error_type"), "FileNotFound", "{reply}");
    let note = text(&reply, "map_refreshed");
    assert!(
        note.contains("behind the last commit") && note.contains("refreshed it in"),
        "the error reply dropped the note: {reply}"
    );
    // The note is for one reply.
    let again = call("get_dependents", &root, "src/late.rs");
    assert!(again.get("map_refreshed").is_none(), "{again}");
}

#[test]
fn the_note_survives_an_error_after_a_disk_refresh_too() {
    let root = mapped_repo("error-disk");
    fs::remove_file(root.join("src/util.rs")).unwrap();
    let reply = call("get_dependents", &root, "src/util.rs");
    assert!(!ok(&reply), "{reply}");
    assert!(
        text(&reply, "map_refreshed").contains("1 file (1 gone) changed on disk"),
        "{reply}"
    );
}

#[test]
fn ready_names_the_files_changed_on_disk_and_stays_ready() {
    let root = mapped_repo("ready-disk");
    let before = ready(&root);
    assert!(!text(&before, "summary").contains("changed"), "{before}");
    write(&root, "src/extra.rs", "pub fn g() {}\n");
    write(&root, "src/model.rs", "pub struct M;\npub struct N;\n");
    let state = ready(&root);
    assert_eq!(state.get("ready"), Some(&Json::Bool(true)), "{state}");
    let summary = text(&state, "summary");
    assert!(
        summary.contains(
            "2 files (1 edited, 1 new) changed since the map, the next lookup refreshes it"
        ),
        "{summary}"
    );
    assert!(summary.starts_with("3 files mapped"), "{summary}");
    assert_eq!(state.get("fix"), Some(&Json::Null), "{state}");
    call("get_dependents", &root, "src/model.rs");
    let after = ready(&root);
    assert!(!text(&after, "summary").contains("changed"), "{after}");
    assert!(text(&after, "summary").starts_with("4 files mapped"));
}

#[test]
fn a_disk_refresh_that_fails_says_so_and_still_answers() {
    let root = mapped_repo("disk-fails");
    write(&root, "map_paths.txt", "src/\nnowhere/\n");
    write(&root, "src/model.rs", "pub struct M;\npub struct N;\n");
    let reply = call("get_dependents", &root, "src/model.rs");
    assert!(ok(&reply), "{reply}");
    let note = text(&reply, "map_refreshed");
    assert!(
        note.contains("names a folder that is not there")
            && note.contains("refreshing it failed")
            && note.contains("may be out of date"),
        "{reply}"
    );
}
