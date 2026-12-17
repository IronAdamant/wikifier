//! Round 6 (field report): every source folder git tracks is in the map, also one added
//! after `init` wrote `map_paths.txt`; a lookup outside the map says why and names the
//! folders that are in; `init` and a refresh leave `git status` clean; a first call with no
//! `project_root` names the exact call to make.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use wikifier::api::{self, dispatch};
use wikifier::jsonutil::{self, Json};

fn clean(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

fn scratch(name: &str) -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("wk-r6-{name}-{n}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    clean(dir.canonicalize().unwrap())
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn flags(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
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

fn strings(value: Option<&Json>) -> Vec<String> {
    value
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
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

/// A Cargo workspace in git whose `map_paths.txt` was written before `tools/` existed, the
/// way `init` writes it once. `tools/` is committed; `scratchpad/` holds source git does
/// not track.
fn workspace(name: &str) -> PathBuf {
    let root = scratch(name);
    write(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\", \"tools/*\"]\n",
    );
    write(
        &root,
        "crates/engine/Cargo.toml",
        "[package]\nname = \"engine\"\nversion = \"0.1.0\"\n",
    );
    write(&root, "crates/engine/src/lib.rs", "pub mod world;\n");
    write(&root, "crates/engine/src/world.rs", "pub struct World;\n");
    write(
        &root,
        "tools/examen/Cargo.toml",
        "[package]\nname = \"examen\"\nversion = \"0.1.0\"\n",
    );
    write(&root, "tools/examen/src/main.rs", "mod cli;\nmod gate;\n");
    write(&root, "tools/examen/src/cli.rs", "pub struct Opts;\n");
    write(
        &root,
        "tools/examen/src/gate.rs",
        "use crate::cli::Opts;\npub fn run(_: Opts) {}\n",
    );
    write(&root, "tools/vendored/build/gen.rs", "pub fn g() {}\n");
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "start"]);
    write(&root, "scratchpad/try.rs", "fn main() {}\n");
    write(&root, "map_paths.txt", "crates/\n");
    write(&root, "monitored_paths.txt", "crates/\n");
    root
}

#[test]
fn every_folder_git_tracks_is_in_the_map_without_a_step() {
    let root = workspace("tracked");
    let built = api::update_maps(&root);
    assert!(ok(&built), "{built}");
    let scope = built.get("scope").unwrap();
    assert_eq!(
        strings(scope.get("prefixes")),
        ["crates", "tools"],
        "{built}"
    );
    assert_eq!(strings(scope.get("from_git")), ["tools"], "{built}");
    // Untracked source is still named, not mapped.
    let uncovered = scope.get("uncovered").and_then(|u| u.as_array()).unwrap();
    assert_eq!(uncovered.len(), 1, "{built}");
    assert_eq!(text(&uncovered[0], "dir"), "scratchpad");
    // `build/` is a default exclude, also under a tracked folder.
    assert_eq!(built.get("parseable_files"), Some(&Json::Int(5)), "{built}");

    let deps = api::load_dependents(&root, "tools/examen/src/cli.rs");
    assert_eq!(
        strings(deps.get("dependents")),
        ["tools/examen/src/gate.rs", "tools/examen/src/main.rs"],
        "{deps}"
    );
    // Nothing was written to the scope lists: the rule, not an edit, brings tools/ in.
    let list = fs::read_to_string(root.join("map_paths.txt")).unwrap();
    assert_eq!(list, "crates/\n");
}

#[test]
fn a_folder_committed_after_the_map_is_mapped_by_the_next_read() {
    let root = workspace("later");
    fs::remove_dir_all(root.join("tools")).unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "no tools yet"]);
    let built = api::update_maps(&root);
    assert!(ok(&built), "{built}");
    write(&root, "tools/lint/src/main.rs", "mod rules;\n");
    write(&root, "tools/lint/src/rules.rs", "pub fn all() {}\n");
    git(&root, &["add", "tools"]);
    git(&root, &["commit", "-q", "-m", "a new tool"]);
    let deps = dispatch(
        "dependents",
        &root,
        &["tools/lint/src/rules.rs".to_string()],
        &BTreeMap::new(),
    );
    assert_eq!(
        strings(deps.get("dependents")),
        ["tools/lint/src/main.rs"],
        "{deps}"
    );
}

#[test]
fn exclude_patterns_keep_a_tracked_folder_out() {
    let root = workspace("excluded");
    write(&root, "exclude_patterns.txt", "tools\n");
    let built = api::update_maps(&root);
    assert!(ok(&built), "{built}");
    let scope = built.get("scope").unwrap();
    assert_eq!(strings(scope.get("prefixes")), ["crates"], "{built}");
    assert!(strings(scope.get("from_git")).is_empty(), "{built}");
}

#[test]
fn a_lookup_outside_the_map_says_why_and_names_the_folders_in_it() {
    let root = workspace("outside");
    assert!(ok(&api::update_maps(&root)));
    let miss = api::load_dependents(&root, "scratchpad/try.rs");
    assert!(!ok(&miss), "{miss}");
    assert_eq!(text(&miss, "error_type"), "NotInMap");
    let why = text(&miss, "why_empty");
    assert!(
        why.contains("not in the map (scope: crates, tools)"),
        "{why}"
    );
    assert!(why.contains("scratchpad/"), "{why}");
    assert_eq!(strings(miss.get("scope_prefixes")), ["crates", "tools"]);
}

fn mcp_call(cwd: &Path, envs: &[(&str, &str)], name: &str, args: Json) -> Json {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wikifier"));
    cmd.arg("mcp")
        .current_dir(cwd)
        .env_remove("WIKIFIER_TOOLS")
        .env_remove("WIKIFIER_DISABLE")
        .env_remove("WIKIFIER_PROJECT_ROOT")
        .env_remove("MEM_HARNESS")
        .env_remove("MEM_HARNESS_TOOL_PREFIX")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        let msg = Json::obj(vec![
            ("jsonrpc", Json::String("2.0".into())),
            ("id", Json::Int(2)),
            ("method", Json::String("tools/call".into())),
            (
                "params",
                Json::obj(vec![
                    ("name", Json::String(name.into())),
                    ("arguments", args),
                ]),
            ),
        ]);
        writeln!(stdin, "{msg}").unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .find(|l| l.contains("\"id\""))
        .expect("mcp reply")
        .to_string();
    let reply = jsonutil::parse(&line).unwrap();
    reply
        .get("result")
        .and_then(|r| r.get("structuredContent"))
        .cloned()
        .unwrap_or(reply)
}

#[test]
fn first_get_dependents_works_under_harness_env_with_no_project_root() {
    let root = scratch("harness-first");
    write(
        &root,
        "src/main.rs",
        "mod core;\nfn main() { core::go(); }\n",
    );
    write(&root, "src/core.rs", "pub fn go() {}\n");
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "start"]);

    // Same environment `mem-harness env` prints: no WIKIFIER_PROJECT_ROOT, no project_root arg.
    let fake_store = root.parent().unwrap().join("mh-fake");
    let store_s = fake_store.display().to_string();
    let envs = [
        ("STELE_CONTEXT_STORAGE_DIR", store_s.as_str()),
        ("CHISEL_STORAGE_DIR", store_s.as_str()),
        ("TRAMMEL_DB_PATH", store_s.as_str()),
        ("ATLAS_DIR", store_s.as_str()),
        ("PRAXIS_DIR", store_s.as_str()),
    ];
    let body = mcp_call(
        &root,
        &envs,
        "get_dependents",
        Json::obj(vec![("file", Json::String("src/core.rs".into()))]),
    );
    assert!(ok(&body), "{body}");
    assert_eq!(strings(body.get("dependents")), ["src/main.rs"], "{body}");
    assert!(
        git(&root, &["status", "--porcelain"]).trim().is_empty(),
        "first lookup dirtied git status"
    );

    // `path` alias works on first call too.
    let alias = mcp_call(
        &root,
        &envs,
        "get_dependents",
        Json::obj(vec![("path", Json::String("src/core.rs".into()))]),
    );
    assert!(ok(&alias), "{alias}");
    assert_eq!(strings(alias.get("dependents")), ["src/main.rs"], "{alias}");

    // Genuine 0-dependent mapped file explains why the list is empty.
    let empty = mcp_call(
        &root,
        &envs,
        "get_dependents",
        Json::obj(vec![("file", Json::String("src/main.rs".into()))]),
    );
    assert!(ok(&empty), "{empty}");
    assert!(strings(empty.get("dependents")).is_empty(), "{empty}");
    let why = text(&empty, "why_empty");
    assert!(
        why.contains("mapped files") && why.contains("src/main.rs"),
        "{empty}"
    );

    // Absolute file path from a different cwd resolves its enclosing git repo without project_root.
    let other_cwd = scratch("other-cwd");
    let abs = root.join("src/core.rs").display().to_string();
    let via_abs = mcp_call(
        &other_cwd,
        &envs,
        "get_dependents",
        Json::obj(vec![("file", Json::String(abs))]),
    );
    assert!(ok(&via_abs), "{via_abs}");
    assert_eq!(
        strings(via_abs.get("dependents")),
        ["src/main.rs"],
        "{via_abs}"
    );
    let _ = fs::remove_dir_all(&other_cwd);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn init_and_refresh_leave_git_status_clean() {
    // Contained init + update-maps: git status stays empty, .gitignore untouched.
    let contained = scratch("clean-contained");
    write(&contained, "src/lib.rs", "pub mod a;\n");
    write(&contained, "src/a.rs", "pub fn f() {}\n");
    write(&contained, ".gitignore", "/target/\n");
    git(&contained, &["init", "-q"]);
    git(&contained, &["add", "."]);
    git(&contained, &["commit", "-q", "-m", "start"]);

    assert!(ok(&dispatch("init", &contained, &[], &BTreeMap::new())));
    assert!(
        git(&contained, &["status", "--porcelain"])
            .trim()
            .is_empty(),
        "contained init dirtied tree: {}",
        git(&contained, &["status", "--porcelain"])
    );
    assert!(ok(&api::update_maps(&contained)));
    assert!(
        git(&contained, &["status", "--porcelain"])
            .trim()
            .is_empty(),
        "contained update-maps dirtied tree: {}",
        git(&contained, &["status", "--porcelain"])
    );
    assert_eq!(
        fs::read_to_string(contained.join(".gitignore")).unwrap(),
        "/target/\n"
    );

    // Root-layout opted-in clone (only map_paths.txt tracked, never ran init):
    // a refresh lookup must leave git status clean.
    let opted = scratch("clean-opted-root");
    write(&opted, "src/lib.rs", "pub mod a;\n");
    write(&opted, "src/a.rs", "pub fn f() {}\n");
    write(&opted, "map_paths.txt", "src/\n");
    git(&opted, &["init", "-q"]);
    git(&opted, &["add", "."]);
    git(&opted, &["commit", "-q", "-m", "start"]);

    let deps = dispatch("dependents", &opted, &["src/a.rs".to_string()], &flags(&[]));
    assert!(ok(&deps), "{deps}");
    assert_eq!(strings(deps.get("dependents")), ["src/lib.rs"], "{deps}");
    assert!(
        git(&opted, &["status", "--porcelain"]).trim().is_empty(),
        "refresh on opted-in root clone dirtied tree: {}",
        git(&opted, &["status", "--porcelain"])
    );
    let _ = fs::remove_dir_all(&contained);
    let _ = fs::remove_dir_all(&opted);
}

#[test]
fn hot_files_surfaces_registry_files_changed_across_live_branches() {
    let root = scratch("hot-files");
    write(&root, "src/authority.rs", "// base\n");
    write(&root, "src/toolkits.rs", "// base\n");
    write(&root, "src/toolscope.rs", "// base\n");
    write(&root, "src/solo.rs", "// base\n");
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "base"]);

    // Single branch: empty list with why_empty.
    let empty = dispatch("hot-files", &root, &[], &BTreeMap::new());
    assert!(ok(&empty), "{empty}");
    assert!(empty
        .get("hot_files")
        .and_then(|v| v.as_array())
        .unwrap()
        .is_empty());
    assert!(
        text(&empty, "why_empty").contains("0 live branches"),
        "{empty}"
    );

    // Three live branches all editing the three registry files, plus one branch-local file each.
    for (branch, local) in [
        ("lane-a", "src/a_only.rs"),
        ("lane-b", "src/b_only.rs"),
        ("lane-c", "src/c_only.rs"),
    ] {
        git(&root, &["checkout", "-q", "-b", branch, "main"]);
        write(&root, "src/authority.rs", &format!("// {branch}\n"));
        write(&root, "src/toolkits.rs", &format!("// {branch}\n"));
        write(&root, "src/toolscope.rs", &format!("// {branch}\n"));
        write(&root, local, &format!("// {branch}\n"));
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", branch]);
    }
    git(&root, &["checkout", "-q", "main"]);
    // Journal entry gives authority.rs higher tie-break rank and last_reason.
    assert!(ok(&api::record_change(
        &root,
        "src/authority.rs",
        "register new capability"
    )));

    let rep = dispatch("hot-files", &root, &[], &BTreeMap::new());
    assert!(ok(&rep), "{rep}");
    assert_eq!(text(&rep, "base"), "main");
    assert_eq!(
        strings(rep.get("branches_checked")),
        ["lane-a", "lane-b", "lane-c"]
    );
    let hot = rep.get("hot_files").and_then(|v| v.as_array()).unwrap();
    let files: Vec<String> = hot.iter().map(|h| text(h, "file")).collect();
    assert_eq!(
        files,
        ["src/authority.rs", "src/toolkits.rs", "src/toolscope.rs"],
        "{rep}"
    );
    assert_eq!(hot[0].get("branch_count"), Some(&Json::Int(3)));
    assert_eq!(hot[0].get("journal_hits"), Some(&Json::Int(1)));
    assert_eq!(text(&hot[0], "last_reason"), "register new capability");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ready_reports_behind_commits_and_analysed_at() {
    let root = scratch("ready-behind");
    write(&root, "src/lib.rs", "pub mod a;\n");
    write(&root, "src/a.rs", "pub fn f() {}\n");
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "start"]);
    assert!(ok(&api::update_maps(&root)));

    let fresh = wikifier::ready::ready(&root);
    assert_eq!(fresh.get("behind_commits"), Some(&Json::Int(0)), "{fresh}");
    assert!(text(&fresh, "analysed_at").ends_with('Z'), "{fresh}");

    write(&root, "src/a.rs", "pub fn f() {}\npub fn g() {}\n");
    git(&root, &["add", "src/a.rs"]);
    git(&root, &["commit", "-q", "-m", "c1"]);
    write(
        &root,
        "src/a.rs",
        "pub fn f() {}\npub fn g() {}\npub fn h() {}\n",
    );
    git(&root, &["add", "src/a.rs"]);
    git(&root, &["commit", "-q", "-m", "c2"]);

    let behind = wikifier::ready::ready(&root);
    assert_eq!(
        behind.get("behind_commits"),
        Some(&Json::Int(2)),
        "{behind}"
    );
    assert!(text(&behind, "analysed_at").ends_with('Z'), "{behind}");
    let _ = fs::remove_dir_all(&root);
}
