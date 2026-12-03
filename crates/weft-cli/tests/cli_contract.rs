use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    Str(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(raw) => raw.parse::<u64>().ok(),
            _ => None,
        }
    }

    fn get(&self, key: &str) -> Option<&JsonValue> {
        self.as_object()?.get(key)
    }
}

impl fmt::Display for JsonValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => f.write_str("null"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Number(n) => f.write_str(n),
            Self::Str(s) => write!(f, "\"{s}\""),
            Self::Array(items) => {
                f.write_str("[")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(",")?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_str("]")
            }
            Self::Object(map) => {
                f.write_str("{")?;
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        f.write_str(",")?;
                    }
                    write!(f, "\"{k}\":{v}")?;
                }
                f.write_str("}")
            }
        }
    }
}

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn parse(src: &'a str) -> Result<JsonValue, String> {
        let mut p = Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        };
        p.skip_ws();
        let val = p.parse_value()?;
        p.skip_ws();
        if p.pos != p.bytes.len() {
            return Err(format!("trailing bytes at offset {}", p.pos));
        }
        Ok(val)
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), String> {
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            Some(b) => Err(format!(
                "expected '{}' at offset {}, found '{}'",
                expected as char, self.pos, b as char
            )),
            None => Err(format!(
                "expected '{}' at offset {}, found EOF",
                expected as char, self.pos
            )),
        }
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(JsonValue::Str),
            Some(b't') => self.parse_literal("true", JsonValue::Bool(true)),
            Some(b'f') => self.parse_literal("false", JsonValue::Bool(false)),
            Some(b'n') => self.parse_literal("null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(b) => Err(format!(
                "unexpected byte '{}' at offset {}",
                b as char, self.pos
            )),
            None => Err(format!("unexpected EOF at offset {}", self.pos)),
        }
    }

    fn parse_literal(&mut self, literal: &str, value: JsonValue) -> Result<JsonValue, String> {
        if self.src[self.pos..].starts_with(literal) {
            self.pos += literal.len();
            Ok(value)
        } else {
            Err(format!("expected `{literal}` at offset {}", self.pos))
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, String> {
        self.expect_byte(b'{')?;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect_byte(b':')?;
            let value = self.parse_value()?;
            map.insert(key, value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(map));
                }
                _ => return Err(format!("expected ',' or '}}' at offset {}", self.pos)),
            }
        }
    }

    fn parse_array(&mut self) -> Result<JsonValue, String> {
        self.expect_byte(b'[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(format!("expected ',' or ']' at offset {}", self.pos)),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(ch) = self.src[self.pos..].chars().next() {
            self.pos += ch.len_utf8();
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let Some(esc) = self.src[self.pos..].chars().next() else {
                        return Err(format!("unterminated escape at offset {}", self.pos));
                    };
                    self.pos += esc.len_utf8();
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let hex = self
                                .src
                                .get(self.pos..self.pos + 4)
                                .ok_or_else(|| format!("short unicode escape at {}", self.pos))?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| format!("invalid unicode escape `{hex}`"))?;
                            let decoded = char::from_u32(code)
                                .ok_or_else(|| format!("invalid scalar U+{code:04X}"))?;
                            out.push(decoded);
                            self.pos += 4;
                        }
                        other => return Err(format!("invalid escape `\\{other}`")),
                    }
                }
                other => out.push(other),
            }
        }
        Err("unterminated JSON string".into())
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut has_digits = false;
        while let Some(b'0'..=b'9') = self.peek() {
            has_digits = true;
            self.pos += 1;
        }
        if !has_digits {
            return Err(format!("invalid number at offset {start}"));
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let mut frac_digits = false;
            while let Some(b'0'..=b'9') = self.peek() {
                frac_digits = true;
                self.pos += 1;
            }
            if !frac_digits {
                return Err(format!("invalid fraction at offset {}", self.pos));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut exp_digits = false;
            while let Some(b'0'..=b'9') = self.peek() {
                exp_digits = true;
                self.pos += 1;
            }
            if !exp_digits {
                return Err(format!("invalid exponent at offset {}", self.pos));
            }
        }
        Ok(JsonValue::Number(self.src[start..self.pos].to_owned()))
    }
}

fn counter_entry_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter/app.wf")
}

fn run_weft_json(args: &[&str]) -> JsonValue {
    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .args(args)
        .output()
        .expect("spawn weft binary");
    let code = output.status.code();
    let stdout = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let stderr = String::from_utf8_lossy(&output.stderr);
    if code != Some(0) {
        panic!("weft exited with non-zero status (stdout: {stdout}, stderr: {stderr})");
    }
    JsonParser::parse(&stdout).unwrap_or_else(|err| panic!("invalid JSON stdout ({err}): {stdout}"))
}

#[test]
fn cli_check_json_contract_for_counter() {
    let entry = counter_entry_path();
    let entry_arg = entry.to_str().expect("counter path is UTF-8");
    let doc = run_weft_json(&["check", entry_arg, "--format", "json"]);

    assert_eq!(
        doc.get("schema_version").and_then(JsonValue::as_u64),
        Some(1)
    );
    assert_eq!(doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    let files = doc
        .get("files")
        .and_then(JsonValue::as_array)
        .expect("files array");
    assert!(files.is_empty(), "expected empty files array, got {doc}");
    let diagnostics = doc
        .get("diagnostics")
        .and_then(JsonValue::as_array)
        .expect("diagnostics array");
    assert!(
        diagnostics.is_empty(),
        "expected empty diagnostics array, got {doc}"
    );
}

#[test]
fn cli_snapshot_index_contract_for_counter() {
    let entry = counter_entry_path();
    let entry_arg = entry.to_str().expect("counter path is UTF-8");
    let doc = run_weft_json(&["snapshot", entry_arg]);

    assert_eq!(
        doc.get("schema_version").and_then(JsonValue::as_u64),
        Some(1)
    );
    assert_eq!(doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(
        doc.get("component").and_then(JsonValue::as_str),
        Some("Counter")
    );

    let nodes = doc
        .get("nodes")
        .and_then(JsonValue::as_array)
        .expect("nodes array");

    let expected_preorder: &[(&str, &str, Option<&str>)] = &[
        ("view[0]", "Column", None),
        ("view[0].0", "Text", Some("Weft Native GPU Counter")),
        ("view[0].1", "Text", Some("Count: 0")),
        ("view[0].2", "Text", Some("Doubled: 0  |  Step: 1")),
        ("view[0].3", "Row", None),
        ("view[0].3.0", "Button", Some("-1")),
        ("view[0].3.1", "Button", Some("+1")),
        ("view[0].3.2", "Button", Some("Reset")),
    ];

    if nodes.len() != expected_preorder.len() {
        panic!(
            "expected {} nodes in preorder, found {}: {doc}",
            expected_preorder.len(),
            nodes.len()
        );
    }

    for (idx, (node, &(exp_path, exp_tag, exp_text))) in
        nodes.iter().zip(expected_preorder).enumerate()
    {
        let path = node.get("path").and_then(JsonValue::as_str);
        let tag = node.get("tag").and_then(JsonValue::as_str);
        let text = match node.get("text") {
            Some(JsonValue::Null) => None,
            Some(JsonValue::Str(s)) => Some(s.as_str()),
            other => panic!(
                "node {idx} had unexpected text field: {}",
                other.map_or_else(|| "missing".into(), ToString::to_string)
            ),
        };
        if path != Some(exp_path) || tag != Some(exp_tag) || text != exp_text {
            panic!(
                "node {idx} mismatch: expected ({exp_path}, {exp_tag}, {}), got ({}, {}, {})",
                exp_text.unwrap_or("null"),
                path.unwrap_or("missing"),
                tag.unwrap_or("missing"),
                text.unwrap_or("null"),
            );
        }
    }
}

#[test]
fn cli_snapshot_explain_hover_bg_contract_is_font_independent() {
    let entry = counter_entry_path();
    let entry_arg = entry.to_str().expect("counter path is UTF-8");
    let doc = run_weft_json(&[
        "snapshot",
        entry_arg,
        "--node",
        "view[0].3.2",
        "--explain",
        "hover_bg",
    ]);

    assert_eq!(
        doc.get("schema_version").and_then(JsonValue::as_u64),
        Some(1)
    );
    assert_eq!(doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(
        doc.get("component").and_then(JsonValue::as_str),
        Some("Counter")
    );

    // Assert only font-independent node and explanation metadata (no rect/content_rect/hit_rect).
    let node = doc.get("node").expect("node object");
    assert_eq!(
        node.get("path").and_then(JsonValue::as_str),
        Some("view[0].3.2")
    );
    assert_eq!(node.get("tag").and_then(JsonValue::as_str), Some("Button"));
    assert_eq!(node.get("text").and_then(JsonValue::as_str), Some("Reset"));
    let paint = node.get("paint").expect("paint object");
    assert_eq!(
        paint.get("background").and_then(JsonValue::as_str),
        Some("#991b1bff")
    );
    assert_eq!(
        paint.get("hover_background").and_then(JsonValue::as_str),
        Some("#475569ff")
    );

    let explanation = doc.get("explanation").expect("explanation object");
    assert_eq!(
        explanation.get("property").and_then(JsonValue::as_str),
        Some("hover_bg")
    );
    let source = explanation.get("source").expect("source object");
    assert_eq!(
        source.get("kind").and_then(JsonValue::as_str),
        Some("definition")
    );
    assert_eq!(
        source.get("definition").and_then(JsonValue::as_str),
        Some("btn")
    );
    assert_eq!(
        source.get("file").and_then(JsonValue::as_str),
        Some("styles.wf")
    );
}
