//! Strict RFC 8259 JSON parser implementation used by `super::json`.

use std::collections::HashMap;

use super::json::{JsonError, JsonValue, MAX_NESTING_DEPTH};

pub(super) fn parse_json(input: &str) -> Result<JsonValue, JsonError> {
    let mut parser = Parser::new(input);
    parser.skip_ws();
    let value = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(JsonError::new(
            "trailing characters after JSON value",
            parser.pos,
        ));
    }
    Ok(value)
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            match b {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        let Some(b) = self.peek() else {
            return Err(JsonError::new("unexpected end of input", self.pos));
        };
        match b {
            b'n' => self.parse_literal(b"null", JsonValue::Null),
            b't' => self.parse_literal(b"true", JsonValue::Bool(true)),
            b'f' => self.parse_literal(b"false", JsonValue::Bool(false)),
            b'"' => self.parse_string().map(JsonValue::Str),
            b'[' => self.parse_array(depth),
            b'{' => self.parse_object(depth),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(JsonError::new(
                format!("unexpected byte 0x{b:02x}"),
                self.pos,
            )),
        }
    }

    fn parse_literal(&mut self, expected: &[u8], val: JsonValue) -> Result<JsonValue, JsonError> {
        let start = self.pos;
        if self.bytes.len().saturating_sub(self.pos) >= expected.len()
            && &self.bytes[self.pos..self.pos + expected.len()] == expected
        {
            self.pos += expected.len();
            Ok(val)
        } else {
            Err(JsonError::new("invalid literal", start))
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        let start = self.pos;
        if depth >= MAX_NESTING_DEPTH {
            return Err(JsonError::new("maximum nesting depth exceeded", start));
        }
        self.pos += 1; // consume '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let item = self.parse_value(depth + 1)?;
            items.push(item);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                Some(_) => {
                    return Err(JsonError::new("expected ',' or ']' in array", self.pos));
                }
                None => {
                    return Err(JsonError::new("unterminated array", start));
                }
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        let start = self.pos;
        if depth >= MAX_NESTING_DEPTH {
            return Err(JsonError::new("maximum nesting depth exceeded", start));
        }
        self.pos += 1; // consume '{'
        self.skip_ws();
        let mut entries: Vec<(String, JsonValue)> = Vec::new();
        let mut index_map: HashMap<String, usize> = HashMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            if self.peek() != Some(b'"') {
                return Err(JsonError::new("expected string key in object", self.pos));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(JsonError::new("expected ':' after object key", self.pos));
            }
            self.pos += 1;
            self.skip_ws();
            let val = self.parse_value(depth + 1)?;
            if let Some(&idx) = index_map.get(&key) {
                entries[idx].1 = val;
            } else {
                index_map.insert(key.clone(), entries.len());
                entries.push((key, val));
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(entries));
                }
                Some(_) => {
                    return Err(JsonError::new("expected ',' or '}' in object", self.pos));
                }
                None => {
                    return Err(JsonError::new("unterminated object", start));
                }
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        let start = self.pos;
        if self.peek() != Some(b'"') {
            return Err(JsonError::new("expected '\"'", start));
        }
        self.pos += 1;
        let mut out = String::new();
        let mut chunk_start = self.pos;

        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                out.push_str(&self.src[chunk_start..self.pos]);
                self.pos += 1;
                return Ok(out);
            }
            if b < 0x20 {
                return Err(JsonError::new(
                    "unescaped control character in string",
                    self.pos,
                ));
            }
            if b == b'\\' {
                out.push_str(&self.src[chunk_start..self.pos]);
                self.pos += 1;
                let Some(esc) = self.peek() else {
                    return Err(JsonError::new("unterminated escape sequence", self.pos));
                };
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0C'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let ch = self.parse_unicode_escape()?;
                        out.push(ch);
                    }
                    _ => {
                        return Err(JsonError::new(
                            format!("invalid escape sequence '\\{}'", esc as char),
                            self.pos - 1,
                        ));
                    }
                }
                chunk_start = self.pos;
                continue;
            }
            self.pos += 1;
        }
        Err(JsonError::new("unterminated string", start))
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonError> {
        let start = self.pos;
        if self.bytes.len().saturating_sub(self.pos) < 4 {
            return Err(JsonError::new("incomplete \\uXXXX escape", start));
        }
        let mut value: u16 = 0;
        for i in 0..4 {
            let b = self.bytes[self.pos + i];
            let digit = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => {
                    return Err(JsonError::new(
                        "invalid hex digit in \\uXXXX escape",
                        self.pos + i,
                    ));
                }
            };
            value = (value << 4) | digit;
        }
        self.pos += 4;
        Ok(value)
    }

    fn parse_unicode_escape(&mut self) -> Result<char, JsonError> {
        let unit_start = self.pos;
        let first = self.parse_hex4()?;
        if (0xD800..=0xDBFF).contains(&first) {
            // High surrogate: must be followed immediately by \uXXXX low surrogate.
            if self.bytes.len().saturating_sub(self.pos) < 2
                || self.bytes[self.pos] != b'\\'
                || self.bytes[self.pos + 1] != b'u'
            {
                return Err(JsonError::new("unpaired UTF-16 high surrogate", unit_start));
            }
            self.pos += 2;
            let low_start = self.pos;
            let second = self.parse_hex4()?;
            if !(0xDC00..=0xDFFF).contains(&second) {
                return Err(JsonError::new(
                    "expected UTF-16 low surrogate after high surrogate",
                    low_start,
                ));
            }
            let codepoint =
                0x10000 + (((u32::from(first) - 0xD800) << 10) | (u32::from(second) - 0xDC00));
            char::from_u32(codepoint)
                .ok_or_else(|| JsonError::new("invalid surrogate pair scalar", unit_start))
        } else if (0xDC00..=0xDFFF).contains(&first) {
            Err(JsonError::new("unpaired UTF-16 low surrogate", unit_start))
        } else {
            char::from_u32(u32::from(first))
                .ok_or_else(|| JsonError::new("invalid Unicode scalar", unit_start))
        }
    }

    fn parse_number(&mut self) -> Result<JsonValue, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        // Integer part
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(JsonError::new("leading zeros are not allowed", start));
                }
            }
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(JsonError::new("expected digit in number", self.pos));
            }
        }

        let mut is_float = false;

        // Fraction part
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(JsonError::new(
                    "expected digit after decimal point",
                    self.pos,
                ));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }

        // Exponent part
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(JsonError::new("expected digit in exponent", self.pos));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }

        let slice = &self.src[start..self.pos];
        if !is_float {
            if let Ok(i) = slice.parse::<i64>() {
                return Ok(JsonValue::Int(i));
            }
        }
        let f = slice
            .parse::<f64>()
            .map_err(|_| JsonError::new("invalid number", start))?;
        if !f.is_finite() {
            return Err(JsonError::new("non-finite number (overflow)", start));
        }
        Ok(JsonValue::Float(f))
    }
}
