//! The old Python implementation is gone. Nothing in CI, the scripts or the tests may fetch,
//! install or start it, and nothing may name the commit it was benchmarked at. Python source
//! files used as parser input (fixtures, `src/pkg/*.py` written by a test) are product
//! behaviour and are not scanned for.
//!
//! The second half is the speed floor: a fixed, generous limit per command on a small tree,
//! starting nothing but the Rust binary. Recorded medians (5.0.0, small tree) are 2 ms for
//! startup and 8 ms for a cold `update-maps`; the floors are far above that so a loaded CI
//! machine passes and only a large regression fails.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "fixtures") {
                continue;
            }
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

#[test]
fn nothing_starts_or_names_the_old_python_implementation() {
    // Pieces are joined so this file does not match its own patterns.
    let banned: Vec<String> = vec![
        ["setup", "-python"].concat(),
        ["pip ", "install"].concat(),
        ["python3 ", "-m wikifier"].concat(),
        ["python ", "-m wikifier"].concat(),
        ["PYTHON", "PATH"].concat(),
        ["24812", "ef"].concat(),
        ["Command::new(\"", "python"].concat(),
        ["Command::new(\"", "sqlite3"].concat(),
        ["legacy_", "cache"].concat(),
        ["wikifier", "-py"].concat(),
    ];
    let mut files = Vec::new();
    for dir in ["src", ".github", "scripts", "tests", "benches", "examples"] {
        files_under(&repo().join(dir), &mut files);
    }
    let me = repo().join("tests").join("no_legacy.rs");
    let mut hits = Vec::new();
    for path in files {
        if path == me {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for pattern in &banned {
            if text.contains(pattern.as_str()) {
                hits.push(format!("{}: {pattern}", path.display()));
            }
        }
    }
    assert!(hits.is_empty(), "old implementation referenced: {hits:?}");
}

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wikifier"))
}

fn small_tree() -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("wk-floor-{}-{n}", std::process::id()));
    fs::create_dir_all(root.join("src/pkg")).unwrap();
    fs::write(root.join("map_paths.txt"), "src\n").unwrap();
    fs::write(root.join("monitored_paths.txt"), "src\n").unwrap();
    fs::write(root.join("src/pkg/a.py"), "def a():\n    return 1\n").unwrap();
    fs::write(root.join("src/pkg/b.py"), "from .a import a\n").unwrap();
    root
}

fn timed(root: &Path, args: &[&str]) -> Duration {
    let started = Instant::now();
    let out = Command::new(bin())
        .arg("--target")
        .arg(root)
        .args(args)
        .output()
        .expect("run wikifier");
    let elapsed = started.elapsed();
    assert!(out.status.success(), "{args:?}: {out:?}");
    elapsed
}

#[test]
fn speed_floor_on_a_small_tree() {
    let root = small_tree();
    let startup = timed(&root, &["--version"]);
    let cold = timed(&root, &["update-maps"]);
    let warm = timed(&root, &["update-maps"]);
    let check = timed(&root, &["check-changes"]);
    let _ = fs::remove_dir_all(&root);
    assert!(startup < Duration::from_secs(2), "startup {startup:?}");
    assert!(cold < Duration::from_secs(5), "cold update-maps {cold:?}");
    assert!(warm < Duration::from_secs(5), "warm update-maps {warm:?}");
    assert!(check < Duration::from_secs(5), "check-changes {check:?}");
}
