//! Hardened HTTP helpers for `wikifier serve` (`WK-P2-5`).
//!
//! Enforces:
//! - Per-process OS-seeded 256-bit CSRF token (`X-Wikifier-Token` or `Authorization: Bearer`).
//! - Loopback-only `Host` validation (DNS rebinding guard) and strict same-origin `Origin`
//!   + `Sec-Fetch-Site` validation on mutating `POST` endpoints.
//! - Confinement and forbidden-segment filtering (`.git`, `.sigillum`, NTFS trailing-dot /
//!   space / backslash / percent-encoded variants, symlinks/junctions, and `serve.token`).

use std::collections::hash_map::RandomState;
use std::collections::BTreeMap;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::Read;
use std::net::TcpStream;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::jsonutil::Json;
use crate::root_guard::{
    canonical_clean, canonical_within_root, is_forbidden_repo_segment, is_symlink_or_junction,
    validate_repo_file,
};

const MAX_HTTP_REQ_BYTES: usize = 64 * 1024;

pub(crate) struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

/// Generates a 64-hex-character (256-bit) per-process token seeded from Rust's OS CSPRNG
/// (`RandomState`), PID, and high-resolution wall clock via SHA-256.
pub(crate) fn generate_token() -> String {
    let mut material = Vec::with_capacity(96);
    for round in 0u64..8 {
        let state = RandomState::new();
        let mut h = state.build_hasher();
        h.write_u64(round);
        material.extend_from_slice(&h.finish().to_le_bytes());
    }
    material.extend_from_slice(&std::process::id().to_le_bytes());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    material.extend_from_slice(&nanos.to_le_bytes());
    crate::velum::crypto::sha256_hex(&material)
}

/// Constant-time string comparison for CSRF / bearer tokens.
pub(crate) fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Reads a bounded HTTP/1.1 request (headers + optional `Content-Length` body up to 64 KiB).
pub(crate) fn read_http_request(sock: &mut TcpStream) -> HttpRequest {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_len: usize = 0;

    while buf.len() < MAX_HTTP_REQ_BYTES {
        let n = match sock.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        let keep = n.min(MAX_HTTP_REQ_BYTES - buf.len());
        buf.extend_from_slice(&chunk[..keep]);
        if header_end.is_none() {
            if let Some(pos) = find_header_end(&buf) {
                header_end = Some(pos);
                let head = String::from_utf8_lossy(&buf[..pos]);
                content_len = parse_content_length(&head).min(MAX_HTTP_REQ_BYTES);
            }
        }
        if let Some(pos) = header_end {
            let body_have = buf.len().saturating_sub(pos + 4);
            if body_have >= content_len {
                break;
            }
        }
    }

    let raw = String::from_utf8_lossy(&buf);
    parse_http_request(&raw)
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_content_length(head: &str) -> usize {
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                return v.trim().parse::<usize>().unwrap_or(0);
            }
        }
    }
    0
}

pub(crate) fn parse_http_request(raw: &str) -> HttpRequest {
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .or_else(|| raw.split_once("\n\n"))
        .unwrap_or((raw, ""));
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    HttpRequest {
        method,
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body: body.to_string(),
    }
}

/// Validates that the `Host` header (when present) names a loopback host only, preventing
/// DNS-rebinding attacks against the local server.
pub(crate) fn validate_loopback_host(req: &HttpRequest, bound_port: u16) -> Result<(), String> {
    let Some(host) = req.headers.get("host") else {
        return Ok(());
    };
    let lower = host.trim().to_ascii_lowercase();
    let allowed = [
        "127.0.0.1".to_string(),
        format!("127.0.0.1:{bound_port}"),
        "localhost".to_string(),
        format!("localhost:{bound_port}"),
        "[::1]".to_string(),
        format!("[::1]:{bound_port}"),
    ];
    if allowed.iter().any(|h| h == &lower) {
        Ok(())
    } else {
        Err(format!("forbidden Host header: {host}"))
    }
}

/// Gates mutating `POST` endpoints (`/__wikifier/shutdown`, `/__wikifier/run`) behind:
/// 1. Loopback `Host` header validation.
/// 2. Strict same-origin `Origin` & `Sec-Fetch-Site` check (blocking cross-site CSRF).
/// 3. Per-process random token via `X-Wikifier-Token` or `Authorization: Bearer <token>`.
pub(crate) fn validate_mutating_post(
    req: &HttpRequest,
    expected_token: &str,
    bound_port: u16,
) -> Result<(), String> {
    validate_loopback_host(req, bound_port)?;
    if let Some(origin) = req.headers.get("origin") {
        let lower = origin.trim().to_ascii_lowercase();
        let allowed_origins = [
            format!("http://127.0.0.1:{bound_port}"),
            format!("http://localhost:{bound_port}"),
            format!("http://[::1]:{bound_port}"),
        ];
        if !allowed_origins.iter().any(|o| o == &lower) {
            return Err(format!("cross-origin request refused: Origin={origin}"));
        }
    }
    if let Some(site) = req.headers.get("sec-fetch-site") {
        let s = site.trim().to_ascii_lowercase();
        if s != "same-origin" && s != "none" {
            return Err(format!("cross-site request refused: Sec-Fetch-Site={site}"));
        }
    }
    let provided = req
        .headers
        .get("x-wikifier-token")
        .map(String::as_str)
        .or_else(|| {
            req.headers.get("authorization").and_then(|v| {
                v.strip_prefix("Bearer ")
                    .or_else(|| v.strip_prefix("bearer "))
            })
        })
        .unwrap_or("");
    if provided.is_empty() || !ct_eq(provided.trim(), expected_token) {
        return Err("missing or invalid X-Wikifier-Token / Bearer token".into());
    }
    Ok(())
}

/// Injects `<meta name="wikifier-token" content="...">` into the served dashboard HTML so
/// same-origin dashboard actions can authenticate mutating `POST` calls.
pub(crate) fn inject_token_meta(html: &str, token: &str) -> String {
    let tag = format!("<meta name=\"wikifier-token\" content=\"{token}\">");
    if let Some(pos) = html.find("<head>") {
        let at = pos + "<head>".len();
        let mut out = String::with_capacity(html.len() + tag.len() + 1);
        out.push_str(&html[..at]);
        out.push_str(&tag);
        out.push_str(&html[at..]);
        out
    } else {
        format!("{tag}{html}")
    }
}

/// Percent-decodes URL path or query strings cleanly.
pub(crate) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&text[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_serve_secret_segment(seg: &str) -> bool {
    let norm = seg
        .split(':')
        .next()
        .unwrap_or(seg)
        .trim_end_matches(['.', ' ']);
    norm.eq_ignore_ascii_case("serve.token")
}

fn has_blocked_segment(path: &str) -> bool {
    path.split(['/', '\\'])
        .any(|seg| is_forbidden_repo_segment(seg) || is_serve_secret_segment(seg))
}

fn err_json(error_type: &str, msg: impl Into<String>) -> String {
    Json::obj(vec![
        ("success", Json::Bool(false)),
        ("error", Json::String(msg.into())),
        ("error_type", Json::String(error_type.into())),
    ])
    .to_string()
}

/// Reads a repository file safely for `wikifier serve`, blocking traversal, symlinks /
/// junctions, `.git` / `.sigillum` (and NTFS trailing-dot/backslash/percent-encoded
/// variants), and `serve.token`.
pub(crate) fn read_safe_repo_file(
    root: &Path,
    raw_rel: &str,
) -> (&'static str, &'static str, String) {
    let trimmed = raw_rel.trim();
    if trimmed.is_empty() {
        return (
            "400 Bad Request",
            "application/json",
            err_json("PathError", "missing path"),
        );
    }
    let decoded = percent_decode(trimmed);
    if has_blocked_segment(trimmed) || has_blocked_segment(&decoded) {
        return (
            "403 Forbidden",
            "application/json",
            err_json(
                "ForbiddenPath",
                format!("access to path refused: {trimmed}"),
            ),
        );
    }
    let rel = match validate_repo_file(root, &decoded) {
        Ok(r) if !r.is_empty() => r,
        Ok(_) => {
            return (
                "400 Bad Request",
                "application/json",
                err_json("PathError", "missing path"),
            );
        }
        Err(msg) => {
            let status = if msg.contains(".git") || msg.contains(".sigillum") {
                "403 Forbidden"
            } else {
                "400 Bad Request"
            };
            return (status, "application/json", err_json("PathError", msg));
        }
    };
    if has_blocked_segment(&rel) {
        return (
            "403 Forbidden",
            "application/json",
            err_json("ForbiddenPath", format!("access to path refused: {rel}")),
        );
    }
    let path = root.join(&rel);
    if is_symlink_or_junction(&path, None) {
        return (
            "403 Forbidden",
            "application/json",
            err_json("PathError", "symlink or junction refused"),
        );
    }
    let canon_root = canonical_clean(root);
    let Some(canon) = canonical_within_root(&canon_root, &path) else {
        if !path.exists() {
            return (
                "404 Not Found",
                "application/json",
                err_json("FileNotFound", format!("file does not exist: {rel}")),
            );
        }
        return (
            "403 Forbidden",
            "application/json",
            err_json("PathError", "path escapes project root"),
        );
    };
    if let Ok(canon_rel) = canon.strip_prefix(&canon_root) {
        if canon_rel.components().any(|c| {
            let s = c.as_os_str().to_string_lossy();
            is_forbidden_repo_segment(&s) || is_serve_secret_segment(&s)
        }) {
            return (
                "403 Forbidden",
                "application/json",
                err_json("ForbiddenPath", "forbidden target path"),
            );
        }
    }
    match fs::read_to_string(&canon) {
        Ok(text) => ("200 OK", "text/plain; charset=utf-8", text),
        Err(err) => (
            "404 Not Found",
            "application/json",
            err_json("FileNotFound", err.to_string()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_csrf_token_and_origin_headers() {
        let token = generate_token();
        assert_eq!(token.len(), 64);

        let no_tok = parse_http_request(
            "POST /__wikifier/shutdown HTTP/1.1\r\nHost: 127.0.0.1:8787\r\n\r\n",
        );
        assert!(validate_mutating_post(&no_tok, &token, 8787).is_err());

        let bad_origin = parse_http_request(&format!(
            "POST /__wikifier/shutdown HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nOrigin: https://evil.test\r\nX-Wikifier-Token: {token}\r\n\r\n"
        ));
        assert!(validate_mutating_post(&bad_origin, &token, 8787).is_err());

        let ok = parse_http_request(&format!(
            "POST /__wikifier/shutdown HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nOrigin: http://127.0.0.1:8787\r\nX-Wikifier-Token: {token}\r\n\r\n"
        ));
        assert!(validate_mutating_post(&ok, &token, 8787).is_ok());

        let ok_bearer = parse_http_request(&format!(
            "POST /__wikifier/run HTTP/1.1\r\nHost: localhost:8787\r\nAuthorization: Bearer {token}\r\n\r\n"
        ));
        assert!(validate_mutating_post(&ok_bearer, &token, 8787).is_ok());
    }
}
