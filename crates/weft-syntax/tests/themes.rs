//! RFC 0008 theme parser tests: theme declarations, `pub theme`, declaration boundaries,
//! malformed entry recovery, theme members, token references, and contextual identifier usage.

use weft_syntax::{
    parse, parse_with_max_depth, Diagnostic, ExprKind, FieldKind, HookKind, Node, Rgba8, Span,
    StyleValue, ViewBlockState,
};

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
    diagnostics.iter().map(|d| d.code).collect()
}

#[test]
fn theme_declarations_with_pub_and_entries_parse_with_exact_spans() {
    let src = concat!(
        "theme empty {}\n",
        "pub theme dark {\n",
        "    window_bg: #111\n",
        "    text: #f8fafc\n",
        "    gap: 12\n",
        "    font_size: 14.5\n",
        "    button_radius: -1\n",
        "    surface: theme.border\n",
        "    muted: other\n",
        "}\n",
    );
    let out = parse(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    assert_eq!(out.document.themes.len(), 2);

    let empty = &out.document.themes[0];
    assert_eq!(empty.name, "empty");
    assert_eq!(slice(src, empty.name_span), "empty");
    assert!(!empty.public);
    assert!(empty.entries.is_empty());
    assert_eq!(slice(src, empty.span), "theme empty {}");

    let dark = &out.document.themes[1];
    assert_eq!(dark.name, "dark");
    assert_eq!(slice(src, dark.name_span), "dark");
    assert!(dark.public);
    assert_eq!(dark.entries.len(), 7);
    assert_eq!(dark.entries[0].name, "window_bg");
    assert_eq!(slice(src, dark.entries[0].name_span), "window_bg");
    assert_eq!(slice(src, dark.entries[0].span), "window_bg: #111");
    assert_eq!(
        dark.entries[0].value,
        StyleValue::Color(Rgba8([0x11, 0x11, 0x11, 0xff]))
    );
    assert_eq!(dark.entries[2].value, StyleValue::Number(12.0));
    assert_eq!(dark.entries[3].value, StyleValue::Number(14.5));
    assert_eq!(dark.entries[4].value, StyleValue::Number(-1.0));
    assert_eq!(slice(src, dark.entries[4].span), "button_radius: -1");
    match &dark.entries[5].value {
        StyleValue::Token { name, span } => {
            assert_eq!(name, "border");
            assert_eq!(slice(src, *span), "theme.border");
        }
        _ => panic!("expected StyleValue::Token in theme entry"),
    }
    assert_eq!(dark.entries[6].value, StyleValue::Name("other".into()));
}

#[test]
fn theme_declaration_boundaries_end_unclosed_components_views_and_styles() {
    for decl in ["theme next { text: #fff }", "pub theme next { text: #fff }"] {
        // Inside an unclosed component body.
        let in_comp = format!(
            concat!(
                "component Unclosed {{\n",
                "    state x: int = 1\n",
                "    view {{ Text(\"hi\") }}\n",
                "{decl}\n",
                "component After {{ view {{ Text(\"ok\") }} }}\n",
            ),
            decl = decl
        );
        let out = parse(&in_comp);
        assert_eq!(codes(&out.diagnostics), ["syntax.expected"], "{decl}");
        assert_eq!(out.document.themes.len(), 1, "{decl}");
        assert_eq!(out.document.themes[0].name, "next");
        assert_eq!(out.document.themes[0].public, decl.starts_with("pub"));
        assert_eq!(slice(&in_comp, out.document.themes[0].span), decl);
        assert_eq!(out.document.components.len(), 2, "{decl}");
        assert_eq!(out.document.components[1].name, "After");

        // Inside an unclosed view block.
        let in_view = format!(
            concat!(
                "component Unclosed {{\n",
                "    view {{\n",
                "        Text(\"hi\")\n",
                "{decl}\n",
                "component After {{ view {{ Text(\"ok\") }} }}\n",
            ),
            decl = decl
        );
        let out = parse(&in_view);
        assert!(!out.diagnostics.is_empty(), "{decl}");
        assert!(
            out.diagnostics.iter().all(|d| d.code == "syntax.expected"),
            "{decl}: {}",
            codes(&out.diagnostics).join(", ")
        );
        assert_eq!(out.document.themes.len(), 1, "{decl}");
        assert_eq!(out.document.themes[0].name, "next");
        assert_eq!(out.document.components.len(), 2, "{decl}");
        assert_eq!(out.document.components[1].name, "After");

        // Name at the boundary is refused by expect_ident (e.g. incomplete field or style).
        let at_name = format!(
            "component Unclosed {{ state\n{decl}\ncomponent After {{ view {{ Text(\"ok\") }} }}\n"
        );
        let out = parse(&at_name);
        assert!(!out.diagnostics.is_empty(), "{decl}");
        assert!(out.diagnostics.iter().all(|d| d.code == "syntax.expected"));
        assert_eq!(out.document.themes.len(), 1, "{decl}");
        assert_eq!(out.document.themes[0].name, "next");
        assert_eq!(out.document.components.len(), 2, "{decl}");
    }
}

#[test]
fn theme_boundary_requires_first_entry_so_existing_valid_forms_keep_parsing() {
    // 1. With a context named `theme`, `inject theme` followed by `on_mount { ... }` parses as before.
    let inject_src = concat!(
        "context theme: string = \"light\"\n",
        "component App {\n",
        "    state ran: bool = false\n",
        "    inject theme\n",
        "    on_mount { ran = true }\n",
        "    view { Text(theme) }\n",
        "}\n",
    );
    let out = parse(inject_src);
    assert!(
        out.diagnostics.is_empty(),
        "inject theme + on_mount diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    assert!(out.document.themes.is_empty());
    let comp = &out.document.components[0];
    assert_eq!(comp.fields.len(), 2);
    assert_eq!(comp.fields[1].kind, FieldKind::Inject);
    assert_eq!(comp.fields[1].name, "theme");
    assert_eq!(comp.hooks.len(), 1);
    assert_eq!(comp.hooks[0].kind, HookKind::Mount);

    // 2. A component named `theme`, called without arguments before `Row { ... }`, parses as two calls.
    let call_src = concat!(
        "component theme { view { Text(\"t\") } }\n",
        "component App {\n",
        "    view {\n",
        "        theme Row { Text(\"ok\") }\n",
        "    }\n",
        "}\n",
    );
    let out = parse(call_src);
    assert!(
        out.diagnostics.is_empty(),
        "theme Row diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    assert!(out.document.themes.is_empty());
    let view = &out.document.components[1].view;
    assert_eq!(view.len(), 2);
    assert_eq!(view[0].as_element().expect("theme call").tag, "theme");
    assert_eq!(view[1].as_element().expect("Row call").tag, "Row");

    // 3. `view { pub theme Row { Text("ok") } }` parses as three sibling calls.
    let three_calls_src = concat!(
        "component pub { view { Text(\"p\") } }\n",
        "component theme { view { Text(\"t\") } }\n",
        "component App {\n",
        "    view { pub theme Row { Text(\"ok\") } }\n",
        "}\n",
    );
    let out = parse(three_calls_src);
    assert!(
        out.diagnostics.is_empty(),
        "pub theme Row diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    assert!(out.document.themes.is_empty());
    let view = &out.document.components[2].view;
    assert_eq!(view.len(), 3);
    assert_eq!(view[0].as_element().expect("pub call").tag, "pub");
    assert_eq!(view[1].as_element().expect("theme call").tag, "theme");
    assert_eq!(view[2].as_element().expect("Row call").tag, "Row");
}

#[test]
fn malformed_theme_entries_and_declarations_recover_cleanly() {
    // Parenthesized tuple in a theme entry is a syntax error; parser skips to matching ')' and goes on.
    let paren_src = concat!(
        "theme bad {\n",
        "    border: (1, #fff)\n",
        "    text: #123456\n",
        "}\n",
        "component After { view { Text(\"ok\") } }\n",
    );
    let out = parse(paren_src);
    assert_eq!(codes(&out.diagnostics), ["syntax.expected"]);
    assert_eq!(slice(paren_src, out.diagnostics[0].span), "(");
    assert_eq!(out.document.themes.len(), 1);
    assert_eq!(out.document.themes[0].entries.len(), 1);
    assert_eq!(out.document.themes[0].entries[0].name, "text");
    assert_eq!(out.document.components[0].name, "After");

    // Missing colon and bad key recover later entries and following declarations.
    let bad_entry_src = concat!(
        "theme broken {\n",
        "    gap 10\n",
        "    text: #abcdef\n",
        "    123\n",
        "    button_padding: 8\n",
        "}\n",
        "component After { view { Text(\"ok\") } }\n",
    );
    let out = parse(bad_entry_src);
    assert!(!out.diagnostics.is_empty());
    assert!(out.diagnostics.iter().all(|d| d.code == "syntax.expected"));
    assert_eq!(out.document.themes.len(), 1);
    let names: Vec<&str> = out.document.themes[0]
        .entries
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(names, ["text", "button_padding"]);
    assert_eq!(out.document.components[0].name, "After");

    // Malformed top-level `theme` / `pub theme` without body recovers next declaration.
    for broken in ["theme", "pub theme", "theme broken", "pub theme broken"] {
        let src = format!("{broken}\ncomponent After {{ view {{ Text(\"ok\") }} }}\n");
        let out = parse(&src);
        assert!(!out.diagnostics.is_empty(), "{broken}");
        assert!(out.diagnostics.iter().all(|d| d.code == "syntax.expected"));
        assert_eq!(out.document.components.len(), 1, "{broken}");
        assert_eq!(out.document.components[0].name, "After", "{broken}");
    }
}

#[test]
fn theme_members_parse_with_spans_duplicates_recovery_and_depth_limit() {
    let src = concat!(
        "component App {\n",
        "    state current: theme = dark\n",
        "    theme = current\n",
        "    theme = (dark)\n",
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
    assert_eq!(comp.themes.len(), 2);
    assert_eq!(slice(src, comp.themes[0].span), "theme = current");
    assert_eq!(comp.themes[0].value.kind, ExprKind::Ident("current".into()));
    assert_eq!(slice(src, comp.themes[1].span), "theme = (dark)");
    assert_eq!(comp.themes[1].value.kind, ExprKind::Ident("dark".into()));

    // Missing expression after `theme =` recovers following members.
    let missing_expr = concat!(
        "component App {\n",
        "    theme =\n",
        "    state keep: int = 1\n",
        "    view { Text(\"ok\") }\n",
        "}\n",
    );
    let out = parse(missing_expr);
    assert_eq!(codes(&out.diagnostics), ["syntax.expected"]);
    assert_eq!(out.document.components[0].fields[0].name, "keep");
    assert_eq!(
        out.document.components[0].view_state,
        ViewBlockState::Present
    );

    // Depth limit is enforced on theme member expressions.
    let limit = 4;
    let deep = format!(
        "component App {{ theme = {}dark{}\n state keep: int = 1\n view {{ Text(\"ok\") }} }}\n",
        "(".repeat(limit + 1),
        ")".repeat(limit + 1)
    );
    let out = parse_with_max_depth(&deep, limit);
    assert_eq!(codes(&out.diagnostics), ["syntax.depth"]);
    assert_eq!(out.document.components[0].fields[0].name, "keep");
}

#[test]
fn token_references_parse_in_styles_modifiers_and_border_tuples_and_diagnose_malformed() {
    let src = concat!(
        "style card {\n",
        "    bg: theme.surface\n",
        "    padding: theme.button_padding\n",
        "    border: (theme.button_radius, theme.border)\n",
        "    use: theme\n",
        "}\n",
        "component App {\n",
        "    view {\n",
        "        Column.use(card).border(1, theme.border).border(theme.gap, #fff) {\n",
        "            Text(\"hi\").color(theme.text).size(theme.font_size)\n",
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
    let entries = &out.document.styles[0].entries;
    assert_eq!(entries.len(), 4);
    match &entries[0].args[0] {
        StyleValue::Token { name, span } => {
            assert_eq!(name, "surface");
            assert_eq!(slice(src, *span), "theme.surface");
        }
        _ => panic!("expected token in style bg"),
    }
    match &entries[2].args[..] {
        [StyleValue::Token {
            name: w_name,
            span: w_span,
        }, StyleValue::Token {
            name: c_name,
            span: c_span,
        }] => {
            assert_eq!(w_name, "button_radius");
            assert_eq!(slice(src, *w_span), "theme.button_radius");
            assert_eq!(c_name, "border");
            assert_eq!(slice(src, *c_span), "theme.border");
        }
        _ => panic!("expected two tokens in border tuple"),
    }
    assert_eq!(entries[3].args, [StyleValue::Name("theme".into())]);

    let col = out.document.components[0].view[0]
        .as_element()
        .expect("Column");
    match &col.modifiers[1].args[..] {
        [StyleValue::Number(1.0), StyleValue::Token { name, span }] => {
            assert_eq!(name, "border");
            assert_eq!(slice(src, *span), "theme.border");
        }
        _ => panic!("expected literal width and token color in .border"),
    }
    match &col.modifiers[2].args[..] {
        [StyleValue::Token { name, span }, StyleValue::Color(Rgba8([255, 255, 255, 255]))] => {
            assert_eq!(name, "gap");
            assert_eq!(slice(src, *span), "theme.gap");
        }
        _ => panic!("expected token width and literal color in .border"),
    }
    let text = col.children[0].as_element().expect("Text");
    match &text.modifiers[0].args[0] {
        StyleValue::Token { name, span } => {
            assert_eq!(name, "text");
            assert_eq!(slice(src, *span), "theme.text");
        }
        _ => panic!("expected token in .color"),
    }

    // `theme.` without a name and `-theme.gap` both produce `syntax.expected` and recover cleanly.
    for (label, bad_src) in [
        ("missing name in style", "style s { bg: theme. }"),
        (
            "missing name in modifier",
            "component C { view { Text(\"x\").color(theme.) } }",
        ),
        (
            "missing name in border",
            "style s { border: (theme., #fff) }",
        ),
        (
            "negated token in style",
            "style s { padding: -theme.gap bg: #fff }",
        ),
        (
            "negated token in modifier",
            "component C { view { Column.padding(-theme.gap) { Text(\"ok\") } } }",
        ),
    ] {
        let out = parse(bad_src);
        assert_eq!(codes(&out.diagnostics), ["syntax.expected"], "{label}");
    }
}

#[test]
fn theme_stays_an_ordinary_name_in_fields_contexts_styles_loops_and_expressions() {
    let src = concat!(
        "style theme { padding: 4 }\n",
        "context theme: int = 1\n",
        "record Metrics { gap: int = 4 }\n",
        "component App {\n",
        "    state theme: Metrics = Metrics(gap: 8)\n",
        "    state xs: list<int> = [1, 2]\n",
        "    state opt: option<int> = some(3)\n",
        "    view {\n",
        "        Column(gap: theme.gap).use(theme) {\n",
        "            for theme in xs {\n",
        "                Text(\"{theme}\")\n",
        "            }\n",
        "            for item, theme in xs {\n",
        "                Text(\"{item}:{theme}\")\n",
        "            }\n",
        "            if some(theme) = opt {\n",
        "                Text(\"{theme}\")\n",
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
    assert_eq!(out.document.styles[0].name, "theme");
    assert_eq!(out.document.contexts[0].name, "theme");
    assert_eq!(out.document.components[0].fields[0].name, "theme");

    // `Column(gap: theme.gap)` parses as field access on `theme`, not a style token.
    let col = out.document.components[0].view[0]
        .as_element()
        .expect("Column");
    match &col.named_args[0].value.kind {
        ExprKind::Field { target, name, .. } => {
            assert_eq!(target.kind, ExprKind::Ident("theme".into()));
            assert_eq!(name, "gap");
        }
        _ => panic!("expected ExprKind::Field for Column(gap: theme.gap)"),
    }
    assert!(matches!(col.children[0], Node::For(_)));
    assert!(matches!(col.children[1], Node::For(_)));
    assert!(matches!(col.children[2], Node::If(_)));
}
