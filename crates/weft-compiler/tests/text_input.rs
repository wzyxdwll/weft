//! RFC 0011 compiler tests for `TextInput` arguments, `bind:`, diagnostics, styles and IR.

use weft_compiler::program::{ActionStmt, TypedExprKind, ViewNodeKind};
use weft_compiler::{analyze_source, AnalysisOutput, BuiltinElement, ValueType};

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
fn text_input_arity_and_children_diagnostics() {
    let src = r#"
    component App {
        view {
            Column {
                TextInput()
                TextInput("a", "b")
                TextInput("c") { Text("child") }
            }
        }
    }
    "#;
    expect(
        src,
        &[
            ("element.arity", "TextInput()"),
            ("element.arity", r#"TextInput("a", "b")"#),
            ("element.children", r#"TextInput("c") { Text("child") }"#),
        ],
    );
}

#[test]
fn text_input_value_placeholder_and_action_type_diagnostics() {
    let src = r#"
    component App {
        prop on_done: action
        prop on_edit: action(string)
        state draft: string = ""
        state count: int = 0
        view {
            Column {
                TextInput(42)
                TextInput(true)
                TextInput("ok", placeholder: 99)
                TextInput("ok", on_change: {})
                TextInput("ok", on_change: |a, b| { draft = a })
                TextInput("ok", on_change: on_done)
                TextInput("ok", on_change: 1 + 2)
                TextInput("ok", on_change: draft)
                TextInput("ok", on_submit: |x| {})
                TextInput("ok", on_submit: on_edit)
                TextInput("ok", on_submit: draft)
                TextInput("ok", placeholder: {})
                TextInput(bind: count)
            }
        }
    }
    "#;
    expect(
        src,
        &[
            ("type.mismatch", "42"),
            ("type.mismatch", "true"),
            ("type.mismatch", "99"),
            ("type.mismatch", "{}"),
            ("type.mismatch", "|a, b|"),
            ("type.mismatch", "on_change: on_done"),
            ("action.context", "on_change: 1 + 2"),
            ("action.context", "on_change: draft"),
            ("type.mismatch", "|x|"),
            ("type.mismatch", "on_submit: on_edit"),
            ("action.context", "on_submit: draft"),
            ("action.context", "{}"),
            ("type.mismatch", "count"),
        ],
    );
}

#[test]
fn bind_target_and_undefined_diagnostics_cover_every_non_state_binding() {
    let src = r#"
    record Box { title: string = "" }
    context shared: string = "ctx"
    theme dark {}
    component App {
        prop p: string = ""
        prop cb: action(string)
        state draft: string = ""
        state b: Box = Box()
        state items: list<string> = ["x"]
        state maybe: option<string> = some("y")
        derived d = draft
        inject shared
        view {
            Column {
                TextInput(bind: p)
                TextInput(bind: cb)
                TextInput(bind: d)
                TextInput(bind: shared)
                TextInput(bind: b.title)
                TextInput(bind: "lit")
                TextInput(bind: dark)
                TextInput(bind: missing_field)
                for item in items key item {
                    TextInput(bind: item)
                }
                if some(v) = maybe {
                    TextInput(bind: v)
                }
            }
        }
    }
    "#;
    expect(
        src,
        &[
            ("bind.target", "p"),
            ("bind.target", "cb"),
            ("bind.target", "d"),
            ("bind.target", "shared"),
            ("bind.target", "b.title"),
            ("bind.target", r#""lit""#),
            ("bind.target", "dark"),
            ("name.undefined", "missing_field"),
            ("bind.target", "item"),
            ("bind.target", "v"),
        ],
    );
}

#[test]
fn bind_conflict_reports_at_bind_arg_and_still_checks_other_args() {
    let src = r#"
    component App {
        state draft: string = ""
        view {
            Column {
                TextInput("a", bind: draft)
                TextInput(42, bind: draft)
                TextInput(bind: draft, on_change: |t| { draft = t })
                TextInput(on_change: {}, bind: draft)
            }
        }
    }
    "#;
    expect(
        src,
        &[
            ("bind.conflict", "bind: draft"),
            ("type.mismatch", "42"),
            ("bind.conflict", "bind: draft"),
            ("bind.conflict", "bind: draft"),
            ("type.mismatch", "{}"),
            ("bind.conflict", "bind: draft"),
        ],
    );
}

#[test]
fn unsupported_and_unknown_argument_diagnostics_for_text_input_args() {
    let src = r#"
    component App {
        state draft: string = ""
        view {
            Column {
                Button("a", bind: draft)
                Button("b", on_change: |t| { draft = t })
                Button("c", on_submit: {})
                Text("d", placeholder: "hint")
                TextInput("e", width: 100)
                UnknownWidget(bogus: 1, bind: draft, on_change: |t| { draft = t }, on_submit: {}, placeholder: "p")
                UnknownWidget(on_change: {}, on_submit: |x| {})
            }
        }
    }
    "#;
    expect(
        src,
        &[
            ("argument.unsupported", "bind: draft"),
            ("argument.unsupported", "on_change: |t| { draft = t }"),
            ("argument.unsupported", "on_submit: {}"),
            ("argument.unsupported", r#"placeholder: "hint""#),
            ("argument.unsupported", "width: 100"),
            (
                "element.unknown",
                r#"UnknownWidget(bogus: 1, bind: draft, on_change: |t| { draft = t }, on_submit: {}, placeholder: "p")"#,
            ),
            ("argument.unknown", "bogus: 1"),
            (
                "element.unknown",
                "UnknownWidget(on_change: {}, on_submit: |x| {})",
            ),
            ("type.mismatch", "{}"),
            ("type.mismatch", "|x|"),
        ],
    );
}

#[test]
fn text_input_component_name_and_style_target_diagnostics() {
    let bad_comp = r#"
    component TextInput {
        view { Text("no") }
    }
    "#;
    expect(bad_comp, &[("name.duplicate", "TextInput")]);

    let style_src = r#"
    style bad_btn { hover_bg: #112233 }
    component App {
        view {
            Column {
                TextInput("ok").size(18).color(#112233).bold().bg(#223344).border(1, #334455).radius(4).padding(6)
                TextInput("no1").hover_bg(#112233)
                TextInput("no2").use(bad_btn)
            }
        }
    }
    "#;
    expect(
        style_src,
        &[
            ("style.target", ".hover_bg(#112233)"),
            ("style.target", ".use(bad_btn)"),
        ],
    );
}

#[test]
fn forwarded_on_change_lowers_with_value_span_and_exempt_parameter() {
    let src = r#"
    component App {
        prop on_edit: action(string)
        state text: string = ""
        view {
            TextInput(text, on_change: on_edit)
        }
    }
    "#;
    let out = valid(src);
    let program = out.program.expect("program");
    let comp = program.component(program.runnable_component().expect("root"));
    assert_eq!(comp.actions().len(), 1);
    let action = &comp.actions()[0];
    let expected_slice = "on_edit";
    let expected_start = src.rfind(expected_slice).expect("on_edit span");
    let expected_end = expected_start + expected_slice.len();
    assert_eq!(
        (action.span().start, action.span().end),
        (expected_start, expected_end)
    );
    assert_eq!(action.params().len(), 1);
    let param = &action.params()[0];
    assert_eq!(param.name(), "text");
    assert_eq!(param.ty(), ValueType::String);
    assert_eq!(param.span(), action.span());
    assert_eq!(action.statements().len(), 1);
    let ActionStmt::Invoke(inv) = &action.statements()[0] else {
        panic!("expected Invoke statement");
    };
    assert_eq!(inv.span(), action.span());
    assert_eq!(inv.callee_span(), action.span());
    assert_eq!(inv.args().len(), 1);
    assert_eq!(inv.args()[0].span(), action.span());
    assert_eq!(inv.args()[0].kind(), &TypedExprKind::ParamRead(param.id()));

    let printed = program.to_string();
    let expected_action_line = format!(
        "  action a0 |p0 text: string @{expected_start}..{expected_end}| @{expected_start}..{expected_end} [call f0(p0:string@{expected_start}..{expected_end}) @{expected_start}..{expected_end}]"
    );
    assert!(
        printed.lines().any(|line| line == expected_action_line),
        "missing expected action line:\n  want: {expected_action_line}\n  full IR:\n{printed}"
    );
}

#[test]
fn bind_in_slot_content_resolves_to_author_field_and_author_action() {
    let src = r#"
    component Wrapper {
        state draft: string = "wrapper"
        view {
            Column {
                slot
            }
        }
    }
    component App {
        state draft: string = "author"
        view {
            Wrapper {
                TextInput(bind: draft)
            }
        }
    }
    "#;
    let out = valid(src);
    let program = out.program.expect("program");
    let wrapper = program
        .components()
        .iter()
        .find(|c| c.name() == "Wrapper")
        .expect("Wrapper");
    let app = program
        .components()
        .iter()
        .find(|c| c.name() == "App")
        .expect("App");

    // Wrapper owns no actions; the slot content's synthesized bind action belongs to App.
    assert!(wrapper.actions().is_empty());
    assert_eq!(app.actions().len(), 1);
    let author_draft = app.fields()[0].id();
    let action = &app.actions()[0];
    assert_eq!(action.params().len(), 1);
    let p0 = action.params()[0].id();
    let ActionStmt::Assign(assign) = &action.statements()[0] else {
        panic!("expected Assign statement");
    };
    assert_eq!(assign.target(), author_draft);
    assert_eq!(assign.value().kind(), &TypedExprKind::ParamRead(p0));

    let call = app
        .node(app.view_roots()[0])
        .as_call()
        .expect("Wrapper call");
    assert_eq!(call.default_content().len(), 1);
    let ViewNodeKind::Element(el) = app.node(call.default_content()[0]).kind() else {
        panic!("expected TextInput element");
    };
    assert_eq!(el.element(), BuiltinElement::TextInput);
    assert_eq!(
        el.value().expect("value").kind(),
        &TypedExprKind::FieldRead(author_draft)
    );
    assert_eq!(el.on_change(), Some(action.id()));
}

#[test]
fn bind_action_numbering_follows_argument_position_and_spans() {
    let bind_first = r#"
    component App {
        state draft: string = ""
        state count: int = 0
        view {
            TextInput(bind: draft, on_submit: { count = count + 1 })
        }
    }
    "#;
    let out = valid(bind_first);
    let program = out.program.expect("program");
    let comp = program.component(program.runnable_component().expect("root"));
    let ViewNodeKind::Element(el) = comp.node(comp.view_roots()[0]).kind() else {
        panic!("expected TextInput");
    };
    assert_eq!(el.on_change().map(|a| a.index()), Some(0));
    assert_eq!(el.on_submit().map(|a| a.index()), Some(1));

    // Verify exact bind spans: value has name span, action/param/stmt/param_read have bind arg span.
    let bind_arg = "bind: draft";
    let bind_start = bind_first.find(bind_arg).expect("bind arg");
    let bind_end = bind_start + bind_arg.len();
    let name_start = bind_start + "bind: ".len();
    let name_end = bind_end;
    assert_eq!(
        (
            el.value().unwrap().span().start,
            el.value().unwrap().span().end
        ),
        (name_start, name_end)
    );
    let a0 = &comp.actions()[0];
    assert_eq!((a0.span().start, a0.span().end), (bind_start, bind_end));
    assert_eq!(
        (a0.params()[0].span().start, a0.params()[0].span().end),
        (bind_start, bind_end)
    );
    let ActionStmt::Assign(assign) = &a0.statements()[0] else {
        panic!("expected Assign");
    };
    assert_eq!(
        (assign.span().start, assign.span().end),
        (bind_start, bind_end)
    );
    assert_eq!(
        (assign.value().span().start, assign.value().span().end),
        (bind_start, bind_end)
    );

    let submit_first = r#"
    component App {
        state draft: string = ""
        state count: int = 0
        view {
            TextInput(on_submit: { count = count + 1 }, bind: draft)
        }
    }
    "#;
    let out2 = valid(submit_first);
    let program2 = out2.program.expect("program");
    let comp2 = program2.component(program2.runnable_component().expect("root"));
    let ViewNodeKind::Element(el2) = comp2.node(comp2.view_roots()[0]).kind() else {
        panic!("expected TextInput");
    };
    assert_eq!(el2.on_submit().map(|a| a.index()), Some(0));
    assert_eq!(el2.on_change().map(|a| a.index()), Some(1));
}

#[test]
fn bind_ir_matches_hand_written_form_when_text_is_free_and_when_text_is_in_scope() {
    // 1. When `text` is free, `bind` and hand-written `|text|` print identically apart from spans.
    let bind_free = r#"
    component App {
        state draft: string = ""
        view {
            TextInput(bind: draft, placeholder: "type here")
        }
    }
    "#;
    let manual_free = r#"
    component App {
        state draft: string = ""
        view {
            TextInput(draft, on_change: |text| { draft = text }, placeholder: "type here")
        }
    }
    "#;
    let ir_bind_free = strip_spans(&valid(bind_free).program.unwrap().to_string());
    let ir_manual_free = strip_spans(&valid(manual_free).program.unwrap().to_string());
    assert_eq!(ir_bind_free, ir_manual_free);

    // 2. With a field named `text`: hand-written `|text|` is rejected (`name.duplicate`),
    //    and `bind: text` equals hand-written `|proposed|` apart from spans and parameter name.
    let manual_dup_same = r#"
    component App {
        state text: string = ""
        view {
            TextInput(text, on_change: |text| { text = text })
        }
    }
    "#;
    expect(manual_dup_same, &[("name.duplicate", "text")]);

    let bind_named_text = r#"
    component App {
        state text: string = ""
        view {
            TextInput(bind: text)
        }
    }
    "#;
    let manual_named_text = r#"
    component App {
        state text: string = ""
        view {
            TextInput(text, on_change: |proposed| { text = proposed })
        }
    }
    "#;
    let ir_bind_text = strip_spans(&valid(bind_named_text).program.unwrap().to_string());
    let ir_manual_text = strip_spans(&valid(manual_named_text).program.unwrap().to_string());
    assert_eq!(
        ir_bind_text,
        ir_manual_text.replace("p0 proposed:", "p0 text:")
    );

    // 3. With `bind: draft` next to an unrelated `state text`: hand-written `|text|` is rejected
    //    (`name.duplicate`), and `bind: draft` equals hand-written `|proposed|` apart from spans
    //    and parameter name.
    let manual_dup_unrelated = r#"
    component App {
        state draft: string = ""
        state text: int = 0
        view {
            TextInput(draft, on_change: |text| { draft = text })
        }
    }
    "#;
    expect(
        manual_dup_unrelated,
        &[
            ("name.duplicate", "text"),
            ("type.mismatch", "draft = text"),
        ],
    );

    let bind_next_to_text = r#"
    component App {
        state draft: string = ""
        state text: int = 0
        view {
            TextInput(bind: draft)
        }
    }
    "#;
    let manual_next_to_text = r#"
    component App {
        state draft: string = ""
        state text: int = 0
        view {
            TextInput(draft, on_change: |proposed| { draft = proposed })
        }
    }
    "#;
    let ir_bind_next = strip_spans(&valid(bind_next_to_text).program.unwrap().to_string());
    let ir_manual_next = strip_spans(&valid(manual_next_to_text).program.unwrap().to_string());
    assert_eq!(
        ir_bind_next,
        ir_manual_next.replace("p0 proposed:", "p0 text:")
    );

    // 4. Loop and pattern variables named `text` do not collide with `bind`'s parameter either.
    let bind_in_loop_and_pattern = r#"
    component App {
        state draft: string = ""
        state xs: list<string> = ["a"]
        state opt: option<string> = some("b")
        view {
            Column {
                for text in xs key text {
                    TextInput(bind: draft)
                }
                if some(text) = opt {
                    TextInput(bind: draft)
                }
            }
        }
    }
    "#;
    valid(bind_in_loop_and_pattern);
}
