//! Confined change-journal reading, parsing, and durable appending (`WK-P2-2`, `WK-P2-8`).

use std::fs;
use std::path::{Path, PathBuf};

use crate::timeutil::{date_parts, local_stamp};

#[derive(Clone, Debug)]
pub struct JournalEntry {
    pub stamp: String,
    pub action: String,
    pub file: String,
    pub reason: String,
}

pub struct JournalWrite {
    pub stamp: String,
    pub journaled: bool,
}

pub fn journal_path(root: &Path, stamp: &str) -> PathBuf {
    let (y, m, d) = date_parts(stamp).unwrap_or(("1970".into(), "01".into(), "01".into()));
    crate::layout::path(root, "journal")
        .join(y)
        .join(m)
        .join(format!("{d}.md"))
}

pub fn read_journal(root: &Path, date: Option<&str>) -> Vec<JournalEntry> {
    read_journal_checked(root, date).unwrap_or_default()
}

/// Reads journal entries while strictly validating `YYYY-MM-DD` date syntax and refusing
/// any symlink / NTFS junction escaping `root` (`WK-P2-8`).
pub fn read_journal_checked(root: &Path, date: Option<&str>) -> Result<Vec<JournalEntry>, String> {
    let jdir = crate::worktree::state(root, "journal");
    if crate::root_guard::is_symlink_or_junction(&jdir, None) {
        return Err(format!(
            "refusing to read journal through symlink or junction: {}",
            jdir.display()
        ));
    }
    if jdir.exists() && !crate::worktree::path_allowed(root, &jdir) {
        return Err(format!(
            "journal directory escapes project root: {}",
            jdir.display()
        ));
    }
    let mut files = Vec::new();
    if let Some(date) = date {
        let Some((y, m, d)) = date_parts(date) else {
            return Err(format!(
                "invalid journal date '{date}': expected strict YYYY-MM-DD"
            ));
        };
        let target = jdir.join(y).join(m).join(format!("{d}.md"));
        if target.exists() || crate::root_guard::is_symlink_or_junction(&target, None) {
            if !crate::worktree::path_allowed(root, &target) {
                return Err(format!(
                    "refusing to read journal file outside project root: {}",
                    target.display()
                ));
            }
            files.push(target);
        }
    } else if let Ok(years) = fs::read_dir(&jdir) {
        for y in years.flatten() {
            let yp = y.path();
            if crate::root_guard::is_symlink_or_junction(&yp, y.file_type().ok().as_ref())
                || !crate::worktree::path_allowed(root, &yp)
            {
                continue;
            }
            if let Ok(months) = fs::read_dir(&yp) {
                for m in months.flatten() {
                    let mp = m.path();
                    if crate::root_guard::is_symlink_or_junction(&mp, m.file_type().ok().as_ref())
                        || !crate::worktree::path_allowed(root, &mp)
                    {
                        continue;
                    }
                    if let Ok(days) = fs::read_dir(&mp) {
                        for d in days.flatten() {
                            let dp = d.path();
                            if dp.extension().and_then(|s| s.to_str()) == Some("md")
                                && !crate::root_guard::is_symlink_or_junction(
                                    &dp,
                                    d.file_type().ok().as_ref(),
                                )
                                && crate::worktree::path_allowed(root, &dp)
                            {
                                files.push(dp);
                            }
                        }
                    }
                }
            }
        }
    }
    files.sort();
    let mut out = Vec::new();
    for f in files {
        out.extend(parse_journal(&fs::read_to_string(&f).unwrap_or_default()));
    }
    Ok(out)
}

pub fn parse_journal(text: &str) -> Vec<JournalEntry> {
    let mut out = Vec::new();
    let mut cur: Option<JournalEntry> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("## [") {
            if let Some(entry) = cur.take() {
                out.push(entry);
            }
            if let Some(end) = rest.find(']') {
                let stamp = rest[..end].trim().to_string();
                let action = rest[end + 1..].trim().to_string();
                cur = Some(JournalEntry {
                    stamp,
                    action,
                    file: String::new(),
                    reason: String::new(),
                });
            }
        } else if let Some(entry) = cur.as_mut() {
            if let Some(v) = line.strip_prefix("**File:**") {
                entry.file = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("**Reason:**") {
                entry.reason = v.trim().to_string();
            }
        }
    }
    if let Some(entry) = cur {
        out.push(entry);
    }
    out
}

pub fn append_journal(
    root: &Path,
    action: &str,
    file: &str,
    reason: &str,
) -> Result<JournalWrite, String> {
    let stamp = local_stamp();
    if crate::worktree::is_overlay(root) {
        return Ok(JournalWrite {
            stamp,
            journaled: false,
        });
    }
    let path = journal_path(root, &stamp);
    crate::confinement::ensure_confined_path(root, &path)?;
    if let Some(parent) = path.parent() {
        crate::confinement::confined_create_dir_all(root, parent)?;
    }
    let existing = fs::read_to_string(&path).unwrap_or_default();
    if journal_duplicate(&existing, action, file, reason, &stamp) {
        return Ok(JournalWrite {
            stamp,
            journaled: false,
        });
    }
    let block = format!("## [{stamp}] {action}\n**File:** {file}\n**Reason:** {reason}\n\n");
    let mut body = existing;
    body.push_str(&block);
    crate::confinement::confined_atomic_write(root, &path, body.as_bytes())?;
    Ok(JournalWrite {
        stamp,
        journaled: true,
    })
}

/// Append several `(file, reason)` entries under one action with one durable write.
pub fn append_journal_many(
    root: &Path,
    action: &str,
    entries: &[(String, String)],
) -> Result<usize, String> {
    if entries.is_empty() || crate::worktree::is_overlay(root) {
        return Ok(0);
    }
    let stamp = local_stamp();
    let path = journal_path(root, &stamp);
    crate::confinement::ensure_confined_path(root, &path)?;
    if let Some(parent) = path.parent() {
        crate::confinement::confined_create_dir_all(root, parent)?;
    }
    let mut body = fs::read_to_string(&path).unwrap_or_default();
    let mut written = 0;
    for (file, reason) in entries {
        if journal_duplicate(&body, action, file, reason, &stamp) {
            continue;
        }
        body.push_str(&format!(
            "## [{stamp}] {action}\n**File:** {file}\n**Reason:** {reason}\n\n"
        ));
        written += 1;
    }
    if written > 0 {
        crate::confinement::confined_atomic_write(root, &path, body.as_bytes())?;
    }
    Ok(written)
}

fn journal_duplicate(existing: &str, action: &str, file: &str, reason: &str, stamp: &str) -> bool {
    let Some(now) = stamp_key(stamp) else {
        return false;
    };
    parse_journal(existing).iter().rev().any(|entry| {
        entry.action == action
            && entry.file == file
            && entry.reason == reason
            && stamp_key(&entry.stamp).is_some_and(|prev| now.saturating_sub(prev) <= 120)
    })
}

fn stamp_key(stamp: &str) -> Option<i64> {
    if stamp.len() < 19 {
        return None;
    }
    let n = |i: usize, j: usize| stamp.get(i..j)?.parse::<i64>().ok();
    let y = n(0, 4)?;
    let mo = n(5, 7)?;
    let d = n(8, 10)?;
    let h = n(11, 13)?;
    let mi = n(14, 16)?;
    let s = n(17, 19)?;
    Some((((y * 366 + mo * 31 + d) * 24 + h) * 60 + mi) * 60 + s)
}
