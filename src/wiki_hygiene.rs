//! Wiki documentation hygiene lints and `#18` 6-entropy-vector summary (`2.5.2`, `PB-2`).
//!
//! - Unescaped Markdown table-pipe checks (`#188`): flags GFM table rows whose unescaped
//!   `|` characters split cells past the header column count or cut across inline backticks.
//! - Cross-wiki Jaccard duplication checks: flags wiki pairs with high prose 5-gram overlap.
//! - `#18` 6-entropy-vector summary: deterministic read-only oracles for Rot, Bleed, Leak,
//!   Sprawl, Decay, and Scar Tissue.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::artifacts::{self, HealthRow};
use crate::cache;
use crate::jsonutil::Json;
use crate::scope;

/// Word n-gram shingle size for cross-wiki duplication detection.
const SHINGLE_SIZE: usize = 5;
/// Minimum shingles required per wiki before comparing pairs (prevents tiny-stub noise).
const MIN_SHINGLES: usize = 5;
/// Pairwise Jaccard similarity threshold for reporting cross-wiki duplication.
pub(crate) const JACCARD_THRESHOLD: f64 = 0.25;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DuplicatePair {
    pub file_a: String,
    pub file_b: String,
    pub jaccard: f64,
    pub shared_shingles: usize,
}

/// Detect unescaped `|` characters in Markdown tables (`#188`), skipping fenced code blocks.
///
/// In GitHub-Flavored Markdown, unescaped `|` splits table cells even inside inline backtick
/// code spans (e.g. `` | `A | B` | ``), silently breaking table column alignment unless
/// escaped as `\|`.
pub(crate) fn table_pipe_issues(wiki: &str) -> Vec<String> {
    let lines: Vec<&str> = wiki.lines().collect();
    let mut issues = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Some((ch, len)) = fence {
            if is_closing_fence(line, ch, len) {
                fence = None;
            }
            i += 1;
            continue;
        }
        if let Some(opened) = opening_fence(line) {
            fence = Some(opened);
            i += 1;
            continue;
        }
        // Detect a Markdown table: header line followed immediately by a separator row.
        if i + 1 < lines.len() && looks_like_table_row(line) && is_table_separator(lines[i + 1]) {
            let expected_cols = count_table_cells(lines[i + 1]);
            let header_cols = count_table_cells(line);
            if expected_cols >= 2 {
                if header_cols > expected_cols || has_unescaped_pipe_in_code_span(line) {
                    issues.push(format!(
                        "unescaped_table_pipe: line {} has {header_cols} cells, expected {expected_cols} (escape literal pipes as \\|)",
                        i + 1
                    ));
                }
                let mut row_idx = i + 2;
                while row_idx < lines.len() {
                    let row = lines[row_idx];
                    if row.trim().is_empty()
                        || opening_fence(row).is_some()
                        || !looks_like_table_row(row)
                    {
                        break;
                    }
                    let actual_cols = count_table_cells(row);
                    if actual_cols > expected_cols || has_unescaped_pipe_in_code_span(row) {
                        issues.push(format!(
                            "unescaped_table_pipe: line {} has {actual_cols} cells, expected {expected_cols} (escape literal pipes as \\|)",
                            row_idx + 1
                        ));
                    }
                    row_idx += 1;
                }
                i = row_idx;
                continue;
            }
        }
        i += 1;
    }
    issues
}

fn opening_fence(line: &str) -> Option<(u8, usize)> {
    let trimmed = line.trim_start();
    let b = trimmed.as_bytes();
    let first = *b.first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = b.iter().take_while(|&&c| c == first).count();
    if count >= 3 {
        Some((first, count))
    } else {
        None
    }
}

fn is_closing_fence(line: &str, ch: u8, min_len: usize) -> bool {
    let trimmed = line.trim();
    let b = trimmed.as_bytes();
    b.len() >= min_len && b.iter().all(|&c| c == ch)
}

fn looks_like_table_row(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && t.contains('|')
}

fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('|') || !t.contains('-') {
        return false;
    }
    let inner = strip_outer_pipes(t);
    let cells: Vec<&str> = split_unescaped_pipes(inner);
    if cells.is_empty() {
        return false;
    }
    cells.iter().all(|cell| {
        let c = cell.trim();
        if c.is_empty() {
            return false;
        }
        let body = c
            .strip_prefix(':')
            .unwrap_or(c)
            .strip_suffix(':')
            .unwrap_or(c.strip_prefix(':').unwrap_or(c));
        !body.is_empty() && body.bytes().all(|b| b == b'-')
    })
}

fn strip_outer_pipes(line: &str) -> &str {
    let mut s = line.trim();
    if let Some(rest) = s.strip_prefix('|') {
        s = rest;
    }
    if s.ends_with('|') && !is_escaped_at(s.as_bytes(), s.len() - 1) {
        s = &s[..s.len() - 1];
    }
    s
}

fn is_escaped_at(b: &[u8], idx: usize) -> bool {
    let mut slashes = 0usize;
    let mut j = idx;
    while j > 0 && b[j - 1] == b'\\' {
        slashes += 1;
        j -= 1;
    }
    slashes % 2 == 1
}

fn split_unescaped_pipes(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    for i in 0..b.len() {
        if b[i] == b'|' && !is_escaped_at(b, i) {
            out.push(&s[start..i]);
            start = i + 1;
        }
    }
    out.push(&s[start..]);
    out
}

fn count_table_cells(line: &str) -> usize {
    split_unescaped_pipes(strip_outer_pipes(line)).len()
}

/// True when a table row has an unescaped `|` inside an inline backtick code span.
fn has_unescaped_pipe_in_code_span(line: &str) -> bool {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'`' && !is_escaped_at(b, i) {
            let start = i;
            while i < b.len() && b[i] == b'`' {
                i += 1;
            }
            let ticks = i - start;
            let mut saw_unescaped_pipe = false;
            while i < b.len() {
                if b[i] == b'|' && !is_escaped_at(b, i) {
                    saw_unescaped_pipe = true;
                }
                if b[i] == b'`' {
                    let close_start = i;
                    while i < b.len() && b[i] == b'`' {
                        i += 1;
                    }
                    if i - close_start == ticks {
                        if saw_unescaped_pipe {
                            return true;
                        }
                        break;
                    }
                    continue;
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }
    false
}

/// Compute pairwise word 5-gram Jaccard similarity across checked wikis, returning pairs at
/// or above [`JACCARD_THRESHOLD`] sorted descending by overlap.
pub(crate) fn cross_wiki_duplicates(wikis: &[(String, String)]) -> Vec<DuplicatePair> {
    let shingled: Vec<(&str, BTreeSet<u64>)> = wikis
        .iter()
        .map(|(file, text)| (file.as_str(), prose_shingles(text)))
        .filter(|(_, set)| set.len() >= MIN_SHINGLES)
        .collect();
    let mut pairs = Vec::new();
    for i in 0..shingled.len() {
        let (file_a, set_a) = &shingled[i];
        for (file_b, set_b) in shingled.iter().skip(i + 1) {
            let shared = set_a.intersection(set_b).count();
            if shared == 0 {
                continue;
            }
            let union = set_a.len() + set_b.len() - shared;
            if union == 0 {
                continue;
            }
            let jaccard = shared as f64 / union as f64;
            if jaccard >= JACCARD_THRESHOLD {
                let rounded = (jaccard * 1000.0).round() / 1000.0;
                let (a, b) = if file_a <= file_b {
                    ((*file_a).to_string(), (*file_b).to_string())
                } else {
                    ((*file_b).to_string(), (*file_a).to_string())
                };
                pairs.push(DuplicatePair {
                    file_a: a,
                    file_b: b,
                    jaccard: rounded,
                    shared_shingles: shared,
                });
            }
        }
    }
    pairs.sort_by(|a, b| {
        b.jaccard
            .total_cmp(&a.jaccard)
            .then_with(|| a.file_a.cmp(&b.file_a))
            .then_with(|| a.file_b.cmp(&b.file_b))
    });
    pairs
}

fn prose_shingles(text: &str) -> BTreeSet<u64> {
    let mut words = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    for line in text.lines() {
        if let Some((ch, len)) = fence {
            if is_closing_fence(line, ch, len) {
                fence = None;
            }
            continue;
        }
        if let Some(opened) = opening_fence(line) {
            fence = Some(opened);
            continue;
        }
        if line.trim_start().starts_with('#') {
            continue;
        }
        for tok in line.split(|c: char| !c.is_alphanumeric() && c != '_') {
            if !tok.is_empty() {
                words.push(tok.to_ascii_lowercase());
            }
        }
    }
    let mut out = BTreeSet::new();
    if words.len() < SHINGLE_SIZE {
        return out;
    }
    for win in words.windows(SHINGLE_SIZE) {
        let joined = win.join("\0");
        out.insert(cache::fnv1a64(joined.as_bytes()));
    }
    out
}

/// Optional `#18` 6-entropy-vector summary (`rot`, `bleed`, `leak`, `sprawl`, `decay`,
/// `scar_tissue`) built purely from read-only repository oracles.
pub(crate) fn entropy_summary(
    root: &Path,
    rows: &[HealthRow],
    failed_symbol_rot: usize,
    table_pipe_issues: usize,
    duplicate_pairs: usize,
) -> Json {
    let drifted_yellow = rows
        .iter()
        .filter(|r| {
            (r.status.contains("Yellow") || r.status.contains('🟡'))
                && r.reason.contains("content changed")
        })
        .count();
    let rot_count = failed_symbol_rot + drifted_yellow;

    let alerts = crate::drift::alerts(root, None);
    let fan_in_alerts = alerts.iter().filter(|a| a.kind == "fan_in").count();
    let line_count_alerts = alerts.iter().filter(|a| a.kind == "line_count").count();
    let cycle_count = count_import_cycles(root);
    let bleed_count = cycle_count + fan_in_alerts;

    let uncovered_dirs = scope::detect(root).uncovered.len();
    let low_conf_edges = crate::low_conf::actionable_total(root, None).max(0) as usize;
    let leak_count = table_pipe_issues + uncovered_dirs + low_conf_edges;

    let sprawl_count = duplicate_pairs + line_count_alerts;

    let red_missing = rows
        .iter()
        .filter(|r| r.status.contains("Red") || r.status.contains('🔴'))
        .count();
    let initial_stubs = rows
        .iter()
        .filter(|r| {
            (r.status.contains("Yellow") || r.status.contains('🟡')) && r.reason == "Initial stub"
        })
        .count();
    let unverified_green = rows
        .iter()
        .filter(|r| {
            (r.status.contains("Green") || r.status.contains('🟢'))
                && matches!(r.verification.as_str(), "no_wiki" | "unchecked")
        })
        .count();
    let decay_count = red_missing + initial_stubs + unverified_green;

    let forced_overrides = rows
        .iter()
        .filter(|r| {
            (r.status.contains("Green") || r.status.contains('🟢')) && r.verification == "forced"
        })
        .count();
    let pending_items = artifacts::read_pending(root)
        .lines()
        .filter(|line| crate::pending_line::file_of(line).is_some())
        .count();
    let mut churn: BTreeMap<String, usize> = BTreeMap::new();
    for entry in artifacts::read_journal(root, None) {
        if entry.action == "record-change" {
            *churn.entry(entry.file).or_default() += 1;
        }
    }
    let hot_churn_files = churn.values().filter(|&&n| n >= 3).count();
    let scar_tissue_count = forced_overrides + pending_items + hot_churn_files;

    let total_signals =
        rot_count + bleed_count + leak_count + sprawl_count + decay_count + scar_tissue_count;

    let vector = |count: usize, oracle: &str, signals: Vec<(&str, usize)>| {
        Json::obj(vec![
            ("count", Json::Int(count as i64)),
            (
                "status",
                Json::String(if count == 0 { "clean" } else { "elevated" }.into()),
            ),
            ("oracle", Json::String(oracle.into())),
            (
                "signals",
                Json::obj(
                    signals
                        .into_iter()
                        .map(|(k, v)| (k, Json::Int(v as i64)))
                        .collect(),
                ),
            ),
        ])
    };

    Json::obj(vec![
        ("total_signals", Json::Int(total_signals as i64)),
        (
            "vectors",
            Json::obj(vec![
                (
                    "rot",
                    vector(
                        rot_count,
                        "verify_wikis symbol drift + content-changed Yellow rows",
                        vec![
                            ("failed_green_wikis", failed_symbol_rot),
                            ("drifted_yellow", drifted_yellow),
                        ],
                    ),
                ),
                (
                    "bleed",
                    vector(
                        bleed_count,
                        "Tarjan import cycles + fan-in modularity alerts",
                        vec![
                            ("import_cycles", cycle_count),
                            ("fan_in_alerts", fan_in_alerts),
                        ],
                    ),
                ),
                (
                    "leak",
                    vector(
                        leak_count,
                        "unescaped table pipes (#188) + uncovered dirs + actionable low-conf edges",
                        vec![
                            ("unescaped_table_pipes", table_pipe_issues),
                            ("uncovered_dirs", uncovered_dirs),
                            ("actionable_low_conf_edges", low_conf_edges),
                        ],
                    ),
                ),
                (
                    "sprawl",
                    vector(
                        sprawl_count,
                        "cross-wiki Jaccard duplicates + line-count modularity alerts",
                        vec![
                            ("duplicate_wiki_pairs", duplicate_pairs),
                            ("line_count_alerts", line_count_alerts),
                        ],
                    ),
                ),
                (
                    "decay",
                    vector(
                        decay_count,
                        "Red missing rows + unhealed Initial stubs + no_wiki/unchecked Green rows",
                        vec![
                            ("red_missing", red_missing),
                            ("initial_stubs", initial_stubs),
                            ("unverified_green", unverified_green),
                        ],
                    ),
                ),
                (
                    "scar_tissue",
                    vector(
                        scar_tissue_count,
                        "forced mark_green overrides + pending_updates backlog + >=3-edit churn files",
                        vec![
                            ("forced_overrides", forced_overrides),
                            ("pending_items", pending_items),
                            ("hot_churn_files", hot_churn_files),
                        ],
                    ),
                ),
            ]),
        ),
    ])
}

fn count_import_cycles(root: &Path) -> usize {
    let edges = cache::edges(root);
    if edges.is_empty() {
        return 0;
    }
    let mut graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (src, dst) in &edges {
        graph.entry(src.clone()).or_default().push(dst.clone());
        graph.entry(dst.clone()).or_default();
    }
    struct State<'a> {
        graph: &'a BTreeMap<String, Vec<String>>,
        index: usize,
        stack: Vec<String>,
        on_stack: BTreeSet<String>,
        idx: BTreeMap<String, usize>,
        low: BTreeMap<String, usize>,
        cycles: usize,
    }
    fn visit(s: &mut State<'_>, node: &str) {
        s.idx.insert(node.to_string(), s.index);
        s.low.insert(node.to_string(), s.index);
        s.index += 1;
        s.stack.push(node.to_string());
        s.on_stack.insert(node.to_string());
        let nexts = s.graph.get(node).cloned().unwrap_or_default();
        for nxt in nexts {
            if !s.idx.contains_key(&nxt) {
                visit(s, &nxt);
                let lo = s.low[node].min(s.low[&nxt]);
                s.low.insert(node.to_string(), lo);
            } else if s.on_stack.contains(&nxt) {
                let lo = s.low[node].min(s.idx[&nxt]);
                s.low.insert(node.to_string(), lo);
            }
        }
        if s.low[node] == s.idx[node] {
            let mut size = 0usize;
            while let Some(w) = s.stack.pop() {
                s.on_stack.remove(&w);
                size += 1;
                if w == node {
                    break;
                }
            }
            if size > 1 {
                s.cycles += 1;
            }
        }
    }
    let mut state = State {
        graph: &graph,
        index: 0,
        stack: Vec::new(),
        on_stack: BTreeSet::new(),
        idx: BTreeMap::new(),
        low: BTreeMap::new(),
        cycles: 0,
    };
    let nodes: Vec<String> = graph.keys().cloned().collect();
    for n in nodes {
        if !state.idx.contains_key(&n) {
            visit(&mut state, &n);
        }
    }
    state.cycles
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_pipe_check_flags_unescaped_pipes_and_accepts_escaped_and_fences() {
        let good = "\
# Good Wiki

| Field | Values |
| --- | --- |
| status | `PASS \\| FAIL` |
| mode | `root \\| contained` |

```rust
let x = a | b | c;
```
";
        assert!(
            table_pipe_issues(good).is_empty(),
            "{:?}",
            table_pipe_issues(good)
        );

        let bad = "\
# Bad Wiki

| Field | Values |
| --- | --- |
| status | `PASS | FAIL` |
| mode | plain | extra_col |
";
        let issues = table_pipe_issues(bad);
        assert_eq!(issues.len(), 2, "{issues:?}");
        assert!(issues[0].contains("line 5"), "{issues:?}");
        assert!(issues[1].contains("line 6"), "{issues:?}");
    }

    #[test]
    fn cross_wiki_jaccard_flags_duplicated_prose_and_ignores_distinct_wikis() {
        let shared_body = "\
## Summary

This module coordinates deterministic snapshot verification across every configured worker lane \
and enforces atomic writes before committing state transitions to disk.
";
        let distinct_body = "\
## Summary

Parses Go, C, C++, C#, and Java source files after masking comments and quoted string literals \
to recover exported declarations cleanly.
";
        let dups = cross_wiki_duplicates(&[
            ("src/a.rs".into(), shared_body.into()),
            (
                "src/b.rs".into(),
                shared_body.replace("worker lane", "worker pool"),
            ),
            ("src/c.rs".into(), distinct_body.into()),
        ]);
        assert_eq!(dups.len(), 1, "{dups:?}");
        assert_eq!(dups[0].file_a, "src/a.rs");
        assert_eq!(dups[0].file_b, "src/b.rs");
        assert!(dups[0].jaccard >= JACCARD_THRESHOLD, "{dups:?}");
    }
}
