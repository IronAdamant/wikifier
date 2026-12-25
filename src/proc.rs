//! Process liveness, signals, and headless subprocess helpers for daemon, warm, and git.
//! Unix calls `kill`. Windows uses `OpenProcess` / `TerminateProcess` and `CREATE_NO_WINDOW`.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Windows creation flag that suppresses console allocation / Windows Terminal ConPTY handoff.
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Configures `cmd` with Windows `CREATE_NO_WINDOW` (never combined with mutually exclusive
/// `DETACHED_PROCESS`) so headless/background subprocesses never leak ConPTY `0x800700e8`.
pub(crate) fn configure_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// Locate the trusted OS `git` binary strictly from fixed system locations (never `PATH`).
///
/// On Windows, queries `GetSystemDirectoryW` to derive the OS drive and checks fixed
/// `Program Files\Git\...` locations while refusing symlinks and NTFS reparse points
/// on both ancestors and the binary itself. On Unix, checks fixed root-owned non-writable
/// system binary paths (`/usr/bin/git`, `/bin/git`, etc.).
pub fn system_git() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let sys_dir = windows_system_dir()?;
        let drive = windows_drive_prefix(&sys_dir)?;
        let candidates = [
            format!(r"{drive}\Program Files\Git\cmd\git.exe"),
            format!(r"{drive}\Program Files\Git\mingw64\bin\git.exe"),
            format!(r"{drive}\Program Files\Git\bin\git.exe"),
            format!(r"{drive}\Program Files (x86)\Git\cmd\git.exe"),
            format!(r"{drive}\Program Files (x86)\Git\bin\git.exe"),
        ];
        candidates
            .into_iter()
            .map(PathBuf::from)
            .find(|cand| is_trusted_windows_git(cand))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        const CANDIDATES: &[&str] = &[
            "/usr/bin/git",
            "/bin/git",
            "/usr/local/bin/git",
            "/opt/homebrew/bin/git",
            "/run/current-system/sw/bin/git",
        ];
        for cand in CANDIDATES {
            let path = Path::new(cand);
            if let Ok(meta) = fs::metadata(path) {
                if meta.is_file()
                    && meta.uid() == 0
                    && (meta.mode() & 0o022) == 0
                    && (meta.mode() & 0o111) != 0
                {
                    return Some(path.to_path_buf());
                }
            }
        }
        None
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

/// Builds a non-locking, non-interactive `git -C <root>` subprocess using the trusted OS `git`
/// binary with all `GIT_*` overrides scrubbed case-insensitively, system/global configs
/// disabled, `core.fsmonitor=false`, pure-Rust Windows `core.autocrlf` fallback when unset in
/// local `.git/config` (`C2-E2E-1`), pinned trusted `PATH`, `Stdio::null()` stdin, and
/// Windows `CREATE_NO_WINDOW`.
pub(crate) fn git_command(root: &Path) -> Command {
    let git = system_git().unwrap_or_else(unavailable_git_path);
    let mut cmd = Command::new(plain_path(&git));
    scrub_git_env(&mut cmd, &git);
    cmd.arg("--no-optional-locks")
        .args(["-c", "core.fsmonitor=false"]);
    crate::git_autocrlf::apply_windows_autocrlf(&mut cmd, &git, root);
    cmd.arg("-C")
        .arg(plain_path(root))
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null_device())
        .stdin(Stdio::null());
    configure_no_window(&mut cmd);
    cmd
}

/// Public wrapper returning the configured read-only `git` command for `root`.
pub fn git_readonly_command(root: &Path) -> Command {
    git_command(root)
}

fn scrub_git_env(cmd: &mut Command, git_bin: &Path) {
    // Strip every `GIT_*` variable present in the caller's environment case-insensitively
    // (`GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_*`, `GIT_CONFIG_VALUE_*`, `GIT_CONFIG_PARAMETERS`,
    // `GIT_DIR`, etc.) so hostile caller environments cannot inject fsmonitor or repo overrides.
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_NOSYSTEM",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
        "GIT_EXEC_PATH",
        "GIT_TEMPLATE_DIR",
        "GIT_NAMESPACE",
        "GIT_CEILING_DIRECTORIES",
        "GIT_DISCOVERY_ACROSS_FILESYSTEM",
        "GIT_SHALLOW_FILE",
        "GIT_GRAFT_FILE",
        "GIT_REPLACE_REF_BASE",
        "GIT_EXTERNAL_DIFF",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("PATH", trusted_path(git_bin));
}

fn trusted_path(git_bin: &Path) -> OsString {
    #[cfg(windows)]
    {
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(parent) = git_bin.parent() {
            dirs.push(plain_path(parent));
        }
        if let Some(sys_dir) = windows_system_dir() {
            dirs.push(plain_path(&sys_dir));
        }
        std::env::join_paths(dirs).unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(parent) = git_bin.parent() {
            dirs.push(parent.to_path_buf());
        }
        dirs.push(PathBuf::from("/usr/bin"));
        dirs.push(PathBuf::from("/bin"));
        std::env::join_paths(dirs).unwrap_or_default()
    }
}

fn plain_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str() {
            if let Some(rest) = s.strip_prefix(r"\\?\").or_else(|| s.strip_prefix("//?/")) {
                if rest.len() >= 4
                    && rest[..3].eq_ignore_ascii_case("unc")
                    && matches!(rest.as_bytes()[3], b'\\' | b'/')
                {
                    return PathBuf::from(format!(r"\\{}", &rest[4..]));
                }
                let bytes = rest.as_bytes();
                if bytes.len() >= 3
                    && bytes[0].is_ascii_alphabetic()
                    && bytes[1] == b':'
                    && matches!(bytes[2], b'\\' | b'/')
                {
                    return PathBuf::from(rest);
                }
            }
        }
        path.to_path_buf()
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

const fn null_device() -> &'static str {
    #[cfg(windows)]
    {
        "NUL"
    }
    #[cfg(not(windows))]
    {
        "/dev/null"
    }
}

fn unavailable_git_path() -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(r"C:\__wikifier_git_unavailable__\git.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/__wikifier_git_unavailable__/git")
    }
}

#[cfg(windows)]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(windows)]
fn is_trusted_windows_git(path: &Path) -> bool {
    let mut cur = PathBuf::new();
    for comp in path.components() {
        cur.push(comp.as_os_str());
        if matches!(
            comp,
            std::path::Component::Prefix(_) | std::path::Component::RootDir
        ) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&cur) else {
            return false;
        };
        if is_symlink_or_reparse(&meta) {
            return false;
        }
    }
    fs::symlink_metadata(path)
        .map(|m| !is_symlink_or_reparse(&m) && m.is_file())
        .unwrap_or(false)
}

#[cfg(windows)]
fn windows_drive_prefix(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some(format!("{}:", bytes[0] as char))
    } else {
        None
    }
}

#[cfg(windows)]
fn windows_system_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(lp_buffer: *mut u16, u_size: u32) -> u32;
    }

    let mut buf = vec![0u16; 260];
    // SAFETY: `buf` is a writable UTF-16 buffer of `buf.len()` code units.
    let mut len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        return None;
    }
    if (len as usize) >= buf.len() {
        buf.resize(len as usize + 1, 0);
        // SAFETY: `buf` is resized to the length required by Windows.
        len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
        if len == 0 || (len as usize) >= buf.len() {
            return None;
        }
    }
    Some(PathBuf::from(OsString::from_wide(&buf[..len as usize])))
}

/// `true` when `pid` is still running. A permission error counts as alive.
pub fn pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    signal_process(pid, 0)
}

/// Signal `pid`. `sig == 0` is a liveness probe and does not deliver a signal.
pub fn signal_process(pid: i32, sig: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    #[cfg(unix)]
    {
        unix_signal(pid, sig)
    }
    #[cfg(windows)]
    {
        windows_signal(pid, sig)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (pid, sig);
        false
    }
}

#[cfg(unix)]
fn unix_signal(pid: i32, sig: i32) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let rc = unsafe { kill(pid, sig) };
    if rc == 0 {
        return true;
    }
    if sig != 0 {
        return false;
    }
    // ESRCH (3) means the pid is gone. EPERM means it exists and we cannot signal it.
    std::io::Error::last_os_error().raw_os_error() != Some(3)
}

#[cfg(windows)]
fn windows_signal(pid: i32, sig: i32) -> bool {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const STILL_ACTIVE: u32 = 259;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
        fn GetExitCodeProcess(process: *mut core::ffi::c_void, code: *mut u32) -> i32;
        fn TerminateProcess(process: *mut core::ffi::c_void, code: u32) -> i32;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    }
    unsafe {
        let access = if sig == 0 {
            PROCESS_QUERY_LIMITED_INFORMATION
        } else {
            PROCESS_TERMINATE
        };
        let handle = OpenProcess(access, 0, pid as u32);
        if handle.is_null() || handle == (-1isize as *mut core::ffi::c_void) {
            return false;
        }
        let ok = if sig == 0 {
            let mut code = 0u32;
            GetExitCodeProcess(handle, &mut code) != 0 && code == STILL_ACTIVE
        } else {
            TerminateProcess(handle, 1) != 0
        };
        CloseHandle(handle);
        ok
    }
}
