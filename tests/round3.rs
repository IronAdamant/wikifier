//! Round 3 (field report): a scope that leaves a source folder out says so (a
//! workspace's `tools/`), readers build the map on first use and never answer "empty" for a file the
//! map does not cover, `project_root` is optional, `ready --json`, `record_changes` at a
//! merge, and a worktree made by real git.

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
    let dir = std::env::temp_dir().join(format!("wk-r3-{name}-{n}"));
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

/// A Cargo workspace: members under `crates/`, `games/` and `tools/`, and a
/// `map_paths.txt` written before `tools/` existed (as `init` wrote it for a field report's project).
fn workspace_like(name: &str) -> PathBuf {
    let root = scratch(name);
    write(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\", \"games/*\", \"tools/*\"]\n",
    );
    for (dir, pkg) in [
        ("crates/engine", "engine"),
        ("games/tank", "tank"),
        ("tools/examen", "examen"),
    ] {
        write(
            &root,
            &format!("{dir}/Cargo.toml"),
            &format!("[package]\nname = \"{pkg}\"\nversion = \"0.1.0\"\n"),
        );
    }
    write(&root, "crates/engine/src/lib.rs", "pub mod world;\n");
    write(&root, "crates/engine/src/world.rs", "pub struct World;\n");
    write(&root, "games/tank/src/main.rs", "mod hull;\n");
    write(&root, "games/tank/src/hull.rs", "pub struct Hull;\n");
    write(&root, "tools/examen/src/main.rs", "mod cli;\nmod gate;\n");
    write(&root, "tools/examen/src/cli.rs", "pub struct Opts;\n");
    write(
        &root,
        "tools/examen/src/gate.rs",
        "use crate::cli::Opts;\npub fn run(_: Opts) {}\n",
    );
    write(&root, "map_paths.txt", "crates/\ngames/\n");
    write(&root, "monitored_paths.txt", "crates/\ngames/\n");
    root
}

#[test]
fn a_source_folder_outside_the_scope_is_named_and_can_be_added() {
    let root = workspace_like("uncovered");
    let first = api::update_maps(&root);
    assert!(ok(&first), "{first}");
    // Before: the map holds crates and games only.
    assert_eq!(first.get("parseable_files"), Some(&Json::Int(4)), "{first}");
    let uncovered = first
        .get("scope")
        .and_then(|s| s.get("uncovered"))
        .and_then(|u| u.as_array())
        .map(|a| a.to_vec())
        .unwrap_or_default();
    assert_eq!(uncovered.len(), 1, "{first}");
    assert_eq!(text(&uncovered[0], "dir"), "tools");
    assert_eq!(uncovered[0].get("source_files"), Some(&Json::Int(3)));
    assert!(
        strings(&first, "warnings")
            .iter()
            .any(|w| w.contains("tools/") && w.contains("add-uncovered")),
        "{first}"
    );

    // A file there is not "no dependents": the answer says it is not in the map.
    let miss = api::load_dependents(&root, "tools/examen/src/cli.rs");
    assert!(!ok(&miss), "{miss}");
    assert_eq!(text(&miss, "error_type"), "NotInMap");
    let error = text(&miss, "error");
    assert!(
        error.contains("not in the map (scope: crates, games)"),
        "{error}"
    );
    assert!(error.contains("tools/"), "{error}");

    // One call adds the folder; the dependents are then real.
    let added = dispatch(
        "update_maps",
        &root,
        &[],
        &flags(&[("add-uncovered", "true"), ("quiet", "true")]),
    );
    assert!(ok(&added), "{added}");
    assert_eq!(strings(&added, "added_to_scope"), ["tools"]);
    assert_eq!(added.get("parseable_files"), Some(&Json::Int(7)), "{added}");
    let after = api::load_dependents(&root, "tools/examen/src/cli.rs");
    assert_eq!(
        strings(&after, "dependents"),
        ["tools/examen/src/gate.rs", "tools/examen/src/main.rs"],
        "{after}"
    );
    let list = fs::read_to_string(root.join("map_paths.txt")).unwrap();
    assert!(list.contains("tools/"), "{list}");
}

#[test]
fn a_fresh_init_of_a_workspace_includes_tools() {
    let root = workspace_like("init-tools");
    fs::remove_file(root.join("map_paths.txt")).unwrap();
    fs::remove_file(root.join("monitored_paths.txt")).unwrap();
    let init = dispatch("init", &root, &[], &flags(&[("layout", "root")]));
    assert!(ok(&init), "{init}");
    let list = fs::read_to_string(root.join("map_paths.txt")).unwrap();
    for dir in ["crates/", "games/", "tools/"] {
        assert!(list.lines().any(|l| l == dir), "{list}");
    }
}

#[test]
fn readers_build_the_map_on_first_use() {
    let root = scratch("first-use");
    write(&root, "src/a.py", "from src import b\n");
    write(&root, "src/b.py", "x = 1\n");
    write(&root, "map_paths.txt", "src/\n");
    // No update_maps anywhere: the first lookup builds the map and answers.
    let deps = api::load_dependents(&root, "src/b.py");
    assert!(ok(&deps), "{deps}");
    assert_eq!(strings(&deps, "dependents"), ["src/a.py"]);

    let root = scratch("first-use-cycles");
    write(&root, "src/a.py", "from src import b\n");
    write(&root, "src/b.py", "from src import a\n");
    write(&root, "map_paths.txt", "src/\n");
    let cycles = api::cycles(&root);
    assert!(ok(&cycles), "{cycles}");
    assert_eq!(cycles.get("count"), Some(&Json::Int(1)), "{cycles}");

    let root = scratch("first-use-list");
    write(&root, "src/a.py", "x = 1\n");
    write(&root, "map_paths.txt", "src/\n");
    let listed = api::list_paths(&root, "src");
    assert!(ok(&listed), "{listed}");
    assert_eq!(strings(&listed, "files"), ["src/a.py"]);
}

#[test]
fn a_map_that_cannot_be_built_is_an_error_with_the_call() {
    let root = scratch("unbuildable");
    write(&root, "src/a.py", "x = 1\n");
    write(&root, "map_paths.txt", "nowhere/\n");
    let deps = api::load_dependents(&root, "src/a.py");
    assert!(!ok(&deps), "{deps}");
    assert_eq!(text(&deps, "error_type"), "MapUnavailable");
    assert!(text(&deps, "error").contains("update-maps"), "{deps}");
    let list = api::list_paths(&root, "");
    assert!(!ok(&list), "{list}");
}

#[test]
fn a_path_outside_the_map_and_an_unrecorded_file_never_look_like_an_empty_answer() {
    let root = scratch("outside");
    write(&root, "src/a.py", "x = 1\n");
    write(&root, "other/z.py", "y = 2\n");
    write(&root, "map_paths.txt", "src/\n");
    assert!(ok(&api::update_maps(&root)));
    let miss = api::load_dependents(&root, "other/z.py");
    assert_eq!(text(&miss, "error_type"), "NotInMap", "{miss}");
    assert!(text(&miss, "error").contains("(scope: src)"), "{miss}");
    let deps = api::dependency_report(&root, "other/z.py", false);
    assert_eq!(text(&deps, "error_type"), "NotInMap", "{deps}");
    let nothing = api::list_paths(&root, "other");
    assert_eq!(text(&nothing, "error_type"), "NotInMap", "{nothing}");
    // A mapped file with no importers is a real, empty answer.
    let real = api::load_dependents(&root, "src/a.py");
    assert!(
        ok(&real) && strings(&real, "dependents").is_empty(),
        "{real}"
    );

    // why_file: no entry says so, and says what to do.
    let why = dispatch("why_file", &root, &["src/a.py".into()], &flags(&[]));
    assert!(ok(&why), "{why}");
    assert!(text(&why, "note").contains("journal is empty"), "{why}");
    let rec = api::record_change(&root, "src/a.py", "first edit");
    assert!(ok(&rec), "{rec}");
    let why = dispatch("why_file", &root, &["src/other.py".into()], &flags(&[]));
    assert!(
        text(&why, "note").contains("No reason is recorded"),
        "{why}"
    );
}

fn mcp_in(dir: &Path, envs: &[(&str, &str)], calls: &[(&str, Json)]) -> Vec<Json> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wikifier"));
    cmd.arg("mcp")
        .current_dir(dir)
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
        stdin
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n")
            .unwrap();
        for (i, (name, args)) in calls.iter().enumerate() {
            let msg = Json::obj(vec![
                ("jsonrpc", Json::String("2.0".into())),
                ("id", Json::Int(i as i64 + 2)),
                ("method", Json::String("tools/call".into())),
                (
                    "params",
                    Json::obj(vec![
                        ("name", Json::String((*name).into())),
                        ("arguments", args.clone()),
                    ]),
                ),
            ]);
            writeln!(stdin, "{msg}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.contains("\"id\""))
        .map(|l| jsonutil::parse(l).unwrap())
        .collect()
}

fn structured(reply: &Json) -> Json {
    reply
        .get("result")
        .and_then(|r| r.get("structuredContent"))
        .cloned()
        .unwrap_or_else(|| reply.clone())
}

#[test]
fn project_root_is_optional_and_a_wrong_one_says_what_was_used() {
    let root = scratch("mcp-root");
    write(&root, "src/a.py", "from src import b\n");
    write(&root, "src/b.py", "x = 1\n");
    write(&root, "map_paths.txt", "src/\n");
    let file = Json::String("src/b.py".into());
    let got = mcp_in(
        &root,
        &[],
        &[
            ("get_dependents", Json::obj(vec![("file", file.clone())])),
            (
                "get_dependents",
                Json::obj(vec![
                    ("project_root", Json::String(String::new())),
                    ("file", file.clone()),
                ]),
            ),
            (
                "get_dependents",
                Json::obj(vec![
                    ("project_root", Json::String("/no/such/dir".into())),
                    ("file", file),
                ]),
            ),
        ],
    );
    // No project_root: the server's working directory is used and the map builds itself.
    assert_eq!(strings(&structured(&got[1]), "dependents"), ["src/a.py"]);
    for (i, shown, kind) in [
        (2, "\"\"", "InvalidProjectRoot"),
        (3, "/no/such/dir", "ProjectRootError"),
    ] {
        let reply = structured(&got[i]);
        assert_eq!(text(&reply, "error_type"), kind, "{reply}");
        let error = text(&reply, "error");
        assert!(error.contains("the project_root argument"), "{error}");
        assert!(error.contains(shown), "{error}");
    }
    // The schema no longer requires it and says so; read tools are marked read-only.
    let tools = got[0]
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(|t| t.as_array())
        .unwrap();
    let writers = [
        "record_change",
        "record_changes",
        "record_deletion",
        "mark_green",
        "heal_stubs",
        "update_maps",
        "check_changes",
        "seed_source_content_hashes",
        "session_bootstrap",
        "get_project_status",
    ];
    for tool in tools {
        let name = text(tool, "name");
        let schema = tool.get("inputSchema").unwrap();
        let required = schema.get("required").and_then(|r| r.as_array()).unwrap();
        assert!(
            required.iter().all(|r| r.as_str() != Some("project_root")),
            "{name}"
        );
        let prop = schema
            .get("properties")
            .unwrap()
            .get("project_root")
            .unwrap();
        assert!(text(prop, "description").contains("Optional"), "{name}");
        let read_only = tool
            .get("annotations")
            .and_then(|a| a.get("readOnlyHint"))
            .and_then(|v| v.as_bool())
            == Some(true);
        assert_eq!(read_only, !writers.contains(&name.as_str()), "{name}");
    }
    let find = |n: &str| tools.iter().find(|t| text(t, "name") == n).unwrap().clone();
    assert!(text(&find("get_dependents"), "description")
        .starts_with("Who breaks if I change this file"));
    assert!(text(&find("why_file"), "description").starts_with("Why was this file changed"));
    assert!(text(&find("record_changes"), "description").contains("At a merge"));
}

#[test]
fn ready_says_empty_then_ready_then_names_the_folder_left_out() {
    let root = workspace_like("ready");
    let run = |envs: &[(&str, &str)]| -> Json {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wikifier"));
        cmd.args(["ready", "--json"])
            .current_dir(&root)
            .env_remove("WIKIFIER_TOOLS")
            .env_remove("WIKIFIER_DISABLE")
            .env_remove("MEM_HARNESS")
            .env_remove("MEM_HARNESS_TOOL_PREFIX");
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success());
        let line = String::from_utf8_lossy(&out.stdout).to_string();
        assert_eq!(line.trim().lines().count(), 1, "{line}");
        jsonutil::parse(line.trim()).unwrap()
    };
    let harness_env = [
        ("MEM_HARNESS", "1"),
        ("MEM_HARNESS_TOOL_PREFIX", "wikifier_"),
    ];
    let empty = run(&[]);
    assert_eq!(text(&empty, "state"), "empty", "{empty}");
    assert_eq!(empty.get("ready"), Some(&Json::Bool(false)));
    assert_eq!(text(&empty, "tool"), "wikifier");
    assert!(text(&empty, "summary").len() < 160, "{empty}");
    assert_eq!(text(&empty, "fix"), "`wikifier update-maps`");
    let harness = run(&harness_env);
    assert_eq!(text(&harness, "fix"), "wikifier_update_maps");

    assert!(ok(&api::update_maps(&root)));
    let built = run(&harness_env);
    assert_eq!(text(&built, "state"), "ready", "{built}");
    let summary = text(&built, "summary");
    assert!(summary.contains("4 files mapped"), "{summary}");
    assert!(summary.contains("tools/ (3 files)"), "{summary}");
    assert!(
        text(&built, "fix").starts_with("wikifier_update_maps {"),
        "{built}"
    );

    fs::write(root.join("map_paths.txt"), "crates/\nnowhere/\n").unwrap();
    let damaged = run(&[]);
    assert_eq!(text(&damaged, "state"), "damaged", "{damaged}");
    assert!(text(&damaged, "summary").contains("nowhere"));
}

/// At a merge: one call records every file of the range with the commits' subjects.
#[test]
fn record_changes_at_a_merge_uses_the_commit_subjects() {
    let root = scratch("merge");
    git(&root, &["init", "-q", "-b", "main"]);
    write(
        &root,
        ".gitignore",
        ".wikifier_staging/\nfile_health.*\nlibrary.md\npending_updates.md\njournal/\n",
    );
    write(&root, "src/a.py", "x = 1\n");
    write(&root, "src/b.py", "y = 1\n");
    write(&root, "map_paths.txt", "src/\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "base"]);
    git(&root, &["checkout", "-q", "-b", "lane"]);
    write(&root, "src/a.py", "x = 2\n");
    git(&root, &["commit", "-qam", "Lane: raise x for the new gate"]);
    write(&root, "src/a.py", "x = 3\n");
    write(&root, "src/c.py", "z = 1\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "Lane: add c and tune x"]);
    git(&root, &["checkout", "-q", "main"]);
    git(
        &root,
        &["merge", "-q", "--no-ff", "lane", "-m", "Merge lane"],
    );

    let range = "HEAD~1..HEAD";
    let dry = dispatch(
        "record_changes",
        &root,
        &[],
        &flags(&[
            ("since", range),
            ("from-commits", "true"),
            ("dry-run", "true"),
        ]),
    );
    assert!(ok(&dry), "{dry}");
    assert_eq!(strings(&dry, "files"), ["src/a.py", "src/c.py"], "{dry}");

    // Without from_commits the same range still asks for reasons.
    let bare = dispatch(
        "record_changes",
        &root,
        &[],
        &flags(&[("since", range), ("dry-run", "true")]),
    );
    assert_eq!(text(&bare, "error_type"), "MissingReasons", "{bare}");

    let done = dispatch(
        "record_changes",
        &root,
        &[],
        &flags(&[("since", range), ("from-commits", "true")]),
    );
    assert!(ok(&done), "{done}");
    assert_eq!(done.get("recorded"), Some(&Json::Int(2)), "{done}");
    let why = dispatch("why_file", &root, &["src/a.py".into()], &flags(&[]));
    let reasons: Vec<String> = why
        .get("entries")
        .and_then(|e| e.as_array())
        .unwrap()
        .iter()
        .map(|e| text(e, "reason"))
        .collect();
    assert_eq!(
        reasons,
        ["Lane: raise x for the new gate; Lane: add c and tune x"],
        "{why}"
    );
    // The untouched file is not recorded.
    let none = dispatch("why_file", &root, &["src/b.py".into()], &flags(&[]));
    assert!(none
        .get("entries")
        .and_then(|e| e.as_array())
        .unwrap()
        .is_empty());
}

/// A worktree made by `git worktree add`, a branch that adds one import and deletes a file.
#[test]
fn a_real_git_worktree_overlay_sees_an_added_import_and_a_deleted_file() {
    let main = scratch("realwt").join("main");
    fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    write(
        &main,
        ".gitignore",
        ".wikifier_staging/\nfile_health.*\nlibrary.md\npending_updates.md\njournal/\n",
    );
    write(
        &main,
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    );
    write(&main, "map_paths.txt", "src/\n");
    write(&main, "monitored_paths.txt", "src/\n");
    write(
        &main,
        "src/lib.rs",
        "pub mod core;\npub mod a;\npub mod b;\npub mod c;\n",
    );
    write(&main, "src/core.rs", "pub struct Camera;\n");
    write(&main, "src/a.rs", "use crate::core::Camera;\n");
    write(&main, "src/b.rs", "use crate::core::Camera;\n");
    write(&main, "src/c.rs", "pub fn c() {}\n");
    git(&main, &["add", "-A"]);
    git(&main, &["commit", "-qm", "base"]);
    assert!(ok(&api::update_maps(&main)));
    let tree = main.parent().unwrap().join("lane");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "lane",
            tree.to_str().unwrap(),
        ],
    );
    let tree = clean(fs::canonicalize(&tree).unwrap());
    // The branch: c.rs starts importing core.rs (one import added), b.rs is deleted.
    write(
        &tree,
        "src/c.rs",
        "use crate::core::Camera;\npub fn c() {}\n",
    );
    write(
        &tree,
        "src/lib.rs",
        "pub mod core;\npub mod a;\npub mod c;\n",
    );
    fs::remove_file(tree.join("src/b.rs")).unwrap();

    let wt = tree.display().to_string();
    let plain = dispatch(
        "get_dependents",
        &main,
        &["src/core.rs".into()],
        &flags(&[]),
    );
    assert_eq!(
        strings(&plain, "dependents"),
        ["src/a.rs", "src/b.rs", "src/lib.rs"],
        "{plain}"
    );
    let over = dispatch(
        "get_dependents",
        &main,
        &["src/core.rs".into()],
        &flags(&[("worktree_root", &wt)]),
    );
    assert!(ok(&over), "{over}");
    assert_eq!(
        strings(&over, "dependents"),
        ["src/a.rs", "src/c.rs", "src/lib.rs"],
        "{over}"
    );
    let gone = dispatch(
        "get_dependents",
        &main,
        &["src/b.rs".into()],
        &flags(&[("worktree_root", &wt)]),
    );
    assert!(!ok(&gone), "a deleted file is not an empty answer: {gone}");
    assert_eq!(text(&gone, "error_type"), "FileNotFound", "{gone}");
    // Main is unchanged afterwards.
    let again = dispatch(
        "get_dependents",
        &main,
        &["src/core.rs".into()],
        &flags(&[]),
    );
    assert_eq!(again.to_string(), plain.to_string());
}

/// C3: under the harness a hint names the tool with its prefix; plain MCP names it bare.
#[test]
fn hints_carry_the_harness_prefix() {
    let root = scratch("hints");
    write(&root, "src/a.py", "x = 1\n");
    write(&root, "map_paths.txt", "src/\n");
    let why = |envs: &[(&str, &str)]| -> String {
        let got = mcp_in(
            &root,
            envs,
            &[(
                "why_file",
                Json::obj(vec![("file", Json::String("src/a.py".into()))]),
            )],
        );
        text(&structured(&got[1]), "note")
    };
    let on = why(&[
        ("MEM_HARNESS", "1"),
        ("MEM_HARNESS_TOOL_PREFIX", "wikifier_"),
    ]);
    assert!(on.contains("wikifier_record_changes {"), "{on}");
    let plain = why(&[]);
    assert!(plain.contains("with record_changes {"), "{plain}");
}
