//! RFC 0006 M3b `option<T>` compiler tests: annotations, nesting depth, recursion, expected types,
//! `none`/`some(...)`, methods, equality, display rules, pattern branches, and descriptors.

use std::path::{Path, PathBuf};

use weft_compiler::program::{TypedExpr, TypedExprKind};
use weft_compiler::{
    analyze_entry, analyze_source, AnalysisOutput, MemoryResolver, ValueType, MAX_TYPE_DEPTH,
};
use weft_syntax::BinOp;

fn found(src: &str) -> Vec<(&'static str, String)> {
    let analysis = analyze_source(src);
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

fn component(preamble: &str, body: &str) -> String {
    format!("{preamble}\ncomponent App {{\n{body}\nview {{ Text(\"x\") }} }}")
}

fn field_init<'a>(analysis: &'a AnalysisOutput, name: &str) -> &'a TypedExpr {
    analysis.program.as_ref().unwrap().components()[0]
        .fields()
        .iter()
        .find(|f| f.name() == name)
        .unwrap()
        .init()
        .unwrap()
}

const TODO: &str = r#"record Todo { id: int, title: string = "untitled", done: bool = false }"#;

#[test]
fn option_annotations_defaults_and_descriptors_work() {
    let analysis = valid(&component(
        &format!(
            "{TODO}\n\
             record Note {{ id: int, ref_todo: option<Todo>, tag: option<string> = none }}\n\
             context current: option<Todo>\n\
             component Consumer {{\n\
                 prop item: option<Todo>\n\
                 inject current\n\
                 view {{ Text(\"ok\") }}\n\
             }}"
        ),
        r#"state a: option<int>
        state b: option<Todo>
        state c: list<option<Todo>> = [none, some(Todo(id: 1))]
        state d: option<list<option<int>>> = some([none, some(2)])
        prop cb: action(option<int>, list<option<Todo>>)
        provide current = some(Todo(id: 9))
        derived note = Note(id: 1, ref_todo: none)"#,
    ));
    let program = analysis.program.as_ref().unwrap();
    let app = &program.components()[1];
    let labels: Vec<String> = app
        .fields()
        .iter()
        .map(|f| program.types().label(f.ty()))
        .collect();
    assert_eq!(
        labels,
        [
            "option<int>",
            "option<Todo>",
            "list<option<Todo>>",
            "option<list<option<int>>>",
            "action(option<int>, list<option<Todo>>)",
            "Note",
        ]
    );
    assert!(matches!(app.fields()[0].ty(), ValueType::Option(_)));
    assert_eq!(app.fields()[0].ty().label(), "option");

    // A component prop of type `option<Todo>` defaults to `none`, even though `Todo` has a
    // required field.
    valid(
        r#"
        record Todo { id: int }
        component Child {
            prop picked: option<Todo>
            view { Text("ok") }
        }
        component App {
            view { Child() }
        }
        "#,
    );

    // A record field of an option type is required unless it declares a default.
    expect(
        &component(
            "record Box { val: option<int>, opt: option<int> = none }",
            "state b = Box()",
        ),
        &[("record.field", "Box")],
    );

    // Type descriptor reaches through `option<...>` and `list<option<...>>`.
    let files = MemoryResolver {
        files: [
            (
                PathBuf::from("app.wf"),
                "import \"./model.wf\" { Todo }\n\
                 component App {\n\
                     state picked: option<Todo> = none\n\
                     state grid: list<option<Todo>> = []\n\
                     view { Text(\"x\") }\n\
                 }"
                .to_string(),
            ),
            (
                PathBuf::from("model.wf"),
                "pub record Todo { id: int, label: option<string> = none }".to_string(),
            ),
        ]
        .into(),
    };
    let graph = analyze_entry(&files, Path::new("app.wf")).unwrap();
    assert!(graph.diagnostics.is_empty());
    let prog = graph.program.unwrap();
    let picked = &prog.components()[0].fields()[0];
    let grid = &prog.components()[0].fields()[1];
    assert_eq!(
        prog.type_descriptor(picked.ty()),
        "option<record model.wf::Todo>;record model.wf::Todo{id:int,label:option<string>}"
    );
    assert_eq!(
        prog.type_descriptor(grid.ty()),
        "list<option<record model.wf::Todo>>;record model.wf::Todo{id:int,label:option<string>}"
    );
}

#[test]
fn option_action_context_and_type_unknown_diagnostics() {
    expect(
        &component(
            "record Bad { f: option<action>, g: option<action(int)> }",
            r#"prop a: option<action>
            state b: option<action(int)>
            prop on_pick: action(int)
            derived c = some(on_pick)"#,
        ),
        &[
            ("action.context", "action"),
            ("action.context", "action(int)"),
            ("action.context", "action"),
            ("action.context", "action(int)"),
            ("action.context", "on_pick"),
        ],
    );
    expect(
        "context bad: option<action>\ncomponent App { view { Text(\"x\") } }",
        &[("action.context", "action")],
    );
    expect(
        &component(
            "",
            r#"state a: option = none
            state b: option<int, int> = none
            state c: option<Missing> = none"#,
        ),
        &[
            ("type.unknown", "option"),
            ("type.unknown", "option<int, int>"),
            ("type.unknown", "Missing"),
        ],
    );
}

fn nested_option(levels: usize) -> String {
    format!("{}int{}", "option<".repeat(levels), ">".repeat(levels))
}

#[test]
fn option_counts_toward_type_depth_and_detects_recursion() {
    // 1. Annotations: 32 levels OK, 33 rejected; mixed list and option levels count together.
    let deepest = nested_option(MAX_TYPE_DEPTH);
    let too_deep = nested_option(MAX_TYPE_DEPTH + 1);
    let mixed_ok = format!("list<{}>", nested_option(MAX_TYPE_DEPTH - 1));
    let mixed_bad = format!("list<{}>", nested_option(MAX_TYPE_DEPTH));
    valid(&component(
        "",
        &format!("state a: {deepest} = none\nstate b: {mixed_ok} = []"),
    ));
    expect(
        &component(
            "",
            &format!("state a: {too_deep} = none\nstate b: {mixed_bad} = []"),
        ),
        &[("type.depth", &too_deep), ("type.depth", &mixed_bad)],
    );

    // 2. Record field depth counts option levels.
    let almost = nested_option(MAX_TYPE_DEPTH - 1);
    valid(&component(
        &format!("record Full {{ x: {almost} = none }}"),
        "state f: Full",
    ));
    expect(
        &component(
            &format!("record Full {{ x: {almost} = none }}\nrecord Over {{ f: option<Full> }}"),
            "state a: option<Full> = none",
        ),
        &[
            ("type.depth", "option<Full>"),
            ("type.depth", "option<Full>"),
        ],
    );

    // 3. Inferred depth through `some(...)` is valid at depth 32 and reports `type.depth` at 33
    //    without cascading.
    let mut fields_ok = String::from("state a0 = some(0)\n");
    for i in 1..MAX_TYPE_DEPTH {
        fields_ok.push_str(&format!("state a{i} = some(a{})\n", i - 1));
    }
    let ok_analysis = valid(&component("", &fields_ok));
    let ok_prog = ok_analysis.program.unwrap();
    let deepest_field = ok_prog.components()[0]
        .fields()
        .iter()
        .find(|f| f.name() == format!("a{}", MAX_TYPE_DEPTH - 1))
        .unwrap();
    assert_eq!(ok_prog.types().depth(deepest_field.ty()), MAX_TYPE_DEPTH);
    assert_eq!(
        ok_prog.types().label(deepest_field.ty()),
        nested_option(MAX_TYPE_DEPTH)
    );

    let mut fields = String::from("state a0 = some(0)\n");
    for i in 1..=MAX_TYPE_DEPTH + 2 {
        fields.push_str(&format!("state a{i} = some(a{})\n", i - 1));
    }
    fields.push_str(&format!(
        "derived check = a{}.is_some()\nderived eq = a{} == a{}",
        MAX_TYPE_DEPTH + 2,
        MAX_TYPE_DEPTH + 1,
        MAX_TYPE_DEPTH
    ));
    let first = format!("some(a{})", MAX_TYPE_DEPTH - 1);
    expect(&component("", &fields), &[("type.depth", &first)]);

    // 4. Recursion through `option<Node>` and mutual recursion through options.
    expect(
        "record Node { next: option<Node> = none }\n\
         record A { b: option<B> }\n\
         record B { a: list<option<A>> }\n\
         component App { view { Text(\"x\") } }",
        &[
            ("type.recursive", "option<Node>"),
            ("type.recursive", "option<B>"),
            ("type.recursive", "list<option<A>>"),
        ],
    );
}

#[test]
fn expected_types_and_type_inference_for_none_some_and_equality() {
    // Valid expected-type positions for `none` and `some(...)`, including `int` -> `float` and `[]`.
    let analysis = valid(
        r#"
        record Box {
            ratio: option<float> = some(7 / 2),
            items: option<list<int>> = some([]),
            nested: option<option<int>> = some(none),
            empty: option<int> = none,
        }
        context ctx: option<float> = some(3)
        component Child {
            prop p: option<float> = none
            prop on_pick: action(option<int>)
            view {
                Button("pick", on_click: { on_pick(none) })
            }
        }
        component App {
            state f: option<float> = some(1)
            state xs: option<list<int>> = some([])
            state o: option<int> = none
            state list_of_opt: list<option<int>> = [none, some(1)]
            derived d_none: option<int> = none
            derived d_eq1 = o == none && none == o
            derived d_eq2 = o != none && none != o
            derived d_eq3 = f == some(2) && some(3) != f
            derived d_eq4 = xs == some([]) && some([]) == xs
            derived d_box = Box().with(ratio: some(4), empty: none)
            derived d_append = list_of_opt.append(none)
            provide ctx = some(5)
            view {
                Column {
                    Child(p: some(6), on_pick: |v| { o = v })
                    Button("reset", on_click: {
                        f = some(7)
                        xs = some([])
                        o = none
                    })
                }
            }
        }
        "#,
    );
    // Verify `some(1)` against `option<float>` wraps `1` in `IntToFloat`.
    let prog = analysis.program.unwrap();
    let app = &prog.components()[1];
    let f_field = app.fields().iter().find(|f| f.name() == "f").unwrap();
    let TypedExprKind::Some(inner) = f_field.init().unwrap().kind() else {
        panic!("expected Some");
    };
    assert!(matches!(inner.kind(), TypedExprKind::IntToFloat(_)));
    assert_eq!(inner.ty(), ValueType::Float);

    // Record default `some(7 / 2)` wraps the whole integer division in `IntToFloat`.
    let ratio_def = prog.types().records()[0].fields()[0].default().unwrap();
    let TypedExprKind::Some(ratio_inner) = ratio_def.kind() else {
        panic!("expected Some");
    };
    let TypedExprKind::IntToFloat(div) = ratio_inner.kind() else {
        panic!("expected IntToFloat");
    };
    assert!(matches!(
        div.kind(),
        TypedExprKind::Binary { op: BinOp::Div, .. }
    ));

    // `none` without an expected type, `none == none`, `some(none)`, `some(1) == none`, and
    // cross-literal comparisons with `[]` in both operand orders -> `type.inference`.
    expect(
        &component(
            "",
            r#"state a = none
            derived b = none == none
            derived c = some(none)
            derived d = some(1) == none
            derived e = [] == some(1)
            derived f = some(1) == []
            derived g = none == []
            derived h = [] == none"#,
        ),
        &[
            ("type.inference", "none"),
            ("type.inference", "none"),
            ("type.inference", "none"),
            ("type.inference", "none"),
            ("type.inference", "none"),
            ("type.inference", "[]"),
            ("type.inference", "[]"),
            ("type.inference", "none"),
            ("type.inference", "[]"),
            ("type.inference", "[]"),
            ("type.inference", "none"),
        ],
    );

    // `some(1) == some(1.0)`, `[1] == some(1)` / `some(1) == [1]`, `option<int> == option<float>`,
    // and ordering -> `type.mismatch`.
    expect(
        &component(
            "",
            r#"state oi: option<int> = some(1)
            state of: option<float> = some(1.0)
            derived a = some(1) == some(1.0)
            derived b = some(1.0) != some(1)
            derived c = [1] == some(1)
            derived d = some(1) == [1]
            derived e = oi == of
            derived f = oi < oi"#,
        ),
        &[
            ("type.mismatch", "some(1) == some(1.0)"),
            ("type.mismatch", "some(1.0) != some(1)"),
            ("type.mismatch", "[1] == some(1)"),
            ("type.mismatch", "some(1) == [1]"),
            ("type.mismatch", "oi == of"),
            ("type.mismatch", "oi < oi"),
        ],
    );

    // `none` and `some(...)` where a non-option is expected -> `type.mismatch` without cascading.
    expect(
        &component(
            "",
            r#"state a: int = none
            state b: int = some(1)
            state c: int = some(none)
            state n: int = 1
            derived d = n == none
            derived e = n == some(1)
            state xs: list<int> = []
            derived f = xs == none"#,
        ),
        &[
            ("type.mismatch", "none"),
            ("type.mismatch", "some(1)"),
            ("type.mismatch", "some(none)"),
            ("type.mismatch", "none"),
            ("type.mismatch", "some(1)"),
            ("type.mismatch", "none"),
        ],
    );

    // Inner mismatch inside `some(...)` when an option type is expected reports on the inner expr.
    expect(
        &component("", "state a: option<int> = some(\"hi\")"),
        &[("type.mismatch", "\"hi\"")],
    );

    // `some` arity and named-argument errors.
    expect(
        &component(
            "",
            r#"state a = some()
            state b = some(1, 2)
            state c = some(x: 1)
            state d: option<int> = some(x: 1, y: 2)"#,
        ),
        &[
            ("call.arity", "some()"),
            ("call.arity", "some(1, 2)"),
            ("element.arity", "x: 1"),
            ("element.arity", "x: 1"),
            ("element.arity", "y: 2"),
            ("call.arity", "some(x: 1, y: 2)"),
        ],
    );
}

#[test]
fn context_default_expected_type_lowers_some_empty_list() {
    let analysis = valid(
        r#"
        context selected: option<list<int>> = some([])
        component App {
            inject selected
            view { Text("ok") }
        }
        "#,
    );
    let program = analysis.program.expect("validated program");
    assert_eq!(program.contexts().len(), 1);
    let ctx = &program.contexts()[0];
    assert_eq!(ctx.name(), "selected");
    assert_eq!(program.types().label(ctx.ty()), "option<list<int>>");
    let default = ctx.default().expect("lowered context default");
    assert_eq!(default.ty(), ctx.ty());
    let TypedExprKind::Some(inner) = default.kind() else {
        panic!("expected TypedExprKind::Some in context default");
    };
    assert_eq!(program.types().label(inner.ty()), "list<int>");
    let TypedExprKind::List(items) = inner.kind() else {
        panic!("expected TypedExprKind::List inside `some([])`");
    };
    assert!(items.is_empty());
}

#[test]
fn option_methods_expected_types_and_diagnostics() {
    let analysis = valid(&component(
        "",
        r#"state oi: option<int> = some(1)
        state of: option<float> = none
        state ol: option<list<int>> = none
        state oo: option<option<int>> = none
        derived a = oi.is_some()
        derived b = oi.is_none()
        derived c = oi.unwrap_or(0)
        derived d = of.unwrap_or(7 / 2)
        derived e = ol.unwrap_or([])
        derived f = oo.unwrap_or(none)"#,
    ));
    let d_init = field_init(&analysis, "d");
    let TypedExprKind::OptionUnwrapOr { default, .. } = d_init.kind() else {
        panic!("expected OptionUnwrapOr");
    };
    assert!(matches!(default.kind(), TypedExprKind::IntToFloat(_)));
    assert_eq!(default.ty(), ValueType::Float);

    expect(
        &component(
            "",
            r#"state o: option<int> = some(1)
            derived a = o.missing()
            derived b = o.is_some(1)
            derived c = o.is_none(1)
            derived d = o.unwrap_or()
            derived e = o.unwrap_or(1, 2)
            derived f = o.unwrap_or(default: 1)
            derived g = o.unwrap_or("bad")"#,
        ),
        &[
            ("call.unknown", "missing"),
            ("call.arity", "is_some"),
            ("call.arity", "is_none"),
            ("call.arity", "unwrap_or"),
            ("call.arity", "unwrap_or"),
            ("element.arity", "default: 1"),
            ("type.mismatch", "\"bad\""),
        ],
    );
}

#[test]
fn option_labels_and_placeholders_are_rejected() {
    expect(
        r#"
        component App {
            state o: option<int> = some(1)
            view {
                Column {
                    Text(o)
                    Button(some(1))
                    Text("{o}")
                }
            }
        }
        "#,
        &[
            ("type.mismatch", "o"),
            ("type.mismatch", "some(1)"),
            ("type.mismatch", "o"),
        ],
    );
}

#[test]
fn pattern_branches_scope_rules_and_diagnostics() {
    // Accepted: pattern name used in text, template, prop, slot content, callback block,
    // nested control flow, and reused in sibling `else if`.
    valid(
        r#"
        record Item { id: int, label: string = "" }
        component Wrapper {
            prop title: string = ""
            prop on_fire: action(int)
            view {
                Column {
                    Text(title)
                    Button("fire", on_click: { on_fire(1) })
                    slot
                }
            }
        }
        component App {
            state a: option<Item> = some(Item(id: 1, label: "first"))
            state b: option<int> = some(2)
            state xs: list<int> = [10, 20]
            state last: int = 0
            view {
                Column {
                    if some(x) = a {
                        Wrapper(title: x.label, on_fire: |delta| { last = x.id + delta }) {
                            Text(x.label)
                            for n in xs key n {
                                Button("hit {n}", on_click: { last = x.id + n })
                            }
                        }
                    } else if some(x) = b {
                        Wrapper(title: "num", on_fire: |delta| { last = x + delta }) {
                            Text("slot {x}")
                        }
                    } else {
                        Text("empty")
                    }
                }
            }
        }
        "#,
    );

    // Rejected: non-option scrutinee, `if some(x) = none`, scrutinee not in branch scope,
    // assigning to pattern name, calling pattern name, out-of-scope in later branch / else.
    expect(
        r#"
        component App {
            state n: int = 1
            state o: option<int> = some(1)
            view {
                Column {
                    if some(x) = n {
                        Text("{x}")
                    }
                    if some(y) = none {
                        Text("{y}")
                    }
                    if some(z) = some(z) {
                        Text("{z}")
                    }
                    if some(v) = o {
                        Button("mut", on_click: {
                            v = 2
                            v()
                        })
                    } else if v > 0 {
                        Text("later")
                    } else {
                        Text("{v}")
                    }
                }
            }
        }
        "#,
        &[
            ("type.mismatch", "n"),
            ("type.inference", "none"),
            ("name.undefined", "z"),
            ("action.immutable", "v"),
            ("call.unknown", "v"),
            ("name.undefined", "v"),
            ("name.undefined", "v"),
        ],
    );

    // Rejected: every `name.duplicate` case for pattern bindings.
    expect(
        r#"
        context theme: int = 0
        component Receiver {
            prop on_pick: action(int)
            view { Text("r") }
        }
        component App {
            state field_name: int = 1
            state o1: option<int> = some(1)
            state o2: option<int> = some(2)
            state xs: list<int> = [1]
            inject theme
            view {
                Column {
                    if some(field_name) = o1 { Text("{field_name}") }
                    if some(theme) = o1 { Text("{theme}") }
                    for item in xs {
                        if some(item) = o1 { Text("{item}") }
                    }
                    if some(outer) = o1 {
                        if some(outer) = o2 { Text("{outer}") }
                        for outer in xs { Text("{outer}") }
                        for elem, outer in xs { Text("{elem}") }
                        Receiver(on_pick: |outer| { field_name = outer })
                    }
                }
            }
        }
        "#,
        &[
            ("name.duplicate", "field_name"),
            ("name.duplicate", "theme"),
            ("name.duplicate", "item"),
            ("name.duplicate", "outer"),
            ("name.duplicate", "outer"),
            ("name.duplicate", "outer"),
            ("name.duplicate", "outer"),
        ],
    );
}
