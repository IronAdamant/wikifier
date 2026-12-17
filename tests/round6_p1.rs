//! Regression tests for every Pass 1 adversarial review finding.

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
    let dir = std::env::temp_dir().join(format!("wk-r6p1-{name}-{n}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    clean(dir.canonicalize().unwrap())
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn ok(v: &Json) -> bool {
    v.get("success").and_then(|b| b.as_bool()) == Some(true)
}

fn text(v: &Json, key: &str) -> String {
    v.get(key)
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string()
}

fn strings(v: Option<&Json>) -> Vec<String> {
    v.and_then(|a| a.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn flags(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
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

fn mcp_call(cwd: &Path, name: &str, args: Json) -> Json {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wikifier"));
    cmd.arg("mcp")
        .current_dir(cwd)
        .env_remove("WIKIFIER_TOOLS")
        .env_remove("WIKIFIER_DISABLE")
        .env_remove("WIKIFIER_PROJECT_ROOT")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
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
fn hot_files_refuses_dash_base_and_unknown_ref_and_filters_directory() {
    let root = scratch("hot-sec");
    write(&root, "src/shared.rs", "// base\n");
    write(&root, "other/shared.rs", "// base\n");
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "base"]);
    for b in ["lane-1", "lane-2"] {
        git(&root, &["checkout", "-q", "-b", b, "main"]);
        write(&root, "src/shared.rs", &format!("// {b}\n"));
        write(&root, "other/shared.rs", &format!("// {b}\n"));
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", b]);
    }
    git(&root, &["checkout", "-q", "main"]);

    // Finding 1: flag injection via `--output=...` must be refused and write nothing.
    let pwn = root.join("pwn_out");
    let inj = format!("--output={}", pwn.display());
    let bad = dispatch("hot-files", &root, &[], &flags(&[("base", &inj)]));
    assert!(!ok(&bad), "{bad}");
    assert_eq!(text(&bad, "error_type"), "InvalidArguments");
    assert!(!pwn.exists(), "flag injection created a file");
    assert!(
        !root.join("pwn_out...lane-1").exists(),
        "flag injection created a branch output file"
    );

    // Finding 6a: unknown base ref returns InvalidRef.
    let missing = dispatch("hot-files", &root, &[], &flags(&[("base", "nonexistent")]));
    assert!(!ok(&missing), "{missing}");
    assert_eq!(text(&missing, "error_type"), "InvalidRef");

    // Finding 6b: `directory` filters hot_files.
    let filtered = dispatch("hot-files", &root, &[], &flags(&[("directory", "src")]));
    assert!(ok(&filtered), "{filtered}");
    let files: Vec<String> = filtered
        .get("hot_files")
        .and_then(|v| v.as_array())
        .unwrap()
        .iter()
        .map(|h| text(h, "file"))
        .collect();
    assert_eq!(files, ["src/shared.rs"], "{filtered}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn root_layout_with_tracked_docs_stays_clean_on_read_lookup() {
    let root = scratch("tracked-docs");
    write(&root, "src/lib.rs", "pub mod a;\n");
    write(&root, "src/a.rs", "pub fn f() {}\n");
    write(&root, "map_paths.txt", "src/\n");
    write(&root, "library.md", "# tracked library\n");
    write(&root, "index.html", "<html>custom</html>\n");
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "start"]);

    let deps = dispatch("dependents", &root, &["src/a.rs".to_string()], &flags(&[]));
    assert!(ok(&deps), "{deps}");
    assert_eq!(strings(deps.get("dependents")), ["src/lib.rs"], "{deps}");
    assert!(
        git(&root, &["status", "--porcelain"]).trim().is_empty(),
        "read lookup dirtied tree: {}",
        git(&root, &["status", "--porcelain"])
    );
    assert_eq!(
        fs::read_to_string(root.join("library.md")).unwrap(),
        "# tracked library\n"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn linked_worktree_freshness_and_diverged_reset_head() {
    let main_repo = scratch("wt-main");
    write(&main_repo, "src/lib.rs", "pub mod a;\n");
    write(&main_repo, "src/a.rs", "pub fn f() {}\n");
    git(&main_repo, &["init", "-q", "-b", "main"]);
    git(&main_repo, &["add", "."]);
    git(&main_repo, &["commit", "-q", "-m", "start"]);

    let wt = main_repo.parent().unwrap().join(format!(
        "{}-linked",
        main_repo.file_name().unwrap().to_string_lossy()
    ));
    let _ = fs::remove_dir_all(&wt);
    git(
        &main_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "lane",
            &wt.display().to_string(),
        ],
    );
    assert!(
        wt.join(".git").is_file(),
        "expected linked worktree .git file"
    );

    assert!(ok(&dispatch("init", &wt, &[], &flags(&[]))));
    assert!(ok(&api::update_maps(&wt)));
    let r0 = wikifier::ready::ready(&wt);
    assert_eq!(r0.get("behind_commits"), Some(&Json::Int(0)), "{r0}");

    write(&wt, "src/b.rs", "use crate::a::f;\npub fn g() { f(); }\n");
    git(&wt, &["add", "src/b.rs"]);
    git(&wt, &["commit", "-q", "-m", "c1"]);
    write(&wt, "src/c.rs", "use crate::a::f;\npub fn h() { f(); }\n");
    git(&wt, &["add", "src/c.rs"]);
    git(&wt, &["commit", "-q", "-m", "c2"]);

    let r2 = wikifier::ready::ready(&wt);
    assert_eq!(r2.get("behind_commits"), Some(&Json::Int(2)), "{r2}");

    // Read lookup in linked worktree must refresh and reset behind_commits to 0.
    let deps = dispatch("dependents", &wt, &["src/a.rs".to_string()], &flags(&[]));
    assert!(ok(&deps), "{deps}");
    assert!(deps.get("map_refreshed").is_some(), "{deps}");
    let r_after = wikifier::ready::ready(&wt);
    assert_eq!(
        r_after.get("behind_commits"),
        Some(&Json::Int(0)),
        "linked worktree stayed behind after refresh: {r_after}"
    );

    // Finding 8: diverged/rewound HEAD (`git reset --hard HEAD~1`) must not report 0.
    git(&wt, &["reset", "--hard", "-q", "HEAD~1"]);
    let r_reset = wikifier::ready::ready(&wt);
    assert_eq!(
        r_reset.get("behind_commits"),
        Some(&Json::Null),
        "reset HEAD should report null behind_commits, not 0: {r_reset}"
    );
    let _ = fs::remove_dir_all(&wt);
    let _ = fs::remove_dir_all(&main_repo);
}

#[test]
fn excludes_live_invalidation_root_files_and_gitignore() {
    let root = scratch("scope-edge");
    write(&root, "build.rs", "fn main() {}\n");
    write(&root, "crates/a/src/lib.rs", "pub fn f() {}\n");
    write(&root, "tools/x/src/main.rs", "fn main() {}\n");
    write(&root, "services/api/main.py", "x = 1\n");
    write(&root, "services/web/main.py", "y = 2\n");
    write(&root, ".gitignore", "tools/gitignored_sub/\n");
    write(&root, "map_paths.txt", "crates/\n");
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "start"]);
    // Git-ignored source inside a tracked folder.
    write(&root, "tools/gitignored_sub/gen.rs", "pub fn g() {}\n");

    let first = api::update_maps(&root);
    assert!(ok(&first), "{first}");
    let all = wikifier::cache::all_paths(&root);
    assert!(
        all.iter().any(|p| p == "build.rs"),
        "root build.rs missing: {all:?}"
    );
    assert!(
        !all.iter().any(|p| p.contains("gitignored_sub")),
        "gitignored subdir was mapped: {all:?}"
    );

    // Live process SEEN cache must invalidate when exclude_patterns.txt changes,
    // and must honor trailing `/` (`tools/`) and subpath (`services/api`).
    write(&root, "exclude_patterns.txt", "tools/\nservices/api\n");
    let second = api::update_maps(&root);
    assert!(ok(&second), "{second}");
    let scope = second.get("scope").unwrap();
    assert!(
        !strings(scope.get("prefixes")).contains(&"tools".to_string()),
        "trailing-slash tools/ was not excluded: {second}"
    );
    let all2 = wikifier::cache::all_paths(&root);
    assert!(
        !all2.iter().any(|p| p.starts_with("services/api/")),
        "subpath services/api was not excluded: {all2:?}"
    );
    assert!(
        all2.iter().any(|p| p == "services/web/main.py"),
        "sibling services/web should stay mapped: {all2:?}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cli_container_routing_and_two_repo_parent_absolute_path() {
    // 3-project container: CLI dispatch routes `proj_a/src/core.rs`.
    let container = scratch("cli-container");
    for name in ["proj_a", "proj_b", "proj_c"] {
        let p = container.join(name);
        write(&p, "src/main.rs", "mod core;\nfn main() { core::go(); }\n");
        write(&p, "src/core.rs", "pub fn go() {}\n");
        git(&p, &["init", "-q"]);
        git(&p, &["add", "."]);
        git(&p, &["commit", "-q", "-m", "start"]);
    }
    let deps = dispatch(
        "dependents",
        &container,
        &["proj_a/src/core.rs".to_string()],
        &flags(&[]),
    );
    assert!(ok(&deps), "{deps}");
    assert_eq!(strings(deps.get("dependents")), ["src/main.rs"], "{deps}");

    // 2-repo parent folder (not a 3-repo container): MCP with absolute path into child repo.
    let parent = scratch("two-parent");
    for name in ["repo_one", "repo_two"] {
        let p = parent.join(name);
        write(&p, "src/main.rs", "mod core;\nfn main() { core::go(); }\n");
        write(&p, "src/core.rs", "pub fn go() {}\n");
        git(&p, &["init", "-q"]);
        git(&p, &["add", "."]);
        git(&p, &["commit", "-q", "-m", "start"]);
    }
    let abs = parent.join("repo_one/src/core.rs").display().to_string();
    let reply = mcp_call(
        &parent,
        "get_dependents",
        Json::obj(vec![("file", Json::String(abs.clone()))]),
    );
    assert!(ok(&reply), "{reply}");
    assert_eq!(strings(reply.get("dependents")), ["src/main.rs"], "{reply}");
    // CLI parity for 2-repo parent absolute path.
    let cli_rep = dispatch("dependents", &parent, &[abs], &flags(&[]));
    assert!(ok(&cli_rep), "{cli_rep}");
    assert_eq!(
        strings(cli_rep.get("dependents")),
        ["src/main.rs"],
        "{cli_rep}"
    );
    let _ = fs::remove_dir_all(&container);
    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn git_ignored_set_handles_thousands_of_paths_without_pipe_deadlock() {
    let root = scratch("pipe-deadlock");
    write(&root, "src/lib.rs", "pub fn ok() {}\n");
    write(&root, ".gitignore", "src/gen_ignored/\n");
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "start"]);

    // Create 3,000 ignored files with ~100-byte paths (>300 KB stdin & stdout) to exceed OS pipe buffers.
    let gen_dir = root.join("src/gen_ignored/deep_nested_segment_for_pipe_buffer_pressure");
    fs::create_dir_all(&gen_dir).unwrap();
    for i in 0..3000 {
        let name = format!("generated_module_file_number_{i:05}_padding_bytes.rs");
        fs::write(gen_dir.join(name), "pub fn g() {}\n").unwrap();
    }

    let built = api::update_maps(&root);
    assert!(ok(&built), "{built}");
    let all = wikifier::cache::all_paths(&root);
    assert_eq!(all, ["src/lib.rs"], "ignored files leaked or hung");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn exclude_patterns_same_size_same_tick_edit_invalidates_cache() {
    let root = scratch("same-tick-ex");
    write(&root, "crates/a.rs", "pub fn a() {}\n");
    write(&root, "alpha/x.rs", "pub fn x() {}\n");
    write(&root, "bravo/y.rs", "pub fn y() {}\n");
    write(&root, "map_paths.txt", "crates/\n");
    write(&root, "exclude_patterns.txt", "alpha\n");
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "start"]);

    let first = api::update_maps(&root);
    assert!(ok(&first), "{first}");
    assert_eq!(
        strings(first.get("scope").unwrap().get("prefixes")),
        ["crates", "bravo"]
    );

    // Same byte length (`bravo\n` == `alpha\n`), potentially same filesystem mtime tick.
    write(&root, "exclude_patterns.txt", "bravo\n");
    let second = api::update_maps(&root);
    assert!(ok(&second), "{second}");
    assert_eq!(
        strings(second.get("scope").unwrap().get("prefixes")),
        ["crates", "alpha"]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cli_hot_files_flag_eq_and_dash_base_and_dot_slash_directory() {
    let root = scratch("cli-hot-flags");
    write(&root, "src/shared.rs", "// base\n");
    write(&root, "other/shared.rs", "// base\n");
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "base"]);
    for b in ["lane-1", "lane-2"] {
        git(&root, &["checkout", "-q", "-b", b, "main"]);
        write(&root, "src/shared.rs", &format!("// {b}\n"));
        write(&root, "other/shared.rs", &format!("// {b}\n"));
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", b]);
    }
    git(&root, &["checkout", "-q", "main"]);

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_wikifier"))
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap()
    };

    let pwn = root.join("cli_pwn");
    let inj = format!("--output={}", pwn.display());
    for bad_args in [
        vec!["hot-files", "--base", &inj, "--json"],
        vec!["hot-files", "--base", "-o", "--json"],
        vec!["hot-files", "--base=nonexistent", "--json"],
        vec!["hot-files", "--base"],
    ] {
        let out = run(&bad_args);
        assert!(
            !out.status.success(),
            "{bad_args:?} must fail: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
    assert!(!pwn.exists(), "CLI --base flag injection created a file");

    let dot_src = run(&["hot-files", "--directory=./src", "--json"]);
    assert!(dot_src.status.success());
    let body = jsonutil::parse(&String::from_utf8_lossy(&dot_src.stdout)).unwrap();
    let files: Vec<String> = body
        .get("hot_files")
        .and_then(|v| v.as_array())
        .unwrap()
        .iter()
        .map(|h| text(h, "file"))
        .collect();
    assert_eq!(files, ["src/shared.rs"], "{body}");

    let dot_all = run(&["hot-files", "--directory=.", "--json"]);
    assert!(dot_all.status.success());
    let body_all = jsonutil::parse(&String::from_utf8_lossy(&dot_all.stdout)).unwrap();
    assert_eq!(body_all.get("hot_files_total"), Some(&Json::Int(2)));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rust_path_attr_resolves_inline_and_multiline_mod_edges() {
    let root = scratch("rust-path-attr");
    write(
        &root,
        "src/lib.rs",
        "#[path = \"../tools/helper.rs\"] pub mod helper;\n\
         #[path = \"../tools/other.rs\"]\n\
         #[allow(dead_code)]\n\
         mod other;\n\
         #[path = \"../../../outside.rs\"]\n\
         mod escaped;\n",
    );
    write(&root, "tools/helper.rs", "pub fn help() {}\n");
    write(&root, "tools/other.rs", "pub fn other() {}\n");
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "start"]);

    let deps1 = api::load_dependents(&root, "tools/helper.rs");
    assert!(ok(&deps1), "{deps1}");
    assert_eq!(strings(deps1.get("dependents")), ["src/lib.rs"], "{deps1}");

    let deps2 = api::load_dependents(&root, "tools/other.rs");
    assert!(ok(&deps2), "{deps2}");
    assert_eq!(strings(deps2.get("dependents")), ["src/lib.rs"], "{deps2}");
    let _ = fs::remove_dir_all(&root);
}
