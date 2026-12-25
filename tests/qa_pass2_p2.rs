//! Pass #2 Adversarial QA regression tests (WK-P2-11, WK-P2-12, WK-P2-13, WK-P2-14).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
        let root = std::env::temp_dir().join(format!("wk-qa2-p2-{tag}-{}-{n}", std::process::id()));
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

    fn git_in(&self, dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=Wikifier QA2",
                "-c",
                "user.email=qa2@example.com",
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

    fn git(&self, args: &[&str]) {
        self.git_in(&self.repo(), args);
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
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn wk_p2_11_corrupt_cache_and_file_health_fail_closed() {
    let fx = Fixture::new("p2-11");
    fx.git(&["init", "-q", "-b", "main"]);
    fx.write("src/lib.rs", "pub fn ok() -> i32 { 1 }\n");
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-q", "-m", "init"]);

    let repo_str = fx.repo().to_string_lossy().into_owned();
    assert!(fx
        .run(&["--project-root", &repo_str, "init"])
        .status
        .success());
    assert!(fx
        .run(&["--project-root", &repo_str, "warm"])
        .status
        .success());

    // 1. Corrupt index.tsv & paths.txt -> ready --json must exit 1 with health: ERROR
    let cache = fx.repo().join(".wikifier/staging/wk_cache");
    fs::write(cache.join("index.tsv"), [0xFFu8, 0xFE, 0x00, 0x01]).unwrap();
    fs::write(cache.join("paths.txt"), [0xFFu8, 0xFE, 0x00, 0x01]).unwrap();
    let ready = fx.run(&["--project-root", &repo_str, "ready", "--json"]);
    let ready_body = String::from_utf8_lossy(&ready.stdout);
    assert!(
        !ready.status.success(),
        "corrupt cache must exit 1: {ready_body}"
    );
    let parsed = jsonutil::parse(ready_body.trim()).expect("ready json");
    assert_eq!(parsed.get("health").and_then(Json::as_str), Some("ERROR"));
    assert_eq!(parsed.get("ready").and_then(Json::as_bool), Some(false));
    assert_eq!(parsed.get("success").and_then(Json::as_bool), Some(false));

    // 2. Corrupt file_health.json -> health & record-change exit 1 and never overwrite file!
    let fx2 = Fixture::new("p2-11-health");
    fx2.git(&["init", "-q", "-b", "main"]);
    fx2.write("src/lib.rs", "pub fn ok() -> i32 { 1 }\n");
    fx2.git(&["add", "-A"]);
    fx2.git(&["commit", "-q", "-m", "init"]);
    let r2 = fx2.repo().to_string_lossy().into_owned();
    assert!(fx2.run(&["--project-root", &r2, "init"]).status.success());
    let corrupt_bytes = b"{\"version\":2,\"entries\":{\"src/lib.rs\":BROKEN_TRUNCATED";
    let fh_path = fx2.repo().join(".wikifier/file_health.json");
    fs::write(&fh_path, corrupt_bytes).unwrap();

    let h = fx2.run(&["--project-root", &r2, "health"]);
    assert!(
        !h.status.success(),
        "corrupt file_health.json health must exit 1"
    );
    let rc = fx2.run(&[
        "--project-root",
        &r2,
        "record-change",
        "src/lib.rs",
        "after",
    ]);
    assert!(
        !rc.status.success(),
        "corrupt file_health.json record-change must exit 1"
    );
    assert_eq!(
        fs::read(&fh_path).unwrap(),
        corrupt_bytes,
        "corrupt file_health.json must NOT be silently overwritten!"
    );
}

#[test]
fn wk_p2_12_wk_p2_13_wk_p2_14_redos_git_env_mcp_flags_and_surrogates() {
    // WK-P2-12: ReDoS in record-changes glob & exclude_patterns.txt
    let fx = Fixture::new("p2-12");
    fx.git(&["init", "-q", "-b", "main"]);
    fx.write("src/aaaaaaaaaaaaaaaaaaaaaaaaaa.rs", "pub fn a() {}\n");
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-q", "-m", "init"]);
    fx.write("src/aaaaaaaaaaaaaaaaaaaaaaaaaa.rs", "pub fn a() { 1; }\n");
    let repo_str = fx.repo().to_string_lossy().into_owned();
    let pat = format!("{}*x", "*a".repeat(20));

    let t0 = Instant::now();
    let rc = fx.run(&[
        "--project-root",
        &repo_str,
        "record-changes",
        "--dry-run",
        "-r",
        &format!("{pat}=why"),
        "--default",
        "d",
    ]);
    assert!(rc.status.success(), "record-changes failed");
    assert!(
        t0.elapsed() < Duration::from_secs(5),
        "glob ReDoS: {:?}",
        t0.elapsed()
    );

    fx.write("exclude_patterns.txt", &format!("{pat}\n"));
    let t1 = Instant::now();
    let warm = fx.run(&["--project-root", &repo_str, "warm"]);
    assert!(warm.status.success(), "warm failed with exclude glob");
    assert!(
        t1.elapsed() < Duration::from_secs(5),
        "fnmatch ReDoS: {:?}",
        t1.elapsed()
    );

    // WK-P2-13: GIT_DIR / GIT_WORK_TREE env vars must not hijack git_command
    let repo_b = fx.root.join("repo_b");
    fs::create_dir_all(repo_b.join("src")).unwrap();
    fs::write(repo_b.join("src/b.rs"), "pub fn b() {}\n").unwrap();
    fx.git_in(&repo_b, &["init", "-q", "-b", "main"]);
    fx.git_in(&repo_b, &["add", "-A"]);
    fx.git_in(&repo_b, &["commit", "-q", "-m", "init b"]);
    for br in ["secret_branch_b1", "secret_branch_b2"] {
        fx.git_in(&repo_b, &["checkout", "-q", "-b", br, "main"]);
        fs::write(
            repo_b.join("src/b.rs"),
            format!("pub fn b() {{ /* {br} */ }}\n"),
        )
        .unwrap();
        fx.git_in(&repo_b, &["add", "-A"]);
        fx.git_in(&repo_b, &["commit", "-q", "-m", br]);
    }

    let hot = Command::new(WIKIFIER)
        .args(["--project-root", &repo_str, "hot-files"])
        .env("GIT_DIR", repo_b.join(".git"))
        .env("GIT_CONFIG_GLOBAL", fx.root.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .output()
        .expect("run hot-files with GIT_DIR");
    let hot_body = String::from_utf8_lossy(&hot.stdout);
    assert!(
        !hot_body.contains("secret_branch_b1"),
        "GIT_DIR hijacked hot-files: {hot_body}"
    );
    assert!(
        !hot_body.contains("src/b.rs"),
        "GIT_DIR hijacked hot-files: {hot_body}"
    );

    let init_wt = Command::new(WIKIFIER)
        .args(["--project-root", &repo_str, "init"])
        .env("GIT_WORK_TREE", &repo_b)
        .env("GIT_CONFIG_GLOBAL", fx.root.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .output()
        .expect("run init with GIT_WORK_TREE");
    let init_body = String::from_utf8_lossy(&init_wt.stdout);
    assert!(init_wt.status.success(), "init failed: {init_body}");
    assert!(
        !init_body.contains("not_a_git_repo"),
        "GIT_WORK_TREE hijacked init: {init_body}"
    );

    // WK-P2-14a: wikifier mcp --bogus exits cleanly without hanging on open stdin
    let mut bogus = Command::new(WIKIFIER)
        .args(["mcp", "--bogus"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wikifier mcp --bogus");
    let start = Instant::now();
    let status = loop {
        if let Some(st) = bogus.try_wait().expect("try_wait") {
            break st;
        }
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "wikifier mcp --bogus hung!"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!status.success(), "wikifier mcp --bogus must exit non-zero");

    // WK-P2-14b: UTF-16 surrogate pair + \b / \f roundtrip through jsonutil & MCP
    let parsed = jsonutil::parse(r#""crab \uD83E\uDD80 ok\b\f""#).expect("surrogate pair");
    assert_eq!(parsed.as_str(), Some("crab 🦀 ok\x08\x0C"));

    let mut child = Command::new(WIKIFIER)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mcp");
    {
        let stdin = child.stdin.as_mut().unwrap();
        let root_json = Json::String(repo_str.clone()).to_string();
        let req1 = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"record_change\",\"arguments\":{{\"project_root\":{root_json},\"file\":\"src/aaaaaaaaaaaaaaaaaaaaaaaaaa.rs\",\"reason\":\"crab \\uD83E\\uDD80 ok\"}}}}}}\n"
        );
        let req2 = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{{\"name\":\"why_file\",\"arguments\":{{\"project_root\":{root_json},\"file\":\"src/aaaaaaaaaaaaaaaaaaaaaaaaaa.rs\"}}}}}}\n"
        );
        stdin.write_all(req1.as_bytes()).unwrap();
        stdin.write_all(req2.as_bytes()).unwrap();
    }
    let mcp_out = child.wait_with_output().expect("wait mcp");
    let stdout = String::from_utf8_lossy(&mcp_out.stdout);
    assert!(
        stdout.contains("crab 🦀 ok"),
        "surrogate pair corrupted in MCP: {stdout}"
    );
    assert!(
        !stdout.contains('\u{FFFD}'),
        "replacement char leaked in MCP: {stdout}"
    );
}
