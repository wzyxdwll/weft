//! Records, lists and the type syntax of RFC 0006: every diagnostic the RFC introduces or
//! extends, accepted and rejected, with its span.

use std::path::{Path, PathBuf};

use weft_compiler::program::{TypedExpr, TypedExprKind};
use weft_compiler::{
    analyze_entry, analyze_source, AnalysisOutput, MemoryResolver, ValueType, MAX_TYPE_DEPTH,
};
use weft_syntax::BinOp;

/// Every diagnostic of `src` as `(code, source text of its span)`, in report order.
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

/// A component around `fields`, with `records` declared before it.
fn component(records: &str, fields: &str) -> String {
    format!("{records}\ncomponent App {{\n{fields}\nview {{ Text(\"x\") }} }}")
}

fn valid(src: &str) -> AnalysisOutput {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.is_empty(), "unexpected {codes:?} in: {src}");
    assert!(analysis.program.is_some());
    analysis
}

fn files(items: &[(&str, &str)]) -> MemoryResolver {
    MemoryResolver {
        files: items
            .iter()
            .map(|(path, src)| (PathBuf::from(path), (*src).to_string()))
            .collect(),
    }
}

/// Diagnostics of a module graph as `(code, file, source text of the span)`.
fn found_in_graph(items: &[(&str, &str)]) -> Vec<(&'static str, String, String)> {
    let analysis = analyze_entry(&files(items), Path::new(items[0].0)).unwrap();
    assert_eq!(analysis.program.is_some(), analysis.diagnostics.is_empty());
    analysis
        .diagnostics
        .iter()
        .map(|d| {
            let file = d.file.as_deref().expect("graph diagnostics name a file");
            let name = file.to_string_lossy().replace('\\', "/");
            let src = items
                .iter()
                .find(|(path, _)| *path == name)
                .expect("known file")
                .1;
            (d.code, name, src[d.span.start..d.span.end].to_string())
        })
        .collect()
}

const TODO: &str = r#"record Todo { id: int, title: string = "untitled", done: bool = false }"#;

#[test]
fn a_program_with_records_and_lists_is_valid() {
    valid(
        r#"
        pub record Tag { name: string, weight: float = 1 }
        record Todo {
            id: int,
            title: string = "untitled"
            tags: list<Tag> = [Tag(name: "new"), Tag(name: "x", weight: 2.5),],
            done: bool = !true || 1 >= 2,
        }
        record Empty {}
        component App {
            prop seed: Todo = Todo(id: 0)
            prop empty: Empty
            state todos: list<Todo> = []
            state matrix: list<list<float>>= [[1, 2.5], []]
            state selected = Todo(title: "Milk", id: 1,)
            derived count: int = todos.len()
            derived first_tag = selected.tags.append(Tag(name: "t")).len()
            derived weight = -selected.with(done: true).tags.remove_at(0).len()
            derived same = selected == seed && todos != [seed] && empty == Empty()
            view {
                Column {
                    Text("{count} {first_tag} {weight} {same}")
                    Text(selected.title)
                    Button("add", on_click: {
                        todos = todos.append(selected.with(id: count))
                        todos = todos.set_at(0, seed)
                        matrix = matrix.append([count])
                        selected = Todo(id: todos.len(), tags: [])
                    })
                }
            }
        }
        "#,
    );
}

#[test]
fn record_field_reports_unknown_and_missing_fields() {
    let src = component(
        TODO,
        r#"state t = Todo(id: 1)
        derived a = Todo(title: "x")
        derived b = Todo(id: 1, color: 2)
        derived c = t.color
        derived d = t.with(color: 1)
        derived e = t.id.digits
        derived f = [t].len"#,
    );
    expect(
        &src,
        &[
            ("record.field", "Todo"),
            ("record.field", "color"),
            ("record.field", "color"),
            ("record.field", "color"),
            ("record.field", "digits"),
            ("record.field", "len"),
        ],
    );
    // Arguments come in any order, and fields with a default may be omitted.
    valid(&component(
        TODO,
        r#"state a = Todo(done: true, id: 1)
        state b = Todo(id: 2).with()
        derived c = a.with(title: "t", done: false).title"#,
    ));
    // A repeated field is `argument.duplicate`, also in `with`.
    expect(
        &component(
            TODO,
            "state a = Todo(id: 1, id: 2)\nderived b = a.with(done: true, done: false)",
        ),
        &[
            ("argument.duplicate", "id: 2"),
            ("argument.duplicate", "done: false"),
        ],
    );
    // A record's own fields have unique names.
    expect(
        "record Twice { a: int, b: int, a: string }\ncomponent App { view { Text(\"x\") } }",
        &[("name.duplicate", "a")],
    );
}

#[test]
fn type_recursive_reports_each_record_of_a_type_cycle_once() {
    // Never used: the check applies to every declaration.
    expect(
        "record Tree { value: int, children: list<Tree> }\n\
         record A { b: B }\nrecord B { c: list<list<C>> }\nrecord C { a: A, other: A }\n\
         record Leaf { a: A }\n\
         component App { view { Text(\"x\") } }",
        &[
            ("type.recursive", "list<Tree>"),
            ("type.recursive", "B"),
            ("type.recursive", "list<list<C>>"),
            ("type.recursive", "A"),
        ],
    );
    // A use of a recursive record adds nothing.
    expect(
        &component(
            "record Node { next: Node }",
            "state n: list<Node> = []\nderived m = Node(next: 1)\nderived k = n.len()",
        ),
        &[("type.recursive", "Node")],
    );
    // Records may refer to one another in any order as long as no record contains itself.
    valid(&component(
        "record Outer { inner: list<Inner>, name: string }\nrecord Inner { n: int = 0 }",
        "state o = Outer(inner: [Inner()], name: \"x\")",
    ));
}

#[test]
fn type_recursive_reports_each_record_of_a_default_cycle_once() {
    expect(
        "record R { b: bool = R() == R() }\ncomponent App { view { Text(\"x\") } }",
        &[("type.recursive", "R() == R()")],
    );
    // The dependency exists even when the construction passes every field.
    expect(
        "record P { n: int = 1, m: int = P(n: 1, m: 2).n }\ncomponent App { view { Text(\"x\") } }",
        &[("type.recursive", "P(n: 1, m: 2).n")],
    );
    expect(
        "record A { x: int = [B()].len() }\nrecord B { y: int = 0, z: bool = A() == A() }\n\
         record User { a: A = A() }\ncomponent App { view { Text(\"x\") } }",
        &[
            ("type.recursive", "[B()].len()"),
            ("type.recursive", "A() == A()"),
        ],
    );
    // A type dependency in one direction and a default dependency in the other are no cycle,
    // and neither is a chain of defaults.
    valid(&component(
        "record Shelf { books: list<Book> = [] }\n\
         record Book { empty: bool = Shelf() == Shelf() }\n\
         record Third { book: Book = Book(), shelf: Shelf = Shelf(books: [Book()]) }",
        "state t: Third",
    ));
}

#[test]
fn type_inference_reports_an_empty_list_without_an_expected_type() {
    expect(
        &component(
            "",
            "state a = []\nstate b = [[]]\nderived c = [].len()\nderived d = [[1], []]",
        ),
        &[
            ("type.inference", "[]"),
            ("type.inference", "[]"),
            ("type.inference", "[]"),
            ("type.inference", "[]"),
        ],
    );
    valid(&component(
        "",
        "state a: list<int> = []\nstate b: list<list<int>> = [[]]\nstate c: list<list<int>> = [[1], []]",
    ));
    // An unresolved annotation is the only error: the literal reports nothing more.
    expect(
        &component("", "state a: list<Missing> = []\nstate b: Missing = [[]]"),
        &[("type.unknown", "Missing"), ("type.unknown", "Missing")],
    );
    // A list literal never has a non-list type.
    expect(
        &component(TODO, "state n: int = []\nstate t: Todo = [1]"),
        &[("type.mismatch", "[]"), ("type.mismatch", "[1]")],
    );
    // Without an expected type, `int` and `float` elements become `float` and nothing else mixes.
    expect(
        &component(
            "",
            "state ok = [1, 2.5]\nstate bad = [1, \"a\"]\nstate lists = [[1], [1.5]]",
        ),
        &[("type.mismatch", "\"a\""), ("type.mismatch", "[1.5]")],
    );
}

fn nested_list(levels: usize) -> String {
    format!("{}int{}", "list<".repeat(levels), ">".repeat(levels))
}

#[test]
fn type_depth_reports_annotations_and_record_declarations() {
    let deepest = nested_list(MAX_TYPE_DEPTH);
    let too_deep = nested_list(MAX_TYPE_DEPTH + 1);
    valid(&component("", &format!("state a: {deepest} = []")));
    expect(
        &component(
            "",
            &format!("state a: {too_deep} = []\nderived n = a.len()"),
        ),
        &[("type.depth", &too_deep)],
    );
    expect(
        &component(
            "",
            &format!("prop p: action(int, {too_deep})\nprop q: action({deepest})"),
        ),
        &[("type.depth", &format!("action(int, {too_deep})"))],
    );

    // A record is one level deeper than its deepest field.
    let almost = nested_list(MAX_TYPE_DEPTH - 1);
    valid(&component(
        &format!("record Full {{ x: {almost} }}"),
        "state f: Full = Full(x: [])",
    ));
    expect(
        &component(
            &format!(
                "record Full {{ x: {almost} }}\nrecord Over {{ full: Full, n: int }}\n\
                 record Beyond {{ over: Over }}\nrecord Field {{ x: {too_deep} }}"
            ),
            "state a: list<Full> = []\nstate b: list<Over> = []\nstate c: Beyond = Beyond()\n\
             state d = Field(x: [])",
        ),
        &[
            ("type.depth", "Over"),
            ("type.depth", &too_deep),
            ("type.depth", "list<Full>"),
        ],
    );
}

#[test]
fn type_depth_reports_the_first_inferred_type_that_is_too_deep_without_cascading() {
    let mut fields = String::from("state a0 = [0]\n");
    for i in 1..=MAX_TYPE_DEPTH + 3 {
        fields.push_str(&format!("state a{i} = [a{}]\n", i - 1));
    }
    fields.push_str(&format!(
        "derived n = a{}.len()\nderived same = a{} == a{}",
        MAX_TYPE_DEPTH + 3,
        MAX_TYPE_DEPTH + 2,
        MAX_TYPE_DEPTH + 1
    ));
    // `a0` has 1 level, so `a31` has 32 and `[a31]` is the first expression with 33.
    let first = format!("[a{}]", MAX_TYPE_DEPTH - 1);
    expect(&component("", &fields), &[("type.depth", &first)]);

    let mut fields = String::from("state a0 = [0]\n");
    for i in 1..MAX_TYPE_DEPTH {
        fields.push_str(&format!("state a{i} = [a{}]\n", i - 1));
    }
    let analysis = valid(&component("", &fields));
    let program = analysis.program.unwrap();
    let field = program.components()[0]
        .fields()
        .iter()
        .find(|f| f.name() == format!("a{}", MAX_TYPE_DEPTH - 1))
        .unwrap();
    assert_eq!(program.types().depth(field.ty()), MAX_TYPE_DEPTH);
    assert_eq!(
        program.types().label(field.ty()),
        nested_list(MAX_TYPE_DEPTH)
    );
}

#[test]
fn call_unknown_and_call_arity_report_the_method_name() {
    let src = component(
        TODO,
        r#"state xs = [1]
        state t = Todo(id: 1)
        derived a = xs.push(2)
        derived b = t.update(id: 2)
        derived c = t.id.abs()
        derived d = xs.len(1)
        derived e = xs.append()
        derived f = xs.remove_at(0, 1)
        derived g = xs.set_at(0)
        derived h = "s".len()"#,
    );
    expect(
        &src,
        &[
            ("call.unknown", "push"),
            ("call.unknown", "update"),
            ("call.unknown", "abs"),
            ("call.arity", "len"),
            ("call.arity", "append"),
            ("call.arity", "remove_at"),
            ("call.arity", "set_at"),
            ("call.unknown", "len"),
        ],
    );
    // A call with the wrong argument count still has its result type, so its uses are checked
    // and report nothing more when they fit.
    expect(
        &component(
            "",
            "state xs = [1]\nderived a: int = xs.len(1) + 1\nderived b = xs.append() == xs",
        ),
        &[("call.arity", "len"), ("call.arity", "append")],
    );
    expect(
        &component("", "state xs = [1]\nderived a: string = xs.len(1)"),
        &[
            ("call.arity", "len"),
            ("type.mismatch", "derived a: string = xs.len(1)"),
        ],
    );
    valid(&component(
        "",
        "state xs = [1]\nderived a = xs.len() + xs.append(2).remove_at(0).set_at(0, 3).len()",
    ));
}

#[test]
fn element_arity_reports_the_wrong_argument_form() {
    let src = component(
        TODO,
        r#"state xs = [1]
        state t = Todo(id: 1)
        derived a = Todo(1)
        derived b = t.with(true)
        derived c = xs.append(item: 2)
        derived d = xs.set_at(index: 0, 3)"#,
    );
    expect(
        &src,
        &[
            ("element.arity", "1"),
            ("record.field", "Todo"),
            ("element.arity", "true"),
            ("element.arity", "item: 2"),
            ("element.arity", "index: 0"),
        ],
    );
}

#[test]
fn action_context_reports_action_types_outside_a_prop_type() {
    let src = component(
        "record Handler { run: action, runs: list<action(int)> }",
        r#"state a: action
        derived b: action(int) = 1
        prop c: list<action>
        prop d: action(action(int), string)
        state e: list<list<action>> = []"#,
    );
    expect(
        &src,
        &[
            ("action.context", "action"),
            ("action.context", "action(int)"),
            ("action.context", "action"),
            ("action.context", "action(int)"),
            ("action.context", "action"),
            ("action.context", "action(int)"),
            ("action.context", "action"),
        ],
    );
    let analysis = valid(&component(
        TODO,
        "prop on_done: action\nprop on_pick: action(int, list<Todo>,)\nprop on_none: action()",
    ));
    let program = analysis.program.unwrap();
    let labels: Vec<String> = program.components()[0]
        .fields()
        .iter()
        .map(|f| program.types().label(f.ty()))
        .collect();
    assert_eq!(labels, ["action", "action(int, list<Todo>)", "action"]);
    assert!(matches!(
        program.components()[0].fields()[1].ty(),
        ValueType::Action(_)
    ));
}

#[test]
fn action_context_reports_callbacks_used_as_values() {
    let src = component(
        "",
        r#"prop on_pick: action(int)
        prop with_default: action = { }
        state stored = on_pick
        derived called = on_pick(1)
        derived listed = [on_pick]
        derived compared = on_pick == on_pick"#,
    );
    expect(
        &src,
        &[
            ("action.context", "{ }"),
            ("action.context", "on_pick"),
            ("action.context", "on_pick"),
            ("action.context", "on_pick"),
            ("action.context", "on_pick"),
            ("action.context", "on_pick"),
        ],
    );
    // In expression position `Name(...)` constructs a record; any other name is undefined.
    expect(
        &component(
            "",
            "state n = 1\nderived a = n(1)\nderived b = Missing(x: nope)",
        ),
        &[
            ("name.undefined", "n"),
            ("name.undefined", "Missing"),
            ("name.undefined", "nope"),
        ],
    );
}

#[test]
fn name_duplicate_covers_the_namespace_that_components_records_and_styles_share() {
    expect(
        "record Item { n: int }\ncomponent Item { view { Text(\"x\") } }\nstyle Item {}\n\
         record Item { m: int }\nstyle card {}\nrecord card { n: int }\n\
         component Page { view { Text(\"x\") } }\nstyle Page {}",
        &[
            ("name.duplicate", "component Item { view { Text(\"x\") } }"),
            ("name.duplicate", "style Item {}"),
            ("name.duplicate", "Item"),
            ("name.duplicate", "card"),
            ("name.duplicate", "style Page {}"),
        ],
    );
    // A record cannot take the name of a built-in type. Those names are not reserved words.
    for name in ["int", "float", "string", "bool", "list", "option", "action"] {
        expect(
            &format!("record {name} {{ n: int }}\ncomponent App {{ view {{ Text(\"x\") }} }}"),
            &[("name.duplicate", name)],
        );
        valid(&format!(
            "style {name} {{}}\ncomponent App {{ state {name} = 1 view {{ Text(\"{{{name}}}\").use({name}) }} }}"
        ));
    }
    // Two styles keep `style.duplicate`, and two components keep one `name.duplicate`.
    expect(
        "style a {}\nstyle a {}\ncomponent C { view { Text(\"x\") } }\ncomponent C { view { Text(\"y\") } }",
        &[
            ("style.duplicate", "style a {}"),
            ("name.duplicate", "component C { view { Text(\"y\") } }"),
        ],
    );
}

#[test]
fn name_duplicate_covers_imported_names() {
    let model = (
        "model.wf",
        "pub record Todo { id: int }\npub style card {}\npub record Tag { n: int }",
    );
    let other = ("other.wf", "pub record Todo { id: int }\npub style Tag {}");
    let cases: &[(&str, &[(&str, &str)])] = &[
        (
            "import \"model.wf\" { Todo, card }\nrecord Todo { n: int }\nrecord card { n: int }\n\
             component App { view { Text(\"x\") } }",
            &[("name.duplicate", "Todo"), ("name.duplicate", "card")],
        ),
        (
            "import \"model.wf\" { Todo, card }\ncomponent Todo { view { Text(\"x\") } }\n\
             component card { view { Text(\"y\") } }",
            &[
                ("name.duplicate", "component Todo { view { Text(\"x\") } }"),
                ("name.duplicate", "component card { view { Text(\"y\") } }"),
            ],
        ),
        (
            "import \"model.wf\" { Todo, Todo }\nimport \"other.wf\" { Todo }\n\
             component App { view { Text(\"x\") } }",
            &[("name.duplicate", "Todo"), ("name.duplicate", "Todo")],
        ),
        (
            "import \"model.wf\" { Tag }\nimport \"other.wf\" { Tag }\n\
             component App { view { Text(\"x\") } }",
            &[("name.duplicate", "Tag")],
        ),
        (
            "import \"other.wf\" { Tag }\nimport \"model.wf\" { Tag }\nstyle Todo {}\n\
             import \"model.wf\" { Todo }\ncomponent App { view { Text(\"x\") } }",
            &[("name.duplicate", "Tag"), ("name.duplicate", "style Todo {}")],
        ),
        // Two imported styles and a local style over an imported one keep `style.duplicate`.
        (
            "import \"model.wf\" { card, card }\nstyle card {}\ncomponent App { view { Text(\"x\") } }",
            &[("style.duplicate", "card"), ("style.duplicate", "style card {}")],
        ),
    ];
    for (app, expected) in cases {
        let actual = found_in_graph(&[("app.wf", app), model, other]);
        let actual: Vec<(&str, &str)> = actual
            .iter()
            .map(|(code, file, text)| {
                assert_eq!(file, "app.wf");
                (*code, text.as_str())
            })
            .collect();
        assert_eq!(&actual, expected, "source: {app}");
    }
}

#[test]
fn type_unknown_reports_option_and_malformed_type_arguments() {
    let src = component(
        TODO,
        r#"state b: option = 1
        state c: list = [1]
        state d: int<int> = 1
        state e: Todo<int> = 1
        state f: option<Missing> = none
        state g: Missing = 1
        state h: App = 1"#,
    );
    expect(
        &src,
        &[
            ("type.unknown", "option"),
            ("type.unknown", "list"),
            ("type.unknown", "int<int>"),
            ("type.unknown", "Todo<int>"),
            ("type.unknown", "Missing"),
            ("type.unknown", "Missing"),
            ("type.unknown", "App"),
        ],
    );
    // More than one argument is an unknown type for both `list` and `option`, without cascading
    // `type.inference` into the initializer.
    let two_list = found(&component("", "state a: list<int, int> = []"));
    assert!(two_list.contains(&("type.unknown", "list<int, int>".to_string())));
    assert!(two_list.iter().all(|(code, _)| *code != "type.inference"));

    let two_opt = found(&component("", "state a: option<int, int> = none"));
    assert!(two_opt.contains(&("type.unknown", "option<int, int>".to_string())));
    assert!(two_opt.iter().all(|(code, _)| *code != "type.inference"));
}

#[test]
fn a_malformed_annotation_reports_its_syntax_error_only() {
    // The parser reports the annotation. It names no type afterwards, so neither the
    // annotation, the initializer nor a use of the field or record reports anything more.
    let too_deep = nested_list(weft_syntax::DEFAULT_MAX_NESTING_DEPTH + 1);
    for (records, fields) in [
        ("", "state a: list<> = []\nderived n = a.len()".to_string()),
        ("", "state a: list<int = []\nstate b = [a]".to_string()),
        ("", "state a: = []".to_string()),
        ("", "prop p: action(int,, string) = 1".to_string()),
        ("", format!("state a: {too_deep} = []\nderived n = a.len()")),
        (
            "record R { a: list<>, b: int = 1 }\nrecord S { r: R = R(), n: }",
            "state r = R(a: 1, c: 2)\nstate s: S\nderived n = r.zzz + s.r.b".to_string(),
        ),
    ] {
        let src = component(records, &fields);
        let codes: Vec<&str> = found(&src).iter().map(|(code, _)| *code).collect();
        assert!(!codes.is_empty(), "{src}");
        assert!(
            codes.iter().all(|code| code.starts_with("syntax.")),
            "{codes:?} in: {src}"
        );
    }
}

#[test]
fn equality_types_list_literals_from_the_other_operand_only() {
    let fields = r#"state xs: list<int> = [1]
        state fs: list<float> = [1]
        derived a = [1] == [1.0]
        derived b = [1.0] == [1]
        derived c = [1] != [1.0]
        derived d = xs == fs
        derived e = fs != xs
        derived f = xs == [1.5]
        derived g = [1.5] != xs"#;
    expect(
        &component("", fields),
        &[
            ("type.mismatch", "[1] == [1.0]"),
            ("type.mismatch", "[1.0] == [1]"),
            ("type.mismatch", "[1] != [1.0]"),
            ("type.mismatch", "xs == fs"),
            ("type.mismatch", "fs != xs"),
            ("type.mismatch", "1.5"),
            ("type.mismatch", "1.5"),
        ],
    );
    let analysis = valid(&component(
        TODO,
        r#"state xs: list<int> = [1]
        state fs: list<float> = [1]
        state ts: list<Todo> = []
        derived a = xs == []
        derived b = [] == xs
        derived c = fs == [1]
        derived d = [1, 2] != fs
        derived e = [1] == [2] && [1, 2.0] == [1.0, 2]
        derived f = ts == [Todo(id: 1)] && [[1]] != [xs]
        derived g = [Todo(id: 1)] == ts.append(Todo(id: 2)).set_at(0, Todo(id: 1)).remove_at(1)"#,
    ));
    // Two literals are typed on their own, so an empty one has no element type even when the
    // other side would give it one.
    expect(
        &component(
            "",
            "state xs = [1]\nderived a = [[]] == [xs]\nderived b = [] != [1]",
        ),
        &[("type.inference", "[]"), ("type.inference", "[]")],
    );
    // The literal takes the other operand's type, so its `int` elements convert.
    let program = analysis.program.unwrap();
    let field = program.components()[0]
        .fields()
        .iter()
        .find(|f| f.name() == "c")
        .unwrap();
    let TypedExprKind::Compare { lhs, rhs, .. } = field.init().unwrap().kind() else {
        panic!("`c` is a comparison");
    };
    assert_eq!(lhs.ty(), rhs.ty());
    assert_eq!(program.types().label(rhs.ty()), "list<float>");
}

#[test]
fn expected_types_reach_every_position_and_lists_stay_invariant() {
    valid(&component(
        "record Box { items: list<float> = [], grid: list<list<int>> = [[]] }",
        r#"prop start: list<float> = [1]
        state b: Box = Box(items: [1, 2], grid: [[], [1]])
        state fs: list<float> = []
        state grid: list<list<float>> = [[1], []]
        derived more: list<list<float>> = grid.append([]).append([2]).set_at(0, [])
        derived with_items = b.with(items: [], grid: [])
        view { Button("go", on_click: {
            fs = []
            fs = [1, 2]
            grid = grid.append([3])
            b = b.with(items: [4])
            b = Box(grid: [[5]])
        }) }"#,
    ));
    // The element that does not fit is reported, in every position.
    let src = format!(
        "record Box {{ items: list<int> = [0.5] }}\ncomponent App {{\n{}\n}}",
        r#"state xs: list<int> = [1.5]
        state b = Box(items: [2.5])
        derived c = xs.append(3.5)
        derived d = xs.set_at(4.5, 1)
        derived e = b.with(items: [5.5])
        derived f: list<list<int>> = [[6.5]]
        view { Button("go", on_click: { xs = [7.5] xs = xs.append("s") }) }"#
    );
    expect(
        &src,
        &[
            ("type.mismatch", "0.5"),
            ("type.mismatch", "1.5"),
            ("type.mismatch", "2.5"),
            ("type.mismatch", "3.5"),
            ("type.mismatch", "4.5"),
            ("type.mismatch", "5.5"),
            ("type.mismatch", "6.5"),
            ("type.mismatch", "7.5"),
            ("type.mismatch", "\"s\""),
        ],
    );
    // A `list<int>` value never converts to `list<float>`; only literal elements convert.
    let src = component(
        "record Box { items: list<float> }",
        r#"state xs: list<int> = [1]
        state fs: list<float> = xs
        state b = Box(items: xs)
        derived c: list<float> = xs.append(2)
        derived d = [fs, xs]
        view { Button("go", on_click: { fs = xs }) }"#,
    );
    expect(
        &src,
        &[
            ("type.mismatch", "state fs: list<float> = xs"),
            ("type.mismatch", "items: xs"),
            ("type.mismatch", "derived c: list<float> = xs.append(2)"),
            ("type.mismatch", "xs"),
            ("type.mismatch", "fs = xs"),
        ],
    );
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

#[test]
fn int_elements_of_a_float_list_convert_after_their_own_evaluation() {
    let analysis = valid(&component(
        "",
        "state fs: list<float> = [7 / 2, 1.5]\nstate mixed = [7 / 2, 0.5]",
    ));
    for name in ["fs", "mixed"] {
        let TypedExprKind::List(items) = field_init(&analysis, name).kind() else {
            panic!("`{name}` is a list literal");
        };
        // The conversion wraps the whole `int` division, so the element is `3.0`, not `3.5`.
        let TypedExprKind::IntToFloat(inner) = items[0].kind() else {
            panic!("the first element of `{name}` converts");
        };
        assert_eq!(inner.ty(), ValueType::Int);
        assert!(matches!(
            inner.kind(),
            TypedExprKind::Binary { op: BinOp::Div, .. }
        ));
        assert_eq!(items[0].ty(), ValueType::Float);
        assert!(matches!(items[1].kind(), TypedExprKind::Float(_)));
    }
}

#[test]
fn defaults_are_constant_expressions() {
    expect(
        "record Config { size: int = base, label: string = \"{size}px\", next: int = size + 1 }\n\
         component App { state base = 1 view { Text(\"x\") } }",
        &[
            ("name.undefined", "base"),
            ("name.undefined", "size"),
            ("name.undefined", "size"),
        ],
    );
    expect(
        "record Config { size: int = \"big\", ratio: float = 1, names: list<string> = [1] }\n\
         component App { view { Text(\"x\") } }",
        &[
            ("type.mismatch", "size: int = \"big\""),
            ("type.mismatch", "1"),
        ],
    );
    valid(&component(
        "record Inner { n: int = 2 * 3, on: bool = !false && 1 < 2 }\n\
         record Outer { inner: Inner = Inner(n: 0 - 1), all: list<Inner> = [Inner(), Inner(on: false)], \
         size: int = [1, 2].len() + Inner().n, text: string = \"{}\" }",
        "state o: Outer",
    ));
}

#[test]
fn a_state_needs_an_initializer_when_its_type_has_no_default() {
    let src = component(
        TODO,
        "state a: Todo\nstate b: list<Todo>\nprop c: Todo\nstate d: Todo = Todo(id: 1)",
    );
    expect(&src, &[("field.initializer", "state a: Todo")]);
    valid(&component(
        "record Point { x: float = 0, y: float = 0 }\nrecord Line { from: Point = Point(), to: Point = Point(x: 1) }",
        "state a: Line\nstate b: list<Line>\nprop c: Line",
    ));
}

#[test]
fn labels_and_placeholders_display_scalars_only() {
    let src = format!(
        "{TODO}\ncomponent App {{\n{}\n}}",
        r#"prop on_done: action
        state xs = [1]
        state t = Todo(id: 1)
        view {
            Text(xs)
            Button(t)
            Text(on_done)
            Text([1, 2])
            Text("{xs} and {t} and {on_done}")
            Text(t.id)
            Text(xs.len())
            Text("{t}".len)
            Button(t.done)
            Text(1.5)
        }"#
    );
    expect(
        &src,
        &[
            ("type.mismatch", "xs"),
            ("type.mismatch", "t"),
            ("type.mismatch", "on_done"),
            ("type.mismatch", "[1, 2]"),
            ("type.mismatch", "xs"),
            ("type.mismatch", "t"),
            ("type.mismatch", "on_done"),
            ("type.mismatch", "t"),
            ("record.field", "len"),
        ],
    );
}

#[test]
fn records_import_with_the_style_rules() {
    let model = (
        "model.wf",
        "import \"base.wf\" { Base }\npub record Todo { id: int, base: Base = Base() }\n\
         record Hidden { n: int }\npub style card { padding: 4 }\ncomponent Local { view { Text(\"x\") } }",
    );
    let base = ("base.wf", "pub record Base { tag: string = \"b\" }");
    let app = "import \"./model.wf\" { Todo, card }\n\
               component App {\n\
               state todos: list<Todo> = [Todo(id: 1)]\n\
               derived tag = todos.append(Todo(id: 2)).len()\n\
               view { Text(\"{tag}\").use(card) }\n}";
    let analysis =
        analyze_entry(&files(&[("app.wf", app), model, base]), Path::new("app.wf")).unwrap();
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.is_empty(), "{codes:?}");
    // The descriptor names every record the type reaches by defining file and name, with
    // its fields in order.
    let program = analysis.program.unwrap();
    let todos = &program.components()[0].fields()[0];
    assert_eq!(
        program.type_descriptor(todos.ty()),
        "list<record model.wf::Todo>;record base.wf::Base{tag:string};\
         record model.wf::Todo{id:int,base:record base.wf::Base}"
    );
    assert_eq!(program.types().label(todos.ty()), "list<Todo>");

    let cases: &[(&str, &[(&str, &str)])] = &[
        // Private, missing, and not re-exported by the module that imports it.
        (
            "import \"model.wf\" { Hidden }\ncomponent App { state h: list<Hidden> = [] view { Text(\"x\") } }",
            &[("module.private", "Hidden"), ("type.unknown", "Hidden")],
        ),
        (
            "import \"model.wf\" { Absent, Local }\ncomponent App { view { Text(\"x\") } }",
            &[
                ("module.missing_export", "Absent"),
                ("module.private", "Local"),
            ],
        ),
        (
            "import \"model.wf\" { Base }\ncomponent App { view { Text(\"x\") } }",
            &[("module.missing_export", "Base")],
        ),
        // An imported name is a type and a constructor, not a style.
        (
            "import \"model.wf\" { Todo }\ncomponent App { state t = Todo(id: 1) view { Text(\"x\").use(Todo) } }",
            &[("style.unknown_reference", ".use(Todo)")],
        ),
    ];
    for (app, expected) in cases {
        let actual = found_in_graph(&[("app.wf", app), model, base]);
        let actual: Vec<(&str, &str)> = actual
            .iter()
            .map(|(code, _, text)| (*code, text.as_str()))
            .collect();
        assert_eq!(&actual, expected, "source: {app}");
    }
    // Without a resolver the import itself is the error, and the name stays unknown.
    expect(
        "import \"model.wf\" { Todo }\ncomponent App { state t: Todo view { Text(\"x\") } }",
        &[
            ("module.resolver", "import \"model.wf\" { Todo }"),
            ("type.unknown", "Todo"),
        ],
    );
}

#[test]
fn a_module_cycle_does_not_cascade_into_record_diagnostics() {
    let actual = found_in_graph(&[
        (
            "app.wf",
            "import \"other.wf\" { B }\npub record A { n: int }\n\
             component App { state b: list<B> = [] view { Text(\"x\") } }",
        ),
        (
            "other.wf",
            "import \"app.wf\" { A }\npub record B { a: list<A> = [], n: int = A(n: 1).n }",
        ),
    ]);
    let codes: Vec<&str> = actual.iter().map(|(code, _, _)| *code).collect();
    assert_eq!(codes, ["module.cycle"]);
}
