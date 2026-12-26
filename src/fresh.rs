//! Is the map behind the last commit, and does that change an answer?
//!
//! `update_maps` records the commit it saw (`head` in `incremental_status.json`). A reader
//! compares that with git's HEAD now. Equal: nothing to do. Different: one `git diff
//! --name-only` between the two says whether any file the map is made from changed (a source
//! file in the scope, or a file that decides what the scope or the resolver sees). Commits
//! that touched only documents, tests outside the scope or other folders leave the map as it
//! was, so they do not make it "behind". Without git, or when git cannot say, the older
//! rule applies: the HEAD log is newer than the map.
//!
//! A commit is not the only way a file moves under the map. An edit that nothing recorded
//! (no `record-change` hook, an editor outside the harness, `git checkout -- file`) leaves
//! the map's rows older than the file. [`disk_changes`] finds those by stat: every mapped
//! file's size and mtime against the row written for it, plus one walk for files that are
//! new or gone. It reads no file's content, so on an unchanged tree it costs a walk and a
//! stat per file.

use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::time::SystemTime;

use crate::scope::{self, Scope};

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The map matches git's HEAD, or there is no git to compare with.
    Current,
    /// HEAD moved, but no commit since the map touched a file it is made from. Carries the
    /// new HEAD, which a reader may record so the next check costs nothing.
    Unchanged(String),
    /// A commit since the map changed something the map is made from.
    Behind,
}

/// The commit `root`'s checkout (or worktree) is on, read from `.git` without running git.
/// `None` for a directory that is not a git checkout, a repository format this reader does
/// not know, or a branch that has no commit yet.
pub fn head_sha(root: &Path) -> Option<String> {
    let dir = crate::git_index::git_dir(root)?;
    let common = match fs::read_to_string(dir.join("commondir")) {
        Ok(rel) => dir.join(rel.trim()),
        Err(_) => dir.clone(),
    };
    let head = fs::read_to_string(dir.join("HEAD")).ok()?;
    let head = head.trim();
    let sha = match head.strip_prefix("ref:") {
        None => head.to_string(),
        Some(name) => {
            let name = name.trim();
            match fs::read_to_string(dir.join(name))
                .or_else(|_| fs::read_to_string(common.join(name)))
            {
                Ok(text) => text.trim().to_string(),
                Err(_) => packed_ref(&common, name)?,
            }
        }
    };
    (sha.len() >= 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())).then_some(sha)
}

/// How many commits git HEAD is ahead of the commit the map was built at.
/// `Some(0)` when equal, `None` when not in git, no recorded commit, or HEAD was rewound
/// to an ancestor of the stored commit (diverged).
pub fn behind_commits(root: &Path) -> Option<i64> {
    let then = crate::maps_out::read_status(root)
        .get("head")
        .and_then(|h| h.as_str())
        .map(str::to_string)?;
    let now = head_sha(root)?;
    if then == now {
        return Some(0);
    }
    let out = crate::proc::git_command(root)
        .args([
            "rev-list",
            "--left-right",
            "--count",
            "--end-of-options",
            &format!("{then}...{now}"),
            "--",
        ])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.split_whitespace();
    let left: i64 = parts.next()?.parse().ok()?;
    let right: i64 = parts.next()?.parse().ok()?;
    if right > 0 {
        Some(right)
    } else if left > 0 {
        None
    } else {
        Some(0)
    }
}

/// ISO-8601 UTC timestamp of when the stored map was last analysed.
pub fn analysed_at(root: &Path) -> Option<String> {
    let status = crate::maps_out::read_status(root);
    if let Some(at) = status
        .get("analysed_at")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        return Some(at.to_string());
    }
    let path = crate::worktree::staging(root).join("incremental_status.json");
    let secs = mtime(&path)?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(crate::timeutil::format_utc_iso(secs))
}

fn packed_ref(git_dir: &Path, name: &str) -> Option<String> {
    let text = fs::read_to_string(git_dir.join("packed-refs")).ok()?;
    text.lines().find_map(|line| {
        let (sha, found) = line.split_once(' ')?;
        (found == name && !line.starts_with(['#', '^'])).then(|| sha.to_string())
    })
}

fn mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

/// Files that differ between two commits, `/`-separated, deletions and both sides of a
/// rename included. `None` when git cannot answer (not installed, commit gone).
fn changed_paths(root: &Path, then: &str, now: &str) -> Option<Vec<String>> {
    let out = crate::proc::git_command(root)
        .args([
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            "--end-of-options",
            then,
            now,
            "--",
        ])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// True when a change to `rel` can change the map: a source file in the scope, or a file
/// that settles the scope, the excludes or how imports resolve.
fn touches_map(scope: &Scope, rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let setting = matches!(
        name,
        "Cargo.toml"
            | "package.json"
            | "jsconfig.json"
            | "map_paths.txt"
            | "exclude_patterns.txt"
            | "monitored_paths.txt"
    ) || (name.starts_with("tsconfig") && name.ends_with(".json"));
    if setting
        && (!rel.contains('/') || rel.starts_with(".wikifier/") || scope::in_scope(scope, rel))
    {
        return true;
    }
    scope::is_source(Path::new(rel)) && scope::in_scope(scope, rel)
}

/// Where the map stands against git. Two small reads when HEAD has not moved. `scope` is
/// the caller's, when it already has one; otherwise it is read only if a diff is needed.
pub fn check(root: &Path, scope: Option<&Scope>) -> Verdict {
    let Some(git_dir) = crate::git_index::git_dir(root) else {
        return Verdict::Current;
    };
    let status = crate::worktree::staging(root).join("incremental_status.json");
    let Some(built) = mtime(&status) else {
        return Verdict::Current;
    };
    let stored = crate::maps_out::read_status(root)
        .get("head")
        .and_then(|h| h.as_str())
        .map(str::to_string);
    let (Some(then), Some(now)) = (stored, head_sha(root)) else {
        // No recorded commit (a map built by an older version) or no readable HEAD.
        let log = mtime(&git_dir.join("logs").join("HEAD"));
        return match log {
            Some(log) if log > built => Verdict::Behind,
            _ => Verdict::Current,
        };
    };
    if then == now {
        return Verdict::Current;
    }
    let Some(paths) = changed_paths(root, &then, &now) else {
        return Verdict::Behind;
    };
    let owned;
    let scope = match scope {
        Some(scope) => scope,
        None => {
            owned = scope::detect(root);
            &owned
        }
    };
    if paths.iter().any(|path| touches_map(scope, path)) {
        Verdict::Behind
    } else {
        Verdict::Unchanged(now)
    }
}

/// Record that the map is right for `head` (see [`Verdict::Unchanged`]).
pub fn record_head(root: &Path, head: &str) {
    let mut status = crate::maps_out::read_status(root);
    status.insert("head", crate::jsonutil::Json::String(head.to_string()));
    let _ = crate::maps_out::write_status(root, &status);
}

/// If git HEAD moved since the map's recorded `head` and every map-affecting path in
/// `then..now` is in `covered` (e.g., just refreshed by `record-change`), advance the
/// recorded `head` to `now` so `behind_commits` reflects the up-to-date map.
pub fn advance_head_if_covered(root: &Path, covered: &std::collections::BTreeSet<String>) {
    let Some(then) = crate::maps_out::read_status(root)
        .get("head")
        .and_then(|h| h.as_str())
        .map(str::to_string)
    else {
        return;
    };
    let Some(now) = head_sha(root) else {
        return;
    };
    if then == now {
        return;
    }
    let Some(paths) = changed_paths(root, &then, &now) else {
        return;
    };
    let scope = scope::detect(root);
    let all_covered = paths
        .iter()
        .filter(|path| touches_map(&scope, path))
        .all(|path| covered.contains(path.as_str()));
    if all_covered {
        record_head(root, &now);
    }
}

/// The tools whose answer comes from the map (or from the files the map lists) and so need
/// it current. Names as the CLI and MCP give them.
pub fn reads_map(tool: &str) -> bool {
    matches!(
        tool,
        "session-bootstrap"
            | "bootstrap"
            | "session-start"
            | "session_bootstrap"
            | "get_project_status"
            | "suggest-next"
            | "suggest"
            | "suggest-next-actions"
            | "suggest_next_actions"
            | "issues"
            | "get_files_needing_attention"
            | "prepare-edit"
            | "prepare_edit"
            | "lookup"
            | "preflight"
            | "dependencies"
            | "deps"
            | "get_dependencies"
            | "dependents"
            | "importers"
            | "get_dependents"
            | "list-paths"
            | "list_paths"
            | "cycles"
            | "get_cycles"
            | "get_file_wiki"
            | "check-changes"
            | "check_changes"
            | "health"
            | "validate"
            | "get_resolution_diagnostics"
            | "get_barrel_reports"
            | "get_incremental_status"
    )
}

/// How the files under the scope differ from the map's rows (see the module note).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DiskChanges {
    /// Mapped files whose size or mtime is not the one the map recorded.
    pub edited: usize,
    /// Files in the scope that the map does not hold.
    pub new: usize,
    /// Mapped files that are gone from disk or no longer in the scope.
    pub gone: usize,
    /// `map_paths.txt` names a folder that is not there, so the map cannot be brought up
    /// to date; the refresh says why.
    pub scope_error: bool,
    /// The edited and new files, which the refresh parses; it does not stat the rest again.
    pub parse: std::collections::BTreeSet<String>,
}

impl DiskChanges {
    pub fn total(&self) -> usize {
        self.edited + self.new + self.gone + usize::from(self.scope_error)
    }

    /// The start of a note: what is different between the map and the disk.
    pub fn cause(&self) -> String {
        if self.scope_error {
            "map_paths.txt names a folder that is not there".to_string()
        } else {
            format!("{} changed on disk since the map was made", self.phrase())
        }
    }

    /// `3 files (2 edited, 1 new)`; kinds that are zero are left out.
    pub fn phrase(&self) -> String {
        let total = self.total();
        let mut kinds = Vec::new();
        for (n, word) in [
            (self.edited, "edited"),
            (self.new, "new"),
            (self.gone, "gone"),
        ] {
            if n > 0 {
                kinds.push(format!("{n} {word}"));
            }
        }
        format!(
            "{total} file{} ({})",
            if total == 1 { "" } else { "s" },
            kinds.join(", ")
        )
    }
}

/// Files that changed on disk since the map's rows were written, committed or not. `None`
/// when there is no map, the root is a container or the scope is broken: those have their
/// own answers. Reads rows and file stats only; no file is opened.
pub fn disk_changes(root: &Path) -> Option<DiskChanges> {
    // The map's rows, `path, mtime_ns, size, ...`, read in place: no copy per row.
    let text = fs::read_to_string(crate::cache::index_file(root)).ok()?;
    let rows: std::collections::HashMap<&str, (u128, u64)> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.trim().split('\t');
            let rel = parts.next().filter(|rel| !rel.is_empty())?;
            let mtime = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let size = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            Some((rel, (mtime, size)))
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    let scope = scope::detect_lean(root);
    if scope.container {
        return None;
    }
    let mut found = DiskChanges::default();
    if !scope.missing_dirs.is_empty() {
        found.scope_error = true;
        return Some(found);
    }
    let files = scope::collect_stamped(root, &scope).ok()?;
    let mut seen = 0usize;
    for (rel, stamp) in &files {
        match rows.get(rel.as_str()) {
            None => {
                found.new += 1;
                found.parse.insert(rel.clone());
            }
            Some((mtime, size)) => {
                seen += 1;
                // A zero mtime is a row that never recorded one: the next update stamps it.
                if *mtime == 0 || *stamp != Some((*mtime, *size)) {
                    found.edited += 1;
                    found.parse.insert(rel.clone());
                }
            }
        }
    }
    found.gone = rows.len().saturating_sub(seen);
    Some(found)
}
