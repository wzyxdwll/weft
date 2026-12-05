//! RFC 0007 component and slot compiler tests: component invocation, props, callback blocks with parameters,
//! slots, cycles, imports, site ordinals and multi-file IR.

use std::path::{Path, PathBuf};

use weft_compiler::program::{ActionStmt, PropArgValue, TemplatePart, TypedExprKind, ViewNodeKind};
use weft_compiler::{analyze_entry, analyze_source, AnalysisOutput, MemoryResolver, ValueType};
use weft_syntax::BinOp;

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
    assert!(
        codes.is_empty(),
        "unexpected [{}] in: {src}",
        codes.join(", ")
    );
    assert!(analysis.program.is_some());
    analysis
}

fn files(entries: &[(&str, &str)]) -> MemoryResolver {
    MemoryResolver {
        files: entries
            .iter()
            .map(|(path, src)| (PathBuf::from(path), (*src).to_string()))
            .collect(),
    }
}

fn found_in_graph(entries: &[(&str, &str)]) -> Vec<(&'static str, String, String)> {
    let analysis = analyze_entry(&files(entries), Path::new(entries[0].0)).expect("analyze graph");
    assert_eq!(analysis.program.is_some(), analysis.diagnostics.is_empty());
    analysis
        .diagnostics
        .iter()
        .map(|d| {
            let file = d
                .file
                .as_ref()
                .expect("graph diagnostic has file")
                .to_string_lossy()
                .replace('\\', "/");
            let src = entries
                .iter()
                .find(|(path, _)| *path == file)
                .map(|(_, src)| *src)
                .expect("owning source");
            (d.code, file, src[d.span.start..d.span.end].to_string())
        })
        .collect()
}

fn valid_in_graph(entries: &[(&str, &str)]) -> AnalysisOutput {
    let analysis = analyze_entry(&files(entries), Path::new(entries[0].0)).expect("analyze graph");
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.is_empty(), "unexpected [{}]", codes.join(", "));
    assert!(analysis.program.is_some());
    analysis
}

#[test]
fn invocation_diagnostics_cover_every_table_row_with_exact_spans() {
    // Accepted invocation: declaration order does not matter (App declared before Badge),
    // optional props (defaulted scalar, defaulted record, initialized record, list, callback)
    // may be omitted.
    valid(
        r#"
        record Opt { label: string = "ok" }
        record Req { id: int }
        component App {
            view {
                Badge(req: Req(id: 1))
                Badge(req: Req(id: 2), opt: Opt(), init_req: Req(id: 3), count: 4, ratio: 2)
            }
        }
        component Badge {
            prop req: Req
            prop opt: Opt
            prop init_req: Req = Req(id: 0)
            prop count: int
            prop ratio: float = 1.0
            prop items: list<int>
            prop on_done: action
            state internal: int = 0
            derived doubled = count * 2
            view { Text("{count} {ratio} {internal} {doubled}") }
        }
        "#,
    );

    // Rejected: positional argument, unknown/state/derived named args, duplicate arg,
    // type mismatch, missing required props (once per prop at the call's name), and modifier.
    let bad = r#"
        record Req { id: int }
        component Child {
            prop a: int = 0
            prop b: Req
            prop c: Req
            state s: int = 1
            derived d = a + 1
            view { Text("{a} {s} {d}") }
        }
        component App {
            view {
                Column {
                    Child(1, b: Req(id: 1), c: Req(id: 2))
                    Child(b: Req(id: 1), c: Req(id: 2), nope: 1, s: 2, d: 3)
                    Child(a: 1, a: 2, b: Req(id: 1), c: Req(id: 2))
                    Child(a: "bad", b: Req(id: 1), c: Req(id: 2))
                    Child(a: 1)
                    Child(b: Req(id: 1), c: Req(id: 2)).padding(8).bg(#fff)
                }
            }
        }
    "#;
    expect(
        bad,
        &[
            ("element.arity", "1"),
            ("argument.unsupported", "nope: 1"),
            ("argument.unsupported", "s: 2"),
            ("argument.unsupported", "d: 3"),
            ("argument.duplicate", "a: 2"),
            ("type.mismatch", "a: \"bad\""),
            ("prop.missing", "Child"),
            ("prop.missing", "Child"),
            ("style.target", ".padding(8)"),
            ("style.target", ".bg(#fff)"),
        ],
    );
}

#[test]
fn reserved_element_and_slot_component_names_report_name_duplicate_at_name() {
    for name in ["Column", "Row", "Text", "Button", "slot"] {
        let src = format!("component {name} {{ view {{ Text(\"x\") }} }}");
        expect(&src, &[("name.duplicate", name)]);
    }
    // `slot` remains usable as a field, record, style, and prop name.
    valid(
        r#"
        record slot { n: int = 1 }
        component Child {
            prop slot: int = 0
            view { Text("{slot}") }
        }
        component App {
            state slot: int = 2
            view { Child(slot: slot) }
        }
        "#,
    );
}

#[test]
fn component_cycles_report_lexical_cycles_once_per_member_and_allow_nested_slot_calls() {
    // 1. Self-call reports once at the component's name.
    expect(
        "component SelfCall { view { SelfCall() } }",
        &[("component.cycle", "SelfCall")],
    );

    // 2. Two-component cycle reports each member once; an outside caller is not reported.
    expect(
        r#"
        component Entry { view { Alpha() } }
        component Alpha { view { Beta() } }
        component Beta { view { Alpha() } }
        "#,
        &[("component.cycle", "Alpha"), ("component.cycle", "Beta")],
    );

    // 3. A call inside slot content belongs to its lexical owner and closes a cycle.
    expect(
        r#"
        component Panel { view { Column { slot } } }
        component A { view { Panel { B() } } }
        component B { view { Panel { A() } } }
        "#,
        &[("component.cycle", "A"), ("component.cycle", "B")],
    );

    // 4. `Panel { Panel { Text("x") } }` written in `App` is two edges from `App` to `Panel`,
    //    not a cycle.
    valid(
        r#"
        component Panel { view { Column { slot } } }
        component App {
            view {
                Panel {
                    Panel { Text("x") }
                }
            }
        }
        "#,
    );

    // 5. A cycle across files reports `module.cycle` only: the back-edge import stays
    //    unresolved silently and adds no cycle edge.
    let cross = found_in_graph(&[
        (
            "a.wf",
            r#"
            import "b.wf" { B }
            pub component A {
                prop n: int = 0
                view { B(n: 1) }
            }
            "#,
        ),
        (
            "b.wf",
            r#"
            import "a.wf" { A }
            pub component B {
                prop n: int = 0
                view { A(n: 2, on_done: { n = 1 }) { Text("hi") } }
            }
            "#,
        ),
    ]);
    assert_eq!(cross.len(), 1);
    assert_eq!(cross[0].0, "module.cycle");
    assert_eq!(cross[0].1, "b.wf");
    assert_eq!(cross[0].2, r#"import "a.wf" { A }"#);
}

#[test]
fn component_imports_visibility_namespace_and_program_ordering() {
    // 1. Private component (`module.private`), missing export (`module.missing_export`),
    //    non-re-export (`module.missing_export`), and namespace clashes with imported components.
    let lib = (
        "lib.wf",
        r#"
        pub component Card {
            prop title: string = ""
            view { Text(title) }
        }
        component Secret { view { Text("hidden") } }
        pub style card_style { padding: 4 }
        "#,
    );
    let other = (
        "other.wf",
        r#"
        import "lib.wf" { Card }
        pub component Badge { view { Card() } }
        pub record Card { id: int = 0 }
        "#,
    );

    // Private and missing exports.
    let priv_missing = found_in_graph(&[
        (
            "app.wf",
            r#"
            import "lib.wf" { Secret, Missing }
            component App { view { Text("x") } }
            "#,
        ),
        lib,
    ]);
    let actual: Vec<(&str, &str)> = priv_missing
        .iter()
        .map(|(c, _, s)| (*c, s.as_str()))
        .collect();
    assert_eq!(
        actual,
        &[
            ("module.private", "Secret"),
            ("module.missing_export", "Missing"),
        ]
    );

    // Non-re-export: `other.wf` imports `Card` from `lib.wf` (and also defines a record `Card`
    // which clashes in `other.wf`). Use a clean re-export module to test non-re-export.
    let mid = (
        "mid.wf",
        r#"
        import "lib.wf" { Card }
        pub component Wrap { view { Card() } }
        "#,
    );
    let no_reexport = found_in_graph(&[
        (
            "app.wf",
            r#"
            import "mid.wf" { Card }
            component App { view { Text("x") } }
            "#,
        ),
        mid,
        lib,
    ]);
    assert_eq!(no_reexport.len(), 1);
    assert_eq!(no_reexport[0].0, "module.missing_export");
    assert_eq!(no_reexport[0].2, "Card");

    // Namespace clashes with an imported component: duplicate import, local component, local
    // record, local style.
    let clashes = found_in_graph(&[
        (
            "app.wf",
            r#"
            import "lib.wf" { Card, Card }
            component Card { view { Text("local") } }
            record Card { id: int }
            style Card {}
            "#,
        ),
        lib,
    ]);
    let actual: Vec<(&str, &str)> = clashes.iter().map(|(c, _, s)| (*c, s.as_str())).collect();
    assert_eq!(
        actual,
        &[
            ("name.duplicate", "Card"),
            (
                "name.duplicate",
                "component Card { view { Text(\"local\") } }"
            ),
            ("name.duplicate", "Card"),
            ("name.duplicate", "style Card {}"),
        ]
    );

    // Cross-kind duplicate import: component + record / style.
    let alt = (
        "alt.wf",
        "pub record Card { id: int = 0 }\npub style Badge {}\npub component card_style { view { Text(\"x\") } }",
    );
    let cross_import = found_in_graph(&[
        (
            "app.wf",
            r#"
            import "lib.wf" { Card, card_style }
            import "alt.wf" { Card, card_style }
            component App { view { Text("x") } }
            "#,
        ),
        lib,
        alt,
    ]);
    let actual: Vec<(&str, &str)> = cross_import
        .iter()
        .map(|(c, _, s)| (*c, s.as_str()))
        .collect();
    assert_eq!(
        actual,
        &[("name.duplicate", "Card"), ("name.duplicate", "card_style")]
    );
    let _ = other;

    // 2. Program ordering: entry components first in source order, then transitively reached
    //    non-entry components ordered by root-relative `/` path and source order; unreached
    //    components in dependency files are excluded from `program.components()`.
    //    Also test a record-typed prop of an imported component when the caller does NOT import
    //    that record.
    let analysis = valid_in_graph(&[
        (
            "app.wf",
            r#"
            import "z/leaf.wf" { ZComp }
            import "a/ui.wf" { AFirst, Maker }
            component App {
                state chosen: string = ""
                view {
                    Column {
                        ZComp()
                        AFirst(items: [])
                        Maker(on_item: |it| { chosen = it.label })
                    }
                }
            }
            component EntrySecond {
                view { Text("second") }
            }
            "#,
        ),
        (
            "model.wf",
            r#"pub record Item { id: int, label: string = "x" }"#,
        ),
        (
            "z/leaf.wf",
            r#"
            pub component ZComp { view { ZPrivate() } }
            component ZPrivate { view { Text("z") } }
            pub component ZUnused { view { Text("unused") } }
            "#,
        ),
        (
            "a/ui.wf",
            r#"
            import "../model.wf" { Item }
            pub component AFirst {
                prop items: list<Item> = []
                view { AHelper() }
            }
            component AHelper { view { Text("a") } }
            pub component Maker {
                prop on_item: action(Item)
                view { Button("go", on_click: { on_item(Item(id: 1)) }) }
            }
            "#,
        ),
    ]);
    let prog = analysis.program.as_ref().expect("program");
    let order: Vec<(&str, Option<&str>)> = prog
        .components()
        .iter()
        .map(|c| (c.name(), c.file().and_then(|p| p.to_str())))
        .collect();
    // Normalize Windows separators for comparison.
    let order: Vec<(&str, String)> = order
        .into_iter()
        .map(|(n, f)| (n, f.unwrap().replace('\\', "/")))
        .collect();
    assert_eq!(
        order,
        vec![
            ("App", "app.wf".to_string()),
            ("EntrySecond", "app.wf".to_string()),
            ("AFirst", "a/ui.wf".to_string()),
            ("AHelper", "a/ui.wf".to_string()),
            ("Maker", "a/ui.wf".to_string()),
            ("ZComp", "z/leaf.wf".to_string()),
            ("ZPrivate", "z/leaf.wf".to_string()),
        ]
    );
    // Every `Component::id()` matches its dense index in `program.components()`.
    for (idx, comp) in prog.components().iter().enumerate() {
        assert_eq!(comp.id().index(), idx);
    }
    assert_eq!(prog.runnable_component(), Some(prog.components()[0].id()));
}

#[test]
fn prop_arguments_are_expected_type_positions() {
    let src = r#"
        record Todo { id: int, title: string = "untitled", weight: float = 1 }
        component Card {
            prop ratio: float = 0.0
            prop weights: list<float> = []
            prop empty_todos: list<Todo> = []
            prop todo: Todo
            view { Text("{ratio}") }
        }
        component App {
            state n: int = 7
            view {
                Card(
                    ratio: n / 2,
                    weights: [7 / 2, 1.5],
                    empty_todos: [],
                    todo: Todo(id: n, weight: 3)
                )
            }
        }
    "#;
    let analysis = valid(src);
    let prog = analysis.program.as_ref().expect("program");
    let app = &prog.components()[1];
    let call = app.node(app.view_roots()[0]).as_call().expect("call node");
    assert_eq!(call.args().len(), 4);

    // 1. `ratio: n / 2` -> `IntToFloat(Binary(Div, ...))`
    let PropArgValue::Expr(ratio) = call.args()[0].value() else {
        panic!("expected expr arg");
    };
    assert_eq!(ratio.ty(), ValueType::Float);
    let TypedExprKind::IntToFloat(inner) = ratio.kind() else {
        panic!("expected IntToFloat on ratio prop");
    };
    assert!(matches!(
        inner.kind(),
        TypedExprKind::Binary { op: BinOp::Div, .. }
    ));

    // 2. `weights: [7 / 2, 1.5]` -> first element wrapped in `IntToFloat`
    let PropArgValue::Expr(weights) = call.args()[1].value() else {
        panic!("expected expr arg");
    };
    assert_eq!(prog.types().label(weights.ty()), "list<float>");
    let TypedExprKind::List(items) = weights.kind() else {
        panic!("expected list literal");
    };
    assert!(matches!(items[0].kind(), TypedExprKind::IntToFloat(_)));
    assert!(matches!(items[1].kind(), TypedExprKind::Float(_)));

    // 3. `empty_todos: []` -> typed as `list<Todo>`
    let PropArgValue::Expr(empty_todos) = call.args()[2].value() else {
        panic!("expected expr arg");
    };
    assert_eq!(prog.types().label(empty_todos.ty()), "list<Todo>");

    // 4. `todo: Todo(id: n, weight: 3)` -> record construction with coerced field
    let PropArgValue::Expr(todo) = call.args()[3].value() else {
        panic!("expected expr arg");
    };
    assert_eq!(prog.types().label(todo.ty()), "Todo");
    let TypedExprKind::Record { fields, .. } = todo.kind() else {
        panic!("expected record construction");
    };
    assert!(matches!(fields[1].1.kind(), TypedExprKind::IntToFloat(_)));
}

#[test]
fn callback_props_lower_parameters_forwarding_and_diagnose_errors() {
    let ok_src = r#"
        component Picker {
            prop on_pick: action(int, string)
            prop on_done: action
            view {
                Column {
                    Button("Pick", on_click: { on_pick(1, "ok") })
                    Button("Done", on_click: on_done)
                }
            }
        }
        component App {
            prop on_parent_pick: action(int, string)
            prop on_parent_done: action()
            prop on_ratio: action(float)
            state last_id: int = 0
            state last_msg: string = ""
            view {
                Column {
                    Picker(
                        on_pick: |id, label| {
                            last_id = id + 1
                            last_msg = "{label}: {id}"
                            on_ratio(id)
                        },
                        on_done: on_parent_done
                    )
                    Picker(on_pick: on_parent_pick)
                }
            }
        }
    "#;
    let analysis = valid(ok_src);
    let prog = analysis.program.as_ref().expect("program");
    let app = &prog.components()[1];
    assert_eq!(app.name(), "App");
    let col = app.node(app.view_roots()[0]).as_element().expect("Column");

    // First Picker call: inline parameterized action block + forwarded parameterless callback.
    let call0 = app.node(col.children()[0]).as_call().expect("call 0");
    assert_eq!(call0.args().len(), 2);
    let PropArgValue::Action(action_id) = call0.args()[0].value() else {
        panic!("expected lowered action for on_pick");
    };
    let action = app.action(*action_id);
    assert_eq!(action.params().len(), 2);
    assert_eq!(action.params()[0].name(), "id");
    assert_eq!(action.params()[0].ty(), ValueType::Int);
    assert_eq!(
        &ok_src[action.params()[0].span().start..action.params()[0].span().end],
        "id"
    );
    assert_eq!(action.params()[1].name(), "label");
    assert_eq!(action.params()[1].ty(), ValueType::String);
    assert_eq!(
        &ok_src[action.params()[1].span().start..action.params()[1].span().end],
        "label"
    );
    let p0 = action.params()[0].id();
    let p1 = action.params()[1].id();

    // Statement 0: `last_id = id + 1` reads `ParamRead(p0)`.
    let ActionStmt::Assign(a0) = &action.statements()[0] else {
        panic!("expected assign 0");
    };
    let TypedExprKind::Binary { lhs, .. } = a0.value().kind() else {
        panic!("expected binary");
    };
    assert!(matches!(lhs.kind(), TypedExprKind::ParamRead(id) if *id == p0));

    // Statement 1: `last_msg = "{label}: {id}"` lowers to TemplatePart::Param.
    let ActionStmt::Assign(a1) = &action.statements()[1] else {
        panic!("expected assign 1");
    };
    let TypedExprKind::Template(parts) = a1.value().kind() else {
        panic!("expected template");
    };
    assert_eq!(parts.len(), 3);
    assert!(matches!(parts[0], TemplatePart::Param { param, .. } if param == p1));
    assert_eq!(parts[1], TemplatePart::Literal(": ".to_string()));
    assert!(matches!(parts[2], TemplatePart::Param { param, .. } if param == p0));

    // Statement 2: `on_ratio(id)` lowers to `IntToFloat(ParamRead(p0))`.
    let ActionStmt::Invoke(inv) = &action.statements()[2] else {
        panic!("expected invoke");
    };
    let TypedExprKind::IntToFloat(inner) = inv.args()[0].kind() else {
        panic!("expected IntToFloat around ParamRead");
    };
    assert!(matches!(inner.kind(), TypedExprKind::ParamRead(id) if *id == p0));

    // Forwarded callback on call 0: `on_done: on_parent_done` -> ForwardCallback(f1).
    let PropArgValue::ForwardCallback(fwd_done) = call0.args()[1].value() else {
        panic!("expected ForwardCallback for on_done");
    };
    assert_eq!(app.field(*fwd_done).name(), "on_parent_done");

    // Second Picker call: `on_pick: on_parent_pick` -> ForwardCallback(f0).
    let call1 = app.node(col.children()[1]).as_call().expect("call 1");
    let PropArgValue::ForwardCallback(fwd_pick) = call1.args()[0].value() else {
        panic!("expected ForwardCallback for on_pick");
    };
    assert_eq!(app.field(*fwd_pick).name(), "on_parent_pick");

    // Callback prop error cases:
    // - parameter count mismatch
    // - parameter immutability & duplicate parameter
    // - forwarding wrong action type (`action(float)` vs `action(int)`)
    // - non-callback value (int, state, list) passed to callback prop
    // - action block passed to non-callback prop (`action.context`)
    let bad = r#"
        component Child {
            prop n: int = 0
            prop on_pick: action(int)
            view { Text("{n}") }
        }
        component App {
            prop on_float: action(float)
            state count: int = 0
            view {
                Column {
                    Child(on_pick: |a, b| { count = a })
                    Child(on_pick: { count = 1 })
                    Child(on_pick: |count| { count = 1 })
                    Child(on_pick: |x| { x = 2 })
                    Child(on_pick: on_float)
                    Child(on_pick: count)
                    Child(on_pick: 42)
                    Child(on_pick: [])
                    Child(n: { count = 1 })
                    Child(n: |a| { count = a })
                }
            }
        }
    "#;
    expect(
        bad,
        &[
            ("type.mismatch", "|a, b|"),
            ("type.mismatch", "{ count = 1 }"),
            ("name.duplicate", "count"),
            ("action.immutable", "x"),
            ("type.mismatch", "on_pick: on_float"),
            ("type.mismatch", "on_pick: count"),
            ("type.mismatch", "on_pick: 42"),
            ("type.mismatch", "on_pick: []"),
            ("action.context", "{ count = 1 }"),
            ("action.context", "|a| { count = a }"),
        ],
    );
}

#[test]
fn slots_cover_default_named_forwarding_scope_root_outlets_and_all_errors() {
    // Valid: default content, named content, empty named content, omitted optional content,
    // forwarding both default and named slots, lexical caller scope, and outlets in root component.
    let ok = r#"
        component Panel {
            state secret: int = 99
            view {
                Column {
                    slot
                    slot(footer)
                    Text("{secret}")
                }
            }
        }
        component Wrapper {
            view {
                Panel {
                    slot
                    slot(footer) {
                        slot(footer)
                    }
                }
            }
        }
        component App {
            state count: int = 0
            view {
                Column {
                    Wrapper {
                        Text("Count: {count}")
                        Button("Inc", on_click: { count = count + 1 })
                        slot(footer) { Text("Done") }
                    }
                    Panel { slot(footer) {} }
                    Panel {}
                    slot
                    slot(extra)
                }
            }
        }
    "#;
    let analysis = valid(ok);
    let prog = analysis.program.as_ref().expect("program");
    let panel = &prog.components()[0];
    let panel_col = panel
        .node(panel.view_roots()[0])
        .as_element()
        .expect("Column");
    assert_eq!(
        panel
            .node(panel_col.children()[0])
            .as_outlet()
            .expect("default outlet")
            .name(),
        None
    );
    assert_eq!(
        panel
            .node(panel_col.children()[1])
            .as_outlet()
            .expect("footer outlet")
            .name(),
        Some("footer")
    );

    let wrapper = &prog.components()[1];
    let wrap_call = wrapper
        .node(wrapper.view_roots()[0])
        .as_call()
        .expect("Panel call in Wrapper");
    assert_eq!(wrap_call.default_content().len(), 1);
    assert_eq!(
        wrapper
            .node(wrap_call.default_content()[0])
            .as_outlet()
            .expect("forwarded default outlet")
            .name(),
        None
    );
    assert_eq!(wrap_call.named_slots().len(), 1);
    assert_eq!(wrap_call.named_slots()[0].name(), "footer");
    assert_eq!(
        wrapper
            .node(wrap_call.named_slots()[0].nodes()[0])
            .as_outlet()
            .expect("forwarded footer outlet")
            .name(),
        Some("footer")
    );

    // Content & outlet errors:
    // 1. default content for callee without default outlet (`element.children` at call)
    // 2. content for unknown slot name (`slot.unknown` at provider's name)
    // 3. duplicate provider for one name in one call (`slot.duplicate` at second provider)
    // 4. provider at view root, inside Column, and nested inside another provider (`slot.context`)
    // 5. duplicate outlets (default + named, including one inside forwarded content) (`slot.duplicate`)
    // 6. lexical scope: slot content cannot see callee's fields (`name.undefined`)
    let bad = r#"
        component NoSlots {
            state secret: int = 1
            view { Text("{secret}") }
        }
        component NamedOnly {
            view { Column { slot(footer) } }
        }
        component DupOutlets {
            view {
                Column {
                    slot
                    slot(a)
                    NamedOnly {
                        slot(footer) {
                            slot
                            slot(a)
                        }
                    }
                }
            }
        }
        component App {
            view {
                Column {
                    NoSlots { Text("bad default") }
                    NamedOnly {
                        slot(header) { Text("bad name") }
                        slot(footer) { Text("first") }
                        slot(footer) { Text("second") }
                    }
                    NamedOnly {
                        slot(footer) {
                            slot(nested) { Text("nested") }
                        }
                    }
                    slot(in_col) { Text("bad context") }
                }
                slot(at_root) { Text("root bad") }
            }
        }
    "#;
    expect(
        bad,
        &[
            ("slot.duplicate", "slot"),
            ("slot.duplicate", "slot(a)"),
            ("element.children", "NoSlots { Text(\"bad default\") }"),
            ("slot.unknown", "header"),
            ("slot.duplicate", "slot(footer) { Text(\"second\") }"),
            ("slot.context", "slot(nested) { Text(\"nested\") }"),
            ("slot.context", "slot(in_col) { Text(\"bad context\") }"),
            ("slot.context", "slot(at_root) { Text(\"root bad\") }"),
        ],
    );

    // Slot content resolves names in the caller, not the callee.
    expect(
        r#"
        component Panel {
            state inner_only: int = 1
            view { Column { slot Text("{inner_only}") } }
        }
        component App {
            view { Panel { Text("{inner_only}") } }
        }
        "#,
        &[("name.undefined", "inner_only")],
    );
}

#[test]
fn site_ordinals_count_per_callee_in_source_order_including_slot_content() {
    let src = r#"
        component Badge {
            prop label: string = ""
            view { Text(label) }
        }
        component Panel {
            view {
                Column {
                    slot(header)
                    slot
                    slot(footer)
                }
            }
        }
        component App {
            view {
                Column {
                    Panel {
                        slot(header) { Badge(label: "h") }
                        Panel {
                            Badge(label: "mid")
                        }
                        slot(footer) { Badge(label: "f") }
                    }
                    Badge(label: "end")
                }
            }
        }
    "#;
    let analysis = valid(src);
    let prog = analysis.program.as_ref().expect("program");
    let app = &prog.components()[2];
    assert_eq!(app.name(), "App");
    let calls: Vec<(&str, usize)> = app
        .nodes()
        .iter()
        .filter_map(|node| match node.kind() {
            ViewNodeKind::Call(call) => {
                Some((prog.component(call.callee()).name(), call.site_ordinal()))
            }
            _ => None,
        })
        .collect();
    // Source order in App:
    // 1. outer Panel -> Panel#0
    // 2. Badge("h") in header -> Badge#0
    // 3. inner Panel in default -> Panel#1
    // 4. Badge("mid") in inner Panel -> Badge#1
    // 5. Badge("f") in footer -> Badge#2
    // 6. Badge("end") after Panel -> Badge#3
    assert_eq!(
        calls,
        vec![
            ("Panel", 0),
            ("Badge", 0),
            ("Panel", 1),
            ("Badge", 1),
            ("Badge", 2),
            ("Badge", 3),
        ]
    );
}
