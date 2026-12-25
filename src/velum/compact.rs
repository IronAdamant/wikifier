//! Compact-by-default response shaper keeping tool outputs inside inline host
//! context budgets (`<= 2048` bytes by default) with explicit `truncated_count`,
//! `verbose_hint`, opt-in `verbose: true`, and UTF-8-safe recursive compaction.
//!
//! Pure `std` depending only on `super::json`. Rust 1.83 MSRV compatible.

use super::json::JsonValue;

/// Default compact byte ceiling (2 KiB) matching inline MCP response budgets.
pub const DEFAULT_MAX_BYTES: usize = 2048;

/// Default hint telling callers how to retrieve the unclipped payload.
pub const DEFAULT_VERBOSE_HINT: &str = "Pass verbose: true for full output.";

/// Controls compact-by-default output shaping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactConfig {
    pub max_bytes: usize,
    pub verbose: bool,
    pub verbose_hint: String,
}

impl Default for CompactConfig {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_BYTES,
            verbose: false,
            verbose_hint: DEFAULT_VERBOSE_HINT.to_string(),
        }
    }
}

impl CompactConfig {
    pub fn compact(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            ..Self::default()
        }
    }

    pub fn verbose() -> Self {
        Self {
            verbose: true,
            ..Self::default()
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.verbose_hint = hint.into();
        self
    }
}

/// Result of shaping plain text or Markdown output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactText {
    pub text: String,
    pub truncated: bool,
    pub truncated_count: usize,
    pub original_bytes: usize,
    pub verbose_hint: Option<String>,
}

/// Result of shaping a structured JSON payload.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactJson {
    pub value: JsonValue,
    pub serialized: String,
    pub truncated: bool,
    pub truncated_count: usize,
    pub original_bytes: usize,
    pub verbose_hint: Option<String>,
}

impl CompactJson {
    fn passthrough(value: JsonValue, serialized: String) -> Self {
        let original_bytes = serialized.len();
        Self {
            value,
            serialized,
            truncated: false,
            truncated_count: 0,
            original_bytes,
            verbose_hint: None,
        }
    }
}

/// Returns the largest valid UTF-8 character boundary `<= max_bytes` in `s`.
pub fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// Truncates `s` to at most `max_bytes` UTF-8 bytes without splitting any codepoint.
pub fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    &s[..floor_char_boundary(s, max_bytes)]
}

/// Shapes plain text / Markdown output within `config.max_bytes` unless `config.verbose`.
pub fn shape_text(input: &str, config: &CompactConfig) -> CompactText {
    let original_bytes = input.len();
    if config.verbose || original_bytes <= config.max_bytes {
        return CompactText {
            text: input.to_string(),
            truncated: false,
            truncated_count: 0,
            original_bytes,
            verbose_hint: None,
        };
    }
    let ftr = |n| format!("\n... [truncated {n} bytes; {}]", config.verbose_hint);
    let hard = floor_char_boundary(
        input,
        config.max_bytes.saturating_sub(ftr(original_bytes).len()),
    );
    let lo = floor_char_boundary(input, hard.saturating_sub(hard / 5));
    let mut cut = if hard > 0 && hard < input.len() {
        input[lo..hard].rfind('\n').map_or(hard, |nl| lo + nl)
    } else {
        hard
    };
    let mut omitted = original_bytes.saturating_sub(cut);
    let mut footer = ftr(omitted);
    let text = if footer.len() > config.max_bytes {
        cut = floor_char_boundary(input, config.max_bytes);
        omitted = original_bytes.saturating_sub(cut);
        input[..cut].to_string()
    } else {
        for _ in 0..3 {
            if cut + footer.len() <= config.max_bytes {
                break;
            }
            cut = floor_char_boundary(input, config.max_bytes.saturating_sub(footer.len()));
            omitted = original_bytes.saturating_sub(cut);
            footer = ftr(omitted);
        }
        format!("{}{footer}", &input[..cut])
    };
    CompactText {
        text,
        truncated: true,
        truncated_count: omitted,
        original_bytes,
        verbose_hint: Some(config.verbose_hint.clone()),
    }
}

/// Shapes a JSON list response (`base_fields` + `items_key: items`) within `config.max_bytes`.
pub fn shape_json_items(
    base_fields: Vec<(&str, JsonValue)>,
    items_key: &str,
    items: Vec<JsonValue>,
    config: &CompactConfig,
) -> CompactJson {
    let build = |kept: &[JsonValue], omitted: usize, hint: Option<&str>| {
        let mut f = base_fields.clone();
        f.push((items_key, JsonValue::Array(kept.to_vec())));
        f.push(("truncated_count", JsonValue::Int(omitted as i64)));
        if let Some(h) = hint {
            f.push(("verbose_hint", JsonValue::Str(h.to_string())));
        }
        JsonValue::object(f)
    };
    let full = build(&items, 0, None);
    let full_ser = full.to_json_string();
    let original_bytes = full_ser.len();
    if config.verbose || original_bytes <= config.max_bytes {
        return CompactJson::passthrough(full, full_ser);
    }
    let hint = Some(config.verbose_hint.as_str());
    let zero_env = build(&[], items.len(), hint);
    if json_byte_len(&zero_env) > config.max_bytes {
        return shape_json_object_with_count(zero_env, items.len(), original_bytes, config);
    }
    let (mut lo, mut hi) = (0usize, items.len());
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if json_byte_len(&build(&items[..mid], items.len() - mid, hint)) <= config.max_bytes {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let omitted = items.len() - lo;
    let value = build(&items[..lo], omitted, hint);
    let serialized = value.to_json_string();
    CompactJson {
        value,
        serialized,
        truncated: omitted > 0,
        truncated_count: omitted,
        original_bytes,
        verbose_hint: (omitted > 0).then(|| config.verbose_hint.clone()),
    }
}

fn shrink_string_value(s: &str, target_bytes: usize) -> String {
    if s.len() <= target_bytes {
        s.to_string()
    } else if target_bytes <= 3 {
        truncate_utf8(s, target_bytes).to_string()
    } else {
        format!("{}...", truncate_utf8(s, target_bytes - 3))
    }
}

fn is_meta_key(k: &str) -> bool {
    matches!(k, "truncated" | "truncated_count" | "verbose_hint")
}

#[rustfmt::skip]
const PRIORITY_NESTED_KEYS: &[&str] = &[
    "count", "error", "exit_code", "file", "health", "id", "message", "name", "next",
    "ok", "passed", "path", "ready", "status", "summary", "symbol", "total", "type", "verdict",
];

fn escaped_str_len(s: &str) -> usize {
    2 + s
        .chars()
        .map(|ch| match ch {
            '"' | '\\' | '\x08' | '\x0C' | '\n' | '\r' | '\t' => 2,
            c if (c as u32) < 0x20 => 6,
            c => c.len_utf8(),
        })
        .sum::<usize>()
}

fn json_byte_len(val: &JsonValue) -> usize {
    match val {
        JsonValue::Null | JsonValue::Bool(true) => 4,
        JsonValue::Bool(false) => 5,
        JsonValue::Int(n) => n.to_string().len(),
        JsonValue::Float(_) => val.to_json_string().len(),
        JsonValue::Str(s) => escaped_str_len(s),
        JsonValue::Array(a) => {
            2 + a.iter().map(json_byte_len).sum::<usize>() + a.len().saturating_sub(1)
        }
        JsonValue::Object(o) => {
            2 + o
                .iter()
                .map(|(k, v)| escaped_str_len(k) + 1 + json_byte_len(v))
                .sum::<usize>()
                + o.len().saturating_sub(1)
        }
    }
}

fn best_node<T>(
    root: &JsonValue,
    mut score_fn: impl FnMut(&JsonValue, usize) -> Option<(usize, T)>,
) -> Option<(Vec<usize>, usize, T)> {
    fn rec<T>(
        val: &JsonValue,
        depth: usize,
        cur: &mut Vec<usize>,
        best: &mut Option<(Vec<usize>, usize, T)>,
        score_fn: &mut impl FnMut(&JsonValue, usize) -> Option<(usize, T)>,
    ) {
        if let Some((score, tag)) = score_fn(val, depth) {
            if score > 0 && best.as_ref().is_none_or(|(_, bs, _)| score > *bs) {
                *best = Some((cur.clone(), score, tag));
            }
        }
        match val {
            JsonValue::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    cur.push(i);
                    rec(item, depth + 1, cur, best, score_fn);
                    cur.pop();
                }
            }
            JsonValue::Object(entries) => {
                for (i, (k, v)) in entries.iter().enumerate() {
                    if !(depth == 0 && is_meta_key(k)) {
                        cur.push(i);
                        rec(v, depth + 1, cur, best, score_fn);
                        cur.pop();
                    }
                }
            }
            _ => {}
        }
    }
    let (mut cur, mut best) = (Vec::new(), None);
    rec(root, 0, &mut cur, &mut best, &mut score_fn);
    best
}

fn get_mut_by_path<'a>(mut cur: &'a mut JsonValue, path: &[usize]) -> Option<&'a mut JsonValue> {
    for &idx in path {
        cur = match cur {
            JsonValue::Object(entries) => &mut entries.get_mut(idx)?.1,
            JsonValue::Array(items) => items.get_mut(idx)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn pick_drop_key_idx(entries: &[(String, JsonValue)]) -> Option<usize> {
    if entries.len() <= 1 {
        return None;
    }
    let key =
        |(i, (k, v)): (usize, &(String, JsonValue))| (escaped_str_len(k) + 1 + json_byte_len(v), i);
    entries
        .iter()
        .enumerate()
        .filter(|(_, (k, _))| PRIORITY_NESTED_KEYS.binary_search(&k.as_str()).is_err())
        .max_by_key(|&x| key(x))
        .or_else(|| entries.iter().enumerate().skip(1).max_by_key(|&x| key(x)))
        .map(|(i, _)| i)
}

fn shrink_str_at(obj: &mut JsonValue, path: &[usize], excess: usize, floor: usize) -> bool {
    let Some(JsonValue::Str(s)) = get_mut_by_path(obj, path) else {
        return false;
    };
    let step = excess.max(s.len().saturating_sub(floor) / 2).max(1);
    let target = s
        .len()
        .saturating_sub(step)
        .clamp(floor, s.len().saturating_sub(1));
    let shrunk = shrink_string_value(s, target);
    (shrunk.len() < s.len()).then(|| *s = shrunk).is_some()
}

/// Shapes an arbitrary `JsonValue` (`Object`, `Array`, or `Str`) within `config.max_bytes`.
pub fn shape_json_object(value: JsonValue, config: &CompactConfig) -> CompactJson {
    let original_ser = value.to_json_string();
    let original_bytes = original_ser.len();
    if config.verbose || original_bytes <= config.max_bytes {
        return CompactJson::passthrough(value, original_ser);
    }
    match value {
        JsonValue::Array(items) => shape_json_items(Vec::new(), "items", items, config),
        JsonValue::Str(s) => {
            let sh = shape_text(&s, config);
            let obj = JsonValue::object(vec![("text", JsonValue::Str(sh.text))]);
            shape_json_object_with_count(obj, sh.truncated_count, original_bytes, config)
        }
        JsonValue::Object(_) => shape_json_object_with_count(value, 0, original_bytes, config),
        primitive => CompactJson::passthrough(primitive, original_ser),
    }
}

fn run_loop(
    obj: &mut JsonValue,
    omitted: &mut usize,
    config: &CompactConfig,
    mut step: impl FnMut(&mut JsonValue, usize) -> usize,
) {
    loop {
        let len = json_byte_len(obj);
        if len <= config.max_bytes {
            break;
        }
        let delta = step(obj, len - config.max_bytes);
        if delta == 0 {
            break;
        }
        *omitted += delta;
        obj.set_key("truncated_count", JsonValue::Int((*omitted).max(1) as i64));
        obj.set_key("verbose_hint", JsonValue::Str(config.verbose_hint.clone()));
    }
}

fn prune_nested(obj: &mut JsonValue, min_depth: usize, omitted: &mut usize, cfg: &CompactConfig) {
    run_loop(obj, omitted, cfg, |root, excess| {
        let Some((path, obj_bytes, ())) = best_node(root, |v, d| match v {
            JsonValue::Object(e) if d >= min_depth && e.len() >= 2 => Some((json_byte_len(v), ())),
            _ => None,
        }) else {
            return 0;
        };
        let Some(JsonValue::Object(entries)) = get_mut_by_path(root, &path) else {
            return 0;
        };
        let batch = if entries.len() > 16 && excess > obj_bytes / 2 {
            (entries.len() / 4).max(1)
        } else {
            1
        };
        (0..batch)
            .take_while(|_| {
                pick_drop_key_idx(entries)
                    .map(|rm| entries.remove(rm))
                    .is_some()
            })
            .count()
    });
}

fn shrink_strings(
    obj: &mut JsonValue,
    depths: (usize, usize),
    floor: usize,
    omitted: &mut usize,
    cfg: &CompactConfig,
) {
    run_loop(obj, omitted, cfg, |root, excess| {
        best_node(root, |v, d| match v {
            JsonValue::Str(s)
                if d >= depths.0
                    && d <= depths.1
                    && s.len() > floor
                    && shrink_string_value(s, floor).len() < s.len() =>
            {
                Some((s.len() - floor, ()))
            }
            _ => None,
        })
        .map_or(0, |(path, _, ())| {
            usize::from(shrink_str_at(root, &path, excess, floor))
        })
    });
}

fn shape_json_object_with_count(
    mut obj: JsonValue,
    mut omitted: usize,
    original_bytes: usize,
    config: &CompactConfig,
) -> CompactJson {
    obj.set_key("truncated_count", JsonValue::Int(omitted.max(1) as i64));
    obj.set_key("verbose_hint", JsonValue::Str(config.verbose_hint.clone()));

    // Phase 1: proportional soft shrink across the whole tree (keeps >= 1 element per
    // non-empty array and keeps top-level metadata strings <= 128 B / nested <= 64 B intact).
    run_loop(&mut obj, &mut omitted, config, |root, excess| {
        let Some((path, score, (is_arr, param))) = best_node(root, |v, d| match v {
            JsonValue::Array(items) if d >= 1 && items.len() > 1 => {
                let ab = json_byte_len(v);
                let sc = ab.saturating_sub(json_byte_len(&items[0]) + 2);
                (sc > 0).then_some((sc, (true, ab)))
            }
            JsonValue::Str(s) if d >= 1 => {
                let fl = if d == 1 { 128 } else { 64 };
                (s.len() > fl && shrink_string_value(s, fl).len() < s.len())
                    .then(|| (s.len() - fl, (false, fl)))
            }
            _ => None,
        }) else {
            return 0;
        };
        if !is_arr {
            return usize::from(shrink_str_at(root, &path, excess, param));
        }
        let Some(JsonValue::Array(items)) = get_mut_by_path(root, &path) else {
            return 0;
        };
        let len = items.len();
        let drop_n = if excess >= score {
            (len / 2).clamp(1, len - 1)
        } else {
            len.saturating_mul(excess)
                .div_ceil(param.max(1))
                .clamp(1, len - 1)
        };
        items.truncate(len - drop_n);
        drop_n
    });

    // Phase 2 & 3: prune deep objects (depth >= 3, >= 2), tighten nested strings to 32 B,
    // then prune depth-1 objects while keeping >= 1 summary key per nested object.
    prune_nested(&mut obj, 3, &mut omitted, config);
    prune_nested(&mut obj, 2, &mut omitted, config);
    shrink_strings(&mut obj, (2, usize::MAX), 32, &mut omitted, config);
    prune_nested(&mut obj, 1, &mut omitted, config);

    // Phase 4: tight budgets — empty deep containers, shrink top-level strings, then depth-1.
    for min_depth in [2usize, 1] {
        run_loop(&mut obj, &mut omitted, config, |root, _| {
            best_node(root, |v, d| match v {
                JsonValue::Array(a) if d >= min_depth && !a.is_empty() => {
                    Some((json_byte_len(v), true))
                }
                JsonValue::Object(o) if d >= min_depth && !o.is_empty() => {
                    Some((json_byte_len(v), false))
                }
                _ => None,
            })
            .map_or(0, |(path, _, is_arr)| match get_mut_by_path(root, &path) {
                Some(JsonValue::Array(a)) if is_arr => {
                    let n = a.len();
                    a.clear();
                    n
                }
                Some(JsonValue::Object(o)) => usize::from(o.pop().is_some()),
                _ => 0,
            })
        });
        if min_depth == 2 {
            shrink_strings(&mut obj, (1, 1), 24, &mut omitted, config);
            shrink_strings(&mut obj, (1, 1), 8, &mut omitted, config);
        }
    }

    // Phase 5 & 6: last resort drop tail top-level keys, then tiny `max_bytes` fallback.
    run_loop(&mut obj, &mut omitted, config, |root, _| {
        let key = root.as_object().and_then(|e| {
            e.iter()
                .rev()
                .find(|(k, _)| !is_meta_key(k))
                .map(|(k, _)| k.clone())
        });
        usize::from(key.is_some_and(|k| root.remove_key(&k).is_some()))
    });

    let final_count = omitted.max(1);
    let mut ser = obj.to_json_string();
    if ser.len() > config.max_bytes {
        let min = JsonValue::object(vec![(
            "truncated_count",
            JsonValue::Int(final_count as i64),
        )]);
        let ms = min.to_json_string();
        (obj, ser) = if ms.len() <= config.max_bytes {
            (min, ms)
        } else {
            (JsonValue::object(Vec::new()), "{}".to_string())
        };
    }

    CompactJson {
        value: obj,
        serialized: ser,
        truncated: true,
        truncated_count: final_count,
        original_bytes,
        verbose_hint: Some(config.verbose_hint.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_byte_len_matches_serializer() {
        let v = JsonValue::object(vec![
            ("s", JsonValue::Str("a\"b\\c\n\x01🦀".into())),
            (
                "a",
                JsonValue::Array(vec![JsonValue::Int(-42), JsonValue::Bool(false)]),
            ),
        ]);
        assert_eq!(json_byte_len(&v), v.to_json_string().len());
    }
}
