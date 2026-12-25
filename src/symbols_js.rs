//! Iterative, linear-time JS/TS comment/string/template masker and exported symbol extractor.
//!
//! Replaces the recursive `mask_range` implementation that overflowed the call stack on
//! deeply nested template literals (`WK-P2-10`). Runs in $O(N)$ time with $O(1)$ call stack.

use std::collections::BTreeSet;

/// Exported JS/TS names. Comments, strings, and template text do not count.
pub fn js_public_symbols(text: &str) -> Vec<String> {
    let masked = mask_js(text);
    let b = masked.as_bytes();
    let mut names = BTreeSet::new();
    let mut i = 0;
    while i < b.len() {
        if word_at(b, i, "export") {
            i += "export".len();
            i = skip_ws(b, i);
            if word_at(b, i, "default") {
                i += "default".len();
                i = skip_ws(b, i);
            }
            if word_at(b, i, "type") {
                let after = i + "type".len();
                let next = skip_ws(b, after);
                if b.get(next) == Some(&b'{') {
                    i = next;
                }
            }
            for word in ["declare", "abstract", "async"] {
                if word_at(b, i, word) {
                    i += word.len();
                    i = skip_ws(b, i);
                }
            }
            if b.get(i) == Some(&b'{') {
                i += 1;
                let end = b[i..]
                    .iter()
                    .position(|c| *c == b'}')
                    .map(|n| i + n)
                    .unwrap_or(b.len());
                for part in masked[i..end].split(',') {
                    let part = part.trim().trim_start_matches("type ").trim();
                    if part.is_empty() {
                        continue;
                    }
                    let name = part.split(" as ").last().unwrap_or(part).trim();
                    push_js(&mut names, name);
                }
                i = (end + 1).min(b.len());
                continue;
            }
            if b.get(i) == Some(&b'*') {
                i += 1;
                continue;
            }
            for kind in [
                "function",
                "class",
                "const",
                "let",
                "var",
                "interface",
                "enum",
                "namespace",
                "type",
            ] {
                if word_at(b, i, kind) {
                    i += kind.len();
                    if b.get(i) == Some(&b'*') {
                        i += 1;
                    }
                    i = skip_ws(b, i);
                    let (name, next) = read_js_ident(b, i);
                    push_js(&mut names, &name);
                    i = next;
                    break;
                }
            }
            continue;
        }
        i += 1;
    }
    names.into_iter().collect()
}

fn push_js(names: &mut BTreeSet<String>, name: &str) {
    let name = name
        .trim()
        .trim_matches(|c| c == '\'' || c == '"' || c == '`');
    if name.is_empty() || name == "default" || name == "from" || name.starts_with('_') {
        return;
    }
    if name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
    {
        names.insert(name.to_string());
    }
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

fn starts_keyword(b: &[u8], i: usize, word: &str) -> bool {
    let w = word.as_bytes();
    i + w.len() <= b.len()
        && &b[i..i + w.len()] == w
        && !b.get(i + w.len()).is_some_and(|c| is_ident(*c))
}

fn word_at(b: &[u8], i: usize, word: &str) -> bool {
    if i > 0 && is_ident(b[i - 1]) {
        return false;
    }
    starts_keyword(b, i, word)
}

fn read_js_ident(b: &[u8], mut i: usize) -> (String, usize) {
    let start = i;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' {
            i += 1;
        } else {
            break;
        }
    }
    (String::from_utf8_lossy(&b[start..i]).into_owned(), i)
}

#[derive(Clone, Copy)]
enum Frame {
    Code { brace: i32, stop_on_brace: bool },
    Template,
}

/// Replaces comments, strings, and template literal text with ASCII spaces in a single
/// iterative pass using an explicit heap stack (no recursion, strictly $O(N)$).
pub(crate) fn mask_js(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = vec![b' '; b.len()];
    let mut stack = vec![Frame::Code {
        brace: 0,
        stop_on_brace: false,
    }];
    let mut i = 0usize;

    while i < b.len() {
        match *stack.last().unwrap_or(&Frame::Code {
            brace: 0,
            stop_on_brace: false,
        }) {
            Frame::Template => {
                if b[i] == b'`' {
                    stack.pop();
                    i += 1;
                } else if b[i] == b'$' && i + 1 < b.len() && b[i + 1] == b'{' {
                    out[i] = b'$';
                    out[i + 1] = b'{';
                    i += 2;
                    stack.push(Frame::Code {
                        brace: 0,
                        stop_on_brace: true,
                    });
                } else if b[i] == b'\\' {
                    i = (i + 2).min(b.len());
                } else {
                    i += 1;
                }
            }
            Frame::Code {
                brace,
                stop_on_brace,
            } => {
                if b[i] == b'\n' {
                    out[i] = b'\n';
                    i += 1;
                } else if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
                    while i < b.len() && b[i] != b'\n' {
                        i += 1;
                    }
                } else if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
                    i += 2;
                    while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                        i += 1;
                    }
                    i = (i + 2).min(b.len());
                } else if b[i] == b'\'' || b[i] == b'"' {
                    let quote = b[i];
                    i += 1;
                    while i < b.len() && b[i] != quote && b[i] != b'\n' {
                        if b[i] == b'\\' {
                            i = (i + 2).min(b.len());
                            continue;
                        }
                        i += 1;
                    }
                    if i < b.len() && b[i] == quote {
                        i += 1;
                    }
                } else if b[i] == b'`' {
                    stack.push(Frame::Template);
                    i += 1;
                } else if b[i] == b'{' {
                    if let Some(Frame::Code { brace: br, .. }) = stack.last_mut() {
                        *br += 1;
                    }
                    out[i] = b'{';
                    i += 1;
                } else if b[i] == b'}' {
                    if stop_on_brace && brace == 0 {
                        stack.pop();
                        i += 1;
                    } else {
                        if let Some(Frame::Code { brace: br, .. }) = stack.last_mut() {
                            if *br > 0 {
                                *br -= 1;
                            }
                        }
                        out[i] = b'}';
                        i += 1;
                    }
                } else {
                    out[i] = b[i];
                    i += 1;
                }
            }
        }
    }

    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_deeply_nested_template_literals_without_stack_overflow() {
        let deep = format!(
            "export const x = {}1{};\n",
            "`${".repeat(25_000),
            "}`".repeat(25_000)
        );
        let syms = js_public_symbols(&deep);
        assert_eq!(syms, vec!["x".to_string()]);
    }
}
