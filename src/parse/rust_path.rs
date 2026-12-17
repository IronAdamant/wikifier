//! Parsing and safe resolution for Rust `#[path = "..."] mod name;` attributes.

use std::collections::BTreeSet;
use std::path::{Component, Path};

/// If `b[start..]` starts with `#[path = "..."]`, returns `(path_value, index_after_bracket)`.
pub(crate) fn parse_path_attr(b: &[u8], start: usize) -> Option<(String, usize)> {
    if b.get(start) != Some(&b'#') || b.get(start + 1) != Some(&b'[') {
        return None;
    }
    let mut i = skip_ws(b, start + 2);
    if !b.get(i..i + 4).is_some_and(|s| s == b"path") {
        return None;
    }
    i += 4;
    if b.get(i)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
    {
        return None;
    }
    i = skip_ws(b, i);
    if b.get(i) != Some(&b'=') {
        return None;
    }
    i = skip_ws(b, i + 1);
    if b.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    let mut val = String::new();
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            val.push(b[i + 1] as char);
            i += 2;
            continue;
        }
        if b[i] == b'"' {
            i += 1;
            break;
        }
        val.push(b[i] as char);
        i += 1;
    }
    i = skip_ws(b, i);
    if b.get(i) != Some(&b']') || val.is_empty() {
        return None;
    }
    Some((val, i + 1))
}

/// Resolve a `#[path = "..."]` value relative to the declaring file's directory,
/// normalizing `.` and `..` safely inside the project root. Returns `None` if the path is
/// absolute, escapes the project root, or is not in `files`.
pub(crate) fn resolve_path_attr(
    files: &BTreeSet<String>,
    from_rel: &str,
    attr: &str,
) -> Option<String> {
    let cleaned = attr.replace('\\', "/");
    if cleaned.starts_with('/') || Path::new(&cleaned).is_absolute() {
        return None;
    }
    let base = Path::new(from_rel)
        .parent()
        .unwrap_or_else(|| Path::new(""));
    let joined = base.join(&cleaned);
    let mut parts: Vec<String> = Vec::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    let rel = parts.join("/");
    files.contains(&rel).then_some(rel)
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}
