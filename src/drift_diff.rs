//! Line-range diffing helpers for `crate::drift`.
//!
//! Computes inclusive 1-based line ranges in `after` that differ from `before` using
//! unique-line anchor splitting with bounded recursion depth.

use std::collections::BTreeMap;

/// Inclusive 1-based ranges in `after` that differ from `before`. A pure
/// deletion is the surviving line beside the gap. Identical inputs are empty.
pub(crate) fn changed_line_ranges(before: &[u8], after: &[u8]) -> Vec<(u32, u32)> {
    let before = normalize_newlines(before);
    let after = normalize_newlines(after);
    if before == after {
        return Vec::new();
    }
    let old = split_lines(&before);
    let new = split_lines(&after);
    let mut ranges = Vec::new();
    diff_window(&old, &new, 0, new.len(), 0, &mut ranges);
    coalesce(&mut ranges);
    if ranges.is_empty() && !new.is_empty() {
        let last = new.len() as u32;
        ranges.push((last, last));
    }
    ranges
}

pub(crate) fn normalize_newlines(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn split_lines(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(|line| line.to_string())
        .collect()
}

fn diff_window(
    old: &[String],
    new: &[String],
    new_base: usize,
    new_len: usize,
    depth: u32,
    out: &mut Vec<(u32, u32)>,
) {
    if old.is_empty() && new.is_empty() {
        return;
    }
    if depth > 64 || old.is_empty() {
        push_window(new, new_base, out);
        return;
    }
    if new.is_empty() {
        push_deletion(new_base, new_len, out);
        return;
    }
    let mut start = 0;
    while start < old.len() && start < new.len() && old[start] == new[start] {
        start += 1;
    }
    let mut old_end = old.len();
    let mut new_end = new.len();
    while old_end > start && new_end > start && old[old_end - 1] == new[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    let old_mid = &old[start..old_end];
    let new_mid = &new[start..new_end];
    let mid_base = new_base + start;
    if old_mid.is_empty() && new_mid.is_empty() {
        return;
    }
    if let Some((old_at, new_at)) = first_anchor(old_mid, new_mid) {
        diff_window(
            &old_mid[..old_at],
            &new_mid[..new_at],
            mid_base,
            new_len,
            depth + 1,
            out,
        );
        diff_window(
            &old_mid[old_at + 1..],
            &new_mid[new_at + 1..],
            mid_base + new_at + 1,
            new_len,
            depth + 1,
            out,
        );
        return;
    }
    if new_mid.is_empty() {
        push_deletion(mid_base, new_len, out);
    } else {
        push_window(new_mid, mid_base, out);
    }
}

fn push_window(lines: &[String], base: usize, out: &mut Vec<(u32, u32)>) {
    if lines.is_empty() {
        return;
    }
    let start = (base + 1) as u32;
    let end = (base + lines.len()) as u32;
    out.push((start, end));
}

fn push_deletion(new_base: usize, new_len: usize, out: &mut Vec<(u32, u32)>) {
    if new_len == 0 {
        return;
    }
    let line = if new_base == 0 {
        1
    } else if new_base >= new_len {
        new_len
    } else {
        new_base + 1
    };
    let line = line as u32;
    out.push((line, line));
}

fn first_anchor(old: &[String], new: &[String]) -> Option<(usize, usize)> {
    let mut old_counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut new_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for line in old {
        *old_counts.entry(line).or_default() += 1;
    }
    for line in new {
        *new_counts.entry(line).or_default() += 1;
    }
    for (new_at, line) in new.iter().enumerate() {
        if new_counts.get(line.as_str()) == Some(&1) && old_counts.get(line.as_str()) == Some(&1) {
            let old_at = old.iter().position(|item| item == line)?;
            return Some((old_at, new_at));
        }
    }
    None
}

fn coalesce(ranges: &mut Vec<(u32, u32)>) {
    if ranges.is_empty() {
        return;
    }
    ranges.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut out = vec![ranges[0]];
    for (start, end) in ranges.iter().skip(1).copied() {
        let last = out.last_mut().unwrap();
        if start <= last.1.saturating_add(1) {
            last.1 = last.1.max(end);
        } else {
            out.push((start, end));
        }
    }
    *ranges = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_hunks_stay_apart() {
        let before = b"def alpha():\n    return 1\n\ndef beta():\n    return 2\n";
        let after = b"def alpha():\n    return 9\n\ndef beta():\n    return 2\n    return 3\n";
        assert_eq!(changed_line_ranges(before, after), vec![(2, 2), (6, 6)]);
    }

    #[test]
    fn deletion_points_at_the_surviving_neighbour() {
        let before = b"a\nb\nc\n";
        let after = b"a\nc\n";
        assert_eq!(changed_line_ranges(before, after), vec![(2, 2)]);
    }
}
