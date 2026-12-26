//! Dynamic git repository root discovery, Windows path sanitisation, and
//! hard-refusal guards against `$HOME`, filesystem roots, drive-relative paths,
//! and OS system directories. Pure `std`, zero sibling dependencies.

use std::env;
use std::error::Error;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_GITFILE_BYTES: u64 = 4096;

/// Failure returned when discovering, validating, or selecting a project root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootError {
    InvalidPath(String),
    UnsafePath(String),
    HomeDirRefused(PathBuf),
    FilesystemRootRefused(PathBuf),
    NotGitRepo(PathBuf),
    NoValidWorkspace { rejected: Vec<String> },
}

impl fmt::Display for RootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RootError::InvalidPath(m) => write!(f, "invalid path: {m}"),
            RootError::UnsafePath(m) => write!(f, "unsafe path rejected: {m}"),
            RootError::HomeDirRefused(p) => write!(f, "refusing home directory '{}' as project root (pass allow_home_root: true to override)", p.display()),
            RootError::FilesystemRootRefused(p) => write!(f, "refusing filesystem root '{}' as project root (pass allow_home_root: true to override)", p.display()),
            RootError::NotGitRepo(p) => write!(f, "no .git directory or worktree file found at or above '{}'", p.display()),
            RootError::NoValidWorkspace { rejected } => write!(f, "no valid git workspace root found ({})", rejected.join("; ")),
        }
    }
}

impl Error for RootError {}

/// Safely strips Windows verbatim prefixes (`\\?\C:\...` -> `C:\...`,
/// `\\?\UNC\server\share\...` -> `\\server\share\...`).
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    PathBuf::from(strip_verbatim_prefix_str(&path.to_string_lossy()))
}

fn strip_verbatim_prefix_str(raw: &str) -> String {
    let b = raw.as_bytes();
    if b.len() < 4 || (&b[..4] != br"\\?\" && &b[..4] != b"//?/") {
        return raw.to_string();
    }
    if b.len() >= 8 && b[4..7].eq_ignore_ascii_case(b"UNC") && matches!(b[7], b'\\' | b'/') {
        format!(r"\\{}", &raw[8..])
    } else if is_drive_prefix(&b[4..]) && b.len() == 6 {
        format!("{}\\", &raw[4..6])
    } else if is_drive_prefix(&b[4..]) && b.len() > 6 && matches!(b[6], b'\\' | b'/') {
        raw[4..].to_string()
    } else {
        raw.to_string()
    }
}

fn is_drive_prefix(b: &[u8]) -> bool {
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// Returns `true` if `raw` is a Windows drive-relative path (`C:foo` or bare `C:`).
pub fn is_windows_drive_relative(raw: &str) -> bool {
    let s = strip_verbatim_prefix_str(raw);
    let b = s.as_bytes();
    is_drive_prefix(b) && (b.len() == 2 || !matches!(b[2], b'\\' | b'/'))
}

fn is_windows_style_str(raw: &str) -> bool {
    raw.contains('\\') || is_drive_prefix(raw.as_bytes()) || raw.starts_with("//?/")
}

/// Returns `true` if any component after an optional drive prefix contains `:`.
pub fn has_ntfs_ads(path: &Path) -> bool {
    let s = strip_verbatim_prefix_str(&path.to_string_lossy());
    s[usize::from(is_drive_prefix(s.as_bytes())) * 2..].contains(':')
}

fn split_path_prefix(raw: &str) -> (&str, bool, &str, char) {
    if let Some(after) = raw.strip_prefix(r"\\") {
        let mut p = after.split(['\\', '/']).filter(|s| !s.is_empty());
        if let (Some(srv), Some(sh)) = (p.next(), p.next()) {
            let ss = raw.find(srv).unwrap_or(2);
            let end = ss + srv.len() + raw[ss + srv.len()..].find(sh).unwrap_or(0) + sh.len();
            return (&raw[..end], true, &raw[end..], '\\');
        }
        return (raw, true, "", '\\');
    }
    if is_drive_prefix(raw.as_bytes()) {
        let rest = &raw[2..];
        let sep = ['\\', '/'][usize::from(rest.starts_with('/') && !rest.contains('\\'))];
        return (&raw[..2], rest.starts_with(['\\', '/']), rest, sep);
    }
    let sep = if raw.contains('\\') { '\\' } else { '/' };
    ("", raw.starts_with(['/', '\\']), raw, sep)
}

/// Strips Windows `\\?\` verbatim prefixes, NTFS `:stream` suffixes, and trailing dots/spaces.
pub fn sanitize_ntfs_path(path: &Path) -> PathBuf {
    PathBuf::from(sanitize_ntfs_str(&path.to_string_lossy()))
}

fn join_prefixed(prefix: &str, is_abs: bool, segs: &[&str], sep: char) -> String {
    let mut out = String::from(prefix);
    if is_abs && (!(prefix.starts_with(r"\\") || prefix.starts_with("//")) || !segs.is_empty()) {
        out.push(sep);
    }
    out.push_str(&segs.join(&sep.to_string()));
    out
}

fn sanitize_ntfs_str(raw: &str) -> String {
    let stripped = strip_verbatim_prefix_str(raw);
    let (prefix, is_abs, rest, sep) = split_path_prefix(&stripped);
    let segs: Vec<&str> = rest
        .split(['\\', '/'])
        .filter_map(|seg| match seg {
            "" => None,
            "." | ".." => Some(seg),
            _ => {
                let t = seg
                    .split(':')
                    .next()
                    .unwrap_or(seg)
                    .trim_end_matches([' ', '.']);
                (!t.is_empty()).then_some(t)
            }
        })
        .collect();
    join_prefixed(prefix, is_abs, &segs, sep)
}

/// Normalises any path to `/` after stripping Windows verbatim prefixes.
pub fn normalize_separators(path: &Path) -> String {
    strip_verbatim_prefix_str(&path.to_string_lossy()).replace('\\', "/")
}

fn normalize_lexical(raw: &str) -> (bool, String) {
    let sanitized = sanitize_ntfs_str(raw);
    let (prefix, is_abs, rest, _) = split_path_prefix(&sanitized);
    let mut stack = Vec::new();
    for seg in rest
        .split(['\\', '/'])
        .filter(|s| !s.is_empty() && *s != ".")
    {
        if seg == ".." {
            if stack.last().is_some_and(|last| *last != "..") {
                stack.pop();
            } else if !is_abs {
                stack.push("..");
            }
        } else {
            stack.push(seg);
        }
    }
    (
        is_windows_style_str(&sanitized),
        join_prefixed(&prefix.replace('\\', "/"), is_abs, &stack, '/'),
    )
}

/// Returns `true` if `raw` targets a Windows device namespace or reserved DOS device name.
pub fn is_windows_device_path(raw: &str) -> bool {
    let b = raw.as_bytes();
    let ns = |x: &[u8; 3], y: &[u8; 3]| {
        b.len() >= 3
            && (&b[..3] == x || &b[..3] == y)
            && (b.len() == 3 || matches!(b[3], b'\\' | b'/'))
    };
    if ns(br"\\.", b"//.") {
        return true;
    }
    if ns(br"\\?", b"//?") {
        let unc =
            b.len() >= 8 && b[4..7].eq_ignore_ascii_case(b"UNC") && matches!(b[7], b'\\' | b'/');
        let drv = b.len() >= 6
            && is_drive_prefix(&b[4..])
            && (b.len() == 6 || matches!(b[6], b'\\' | b'/'));
        if !unc && !drv {
            return true;
        }
    }
    let stripped = strip_verbatim_prefix_str(raw);
    split_path_prefix(&stripped)
        .2
        .split(['\\', '/'])
        .any(|seg| {
            let base = seg
                .split(':')
                .next()
                .unwrap_or("")
                .trim_end_matches([' ', '.']);
            is_reserved_dos_device(base.split('.').next().unwrap_or("").trim_end_matches(' '))
        })
}

fn is_reserved_dos_device(stem: &str) -> bool {
    let b = stem.as_bytes();
    const NAMES: &[&str] = &["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$"];
    (matches!(b.len(), 3 | 6 | 7) && NAMES.iter().any(|d| stem.eq_ignore_ascii_case(d)))
        || (b.len() == 4
            && (b[..3].eq_ignore_ascii_case(b"COM") || b[..3].eq_ignore_ascii_case(b"LPT"))
            && matches!(b[3], b'1'..=b'9'))
}

fn push_unique(out: &mut Vec<(bool, String)>, cand: (bool, String)) {
    if !out.contains(&cand) {
        out.push(cand);
    }
}

fn canonicalize_deepest(path: &Path) -> Option<PathBuf> {
    if let Ok(c) = fs::canonicalize(path) {
        return Some(c);
    }
    let (mut cur, mut tail) = (path, Vec::new());
    while let Some(name) = cur.file_name() {
        tail.push(name);
        let parent = cur.parent().filter(|p| !p.as_os_str().is_empty())?;
        if let Ok(mut c) = fs::canonicalize(parent) {
            tail.into_iter().rev().for_each(|seg| c.push(seg));
            return Some(c);
        }
        cur = parent;
    }
    None
}

fn candidates_for(path: &Path, cwd: Option<&Path>) -> Option<Vec<(bool, String)>> {
    let raw = path.to_string_lossy();
    if raw.is_empty() || is_windows_device_path(&raw) {
        return None;
    }
    let san = sanitize_ntfs_str(&raw);
    let mut out = vec![normalize_lexical(&san)];
    let (prefix, is_abs, _, _) = split_path_prefix(&san);
    if !is_abs && prefix.is_empty() {
        if let Some(base) = cwd {
            push_unique(
                &mut out,
                normalize_lexical(&base.join(&san).to_string_lossy()),
            );
        }
    }
    if let Some(c) = canonicalize_deepest(Path::new(&san)).or_else(|| {
        out.last()
            .filter(|(_, s)| !s.is_empty())
            .and_then(|(_, s)| canonicalize_deepest(Path::new(s)))
    }) {
        push_unique(&mut out, normalize_lexical(&c.to_string_lossy()));
    }
    Some(out)
}

fn norm_with_canon(raw: &str) -> Vec<(bool, String)> {
    let mut forms = vec![normalize_lexical(raw)];
    if let Ok(c) = fs::canonicalize(Path::new(raw)) {
        push_unique(&mut forms, normalize_lexical(&c.to_string_lossy()));
    }
    forms
}

fn is_filesystem_root_with_cwd(path: &Path, cwd: Option<&Path>) -> bool {
    candidates_for(path, cwd).is_some_and(|c| c.iter().any(|(_, n)| is_filesystem_root_norm(n)))
}

/// Returns `true` if `path` refers to a filesystem or UNC share root.
pub fn is_filesystem_root(path: &Path) -> bool {
    is_filesystem_root_with_cwd(path, env::current_dir().ok().as_deref())
}

fn is_filesystem_root_norm(norm: &str) -> bool {
    let b = norm.as_bytes();
    norm == "/"
        || (is_drive_prefix(b) && (norm.len() == 2 || (norm.len() == 3 && b[2] == b'/')))
        || norm
            .strip_prefix("//")
            .is_some_and(|a| a.split('/').filter(|s| !s.is_empty()).count() <= 2)
}

fn strip_macos_data_volume(norm: &str) -> &str {
    const PFX: &str = "/system/volumes/data";
    if norm.len() > PFX.len()
        && norm.is_char_boundary(PFX.len())
        && norm[..PFX.len()].eq_ignore_ascii_case(PFX)
        && norm.as_bytes()[PFX.len()] == b'/'
    {
        &norm[PFX.len()..]
    } else {
        norm
    }
}

fn matches_structural_home(norm: &str) -> bool {
    let norm = strip_macos_data_volume(norm);
    let lo = norm.to_ascii_lowercase();
    if lo == "/root" || lo == "/var/root" || lo == "/private/var/root" {
        return true;
    }
    let b = norm.as_bytes();
    let (rest, allow_home) = if b.len() > 3 && is_drive_prefix(b) && b[2] == b'/' {
        (&norm[3..], false)
    } else if let Some(r) = norm.strip_prefix('/') {
        (r, true)
    } else {
        return false;
    };
    let mut segs = rest.split('/').filter(|s| !s.is_empty());
    let Some(first) = segs.next() else {
        return false;
    };
    segs.next().is_some()
        && segs.next().is_none()
        && (first.eq_ignore_ascii_case("users") || (allow_home && first == "home"))
}

/// Deterministic `$HOME` detector comparing `path` against structural home patterns
/// and explicit `env_homes`, resolving relative paths, symlinks, and junctions.
pub fn is_home_dir_with_env(path: &Path, env_homes: &[&str]) -> bool {
    let Some(cands) = candidates_for(path, env::current_dir().ok().as_deref()) else {
        return false;
    };
    if cands.iter().any(|(_, n)| matches_structural_home(n)) {
        return true;
    }
    env_homes
        .iter()
        .filter(|h| !h.trim().is_empty())
        .any(|home| {
            let forms = norm_with_canon(home);
            cands.iter().any(|(cw, cn)| {
                forms.iter().any(|(hw, hn)| {
                    if cfg!(windows) || *cw || *hw {
                        cn.eq_ignore_ascii_case(hn)
                    } else {
                        cn == hn
                    }
                })
            })
        })
}

/// Returns `true` if `path` matches `$HOME`, `USERPROFILE`, or structural user home roots.
pub fn is_home_dir(path: &Path) -> bool {
    let mut owned: Vec<String> = ["USERPROFILE", "HOME"]
        .into_iter()
        .filter_map(|k| env::var_os(k).map(|v| v.to_string_lossy().into_owned()))
        .filter(|s| !s.trim().is_empty())
        .collect();
    if let (Some(d), Some(p)) = (env::var_os("HOMEDRIVE"), env::var_os("HOMEPATH")) {
        let c = format!("{}{}", d.to_string_lossy(), p.to_string_lossy());
        if !c.trim().is_empty() {
            owned.push(c);
        }
    }
    let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
    is_home_dir_with_env(path, &refs)
}

fn matches_windows_sysroot(norm: &str, sysroot: &str) -> bool {
    let (n, s) = (norm.trim_end_matches('/'), sysroot.trim_end_matches('/'));
    if n.eq_ignore_ascii_case(s) {
        return true;
    }
    let Some(rest) = n
        .get(..s.len())
        .filter(|p| p.eq_ignore_ascii_case(s))
        .and_then(|_| n[s.len()..].strip_prefix('/'))
    else {
        return false;
    };
    let mut segs = rest.split('/').filter(|p| !p.is_empty());
    segs.next()
        .is_none_or(|first| !(first.eq_ignore_ascii_case("temp") && segs.next().is_some()))
}

#[rustfmt::skip]
const UNIX_SYS_ROOTS: &[&str] = &[
    "/etc", "/usr", "/bin", "/sbin", "/system", "/proc", "/sys", "/private/etc",
    "/dev", "/library", "/applications", "/lib", "/lib64", "/boot",
];

#[rustfmt::skip]
const UNIX_EXACT_BLOCKED_ROOTS: &[&str] = &[
    "/users", "/home", "/volumes", "/private", "/var", "/private/var",
];

/// Returns `true` if `path` resolves lexically or after canonicalising junctions/symlinks
/// to an OS system directory (`%SystemRoot%`/`C:\Windows`, `/etc`, `/usr`, `/bin`,
/// `/sbin`, `/System`, `/proc`, `/sys`, `/dev`, `/Library`, `/Applications`, or
/// exact parent roots `/Users`, `/home`, `/Volumes`, `/private`, `/var`, `/private/var`).
pub fn is_os_system_root(path: &Path) -> bool {
    let Some(cands) = candidates_for(path, env::current_dir().ok().as_deref()) else {
        return false;
    };
    let structural = cands.iter().any(|(_, n)| {
        let b = n.as_bytes();
        let win = b.len() >= 10
            && is_drive_prefix(b)
            && b[2] == b'/'
            && matches_windows_sysroot(n, &format!("{}/windows", &n[..2]));
        let lo = strip_macos_data_volume(n).to_ascii_lowercase();
        win || UNIX_EXACT_BLOCKED_ROOTS.iter().any(|r| lo == *r)
            || UNIX_SYS_ROOTS
                .iter()
                .any(|r| lo == *r || lo.strip_prefix(r).is_some_and(|s| s.starts_with('/')))
    });
    structural
        || ["SystemRoot", "WINDIR"].into_iter().any(|var| {
            env::var_os(var).is_some_and(|v| {
                let s = v.to_string_lossy();
                !s.trim().is_empty()
                    && norm_with_canon(&s)
                        .iter()
                        .any(|(_, sr)| cands.iter().any(|(_, cn)| matches_windows_sysroot(cn, sr)))
            })
        })
}

fn refuse_if_disallowed_root(path: &Path, allow_home_root: bool) -> Result<(), RootError> {
    if !allow_home_root && is_filesystem_root(path) {
        return Err(RootError::FilesystemRootRefused(path.to_path_buf()));
    }
    if !allow_home_root && is_home_dir(path) {
        return Err(RootError::HomeDirRefused(path.to_path_buf()));
    }
    if is_os_system_root(path) {
        let msg = format!(
            "OS system directory not allowed as project root: '{}'",
            path.display()
        );
        return Err(RootError::UnsafePath(msg));
    }
    Ok(())
}

/// Validates a candidate root path: rejects empty/NUL/device/drive-relative/OS-system
/// paths unconditionally, refuses `$HOME` and filesystem roots unless `allow_home_root`,
/// and rejects Windows NTFS ADS.
pub fn validate_root_path(path: &Path, allow_home_root: bool) -> Result<PathBuf, RootError> {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(RootError::InvalidPath(
            "path is empty or contains NUL byte".into(),
        ));
    }
    for (bad, label) in [
        (is_windows_device_path(&raw), "Windows device path"),
        (
            is_windows_drive_relative(&raw),
            "Windows drive-relative path",
        ),
    ] {
        if bad {
            return Err(RootError::UnsafePath(format!(
                "{label} not allowed: '{raw}'"
            )));
        }
    }
    let win_style = cfg!(windows) || is_windows_style_str(&raw);
    if win_style {
        let sanitized = sanitize_ntfs_path(path);
        refuse_if_disallowed_root(&sanitized, allow_home_root)?;
        if has_ntfs_ads(path) {
            return Err(RootError::UnsafePath(format!(
                "NTFS alternate data stream not allowed: '{raw}'"
            )));
        }
        Ok(sanitized)
    } else {
        let stripped = strip_verbatim_prefix(path);
        refuse_if_disallowed_root(&stripped, allow_home_root)?;
        Ok(stripped)
    }
}

/// Parses a git worktree/submodule `.git` file (`gitdir: <path>`) and returns its target.
pub fn read_gitdir_file(dot_git: &Path) -> Option<PathBuf> {
    let mut buf = Vec::new();
    File::open(dot_git)
        .ok()?
        .take(MAX_GITFILE_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    let t = std::str::from_utf8(&buf)
        .ok()?
        .lines()
        .next()?
        .trim()
        .strip_prefix("gitdir:")?
        .trim();
    let tp = (!t.is_empty() && !t.contains('\0')).then(|| Path::new(t))?;
    if tp.is_absolute() {
        Some(strip_verbatim_prefix(tp))
    } else {
        dot_git.parent().map(|p| strip_verbatim_prefix(&p.join(tp)))
    }
}

/// Returns `true` if `dir/.git` is a git repository directory or valid worktree gitfile.
pub fn has_git_marker(dir: &Path) -> bool {
    let dot_git = dir.join(".git");
    fs::metadata(&dot_git)
        .is_ok_and(|m| m.is_dir() || (m.is_file() && read_gitdir_file(&dot_git).is_some()))
}

/// Dynamically discovers the nearest enclosing git repository root starting from `start`.
pub fn discover_git_root(start: &Path, allow_home_root: bool) -> Result<PathBuf, RootError> {
    let sanitized = validate_root_path(start, allow_home_root)?;
    let canon = fs::canonicalize(&sanitized).map_err(|e| {
        RootError::InvalidPath(format!(
            "path '{}' does not exist or is inaccessible: {e}",
            sanitized.display()
        ))
    })?;
    let resolved = strip_verbatim_prefix(&canon);
    refuse_if_disallowed_root(&resolved, allow_home_root)?;
    let walk = resolved
        .is_file()
        .then(|| resolved.parent())
        .flatten()
        .unwrap_or(&resolved);
    if let Some(anc) = walk.ancestors().find(|a| has_git_marker(a)) {
        let clean = strip_verbatim_prefix(anc);
        refuse_if_disallowed_root(&clean, allow_home_root)?;
        return Ok(clean);
    }
    Err(RootError::NotGitRepo(resolved))
}

/// Picks the deepest valid git repository root across `cwd` and `workspace_paths`.
pub fn select_workspace_root<P: AsRef<Path>>(
    cwd: Option<&Path>,
    workspace_paths: &[P],
    allow_home_root: bool,
) -> Result<PathBuf, RootError> {
    let mut best: Option<(PathBuf, usize, usize)> = None;
    let mut errors = Vec::new();
    let cands = cwd
        .into_iter()
        .chain(workspace_paths.iter().map(AsRef::as_ref));
    for (pri, cand) in cands.enumerate() {
        match discover_git_root(cand, allow_home_root) {
            Ok(root) => {
                let d = root.components().count();
                if best
                    .as_ref()
                    .is_none_or(|(_, bd, bp)| d > *bd || (d == *bd && pri < *bp))
                {
                    best = Some((root, d, pri));
                }
            }
            Err(err) => errors.push((format!("{}: {err}", cand.display()), err)),
        }
    }
    if let Some((root, _, _)) = best {
        return Ok(root);
    }
    let same = |f: fn(&RootError) -> bool| !errors.is_empty() && errors.iter().all(|(_, e)| f(e));
    if same(|e| matches!(e, RootError::HomeDirRefused(_)))
        || same(|e| matches!(e, RootError::FilesystemRootRefused(_)))
    {
        Err(errors.remove(0).1)
    } else {
        Err(RootError::NoValidWorkspace {
            rejected: errors.into_iter().map(|(m, _)| m).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_cwd_parent_root_and_drive_relative() {
        assert!(is_filesystem_root_with_cwd(
            Path::new(".."),
            Some(Path::new(r"C:\Windows"))
        ));
        assert!(is_windows_drive_relative("C:foo") && is_os_system_root(Path::new(r"C:\Windows")));
        assert!(is_windows_device_path("CONIN$"));
        assert!(!is_os_system_root(Path::new(
            "/System/Volumes/Data/home/bob"
        )));
        assert!(is_home_dir_with_env(
            Path::new("/System/Volumes/Data/home/bob"),
            &[]
        ));
        assert!(is_os_system_root(Path::new("/System/Volumes/Data")));
        assert!(is_os_system_root(Path::new("/System/Volumes/Data/etc")));
        assert!(is_os_system_root(Path::new("/Users")));
        assert!(is_os_system_root(Path::new("/Users/aron/..")));
        assert!(is_os_system_root(Path::new("/System/Volumes/Data/Users")));
        assert!(is_os_system_root(Path::new("/private")));
        assert!(is_os_system_root(Path::new("/private/var")));
        assert!(is_os_system_root(Path::new("/var")));
        assert!(is_os_system_root(Path::new("/Library")));
        assert!(is_os_system_root(Path::new("/dev")));
        assert!(!is_os_system_root(Path::new("/private/var/folders/x/T/r")));
        assert!(is_home_dir_with_env(Path::new("/var/root"), &[]));
        assert!(is_home_dir_with_env(Path::new("/private/var/root"), &[]));
    }
}
