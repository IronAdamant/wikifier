//! 5.7.1: a lookup never writes outside `.wikifier_staging/`. A read tool that builds the
//! map on first use keeps the graph in the cache and leaves the project root alone; only
//! `update_maps` (and `init`) write `library.md`, `file_health.*` and the rest.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use wikifier::jsonutil::{self, Json};

fn scratch(name: &str) -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("wk-571-{name}-{n}"));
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
        .arg("-C")
        .arg(root)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// A fresh git repository that has never seen Wikifier: three Rust files, committed.
fn fresh_repo(name: &str) -> PathBuf {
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
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "init"]);
    root
}

/// Every file and directory in the project outside `.git` (and outside `.wikifier_staging`
/// when `include_staging` is false — for un-opted-in `#153` checks we pass `true` so not
/// even `.wikifier_staging` may be created).
fn snapshot(root: &Path, include_staging: bool) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, include_staging: bool, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if rel == ".git" || (!include_staging && rel == ".wikifier_staging") {
                continue;
            }
            if path.is_dir() {
                out.insert(format!("{rel}/"), Vec::new());
                walk(root, &path, include_staging, out);
            } else {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, include_staging, &mut out);
    out
}

fn porcelain(root: &Path) -> Vec<String> {
    git(
        root,
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored",
        ],
    )
    .lines()
    .map(str::to_string)
    .collect()
}

fn mcp(dir: &Path, envs: &[(&str, &str)], calls: &[(&str, Json)]) -> Vec<Json> {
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

fn args(pairs: &[(&str, &str)]) -> Json {
    Json::obj(
        pairs
            .iter()
            .map(|(k, v)| (*k, Json::String((*v).into())))
            .collect(),
    )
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

fn succeeded(body: &Json) -> bool {
    body.get("success").and_then(|v| v.as_bool()) == Some(true)
}

#[test]
fn each_first_use_reader_leaves_the_project_root_alone() {
    let calls: Vec<(&str, Json)> = vec![
        ("get_dependents", args(&[("file", "src/model.rs")])),
        ("get_dependencies", args(&[("file", "src/util.rs")])),
        ("get_cycles", args(&[])),
        ("list_paths", args(&[])),
        ("prepare_edit", args(&[("file", "src/util.rs")])),
    ];
    for (name, call) in calls {
        let root = fresh_repo(&format!("first-{name}"));
        let before = snapshot(&root, true);
        let reply = mcp(&root, &[], &[(name, call)]);
        let body = structured(&reply[0]);
        assert!(succeeded(&body), "{name}: {body}");
        assert!(
            body.to_string().contains("lookups only"),
            "{name} should say the map was built for lookups only: {body}"
        );
        assert_eq!(porcelain(&root), Vec::<String>::new(), "{name}");
        assert_eq!(snapshot(&root, true), before, "{name} changed the project");
        assert!(
            !root.join(".wikifier_staging").exists(),
            "{name}: must not create .wikifier_staging on un-opted-in repo"
        );
        assert!(
            !root.join(".wikifier").exists(),
            "{name}: must not create .wikifier on un-opted-in repo"
        );
    }
}

#[test]
fn lookups_after_the_implicit_build_match_those_after_update_maps() {
    let lookup = fresh_repo("equal-lookup");
    let explicit = fresh_repo("equal-explicit");
    let calls = || {
        vec![
            ("get_dependents", args(&[("file", "src/model.rs")])),
            ("get_dependencies", args(&[("file", "src/main.rs")])),
            ("get_cycles", args(&[])),
        ]
    };
    mcp(&explicit, &[], &[("update_maps", args(&[]))]);
    let a = mcp(&lookup, &[], &calls());
    let b = mcp(&explicit, &[], &calls());
    let (da, db) = (structured(&a[0]), structured(&b[0]));
    assert_eq!(
        strings(&da, "dependents"),
        ["src/main.rs", "src/util.rs"],
        "{da}"
    );
    assert_eq!(strings(&da, "dependents"), strings(&db, "dependents"));
    let (ia, ib) = (structured(&a[1]), structured(&b[1]));
    assert_eq!(ia.get("internal"), ib.get("internal"), "{ia} {ib}");
    assert!(ia.to_string().contains("src/util.rs"), "{ia}");
    assert_eq!(
        structured(&a[2]).get("count"),
        structured(&b[2]).get("count")
    );
}

#[test]
fn update_maps_after_a_lookup_only_build_writes_the_documents() {
    let root = fresh_repo("then-update");
    mcp(
        &root,
        &[],
        &[("get_dependents", args(&[("file", "src/model.rs")]))],
    );
    assert!(!root.join("library.md").exists());
    let reply = mcp(&root, &[], &[("update_maps", args(&[]))]);
    let body = structured(&reply[0]);
    assert!(succeeded(&body), "{body}");
    for name in ["library.md", "file_health.md", "file_health.json"] {
        assert!(
            root.join(name).is_file(),
            "{name} missing after update_maps"
        );
    }
    let lib = fs::read_to_string(root.join("library.md")).unwrap();
    assert!(lib.contains("src/util.rs"), "{lib}");
}

#[test]
fn a_lookup_in_an_opted_in_project_keeps_the_documents_current_as_before() {
    let root = fresh_repo("opted-in");
    mcp(&root, &[], &[("update_maps", args(&[]))]);
    assert!(root.join("library.md").is_file());
    // A new file the map has not seen: a lookup naming it refreshes the map and, because
    // the project already has its documents, refreshes them too (the 5.7.0 behaviour).
    write(
        &root,
        "src/extra.rs",
        "use crate::model::M;\npub fn g(_: M) {}\n",
    );
    let reply = mcp(
        &root,
        &[],
        &[("get_dependencies", args(&[("file", "src/extra.rs")]))],
    );
    let body = structured(&reply[0]);
    assert!(succeeded(&body), "{body}");
    assert!(!body.to_string().contains("lookups only"), "{body}");
    let lib = fs::read_to_string(root.join("library.md")).unwrap();
    assert!(lib.contains("src/extra.rs"), "{lib}");
}

#[test]
fn the_hint_names_update_maps_with_the_harness_prefix() {
    let root = fresh_repo("prefix");
    let reply = mcp(
        &root,
        &[
            ("MEM_HARNESS", "1"),
            ("MEM_HARNESS_TOOL_PREFIX", "wikifier_"),
        ],
        &[("get_cycles", args(&[]))],
    );
    let text = structured(&reply[0]).to_string();
    assert!(text.contains("wikifier_update_maps"), "{text}");
}

#[test]
fn ready_tells_lookup_only_from_documents_written() {
    let root = fresh_repo("ready");
    mcp(&root, &[], &[("list_paths", args(&[]))]);
    let run = |root: &Path| {
        let out = Command::new(env!("CARGO_BIN_EXE_wikifier"))
            .args(["ready", "--json"])
            .current_dir(root)
            .output()
            .unwrap();
        let line = String::from_utf8_lossy(&out.stdout).to_string();
        assert_eq!(line.trim().lines().count(), 1, "{line}");
        let value = jsonutil::parse(line.trim()).unwrap();
        value
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap()
            .to_string()
    };
    let summary = run(&root);
    assert!(
        !root.join(".wikifier_staging").exists(),
        "list_paths on un-opted-in repo must not create .wikifier_staging"
    );
    assert!(summary.contains("lookups run in memory"), "{summary}");
    mcp(&root, &[], &[("update_maps", args(&[]))]);
    let summary = run(&root);
    assert!(summary.contains("documents written"), "{summary}");
}

/// Every tool marked `readOnlyHint` leaves the project's files as they were, on a project
/// that has never used Wikifier and again on one that has.
#[test]
fn every_read_only_tool_leaves_the_project_unchanged() {
    for opted_in in [false, true] {
        for name in wikifier::mcp::READ_ONLY_TOOLS {
            let root = fresh_repo(&format!("walk-{name}-{opted_in}"));
            if opted_in {
                mcp(&root, &[], &[("update_maps", args(&[]))]);
                git(&root, &["add", "-A"]);
                git(&root, &["commit", "-q", "-m", "docs"]);
            }
            let before = snapshot(&root, !opted_in);
            let call = args(&[("file", "src/util.rs"), ("query", "x")]);
            let reply = mcp(&root, &[], &[(name, call)]);
            assert_eq!(reply.len(), 1, "{name}");
            assert_eq!(
                snapshot(&root, !opted_in),
                before,
                "{name} (opted in: {opted_in}) changed the project"
            );
            if !opted_in {
                assert_eq!(porcelain(&root), Vec::<String>::new(), "{name}");
            }
        }
    }
}
