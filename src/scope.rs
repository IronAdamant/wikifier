//! Map scope. A missing configured directory is an error scope, not a full-tree walk.
//! Three or more child projects make the root a container: do not walk it.
//! The scope is `map_paths.txt` plus every top-level folder holding a source file git tracks
//! ([`tracked_source_dirs`]); `exclude_patterns.txt` is how a folder is kept out.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Hard recursion bound for directory walking (defense-in-depth alongside visited-dir tracking).
const MAX_WALK_DEPTH: usize = 64;

pub use crate::scope_git::{
    add_uncovered, child_project_for, container_note, default_map_roots, project_for_absolute,
    tracked_root_sources, tracked_source_dirs, uncovered_dirs, uncovered_home,
};
use crate::scope_git::{child_projects, git_ignored_set};

pub const SOURCE_EXTS: &[&str] = &[
    ".py", ".js", ".ts", ".jsx", ".tsx", ".mjs", ".cjs", ".mts", ".cts", ".rs", ".go", ".c", ".h",
    ".cpp", ".cc", ".cxx", ".hpp", ".hh", ".cs", ".java",
];

pub(crate) const DEFAULT_EXCLUDES: &[&str] = &[
    "node_modules",
    ".git",
    ".sigillum",
    "dist",
    "build",
    ".next",
    "coverage",
    "__pycache__",
    "tmp",
    "temp",
    ".turbo",
    ".cache",
    "target",
    "out",
    ".wikifier_staging",
    ".wikifier",
    ".venv",
    "venv",
];

#[derive(Clone, Debug)]
pub struct Scope {
    pub prefixes: Vec<String>,
    pub full_tree: bool,
    pub missing_dirs: Vec<String>,
    pub container: bool,
    pub child_count: usize,
    pub child_sample: Vec<String>,
    pub warnings: Vec<String>,
    pub bare_dot: bool,
    pub ok: bool,
    /// Top-level folders that hold source files but sit outside the scope, with a count of
    /// their source files (capped). `map_paths.txt` is written once at `init`; a folder added
    /// later and not tracked by git is left out unless this list says so.
    pub uncovered: Vec<(String, usize)>,
    /// Top-level folders in `prefixes` that come from git, not from `map_paths.txt`: every
    /// folder holding a source file git tracks is mapped, so a folder added after `init`
    /// (whose list was written once) is not left out. `exclude_patterns.txt` keeps one out.
    pub from_git: Vec<String>,
    /// Root-level source files (e.g. `build.rs`) tracked by git directly under the root.
    pub tracked_root_files: Vec<String>,
}

/// Most source files counted per uncovered folder; the count reads "N+" past it.
pub const UNCOVERED_COUNT_CAP: usize = 5000;

impl Scope {
    pub fn allows_walk(&self) -> bool {
        !self.container
            && self.missing_dirs.is_empty()
            && (self.full_tree || !self.prefixes.is_empty())
    }
}

pub fn detect(root: &Path) -> Scope {
    detect_with(root, true)
}

/// [`detect`] without the walk that counts source files outside the scope (`uncovered` stays
/// empty). For a caller that only needs the folders to walk and must stay cheap.
pub fn detect_lean(root: &Path) -> Scope {
    detect_with(root, false)
}

fn detect_with(root: &Path, count_uncovered: bool) -> Scope {
    let mut warnings = Vec::new();
    let (child_count, child_sample) = child_projects(root);
    let container = child_count >= 3;
    if container {
        warnings.push(format!(
            "project_root looks like a multi-project container ({child_count} child projects e.g. {child_sample:?}). Target a single child project instead."
        ));
    }
    let monitored = read_path_list(root, "monitored_paths.txt");
    let map_paths = read_path_list(root, "map_paths.txt");
    let bare_dot = monitored.is_empty() || monitored.iter().any(|p| p == "." || p == "./");
    if bare_dot && !container {
        warnings
            .push("monitored_paths is bare '.' or missing. Prefer lean package roots.".to_string());
    }
    let (mut prefixes, missing, full_tree) = resolve_prefixes(root, &map_paths, &monitored);
    let mut from_git = Vec::new();
    if !container && !full_tree {
        for dir in tracked_source_dirs(root) {
            let covered = prefixes
                .iter()
                .any(|p| p == &dir || dir.starts_with(&format!("{p}/")));
            if !covered {
                // A configured prefix inside the folder is now walked as part of it.
                prefixes.retain(|p| !p.starts_with(&format!("{dir}/")));
                prefixes.push(dir.clone());
                from_git.push(dir);
            }
        }
    }
    if !missing.is_empty() {
        warnings.push(format!(
            "configured directory scope is missing: {}. Not walking the project root.",
            missing.join(", ")
        ));
    }
    let ok = warnings.is_empty();
    let uncovered = if !count_uncovered || container || full_tree || prefixes.is_empty() {
        Vec::new()
    } else {
        uncovered_dirs(root, &prefixes)
    };
    let tracked_root_files = if !container && !full_tree {
        tracked_root_sources(root)
    } else {
        Vec::new()
    };
    Scope {
        uncovered,
        from_git,
        tracked_root_files,
        prefixes,
        full_tree: full_tree && missing.is_empty() && !container,
        missing_dirs: missing,
        container,
        child_count,
        child_sample,
        warnings,
        bare_dot,
        ok,
    }
}

fn resolve_prefixes(
    root: &Path,
    map_paths: &[String],
    monitored: &[String],
) -> (Vec<String>, Vec<String>, bool) {
    if !map_paths.is_empty() {
        return split_existing(root, map_paths);
    }
    let mon_dirs: Vec<String> = monitored
        .iter()
        .filter(|p| !p.starts_with('#') && *p != "." && *p != "./")
        .filter(|p| {
            let path = resolve_entry(root, p);
            path.is_dir() || looks_like_dir(p)
        })
        .cloned()
        .collect();
    if !mon_dirs.is_empty() {
        return split_existing(root, &mon_dirs);
    }
    (Vec::new(), Vec::new(), true)
}

fn looks_like_dir(p: &str) -> bool {
    let suf = Path::new(p.trim_end_matches('/'))
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    suf.is_empty()
}

fn split_existing(root: &Path, entries: &[String]) -> (Vec<String>, Vec<String>, bool) {
    let mut prefixes = Vec::new();
    let mut missing = Vec::new();
    for raw in entries {
        let path = resolve_entry(root, raw);
        if path.is_dir() {
            let rel = rel_prefix(root, &path);
            if rel == "." {
                return (Vec::new(), Vec::new(), true);
            }
            if !prefixes.contains(&rel) {
                prefixes.push(rel);
            }
        } else if path.is_file() {
            if let Some(parent) = path.parent() {
                let rel = rel_prefix(root, parent);
                if rel != "." && !prefixes.contains(&rel) {
                    prefixes.push(rel);
                }
            }
        } else if looks_like_dir(raw) {
            missing.push(raw.trim_end_matches('/').to_string());
        }
    }
    if prefixes.is_empty() && !missing.is_empty() {
        return (Vec::new(), missing, false);
    }
    (prefixes, missing, false)
}

fn resolve_entry(root: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(raw.trim_end_matches('/'))
    }
}

fn rel_prefix(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

pub fn read_path_list(root: &Path, name: &str) -> Vec<String> {
    let text = match fs::read_to_string(crate::worktree::state(root, name)) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let p = line.trim();
        if p.is_empty() || p.starts_with('#') {
            continue;
        }
        let p = p
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_end_matches('/');
        if p.is_empty() || p == "." || p == "./" {
            continue;
        }
        out.push(p.to_string());
    }
    out
}

pub fn excludes(root: &Path) -> (Vec<String>, Vec<String>) {
    let mut names: Vec<String> = DEFAULT_EXCLUDES.iter().map(|s| (*s).to_string()).collect();
    let mut globs = Vec::new();
    let text = fs::read_to_string(crate::worktree::state(root, "exclude_patterns.txt"))
        .unwrap_or_default();
    for line in text.lines() {
        let p = line.trim();
        if p.is_empty() || p.starts_with('#') {
            continue;
        }
        let p = p.split_whitespace().next().unwrap_or("");
        let clean = p.trim_end_matches("/*").trim_end_matches('/');
        if clean.is_empty() {
            continue;
        }
        if clean.contains('*') || clean.contains('?') || clean.contains('[') {
            globs.push(clean.to_string());
        }
        names.push(clean.to_string());
    }
    (names, globs)
}

/// True when `rel` (slash-separated path relative to project root) matches any exclude
/// name or glob, either as a single path component or as a subpath prefix (`services/api`).
pub(crate) fn is_excluded(rel: &str, ex_names: &[String], ex_globs: &[String]) -> bool {
    if rel
        .split('/')
        .any(crate::root_guard::is_forbidden_repo_segment)
    {
        return true;
    }
    for pat in ex_names {
        if pat.contains('/') {
            if rel == pat || rel.starts_with(&format!("{pat}/")) {
                return true;
            }
        } else if rel.split('/').any(|part| part == pat) {
            return true;
        }
    }
    for pat in ex_globs {
        if pat.contains('/') {
            if fnmatch(pat, rel) {
                return true;
            }
        } else if rel.split('/').any(|part| fnmatch(pat, part)) {
            return true;
        }
    }
    false
}

pub fn is_source(path: &Path) -> bool {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let lower = name.to_ascii_lowercase();
    SOURCE_EXTS.iter().any(|ext| lower.ends_with(ext))
}

pub fn collect(root: &Path, scope: &Scope) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    collect_with(root, scope, |path, _rel, _meta| out.push(path))?;
    let rels: Vec<String> = out.iter().map(|p| rel_of(root, p)).collect();
    let ignored = git_ignored_set(root, &rels);
    if !ignored.is_empty() {
        out.retain(|p| !ignored.contains(&rel_of(root, p)));
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// A file found by [`collect_stamped`]: its path relative to the root and `(mtime_ns, size)`.
pub type Stamped = (String, Option<(u128, u64)>);

/// What [`collect`] finds, as `(rel, (mtime_ns, size))`, sorted and deduplicated.
pub fn collect_stamped(root: &Path, scope: &Scope) -> Result<Vec<Stamped>, String> {
    let mut out = Vec::new();
    collect_with(root, scope, |_path, rel, meta| {
        out.push((rel, meta.as_ref().and_then(crate::cache::stamp_of)));
    })?;
    let rels: Vec<String> = out.iter().map(|(r, _)| r.clone()).collect();
    let ignored = git_ignored_set(root, &rels);
    if !ignored.is_empty() {
        out.retain(|(r, _)| !ignored.contains(r));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0 == b.0);
    Ok(out)
}

fn collect_with(
    root: &Path,
    scope: &Scope,
    mut on_file: impl FnMut(PathBuf, String, Option<fs::Metadata>),
) -> Result<(), String> {
    if scope.container {
        return Err("container root is not a project".into());
    }
    if !scope.missing_dirs.is_empty() {
        return Err(format!("missing scope: {}", scope.missing_dirs.join(", ")));
    }
    let (ex_names, ex_globs) = excludes(root);
    let canon_root = crate::root_guard::canonical_clean(root);
    let mut visited: HashSet<PathBuf> = HashSet::new();
    visited.insert(canon_root.clone());
    if scope.full_tree {
        walk_with(
            &canon_root,
            root,
            "",
            &ex_names,
            &ex_globs,
            &mut visited,
            0,
            &mut on_file,
        );
    } else {
        for pref in &scope.prefixes {
            let dir = root.join(pref);
            if !dir.is_dir() || crate::root_guard::is_symlink_or_junction(&dir, None) {
                continue;
            }
            if let Some(canon_dir) = crate::root_guard::canonical_within_root(&canon_root, &dir) {
                if visited.insert(canon_dir) {
                    walk_with(
                        &canon_root,
                        &dir,
                        pref,
                        &ex_names,
                        &ex_globs,
                        &mut visited,
                        0,
                        &mut on_file,
                    );
                }
            }
        }
        for file in &scope.tracked_root_files {
            let path = root.join(file);
            if path.is_file()
                && !is_excluded(file, &ex_names, &ex_globs)
                && !crate::root_guard::is_symlink_or_junction(&path, None)
                && crate::root_guard::canonical_within_root(&canon_root, &path).is_some()
            {
                let meta = fs::metadata(&path).ok();
                on_file(path, file.clone(), meta);
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn walk_with(
    canon_root: &Path,
    dir: &Path,
    rel: &str,
    ex_names: &[String],
    ex_globs: &[String],
    visited: &mut HashSet<PathBuf>,
    depth: usize,
    on_file: &mut impl FnMut(PathBuf, String, Option<fs::Metadata>),
) {
    if depth >= MAX_WALK_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if is_excluded(&child, ex_names, ex_globs) {
            continue;
        }
        let path = ent.path();
        let kind = ent.file_type();
        // Never traverse symlinks or Windows NTFS junctions (prevents repo escape and cyclic loops).
        if crate::root_guard::is_symlink_or_junction(&path, kind.as_ref().ok()) {
            continue;
        }
        let Ok(k) = kind else {
            continue;
        };
        if k.is_dir() {
            // Never cross into nested standalone `.git` repositories.
            if path != canon_root && path.join(".git").exists() {
                continue;
            }
            if let Some(canon_dir) = crate::root_guard::canonical_within_root(canon_root, &path) {
                if visited.insert(canon_dir) {
                    walk_with(
                        canon_root,
                        &path,
                        &child,
                        ex_names,
                        ex_globs,
                        visited,
                        depth + 1,
                        on_file,
                    );
                }
            }
        } else if k.is_file()
            && is_source(Path::new(&name))
            && crate::root_guard::canonical_within_root(canon_root, &path).is_some()
        {
            let meta = ent.metadata().ok();
            on_file(path, child, meta);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn walk(
    canon_root: &Path,
    dir: &Path,
    rel: &str,
    ex_names: &[String],
    ex_globs: &[String],
    visited: &mut HashSet<PathBuf>,
    depth: usize,
    out: &mut Vec<PathBuf>,
) {
    walk_with(
        canon_root,
        dir,
        rel,
        ex_names,
        ex_globs,
        visited,
        depth,
        &mut |path, _rel, _meta| out.push(path),
    );
}

pub(crate) fn fnmatch(pat: &str, text: &str) -> bool {
    crate::glob::wildcard_match(pat, text)
}

pub fn rel_of(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().replace('\\', "/"))
        .collect::<Vec<_>>()
        .join("/")
}

fn canonicalize_best_effort(path: &Path) -> Option<PathBuf> {
    if let Ok(real) = path.canonicalize() {
        return Some(real);
    }
    let mut tail = Vec::new();
    let mut cur = path;
    while let Some(parent) = cur.parent() {
        let name = cur.file_name()?;
        tail.push(name.to_os_string());
        if let Ok(real_parent) = parent.canonicalize() {
            let mut out = real_parent;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return Some(out);
        }
        cur = parent;
    }
    None
}

/// A caller's file argument as the map and health key: project-relative and `/`-separated.
/// Accepts `./src/a.rs`, `src\a.rs`, and an absolute path under `root`, so a Windows agent
/// does not get an empty lookup or a second health row for the same file.
pub fn rel_arg(root: &Path, file: &str) -> String {
    let slashed = file.replace('\\', "/");
    let path = Path::new(file);
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let mut r = slashed.as_str();
        while let Some(rest) = r.strip_prefix("./") {
            r = rest;
        }
        root.join(r)
    };
    if let (Some(real_root), Some(real_path)) = (
        canonicalize_best_effort(root),
        canonicalize_best_effort(&candidate),
    ) {
        if let Ok(rel) = real_path.strip_prefix(&real_root) {
            return rel_of(Path::new(""), rel);
        }
    }
    if path.is_absolute() {
        if let Ok(rel) = path.strip_prefix(root) {
            return rel_of(Path::new(""), rel);
        }
    }
    let mut rel = slashed.as_str();
    while let Some(rest) = rel.strip_prefix("./") {
        rel = rest;
    }
    rel.to_string()
}

/// True when `rel` sits under a scope prefix (or the scope is the whole tree). Says nothing
/// about `exclude_patterns.txt`: a file excluded there stays out of the map after a build.
pub fn in_scope(scope: &Scope, rel: &str) -> bool {
    if scope.container || !scope.missing_dirs.is_empty() {
        return false;
    }
    scope.full_tree
        || scope
            .prefixes
            .iter()
            .any(|p| rel == p || rel.starts_with(&format!("{p}/")))
        || scope.tracked_root_files.iter().any(|f| f == rel)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn rel_arg_resolves_deleted_or_new_file_through_symlinked_root() {
        let base =
            std::env::temp_dir().join(format!("wikifier-rel-arg-symlink-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let real_root = base.join("real");
        fs::create_dir_all(real_root.join("src")).unwrap();
        let link_root = base.join("link");
        std::os::unix::fs::symlink(&real_root, &link_root).unwrap();

        let canonical_root = real_root.canonicalize().unwrap();
        let deleted = link_root.join("src/deleted.rs");
        assert_eq!(
            rel_arg(&canonical_root, deleted.to_str().unwrap()),
            "src/deleted.rs"
        );
        let nested_new = link_root.join("src/new_dir/file.rs");
        assert_eq!(
            rel_arg(&canonical_root, nested_new.to_str().unwrap()),
            "src/new_dir/file.rs"
        );
        // On case-insensitive filesystems (e.g. macOS APFS), case-variant lookups resolve to
        // on-disk canonical casing.
        let mixed = real_root.join("src/MyModule.rs");
        fs::write(&mixed, "pub fn x() {}\n").unwrap();
        if real_root.join("src/mymodule.rs").exists() {
            assert_eq!(
                rel_arg(&canonical_root, "src/mymodule.rs"),
                "src/MyModule.rs"
            );
            assert_eq!(
                rel_arg(
                    &real_root,
                    link_root.join("src/mymodule.rs").to_str().unwrap()
                ),
                "src/MyModule.rs"
            );
        }
        let _ = fs::remove_dir_all(&base);
    }
}
