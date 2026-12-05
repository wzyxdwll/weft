//! RFC 0007 lifecycle parser tests: `on_mount` and `on_unmount` hooks, spans, optional parameter
//! lists, contextual identifier usage, coexistence with fields, and recovery.

use weft_syntax::{parse, ActionStmt, Diagnostic, FieldKind, HookKind, Span, ViewBlockState};

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
    diagnostics.iter().map(|d| d.code).collect()
}

#[test]
fn hooks_parse_with_exact_spans_with_and_without_parameter_lists() {
    let src = concat!(
        "component App {\n",
        "    state count: int = 0\n",
        "    on_unmount { count = 0 }\n",
        "    on_mount { count = count + 1 }\n",
        "    view { Text(\"{count}\") }\n",
        "}\n",
        "component WithParams {\n",
        "    state n: int = 0\n",
        "    on_mount || { n = 1 }\n",
        "    on_unmount | | { n = 2 }\n",
        "    view { Text(\"{n}\") }\n",
        "}\n",
        "component NonEmptyParams {\n",
        "    state n: int = 0\n",
        "    on_mount |a, b| { n = a }\n",
        "    on_unmount |x,| { n = x }\n",
        "    view { Text(\"{n}\") }\n",
        "}\n",
    );
    let out = parse(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    assert_eq!(out.document.components.len(), 3);

    // Component 0: hooks recorded in source order (`on_unmount` before `on_mount`).
    let app = &out.document.components[0];
    assert_eq!(app.hooks.len(), 2);

    let h0 = &app.hooks[0];
    assert_eq!(h0.kind, HookKind::Unmount);
    assert_eq!(slice(src, h0.keyword_span), "on_unmount");
    assert_eq!(slice(src, h0.block_span), "{ count = 0 }");
    assert_eq!(slice(src, h0.span), "on_unmount { count = 0 }");
    assert!(h0.block.params.is_empty());
    assert!(h0.block.params_span.is_none());
    assert_eq!(h0.block.stmts.len(), 1);

    let h1 = &app.hooks[1];
    assert_eq!(h1.kind, HookKind::Mount);
    assert_eq!(slice(src, h1.keyword_span), "on_mount");
    assert_eq!(slice(src, h1.block_span), "{ count = count + 1 }");
    assert_eq!(slice(src, h1.span), "on_mount { count = count + 1 }");
    assert!(h1.block.params.is_empty());
    assert!(h1.block.params_span.is_none());
    assert_eq!(h1.block.stmts.len(), 1);

    // Component 1: empty parameter lists `||` and `| |`.
    let with_params = &out.document.components[1];
    assert_eq!(with_params.hooks.len(), 2);

    let p0 = &with_params.hooks[0];
    assert_eq!(p0.kind, HookKind::Mount);
    assert_eq!(slice(src, p0.keyword_span), "on_mount");
    assert_eq!(slice(src, p0.block.params_span.expect("|| span")), "||");
    assert!(p0.block.params.is_empty());
    assert_eq!(slice(src, p0.block_span), "|| { n = 1 }");
    assert_eq!(slice(src, p0.span), "on_mount || { n = 1 }");

    let p1 = &with_params.hooks[1];
    assert_eq!(p1.kind, HookKind::Unmount);
    assert_eq!(slice(src, p1.keyword_span), "on_unmount");
    assert_eq!(slice(src, p1.block.params_span.expect("| | span")), "| |");
    assert!(p1.block.params.is_empty());
    assert_eq!(slice(src, p1.block_span), "| | { n = 2 }");
    assert_eq!(slice(src, p1.span), "on_unmount | | { n = 2 }");

    // Component 2: non-empty parameter lists (rejected later by the compiler, parsed here).
    let non_empty = &out.document.components[2];
    assert_eq!(non_empty.hooks.len(), 2);

    let n0 = &non_empty.hooks[0];
    assert_eq!(n0.kind, HookKind::Mount);
    assert_eq!(
        slice(src, n0.block.params_span.expect("params span")),
        "|a, b|"
    );
    assert_eq!(n0.block.params.len(), 2);
    assert_eq!(n0.block.params[0].name, "a");
    assert_eq!(n0.block.params[1].name, "b");
    assert_eq!(slice(src, n0.span), "on_mount |a, b| { n = a }");

    let n1 = &non_empty.hooks[1];
    assert_eq!(n1.kind, HookKind::Unmount);
    assert_eq!(
        slice(src, n1.block.params_span.expect("params span")),
        "|x,|"
    );
    assert_eq!(n1.block.params.len(), 1);
    assert_eq!(n1.block.params[0].name, "x");
    assert_eq!(slice(src, n1.span), "on_unmount |x,| { n = x }");
}

#[test]
fn on_mount_and_on_unmount_stay_usable_as_ordinary_names() {
    for word in ["on_mount", "on_unmount"] {
        let src = format!(
            concat!(
                "style {w} {{ padding: 4 }}\n",
                "record R {{ {w}: int = 1 }}\n",
                "component App {{\n",
                "    state {w}: int = 1\n",
                "    state xs: list<int> = [1, 2]\n",
                "    view {{\n",
                "        Column.use({w}) {{\n",
                "            for {w} in xs {{\n",
                "                Child(on_pick: |{w}| {{ {w} = 2 }})\n",
                "            }}\n",
                "            for item, {w} in xs {{\n",
                "                Text(\"{{item}} {{{w}}}\")\n",
                "            }}\n",
                "        }}\n",
                "    }}\n",
                "}}\n",
            ),
            w = word
        );
        let out = parse(&src);
        assert!(
            out.diagnostics.is_empty(),
            "`{word}` as ordinary name produced diagnostics: {}",
            codes(&out.diagnostics).join(", ")
        );
        assert_eq!(out.document.styles[0].name, word);
        assert_eq!(out.document.records[0].fields[0].name, word);
        assert_eq!(out.document.components[0].fields[0].name, word);
        assert!(out.document.components[0].hooks.is_empty());
    }
}

#[test]
fn callback_prop_named_on_mount_coexists_with_on_mount_hook() {
    let src = concat!(
        "component Child {\n",
        "    prop on_mount: action\n",
        "    prop on_unmount: action\n",
        "    on_mount { on_mount() }\n",
        "    on_unmount { on_unmount() }\n",
        "    view { Text(\"ok\") }\n",
        "}\n",
    );
    let out = parse(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    let comp = &out.document.components[0];
    assert_eq!(comp.fields.len(), 2);
    assert_eq!(comp.fields[0].kind, FieldKind::Prop);
    assert_eq!(comp.fields[0].name, "on_mount");
    assert_eq!(comp.fields[1].kind, FieldKind::Prop);
    assert_eq!(comp.fields[1].name, "on_unmount");
    assert_eq!(comp.hooks.len(), 2);
    assert_eq!(comp.hooks[0].kind, HookKind::Mount);
    assert!(matches!(
        &comp.hooks[0].block.stmts[0],
        ActionStmt::Call(call) if call.callee == "on_mount"
    ));
    assert_eq!(comp.hooks[1].kind, HookKind::Unmount);
    assert!(matches!(
        &comp.hooks[1].block.stmts[0],
        ActionStmt::Call(call) if call.callee == "on_unmount"
    ));
}

#[test]
fn malformed_hooks_report_syntax_expected_and_recover_following_members() {
    let cases = [
        (
            "on_mount followed by state",
            concat!(
                "component App {\n",
                "    on_mount\n",
                "    state keep: int = 1\n",
                "    view { Text(\"ok\") }\n",
                "}\n",
            ),
        ),
        (
            "on_unmount followed by view",
            concat!(
                "component App {\n",
                "    state keep: int = 1\n",
                "    on_unmount\n",
                "    view { Text(\"ok\") }\n",
                "}\n",
            ),
        ),
        (
            "on_mount followed by identifier",
            concat!(
                "component App {\n",
                "    on_mount foo\n",
                "    state keep: int = 1\n",
                "    view { Text(\"ok\") }\n",
                "}\n",
            ),
        ),
        (
            "on_unmount followed by integer",
            concat!(
                "component App {\n",
                "    on_unmount 42\n",
                "    state keep: int = 1\n",
                "    view { Text(\"ok\") }\n",
                "}\n",
            ),
        ),
        (
            "on_mount empty params without brace",
            concat!(
                "component App {\n",
                "    on_mount ||\n",
                "    state keep: int = 1\n",
                "    view { Text(\"ok\") }\n",
                "}\n",
            ),
        ),
        (
            "on_mount unclosed params without brace",
            concat!(
                "component App {\n",
                "    on_mount |x\n",
                "    state keep: int = 1\n",
                "    view { Text(\"ok\") }\n",
                "}\n",
            ),
        ),
    ];

    for (label, src) in cases {
        let out = parse(src);
        assert!(
            !out.diagnostics.is_empty(),
            "{label}: expected syntax.expected diagnostic"
        );
        assert!(
            out.diagnostics.iter().all(|d| d.code == "syntax.expected"),
            "{label}: expected only syntax.expected, got {}",
            codes(&out.diagnostics).join(", ")
        );
        assert_eq!(out.document.components.len(), 1, "{label}");
        let comp = &out.document.components[0];
        assert!(
            comp.fields.iter().any(|f| f.name == "keep"),
            "{label}: following member `keep` did not parse"
        );
        assert_eq!(
            comp.view_state,
            ViewBlockState::Present,
            "{label}: view block did not parse"
        );
    }
}
