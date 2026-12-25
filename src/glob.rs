//! Linear-time wildcard and path-glob matchers (zero regex, zero exponential backtracking).
//!
//! Replaces recursive `*` / `**` matchers that exhibit $O(2^n)$ ReDoS blowup on patterns
//! such as `*a*a*a*...*a*x`. Runs in worst-case $O(|p| \cdot |t|)$ time and $O(1)$ stack.

/// Matches `text` against a glob `pattern` supporting `*` (zero or more characters)
/// and `?` (any single character) in $O(|p| \cdot |t|)$ time without recursion.
pub(crate) fn wildcard_match(pattern: &str, text: &str) -> bool {
    if pattern.is_ascii() && text.is_ascii() {
        return match_slice(pattern.as_bytes(), text.as_bytes(), b'*', b'?');
    }
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    match_slice(&pat, &txt, '*', '?')
}

fn match_slice<T: PartialEq>(pat: &[T], text: &[T], star: T, qmark: T) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut match_ti = 0usize;

    while ti < text.len() {
        if pi < pat.len() && (pat[pi] == qmark || pat[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == star {
            star_pi = Some(pi);
            match_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }

    while pi < pat.len() && pat[pi] == star {
        pi += 1;
    }
    pi == pat.len()
}

/// Matches a slash-separated `path` against a Cargo-style glob `pattern` supporting `**`
/// (zero or more path segments) plus per-segment `*` / `?` wildcards in polynomial time.
pub(crate) fn path_glob_match(pattern: &str, path: &str) -> bool {
    let pat: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
    let segs: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();

    let (mut pi, mut si) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut match_si = 0usize;

    while si < segs.len() {
        if pi < pat.len() && pat[pi] == "**" {
            star_pi = Some(pi);
            match_si = si;
            pi += 1;
        } else if pi < pat.len() && wildcard_match(pat[pi], segs[si]) {
            pi += 1;
            si += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            match_si += 1;
            si = match_si;
        } else {
            return false;
        }
    }

    while pi < pat.len() && pat[pi] == "**" {
        pi += 1;
    }
    pi == pat.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_match_handles_basic_and_adversarial_redos_patterns() {
        assert!(wildcard_match("src/*.rs", "src/lib.rs"));
        assert!(wildcard_match("src/?.rs", "src/a.rs"));
        assert!(!wildcard_match("src/?.rs", "src/ab.rs"));
        assert!(wildcard_match("***", ""));
        assert!(wildcard_match("*🦀*", "hi🦀ok"));
        assert!(wildcard_match("?🦀?", "a🦀b"));

        let redos_pat = format!("{}*x", "*a".repeat(32));
        let redos_txt = format!("src/{}.rs", "a".repeat(64));
        let start = std::time::Instant::now();
        assert!(!wildcard_match(&redos_pat, &redos_txt));
        assert!(
            start.elapsed() < std::time::Duration::from_millis(50),
            "wildcard_match must run in linear time, took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn path_glob_match_handles_double_star_and_adversarial_patterns() {
        assert!(path_glob_match("crates/*/src", "crates/core/src"));
        assert!(path_glob_match("crates/**/src", "crates/a/b/c/src"));
        assert!(path_glob_match("crates/**/src", "crates/src"));
        assert!(!path_glob_match("crates/**/src", "crates/a/b/lib"));

        let redos_pat = format!("{}/x", "**/a".repeat(20));
        let redos_path = format!("{}/y", "a/".repeat(40));
        let start = std::time::Instant::now();
        assert!(!path_glob_match(&redos_pat, &redos_path));
        assert!(
            start.elapsed() < std::time::Duration::from_millis(50),
            "path_glob_match took {:?}",
            start.elapsed()
        );
    }
}
