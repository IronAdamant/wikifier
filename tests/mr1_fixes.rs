//! Meta-Adversarial Review #1 regression tests for wikifier (MR1-5, MR1-7, MR1-28).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use wikifier::jsonutil::{self, Json, MAX_JSON_DEPTH};

const WIKIFIER: &str = env!("CARGO_BIN_EXE_wikifier");

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("wk-mr1-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("repo")).unwrap();
        fs::write(root.join("gitconfig"), "").unwrap();
        Self { root }
    }

    fn repo(&self) -> PathBuf {
        self.root.join("repo")
    }

    fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(self.repo())
            .args([
                "-c",
                "user.name=Wikifier MR1",
                "-c",
                "user.email=mr1@example.com",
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
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn mcp_exchange(cwd: &Path, chunks: &[&[u8]]) -> (std::process::Output, Vec<Json>) {
    let mut child = Command::new(WIKIFIER)
        .arg("mcp")
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wikifier mcp");
    {
        let stdin = child.stdin.as_mut().unwrap();
        for chunk in chunks {
            stdin.write_all(chunk).unwrap();
        }
    }
    let out = child.wait_with_output().expect("wait wikifier mcp");
    let lines = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| jsonutil::parse(l).unwrap_or_else(|e| panic!("bad JSON '{l}': {e}")))
        .collect();
    (out, lines)
}

#[test]
fn mr1_5_jsonutil_depth_limit_prevents_stack_overflow_in_parser_and_mcp() {
    let deep_arr = "[".repeat(20_000);
    let err_arr = jsonutil::parse(&deep_arr).unwrap_err();
    assert!(
        err_arr.contains("depth"),
        "expected depth error, got: {err_arr}"
    );

    let deep_obj = "{\"a\":".repeat(20_000);
    let err_obj = jsonutil::parse(&deep_obj).unwrap_err();
    assert!(
        err_obj.contains("depth"),
        "expected depth error, got: {err_obj}"
    );

    let ok_128 = format!(
        "{}{}",
        "[".repeat(MAX_JSON_DEPTH),
        "]".repeat(MAX_JSON_DEPTH)
    );
    assert!(jsonutil::parse(&ok_128).is_ok(), "depth 128 must succeed");

    let fail_129 = format!(
        "{}{}",
        "[".repeat(MAX_JSON_DEPTH + 1),
        "]".repeat(MAX_JSON_DEPTH + 1)
    );
    assert!(jsonutil::parse(&fail_129).is_err(), "depth 129 must fail");

    let fx = Scratch::new("mr1-5");
    let line1 = format!("{deep_arr}\n");
    let line2 = format!("{deep_obj}\n");
    let ping = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
    let (out, replies) = mcp_exchange(
        &fx.root,
        &[line1.as_bytes(), line2.as_bytes(), ping.as_bytes()],
    );
    assert!(
        out.status.success(),
        "wikifier mcp crashed on deep JSON: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(replies.len(), 3, "replies={replies:?}");
    assert_eq!(
        replies[0].get("error").and_then(|e| e.get("code")),
        Some(&Json::Int(-32700))
    );
    assert_eq!(
        replies[1].get("error").and_then(|e| e.get("code")),
        Some(&Json::Int(-32700))
    );
    assert_eq!(replies[2].get("id"), Some(&Json::Int(1)));
    assert!(replies[2].get("result").is_some());
}

#[test]
fn mr1_7_mcp_line_cap_and_blank_project_root_rejection() {
    let fx = Scratch::new("mr1-7");
    fx.git(&["init", "-q", "-b", "main"]);
    fs::create_dir_all(fx.repo().join("src")).unwrap();
    fs::write(fx.repo().join("src/lib.rs"), "pub fn ok() {}\n").unwrap();
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-q", "-m", "init"]);

    // 1. Oversized line with newline + non-object JSON + ping.
    let huge_with_nl = format!("{}\n", "x".repeat(5 * 1024 * 1024));
    let ping = "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"ping\"}\n";
    let (out, replies) = mcp_exchange(
        &fx.root,
        &[
            huge_with_nl.as_bytes(),
            b"[1,2,3]\n",
            b"42\n",
            ping.as_bytes(),
        ],
    );
    assert!(
        out.status.success(),
        "wikifier mcp crashed on oversized line: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(replies.len(), 4, "replies={replies:?}");
    for (idx, reply) in replies.iter().enumerate().take(3) {
        assert_eq!(
            reply.get("error").and_then(|e| e.get("code")),
            Some(&Json::Int(-32600)),
            "reply[{idx}] must be -32600: {reply}"
        );
    }
    assert_eq!(replies[3].get("id"), Some(&Json::Int(4)));
    assert!(replies[3].get("result").is_some());

    // 2. Oversized line WITHOUT newline at EOF -> drained cleanly with -32600.
    let huge_no_nl = vec![b'a'; 5 * 1024 * 1024];
    let (eof_out, eof_replies) = mcp_exchange(&fx.root, &[&huge_no_nl]);
    assert!(eof_out.status.success());
    assert_eq!(eof_replies.len(), 1, "eof_replies={eof_replies:?}");
    assert_eq!(
        eof_replies[0].get("error").and_then(|e| e.get("code")),
        Some(&Json::Int(-32600))
    );

    // 3. Blank and whitespace-only project_root rejected with InvalidProjectRoot.
    for blank in ["", "   ", "\t\n"] {
        let msg = Json::obj(vec![
            ("jsonrpc", Json::String("2.0".into())),
            ("id", Json::Int(11)),
            ("method", Json::String("tools/call".into())),
            (
                "params",
                Json::obj(vec![
                    ("name", Json::String("get_current_project_root".into())),
                    (
                        "arguments",
                        Json::obj(vec![("project_root", Json::String(blank.into()))]),
                    ),
                ]),
            ),
        ]);
        let resp = wikifier::mcp::handle_message(&msg).expect("response");
        let is_err = resp
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(Json::as_bool)
            .unwrap_or(false);
        assert!(
            is_err,
            "blank project_root {blank:?} must fail closed: {resp}"
        );
        let body = resp
            .get("result")
            .and_then(|r| r.get("content"))
            .and_then(Json::as_array)
            .and_then(|a| a.first())
            .and_then(|i| i.get("text"))
            .and_then(Json::as_str)
            .and_then(|t| jsonutil::parse(t).ok())
            .expect("JSON tool body");
        assert_eq!(
            body.get("error_type").and_then(Json::as_str),
            Some("InvalidProjectRoot"),
            "blank project_root {blank:?} must emit InvalidProjectRoot: {body}"
        );
    }
}

#[test]
fn mr1_28_background_warm_exits_cleanly_without_conpty_errors() {
    let fx = Scratch::new("mr1-28-bg");
    fx.git(&["init", "-q", "-b", "main"]);
    fs::create_dir_all(fx.repo().join("src")).unwrap();
    fs::write(
        fx.repo().join("src/lib.rs"),
        "pub fn bg_ok() -> i32 { 7 }\n",
    )
    .unwrap();
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-q", "-m", "init"]);

    let repo_str = fx.repo().to_string_lossy().into_owned();
    let out = Command::new(WIKIFIER)
        .args(["--project-root", &repo_str, "warm", "--background"])
        .env("GIT_CONFIG_GLOBAL", fx.root.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(&fx.root)
        .stdin(Stdio::null())
        .output()
        .expect("run wikifier warm --background");
    assert!(
        out.status.success(),
        "warm --background failed: {} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("0x800700e8"),
        "ConPTY pipe error leaked to stderr: {stderr}"
    );
    let parsed = jsonutil::parse(String::from_utf8_lossy(&out.stdout).trim()).expect("warm JSON");
    let pid = match parsed.get("pid") {
        Some(Json::Int(n)) if *n > 0 => Some(*n as i32),
        _ => None,
    };

    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        let pid_done = pid.is_none_or(|p| !wikifier::proc::pid_alive(p));
        if pid_done && wikifier::warm::active_indexing_job(&fx.repo()).is_none() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    if let Some(p) = pid {
        if wikifier::proc::pid_alive(p) {
            let _ = wikifier::proc::signal_process(p, 9);
        }
    }
}
