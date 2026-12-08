//! RFC 0006 syntax: type annotations, records, list literals, calls and postfix chains.

use weft_syntax::{
    parse, parse_with_max_depth, CallArg, Diagnostic, Expr, ExprKind, ParseOutput, Span, TypeExpr,
    TypeExprKind, UnaryOp, ViewBlockState, DEFAULT_MAX_NESTING_DEPTH, HARD_MAX_NESTING_DEPTH,
};

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
    diagnostics.iter().map(|d| d.code).collect()
}

/// Compact rendering of a type annotation used to compare shapes.
fn ty(t: &TypeExpr) -> String {
    match &t.kind {
        TypeExprKind::Name(n) => n.clone(),
        TypeExprKind::Generic { name, args } => {
            format!(
                "{name}<{}>",
                args.iter().map(ty).collect::<Vec<_>>().join(", ")
            )
        }
        TypeExprKind::Action(params) => {
            format!(
                "action({})",
                params.iter().map(ty).collect::<Vec<_>>().join(", ")
            )
        }
        TypeExprKind::Error => "<error>".to_string(),
    }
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
        ExprKind::Field { target, name, .. } => format!("{}.{name}", render(target)),
        ExprKind::MethodCall(call) => format!(
            "{}.{}({})",
            render(&call.target),
            call.name,
            render_args(&call.args)
        ),
        ExprKind::Unary { op, operand } => {
            let sym = if *op == UnaryOp::Neg { "-" } else { "!" };
            format!("({sym}{})", render(operand))
        }
        ExprKind::Binary { lhs, rhs, .. } => format!("({} # {})", render(lhs), render(rhs)),
        ExprKind::Compare { lhs, rhs, .. } => format!("({} ? {})", render(lhs), render(rhs)),
        ExprKind::Error => "<error>".to_string(),
        _ => "<other>".to_string(),
    }
}

fn field_expr(src_expr: &str, depth: usize) -> (Option<Expr>, ParseOutput) {
    let src = format!("component C {{ state x = {src_expr} view {{ Text(\"ok\") }} }}");
    let mut out = parse_with_max_depth(&src, depth);
    let init = out.document.components[0]
        .fields
        .first_mut()
        .and_then(|f| f.init.take());
    (init, out)
}

fn shape(src_expr: &str) -> String {
    let (init, out) = field_expr(src_expr, DEFAULT_MAX_NESTING_DEPTH);
    assert!(
        out.diagnostics.is_empty(),
        "{src_expr}: {:?}",
        codes(&out.diagnostics)
    );
    render(&init.expect("initializer"))
}

#[test]
fn type_annotations_cover_every_production() {
    let src = "component C {
        state a: int = 1
        state b: list<int> = []
        state c: list<list<string>> = []
        state d: Todo
        prop e: action
        prop f: action()
        prop g: action(int, list<Todo>,)
        state h: option<int>
        state i: list
    }";
    let out = parse(src);
    assert!(out.diagnostics.is_empty(), "{:?}", codes(&out.diagnostics));
    let shapes: Vec<String> = out.document.components[0]
        .fields
        .iter()
        .map(|f| ty(f.ty.as_ref().unwrap()))
        .collect();
    assert_eq!(
        shapes,
        [
            "int",
            "list<int>",
            "list<list<string>>",
            "Todo",
            "action()",
            "action()",
            "action(int, list<Todo>)",
            "option<int>",
            "list"
        ]
    );
}

#[test]
fn type_spans_cover_the_whole_annotation_and_the_field_ends_after_it() {
    let src = "component C { state xs: list<list<int>> view {} }";
    let out = parse(src);
    assert!(out.diagnostics.is_empty());
    let field = &out.document.components[0].fields[0];
    let t = field.ty.as_ref().unwrap();
    assert_eq!(slice(src, t.span), "list<list<int>>");
    assert_eq!(slice(src, field.span), "state xs: list<list<int>>");
    let TypeExprKind::Generic { args, .. } = &t.kind else {
        panic!("generic")
    };
    assert_eq!(slice(src, args[0].span), "list<int>");
}

#[test]
fn the_closing_angle_splits_a_greater_equal_token() {
    for (src, initializer) in [
        ("component C { state xs: list<int>= [1] view {} }", "[1]"),
        ("component C { state xs: list<int> = [1] view {} }", "[1]"),
        (
            "component C { state xs: list<list<int>>= [[1]] view {} }",
            "[[1]]",
        ),
        (
            "component C { state xs: list<list<int> >= [[1]] view {} }",
            "[[1]]",
        ),
    ] {
        let out = parse(src);
        assert!(
            out.diagnostics.is_empty(),
            "{src}: {:?}",
            codes(&out.diagnostics)
        );
        let field = &out.document.components[0].fields[0];
        let init = field.init.as_ref().expect("initializer");
        assert_eq!(slice(src, init.span), initializer, "{src}");
        let eq = src[..init.span.start].rfind('=').unwrap();
        assert_eq!(&src[eq..eq + 1], "=");
        assert_eq!(
            out.document.components[0].view_state,
            ViewBlockState::Present
        );
    }
    // A comparison with a type-looking left side keeps its `>=` outside type position.
    assert_eq!(shape("a >= b"), "(a ? b)");
}

#[test]
fn malformed_types_report_and_recover() {
    for (src, expected) in [
        (
            "component C { state a: list<int view {} }",
            vec!["syntax.expected"],
        ),
        (
            "component C { state a: list< view {} }",
            vec!["syntax.expected"],
        ),
        (
            "component C { state a: = 1 view {} }",
            vec!["syntax.expected"],
        ),
        (
            "component C { prop a: action(int view {} }",
            vec!["syntax.expected"],
        ),
    ] {
        let out = parse(src);
        assert!(!out.diagnostics.is_empty(), "{src}");
        assert!(
            out.diagnostics.iter().all(|d| d.code == expected[0]),
            "{src}: {:?}",
            codes(&out.diagnostics)
        );
        assert_eq!(out.document.components.len(), 1, "{src}");
    }
    // Extra arguments are kept for the compiler to report.
    let out = parse("component C { state a: list<int, string> view {} }");
    assert!(out.diagnostics.is_empty());
    let t = out.document.components[0].fields[0].ty.as_ref().unwrap();
    assert_eq!(ty(t), "list<int, string>");
}

#[test]
fn deeply_nested_types_report_depth_and_keep_the_following_declarations() {
    // Type arguments count like parentheses: `limit` nested lists fit, one more does not.
    let limit = 4;
    let nest = |n: usize| format!("{}int{}", "list<".repeat(n), ">".repeat(n));
    let ok = format!("component C {{ state a: {} = 1 view {{}} }}", nest(limit));
    assert!(parse_with_max_depth(&ok, limit).diagnostics.is_empty());
    let parens = format!("{}1{}", "(".repeat(limit), ")".repeat(limit));
    assert!(field_expr(&parens, limit).1.diagnostics.is_empty());
    let over = format!(
        "component C {{ state a: {} = 1 state keep = 1 view {{}} }}",
        nest(limit + 1)
    );
    let out = parse_with_max_depth(&over, limit);
    assert_eq!(codes(&out.diagnostics), ["syntax.depth"]);
    let fields = &out.document.components[0].fields;
    assert_eq!(fields.len(), 2);
    // The annotation is an error node that covers the whole annotation, and its initializer
    // and the next field are kept.
    let annotation = fields[0].ty.as_ref().unwrap();
    assert_eq!(annotation.kind, TypeExprKind::Error);
    assert_eq!(slice(&over, annotation.span), nest(limit + 1));
    assert!(fields[0].init.is_some());
    let (_, out) = field_expr(&format!("({parens})"), limit);
    assert_eq!(codes(&out.diagnostics), ["syntax.depth"]);
    let deep = format!(
        "component C {{ state a: {} = 1 state keep = 1 view {{}} }} component D {{ view {{}} }}",
        nest(40)
    );
    let deeper = deep.replace(&nest(40), &nest(300));
    for (src, depth) in [(&deep, limit), (&deeper, usize::MAX)] {
        let out = parse_with_max_depth(src, depth);
        assert!(codes(&out.diagnostics).contains(&"syntax.depth"));
        assert_eq!(out.document.components.len(), 2);
        assert!(out.document.components[0]
            .fields
            .iter()
            .any(|f| f.name == "keep"));
    }
    // A long run of unclosed `list<` neither recurses nor loses the next component.
    let n = 100_000;
    let src = format!(
        "component C {{ state a: {} state keep = 1 view {{}} }} component D {{ view {{}} }}",
        "list<".repeat(n)
    );
    for depth in [DEFAULT_MAX_NESTING_DEPTH, usize::MAX] {
        let out = parse_with_max_depth(&src, depth);
        assert!(codes(&out.diagnostics).contains(&"syntax.depth"));
        assert_eq!(out.document.components.last().unwrap().name, "D");
        drop(out);
    }
}

#[test]
fn type_argument_lists_take_no_trailing_comma_and_action_parameters_nest_like_arguments() {
    // `name "<" type ">"` has exactly one argument: an empty list and a trailing comma are
    // syntax errors, and the declarations after them are kept.
    for annotation in [
        "list<>",
        "list<int,>",
        "list<,int>",
        "action(,)",
        "action(int,,)",
    ] {
        let src = format!(
            "component C {{ prop a: {annotation} state keep = 1 view {{ Text(\"ok\") }} }}"
        );
        let out = parse(&src);
        assert_eq!(
            codes(&out.diagnostics)
                .iter()
                .filter(|code| **code != "syntax.expected")
                .count(),
            0,
            "{annotation}"
        );
        assert!(!out.diagnostics.is_empty(), "{annotation}");
        let comp = &out.document.components[0];
        assert!(comp.fields.iter().any(|f| f.name == "keep"), "{annotation}");
        assert_eq!(comp.view_state, ViewBlockState::Present, "{annotation}");
    }

    // Each `action(` counts toward the nesting limit like each `list<`.
    let limit = 3;
    let nest = |n: usize| format!("{}int{}", "action(".repeat(n), ")".repeat(n));
    let ok = format!("component C {{ prop a: {} view {{}} }}", nest(limit));
    assert!(parse_with_max_depth(&ok, limit).diagnostics.is_empty());
    let mixed = "component C { prop a: action(list<action(list<int>)>) state keep = 1 view {} } \
                 component D { view {} }";
    assert!(parse_with_max_depth(mixed, limit + 1)
        .diagnostics
        .is_empty());
    for (src, depth) in [
        (
            format!(
                "component C {{ prop a: {} state keep = 1 view {{}} }} component D {{ view {{}} }}",
                nest(40)
            ),
            limit,
        ),
        (mixed.to_string(), limit),
        (
            format!(
                "component C {{ prop a: {} state keep = 1 view {{}} }} component D {{ view {{}} }}",
                "action(".repeat(100_000)
            ),
            usize::MAX,
        ),
    ] {
        let out = parse_with_max_depth(&src, depth);
        assert!(codes(&out.diagnostics).contains(&"syntax.depth"));
        assert_eq!(out.document.components.last().unwrap().name, "D");
        assert!(out.document.components[0]
            .fields
            .iter()
            .any(|f| f.name == "keep"));
        drop(out);
    }
}

#[test]
fn records_parse_with_defaults_trailing_commas_and_visibility() {
    let src = "pub record Todo {
        id: int,
        title: string = \"x\",
        tags: list<string> = [],
    }
    record Empty {}
    record Plain { a: int b: float = 1.5 }
    component C { view {} }";
    let out = parse(src);
    assert!(out.diagnostics.is_empty(), "{:?}", codes(&out.diagnostics));
    let doc = &out.document;
    assert_eq!(doc.records.len(), 3);
    let todo = &doc.records[0];
    assert!(todo.public);
    assert_eq!(todo.name, "Todo");
    assert_eq!(slice(src, todo.name_span), "Todo");
    assert!(slice(src, todo.span).starts_with("pub record Todo"));
    assert!(slice(src, todo.span).ends_with('}'));
    let names: Vec<&str> = todo.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["id", "title", "tags"]);
    assert!(todo.fields[0].default.is_none());
    assert_eq!(render(todo.fields[1].default.as_ref().unwrap()), "\"x\"");
    assert_eq!(ty(&todo.fields[2].ty), "list<string>");
    assert_eq!(slice(src, todo.fields[1].span), "title: string = \"x\"");
    assert!(!doc.records[1].public && doc.records[1].fields.is_empty());
    assert_eq!(doc.records[2].fields.len(), 2);
    assert_eq!(doc.components.len(), 1);
}

#[test]
fn record_declaration_errors_recover_at_the_next_declaration() {
    for (src, record_fields) in [
        ("record R { a int } component C { view {} }", 0),
        ("record R { a: } component C { view {} }", 1),
        ("record R { : int } component C { view {} }", 0),
        ("record R { a: int = } component C { view {} }", 1),
        ("record R { a: int", 1),
        (
            "record R { a: int record S { b: int } component C { view {} }",
            1,
        ),
        ("record { a: int } component C { view {} }", 0),
        ("record R component C { view {} }", 0),
        ("pub widget W {} component C { view {} }", 0),
    ] {
        let out = parse(src);
        assert!(!out.diagnostics.is_empty(), "{src}");
        if src.contains("component C") {
            assert_eq!(
                out.document.components.last().map(|c| c.name.as_str()),
                Some("C"),
                "{src}"
            );
        }
        if let Some(record) = out.document.records.first() {
            assert_eq!(record.fields.len(), record_fields, "{src}");
        }
    }
    // The second record is not swallowed by the first one's missing brace.
    let out = parse("record R { a: int record S { b: int } component C { view {} }");
    assert_eq!(
        out.document
            .records
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["R", "S"]
    );
}

#[test]
fn record_is_a_contextual_keyword() {
    // A field, component or style named `record` is not a declaration start.
    let out = parse(
        "component C { state record: int = 1 derived d = record + 1 view { Text(\"{record}\") } }",
    );
    assert!(out.diagnostics.is_empty(), "{:?}", codes(&out.diagnostics));
    assert!(out.document.records.is_empty());
    // An unfinished component stops at a following record declaration.
    let out = parse("component A { state x = 1 record R { a: int } component B { view {} }");
    assert_eq!(out.document.records.len(), 1);
    assert_eq!(out.document.components.len(), 2);
    let out = parse("component A { view { Text(\"a\" pub record R { a: int } }");
    assert_eq!(out.document.records.len(), 1);
    assert!(out.document.records[0].public);
}

#[test]
fn list_literals_calls_and_postfix_chains_have_the_documented_shapes() {
    for (source, expected) in [
        ("[]", "[]"),
        ("[1]", "[1]"),
        ("[1, 2, 3]", "[1, 2, 3]"),
        ("[1, 2,]", "[1, 2]"),
        ("[[1], [2, 3]]", "[[1], [2, 3]]"),
        ("Todo()", "Todo()"),
        ("Todo(id: 1)", "Todo(id: 1)"),
        ("Todo(id: 1, title: \"a\",)", "Todo(id: 1, title: \"a\")"),
        ("f(1, 2)", "f(1, 2)"),
        ("p.x", "p.x"),
        ("p.a.b.c", "p.a.b.c"),
        ("-p.x", "(-p.x)"),
        ("!p.done", "(!p.done)"),
        ("p.x + 1", "(p.x # 1)"),
        ("xs.len()", "xs.len()"),
        ("xs.append(1).len()", "xs.append(1).len()"),
        (
            "xs.set_at(0, 1).remove_at(1)",
            "xs.set_at(0, 1).remove_at(1)",
        ),
        ("t.with(done: true).title", "t.with(done: true).title"),
        ("(a + b).len()", "(a # b).len()"),
        ("[1, 2].len()", "[1, 2].len()"),
        ("Todo(id: 1).title", "Todo(id: 1).title"),
        ("xs.len() == 0", "(xs.len() ? 0)"),
        ("Todo(id: n + 1, title: s)", "Todo(id: (n # 1), title: s)"),
    ] {
        assert_eq!(shape(source), expected, "{source}");
    }
}

#[test]
fn postfix_and_list_spans_cover_their_source() {
    let src =
        "component C { state x = (a).b.c(1, 2) state y = [1, 2,] state z = Todo(id: 1) view {} }";
    let out = parse(src);
    assert!(out.diagnostics.is_empty());
    let fields = &out.document.components[0].fields;
    let span = |i: usize| slice(src, fields[i].init.as_ref().unwrap().span);
    assert_eq!(span(0), "(a).b.c(1, 2)");
    assert_eq!(span(1), "[1, 2,]");
    assert_eq!(span(2), "Todo(id: 1)");
    let ExprKind::MethodCall(call) = &fields[0].init.as_ref().unwrap().kind else {
        panic!("method call")
    };
    assert_eq!(slice(src, call.name_span), "c");
    assert_eq!(slice(src, call.target.span), "(a).b");
    let ExprKind::Call(call) = &fields[2].init.as_ref().unwrap().kind else {
        panic!("call")
    };
    assert_eq!(slice(src, call.name_span), "Todo");
    let (name, name_span) = call.args[0].name.as_ref().unwrap();
    assert_eq!((name.as_str(), slice(src, *name_span)), ("id", "id"));
    assert_eq!(slice(src, call.args[0].span), "id: 1");
    assert_eq!(slice(src, call.args[0].value.span), "1");
}

#[test]
fn malformed_expressions_report_and_do_not_swallow_following_members() {
    for source in [
        "[1, 2",
        "[1 2]",
        "[,]",
        "f(1, 2",
        "f(a: )",
        "p.",
        "p.1",
        "xs.append(1",
        "[1, [2, 3]",
        "Todo(id: 1,, title: 2)",
    ] {
        let src =
            format!("component C {{ state x = {source} state keep = 1 view {{ Text(\"ok\") }} }}");
        let out = parse(&src);
        assert!(!out.diagnostics.is_empty(), "{source}");
        let comp = &out.document.components[0];
        assert!(comp.fields.iter().any(|f| f.name == "keep"), "{source}");
        assert_eq!(comp.view_state, ViewBlockState::Present, "{source}");
    }
    // An unterminated list stops before the enclosing element's `)` and the next declaration.
    let out = parse("component C { view { Text([1, 2) } } component D { view { Text(\"d\") } }");
    assert_eq!(out.document.components.len(), 2);
    assert_eq!(out.document.components[1].view.len(), 1);
}

#[test]
fn postfix_chains_respect_the_height_limit_without_recursing() {
    // Each step adds one level: `x` is 1, `x.a` is 2.
    let limit = 4;
    let chain = |steps: usize, tail: &str| format!("x{}", format!(".a{tail}").repeat(steps));
    let (init, out) = field_expr(&chain(3, ""), limit);
    assert!(out.diagnostics.is_empty());
    assert_eq!(render(&init.unwrap()), "x.a.a.a");
    for tail in ["", "()", "(1)"] {
        let (init, out) = field_expr(&chain(4, tail), limit);
        assert_eq!(codes(&out.diagnostics), ["syntax.depth"], "{tail}");
        assert_eq!(init.unwrap().kind, ExprKind::Error);
    }
    // The tallest argument counts together with the target.
    let (_, out) = field_expr("x.f(a + b + c + d)", limit);
    assert_eq!(codes(&out.diagnostics), ["syntax.depth"]);
    let (_, out) = field_expr("x.f(a + b + c)", limit);
    assert!(out.diagnostics.is_empty());

    // A huge chain reports once and neither parsing nor dropping recurses.
    let long = chain(200_000, "()");
    let src = format!("component C {{ state x = {long} state keep = 1 view {{ Text(\"ok\") }} }}");
    for depth in [DEFAULT_MAX_NESTING_DEPTH, usize::MAX] {
        let out = parse_with_max_depth(&src, depth);
        assert_eq!(codes(&out.diagnostics), ["syntax.depth"]);
        assert_eq!(out.document.components[0].fields.len(), 2);
        drop(out);
    }
    // A chain exactly at the hard cap still drops safely.
    let (init, out) = field_expr(&chain(HARD_MAX_NESTING_DEPTH - 1, ""), usize::MAX);
    assert!(out.diagnostics.is_empty());
    drop(init);
}

#[test]
fn list_and_argument_nesting_counts_like_parentheses() {
    // Lists and calls build nodes, so each one adds a level to the height; the height of
    // `[[[1]]]` is 4.
    let limit = 4;
    let (_, out) = field_expr("[[[1]]]", limit);
    assert!(out.diagnostics.is_empty(), "{:?}", codes(&out.diagnostics));
    let (_, out) = field_expr("[[[[1]]]]", limit);
    assert!(codes(&out.diagnostics).contains(&"syntax.depth"));
    let (_, out) = field_expr("f(f(f(1)))", limit);
    assert!(out.diagnostics.is_empty(), "{:?}", codes(&out.diagnostics));
    let (_, out) = field_expr("f(f(f(f(1))))", limit);
    assert!(codes(&out.diagnostics).contains(&"syntax.depth"));
    // Parentheses add no level.
    let (_, out) = field_expr("[(((1)))]", limit);
    assert!(out.diagnostics.is_empty(), "{:?}", codes(&out.diagnostics));
    // Height: a list holding a sum of height 4 has height 5.
    let (_, out) = field_expr("[a + b + c + d]", limit);
    assert_eq!(codes(&out.diagnostics), ["syntax.depth"]);

    let src = "component A { state x = [[[[1]]]] view { Text(\"ok\") } } component B { view { Text(\"b\") } }";
    let out = parse_with_max_depth(src, limit);
    assert!(codes(&out.diagnostics).contains(&"syntax.depth"));
    assert_eq!(out.document.components.len(), 2);
}

#[test]
fn long_list_literals_and_argument_lists_do_not_recurse() {
    let n = 200_000;
    let list = vec!["1"; n].join(", ");
    let args = (0..n)
        .map(|i| format!("f{i}: {i}"))
        .collect::<Vec<_>>()
        .join(", ");
    for body in [
        format!("[{list}]"),
        format!("Big({args})"),
        format!("xs.f({list})"),
    ] {
        let src =
            format!("component C {{ state x = {body} state keep = 1 view {{ Text(\"ok\") }} }}");
        for depth in [DEFAULT_MAX_NESTING_DEPTH, usize::MAX] {
            let out = parse_with_max_depth(&src, depth);
            assert!(out.diagnostics.is_empty(), "{:?}", codes(&out.diagnostics));
            assert_eq!(out.document.components[0].fields.len(), 2);
            drop(out);
        }
    }
}

#[test]
fn unclosed_runs_of_brackets_and_calls_stay_bounded() {
    let n = 100_000;
    for unit in ["[", "f(", "[f(", "x.f(", "[[", "a + [", "-["] {
        let run = unit.repeat(n);
        let src = format!(
            "component C {{ state e = {run} 1 state keep = 1 view {{ Text(\"ok\") }} }} component Next {{ state keep = 1 view {{ Text(\"n\") }} }}"
        );
        for depth in [DEFAULT_MAX_NESTING_DEPTH, usize::MAX] {
            let out = parse_with_max_depth(&src, depth);
            assert!(
                codes(&out.diagnostics).contains(&"syntax.depth"),
                "{unit:?}"
            );
            assert!(out.diagnostics.len() <= 4 * n + 8, "{unit:?}");
            let next = out.document.components.last().expect("components");
            assert_eq!(next.name, "Next", "{unit:?}");
            assert!(next.fields.iter().any(|f| f.name == "keep"), "{unit:?}");
            drop(out);
        }
    }
}

#[test]
fn nested_lists_calls_and_chains_at_the_hard_cap_parse_on_a_default_test_stack() {
    // Each shape nests one group per repetition, with its own operands around the group.
    for (open, close) in [
        ("[", "]"),
        ("f(", ")"),
        ("1 + [", "]"),
        ("a.f(", ")"),
        ("-[", "]"),
        ("f(k: ", ")"),
        ("x.a(1, ", ")"),
    ] {
        let depth = HARD_MAX_NESTING_DEPTH;
        let balanced = format!("{}1{}", open.repeat(depth - 1), close.repeat(depth - 1));
        let src = format!(
            "component C {{ state e = {balanced} view {{ Text(\"ok\") }} }} component Next {{ view {{ Text(\"n\") }} }}"
        );
        let out = parse_with_max_depth(&src, usize::MAX);
        assert_eq!(out.document.components.len(), 2, "{open:?}");
        drop(out);
        // Past the cap the nesting is reported and skipped without recursing.
        let over = format!(
            "component C {{ state e = {}1 view {{ Text(\"ok\") }} }} component Next {{ view {{ Text(\"n\") }} }}",
            open.repeat(depth + 40)
        );
        let out = parse_with_max_depth(&over, usize::MAX);
        assert!(
            codes(&out.diagnostics).contains(&"syntax.depth"),
            "{open:?}"
        );
        assert_eq!(
            out.document.components.last().unwrap().name,
            "Next",
            "{open:?}"
        );
    }
}

#[test]
fn pipe_and_brackets_are_tokens_not_invalid_characters() {
    let out = parse("component C { state x = | view {} }");
    assert!(!codes(&out.diagnostics).contains(&"syntax.character"));
    assert!(!out.diagnostics.is_empty());
    let out = parse("component C { state x = ] view {} }");
    assert!(!codes(&out.diagnostics).contains(&"syntax.character"));
    assert_eq!(out.document.components.len(), 1);
}
