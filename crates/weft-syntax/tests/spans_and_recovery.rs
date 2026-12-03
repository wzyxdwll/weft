use weft_syntax::{parse, ExprKind, Lexer, Span, StringSegment, TokenKind};

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

#[test]
fn expr_spans_cover_literals_nested_binary_parens_and_assign_targets() {
    let src = concat!(
        "component Spans {\n",
        "    state a: int = 1\n",
        "    state b: float = 2.5\n",
        "    state ok: bool = true\n",
        "    derived calc = (a + 10) * (20 - 3)\n",
        "    view {\n",
        "        Button(\"go\", on_click: { a = (a + 1) })\n",
        "    }\n",
        "}\n",
    );
    let parsed = parse(src);
    assert!(parsed.diagnostics.is_empty());

    let comp = &parsed.document.components[0];
    let a_init = comp.fields[0].init.as_ref().expect("a init");
    assert_eq!(slice(src, a_init.span), "1");
    let b_init = comp.fields[1].init.as_ref().expect("b init");
    assert_eq!(slice(src, b_init.span), "2.5");
    let ok_init = comp.fields[2].init.as_ref().expect("ok init");
    assert_eq!(slice(src, ok_init.span), "true");

    let calc_init = comp.fields[3].init.as_ref().expect("calc init");
    assert_eq!(slice(src, calc_init.span), "(a + 10) * (20 - 3)");
    let ExprKind::Binary { lhs, rhs, .. } = &calc_init.kind else {
        panic!("expected binary expr for calc");
    };
    assert_eq!(slice(src, lhs.span), "a + 10");
    assert_eq!(slice(src, rhs.span), "20 - 3");
    let ExprKind::Binary {
        lhs: ll, rhs: lr, ..
    } = &lhs.kind
    else {
        panic!("expected lhs binary expr");
    };
    assert_eq!(slice(src, ll.span), "a");
    assert_eq!(slice(src, lr.span), "10");

    let btn = &comp.view[0];
    assert_eq!(slice(src, btn.positional_args[0].span), "\"go\"");
    let action = &btn.named_args[0].value;
    assert_eq!(slice(src, action.span), "{ a = (a + 1) }");
    let ExprKind::ActionBlock(stmts) = &action.kind else {
        panic!("expected action block");
    };
    assert_eq!(stmts.len(), 1);
    assert_eq!(slice(src, stmts[0].target_span), "a");
    assert_eq!(slice(src, stmts[0].span), "a = (a + 1)");
    assert_eq!(slice(src, stmts[0].value.span), "a + 1");
}

#[test]
fn string_template_segment_spans_handle_multibyte_escapes_and_whitespace() {
    let src = "component T { view { Text(\"中文😀\\n\\\"quoted\\\" {first} 结尾\\t\\\\ {  second  } \\{escaped} {first}\") } }";
    let parsed = parse(src);
    assert!(parsed.diagnostics.is_empty());

    let expr = &parsed.document.components[0].view[0].positional_args[0];
    let ExprKind::String(lit) = &expr.kind else {
        panic!("expected string literal");
    };

    let interps: Vec<(&str, Span)> = lit
        .segments()
        .into_iter()
        .filter_map(|seg| match seg {
            StringSegment::Interpolation { name, span } => Some((name, span)),
            StringSegment::Literal(_) => None,
        })
        .collect();

    assert_eq!(interps.len(), 4);
    assert_eq!(interps[0].0, "first");
    assert_eq!(interps[1].0, "second");
    assert_eq!(interps[2].0, "escaped");
    assert_eq!(interps[3].0, "first");

    let first_pos = src.find("{first}").expect("first occurrence") + 1;
    let second_pos = src.find("second").expect("second occurrence");
    let escaped_pos = src.find("escaped").expect("escaped occurrence");
    let last_first_pos = src.rfind("{first}").expect("second {first}") + 1;

    assert_eq!(
        interps[0].1,
        Span::new(first_pos, first_pos + "first".len())
    );
    assert_eq!(slice(src, interps[0].1), "first");
    assert_eq!(
        interps[1].1,
        Span::new(second_pos, second_pos + "second".len())
    );
    assert_eq!(slice(src, interps[1].1), "second");
    assert_eq!(
        interps[2].1,
        Span::new(escaped_pos, escaped_pos + "escaped".len())
    );
    assert_eq!(slice(src, interps[2].1), "escaped");
    assert_eq!(
        interps[3].1,
        Span::new(last_first_pos, last_first_pos + "first".len())
    );
    assert_eq!(slice(src, interps[3].1), "first");
}

#[test]
fn lexical_number_overflow_and_unexpected_char_recover_to_error_expr() {
    let huge_int = "99999999999999999999";
    let huge_float = format!("{}.0", "9".repeat(320));

    for bad_num in [huge_int, huge_float.as_str()] {
        let (tokens, diags) = Lexer::new(bad_num).tokenize();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code, "syntax.number");
        assert_eq!(slice(bad_num, diags[0].span), bad_num);
        assert_eq!(tokens[0].kind, TokenKind::InvalidNumber);

        let src = format!("component C {{ state x = 10 / {bad_num} view {{ Text(\"ok\") }} }}");
        let parsed = parse(&src);
        assert_eq!(parsed.diagnostics.len(), 1);
        assert_eq!(parsed.diagnostics[0].code, "syntax.number");
        assert_eq!(slice(&src, parsed.diagnostics[0].span), bad_num);
        let init = parsed.document.components[0].fields[0]
            .init
            .as_ref()
            .expect("init");
        let ExprKind::Binary { rhs, .. } = &init.kind else {
            panic!("expected binary expr");
        };
        assert_eq!(rhs.kind, ExprKind::Error);
        assert_eq!(slice(&src, rhs.span), bad_num);
    }

    let cmp_src = concat!(
        "component C {\n",
        "    state n: int = 5\n",
        "    derived big: bool = n > 3\n",
        "    state after: int = 1\n",
        "    view { Text(\"{big}\") }\n",
        "}\n",
    );
    let parsed = parse(cmp_src);
    assert_eq!(parsed.diagnostics.len(), 1);
    assert_eq!(parsed.diagnostics[0].code, "syntax.character");
    assert_eq!(slice(cmp_src, parsed.diagnostics[0].span), ">");
    let comp = &parsed.document.components[0];
    assert_eq!(comp.fields.len(), 3);
    let big_init = comp.fields[1].init.as_ref().expect("big init");
    assert_eq!(big_init.kind, ExprKind::Error);
    assert_eq!(slice(cmp_src, big_init.span), "n > 3");
    assert_eq!(comp.fields[2].name, "after");
}
