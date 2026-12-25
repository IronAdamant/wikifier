//! Pure-Rust Windows `core.autocrlf` lookup for hardened read-only git (`C2-E2E-1`).
//!
//! When `GIT_CONFIG_NOSYSTEM=1` disables system gitconfig (`C1-RT-4`), standard
//! Git for Windows CRLF checkouts lose `core.autocrlf=true` unless restored safely.
//! Checks local `.git/config` (resolving linked worktrees via `.git` `gitdir:` +
//! `commondir` and optional `config.worktree`) first; only when unset locally does
//! it read the allowlisted value (`"true"` | `"false"` | `"input"`) from trusted
//! `<GitInstallDir>/etc/gitconfig`, refusing symlinks/reparse points and capping reads.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_GITCONFIG_BYTES: u64 = 256 * 1024;
const MAX_GITDIR_POINTER_BYTES: u64 = 8 * 1024;

/// Appends `-c core.autocrlf=<val>` on Windows when local `.git/config` does not
/// set `core.autocrlf` and trusted `<GitInstallDir>/etc/gitconfig` sets a safe value.
pub(crate) fn apply_windows_autocrlf(cmd: &mut Command, git_bin: &Path, root: &Path) {
    #[cfg(windows)]
    if let Some(val) = system_gitconfig_autocrlf(git_bin, root) {
        cmd.args(["-c", &format!("core.autocrlf={val}")]);
    }
    #[cfg(not(windows))]
    let _ = (
        cmd,
        git_bin,
        root,
        system_gitconfig_autocrlf as fn(&Path, &Path) -> Option<&'static str>,
    );
}

fn is_reparse_or_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn read_regular_lossy_capped(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if is_reparse_or_link(&meta) || !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    fs::read(path)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

fn is_regular_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| !is_reparse_or_link(&m) && m.is_dir())
        .unwrap_or(false)
}

fn parse_kv_for_key(line: &str, target_key: &str) -> Option<String> {
    let mut cleaned = String::with_capacity(line.len());
    let mut in_quotes = false;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        if !in_quotes && matches!(ch, '#' | ';') {
            break;
        }
        if in_quotes && ch == '\\' {
            if let Some(next) = chars.next() {
                cleaned.push(next);
            }
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        cleaned.push(ch);
    }
    let trimmed = cleaned.trim();
    if let Some((k, v)) = trimmed.split_once('=') {
        return k
            .trim()
            .eq_ignore_ascii_case(target_key)
            .then(|| v.trim().to_ascii_lowercase());
    }
    // Git config treats a bare key with no `=` as boolean `true`.
    trimmed
        .eq_ignore_ascii_case(target_key)
        .then(|| "true".to_string())
}

fn parse_gitconfig_key(text: &str, section: &str, target_key: &str) -> Option<String> {
    let body = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut in_section = false;
    let mut last_val: Option<String> = None;
    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(after) = line.strip_prefix('[') {
            if let Some(end) = after.find(']') {
                in_section = after[..end].trim().eq_ignore_ascii_case(section);
                let tail = after[end + 1..].trim();
                if in_section
                    && !tail.is_empty()
                    && !tail.starts_with('#')
                    && !tail.starts_with(';')
                {
                    if let Some(v) = parse_kv_for_key(tail, target_key) {
                        last_val = Some(v);
                    }
                }
            } else {
                in_section = false;
            }
            continue;
        }
        if in_section {
            if let Some(v) = parse_kv_for_key(line, target_key) {
                last_val = Some(v);
            }
        }
    }
    last_val
}

fn parse_gitconfig_core_autocrlf(text: &str) -> Option<String> {
    parse_gitconfig_key(text, "core", "autocrlf")
}

fn parse_gitconfig_worktree_config_enabled(text: &str) -> bool {
    let Some(val) = parse_gitconfig_key(text, "extensions", "worktreeconfig") else {
        return false;
    };
    matches!(val.as_str(), "true" | "yes" | "on") || val.parse::<i64>().is_ok_and(|n| n != 0)
}

fn local_gitconfig_sets_autocrlf(root: &Path) -> bool {
    for dir in root.ancestors() {
        let dot_git = dir.join(".git");
        let Ok(meta) = fs::symlink_metadata(&dot_git) else {
            continue;
        };
        if is_reparse_or_link(&meta) {
            return false;
        }
        let (git_dir, common_dir) = if meta.is_dir() {
            (dot_git.clone(), dot_git)
        } else if meta.is_file() {
            let Some(text) = read_regular_lossy_capped(&dot_git, MAX_GITDIR_POINTER_BYTES) else {
                return false;
            };
            let trimmed = text.strip_prefix('\u{FEFF}').unwrap_or(&text).trim();
            let Some(rest) = trimmed.strip_prefix("gitdir:") else {
                return false;
            };
            let raw = PathBuf::from(rest.trim());
            let gd = if raw.is_absolute() {
                raw
            } else {
                dir.join(raw)
            };
            if !is_regular_dir(&gd) {
                return false;
            }
            let cd =
                match read_regular_lossy_capped(&gd.join("commondir"), MAX_GITDIR_POINTER_BYTES) {
                    Some(rel) => {
                        let clean = rel.strip_prefix('\u{FEFF}').unwrap_or(&rel).trim();
                        let p = PathBuf::from(clean);
                        let joined = if p.is_absolute() { p } else { gd.join(p) };
                        if is_regular_dir(&joined) {
                            joined
                        } else {
                            gd.clone()
                        }
                    }
                    None => gd.clone(),
                };
            (gd, cd)
        } else {
            return false;
        };
        let common_cfg = read_regular_lossy_capped(&common_dir.join("config"), MAX_GITCONFIG_BYTES);
        if common_cfg
            .as_deref()
            .and_then(parse_gitconfig_core_autocrlf)
            .is_some()
        {
            return true;
        }
        let worktree_cfg_enabled = common_cfg
            .as_deref()
            .is_some_and(parse_gitconfig_worktree_config_enabled);
        if (git_dir != common_dir || worktree_cfg_enabled)
            && read_regular_lossy_capped(&git_dir.join("config.worktree"), MAX_GITCONFIG_BYTES)
                .as_deref()
                .and_then(parse_gitconfig_core_autocrlf)
                .is_some()
        {
            return true;
        }
        return false;
    }
    false
}

fn system_gitconfig_autocrlf(git_bin: &Path, root: &Path) -> Option<&'static str> {
    if local_gitconfig_sets_autocrlf(root) {
        return None;
    }
    let bin_dir = git_bin.parent()?;
    for base in [bin_dir.parent(), bin_dir.parent().and_then(Path::parent)]
        .into_iter()
        .flatten()
    {
        let etc_dir = base.join("etc");
        if !is_regular_dir(&etc_dir) {
            continue;
        }
        let Some(text) = read_regular_lossy_capped(&etc_dir.join("gitconfig"), MAX_GITCONFIG_BYTES)
        else {
            continue;
        };
        match parse_gitconfig_core_autocrlf(&text).as_deref() {
            Some("true") => return Some("true"),
            Some("false") => return Some("false"),
            Some("input") => return Some("input"),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bom_bare_boolean_and_main_worktree_config() {
        assert_eq!(
            parse_gitconfig_core_autocrlf("\u{FEFF}[core]\n\tautocrlf = false\n").as_deref(),
            Some("false")
        );
        assert_eq!(
            parse_gitconfig_core_autocrlf("\u{FEFF}[core]\n\tautocrlf\n").as_deref(),
            Some("true")
        );
        assert_eq!(
            parse_gitconfig_core_autocrlf("[core] autocrlf ; inline\n").as_deref(),
            Some("true")
        );
        assert!(parse_gitconfig_worktree_config_enabled(
            "\u{FEFF}[extensions]\n\tworktreeConfig = true\n"
        ));
        assert!(parse_gitconfig_worktree_config_enabled(
            "[extensions]\n\tworktreeConfig\n"
        ));
        assert!(!parse_gitconfig_worktree_config_enabled(
            "[extensions]\n\tworktreeConfig = false\n"
        ));

        let dir = std::env::temp_dir().join(format!("wk-mr2-s15-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let git_dir = dir.join(".git");
        fs::create_dir_all(&git_dir).unwrap();
        fs::write(
            git_dir.join("config"),
            "[core]\n\trepositoryformatversion = 1\n",
        )
        .unwrap();
        fs::write(
            git_dir.join("config.worktree"),
            "\u{FEFF}[core]\n\tautocrlf = false\n",
        )
        .unwrap();
        assert!(!local_gitconfig_sets_autocrlf(&dir));

        fs::write(
            git_dir.join("config"),
            "\u{FEFF}[core]\n\trepositoryformatversion = 1\n[extensions]\n\tworktreeConfig = true\n",
        )
        .unwrap();
        assert!(local_gitconfig_sets_autocrlf(&dir));
        let _ = fs::remove_dir_all(&dir);
    }
}
