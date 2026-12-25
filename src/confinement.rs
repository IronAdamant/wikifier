//! Write-confinement and git-ref argument validation helpers.
//!
//! Enforces two P0 security invariants:
//! 1. State/cache/init writes never traverse a symlink, Windows NTFS junction, or reparse
//!    point anywhere between the project root (or active overlay dir) and the target path,
//!    and never escape the canonical project root (`WK-P2-2`).
//! 2. Caller-supplied git `--since` / `--base` refs cannot inject git CLI options such as
//!    `--output=...` (`WK-P2-1`).

use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Component, Path};

use crate::root_guard::{canonical_clean, canonical_within_root, is_symlink_or_junction};
use crate::velum::root::strip_verbatim_prefix;

fn meta_is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        (meta.file_attributes() & 0x0400) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Checks every component from `base` down to `target` without crossing any symlink or
/// NTFS junction/reparse point, and confirms every existing component canonicalizes
/// strictly within `canon_base`.
fn check_under_base(base: &Path, canon_base: &Path, target: &Path) -> Result<bool, String> {
    let stripped_target = strip_verbatim_prefix(target);
    let stripped_base = strip_verbatim_prefix(base);
    let rel = if let Ok(r) = target.strip_prefix(base) {
        r.to_path_buf()
    } else if let Ok(r) = stripped_target.strip_prefix(&stripped_base) {
        r.to_path_buf()
    } else if let Ok(r) = stripped_target.strip_prefix(canon_base) {
        r.to_path_buf()
    } else {
        return Ok(false);
    };

    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::CurDir => continue,
            Component::Normal(part) => cur.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "refusing non-normalized path outside project root: {}",
                    target.display()
                ));
            }
        }
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta_is_symlink_or_reparse(&meta) {
                    return Err(format!(
                        "refusing write through symlink or junction: {}",
                        cur.display()
                    ));
                }
                if canonical_within_root(canon_base, &cur).is_none() {
                    return Err(format!(
                        "refusing write escaping project root: {}",
                        cur.display()
                    ));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => break,
            Err(err) => {
                return Err(format!(
                    "cannot verify confinement of {}: {err}",
                    cur.display()
                ));
            }
        }
    }
    Ok(true)
}

/// Ensures `target` lies strictly inside `root` (or the active worktree overlay's staging
/// directory inside main) with NO symlink, NTFS junction, or reparse point along any
/// component below the base root.
pub(crate) fn ensure_confined_path(root: &Path, target: &Path) -> Result<(), String> {
    let canon_root = canonical_clean(root);
    if check_under_base(root, &canon_root, target)? {
        return Ok(());
    }
    if let Some((main, overlay_dir)) = crate::worktree::active_overlay_roots(root) {
        let canon_main = canonical_clean(&main);
        // Verify the overlay directory itself is confined inside main before checking target.
        if check_under_base(&main, &canon_main, &overlay_dir)?
            && check_under_base(&main, &canon_main, target)?
        {
            return Ok(());
        }
    }
    Err(format!(
        "refusing write outside project root {}: {}",
        root.display(),
        target.display()
    ))
}

/// Creates `dir` and all missing ancestors only after proving every existing component
/// below `root` is confined and free of symlinks/junctions.
pub(crate) fn confined_create_dir_all(root: &Path, dir: &Path) -> Result<(), String> {
    ensure_confined_path(root, dir)?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    ensure_confined_path(root, dir)
}

/// Writes `bytes` to `path` after verifying confinement of `path` and creating its parent
/// directory safely.
pub(crate) fn confined_write(root: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    ensure_confined_path(root, path)?;
    if let Some(parent) = path.parent() {
        confined_create_dir_all(root, parent)?;
    }
    ensure_confined_path(root, path)?;
    fs::write(path, bytes).map_err(|e| e.to_string())
}

/// Atomically replaces `path` after verifying full confinement inside `root`.
pub(crate) fn confined_atomic_write(root: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    ensure_confined_path(root, path)?;
    if let Some(parent) = path.parent() {
        confined_create_dir_all(root, parent)?;
    }
    crate::cache::atomic_write(path, bytes)
}

/// Opens `path` with `create_new(true)` only after confirming full confinement inside `root`.
pub(crate) fn confined_create_new(root: &Path, path: &Path) -> Result<File, std::io::Error> {
    ensure_confined_path(root, path).map_err(std::io::Error::other)?;
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// Removes `dir` recursively only when `dir` and all existing descendants are strictly
/// confined under `root` and contain no symlinks/junctions. Never removes `root` itself.
pub(crate) fn confined_remove_dir_all(root: &Path, dir: &Path) -> Result<(), String> {
    ensure_confined_path(root, dir)?;
    if canonical_clean(dir) == canonical_clean(root) {
        return Err("refusing to remove project root".into());
    }
    if !dir.exists() {
        return Ok(());
    }
    verify_no_descendant_links(dir, 0)?;
    fs::remove_dir_all(dir).map_err(|e| e.to_string())
}

fn verify_no_descendant_links(dir: &Path, depth: usize) -> Result<(), String> {
    if depth > 64 {
        return Err(format!(
            "refusing recursive delete past depth limit: {}",
            dir.display()
        ));
    }
    let entries = fs::read_dir(dir).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        let path = entry.path();
        if is_symlink_or_junction(&path, entry.file_type().ok().as_ref()) {
            return Err(format!(
                "refusing recursive delete containing symlink or junction: {}",
                path.display()
            ));
        }
        if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            verify_no_descendant_links(&path, depth + 1)?;
        }
    }
    Ok(())
}

/// Rejects git ref / range arguments that could inject options (e.g. `--output=...`,
/// `-p`, `HEAD..--output=...`) or control characters into `git diff` / `git log`.
pub(crate) fn validate_git_ref_or_range(raw: &str, flag_name: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!(
            "invalid {flag_name} value: ref cannot be empty or whitespace"
        ));
    }
    if raw.chars().any(char::is_control) {
        return Err(format!(
            "invalid {flag_name} value '{trimmed}': control characters are not allowed"
        ));
    }
    if trimmed.starts_with('-') {
        return Err(format!(
            "invalid {flag_name} ref '{trimmed}': ref cannot start with '-'"
        ));
    }
    if let Some((left, right)) = split_git_range(trimmed) {
        if left.trim_start().starts_with('-') || right.trim_start().starts_with('-') {
            return Err(format!(
                "invalid {flag_name} range '{trimmed}': range endpoints cannot start with '-'"
            ));
        }
        if right.contains("..") {
            return Err(format!(
                "invalid {flag_name} range '{trimmed}': multiple '..' operators are not allowed"
            ));
        }
    }
    Ok(())
}

fn split_git_range(s: &str) -> Option<(&str, &str)> {
    if let Some(pair) = s.split_once("...") {
        Some(pair)
    } else {
        s.split_once("..")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_safe_git_refs_and_rejects_option_injection() {
        for ok in [
            "HEAD",
            "HEAD~1",
            "HEAD~3..HEAD",
            "main...feature/foo",
            "v1.2.3",
            "origin/main..HEAD",
            "abc1234",
        ] {
            assert!(validate_git_ref_or_range(ok, "since").is_ok(), "{ok}");
        }
        for bad in [
            "",
            "   ",
            "--output=/tmp/pwned.txt",
            "-p",
            " --output=x",
            "HEAD..--output=x",
            "--output=x..HEAD",
            "HEAD...--exec=evil",
            "HEAD\0foo",
            "HEAD\n--output=x",
            "a..b..c",
        ] {
            assert!(
                validate_git_ref_or_range(bad, "since").is_err(),
                "must reject {bad:?}"
            );
        }
    }
}
