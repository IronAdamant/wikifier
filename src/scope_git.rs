//! Git-aware scope discovery, git-ignore filtering, and container/child-project routing.
//!
//! Split out of `src/scope.rs` to keep every module under 500 code lines.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::scope::{
    excludes, fnmatch, is_excluded, is_source, read_path_list, rel_arg, walk, Scope,
    DEFAULT_EXCLUDES, UNCOVERED_COUNT_CAP,
};

type IndexStamp = Option<((u32, u32), u64)>;
type ExcludeStamp = Option<String>;

#[derive(Clone)]
struct CachedTracked {
    index_stamp: IndexStamp,
    exclude_stamp: ExcludeStamp,
    at: Instant,
    dirs: Vec<String>,
    root_files: Vec<String>,
}

fn exclude_stamp(root: &Path) -> ExcludeStamp {
    let path = crate::worktree::state(root, "exclude_patterns.txt");
    let bytes = fs::read(path).ok()?;
    Some(crate::velum::crypto::sha256_hex(&bytes))
}

fn tracked_snapshot(root: &Path) -> (Vec<String>, Vec<String>) {
    static SEEN: Mutex<Option<HashMap<PathBuf, CachedTracked>>> = Mutex::new(None);
    let idx_stamp = crate::git_index::GitIndex::stamp(root);
    let ex_stamp = exclude_stamp(root);
    let now = Instant::now();
    if let Ok(guard) = SEEN.lock() {
        if let Some(entry) = guard.as_ref().and_then(|m| m.get(root)) {
            let idx_fresh = match (&entry.index_stamp, &idx_stamp) {
                (Some(a), Some(b)) => a == b,
                (None, None) => now.duration_since(entry.at) < Duration::from_secs(2),
                _ => false,
            };
            if idx_fresh && entry.exclude_stamp == ex_stamp {
                return (entry.dirs.clone(), entry.root_files.clone());
            }
        }
    }
    let paths: Vec<String> = match crate::git_index::GitIndex::read(root) {
        Some(index) => index.paths().map(str::to_string).collect(),
        None => ls_files(root),
    };
    let (ex_names, ex_globs) = excludes(root);
    let mut dirs: Vec<String> = Vec::new();
    let mut root_files: Vec<String> = Vec::new();
    for rel in &paths {
        if !is_source(Path::new(rel)) || is_excluded(rel, &ex_names, &ex_globs) {
            continue;
        }
        if let Some((head, _)) = rel.split_once('/') {
            if head.starts_with('.') || dirs.iter().any(|d| d == head) {
                continue;
            }
            // A folder that git tracks but that is gone from disk (sparse checkout) is skipped.
            if root.join(head).is_dir() {
                dirs.push(head.to_string());
            }
        } else if !rel.starts_with('.') && root.join(rel).is_file() {
            root_files.push(rel.clone());
        }
    }
    dirs.sort();
    root_files.sort();
    root_files.dedup();
    if let Ok(mut guard) = SEEN.lock() {
        guard.get_or_insert_with(HashMap::new).insert(
            root.to_path_buf(),
            CachedTracked {
                index_stamp: idx_stamp,
                exclude_stamp: ex_stamp,
                at: now,
                dirs: dirs.clone(),
                root_files: root_files.clone(),
            },
        );
    }
    (dirs, root_files)
}

/// Top-level folders that hold a source file git tracks under `root`, outside default
/// excludes and `exclude_patterns.txt`, dot folders skipped. Cached per root until either
/// `.git/index` or `exclude_patterns.txt` changes.
pub fn tracked_source_dirs(root: &Path) -> Vec<String> {
    tracked_snapshot(root).0
}

/// Root-level source files (e.g. `build.rs`) git tracks directly under `root`, outside
/// `exclude_patterns.txt` and present on disk.
pub fn tracked_root_sources(root: &Path) -> Vec<String> {
    tracked_snapshot(root).1
}

/// `git ls-files` under `root`, relative to it. Empty when git is missing or `root` is not
/// inside a checkout.
fn ls_files(root: &Path) -> Vec<String> {
    let out = crate::proc::git_command(root)
        .args(["ls-files", "-z"])
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// Which of `rels` are ignored by git (`.gitignore`, `.git/info/exclude`, etc.).
/// Single lock-free `git check-ignore --stdin -z` call; empty outside git.
pub(crate) fn git_ignored_set(root: &Path, rels: &[String]) -> HashSet<String> {
    if rels.is_empty() || crate::git_index::git_dir(root).is_none() {
        return HashSet::new();
    }
    let Ok(mut child) = crate::proc::git_command(root)
        .args(["check-ignore", "--stdin", "-z"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return HashSet::new();
    };
    let writer = child.stdin.take().map(|mut stdin| {
        let payload: Vec<u8> = rels
            .iter()
            .flat_map(|r| r.as_bytes().iter().copied().chain(std::iter::once(0u8)))
            .collect();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
            drop(stdin);
        })
    });
    let out = child.wait_with_output();
    if let Some(handle) = writer {
        let _ = handle.join();
    }
    let Ok(out) = out else {
        return HashSet::new();
    };
    if !out.status.success() && out.status.code() != Some(1) {
        return HashSet::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

pub(crate) fn is_child_project(path: &Path) -> bool {
    path.join(".git").exists()
        || path.join("file_health.json").exists()
        || path.join(".wikifier_staging").is_dir()
        || path.join(crate::layout::LAYOUT_FILE).is_file()
}

/// For a root that holds several projects (a container): the child project that `file`
/// (relative to the root, or absolute) sits in, and `file` relative to that project.
pub fn child_project_for(root: &Path, file: &str) -> Option<(PathBuf, String)> {
    if file.trim().is_empty() || child_projects(root).0 < 3 {
        return None;
    }
    let rel = rel_arg(root, file);
    if Path::new(&rel).is_absolute() {
        return None;
    }
    let (head, rest) = rel.split_once('/')?;
    let child = root.join(head);
    if rest.is_empty() || head.starts_with('.') || !child.is_dir() || !is_child_project(&child) {
        return None;
    }
    Some((child, rest.to_string()))
}

/// For an absolute `file` path: walk up its parents to find the enclosing git checkout (or
/// worktree) and return `(enclosing_root, project_relative_file)` when `file` sits in a
/// different git checkout than `root` (including a child git repo under a non-git parent
/// folder holding 1 or 2 repos).
pub fn project_for_absolute(root: &Path, file: &str) -> Option<(PathBuf, String)> {
    let path = Path::new(file);
    if !path.is_absolute() || !path.exists() {
        return None;
    }
    let root_is_git = root.join(".git").exists();
    if root_is_git {
        if path.strip_prefix(root).is_ok() {
            return None;
        }
        if let (Ok(real_root), Ok(real_path)) = (root.canonicalize(), path.canonicalize()) {
            if real_path.strip_prefix(&real_root).is_ok() {
                return None;
            }
        }
    }
    let mut cur = path.parent()?;
    loop {
        if cur.join(".git").exists() {
            let rel = rel_arg(cur, file);
            if !Path::new(&rel).is_absolute() && !rel.is_empty() {
                return Some((cur.to_path_buf(), rel));
            }
            return None;
        }
        cur = cur.parent()?;
    }
}

/// The answer for a folder of projects: what it is, and the exact call that works.
pub fn container_note(root: &Path, scope: &Scope) -> String {
    let first = scope
        .child_sample
        .first()
        .cloned()
        .unwrap_or_else(|| "project".to_string());
    format!(
        "{} is a folder of {} projects ({}), not one project. Name the project: start the file path with its folder (\"file\": \"{first}/src/main.rs\"), or pass \"project_root\": \"{}\".",
        root.display(),
        scope.child_count,
        scope.child_sample.join(", "),
        root.join(&first).display().to_string().replace('\\', "/"),
    )
}

pub(crate) fn child_projects(root: &Path) -> (usize, Vec<String>) {
    let mut n = 0;
    let mut sample = Vec::new();
    let entries = match fs::read_dir(root) {
        Ok(e) => e,
        Err(_) => return (0, sample),
    };
    for ent in entries.flatten() {
        let name = ent.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let path = ent.path();
        if !path.is_dir() {
            continue;
        }
        if is_child_project(&path) {
            n += 1;
            if sample.len() < 8 {
                sample.push(name.into_owned());
            }
        }
    }
    sample.sort();
    (n, sample)
}

/// Top-level folders with source files that no prefix covers (a prefix covers a folder when it
/// is that folder, sits inside it, or contains it). Honours `exclude_patterns.txt` and the
/// default excludes, so `target/` and `node_modules/` never show up.
pub fn uncovered_dirs(root: &Path, prefixes: &[String]) -> Vec<(String, usize)> {
    let (ex_names, ex_globs) = excludes(root);
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let canon_root = crate::root_guard::canonical_clean(root);
    let mut found = Vec::new();
    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        let path = ent.path();
        if name.starts_with('.')
            || ex_names.iter().any(|n| n == &name)
            || ex_globs.iter().any(|g| fnmatch(g, &name))
            || crate::root_guard::is_symlink_or_junction(&path, ent.file_type().ok().as_ref())
            || !path.is_dir()
        {
            continue;
        }
        let Some(canon_dir) = crate::root_guard::canonical_within_root(&canon_root, &path) else {
            continue;
        };
        let covered = prefixes.iter().any(|p| {
            p == &name || p.starts_with(&format!("{name}/")) || name.starts_with(&format!("{p}/"))
        });
        if covered {
            continue;
        }
        let mut visited = std::collections::HashSet::new();
        visited.insert(canon_root.clone());
        visited.insert(canon_dir);
        let mut files = Vec::new();
        walk(
            &canon_root,
            &path,
            &name,
            &ex_names,
            &ex_globs,
            &mut visited,
            0,
            &mut files,
        );
        if !files.is_empty() {
            found.push((name, files.len().min(UNCOVERED_COUNT_CAP)));
        }
    }
    found.sort();
    found
}

/// The uncovered top-level folder that holds `rel`, with its source-file count.
pub fn uncovered_home<'a>(scope: &'a Scope, rel: &str) -> Option<&'a (String, usize)> {
    scope
        .uncovered
        .iter()
        .find(|(dir, _)| rel == dir || rel.starts_with(&format!("{dir}/")))
}

/// Add every uncovered folder to `map_paths.txt` and `monitored_paths.txt`. Returns the
/// folders added. Both files are written back whole: comments and order are kept.
pub fn add_uncovered(root: &Path, scope: &Scope) -> Result<Vec<String>, String> {
    let dirs: Vec<String> = scope.uncovered.iter().map(|(d, _)| d.clone()).collect();
    if dirs.is_empty() {
        return Ok(dirs);
    }
    for name in ["map_paths.txt", "monitored_paths.txt"] {
        let path = crate::worktree::state_write(root, name);
        let mut text = fs::read_to_string(&path).unwrap_or_default();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        let have = read_path_list(root, name);
        for dir in &dirs {
            if !have.iter().any(|h| h == dir) {
                text.push_str(&format!("{dir}/\n"));
            }
        }
        crate::confinement::confined_write(root, &path, text.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(dirs)
}

/// Map roots for a fresh `init`: `src/` when it exists, else every top-level directory that
/// holds a source file (a Cargo workspace's `crates/`, a Python package dir, `tests/`).
/// Falls back to `src/` so the scope error still names a directory to create.
pub fn default_map_roots(root: &Path) -> Vec<String> {
    if root.join("src").is_dir() {
        return vec!["src/".to_string()];
    }
    let mut found: Vec<String> = fs::read_dir(root)
        .map(|entries| {
            entries
                .flatten()
                .filter(|ent| ent.path().is_dir())
                .map(|ent| ent.file_name().to_string_lossy().into_owned())
                .filter(|name| !skip_dir(name) && has_source(&root.join(name), 6))
                .map(|name| format!("{name}/"))
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    if found.is_empty() {
        found.push("src/".to_string());
    }
    found
}

fn skip_dir(name: &str) -> bool {
    name.starts_with('.') || DEFAULT_EXCLUDES.contains(&name)
}

fn has_source(dir: &Path, depth: usize) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut subdirs = Vec::new();
    for ent in entries.flatten() {
        let path = ent.path();
        if path.is_dir() {
            if depth > 0 && !skip_dir(&ent.file_name().to_string_lossy()) {
                subdirs.push(path);
            }
        } else if is_source(&path) {
            return true;
        }
    }
    subdirs.into_iter().any(|sub| has_source(&sub, depth - 1))
}
