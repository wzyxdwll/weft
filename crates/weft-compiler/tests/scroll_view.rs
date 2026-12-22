//! RFC 0011 compiler tests for `ScrollView` arguments, styles, reserved name, and IR.

use weft_compiler::program::ViewNodeKind;
use weft_compiler::{analyze_source, AnalysisOutput, BuiltinElement};

/// Every diagnostic of `src` as `(code, source text of its span)`, in report order.
fn found(src: &str) -> Vec<(&'static str, String)> {
    let analysis = analyze_source(src);
    assert_eq!(analysis.program.is_some(), analysis.diagnostics.is_empty());
    analysis
        .diagnostics
        .iter()
        .map(|d| (d.code, src[d.span.start..d.span.end].to_string()))
        .collect()
}

fn expect(src: &str, expected: &[(&str, &str)]) {
    let actual = found(src);
    let actual: Vec<(&str, &str)> = actual.iter().map(|(c, s)| (*c, s.as_str())).collect();
    assert_eq!(actual, expected, "source:\n{src}");
}

fn valid(src: &str) -> AnalysisOutput {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics [{}] in:\n{src}",
        codes.join(", ")
    );
    assert!(analysis.program.is_some());
    analysis
}

/// Remove every `@start..end` span token from printed IR so structure can be compared directly.
fn strip_spans(ir: &str) -> String {
    let bytes = ir.as_bytes();
    let mut out = String::with_capacity(ir.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let mut j = i + 1;
            let start_digits = j;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > start_digits && j + 1 < bytes.len() && bytes[j] == b'.' && bytes[j + 1] == b'.' {
                j += 2;
                let end_digits = j;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j > end_digits {
                    i = j;
                    continue;
                }
            }
        }
        let ch = ir[i..].chars().next().expect("valid UTF-8");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[test]
fn scroll_view_style_target_diagnostics() {
    let src = r#"
    style bad_text {
        size: 16
    }
    style bad_hover {
        hover_bg: #112233
    }
    component App {
        view {
            ScrollView.size(16) { Text("a") }
            ScrollView.color(#ffffff) { Text("b") }
            ScrollView.bold() { Text("c") }
            ScrollView.hover_bg(#112233) { Text("d") }
            ScrollView.use(bad_text) { Text("e") }
            ScrollView.use(bad_hover) { Text("f") }
        }
    }
    "#;
    expect(
        src,
        &[
            ("style.target", ".size(16)"),
            ("style.target", ".color(#ffffff)"),
            ("style.target", ".bold()"),
            ("style.target", ".hover_bg(#112233)"),
            ("style.target", ".use(bad_text)"),
            ("style.target", ".use(bad_hover)"),
        ],
    );
}

#[test]
fn scroll_view_component_name_is_reserved() {
    let src = r#"
    component ScrollView {
        view {
            Text("nope")
        }
    }
    "#;
    expect(src, &[("name.duplicate", "ScrollView")]);
}

#[test]
fn scroll_view_rejects_text_input_and_other_unsupported_arguments() {
    let src = r#"
    component App {
        state draft: string = ""
        view {
            ScrollView(bind: draft) {}
            ScrollView(on_change: |v| { draft = v }) {}
            ScrollView(on_submit: { draft = "" }) {}
            ScrollView(placeholder: "hint") {}
            ScrollView(on_click: { draft = "x" }) {}
            ScrollView(size: 14) {}
            ScrollView(weight: bold) {}
        }
    }
    "#;
    expect(
        src,
        &[
            ("argument.unsupported", "bind: draft"),
            ("argument.unsupported", "on_change: |v| { draft = v }"),
            ("argument.unsupported", "on_submit: { draft = \"\" }"),
            ("argument.unsupported", "placeholder: \"hint\""),
            ("argument.unsupported", "on_click: { draft = \"x\" }"),
            ("argument.unsupported", "size: 14"),
            ("argument.unsupported", "weight: bold"),
        ],
    );
}

#[test]
fn scroll_view_rejects_positional_arguments() {
    let src = r#"
    component App {
        view {
            ScrollView("extra") {}
        }
    }
    "#;
    expect(src, &[("element.arity", "ScrollView(\"extra\") {}")]);
}

#[test]
fn scroll_view_accepts_column_arguments_styles_children_and_prints_ir_like_column() {
    let sv_src = r#"
    style list_box {
        bg: #1e293b
        radius: 8
        border: (1, #334155)
        padding_x: 10
        padding_y: 6
        grow: 1
        shrink: 1
        min_width: 0
        max_width: 400
        min_height: 0
        max_height: 300
    }
    component App {
        state pad: int = 12
        view {
            ScrollView(gap: 6, padding: pad, align: stretch, width: 240, height: 120).use(list_box) {
                Text("item")
                Button("ok")
            }
        }
    }
    "#;
    let sv_out = valid(sv_src);
    let sv_prog = sv_out.program.as_ref().expect("program");
    let sv_comp = sv_prog.component(sv_prog.runnable_component().expect("runnable"));
    let root = sv_comp.node(sv_comp.view_roots()[0]);
    match root.kind() {
        ViewNodeKind::Element(el) => assert_eq!(el.element(), BuiltinElement::ScrollView),
        _ => panic!("expected Element view node"),
    }

    let col_src = sv_src.replace("ScrollView(", "Column(");
    let col_out = valid(&col_src);
    let col_prog = col_out.program.as_ref().expect("program");

    let sv_ir = strip_spans(&sv_prog.to_string()).replace(" ScrollView ", " Column ");
    let col_ir = strip_spans(&col_prog.to_string());
    assert_eq!(sv_ir, col_ir);
}
