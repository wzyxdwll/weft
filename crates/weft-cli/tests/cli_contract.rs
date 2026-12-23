use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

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

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let pid = std::process::id();
        let parent = env::temp_dir();
        loop {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!("weft_cli_contract_{pid}_{seq}"));
            match fs::create_dir(&candidate) {
                Ok(()) => return Self { path: candidate },
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("failed to create unique temp dir: {err}"),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_weft_json_expect_failure(args: &[&str]) -> JsonValue {
    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .args(args)
        .output()
        .expect("spawn weft binary");
    let code = output.status.code();
    let stdout = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        code != Some(0),
        "expected weft failure, got exit {code:?} (stdout: {stdout}, stderr: {stderr})"
    );
    assert!(
        stderr.is_empty(),
        "expected empty stderr on JSON error, got: {stderr}"
    );
    JsonParser::parse(&stdout).unwrap_or_else(|err| panic!("invalid JSON stdout ({err}): {stdout}"))
}

#[test]
fn cli_snapshot_two_file_components_props_callbacks_and_slots() {
    let dir = TempDir::new();
    let entry = dir.path.join("app.wf");
    let panel = dir.path.join("panel.wf");
    fs::write(
        &panel,
        r#"pub component Panel {
    prop title: string
    prop on_pick: action(int)
    view {
        Column {
            Text(title)
            slot
            slot(footer)
            Button("Pick", on_click: { on_pick(7) })
        }
    }
}
"#,
    )
    .unwrap();
    fs::write(
        &entry,
        r#"import "./panel.wf" { Panel }
component App {
    state selected: int = 0
    view {
        Panel(title: "Inbox", on_pick: |id| { selected = id }) {
            Text("Selected: {selected}")
            slot(footer) {
                Text("Footer")
            }
        }
    }
}
"#,
    )
    .unwrap();

    let entry_arg = entry.to_str().expect("temp path is UTF-8");
    let doc = run_weft_json(&["snapshot", entry_arg]);

    assert_eq!(
        doc.get("schema_version").and_then(JsonValue::as_u64),
        Some(1)
    );
    assert_eq!(doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(
        doc.get("component").and_then(JsonValue::as_str),
        Some("App")
    );

    let nodes = doc
        .get("nodes")
        .and_then(JsonValue::as_array)
        .expect("nodes array");
    let expected: &[(&str, &str, Option<&str>)] = &[
        ("view[0]", "Column", None),
        ("view[0].0", "Text", Some("Inbox")),
        ("view[0].1", "Text", Some("Selected: 0")),
        ("view[0].2", "Text", Some("Footer")),
        ("view[0].3", "Button", Some("Pick")),
    ];
    assert_eq!(nodes.len(), expected.len(), "doc: {doc}");
    for (node, &(exp_path, exp_tag, exp_text)) in nodes.iter().zip(expected) {
        assert_eq!(node.get("path").and_then(JsonValue::as_str), Some(exp_path));
        assert_eq!(node.get("tag").and_then(JsonValue::as_str), Some(exp_tag));
        let text = match node.get("text") {
            Some(JsonValue::Null) => None,
            Some(JsonValue::Str(s)) => Some(s.as_str()),
            other => panic!(
                "unexpected text field: {}",
                other.map_or_else(|| "missing".into(), ToString::to_string)
            ),
        };
        assert_eq!(text, exp_text);
    }
}

#[test]
fn cli_snapshot_instance_depth_256_succeeds_and_257_fails() {
    let dir = TempDir::new();
    let build = |depth: usize| -> String {
        let mut src = String::new();
        for i in 1..depth {
            src.push_str(&format!("component C{i} {{ view {{ C{}() }} }}\n", i + 1));
        }
        src.push_str(&format!(
            "component C{depth} {{ view {{ Text(\"leaf-{depth}\") }} }}\n"
        ));
        src
    };

    let ok_path = dir.path.join("depth256.wf");
    fs::write(&ok_path, build(256)).unwrap();
    let ok_doc = run_weft_json(&["snapshot", ok_path.to_str().unwrap()]);
    assert_eq!(ok_doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    let nodes = ok_doc
        .get("nodes")
        .and_then(JsonValue::as_array)
        .expect("nodes array");
    assert_eq!(nodes.len(), 1);
    assert_eq!(
        nodes[0].get("path").and_then(JsonValue::as_str),
        Some("view[0]")
    );
    assert_eq!(
        nodes[0].get("text").and_then(JsonValue::as_str),
        Some("leaf-256")
    );

    let err_path = dir.path.join("depth257.wf");
    fs::write(&err_path, build(257)).unwrap();
    let err_doc = run_weft_json_expect_failure(&["snapshot", err_path.to_str().unwrap()]);
    assert_eq!(err_doc.get("ok").and_then(JsonValue::as_bool), Some(false));
    let diags = err_doc
        .get("diagnostics")
        .and_then(JsonValue::as_array)
        .expect("diagnostics array");
    assert_eq!(diags.len(), 1, "doc: {err_doc}");
    assert_eq!(
        diags[0].get("code").and_then(JsonValue::as_str),
        Some("snapshot.frame")
    );
    assert!(
        diags[0]
            .get("message")
            .and_then(JsonValue::as_str)
            .is_some_and(|m| m.contains("256")),
        "doc: {err_doc}"
    );
}

#[test]
fn cli_snapshot_element_depth_256_succeeds_and_257_fails() {
    let dir = TempDir::new();
    let wrap16 = |inner: &str| -> String {
        let mut s = inner.to_owned();
        for _ in 0..16 {
            s = format!("Column {{ {s} }}");
        }
        s
    };
    let build = |extra_leaf: bool| -> String {
        let mut src = String::new();
        for i in 1..16 {
            let body = wrap16(&format!("D{}()", i + 1));
            src.push_str(&format!("component D{i} {{ view {{ {body} }} }}\n"));
        }
        let leaf = if extra_leaf { "Text(\"too-deep\")" } else { "" };
        let body16 = wrap16(leaf);
        src.push_str(&format!("component D16 {{ view {{ {body16} }} }}\n"));
        src
    };

    let ok_path = dir.path.join("el256.wf");
    fs::write(&ok_path, build(false)).unwrap();
    let ok_doc = run_weft_json(&["snapshot", ok_path.to_str().unwrap()]);
    assert_eq!(ok_doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    let nodes = ok_doc
        .get("nodes")
        .and_then(JsonValue::as_array)
        .expect("nodes array");
    assert_eq!(nodes.len(), 256);

    let err_path = dir.path.join("el257.wf");
    fs::write(&err_path, build(true)).unwrap();
    let err_doc = run_weft_json_expect_failure(&["snapshot", err_path.to_str().unwrap()]);
    assert_eq!(err_doc.get("ok").and_then(JsonValue::as_bool), Some(false));
    let diags = err_doc
        .get("diagnostics")
        .and_then(JsonValue::as_array)
        .expect("diagnostics array");
    assert_eq!(diags.len(), 1, "doc: {err_doc}");
    assert_eq!(
        diags[0].get("code").and_then(JsonValue::as_str),
        Some("snapshot.frame")
    );
    assert!(
        diags[0]
            .get("message")
            .and_then(JsonValue::as_str)
            .is_some_and(|m| m.contains("256")),
        "doc: {err_doc}"
    );
}

fn span_of(src: &str, needle: &str) -> (u64, u64) {
    let start = src
        .find(needle)
        .unwrap_or_else(|| panic!("fixture missing `{needle}`"));
    assert_eq!(
        src.matches(needle).count(),
        1,
        "fixture needle `{needle}` must be unique"
    );
    (start as u64, (start + needle.len()) as u64)
}

fn assert_span_slices(span: &JsonValue, src: &str, expected: &str) {
    let (exp_start, exp_end) = span_of(src, expected);
    let start = span.get("start").and_then(JsonValue::as_u64);
    let end = span.get("end").and_then(JsonValue::as_u64);
    assert_eq!(start, Some(exp_start));
    assert_eq!(end, Some(exp_end));
    let sliced = &src[start.unwrap() as usize..end.unwrap() as usize];
    assert_eq!(sliced, expected);
}

fn run_weft_raw(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .args(args)
        .output()
        .expect("spawn weft binary");
    let stdout = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.code() != Some(0) {
        panic!("weft exited with non-zero status (stdout: {stdout}, stderr: {stderr})");
    }
    stdout
}

#[test]
fn cli_snapshot_resolves_nodes_spans_and_style_sources_through_components() {
    let theme_src = concat!(
        "pub style pill {\n",
        "    radius: 6\n",
        "    bg: #112233\n",
        "}\n",
    );
    let card_src = concat!(
        "import \"./theme.wf\" { pill }\n",
        "\n",
        "pub component Card {\n",
        "    prop title: string\n",
        "    view {\n",
        "        Column {\n",
        "            Text(title).use(pill)\n",
        "            Frame {\n",
        "                slot\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
        "\n",
        "component Frame {\n",
        "    view {\n",
        "        Row {\n",
        "            Text(\"frame\")\n",
        "            slot\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let app_src = concat!(
        "import \"./card.wf\" { Card }\n",
        "\n",
        "component App {\n",
        "    state n: int = 1\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"head\")\n",
        "            Card(title: \"T{n}\") {\n",
        "                Button(\"Add\", on_click: { n = n + 1 }).bg(#445566)\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
    );

    let dir = TempDir::new();
    let theme_path = dir.path.join("theme.wf");
    let card_path = dir.path.join("card.wf");
    let entry_path = dir.path.join("app.wf");
    fs::write(&theme_path, theme_src).unwrap();
    fs::write(&card_path, card_src).unwrap();
    fs::write(&entry_path, app_src).unwrap();
    let entry_arg = entry_path.to_str().expect("temp path is UTF-8");

    // 1. Rendered index lists the exact seven built-in elements in preorder.
    let index_doc = run_weft_json(&["snapshot", entry_arg]);
    assert_eq!(
        index_doc.get("schema_version").and_then(JsonValue::as_u64),
        Some(1)
    );
    assert_eq!(index_doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(
        index_doc.get("file").and_then(JsonValue::as_str),
        Some("app.wf")
    );
    assert_eq!(
        index_doc.get("component").and_then(JsonValue::as_str),
        Some("App")
    );
    let nodes = index_doc
        .get("nodes")
        .and_then(JsonValue::as_array)
        .expect("nodes array");
    let expected_nodes: &[(&str, &str, Option<&str>)] = &[
        ("view[0]", "Column", None),
        ("view[0].0", "Text", Some("head")),
        ("view[0].1", "Column", None),
        ("view[0].1.0", "Text", Some("T1")),
        ("view[0].1.1", "Row", None),
        ("view[0].1.1.0", "Text", Some("frame")),
        ("view[0].1.1.1", "Button", Some("Add")),
    ];
    assert_eq!(nodes.len(), expected_nodes.len(), "doc: {index_doc}");
    for (node, &(exp_path, exp_tag, exp_text)) in nodes.iter().zip(expected_nodes) {
        assert_eq!(node.get("path").and_then(JsonValue::as_str), Some(exp_path));
        assert_eq!(node.get("tag").and_then(JsonValue::as_str), Some(exp_tag));
        let text = match node.get("text") {
            Some(JsonValue::Null) => None,
            Some(JsonValue::Str(s)) => Some(s.as_str()),
            other => panic!(
                "unexpected text field: {}",
                other.map_or_else(|| "missing".into(), ToString::to_string)
            ),
        };
        assert_eq!(text, exp_text);
    }

    // 2. `--node view[0].1` resolves to Card's Column in card.wf (not App's Card(...) call)
    //    and preserves the required `node` field order.
    let card_col_raw = run_weft_raw(&["snapshot", entry_arg, "--node", "view[0].1"]);
    assert!(
        card_col_raw.contains(
            r#""node":{"path":"view[0].1","tag":"Column","file":"card.wf","component":"Card","span":{"#
        ),
        "unexpected node field order: {card_col_raw}"
    );
    let card_col_doc = JsonParser::parse(&card_col_raw).expect("valid JSON");
    assert_eq!(
        card_col_doc
            .get("schema_version")
            .and_then(JsonValue::as_u64),
        Some(1)
    );
    assert_eq!(
        card_col_doc.get("file").and_then(JsonValue::as_str),
        Some("app.wf")
    );
    assert_eq!(
        card_col_doc.get("component").and_then(JsonValue::as_str),
        Some("App")
    );
    let card_col = card_col_doc.get("node").expect("node object");
    assert_eq!(
        card_col.get("path").and_then(JsonValue::as_str),
        Some("view[0].1")
    );
    assert_eq!(
        card_col.get("tag").and_then(JsonValue::as_str),
        Some("Column")
    );
    assert_eq!(
        card_col.get("file").and_then(JsonValue::as_str),
        Some("card.wf")
    );
    assert_eq!(
        card_col.get("component").and_then(JsonValue::as_str),
        Some("Card")
    );
    assert!(matches!(card_col.get("text"), Some(JsonValue::Null)));
    let card_col_text = concat!(
        "Column {\n",
        "            Text(title).use(pill)\n",
        "            Frame {\n",
        "                slot\n",
        "            }\n",
        "        }",
    );
    assert_span_slices(card_col.get("span").expect("span"), card_src, card_col_text);

    // 3. `--node view[0].1.0 --explain bg` resolves to Card's Text and theme.wf's `pill` definition.
    let title_doc = run_weft_json(&[
        "snapshot",
        entry_arg,
        "--node",
        "view[0].1.0",
        "--explain",
        "bg",
    ]);
    let title_node = title_doc.get("node").expect("node object");
    assert_eq!(
        title_node.get("path").and_then(JsonValue::as_str),
        Some("view[0].1.0")
    );
    assert_eq!(
        title_node.get("tag").and_then(JsonValue::as_str),
        Some("Text")
    );
    assert_eq!(
        title_node.get("file").and_then(JsonValue::as_str),
        Some("card.wf")
    );
    assert_eq!(
        title_node.get("component").and_then(JsonValue::as_str),
        Some("Card")
    );
    assert_eq!(
        title_node.get("text").and_then(JsonValue::as_str),
        Some("T1")
    );
    assert_span_slices(
        title_node.get("span").expect("span"),
        card_src,
        "Text(title).use(pill)",
    );
    let title_expl = title_doc.get("explanation").expect("explanation object");
    assert_eq!(
        title_expl.get("property").and_then(JsonValue::as_str),
        Some("bg")
    );
    let title_src = title_expl.get("source").expect("source object");
    assert_eq!(
        title_src.get("kind").and_then(JsonValue::as_str),
        Some("definition")
    );
    assert_eq!(
        title_src.get("definition").and_then(JsonValue::as_str),
        Some("pill")
    );
    assert_eq!(
        title_src.get("file").and_then(JsonValue::as_str),
        Some("theme.wf")
    );
    assert_span_slices(
        title_src.get("span").expect("source span"),
        theme_src,
        "bg: #112233",
    );

    // 4. `--node view[0].1.1.1 --explain bg` resolves forwarded slot Button back to app.wf / App.
    let btn_bg_doc = run_weft_json(&[
        "snapshot",
        entry_arg,
        "--node",
        "view[0].1.1.1",
        "--explain",
        "bg",
    ]);
    let btn_node = btn_bg_doc.get("node").expect("node object");
    assert_eq!(
        btn_node.get("path").and_then(JsonValue::as_str),
        Some("view[0].1.1.1")
    );
    assert_eq!(
        btn_node.get("tag").and_then(JsonValue::as_str),
        Some("Button")
    );
    assert_eq!(
        btn_node.get("file").and_then(JsonValue::as_str),
        Some("app.wf")
    );
    assert_eq!(
        btn_node.get("component").and_then(JsonValue::as_str),
        Some("App")
    );
    assert_eq!(
        btn_node.get("text").and_then(JsonValue::as_str),
        Some("Add")
    );
    let btn_text = r#"Button("Add", on_click: { n = n + 1 }).bg(#445566)"#;
    assert_span_slices(btn_node.get("span").expect("span"), app_src, btn_text);
    let btn_expl = btn_bg_doc.get("explanation").expect("explanation object");
    assert_eq!(
        btn_expl.get("property").and_then(JsonValue::as_str),
        Some("bg")
    );
    let btn_src = btn_expl.get("source").expect("source object");
    assert_eq!(
        btn_src.get("kind").and_then(JsonValue::as_str),
        Some("modifier")
    );
    assert!(matches!(btn_src.get("definition"), Some(JsonValue::Null)));
    assert_eq!(
        btn_src.get("file").and_then(JsonValue::as_str),
        Some("app.wf")
    );
    assert_span_slices(
        btn_src.get("span").expect("source span"),
        app_src,
        ".bg(#445566)",
    );

    // 5. `--node view[0].1.1.1 --explain radius` has a null source.
    let btn_radius_doc = run_weft_json(&[
        "snapshot",
        entry_arg,
        "--node",
        "view[0].1.1.1",
        "--explain",
        "radius",
    ]);
    let btn_radius_expl = btn_radius_doc
        .get("explanation")
        .expect("explanation object");
    assert_eq!(
        btn_radius_expl.get("property").and_then(JsonValue::as_str),
        Some("radius")
    );
    assert!(matches!(
        btn_radius_expl.get("source"),
        Some(JsonValue::Null)
    ));

    // 6. `--node view[0].1.2` is absent from the prepared frame and reports `snapshot.node`.
    let missing_doc =
        run_weft_json_expect_failure(&["snapshot", entry_arg, "--node", "view[0].1.2"]);
    assert_eq!(
        missing_doc.get("ok").and_then(JsonValue::as_bool),
        Some(false)
    );
    let missing_diags = missing_doc
        .get("diagnostics")
        .and_then(JsonValue::as_array)
        .expect("diagnostics array");
    assert_eq!(missing_diags.len(), 1, "doc: {missing_doc}");
    assert_eq!(
        missing_diags[0].get("code").and_then(JsonValue::as_str),
        Some("snapshot.node")
    );
    assert!(matches!(
        missing_diags[0].get("span"),
        Some(JsonValue::Null)
    ));

    // 7. When frame preparation fails, the same missing path reports `snapshot.frame`.
    let failing_app_src = concat!(
        "import \"./card.wf\" { Card }\n",
        "\n",
        "component App {\n",
        "    state n: int = 1\n",
        "    state z: int = 0\n",
        "    derived d: int = 1 / z\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"head\")\n",
        "            Card(title: \"T{n}\") {\n",
        "                Button(\"Add\", on_click: { n = n + 1 }).bg(#445566)\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    fs::write(&entry_path, failing_app_src).unwrap();
    let frame_err_doc =
        run_weft_json_expect_failure(&["snapshot", entry_arg, "--node", "view[0].1.2"]);
    assert_eq!(
        frame_err_doc.get("ok").and_then(JsonValue::as_bool),
        Some(false)
    );
    let frame_diags = frame_err_doc
        .get("diagnostics")
        .and_then(JsonValue::as_array)
        .expect("diagnostics array");
    assert_eq!(frame_diags.len(), 1, "doc: {frame_err_doc}");
    assert_eq!(
        frame_diags[0].get("code").and_then(JsonValue::as_str),
        Some("snapshot.frame")
    );
    assert!(matches!(frame_diags[0].get("span"), Some(JsonValue::Null)));
}

#[test]
fn cli_snapshot_formats_nested_component_and_style_paths_with_slashes() {
    let dir = TempDir::new();
    let sub = dir.path.join("ui");
    fs::create_dir(&sub).unwrap();
    let badge_src = concat!(
        "style pill { bg: #223344 }\n",
        "pub component Badge {\n",
        "    view {\n",
        "        Text(\"ok\").use(pill)\n",
        "    }\n",
        "}\n",
    );
    let app_src = concat!(
        "import \"./ui/badge.wf\" { Badge }\n",
        "component App {\n",
        "    view {\n",
        "        Badge()\n",
        "    }\n",
        "}\n",
    );
    fs::write(sub.join("badge.wf"), badge_src).unwrap();
    let entry = dir.path.join("app.wf");
    fs::write(&entry, app_src).unwrap();

    let doc = run_weft_json(&[
        "snapshot",
        entry.to_str().unwrap(),
        "--node",
        "view[0]",
        "--explain",
        "bg",
    ]);
    let node = doc.get("node").expect("node object");
    assert_eq!(
        node.get("file").and_then(JsonValue::as_str),
        Some("ui/badge.wf")
    );
    assert_eq!(
        node.get("component").and_then(JsonValue::as_str),
        Some("Badge")
    );
    assert_span_slices(
        node.get("span").expect("span"),
        badge_src,
        r#"Text("ok").use(pill)"#,
    );
    let source = doc
        .get("explanation")
        .and_then(|e| e.get("source"))
        .expect("source object");
    assert_eq!(
        source.get("file").and_then(JsonValue::as_str),
        Some("ui/badge.wf")
    );
    assert_span_slices(
        source.get("span").expect("source span"),
        badge_src,
        "bg: #223344",
    );
}

#[test]
fn cli_control_flow_passes_check_ir_and_snapshot() {
    let dir = TempDir::new();
    type ExpectedNode<'a> = (&'a str, &'a str, Option<&'a str>);
    let cases: &[(&str, &str, &str, &[ExpectedNode<'_>])] = &[
        (
            "if_app.wf",
            concat!(
                "component App {\n",
                "    state show: bool = true\n",
                "    view {\n",
                "        Column {\n",
                "            if show { Text(\"yes\") } else { Text(\"no\") }\n",
                "        }\n",
                "    }\n",
                "}\n",
            ),
            "node n1 if ",
            &[
                ("view[0]", "Column", None),
                ("view[0].0", "Text", Some("yes")),
            ],
        ),
        (
            "for_app.wf",
            concat!(
                "component App {\n",
                "    state items: list<int> = [1, 2]\n",
                "    view {\n",
                "        Column {\n",
                "            for item, idx in items key item {\n",
                "                Text(\"{idx}: {item}\")\n",
                "            }\n",
                "        }\n",
                "    }\n",
                "}\n",
            ),
            "node n1 for l0 item: int ",
            &[
                ("view[0]", "Column", None),
                ("view[0].0", "Text", Some("0: 1")),
                ("view[0].1", "Text", Some("1: 2")),
            ],
        ),
    ];

    for (filename, src, ir_fragment, expected_nodes) in cases {
        let entry = dir.path.join(filename);
        fs::write(&entry, src).unwrap();
        let entry_arg = entry.to_str().expect("temp path is UTF-8");

        // 1. `weft check` succeeds with exit 0.
        let check = Command::new(env!("CARGO_BIN_EXE_weft"))
            .args(["check", entry_arg])
            .output()
            .expect("spawn weft check");
        assert_eq!(
            check.status.code(),
            Some(0),
            "{filename}: weft check failed: {}",
            String::from_utf8_lossy(&check.stderr)
        );

        // 2. `weft ir` succeeds with exit 0 and prints the control-flow node.
        let ir = Command::new(env!("CARGO_BIN_EXE_weft"))
            .args(["ir", entry_arg])
            .output()
            .expect("spawn weft ir");
        assert_eq!(
            ir.status.code(),
            Some(0),
            "{filename}: weft ir failed: {}",
            String::from_utf8_lossy(&ir.stderr)
        );
        let ir_stdout = String::from_utf8(ir.stdout).expect("UTF-8 ir stdout");
        assert!(
            ir_stdout.contains(ir_fragment),
            "{filename}: missing `{ir_fragment}` in:\n{ir_stdout}"
        );

        // 3. `weft snapshot` (index and `--node`) succeeds and renders the expected elements.
        let index_doc = run_weft_json(&["snapshot", entry_arg]);
        assert_eq!(index_doc.get("ok").and_then(JsonValue::as_bool), Some(true));
        let nodes = index_doc
            .get("nodes")
            .and_then(JsonValue::as_array)
            .expect("nodes array");
        assert_eq!(nodes.len(), expected_nodes.len(), "{filename}: {index_doc}");
        for (node, &(exp_path, exp_tag, exp_text)) in nodes.iter().zip(*expected_nodes) {
            assert_eq!(node.get("path").and_then(JsonValue::as_str), Some(exp_path));
            assert_eq!(node.get("tag").and_then(JsonValue::as_str), Some(exp_tag));
            let text = match node.get("text") {
                Some(JsonValue::Null) => None,
                Some(JsonValue::Str(s)) => Some(s.as_str()),
                other => panic!(
                    "{filename}: unexpected text field: {}",
                    other.map_or_else(|| "missing".into(), ToString::to_string)
                ),
            };
            assert_eq!(text, exp_text, "{filename}");
        }

        let node_doc = run_weft_json(&["snapshot", entry_arg, "--node", "view[0].0"]);
        assert_eq!(node_doc.get("ok").and_then(JsonValue::as_bool), Some(true));
        let leaf = node_doc.get("node").expect("node object");
        assert_eq!(leaf.get("tag").and_then(JsonValue::as_str), Some("Text"));
        assert_eq!(
            leaf.get("text").and_then(JsonValue::as_str),
            expected_nodes[1].2
        );
    }
}

#[test]
fn cli_snapshot_keyed_list_with_component_slot_content_and_duplicate_key_error() {
    let card_src = concat!(
        "pub component Card {\n",
        "    prop heading: string\n",
        "    view {\n",
        "        Column {\n",
        "            Text(heading)\n",
        "            slot\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let app_src = concat!(
        "import \"./card.wf\" { Card }\n",
        "\n",
        "record Entry { id: string, title: string, note: string }\n",
        "\n",
        "component App {\n",
        "    state entries: list<Entry> = [\n",
        "        Entry(id: \"a\", title: \"First\", note: \"Alpha\"),\n",
        "        Entry(id: \"b\", title: \"Second\", note: \"Beta\"),\n",
        "    ]\n",
        "    view {\n",
        "        Column {\n",
        "            for entry in entries key entry.id {\n",
        "                Card(heading: entry.title) {\n",
        "                    Text(entry.note).color(#112233)\n",
        "                }\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
    );

    let dir = TempDir::new();
    let card_path = dir.path.join("card.wf");
    let app_path = dir.path.join("app.wf");
    fs::write(&card_path, card_src).unwrap();
    fs::write(&app_path, app_src).unwrap();
    let entry_arg = app_path.to_str().expect("temp path is UTF-8");

    // 1. Index lists both items spliced directly under the root Column (no loop/component steps).
    let index_doc = run_weft_json(&["snapshot", entry_arg]);
    assert_eq!(index_doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    let nodes = index_doc
        .get("nodes")
        .and_then(JsonValue::as_array)
        .expect("nodes array");
    let expected: &[(&str, &str, Option<&str>)] = &[
        ("view[0]", "Column", None),
        ("view[0].0", "Column", None),
        ("view[0].0.0", "Text", Some("First")),
        ("view[0].0.1", "Text", Some("Alpha")),
        ("view[0].1", "Column", None),
        ("view[0].1.0", "Text", Some("Second")),
        ("view[0].1.1", "Text", Some("Beta")),
    ];
    assert_eq!(nodes.len(), expected.len(), "doc: {index_doc}");
    for (node, &(exp_path, exp_tag, exp_text)) in nodes.iter().zip(expected) {
        assert_eq!(node.get("path").and_then(JsonValue::as_str), Some(exp_path));
        assert_eq!(node.get("tag").and_then(JsonValue::as_str), Some(exp_tag));
        let text = match node.get("text") {
            Some(JsonValue::Null) => None,
            Some(JsonValue::Str(s)) => Some(s.as_str()),
            other => panic!(
                "unexpected text field: {}",
                other.map_or_else(|| "missing".into(), ToString::to_string)
            ),
        };
        assert_eq!(text, exp_text);
    }

    // 2. `--node` into the second item's slot content resolves to `app.wf`, `App`, and its span.
    let slot_doc = run_weft_json(&[
        "snapshot",
        entry_arg,
        "--node",
        "view[0].1.1",
        "--explain",
        "color",
    ]);
    assert_eq!(slot_doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    let slot_node = slot_doc.get("node").expect("node object");
    assert_eq!(
        slot_node.get("path").and_then(JsonValue::as_str),
        Some("view[0].1.1")
    );
    assert_eq!(
        slot_node.get("tag").and_then(JsonValue::as_str),
        Some("Text")
    );
    assert_eq!(
        slot_node.get("file").and_then(JsonValue::as_str),
        Some("app.wf")
    );
    assert_eq!(
        slot_node.get("component").and_then(JsonValue::as_str),
        Some("App")
    );
    assert_eq!(
        slot_node.get("text").and_then(JsonValue::as_str),
        Some("Beta")
    );
    assert_span_slices(
        slot_node.get("span").expect("span"),
        app_src,
        "Text(entry.note).color(#112233)",
    );

    // 3. `--node` into the first item's Card heading resolves to `card.wf`, `Card`, and its span.
    let heading_doc = run_weft_json(&["snapshot", entry_arg, "--node", "view[0].0.0"]);
    let heading_node = heading_doc.get("node").expect("node object");
    assert_eq!(
        heading_node.get("file").and_then(JsonValue::as_str),
        Some("card.wf")
    );
    assert_eq!(
        heading_node.get("component").and_then(JsonValue::as_str),
        Some("Card")
    );
    assert_eq!(
        heading_node.get("text").and_then(JsonValue::as_str),
        Some("First")
    );
    assert_span_slices(
        heading_node.get("span").expect("span"),
        card_src,
        "Text(heading)",
    );

    // 4. Duplicate key reports `snapshot.frame` with the defined message.
    let dup_src = app_src.replace(r#"id: "b""#, r#"id: "a""#);
    fs::write(&app_path, &dup_src).unwrap();
    let dup_doc = run_weft_json_expect_failure(&["snapshot", entry_arg]);
    assert_eq!(dup_doc.get("ok").and_then(JsonValue::as_bool), Some(false));
    let diags = dup_doc
        .get("diagnostics")
        .and_then(JsonValue::as_array)
        .expect("diagnostics array");
    assert_eq!(diags.len(), 1, "doc: {dup_doc}");
    assert_eq!(
        diags[0].get("code").and_then(JsonValue::as_str),
        Some("snapshot.frame")
    );
    assert!(
        diags[0]
            .get("message")
            .and_then(JsonValue::as_str)
            .is_some_and(|m| m.contains(r#"duplicate key `"a"` in `for`"#)),
        "doc: {dup_doc}"
    );
    assert!(matches!(diags[0].get("span"), Some(JsonValue::Null)));
}

#[test]
fn cli_snapshot_context_provided_shadowed_default_and_failing_default() {
    let theme_src = "pub context theme: string = \"default\"\n";
    let app_src = concat!(
        "import \"./theme.wf\" { theme }\n",
        "\n",
        "component App {\n",
        "    view {\n",
        "        Column {\n",
        "            Reader()\n",
        "            Top()\n",
        "        }\n",
        "    }\n",
        "}\n",
        "\n",
        "component Top {\n",
        "    provide theme = \"provided\"\n",
        "    view {\n",
        "        Column {\n",
        "            Reader()\n",
        "            Middle()\n",
        "        }\n",
        "    }\n",
        "}\n",
        "\n",
        "component Middle {\n",
        "    provide theme = \"shadowed\"\n",
        "    view { Reader() }\n",
        "}\n",
        "\n",
        "component Reader {\n",
        "    inject theme\n",
        "    view { Text(theme) }\n",
        "}\n",
    );

    let dir = TempDir::new();
    let theme_path = dir.path.join("theme.wf");
    let app_path = dir.path.join("app.wf");
    fs::write(&theme_path, theme_src).unwrap();
    fs::write(&app_path, app_src).unwrap();
    let entry_arg = app_path.to_str().expect("temp path is UTF-8");

    let doc = run_weft_json(&["snapshot", entry_arg]);
    assert_eq!(doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    let nodes = doc
        .get("nodes")
        .and_then(JsonValue::as_array)
        .expect("nodes array");
    let expected: &[(&str, &str, Option<&str>)] = &[
        ("view[0]", "Column", None),
        ("view[0].0", "Text", Some("default")),
        ("view[0].1", "Column", None),
        ("view[0].1.0", "Text", Some("provided")),
        ("view[0].1.1", "Text", Some("shadowed")),
    ];
    assert_eq!(nodes.len(), expected.len(), "doc: {doc}");
    for (node, &(exp_path, exp_tag, exp_text)) in nodes.iter().zip(expected) {
        assert_eq!(node.get("path").and_then(JsonValue::as_str), Some(exp_path));
        assert_eq!(node.get("tag").and_then(JsonValue::as_str), Some(exp_tag));
        let text = match node.get("text") {
            Some(JsonValue::Null) => None,
            Some(JsonValue::Str(s)) => Some(s.as_str()),
            other => panic!(
                "unexpected text field: {}",
                other.map_or_else(|| "missing".into(), ToString::to_string)
            ),
        };
        assert_eq!(text, exp_text);
    }

    // Failing context default reports `snapshot.frame` with the defined error message.
    let failing_src = concat!(
        "context broken: int = 1 / (1 - 1)\n",
        "component App {\n",
        "    view { Text(\"ok\") }\n",
        "}\n",
    );
    fs::write(&app_path, failing_src).unwrap();
    let fail_doc = run_weft_json_expect_failure(&["snapshot", entry_arg]);
    assert_eq!(fail_doc.get("ok").and_then(JsonValue::as_bool), Some(false));
    let diags = fail_doc
        .get("diagnostics")
        .and_then(JsonValue::as_array)
        .expect("diagnostics array");
    assert_eq!(diags.len(), 1, "doc: {fail_doc}");
    assert_eq!(
        diags[0].get("code").and_then(JsonValue::as_str),
        Some("snapshot.frame")
    );
    assert!(
        diags[0]
            .get("message")
            .and_then(JsonValue::as_str)
            .is_some_and(|m| m.contains("default of context `broken` failed: ")),
        "doc: {fail_doc}"
    );
    assert!(matches!(diags[0].get("span"), Some(JsonValue::Null)));
}

#[test]
fn cli_snapshot_does_not_run_lifecycle_hooks() {
    let app_src = concat!(
        "component App {\n",
        "    state label: string = \"before\"\n",
        "    on_mount { label = \"after\" }\n",
        "    view {\n",
        "        Column {\n",
        "            Text(label)\n",
        "            Banner()\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Banner {\n",
        "    state title: string = \"child-before\"\n",
        "    on_mount { title = \"child-after\" }\n",
        "    view { Text(title) }\n",
        "}\n",
    );

    let dir = TempDir::new();
    let app_path = dir.path.join("app.wf");
    fs::write(&app_path, app_src).unwrap();
    let entry_arg = app_path.to_str().expect("temp path is UTF-8");

    let doc = run_weft_json(&["snapshot", entry_arg]);
    assert_eq!(doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    let nodes = doc
        .get("nodes")
        .and_then(JsonValue::as_array)
        .expect("nodes array");
    let expected: &[(&str, &str, Option<&str>)] = &[
        ("view[0]", "Column", None),
        ("view[0].0", "Text", Some("before")),
        ("view[0].1", "Text", Some("child-before")),
    ];
    assert_eq!(nodes.len(), expected.len(), "doc: {doc}");
    for (node, &(exp_path, exp_tag, exp_text)) in nodes.iter().zip(expected) {
        assert_eq!(node.get("path").and_then(JsonValue::as_str), Some(exp_path));
        assert_eq!(node.get("tag").and_then(JsonValue::as_str), Some(exp_tag));
        let text = match node.get("text") {
            Some(JsonValue::Null) => None,
            Some(JsonValue::Str(s)) => Some(s.as_str()),
            other => panic!(
                "unexpected text field: {}",
                other.map_or_else(|| "missing".into(), ToString::to_string)
            ),
        };
        assert_eq!(text, exp_text);
    }

    let node_doc = run_weft_json(&["snapshot", entry_arg, "--node", "view[0].0"]);
    assert_eq!(node_doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(
        node_doc
            .get("node")
            .and_then(|n| n.get("text"))
            .and_then(JsonValue::as_str),
        Some("before")
    );
}

fn checklist_entry_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/checklist/app.wf")
}

#[test]
fn cli_check_contract_for_checklist() {
    let entry = checklist_entry_path();
    let entry_arg = entry.to_str().expect("checklist path is UTF-8");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .args(["check", entry_arg])
        .output()
        .expect("spawn weft check");
    let stdout = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let stderr = String::from_utf8(output.stderr).expect("stderr must be UTF-8");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft check failed (stdout: {stdout}, stderr: {stderr})"
    );
    assert!(stderr.is_empty(), "expected empty stderr, got: {stderr}");
    assert!(
        stdout.starts_with("ok: "),
        "expected ok confirmation line on stdout, got: {stdout}"
    );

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
fn cli_snapshot_index_contract_for_checklist() {
    let entry = checklist_entry_path();
    let entry_arg = entry.to_str().expect("checklist path is UTF-8");
    let doc = run_weft_json(&["snapshot", entry_arg]);

    assert_eq!(
        doc.get("schema_version").and_then(JsonValue::as_u64),
        Some(1)
    );
    assert_eq!(doc.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(doc.get("file").and_then(JsonValue::as_str), Some("app.wf"));
    assert_eq!(
        doc.get("component").and_then(JsonValue::as_str),
        Some("ChecklistApp")
    );
    let window = doc.get("window").expect("window object");
    assert_eq!(
        window.get("background").and_then(JsonValue::as_str),
        Some("#181818ff")
    );
    let window_theme = window.get("theme").expect("window.theme object");
    assert_eq!(
        window_theme.get("file").and_then(JsonValue::as_str),
        Some("styles.wf")
    );
    assert_eq!(
        window_theme.get("name").and_then(JsonValue::as_str),
        Some("dark")
    );

    let nodes = doc
        .get("nodes")
        .and_then(JsonValue::as_array)
        .expect("nodes array");
    let expected: &[(&str, &str, Option<&str>)] = &[
        ("view[0]", "Column", None),
        ("view[0].0", "Row", None),
        ("view[0].0.0", "Text", Some("Weft Checklist")),
        ("view[0].0.1", "Button", Some("Light Theme")),
        ("view[0].1", "Row", None),
        ("view[0].1.0", "Button", Some("+ Add")),
        ("view[0].1.1", "Button", Some("Hide Done")),
        ("view[0].1.2", "Button", Some("Scope: Work")),
        ("view[0].1.3", "Text", Some("Tasks: 3")),
        (
            "view[0].2",
            "Text",
            Some("Click a task title to select it, switch themes, or narrow the window to wrap long task titles."),
        ),
        ("view[0].3", "Text", Some("Nothing selected")),
        ("view[0].4", "Column", None),
        ("view[0].4.0", "Row", None),
        ("view[0].4.0.0", "Button", Some("[x]")),
        ("view[0].4.0.1", "Text", Some("[Work]")),
        ("view[0].4.0.2", "Button", Some("1. Write RFC")),
        ("view[0].4.0.3", "Button", Some("Del")),
        ("view[0].4.1", "Row", None),
        ("view[0].4.1.0", "Button", Some("[ ]")),
        ("view[0].4.1.1", "Text", Some("[Work]")),
        (
            "view[0].4.1.2",
            "Button",
            Some("2. Update checklist themes and wrapping rows"),
        ),
        ("view[0].4.1.3", "Button", Some("Del")),
        ("view[0].4.2", "Row", None),
        ("view[0].4.2.0", "Button", Some("[ ]")),
        ("view[0].4.2.1", "Text", Some("[Work]")),
        ("view[0].4.2.2", "Button", Some("3. Run checks")),
        ("view[0].4.2.3", "Button", Some("Del")),
        ("view[0].5", "Row", None),
        ("view[0].5.0", "Text", Some("Starting...")),
        (
            "view[0].5.1",
            "Text",
            Some("Mounted: 0 | Unmounted: 0 | Active: 0"),
        ),
    ];

    assert_eq!(nodes.len(), expected.len(), "doc: {doc}");
    for (node, &(exp_path, exp_tag, exp_text)) in nodes.iter().zip(expected) {
        assert_eq!(node.get("path").and_then(JsonValue::as_str), Some(exp_path));
        assert_eq!(node.get("tag").and_then(JsonValue::as_str), Some(exp_tag));
        let text = match node.get("text") {
            Some(JsonValue::Null) => None,
            Some(JsonValue::Str(s)) => Some(s.as_str()),
            other => panic!(
                "unexpected text field: {}",
                other.map_or_else(|| "missing".into(), ToString::to_string)
            ),
        };
        assert_eq!(text, exp_text);
    }
}

#[test]
fn cli_snapshot_fails_and_check_succeeds_when_stored_defaults_exceed_cell_budget() {
    let dir = TempDir::new();
    let app_path = dir.path.join("over_budget.wf");

    let zeros = format!("[{}0]", "0, ".repeat(4095));
    let mut src = format!("record Big {{ a: list<int> = {zeros} }}\n");
    for n in 0..257 {
        src.push_str(&format!(
            "record C{n} {{ c: list<int> = Big().a.set_at(0, {n}) }}\n"
        ));
    }
    src.push_str("component App { view { Text(\"ok\") } }\n");
    fs::write(&app_path, &src).unwrap();
    let entry_arg = app_path.to_str().expect("temp path is UTF-8");

    // Checking evaluates no default, so `weft check` succeeds in both text and JSON modes.
    let check_out = Command::new(env!("CARGO_BIN_EXE_weft"))
        .args(["check", entry_arg])
        .output()
        .expect("spawn weft check");
    let check_stdout = String::from_utf8(check_out.stdout).expect("stdout must be UTF-8");
    let check_stderr = String::from_utf8(check_out.stderr).expect("stderr must be UTF-8");
    assert_eq!(
        check_out.status.code(),
        Some(0),
        "weft check failed (stdout: {check_stdout}, stderr: {check_stderr})"
    );
    assert!(check_stderr.is_empty(), "unexpected stderr: {check_stderr}");
    assert!(
        check_stdout.starts_with("ok: "),
        "expected ok confirmation line on stdout, got: {check_stdout}"
    );

    let check_json = run_weft_json(&["check", entry_arg, "--format", "json"]);
    assert_eq!(
        check_json.get("ok").and_then(JsonValue::as_bool),
        Some(true)
    );
    assert!(
        check_json
            .get("diagnostics")
            .and_then(JsonValue::as_array)
            .is_some_and(|d| d.is_empty()),
        "expected empty diagnostics, got: {check_json}"
    );

    // `weft snapshot` instantiates the generation, evaluates defaults, and exits 1 with
    // `snapshot.frame` when stored defaults exceed the 1,048,576-cell budget.
    let snap_out = Command::new(env!("CARGO_BIN_EXE_weft"))
        .args(["snapshot", entry_arg])
        .output()
        .expect("spawn weft snapshot");
    let snap_stdout = String::from_utf8(snap_out.stdout).expect("stdout must be UTF-8");
    let snap_stderr = String::from_utf8(snap_out.stderr).expect("stderr must be UTF-8");
    assert_eq!(
        snap_out.status.code(),
        Some(1),
        "expected exit code 1 (stdout: {snap_stdout}, stderr: {snap_stderr})"
    );
    assert!(
        snap_stderr.is_empty(),
        "expected empty stderr on JSON error, got: {snap_stderr}"
    );
    let snap_doc = JsonParser::parse(&snap_stdout)
        .unwrap_or_else(|err| panic!("invalid JSON stdout ({err}): {snap_stdout}"));
    assert_eq!(snap_doc.get("ok").and_then(JsonValue::as_bool), Some(false));
    let diags = snap_doc
        .get("diagnostics")
        .and_then(JsonValue::as_array)
        .expect("diagnostics array");
    assert_eq!(diags.len(), 1, "doc: {snap_doc}");
    assert_eq!(
        diags[0].get("code").and_then(JsonValue::as_str),
        Some("snapshot.frame")
    );
    assert!(matches!(diags[0].get("span"), Some(JsonValue::Null)));
    let msg = diags[0]
        .get("message")
        .and_then(JsonValue::as_str)
        .expect("diagnostic message");
    assert!(
        msg.contains("default of field `c` of record `C255` failed: "),
        "unexpected message: {msg}"
    );
    assert!(
        msg.contains(
            "retained list elements, record fields and `some` values exceeded maximum budget (1048576 cells)"
        ),
        "unexpected message: {msg}"
    );
}

#[test]
fn cli_snapshot_style_includes_flex_fields_and_explain_grow() {
    let dir = TempDir::new();
    let app_path = dir.path.join("app.wf");
    let src = concat!(
        "style flex_item {\n",
        "    grow: 1.5\n",
        "    shrink: 0\n",
        "    min_width: 40\n",
        "    max_width: 240\n",
        "    min_height: 16\n",
        "    max_height: 120\n",
        "}\n",
        "component App {\n",
        "    view {\n",
        "        Row {\n",
        "            Text(\"plain\")\n",
        "            Text(\"styled\").use(flex_item)\n",
        "            Button(\"override\").use(flex_item).grow(2)\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    fs::write(&app_path, src).unwrap();
    let entry_arg = app_path.to_str().expect("temp path is UTF-8");

    // 1. Default flex style fields appear after "color" with schema_version 1.
    let plain_raw = run_weft_raw(&["snapshot", entry_arg, "--node", "view[0].0"]);
    assert!(
        plain_raw.contains(
            r##""color":"#ffffffff","grow":0,"shrink":1,"min_width":null,"max_width":null,"min_height":null,"max_height":null,"opacity":1,"clip":null,"shadow":null}"##
        ),
        "unexpected plain style JSON: {plain_raw}"
    );
    let plain_doc = JsonParser::parse(&plain_raw).expect("valid JSON");
    assert_eq!(
        plain_doc.get("schema_version").and_then(JsonValue::as_u64),
        Some(1)
    );

    // 2. Explicit flex style fields and `--explain grow` tracing a style definition.
    let styled_raw = run_weft_raw(&[
        "snapshot",
        entry_arg,
        "--node",
        "view[0].1",
        "--explain",
        "grow",
    ]);
    assert!(
        styled_raw.contains(
            r##""color":"#ffffffff","grow":1.5,"shrink":0,"min_width":40,"max_width":240,"min_height":16,"max_height":120,"opacity":1,"clip":null,"shadow":null}"##
        ),
        "unexpected styled JSON: {styled_raw}"
    );
    let styled_doc = JsonParser::parse(&styled_raw).expect("valid JSON");
    assert_eq!(
        styled_doc.get("schema_version").and_then(JsonValue::as_u64),
        Some(1)
    );
    let expl = styled_doc.get("explanation").expect("explanation");
    assert_eq!(
        expl.get("property").and_then(JsonValue::as_str),
        Some("grow")
    );
    let source = expl.get("source").expect("source");
    assert_eq!(
        source.get("kind").and_then(JsonValue::as_str),
        Some("definition")
    );
    assert_eq!(
        source.get("definition").and_then(JsonValue::as_str),
        Some("flex_item")
    );
    assert_span_slices(source.get("span").expect("span"), src, "grow: 1.5");

    // 3. `--explain grow` tracing a modifier override, and `--explain max_width` from definition.
    let over_doc = run_weft_json(&[
        "snapshot",
        entry_arg,
        "--node",
        "view[0].2",
        "--explain",
        "grow",
    ]);
    let over_src = over_doc
        .get("explanation")
        .and_then(|e| e.get("source"))
        .expect("modifier source");
    assert_eq!(
        over_src.get("kind").and_then(JsonValue::as_str),
        Some("modifier")
    );
    assert_span_slices(over_src.get("span").expect("span"), src, ".grow(2)");

    for prop in [
        "shrink",
        "min_width",
        "max_width",
        "min_height",
        "max_height",
    ] {
        let doc = run_weft_json(&[
            "snapshot",
            entry_arg,
            "--node",
            "view[0].1",
            "--explain",
            prop,
        ]);
        let expl = doc.get("explanation").expect("explanation");
        assert_eq!(expl.get("property").and_then(JsonValue::as_str), Some(prop));
        assert_eq!(
            expl.get("source")
                .and_then(|s| s.get("definition"))
                .and_then(JsonValue::as_str),
            Some("flex_item")
        );
    }
}

#[test]
fn cli_snapshot_reports_window_and_node_themes_with_resolved_values_and_defaults() {
    // 1. Built-in theme (examples/counter): `window` right after `viewport` and `node.theme`
    //    right after `text`, while `nodes` index entries stay unchanged.
    let counter_entry = counter_entry_path();
    let counter_arg = counter_entry.to_str().expect("counter path is UTF-8");
    let counter_index_raw = run_weft_raw(&["snapshot", counter_arg]);
    assert!(
        counter_index_raw.contains(
            r##""viewport":{"width":560,"height":380},"window":{"background":"#181818ff","theme":null},"nodes":["##
        ),
        "unexpected counter index header: {counter_index_raw}"
    );
    let counter_index = JsonParser::parse(&counter_index_raw).expect("valid JSON");
    assert_eq!(
        counter_index
            .get("schema_version")
            .and_then(JsonValue::as_u64),
        Some(1)
    );
    let first_indexed = &counter_index
        .get("nodes")
        .and_then(JsonValue::as_array)
        .expect("nodes")[0];
    assert!(
        first_indexed.get("theme").is_none(),
        "nodes index entries must not gain `theme`: {first_indexed}"
    );

    let counter_node_raw = run_weft_raw(&["snapshot", counter_arg, "--node", "view[0].0"]);
    assert!(
        counter_node_raw.contains(
            r##""viewport":{"width":560,"height":380},"window":{"background":"#181818ff","theme":null},"node":{"##
        ),
        "unexpected counter node header: {counter_node_raw}"
    );
    assert!(
        counter_node_raw.contains(r#""text":"Weft Native GPU Counter","theme":null,"rect":{"#),
        "expected node.theme right after text: {counter_node_raw}"
    );

    // 2. Multi-file project with nested `ui/themes.wf`, root `light` theme, `Card` overriding to
    //    `dark`, and slot content written in `app.wf` rendered inside `Card`'s outlet.
    let dir = TempDir::new();
    let ui_dir = dir.path.join("ui");
    fs::create_dir(&ui_dir).unwrap();
    let themes_src = concat!(
        "pub theme light {\n",
        "    window_bg: #f5f6f7\n",
        "    text: #111111\n",
        "    button_bg: #d1d2d3\n",
        "    button_hover_bg: #c1c2c3\n",
        "    surface: #ffffff\n",
        "    border: #999999\n",
        "    gap: 14\n",
        "    button_padding: 12\n",
        "    font_size: 18\n",
        "    button_radius: 6\n",
        "}\n",
        "pub theme dark {\n",
        "    window_bg: #0a0b0c\n",
        "    text: #eeeeee\n",
        "    button_bg: #313233\n",
        "    button_hover_bg: #414243\n",
        "    surface: #202122\n",
        "    border: #555657\n",
        "    gap: 8\n",
        "    button_padding: 10\n",
        "    font_size: 15\n",
        "    button_radius: 9\n",
        "}\n",
    );
    let card_src = concat!(
        "import \"./ui/themes.wf\" { dark }\n",
        "pub component Card {\n",
        "    theme = dark\n",
        "    view {\n",
        "        Column.bg(theme.surface).border(theme.gap, theme.border) {\n",
        "            Text(\"InCard\")\n",
        "            slot\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let app_src = concat!(
        "import \"./ui/themes.wf\" { light }\n",
        "import \"./card.wf\" { Card }\n",
        "component App {\n",
        "    theme = light\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"RootText\")\n",
        "            Button(\"RootBtn\")\n",
        "            Card {\n",
        "                Button(\"SlotBtn\")\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    fs::write(ui_dir.join("themes.wf"), themes_src).unwrap();
    fs::write(dir.path.join("card.wf"), card_src).unwrap();
    let entry = dir.path.join("app.wf");
    fs::write(&entry, app_src).unwrap();
    let entry_arg = entry.to_str().expect("temp path is UTF-8");

    // Index snapshot carries root `window` background and theme with `/` path separators.
    let index_raw = run_weft_raw(&["snapshot", entry_arg]);
    assert!(
        index_raw.contains(
            r##""viewport":{"width":560,"height":380},"window":{"background":"#f5f6f7ff","theme":{"file":"ui/themes.wf","name":"light"}},"nodes":["##
        ),
        "unexpected themed index header: {index_raw}"
    );

    // Unstyled Button under root `light`: effective padding, radius, size, color, paint;
    // style.bg and style.hover_bg remain null.
    let root_btn_raw = run_weft_raw(&["snapshot", entry_arg, "--node", "view[0].1"]);
    assert!(
        root_btn_raw.contains(
            r#""text":"RootBtn","theme":{"file":"ui/themes.wf","name":"light"},"rect":{"#
        ),
        "unexpected root button theme field: {root_btn_raw}"
    );
    let root_btn_doc = JsonParser::parse(&root_btn_raw).expect("valid JSON");
    let root_btn_style = root_btn_doc
        .get("node")
        .and_then(|n| n.get("style"))
        .expect("style");
    assert_eq!(
        root_btn_style.get("padding_x").and_then(JsonValue::as_u64),
        Some(12)
    );
    assert_eq!(
        root_btn_style.get("padding_y").and_then(JsonValue::as_u64),
        Some(12)
    );
    assert!(matches!(root_btn_style.get("bg"), Some(JsonValue::Null)));
    assert!(matches!(
        root_btn_style.get("hover_bg"),
        Some(JsonValue::Null)
    ));
    assert_eq!(
        root_btn_style.get("radius").and_then(JsonValue::as_u64),
        Some(6)
    );
    assert_eq!(
        root_btn_style.get("size").and_then(JsonValue::as_u64),
        Some(18)
    );
    assert_eq!(
        root_btn_style.get("color").and_then(JsonValue::as_str),
        Some("#111111ff")
    );
    let root_btn_paint = root_btn_doc
        .get("node")
        .and_then(|n| n.get("paint"))
        .expect("paint");
    assert_eq!(
        root_btn_paint.get("background").and_then(JsonValue::as_str),
        Some("#d1d2d3ff")
    );
    assert_eq!(
        root_btn_paint
            .get("hover_background")
            .and_then(JsonValue::as_str),
        Some("#c1c2c3ff")
    );

    // Unstyled Text under root `light`: non-button padding and radius stay 0.
    let root_txt_doc = run_weft_json(&["snapshot", entry_arg, "--node", "view[0].0"]);
    let root_txt_style = root_txt_doc
        .get("node")
        .and_then(|n| n.get("style"))
        .expect("style");
    assert_eq!(
        root_txt_style.get("padding_x").and_then(JsonValue::as_u64),
        Some(0)
    );
    assert_eq!(
        root_txt_style.get("padding_y").and_then(JsonValue::as_u64),
        Some(0)
    );
    assert_eq!(
        root_txt_style.get("radius").and_then(JsonValue::as_u64),
        Some(0)
    );
    assert_eq!(
        root_txt_style.get("size").and_then(JsonValue::as_u64),
        Some(18)
    );
    assert_eq!(
        root_txt_style.get("color").and_then(JsonValue::as_str),
        Some("#111111ff")
    );

    // Card's Column resolves token bg & border in `dark`.
    let card_doc = run_weft_json(&["snapshot", entry_arg, "--node", "view[0].2"]);
    let card_node = card_doc.get("node").expect("card node");
    assert_eq!(
        card_node
            .get("theme")
            .and_then(|t| t.get("name"))
            .and_then(JsonValue::as_str),
        Some("dark")
    );
    let card_style = card_node.get("style").expect("card style");
    assert_eq!(
        card_style.get("bg").and_then(JsonValue::as_str),
        Some("#202122ff")
    );
    let card_border = card_style.get("border").expect("card border");
    assert_eq!(
        card_border.get("width").and_then(JsonValue::as_u64),
        Some(8)
    );
    assert_eq!(
        card_border.get("color").and_then(JsonValue::as_str),
        Some("#555657ff")
    );

    // SlotBtn is authored in `app.wf`, yet rendered by `Card`, so its active theme and defaults
    // come from `dark`, while `window.theme` stays `light`.
    let slot_btn_doc = run_weft_json(&["snapshot", entry_arg, "--node", "view[0].2.1"]);
    assert_eq!(
        slot_btn_doc
            .get("window")
            .and_then(|w| w.get("theme"))
            .and_then(|t| t.get("name"))
            .and_then(JsonValue::as_str),
        Some("light")
    );
    let slot_btn = slot_btn_doc.get("node").expect("slot btn");
    assert_eq!(
        slot_btn.get("file").and_then(JsonValue::as_str),
        Some("app.wf")
    );
    assert_eq!(
        slot_btn
            .get("theme")
            .and_then(|t| t.get("file"))
            .and_then(JsonValue::as_str),
        Some("ui/themes.wf")
    );
    assert_eq!(
        slot_btn
            .get("theme")
            .and_then(|t| t.get("name"))
            .and_then(JsonValue::as_str),
        Some("dark")
    );
    let slot_style = slot_btn.get("style").expect("slot style");
    assert_eq!(
        slot_style.get("padding_x").and_then(JsonValue::as_u64),
        Some(10)
    );
    assert_eq!(
        slot_style.get("radius").and_then(JsonValue::as_u64),
        Some(9)
    );
    assert_eq!(slot_style.get("size").and_then(JsonValue::as_u64), Some(15));
    assert_eq!(
        slot_style.get("color").and_then(JsonValue::as_str),
        Some("#eeeeeeff")
    );
    let slot_paint = slot_btn.get("paint").expect("slot paint");
    assert_eq!(
        slot_paint.get("background").and_then(JsonValue::as_str),
        Some("#313233ff")
    );
    assert_eq!(
        slot_paint
            .get("hover_background")
            .and_then(JsonValue::as_str),
        Some("#414243ff")
    );
}

#[test]
fn cli_snapshot_explain_reports_tokens_defaults_borders_and_hover_bg_fallback() {
    let dir = TempDir::new();
    let app_path = dir.path.join("app.wf");
    let src = concat!(
        "theme light {\n",
        "    surface: #f4f4f4\n",
        "    accent: #2563eb\n",
        "    danger: #dc2626\n",
        "    border: #cbd5e1\n",
        "    gap: 12\n",
        "    button_padding: 9\n",
        "    button_radius: 5\n",
        "    font_size: 16\n",
        "}\n",
        "style card_both {\n",
        "    bg: theme.surface\n",
        "    border: (theme.gap, theme.border)\n",
        "    max_width: theme.gap\n",
        "}\n",
        "component App {\n",
        "    state w: int = 80\n",
        "    theme = light\n",
        "    view {\n",
        "        Column {\n",
        "            Column(width: w).use(card_both)\n",
        "            Column.border(2, theme.border)\n",
        "            Column.border(theme.gap, #112233)\n",
        "            Column.border(2, #112233)\n",
        "            Text(\"plain\")\n",
        "            Button(\"plain_btn\")\n",
        "            Button(\"tok_bg_btn\").bg(theme.accent)\n",
        "            Button(\"lit_bg_btn\").bg(#112233)\n",
        "            Button(\"tok_hover_btn\").bg(theme.accent).hover_bg(theme.danger)\n",
        "            Button(\"lit_hover_btn\").bg(theme.accent).hover_bg(#112233)\n",
        "            Button(\"partial_pad_btn\").padding_x(20)\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    fs::write(&app_path, src).unwrap();
    let entry_arg = app_path.to_str().expect("temp path is UTF-8");

    let explain = |node_path: &str, prop: &str| -> JsonValue {
        let doc = run_weft_json(&[
            "snapshot",
            entry_arg,
            "--node",
            node_path,
            "--explain",
            prop,
        ]);
        doc.get("explanation").expect("explanation object").clone()
    };

    // 1. Style definition token reference + reactive binding + container unwritten properties.
    let col_bg = explain("view[0].0", "bg");
    assert_eq!(
        col_bg.get("token").and_then(JsonValue::as_str),
        Some("surface")
    );
    assert_eq!(
        col_bg
            .get("source")
            .and_then(|s| s.get("definition"))
            .and_then(JsonValue::as_str),
        Some("card_both")
    );
    let col_max_w = explain("view[0].0", "max_width");
    assert_eq!(
        col_max_w.get("token").and_then(JsonValue::as_str),
        Some("gap")
    );
    let col_width_binding = explain("view[0].0", "width");
    assert!(matches!(
        col_width_binding.get("token"),
        Some(JsonValue::Null)
    ));
    assert_eq!(
        col_width_binding
            .get("source")
            .and_then(|s| s.get("kind"))
            .and_then(JsonValue::as_str),
        Some("argument")
    );
    // Column without hover_bg writer has null token even though bg is a token.
    let col_hover = explain("view[0].0", "hover_bg");
    assert!(matches!(col_hover.get("source"), Some(JsonValue::Null)));
    assert!(matches!(col_hover.get("token"), Some(JsonValue::Null)));
    // Column unwritten padding/radius/size/color have no default tokens.
    for prop in ["padding_x", "padding_y", "radius", "size", "color", "bg"] {
        let root_expl = explain("view[0]", prop);
        assert!(
            matches!(root_expl.get("token"), Some(JsonValue::Null)),
            "Column unwritten `{prop}` must have null token, got: {root_expl}"
        );
    }

    // 2. `border` token reporting: both tokens, color only, width only, literal only, absent.
    let border_both = explain("view[0].0", "border");
    let border_both_tok = border_both.get("token").expect("border token object");
    assert_eq!(
        border_both_tok.get("width").and_then(JsonValue::as_str),
        Some("gap")
    );
    assert_eq!(
        border_both_tok.get("color").and_then(JsonValue::as_str),
        Some("border")
    );

    let border_color = explain("view[0].1", "border");
    let border_color_tok = border_color
        .get("token")
        .expect("border color token object");
    assert!(matches!(
        border_color_tok.get("width"),
        Some(JsonValue::Null)
    ));
    assert_eq!(
        border_color_tok.get("color").and_then(JsonValue::as_str),
        Some("border")
    );

    let border_width = explain("view[0].2", "border");
    let border_width_tok = border_width
        .get("token")
        .expect("border width token object");
    assert_eq!(
        border_width_tok.get("width").and_then(JsonValue::as_str),
        Some("gap")
    );
    assert!(matches!(
        border_width_tok.get("color"),
        Some(JsonValue::Null)
    ));

    let border_lit = explain("view[0].3", "border");
    assert!(matches!(border_lit.get("token"), Some(JsonValue::Null)));

    let border_none = explain("view[0]", "border");
    assert!(matches!(border_none.get("token"), Some(JsonValue::Null)));

    // 3. Default tokens on unstyled `Text` (`view[0].4`).
    assert_eq!(
        explain("view[0].4", "size")
            .get("token")
            .and_then(JsonValue::as_str),
        Some("font_size")
    );
    assert_eq!(
        explain("view[0].4", "color")
            .get("token")
            .and_then(JsonValue::as_str),
        Some("text")
    );
    for prop in [
        "bg",
        "hover_bg",
        "padding_x",
        "padding_y",
        "radius",
        "weight",
    ] {
        let e = explain("view[0].4", prop);
        assert!(
            matches!(e.get("token"), Some(JsonValue::Null)),
            "Text unwritten `{prop}` must have null token, got: {e}"
        );
    }

    // 4. Default tokens on unstyled `Button` (`view[0].5`).
    for (prop, expected_tok) in [
        ("bg", "button_bg"),
        ("hover_bg", "button_hover_bg"),
        ("padding_x", "button_padding"),
        ("padding_y", "button_padding"),
        ("radius", "button_radius"),
        ("size", "font_size"),
        ("color", "text"),
    ] {
        let e = explain("view[0].5", prop);
        assert!(
            matches!(e.get("source"), Some(JsonValue::Null)),
            "Button unwritten `{prop}` must have null source: {e}"
        );
        assert_eq!(
            e.get("token").and_then(JsonValue::as_str),
            Some(expected_tok),
            "Button unwritten `{prop}` token mismatch: {e}"
        );
    }
    assert!(matches!(
        explain("view[0].5", "weight").get("token"),
        Some(JsonValue::Null)
    ));

    // 5. `hover_bg` on a `Button` with token `bg`, literal `bg`, token `hover_bg`, literal `hover_bg`.
    let tok_bg_hover = explain("view[0].6", "hover_bg");
    assert!(matches!(tok_bg_hover.get("source"), Some(JsonValue::Null)));
    assert_eq!(
        tok_bg_hover.get("token").and_then(JsonValue::as_str),
        Some("accent")
    );

    let lit_bg_hover = explain("view[0].7", "hover_bg");
    assert!(matches!(lit_bg_hover.get("source"), Some(JsonValue::Null)));
    assert!(matches!(lit_bg_hover.get("token"), Some(JsonValue::Null)));

    let tok_hover = explain("view[0].8", "hover_bg");
    assert_eq!(
        tok_hover
            .get("source")
            .and_then(|s| s.get("kind"))
            .and_then(JsonValue::as_str),
        Some("modifier")
    );
    assert_eq!(
        tok_hover.get("token").and_then(JsonValue::as_str),
        Some("danger")
    );

    let lit_hover = explain("view[0].9", "hover_bg");
    assert_eq!(
        lit_hover
            .get("source")
            .and_then(|s| s.get("kind"))
            .and_then(JsonValue::as_str),
        Some("modifier")
    );
    assert!(matches!(lit_hover.get("token"), Some(JsonValue::Null)));

    // 5b. Button with only `padding_x` written: `padding_x` token is null, `padding_y` falls back
    //     to default token `button_padding` and resolves to 9.
    let partial_pad_x = explain("view[0].10", "padding_x");
    assert!(matches!(partial_pad_x.get("token"), Some(JsonValue::Null)));
    let partial_pad_y = explain("view[0].10", "padding_y");
    assert!(matches!(partial_pad_y.get("source"), Some(JsonValue::Null)));
    assert_eq!(
        partial_pad_y.get("token").and_then(JsonValue::as_str),
        Some("button_padding")
    );
    let partial_pad_node = run_weft_json(&["snapshot", entry_arg, "--node", "view[0].10"]);
    let partial_style = partial_pad_node
        .get("node")
        .and_then(|n| n.get("style"))
        .expect("partial pad style");
    assert_eq!(
        partial_style.get("padding_x").and_then(JsonValue::as_u64),
        Some(20)
    );
    assert_eq!(
        partial_style.get("padding_y").and_then(JsonValue::as_u64),
        Some(9)
    );

    // 6. Verify `--explain gap` remains rejected.
    let gap_out = Command::new(env!("CARGO_BIN_EXE_weft"))
        .args([
            "snapshot",
            entry_arg,
            "--node",
            "view[0]",
            "--explain",
            "gap",
        ])
        .output()
        .expect("spawn weft snapshot --explain gap");
    assert_ne!(gap_out.status.code(), Some(0));
}

#[test]
fn cli_snapshot_reports_text_input_nodes_defaults_overrides_and_explain_tokens() {
    let dir = TempDir::new();
    let app_path = dir.path.join("app.wf");
    let src = concat!(
        "theme dusk {\n",
        "    surface: #1e293b\n",
        "    border: #475569\n",
        "    text: #f8fafc\n",
        "    muted: #94a3b8\n",
        "    button_padding: 9\n",
        "    button_radius: 6\n",
        "    font_size: 18\n",
        "}\n",
        "component App {\n",
        "    theme = dusk\n",
        "    state populated: string = \"hello\\nworld\"\n",
        "    state empty: string = \"\"\n",
        "    view {\n",
        "        Column {\n",
        "            TextInput(populated, placeholder: \"unused\")\n",
        "            TextInput(empty, placeholder: \"type here\")\n",
        "            TextInput(bind: empty)\n",
        "                .padding_x(12)\n",
        "                .bg(#112233)\n",
        "                .border(2, #445566)\n",
        "                .radius(4)\n",
        "                .size(14)\n",
        "                .color(#aabbcc)\n",
        "                .bold()\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    fs::write(&app_path, src).unwrap();
    let entry_arg = app_path.to_str().expect("temp path is UTF-8");

    // 1. Index lists TextInput tags and raw value text (including empty string with placeholder).
    let index = run_weft_json(&["snapshot", entry_arg]);
    let nodes = index
        .get("nodes")
        .and_then(JsonValue::as_array)
        .expect("nodes array");
    assert_eq!(nodes.len(), 4);
    assert_eq!(
        nodes[1].get("tag").and_then(JsonValue::as_str),
        Some("TextInput")
    );
    assert_eq!(
        nodes[1].get("text").and_then(JsonValue::as_str),
        Some("hello\nworld")
    );
    assert_eq!(
        nodes[2].get("tag").and_then(JsonValue::as_str),
        Some("TextInput")
    );
    assert_eq!(nodes[2].get("text").and_then(JsonValue::as_str), Some(""));
    assert_eq!(
        nodes[3].get("tag").and_then(JsonValue::as_str),
        Some("TextInput")
    );
    assert_eq!(nodes[3].get("text").and_then(JsonValue::as_str), Some(""));

    // 2. Populated TextInput (`view[0].0`) keeps its raw source text and has hit_rect == rect.
    let pop_doc = run_weft_json(&["snapshot", entry_arg, "--node", "view[0].0"]);
    let pop_node = pop_doc.get("node").expect("populated node");
    assert_eq!(
        pop_node.get("tag").and_then(JsonValue::as_str),
        Some("TextInput")
    );
    assert_eq!(
        pop_node.get("text").and_then(JsonValue::as_str),
        Some("hello\nworld")
    );
    let pop_rect = pop_node.get("rect").expect("rect");
    let pop_hit_rect = pop_node.get("hit_rect").expect("hit_rect");
    assert!(
        pop_hit_rect == pop_rect,
        "TextInput hit_rect {pop_hit_rect} != rect {pop_rect}"
    );

    // 3. Unstyled TextInput with empty value and placeholder (`view[0].1`).
    let empty_doc = run_weft_json(&["snapshot", entry_arg, "--node", "view[0].1"]);
    let empty_node = empty_doc.get("node").expect("node");
    assert_eq!(
        empty_node.get("tag").and_then(JsonValue::as_str),
        Some("TextInput")
    );
    assert_eq!(empty_node.get("text").and_then(JsonValue::as_str), Some(""));
    let empty_rect = empty_node.get("rect").expect("rect");
    let empty_hit_rect = empty_node.get("hit_rect").expect("hit_rect");
    assert!(
        empty_hit_rect == empty_rect,
        "TextInput hit_rect {empty_hit_rect} != rect {empty_rect}"
    );

    let style = empty_node.get("style").expect("style");
    assert_eq!(style.get("padding_x").and_then(JsonValue::as_u64), Some(9));
    assert_eq!(style.get("padding_y").and_then(JsonValue::as_u64), Some(9));
    assert_eq!(style.get("radius").and_then(JsonValue::as_u64), Some(6));
    assert_eq!(style.get("size").and_then(JsonValue::as_u64), Some(18));
    assert_eq!(
        style.get("weight").and_then(JsonValue::as_str),
        Some("regular")
    );
    assert_eq!(
        style.get("color").and_then(JsonValue::as_str),
        Some("#f8fafcff")
    );
    assert!(matches!(style.get("bg"), Some(JsonValue::Null)));
    assert!(matches!(style.get("border"), Some(JsonValue::Null)));
    assert!(matches!(style.get("hover_bg"), Some(JsonValue::Null)));

    let paint = empty_node.get("paint").expect("paint");
    assert_eq!(
        paint.get("background").and_then(JsonValue::as_str),
        Some("#1e293bff")
    );
    assert!(matches!(
        paint.get("hover_background"),
        Some(JsonValue::Null)
    ));

    // 3. `--explain` default tokens on unstyled TextInput (`view[0].1`).
    let explain = |node_path: &str, prop: &str| -> JsonValue {
        let doc = run_weft_json(&[
            "snapshot",
            entry_arg,
            "--node",
            node_path,
            "--explain",
            prop,
        ]);
        doc.get("explanation").expect("explanation").clone()
    };
    for (prop, expected_tok) in [
        ("padding_x", "button_padding"),
        ("padding_y", "button_padding"),
        ("bg", "surface"),
        ("radius", "button_radius"),
        ("size", "font_size"),
        ("color", "text"),
    ] {
        let e = explain("view[0].1", prop);
        assert!(
            matches!(e.get("source"), Some(JsonValue::Null)),
            "TextInput default `{prop}` must have null source: {e}"
        );
        assert_eq!(
            e.get("token").and_then(JsonValue::as_str),
            Some(expected_tok),
            "TextInput default `{prop}` token mismatch: {e}"
        );
    }
    let hover_expl = explain("view[0].1", "hover_bg");
    assert!(matches!(hover_expl.get("source"), Some(JsonValue::Null)));
    assert!(matches!(hover_expl.get("token"), Some(JsonValue::Null)));

    let border_expl = explain("view[0].1", "border");
    assert!(matches!(border_expl.get("source"), Some(JsonValue::Null)));
    let border_tok = border_expl.get("token").expect("border token object");
    assert!(matches!(border_tok.get("width"), Some(JsonValue::Null)));
    assert_eq!(
        border_tok.get("color").and_then(JsonValue::as_str),
        Some("border")
    );

    // 4. Styled TextInput (`view[0].2`) reports explicit style overrides and literal explain tokens.
    let styled_doc = run_weft_json(&["snapshot", entry_arg, "--node", "view[0].2"]);
    let styled_node = styled_doc.get("node").expect("styled node");
    let styled_rect = styled_node.get("rect").expect("styled rect");
    let styled_hit_rect = styled_node.get("hit_rect").expect("styled hit_rect");
    assert!(
        styled_hit_rect == styled_rect,
        "styled TextInput hit_rect {styled_hit_rect} != rect {styled_rect}"
    );
    let s_style = styled_node.get("style").expect("styled style");
    assert_eq!(
        s_style.get("padding_x").and_then(JsonValue::as_u64),
        Some(12)
    );
    assert_eq!(
        s_style.get("padding_y").and_then(JsonValue::as_u64),
        Some(9)
    );
    assert_eq!(
        s_style.get("bg").and_then(JsonValue::as_str),
        Some("#112233ff")
    );
    assert_eq!(s_style.get("radius").and_then(JsonValue::as_u64), Some(4));
    assert_eq!(s_style.get("size").and_then(JsonValue::as_u64), Some(14));
    assert_eq!(
        s_style.get("weight").and_then(JsonValue::as_str),
        Some("bold")
    );
    assert_eq!(
        s_style.get("color").and_then(JsonValue::as_str),
        Some("#aabbccff")
    );
    let s_border = s_style.get("border").expect("styled border");
    assert_eq!(s_border.get("width").and_then(JsonValue::as_u64), Some(2));
    assert_eq!(
        s_border.get("color").and_then(JsonValue::as_str),
        Some("#445566ff")
    );
    let s_paint = styled_node.get("paint").expect("styled paint");
    assert_eq!(
        s_paint.get("background").and_then(JsonValue::as_str),
        Some("#112233ff")
    );
    assert!(matches!(
        s_paint.get("hover_background"),
        Some(JsonValue::Null)
    ));

    // Explicit literal overrides clear default tokens; unwritten `padding_y` keeps its default token.
    for prop in ["padding_x", "bg", "border", "radius", "size", "color"] {
        let e = explain("view[0].2", prop);
        assert_eq!(
            e.get("source")
                .and_then(|s| s.get("kind"))
                .and_then(JsonValue::as_str),
            Some("modifier"),
            "styled TextInput `{prop}` must have modifier source: {e}"
        );
        assert!(
            matches!(e.get("token"), Some(JsonValue::Null)),
            "styled TextInput literal `{prop}` must have null token: {e}"
        );
    }
    let styled_pad_y = explain("view[0].2", "padding_y");
    assert!(matches!(styled_pad_y.get("source"), Some(JsonValue::Null)));
    assert_eq!(
        styled_pad_y.get("token").and_then(JsonValue::as_str),
        Some("button_padding")
    );
}

#[test]
fn cli_snapshot_supports_scroll_view_and_text_input_clipped_hit_rects() {
    let dir = TempDir::new();
    let src = concat!(
        "component App {\n",
        "    state draft: string = \"buy milk\"\n",
        "    view {\n",
        "        ScrollView(width: 220, height: 100, padding: 0, gap: 0).bg(#1e293b).radius(40).border(2, #334155) {\n",
        "            Button(\"Corner\").width(10).height(10).padding_x(0).padding_y(0).shrink(0)\n",
        "            TextInput(draft, placeholder: \"Add item\").height(50).shrink(0)\n",
        "            Button(\"Partly\").width(140).height(60).shrink(0)\n",
        "            Button(\"Below\").width(140).height(40).shrink(0)\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let entry = dir.path.join("app.wf");
    fs::write(&entry, src).unwrap();
    let entry_arg = entry.to_str().expect("temp path is UTF-8");

    // 1. Preorder index reports ScrollView and TextInput tags, and TextInput's value as `text`.
    let index_doc = run_weft_json(&["snapshot", entry_arg, "--viewport", "400x300"]);
    let nodes = index_doc
        .get("nodes")
        .and_then(JsonValue::as_array)
        .expect("nodes array");
    let summary: Vec<(&str, &str, Option<&str>)> = nodes
        .iter()
        .map(|n| {
            (
                n.get("path").and_then(JsonValue::as_str).unwrap(),
                n.get("tag").and_then(JsonValue::as_str).unwrap(),
                n.get("text").and_then(JsonValue::as_str),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("view[0]", "ScrollView", None),
            ("view[0].0", "Button", Some("Corner")),
            ("view[0].1", "TextInput", Some("buy milk")),
            ("view[0].2", "Button", Some("Partly")),
            ("view[0].3", "Button", Some("Below")),
        ]
    );

    // 2. ScrollView node reports its tag, Column-like style, null text, and null hit_rect.
    let sv_doc = run_weft_json(&[
        "snapshot",
        entry_arg,
        "--viewport",
        "400x300",
        "--node",
        "view[0]",
        "--explain",
        "bg",
    ]);
    let sv_node = sv_doc.get("node").expect("sv node");
    assert_eq!(
        sv_node.get("tag").and_then(JsonValue::as_str),
        Some("ScrollView")
    );
    assert!(matches!(sv_node.get("text"), Some(JsonValue::Null)));
    assert!(matches!(sv_node.get("hit_rect"), Some(JsonValue::Null)));
    let sv_rect = sv_node.get("rect").expect("sv rect");
    let sv_y = sv_rect.get("y").and_then(JsonValue::as_u64).unwrap();
    let sv_h = sv_rect.get("height").and_then(JsonValue::as_u64).unwrap();
    assert_eq!(sv_h, 100);
    let sv_style = sv_node.get("style").expect("sv style");
    assert_eq!(
        sv_style.get("bg").and_then(JsonValue::as_str),
        Some("#1e293bff")
    );
    assert_eq!(sv_style.get("radius").and_then(JsonValue::as_u64), Some(40));
    assert!(matches!(sv_style.get("size"), Some(JsonValue::Null)));
    assert!(matches!(sv_style.get("weight"), Some(JsonValue::Null)));
    assert!(matches!(sv_style.get("color"), Some(JsonValue::Null)));
    assert!(matches!(sv_style.get("hover_bg"), Some(JsonValue::Null)));
    let sv_paint = sv_node.get("paint").expect("sv paint");
    assert_eq!(
        sv_paint.get("background").and_then(JsonValue::as_str),
        Some("#1e293bff")
    );
    assert!(matches!(
        sv_paint.get("hover_background"),
        Some(JsonValue::Null)
    ));
    let bg_expl = sv_doc.get("explanation").expect("explanation");
    assert_eq!(
        bg_expl
            .get("source")
            .and_then(|s| s.get("kind"))
            .and_then(JsonValue::as_str),
        Some("modifier")
    );

    // 3. Button wholly inside the rounded corner keeps a non-null plain-rectangle hit_rect.
    let corner_doc = run_weft_json(&[
        "snapshot",
        entry_arg,
        "--viewport",
        "400x300",
        "--node",
        "view[0].0",
    ]);
    let corner_node = corner_doc.get("node").expect("corner node");
    let corner_rect = corner_node.get("rect").expect("corner rect");
    let corner_hit = corner_node.get("hit_rect").expect("corner hit_rect");
    assert!(
        corner_hit == corner_rect,
        "rounded-corner button hit_rect must stay non-null plain rect: {corner_hit} != {corner_rect}"
    );

    // 4. TextInput reports its value as `text` and unclipped hit_rect when inside the viewport.
    let input_doc = run_weft_json(&[
        "snapshot",
        entry_arg,
        "--viewport",
        "400x300",
        "--node",
        "view[0].1",
    ]);
    let input_node = input_doc.get("node").expect("input node");
    assert_eq!(
        input_node.get("tag").and_then(JsonValue::as_str),
        Some("TextInput")
    );
    assert_eq!(
        input_node.get("text").and_then(JsonValue::as_str),
        Some("buy milk")
    );
    assert!(input_node.get("hit_rect") == input_node.get("rect"));

    // 5. Partly clipped button reports its hit_rect intersected with the viewport.
    let partly_doc = run_weft_json(&[
        "snapshot",
        entry_arg,
        "--viewport",
        "400x300",
        "--node",
        "view[0].2",
    ]);
    let partly_node = partly_doc.get("node").expect("partly node");
    let partly_rect = partly_node.get("rect").expect("partly rect");
    let partly_hit = partly_node.get("hit_rect").expect("partly hit_rect");
    assert_eq!(
        partly_rect.get("y").and_then(JsonValue::as_u64),
        Some(sv_y + 60)
    );
    assert_eq!(
        partly_rect.get("height").and_then(JsonValue::as_u64),
        Some(60)
    );
    assert_eq!(
        partly_hit.get("x").and_then(JsonValue::as_u64),
        partly_rect.get("x").and_then(JsonValue::as_u64)
    );
    assert_eq!(
        partly_hit.get("y").and_then(JsonValue::as_u64),
        partly_rect.get("y").and_then(JsonValue::as_u64)
    );
    assert_eq!(
        partly_hit.get("width").and_then(JsonValue::as_u64),
        partly_rect.get("width").and_then(JsonValue::as_u64)
    );
    assert_eq!(
        partly_hit.get("height").and_then(JsonValue::as_u64),
        Some(40)
    );

    // 6. Button wholly below the viewport reports hit_rect: null.
    let below_doc = run_weft_json(&[
        "snapshot",
        entry_arg,
        "--viewport",
        "400x300",
        "--node",
        "view[0].3",
    ]);
    let below_node = below_doc.get("node").expect("below node");
    assert!(
        matches!(below_node.get("hit_rect"), Some(JsonValue::Null)),
        "button below viewport must have null hit_rect: {below_node}"
    );
}

#[test]
fn cli_snapshot_explain_bg_follows_conditional_style_selection_and_later_modifier() {
    let dir = TempDir::new();
    let styles_src = concat!(
        "pub style s_done { bg: #11aa33 }\n",
        "pub style s_todo { bg: theme.accent }\n",
    );
    fs::write(dir.path.join("styles.wf"), styles_src).unwrap();
    let entry = dir.path.join("app.wf");

    let run = |done_lit: &str| {
        let app_src = format!(
            concat!(
                "import \"./styles.wf\" {{ s_done, s_todo }}\n",
                "component App {{\n",
                "  state done: bool = {done}\n",
                "  view {{\n",
                "    Column {{\n",
                "      Button(\"pick\").use(if done {{ s_done }} else {{ s_todo }})\n",
                "      Button(\"over\").use(if done {{ s_done }} else {{ s_todo }}).bg(#990000)\n",
                "    }}\n",
                "  }}\n",
                "}}\n",
            ),
            done = done_lit
        );
        fs::write(&entry, &app_src).unwrap();
        let entry_arg = entry.to_str().expect("temp path is UTF-8");
        let pick = run_weft_json(&[
            "snapshot",
            entry_arg,
            "--node",
            "view[0].0",
            "--explain",
            "bg",
        ]);
        let over = run_weft_json(&[
            "snapshot",
            entry_arg,
            "--node",
            "view[0].1",
            "--explain",
            "bg",
        ]);
        (app_src, pick, over)
    };

    // State 1: done = true -> `s_done` definition in `styles.wf`.
    let (app_true, pick_true, over_true) = run("true");
    let exp_true = pick_true.get("explanation").expect("explanation");
    let src_true = exp_true.get("source").expect("source");
    assert_eq!(
        src_true.get("kind").and_then(JsonValue::as_str),
        Some("definition")
    );
    assert_eq!(
        src_true.get("definition").and_then(JsonValue::as_str),
        Some("s_done")
    );
    assert_eq!(
        src_true.get("file").and_then(JsonValue::as_str),
        Some("styles.wf")
    );
    assert_span_slices(
        src_true.get("span").expect("source span"),
        styles_src,
        "bg: #11aa33",
    );
    assert!(matches!(exp_true.get("token"), Some(JsonValue::Null)));

    // Later `.bg(#990000)` modifier wins in both states.
    let over_src_true = over_true
        .get("explanation")
        .and_then(|e| e.get("source"))
        .expect("override source");
    assert_eq!(
        over_src_true.get("kind").and_then(JsonValue::as_str),
        Some("modifier")
    );
    assert!(matches!(
        over_src_true.get("definition"),
        Some(JsonValue::Null)
    ));
    assert_eq!(
        over_src_true.get("file").and_then(JsonValue::as_str),
        Some("app.wf")
    );
    assert_span_slices(
        over_src_true.get("span").expect("modifier span"),
        &app_true,
        ".bg(#990000)",
    );

    // State 2: done = false -> `s_todo` definition in `styles.wf`, token `"accent"`.
    let (_app_false, pick_false, over_false) = run("false");
    let exp_false = pick_false.get("explanation").expect("explanation");
    let src_false = exp_false.get("source").expect("source");
    assert_eq!(
        src_false.get("kind").and_then(JsonValue::as_str),
        Some("definition")
    );
    assert_eq!(
        src_false.get("definition").and_then(JsonValue::as_str),
        Some("s_todo")
    );
    assert_eq!(
        src_false.get("file").and_then(JsonValue::as_str),
        Some("styles.wf")
    );
    assert_span_slices(
        src_false.get("span").expect("source span"),
        styles_src,
        "bg: theme.accent",
    );
    assert_eq!(
        exp_false.get("token").and_then(JsonValue::as_str),
        Some("accent")
    );

    let over_src_false = over_false
        .get("explanation")
        .and_then(|e| e.get("source"))
        .expect("override source");
    assert_eq!(
        over_src_false.get("kind").and_then(JsonValue::as_str),
        Some("modifier")
    );
    assert!(matches!(
        over_src_false.get("definition"),
        Some(JsonValue::Null)
    ));
}

/// Run the binary and require empty stderr; returns the exit code and stdout.
fn run_weft_play(args: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("play")
        .args(args)
        .output()
        .expect("spawn weft binary");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.is_empty(), "unexpected stderr: {stderr}");
    let stdout = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    (output.status.code(), stdout)
}

#[test]
fn cli_play_prints_one_line_for_success_and_failure() {
    let dir = TempDir::new();
    let entry = counter_entry_path();
    let entry = entry.to_str().expect("UTF-8 path");
    let script = dir.path.join("s.play");
    let script_text = script.to_str().expect("UTF-8 path");
    let run = |text: &[u8], options: &[&str]| {
        fs::write(&script, text).unwrap();
        let mut args = vec![entry, script_text];
        args.extend_from_slice(options);
        run_weft_play(&args)
    };
    let success = |steps: u32, frames: u32| {
        format!(
            "{{\"schema_version\":1,\"kind\":\"play\",\"ok\":true,\"steps\":{steps},\"frames\":{frames}}}\n"
        )
    };
    let counter = concat!(
        "# examples/counter/app.wf\r\n",
        "key Tab\r\n",
        "key Tab\r\n",
        "expect focus view[0].3.1\r\n",
        "key Enter\r\n",
        "key Enter\r\n",
        "expect text view[0].1 \"Count: 2\"\r\n",
        "click view[0].3.2\r\n",
        "expect text view[0].1 \"Count: 0\"\r\n",
    );
    assert_eq!(run(counter.as_bytes(), &[]), (Some(0), success(8, 6)));
    assert_eq!(
        run(b"click view[0].3.1\n", &["--repeat", "3"]),
        (Some(0), success(3, 4))
    );

    let failure = |line: &str, code: &str, message: &str| {
        format!(
            "{{\"schema_version\":1,\"kind\":\"play\",\"ok\":false,\"line\":{line},\"code\":\"{code}\",\"message\":\"{message}\"}}\n"
        )
    };
    for (text, line, code, message) in [
        (
            &b"\nexpect text view[0].1 \"Count: 9\""[..],
            "2",
            "play.expect",
            r#"expected text \"Count: 9\" at view[0].1, found \"Count: 0\""#,
        ),
        (b"click view[7]", "1", "play.node", "no node at view[7]"),
        (b"jump", "1", "play.syntax", "unknown step `jump`"),
    ] {
        assert_eq!(run(text, &[]), (Some(1), failure(line, code, message)));
    }
    for (text, code) in [
        (vec![0xff], "play.io"),
        (vec![b'\n'; 1024 * 1024 + 1], "play.limit"),
    ] {
        let (status, out) = run(&text, &[]);
        assert_eq!(status, Some(1));
        let report = JsonParser::parse(&out).expect("JSON");
        assert!(matches!(report.get("line"), Some(JsonValue::Null)));
        assert_eq!(report.get("code").and_then(JsonValue::as_str), Some(code));
    }
    let missing = dir.path.join("missing.play");
    let (status, out) = run_weft_play(&[entry, missing.to_str().expect("UTF-8 path")]);
    assert_eq!(status, Some(1));
    assert!(out.contains(r#""line":null,"code":"play.io""#), "{out}");
}

#[test]
fn cli_play_frame_stats_hold_the_headless_stages() {
    let dir = TempDir::new();
    let entry = counter_entry_path();
    let script = dir.path.join("s.play");
    fs::write(&script, "click view[0].3.1\n").unwrap();
    let report = run_weft_json(&[
        "play",
        entry.to_str().expect("UTF-8 path"),
        script.to_str().expect("UTF-8 path"),
        "--frame-stats",
    ]);
    assert_eq!(report.get("frames").and_then(JsonValue::as_u64), Some(2));
    let stats = report.get("frame_stats").expect("frame_stats");
    let keys: Vec<_> = stats.as_object().expect("object").keys().collect();
    assert_eq!(
        keys,
        ["frames", "source", "stages", "total", "unit", "window"]
    );
    assert_eq!(
        stats.get("source").and_then(JsonValue::as_str),
        Some("headless")
    );
    assert_eq!(stats.get("unit").and_then(JsonValue::as_str), Some("us"));
    for key in ["frames", "window"] {
        assert_eq!(stats.get(key).and_then(JsonValue::as_u64), Some(2), "{key}");
    }
    let stages = stats
        .get("stages")
        .and_then(JsonValue::as_object)
        .expect("stages");
    assert_eq!(
        stages.keys().collect::<Vec<_>>(),
        ["layout", "measure", "paint", "prepare"]
    );
    for numbers in stages.values().chain(stats.get("total")) {
        for key in ["p50", "p95", "p99", "max"] {
            assert!(numbers.get(key).and_then(JsonValue::as_u64).is_some());
        }
    }
}

#[test]
fn cli_play_reports_a_bad_program_like_snapshot() {
    let dir = TempDir::new();
    let entry = dir.path.join("app.wf");
    // The program is checked before the script is read.
    let script = dir.path.join("missing.play");
    let args = [
        entry.to_str().expect("UTF-8 path"),
        script.to_str().expect("UTF-8 path"),
    ];
    let snapshot = || run_weft_json_expect_failure(&["snapshot", args[0]]).to_string();
    let play = || {
        let (status, out) = run_weft_play(&args);
        assert_eq!(status, Some(1));
        JsonParser::parse(&out).expect("JSON").to_string()
    };
    assert_eq!(play(), snapshot(), "unreadable entry");
    fs::write(&entry, "component C { view { Row.use(missing) } }").unwrap();
    assert_eq!(play(), snapshot(), "diagnostics");
    fs::write(&entry, "style local {}").unwrap();
    assert_eq!(
        play(),
        snapshot().replace("snapshot.component", "play.component")
    );
}
