//! Polyglot public-symbol extractors (Go, C, C++, C#, Java) and identifier-boundary
//! wiki matching (`Bonus #11`).
//!
//! Every extractor masks comments and string literals before scanning so prose or
//! commented-out declarations never invent public symbols.

use std::collections::BTreeSet;

/// True when `wiki` contains `sym` as a standalone identifier token — neither immediately
/// preceded nor immediately followed by an alphanumeric character or `_`.
///
/// Prevents short symbols like `id`, `foo`, or `run` from silently passing inside words
/// such as `hidden`, `foobar`, `foo_bar`, or `running`.
pub fn wiki_mentions_symbol(wiki: &str, sym: &str) -> bool {
    if sym.is_empty() {
        return false;
    }
    let mut offset = 0;
    while offset < wiki.len() {
        let Some(rel) = wiki[offset..].find(sym) else {
            return false;
        };
        let start = offset + rel;
        let end = start + sym.len();
        let before_ok = wiki[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_word_char(c));
        let after_ok = wiki[end..].chars().next().is_none_or(|c| !is_word_char(c));
        if before_ok && after_ok {
            return true;
        }
        let step = wiki[start..].chars().next().map_or(1, char::len_utf8);
        offset = start + step;
    }
    false
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

#[derive(Clone, Copy, Default)]
struct MaskOpts {
    go_backticks: bool,
    csharp_verbatim: bool,
    triple_quotes: bool,
    cpp_raw_strings: bool,
    strip_preprocessor: bool,
}

/// Mask comments, string/char literals, and optionally preprocessor lines to ASCII spaces
/// while preserving `\n` so line boundaries remain intact.
fn mask_c_family(text: &str, opts: MaskOpts) -> String {
    let b = text.as_bytes();
    let mut out = vec![b' '; b.len()];
    let mut i = 0;
    let mut at_line_start = true;
    while i < b.len() {
        if b[i] == b'\n' {
            out[i] = b'\n';
            i += 1;
            at_line_start = true;
            continue;
        }
        if at_line_start && (b[i] == b' ' || b[i] == b'\t' || b[i] == b'\r') {
            i += 1;
            continue;
        }
        if opts.strip_preprocessor && at_line_start && b[i] == b'#' {
            while i < b.len() {
                if b[i] == b'\\' && i + 1 < b.len() {
                    if b[i + 1] == b'\n' {
                        out[i + 1] = b'\n';
                        i += 2;
                        continue;
                    }
                    if b[i + 1] == b'\r' && b.get(i + 2) == Some(&b'\n') {
                        out[i + 2] = b'\n';
                        i += 3;
                        continue;
                    }
                }
                if b[i] == b'\n' {
                    out[i] = b'\n';
                    i += 1;
                    break;
                }
                i += 1;
            }
            at_line_start = true;
            continue;
        }
        at_line_start = false;
        if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                if b[i] == b'\n' {
                    out[i] = b'\n';
                }
                i += 1;
            }
            i = (i + 2).min(b.len());
            continue;
        }
        if opts.cpp_raw_strings
            && b[i] == b'R'
            && b.get(i + 1) == Some(&b'"')
            && (i == 0 || !is_ident_byte(b[i - 1]))
        {
            if let Some(end) = skip_cpp_raw_string(b, &mut out, i) {
                i = end;
                continue;
            }
        }
        if opts.csharp_verbatim && b[i] == b'@' && b.get(i + 1) == Some(&b'"') {
            i += 2;
            while i < b.len() {
                if b[i] == b'"' {
                    if b.get(i + 1) == Some(&b'"') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                if b[i] == b'\n' {
                    out[i] = b'\n';
                }
                i += 1;
            }
            continue;
        }
        if opts.triple_quotes
            && b[i] == b'"'
            && b.get(i + 1) == Some(&b'"')
            && b.get(i + 2) == Some(&b'"')
        {
            i += 3;
            while i + 2 < b.len() && !(b[i] == b'"' && b[i + 1] == b'"' && b[i + 2] == b'"') {
                if b[i] == b'\\' && i + 1 < b.len() {
                    if b[i + 1] == b'\n' {
                        out[i + 1] = b'\n';
                    }
                    i += 2;
                    continue;
                }
                if b[i] == b'\n' {
                    out[i] = b'\n';
                }
                i += 1;
            }
            i = (i + 3).min(b.len());
            continue;
        }
        if opts.go_backticks && b[i] == b'`' {
            i += 1;
            while i < b.len() && b[i] != b'`' {
                if b[i] == b'\n' {
                    out[i] = b'\n';
                }
                i += 1;
            }
            if i < b.len() {
                i += 1;
            }
            continue;
        }
        if b[i] == b'"' || b[i] == b'\'' {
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
            continue;
        }
        out[i] = b[i];
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn skip_cpp_raw_string(b: &[u8], out: &mut [u8], i: usize) -> Option<usize> {
    let mut k = i + 2;
    let delim_start = k;
    while k < b.len() && b[k] != b'(' && k - delim_start <= 16 {
        if b[k].is_ascii_whitespace() || b[k] == b')' || b[k] == b'\\' {
            return None;
        }
        k += 1;
    }
    if k >= b.len() || b[k] != b'(' {
        return None;
    }
    let delim = &b[delim_start..k];
    k += 1;
    while k < b.len() {
        if b[k] == b'\n' {
            out[k] = b'\n';
        }
        if b[k] == b')'
            && k + 1 + delim.len() < b.len()
            && &b[k + 1..k + 1 + delim.len()] == delim
            && b[k + 1 + delim.len()] == b'"'
        {
            return Some(k + 2 + delim.len());
        }
        k += 1;
    }
    Some(b.len())
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn skip_horiz_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t' || b[i] == b'\r') {
        i += 1;
    }
    i
}

fn read_ident(b: &[u8], mut i: usize) -> (String, usize) {
    let start = i;
    while i < b.len() && is_ident_byte(b[i]) {
        i += 1;
    }
    (String::from_utf8_lossy(&b[start..i]).into_owned(), i)
}

fn word_at(b: &[u8], i: usize, word: &str) -> bool {
    let w = word.as_bytes();
    if i > 0 && is_ident_byte(b[i - 1]) {
        return false;
    }
    i + w.len() <= b.len()
        && &b[i..i + w.len()] == w
        && !b.get(i + w.len()).is_some_and(|c| is_ident_byte(*c))
}

fn skip_balanced(b: &[u8], mut i: usize, open: u8, close: u8) -> usize {
    if b.get(i) != Some(&open) {
        return i;
    }
    let mut depth = 0i32;
    while i < b.len() {
        if b[i] == open {
            depth += 1;
        } else if b[i] == close {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    b.len()
}

// ============================================================================
// Go
// ============================================================================

fn is_go_exported(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

/// Exported Go package-level declarations (`func`, methods, `type`, `const`, `var`) whose
/// identifier begins with an uppercase letter.
pub fn go_public_symbols(text: &str) -> Vec<String> {
    let masked = mask_c_family(
        text,
        MaskOpts {
            go_backticks: true,
            ..MaskOpts::default()
        },
    );
    let b = masked.as_bytes();
    let mut names = BTreeSet::new();
    let mut i = 0;
    let mut brace = 0i32;
    while i < b.len() {
        if b[i] == b'{' {
            brace += 1;
            i += 1;
            continue;
        }
        if b[i] == b'}' {
            brace = (brace - 1).max(0);
            i += 1;
            continue;
        }
        if brace > 0 {
            i += 1;
            continue;
        }
        if word_at(b, i, "func") {
            i = skip_ws(b, i + 4);
            if b.get(i) == Some(&b'(') {
                i = skip_balanced(b, i, b'(', b')');
                i = skip_ws(b, i);
            }
            let (name, next) = read_ident(b, i);
            if is_go_exported(&name) {
                names.insert(name);
            }
            i = next;
            continue;
        }
        if word_at(b, i, "type") {
            i = skip_ws(b, i + 4);
            if b.get(i) == Some(&b'(') {
                i = scan_go_group(b, i, false, &mut names);
            } else {
                let (name, next) = read_ident(b, i);
                if is_go_exported(&name) {
                    names.insert(name);
                }
                i = next;
            }
            continue;
        }
        if word_at(b, i, "const") || word_at(b, i, "var") {
            let kw_len = if word_at(b, i, "const") { 5 } else { 3 };
            i = skip_ws(b, i + kw_len);
            if b.get(i) == Some(&b'(') {
                i = scan_go_group(b, i, true, &mut names);
            } else {
                i = read_go_value_lhs(b, i, &mut names);
            }
            continue;
        }
        i += 1;
    }
    names.into_iter().collect()
}

fn scan_go_group(b: &[u8], start: usize, multi_lhs: bool, names: &mut BTreeSet<String>) -> usize {
    let mut i = start + 1;
    let mut paren = 1i32;
    let mut brace = 0i32;
    let mut at_spec_start = true;
    while i < b.len() && paren > 0 {
        if brace == 0 && paren == 1 && at_spec_start {
            i = skip_ws(b, i);
            if i >= b.len() || b[i] == b')' {
                return (i + 1).min(b.len());
            }
            if b[i] == b';' {
                i += 1;
                continue;
            }
            if is_ident_start(b[i]) {
                if multi_lhs {
                    i = read_go_value_lhs(b, i, names);
                } else {
                    let (name, next) = read_ident(b, i);
                    if is_go_exported(&name) {
                        names.insert(name);
                    }
                    i = next;
                }
                at_spec_start = false;
                continue;
            }
        }
        match b[i] {
            b'(' => paren += 1,
            b')' => paren -= 1,
            b'{' => brace += 1,
            b'}' => brace = (brace - 1).max(0),
            b'\n' | b';' if brace == 0 && paren == 1 => at_spec_start = true,
            _ => {}
        }
        i += 1;
    }
    i
}

fn read_go_value_lhs(b: &[u8], mut i: usize, names: &mut BTreeSet<String>) -> usize {
    loop {
        i = skip_horiz_ws(b, i);
        if i >= b.len() || !is_ident_start(b[i]) {
            break;
        }
        let (name, next) = read_ident(b, i);
        if is_go_exported(&name) {
            names.insert(name);
        }
        i = skip_horiz_ws(b, next);
        if b.get(i) == Some(&b',') {
            i += 1;
            continue;
        }
        break;
    }
    i
}

// ============================================================================
// C and C++
// ============================================================================

/// Non-`static` top-level C functions, structs, unions, enums, and typedefs.
pub fn c_public_symbols(text: &str) -> Vec<String> {
    c_cpp_public_symbols(text, false)
}

/// Non-`static` C++ namespace/top-level functions, types, aliases, and `public:` class/struct
/// members. Items inside anonymous namespaces or `private:`/`protected:` blocks stay out.
pub fn cpp_public_symbols(text: &str) -> Vec<String> {
    c_cpp_public_symbols(text, true)
}

fn c_cpp_public_symbols(text: &str, is_cpp: bool) -> Vec<String> {
    let masked = mask_c_family(
        text,
        MaskOpts {
            cpp_raw_strings: is_cpp,
            strip_preprocessor: true,
            ..MaskOpts::default()
        },
    );
    let mut names = BTreeSet::new();
    scan_c_scope(masked.as_bytes(), is_cpp, None, true, &mut names);
    names.into_iter().collect()
}

fn scan_c_scope(
    b: &[u8],
    is_cpp: bool,
    enclosing_class: Option<&str>,
    default_public: bool,
    names: &mut BTreeSet<String>,
) {
    let mut i = 0;
    let mut is_public = default_public;
    while i < b.len() {
        i = skip_ws(b, i);
        if i >= b.len() {
            break;
        }
        if b[i] == b';' {
            i += 1;
            continue;
        }
        if enclosing_class.is_some() && is_cpp {
            if let Some((vis, next)) = read_cpp_access_label(b, i) {
                is_public = vis;
                i = next;
                continue;
            }
        }
        // Scan one declaration header up to top-level `;` or `{`.
        let decl_start = i;
        let mut paren = 0i32;
        let mut bracket = 0i32;
        let mut delim = 0u8;
        while i < b.len() {
            match b[i] {
                b'(' => paren += 1,
                b')' => paren = (paren - 1).max(0),
                b'[' => bracket += 1,
                b']' => bracket = (bracket - 1).max(0),
                b';' | b'{' if paren == 0 && bracket == 0 => {
                    delim = b[i];
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        let header = String::from_utf8_lossy(&b[decl_start..i]).into_owned();
        if delim == b'{' {
            let body_start = i + 1;
            let after_brace = skip_balanced(b, i, b'{', b'}');
            let body_end = after_brace.saturating_sub(1);
            let body = &b[body_start..body_end];
            i = after_brace;
            handle_c_block_decl(
                &header,
                body,
                b,
                &mut i,
                is_cpp,
                enclosing_class,
                is_public,
                names,
            );
        } else {
            if delim == b';' {
                i += 1;
            }
            if is_public {
                handle_c_semi_decl(&header, is_cpp, enclosing_class, names);
            }
        }
    }
}

fn read_cpp_access_label(b: &[u8], i: usize) -> Option<(bool, usize)> {
    for (kw, vis) in [("public", true), ("protected", false), ("private", false)] {
        if word_at(b, i, kw) {
            let j = skip_ws(b, i + kw.len());
            if b.get(j) == Some(&b':') && b.get(j + 1) != Some(&b':') {
                return Some((vis, j + 1));
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn handle_c_block_decl(
    header: &str,
    body: &[u8],
    full: &[u8],
    cursor: &mut usize,
    is_cpp: bool,
    enclosing_class: Option<&str>,
    is_public: bool,
    names: &mut BTreeSet<String>,
) {
    let trimmed = strip_cpp_prefixes(header);
    let words = c_header_words(&trimmed);
    if words.is_empty() {
        return;
    }
    // `extern "C" { ... }` (string was masked to spaces, leaving `extern`).
    if words.as_slice() == ["extern"] {
        scan_c_scope(body, is_cpp, enclosing_class, is_public, names);
        return;
    }
    if is_cpp && words.iter().any(|w| w == "namespace") {
        // Anonymous `namespace { ... }` has internal linkage: skip completely.
        let ns_pos = words.iter().position(|w| w == "namespace").unwrap_or(0);
        if ns_pos + 1 < words.len() {
            scan_c_scope(body, true, None, true, names);
        }
        return;
    }
    let has_static = words.iter().any(|w| w == "static");
    let has_typedef = words.iter().any(|w| w == "typedef");
    let has_friend = words.iter().any(|w| w == "friend");
    if has_friend || (enclosing_class.is_none() && has_static) {
        if has_typedef {
            consume_to_semi(full, cursor);
        }
        return;
    }
    if let Some((kind, type_name)) = find_c_type_decl(&trimmed, is_cpp) {
        if is_public {
            if let Some(name) = &type_name {
                names.insert(name.clone());
            }
            if is_cpp && matches!(kind, "class" | "struct") {
                let default_pub = kind == "struct";
                scan_c_scope(body, true, type_name.as_deref(), default_pub, names);
            }
        }
        if has_typedef {
            let tail = consume_to_semi(full, cursor);
            if is_public {
                if let Some(alias) = last_c_ident(&tail) {
                    names.insert(alias);
                }
            }
        }
        return;
    }
    if is_public {
        if let Some(func_name) = extract_c_function_name(&trimmed, enclosing_class) {
            names.insert(func_name);
        }
    }
}

fn handle_c_semi_decl(
    header: &str,
    is_cpp: bool,
    enclosing_class: Option<&str>,
    names: &mut BTreeSet<String>,
) {
    let trimmed = strip_cpp_prefixes(header);
    let words = c_header_words(&trimmed);
    if words.is_empty() {
        return;
    }
    let has_static = words.iter().any(|w| w == "static");
    if words.iter().any(|w| w == "friend") || (enclosing_class.is_none() && has_static) {
        return;
    }
    if is_cpp && words.first().map(String::as_str) == Some("using") {
        if words.get(1).map(String::as_str) == Some("namespace") {
            return;
        }
        if trimmed.contains('=') {
            if let Some(alias) = words.get(1) {
                if is_valid_c_name(alias) {
                    names.insert(alias.clone());
                }
            }
        }
        return;
    }
    if words.first().map(String::as_str) == Some("typedef") {
        if let Some(alias) = extract_typedef_alias(&trimmed) {
            names.insert(alias);
        }
        return;
    }
    if let Some(func_name) = extract_c_function_name(&trimmed, enclosing_class) {
        names.insert(func_name);
    }
}

fn consume_to_semi(b: &[u8], cursor: &mut usize) -> String {
    let start = *cursor;
    while *cursor < b.len() && b[*cursor] != b';' {
        *cursor += 1;
    }
    let text = String::from_utf8_lossy(&b[start..*cursor]).into_owned();
    if *cursor < b.len() && b[*cursor] == b';' {
        *cursor += 1;
    }
    text
}

/// Strip leading `template<...>` and `[[...]]` attribute clauses.
fn strip_cpp_prefixes(header: &str) -> String {
    let b = header.as_bytes();
    let mut i = 0;
    loop {
        i = skip_ws(b, i);
        if word_at(b, i, "template") {
            let j = skip_ws(b, i + "template".len());
            if b.get(j) == Some(&b'<') {
                i = skip_balanced(b, j, b'<', b'>');
                continue;
            }
        }
        if b.get(i) == Some(&b'[') && b.get(i + 1) == Some(&b'[') {
            i = skip_balanced(b, i, b'[', b']');
            continue;
        }
        break;
    }
    header[i..].trim().to_string()
}

fn c_header_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if is_ident_start(b[i]) {
            let (w, next) = read_ident(b, i);
            words.push(w);
            i = next;
        } else {
            i += 1;
        }
    }
    words
}

fn find_c_type_decl(header: &str, is_cpp: bool) -> Option<(&'static str, Option<String>)> {
    // Do not confuse a function returning `struct Foo* bar(...)` with a type definition.
    if header.contains('(') {
        return None;
    }
    let before_colon = header.split(':').next().unwrap_or(header);
    let b = before_colon.as_bytes();
    let mut i = 0;
    let mut kind: Option<&'static str> = None;
    let mut kind_end = 0;
    while i < b.len() {
        if is_ident_start(b[i]) {
            let (w, next) = read_ident(b, i);
            if matches!(w.as_str(), "struct" | "union" | "enum") || (is_cpp && w == "class") {
                kind = Some(match w.as_str() {
                    "class" => "class",
                    "struct" => "struct",
                    "union" => "union",
                    _ => "enum",
                });
                kind_end = next;
                break;
            }
            i = next;
        } else {
            i += 1;
        }
    }
    let kind = kind?;
    let rest = before_colon[kind_end..].trim();
    let mut idents = Vec::new();
    let rb = rest.as_bytes();
    let mut j = 0;
    while j < rb.len() {
        if rb[j] == b'<' {
            j = skip_balanced(rb, j, b'<', b'>');
            continue;
        }
        if is_ident_start(rb[j]) {
            let (w, next) = read_ident(rb, j);
            if !matches!(w.as_str(), "class" | "struct" | "final") {
                idents.push(w);
            }
            j = next;
        } else {
            j += 1;
        }
    }
    let name = idents.pop().filter(|n| is_valid_c_name(n));
    Some((kind, name))
}

fn extract_typedef_alias(header: &str) -> Option<String> {
    // Function pointer typedef: `typedef int (*Callback)(int);`
    if let Some(pos) = header.find("(*") {
        let rest = &header[pos + 2..];
        let rb = rest.as_bytes();
        let i = skip_ws(rb, 0);
        if i < rb.len() && is_ident_start(rb[i]) {
            let (name, _) = read_ident(rb, i);
            if is_valid_c_name(&name) {
                return Some(name);
            }
        }
    }
    let before_array = header.split('[').next().unwrap_or(header);
    last_c_ident(before_array)
}

fn last_c_ident(text: &str) -> Option<String> {
    c_header_words(text)
        .into_iter()
        .rev()
        .find(|w| is_valid_c_name(w))
}

fn extract_c_function_name(header: &str, enclosing_class: Option<&str>) -> Option<String> {
    // Ignore assignments (`int x = foo(1);`) and macro invocations without a return type.
    let before_eq = header.split('=').next().unwrap_or(header);
    let paren_pos = before_eq.find('(')?;
    let prefix = before_eq[..paren_pos].trim_end();
    if prefix.is_empty() || prefix.ends_with("operator") {
        return None;
    }
    // Check for `operator` keyword anywhere in the last clause.
    if prefix.contains("operator") {
        let pb = prefix.as_bytes();
        for idx in 0..pb.len() {
            if word_at(pb, idx, "operator") {
                return None;
            }
        }
    }
    // Skip trailing template args on the function name itself (`foo<T>(...)`).
    let mut end = prefix.len();
    let pb = prefix.as_bytes();
    if end > 0 && pb[end - 1] == b'>' {
        let mut depth = 0i32;
        while end > 0 {
            end -= 1;
            if pb[end] == b'>' {
                depth += 1;
            } else if pb[end] == b'<' {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        while end > 0 && pb[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
    }
    let name_end = end;
    let mut name_start = name_end;
    while name_start > 0 && is_ident_byte(pb[name_start - 1]) {
        name_start -= 1;
    }
    if name_start == name_end || !is_ident_start(pb[name_start]) {
        return None;
    }
    let name = &prefix[name_start..name_end];
    if !is_valid_c_name(name) {
        return None;
    }
    // Destructor `~Name` or constructor `Name(...)`.
    let before_name = prefix[..name_start].trim_end();
    if before_name.ends_with('~') {
        return None;
    }
    if enclosing_class == Some(name) {
        return None;
    }
    // Out-of-line constructor `Widget::Widget(...)`.
    if let Some(owner_prefix) = before_name.strip_suffix("::") {
        if last_c_ident(owner_prefix).as_deref() == Some(name) {
            return None;
        }
    }
    // Must have a return type before the function name (rules out macro calls like `FOO(x);`).
    let before_qualified = if let Some(idx) = before_name.rfind("::") {
        let owner_part = before_name[..idx].trim_end();
        let mut k = owner_part.len();
        let ob = owner_part.as_bytes();
        while k > 0 && (is_ident_byte(ob[k - 1]) || ob[k - 1] == b':') {
            k -= 1;
        }
        owner_part[..k].trim()
    } else {
        before_name
    };
    if before_qualified.is_empty() {
        return None;
    }
    Some(name.to_string())
}

fn is_valid_c_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    !matches!(
        name,
        "if" | "else"
            | "for"
            | "while"
            | "do"
            | "switch"
            | "case"
            | "return"
            | "break"
            | "continue"
            | "goto"
            | "sizeof"
            | "alignof"
            | "decltype"
            | "static_assert"
            | "typedef"
            | "extern"
            | "static"
            | "inline"
            | "const"
            | "constexpr"
            | "volatile"
            | "virtual"
            | "override"
            | "final"
            | "struct"
            | "class"
            | "union"
            | "enum"
            | "namespace"
            | "using"
            | "public"
            | "private"
            | "protected"
            | "friend"
            | "template"
            | "typename"
            | "void"
            | "int"
            | "char"
            | "short"
            | "long"
            | "float"
            | "double"
            | "bool"
            | "signed"
            | "unsigned"
            | "auto"
            | "delete"
            | "new"
            | "throw"
            | "try"
            | "catch"
            | "__attribute__"
    )
}

// ============================================================================
// C#
// ============================================================================

/// `public` C# types (classes, structs, records, interfaces, enums, delegates) and `public`
/// members (plus implicitly public members on `public interface`).
pub fn csharp_public_symbols(text: &str) -> Vec<String> {
    let masked = mask_c_family(
        text,
        MaskOpts {
            csharp_verbatim: true,
            triple_quotes: true,
            strip_preprocessor: true,
            ..MaskOpts::default()
        },
    );
    let mut names = BTreeSet::new();
    scan_csharp_scope(masked.as_bytes(), None, false, &mut names);
    names.into_iter().collect()
}

fn scan_csharp_scope(
    b: &[u8],
    enclosing_type: Option<&str>,
    in_interface: bool,
    names: &mut BTreeSet<String>,
) {
    let mut i = 0;
    while i < b.len() {
        i = skip_ws(b, i);
        if i >= b.len() {
            break;
        }
        if b[i] == b';' {
            i += 1;
            continue;
        }
        if b[i] == b'[' {
            i = skip_balanced(b, i, b'[', b']');
            continue;
        }
        let decl_start = i;
        let mut paren = 0i32;
        let mut bracket = 0i32;
        let mut delim = 0u8;
        while i < b.len() {
            match b[i] {
                b'(' => paren += 1,
                b')' => paren = (paren - 1).max(0),
                b'[' => bracket += 1,
                b']' => bracket = (bracket - 1).max(0),
                b';' | b'{' if paren == 0 && bracket == 0 => {
                    delim = b[i];
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        let header = String::from_utf8_lossy(&b[decl_start..i]).into_owned();
        let body = if delim == b'{' {
            let body_start = i + 1;
            let after = skip_balanced(b, i, b'{', b'}');
            let body_end = after.saturating_sub(1);
            i = after;
            Some(&b[body_start..body_end])
        } else {
            if delim == b';' {
                i += 1;
            }
            None
        };
        handle_csharp_decl(&header, body, enclosing_type, in_interface, names);
    }
}

fn handle_csharp_decl(
    header: &str,
    body: Option<&[u8]>,
    enclosing_type: Option<&str>,
    in_interface: bool,
    names: &mut BTreeSet<String>,
) {
    let clean = strip_square_attrs(header);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return;
    }
    let words = c_header_words(trimmed);
    if words.is_empty() {
        return;
    }
    if words[0] == "using" {
        return;
    }
    if words[0] == "namespace" {
        if let Some(body) = body {
            scan_csharp_scope(body, None, false, names);
        }
        return;
    }
    let mods = leading_modifiers(&words, CSHARP_MODS);
    let has_public = mods.contains(&"public");
    let has_non_public =
        mods.contains(&"private") || mods.contains(&"protected") || mods.contains(&"internal");
    let is_public = has_public || (in_interface && !has_non_public);
    // Check type declarations (`class`, `struct`, `interface`, `enum`, `record`, `delegate`).
    if let Some((kind, type_name)) = find_csharp_type(trimmed, &words, mods.len()) {
        if has_public {
            names.insert(type_name.clone());
            if let Some(body) = body {
                if kind != "enum" {
                    scan_csharp_scope(body, Some(&type_name), kind == "interface", names);
                }
            }
        }
        return;
    }
    // Member inside a public type.
    if enclosing_type.is_some() && is_public {
        if let Some(member) = extract_jvm_or_cs_member(trimmed, enclosing_type, true) {
            names.insert(member);
        }
    }
}

const CSHARP_MODS: &[&str] = &[
    "public",
    "private",
    "protected",
    "internal",
    "static",
    "abstract",
    "sealed",
    "partial",
    "readonly",
    "ref",
    "unsafe",
    "new",
    "async",
    "extern",
    "virtual",
    "override",
    "const",
    "volatile",
    "required",
    "file",
];

fn leading_modifiers<'a>(words: &'a [String], table: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    for w in words {
        if table.contains(&w.as_str()) {
            out.push(w.as_str());
        } else {
            break;
        }
    }
    out
}

fn find_csharp_type(
    trimmed: &str,
    words: &[String],
    mod_count: usize,
) -> Option<(&'static str, String)> {
    let kind_word = words.get(mod_count)?.as_str();
    match kind_word {
        "class" => Some(("class", words.get(mod_count + 1)?.clone())),
        "struct" => Some(("struct", words.get(mod_count + 1)?.clone())),
        "interface" => Some(("interface", words.get(mod_count + 1)?.clone())),
        "enum" => Some(("enum", words.get(mod_count + 1)?.clone())),
        "record" => {
            let next = words.get(mod_count + 1)?.as_str();
            if next == "class" || next == "struct" {
                Some(("record", words.get(mod_count + 2)?.clone()))
            } else {
                Some(("record", next.to_string()))
            }
        }
        "delegate" => {
            if let Some(paren) = trimmed.find('(') {
                let name = trailing_ident_before_generics(trimmed[..paren].trim_end())?;
                return Some(("delegate", name));
            }
            let rest = &words[mod_count + 1..];
            if rest.len() >= 2 {
                Some(("delegate", rest[1].clone()))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn strip_square_attrs(text: &str) -> String {
    let b = text.as_bytes();
    let mut i = 0;
    loop {
        i = skip_ws(b, i);
        if b.get(i) == Some(&b'[') {
            i = skip_balanced(b, i, b'[', b']');
            continue;
        }
        break;
    }
    text[i..].to_string()
}

// ============================================================================
// Java
// ============================================================================

/// `public` Java types (`class`, `interface`, `enum`, `record`) and their `public` methods,
/// fields, and nested types (plus implicitly public members on `public interface`).
pub fn java_public_symbols(text: &str) -> Vec<String> {
    let masked = mask_c_family(
        text,
        MaskOpts {
            triple_quotes: true,
            ..MaskOpts::default()
        },
    );
    let mut names = BTreeSet::new();
    scan_java_scope(masked.as_bytes(), None, false, &mut names);
    names.into_iter().collect()
}

const JAVA_MODS: &[&str] = &[
    "public",
    "private",
    "protected",
    "static",
    "final",
    "abstract",
    "synchronized",
    "native",
    "strictfp",
    "transient",
    "volatile",
    "default",
    "sealed",
    "non",
];

fn scan_java_scope(
    b: &[u8],
    enclosing_type: Option<&str>,
    in_interface: bool,
    names: &mut BTreeSet<String>,
) {
    let mut i = 0;
    while i < b.len() {
        i = skip_ws(b, i);
        if i >= b.len() {
            break;
        }
        if b[i] == b';' {
            i += 1;
            continue;
        }
        let decl_start = i;
        let mut paren = 0i32;
        let mut bracket = 0i32;
        let mut delim = 0u8;
        while i < b.len() {
            match b[i] {
                b'(' => paren += 1,
                b')' => paren = (paren - 1).max(0),
                b'[' => bracket += 1,
                b']' => bracket = (bracket - 1).max(0),
                b';' | b'{' if paren == 0 && bracket == 0 => {
                    delim = b[i];
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        let header = String::from_utf8_lossy(&b[decl_start..i]).into_owned();
        let body = if delim == b'{' {
            let body_start = i + 1;
            let after = skip_balanced(b, i, b'{', b'}');
            let body_end = after.saturating_sub(1);
            i = after;
            Some(&b[body_start..body_end])
        } else {
            if delim == b';' {
                i += 1;
            }
            None
        };
        handle_java_decl(&header, body, enclosing_type, in_interface, names);
    }
}

fn handle_java_decl(
    header: &str,
    body: Option<&[u8]>,
    enclosing_type: Option<&str>,
    in_interface: bool,
    names: &mut BTreeSet<String>,
) {
    let clean = strip_java_annotations(header);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return;
    }
    let words = c_header_words(trimmed);
    if words.is_empty() {
        return;
    }
    if matches!(words[0].as_str(), "package" | "import") {
        return;
    }
    let mods = leading_modifiers(&words, JAVA_MODS);
    let has_public = mods.contains(&"public");
    let has_non_public = mods.contains(&"private") || mods.contains(&"protected");
    let is_public = has_public || (in_interface && !has_non_public);
    if let Some(kind_word) = words.get(mods.len()).map(String::as_str) {
        if matches!(kind_word, "class" | "interface" | "enum" | "record") {
            if let Some(type_name) = words.get(mods.len() + 1) {
                if is_public {
                    names.insert(type_name.clone());
                    if let Some(body) = body {
                        scan_java_scope(body, Some(type_name), kind_word == "interface", names);
                    }
                }
            }
            return;
        }
    }
    if enclosing_type.is_some() && is_public {
        if let Some(member) = extract_jvm_or_cs_member(trimmed, enclosing_type, false) {
            names.insert(member);
        }
    }
}

fn strip_java_annotations(text: &str) -> String {
    let b = text.as_bytes();
    let mut i = 0;
    loop {
        i = skip_ws(b, i);
        if b.get(i) != Some(&b'@') {
            break;
        }
        // Keep `@interface` intact (annotation type declaration).
        if word_at(b, i + 1, "interface") {
            break;
        }
        i += 1;
        while i < b.len() && (is_ident_byte(b[i]) || b[i] == b'.') {
            i += 1;
        }
        let j = skip_ws(b, i);
        if b.get(j) == Some(&b'(') {
            i = skip_balanced(b, j, b'(', b')');
        }
    }
    text[i..].to_string()
}

/// Extract a method, property, event, or field name from a C# or Java member header.
fn extract_jvm_or_cs_member(
    header: &str,
    enclosing_type: Option<&str>,
    is_csharp: bool,
) -> Option<String> {
    if header.contains("operator") {
        let hb = header.as_bytes();
        for idx in 0..hb.len() {
            if word_at(hb, idx, "operator") {
                return None;
            }
        }
    }
    // Cut at `=>` (C# expression-bodied) or `=` (field/const initializer) or `where` constraint.
    let head = header
        .split("=>")
        .next()
        .unwrap_or(header)
        .split('=')
        .next()
        .unwrap_or(header)
        .trim();
    if head.is_empty() {
        return None;
    }
    // Method: identifier right before `(` (skipping optional generic `<T>`).
    if let Some(paren_pos) = head.find('(') {
        let before_paren = head[..paren_pos].trim_end();
        let name = trailing_ident_before_generics(before_paren)?;
        if enclosing_type == Some(name.as_str()) || name == "this" {
            return None;
        }
        if is_csharp && before_paren.ends_with(&format!("~{name}")) {
            return None;
        }
        // Must have a return type before the method name (constructors have only modifiers).
        let before_name = strip_trailing_name_and_generics(before_paren);
        let mod_table = if is_csharp { CSHARP_MODS } else { JAVA_MODS };
        let has_return_type = c_header_words(before_name)
            .iter()
            .any(|w| !mod_table.contains(&w.as_str()));
        if !has_return_type {
            return None;
        }
        return Some(name);
    }
    // Property, event, or field: last identifier in `head` (after modifiers + type).
    if is_csharp && head.contains("this[") {
        return None;
    }
    let words = c_header_words(head);
    let mod_table = if is_csharp { CSHARP_MODS } else { JAVA_MODS };
    let non_mods: Vec<&String> = words
        .iter()
        .filter(|w| !mod_table.contains(&w.as_str()) && *w != "event")
        .collect();
    if non_mods.len() < 2 {
        return None;
    }
    let candidate = non_mods.last()?.as_str();
    if enclosing_type == Some(candidate)
        || matches!(
            candidate,
            "get" | "set" | "init" | "add" | "remove" | "where"
        )
    {
        return None;
    }
    Some(candidate.to_string())
}

fn trailing_ident_before_generics(text: &str) -> Option<String> {
    let b = text.as_bytes();
    let mut end = b.len();
    if end > 0 && b[end - 1] == b'>' {
        let mut depth = 0i32;
        while end > 0 {
            end -= 1;
            if b[end] == b'>' {
                depth += 1;
            } else if b[end] == b'<' {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        while end > 0 && b[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
    }
    let mut start = end;
    while start > 0 && is_ident_byte(b[start - 1]) {
        start -= 1;
    }
    if start < end && is_ident_start(b[start]) {
        Some(text[start..end].to_string())
    } else {
        None
    }
}

fn strip_trailing_name_and_generics(text: &str) -> &str {
    let b = text.as_bytes();
    let mut end = b.len();
    if end > 0 && b[end - 1] == b'>' {
        let mut depth = 0i32;
        while end > 0 {
            end -= 1;
            if b[end] == b'>' {
                depth += 1;
            } else if b[end] == b'<' {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        while end > 0 && b[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
    }
    while end > 0 && is_ident_byte(b[end - 1]) {
        end -= 1;
    }
    text[..end].trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wiki_mentions_symbol_requires_identifier_boundaries() {
        assert!(!wiki_mentions_symbol(
            "This value is hidden in state.",
            "id"
        ));
        assert!(!wiki_mentions_symbol(
            "Uses foobar and barfoo and foo_bar.",
            "foo"
        ));
        assert!(!wiki_mentions_symbol("Keep running the loop.", "run"));
        assert!(wiki_mentions_symbol("Calls `foo` to start.", "foo"));
        assert!(wiki_mentions_symbol("Returns foo() on success.", "foo"));
        assert!(wiki_mentions_symbol("Access via User::id or obj.id.", "id"));
        assert!(wiki_mentions_symbol("foo", "foo"));
        assert!(!wiki_mentions_symbol("anything", ""));
    }

    #[test]
    fn go_extracts_exported_funcs_methods_types_consts_and_vars() {
        let src = r#"
package server

// func CommentedOut() {}
const raw = `func InRawString() {}`

type Server struct {
    Addr string
    hidden int
}

type (
    Handler interface {
        Serve()
    }
    internalCfg struct{}
)

const (
    DefaultPort = 8080
    secretKey   = "x"
    Alpha, Beta = 1, 2
)

var GlobalCount int = 0
var localOnly = 1

func NewServer(addr string) *Server {
    type LocalType struct{}
    return &Server{Addr: addr}
}

func (s *Server) Start() error { return nil }
func (s *Server) stop() {}
func helper() {}
"#;
        assert_eq!(
            go_public_symbols(src),
            vec![
                "Alpha",
                "Beta",
                "DefaultPort",
                "GlobalCount",
                "Handler",
                "NewServer",
                "Server",
                "Start",
            ]
        );
    }

    #[test]
    fn c_extracts_non_static_functions_types_and_typedefs() {
        let src = r#"
#ifndef ENGINE_H
#define ENGINE_H
/* int ghost_fn(void); */
// struct Ghost {};

typedef unsigned long SizeType;
typedef int (*ErrorHandler)(int code);

struct Buffer {
    char *data;
};

typedef struct NodeImpl {
    int value;
} Node;

enum Status {
    OK = 0
};

int init_engine(struct Buffer *buf);
void shutdown_engine(void) {
    int local_var = 0;
}
static int internal_helper(void) { return 1; }
#endif
"#;
        assert_eq!(
            c_public_symbols(src),
            vec![
                "Buffer",
                "ErrorHandler",
                "Node",
                "NodeImpl",
                "SizeType",
                "Status",
                "init_engine",
                "shutdown_engine",
            ]
        );
    }

    #[test]
    fn cpp_respects_namespaces_anonymous_blocks_and_access_specifiers() {
        let src = r#"
#include <string>
namespace {
    void hidden_in_anon() {}
    class AnonClass { public: void nope() {} };
}

namespace core {
    using Handle = int;

    template <typename T>
    T clamp_value(T v) { return v; }

    class Engine {
        int secret_field;
        void private_method() {}
    protected:
        void protected_method() {}
    public:
        Engine() {}
        ~Engine() {}
        void start();
        static Engine create() { return Engine(); }
    private:
        void back_to_private() {}
    };

    struct Config {
        void validate() {}
    private:
        void internal_check() {}
    };

    static void file_local() {}
}

extern "C" {
    void c_abi_entry();
}
"#;
        assert_eq!(
            cpp_public_symbols(src),
            vec![
                "Config",
                "Engine",
                "Handle",
                "c_abi_entry",
                "clamp_value",
                "create",
                "start",
                "validate",
            ]
        );
    }

    #[test]
    fn csharp_extracts_public_types_and_members_skipping_internal_and_private() {
        let src = r#"
using System;

namespace Acme.Core {
    // public class CommentGhost {}
    internal class InternalOnly {
        public void HiddenMethod() {}
    }

    public interface IRunner {
        void Execute();
        string Name { get; }
        private void Helper() {}
    }

    public record JobSpec(string Id);

    [Serializable]
    public class Worker {
        private int _secret;
        internal void InternalStep() {}
        public Worker() {}
        public const int MaxRetries = 3;
        public string Label { get; set; }
        public async Task<bool> RunAsync(string arg) { return true; }
    }
}
"#;
        assert_eq!(
            csharp_public_symbols(src),
            vec![
                "Execute",
                "IRunner",
                "JobSpec",
                "Label",
                "MaxRetries",
                "Name",
                "RunAsync",
                "Worker",
            ]
        );
    }

    #[test]
    fn java_extracts_public_types_interfaces_and_members() {
        let src = r#"
package acme.core;

import java.util.List;

// public class Ghost {}
class PackagePrivate {
    public void notExposed() {}
}

public interface Calculator {
    int compute(int x);
    private int helper() { return 0; }
}

public class Service {
    private int count;
    protected void onHook() {}
    public static final int VERSION = 2;

    public Service() {}

    @Override
    public String process(String input) {
        return input;
    }

    public record Result(int code) {}
}
"#;
        assert_eq!(
            java_public_symbols(src),
            vec![
                "Calculator",
                "Result",
                "Service",
                "VERSION",
                "compute",
                "process",
            ]
        );
    }
}
