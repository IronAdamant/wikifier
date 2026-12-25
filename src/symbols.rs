//! Public names for wiki checks.
//! Python is a small tokenizer (strings, comments, and brackets), not a line scan.
//! JS/TS exports are read after comments and strings are masked.

use std::collections::BTreeSet;

pub use crate::symbols_js::js_public_symbols;
pub use crate::symbols_polyglot::{
    c_public_symbols, cpp_public_symbols, csharp_public_symbols, go_public_symbols,
    java_public_symbols, wiki_mentions_symbol,
};

/// `__all__` when it is a literal list or tuple (including `+=`), otherwise
/// top-level `def` / `async def` / `class` names that do not start with `_`.
pub fn python_public_symbols(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut i = 0;
    let mut depth = 0i32;
    let mut defs = BTreeSet::new();
    let mut exported: Option<BTreeSet<String>> = None;
    while i < b.len() {
        if depth == 0 && at_line_start(b, i) {
            let (col, j) = indent_at(b, i);
            if j >= b.len() {
                break;
            }
            if b[j] == b'#' {
                i = skip_line(b, j);
                continue;
            }
            if b[j] == b'\n' || b[j] == b'\r' {
                i = j + 1;
                continue;
            }
            if col == 0 {
                if starts_keyword(b, j, "__all__") {
                    let (names, next, replaced) = read_all_assignment(b, j);
                    if let Some(names) = names {
                        let set = exported.get_or_insert_with(BTreeSet::new);
                        if replaced {
                            set.clear();
                        }
                        set.extend(names);
                    }
                    i = next;
                    continue;
                }
                if let Some((name, next)) = read_top_def(b, j) {
                    if !name.starts_with('_') {
                        defs.insert(name);
                    }
                    i = next;
                    continue;
                }
            }
            i = j;
        }
        i = consume_one(b, i, &mut depth);
    }
    let chosen = exported.unwrap_or(defs);
    chosen.into_iter().collect()
}

fn at_line_start(b: &[u8], i: usize) -> bool {
    i == 0 || b[i - 1] == b'\n'
}

fn indent_at(b: &[u8], mut i: usize) -> (usize, usize) {
    let mut col = 0;
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        col += 1;
        i += 1;
    }
    (col, i)
}

fn skip_line(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i] != b'\n' {
        i += 1;
    }
    i
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn starts_keyword(b: &[u8], i: usize, word: &str) -> bool {
    let w = word.as_bytes();
    i + w.len() <= b.len()
        && &b[i..i + w.len()] == w
        && !b.get(i + w.len()).is_some_and(|c| is_ident(*c))
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

fn read_ident(b: &[u8], mut i: usize) -> (String, usize) {
    let start = i;
    while i < b.len() && is_ident(b[i]) {
        i += 1;
    }
    (String::from_utf8_lossy(&b[start..i]).into_owned(), i)
}

fn read_top_def(b: &[u8], i: usize) -> Option<(String, usize)> {
    let mut j = i;
    if starts_keyword(b, j, "async") {
        j = skip_ws(b, j + "async".len());
    }
    if starts_keyword(b, j, "def") || starts_keyword(b, j, "class") {
        let key = if starts_keyword(b, j, "def") {
            "def"
        } else {
            "class"
        };
        j = skip_ws(b, j + key.len());
        let (name, next) = read_ident(b, j);
        if name.is_empty() {
            return None;
        }
        return Some((name, next));
    }
    None
}

/// Returns names, the index after the statement's opening literal, and whether `=` replaced.
fn read_all_assignment(b: &[u8], i: usize) -> (Option<Vec<String>>, usize, bool) {
    let mut j = i + "__all__".len();
    j = skip_ws(b, j);
    let replaced = if b.get(j) == Some(&b'+') && b.get(j + 1) == Some(&b'=') {
        j += 2;
        false
    } else if b.get(j) == Some(&b'=') {
        j += 1;
        true
    } else {
        return (None, i + 1, false);
    };
    j = skip_ws(b, j);
    if b.get(j) != Some(&b'[') && b.get(j) != Some(&b'(') {
        return (None, j, replaced);
    }
    let (names, next) = collect_literal_strings(b, j);
    (Some(names), next, replaced)
}

fn collect_literal_strings(b: &[u8], mut i: usize) -> (Vec<String>, usize) {
    let mut depth = 0i32;
    let mut names = Vec::new();
    while i < b.len() {
        if let Some(next) = try_skip_string(b, i) {
            if depth == 1 {
                if let Some(text) = string_contents(b, i) {
                    names.push(text);
                }
            }
            i = next;
            continue;
        }
        if b[i] == b'#' {
            i = skip_line(b, i);
            continue;
        }
        match b[i] {
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
            }
            b')' | b']' | b'}' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    break;
                }
            }
            _ => i += 1,
        }
    }
    (names, i)
}

fn string_contents(b: &[u8], i: usize) -> Option<String> {
    let mut j = i;
    let mut pref = 0;
    while pref < 3 && j < b.len() && is_prefix_char(b[j]) {
        j += 1;
        pref += 1;
    }
    if j >= b.len() || (b[j] != b'\'' && b[j] != b'"') {
        return None;
    }
    let quote = b[j];
    let triple = b.get(j + 1) == Some(&quote) && b.get(j + 2) == Some(&quote);
    let start = if triple { j + 3 } else { j + 1 };
    let mut k = start;
    let mut out = Vec::new();
    if triple {
        while k + 2 < b.len() && !(b[k] == quote && b[k + 1] == quote && b[k + 2] == quote) {
            out.push(b[k]);
            k += 1;
        }
    } else {
        while k < b.len() && b[k] != quote && b[k] != b'\n' {
            if b[k] == b'\\' && k + 1 < b.len() {
                out.push(b[k + 1]);
                k += 2;
                continue;
            }
            out.push(b[k]);
            k += 1;
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn consume_one(b: &[u8], i: usize, depth: &mut i32) -> usize {
    if i >= b.len() {
        return i;
    }
    if b[i] == b'#' {
        return skip_line(b, i);
    }
    if let Some(next) = try_skip_string(b, i) {
        return next;
    }
    match b[i] {
        b'(' | b'[' | b'{' => *depth += 1,
        b')' | b']' | b'}' => *depth -= 1,
        _ => {}
    }
    i + 1
}

fn is_prefix_char(c: u8) -> bool {
    matches!(c, b'r' | b'R' | b'b' | b'B' | b'f' | b'F' | b'u' | b'U')
}

fn try_skip_string(b: &[u8], i: usize) -> Option<usize> {
    if i > 0 && is_ident(b[i - 1]) && !is_prefix_char(b[i - 1]) {
        return None;
    }
    let mut j = i;
    let mut pref = 0;
    if i == 0 || !is_ident(b[i - 1]) {
        while pref < 3 && j < b.len() && is_prefix_char(b[j]) {
            j += 1;
            pref += 1;
        }
    }
    if j >= b.len() || (b[j] != b'\'' && b[j] != b'"') {
        return None;
    }
    if pref > 0 && i > 0 && is_ident(b[i - 1]) {
        return None;
    }
    Some(skip_quoted(b, j))
}

fn skip_quoted(b: &[u8], i: usize) -> usize {
    let quote = b[i];
    let triple = b.get(i + 1) == Some(&quote) && b.get(i + 2) == Some(&quote);
    let mut k = if triple { i + 3 } else { i + 1 };
    if triple {
        while k + 2 < b.len() && !(b[k] == quote && b[k + 1] == quote && b[k + 2] == quote) {
            k += 1;
        }
        (k + 3).min(b.len())
    } else {
        while k < b.len() && b[k] != quote && b[k] != b'\n' {
            if b[k] == b'\\' {
                k += 2;
                continue;
            }
            k += 1;
        }
        if k < b.len() && b[k] == quote {
            k + 1
        } else {
            k
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_all_tuple_plus_and_hidden_defs() {
        let text = "\
__all__ = [
    \"visible\",
    # \"nope\"
    'also',
]
__all__ += (\"extra\",)
def hidden():
    return 1
def _private():
    return 2
";
        assert_eq!(
            python_public_symbols(text),
            vec![
                "also".to_string(),
                "extra".to_string(),
                "visible".to_string()
            ]
        );
    }

    #[test]
    fn decorators_async_and_strings_do_not_invent_names() {
        let text = "\
# def ghost():
s = \"def fake():\"
'''
def doc():
    pass
'''
@decorator
async def real():
    def inner():
        return 1
class Shown:
    def method(self):
        return 1
";
        assert_eq!(
            python_public_symbols(text),
            vec!["Shown".to_string(), "real".to_string()]
        );
    }

    #[test]
    fn js_ignores_comments_and_strings() {
        let text = "\
// export function ghost() {}
const s = \"export function fake() {}\";
/* export function block() {} */
export function real() {}
export { kept as publicName, type Kind }
";
        assert_eq!(
            js_public_symbols(text),
            vec![
                "Kind".to_string(),
                "publicName".to_string(),
                "real".to_string()
            ]
        );
    }
}
