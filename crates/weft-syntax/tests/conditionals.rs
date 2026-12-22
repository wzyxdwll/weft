//! RFC 0012 WP1 syntax tests for conditional expressions: every expression position, headers,
//! patterns, error recovery, identifier collection, long chains, and nesting depth limits.

use weft_syntax::{
    parse, parse_with_max_depth, ActionStmt, Diagnostic, Expr, ExprKind, Node, Span, StyleValue,
    ViewBlockState, DEFAULT_MAX_NESTING_DEPTH, HARD_MAX_NESTING_DEPTH,
};

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

fn diags(src: &str, diagnostics: &[Diagnostic]) -> Vec<(&'static str, String)> {
    diagnostics
        .iter()
        .map(|d| (d.code, slice(src, d.span).to_string()))
        .collect()
}

fn expect_diags(src: &str, diagnostics: &[Diagnostic], expected: &[(&str, &str)]) {
    let actual = diags(src, diagnostics);
    let actual: Vec<(&str, &str)> = actual.iter().map(|(c, s)| (*c, s.as_str())).collect();
    assert_eq!(actual, expected, "source:\n{src}");
}

fn assert_clean(src: &str, diagnostics: &[Diagnostic]) {
    let actual = diags(src, diagnostics);
    assert!(
        actual.is_empty(),
        "unexpected diagnostics ({}) in:\n{src}",
        actual
            .iter()
            .map(|(c, s)| format!("{c}@`{s}`"))
            .collect::<Vec<_>>()
            .join(", ")
    );
}

#[test]
fn conditional_expressions_parse_in_every_expression_position_with_spans_and_idents() {
    let src = r#"
record Item {
    id: int = if true { 1 } else { 2 },
    label: string = if false { "a" } else if true { "b" } else { "c" },
}

context mode: int = if true { 10 } else { 20 }

theme light { text: #111 }
theme dark { text: #eee }

component Child {
    prop title: string = if true { "hi" } else { "bye" }
    view { Text(title) }
}

component App {
    prop p: int = if true { 1 } else { 2 }
    state flag: bool = true
    state alt: bool = false
    state count: int = if flag { 1 } else if alt { 2 } else { 3 }
    state items: list<Item> = [if flag { Item(id: if alt { 1 } else { 2 }) } else { Item(id: 3) }]
    state opt: option<int> = some(if flag { 4 } else { 5 })
    derived grown = items.append(if flag { Item(id: 6) } else { Item(id: 7) })
    derived unwrapped = opt.unwrap_or(if flag { 8 } else { 9 })
    provide mode = if flag { 1 } else { 0 }
    theme = if flag { dark } else { light }

    view {
        Column(
            gap: if flag { 4 } else { 8 },
            padding: if flag { 6 } else { 12 },
            width: if flag { 200 } else { 300 },
            height: if flag { 100 } else { 150 },
        ) {
            Text(if flag { "on" } else { "off" }, size: if flag { 14 } else { 16 })
            Button(
                if flag { "yes" } else { "no" },
                on_click: {
                    count = if flag { count + 1 } else { 0 }
                    on_pick(if flag { 1 } else { 2 })
                },
            )
            Child(title: if flag { "one" } else { "two" })
            if (if flag { alt } else { true }) {
                for item in (if flag { items } else { grown }) key (if flag { item.id } else { 0 }) {
                    Text(item.label)
                }
            }
        }
    }
}
"#;

    let out = parse(src);
    assert_clean(src, &out.diagnostics);
    assert_eq!(out.document.records.len(), 1);
    assert_eq!(out.document.contexts.len(), 1);
    assert_eq!(out.document.components.len(), 2);

    let app = &out.document.components[1];
    assert_eq!(app.view_state, ViewBlockState::Present);

    // Check AST structure, exact span, and source-order identifier collection on the `else if` chain.
    let count_init = app.fields[3].init.as_ref().expect("count initializer");
    assert_eq!(
        slice(src, count_init.span),
        "if flag { 1 } else if alt { 2 } else { 3 }"
    );
    let ExprKind::If(cond_expr) = &count_init.kind else {
        panic!("expected ExprKind::If on count initializer");
    };
    assert_eq!(cond_expr.branches.len(), 2);

    let mut idents = Vec::new();
    let chain = parse(
        "component C { derived x = if c0 { v0 } else if c1 { v1 } else { v2 } view { Text(\"x\") } }",
    );
    assert_clean("", &chain.diagnostics);
    chain.document.components[0].fields[0]
        .init
        .as_ref()
        .unwrap()
        .collect_identifiers(&mut idents);
    assert_eq!(idents, ["c0", "v0", "c1", "v1", "v2"]);

    // Verify action assignment and callback argument parsed as conditionals.
    let root = app.view[0].as_element().expect("Column");
    let button = root.children[1].as_element().expect("Button");
    let ExprKind::ActionBlock(block) = &button.named_args[0].value.kind else {
        panic!("expected action block");
    };
    assert_eq!(block.stmts.len(), 2);
    match &block.stmts[0] {
        ActionStmt::Assign(assign) => assert!(matches!(assign.value.kind, ExprKind::If(_))),
        _ => panic!("expected assign statement"),
    }
    match &block.stmts[1] {
        ActionStmt::Call(call) => assert!(matches!(call.args[0].value.kind, ExprKind::If(_))),
        _ => panic!("expected call statement"),
    }

    // Verify parenthesized conditionals in `if` header, `for` list, and `for` key.
    let Node::If(if_node) = &root.children[3] else {
        panic!("expected view if node");
    };
    assert!(matches!(
        if_node.branches[0].condition.kind,
        ExprKind::If(_)
    ));
    let Node::For(for_node) = &if_node.branches[0].children[0] else {
        panic!("expected view for node");
    };
    assert!(matches!(for_node.list.kind, ExprKind::If(_)));
    assert!(matches!(
        for_node.key.as_ref().map(|k| &k.kind),
        Some(ExprKind::If(_))
    ));
}

#[test]
fn bare_conditionals_in_headers_report_once_at_if_and_return_normal_node() {
    // 1. Bare conditional in `if` node header.
    let if_header = r#"component C {
    view {
        if if a { b } else { c } {
            Text("inside")
        }
        Text("after")
    }
}
component Next { view { Text("ok") } }"#;
    let out = parse(if_header);
    expect_diags(if_header, &out.diagnostics, &[("syntax.expected", "if")]);
    // Confirm the span points at the inner `if`, not the outer `if`.
    let outer_if = if_header.find("if if").unwrap();
    assert_eq!(
        out.diagnostics[0].span,
        Span::new(outer_if + 3, outer_if + 5)
    );
    assert_eq!(out.document.components.len(), 2);
    let view = &out.document.components[0].view;
    assert_eq!(view.len(), 2);
    let Node::If(if_node) = &view[0] else {
        panic!("expected view if node");
    };
    assert!(matches!(
        if_node.branches[0].condition.kind,
        ExprKind::If(_)
    ));
    assert_eq!(view[1].as_element().unwrap().tag, "Text");

    // 2. Bare conditional in `for` list header.
    let for_list = r#"component C {
    view {
        for item in if a { xs } else { ys } {
            Text(item)
        }
        Text("after")
    }
}
component Next { view { Text("ok") } }"#;
    let out = parse(for_list);
    expect_diags(for_list, &out.diagnostics, &[("syntax.expected", "if")]);
    assert_eq!(out.document.components.len(), 2);
    let view = &out.document.components[0].view;
    assert_eq!(view.len(), 2);
    let Node::For(for_node) = &view[0] else {
        panic!("expected view for node");
    };
    assert!(matches!(for_node.list.kind, ExprKind::If(_)));

    // 3. Bare conditional in `for` key header.
    let for_key = r#"component C {
    view {
        for item in xs key if a { item.id } else { 0 } {
            Text(item.name)
        }
        Text("after")
    }
}
component Next { view { Text("ok") } }"#;
    let out = parse(for_key);
    expect_diags(for_key, &out.diagnostics, &[("syntax.expected", "if")]);
    assert_eq!(out.document.components.len(), 2);
    let view = &out.document.components[0].view;
    assert_eq!(view.len(), 2);
    let Node::For(for_node) = &view[0] else {
        panic!("expected view for node");
    };
    assert!(matches!(
        for_node.key.as_ref().map(|k| &k.kind),
        Some(ExprKind::If(_))
    ));

    // 4. Bare conditional in the condition of another conditional expression.
    let nested_cond = r#"component C {
    state x = if if a { b } else { c } { 1 } else { 2 }
    state keep = 9
    view { Text("ok") }
}
component Next { view { Text("ok") } }"#;
    let out = parse(nested_cond);
    expect_diags(nested_cond, &out.diagnostics, &[("syntax.expected", "if")]);
    let outer_if = nested_cond.find("if if").unwrap();
    assert_eq!(
        out.diagnostics[0].span,
        Span::new(outer_if + 3, outer_if + 5)
    );
    assert_eq!(out.document.components.len(), 2);
    assert_eq!(out.document.components[0].fields.len(), 2);
    assert_eq!(out.document.components[0].fields[1].name, "keep");
    let ExprKind::If(outer) = &out.document.components[0].fields[0]
        .init
        .as_ref()
        .unwrap()
        .kind
    else {
        panic!("expected outer ExprKind::If");
    };
    assert!(matches!(outer.branches[0].condition.kind, ExprKind::If(_)));
}

#[test]
fn malformed_conditionals_report_once_become_error_nodes_and_preserve_following_items() {
    let cases = [
        // Missing final `else`
        (
            "missing else",
            "component C { state x = if a { 1 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "state",
        ),
        (
            "missing else after else if",
            "component C { state x = if a { 1 } else if b { 2 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "state",
        ),
        // Missing block
        (
            "missing if block before else",
            "component C { state x = if a else { 2 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "else",
        ),
        (
            "missing if block with bare expr",
            "component C { state x = if a 1 else { 2 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "1",
        ),
        (
            "missing else block with bare expr",
            "component C { state x = if a { 1 } else 2 state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "2",
        ),
        (
            "missing `if` after else",
            "component C { state x = if a { 1 } else b { 2 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "b",
        ),
        (
            "missing `if` after else in a chain",
            "component C { state x = if a { 1 } else b == c { 2 } else { 3 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "b",
        ),
        (
            "branches after the final else",
            "component C { state x = if a { 1 } else { 2 } else if b { 3 } else { 4 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "else",
        ),
        (
            "missing else block before member",
            "component C { state x = if a { 1 } else state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "state",
        ),
        // Empty blocks: first, last, and both
        (
            "empty first block",
            "component C { state x = if a {} else { 2 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "}",
        ),
        (
            "empty last block",
            "component C { state x = if a { 1 } else {} state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "}",
        ),
        (
            "empty both blocks",
            "component C { state x = if a {} else {} state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "}",
        ),
        // Extra tokens, including action-like blocks and balanced nested braces
        (
            "extra token in first block",
            "component C { state x = if a { 1 2 } else { 3 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "2",
        ),
        (
            "action-like block in first branch",
            "component C { state x = if a { m = 1 } else { 2 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "=",
        ),
        (
            "action-like block in else branch",
            "component C { state x = if a { 1 } else { m = 2 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "=",
        ),
        (
            "extra tokens with nested balanced braces",
            "component C { state x = if a { 1 { nested } 2 } else { 3 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "{",
        ),
        // Pattern branches: first and later `else if`
        (
            "pattern in first branch",
            "component C { state x = if some(v) = opt { v } else { 0 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "=",
        ),
        (
            "pattern in later else if",
            "component C { state x = if a { 1 } else if some(v) = opt { v } else { 0 } state keep = 2 view { Text(\"ok\") } } component Next { view { Text(\"n\") } }",
            "=",
        ),
    ];

    for (label, src, expected_tok) in cases {
        let out = parse(src);
        expect_diags(src, &out.diagnostics, &[("syntax.expected", expected_tok)]);
        assert_eq!(out.document.components.len(), 2, "{label}");
        assert_eq!(out.document.components[0].fields.len(), 2, "{label}");
        assert_eq!(out.document.components[0].fields[1].name, "keep", "{label}");
        assert_eq!(out.document.components[0].view.len(), 1, "{label}");
        assert_eq!(out.document.components[1].name, "Next", "{label}");
        let init = out.document.components[0].fields[0]
            .init
            .as_ref()
            .expect("error expr");
        assert_eq!(init.kind, ExprKind::Error, "{label}");
    }

    // Also verify recovery inside an element argument list keeps the following sibling element.
    let in_view =
        "component C { view { Column { Text(if a { m = 1 } else { 2 }) Text(\"kept\") } } }";
    let out = parse(in_view);
    expect_diags(in_view, &out.diagnostics, &[("syntax.expected", "=")]);
    let col = out.document.components[0].view[0].as_element().unwrap();
    assert_eq!(col.children.len(), 2);
    assert_eq!(
        col.children[0].as_element().unwrap().positional_args[0].kind,
        ExprKind::Error
    );
    assert_eq!(col.children[1].as_element().unwrap().tag, "Text");

    // `if some(1) == o { ... }` and `if some(x) == o { ... }` are ordinary conditions, not patterns.
    for cond in ["some(1) == o", "some(x) == o"] {
        let ok = format!(
            "component C {{ state x = if {cond} {{ 1 }} else {{ 2 }} view {{ Text(\"ok\") }} }}"
        );
        let out = parse(&ok);
        assert_clean(&ok, &out.diagnostics);
        assert!(matches!(
            out.document.components[0].fields[0]
                .init
                .as_ref()
                .unwrap()
                .kind,
            ExprKind::If(_)
        ));
    }

    // `if` outside `.use(...)` still keeps today's syntax diagnostics (covered in detail in the
    // conditional style tests below).
    let bg_cond = "component C { view { Button(\"x\").bg(if a { #fff } else { #000 }) } }";
    let out = parse(bg_cond);
    assert!(!out.diagnostics.is_empty());
    assert!(out.diagnostics.iter().all(|d| d.code == "syntax.expected"));
}

#[test]
fn long_conditional_chain_and_nesting_depth_limits_behave_without_per_branch_recursion() {
    // 1. A chain of 10,000 branches parses and drops cleanly on a normal test thread.
    let mut chain = String::from("component C { state x = ");
    for i in 0..10_000 {
        if i == 0 {
            chain.push_str("if a { 0 }");
        } else {
            chain.push_str(&format!(" else if a {{ {i} }}"));
        }
    }
    chain.push_str(" else { 10000 } state keep = 1 view { Text(\"ok\") } }");

    for depth in [DEFAULT_MAX_NESTING_DEPTH, usize::MAX] {
        let out = parse_with_max_depth(&chain, depth);
        assert_clean(&chain, &out.diagnostics);
        assert_eq!(out.document.components[0].fields.len(), 2);
        let init = out.document.components[0].fields[0].init.as_ref().unwrap();
        let ExprKind::If(cond_expr) = &init.kind else {
            panic!("expected ExprKind::If");
        };
        assert_eq!(cond_expr.branches.len(), 10_000);
        drop(out);
    }

    // 2. Nesting to the limit passes, and one more reports `syntax.depth`, at both default and usize::MAX.
    let build_nested = |levels: usize| {
        let mut s = String::from("component C { state x = ");
        for _ in 0..levels {
            s.push_str("if a { ");
        }
        s.push('1');
        for _ in 0..levels {
            s.push_str(" } else { 0 }");
        }
        s.push_str(" view { Text(\"ok\") } } component Next { view { Text(\"n\") } }");
        s
    };

    for (requested, effective) in [
        (DEFAULT_MAX_NESTING_DEPTH, DEFAULT_MAX_NESTING_DEPTH),
        (usize::MAX, HARD_MAX_NESTING_DEPTH),
    ] {
        // `effective - 1` nested conditionals have height `effective` (leaf `1` is height 1).
        let at_limit = build_nested(effective - 1);
        let out_ok = parse_with_max_depth(&at_limit, requested);
        assert_clean(&at_limit, &out_ok.diagnostics);
        assert_eq!(out_ok.document.components.len(), 2);
        drop(out_ok);

        // One more exceeds height `effective` and reports `syntax.depth`, keeping `Next`.
        let over_limit = build_nested(effective);
        let out_over = parse_with_max_depth(&over_limit, requested);
        assert!(
            out_over
                .diagnostics
                .iter()
                .any(|d| d.code == "syntax.depth"),
            "expected syntax.depth at requested={requested}, effective={effective}"
        );
        assert_eq!(out_over.document.components.len(), 2);
        assert_eq!(out_over.document.components[1].name, "Next");
        drop(out_over);
    }

    // 3. Expression height counts both condition and value height.
    let limit = 4;
    let ok_cond = "component C { state x = if a + b + c { 1 } else { 2 } view { Text(\"ok\") } }";
    assert_clean(ok_cond, &parse_with_max_depth(ok_cond, limit).diagnostics);
    let tall_cond =
        "component C { state x = if a + b + c + d { 1 } else { 2 } view { Text(\"ok\") } }";
    let out = parse_with_max_depth(tall_cond, limit);
    assert_eq!(
        out.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(),
        ["syntax.depth"]
    );
    let tall_else =
        "component C { state x = if a { 1 } else { a + b + c + d } view { Text(\"ok\") } }";
    let out = parse_with_max_depth(tall_else, limit);
    assert_eq!(
        out.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(),
        ["syntax.depth"]
    );

    // 4. An unclosed run of `if a {` stops cleanly at the nesting cap and preserves `Next`.
    let unclosed = format!(
        "component C {{ state x = {}1 view {{ Text(\"ok\") }} }} component Next {{ view {{ Text(\"n\") }} }}",
        "if a { ".repeat(HARD_MAX_NESTING_DEPTH + 40)
    );
    let out = parse_with_max_depth(&unclosed, usize::MAX);
    assert!(out.diagnostics.iter().any(|d| d.code == "syntax.depth"));
    assert_eq!(out.document.components.last().unwrap().name, "Next");
    drop(out);
}

#[test]
fn expr_collect_identifiers_visits_nested_conditionals_in_source_order() {
    let src = "component C { derived x = if c0 { if c1 { v1 } else { v2 } } else if c2 { \"{t1}-{t2}\" } else { v3 } view { Text(\"x\") } }";
    let out = parse(src);
    assert_clean(src, &out.diagnostics);
    let init: &Expr = out.document.components[0].fields[0].init.as_ref().unwrap();
    let mut idents = Vec::new();
    init.collect_identifiers(&mut idents);
    assert_eq!(idents, ["c0", "c1", "v1", "v2", "c2", "t1", "t2", "v3"]);
}

#[test]
fn conditional_styles_parse_all_branch_counts_trailing_comma_operators_and_spans() {
    let src = r#"component App {
    view {
        Column {
            Text("1").use(if a { s1 })
            Text("1e").use(if a { s1 } else { s2 })
            Text("2").use(if a { s1 } else if b { s2 })
            Text("2e").use(if a { s1 } else if b { s2 } else { s3 })
            Text("3").use(if a { s1 } else if b { s2 } else if c { s3 })
            Text("3e").use(if a { s1 } else if b { s2 } else if c { s3 } else { s4 })
            Text("comma").use(if a { s1 },)
            Text("comma_else").use(if a { s1 } else { s2 },)
            Text("ops").use(
                if !a && (-n + 1 * 2 / 1 - 1) <= 10 || (x == y && x != z && x < 5 && x > 0 && x >= 1) {
                    s1
                } else if opt.is_some() && xs.len() > 0 && item.done && some(1) == opt && none != opt && [1, 2] == xs && (if a { b } else { c }) {
                    s2
                } else {
                    s3
                }
            )
        }
    }
}"#;

    let out = parse(src);
    assert_clean(src, &out.diagnostics);
    let col = out.document.components[0].view[0].as_element().unwrap();
    assert_eq!(col.children.len(), 9);

    let expected_shapes = [
        (1usize, false),
        (1, true),
        (2, false),
        (2, true),
        (3, false),
        (3, true),
        (1, false),
        (1, true),
        (2, true),
    ];
    for (idx, (branch_count, has_else)) in expected_shapes.into_iter().enumerate() {
        let el = col.children[idx].as_element().unwrap();
        assert_eq!(el.modifiers.len(), 1, "child {idx}");
        let entry = &el.modifiers[0];
        assert_eq!(entry.name, "use", "child {idx}");
        assert_eq!(entry.args.len(), 1, "child {idx}");
        let StyleValue::If(if_style) = &entry.args[0] else {
            panic!("expected StyleValue::If on child {idx}");
        };
        assert_eq!(if_style.branches.len(), branch_count, "child {idx}");
        assert_eq!(if_style.else_style.is_some(), has_else, "child {idx}");
    }

    // Check exact spans on the 3-branch with else case (index 5).
    let el5 = col.children[5].as_element().unwrap();
    assert_eq!(
        slice(src, el5.modifiers[0].span),
        ".use(if a { s1 } else if b { s2 } else if c { s3 } else { s4 })"
    );
    let StyleValue::If(if5) = &el5.modifiers[0].args[0] else {
        panic!("expected StyleValue::If");
    };
    assert_eq!(
        slice(src, if5.span),
        "if a { s1 } else if b { s2 } else if c { s3 } else { s4 }"
    );
    assert_eq!(slice(src, if5.branches[0].condition.span), "a");
    assert_eq!(if5.branches[0].style, "s1");
    assert_eq!(slice(src, if5.branches[0].style_span), "s1");
    assert_eq!(slice(src, if5.branches[1].condition.span), "b");
    assert_eq!(if5.branches[1].style, "s2");
    assert_eq!(slice(src, if5.branches[1].style_span), "s2");
    assert_eq!(slice(src, if5.branches[2].condition.span), "c");
    assert_eq!(if5.branches[2].style, "s3");
    assert_eq!(slice(src, if5.branches[2].style_span), "s3");
    let (else_name, else_span) = if5.else_style.as_ref().unwrap();
    assert_eq!(else_name, "s4");
    assert_eq!(slice(src, *else_span), "s4");

    // Check trailing comma entry span vs IfStyle span.
    let el6 = col.children[6].as_element().unwrap();
    assert_eq!(slice(src, el6.modifiers[0].span), ".use(if a { s1 },)");
    let StyleValue::If(if6) = &el6.modifiers[0].args[0] else {
        panic!("expected StyleValue::If");
    };
    assert_eq!(slice(src, if6.span), "if a { s1 }");
}

#[test]
fn bare_conditional_in_use_condition_reports_once_at_inner_if() {
    let src = r#"component C {
    view {
        Column.use(if if a { b } else { c } { s1 }).bg(#111) {
            Text("kept")
        }
    }
}"#;
    let out = parse(src);
    expect_diags(src, &out.diagnostics, &[("syntax.expected", "if")]);
    let outer = src.find("if if").unwrap();
    assert_eq!(out.diagnostics[0].span, Span::new(outer + 3, outer + 5));
    let col = out.document.components[0].view[0].as_element().unwrap();
    assert_eq!(col.modifiers.len(), 2);
    assert_eq!(col.modifiers[1].name, "bg");
    assert_eq!(col.children.len(), 1);
    let StyleValue::If(if_style) = &col.modifiers[0].args[0] else {
        panic!("expected StyleValue::If");
    };
    assert!(matches!(
        if_style.branches[0].condition.kind,
        ExprKind::If(_)
    ));
}

#[test]
fn malformed_conditional_styles_report_once_become_error_and_keep_modifiers_and_children() {
    let cases = [
        // Missing blocks
        (
            "missing if block before rparen",
            "component C { view { Column.use(if a).bg(#111) { Text(\"kept\") } } }",
            ")",
        ),
        (
            "missing if block before else",
            "component C { view { Column.use(if a else { s2 }).bg(#111) { Text(\"kept\") } } }",
            "else",
        ),
        (
            "missing if block with bare name",
            "component C { view { Column.use(if a s1 else { s2 }).bg(#111) { Text(\"kept\") } } }",
            "s1",
        ),
        (
            "missing else block before rparen",
            "component C { view { Column.use(if a { s1 } else).bg(#111) { Text(\"kept\") } } }",
            ")",
        ),
        // Empty blocks
        (
            "empty if block",
            "component C { view { Column.use(if a {}).bg(#111) { Text(\"kept\") } } }",
            "}",
        ),
        (
            "empty else block",
            "component C { view { Column.use(if a { s1 } else {}).bg(#111) { Text(\"kept\") } } }",
            "}",
        ),
        (
            "empty both blocks",
            "component C { view { Column.use(if a {} else {}).bg(#111) { Text(\"kept\") } } }",
            "}",
        ),
        // Expression or two names in a block
        (
            "numeric expression in block",
            "component C { view { Column.use(if a { 1 + 2 }).bg(#111) { Text(\"kept\") } } }",
            "1",
        ),
        (
            "binary expression starting with ident in block",
            "component C { view { Column.use(if a { s1 + s2 }).bg(#111) { Text(\"kept\") } } }",
            "+",
        ),
        (
            "two names in block",
            "component C { view { Column.use(if a { s1 s2 }).bg(#111) { Text(\"kept\") } } }",
            "s2",
        ),
        (
            "comma-separated names in block",
            "component C { view { Column.use(if a { s1, s2 }).bg(#111) { Text(\"kept\") } } }",
            ",",
        ),
        // Pattern branches
        (
            "pattern in first branch",
            "component C { view { Column.use(if some(x) = opt { s1 }).bg(#111) { Text(\"kept\") } } }",
            "=",
        ),
        (
            "pattern in else if branch",
            "component C { view { Column.use(if a { s1 } else if some(x) = opt { s2 }).bg(#111) { Text(\"kept\") } } }",
            "=",
        ),
        // Extra arguments
        (
            "extra argument after comma",
            "component C { view { Column.use(if a { s1 }, s2).bg(#111) { Text(\"kept\") } } }",
            "s2",
        ),
        (
            "extra argument without comma",
            "component C { view { Column.use(if a { s1 } s2).bg(#111) { Text(\"kept\") } } }",
            "s2",
        ),
        // Forgotten `if` after `else`
        (
            "forgotten if after else",
            "component C { view { Column.use(if a { s1 } else b { x }).bg(#111) { Text(\"kept\") } } }",
            "b",
        ),
        (
            "forgotten if after else followed by else",
            "component C { view { Column.use(if a { s1 } else b { x } else { s3 }).bg(#111) { Text(\"kept\") } } }",
            "b",
        ),
        // Branches after the final `else`
        (
            "else if after final else",
            "component C { view { Column.use(if a { s1 } else { s2 } else if b { s3 }).bg(#111) { Text(\"kept\") } } }",
            "else",
        ),
        (
            "else after final else",
            "component C { view { Column.use(if a { s1 } else { s2 } else { s3 }).bg(#111) { Text(\"kept\") } } }",
            "else",
        ),
    ];

    for (label, src, expected_tok) in cases {
        let out = parse(src);
        expect_diags(src, &out.diagnostics, &[("syntax.expected", expected_tok)]);
        let col = out.document.components[0].view[0].as_element().unwrap();
        assert_eq!(col.modifiers.len(), 2, "{label}");
        assert_eq!(col.modifiers[0].name, "use", "{label}");
        assert_eq!(col.modifiers[0].args, vec![StyleValue::Error], "{label}");
        assert_eq!(col.modifiers[1].name, "bg", "{label}");
        assert_eq!(col.children.len(), 1, "{label}");
        assert_eq!(col.children[0].as_element().unwrap().tag, "Text", "{label}");
    }
}

#[test]
fn if_in_non_use_modifier_style_block_and_theme_keeps_existing_diagnostics() {
    // `.bg(if ...)` is parsed by `style_args`, not as a conditional style.
    let bg_src = "component C { view { Column.bg(if a { #fff } else { #000 }) } }";
    let out = parse(bg_src);
    expect_diags(
        bg_src,
        &out.diagnostics,
        &[
            ("syntax.expected", "if"),
            ("syntax.expected", "if"),
            ("syntax.expected", "#fff"),
            ("syntax.expected", "#000"),
            ("syntax.expected", ")"),
        ],
    );
    let col = out.document.components[0].view[0].as_element().unwrap();
    assert_eq!(col.modifiers[0].name, "bg");
    assert!(col.modifiers[0].args.is_empty());

    // `use:` inside a `style` definition does not accept conditional styles.
    let style_src = "style s { use: if a { x } else { y } }";
    let out = parse(style_src);
    expect_diags(
        style_src,
        &out.diagnostics,
        &[
            ("syntax.expected", "if"),
            ("syntax.expected", "if"),
            ("syntax.expected", "{"),
            ("syntax.expected", "{"),
            ("syntax.expected", "}"),
            ("syntax.expected", "else"),
            ("syntax.expected", "{"),
            ("syntax.expected", "y"),
            ("syntax.expected", "}"),
            ("syntax.expected", "}"),
        ],
    );

    // Theme entries do not accept conditional styles.
    let theme_src = "theme t { text: if a { #fff } else { #000 } }";
    let out = parse(theme_src);
    expect_diags(
        theme_src,
        &out.diagnostics,
        &[
            ("syntax.expected", "if"),
            ("syntax.expected", "if"),
            ("syntax.expected", "{"),
            ("syntax.expected", "{"),
            ("syntax.expected", "#fff"),
            ("syntax.expected", "else"),
            ("syntax.expected", "{"),
            ("syntax.expected", "#000"),
            ("syntax.expected", "}"),
            ("syntax.expected", "}"),
        ],
    );
}

#[test]
fn conditional_style_chain_is_flat_and_adds_one_nesting_level_for_conditions() {
    let mut chain = String::from("component C { view { Text(\"x\").use(");
    for i in 0..10_000 {
        if i == 0 {
            chain.push_str("if a { s0 }");
        } else {
            chain.push_str(&format!(" else if a {{ s{i} }}"));
        }
    }
    chain.push_str(" else { s_end }) } }");

    let out = parse_with_max_depth(&chain, DEFAULT_MAX_NESTING_DEPTH);
    assert_clean(&chain, &out.diagnostics);
    let el = out.document.components[0].view[0].as_element().unwrap();
    let StyleValue::If(if_style) = &el.modifiers[0].args[0] else {
        panic!("expected StyleValue::If");
    };
    assert_eq!(if_style.branches.len(), 10_000);
    drop(out);

    // `Column` has depth 1; `.use(if ...)` adds 1 (depth 2); `(a)` adds 1 (depth 3).
    // At limit 2, `if a { s1 }` fits (depth 2), while `if (a) { s1 }` exceeds depth 2.
    let fits = "component C { view { Text(\"x\").use(if a { s1 }) } }";
    assert_clean(fits, &parse_with_max_depth(fits, 2).diagnostics);

    let over = "component C { view { Text(\"x\").use(if (a) { s1 }) } }";
    let out = parse_with_max_depth(over, 2);
    assert_eq!(
        out.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(),
        ["syntax.depth"]
    );
}
