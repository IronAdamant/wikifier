//! Read health, journal, pending, and path-list files written by earlier releases as they are.

use std::fs;
use std::path::Path;

pub use crate::journal_io::{
    append_journal, append_journal_many, journal_path, parse_journal, read_journal,
    read_journal_checked, JournalEntry, JournalWrite,
};
use crate::jsonutil::Json;

#[derive(Clone, Debug)]
pub struct HealthRow {
    pub file: String,
    pub status: String,
    pub last_updated: String,
    pub reason: String,
    pub source_hash: String,
    pub verification: String,
    pub public_symbols: String,
    pub wiki_hash: String,
    pub source_mtime_ns: String,
    /// Inclusive 1-based ranges in the current file since the last green snapshot.
    pub changed_lines: Vec<(u32, u32)>,
}

impl HealthRow {
    pub fn new(
        file: impl Into<String>,
        status: impl Into<String>,
        last_updated: impl Into<String>,
        reason: impl Into<String>,
        source_hash: impl Into<String>,
        verification: impl Into<String>,
    ) -> Self {
        Self {
            file: file.into(),
            status: status.into(),
            last_updated: last_updated.into(),
            reason: reason.into(),
            source_hash: source_hash.into(),
            verification: verification.into(),
            public_symbols: String::new(),
            wiki_hash: String::new(),
            source_mtime_ns: String::new(),
            changed_lines: Vec::new(),
        }
    }

    pub fn keep_baseline_from(&mut self, old: &HealthRow) {
        if self.public_symbols.is_empty() {
            self.public_symbols = old.public_symbols.clone();
        }
        if self.wiki_hash.is_empty() {
            self.wiki_hash = old.wiki_hash.clone();
        }
        if self.source_mtime_ns.is_empty() {
            self.source_mtime_ns = old.source_mtime_ns.clone();
        }
    }
}

fn changed_lines_json(ranges: &[(u32, u32)]) -> Json {
    Json::Array(
        ranges
            .iter()
            .map(|(start, end)| {
                Json::obj(vec![
                    ("start", Json::Int(*start as i64)),
                    ("end", Json::Int(*end as i64)),
                ])
            })
            .collect(),
    )
}

fn parse_changed_lines(value: Option<&Json>) -> Vec<(u32, u32)> {
    let Some(Json::Array(items)) = value else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let (start, end) = match item {
            Json::Array(pair) => (
                pair.first().and_then(json_line),
                pair.get(1).and_then(json_line),
            ),
            _ => (
                item.get("start").and_then(json_line),
                item.get("end").and_then(json_line),
            ),
        };
        if let (Some(start), Some(end)) = (start, end) {
            if start > 0 && end >= start {
                out.push((start, end));
            }
        }
    }
    out
}

fn json_line(value: &Json) -> Option<u32> {
    match value {
        Json::Int(n) if *n > 0 && *n <= i64::from(u32::MAX) => Some(*n as u32),
        _ => None,
    }
}

/// Replace a user-facing state file (health, journal, pending) atomically and durably: temp
/// file, sync, rename, directory flush. Unlike the derived cache, these hold the agents'
/// recorded reasons and baselines and cannot be rebuilt from the sources.
pub fn write_durable(path: &Path, bytes: &[u8]) -> Result<(), String> {
    crate::cache::atomic_write(path, bytes)
}

pub fn read_health(root: &Path) -> Vec<HealthRow> {
    read_health_checked(root).unwrap_or_default()
}

/// Reads project health rows, distinguishing `NotFound` (missing `file_health.json`, which
/// falls back to `file_health.md`) from I/O, UTF-8, NUL, JSON, or schema corruption (`Err`).
pub fn read_health_checked(root: &Path) -> Result<Vec<HealthRow>, String> {
    let json_path = crate::worktree::state(root, "file_health.json");
    match read_health_json_checked(&json_path)? {
        Some(rows) if !rows.is_empty() => Ok(rows),
        Some(_) | None => read_health_md_checked(&crate::worktree::state(root, "file_health.md")),
    }
}

fn read_health_json_checked(path: &Path) -> Result<Option<Vec<HealthRow>>, String> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("could not read {}: {e}", path.display())),
    };
    if bytes.contains(&0) {
        return Err(format!(
            "corrupt file_health.json (NUL byte): {}",
            path.display()
        ));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|e| format!("corrupt UTF-8 in {}: {e}", path.display()))?;
    let json = crate::jsonutil::parse(text)
        .map_err(|e| format!("corrupt JSON in {}: {e}", path.display()))?;
    let Some(entries) = json.get("entries").and_then(|e| e.as_object()) else {
        return Err(format!(
            "corrupt schema in {}: missing 'entries' object",
            path.display()
        ));
    };
    let mut rows = Vec::new();
    for (file, ent) in entries {
        if ent.as_object().is_none() {
            return Err(format!(
                "corrupt entry '{file}' in {}: expected object",
                path.display()
            ));
        }
        let mut row = HealthRow::new(
            file.clone(),
            ent.get("status").and_then(|s| s.as_str()).unwrap_or(""),
            ent.get("last_updated")
                .and_then(|s| s.as_str())
                .unwrap_or(""),
            ent.get("reason").and_then(|s| s.as_str()).unwrap_or(""),
            ent.get("source_content_hash")
                .and_then(|s| s.as_str())
                .unwrap_or(""),
            ent.get("verification")
                .and_then(|s| s.as_str())
                .unwrap_or(""),
        );
        row.public_symbols = symbols_field(ent.get("public_symbols"));
        row.wiki_hash = ent
            .get("wiki_hash")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string();
        row.source_mtime_ns = ent
            .get("source_mtime_ns")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string();
        row.changed_lines = parse_changed_lines(ent.get("changed_lines"));
        rows.push(row);
    }
    rows.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(Some(rows))
}

fn read_health_md_checked(path: &Path) -> Result<Vec<HealthRow>, String> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("could not read {}: {e}", path.display())),
    };
    if bytes.contains(&0) {
        return Err(format!(
            "corrupt file_health.md (NUL byte): {}",
            path.display()
        ));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|e| format!("corrupt UTF-8 in {}: {e}", path.display()))?;
    let mut rows = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('|') || line.contains("---") || line.contains("File |") {
            continue;
        }
        let cells: Vec<&str> = line
            .trim_matches('|')
            .split('|')
            .map(|c| c.trim())
            .collect();
        if cells.len() < 4 || cells[0] == "File" {
            continue;
        }
        rows.push(HealthRow::new(
            cells[0], cells[1], cells[2], cells[3], "", "",
        ));
    }
    Ok(rows)
}

pub fn write_health(root: &Path, rows: &[HealthRow]) -> Result<(), String> {
    let stable = Json::obj(vec![
        ("version", Json::Int(2)),
        (
            "entries",
            Json::from_pairs(
                rows.iter()
                    .map(|row| {
                        let mut obj = vec![
                            ("status".into(), Json::String(row.status.clone())),
                            (
                                "last_updated".into(),
                                Json::String(row.last_updated.clone()),
                            ),
                            ("reason".into(), Json::String(row.reason.clone())),
                        ];
                        if !row.source_hash.is_empty() {
                            obj.push((
                                "source_content_hash".into(),
                                Json::String(row.source_hash.clone()),
                            ));
                        }
                        if !row.verification.is_empty() {
                            obj.push((
                                "verification".into(),
                                Json::String(row.verification.clone()),
                            ));
                        }
                        if !row.public_symbols.is_empty() {
                            obj.push((
                                "public_symbols".into(),
                                Json::String(row.public_symbols.clone()),
                            ));
                        }
                        if !row.wiki_hash.is_empty() {
                            obj.push(("wiki_hash".into(), Json::String(row.wiki_hash.clone())));
                        }
                        if !row.source_mtime_ns.is_empty() {
                            obj.push((
                                "source_mtime_ns".into(),
                                Json::String(row.source_mtime_ns.clone()),
                            ));
                        }
                        if !row.changed_lines.is_empty() {
                            obj.push((
                                "changed_lines".into(),
                                changed_lines_json(&row.changed_lines),
                            ));
                        }
                        (row.file.clone(), Json::from_pairs(obj))
                    })
                    .collect(),
            ),
        ),
    ]);
    crate::confinement::confined_atomic_write(
        root,
        &crate::worktree::state_write(root, "file_health.json"),
        stable.to_string().as_bytes(),
    )?;
    let mut md = String::from("# Documentation Health Matrix\n\n| File | Status | Last Updated | Reason / Intent |\n|------|--------|--------------|-----------------|\n");
    let mut ordered = rows.to_vec();
    ordered.sort_by(|a, b| a.file.cmp(&b.file));
    for row in ordered {
        md.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            row.file,
            row.status,
            row.last_updated,
            row.reason.replace('|', "/")
        ));
    }
    crate::confinement::confined_atomic_write(
        root,
        &crate::worktree::state_write(root, "file_health.md"),
        md.as_bytes(),
    )?;
    Ok(())
}

/// Returns the canonical on-disk relative path (forward slashes) for `rel` under `root`.
/// On case-insensitive filesystems (macOS APFS, Windows NTFS) this reflects the true
/// case-preserved on-disk spelling so case-only renames (`src/Baz.rs` -> `src/baz.rs`)
/// can be reconciled instead of creating duplicate health rows.
pub fn canonical_rel(root: &Path, rel: &str) -> Option<String> {
    let canon_root = fs::canonicalize(root).ok()?;
    let canon_file = fs::canonicalize(root.join(rel)).ok()?;
    let stripped = canon_file.strip_prefix(&canon_root).ok()?;
    let mut parts = Vec::new();
    for comp in stripped.components() {
        if let std::path::Component::Normal(s) = comp {
            parts.push(s.to_string_lossy().into_owned());
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

pub fn upsert_health_row(root: &Path, row: HealthRow) -> Result<(), String> {
    let mut rows = read_health_checked(root)?;
    let canon_new = canonical_rel(root, &row.file);
    rows.retain(|existing| {
        if existing.file == row.file {
            return true;
        }
        if existing.file.eq_ignore_ascii_case(&row.file)
            && canon_new
                .as_deref()
                .is_some_and(|actual| actual == row.file)
            && canonical_rel(root, &existing.file).as_deref() == canon_new.as_deref()
        {
            return false;
        }
        true
    });
    if let Some(existing) = rows.iter_mut().find(|r| r.file == row.file) {
        *existing = row;
    } else {
        rows.push(row);
    }
    write_health(root, &rows)
}

fn symbols_field(value: Option<&Json>) -> String {
    match value {
        Some(Json::String(text)) => text.clone(),
        Some(Json::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub fn read_pending(root: &Path) -> String {
    fs::read_to_string(crate::worktree::state(root, "pending_updates.md")).unwrap_or_default()
}

pub fn folder_card(root: &Path, prefix: &str) -> Option<String> {
    let rel = if prefix.is_empty() || prefix == "." {
        crate::worktree::staging(root)
            .join("maps")
            .join("_root.json")
    } else {
        crate::worktree::staging(root)
            .join("maps")
            .join(prefix)
            .join("_index.json")
    };
    fs::read_to_string(rel).ok().or_else(|| {
        let alt = crate::worktree::staging(root)
            .join("maps")
            .join("_root.json");
        if prefix.is_empty() {
            fs::read_to_string(alt).ok()
        } else {
            None
        }
    })
}
