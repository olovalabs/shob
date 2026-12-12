//! Mirrors `packages/ai/src/utils/json-parse.ts` — JSON repair + streaming
//! partial-JSON parsing used by the Anthropic SSE mapper to recover tool-call
//! arguments that arrive as malformed / incomplete JSON deltas.
//!
//! TS uses `partial-json`'s `parse` for the streaming arm. The Rust port
//! implements a small incremental parser that accepts truncated-but-otherwise-
//! valid JSON by closing any open objects/arrays/strings at the cursor. This
//! matches the contract: `parse_streaming_json(s)` ALWAYS returns a value
//! (an empty object on total failure). This is a display-only preview. A
//! `ToolCallEnd` event must use `parse_terminal_tool_arguments` instead.
//!
//! `repair_json` is a faithful port of the TS control-character / invalid-
//! escape repair pass.

/// The set of valid JSON string escapes — mirrors TS `VALID_JSON_ESCAPES`.
const VALID_JSON_ESCAPES: &[char] = &['"', '\\', '/', 'b', 'f', 'n', 'r', 't', 'u'];

fn is_control_character(c: char) -> bool {
    (c as u32) <= 0x1f
}

fn escape_control_character(c: char) -> String {
    match c {
        '\u{0008}' => "\\b".to_string(),
        '\u{000c}' => "\\f".to_string(),
        '\n' => "\\n".to_string(),
        '\r' => "\\r".to_string(),
        '\t' => "\\t".to_string(),
        _ => format!("\\u{:04x}", c as u32),
    }
}

/// Repair malformed JSON string literals by escaping raw control characters
/// and doubling backslashes before invalid escape characters. Mirrors TS
/// `repairJson`.
pub fn repair_json(json: &str) -> String {
    let chars: Vec<char> = json.chars().collect();
    let mut repaired = String::with_capacity(json.len());
    let mut in_string = false;
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if !in_string {
            repaired.push(c);
            if c == '"' {
                in_string = true;
            }
            i += 1;
            continue;
        }

        // Inside a string.
        if c == '"' {
            repaired.push(c);
            in_string = false;
            i += 1;
            continue;
        }

        if c == '\\' {
            let next = chars.get(i + 1).copied();
            match next {
                None => {
                    // Trailing backslash → double it.
                    repaired.push('\\');
                    repaired.push('\\');
                    i += 1;
                    continue;
                }
                Some('u') => {
                    let unicode_digits: String = chars[i + 2..].iter().take(4).collect();
                    if unicode_digits.len() == 4
                        && unicode_digits.chars().all(|d| d.is_ascii_hexdigit())
                    {
                        repaired.push('\\');
                        repaired.push('u');
                        repaired.push_str(&unicode_digits);
                        i += 6; // \, u, 4 digits
                        continue;
                    }
                    // Invalid \u → double backslash.
                    repaired.push('\\');
                    repaired.push('\\');
                    i += 1;
                    continue;
                }
                Some(n) if VALID_JSON_ESCAPES.contains(&n) => {
                    repaired.push('\\');
                    repaired.push(n);
                    i += 2;
                    continue;
                }
                Some(_) => {
                    // Invalid escape → double the backslash.
                    repaired.push('\\');
                    repaired.push('\\');
                    i += 1;
                    continue;
                }
            }
        }

        if is_control_character(c) {
            repaired.push_str(&escape_control_character(c));
        } else {
            repaired.push(c);
        }
        i += 1;
    }

    repaired
}

/// Parse JSON, repairing malformed string literals on failure. Mirrors TS
/// `parseJsonWithRepair<T>`.
pub fn parse_json_with_repair(json: &str) -> Result<serde_json::Value, serde_json::Error> {
    serde_json::from_str(json).or_else(|_| {
        let repaired = repair_json(json);
        if repaired == json {
            // No repair applied → propagate original error.
            serde_json::from_str(json)
        } else {
            serde_json::from_str(&repaired)
        }
    })
}

/// Parse potentially incomplete JSON during streaming. Always returns a value
/// (an empty object on total failure). Mirrors TS `parseStreamingJson`.
///
/// Strategy (same layers as TS): strict parse → repair+strict → incremental
/// close-and-parse. The incremental parser closes any open string/object/array
/// so truncated input still yields a best-effort structure.
pub fn parse_streaming_json(json: Option<&str>) -> serde_json::Value {
    let Some(s) = json else {
        return serde_json::Value::Object(serde_json::Map::new());
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return serde_json::Value::Object(serde_json::Map::new());
    }

    if let Ok(v) = parse_json_with_repair(trimmed) {
        return v;
    }
    if let Ok(v) = parse_incremental(trimmed) {
        return v;
    }
    if let Ok(repaired) = parse_json_with_repair(&repair_json(trimmed)) {
        // `parse_json_with_repair` already tried `repaired` if it differed; this
        // arm exists to mirror the TS `partialParse(repairJson(partialJson))`
        // layer. The incremental path below it is the real fallback.
        let _ = repaired;
    }
    if let Ok(v) = parse_incremental(&repair_json(trimmed)) {
        return v;
    }
    serde_json::Value::Object(serde_json::Map::new())
}

/// Parse complete arguments. Repair escapes, single quotes and trailing commas,
/// but never guess missing bytes. Preserve undecodable input as text for
/// schema-aware rejection before any object-shaped tool can run.
pub fn parse_terminal_tool_arguments(raw: &str) -> serde_json::Value {
    let mut candidate = raw.trim();
    if candidate.is_empty() || candidate.eq_ignore_ascii_case("null") || candidate == "None" {
        return serde_json::Value::Object(serde_json::Map::new());
    }

    // Models sometimes include a markdown code fence despite being asked for
    // raw JSON. Strip only a whole-value fence; don't rewrite embedded text.
    if let Some(fenced) = candidate
        .strip_prefix("```")
        .and_then(|s| s.strip_suffix("```"))
    {
        candidate = match fenced.split_once('\n') {
            Some((lang, body)) if lang.trim().eq_ignore_ascii_case("json") => body.trim(),
            _ => fenced.trim(),
        };
    }

    // A few providers/models double-encode the tool arguments. Decode a
    // bounded number of layers, preserving the final string if it is ordinary
    // (non-JSON) text so schema-aware normalization can decide what to do.
    let Some(mut value) = parse_tool_json_candidate(candidate) else {
        return serde_json::Value::String(raw.to_owned());
    };
    for _ in 0..2 {
        let Some(encoded) = value.as_str() else { break };
        let Some(decoded) = parse_tool_json_candidate(encoded.trim()) else {
            break;
        };
        value = decoded;
    }
    value
}

/// Distinguish an undecoded structured payload from a bare scalar shorthand.
pub(crate) fn looks_like_tool_json(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with(['{', '[', '"', '\'']) || text.starts_with("```")
}

/// Object-only history fields cannot carry a broken JSON string. Keep the
/// call ID and paired error in the request, not a guessed input or the raw
/// payload. This wire projection must never feed back into execution.
#[cfg(feature = "providers")]
pub(crate) fn replay_tool_input(
    args: &serde_json::Value,
) -> std::borrow::Cow<'_, serde_json::Value> {
    let Some(raw) = args.as_str().filter(|text| looks_like_tool_json(text)) else {
        return std::borrow::Cow::Borrowed(args);
    };
    let decoded = parse_terminal_tool_arguments(raw);
    std::borrow::Cow::Owned(if decoded.is_object() {
        decoded
    } else {
        serde_json::json!({})
    })
}

fn parse_tool_json_candidate(candidate: &str) -> Option<serde_json::Value> {
    if let Ok(value) = parse_json_with_repair(candidate) {
        return Some(value);
    }
    let repaired = remove_trailing_commas(&repair_single_quoted_json(candidate));
    if repaired == candidate {
        return None;
    }
    parse_json_with_repair(&repaired).ok()
}

/// Convert single-quoted JSON-like strings to JSON strings without touching
/// double-quoted JSON strings. Apostrophes escaped inside a single-quoted value
/// are retained as ordinary apostrophe characters.
fn repair_single_quoted_json(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for c in input.chars() {
        if in_double {
            output.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_double = false;
            }
        } else if in_single {
            if escaped {
                if c == '\'' {
                    output.push('\'');
                } else {
                    output.push('\\');
                    output.push(c);
                }
                escaped = false;
            } else {
                match c {
                    '\\' => escaped = true,
                    '\'' => {
                        output.push('"');
                        in_single = false;
                    }
                    '"' => output.push_str("\\\""),
                    _ => output.push(c),
                }
            }
        } else {
            match c {
                '"' => {
                    in_double = true;
                    output.push(c);
                }
                '\'' => {
                    in_single = true;
                    output.push('"');
                }
                _ => output.push(c),
            }
        }
    }
    if escaped && in_single {
        output.push('\\');
    }
    // An unterminated quote must stay unterminated at the final boundary.
    output
}

/// Incremental JSON parser: closes open strings/objects/arrays to coerce a
/// truncated value into the nearest complete prefix. Returns the parsed value.
/// Unlike a strict parser, unknown trailing characters after a complete value
/// are ignored.
fn parse_incremental(s: &str) -> Result<serde_json::Value, serde_json::Error> {
    let without_trailing_commas = remove_trailing_commas(s);
    let closed = close_truncated_json(&without_trailing_commas);
    serde_json::from_str(&closed)
}

/// Remove commas immediately before a closing object or array delimiter while
/// preserving commas inside JSON strings.
fn remove_trailing_commas(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == ',' {
            let next = chars[i + 1..].iter().find(|next| !next.is_whitespace());
            if !next.copied().is_some_and(|next| matches!(next, '}' | ']')) {
                out.push(c);
            }
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

/// Close any open string/object/array in a truncated JSON document.
fn close_truncated_json(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(chars.len() + 8);
    let mut stack: Vec<char> = Vec::new(); // '{' or '['
    let mut in_string = false;
    let mut escape = false;
    let mut last_nonspace: Option<char> = None;
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        out.push(c);
        if in_string {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
                last_nonspace = Some('"');
            }
            i += 1;
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                last_nonspace = Some('"');
            }
            '{' | '[' => {
                stack.push(c);
                last_nonspace = Some(c);
            }
            '}' | ']' => {
                stack.pop();
                last_nonspace = Some(c);
            }
            c if !c.is_whitespace() => {
                last_nonspace = Some(c);
            }
            _ => {}
        }
        i += 1;
    }

    // If inside a string, terminate it.
    if in_string {
        out.push('"');
    }

    // Strip a trailing comma so closing brackets don't yield invalid JSON.
    if matches!(last_nonspace, Some(',')) {
        if let Some(pos) = out.rfind(',') {
            out.remove(pos);
        }
    }

    // Close open containers in reverse order.
    while let Some(top) = stack.pop() {
        out.push(match top {
            '{' => '}',
            '[' => ']',
            other => other,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_streaming_json_complete() {
        let v = parse_streaming_json(Some(r#"{"path":"a","text":"b"}"#));
        assert_eq!(v, json!({"path":"a","text":"b"}));
    }

    #[test]
    fn parse_streaming_json_truncated_object() {
        // Missing closing brace + value.
        let v = parse_streaming_json(Some(r#"{"path":"A"#));
        // Best-effort: should at least produce an object (possibly with path).
        assert!(v.is_object());
    }

    #[test]
    fn parse_streaming_json_repair_invalid_escape() {
        // The TS test uses `{"path":"A\H","text":"col1\tcol2"}` — `\H` is an
        // invalid escape that `repair_json` doubles to `\\H`, and `\t` is a
        // valid escape left intact. After repair serde should parse it.
        let raw = r#"{"path":"A\H","text":"col1\tcol2"}"#;
        let repaired = repair_json(raw);
        assert!(repaired.contains(r#"path":"A\\H"#));
        let v: serde_json::Value = serde_json::from_str(&repaired).expect("repaired parses");
        assert_eq!(v["path"], json!("A\\H"));
        assert_eq!(v["text"], json!("col1\tcol2"));
    }

    #[test]
    fn parse_streaming_json_empty() {
        assert_eq!(parse_streaming_json(None), json!({}));
        assert_eq!(parse_streaming_json(Some("")), json!({}));
        assert_eq!(parse_streaming_json(Some("   ")), json!({}));
    }

    #[test]
    fn parse_streaming_json_garbage_is_object() {
        // Total parse failure must still yield an object, never panic.
        let v = parse_streaming_json(Some("not json at all"));
        assert!(v.is_object());
    }

    #[test]
    fn only_previews_can_close_incomplete_arguments() {
        for raw in [
            r#"{"path":"A"#,
            r#"{"path":"A""#,
            r#"{"path":"A","#,
            r#"{"items":[{"path":"A"}"#,
            r#"{"n":12"#,
            r#"{'path':'A'"#,
            r#"'A"#,
        ] {
            assert_eq!(parse_terminal_tool_arguments(raw), json!(raw), "{raw:?}");
        }
        assert_eq!(
            parse_streaming_json(Some(r#"{"path":"A"#)),
            json!({"path":"A"})
        );
    }

    #[test]
    fn terminal_parse_repairs_complete_arguments_and_preserves_plain_text() {
        for raw in [
            r#"{'path':'A',}"#,
            r#"{"path":"A",}"#,
            "```json\n{\"path\":\"A\"}\n```",
            "```\n{\"path\":\"A\"}\n```",
        ] {
            assert_eq!(
                parse_terminal_tool_arguments(raw),
                json!({"path":"A"}),
                "{raw:?}"
            );
        }
        let unclosed = "```json\n{\"path\":\"A\"}";
        assert_eq!(parse_terminal_tool_arguments(unclosed), json!(unclosed));
        assert_eq!(
            parse_terminal_tool_arguments("not json at all"),
            json!("not json at all")
        );
        assert_eq!(parse_terminal_tool_arguments(" null "), json!({}));
        assert_eq!(parse_terminal_tool_arguments("None"), json!({}));
        assert_eq!(
            parse_terminal_tool_arguments(r#""{\"path\":\"A\"}""#),
            json!({"path":"A"})
        );
    }

    #[test]
    fn repair_trailing_backslash() {
        let repaired = repair_json(r#"{"a":"b\"#);
        // Trailing backslash doubled.
        assert!(repaired.ends_with(r#"b\\"#) || repaired.ends_with(r#""b\\""#));
    }

    #[test]
    fn close_truncated_array() {
        let closed = close_truncated_json(r#"[1,2,3"#);
        assert_eq!(closed, "[1,2,3]");
    }

    #[test]
    fn close_truncated_nested_with_trailing_comma() {
        let closed = close_truncated_json(r#"{"a":{"b":1,"#);
        assert_eq!(closed, r#"{"a":{"b":1}}"#);
    }
}
