//! JSON subset for our own shapes, `package.json`, and comment-stripped tsconfig.

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

impl Json {
    pub fn obj(pairs: Vec<(&str, Json)>) -> Json {
        let mut m = BTreeMap::new();
        for (k, v) in pairs {
            m.insert(k.to_string(), v);
        }
        Json::Object(m)
    }

    pub fn from_pairs(pairs: Vec<(String, Json)>) -> Json {
        Json::Object(pairs.into_iter().collect())
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(m) => m.get(key),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&BTreeMap<String, Json>> {
        match self {
            Json::Object(m) => Some(m),
            _ => None,
        }
    }

    pub fn insert(&mut self, key: &str, value: Json) {
        if let Json::Object(m) = self {
            m.insert(key.to_string(), value);
        }
    }
}

impl std::fmt::Display for Json {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Json::Null => write!(f, "null"),
            Json::Bool(true) => write!(f, "true"),
            Json::Bool(false) => write!(f, "false"),
            Json::Int(n) => write!(f, "{n}"),
            Json::Float(n) => {
                if n.is_finite() {
                    let s = format!("{n}");
                    if s.contains('.') || s.contains('e') || s.contains('E') {
                        write!(f, "{s}")
                    } else {
                        write!(f, "{s}.0")
                    }
                } else {
                    write!(f, "null")
                }
            }
            Json::String(s) => write!(f, "\"{}\"", escape(s)),
            Json::Array(a) => {
                write!(f, "[")?;
                for (i, v) in a.iter().enumerate() {
                    if i > 0 {
                        write!(f, ",")?;
                    }
                    write!(f, "{v}")?;
                }
                write!(f, "]")
            }
            Json::Object(m) => {
                write!(f, "{{")?;
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        write!(f, ",")?;
                    }
                    write!(f, "\"{}\":{v}", escape(k))?;
                }
                write!(f, "}}")
            }
        }
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Maximum JSON nesting depth allowed during parsing (prevents stack overflow).
pub const MAX_JSON_DEPTH: usize = crate::velum::json::MAX_NESTING_DEPTH;

pub fn parse(input: &str) -> Result<Json, String> {
    let val = crate::velum::json::JsonValue::parse(input).map_err(|e| e.to_string())?;
    Ok(from_velum(val))
}

fn from_velum(value: crate::velum::json::JsonValue) -> Json {
    match value {
        crate::velum::json::JsonValue::Null => Json::Null,
        crate::velum::json::JsonValue::Bool(b) => Json::Bool(b),
        crate::velum::json::JsonValue::Int(n) => Json::Int(n),
        crate::velum::json::JsonValue::Float(f) => Json::Float(f),
        crate::velum::json::JsonValue::Str(s) => Json::String(s),
        crate::velum::json::JsonValue::Array(items) => {
            Json::Array(items.into_iter().map(from_velum).collect())
        }
        crate::velum::json::JsonValue::Object(entries) => Json::from_pairs(
            entries
                .into_iter()
                .map(|(k, v)| (k, from_velum(v)))
                .collect(),
        ),
    }
}

/// Drop `//` and `/* */` comments that sit outside strings, then parse.
pub fn parse_jsonc(input: &str) -> Result<Json, String> {
    parse(&strip_json_comments(input))
}

pub fn strip_json_comments(input: &str) -> String {
    let b = input.as_bytes();
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'"' {
            let start = i;
            i += 1;
            while i < b.len() {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 2;
                    continue;
                }
                if b[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            i += 2;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
