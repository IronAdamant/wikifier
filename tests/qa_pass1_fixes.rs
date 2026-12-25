//! Pass #1 Adversarial QA regression suite for wikifier (defects W1-W5).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wikifier::jsonutil::{self, Json};

const WIKIFIER: &str = env!("CARGO_BIN_EXE_wikifier");

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("wk-qa1-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("repo")).unwrap();
        fs::write(root.join("gitconfig"), "").unwrap();
        Self { root }
    }

    fn repo(&self) -> PathBuf {
        self.root.join("repo")
    }

    fn write(&self, rel: &str, content: &str) {
        let full = self.repo().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(self.repo())
            .args([
                "-c",
                "user.name=Wikifier QA",
                "-c",
                "user.email=qa@example.com",
                "-c",
                "core.autocrlf=false",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", self.root.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        Command::new(WIKIFIER)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", self.root.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .output()
            .expect("run wikifier")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Remove junctions/symlinks safely before recursive cleanup.
        #[cfg(windows)]
        {
            for sub in [("src", "escape_junc"), ("src", "loop_back")] {
                let p = self.repo().join(sub.0).join(sub.1);
                if p.exists() || fs::symlink_metadata(&p).is_ok() {
                    let _ = Command::new("cmd").args(["/C", "rmdir"]).arg(&p).status();
                }
            }
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn create_dir_link(link: &Path, target: &Path) -> bool {
    #[cfg(windows)]
    {
        Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}

#[test]
fn w1_warm_background_leaves_git_status_clean_immediately() {
    let fx = Fixture::new("w1-bg-git");
    fx.git(&["init", "-q", "-b", "main"]);
    fx.write("src/lib.rs", "pub fn alpha() -> i32 { 1 }\n");
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-q", "-m", "init"]);

    let repo_str = fx.repo().to_string_lossy().into_owned();
    let out = fx.run(&["--project-root", &repo_str, "warm", "--background"]);
    // Check git status IMMEDIATELY after warm --background returns (even while worker runs).
    let status_immediate = fx.git(&["status", "--porcelain"]);
    assert!(
        out.status.success(),
        "warm --background failed: {} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        status_immediate.trim().is_empty(),
        "git status must be clean immediately after warm --background, got: {status_immediate:?}"
    );
    let exclude = fs::read_to_string(fx.repo().join(".git/info/exclude")).unwrap_or_default();
    assert!(
        exclude.contains(".wikifier_staging"),
        ".git/info/exclude must exclude .wikifier_staging before writing marker: {exclude}"
    );

    // Wait for the detached background warm worker PID and indexing marker to clear
    // cleanly before dropping the temp repo (prevents lingering git/ConPTY races on Windows).
    let bg_pid = jsonutil::parse(String::from_utf8_lossy(&out.stdout).trim())
        .ok()
        .and_then(|v| match v.get("pid") {
            Some(Json::Int(n)) if *n > 0 => Some(*n as i32),
            _ => None,
        });
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        let pid_done = bg_pid.is_none_or(|pid| !wikifier::proc::pid_alive(pid));
        let marker_done = !fx.repo().join(".wikifier_staging/.indexing.json").exists()
            && wikifier::warm::active_indexing_job(&fx.repo()).is_none();
        if pid_done && marker_done {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    if let Some(pid) = bg_pid {
        if wikifier::proc::pid_alive(pid) {
            let _ = wikifier::proc::signal_process(pid, 9);
            for _ in 0..40 {
                if !wikifier::proc::pid_alive(pid) {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
    let status_after = fx.git(&["status", "--porcelain"]);
    assert!(
        status_after.trim().is_empty(),
        "git status must stay clean after background worker completes: {status_after:?}"
    );
}

#[test]
fn w2_blocks_junction_escape_and_cyclic_junction_recursion() {
    let fx = Fixture::new("w2-junction");
    fx.git(&["init", "-q", "-b", "main"]);
    fx.write("src/lib.rs", "pub fn inside_only() {}\n");
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-q", "-m", "init"]);

    let outside = fx.root.join("outside_secret_dir");
    fs::create_dir_all(&outside).unwrap();
    fs::write(
        outside.join("secret_outside.rs"),
        "pub fn leaked_outside_symbol() {}\n",
    )
    .unwrap();

    assert!(
        create_dir_link(&fx.repo().join("src").join("escape_junc"), &outside),
        "failed to create escape junction/symlink"
    );
    assert!(
        create_dir_link(
            &fx.repo().join("src").join("loop_back"),
            &fx.repo().join("src")
        ),
        "failed to create cyclic junction/symlink"
    );

    let repo_str = fx.repo().to_string_lossy().into_owned();
    let warm = fx.run(&["--project-root", &repo_str, "--warm", "--full"]);
    assert!(
        warm.status.success(),
        "warm --full failed: {} {}",
        String::from_utf8_lossy(&warm.stdout),
        String::from_utf8_lossy(&warm.stderr)
    );
    let body = String::from_utf8_lossy(&warm.stdout);
    let parsed = jsonutil::parse(body.trim()).expect("parse warm output");
    let mapped = match parsed.get("files_mapped") {
        Some(Json::Int(n)) => *n,
        other => panic!("unexpected files_mapped: {other:?} in {body}"),
    };
    assert_eq!(
        mapped, 1,
        "must map only src/lib.rs (not escaped or cyclic junction copies): {body}"
    );

    let paths = wikifier::cache::all_paths(&fx.repo());
    assert_eq!(paths, vec!["src/lib.rs".to_string()]);
}

#[test]
fn w3_blocks_path_traversal_and_junction_reads_in_prepare_edit_and_get_file_wiki() {
    let fx = Fixture::new("w3-traversal");
    fx.git(&["init", "-q", "-b", "main"]);
    fx.write("src/lib.rs", "pub fn safe_fn() {}\n");
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-q", "-m", "init"]);

    let outside = fx.root.join("wk_outside_dir");
    fs::create_dir_all(&outside).unwrap();
    let outside_rs = outside.join("secret_outside.rs");
    fs::write(&outside_rs, "pub fn top_secret() {}\n// line 2\n").unwrap();
    fs::write(
        outside.join("secret_outside.rs.wiki.md"),
        "# Secret Wiki\nTOP_SECRET_WIKI_TOKEN\n",
    )
    .unwrap();
    assert!(create_dir_link(
        &fx.repo().join("src").join("escape_junc"),
        &outside
    ));

    let repo_str = fx.repo().to_string_lossy().into_owned();
    let abs_outside = outside_rs.to_string_lossy().into_owned();
    let attacks = [
        "../wk_outside_dir/secret_outside.rs",
        "src/../../wk_outside_dir/secret_outside.rs",
        "src/escape_junc/secret_outside.rs",
        abs_outside.as_str(),
    ];

    for tool in ["prepare_edit", "get_file_wiki"] {
        for attack in &attacks {
            let msg = Json::obj(vec![
                ("jsonrpc", Json::String("2.0".into())),
                ("id", Json::Int(1)),
                ("method", Json::String("tools/call".into())),
                (
                    "params",
                    Json::obj(vec![
                        ("name", Json::String(tool.into())),
                        (
                            "arguments",
                            Json::obj(vec![
                                ("project_root", Json::String(repo_str.clone())),
                                ("file", Json::String((*attack).into())),
                            ]),
                        ),
                    ]),
                ),
            ]);
            let resp = wikifier::mcp::handle_message(&msg).expect("response");
            let text = resp
                .get("result")
                .and_then(|r| r.get("content"))
                .and_then(|c| c.as_array())
                .and_then(|a| a.first())
                .and_then(|i| i.get("text"))
                .and_then(|t| t.as_str())
                .unwrap_or("");
            let is_err = resp
                .get("result")
                .and_then(|r| r.get("isError"))
                .and_then(|b| b.as_bool())
                .unwrap_or(false);
            assert!(
                is_err,
                "{tool}({attack}) must fail closed with isError=true, got: {resp}"
            );
            assert!(
                !text.contains("TOP_SECRET_WIKI_TOKEN"),
                "{tool}({attack}) leaked outside wiki contents: {text}"
            );
            assert!(
                !text.contains("\"line_count\""),
                "{tool}({attack}) leaked outside file metadata: {text}"
            );
        }
    }
}

#[test]
fn w4_and_w5_mcp_survives_invalid_utf8_and_enforces_jsonrpc_compliance() {
    let fx = Fixture::new("w4-w5-mcp");
    let mut child = Command::new(WIKIFIER)
        .arg("mcp")
        .current_dir(&fx.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wikifier mcp");

    {
        let stdin = child.stdin.as_mut().unwrap();
        // 1. Invalid UTF-8 bytes -> must emit -32700 and NOT crash.
        stdin.write_all(b"\xff\xfe\xfd\n").unwrap();
        // 2. Malformed JSON -> must emit -32700 (not silently dropped).
        stdin.write_all(b"{not valid json\n").unwrap();
        // 3. ping -> must succeed with empty result object.
        stdin
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n")
            .unwrap();
        // 4. Unknown method -> must return JSON-RPC error -32601 (not result wrapper).
        stdin
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"bogus/method\"}\n")
            .unwrap();
        // 5. initialize -> proves server is still healthy after all prior faults.
        stdin
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"initialize\",\"params\":{}}\n")
            .unwrap();
    }

    let out = child.wait_with_output().expect("wait wikifier mcp");
    assert!(
        out.status.success(),
        "wikifier mcp crashed on invalid UTF-8 / malformed JSON: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<Json> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| jsonutil::parse(l).unwrap_or_else(|e| panic!("bad JSON line '{l}': {e}")))
        .collect();
    assert_eq!(lines.len(), 5, "expected 5 JSON-RPC responses: {lines:?}");

    // 1. Invalid UTF-8 -> -32700
    assert_eq!(
        lines[0].get("error").and_then(|e| e.get("code")),
        Some(&Json::Int(-32700)),
        "invalid UTF-8 response: {}",
        lines[0]
    );
    assert_eq!(lines[0].get("id"), Some(&Json::Null));

    // 2. Malformed JSON -> -32700
    assert_eq!(
        lines[1].get("error").and_then(|e| e.get("code")),
        Some(&Json::Int(-32700)),
        "malformed JSON response: {}",
        lines[1]
    );

    // 3. ping -> result: {}
    assert_eq!(lines[2].get("id"), Some(&Json::Int(1)));
    assert!(
        lines[2].get("result").is_some() && lines[2].get("error").is_none(),
        "ping must succeed: {}",
        lines[2]
    );

    // 4. Unknown method -> JSON-RPC error -32601, no result field
    assert_eq!(lines[3].get("id"), Some(&Json::Int(2)));
    assert!(
        lines[3].get("result").is_none(),
        "unknown method must not return result: {}",
        lines[3]
    );
    assert_eq!(
        lines[3].get("error").and_then(|e| e.get("code")),
        Some(&Json::Int(-32601)),
        "unknown method must return -32601: {}",
        lines[3]
    );

    // 5. initialize -> succeeded after invalid UTF-8 + bad JSON
    assert_eq!(lines[4].get("id"), Some(&Json::Int(3)));
    assert_eq!(
        lines[4]
            .get("result")
            .and_then(|r| r.get("serverInfo"))
            .and_then(|s| s.get("name"))
            .and_then(|n| n.as_str()),
        Some("wikifier")
    );
}
