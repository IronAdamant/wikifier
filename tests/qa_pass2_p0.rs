//! Pass #2 Adversarial QA regression tests (WK-P2-1, WK-P2-2, WK-P2-3, WK-P2-5, WK-P2-6, WK-P2-7).

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wikifier::jsonutil::{self, Json};

const WIKIFIER: &str = env!("CARGO_BIN_EXE_wikifier");

struct Fixture {
    root: PathBuf,
    links: Vec<PathBuf>,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("wk-qa2-p0-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("repo")).unwrap();
        fs::write(root.join("gitconfig"), "").unwrap();
        Self {
            root,
            links: Vec::new(),
        }
    }

    fn repo(&self) -> PathBuf {
        self.root.join("repo")
    }

    fn write(&self, rel: &str, content: &str) {
        let full = self.repo().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(self.repo())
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

    fn link_dir(&mut self, link: PathBuf, target: &Path) {
        #[cfg(windows)]
        let ok = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(target)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        #[cfg(unix)]
        let ok = std::os::unix::fs::symlink(target, &link).is_ok();
        assert!(
            ok,
            "failed to create junction/symlink at {}",
            link.display()
        );
        self.links.push(link);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for link in &self.links {
            #[cfg(windows)]
            {
                let _ = Command::new("cmd").args(["/C", "rmdir"]).arg(link).status();
            }
            #[cfg(not(windows))]
            {
                let _ = fs::remove_file(link);
            }
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn http_req(port: u16, req: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect serve");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    stream.write_all(req.as_bytes()).expect("write req");
    let mut out = Vec::new();
    let _ = stream.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn wk_p2_1_record_changes_blocks_since_option_injection_cli_and_mcp() {
    let fx = Fixture::new("p2-1");
    fx.git(&["init", "-q", "-b", "main"]);
    fx.write("src/lib.rs", "pub fn alpha() -> i32 { 1 }\n");
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-q", "-m", "init"]);
    fx.write("src/lib.rs", "pub fn alpha() -> i32 { 2 }\n");

    let outside = fx.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    let pwn1 = outside.join("pwned_cli.txt");
    let pwn2 = outside.join("pwned_mcp.txt");
    let pwn3 = outside.join("pwned_range.txt");
    let repo_str = fx.repo().to_string_lossy().into_owned();

    let cli_out = fx.run(&[
        "--project-root",
        &repo_str,
        "record-changes",
        &format!("--since=--output={}", pwn1.display()),
        "--dry-run",
        "--default",
        "x",
    ]);
    assert!(
        !cli_out.status.success(),
        "CLI must reject --since=--output"
    );
    assert!(!pwn1.exists(), "CLI --since=--output wrote outside file!");

    let range_out = fx.run(&[
        "--project-root",
        &repo_str,
        "record-changes",
        &format!("--since=HEAD..--output={}", pwn3.display()),
        "--dry-run",
        "--default",
        "x",
    ]);
    assert!(
        !range_out.status.success(),
        "CLI must reject range side '-'"
    );
    assert!(!pwn3.exists(), "range side '-' wrote outside file!");

    let msg = Json::obj(vec![
        ("jsonrpc", Json::String("2.0".into())),
        ("id", Json::Int(1)),
        ("method", Json::String("tools/call".into())),
        (
            "params",
            Json::obj(vec![
                ("name", Json::String("record_changes".into())),
                (
                    "arguments",
                    Json::obj(vec![
                        ("project_root", Json::String(repo_str)),
                        (
                            "since",
                            Json::String(format!("--output={}", pwn2.display())),
                        ),
                        ("dry_run", Json::Bool(true)),
                        ("default", Json::String("x".into())),
                    ]),
                ),
            ]),
        ),
    ]);
    let resp = wikifier::mcp::handle_message(&msg).expect("mcp response");
    assert_eq!(
        resp.get("result").and_then(|r| r.get("isError")),
        Some(&Json::Bool(true)),
        "MCP must fail closed: {resp}"
    );
    assert!(!pwn2.exists(), "MCP --since=--output wrote outside file!");
}

#[test]
fn wk_p2_2_blocks_junction_write_escape_on_staging_and_wikifier() {
    let mut fx = Fixture::new("p2-2");
    fx.git(&["init", "-q", "-b", "main"]);
    fx.write("src/lib.rs", "pub fn safe() {}\n");
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-q", "-m", "init"]);

    let outside_stage = fx.root.join("outside_stage");
    let outside_wiki = fx.root.join("outside_wiki");
    fs::create_dir_all(&outside_stage).unwrap();
    fs::create_dir_all(&outside_wiki).unwrap();
    fx.link_dir(fx.repo().join(".wikifier_staging"), &outside_stage);
    fx.link_dir(fx.repo().join(".wikifier"), &outside_wiki);

    let repo_str = fx.repo().to_string_lossy().into_owned();
    let warm = fx.run(&["--project-root", &repo_str, "warm"]);
    assert!(
        !warm.status.success(),
        "warm must refuse junctioned .wikifier_staging: {}",
        String::from_utf8_lossy(&warm.stdout)
    );
    assert_eq!(
        fs::read_dir(&outside_stage).unwrap().count(),
        0,
        "warm wrote into outside_stage!"
    );

    let init = fx.run(&["--project-root", &repo_str, "init"]);
    assert!(
        !init.status.success(),
        "init must refuse junctioned .wikifier: {}",
        String::from_utf8_lossy(&init.stdout)
    );
    assert_eq!(
        fs::read_dir(&outside_wiki).unwrap().count(),
        0,
        "init wrote into outside_wiki!"
    );
}

#[test]
fn wk_p2_3_daemon_stop_refuses_to_kill_unrelated_process() {
    let fx = Fixture::new("p2-3");
    fx.git(&["init", "-q", "-b", "main"]);
    fx.write("src/lib.rs", "pub fn ok() {}\n");
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-q", "-m", "init"]);

    #[cfg(windows)]
    let mut innocent = Command::new("powershell")
        .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn innocent powershell");
    #[cfg(not(windows))]
    let mut innocent = Command::new("sleep")
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn innocent sleep");

    let pid = innocent.id();
    let staging = fx.repo().join(".wikifier_staging");
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("wikifier.pid"), pid.to_string()).unwrap();

    let repo_str = fx.repo().to_string_lossy().into_owned();
    let stop = fx.run(&["--project-root", &repo_str, "daemon", "stop"]);
    let still_alive = innocent.try_wait().expect("try_wait").is_none();
    let _ = innocent.kill();
    let _ = innocent.wait();

    assert!(
        !stop.status.success(),
        "daemon stop must refuse unverified bare PID: {}",
        String::from_utf8_lossy(&stop.stdout)
    );
    assert!(
        still_alive,
        "daemon stop terminated unrelated process {pid}!"
    );
}

#[test]
fn wk_p2_5_serve_blocks_git_sigillum_and_enforces_csrf_token() {
    let fx = Fixture::new("p2-5");
    fx.git(&["init", "-q", "-b", "main"]);
    fx.write("src/lib.rs", "pub fn ok() {}\n");
    fx.write(".sigillum/secret.txt", "SIGILLUM_SECRET_VALUE\n");
    fx.git(&["add", "src/lib.rs"]);
    fx.git(&["commit", "-q", "-m", "init"]);

    let repo_str = fx.repo().to_string_lossy().into_owned();
    let mut child = Command::new(WIKIFIER)
        .args(["--project-root", &repo_str, "serve", "0"])
        .current_dir(&fx.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn serve");

    let port_file = fx.repo().join(".wikifier_staging/serve.port");
    let token_file = fx.repo().join(".wikifier_staging/serve.token");
    let (port, token) = (0..250)
        .find_map(|_| {
            thread::sleep(Duration::from_millis(40));
            let port = fs::read_to_string(&port_file)
                .ok()
                .and_then(|s| s.trim().parse::<u16>().ok())?;
            let tok = fs::read_to_string(&token_file)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())?;
            Some((port, tok))
        })
        .expect("serve.port and serve.token");

    for req_path in [
        "/__wikifier/api/file?path=.git/config",
        "/__wikifier/api/file?path=.git./config",
        "/__wikifier/api/file?path=.sigillum/secret.txt",
        "/.sigillum/secret.txt",
        "/.wikifier_staging/serve.token",
    ] {
        let resp = http_req(
            port,
            &format!(
                "GET {req_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(
            resp.contains("403 Forbidden") || resp.contains("400 Bad Request"),
            "{req_path} must be refused, got: {resp}"
        );
        assert!(!resp.contains("[core]"), "{req_path} leaked .git/config");
        assert!(
            !resp.contains("SIGILLUM_SECRET_VALUE"),
            "{req_path} leaked .sigillum"
        );
        assert!(!resp.contains(&token), "{req_path} leaked serve.token");
    }

    let unauth = http_req(
        port,
        &format!(
            "POST /__wikifier/shutdown HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(
        unauth.contains("403 Forbidden"),
        "unauth shutdown: {unauth}"
    );

    let csrf_origin = http_req(
        port,
        &format!(
            "POST /__wikifier/run HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.test\r\nX-Wikifier-Token: {token}\r\nContent-Length: 21\r\nConnection: close\r\n\r\n{{\"cmd\":\"update-maps\"}}"
        ),
    );
    assert!(
        csrf_origin.contains("403 Forbidden"),
        "cross-origin run: {csrf_origin}"
    );

    let authed = http_req(
        port,
        &format!(
            "POST /__wikifier/shutdown HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nX-Wikifier-Token: {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(authed.contains("200 OK"), "authed shutdown: {authed}");
    let status = child.wait().expect("wait serve");
    assert!(status.success(), "serve exited with {status}");
}

#[test]
fn wk_p2_6_and_wk_p2_7_worktree_root_guard_and_git_sigillum_blocks() {
    let mut fx = Fixture::new("p2-6-7");
    let fake_home = fx.root.join("fake_home");
    fs::create_dir_all(fake_home.join("src")).unwrap();
    fs::write(fake_home.join("src/home_secret.rs"), "pub fn secret() {}\n").unwrap();

    let nongit = fx.root.join("nongit_proj");
    fs::create_dir_all(nongit.join("src")).unwrap();
    fs::write(nongit.join("src/app.rs"), "pub fn app() {}\n").unwrap();

    let out = Command::new(WIKIFIER)
        .args([
            "--project-root",
            &nongit.to_string_lossy(),
            "--worktree",
            &fake_home.to_string_lossy(),
            "list-paths",
            "--recursive",
        ])
        .env("USERPROFILE", &fake_home)
        .env("HOME", &fake_home)
        .stdin(Stdio::null())
        .output()
        .expect("run worktree home bypass test");
    let body = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "worktree $HOME must fail: {body}");
    assert!(
        !body.contains("home_secret.rs"),
        "leaked $HOME file: {body}"
    );
    assert_eq!(
        jsonutil::parse(body.trim()).ok().and_then(|v| v
            .get("error_type")
            .and_then(Json::as_str)
            .map(str::to_string)),
        Some("HomeDirRefused".to_string()),
        "{body}"
    );

    // WK-P2-7: block .git/, .git./, .sigillum/, .sigillum./, and junction -> .sigillum
    fx.git(&["init", "-q", "-b", "main"]);
    fx.write("src/lib.rs", "pub fn ok() {}\n");
    fx.write(".sigillum/secret.txt", "VAULT_SECRET\n");
    fx.git(&["add", "src/lib.rs"]);
    fx.git(&["commit", "-q", "-m", "init"]);
    let sig_dir = fx.repo().join(".sigillum");
    fx.link_dir(fx.repo().join("junc_sig"), &sig_dir);

    let repo_str = fx.repo().to_string_lossy().into_owned();
    for attack in [
        ".git/config",
        ".git./config",
        ".sigillum/secret.txt",
        ".sigillum./secret.txt",
        "junc_sig/secret.txt",
    ] {
        let prep = fx.run(&["--project-root", &repo_str, "prepare-edit", attack]);
        assert!(
            !prep.status.success(),
            "prepare-edit {attack} must fail: {}",
            String::from_utf8_lossy(&prep.stdout)
        );
    }
    let mg = fx.run(&[
        "--project-root",
        &repo_str,
        "mark-green",
        ".git/config",
        "capture",
    ]);
    assert!(!mg.status.success(), "mark-green .git/config must fail");
    let baselines = fx.repo().join(".wikifier_staging/baselines");
    if baselines.is_dir() {
        assert_eq!(fs::read_dir(baselines).unwrap().count(), 0);
    }
}
