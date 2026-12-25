//! Embedded URL credential scanner backing [`crate::redact`] (`MR2-L-6`).
//!
//! Detects `scheme://user:pass@host` across common URI schemes including
//! JSON/hex/shell-escaped `@` (`\u0040`, `\x40`, `\@`) and `:` (`\u003a`,
//! `\x3a`, `\:`) while skipping obvious environment templates and exact
//! `[REDACTED:url_credentials]` sentinels.

use crate::redact_pem::{hex_nibble, parse_u16_hex, starts_with_ci};

fn parse_escaped_code_unit(bytes: &[u8], k: usize, limit: usize) -> Option<(u16, usize)> {
    if k + 4 <= limit && bytes[k] == b'\\' && matches!(bytes[k + 1], b'x' | b'X') {
        let val =
            (u16::from(hex_nibble(bytes[k + 2])?) << 4) | u16::from(hex_nibble(bytes[k + 3])?);
        return Some((val, 4));
    }
    if k + 6 <= limit && bytes[k] == b'\\' && bytes[k + 1] == b'u' {
        return parse_u16_hex(bytes, k + 2).map(|val| (val, 6));
    }
    None
}

fn find_userinfo_colon(userinfo: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0usize;
    while i < userinfo.len() {
        if userinfo[i] == b':' {
            return Some((i, i + 1));
        }
        if userinfo[i] == b'\\' {
            if let Some((0x003a, esc_len)) = parse_escaped_code_unit(userinfo, i, userinfo.len()) {
                return Some((i, i + esc_len));
            }
            if i + 1 < userinfo.len() && userinfo[i + 1] == b':' {
                return Some((i, i + 2));
            }
        }
        i += 1;
    }
    None
}

fn record_at(
    bytes: &[u8],
    at_start: usize,
    host_start: usize,
    last_at: &mut Option<(usize, usize)>,
    best_at: &mut Option<(usize, usize)>,
) {
    if let Some((prev_at, prev_host)) = *last_at {
        if let Some(host_end) = valid_host_end(bytes, prev_host, at_start) {
            *best_at = Some((prev_at, host_end));
        }
    }
    *last_at = Some((at_start, host_start));
}

/// Match embedded URL credentials (`scheme://user:pass@host`) including
/// `\u0040`/`\x40`/`\@` and `\u003a`/`\x3a`/`\:` escapes.
pub(crate) fn match_url_credentials(
    bytes: &[u8],
    i: usize,
    limit: usize,
) -> Option<(usize, usize, &'static str, usize)> {
    if i > 0 && bytes[i - 1].is_ascii_alphanumeric() {
        return None;
    }
    let scheme_len = url_scheme_len(&bytes[i..limit]);
    if scheme_len == 0 {
        return None;
    }
    let auth_start = i + scheme_len;
    let mut k = auth_start;
    let mut last_at: Option<(usize, usize)> = None;
    let mut best_at: Option<(usize, usize)> = None;
    let mut saw_colon = false;

    while k < limit {
        let b = bytes[k];
        if b == b'\\' {
            if let Some((code, esc_len)) = parse_escaped_code_unit(bytes, k, limit) {
                if code <= 0x0020 || code == 0x007f {
                    break;
                }
                if code == 0x003a {
                    saw_colon = true;
                    k += esc_len;
                    continue;
                }
                if code == 0x0040 {
                    record_at(bytes, k, k + esc_len, &mut last_at, &mut best_at);
                    k += esc_len;
                    continue;
                }
                let ends_auth = matches!(code, 0x002f | 0x003f | 0x0023 | 0x0022 | 0x0027 | 0x0060);
                if !saw_colon && ends_auth {
                    break;
                }
                if let Some((_, hs)) = last_at {
                    let host = &bytes[hs..k];
                    if (ends_auth && is_valid_host(host)) || is_likely_host(host, b'\\') {
                        break;
                    }
                }
                k += esc_len;
                continue;
            }
            if last_at.is_some_and(|(_, hs)| is_valid_host(&bytes[hs..k])) {
                break;
            }
            if k + 1 < limit {
                let next = bytes[k + 1];
                if next == b':' {
                    saw_colon = true;
                    k += 2;
                    continue;
                }
                if next == b'@' {
                    record_at(bytes, k, k + 2, &mut last_at, &mut best_at);
                    k += 2;
                    continue;
                }
                if matches!(next, b'\\' | b'"' | b'/') || (saw_colon && next.is_ascii_punctuation())
                {
                    k += 2;
                    continue;
                }
            }
            break;
        }
        if matches!(b, b'<' | b'>' | b'{' | b'}' | b'(' | b')' | b',' | b';') {
            if !saw_colon || last_at.is_some_and(|(_, hs)| is_likely_host(&bytes[hs..k], b)) {
                break;
            }
            k += 1;
            continue;
        }
        if matches!(b, b'/' | b'?' | b'#' | b'"' | b'\'' | b'`') || b.is_ascii_whitespace() {
            break;
        }
        if b == b':' {
            saw_colon = true;
        } else if b == b'@' {
            record_at(bytes, k, k + 1, &mut last_at, &mut best_at);
        }
        k += 1;
    }

    let (at_pos, auth_end) = last_at
        .and_then(|(at, hs)| valid_host_end(bytes, hs, k).map(|e| (at, e)))
        .or(best_at)?;
    let userinfo = &bytes[auth_start..at_pos];
    if userinfo == b"[REDACTED:url_credentials]" {
        return None;
    }
    let (colon_rel, pass_rel) = find_userinfo_colon(userinfo)?;
    let user = &userinfo[..colon_rel];
    let pass = &userinfo[pass_rel..];
    if user.is_empty() || pass.is_empty() || is_url_placeholder(pass) {
        return None;
    }
    Some((auth_start, at_pos, "[REDACTED:url_credentials]", auth_end))
}

fn url_scheme_len(s: &[u8]) -> usize {
    if s.len() < 5 {
        return 0;
    }
    let list: &[&[u8]] = match s[0].to_ascii_lowercase() {
        b'h' => &[b"https://", b"http://"],
        b'p' => &[b"postgresql://", b"postgres://"],
        b'm' => &[b"mongodb+srv://", b"mongodb://", b"mysql://"],
        b'r' => &[b"rediss://", b"redis://"],
        b'a' => &[b"amqps://", b"amqp://"],
        b'f' => &[b"ftps://", b"ftp://"],
        b's' => &[b"smtps://", b"sftp://", b"smtp://", b"ssh://"],
        b'w' => &[b"wss://", b"ws://"],
        b'l' => &[b"ldaps://", b"ldap://"],
        _ => return 0,
    };
    for &p in list {
        if starts_with_ci(s, p) {
            return p.len();
        }
    }
    0
}

fn is_valid_host(host: &[u8]) -> bool {
    !host.is_empty()
        && host.iter().any(|&b| b.is_ascii_alphanumeric() || b == b'[')
        && host.iter().all(|&b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']' | b'_' | b'%')
        })
}

fn valid_host_end(bytes: &[u8], host_start: usize, scan_end: usize) -> Option<usize> {
    let raw = &bytes[host_start..scan_end];
    let len = raw
        .iter()
        .position(|&b| {
            matches!(
                b,
                b'<' | b'>' | b'{' | b'}' | b'\\' | b'(' | b')' | b',' | b';'
            )
        })
        .unwrap_or(raw.len());
    is_valid_host(&raw[..len]).then_some(host_start + len)
}

fn is_likely_host(host: &[u8], delim: u8) -> bool {
    if !is_valid_host(host) {
        return false;
    }
    if host.contains(&b'.')
        || host.starts_with(b"[")
        || host.eq_ignore_ascii_case(b"localhost")
        || matches!(delim, b'>' | b'}')
    {
        return true;
    }
    host.iter()
        .rposition(|&b| b == b':')
        .is_some_and(|c| !host[c + 1..].is_empty() && host[c + 1..].iter().all(u8::is_ascii_digit))
}

fn is_url_placeholder(pass: &[u8]) -> bool {
    if pass.iter().all(|&b| b == b'*') || pass == b"[REDACTED:url_credentials]" {
        return true;
    }
    if pass.starts_with(b"${") && pass.ends_with(b"}") && pass.len() > 3 {
        return pass[2..pass.len() - 1]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_');
    }
    if pass.starts_with(b"$") && pass.len() > 1 {
        return pass[1].is_ascii_uppercase()
            && pass[1..]
                .iter()
                .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
    }
    let Some(inner) = pass.strip_prefix(b"<").and_then(|s| s.strip_suffix(b">")) else {
        return false;
    };
    if inner.is_empty()
        || !inner
            .iter()
            .all(|&b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'-' | b' '))
    {
        return false;
    }
    let lower = String::from_utf8_lossy(inner).to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "password" | "pass" | "passwd" | "pwd" | "secret" | "token" | "key" | "placeholder"
    ) || lower.starts_with("your_")
        || lower.ends_with("_pass")
        || lower.ends_with("_password")
        || lower.ends_with("_secret")
}
