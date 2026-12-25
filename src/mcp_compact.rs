//! Compact default replies for MCP tools using per-tool item limits plus `velum::compact`
//! byte-budget shaping (`<= 4 KiB` by default, opt-in `verbose: true` / `full: true`).
//!
//! On a 587-file workspace `health` was 307 KB, `get_resolution_diagnostics` 347 KB,
//! `get_cycles` 47 KB and `get_dependents` of a core file 16 KB. Structural caps keep the
//! most actionable items first, and `velum::compact` guarantees the final serialized JSON
//! (or prose text) stays within the inline host budget with explicit `truncated_count` and
//! `verbose_hint` metadata whenever clipped. The CLI is unchanged.

use std::collections::BTreeMap;

use crate::jsonutil::Json;
use crate::velum::compact::{shape_json_object, shape_text, CompactConfig, DEFAULT_VERBOSE_HINT};
use crate::velum::json::JsonValue;

/// Default compact byte ceiling (4 KiB) keeping MCP tool outputs inline within AGY's
/// 2–4 KB budget while preserving all existing per-tool default item counts.
pub const DEFAULT_MCP_COMPACT_BYTES: usize = 4096;

/// Maximum per-line byte ceiling for stdio MCP JSON-RPC frames (4 MiB).
pub(crate) const MAX_MCP_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum prefix bytes kept when draining an oversized MCP line so a primitive
/// top-level `"id"` can still be echoed in the `-32600` error reply (`C2-CB-1`).
const MAX_ID_PREFIX_BYTES: usize = 8 * 1024;

/// Outcome of reading one newline-delimited MCP frame with a hard byte cap.
pub(crate) enum LineRead {
    Eof,
    Line,
    TooLarge(Option<Json>),
}

/// Returns `true` when `v` is a valid JSON-RPC 2.0 §4.1 `id` value (string,
/// finite number, or null — never an object, array, or boolean).
pub(crate) fn is_valid_jsonrpc_id(v: &Json) -> bool {
    match v {
        Json::Null | Json::Int(_) | Json::String(_) => true,
        Json::Float(f) => f.is_finite(),
        Json::Bool(_) | Json::Array(_) | Json::Object(_) => false,
    }
}

/// Extract a primitive top-level `"id"` (string or finite number, NEVER an
/// object/array/bool/null) from a truncated JSON-RPC prefix without recursion.
pub(crate) fn extract_top_level_primitive_id(raw: &[u8]) -> Option<Json> {
    let b = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    let skip_ws = |i: &mut usize| {
        while matches!(b.get(*i), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            *i += 1;
        }
    };
    let scan_str = |mut i: usize| -> Option<usize> {
        if b.get(i) != Some(&b'"') {
            return None;
        }
        i += 1;
        while i < b.len() {
            match b[i] {
                b'"' => return Some(i + 1),
                b'\\' => i += 2,
                _ => i += 1,
            }
        }
        None
    };

    let mut i = 0usize;
    skip_ws(&mut i);
    if b.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    loop {
        skip_ws(&mut i);
        if b.get(i) != Some(&b'"') {
            return None;
        }
        let key_end = scan_str(i)?;
        let key_raw = &b[i..key_end];
        let is_id_key = key_raw == b"\"id\""
            || (key_raw.len() <= 64
                && key_raw.contains(&b'\\')
                && std::str::from_utf8(key_raw)
                    .ok()
                    .and_then(|s| crate::jsonutil::parse(s).ok())
                    .is_some_and(|v| matches!(v, Json::String(ref k) if k == "id")));
        i = key_end;
        skip_ws(&mut i);
        if b.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        skip_ws(&mut i);
        let first = *b.get(i)?;
        if is_id_key {
            if first == b'"' {
                let end = scan_str(i)?;
                let mut after = end;
                skip_ws(&mut after);
                if after < b.len() && !matches!(b[after], b',' | b'}') {
                    return None;
                }
                let s = std::str::from_utf8(&b[i..end]).ok()?;
                let val = crate::jsonutil::parse(s).ok()?;
                return matches!(val, Json::String(_)).then_some(val);
            }
            if first == b'-' || first.is_ascii_digit() {
                let start = i;
                while i < b.len()
                    && (b[i].is_ascii_digit() || matches!(b[i], b'-' | b'+' | b'.' | b'e' | b'E'))
                {
                    i += 1;
                }
                if i >= b.len() || !matches!(b[i], b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}') {
                    return None;
                }
                let s = std::str::from_utf8(&b[start..i]).ok()?;
                let val = crate::jsonutil::parse(s).ok()?;
                return match val {
                    Json::Int(_) => Some(val),
                    Json::Float(f) if f.is_finite() => Some(val),
                    _ => None,
                };
            }
            return None;
        }
        let mut depth = 0usize;
        loop {
            match *b.get(i)? {
                b'"' => i = scan_str(i)?,
                b'{' | b'[' => {
                    depth += 1;
                    i += 1;
                }
                b'}' | b']' if depth > 0 => {
                    depth -= 1;
                    i += 1;
                }
                b',' | b'}' if depth == 0 => break,
                b']' if depth == 0 => return None,
                _ => i += 1,
            }
        }
        if b[i] == b'}' {
            return None;
        }
        i += 1;
    }
}

/// Reads one newline-delimited frame into `buf` without exceeding `max_bytes`.
/// On overflow, keeps only the first `MAX_ID_PREFIX_BYTES` prefix to recover any
/// primitive top-level `"id"` and drains the remainder of the line in constant
/// memory so subsequent frames remain synchronized.
pub(crate) fn read_bounded_line<R: std::io::BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<LineRead> {
    buf.clear();
    let mut overflowed = false;
    let mut prefix: Vec<u8> = Vec::new();
    loop {
        let avail = match reader.fill_buf() {
            Ok(slice) => slice,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        if avail.is_empty() {
            return Ok(if overflowed {
                LineRead::TooLarge(extract_top_level_primitive_id(&prefix))
            } else if buf.is_empty() {
                LineRead::Eof
            } else {
                LineRead::Line
            });
        }
        let nl = avail.iter().position(|&b| b == b'\n');
        let take = match nl {
            Some(pos) => pos + 1,
            None => avail.len(),
        };
        let content_len = nl.unwrap_or(take);
        if !overflowed {
            if buf.len().saturating_add(content_len) <= max_bytes {
                buf.extend_from_slice(&avail[..take]);
            } else {
                overflowed = true;
                let keep_from_buf = buf.len().min(MAX_ID_PREFIX_BYTES);
                prefix.extend_from_slice(&buf[..keep_from_buf]);
                if prefix.len() < MAX_ID_PREFIX_BYTES {
                    let need = (MAX_ID_PREFIX_BYTES - prefix.len()).min(content_len);
                    prefix.extend_from_slice(&avail[..need]);
                }
                buf.clear();
                if buf.capacity() > 64 * 1024 {
                    buf.shrink_to(64 * 1024);
                }
            }
        } else if prefix.len() < MAX_ID_PREFIX_BYTES {
            let need = (MAX_ID_PREFIX_BYTES - prefix.len()).min(content_len);
            prefix.extend_from_slice(&avail[..need]);
        }
        reader.consume(take);
        if nl.is_some() {
            return Ok(if overflowed {
                LineRead::TooLarge(extract_top_level_primitive_id(&prefix))
            } else {
                LineRead::Line
            });
        }
    }
}

/// Tools with a compact default, and how many items they keep when no `limit` is given.
pub const DEFAULT_LIMITS: &[(&str, usize)] = &[
    ("health", 10),
    ("get_cycles", 5),
    ("get_dependents", 50),
    ("prepare_edit", 25),
    ("get_resolution_diagnostics", 20),
];

/// Files listed per cycle in a compact `get_cycles`; `size` keeps the full count.
pub const CYCLE_FILES: usize = 10;

pub fn default_limit(tool: &str) -> Option<usize> {
    DEFAULT_LIMITS
        .iter()
        .find(|(name, _)| *name == tool)
        .map(|(_, limit)| *limit)
}

/// Converts Wikifier's `Json` into Velum's `JsonValue` for compact shaping.
pub fn json_to_velum(value: &Json) -> JsonValue {
    match value {
        Json::Null => JsonValue::Null,
        Json::Bool(b) => JsonValue::Bool(*b),
        Json::Int(n) => JsonValue::Int(*n),
        Json::Float(f) => JsonValue::Float(*f),
        Json::String(s) => JsonValue::Str(s.clone()),
        Json::Array(items) => JsonValue::Array(items.iter().map(json_to_velum).collect()),
        Json::Object(map) => JsonValue::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), json_to_velum(v)))
                .collect(),
        ),
    }
}

/// Converts Velum's `JsonValue` back into Wikifier's `Json`.
pub fn velum_to_json(value: JsonValue) -> Json {
    match value {
        JsonValue::Null => Json::Null,
        JsonValue::Bool(b) => Json::Bool(b),
        JsonValue::Int(n) => Json::Int(n),
        JsonValue::Float(f) => Json::Float(f),
        JsonValue::Str(s) => Json::String(s),
        JsonValue::Array(items) => Json::Array(items.into_iter().map(velum_to_json).collect()),
        JsonValue::Object(entries) => Json::from_pairs(
            entries
                .into_iter()
                .map(|(k, v)| (k, velum_to_json(v)))
                .collect(),
        ),
    }
}

/// Shapes an MCP JSON response: applies structural per-tool compaction when `compact_limit`
/// is set, then enforces the `velum::compact` byte ceiling (`DEFAULT_MCP_COMPACT_BYTES` or
/// `max_bytes`) unless `verbose == true`. Attaches `truncated_count` and `verbose_hint`
/// whenever items or bytes were clipped.
pub fn shape_mcp_reply(
    tool: &str,
    value: Json,
    compact_limit: Option<usize>,
    verbose: bool,
    max_bytes: Option<usize>,
) -> Json {
    if verbose {
        return value;
    }
    let (mut value, structural_omitted) = match compact_limit {
        Some(limit) => compact_with_count(tool, value, limit),
        None => {
            let omitted = implicit_omitted(tool, &value);
            (value, omitted)
        }
    };
    if structural_omitted > 0 && value.as_object().is_some() {
        value.insert("truncated_count", Json::Int(structural_omitted as i64));
        value.insert("verbose_hint", Json::String(DEFAULT_VERBOSE_HINT.into()));
    }
    let budget = max_bytes.unwrap_or(DEFAULT_MCP_COMPACT_BYTES);
    let mut current = value;
    if current.to_string().len() <= budget {
        return current;
    }
    let mut target_budget = budget;
    for _ in 0..3 {
        let cfg = CompactConfig::compact(target_budget);
        let shaped = shape_json_object(json_to_velum(&current), &cfg);
        let mut candidate = velum_to_json(shaped.value);
        if structural_omitted > 0 && shaped.truncated && candidate.as_object().is_some() {
            let total_omitted = structural_omitted.saturating_add(shaped.truncated_count);
            candidate.insert("truncated_count", Json::Int(total_omitted as i64));
        }
        let actual_len = candidate.to_string().len();
        if actual_len <= budget {
            return candidate;
        }
        // Account for any 4-byte BS/FF escape difference or wider truncated_count digits.
        let excess = actual_len.saturating_sub(budget);
        target_budget = target_budget.saturating_sub(excess.max(8));
        current = candidate;
    }
    current
}

/// Shapes plain-text MCP replies (`format: "text"`) via `velum::compact::shape_text`.
pub fn shape_mcp_text(text: &str, verbose: bool, max_bytes: Option<usize>) -> String {
    let cfg = if verbose {
        CompactConfig::verbose()
    } else {
        CompactConfig::compact(max_bytes.unwrap_or(DEFAULT_MCP_COMPACT_BYTES))
    };
    shape_text(text, &cfg).text
}

/// Shrink `value`, the full result of `tool`, to its compact form.
pub fn compact(tool: &str, value: Json, limit: usize) -> Json {
    compact_with_count(tool, value, limit).0
}

fn compact_with_count(tool: &str, mut value: Json, limit: usize) -> (Json, usize) {
    if value.get("success").and_then(|s| s.as_bool()) != Some(true) {
        return (value, 0);
    }
    let mut omitted = 0usize;
    match tool {
        "health" => {
            let Some(Json::Array(mut rows)) = value.get("entries").cloned() else {
                return (value, 0);
            };
            let total = rows.len();
            rows.sort_by_key(health_rank);
            let kept: Vec<Json> = rows
                .into_iter()
                .take(limit)
                .map(|row| without(row, &["source_content_hash"]))
                .collect();
            omitted = total.saturating_sub(kept.len());
            value.insert("entries", Json::Array(kept));
            value.insert("entries_total", Json::Int(total as i64));
            value.insert(
                "entries_order",
                Json::String("red, then changed yellow, then initial stubs, then green".into()),
            );
        }
        "get_cycles" => {
            if let Some(Json::Array(cycles)) = value.get("cycles").cloned() {
                let total_cycles = match value.get("count") {
                    Some(Json::Int(n)) if *n > 0 => *n as usize,
                    _ => cycles.len(),
                };
                omitted += total_cycles.saturating_sub(cycles.len());
                let mut trimmed = Vec::with_capacity(cycles.len());
                for cycle in cycles {
                    let (c, dropped) = trim_cycle(cycle);
                    omitted += dropped;
                    trimmed.push(c);
                }
                value.insert("cycles", Json::Array(trimmed));
            }
            omitted += cap_count(&mut value, "reverse_dependencies", limit, None);
        }
        "get_dependents" | "prepare_edit" => {
            let dirs = value
                .get("dependents")
                .and_then(|v| v.as_array())
                .filter(|items| items.len() > limit)
                .map(by_dir);
            let dropped = cap_count(&mut value, "dependents", limit, Some("dependents_total"));
            omitted += dropped;
            if dropped > 0 {
                if let Some(dirs) = dirs {
                    value.insert("dependent_dirs", dirs);
                }
            }
        }
        "get_resolution_diagnostics" => {
            for key in ["notes", "actionable_low_conf_edges"] {
                let total_key = format!("{key}_total");
                omitted += cap_count(&mut value, key, limit, Some(&total_key));
            }
        }
        _ => {}
    }
    (value, omitted)
}

/// Counts items already omitted upstream (e.g. `session_bootstrap` capped at 100 files).
fn implicit_omitted(tool: &str, value: &Json) -> usize {
    if !matches!(tool, "session_bootstrap" | "get_project_status") {
        return 0;
    }
    let total = match value.get("files_total") {
        Some(Json::Int(n)) if *n > 0 => *n as usize,
        _ => return 0,
    };
    let kept = value
        .get("files")
        .and_then(|v| v.as_array())
        .map_or(0, |a| a.len());
    total.saturating_sub(kept)
}

/// Keep the first `limit` items of `value[key]`. Returns the number of dropped items; when
/// positive, `total_key` (if any) receives the full pre-cap count.
fn cap_count(value: &mut Json, key: &str, limit: usize, total_key: Option<&str>) -> usize {
    let Some(Json::Array(items)) = value.get(key).cloned() else {
        return 0;
    };
    if items.len() <= limit {
        return 0;
    }
    let total = items.len();
    let dropped = total - limit;
    value.insert(key, Json::Array(items.into_iter().take(limit).collect()));
    if let Some(total_key) = total_key {
        value.insert(total_key, Json::Int(total as i64));
    }
    dropped
}

fn health_rank(row: &Json) -> u8 {
    let status = row.get("status").and_then(|s| s.as_str()).unwrap_or("");
    let reason = row.get("reason").and_then(|s| s.as_str()).unwrap_or("");
    if status.contains("Red") {
        0
    } else if status.contains("Yellow") && reason != "Initial stub" {
        1
    } else if status.contains("Yellow") {
        2
    } else {
        3
    }
}

fn without(mut row: Json, keys: &[&str]) -> Json {
    if let Json::Object(map) = &mut row {
        for key in keys {
            map.remove(*key);
        }
    }
    row
}

fn trim_cycle(mut cycle: Json) -> (Json, usize) {
    let mut dropped = 0usize;
    if let Some(Json::Array(files)) = cycle.get("files").cloned() {
        if files.len() > CYCLE_FILES {
            dropped = files.len() - CYCLE_FILES;
            cycle.insert(
                "files",
                Json::Array(files.into_iter().take(CYCLE_FILES).collect()),
            );
            cycle.insert("files_truncated", Json::Bool(true));
        }
    }
    (cycle, dropped)
}

/// Importer counts by parent directory, largest first, at most 20 directories.
fn by_dir(items: &[Json]) -> Json {
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();
    for item in items {
        if let Some(path) = item.as_str() {
            let dir = path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or(".");
            *counts.entry(format!("{dir}/")).or_insert(0) += 1;
        }
    }
    let mut ranked: Vec<(String, i64)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Json::Array(
        ranked
            .into_iter()
            .take(20)
            .map(|(dir, n)| Json::obj(vec![("dir", Json::String(dir)), ("n", Json::Int(n))]))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_mcp_reply_enforces_byte_budget_and_verbose_passthrough() {
        let items: Vec<Json> = (0..200)
            .map(|i| Json::String(format!("crates/very_long_module_name/src/file_{i:04}.rs")))
            .collect();
        let raw = Json::obj(vec![
            ("success", Json::Bool(true)),
            ("files", Json::Array(items)),
        ]);
        let compact = shape_mcp_reply("list_paths", raw.clone(), None, false, Some(2048));
        assert!(
            compact.to_string().len() <= 2048,
            "{}",
            compact.to_string().len()
        );
        assert!(compact.get("truncated_count").is_some(), "{compact}");
        assert!(compact.get("verbose_hint").is_some(), "{compact}");

        let verbose = shape_mcp_reply("list_paths", raw.clone(), None, true, Some(2048));
        assert_eq!(verbose, raw);
    }
}
