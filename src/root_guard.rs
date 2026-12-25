//! Dynamic git-root resolution and `$HOME` / filesystem-root refusal backed by
//! `crate::velum::root`.
//!
//! Why this exists: multi-workspace hosts (such as AGY) frequently start MCP servers with
//! workspace `[0]` set to `$HOME` (`C:\Users\<user>`, `/Users/<user>`, `/home/<user>`).
//! Indexing `$HOME` or a filesystem root (`/`, `C:\`) crawls unrelated user data and hangs
//! the tool. Every CLI and MCP entry point resolves its target root through this module:
//! - Hard-refuses `$HOME` and filesystem roots unless `allow_home_root == true`.
//! - Rejects empty paths, interior NUL bytes, and Windows NTFS Alternate Data Streams.
//! - Discovers the nearest enclosing git repository root (`.git` directory or linked
//!   worktree `gitdir:` file) when inside a git checkout.
//! - Falls back safely to explicit non-git project directories (preserving temp fixtures
//!   and container detection) as long as they are neither `$HOME` nor a filesystem root.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::jsonutil::Json;
use crate::velum::root::{
    discover_git_root, has_ntfs_ads, is_filesystem_root, is_home_dir, strip_verbatim_prefix,
    validate_root_path, RootError,
};

/// Returns `true` when `path` is a symlink or a Windows NTFS reparse point / junction.
///
/// Checking `FILE_ATTRIBUTE_REPARSE_POINT (0x0400)` on Windows catches NTFS directory
/// junctions (`mklink /J`), which `FileType::is_symlink()` alone does not always flag.
pub fn is_symlink_or_junction(path: &Path, file_type: Option<&fs::FileType>) -> bool {
    if file_type.is_some_and(fs::FileType::is_symlink) {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if let Ok(meta) = fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() || (meta.file_attributes() & 0x0400) != 0 {
                return true;
            }
        }
        false
    }
    #[cfg(not(windows))]
    {
        if file_type.is_some() {
            return false;
        }
        fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    }
}

/// Canonicalizes `path` and strips any Windows verbatim `\\?\` prefix.
pub fn canonical_clean(path: &Path) -> PathBuf {
    fs::canonicalize(path)
        .map(|p| strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| strip_verbatim_prefix(path))
}

fn normalized_slash(path: &Path) -> String {
    let s = strip_verbatim_prefix(path)
        .to_string_lossy()
        .replace('\\', "/");
    if s.len() > 1 {
        s.trim_end_matches('/').to_string()
    } else {
        s
    }
}

/// Returns `true` when `candidate` is equal to or strictly nested under `root`
/// (segment-aware so `C:/repo` never matches `C:/repo2`, case-insensitive on Windows).
pub fn path_is_within(root: &Path, candidate: &Path) -> bool {
    let r = normalized_slash(root);
    let c = normalized_slash(candidate);
    if cfg!(windows) {
        let rl = r.to_ascii_lowercase();
        let cl = c.to_ascii_lowercase();
        if cl == rl {
            return true;
        }
        let prefix = if rl.ends_with('/') {
            rl
        } else {
            format!("{rl}/")
        };
        cl.starts_with(&prefix)
    } else {
        if c == r {
            return true;
        }
        let prefix = if r.ends_with('/') { r } else { format!("{r}/") };
        c.starts_with(&prefix)
    }
}

/// Canonicalizes `candidate` and returns `Some(canonical_clean)` ONLY if it resolves
/// inside `canon_root`. Returns `None` if canonicalization fails or escapes `canon_root`.
pub fn canonical_within_root(canon_root: &Path, candidate: &Path) -> Option<PathBuf> {
    let real = fs::canonicalize(candidate)
        .ok()
        .map(|p| strip_verbatim_prefix(&p))?;
    path_is_within(canon_root, &real).then_some(real)
}

fn is_windows_reserved_device_name(seg: &str) -> bool {
    let no_ads = seg.split(':').next().unwrap_or(seg);
    let trimmed = no_ads.trim_end_matches([' ', '.']);
    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "CLOCK$"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Returns `true` when a path component refers to a forbidden sensitive directory
/// (`.git` or `.sigillum`), normalizing away NTFS Alternate Data Streams and trailing
/// ASCII dots/spaces case-insensitively (blocks `.git`, `.git.`, `.GIT `, `.sigillum.`).
pub fn is_forbidden_repo_segment(seg: &str) -> bool {
    let no_ads = seg.split(':').next().unwrap_or(seg);
    let norm = no_ads.trim_end_matches(['.', ' ']);
    norm.eq_ignore_ascii_case(".git") || norm.eq_ignore_ascii_case(".sigillum")
}

/// Validates that a caller-supplied file argument stays strictly within `root` (both
/// lexically and after resolving symlinks/Windows junctions on disk) and rejects NUL bytes,
/// Windows device namespaces/names, NTFS Alternate Data Streams, and `.git`/`.sigillum`.
///
/// Returns the normalized `/`-separated project-relative path on success.
pub fn validate_repo_file(root: &Path, raw: &str) -> Result<String, String> {
    if raw.contains('\0') {
        return Err("path contains NUL byte".into());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.starts_with(r"\\.\") || trimmed.starts_with("//./") {
        return Err(format!("unsafe Windows device path rejected: {raw}"));
    }
    let looks_windows = cfg!(windows)
        || raw.contains('\\')
        || (trimmed.len() >= 2
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':');
    if looks_windows && has_ntfs_ads(Path::new(trimmed)) {
        return Err(format!("NTFS alternate data stream rejected: {raw}"));
    }

    let canon_root = canonical_clean(root);
    let p = Path::new(trimmed);
    let rel = if p.is_absolute() || trimmed.starts_with('/') || trimmed.starts_with('\\') {
        if let Ok(r) = p.strip_prefix(root) {
            crate::scope::rel_of(Path::new(""), r)
        } else if let Some(real) = canonical_within_root(&canon_root, p) {
            let root_s = normalized_slash(&canon_root);
            let real_s = normalized_slash(&real);
            real_s
                .get(root_s.len()..)
                .map(|s| s.trim_start_matches('/').to_string())
                .unwrap_or_default()
        } else {
            return Err(format!("path escapes project root: {raw}"));
        }
    } else {
        // Reject Windows drive-relative paths like `C:foo`.
        if trimmed.len() >= 2
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
        {
            return Err(format!("path escapes project root: {raw}"));
        }
        let mut parts: Vec<&str> = Vec::new();
        for seg in trimmed.split(['/', '\\']) {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                if parts.pop().is_none() {
                    return Err(format!(
                        "path traversal outside project root is not allowed: {raw}"
                    ));
                }
                continue;
            }
            if is_windows_reserved_device_name(seg) {
                return Err(format!("unsafe device path rejected: {raw}"));
            }
            if is_forbidden_repo_segment(seg) {
                return Err(format!(
                    "access to sensitive directory segment is not allowed: {raw}"
                ));
            }
            parts.push(seg);
        }
        parts.join("/")
    };

    if rel.is_empty() {
        return Ok(rel);
    }
    for seg in rel.split('/') {
        if is_windows_reserved_device_name(seg) {
            return Err(format!("unsafe device path rejected: {raw}"));
        }
        if is_forbidden_repo_segment(seg) {
            return Err(format!(
                "access to sensitive directory segment is not allowed: {raw}"
            ));
        }
    }

    // Verify on-disk containment so symlinks / Windows junctions inside `root` cannot escape,
    // and check canonical components against `.git` / `.sigillum` (catches 8.3 short aliases).
    let joined = root.join(&rel);
    if joined.exists() || is_symlink_or_junction(&joined, None) {
        let Some(real) = canonical_within_root(&canon_root, &joined) else {
            return Err(format!(
                "path escapes project root via symlink or junction: {raw}"
            ));
        };
        if let Ok(canon_rel) = real.strip_prefix(&canon_root) {
            if canon_rel
                .components()
                .any(|c| is_forbidden_repo_segment(&c.as_os_str().to_string_lossy()))
            {
                return Err(format!(
                    "access to sensitive directory segment is not allowed: {raw}"
                ));
            }
        }
    } else {
        // Check nearest existing ancestor (for not-yet-created files or companion wikis).
        let mut anc = joined.parent();
        while let Some(dir) = anc {
            if dir.exists() {
                let Some(real) = canonical_within_root(&canon_root, dir) else {
                    return Err(format!(
                        "path escapes project root via symlink or junction: {raw}"
                    ));
                };
                if let Ok(canon_rel) = real.strip_prefix(&canon_root) {
                    if canon_rel
                        .components()
                        .any(|c| is_forbidden_repo_segment(&c.as_os_str().to_string_lossy()))
                    {
                        return Err(format!(
                            "access to sensitive directory segment is not allowed: {raw}"
                        ));
                    }
                }
                break;
            }
            anc = dir.parent();
        }
    }
    Ok(rel)
}

/// Result of resolving a candidate project root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRoot {
    /// Final validated root (nearest enclosing git root when inside git, else validated dir).
    pub root: PathBuf,
    /// Canonicalized/sanitized form of the original candidate before any git-root ascent.
    pub original: PathBuf,
    /// `true` when git discovery ascended from a subdirectory to its enclosing git root.
    pub ascended_to_git_root: bool,
}

fn is_any_os_absolute(path: &Path) -> bool {
    if path.is_absolute() {
        return true;
    }
    let raw = path.to_string_lossy();
    let b = raw.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
        || raw.starts_with(r"\\")
        || raw.starts_with("//")
}

/// Validates `candidate` and resolves the nearest enclosing git repository root when one
/// exists, while hard-refusing `$HOME` and filesystem roots unless `allow_home_root == true`.
pub fn resolve_project_root(
    candidate: &Path,
    allow_home_root: bool,
) -> Result<ResolvedRoot, RootError> {
    // Validate lexically first so cross-OS synthetic paths like `/home/alice` or `C:\`
    // are refused even when they do not exist on the host OS.
    let sanitized = validate_root_path(candidate, allow_home_root)?;
    let resolved = match fs::canonicalize(&sanitized) {
        Ok(canon) => strip_verbatim_prefix(&canon),
        Err(_) if is_any_os_absolute(&sanitized) => sanitized.clone(),
        Err(_) => env::current_dir()
            .map(|cwd| strip_verbatim_prefix(&cwd.join(&sanitized)))
            .unwrap_or_else(|_| sanitized.clone()),
    };
    // Re-validate after canonicalization/CWD join so relative `.` or symlinks pointing at
    // `$HOME` or a filesystem root cannot bypass the guard.
    let validated = validate_root_path(&resolved, allow_home_root)?;

    if !validated.exists() {
        return Ok(ResolvedRoot {
            root: validated.clone(),
            original: validated,
            ascended_to_git_root: false,
        });
    }

    match discover_git_root(&validated, allow_home_root) {
        Ok(git_root) => {
            let ascended = git_root != validated;
            Ok(ResolvedRoot {
                root: git_root,
                original: validated,
                ascended_to_git_root: ascended,
            })
        }
        // Non-git project directory (e.g. temp fixture or container folder): safe because
        // `validated` itself already passed `$HOME` and filesystem-root checks above.
        Err(RootError::NotGitRepo(_)) => Ok(ResolvedRoot {
            root: validated.clone(),
            original: validated,
            ascended_to_git_root: false,
        }),
        // If an ancestor `.git` sits directly in `$HOME` or `/` (e.g. a dotfiles repo at
        // `~/.git`), never anchor to `$HOME`; stay inside the already-validated subdir.
        Err(RootError::HomeDirRefused(_)) | Err(RootError::FilesystemRootRefused(_))
            if !is_home_dir(&validated) && !is_filesystem_root(&validated) =>
        {
            Ok(ResolvedRoot {
                root: validated.clone(),
                original: validated,
                ascended_to_git_root: false,
            })
        }
        Err(err) => Err(err),
    }
}

/// Returns `true` when `path` is `$HOME` or a filesystem root and must not be scanned
/// implicitly (e.g. during MCP startup config discovery).
pub fn is_unsafe_implicit_root(path: &Path) -> bool {
    is_home_dir(path) || is_filesystem_root(path)
}

/// If git-root discovery ascended from `original` to `resolved` and `file` is relative to
/// `original` (not already relative to `resolved`), rebases `file` to be relative to
/// `resolved` so calls from subdirectories continue to hit the intended file.
pub fn rebase_file_for_root(original: &Path, resolved: &Path, file: &str) -> String {
    if file.is_empty() || original == resolved || Path::new(file).is_absolute() {
        return file.to_string();
    }
    if resolved.join(file).exists() {
        return file.to_string();
    }
    let candidate = original.join(file);
    if candidate.exists() {
        let rel = crate::scope::rel_of(resolved, &candidate);
        if !rel.is_empty() && !Path::new(&rel).is_absolute() {
            return rel;
        }
    }
    file.to_string()
}

/// Stable `error_type` string for a `RootError`.
pub fn root_error_type(err: &RootError) -> &'static str {
    match err {
        RootError::HomeDirRefused(_) => "HomeDirRefused",
        RootError::FilesystemRootRefused(_) => "FilesystemRootRefused",
        RootError::UnsafePath(_) => "UnsafePathError",
        RootError::InvalidPath(_)
        | RootError::NotGitRepo(_)
        | RootError::NoValidWorkspace { .. } => "ProjectRootError",
    }
}

/// Formats a `RootError` as a standard Wikifier JSON error envelope.
pub fn root_error_json(err: &RootError) -> Json {
    Json::obj(vec![
        ("success", Json::Bool(false)),
        ("error", Json::String(err.to_string())),
        ("error_type", Json::String(root_error_type(err).into())),
        (
            "refused",
            Json::Bool(matches!(
                err,
                RootError::HomeDirRefused(_) | RootError::FilesystemRootRefused(_)
            )),
        ),
    ])
}

/// Formats a `RootError` with the raw candidate path and its source (e.g. `the project_root
/// argument` or `the server's working directory`) so MCP callers see which input was rejected.
pub fn root_error_json_with_source(candidate: &Path, source: &str, err: &RootError) -> Json {
    let message = match err {
        RootError::InvalidPath(reason) => format!(
            "project root {:?} ({source}) is invalid ({reason}). Omit project_root to use the server's working directory, or pass an absolute path.",
            candidate.display().to_string()
        ),
        _ => format!("{err} (from {source})"),
    };
    Json::obj(vec![
        ("success", Json::Bool(false)),
        ("error", Json::String(message)),
        ("error_type", Json::String(root_error_type(err).into())),
        (
            "refused",
            Json::Bool(matches!(
                err,
                RootError::HomeDirRefused(_) | RootError::FilesystemRootRefused(_)
            )),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch(name: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("wk-rootguard-{name}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn refuses_home_and_filesystem_roots_unless_overridden() {
        for home in [r"C:\Users\alice", "/Users/bob", "/home/carol", "/root"] {
            let err = resolve_project_root(Path::new(home), false).unwrap_err();
            assert!(matches!(err, RootError::HomeDirRefused(_)), "{home}: {err}");
            assert!(
                resolve_project_root(Path::new(home), true).is_ok(),
                "{home}"
            );
        }
        for root in ["/", r"C:\"] {
            let err = resolve_project_root(Path::new(root), false).unwrap_err();
            assert!(
                matches!(err, RootError::FilesystemRootRefused(_)),
                "{root}: {err}"
            );
            assert!(
                resolve_project_root(Path::new(root), true).is_ok(),
                "{root}"
            );
        }
    }

    #[test]
    fn discovers_enclosing_git_root_and_rebases_relative_files() {
        let repo = scratch("git-sub");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let sub = repo.join("crates/core/src");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("lib.rs"), "pub fn ok() {}\n").unwrap();

        let resolved = resolve_project_root(&sub, false).unwrap();
        let expected = strip_verbatim_prefix(&fs::canonicalize(&repo).unwrap());
        assert_eq!(resolved.root, expected);
        assert!(resolved.ascended_to_git_root);

        assert_eq!(
            rebase_file_for_root(&resolved.original, &resolved.root, "lib.rs"),
            "crates/core/src/lib.rs"
        );
        assert_eq!(
            rebase_file_for_root(&resolved.original, &resolved.root, "crates/core/src/lib.rs"),
            "crates/core/src/lib.rs"
        );
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn allows_non_git_temp_project_dirs() {
        let dir = scratch("non-git");
        let resolved = resolve_project_root(&dir, false).unwrap();
        let expected = strip_verbatim_prefix(&fs::canonicalize(&dir).unwrap());
        assert_eq!(resolved.root, expected);
        assert!(!resolved.ascended_to_git_root);
        let _ = fs::remove_dir_all(&dir);
    }
}
