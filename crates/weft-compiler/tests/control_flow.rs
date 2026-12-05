//! RFC 0007 control-flow compiler tests: `if`/`else`, keyed `for`, loop variable scoping,
//! outlets and providers inside control flow, call ordinals, cycles, style sources, and IR.

use std::path::{Path, PathBuf};

use weft_compiler::program::{ActionStmt, PropArgValue, TemplatePart, TypedExprKind, ViewNodeKind};
use weft_compiler::{
    analyze_entry, analyze_entry_with_style_sources, analyze_source, AnalysisOutput,
    MemoryResolver, StyleProperty, ValueType,
};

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

#[test]
fn control_flow_type_and_key_scope_diagnostics_report_exact_spans() {
    let bad = r#"
        record Item { id: int, name: string, weight: float = 1.0 }
        component App {
            state n: int = 1
            state s: string = "hi"
            state ok: bool = true
            state item: Item = Item(id: 1, name: "a")
            state items: list<Item> = [Item(id: 1, name: "a")]
            view {
                Column {
                    if n { Text("a") }
                    if ok { Text("ok") } else if s { Text("b") }
                    for x in n { Text("c") }
                    for x in item { Text("d") }
                    for x in items key x.weight { Text("e") }
                    for x in items key ok { Text("f") }
                    for x in items key x { Text("g") }
                    for x, idx in items key idx { Text("{idx}") }
                }
            }
        }
    "#;
    expect(
        bad,
        &[
            ("type.mismatch", "n"),
            ("type.mismatch", "s"),
            ("type.mismatch", "n"),
            ("type.mismatch", "item"),
            ("type.mismatch", "x.weight"),
            ("type.mismatch", "ok"),
            ("type.mismatch", "x"),
            ("name.undefined", "idx"),
        ],
    );

    // Valid: list literals infer element type without expected type; `int` and `string` keys work;
    // an enclosing loop's index IS in scope in an inner loop's key; contextual `key` works as
    // loop name and as field name (in separate components so the loop name does not repeat a field).
    let ok = r#"
        record Entry { id: int, tag: string, key: int = 0 }
        component LoopKey {
            state items: list<Entry> = [Entry(id: 1, tag: "a")]
            view {
                Column {
                    for n in [1, 2] key n { Text("{n}") }
                    for f in [1, 2.5] { Text("{f}") }
                    for key, outer_i in items key key.tag {
                        for inner in [10, 20] key outer_i {
                            Text("{outer_i}: {inner}")
                        }
                    }
                }
            }
        }
        component FieldKey {
            state key: list<Entry> = [Entry(id: 1, tag: "a")]
            view {
                for item in key key item.id {
                    Text(item.tag)
                }
            }
        }
    "#;
    let analysis = valid(ok);
    let prog = analysis.program.as_ref().expect("program");
    let app = &prog.components()[0];
    assert_eq!(app.loop_vars().len(), 5);
    assert_eq!(app.loop_vars()[0].ty(), ValueType::Int);
    assert_eq!(app.loop_vars()[1].ty(), ValueType::Float);
    assert_eq!(prog.types().label(app.loop_vars()[2].ty()), "Entry");
    assert_eq!(app.loop_vars()[3].ty(), ValueType::Int);
    assert_eq!(app.loop_vars()[4].ty(), ValueType::Int);
    assert_eq!(prog.components()[1].loop_vars().len(), 1);

    // Empty list literal in `for` produces `type.inference` and does not cascade.
    expect(
        r#"
        component App {
            view {
                for x in [] key x.id { Text(x) }
            }
        }
        "#,
        &[("type.inference", "[]")],
    );
}

#[test]
fn loop_name_duplicates_immutability_and_no_cascade_rules() {
    // 1. `for x, x`, loop name repeating a field, loop name repeating enclosing loop name,
    //    callback parameter repeating a loop name, and assignments to loop names in `on_click`
    //    and callback blocks.
    let bad = r#"
        component Child {
            prop on_pick: action(int)
            view { Button("go", on_click: { on_pick(1) }) }
        }
        component App {
            prop title: string = "a"
            state count: int = 0
            derived doubled = count * 2
            state nums: list<int> = [1, 2]
            view {
                Column {
                    for x, x in nums {
                        Text("{x}")
                    }
                    for count in nums {
                        Text("{count}")
                    }
                    for a, title in nums {
                        Text(title)
                    }
                    for a, doubled in nums {
                        Text("{doubled}")
                    }
                    for outer, oi in nums {
                        for outer, oi in nums {
                            Text("{outer} {oi}")
                        }
                    }
                    for item, idx in nums {
                        Child(on_pick: |item| { count = item })
                        Child(on_pick: |idx| { count = idx })
                        Button("mut1", on_click: {
                            item = 1
                            idx = 2
                        })
                        Child(on_pick: |v| {
                            item = v
                            idx = v
                            item()
                        })
                    }
                }
            }
        }
    "#;
    expect(
        bad,
        &[
            ("name.duplicate", "x"),
            ("name.duplicate", "count"),
            ("name.duplicate", "title"),
            ("name.duplicate", "doubled"),
            ("name.duplicate", "outer"),
            ("name.duplicate", "oi"),
            ("name.duplicate", "item"),
            ("name.duplicate", "idx"),
            ("action.immutable", "item"),
            ("action.immutable", "idx"),
            ("action.immutable", "item"),
            ("action.immutable", "idx"),
            ("call.unknown", "item"),
        ],
    );

    // 2. No cascade from failed condition, failed list (undefined, wrong type, empty literal),
    //    failed key, or syntax-error headers.
    expect(
        r#"
        component App {
            state x: int = 0
            state nums: list<int> = [1, 2]
            view {
                Column {
                    if missing_cond { Text("a") }
                    if 1 + "bad" { Text("b") }
                    for it in missing_list key it.id {
                        Text(it)
                        Text("{it}")
                        Button("go", on_click: { x = it.score })
                    }
                    for it in 42 key it.id {
                        Text(it)
                        for sub in it {
                            Text(sub)
                        }
                    }
                    for it in nums key missing_key {
                        Text("{it}")
                    }
                }
            }
        }
        "#,
        &[
            ("name.undefined", "missing_cond"),
            ("type.mismatch", "1 + \"bad\""),
            ("name.undefined", "missing_list"),
            ("type.mismatch", "42"),
            ("name.undefined", "missing_key"),
        ],
    );

    // 3. Repeating loop name is NOT bound again: uses resolve to the earlier binding, so
    //    `state x: string` stays `string` inside `for x in nums` (list<int>) with no cascade.
    expect(
        r#"
        component App {
            state x: string = "keep"
            state nums: list<int> = [1, 2]
            view {
                for x in nums key x {
                    Text(x)
                }
            }
        }
        "#,
        &[("name.duplicate", "x")],
    );

    // 4. Loop names are out of scope after the `for` body, in field initializers, and in modifiers.
    expect(
        r#"
        component App {
            state bad_init: int = item
            state nums: list<int> = [1, 2]
            view {
                Column {
                    for item in nums {
                        Text("{item}").padding(item)
                    }
                    Text("{item}")
                }
            }
        }
        "#,
        &[
            ("name.undefined", "item"),
            ("style.signature", ".padding(item)"),
            ("name.undefined", "item"),
        ],
    );
}

#[test]
fn loop_names_lower_in_every_body_position_and_separate_sibling_loops() {
    let src = r#"
        record Todo { id: int, title: string, pad: int = 4 }
        record Group { id: int, label: string, todos: list<Todo> = [] }
        component Panel {
            prop title: string
            prop weight: float = 1.0
            prop on_select: action(int)
            view {
                Column {
                    Text(title)
                    slot
                    slot(footer)
                    Button("Sel", on_click: { on_select(1) })
                }
            }
        }
        component App {
            prop on_outer: action(int)
            state groups: list<Group> = []
            state picked: int = 0
            state note: string = ""
            view {
                Column {
                    for group, gi in groups key group.id {
                        for item, ii in group.todos key item.id {
                            if item.id > 0 {
                                Panel(
                                    title: item.title,
                                    weight: ii,
                                    on_select: |delta| {
                                        picked = group.id + item.id + gi + ii + delta
                                        note = "{gi}-{ii}"
                                        on_outer(item.id)
                                    }
                                ) {
                                    Column(gap: ii, padding: item.pad) {
                                        Text(group.label)
                                        Text(item.title)
                                        Text("{gi}:{ii}")
                                        Button("Click", on_click: {
                                            picked = item.id + gi
                                            note = "{ii}"
                                        })
                                    }
                                    slot(footer) {
                                        Text(item.title)
                                        Text("{gi}")
                                    }
                                }
                            } else {
                                Text(group.label)
                            }
                        }
                    }
                    for group in groups {
                        Text(group.label)
                    }
                }
            }
        }
    "#;
    let analysis = valid(src);
    let prog = analysis.program.as_ref().expect("program");
    let app = &prog.components()[1];
    assert_eq!(app.name(), "App");

    // Five distinct loop variables: outer (group, gi), inner (item, ii), sibling (group).
    assert_eq!(app.loop_vars().len(), 5);
    assert_eq!(app.loop_vars()[0].name(), "group");
    assert_eq!(prog.types().label(app.loop_vars()[0].ty()), "Group");
    assert_eq!(app.loop_vars()[1].name(), "gi");
    assert_eq!(app.loop_vars()[1].ty(), ValueType::Int);
    assert_eq!(app.loop_vars()[2].name(), "item");
    assert_eq!(prog.types().label(app.loop_vars()[2].ty()), "Todo");
    assert_eq!(app.loop_vars()[3].name(), "ii");
    assert_eq!(app.loop_vars()[3].ty(), ValueType::Int);
    assert_eq!(app.loop_vars()[4].name(), "group");
    assert_eq!(prog.types().label(app.loop_vars()[4].ty()), "Group");
    assert_ne!(app.loop_vars()[0].id(), app.loop_vars()[4].id());

    let col = app.node(app.view_roots()[0]).as_element().expect("Column");
    let outer_for = app.node(col.children()[0]).as_for().expect("outer for");
    assert_eq!(outer_for.item(), app.loop_vars()[0].id());
    assert_eq!(outer_for.index(), Some(app.loop_vars()[1].id()));
    assert!(outer_for.key().is_some());

    let inner_for = app.node(outer_for.body()[0]).as_for().expect("inner for");
    assert_eq!(inner_for.item(), app.loop_vars()[2].id());
    assert_eq!(inner_for.index(), Some(app.loop_vars()[3].id()));
    assert!(matches!(
        inner_for.list().kind(),
        TypedExprKind::FieldGet { target, .. }
            if matches!(target.kind(), TypedExprKind::LoopRead(id) if *id == app.loop_vars()[0].id())
    ));

    let if_node = app.node(inner_for.body()[0]).as_if().expect("if node");
    assert_eq!(if_node.branches().len(), 1);
    assert_eq!(if_node.else_nodes().len(), 1);

    // Check `weight: ii` coerced `LoopRead(ii)` with `IntToFloat`.
    let panel_call = app
        .node(if_node.branches()[0].nodes()[0])
        .as_call()
        .expect("Panel call");
    let PropArgValue::Expr(weight_expr) = panel_call.args()[1].value() else {
        panic!("expected weight expr");
    };
    assert_eq!(weight_expr.ty(), ValueType::Float);
    let TypedExprKind::IntToFloat(inner_ii) = weight_expr.kind() else {
        panic!("expected IntToFloat around LoopRead");
    };
    assert!(matches!(
        inner_ii.kind(),
        TypedExprKind::LoopRead(id) if *id == app.loop_vars()[3].id()
    ));

    // Check callback action template uses `TemplatePart::Loop`.
    let PropArgValue::Action(cb_action_id) = panel_call.args()[2].value() else {
        panic!("expected callback action");
    };
    let cb_action = app.action(*cb_action_id);
    let ActionStmt::Assign(note_assign) = &cb_action.statements()[1] else {
        panic!("expected note assign");
    };
    let TypedExprKind::Template(parts) = note_assign.value().kind() else {
        panic!("expected template");
    };
    assert!(matches!(
        parts[0],
        TemplatePart::Loop { var, .. } if var == app.loop_vars()[1].id()
    ));
    assert!(matches!(
        parts[2],
        TemplatePart::Loop { var, .. } if var == app.loop_vars()[3].id()
    ));

    // Check sibling `for` uses `l4`.
    let sibling_for = app.node(col.children()[1]).as_for().expect("sibling for");
    assert_eq!(sibling_for.item(), app.loop_vars()[4].id());
    assert_eq!(sibling_for.index(), None);
    assert!(sibling_for.key().is_none());
}

#[test]
fn outlets_and_providers_follow_control_flow_context_and_duplicate_rules() {
    // 1. Valid: outlet inside an `if` branch (default and named), and caller passes content.
    valid(
        r#"
        component ConditionalSlot {
            prop show: bool = true
            view {
                Column {
                    if show {
                        slot
                    } else {
                        Text("fallback")
                    }
                    if show {
                        slot(footer)
                    }
                }
            }
        }
        component App {
            view {
                ConditionalSlot {
                    Text("body")
                    slot(footer) { Text("foot") }
                }
            }
        }
        "#,
    );

    // 2. Outlet inside `for` body (direct + forwarding default + forwarding named):
    //    - reports `slot.context` at each outlet;
    //    - does NOT count toward `slot.duplicate` even when another outlet for the same name
    //      appears before or after the `for`;
    //    - callers still see the slots as declared (so no `element.children` or `slot.unknown`).
    let bad_for_outlets = r#"
        component Wrapper {
            view {
                Column {
                    slot
                    slot(footer)
                }
            }
        }
        component DirectInFor {
            state xs: list<int> = [1]
            view {
                Column {
                    for x in xs {
                        slot
                        slot(footer)
                    }
                }
            }
        }
        component ForwardInFor {
            state xs: list<int> = [1]
            view {
                Column {
                    for x in xs {
                        Wrapper {
                            slot
                            slot(footer) {
                                slot(footer)
                            }
                        }
                    }
                }
            }
        }
        component BeforeAndAfterFor {
            state xs: list<int> = [1]
            view {
                Column {
                    slot
                    for x in xs {
                        slot
                        slot(extra)
                    }
                    slot(extra)
                }
            }
        }
        component Caller {
            view {
                Column {
                    DirectInFor {
                        Text("ok")
                        slot(footer) { Text("ok") }
                    }
                    ForwardInFor {
                        Text("ok")
                        slot(footer) { Text("ok") }
                    }
                }
            }
        }
    "#;
    expect(
        bad_for_outlets,
        &[
            ("slot.context", "slot"),
            ("slot.context", "slot(footer)"),
            ("slot.context", "slot"),
            ("slot.context", "slot(footer)"),
            ("slot.context", "slot"),
            ("slot.context", "slot(extra)"),
        ],
    );

    // 3. Outlets for one name in two `if` branches -> `slot.duplicate` at the second outlet.
    let dup_if_outlets = r#"
        component DupBranch {
            state a: bool = true
            state b: bool = false
            view {
                Column {
                    if a {
                        slot
                    } else {
                        slot
                    }
                    if a {
                        slot(footer)
                    } else if b {
                        slot(footer)
                    }
                }
            }
        }
    "#;
    expect(
        dup_if_outlets,
        &[
            ("slot.duplicate", "slot"),
            ("slot.duplicate", "slot(footer)"),
        ],
    );

    // 4. Provider inside `if` and inside `for` within a component invocation's child block
    //    -> `slot.context` at the provider.
    let provider_in_cf = r#"
        component Panel {
            view {
                Column {
                    slot
                    slot(footer)
                }
            }
        }
        component App {
            state ok: bool = true
            state xs: list<int> = [1]
            view {
                Panel {
                    if ok {
                        slot(footer) { Text("in-if") }
                    }
                    for x in xs {
                        slot(footer) { Text("in-for") }
                    }
                }
            }
        }
    "#;
    expect(
        provider_in_cf,
        &[
            ("slot.context", "slot(footer) { Text(\"in-if\") }"),
            ("slot.context", "slot(footer) { Text(\"in-for\") }"),
        ],
    );
}

#[test]
fn call_ordinals_cycles_imports_and_style_sources_cover_control_flow() {
    // 1. Ordinals across branches, loop bodies and slot content:
    //    `if c { C() } else { C() }` followed by `for x in xs { C() }` gives ordinals 0, 1 and 2,
    //    and a call inside slot content inside `if` gets ordinal 3.
    let ord_src = r#"
        component C { view { Column { slot } } }
        component App {
            state c: bool = true
            state xs: list<int> = [1, 2]
            view {
                Column {
                    if c {
                        C()
                    } else {
                        C()
                    }
                    for x in xs {
                        C {
                            if c { C() }
                        }
                    }
                }
            }
        }
    "#;
    let analysis = valid(ord_src);
    let prog = analysis.program.as_ref().expect("program");
    let app = &prog.components()[1];
    let ordinals: Vec<usize> = app
        .nodes()
        .iter()
        .filter_map(|n| n.as_call().map(|call| call.site_ordinal()))
        .collect();
    assert_eq!(ordinals, vec![0, 1, 2, 3]);

    // 2. `component.cycle` for self-call inside `if` and inside `for`.
    expect(
        r#"
        component SelfIf {
            state c: bool = false
            view { if c { SelfIf() } }
        }
        component SelfFor {
            state xs: list<int> = []
            view { for x in xs { SelfFor() } }
        }
        "#,
        &[
            ("component.cycle", "SelfIf"),
            ("component.cycle", "SelfFor"),
        ],
    );

    // 3. Imported component called only inside `if` / `for` is included and remapped, and
    //    style sources are collected for elements inside branches and loop bodies.
    let styles_src = concat!(
        "pub style branch_bg { bg: #112233 }\n",
        "pub style loop_bg { bg: #445566 }\n",
    );
    let leaf_src = "pub component Leaf { view { Text(\"leaf\") } }\n";
    let app_src = concat!(
        "import \"./styles.wf\" { branch_bg, loop_bg }\n",
        "import \"./leaf.wf\" { Leaf }\n",
        "component App {\n",
        "    state a: bool = true\n",
        "    state b: bool = false\n",
        "    state xs: list<int> = [1]\n",
        "    view {\n",
        "        Column {\n",
        "            if a {\n",
        "                Text(\"then\").use(branch_bg)\n",
        "            } else if b {\n",
        "                Text(\"elif\").bg(#778899)\n",
        "            } else {\n",
        "                Leaf()\n",
        "            }\n",
        "            for x in xs {\n",
        "                Text(\"{x}\").use(loop_bg)\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let resolver = files(&[
        ("app.wf", app_src),
        ("styles.wf", styles_src),
        ("leaf.wf", leaf_src),
    ]);
    let (analysis, sources) = analyze_entry_with_style_sources(
        &resolver,
        Path::new("app.wf"),
        StyleProperty::parse("bg").unwrap(),
    )
    .expect("analyze with style sources");
    assert!(analysis.diagnostics.is_empty());
    let prog = analysis.program.as_ref().expect("program");
    assert_eq!(prog.components().len(), 2);
    assert_eq!(prog.components()[1].name(), "Leaf");

    let app = &prog.components()[0];
    let mut matched = 0usize;
    for node in app.nodes() {
        let ViewNodeKind::Element(_) = node.kind() else {
            continue;
        };
        let snippet = &app_src[node.span().start..node.span().end];
        if snippet == "Text(\"then\").use(branch_bg)" {
            let src = sources
                .get(Path::new("app.wf"), node.span())
                .expect("then style source");
            assert_eq!(src.kind, "definition");
            assert_eq!(src.definition.as_deref(), Some("branch_bg"));
            assert_eq!(src.file.as_ref(), Path::new("styles.wf"));
            assert_eq!(&styles_src[src.span.start..src.span.end], "bg: #112233");
            matched += 1;
        } else if snippet == "Text(\"elif\").bg(#778899)" {
            let src = sources
                .get(Path::new("app.wf"), node.span())
                .expect("elif style source");
            assert_eq!(src.kind, "modifier");
            assert_eq!(src.definition, None);
            assert_eq!(src.file.as_ref(), Path::new("app.wf"));
            assert_eq!(&app_src[src.span.start..src.span.end], ".bg(#778899)");
            matched += 1;
        } else if snippet == "Text(\"{x}\").use(loop_bg)" {
            let src = sources
                .get(Path::new("app.wf"), node.span())
                .expect("loop style source");
            assert_eq!(src.kind, "definition");
            assert_eq!(src.definition.as_deref(), Some("loop_bg"));
            assert_eq!(src.file.as_ref(), Path::new("styles.wf"));
            assert_eq!(&styles_src[src.span.start..src.span.end], "bg: #445566");
            matched += 1;
        }
    }
    assert_eq!(matched, 3);

    // Confirm `analyze_entry` without style sources matches the same validated program.
    let plain = analyze_entry(&resolver, Path::new("app.wf")).expect("analyze entry");
    assert_eq!(plain.program, analysis.program);
}

#[test]
fn long_else_if_chain_compiles_without_depth_error_or_recursion() {
    let mut src =
        String::from("component Chain { state n: int = 0 view { if n == 0 { Text(\"0\") }");
    for i in 1..10_000 {
        src.push_str(&format!(" else if n == {i} {{ Text(\"{i}\") }}"));
    }
    src.push_str(" else { Text(\"other\") } } }");

    let analysis = valid(&src);
    let prog = analysis.program.as_ref().expect("program");
    let comp = &prog.components()[0];
    let if_node = comp.node(comp.view_roots()[0]).as_if().expect("IfViewNode");
    assert_eq!(if_node.branches().len(), 10_000);
    assert_eq!(if_node.else_nodes().len(), 1);
}
