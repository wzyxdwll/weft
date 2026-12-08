//! RFC 0006 callback syntax: action block parameter lists and call statements.

use weft_syntax::{
    parse, parse_with_max_depth, ActionBlock, ActionStmt, CallArg, Diagnostic, Expr, ExprKind,
    Span, ViewBlockState, DEFAULT_MAX_NESTING_DEPTH, HARD_MAX_NESTING_DEPTH,
};

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
    diagnostics.iter().map(|d| d.code).collect()
}

fn render_args(args: &[CallArg]) -> String {
    args.iter()
        .map(|arg| match &arg.name {
            Some((name, _)) => format!("{name}: {}", render(&arg.value)),
            None => render(&arg.value),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn render(expr: &Expr) -> String {
    match &expr.kind {
        ExprKind::Ident(name) => name.clone(),
        ExprKind::Int(v) => v.to_string(),
        ExprKind::Bool(v) => v.to_string(),
        ExprKind::None => "none".to_string(),
        ExprKind::Some(args) => format!("some({})", render_args(args)),
        ExprKind::String(s) => format!("\"{}\"", s.as_str()),
        ExprKind::List(items) => format!(
            "[{}]",
            items.iter().map(render).collect::<Vec<_>>().join(", ")
        ),
        ExprKind::Call(call) => format!("{}({})", call.name, render_args(&call.args)),
        ExprKind::Binary { lhs, rhs, .. } => format!("({} # {})", render(lhs), render(rhs)),
        ExprKind::Error => "<error>".to_string(),
        _ => "<other>".to_string(),
    }
}

fn on_click_action(src: &str) -> (Span, Box<ActionBlock>) {
    let out = parse(src);
    assert!(
        out.diagnostics.is_empty(),
        "{src}: {:?}",
        codes(&out.diagnostics)
    );
    let btn = out.document.components[0].view[0]
        .as_element()
        .expect("element");
    let expr = &btn.named_args[0].value;
    let ExprKind::ActionBlock(block) = &expr.kind else {
        panic!("expected action block in: {src}");
    };
    (expr.span, block.clone())
}

#[test]
fn action_parameter_lists_cover_every_valid_form_and_span() {
    for (block_src, expected_params, expected_params_span) in [
        ("|a, b| { x = a }", vec!["a", "b"], Some("|a, b|")),
        ("|a,| { x = a }", vec!["a"], Some("|a,|")),
        ("|a| { x = a }", vec!["a"], Some("|a|")),
        ("|a, b,| { x = a }", vec!["a", "b"], Some("|a, b,|")),
        ("|| { x = 1 }", vec![], Some("||")),
        ("| | { x = 1 }", vec![], Some("| |")),
        ("{ x = 1 }", vec![], None),
    ] {
        let src = format!("component C {{ view {{ Button(\"ok\", on_click: {block_src}) }} }}");
        let (span, block) = on_click_action(&src);
        assert_eq!(slice(&src, span), block_src, "{block_src}");
        let names: Vec<&str> = block.params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, expected_params, "{block_src}");
        for param in &block.params {
            assert_eq!(slice(&src, param.span), param.name, "{block_src}");
        }
        assert_eq!(
            block.params_span.map(|s| slice(&src, s)),
            expected_params_span,
            "{block_src}"
        );
    }
}

#[test]
fn action_parameter_list_errors_report_and_preserve_following_members() {
    // Missing name inside parameter list.
    for (bad_block, culprit) in [
        ("|,| { x = 1 }", ","),
        ("|a, , b| { x = a }", ","),
        ("|1| { x = 1 }", "1"),
        ("|a, 2| { x = a }", "2"),
    ] {
        let src = format!(
            "component C {{ state a = 0 view {{ Button(\"ok\", on_click: {bad_block}) }} state keep = 1 }} \
             component Next {{ view {{ Text(\"n\") }} }}"
        );
        let out = parse(&src);
        assert_eq!(codes(&out.diagnostics), ["syntax.expected"], "{bad_block}");
        assert_eq!(slice(&src, out.diagnostics[0].span), culprit, "{bad_block}");
        let comp = &out.document.components[0];
        assert!(comp.fields.iter().any(|f| f.name == "keep"), "{bad_block}");
        assert_eq!(out.document.components.len(), 2, "{bad_block}");
        assert_eq!(
            out.document.components[1].view_state,
            ViewBlockState::Present
        );
    }

    // Missing closing `|` before `{`: reports `expected '|'` at `{` and keeps the body and members.
    for (bad_block, expected_params) in [
        ("|a { x = a }", vec!["a"]),
        ("|a, b { x = a }", vec!["a", "b"]),
        ("|a, { x = a }", vec!["a"]),
    ] {
        let src = format!(
            "component C {{ view {{ Button(\"ok\", on_click: {bad_block}) }} state keep = 1 }} \
             component Next {{ view {{ Text(\"n\") }} }}"
        );
        let out = parse(&src);
        assert_eq!(codes(&out.diagnostics), ["syntax.expected"], "{bad_block}");
        assert_eq!(slice(&src, out.diagnostics[0].span), "{", "{bad_block}");
        let btn = out.document.components[0].view[0]
            .as_element()
            .expect("element");
        let ExprKind::ActionBlock(block) = &btn.named_args[0].value.kind else {
            panic!("expected recovered action block for {bad_block}");
        };
        let names: Vec<&str> = block.params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, expected_params, "{bad_block}");
        assert_eq!(block.stmts.len(), 1, "{bad_block}");
        assert!(out.document.components[0]
            .fields
            .iter()
            .any(|f| f.name == "keep"));
        assert_eq!(out.document.components.len(), 2);
    }

    // Missing `{` after the list: `|a|`, `||` and `| |` all report at the next token and recover.
    for header in ["|a|", "|a, b|", "||", "| |"] {
        let in_button = format!(
            "component C {{ view {{ Button(\"ok\", on_click: {header}) Text(\"after\") }} state keep = 1 }}"
        );
        let out = parse(&in_button);
        assert_eq!(codes(&out.diagnostics), ["syntax.expected"], "{header}");
        assert_eq!(slice(&in_button, out.diagnostics[0].span), ")", "{header}");
        let comp = &out.document.components[0];
        assert_eq!(comp.view.len(), 2, "{header}");
        assert_eq!(
            comp.view[1].as_element().expect("element").tag,
            "Text",
            "{header}"
        );
        assert!(comp.fields.iter().any(|f| f.name == "keep"), "{header}");

        let in_field =
            format!("component C {{ state x = {header} state keep = 1 view {{ Text(\"ok\") }} }}");
        let out = parse(&in_field);
        assert_eq!(codes(&out.diagnostics), ["syntax.expected"], "{header}");
        assert_eq!(
            slice(&in_field, out.diagnostics[0].span),
            "state",
            "{header}"
        );
        let comp = &out.document.components[0];
        assert!(comp.fields.iter().any(|f| f.name == "keep"), "{header}");
        assert_eq!(comp.view_state, ViewBlockState::Present, "{header}");
    }

    // Missing closing `|` without `{` stops before enclosing `)` or following members.
    let unclosed_in_button =
        "component C { view { Button(\"ok\", on_click: |a) Text(\"after\") } state keep = 1 }";
    let out = parse(unclosed_in_button);
    assert_eq!(codes(&out.diagnostics), ["syntax.expected"]);
    assert_eq!(slice(unclosed_in_button, out.diagnostics[0].span), ")");
    assert_eq!(out.document.components[0].view.len(), 2);
    assert!(out.document.components[0]
        .fields
        .iter()
        .any(|f| f.name == "keep"));

    let unclosed_in_field = "component C { state x = |a state keep = 1 view { Text(\"ok\") } }";
    let out = parse(unclosed_in_field);
    assert_eq!(codes(&out.diagnostics), ["syntax.expected"]);
    assert_eq!(slice(unclosed_in_field, out.diagnostics[0].span), "state");
    assert!(out.document.components[0]
        .fields
        .iter()
        .any(|f| f.name == "keep"));
    assert_eq!(
        out.document.components[0].view_state,
        ViewBlockState::Present
    );
}

#[test]
fn call_statements_parse_zero_positional_named_and_trailing_comma_arguments() {
    let src = concat!(
        "component C { view { Button(\"ok\", on_click: {\n",
        "    on_done()\n",
        "    on_pick(1, x + 2)\n",
        "    on_named(id: 1, title: \"a\")\n",
        "    on_trail(1, 2,)\n",
        "}) } }"
    );
    let (_, block) = on_click_action(src);
    assert_eq!(block.stmts.len(), 4);

    struct CallCase<'a> {
        callee: &'a str,
        whole: &'a str,
        args: &'a [(Option<&'a str>, &'a str)],
    }

    let expectations = [
        CallCase {
            callee: "on_done",
            whole: "on_done()",
            args: &[],
        },
        CallCase {
            callee: "on_pick",
            whole: "on_pick(1, x + 2)",
            args: &[(None, "1"), (None, "(x # 2)")],
        },
        CallCase {
            callee: "on_named",
            whole: "on_named(id: 1, title: \"a\")",
            args: &[(Some("id"), "1"), (Some("title"), "\"a\"")],
        },
        CallCase {
            callee: "on_trail",
            whole: "on_trail(1, 2,)",
            args: &[(None, "1"), (None, "2")],
        },
    ];

    for (stmt, case) in block.stmts.iter().zip(&expectations) {
        let ActionStmt::Call(call) = stmt else {
            panic!("expected call statement for `{}`", case.callee);
        };
        assert_eq!(call.callee, case.callee);
        assert_eq!(slice(src, call.callee_span), case.callee);
        assert_eq!(slice(src, call.span), case.whole);
        assert_eq!(call.args.len(), case.args.len(), "{}", case.whole);
        for (arg, (expected_name, expected_val)) in call.args.iter().zip(case.args) {
            assert_eq!(
                arg.name.as_ref().map(|(n, _)| n.as_str()),
                *expected_name,
                "{}",
                case.whole
            );
            if let Some((name, name_span)) = &arg.name {
                assert_eq!(slice(src, *name_span), name, "{}", case.whole);
            }
            assert_eq!(render(&arg.value), *expected_val, "{}", case.whole);
        }
    }
}

#[test]
fn assignments_and_call_statements_mix_with_and_without_commas() {
    let src = concat!(
        "component C { view { Button(\"go\", on_click: {\n",
        "    count = count + 1,\n",
        "    on_step(count)\n",
        "    on_done(),\n",
        "    count = 0\n",
        "}) } }"
    );
    let (_, block) = on_click_action(src);
    assert_eq!(block.stmts.len(), 4);

    assert!(matches!(&block.stmts[0], ActionStmt::Assign(a) if a.target == "count"));
    assert!(
        matches!(&block.stmts[1], ActionStmt::Call(c) if c.callee == "on_step" && c.args.len() == 1)
    );
    assert!(
        matches!(&block.stmts[2], ActionStmt::Call(c) if c.callee == "on_done" && c.args.is_empty())
    );
    assert!(matches!(&block.stmts[3], ActionStmt::Assign(a) if a.target == "count"));

    let inline =
        "component C { view { Button(\"go\", on_click: { a = 1 on_a() b = 2, on_b(a, b) }) } }";
    let (_, block) = on_click_action(inline);
    assert_eq!(block.stmts.len(), 4);
    assert!(matches!(&block.stmts[0], ActionStmt::Assign(a) if a.target == "a"));
    assert!(matches!(&block.stmts[1], ActionStmt::Call(c) if c.callee == "on_a"));
    assert!(matches!(&block.stmts[2], ActionStmt::Assign(a) if a.target == "b"));
    assert!(
        matches!(&block.stmts[3], ActionStmt::Call(c) if c.callee == "on_b" && c.args.len() == 2)
    );
}

#[test]
fn overdeep_parameterized_actions_and_call_statements_respect_depth_limits() {
    let limit = 3;
    // Nested parameterized blocks beyond the limit recover the following component cleanly.
    let deep = "component A { state x = |a| { b = |c| { d = |e| { f = |g| { h = 1 } } } } view { Text(\"ok\") } } \
                component B { view { Text(\"b\") } }";
    let out = parse_with_max_depth(deep, limit);
    assert!(codes(&out.diagnostics).contains(&"syntax.depth"));
    assert_eq!(out.document.components.len(), 2);
    assert_eq!(out.document.components[1].name, "B");
    assert_eq!(
        out.document.components[1].view_state,
        ViewBlockState::Present
    );

    // Call statement argument height counts toward the expression height limit.
    let tall_call = "component A { view { Button(\"ok\", on_click: { on_pick(a + b + c) }) } }";
    let out = parse_with_max_depth(tall_call, 3);
    assert!(codes(&out.diagnostics).contains(&"syntax.depth"));

    // Many flat call statements in one block never recurse on the native stack.
    let calls = "f() ".repeat(70_000);
    let big = format!("component A {{ view {{ Button(\"ok\", on_click: {{ {calls} }}) }} }}");
    for depth in [DEFAULT_MAX_NESTING_DEPTH, HARD_MAX_NESTING_DEPTH] {
        let out = parse_with_max_depth(&big, depth);
        assert!(out.diagnostics.is_empty(), "{:?}", codes(&out.diagnostics));
        drop(out);
    }
}
