//! Verified daemon PID records (`pid`, creation time, executable path) to prevent
//! `wikifier daemon stop` from terminating unrelated or reused PIDs (`WK-P2-3`).

use std::fs;
use std::path::{Path, PathBuf};

use crate::jsonutil::{self, Json};

/// OS-verified process identity for a running process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProcessIdentity {
    pub pid: i32,
    pub started_at_ticks: u64,
    pub exe: String,
}

/// Stored contents of `wikifier.pid`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PidRecord {
    pub pid: i32,
    pub started_at_ticks: Option<u64>,
    pub exe: Option<String>,
}

/// Outcome of verifying a PID file against the live OS process table.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum VerifyOutcome {
    /// Process is alive and matches a verified `wikifier` daemon record.
    Verified(i32),
    /// PID is no longer running (stale pidfile).
    NotRunning,
    /// PID is alive, but identity cannot be verified as our `wikifier` daemon.
    Mismatch(String),
}

/// Writes a structured JSON pidfile (`pid`, `started_at_ticks`, `exe`) safely within `root`.
pub(crate) fn write_pidfile(
    root: &Path,
    pidfile: &Path,
    pid: i32,
    fallback_exe: &Path,
) -> Result<(), String> {
    let ident = query_process_identity(pid);
    let started_at = ident.as_ref().map(|id| id.started_at_ticks).unwrap_or(0);
    let exe = ident
        .map(|id| id.exe)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            crate::root_guard::canonical_clean(fallback_exe)
                .display()
                .to_string()
        });
    let body = Json::obj(vec![
        ("pid", Json::Int(i64::from(pid))),
        ("started_at_ticks", Json::String(started_at.to_string())),
        ("exe", Json::String(exe)),
    ]);
    crate::confinement::confined_write(root, pidfile, format!("{body}\n").as_bytes())
}

/// Parses a pidfile (either structured JSON or a legacy bare integer).
pub(crate) fn read_pidfile(path: &Path) -> Option<PidRecord> {
    let text = fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        let val = jsonutil::parse(trimmed).ok()?;
        let pid = match val.get("pid")? {
            Json::Int(n) if *n > 0 && *n <= i64::from(i32::MAX) => *n as i32,
            _ => return None,
        };
        let started_at_ticks = match val.get("started_at_ticks") {
            Some(Json::String(s)) => s.parse::<u64>().ok(),
            Some(Json::Int(n)) if *n >= 0 => Some(*n as u64),
            _ => None,
        };
        let exe = val
            .get("exe")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return Some(PidRecord {
            pid,
            started_at_ticks,
            exe,
        });
    }
    let pid = trimmed.parse::<i32>().ok().filter(|p| *p > 0)?;
    Some(PidRecord {
        pid,
        started_at_ticks: None,
        exe: None,
    })
}

/// Verifies whether `record` refers to a currently running `wikifier` daemon process.
///
/// Refuses any bare-integer pidfile lacking identity metadata and refuses any process whose
/// executable image name or start timestamp does not match the recorded daemon identity.
pub(crate) fn verify_record(record: &PidRecord) -> VerifyOutcome {
    if !crate::proc::pid_alive(record.pid) {
        return VerifyOutcome::NotRunning;
    }
    let (Some(expected_exe), Some(expected_ticks)) =
        (record.exe.as_deref(), record.started_at_ticks)
    else {
        return VerifyOutcome::Mismatch(format!(
            "pid {} has no recorded process identity (exe + creation time); refusing to signal an unverified process",
            record.pid
        ));
    };
    if expected_ticks == 0 || !is_wikifier_exe(expected_exe) {
        return VerifyOutcome::Mismatch(format!(
            "pid {} pidfile identity is invalid or not a wikifier executable ({expected_exe})",
            record.pid
        ));
    }
    let Some(live) = query_process_identity(record.pid) else {
        return VerifyOutcome::Mismatch(format!(
            "could not verify OS process identity for pid {}; refusing to signal",
            record.pid
        ));
    };
    if !is_wikifier_exe(&live.exe) {
        return VerifyOutcome::Mismatch(format!(
            "pid {} is running '{}', not wikifier; refusing to terminate unrelated process",
            record.pid, live.exe
        ));
    }
    if !same_exe_path(&live.exe, expected_exe) {
        return VerifyOutcome::Mismatch(format!(
            "pid {} executable '{}' does not match recorded '{}'",
            record.pid, live.exe, expected_exe
        ));
    }
    if live.started_at_ticks != expected_ticks {
        return VerifyOutcome::Mismatch(format!(
            "pid {} start time ({}) does not match recorded ({expected_ticks}); PID was reused",
            record.pid, live.started_at_ticks
        ));
    }
    VerifyOutcome::Verified(record.pid)
}

/// Returns the PID of a verified running `wikifier` daemon from `pidfile`, if any.
pub(crate) fn verified_running_pid(pidfile: &Path) -> Option<i64> {
    let record = read_pidfile(pidfile)?;
    match verify_record(&record) {
        VerifyOutcome::Verified(pid) => Some(i64::from(pid)),
        _ => None,
    }
}

fn is_wikifier_exe(exe: &str) -> bool {
    let stem = Path::new(exe)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    stem.eq_ignore_ascii_case("wikifier")
}

fn same_exe_path(a: &str, b: &str) -> bool {
    let na = crate::velum::root::normalize_separators(&PathBuf::from(a));
    let nb = crate::velum::root::normalize_separators(&PathBuf::from(b));
    if cfg!(windows) {
        na.eq_ignore_ascii_case(&nb)
    } else {
        na == nb
    }
}

/// Queries live OS process executable path and creation timestamp for `pid`.
pub(crate) fn query_process_identity(pid: i32) -> Option<ProcessIdentity> {
    if pid <= 0 {
        return None;
    }
    #[cfg(windows)]
    {
        windows_process_identity(pid as u32)
    }
    #[cfg(target_os = "linux")]
    {
        linux_process_identity(pid)
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        unix_ps_identity(pid)
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

#[cfg(windows)]
fn windows_process_identity(pid: u32) -> Option<ProcessIdentity> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
        fn GetExitCodeProcess(process: *mut core::ffi::c_void, code: *mut u32) -> i32;
        fn GetProcessTimes(
            process: *mut core::ffi::c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn QueryFullProcessImageNameW(
            process: *mut core::ffi::c_void,
            flags: u32,
            exe_name: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    }

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() || handle == (-1isize as *mut core::ffi::c_void) {
            return None;
        }
        let mut exit_code = 0u32;
        let active = GetExitCodeProcess(handle, &mut exit_code) != 0 && exit_code == STILL_ACTIVE;
        if !active {
            CloseHandle(handle);
            return None;
        }
        let mut creation = FileTime::default();
        let mut exit = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        let times_ok =
            GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) != 0;
        let mut buf = vec![0u16; 4096];
        let mut len = buf.len() as u32;
        let name_ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(handle);
        if !times_ok || !name_ok || len == 0 {
            return None;
        }
        let started_at_ticks = (u64::from(creation.high) << 32) | u64::from(creation.low);
        let os = OsString::from_wide(&buf[..len as usize]);
        let exe = crate::velum::root::strip_verbatim_prefix(Path::new(&os))
            .display()
            .to_string();
        Some(ProcessIdentity {
            pid: pid as i32,
            started_at_ticks,
            exe,
        })
    }
}

#[cfg(target_os = "linux")]
fn linux_process_identity(pid: i32) -> Option<ProcessIdentity> {
    let exe = fs::read_link(format!("/proc/{pid}/exe"))
        .ok()?
        .display()
        .to_string();
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit_once(')')?.1;
    // Field 22 in /proc/<pid>/stat is index 19 after ')'.
    let started_at_ticks = after_comm.split_whitespace().nth(19)?.parse::<u64>().ok()?;
    Some(ProcessIdentity {
        pid,
        started_at_ticks,
        exe,
    })
}

#[cfg(all(unix, not(target_os = "linux")))]
fn unix_ps_identity(pid: i32) -> Option<ProcessIdentity> {
    let out = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let exe = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if exe.is_empty() {
        return None;
    }
    let start_out = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "lstart="])
        .output()
        .ok()?;
    let lstart = String::from_utf8_lossy(&start_out.stdout)
        .trim()
        .to_string();
    let ticks = crate::cache::fnv1a64(lstart.as_bytes()).max(1);
    Some(ProcessIdentity {
        pid,
        started_at_ticks: ticks,
        exe,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_pid_record_is_rejected_as_unverified() {
        let me = std::process::id() as i32;
        let rec = PidRecord {
            pid: me,
            started_at_ticks: None,
            exe: None,
        };
        assert!(matches!(verify_record(&rec), VerifyOutcome::Mismatch(_)));
    }

    #[test]
    fn query_current_process_identity_returns_live_exe_and_timestamp() {
        let me = std::process::id() as i32;
        let id = query_process_identity(me).expect("current process identity");
        assert_eq!(id.pid, me);
        assert!(id.started_at_ticks > 0);
        assert!(!id.exe.is_empty());
    }
}
