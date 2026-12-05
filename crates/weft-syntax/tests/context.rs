//! RFC 0007 context parser tests: `context`, `pub context`, `provide`, `inject`,
//! declaration boundaries, contextual identifier usage, recovery, and nesting limits.

use weft_syntax::{
    parse, parse_with_max_depth, Diagnostic, ExprKind, FieldKind, Span, TypeExprKind,
    ViewBlockState,
};

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
    diagnostics.iter().map(|d| d.code).collect()
}

#[test]
fn context_provide_and_inject_forms_parse_with_exact_spans() {
    let src = concat!(
        "context count: int\n",
        "context scale: float = 1.5\n",
        "pub context theme: string = \"light\"\n",
        "pub context items: list<int>= [1, 2]\n",
        "component App {\n",
        "    state mode: string = \"dark\"\n",
        "    inject theme\n",
        "    provide theme = mode\n",
        "    provide count = (1 + 2)\n",
        "    derived label: string = theme\n",
        "    view {\n",
        "        Text(label)\n",
        "    }\n",
        "}\n",
    );
    let out = parse(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );

    // File-level contexts in source order.
    assert_eq!(out.document.contexts.len(), 4);

    let c0 = &out.document.contexts[0];
    assert_eq!(c0.name, "count");
    assert_eq!(slice(src, c0.name_span), "count");
    assert!(!c0.public);
    assert_eq!(c0.ty.kind, TypeExprKind::Name("int".into()));
    assert_eq!(slice(src, c0.ty.span), "int");
    assert!(c0.default.is_none());
    assert_eq!(slice(src, c0.span), "context count: int");

    let c1 = &out.document.contexts[1];
    assert_eq!(c1.name, "scale");
    assert_eq!(slice(src, c1.name_span), "scale");
    assert!(!c1.public);
    assert_eq!(c1.ty.kind, TypeExprKind::Name("float".into()));
    assert_eq!(
        slice(src, c1.default.as_ref().expect("default").span),
        "1.5"
    );
    assert_eq!(slice(src, c1.span), "context scale: float = 1.5");

    let c2 = &out.document.contexts[2];
    assert_eq!(c2.name, "theme");
    assert_eq!(slice(src, c2.name_span), "theme");
    assert!(c2.public);
    assert_eq!(c2.ty.kind, TypeExprKind::Name("string".into()));
    assert_eq!(
        slice(src, c2.default.as_ref().expect("default").span),
        "\"light\""
    );
    assert_eq!(slice(src, c2.span), "pub context theme: string = \"light\"");

    let c3 = &out.document.contexts[3];
    assert_eq!(c3.name, "items");
    assert!(c3.public);
    assert_eq!(slice(src, c3.ty.span), "list<int>");
    assert_eq!(
        slice(src, c3.default.as_ref().expect("default").span),
        "[1, 2]"
    );
    assert_eq!(slice(src, c3.span), "pub context items: list<int>= [1, 2]");

    // Component fields (in declaration order) and provides (in source order).
    let comp = &out.document.components[0];
    assert_eq!(comp.fields.len(), 3);
    assert_eq!(comp.fields[0].kind, FieldKind::State);
    assert_eq!(comp.fields[0].name, "mode");

    let injected = &comp.fields[1];
    assert_eq!(injected.kind, FieldKind::Inject);
    assert_eq!(injected.name, "theme");
    assert_eq!(slice(src, injected.name_span), "theme");
    assert!(injected.ty.is_none());
    assert!(injected.init.is_none());
    assert_eq!(slice(src, injected.span), "inject theme");

    assert_eq!(comp.fields[2].kind, FieldKind::Derived);
    assert_eq!(comp.fields[2].name, "label");

    assert_eq!(comp.provides.len(), 2);
    let p0 = &comp.provides[0];
    assert_eq!(p0.name, "theme");
    assert_eq!(slice(src, p0.name_span), "theme");
    assert_eq!(p0.value.kind, ExprKind::Ident("mode".into()));
    assert_eq!(slice(src, p0.value.span), "mode");
    assert_eq!(slice(src, p0.span), "provide theme = mode");

    let p1 = &comp.provides[1];
    assert_eq!(p1.name, "count");
    assert_eq!(slice(src, p1.name_span), "count");
    assert_eq!(slice(src, p1.value.span), "1 + 2");
    assert_eq!(slice(src, p1.span), "provide count = (1 + 2)");

    assert_eq!(comp.view_state, ViewBlockState::Present);
}

#[test]
fn context_provide_and_inject_stay_usable_as_ordinary_names() {
    for word in ["context", "provide", "inject"] {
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
    }

    // Also allow contexts themselves to be named `context`, `provide`, `inject`.
    let ctx_names = concat!(
        "context context: int = 1\n",
        "context provide: int = 2\n",
        "context inject: int = 3\n",
        "component App {\n",
        "    inject context\n",
        "    inject provide\n",
        "    inject inject\n",
        "    provide context = context\n",
        "    provide provide = provide\n",
        "    provide inject = inject\n",
        "    view { Text(\"{context} {provide} {inject}\") }\n",
        "}\n",
    );
    let out = parse(ctx_names);
    assert!(
        out.diagnostics.is_empty(),
        "contexts named context/provide/inject produced: {}",
        codes(&out.diagnostics).join(", ")
    );
    assert_eq!(out.document.contexts.len(), 3);
    assert_eq!(out.document.components[0].fields.len(), 3);
    assert_eq!(out.document.components[0].provides.len(), 3);
}

#[test]
fn context_declaration_boundary_ends_an_unclosed_component() {
    for decl in [
        "context theme: string = \"light\"",
        "pub context theme: string = \"light\"",
    ] {
        let src = format!(
            concat!(
                "component Unclosed {{\n",
                "    state x: int = 1\n",
                "    view {{ Text(\"hi\") }}\n",
                "{decl}\n",
                "component After {{\n",
                "    view {{ Text(\"ok\") }}\n",
                "}}\n",
            ),
            decl = decl
        );
        let out = parse(&src);
        assert_eq!(codes(&out.diagnostics), ["syntax.expected"], "for `{decl}`");
        assert_eq!(out.document.components.len(), 2, "for `{decl}`");
        assert_eq!(out.document.components[0].name, "Unclosed");
        assert_eq!(out.document.components[1].name, "After");
        assert_eq!(out.document.contexts.len(), 1, "for `{decl}`");
        assert_eq!(out.document.contexts[0].name, "theme");
        assert_eq!(slice(&src, out.document.contexts[0].span), decl);
    }

    // Inside a view block, `context NAME :` also ends the view and component cleanly.
    let in_view = concat!(
        "component Unclosed {\n",
        "    view {\n",
        "        context theme: string = \"light\"\n",
        "component After {\n",
        "    view { Text(\"ok\") }\n",
        "}\n",
    );
    let out = parse(in_view);
    assert!(!out.diagnostics.is_empty());
    assert!(out.diagnostics.iter().all(|d| d.code == "syntax.expected"));
    assert_eq!(out.document.contexts.len(), 1);
    assert_eq!(out.document.contexts[0].name, "theme");
    assert_eq!(out.document.components.len(), 2);
    assert_eq!(out.document.components[1].name, "After");
}

#[test]
fn malformed_context_declarations_report_syntax_expected_and_recover() {
    let cases = [
        // No name (followed directly by another declaration or by `:`)
        (
            "no name before component",
            "context\ncomponent After { view { Text(\"ok\") } }\n",
        ),
        (
            "pub no name before colon",
            "pub context : string = \"a\"\ncomponent After { view { Text(\"ok\") } }\n",
        ),
        // No colon
        (
            "no colon before component",
            "context theme\ncomponent After { view { Text(\"ok\") } }\n",
        ),
        (
            "no colon before equals",
            "context theme = \"a\"\ncomponent After { view { Text(\"ok\") } }\n",
        ),
        // No type
        (
            "no type before component",
            "context theme:\ncomponent After { view { Text(\"ok\") } }\n",
        ),
        (
            "no type before equals",
            "context theme: = \"a\"\ncomponent After { view { Text(\"ok\") } }\n",
        ),
        // Equals without expression
        (
            "equals without expression before component",
            "context theme: string =\ncomponent After { view { Text(\"ok\") } }\n",
        ),
        (
            "equals without expression before next context",
            "pub context theme: string =\ncontext kept: int = 1\ncomponent After { view { Text(\"ok\") } }\n",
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
        assert!(
            out.document.components.iter().any(|c| c.name == "After"),
            "{label}: following component did not parse"
        );
        let after = out
            .document
            .components
            .iter()
            .find(|c| c.name == "After")
            .expect("After");
        assert_eq!(after.view_state, ViewBlockState::Present, "{label}");
    }

    // Verify `kept` context after broken `=` also parsed.
    let out = parse(
        "pub context theme: string =\ncontext kept: int = 1\ncomponent After { view { Text(\"ok\") } }\n",
    );
    assert!(out.document.contexts.iter().any(|c| c.name == "kept"));
}

#[test]
fn malformed_provide_and_inject_members_report_syntax_expected_and_recover() {
    let cases = [
        // Malformed provide: no name, no `=`, no expression
        (
            "provide no name before equals",
            concat!(
                "component App {\n",
                "    provide = 1\n",
                "    state keep: int = 2\n",
                "    view { Text(\"ok\") }\n",
                "}\n",
            ),
        ),
        (
            "provide no name before member",
            concat!(
                "component App {\n",
                "    provide\n",
                "    state keep: int = 2\n",
                "    view { Text(\"ok\") }\n",
                "}\n",
            ),
        ),
        (
            "provide no equals",
            concat!(
                "component App {\n",
                "    provide theme\n",
                "    state keep: int = 2\n",
                "    view { Text(\"ok\") }\n",
                "}\n",
            ),
        ),
        (
            "provide no expression",
            concat!(
                "component App {\n",
                "    provide theme =\n",
                "    state keep: int = 2\n",
                "    view { Text(\"ok\") }\n",
                "}\n",
            ),
        ),
        // Malformed inject: no name
        (
            "inject no name before member",
            concat!(
                "component App {\n",
                "    inject\n",
                "    state keep: int = 2\n",
                "    view { Text(\"ok\") }\n",
                "}\n",
            ),
        ),
        (
            "inject no name before view",
            concat!(
                "component App {\n",
                "    state keep: int = 2\n",
                "    inject\n",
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

#[test]
fn context_default_and_provide_expressions_enforce_nesting_depth() {
    let limit = 4;
    let ok_expr = format!("{}1{}", "(".repeat(limit), ")".repeat(limit));
    let deep_expr = format!("{}1{}", "(".repeat(limit + 1), ")".repeat(limit + 1));

    let ok_ctx = format!("context x: int = {ok_expr}\ncomponent A {{ view {{ Text(\"ok\") }} }}\n");
    assert!(parse_with_max_depth(&ok_ctx, limit).diagnostics.is_empty());

    let deep_ctx =
        format!("context x: int = {deep_expr}\ncomponent A {{ view {{ Text(\"ok\") }} }}\n");
    let out = parse_with_max_depth(&deep_ctx, limit);
    assert_eq!(codes(&out.diagnostics), ["syntax.depth"]);
    assert_eq!(out.document.components.len(), 1);

    let ok_prov = format!(
        "context x: int = 0\ncomponent A {{ provide x = {ok_expr}\n view {{ Text(\"ok\") }} }}\n"
    );
    assert!(parse_with_max_depth(&ok_prov, limit).diagnostics.is_empty());

    let deep_prov = format!(
        "context x: int = 0\ncomponent A {{ provide x = {deep_expr}\n state keep: int = 1\n view {{ Text(\"ok\") }} }}\n"
    );
    let out = parse_with_max_depth(&deep_prov, limit);
    assert_eq!(codes(&out.diagnostics), ["syntax.depth"]);
    assert!(out.document.components[0]
        .fields
        .iter()
        .any(|f| f.name == "keep"));
}
