//! RFC 0007 component and slot parser tests: `pub component`, `name_span`, `Node`, and `slot` nodes.

use weft_syntax::{
    parse, parse_with_max_depth, Diagnostic, Node, SlotNodeKind, Span, ViewBlockState,
    DEFAULT_MAX_NESTING_DEPTH, HARD_MAX_NESTING_DEPTH,
};

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
    diagnostics.iter().map(|d| d.code).collect()
}

#[test]
fn pub_and_private_components_record_visibility_and_name_spans() {
    let src = concat!(
        "pub component Card {\n",
        "    prop title: string = \"hi\"\n",
        "    view { Text(title) }\n",
        "}\n",
        "component App {\n",
        "    view { Card(title: \"ok\") }\n",
        "}\n",
    );
    let out = parse(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    assert_eq!(out.document.components.len(), 2);

    let card = &out.document.components[0];
    assert!(card.public);
    assert_eq!(card.name, "Card");
    assert_eq!(slice(src, card.name_span), "Card");
    assert!(slice(src, card.span).starts_with("pub component Card"));
    assert!(slice(src, card.span).ends_with('}'));

    let app = &out.document.components[1];
    assert!(!app.public);
    assert_eq!(app.name, "App");
    assert_eq!(slice(src, app.name_span), "App");
    assert!(slice(src, app.span).starts_with("component App"));
    let call = app.view[0].as_element().expect("call element");
    assert_eq!(slice(src, call.tag_span), "Card");
    assert_eq!(slice(src, call.span), "Card(title: \"ok\")");

    // `pub component` acts as a declaration boundary when a preceding declaration is unclosed.
    let unclosed =
        "component Broken { view { Text(\"a\") }\npub component Next { view { Text(\"b\") } }";
    let out = parse(unclosed);
    assert_eq!(codes(&out.diagnostics), ["syntax.expected"]);
    assert_eq!(out.document.components.len(), 2);
    assert!(out.document.components[1].public);
    assert_eq!(out.document.components[1].name, "Next");
    assert_eq!(
        slice(unclosed, out.document.components[1].name_span),
        "Next"
    );
}

#[test]
fn slot_node_forms_parse_distinctly_with_exact_spans() {
    let src = concat!(
        "component Panel {\n",
        "    view {\n",
        "        Column {\n",
        "            slot\n",
        "            slot(footer)\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component App {\n",
        "    view {\n",
        "        Panel {\n",
        "            Text(\"body\")\n",
        "            slot(footer) {\n",
        "                Text(\"end\")\n",
        "                slot(inner)\n",
        "            }\n",
        "            slot(empty) {}\n",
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

    let panel_col = out.document.components[0].view[0]
        .as_element()
        .expect("Column");
    assert_eq!(panel_col.children.len(), 2);

    let default_outlet = panel_col.children[0].as_slot().expect("default outlet");
    assert_eq!(slice(src, default_outlet.span), "slot");
    assert!(matches!(
        default_outlet.kind,
        SlotNodeKind::Outlet { name: None }
    ));

    let named_outlet = panel_col.children[1].as_slot().expect("named outlet");
    assert_eq!(slice(src, named_outlet.span), "slot(footer)");
    let SlotNodeKind::Outlet {
        name: Some((name, name_span)),
    } = &named_outlet.kind
    else {
        panic!("expected named outlet");
    };
    assert_eq!(name, "footer");
    assert_eq!(slice(src, *name_span), "footer");

    let panel_call = out.document.components[1].view[0]
        .as_element()
        .expect("Panel call");
    assert_eq!(panel_call.children.len(), 3);
    assert!(matches!(panel_call.children[0], Node::Element(_)));

    let footer_provider = panel_call.children[1].as_slot().expect("footer provider");
    assert!(slice(src, footer_provider.span).starts_with("slot(footer) {"));
    assert!(slice(src, footer_provider.span).ends_with('}'));
    let SlotNodeKind::Provider {
        name,
        name_span,
        children,
    } = &footer_provider.kind
    else {
        panic!("expected footer provider");
    };
    assert_eq!(name, "footer");
    assert_eq!(slice(src, *name_span), "footer");
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].as_element().expect("Text").tag, "Text");
    let inner_outlet = children[1].as_slot().expect("inner outlet");
    assert_eq!(slice(src, inner_outlet.span), "slot(inner)");

    let empty_provider = panel_call.children[2].as_slot().expect("empty provider");
    assert_eq!(slice(src, empty_provider.span), "slot(empty) {}");
    let SlotNodeKind::Provider {
        name,
        name_span,
        children,
    } = &empty_provider.kind
    else {
        panic!("expected empty provider");
    };
    assert_eq!(name, "empty");
    assert_eq!(slice(src, *name_span), "empty");
    assert!(children.is_empty());
}

#[test]
fn bare_slot_with_block_reports_syntax_expected_and_recovers() {
    let src = concat!(
        "component App {\n",
        "    view {\n",
        "        Panel {\n",
        "            slot { Text(\"nope\") }\n",
        "            Text(\"after\")\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Next { view { Text(\"ok\") } }\n",
    );
    let out = parse(src);
    assert_eq!(codes(&out.diagnostics), ["syntax.expected"]);
    assert_eq!(slice(src, out.diagnostics[0].span), "{");
    assert_eq!(out.document.components.len(), 2);
    let panel = out.document.components[0].view[0]
        .as_element()
        .expect("Panel");
    assert_eq!(panel.children.len(), 1);
    assert_eq!(panel.children[0].as_element().expect("after").tag, "Text");
    assert_eq!(
        out.document.components[1].view_state,
        ViewBlockState::Present
    );

    // Malformed `slot(...)` headers also report `syntax.expected` and keep following nodes.
    for (bad, culprit) in [
        ("slot() Text(\"after\")", ")"),
        ("slot(1) Text(\"after\")", "1"),
        ("slot(a, b) Text(\"after\")", ","),
    ] {
        let src = format!("component App {{ view {{ {bad} }} }}");
        let out = parse(&src);
        assert_eq!(codes(&out.diagnostics), ["syntax.expected"], "{bad}");
        assert_eq!(slice(&src, out.diagnostics[0].span), culprit, "{bad}");
        assert_eq!(out.document.components[0].view.len(), 1, "{bad}");
        assert_eq!(
            out.document.components[0].view[0]
                .as_element()
                .expect("after")
                .tag,
            "Text",
            "{bad}"
        );
    }
}

#[test]
fn slot_stays_an_ordinary_identifier_outside_node_position() {
    let src = concat!(
        "record Box { slot: int = 1 }\n",
        "style slot { padding: 4 }\n",
        "component Child {\n",
        "    prop slot: int = 0\n",
        "    view { Text(\"{slot}\") }\n",
        "}\n",
        "component App {\n",
        "    state slot: int = 2\n",
        "    derived next = slot + Box(slot: slot).slot\n",
        "    view {\n",
        "        Column.use(slot) {\n",
        "            Child(slot: next)\n",
        "            Text(\"{slot}\")\n",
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
    assert_eq!(out.document.records[0].fields[0].name, "slot");
    assert_eq!(out.document.styles[0].name, "slot");
    assert_eq!(out.document.components[0].fields[0].name, "slot");
    assert_eq!(out.document.components[1].fields[0].name, "slot");
}

#[test]
fn slot_nodes_count_toward_nesting_limit_and_recover_safely() {
    // At limit = 3: Panel (1) -> slot(a) (2) -> slot(b) (3) passes.
    let ok = "component A { view { Panel { slot(a) { slot(b) } } } }";
    let out_ok = parse_with_max_depth(ok, 3);
    assert!(
        out_ok.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out_ok.diagnostics).join(", ")
    );

    // At limit = 3: Panel (1) -> slot(a) (2) -> slot(b) (3) -> slot(c) (exceeds!) reports syntax.depth
    // and recovers the following component.
    let deep = concat!(
        "component A { view { Panel { slot(a) { slot(b) { slot(c) { Text(\"too deep\") } } } } } }\n",
        "component B { view { Text(\"ok\") } }\n",
    );
    let out_deep = parse_with_max_depth(deep, 3);
    assert_eq!(codes(&out_deep.diagnostics), ["syntax.depth"]);
    assert_eq!(slice(deep, out_deep.diagnostics[0].span), "slot");
    assert_eq!(out_deep.document.components.len(), 2);
    assert_eq!(out_deep.document.components[1].name, "B");
    assert_eq!(
        out_deep.document.components[1].view_state,
        ViewBlockState::Present
    );

    // Beyond the hard cap, deeply nested slot providers never overflow the native stack.
    let over = HARD_MAX_NESTING_DEPTH + 16;
    let mut huge = String::from("component Deep { view { Panel { ");
    for _ in 0..over {
        huge.push_str("slot(a) { ");
    }
    huge.push_str("slot ");
    for _ in 0..over {
        huge.push_str("} ");
    }
    huge.push_str("} } } component After { view { slot } }");
    for depth in [DEFAULT_MAX_NESTING_DEPTH, usize::MAX] {
        let out = parse_with_max_depth(&huge, depth);
        assert!(codes(&out.diagnostics).contains(&"syntax.depth"));
        assert_eq!(out.document.components.last().unwrap().name, "After");
        drop(out);
    }
}
