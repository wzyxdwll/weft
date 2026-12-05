use weft_syntax::{parse, parse_with_max_depth, Lexer, Rgba8, StyleValue, TokenKind};

#[test]
fn hex_tokens_expand_srgb_and_reject_the_entire_invalid_spelling() {
    for (text, bytes) in [
        ("#aBC", [170, 187, 204, 255]),
        ("#0123FE", [1, 35, 254, 255]),
        ("#800Ff000", [128, 15, 240, 0]),
        ("#11223380", [17, 34, 51, 128]),
        ("#000000FF", [0, 0, 0, 255]),
    ] {
        let (tokens, errors) = Lexer::new(text).tokenize();
        assert!(errors.is_empty(), "{text}: {errors:?}");
        assert_eq!(tokens[0].kind, TokenKind::ColorLit(Rgba8(bytes)));
    }
    for bad in [
        "#",
        "#1",
        "#12",
        "#1234",
        "#12345",
        "#1234567",
        "#123456789",
        "#12z",
        "#abcdg0",
        "#abc_1234",
        "#12色",
    ] {
        let (tokens, errors) = Lexer::new(bad).tokenize();
        assert_eq!(errors.len(), 1, "{bad}");
        assert_eq!(errors[0].span, tokens[0].span);
        assert_eq!(&bad[errors[0].span.start..errors[0].span.end], bad);
    }
}

#[test]
fn preserves_order_spans_and_contextual_names() {
    let src = r#"import ".\theme.wf" { palette, }
        style style { use: palette padding: 3 border: (1.5, #123) }
        pub style accent { use: style radius: 2 }
        component C { state import: int = 4 view {
            Column(padding: import).padding_y(0).use(style) { Text("x").size(12).bold() }
        } }"#;
    let parsed = parse(src);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let doc = parsed.document;
    assert_eq!(doc.imports[0].path, r".\theme.wf");
    assert_eq!(doc.styles.len(), 2);
    assert!(!doc.styles[0].public && doc.styles[1].public);
    assert_eq!(
        doc.styles[0].entries[2].args,
        [
            StyleValue::Number(1.5),
            StyleValue::Color(Rgba8([17, 34, 51, 255]))
        ]
    );
    let node = doc.components[0].view[0].as_element().expect("element");
    assert_eq!(node.modifiers[1].name, "use");
    let span = node.children[0].as_element().expect("element").modifiers[1].span;
    assert_eq!(&src[span.start..span.end], ".bold()");
}

#[test]
fn malformed_lists_chains_and_unclosed_blocks_recover_later_declarations() {
    for bad in [
        r#"import "a.wf" {}"#,
        r#"import "a.wf" { a b }"#,
        "pub widget Nope {}",
        "style Bad { border: (1 #fff) }",
        "style Bad { bg: #ggg",
        "component Bad { view { Text(\"x\").bg( } }",
        "component Bad { view { Column {}.padding(1) } }",
        "component Bad { view { Text(\"x\").bold } }",
        "component Bad { view { Column { Text(\"x\")",
        "component Bad { state v = { x = 1",
    ] {
        let src = format!("{bad} pub style following {{ color: #abc }} component Last {{ view {{ Text(\"ok\") }} }}");
        let out = parse(&src);
        assert!(!out.diagnostics.is_empty(), "{bad}");
        assert!(
            out.document.styles.iter().any(|d| d.name == "following"),
            "{bad}"
        );
        assert_eq!(out.document.components.last().unwrap().name, "Last");
    }
}

#[test]
fn flat_modifier_chains_are_iterative_even_with_a_small_nesting_limit() {
    let src = format!(
        "component C {{ view {{ Column{} {{}} }} }}",
        ".padding(1)".repeat(5000)
    );
    let parsed = parse_with_max_depth(&src, 1);
    assert!(parsed.diagnostics.is_empty());
    assert_eq!(
        parsed.document.components[0].view[0]
            .as_element()
            .expect("element")
            .modifiers
            .len(),
        5000
    );
}

#[test]
fn malformed_path_ending_in_separator_preserves_the_following_declaration() {
    let out = parse(r#"import ".\bad\" { a } component Next { view { Text("ok") } }"#);
    assert!(out.diagnostics.is_empty());
    assert_eq!(out.document.imports[0].path, r".\bad\");
    assert_eq!(out.document.components[0].name, "Next");
}

#[test]
fn incomplete_expressions_and_names_recover_the_next_declaration() {
    for (broken, depth) in [
        ("component Bad { state n =", 64),
        ("component Bad { state n:", 64),
        ("component Bad { view { Text(\"x\").", 64),
        ("component Bad { view { Button(\"x\", on_click: { n =", 64),
        ("component Bad { state n = 1 +", 1),
        ("component Bad { view { Row { Row.", 1),
        ("style", 64),
    ] {
        for declaration in [
            "style Next { bg: #abc }",
            "pub style Next { bg: #abc }",
            "import \"theme.wf\" { Next }",
        ] {
            let source = format!("{broken}\n{declaration}\ncomponent Last {{ view {{ Row }} }}");
            let out = parse_with_max_depth(&source, depth);
            assert!(!out.diagnostics.is_empty(), "{source}");
            assert_eq!(out.document.components.last().unwrap().name, "Last");
            if declaration.starts_with("import") {
                assert_eq!(out.document.imports.len(), 1, "{source}");
                assert_eq!(out.document.imports[0].names[0].0, "Next", "{source}");
            } else {
                assert_eq!(out.document.styles.len(), 1, "{source}");
                let style = &out.document.styles[0];
                assert_eq!(style.name, "Next", "{source}");
                assert_eq!(style.public, declaration.starts_with("pub"), "{source}");
            }
        }
    }
}

#[test]
fn contextual_keywords_still_work_in_consecutive_action_assignments() {
    let source = r#"component C {
        state pub = 1 state style = 2 state copy = 0
        view { Button("copy", on_click: { copy = pub style = 3 }) }
    }"#;
    let out = parse(source);
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
}

#[test]
fn unterminated_import_paths_hand_back_following_declarations_and_strings() {
    for newline in ["\n", "\r", "\r\n"] {
        for remainder in ["", "component.wf\" { bad }\n", "\" { bad }\n"] {
            let source = format!(
                "import \"bad{newline}{remainder}import \"{{palette}}.wf\" {{ base }}\n\
                 pub style Next {{ use: base }}\ncomponent Last {{ view {{ Text(\"one\ntwo\") }} }}"
            );
            let out = parse(&source);
            let diagnostic = out
                .diagnostics
                .iter()
                .find(|d| d.message == "unterminated import path")
                .expect("path diagnostic");
            assert_eq!(&source[diagnostic.span.start..diagnostic.span.end], "\"bad");
            assert_eq!(out.document.imports.last().unwrap().path, "{palette}.wf");
            assert!(out.document.styles[0].public);
            let last = &out.document.components[0];
            assert_eq!(last.name, "Last");
            let first = last.view[0].as_element().expect("element");
            assert_eq!(first.positional_args.len(), 1);
            assert!(matches!(
                &first.positional_args[0].kind,
                weft_syntax::ExprKind::String(s) if s.as_str() == "one\ntwo"
            ));
        }
    }
    let cleared_by_component = parse("import \"bad\ncomponent C { view { Text(\"a\nb\") } }");
    let first = cleared_by_component.document.components[0].view[0]
        .as_element()
        .expect("element");
    assert_eq!(first.positional_args.len(), 1);
    assert!(matches!(
        &first.positional_args[0].kind,
        weft_syntax::ExprKind::String(s) if s.as_str() == "a\nb"
    ));
}
