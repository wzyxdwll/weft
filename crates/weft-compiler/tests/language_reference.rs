//! Verifies that the `.wf` examples and EBNF grammar in `docs/language.md` and
//! `docs/language.zh-CN.md` stay synchronized with `weft-compiler` and with each other.

const ENGLISH_PATH: &str = "docs/language.md";
const CHINESE_PATH: &str = "docs/language.zh-CN.md";

const ENGLISH_DOC: &str = include_str!("../../../docs/language.md");
const CHINESE_DOC: &str = include_str!("../../../docs/language.zh-CN.md");

/// The examples the reference must contain, as (expected result, source). Pinning them makes the
/// test fail when a required example is replaced, even by another valid example.
const REQUIRED_EXAMPLES: [(&str, &str); 42] = [
    (
        "ok",
        r#"component Counter {
    prop title: string = "Clicks"
    state count: int = 0
    state step: int = 1
    derived doubled: int = count * 2

    view {
        Column(gap: 12, align: center) {
            Text(title).size(20).bold()
            Text("Count: {count}, doubled: {doubled}")
            Row(gap: 8) {
                Button("-1", on_click: { count = count - step })
                Button("+1", on_click: { count = count + step })
                Button("Reset", on_click: { count = 0 })
            }
        }
    }
}
"#,
    ),
    (
        "ok",
        r#"// A comment runs to the end of the line.
component Literals {
    state whole: int = 42
    state ratio: float = 0.5
    state shown: bool = true
    state label: string = "Tab:\tQuote:\" Backslash:\\"
    view { Text(label).color(#38bdf8) }
}
"#,
    ),
    (
        "ok",
        r#"component Fields {
    prop title: string
    state count = 0
    state scale: float = 2
    derived scaled = count * scale
    view { Text("{title} {scaled}") }
}
"#,
    ),
    (
        "name.undefined",
        r#"component Order {
    state total: int = base * 2
    state base: int = 1
    view { Text("{total}") }
}
"#,
    ),
    (
        "ok",
        r#"component Forward {
    derived label: string = "Total: {total}"
    derived total: int = count * 2
    state count: int = 1
    view { Text(label) }
}
"#,
    ),
    (
        "reactive.cycle reactive.cycle",
        r#"component Cycle {
    derived a: int = b + 1
    derived b: int = a + 1
    view { Text("{a}") }
}
"#,
    ),
    (
        "ok",
        r#"component Numbers {
    state a: int = 7 / 2
    state b: int = 0 - 7 / 2
    state c: float = 7 / 2
    state d: float = 7.0 / 2
    state big: int = 9223372036854775807 + 1
    view { Text("{a} {b} {c} {d} {big}") }
}
"#,
    ),
    (
        "type.mismatch",
        r#"component Concat {
    state first: string = "a"
    derived both: string = first + "b"
    view { Text(both) }
}
"#,
    ),
    (
        "ok",
        r#"component Operators {
    state count: int = 3
    state ratio: float = 1.5
    state name: string = "weft"
    state enabled: bool = true
    derived delta: int = -count + 10
    derived ready: bool = enabled && count >= 3 || name == "debug"
    derived inverted: bool = !enabled
    derived mixed: bool = count < ratio * 4
    view { Text("{delta} {ready} {inverted} {mixed}") }
}
"#,
    ),
    (
        "type.mismatch",
        r#"component Unordered {
    state name: string = "weft"
    derived bad: bool = name < "z"
    view { Text("{bad}") }
}
"#,
    ),
    (
        "syntax.expected",
        r#"component Chained {
    state n: int = 5
    derived inRange: bool = 0 < n < 10
    view { Text("{inRange}") }
}
"#,
    ),
    (
        "number.division_by_zero",
        r#"component Divide {
    state n: int = 10
    derived half: int = n / 0
    view { Text("{half}") }
}
"#,
    ),
    (
        "ok",
        r#"component LateDivide {
    state n: int = 10
    state zero: int = 0
    derived ratio: int = n / zero
    view { Text("{ratio}") }
}
"#,
    ),
    (
        "ok",
        r#"component Templates {
    state count: int = 3
    view {
        Column {
            Text("Count: {count}")
            Text("Spaces are allowed: { count }")
            Text("Kept as text: {} {1} {count + 1}")
        }
    }
}
"#,
    ),
    (
        "name.undefined",
        r#"component Missing {
    view { Text("Hello, {name}") }
}
"#,
    ),
    (
        "ok",
        r#"component Layout {
    state width: int = 160
    view {
        Column(gap: 8, padding: 16, align: stretch, width: width * 2) {
            Row(gap: 4, align: center) {
                Text("Name", size: 14, weight: medium)
                Text("Value", weight: bold)
            }
            Button("Wider", on_click: { width = width + 20 })
        }
    }
}
"#,
    ),
    (
        "argument.unsupported",
        r#"component WrongArgument {
    view { Text("Hi", gap: 4) }
}
"#,
    ),
    (
        "argument.enum",
        r#"component WrongEnum {
    view { Column(align: "center") { Text("Hi") } }
}
"#,
    ),
    (
        "element.children",
        r#"component LeafChildren {
    view { Button("Hi") { Text("inner") } }
}
"#,
    ),
    (
        "ok",
        r#"style card {
    padding: 24
    bg: #1e293b
    radius: 12
    border: (1, #334155)
}

pub style accent {
    use: card
    bg: #0ea5e9
}

component Styled {
    view {
        Column.use(card) {
            Text("Title").size(20).bold().color(#f8fafc)
            Button("Go").use(accent).padding_x(16).hover_bg(#38bdf8)
        }
    }
}
"#,
    ),
    (
        "style.target",
        r#"component HoverText {
    view { Text("Hi").hover_bg(#ffffff) }
}
"#,
    ),
    (
        "style.value",
        r#"style negative { padding: -4 }

component Range {
    view { Column.use(negative) { Text("Hi") } }
}
"#,
    ),
    (
        "style.signature",
        r#"component ModifierArgument {
    state pad: int = 4
    view { Column.padding(pad) { Text("Hi") } }
}
"#,
    ),
    (
        "ok",
        r#"component Actions {
    state count: int = 0
    state total: float = 0
    view {
        Button("Add", on_click: { count = count + 1, total = total + count })
    }
}
"#,
    ),
    (
        "action.immutable",
        r#"component Immutable {
    state count: int = 0
    derived doubled: int = count * 2
    view { Button("Set", on_click: { doubled = 4 }) }
}
"#,
    ),
    (
        "action.context",
        r#"component NotAnAction {
    state count: int = 0
    view { Button("Add", on_click: count + 1) }
}
"#,
    ),
    (
        "view.missing",
        r#"component NoView {
    state count: int = 0
}
"#,
    ),
    (
        "ok",
        r#"component TwoRoots {
    view {
        Text("First")
        Text("Second")
    }
}
"#,
    ),
    (
        "ok",
        r#"record Todo {
    id: int,
    title: string = "untitled",
    done: bool = false,
}

component Detail {
    state todo = Todo(id: 1, title: "Milk")
    derived title = todo.title
    derived done = todo.done
    view {
        Column(gap: 8) {
            Text("{title}: {done}")
            Button("Done", on_click: { todo = todo.with(done: true) })
        }
    }
}
"#,
    ),
    (
        "ok",
        r#"record Todo { id: int, title: string = "untitled" }

component Todos {
    state todos: list<Todo> = []
    state ratios: list<float> = [7 / 2, 1.5]
    derived count = todos.len()
    derived empty = todos == []
    view {
        Column(gap: 8) {
            Text("Todos: {count}, empty: {empty}")
            Button("Add", on_click: { todos = todos.append(Todo(id: count)) })
            Button("Rename first", on_click: {
                todos = todos.set_at(0, Todo(id: 0, title: "First"))
            })
            Button("Remove first", on_click: { todos = todos.remove_at(0) })
        }
    }
}
"#,
    ),
    (
        "record.field record.field",
        r#"record Todo { id: int, title: string = "untitled" }

component Missing {
    state todo = Todo(title: "Milk")
    derived color = todo.color
    view { Text("x") }
}
"#,
    ),
    (
        "type.recursive",
        r#"record Tree { value: int, children: list<Tree> }

component Forest {
    view { Text("x") }
}
"#,
    ),
    (
        "type.inference",
        r#"component Empty {
    state items = []
    view { Text("x") }
}
"#,
    ),
    (
        "type.mismatch type.mismatch",
        r#"component Invariant {
    state whole: list<int> = [1, 2]
    state ratios: list<float> = whole
    derived same = [1] == [1.0]
    view { Text("{same}") }
}
"#,
    ),
    (
        "type.mismatch",
        r#"component Shown {
    state items: list<int> = [1, 2]
    view { Text("Items: {items}") }
}
"#,
    ),
    (
        "ok",
        r#"component TodoInput {
    state draft: string = ""
    state items: list<string> = []
    view {
        ScrollView(gap: 8, padding: 12) {
            TextInput(
                bind: draft,
                placeholder: "Add a task...",
                on_submit: {
                    items = items.append(draft)
                    draft = ""
                },
            )
            for item in items {
                Text(item)
            }
        }
    }
}
"#,
    ),
    (
        "bind.conflict bind.target",
        r#"component BadBind {
    prop title: string = "Read-only"
    state draft: string = ""
    view {
        Column {
            TextInput(bind: title)
            TextInput(draft, bind: draft)
        }
    }
}
"#,
    ),
    (
        "ok",
        r#"component Conditional {
    state count: int = 1
    state wide: bool = false
    derived label: string = if count == 1 { "1 item" } else { "{count} items" }
    derived level: string = if count > 90 { "high" } else if count > 50 { "medium" } else { "low" }
    derived ratio: float = if wide { 7 / 2 } else { 1.5 }

    view {
        Column(gap: if wide { 16 } else { 8 }) {
            Text(label)
            Text("{level} {ratio}")
            Button(if wide { "Narrow" } else { "Wide" }, on_click: { wide = !wide })
            Button("+1", on_click: { count = if count < 99 { count + 1 } else { 0 } })
        }
    }
}
"#,
    ),
    (
        "syntax.expected",
        r#"component NoElse {
    state busy: bool = true
    view { Text(if busy { "Working" }) }
}
"#,
    ),
    (
        "type.mismatch",
        r#"component MixedValues {
    state known: bool = true
    derived shown = if known { 1 } else { "unknown" }
    view { Text(shown) }
}
"#,
    ),
    (
        "ok",
        r#"style task { padding: 8 bg: theme.surface }
style finished { use: task color: #64748b }

component Task {
    state done: bool = false
    state chosen: bool = false

    view {
        Button(if done { "[x]" } else { "[ ]" }, on_click: { done = !done })
            .use(if done { finished } else { task })
            .use(if chosen { finished })
            .radius(6)
    }
}
"#,
    ),
    (
        "ok",
        r#"theme night {
    surface: #1e293b
    accent: #38bdf8
}

style card {
    padding: 16
    bg: linear(180, theme.surface, #0f172a)
    radius: 16
    clip: true
    shadow: (0, 8, 24, #00000066)
}

style dimmed { opacity: 0.5 }

component Panel {
    state busy: bool = false
    theme = night

    view {
        Column(gap: 8).use(card).use(if busy { dimmed }) {
            Button(if busy { "Saving" } else { "Save" }, on_click: { busy = !busy })
                .bg(linear(90, theme.accent, #6366f1))
                .hover_bg(radial(#7dd3fc, theme.accent))
                .shadow(0, 2, 6, theme.surface)
        }
    }
}
"#,
    ),
];

struct ScannedExample<'a> {
    line: usize,
    expected: &'a str,
    source: &'a str,
    raw: &'a str,
}

struct ScannedReference<'a> {
    examples: Vec<ScannedExample<'a>>,
    ebnf_blocks: Vec<&'a str>,
}

enum FenceKind<'a> {
    Weft {
        marker_start: usize,
        expected: &'a str,
    },
    Ebnf,
    Other,
}

struct ActiveFence<'a> {
    ch: u8,
    run_len: usize,
    kind: FenceKind<'a>,
    open_line: usize,
    open_start: usize,
    content_start: usize,
}

struct PendingMarker<'a> {
    line: usize,
    start: usize,
    expected: &'a str,
}

fn lines_with_offsets(content: &str) -> Vec<(usize, usize, usize, &str)> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut line_no = 1;
    for (idx, byte) in content.bytes().enumerate() {
        if byte == b'\n' {
            lines.push((line_no, start, idx, &content[start..idx]));
            start = idx + 1;
            line_no += 1;
        }
    }
    if start < content.len() {
        lines.push((line_no, start, content.len(), &content[start..]));
    }
    lines
}

fn strip_list_marker(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let first = *bytes.first()?;
    if matches!(first, b'-' | b'*' | b'+') {
        return match bytes.get(1) {
            None => Some(&s[1..]),
            Some(b' ') => Some(&s[2..]),
            _ => None,
        };
    }
    if first.is_ascii_digit() {
        let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if (1..=9).contains(&digits) && matches!(bytes.get(digits), Some(b'.' | b')')) {
            let after_punct = digits + 1;
            return match bytes.get(after_punct) {
                None => Some(&s[after_punct..]),
                Some(b' ') => Some(&s[after_punct + 1..]),
                _ => None,
            };
        }
    }
    None
}

fn block_start_text(mut s: &str) -> &str {
    s = s.trim_start_matches(' ');
    loop {
        if let Some(rest) = s.strip_prefix('>') {
            s = rest.trim_start_matches(' ');
            continue;
        }
        if let Some(rest) = strip_list_marker(s) {
            s = rest.trim_start_matches(' ');
            continue;
        }
        return s;
    }
}

fn is_valid_code(code: &str) -> bool {
    let Some((prefix, suffix)) = code.split_once('.') else {
        return false;
    };
    !prefix.is_empty()
        && !suffix.is_empty()
        && prefix.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        && suffix.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

fn parse_check_marker<'a>(file: &str, line: usize, text: &'a str) -> &'a str {
    let payload = text
        .strip_prefix("<!-- check: ")
        .and_then(|rest| rest.strip_suffix(" -->"))
        .unwrap_or_else(|| {
            panic!("{file}:{line}: unexpected HTML block opener outside code fences");
        });
    if payload == "ok" {
        return payload;
    }
    if payload.is_empty() {
        panic!("{file}:{line}: empty check marker");
    }
    let mut prev: Option<&str> = None;
    for code in payload.split(' ') {
        if !is_valid_code(code) {
            panic!("{file}:{line}: invalid diagnostic code `{code}` in check marker");
        }
        if code.starts_with("module.") {
            panic!(
                "{file}:{line}: module.* diagnostic code `{code}` is not allowed in checked examples"
            );
        }
        if let Some(prev_code) = prev {
            if code.as_bytes() < prev_code.as_bytes() {
                panic!(
                    "{file}:{line}: check marker codes must be sorted in ascending byte order (`{prev_code}` before `{code}`)"
                );
            }
        }
        prev = Some(code);
    }
    payload
}

fn scan_reference<'a>(file: &str, content: &'a str) -> ScannedReference<'a> {
    if content.starts_with('\u{FEFF}') {
        panic!("{file}:1: file must not start with a UTF-8 BOM");
    }
    let mut scan_line = 1usize;
    for ch in content.chars() {
        match ch {
            '\n' => scan_line += 1,
            '\r' => panic!("{file}:{scan_line}: file must not contain CR characters"),
            '\0' => panic!("{file}:{scan_line}: file must not contain NUL characters"),
            '\t' => panic!("{file}:{scan_line}: file must not contain tab characters"),
            _ => {}
        }
    }

    let lines = lines_with_offsets(content);
    let Some(&(_, _, _, first_line)) = lines.first() else {
        panic!("{file}:1: file is empty; first line must start with `# `");
    };
    if !first_line.starts_with("# ") {
        panic!("{file}:1: first line must start with `# `");
    }

    let mut examples = Vec::new();
    let mut ebnf_blocks = Vec::new();
    let mut active_fence: Option<ActiveFence<'a>> = None;
    let mut pending_marker: Option<PendingMarker<'a>> = None;
    let mut prev_line_blank = false;

    for (line, start, end, text) in lines {
        if let Some(fence) = active_fence.as_ref() {
            let leading_spaces = text.bytes().take_while(|&b| b == b' ').count();
            let after_spaces = &text[leading_spaces..];
            let fence_count = after_spaces.bytes().take_while(|&b| b == fence.ch).count();
            let is_closer = fence_count >= fence.run_len
                && after_spaces[fence_count..].bytes().all(|b| b == b' ');
            if is_closer {
                if leading_spaces == 0 {
                    let fence = active_fence.take().expect("active fence present");
                    match fence.kind {
                        FenceKind::Weft {
                            marker_start,
                            expected,
                        } => {
                            if text != "```" {
                                panic!("{file}:{line}: weft fence must close with exactly ```");
                            }
                            examples.push(ScannedExample {
                                line: fence.open_line,
                                expected,
                                source: &content[fence.content_start..start],
                                raw: &content[marker_start..end],
                            });
                        }
                        FenceKind::Ebnf => {
                            ebnf_blocks.push(&content[fence.open_start..end]);
                        }
                        FenceKind::Other => {}
                    }
                    prev_line_blank = false;
                } else if (1..=3).contains(&leading_spaces) {
                    panic!(
                        "{file}:{line}: indented closing fence ({leading_spaces} leading spaces) is not allowed"
                    );
                }
            }
            continue;
        }

        let block_start = block_start_text(text);
        if block_start.starts_with("[^") {
            panic!("{file}:{line}: footnote syntax is not allowed outside code fences");
        }

        if block_start.starts_with("```") || block_start.starts_with("~~~") {
            if block_start.len() != text.len() {
                panic!(
                    "{file}:{line}: fenced code block must start at column 0 without indentation, quote or list markers"
                );
            }
            let ch = text.as_bytes()[0];
            let run_len = text.bytes().take_while(|&b| b == ch).count();
            if run_len > 255 {
                panic!("{file}:{line}: fence opener exceeds 255 characters");
            }
            let info = text[run_len..].trim_matches(' ');
            if !info.is_empty()
                && !info
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                panic!("{file}:{line}: invalid fence info string `{info}`");
            }

            if info.eq_ignore_ascii_case("weft") {
                if text != "```weft" {
                    panic!("{file}:{line}: weft fence must open with exactly ```weft");
                }
                let Some(marker) = pending_marker.take() else {
                    panic!("{file}:{line}: weft fence must have a check marker directly above it");
                };
                active_fence = Some(ActiveFence {
                    ch,
                    run_len,
                    kind: FenceKind::Weft {
                        marker_start: marker.start,
                        expected: marker.expected,
                    },
                    open_line: line,
                    open_start: start,
                    content_start: end + 1,
                });
            } else {
                if let Some(marker) = pending_marker.take() {
                    panic!(
                        "{file}:{}: check marker must be directly followed by a ```weft fence",
                        marker.line
                    );
                }
                if !prev_line_blank {
                    panic!("{file}:{line}: fenced code block must be preceded by a blank line");
                }
                let kind = if info.eq_ignore_ascii_case("ebnf") {
                    FenceKind::Ebnf
                } else {
                    FenceKind::Other
                };
                active_fence = Some(ActiveFence {
                    ch,
                    run_len,
                    kind,
                    open_line: line,
                    open_start: start,
                    content_start: end + 1,
                });
            }
            prev_line_blank = false;
            continue;
        }

        if let Some(marker) = pending_marker.take() {
            panic!(
                "{file}:{}: check marker must be directly followed by a ```weft fence",
                marker.line
            );
        }

        if block_start.starts_with('<') {
            if block_start.len() != text.len() {
                panic!("{file}:{line}: HTML block opener or check marker must start at column 0");
            }
            let expected = parse_check_marker(file, line, text);
            if !prev_line_blank {
                panic!("{file}:{line}: check marker must be preceded by a blank line");
            }
            pending_marker = Some(PendingMarker {
                line,
                start,
                expected,
            });
            prev_line_blank = false;
            continue;
        }

        prev_line_blank = text.bytes().all(|b| b == b' ');
    }

    if let Some(fence) = active_fence {
        panic!("{file}:{}: unclosed code fence", fence.open_line);
    }
    if let Some(marker) = pending_marker {
        panic!(
            "{file}:{}: check marker at end of file is not followed by a ```weft fence",
            marker.line
        );
    }

    ScannedReference {
        examples,
        ebnf_blocks,
    }
}

#[test]
fn examples_match_the_compiler() {
    for (file, content) in [(ENGLISH_PATH, ENGLISH_DOC), (CHINESE_PATH, CHINESE_DOC)] {
        let scanned = scan_reference(file, content);
        for example in &scanned.examples {
            let output = weft_compiler::analyze_source(example.source);
            let actual = if output.diagnostics.is_empty() {
                assert!(
                    output.program.is_some(),
                    "{file}:{}: expected an executable program when diagnostics are empty",
                    example.line
                );
                String::from("ok")
            } else {
                assert!(
                    output.program.is_none(),
                    "{file}:{}: expected no executable program when diagnostics are present",
                    example.line
                );
                let mut codes: Vec<&str> = output.diagnostics.iter().map(|d| d.code).collect();
                codes.sort_unstable();
                codes.join(" ")
            };
            assert_eq!(
                actual, example.expected,
                "{file}:{}: compiler output did not match marker",
                example.line
            );
        }
    }
}

#[test]
fn chinese_reference_has_the_same_examples_and_grammar() {
    let en = scan_reference(ENGLISH_PATH, ENGLISH_DOC);
    let zh = scan_reference(CHINESE_PATH, CHINESE_DOC);

    let en_examples: Vec<&str> = en.examples.iter().map(|ex| ex.raw).collect();
    let zh_examples: Vec<&str> = zh.examples.iter().map(|ex| ex.raw).collect();
    assert_eq!(
        zh_examples, en_examples,
        "{CHINESE_PATH}: weft examples (markers through closing fences) must match {ENGLISH_PATH}"
    );

    assert!(
        !en.ebnf_blocks.is_empty(),
        "{ENGLISH_PATH}: expected at least one ebnf block"
    );
    assert_eq!(
        zh.ebnf_blocks, en.ebnf_blocks,
        "{CHINESE_PATH}: ebnf blocks (opening through closing fences) must match {ENGLISH_PATH}"
    );
}

#[test]
fn reference_has_the_required_examples() {
    for (file, content) in [(ENGLISH_PATH, ENGLISH_DOC), (CHINESE_PATH, CHINESE_DOC)] {
        let scanned = scan_reference(file, content);
        for (idx, &(expected, source)) in REQUIRED_EXAMPLES.iter().enumerate() {
            assert!(
                scanned
                    .examples
                    .iter()
                    .any(|ex| ex.expected == expected && ex.source == source),
                "{file}: missing required example E{} (expected `{expected}`)",
                idx + 1
            );
        }
    }
}
