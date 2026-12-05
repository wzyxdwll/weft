//! RFC 0006 callback compiler tests: parameter lists, call statements, forwarding and restrictions.

use weft_compiler::program::{ActionStmt, TypedExprKind};
use weft_compiler::{analyze_source, AnalysisOutput, ValueType};
use weft_syntax::BinOp;

/// Every diagnostic of `src` as `(code, source text of its span)`, in report order.
fn found(src: &str) -> Vec<(&'static str, String)> {
    let analysis = analyze_source(src);
    assert_eq!(analysis.program.is_some(), analysis.diagnostics.is_empty());
    analysis
        .diagnostics
        .iter()
        .map(|d| (d.code, src[d.span.start..d.span.end].to_string()))
        .collect()
}

fn expect(src: &str, expected: &[(&str, &str)]) {
    let actual = found(src);
    let actual: Vec<(&str, &str)> = actual.iter().map(|(c, s)| (*c, s.as_str())).collect();
    assert_eq!(actual, expected, "source: {src}");
}

fn valid(src: &str) -> AnalysisOutput {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.is_empty(), "unexpected {codes:?} in: {src}");
    assert!(analysis.program.is_some());
    analysis
}

const TODO: &str = r#"record Todo { id: int, title: string = "untitled" }"#;

#[test]
fn on_click_parameter_mismatch_binds_parameters_silently_without_cascading() {
    // Parameter count mismatch on `on_click` points at the parameter list, and uses of the
    // parameters inside the body (in assignments, operators, templates, lists, fields and calls)
    // emit no further diagnostics.
    let src = r#"
    component App {
        prop on_pick: action(int)
        state count: int = 0
        state label: string = ""
        state xs: list<int> = []
        view {
            Column {
                Button("one", on_click: |a| {
                    count = a + 1
                    label = "{a}"
                    on_pick(a)
                })
                Button("two", on_click: |x, y| {
                    count = x
                    xs = [y]
                })
                Button("trail", on_click: |k,| {
                    count = k.missing
                })
            }
        }
    }
    "#;
    expect(
        src,
        &[
            ("type.mismatch", "|a|"),
            ("type.mismatch", "|x, y|"),
            ("type.mismatch", "|k,|"),
        ],
    );

    // Empty parameter lists (`||` and `| |`) match `on_click`'s zero-parameter signature.
    valid(
        r#"
        component App {
            state n: int = 0
            view {
                Column {
                    Button("a", on_click: || { n = n + 1 })
                    Button("b", on_click: | | { n = n + 2 })
                    Button("c", on_click: { n = 0 })
                }
            }
        }
        "#,
    );
}

#[test]
fn parameter_duplicates_and_immutability_are_diagnosed() {
    let src = r#"
    component App {
        prop on_done: action
        state count: int = 0
        view {
            Column {
                Button("dup field", on_click: |count| { count = 1 })
                Button("dup param", on_click: |x, x| { count = x })
                Button("assign param", on_click: |p| { p = 1 })
                Button("assign cb prop", on_click: { on_done = 1 })
                Button("assign cb prop list", on_click: { on_done = [] })
            }
        }
    }
    "#;
    expect(
        src,
        &[
            ("type.mismatch", "|count|"),
            ("name.duplicate", "count"),
            ("type.mismatch", "|x, x|"),
            ("name.duplicate", "x"),
            ("type.mismatch", "|p|"),
            ("action.immutable", "p"),
            ("action.immutable", "on_done"),
            ("action.immutable", "on_done"),
        ],
    );
}

#[test]
fn call_statement_diagnostics_cover_arity_named_args_non_callbacks_and_undefined() {
    let src = format!(
        "{TODO}\n{}",
        r#"
        component App {
            prop on_done: action
            prop on_pick: action(int)
            prop on_pair: action(int, string)
            prop title: string = "hi"
            state count: int = 0
            derived doubled = count * 2
            view {
                Column {
                    Button("named", on_click: {
                        on_pick(id: 1)
                        on_pair(1, label: "x")
                    })
                    Button("arity", on_click: {
                        on_done(1)
                        on_pick()
                        on_pair(1, "x", 3)
                    })
                    Button("non-callbacks", on_click: {
                        count()
                        title()
                        doubled(1)
                        Todo(id: 1)
                    })
                    Button("param callee", on_click: |p| {
                        p()
                        p(1)
                    })
                    Button("undefined", on_click: {
                        ghost()
                        ghost(1, missing_arg)
                    })
                }
            }
        }
        "#
    );
    expect(
        &src,
        &[
            ("element.arity", "id: 1"),
            ("element.arity", "label: \"x\""),
            ("call.arity", "on_done"),
            ("call.arity", "on_pick"),
            ("call.arity", "on_pair"),
            ("call.unknown", "count"),
            ("call.unknown", "title"),
            ("call.unknown", "doubled"),
            ("call.unknown", "Todo"),
            ("type.mismatch", "|p|"),
            ("call.unknown", "p"),
            ("call.unknown", "p"),
            ("name.undefined", "ghost"),
            ("name.undefined", "ghost"),
            ("name.undefined", "missing_arg"),
        ],
    );
}

#[test]
fn call_statements_accept_zero_one_and_two_args_with_expected_types() {
    let src = format!(
        "{TODO}\n{}",
        r#"
        component App {
            prop on_done: action
            prop on_ratio: action(float)
            prop on_items: action(list<float>)
            prop on_pair: action(Todo, list<Todo>)
            state count: int = 7
            view {
                Button("go", on_click: {
                    on_done()
                    on_ratio(count / 2)
                    on_items([])
                    on_items([7 / 2, 1.5])
                    on_pair(Todo(id: count), [Todo(id: 1)])
                })
            }
        }
        "#
    );
    let analysis = valid(&src);
    let prog = analysis.program.as_ref().expect("program");
    let comp = &prog.components()[0];
    let action = &comp.actions()[0];
    assert_eq!(action.statements().len(), 5);

    // `on_done()` -> 0 args
    let ActionStmt::Invoke(inv0) = &action.statements()[0] else {
        panic!("expected invocation 0");
    };
    assert_eq!(inv0.callee(), comp.fields()[0].id());
    assert!(inv0.args().is_empty());

    // `on_ratio(count / 2)` -> `IntToFloat(Binary(Div, ...))`
    let ActionStmt::Invoke(inv1) = &action.statements()[1] else {
        panic!("expected invocation 1");
    };
    assert_eq!(inv1.args().len(), 1);
    assert_eq!(inv1.args()[0].ty(), ValueType::Float);
    let TypedExprKind::IntToFloat(inner) = inv1.args()[0].kind() else {
        panic!("expected IntToFloat coercion on callback argument");
    };
    assert!(matches!(
        inner.kind(),
        TypedExprKind::Binary { op: BinOp::Div, .. }
    ));

    // `on_items([])` -> typed as `list<float>`
    let ActionStmt::Invoke(inv2) = &action.statements()[2] else {
        panic!("expected invocation 2");
    };
    assert_eq!(prog.types().label(inv2.args()[0].ty()), "list<float>");

    // `on_items([7 / 2, 1.5])` -> first element wrapped in `IntToFloat`
    let ActionStmt::Invoke(inv3) = &action.statements()[3] else {
        panic!("expected invocation 3");
    };
    let TypedExprKind::List(elems) = inv3.args()[0].kind() else {
        panic!("expected list literal");
    };
    assert!(matches!(elems[0].kind(), TypedExprKind::IntToFloat(_)));
    assert!(matches!(elems[1].kind(), TypedExprKind::Float(_)));

    // `on_pair(Todo(id: count), [Todo(id: 1)])` -> 2 args
    let ActionStmt::Invoke(inv4) = &action.statements()[4] else {
        panic!("expected invocation 4");
    };
    assert_eq!(inv4.args().len(), 2);
    assert_eq!(prog.types().label(inv4.args()[0].ty()), "Todo");
    assert_eq!(prog.types().label(inv4.args()[1].ty()), "list<Todo>");

    // Argument type mismatches report at the argument span.
    let bad = format!(
        "{TODO}\n{}",
        r#"
        component App {
            prop on_pick: action(int)
            prop on_items: action(list<float>)
            state xs: list<int> = [1]
            view {
                Button("go", on_click: {
                    on_pick("nope")
                    on_items(xs)
                    on_items(["bad"])
                })
            }
        }
        "#
    );
    expect(
        &bad,
        &[
            ("type.mismatch", "\"nope\""),
            ("type.mismatch", "xs"),
            ("type.mismatch", "\"bad\""),
        ],
    );
}

#[test]
fn forwarding_accepts_parameterless_callback_and_rejects_params_or_non_callbacks() {
    let ok_src = r#"
    component App {
        prop on_confirm: action
        prop on_empty: action()
        view {
            Column {
                Button("ok", on_click: on_confirm)
                Button("also ok", on_click: on_empty)
            }
        }
    }
    "#;
    let analysis = valid(ok_src);
    let prog = analysis.program.as_ref().expect("program");
    let comp = &prog.components()[0];
    assert_eq!(comp.actions().len(), 2);
    for (idx, field_idx) in [(0, 0), (1, 1)] {
        let action = &comp.actions()[idx];
        assert_eq!(action.statements().len(), 1);
        let ActionStmt::Invoke(inv) = &action.statements()[0] else {
            panic!("forwarded on_click must lower to one invocation");
        };
        assert_eq!(inv.callee(), comp.fields()[field_idx].id());
        assert!(inv.args().is_empty());
        assert_eq!(inv.span(), action.span());
        assert_eq!(inv.callee_span(), action.span());
    }

    let bad_src = r#"
    component App {
        prop on_pick: action(int)
        state count: int = 0
        view {
            Column {
                Button("params", on_click: on_pick)
                Button("state", on_click: count)
                Button("expr", on_click: count + 1)
                Button("undef", on_click: ghost)
            }
        }
    }
    "#;
    expect(
        bad_src,
        &[
            ("type.mismatch", "on_click: on_pick"),
            ("action.context", "on_click: count"),
            ("action.context", "on_click: count + 1"),
            ("action.context", "on_click: ghost"),
            ("name.undefined", "ghost"),
        ],
    );
}

#[test]
fn action_blocks_with_or_without_parameters_outside_on_click_report_action_context() {
    for block in ["{ count = 1 }", "|| { count = 1 }", "|a| { count = a }"] {
        // 1. Field initializers: prop, state, derived, callback prop, record default.
        let fields_src = format!(
            "record Box {{ v: int = {block} }}\n\
             component App {{\n\
                 state count: int = 0\n\
                 prop p: int = {block}\n\
                 prop cb: action = {block}\n\
                 state s = {block}\n\
                 derived d = {block}\n\
                 view {{ Text(\"x\") }}\n\
             }}"
        );
        expect(
            &fields_src,
            &[
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
            ],
        );

        // 2. Element arguments other than `on_click`.
        let elem_args_src = format!(
            "component App {{\n\
                 state count: int = 0\n\
                 view {{\n\
                     Column(gap: {block}, padding: {block}, width: {block}) {{\n\
                         Text(\"x\", size: {block})\n\
                     }}\n\
                 }}\n\
             }}"
        );
        expect(
            &elem_args_src,
            &[
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
            ],
        );

        // 3. Labels and operands.
        let labels_ops_src = format!(
            "component App {{\n\
                 state count: int = 0\n\
                 derived a = 1 + {block}\n\
                 derived b = -{block}\n\
                 derived c = !{block}\n\
                 derived d = count == {block}\n\
                 derived e = true && {block}\n\
                 view {{\n\
                     Column {{\n\
                         Text({block})\n\
                         Button({block})\n\
                     }}\n\
                 }}\n\
             }}"
        );
        expect(
            &labels_ops_src,
            &[
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
            ],
        );

        // 4. List elements and record arguments (`Todo(...)` and `.with(...)`).
        let data_src = format!(
            "{TODO}\n\
             component App {{\n\
                 state count: int = 0\n\
                 state todo = Todo(id: 1)\n\
                 state xs: list<int> = [{block}]\n\
                 derived ys = [{block}]\n\
                 derived built = Todo(id: {block})\n\
                 derived updated = todo.with(title: {block})\n\
                 derived appended = xs.append({block})\n\
                 view {{ Text(\"x\") }}\n\
             }}"
        );
        expect(
            &data_src,
            &[
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
                ("action.context", block),
            ],
        );
    }
}
