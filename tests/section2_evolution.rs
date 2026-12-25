//! Section 2 evolution end-to-end tests for Wikifier v5.10.0:
//! - 2.5.1 + Bonus #12: durability-split `contained` layout (`.git/info/exclude` ONLY
//!   `/.wikifier/staging/`), `#153` zero-file un-opted-in reads, universal `--no-optional-locks`.
//! - 2.5.2 + Bonus #10-#11: hardened `heal_stubs`, identifier-boundary `wiki_verdict`,
//!   Go/C/C++/C#/Java public-symbol extractors, `verify_wikis` `#188` table-pipe check,
//!   cross-wiki Jaccard duplication, optional `#18` 6-entropy-vector summary, and `GLOSSARY.md`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use wikifier::api::{self, dispatch};
use wikifier::jsonutil::{self, Json};

fn scratch(name: &str) -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("wk-s2-{name}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn git_out(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .arg("--no-optional-locks")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(root)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .unwrap()
}

fn git_ok(root: &Path, args: &[&str]) -> String {
    let out = git_out(root, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn flags(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn ok(v: &Json) -> bool {
    v.get("success").and_then(|s| s.as_bool()) == Some(true)
}

fn int_field(v: &Json, key: &str) -> i64 {
    match v.get(key) {
        Some(Json::Int(n)) => *n,
        _ => -1,
    }
}

fn walk_tree(root: &Path) -> Vec<String> {
    fn rec(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if rel == ".git" {
                continue;
            }
            if path.is_dir() {
                out.push(format!("{rel}/"));
                rec(root, &path, out);
            } else {
                out.push(rel);
            }
        }
    }
    let mut out = Vec::new();
    rec(root, root, &mut out);
    out.sort();
    out
}

#[test]
fn contained_init_excludes_state_in_git_info_exclude_and_keeps_tree_clean() {
    let root = scratch("clean-exclude");
    git_ok(&root, &["init", "-q"]);
    write(&root, ".gitignore", "*.tmp\n");
    write(&root, "src/lib.rs", "pub fn alpha() -> i32 { 1 }\n");
    write(&root, "src/lib.rs.wiki.md", "Documents `alpha`.\n");
    git_ok(
        &root,
        &["add", ".gitignore", "src/lib.rs", "src/lib.rs.wiki.md"],
    );
    git_ok(&root, &["commit", "-q", "-m", "start"]);

    let init = dispatch("init", &root, &[], &BTreeMap::new());
    assert!(ok(&init), "{init}");
    assert_eq!(
        fs::read_to_string(root.join(".gitignore")).unwrap(),
        "*.tmp\n",
        ".gitignore must not be modified in contained layout"
    );
    let exclude = fs::read_to_string(root.join(".git/info/exclude")).unwrap();
    assert!(exclude.contains("/.wikifier/"), "{exclude}");
    assert!(
        git_ok(&root, &["status", "--porcelain"]).trim().is_empty(),
        "init must leave git status clean"
    );

    assert!(ok(&api::update_maps(&root)));
    assert!(
        git_ok(&root, &["status", "--porcelain"]).trim().is_empty(),
        "update-maps must leave git status clean"
    );
    assert!(ok(&api::record_change(
        &root,
        "src/lib.rs",
        "initial rationale"
    )));
    assert!(
        git_ok(&root, &["status", "--porcelain"]).trim().is_empty(),
        "record_change must leave git status clean"
    );

    // Generated state under .wikifier/ is excluded, while per-file wikis beside source stay trackable.
    assert!(
        git_out(&root, &["check-ignore", ".wikifier/staging/wk_cache"])
            .status
            .success(),
        ".wikifier/staging/ must be git-ignored"
    );
    assert!(
        !git_out(&root, &["check-ignore", "src/lib.rs.wiki.md"])
            .status
            .success(),
        "src/lib.rs.wiki.md must remain Git-trackable"
    );
    // Files under .wikifier/ can still be explicitly tracked with `git add -f`.
    git_ok(
        &root,
        &[
            "add",
            "-f",
            ".wikifier/journal",
            ".wikifier/file_health.json",
            ".wikifier/map_paths.txt",
        ],
    );
    let staged = git_ok(&root, &["diff", "--cached", "--name-only"]);
    assert!(staged.contains(".wikifier/file_health.json"), "{staged}");
    assert!(staged.contains(".wikifier/map_paths.txt"), "{staged}");
    assert!(staged.contains(".wikifier/journal/"), "{staged}");
    assert!(!staged.contains(".wikifier/staging"), "{staged}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn unopted_repo_reads_create_zero_files_or_dirs() {
    let root = scratch("zero-pollute");
    git_ok(&root, &["init", "-q"]);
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
    git_ok(&root, &["add", "-A"]);
    git_ok(&root, &["commit", "-q", "-m", "init"]);

    let before = walk_tree(&root);
    let bin = env!("CARGO_BIN_EXE_wikifier");
    let cli_calls: &[&[&str]] = &[
        &["dependents", "src/model.rs"],
        &["dependencies", "src/util.rs"],
        &["cycles"],
        &["list-paths"],
        &["prepare-edit", "src/util.rs"],
        &["health"],
        &["validate"],
        &["verify-wikis", "--entropy"],
        &["ready", "--json"],
        &["check-changes"],
        &["session-bootstrap"],
        &["why-file", "src/util.rs"],
        &["search-journal", "init"],
        &["journal"],
        &["suggest-next"],
        &["issues"],
        &["cache-status"],
    ];
    for args in cli_calls {
        let out = Command::new(bin)
            .arg("--target")
            .arg(&root)
            .args(*args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "CLI {args:?} failed: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert_eq!(walk_tree(&root), before, "CLI {args:?} created files/dirs");
        assert!(
            git_ok(
                &root,
                &[
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                    "--ignored"
                ]
            )
            .trim()
            .is_empty(),
            "CLI {args:?} dirtied git status"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn all_git_spawns_use_no_optional_locks() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let proc_text = fs::read_to_string(manifest.join("src/proc.rs")).unwrap();
    let proc_lines: Vec<&str> = proc_text.lines().collect();
    assert!(
        !proc_text.contains("Command::new(\"git\")"),
        "src/proc.rs must resolve trusted OS git via system_git(), never bare Command::new(\"git\")"
    );
    let mut found = 0usize;
    for (i, line) in proc_lines.iter().enumerate() {
        if line.contains("fn git_command(") {
            found += 1;
            let window = proc_lines[i..(i + 16).min(proc_lines.len())].join("\n");
            assert!(
                window.contains("system_git()"),
                "src/proc.rs:{} missing system_git():\n{window}",
                i + 1
            );
            assert!(
                window.contains("--no-optional-locks"),
                "src/proc.rs:{} missing --no-optional-locks:\n{window}",
                i + 1
            );
            assert!(
                window.contains("core.fsmonitor=false"),
                "src/proc.rs:{} missing core.fsmonitor=false:\n{window}",
                i + 1
            );
            assert!(
                window.contains("GIT_OPTIONAL_LOCKS"),
                "src/proc.rs:{} missing GIT_OPTIONAL_LOCKS:\n{window}",
                i + 1
            );
            assert!(
                window.contains("GIT_CONFIG_NOSYSTEM"),
                "src/proc.rs:{} missing GIT_CONFIG_NOSYSTEM:\n{window}",
                i + 1
            );
            assert!(
                window.contains("GIT_CONFIG_GLOBAL"),
                "src/proc.rs:{} missing GIT_CONFIG_GLOBAL:\n{window}",
                i + 1
            );
            assert!(
                window.contains("configure_no_window"),
                "src/proc.rs:{} missing configure_no_window:\n{window}",
                i + 1
            );
        }
    }
    assert!(found >= 1, "expected git_command in src/proc.rs");

    for rel in [
        "src/fresh.rs",
        "src/layout.rs",
        "src/api.rs",
        "src/scope_git.rs",
        "src/hot_files.rs",
        "src/warm.rs",
    ] {
        let text = fs::read_to_string(manifest.join(rel)).unwrap();
        assert!(
            !text.contains("Command::new(\"git\")"),
            "{rel} should route git through crate::proc::git_command"
        );
        assert!(
            text.contains("crate::proc::git_command"),
            "expected crate::proc::git_command call in {rel}"
        );
    }
}

#[test]
fn heal_stubs_verifies_symbols_saves_baselines_and_clears_pending() {
    let root = scratch("heal-hardened");
    write(&root, "map_paths.txt", "src/\n");
    write(&root, "monitored_paths.txt", "src/\nnotes.txt\n");
    write(&root, "src/good.py", "def compute():\n    return 42\n");
    write(&root, "src/fluff.py", "def secret_api():\n    return 7\n");
    write(&root, "notes.txt", "plain notes\n");
    assert!(ok(&api::update_maps(&root)));
    // Seed an Initial stub row for notes.txt as well and add pending items.
    let mut rows = api::read_health(&root);
    rows.push(wikifier::artifacts::HealthRow::new(
        "notes.txt",
        "🟡 Yellow",
        "2026-12-14 00:00:00",
        "Initial stub",
        "",
        "no_wiki",
    ));
    wikifier::artifacts::write_health(&root, &rows).unwrap();
    write(
        &root,
        "pending_updates.md",
        "# Pending Updates\n\n- src/good.py: stub — refresh\n- src/fluff.py: stub — refresh\n- notes.txt: stub — refresh\n",
    );

    let pad = "detail ".repeat(65);
    write(
        &root,
        "src/good.py.wiki.md",
        &format!("Documents `compute` thoroughly.\n{pad}\n"),
    );
    write(
        &root,
        "src/fluff.py.wiki.md",
        &format!("Long filler prose with zero symbol names.\n{pad}\n"),
    );
    write(
        &root,
        "notes.txt.wiki.md",
        &format!("Notes documentation summary.\n{pad}\n"),
    );

    // list_healable_stubs must exclude fluff.py.
    let healable = dispatch("healable-stubs", &root, &[], &BTreeMap::new());
    let healable_text = healable.to_string();
    assert!(healable_text.contains("src/good.py"), "{healable}");
    assert!(healable_text.contains("notes.txt"), "{healable}");
    assert!(!healable_text.contains("src/fluff.py"), "{healable}");

    let res = api::heal_stubs(&root, 350, false);
    assert!(ok(&res), "{res}");
    assert_eq!(int_field(&res, "healed_count"), 2, "{res}");
    assert_eq!(int_field(&res, "verified_count"), 1, "{res}");
    assert_eq!(int_field(&res, "unchecked_count"), 1, "{res}");
    assert_eq!(int_field(&res, "rejected_count"), 1, "{res}");
    assert!(res.to_string().contains("secret_api"), "{res}");

    let after = api::read_health(&root);
    let good = after.iter().find(|r| r.file == "src/good.py").unwrap();
    assert!(good.status.contains("Green"), "{good:?}");
    assert_eq!(good.verification, "verified");
    assert!(good.public_symbols.contains("compute"), "{good:?}");
    assert!(good.wiki_hash.starts_with("sha256:"), "{good:?}");
    assert!(good.source_hash.starts_with("sha256:"), "{good:?}");

    let notes = after.iter().find(|r| r.file == "notes.txt").unwrap();
    assert!(notes.status.contains("Green"), "{notes:?}");
    assert_eq!(notes.verification, "unchecked");

    let fluff = after.iter().find(|r| r.file == "src/fluff.py").unwrap();
    assert!(fluff.status.contains("Yellow"), "{fluff:?}");
    assert_eq!(fluff.reason, "Initial stub");

    // Baseline saved and pending cleared for healed files only.
    assert!(
        root.join(".wikifier_staging/baselines").is_dir(),
        "heal_stubs must save drift baseline"
    );
    let pending = fs::read_to_string(root.join("pending_updates.md")).unwrap();
    assert!(!pending.contains("src/good.py"), "{pending}");
    assert!(!pending.contains("notes.txt"), "{pending}");
    assert!(pending.contains("src/fluff.py"), "{pending}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn wiki_verdict_enforces_identifier_boundaries() {
    let root = scratch("ident-boundary");
    write(&root, "map_paths.txt", "src/\n");
    write(
        &root,
        "src/api.py",
        "def id():\n    return 1\n\ndef foo():\n    return 2\n",
    );
    write(
        &root,
        "src/api.py.wiki.md",
        "This value stays hidden inside foobar and foo_bar.\n",
    );
    let rejected = api::mark_green(&root, "src/api.py", "substring only", false);
    assert!(!ok(&rejected), "{rejected}");
    let text = rejected.to_string();
    assert!(text.contains("undocumented_new_symbols: id"), "{rejected}");
    assert!(text.contains("undocumented_new_symbols: foo"), "{rejected}");

    write(&root, "src/api.py.wiki.md", "Exposes `id` and foo().\n");
    let passed = api::mark_green(&root, "src/api.py", "exact symbols", false);
    assert!(ok(&passed), "{passed}");
    assert_eq!(
        passed.get("verification").and_then(|v| v.as_str()),
        Some("verified")
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn polyglot_mark_green_verifies_go_c_cpp_csharp_and_java() {
    let root = scratch("polyglot");
    write(&root, "map_paths.txt", "src/\n");
    let cases = [
        (
            "src/net.go",
            "package net\ntype Client struct{}\nfunc Dial() *Client { return nil }\nfunc hidden() {}\n",
            "Client",
            "Dial",
        ),
        (
            "src/math.c",
            "struct Vec2 { int x; };\nint dot_prod(struct Vec2 a);\nstatic int helper(void) { return 0; }\n",
            "Vec2",
            "dot_prod",
        ),
        (
            "src/engine.cpp",
            "namespace core { class Engine { int priv; public: void start(); }; }\nnamespace { void secret() {} }\n",
            "Engine",
            "start",
        ),
        (
            "src/Worker.cs",
            "namespace App { internal class Hide {} public class Worker { private int _x; public void Execute() {} } }\n",
            "Worker",
            "Execute",
        ),
        (
            "src/Service.java",
            "package app;\nclass PkgOnly {}\npublic class Service { private int x; public String handle() { return \"\"; } }\n",
            "Service",
            "handle",
        ),
    ];

    for (rel, src, sym1, sym2) in cases {
        write(&root, rel, src);
        write(
            &root,
            &format!("{rel}.wiki.md"),
            &format!("Documents `{sym1}` only.\n"),
        );
        let fail = api::mark_green(&root, rel, "missing second symbol", false);
        assert!(!ok(&fail), "{rel} should fail missing {sym2}: {fail}");
        assert!(
            fail.to_string()
                .contains(&format!("undocumented_new_symbols: {sym2}")),
            "{rel}: {fail}"
        );

        write(
            &root,
            &format!("{rel}.wiki.md"),
            &format!("Documents `{sym1}` and `{sym2}`.\n"),
        );
        let pass = api::mark_green(&root, rel, "complete", false);
        assert!(ok(&pass), "{rel} should pass: {pass}");
        assert_eq!(
            pass.get("verification").and_then(|v| v.as_str()),
            Some("verified"),
            "{rel}: {pass}"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn verify_wikis_checks_table_pipes_jaccard_duplication_and_entropy() {
    let root = scratch("hygiene-entropy");
    write(&root, "map_paths.txt", "src/\n");
    write(&root, "src/a.py", "def alpha():\n    return 1\n");
    write(&root, "src/b.py", "def beta():\n    return 2\n");
    assert!(ok(&api::update_maps(&root)));

    let shared_prose = "This component orchestrates deterministic snapshot verification across every active worker lane and enforces strict atomic durability boundaries.";
    write(
        &root,
        "src/a.py.wiki.md",
        &format!(
            "# alpha\n\n`alpha` summary. {shared_prose}\n\n| Key | Values |\n| --- | --- |\n| mode | `PASS | FAIL` |\n"
        ),
    );
    write(
        &root,
        "src/b.py.wiki.md",
        &format!("# beta\n\n`beta` summary. {shared_prose}\n"),
    );
    assert!(ok(&api::mark_green(&root, "src/a.py", "doc a", false)));
    assert!(ok(&api::mark_green(&root, "src/b.py", "doc b", false)));

    // Unescaped table pipe (#188) fails verify_wikis and Jaccard flags duplication.
    let bad = dispatch("verify-wikis", &root, &[], &flags(&[("entropy", "true")]));
    assert!(!ok(&bad), "{bad}");
    assert!(int_field(&bad, "table_pipe_issues") >= 1, "{bad}");
    assert!(bad.to_string().contains("unescaped_table_pipe"), "{bad}");
    assert_eq!(int_field(&bad, "duplicate_count"), 1, "{bad}");
    assert!(bad.to_string().contains("cross_wiki_duplication"), "{bad}");

    // Check all 6 `#18` entropy vectors are present and populated.
    let entropy = bad.get("entropy").expect("missing entropy summary");
    let vectors = entropy.get("vectors").expect("missing vectors");
    for vec_name in ["rot", "bleed", "leak", "sprawl", "decay", "scar_tissue"] {
        let v = vectors
            .get(vec_name)
            .unwrap_or_else(|| panic!("missing vector {vec_name}: {entropy}"));
        assert!(v.get("count").is_some(), "{vec_name}: {v}");
        assert!(v.get("status").is_some(), "{vec_name}: {v}");
        assert!(v.get("oracle").is_some(), "{vec_name}: {v}");
        assert!(v.get("signals").is_some(), "{vec_name}: {v}");
    }
    assert_eq!(
        vectors
            .get("leak")
            .and_then(|v| v.get("status"))
            .and_then(|v| v.as_str()),
        Some("elevated"),
        "{entropy}"
    );
    assert_eq!(
        vectors
            .get("sprawl")
            .and_then(|v| v.get("status"))
            .and_then(|v| v.as_str()),
        Some("elevated"),
        "{entropy}"
    );

    // Fix escaped pipe `\|` and re-check via MCP with `entropy: true`.
    write(
        &root,
        "src/a.py.wiki.md",
        &format!(
            "# alpha\n\n`alpha` summary. {shared_prose}\n\n| Key | Values |\n| --- | --- |\n| mode | `PASS \\| FAIL` |\n"
        ),
    );
    assert!(ok(&api::mark_green(
        &root,
        "src/a.py",
        "escape pipe",
        false
    )));

    let mut child = Command::new(env!("CARGO_BIN_EXE_wikifier"))
        .arg("mcp")
        .current_dir(&root)
        .env_remove("WIKIFIER_TOOLS")
        .env_remove("WIKIFIER_DISABLE")
        .env_remove("WIKIFIER_PROJECT_ROOT")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"verify_wikis","arguments":{{"entropy":true}}}}}}"#
        )
        .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let line = String::from_utf8_lossy(&out.stdout);
    let reply = jsonutil::parse(line.lines().next().unwrap()).unwrap();
    let body = reply
        .get("result")
        .and_then(|r| r.get("structuredContent"))
        .unwrap();
    assert!(ok(body), "{body}");
    assert_eq!(int_field(body, "table_pipe_issues"), 0, "{body}");
    assert!(body.get("entropy").is_some(), "{body}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn glossary_documents_all_canonical_status_terms() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(manifest.join("GLOSSARY.md")).expect("GLOSSARY.md missing");
    for term in [
        "🟢 Green",
        "🟡 Yellow",
        "🔴 Red",
        "`verified`",
        "`unchecked`",
        "`no_wiki`",
        "`forced`",
        "`legacy`",
        "`deleted`",
        "`ready_for_daemon`",
        "`ready_with_agent_wiki_work`",
        "`not_ready`",
        "`map_ok_scope_risk`",
        "`blocked`",
        "`contained`",
        "`root`",
        "`rot`",
        "`bleed`",
        "`leak`",
        "`sprawl`",
        "`decay`",
        "`scar_tissue`",
        "`unescaped_table_pipe`",
        "`cross_wiki_duplication`",
    ] {
        assert!(
            text.contains(term),
            "GLOSSARY.md missing canonical term {term}"
        );
    }
}
