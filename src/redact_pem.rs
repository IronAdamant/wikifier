//! Linear-time PEM private key block scanner backing [`crate::redact`] (`MR2-L-6`).
//!
//! Detects complete, JSON-escaped (`\n`, `\r`, `\u000a`, `\\n`), armor-headered,
//! truncated-body, and truncated-footer PEM private key blocks in O(N) while
//! stopping cleanly before unescaped `"` or non-base64 prose.

const PEM_BEGIN: &[u8] = b"-----BEGIN ";
const PEM_END: &[u8] = b"-----END ";
const PEM_DASHES: &[u8] = b"-----";
const MAX_PEM_LABEL: usize = 64;

const ARMOR_HEADERS: &[&[u8]] = &[
    b"Proc-Type:",
    b"DEK-Info:",
    b"Version:",
    b"Comment:",
    b"Charset:",
    b"Hash:",
];

/// Pass 1: linear-time PEM private key block scanner over an invisible-stripped view.
pub(crate) fn scan_pem_spans(clean: &str) -> Vec<(usize, usize, &'static str)> {
    let bytes = clean.as_bytes();
    let len = bytes.len();
    let mut spans = Vec::new();
    let mut i = 0usize;

    while i < len {
        let Some(rel) = bytes[i..].iter().position(|&b| b == b'-') else {
            break;
        };
        i += rel;
        if let Some((label, header_end)) = parse_pem_header(bytes, i) {
            let mut j = header_end;
            let mut body_end = header_end;
            let mut in_body = true;
            let mut matched_end: Option<usize> = None;
            let mut next_begin: Option<usize> = None;

            while j < len {
                if bytes[j] == b'-' {
                    if let Some(end_after) = match_pem_end(bytes, j, label) {
                        matched_end = Some(end_after);
                        break;
                    }
                    if in_body {
                        if let Some(partial_end) = match_truncated_pem_end(bytes, j, label) {
                            body_end = partial_end;
                            in_body = false;
                            j = partial_end;
                            continue;
                        }
                    }
                    if parse_pem_header(bytes, j).is_some() {
                        next_begin = Some(j);
                        break;
                    }
                }
                if in_body {
                    match scan_pem_body_line(bytes, j, j > header_end) {
                        PemLine::Continue(line_end) => {
                            body_end = body_end.max(trim_trailing_crlf(bytes, line_end));
                            j = line_end;
                            continue;
                        }
                        PemLine::Terminal(end_pos) => {
                            body_end = body_end.max(end_pos);
                            in_body = false;
                            j = end_pos;
                            continue;
                        }
                        PemLine::NotBody => {
                            in_body = false;
                        }
                    }
                }
                j += 1;
            }

            if let Some(end_pos) = matched_end {
                spans.push((i, end_pos, "[REDACTED:pem_private_key]"));
                i = end_pos;
                continue;
            }
            if let Some(nb) = next_begin {
                spans.push((i, body_end.max(header_end), "[REDACTED:pem_private_key]"));
                i = nb;
                continue;
            }
            spans.push((i, body_end.max(header_end), "[REDACTED:pem_private_key]"));
            break;
        }
        i += 1;
    }
    spans
}

pub(crate) fn starts_with_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && hay[..needle.len()].eq_ignore_ascii_case(needle)
}

pub(crate) fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn parse_u16_hex(bytes: &[u8], pos: usize) -> Option<u16> {
    if pos + 4 > bytes.len() {
        return None;
    }
    let mut val = 0u16;
    for &b in &bytes[pos..pos + 4] {
        val = (val << 4) | u16::from(hex_nibble(b)?);
    }
    Some(val)
}

fn contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

fn parse_pem_header(bytes: &[u8], pos: usize) -> Option<(&[u8], usize)> {
    if !starts_with_ci(&bytes[pos..], PEM_BEGIN) {
        return None;
    }
    let label_start = pos + PEM_BEGIN.len();
    let max_end = bytes.len().min(label_start + MAX_PEM_LABEL);
    let mut k = label_start;
    while k < max_end {
        let b = bytes[k];
        if b == b'-' {
            if bytes[k..].starts_with(PEM_DASHES) {
                let label = &bytes[label_start..k];
                return contains_ci(label, b"PRIVATE KEY").then_some((label, k + PEM_DASHES.len()));
            }
            if k > label_start
                && k + 1 < max_end
                && bytes[k - 1].is_ascii_alphanumeric()
                && bytes[k + 1].is_ascii_alphanumeric()
            {
                k += 1;
                continue;
            }
            return None;
        }
        if !(b.is_ascii_alphanumeric() || b == b' ') {
            return None;
        }
        k += 1;
    }
    None
}

fn match_pem_end(bytes: &[u8], pos: usize, label: &[u8]) -> Option<usize> {
    if !starts_with_ci(&bytes[pos..], PEM_END) {
        return None;
    }
    let after_pfx = pos + PEM_END.len();
    let after_lbl = after_pfx + label.len();
    if after_lbl + PEM_DASHES.len() > bytes.len() {
        return None;
    }
    if bytes[after_pfx..after_lbl].eq_ignore_ascii_case(label)
        && &bytes[after_lbl..after_lbl + PEM_DASHES.len()] == PEM_DASHES
    {
        Some(after_lbl + PEM_DASHES.len())
    } else {
        None
    }
}

/// Absorb a truncated footer line such as `-----END OPENSSH` immediately after a PEM body.
fn match_truncated_pem_end(bytes: &[u8], pos: usize, label: &[u8]) -> Option<usize> {
    if !starts_with_ci(&bytes[pos..], PEM_END) {
        return None;
    }
    let rest_start = pos + PEM_END.len();
    let mut k = rest_start;
    let max_end = bytes.len().min(rest_start + label.len() + PEM_DASHES.len());
    while k < max_end && (bytes[k].is_ascii_alphanumeric() || matches!(bytes[k], b' ' | b'-')) {
        k += 1;
    }
    let frag = &bytes[rest_start..k];
    if frag.is_empty() {
        return None;
    }
    let mut full = Vec::with_capacity(label.len() + PEM_DASHES.len());
    full.extend_from_slice(label);
    full.extend_from_slice(PEM_DASHES);
    if frag.len() <= full.len() && full[..frag.len()].eq_ignore_ascii_case(frag) {
        Some(k)
    } else {
        None
    }
}

fn trim_trailing_crlf(bytes: &[u8], mut end: usize) -> usize {
    while end > 0 && matches!(bytes[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    end
}

enum PemLine {
    Continue(usize),
    Terminal(usize),
    NotBody,
}

fn starts_with_escaped_quote(rest: &[u8]) -> bool {
    let mut p = 0usize;
    while p < rest.len() && rest[p] == b'\\' {
        p += 1;
    }
    p > 0 && p < rest.len() && matches!(rest[p], b'"' | b'\'')
}

fn is_pem_terminal(bytes: &[u8], pos: usize) -> bool {
    let rest = &bytes[pos..];
    rest.is_empty()
        || matches!(
            rest[0],
            b'"' | b'\'' | b'`' | b'}' | b']' | b')' | b',' | b';' | b'<'
        )
        || starts_with_escaped_quote(rest)
        || starts_with_ci(rest, PEM_END)
        || starts_with_ci(rest, PEM_BEGIN)
}

fn escaped_pem_seq(bytes: &[u8], pos: usize) -> Option<(usize, bool, bool)> {
    if pos >= bytes.len() || bytes[pos] != b'\\' {
        return None;
    }
    let mut p = pos;
    while p < bytes.len() && bytes[p] == b'\\' {
        p += 1;
    }
    if p >= bytes.len() {
        return None;
    }
    match bytes[p] {
        b'n' | b'r' => Some((p + 1 - pos, true, false)),
        b't' => Some((p + 1 - pos, false, false)),
        b'/' => Some((p + 1 - pos, false, true)),
        b'u' => match parse_u16_hex(bytes, p + 1)? {
            0x000a | 0x000d => Some((p + 5 - pos, true, false)),
            0x0009 | 0x0020 => Some((p + 5 - pos, false, false)),
            _ => None,
        },
        _ => None,
    }
}

fn scan_pem_body_line(bytes: &[u8], start: usize, after_nl: bool) -> PemLine {
    let len = bytes.len();
    let mut k = start;
    while k < len && matches!(bytes[k], b' ' | b'\t') {
        k += 1;
    }
    let had_indent = k > start;
    if k >= len {
        return PemLine::Continue(len);
    }
    if matches!(bytes[k], b'\r' | b'\n') {
        if bytes[k] == b'\r' && k + 1 < len && bytes[k + 1] == b'\n' {
            k += 1;
        }
        return PemLine::Continue(k + 1);
    }
    if ARMOR_HEADERS.iter().any(|h| starts_with_ci(&bytes[k..], h)) {
        while k < len && bytes[k] != b'\n' {
            if bytes[k] == b'-'
                && (starts_with_ci(&bytes[k..], PEM_BEGIN) || starts_with_ci(&bytes[k..], PEM_END))
            {
                return PemLine::NotBody;
            }
            k += 1;
        }
        return PemLine::Continue((k + 1).min(len));
    }

    let mut has_b64 = false;
    let mut saw_esc_nl = false;
    let mut at_line_start = true;
    let mut last_end = k;
    while k < len {
        let b = bytes[k];
        if b == b'\\' {
            if let Some((esc_len, is_nl, is_slash)) = escaped_pem_seq(bytes, k) {
                if is_nl {
                    saw_esc_nl = true;
                    at_line_start = true;
                } else if is_slash {
                    has_b64 = true;
                    at_line_start = false;
                    last_end = k + esc_len;
                } else if !saw_esc_nl && !at_line_start {
                    break;
                }
                k += esc_len;
                continue;
            }
            break;
        }
        if matches!(b, b' ' | b'\t') && saw_esc_nl && at_line_start {
            k += 1;
            continue;
        }
        if saw_esc_nl
            && at_line_start
            && ARMOR_HEADERS.iter().any(|h| starts_with_ci(&bytes[k..], h))
        {
            while k < len && !matches!(bytes[k], b'\n' | b'\r' | b'"' | b'\'' | b'`') {
                if bytes[k] == b'\\'
                    && (escaped_pem_seq(bytes, k).is_some_and(|(_, nl, _)| nl)
                        || starts_with_escaped_quote(&bytes[k..]))
                {
                    break;
                }
                if bytes[k] == b'-'
                    && (starts_with_ci(&bytes[k..], PEM_BEGIN)
                        || starts_with_ci(&bytes[k..], PEM_END))
                {
                    break;
                }
                k += 1;
            }
            last_end = k;
            at_line_start = false;
            continue;
        }
        if b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=') {
            has_b64 = true;
            at_line_start = false;
            k += 1;
            last_end = k;
            continue;
        }
        break;
    }

    let mut trail = k;
    while trail < len && matches!(bytes[trail], b' ' | b'\t') {
        trail += 1;
    }
    if !has_b64 || (!after_nl && !saw_esc_nl && had_indent) {
        return PemLine::NotBody;
    }
    if trail >= len {
        return PemLine::Continue(len);
    }
    if matches!(bytes[trail], b'\r' | b'\n') {
        if bytes[trail] == b'\r' && trail + 1 < len && bytes[trail + 1] == b'\n' {
            trail += 1;
        }
        return PemLine::Continue(trail + 1);
    }
    if is_pem_terminal(bytes, trail) {
        return PemLine::Terminal(last_end);
    }
    PemLine::NotBody
}
