//! RFC 0007 control-flow parser tests: `if`/`else`, keyed `for`, contextual `key`, reserved words,
//! iterative `else if` chains, error recovery, and nesting depth limits.

use weft_syntax::{
    parse, parse_with_max_depth, Diagnostic, ExprKind, Node, SlotNodeKind, Span, ViewBlockState,
    DEFAULT_MAX_NESTING_DEPTH, HARD_MAX_NESTING_DEPTH,
};

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
    diagnostics.iter().map(|d| d.code).collect()
}

#[test]
fn if_and_for_forms_parse_with_exact_spans_and_nested_contexts() {
    let src = concat!(
        "component App {\n",
        "    state a: bool = true\n",
        "    state b: bool = false\n",
        "    state xs: list<int> = [1, 2]\n",
        "    view {\n",
        "        Column {\n",
        "            if a {\n",
        "                Text(\"only\")\n",
        "            }\n",
        "            if a {\n",
        "                Text(\"yes\")\n",
        "            } else {\n",
        "                Text(\"no\")\n",
        "            }\n",
        "            if a {\n",
        "                Text(\"first\")\n",
        "            } else if b {\n",
        "                Text(\"second\")\n",
        "            } else {\n",
        "                Text(\"third\")\n",
        "            }\n",
        "            for x in xs {\n",
        "                Text(\"{x}\")\n",
        "            }\n",
        "            for x, i in xs {\n",
        "                Text(\"{i}: {x}\")\n",
        "            }\n",
        "            for x in xs key x.id {\n",
        "                Panel {\n",
        "                    if a { Text(\"in-call\") }\n",
        "                    slot(footer) {\n",
        "                        for y, j in xs key y {\n",
        "                            if b {} else {}\n",
        "                        }\n",
        "                    }\n",
        "                }\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let out = parse(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    let col = out.document.components[0].view[0]
        .as_element()
        .expect("Column");
    assert_eq!(col.children.len(), 6);

    // 1. Bare `if`
    let if_only = col.children[0].as_if().expect("if_only");
    assert_eq!(if_only.branches.len(), 1);
    assert!(if_only.else_children.is_none());
    assert!(if_only.else_span.is_none());
    assert_eq!(
        slice(src, if_only.span),
        "if a {\n                Text(\"only\")\n            }"
    );
    assert_eq!(slice(src, if_only.branches[0].condition.span), "a");
    assert_eq!(
        slice(src, if_only.branches[0].span),
        slice(src, if_only.span)
    );
    assert_eq!(if_only.branches[0].children.len(), 1);
    assert_eq!(
        if_only.branches[0].children[0]
            .as_element()
            .expect("Text")
            .tag,
        "Text"
    );

    // 2. `if`/`else`
    let if_else = col.children[1].as_if().expect("if_else");
    assert_eq!(if_else.branches.len(), 1);
    assert_eq!(slice(src, if_else.branches[0].condition.span), "a");
    assert_eq!(
        slice(src, if_else.branches[0].span),
        "if a {\n                Text(\"yes\")\n            }"
    );
    let else_children = if_else.else_children.as_ref().expect("else children");
    assert_eq!(else_children.len(), 1);
    assert_eq!(
        slice(src, if_else.else_span.expect("else span")),
        "else {\n                Text(\"no\")\n            }"
    );
    assert!(slice(src, if_else.span).starts_with("if a {"));
    assert!(slice(src, if_else.span).ends_with("Text(\"no\")\n            }"));

    // 3. `if`/`else if`/`else`
    let if_chain = col.children[2].as_if().expect("if_chain");
    assert_eq!(if_chain.branches.len(), 2);
    assert_eq!(slice(src, if_chain.branches[0].condition.span), "a");
    assert_eq!(slice(src, if_chain.branches[1].condition.span), "b");
    assert_eq!(
        slice(src, if_chain.branches[1].span),
        "if b {\n                Text(\"second\")\n            }"
    );
    assert_eq!(if_chain.else_children.as_ref().expect("else").len(), 1);
    assert!(slice(src, if_chain.span).starts_with("if a {\n                Text(\"first\")"));
    assert!(slice(src, if_chain.span).ends_with("Text(\"third\")\n            }"));

    // 4. `for x in xs`
    let for_plain = col.children[3].as_for().expect("for_plain");
    assert_eq!(for_plain.item, "x");
    assert_eq!(slice(src, for_plain.item_span), "x");
    assert!(for_plain.index.is_none());
    assert_eq!(slice(src, for_plain.list.span), "xs");
    assert!(for_plain.key.is_none());
    assert_eq!(for_plain.children.len(), 1);
    assert_eq!(
        slice(src, for_plain.span),
        "for x in xs {\n                Text(\"{x}\")\n            }"
    );

    // 5. `for x, i in xs`
    let for_indexed = col.children[4].as_for().expect("for_indexed");
    assert_eq!(for_indexed.item, "x");
    assert_eq!(slice(src, for_indexed.item_span), "x");
    let (idx_name, idx_span) = for_indexed.index.as_ref().expect("index");
    assert_eq!(idx_name, "i");
    assert_eq!(slice(src, *idx_span), "i");
    assert_eq!(slice(src, for_indexed.list.span), "xs");
    assert!(for_indexed.key.is_none());
    assert_eq!(for_indexed.children.len(), 1);

    // 6. `for x in xs key x.id` with nested control flow in call and slot provider
    let for_keyed = col.children[5].as_for().expect("for_keyed");
    assert_eq!(for_keyed.item, "x");
    assert!(for_keyed.index.is_none());
    assert_eq!(slice(src, for_keyed.list.span), "xs");
    let key_expr = for_keyed.key.as_ref().expect("key expr");
    assert_eq!(slice(src, key_expr.span), "x.id");
    assert!(matches!(key_expr.kind, ExprKind::Field { .. }));
    assert_eq!(for_keyed.children.len(), 1);

    let panel = for_keyed.children[0].as_element().expect("Panel call");
    assert_eq!(panel.tag, "Panel");
    assert_eq!(panel.children.len(), 2);
    let nested_if = panel.children[0].as_if().expect("if in call");
    assert_eq!(slice(src, nested_if.span), "if a { Text(\"in-call\") }");
    let provider = panel.children[1].as_slot().expect("footer provider");
    let SlotNodeKind::Provider { name, children, .. } = &provider.kind else {
        panic!("expected footer provider");
    };
    assert_eq!(name, "footer");
    assert_eq!(children.len(), 1);
    let inner_for = children[0].as_for().expect("for in provider");
    assert_eq!(inner_for.item, "y");
    assert_eq!(inner_for.index.as_ref().map(|(n, _)| n.as_str()), Some("j"));
    assert_eq!(slice(src, inner_for.key.as_ref().expect("key").span), "y");
    let empty_if = inner_for.children[0].as_if().expect("empty if/else");
    assert!(empty_if.branches[0].children.is_empty());
    assert!(empty_if
        .else_children
        .as_ref()
        .expect("empty else")
        .is_empty());
}

#[test]
fn long_else_if_chain_parses_iteratively_without_depth_error() {
    let branches = 10_000usize;
    let mut src =
        String::from("component Chain { state c: bool = true view { if c { Text(\"0\") }");
    for i in 1..branches {
        src.push_str(&format!(" else if c {{ Text(\"{i}\") }}"));
    }
    src.push_str(" else { Text(\"end\") } } }");

    // Default nesting limit (64) and even a tight limit of 2 accept a 10,000-branch chain
    // because the whole `if` node counts as one level and parses iteratively.
    for limit in [DEFAULT_MAX_NESTING_DEPTH, 2] {
        let out = parse_with_max_depth(&src, limit);
        assert!(
            out.diagnostics.is_empty(),
            "limit {limit}: unexpected diagnostics [{}]",
            codes(&out.diagnostics).join(", ")
        );
        let if_node = out.document.components[0].view[0].as_if().expect("if node");
        assert_eq!(if_node.branches.len(), branches);
        assert_eq!(if_node.else_children.as_ref().expect("else").len(), 1);
        drop(out);
    }
}

#[test]
fn reserved_words_are_rejected_in_every_name_position() {
    for kw in ["if", "else", "for", "in", "none", "some"] {
        // 1. Field name
        let field_src = format!(
            "component C {{ state {kw}: int = 1 state keep: int = 2 view {{ Text(\"ok\") }} }}"
        );
        let out = parse(&field_src);
        assert!(!out.diagnostics.is_empty(), "field `{kw}` must fail");
        assert_eq!(out.diagnostics[0].code, "syntax.expected", "field `{kw}`");
        assert_eq!(
            slice(&field_src, out.diagnostics[0].span),
            kw,
            "field `{kw}`"
        );

        // 2. Component name
        let comp_src = format!(
            "component {kw} {{ view {{ Text(\"a\") }} }} component Next {{ view {{ Text(\"b\") }} }}"
        );
        let out = parse(&comp_src);
        assert!(!out.diagnostics.is_empty(), "component `{kw}` must fail");
        assert_eq!(
            out.diagnostics[0].code, "syntax.expected",
            "component `{kw}`"
        );
        assert_eq!(
            slice(&comp_src, out.diagnostics[0].span),
            kw,
            "component `{kw}`"
        );
        assert!(
            out.document.components.iter().any(|c| c.name == "Next"),
            "component `{kw}` must recover following component"
        );

        // 3. Record field name
        let rec_src = format!("record R {{ {kw}: int, keep: int }}");
        let out = parse(&rec_src);
        assert!(!out.diagnostics.is_empty(), "record field `{kw}` must fail");
        assert_eq!(
            out.diagnostics[0].code, "syntax.expected",
            "record field `{kw}`"
        );
        assert_eq!(
            slice(&rec_src, out.diagnostics[0].span),
            kw,
            "record field `{kw}`"
        );

        // 4. Callback parameter
        let param_src = format!("component C {{ view {{ Child(on_pick: |{kw}| {{ a = 1 }}) }} }}");
        let out = parse(&param_src);
        assert_eq!(
            codes(&out.diagnostics),
            ["syntax.expected"],
            "callback param `{kw}`"
        );
        assert_eq!(
            slice(&param_src, out.diagnostics[0].span),
            kw,
            "callback param `{kw}`"
        );

        // 5. Named argument (on component/element call and on record construction)
        let call_arg_src = format!("component C {{ view {{ Child({kw}: 1) }} }}");
        let out = parse(&call_arg_src);
        assert!(!out.diagnostics.is_empty(), "named arg `{kw}` must fail");
        assert_eq!(
            out.diagnostics[0].code, "syntax.expected",
            "named arg `{kw}`"
        );
        assert_eq!(
            slice(&call_arg_src, out.diagnostics[0].span),
            kw,
            "named arg `{kw}`"
        );

        let rec_arg_src =
            format!("component C {{ state x = Rec({kw}: 1) view {{ Text(\"a\") }} }}");
        let out = parse(&rec_arg_src);
        assert!(
            !out.diagnostics.is_empty(),
            "record named arg `{kw}` must fail"
        );
        assert_eq!(
            out.diagnostics[0].code, "syntax.expected",
            "record named arg `{kw}`"
        );
        assert_eq!(
            slice(&rec_arg_src, out.diagnostics[0].span),
            kw,
            "record named arg `{kw}`"
        );

        // 6. Loop item name and index name
        let loop_item_src =
            format!("component C {{ view {{ for {kw} in xs {{ Text(\"a\") }} }} }}");
        let out = parse(&loop_item_src);
        assert!(!out.diagnostics.is_empty(), "loop item `{kw}` must fail");
        assert_eq!(
            out.diagnostics[0].code, "syntax.expected",
            "loop item `{kw}`"
        );
        assert_eq!(
            slice(&loop_item_src, out.diagnostics[0].span),
            kw,
            "loop item `{kw}`"
        );

        let loop_idx_src =
            format!("component C {{ view {{ for item, {kw} in xs {{ Text(\"a\") }} }} }}");
        let out = parse(&loop_idx_src);
        assert!(!out.diagnostics.is_empty(), "loop index `{kw}` must fail");
        assert_eq!(
            out.diagnostics[0].code, "syntax.expected",
            "loop index `{kw}`"
        );
        assert_eq!(
            slice(&loop_idx_src, out.diagnostics[0].span),
            kw,
            "loop index `{kw}`"
        );

        // 7. Pattern binding name
        let pat_src = format!("component C {{ view {{ if some({kw}) = o {{ Text(\"a\") }} }} }}");
        let out = parse(&pat_src);
        assert!(!out.diagnostics.is_empty(), "pattern name `{kw}` must fail");
        assert_eq!(
            out.diagnostics[0].code, "syntax.expected",
            "pattern name `{kw}`"
        );
        assert_eq!(
            slice(&pat_src, out.diagnostics[0].span),
            kw,
            "pattern name `{kw}`"
        );
    }
}

#[test]
fn contextual_key_works_as_loop_name_field_name_and_in_key_expression() {
    let src = concat!(
        "record Entry { id: int, key: int = 0 }\n",
        "style key { padding: 4 }\n",
        "component App {\n",
        "    state key: list<Entry> = [Entry(id: 1)]\n",
        "    state items: list<Entry> = [Entry(id: 2)]\n",
        "    view {\n",
        "        Column.use(key) {\n",
        "            for key in items key key.id {\n",
        "                Text(\"{key}\")\n",
        "            }\n",
        "            for item in key key item.id {\n",
        "                Text(\"{item}\")\n",
        "            }\n",
        "            for key, idx in items key key.key {\n",
        "                Text(\"{idx}\")\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let out = parse(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    let col = out.document.components[0].view[0]
        .as_element()
        .expect("Column");
    assert_eq!(col.children.len(), 3);

    let f0 = col.children[0].as_for().expect("first for");
    assert_eq!(f0.item, "key");
    assert_eq!(slice(src, f0.list.span), "items");
    assert_eq!(slice(src, f0.key.as_ref().expect("key").span), "key.id");

    let f1 = col.children[1].as_for().expect("second for");
    assert_eq!(f1.item, "item");
    assert_eq!(slice(src, f1.list.span), "key");
    assert_eq!(slice(src, f1.key.as_ref().expect("key").span), "item.id");

    let f2 = col.children[2].as_for().expect("third for");
    assert_eq!(f2.item, "key");
    assert_eq!(f2.index.as_ref().map(|(n, _)| n.as_str()), Some("idx"));
    assert_eq!(slice(src, f2.list.span), "items");
    assert_eq!(slice(src, f2.key.as_ref().expect("key").span), "key.key");
}

#[test]
fn control_flow_recovery_reports_exact_spans_and_preserves_following_members() {
    let cases: &[(&str, &str, &[&str], bool)] = &[
        // Missing condition: `{` starts body
        (
            "if { Text(\"body\") } Text(\"after\")",
            "{",
            &["syntax.expected"],
            true,
        ),
        (
            "if a { Text(\"1\") } else if { Text(\"2\") } Text(\"after\")",
            "{",
            &["syntax.expected"],
            true,
        ),
        ("if", "}", &["syntax.expected"], false),
        // Missing list expression: `{` starts body
        (
            "for x in { Text(\"body\") } Text(\"after\")",
            "{",
            &["syntax.expected"],
            true,
        ),
        ("for x in", "}", &["syntax.expected"], false),
        // Missing key expression: `{` starts body
        (
            "for x in xs key { Text(\"body\") } Text(\"after\")",
            "{",
            &["syntax.expected"],
            true,
        ),
        ("for x in xs key", "}", &["syntax.expected"], false),
        // Missing loop name
        (
            "for in xs { Text(\"body\") } Text(\"after\")",
            "in",
            &["syntax.expected"],
            true,
        ),
        (
            "for { Text(\"body\") } Text(\"after\")",
            "{",
            &["syntax.expected"],
            true,
        ),
        (
            "for if in xs { Text(\"body\") } Text(\"after\")",
            "if",
            &["syntax.expected"],
            true,
        ),
        // Missing `in`
        (
            "for x xs { Text(\"body\") } Text(\"after\")",
            "xs",
            &["syntax.expected"],
            true,
        ),
        (
            "for x { Text(\"body\") } Text(\"after\")",
            "{",
            &["syntax.expected"],
            true,
        ),
        ("for x", "}", &["syntax.expected"], false),
        // Missing `{`
        ("if a Text(\"after\")", "Text", &["syntax.expected"], true),
        ("if a", "}", &["syntax.expected"], false),
        (
            "for x in xs Text(\"after\")",
            "Text",
            &["syntax.expected"],
            true,
        ),
        (
            "for x in xs key x.id Text(\"after\")",
            "Text",
            &["syntax.expected"],
            true,
        ),
        ("for x in xs", "}", &["syntax.expected"], false),
        // Missing name after `,`
        (
            "for x, in xs { Text(\"body\") } Text(\"after\")",
            "in",
            &["syntax.expected"],
            true,
        ),
        (
            "for x, { Text(\"body\") } Text(\"after\")",
            "{",
            &["syntax.expected"],
            true,
        ),
        ("for x,", "}", &["syntax.expected"], false),
        // `else` without preceding `if`
        (
            "else { Text(\"orphan\") } Text(\"after\")",
            "else",
            &["syntax.expected"],
            true,
        ),
        (
            "else if a { Text(\"orphan\") } else { Text(\"orphan2\") } Text(\"after\")",
            "else",
            &["syntax.expected"],
            true,
        ),
        ("else Text(\"after\")", "else", &["syntax.expected"], true),
        ("else", "else", &["syntax.expected"], false),
        // `else` followed by neither `if` nor `{`
        (
            "if a { Text(\"1\") } else Text(\"after\")",
            "Text",
            &["syntax.expected"],
            true,
        ),
        (
            "if a { Text(\"1\") } else",
            "}",
            &["syntax.expected"],
            false,
        ),
    ];

    for &(snippet, culprit, expected_codes, has_after_node) in cases {
        let src = format!(
            "component A {{ view {{ {snippet} }} state keep: int = 1 }} component Next {{ view {{ Text(\"ok\") }} }}"
        );
        let out = parse(&src);
        assert_eq!(codes(&out.diagnostics), expected_codes, "{snippet}");
        assert_eq!(slice(&src, out.diagnostics[0].span), culprit, "{snippet}");

        assert_eq!(out.document.components.len(), 2, "{snippet}");
        let comp_a = &out.document.components[0];
        assert_eq!(comp_a.name, "A", "{snippet}");
        assert!(
            comp_a.fields.iter().any(|f| f.name == "keep"),
            "{snippet}: following field `keep` was lost"
        );
        if has_after_node {
            let last_is_after = comp_a
                .view
                .last()
                .and_then(Node::as_element)
                .is_some_and(|el| el.tag == "Text");
            assert!(
                last_is_after,
                "{snippet}: following `Text(\"after\")` node was lost"
            );
        }
        let comp_next = &out.document.components[1];
        assert_eq!(comp_next.name, "Next", "{snippet}");
        assert_eq!(comp_next.view_state, ViewBlockState::Present, "{snippet}");
    }

    // Verify that `{` in missing condition/list/key actually parses the block as the body!
    let if_missing_cond = "component A { view { if { Text(\"inside\") } } }";
    let out = parse(if_missing_cond);
    let if_node = out.document.components[0].view[0].as_if().expect("IfNode");
    assert_eq!(if_node.branches[0].condition.kind, ExprKind::Error);
    assert_eq!(if_node.branches[0].children.len(), 1);
    assert_eq!(
        if_node.branches[0].children[0]
            .as_element()
            .expect("body Text")
            .tag,
        "Text"
    );

    let for_missing_list = "component A { view { for x in { Text(\"inside\") } } }";
    let out = parse(for_missing_list);
    let for_node = out.document.components[0].view[0]
        .as_for()
        .expect("ForNode");
    assert_eq!(for_node.item, "x");
    assert_eq!(for_node.list.kind, ExprKind::Error);
    assert_eq!(for_node.children.len(), 1);

    let for_missing_key = "component A { view { for x in xs key { Text(\"inside\") } } }";
    let out = parse(for_missing_key);
    let for_node = out.document.components[0].view[0]
        .as_for()
        .expect("ForNode");
    assert_eq!(for_node.item, "x");
    assert_eq!(
        for_node.key.as_ref().expect("error key").kind,
        ExprKind::Error
    );
    assert_eq!(for_node.children.len(), 1);
}

#[test]
fn control_flow_counts_toward_nesting_depth_and_recovers_safely() {
    // At limit = 3: Column (1) -> if (2) -> Text (3) succeeds.
    let ok_if = "component A { view { Column { if a { Text(\"ok\") } else { Text(\"no\") } } } }";
    let out_ok = parse_with_max_depth(ok_if, 3);
    assert!(
        out_ok.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out_ok.diagnostics).join(", ")
    );

    // At limit = 3: Column (1) -> if (2) -> if (3) -> Text (4 > 3) reports syntax.depth at `Text`.
    let deep_if_leaf = concat!(
        "component A { view { Column { if a { if b { Text(\"deep\") } } } } }\n",
        "component B { view { Text(\"ok\") } }\n",
    );
    let out = parse_with_max_depth(deep_if_leaf, 3);
    assert_eq!(codes(&out.diagnostics), ["syntax.depth"]);
    assert_eq!(slice(deep_if_leaf, out.diagnostics[0].span), "Text");
    assert_eq!(out.document.components.len(), 2);
    assert_eq!(out.document.components[1].name, "B");

    // Overdeep `if`/`else if`/`else` itself reports once at `if` and skips the whole chain.
    let deep_if_chain = concat!(
        "component A { view { Column { Column { Column { if a { Text(\"1\") } else if b { Text(\"2\") } else { Text(\"3\") } } } } } }\n",
        "component B { view { Text(\"ok\") } }\n",
    );
    let out = parse_with_max_depth(deep_if_chain, 3);
    assert_eq!(codes(&out.diagnostics), ["syntax.depth"]);
    assert_eq!(slice(deep_if_chain, out.diagnostics[0].span), "if");
    assert_eq!(out.document.components.len(), 2);
    assert_eq!(out.document.components[1].name, "B");
    assert_eq!(
        out.document.components[1].view_state,
        ViewBlockState::Present
    );

    // At limit = 3: Column (1) -> for (2) -> Text (3) succeeds; overdeep `for` reports at `for`.
    let ok_for = "component A { view { Column { for x in xs { Text(\"ok\") } } } }";
    assert!(parse_with_max_depth(ok_for, 3).diagnostics.is_empty());

    let deep_for = concat!(
        "component A { view { Column { Column { Column { for x in xs key x.id { Text(\"deep\") } } } } } }\n",
        "component B { view { Text(\"ok\") } }\n",
    );
    let out = parse_with_max_depth(deep_for, 3);
    assert_eq!(codes(&out.diagnostics), ["syntax.depth"]);
    assert_eq!(slice(deep_for, out.diagnostics[0].span), "for");
    assert_eq!(out.document.components.len(), 2);
    assert_eq!(out.document.components[1].name, "B");
    assert_eq!(
        out.document.components[1].view_state,
        ViewBlockState::Present
    );

    // Beyond the hard cap, deeply nested `if` and `for` never overflow the native stack.
    let over = HARD_MAX_NESTING_DEPTH + 16;
    for (open, close) in [("if a { ", "} "), ("for x in xs { ", "} ")] {
        let mut huge = String::from("component Deep { view { ");
        for _ in 0..over {
            huge.push_str(open);
        }
        huge.push_str("Text(\"leaf\") ");
        for _ in 0..over {
            huge.push_str(close);
        }
        huge.push_str("} } component After { view { Text(\"ok\") } }");
        for depth in [DEFAULT_MAX_NESTING_DEPTH, usize::MAX] {
            let out = parse_with_max_depth(&huge, depth);
            assert!(codes(&out.diagnostics).contains(&"syntax.depth"));
            assert_eq!(out.document.components.last().unwrap().name, "After");
            drop(out);
        }
    }
}

#[test]
fn option_expressions_and_pattern_branches_parse_with_exact_spans() {
    let src = concat!(
        "component App {\n",
        "    state a: option<int> = none\n",
        "    state b: option<int> = some(1)\n",
        "    state c = some(1,)\n",
        "    state d = some(b.unwrap_or(0))\n",
        "    state zero = some()\n",
        "    state two = some(1, 2)\n",
        "    state named = some(x: 1)\n",
        "    view {\n",
        "        Column {\n",
        "            if some(x) = a {\n",
        "                Text(\"{x}\")\n",
        "            } else if flag {\n",
        "                Text(\"flag\")\n",
        "            } else if some(y) = b {\n",
        "                Text(\"{y}\")\n",
        "            } else {\n",
        "                Text(\"none\")\n",
        "            }\n",
        "            if flag {\n",
        "                Text(\"first\")\n",
        "            } else if some(z) = a {\n",
        "                Text(\"{z}\")\n",
        "            }\n",
        "            if some(1) == a {\n",
        "                Text(\"eq\")\n",
        "            }\n",
        "            if some(none) == nested {\n",
        "                Text(\"nested\")\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let out = parse(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    let comp = &out.document.components[0];

    let init_a = comp.fields[0].init.as_ref().expect("init a");
    assert_eq!(init_a.kind, ExprKind::None);
    assert_eq!(slice(src, init_a.span), "none");

    let init_b = comp.fields[1].init.as_ref().expect("init b");
    let ExprKind::Some(args_b) = &init_b.kind else {
        panic!("expected ExprKind::Some for b");
    };
    assert_eq!(args_b.len(), 1);
    assert!(args_b[0].name.is_none());
    assert_eq!(slice(src, init_b.span), "some(1)");

    let init_c = comp.fields[2].init.as_ref().expect("init c");
    let ExprKind::Some(args_c) = &init_c.kind else {
        panic!("expected ExprKind::Some for c");
    };
    assert_eq!(args_c.len(), 1);
    assert_eq!(slice(src, init_c.span), "some(1,)");

    let init_d = comp.fields[3].init.as_ref().expect("init d");
    let mut idents = Vec::new();
    init_d.collect_identifiers(&mut idents);
    assert_eq!(idents, ["b"]);

    // `some()`, `some(1, 2)` and `some(x: 1)` parse as `ExprKind::Some` for compiler arity checks.
    let ExprKind::Some(args_zero) = &comp.fields[4].init.as_ref().expect("zero").kind else {
        panic!("expected ExprKind::Some for zero");
    };
    assert!(args_zero.is_empty());

    let ExprKind::Some(args_two) = &comp.fields[5].init.as_ref().expect("two").kind else {
        panic!("expected ExprKind::Some for two");
    };
    assert_eq!(args_two.len(), 2);

    let ExprKind::Some(args_named) = &comp.fields[6].init.as_ref().expect("named").kind else {
        panic!("expected ExprKind::Some for named");
    };
    assert_eq!(args_named.len(), 1);
    assert_eq!(
        args_named[0].name.as_ref().map(|(n, _)| n.as_str()),
        Some("x")
    );

    let col = comp.view[0].as_element().expect("Column");
    assert_eq!(col.children.len(), 4);

    // 1. Pattern in first and third branch, boolean in middle, plus else.
    let chain = col.children[0].as_if().expect("first if");
    assert_eq!(chain.branches.len(), 3);
    let (p0, p0_span) = chain.branches[0]
        .pattern
        .as_ref()
        .expect("branch 0 pattern");
    assert_eq!(p0, "x");
    assert_eq!(slice(src, *p0_span), "x");
    assert_eq!(slice(src, chain.branches[0].condition.span), "a");
    assert!(chain.branches[1].pattern.is_none());
    assert_eq!(slice(src, chain.branches[1].condition.span), "flag");
    let (p2, p2_span) = chain.branches[2]
        .pattern
        .as_ref()
        .expect("branch 2 pattern");
    assert_eq!(p2, "y");
    assert_eq!(slice(src, *p2_span), "y");
    assert_eq!(slice(src, chain.branches[2].condition.span), "b");
    assert!(chain.else_children.is_some());

    // 2. Boolean first, pattern in final `else if`.
    let chain2 = col.children[1].as_if().expect("second if");
    assert_eq!(chain2.branches.len(), 2);
    assert!(chain2.branches[0].pattern.is_none());
    let (p_last, p_last_span) = chain2.branches[1].pattern.as_ref().expect("last pattern");
    assert_eq!(p_last, "z");
    assert_eq!(slice(src, *p_last_span), "z");
    assert_eq!(slice(src, chain2.branches[1].condition.span), "a");

    // 3. `if some(1) == a` parses as a comparison, not a pattern branch.
    let cmp1 = col.children[2].as_if().expect("comparison if");
    assert_eq!(cmp1.branches.len(), 1);
    assert!(cmp1.branches[0].pattern.is_none());
    assert!(matches!(
        cmp1.branches[0].condition.kind,
        ExprKind::Compare { .. }
    ));
    assert_eq!(slice(src, cmp1.branches[0].condition.span), "some(1) == a");

    // 4. `if some(none) == nested` also parses as a comparison.
    let cmp2 = col.children[3].as_if().expect("nested comparison if");
    assert_eq!(cmp2.branches.len(), 1);
    assert!(cmp2.branches[0].pattern.is_none());
    assert!(matches!(
        cmp2.branches[0].condition.kind,
        ExprKind::Compare { .. }
    ));
    assert_eq!(
        slice(src, cmp2.branches[0].condition.span),
        "some(none) == nested"
    );
}

#[test]
fn bare_some_and_missing_pattern_scrutinee_and_deep_some_nesting_report_syntax_errors() {
    // `some` not followed by `(` is `syntax.expected`.
    let bare_src = "component C { state x = some state keep = 1 view { Text(\"ok\") } }";
    let out = parse(bare_src);
    assert_eq!(codes(&out.diagnostics), ["syntax.expected"]);
    assert_eq!(slice(bare_src, out.diagnostics[0].span), "state");
    assert!(out.document.components[0]
        .fields
        .iter()
        .any(|f| f.name == "keep"));

    // Missing scrutinee before `{` recovers the branch body.
    let missing_scrutinee =
        "component C { view { if some(x) = { Text(\"body\") } } } component Next { view { Text(\"ok\") } }";
    let out = parse(missing_scrutinee);
    assert_eq!(codes(&out.diagnostics), ["syntax.expected"]);
    assert_eq!(slice(missing_scrutinee, out.diagnostics[0].span), "{");
    let if_node = out.document.components[0].view[0].as_if().expect("if node");
    assert_eq!(
        if_node.branches[0]
            .pattern
            .as_ref()
            .map(|(n, _)| n.as_str()),
        Some("x")
    );
    assert_eq!(if_node.branches[0].condition.kind, ExprKind::Error);
    assert_eq!(if_node.branches[0].children.len(), 1);
    assert_eq!(out.document.components.len(), 2);

    // Deeply nested `some(some(...))` counts toward nesting and never overflows the stack.
    let over = HARD_MAX_NESTING_DEPTH + 16;
    let mut deep = String::from("component Deep { state x = ");
    for _ in 0..over {
        deep.push_str("some(");
    }
    deep.push('1');
    for _ in 0..over {
        deep.push(')');
    }
    deep.push_str(" view { Text(\"a\") } } component After { view { Text(\"b\") } }");
    for depth in [DEFAULT_MAX_NESTING_DEPTH, usize::MAX] {
        let out = parse_with_max_depth(&deep, depth);
        assert!(codes(&out.diagnostics).contains(&"syntax.depth"));
        assert_eq!(out.document.components.last().unwrap().name, "After");
        drop(out);
    }
}

#[test]
fn long_else_if_pattern_chain_parses_iteratively_without_depth_error() {
    let branches = 10_000usize;
    let mut src = String::from(
        "component Chain { state o: option<int> = none view { if some(x) = o { Text(\"{x}\") }",
    );
    for i in 1..branches {
        src.push_str(&format!(" else if some(x) = o {{ Text(\"{i}: {{x}}\") }}"));
    }
    src.push_str(" else { Text(\"end\") } } }");

    for limit in [DEFAULT_MAX_NESTING_DEPTH, 2] {
        let out = parse_with_max_depth(&src, limit);
        assert!(
            out.diagnostics.is_empty(),
            "limit {limit}: unexpected diagnostics [{}]",
            codes(&out.diagnostics).join(", ")
        );
        let if_node = out.document.components[0].view[0].as_if().expect("if node");
        assert_eq!(if_node.branches.len(), branches);
        assert!(if_node
            .branches
            .iter()
            .all(|b| b.pattern.as_ref().map(|(n, _)| n.as_str()) == Some("x")));
        assert_eq!(if_node.else_children.as_ref().expect("else").len(), 1);
        drop(out);
    }
}
