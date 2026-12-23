//! RFC 0012 WP1 compiler tests for conditional expressions: anchor inference rules, expected types,
//! theme/action/enum/bind rules, derived dependencies and cycles, dimension folding, constant
//! defaults, and long-chain checking.

use std::path::Path;

use weft_compiler::program::{NodeLength, TypedExpr, TypedExprKind};
use weft_compiler::{
    analyze_entry_with_style_sources, analyze_source, AnalysisOutput, MemoryResolver,
    StyleBranchSelection, StyleColor, StyleFill, StyleLength, StyleProperty, ValueType,
};
use weft_syntax::Rgba8;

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
    assert_eq!(actual, expected, "source:\n{src}");
}

fn valid(src: &str) -> AnalysisOutput {
    let analysis = analyze_source(src);
    let diags: Vec<String> = analysis
        .diagnostics
        .iter()
        .map(|d| format!("{}@`{}`", d.code, &src[d.span.start..d.span.end]))
        .collect();
    assert!(
        diags.is_empty(),
        "unexpected diagnostics [{}] in:\n{src}",
        diags.join(", ")
    );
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
        .unwrap_or_else(|| panic!("missing field `{name}`"))
        .init()
        .unwrap_or_else(|| panic!("missing init for `{name}`"))
}

fn field_type_label(analysis: &AnalysisOutput, name: &str) -> String {
    let prog = analysis.program.as_ref().unwrap();
    let field = prog.components()[0]
        .fields()
        .iter()
        .find(|f| f.name() == name)
        .unwrap_or_else(|| panic!("missing field `{name}`"));
    prog.types().label(field.ty())
}

#[test]
fn anchor_rules_match_rfc_in_both_branch_orders() {
    // Valid inference combinations in both branch orders.
    let analysis = valid(&component(
        "",
        r#"state a: bool = true
        state b: bool = false
        state xs: list<int> = [1, 2]
        state fs: list<float> = [1.5]
        derived opt_lr = if a { none } else { some(1) }
        derived opt_rl = if a { some(1) } else { none }
        derived list_lr = if a { [] } else { [1] }
        derived list_rl = if a { [1] } else { [] }
        derived list_field_lr = if a { [] } else { xs }
        derived list_field_rl = if a { xs } else { [] }
        derived list_float_lr = if a { [1] } else { fs }
        derived list_float_rl = if a { fs } else { [1] }
        derived num_lr = if a { 1 } else { 2.5 }
        derived num_rl = if a { 2.5 } else { 1 }
        derived num_chain = if a { 1 } else if b { 2 } else { 3.5 }
        derived list_lit_order = if a { [2.5] } else { [1] }
        derived cmp_rhs = (if a { none } else { some(1) }) == none
        derived cmp_num = (if a { 1 } else { 2 }) == 1.5"#,
    ));
    for (name, expected_ty) in [
        ("opt_lr", "option<int>"),
        ("opt_rl", "option<int>"),
        ("list_lr", "list<int>"),
        ("list_rl", "list<int>"),
        ("list_field_lr", "list<int>"),
        ("list_field_rl", "list<int>"),
        ("list_float_lr", "list<float>"),
        ("list_float_rl", "list<float>"),
        ("num_lr", "float"),
        ("num_rl", "float"),
        ("num_chain", "float"),
        ("list_lit_order", "list<float>"),
        ("cmp_rhs", "bool"),
        ("cmp_num", "bool"),
    ] {
        assert_eq!(field_type_label(&analysis, name), expected_ty, "{name}");
    }

    // Confirm `int` branch of `num_lr` and `num_rl` is wrapped in `IntToFloat`.
    let TypedExprKind::If(num_lr) = field_init(&analysis, "num_lr").kind() else {
        panic!("expected If");
    };
    assert!(matches!(
        num_lr.branches()[0].value().kind(),
        TypedExprKind::IntToFloat(_)
    ));
    assert!(matches!(
        num_lr.else_value().kind(),
        TypedExprKind::Float(_)
    ));

    let TypedExprKind::If(num_rl) = field_init(&analysis, "num_rl").kind() else {
        panic!("expected If");
    };
    assert!(matches!(
        num_rl.branches()[0].value().kind(),
        TypedExprKind::Float(_)
    ));
    assert!(matches!(
        num_rl.else_value().kind(),
        TypedExprKind::IntToFloat(_)
    ));

    // Confirm `[1]` in `if a { [1] } else { fs }` coerces element `1` to float.
    let TypedExprKind::If(lf) = field_init(&analysis, "list_float_lr").kind() else {
        panic!("expected If");
    };
    let TypedExprKind::List(items) = lf.branches()[0].value().kind() else {
        panic!("expected List");
    };
    assert!(matches!(items[0].kind(), TypedExprKind::IntToFloat(_)));

    // Mismatches against numeric anchor in both orders.
    expect(
        &component("", "state a = true\nderived x = if a { 1 } else { none }"),
        &[("type.mismatch", "none")],
    );
    expect(
        &component("", "state a = true\nderived x = if a { none } else { 1 }"),
        &[("type.mismatch", "none")],
    );
    expect(
        &component("", "state a = true\nderived x = if a { 1 } else { [] }"),
        &[("type.mismatch", "[]")],
    );
    expect(
        &component("", "state a = true\nderived x = if a { [] } else { 1 }"),
        &[("type.mismatch", "[]")],
    );
    expect(
        &component(
            "",
            "state a = true\nderived x = if a { 1 } else { some([]) }",
        ),
        &[("type.mismatch", "some([])")],
    );
    expect(
        &component(
            "",
            "state a = true\nderived x = if a { some([]) } else { 1 }",
        ),
        &[("type.mismatch", "some([])")],
    );
    expect(
        &component("", "state a = true\nderived x = if a { 1 } else { \"x\" }"),
        &[("type.mismatch", "\"x\"")],
    );
    expect(
        &component("", "state a = true\nderived x = if a { \"x\" } else { 1 }"),
        &[("type.mismatch", "1")],
    );

    // Every value is `none` or `[]`: no anchor, each reports `type.inference`.
    expect(
        &component(
            "",
            "state a = true\nderived x = if a { none } else { none }",
        ),
        &[("type.inference", "none"), ("type.inference", "none")],
    );
    expect(
        &component("", "state a = true\nderived x = if a { [] } else { [] }"),
        &[("type.inference", "[]"), ("type.inference", "[]")],
    );
    expect(
        &component("", "state a = true\nderived x = if a { none } else { [] }"),
        &[("type.inference", "none"), ("type.inference", "[]")],
    );

    // Order sensitivity of list literals without an annotation: `[1]` with `[2.5]` reports at `2.5`
    // and leaves the conditional's type unknown so using `x` adds no cascade.
    expect(
        &component(
            "",
            "state a = true\nderived x = if a { [1] } else { [2.5] }",
        ),
        &[("type.mismatch", "2.5")],
    );

    // Failed anchor suppresses literal inference errors in both orders, giving exactly one diagnostic.
    expect(
        &component(
            "",
            "state a = true\nderived x = if a { missing } else { none }",
        ),
        &[("name.undefined", "missing")],
    );
    expect(
        &component(
            "",
            "state a = true\nderived x = if a { none } else { missing }",
        ),
        &[("name.undefined", "missing")],
    );
    expect(
        &component(
            "",
            "state a = true\nderived x = if a { missing } else { other_missing }",
        ),
        &[
            ("name.undefined", "missing"),
            ("name.undefined", "other_missing"),
        ],
    );

    // Non-bool condition reports at the condition and does not cascade.
    expect(
        &component("", "state n = 1\nderived x: int = if n { 2 } else { 3 }"),
        &[("type.mismatch", "n")],
    );

    // Source order of diagnostics even when the anchor is in the `else` branch.
    expect(
        &component(
            "",
            "state n = 1\nderived x = if n { none } else { missing }",
        ),
        &[("type.mismatch", "n"), ("name.undefined", "missing")],
    );

    // Conditional is not a literal form in `==`: `if a { [] } else { [] } == xs` does not infer
    // from `xs`, reporting `type.inference` at each `[]`.
    expect(
        &component(
            "",
            "state a = true\nstate xs: list<int> = []\nderived eq = (if a { [] } else { [] }) == xs",
        ),
        &[("type.inference", "[]"), ("type.inference", "[]")],
    );
}

#[test]
fn expected_types_flow_into_every_annotated_position_and_report_at_the_bad_value_only() {
    valid(
        r#"
        record Box {
            nums: list<float> = if true { [] } else { [1] },
            opt: option<float> = if true { none } else { some(2) },
            ratio: float = if true { 1 } else { 2 },
        }
        context ctx_list: list<int> = if true { [] } else { [1] }
        component Child {
            prop xs: list<float>
            prop opt: option<int>
            prop cb: action(float, list<int>)
            view { Text("ok") }
        }
        component App {
            state flag: bool = true
            state xs: list<float> = if flag { [] } else { [1] }
            state opt: option<float> = if flag { none } else { some(1) }
            state ratio: float = if flag { 7 / 2 } else { 1 }
            state grid: list<list<int>> = [if flag { [] } else { [1] }]
            derived b = Box(
                nums: if flag { [] } else { [2] },
                opt: if flag { none } else { some(3) },
                ratio: if flag { 4 } else { 5 },
            ).with(ratio: if flag { 6 } else { 7 })
            derived unwrapped: float = opt.unwrap_or(if flag { 1 } else { 2 })
            provide ctx_list = if flag { [] } else { [9] }
            view {
                Column {
                    Child(
                        xs: if flag { [] } else { [1] },
                        opt: if flag { none } else { some(1) },
                        cb: |f, items| {
                            ratio = if flag { 1 } else { f }
                            xs = if flag { [] } else { [1] }
                        },
                    )
                    Button("go", on_click: {
                        xs = if flag { [] } else { [1] }
                        opt = if flag { none } else { some(1) }
                        ratio = if flag { 1 } else { 2 }
                    })
                }
            }
        }
        "#,
    );

    // Wrong value reports once at that value (not at the conditional and not at the enclosing item).
    expect(
        &component(
            "",
            "state a = true\nstate x: int = if a { 1 } else { \"bad\" }",
        ),
        &[("type.mismatch", "\"bad\"")],
    );
    expect(
        &component(
            "",
            "state a = true\nstate x: float = if a { 1 } else { true }",
        ),
        &[("type.mismatch", "true")],
    );
    expect(
        &component(
            "",
            "state a = true\nstate x: list<int> = if a { [] } else { [2.5] }",
        ),
        &[("type.mismatch", "2.5")],
    );
    expect(
        &component(
            "",
            "state a = true\nstate x: option<int> = if a { none } else { some(\"bad\") }",
        ),
        &[("type.mismatch", "\"bad\"")],
    );
    expect(
        r#"
        component Child {
            prop n: int
            view { Text("x") }
        }
        component App {
            state a = true
            view { Child(n: if a { 1 } else { "bad" }) }
        }
        "#,
        &[("type.mismatch", "\"bad\"")],
    );
    expect(
        r#"
        component App {
            prop on_pick: action(int)
            state a = true
            state n: int = 0
            view {
                Button("go", on_click: {
                    n = if a { 1 } else { "bad" }
                    on_pick(if a { 1 } else { false })
                })
            }
        }
        "#,
        &[("type.mismatch", "\"bad\""), ("type.mismatch", "false")],
    );
    expect(
        &component(
            "",
            "state a = true\nstate opt: option<int> = none\nderived v = opt.unwrap_or(if a { 1 } else { \"bad\" })",
        ),
        &[("type.mismatch", "\"bad\"")],
    );
}

#[test]
fn theme_action_enum_bind_and_pattern_diagnostics_hold() {
    // 1. `theme` results work everywhere `theme` is valid.
    let analysis = valid(
        r#"
        theme light { text: #111 }
        theme dark { text: #eee }
        context skin_ctx: theme = if true { dark } else { light }
        component Panel {
            prop skin: theme
            theme = skin
            view { Text("p") }
        }
        component App {
            state night: bool = true
            state chosen = if night { dark } else { light }
            provide skin_ctx = if night { dark } else { light }
            theme = if night { dark } else { light }
            view { Panel(skin: if night { dark } else { light }) }
        }
        "#,
    );
    let prog = analysis.program.as_ref().unwrap();
    let app = &prog.components()[1];
    assert_eq!(app.fields()[1].ty(), ValueType::Theme);

    // 2. A `theme` value inside a list or option keeps `theme.context`.
    expect(
        &component(
            "theme light { text: #111 }\ntheme dark { text: #eee }",
            "state a = true\nderived xs = [if a { dark } else { light }]",
        ),
        &[("theme.context", "[if a { dark } else { light }]")],
    );
    expect(
        &component(
            "theme light { text: #111 }\ntheme dark { text: #eee }",
            "state a = true\nderived opt = some(if a { dark } else { light })",
        ),
        &[("theme.context", "some(if a { dark } else { light })")],
    );
    expect(
        &component(
            "theme light { text: #111 }\ntheme dark { text: #eee }",
            "state a = true\nderived xs = if a { [dark] } else { [] }",
        ),
        &[("theme.context", "[dark]")],
    );
    expect(
        &component(
            "theme light { text: #111 }\ntheme dark { text: #eee }",
            "state a = true\nderived opt = if a { some(dark) } else { none }",
        ),
        &[("theme.context", "some(dark)")],
    );

    // 3. Action block and callback name in a conditional value report `action.context`.
    expect(
        &component(
            "",
            "state a = true\nstate n = 0\nderived x = if a { { n = 1 } } else { 2 }",
        ),
        &[("action.context", "{ n = 1 }")],
    );
    expect(
        &component(
            "",
            "state a = true\nstate n = 0\nderived x = if a { 2 } else { || { n = 1 } }",
        ),
        &[("action.context", "|| { n = 1 }")],
    );
    expect(
        &component(
            "",
            "prop on_done: action\nstate a = true\nderived x = if a { on_done } else { 2 }",
        ),
        &[("action.context", "on_done")],
    );
    expect(
        &component(
            "",
            "prop on_done: action\nstate a = true\nstate x: int = if a { on_done } else { 2 }",
        ),
        &[("action.context", "on_done")],
    );

    // 4. Conditional for `align`, `weight`, and `bind:` reports today's codes once.
    expect(
        r#"component App {
            state a = true
            view { Column(align: if a { "start" } else { "end" }) }
        }"#,
        &[(
            "argument.enum",
            "align: if a { \"start\" } else { \"end\" }",
        )],
    );
    expect(
        r#"component App {
            state a = true
            view { Text("hi", weight: if a { "bold" } else { "regular" }) }
        }"#,
        &[(
            "argument.enum",
            "weight: if a { \"bold\" } else { \"regular\" }",
        )],
    );
    expect(
        r#"component App {
            state wide = true
            view { Column(align: if wide { start } else { center }) }
        }"#,
        &[("argument.enum", "align: if wide { start } else { center }")],
    );
    expect(
        r#"component App {
            state wide = true
            view { Text("hi", weight: if wide { bold } else { regular }) }
        }"#,
        &[("argument.enum", "weight: if wide { bold } else { regular }")],
    );
    expect(
        r#"component App {
            state a = true
            state s1: string = ""
            state s2: string = ""
            view { TextInput(bind: if a { s1 } else { s2 }) }
        }"#,
        &[("bind.target", "if a { s1 } else { s2 }")],
    );

    // 5. Pattern branch in expression reports `syntax.expected` once at `=` with no type cascade.
    expect(
        &component(
            "",
            "state opt: option<int> = none\nderived x = if some(v) = opt { v } else { 0 }",
        ),
        &[("syntax.expected", "=")],
    );
}

#[test]
fn dimension_folding_checks_each_conditional_value_and_keeps_the_argument_dynamic() {
    // 1. Condition is never folded: `if true { 4 } else { -4 }` checks `-4`.
    expect(
        "component App { view { Column(gap: if true { 4 } else { -4 }) } }",
        &[("style.value", "-4")],
    );

    // 2. Nested conditional values are folded recursively.
    expect(
        "component App { state a = true state b = false view { Column(padding: if a { if b { -1 } else { 4 } } else { 8 }) } }",
        &[("style.value", "-1")],
    );
    expect(
        "component App { state a = true state b = false view { Text(\"hi\", size: if a { 12 } else { if b { 14 } else { 0 } }) } }",
        &[("style.value", "0")],
    );

    // 3. Folded division by zero reports `style.value` at that value.
    expect(
        "component App { state a = true view { Column(width: if a { 4 / (2 - 2) } else { 8 }) } }",
        &[("style.value", "4 / (2 - 2)")],
    );

    // The span stays on the division when it is only part of a value.
    expect(
        "component App { state a = true view { Column(width: if a { 10 + 4 / (2 - 2) } else { 8 }) } }",
        &[("style.value", "4 / (2 - 2)")],
    );

    // 4. Literal zero divisor reports ONLY `number.division_by_zero`, once.
    expect(
        "component App { state a = true view { Column(width: if a { 4 / 0 } else { 8 }) } }",
        &[("number.division_by_zero", "4 / 0")],
    );

    // 5. Two bad values produce two `style.value` diagnostics at their own spans.
    expect(
        "component App { state a = true view { Column(height: if a { -1 } else { -2 }) } }",
        &[("style.value", "-1"), ("style.value", "-2")],
    );

    // 6. A dynamic branch with a negative runtime value passes check (engine fails the frame).
    valid(
        "component App { state a = true state n = -1 view { Column(gap: if a { n } else { 4 }) } }",
    );

    // 7. A conditional inside a larger expression is Dynamic (passes check even with negative branch).
    valid("component App { state a = true view { Column(gap: 4 + if a { 1 } else { -10 }) } }");

    // 8. A valid constant conditional stays dynamic (`StyleLength::Argument` and `NodeLength::Binding`).
    let analysis = valid(
        "component App { state a = true view { Column(padding: if a { 4 } else { 8 }, width: if a { 100 } else { 200 }) } }",
    );
    assert_eq!(
        analysis.module.components[0].node_styles[0].padding_x,
        Some(StyleLength::Argument(0))
    );
    assert_eq!(
        analysis.module.components[0].node_styles[0].width,
        Some(StyleLength::Argument(1))
    );
    let prog = analysis.program.as_ref().unwrap();
    let comp = &prog.components()[0];
    assert_eq!(comp.bindings().len(), 2);
    let col = comp.nodes()[0].as_element().unwrap();
    assert!(matches!(
        col.style().padding_x(),
        Some(NodeLength::Binding(_))
    ));
    assert!(matches!(col.style().width(), Some(NodeLength::Binding(_))));
}

#[test]
fn constant_defaults_and_derived_dependency_cycles_include_unselected_branches() {
    // 1. Record field default and context default that are conditionals, including a `theme` default.
    valid(
        r#"
        theme light { text: #111 }
        theme dark { text: #eee }
        record Config {
            limit: int = if true { 10 } else { 20 },
            ratio: float = if false { 1 } else { 2.5 },
        }
        context threshold: int = if true { 1 } else { 2 }
        context skin: theme = if true { dark } else { light }
        component App {
            state cfg: Config = Config()
            inject threshold
            inject skin
            theme = skin
            view { Text("{threshold}") }
        }
        "#,
    );

    // 2. A field name in an unselected branch of a record/context default reports `name.undefined`.
    expect(
        r#"
        record Bad {
            x: int = 1,
            y: int = if true { 1 } else { x },
        }
        component App { view { Text("ok") } }
        "#,
        &[("name.undefined", "x")],
    );
    expect(
        r#"
        context bad_ctx: int = if true { 1 } else { missing }
        component App { view { Text("ok") } }
        "#,
        &[("name.undefined", "missing")],
    );

    // 3. A default that constructs its own record in an unselected value reports `type.recursive`.
    expect(
        r#"
        record SelfRef {
            val: int = if true { 1 } else { SelfRef().val },
        }
        component App { view { Text("ok") } }
        "#,
        &[("type.recursive", "if true { 1 } else { SelfRef().val }")],
    );

    // 4. A derived dependency cycle through an unselected value is still diagnosed as `reactive.cycle`.
    expect(
        &component(
            "",
            "derived a: int = if true { 1 } else { b }\nderived b: int = a",
        ),
        &[
            ("reactive.cycle", "derived b: int = a"),
            (
                "reactive.cycle",
                "derived a: int = if true { 1 } else { b }",
            ),
        ],
    );

    // 5. Derived dependencies include every condition and value, selected or not.
    let analysis = valid(&component(
        "",
        "state c = true\nstate x = 1\nstate y = 2\nderived d = if c { x } else { y }",
    ));
    assert_eq!(
        analysis.module.components[0].derived_deps.get("d").unwrap(),
        &vec!["c".to_string(), "x".to_string(), "y".to_string()]
    );
}

#[test]
fn long_conditional_chain_checks_lowers_and_prints_without_recursing_per_branch() {
    let mut src = String::from("component App {\n  state n: int = 0\n  derived pick: int = ");
    for i in 0..10_000 {
        if i == 0 {
            src.push_str("if n == 0 { 0 }");
        } else {
            src.push_str(&format!(" else if n == {i} {{ {i} }}"));
        }
    }
    src.push_str(" else { -1 }\n  view { Text(\"{pick}\") }\n}\n");

    let analysis = valid(&src);
    let prog = analysis.program.as_ref().unwrap();
    let init = prog.components()[0].fields()[1].init().unwrap();
    let TypedExprKind::If(if_expr) = init.kind() else {
        panic!("expected TypedExprKind::If");
    };
    assert_eq!(if_expr.branches().len(), 10_000);
    let printed = prog.to_string();
    assert!(printed.contains("(if (f0:int@"));
    assert!(printed.contains("else { (-1:int@"));
}

#[test]
fn conditional_style_diagnostics_check_every_branch_and_preserve_component_target_rule() {
    // 1. Unknown style in an unselected branch points at the branch name (not the whole modifier).
    expect(
        r#"
        style ok { color: #111 }
        component App {
            view {
                Text("hi").use(if true { ok } else { missing })
            }
        }
        "#,
        &[("style.unknown_reference", "missing")],
    );
    expect(
        r#"
        style ok { color: #111 }
        component App {
            state a = true
            view {
                Text("hi").use(if false { ghost1 } else if a { ok } else { ghost2 })
            }
        }
        "#,
        &[
            ("style.unknown_reference", "ghost1"),
            ("style.unknown_reference", "ghost2"),
        ],
    );
    // Plain `.use(missing)` still points at the whole modifier.
    expect(
        "component App { view { Text(\"hi\").use(missing) } }",
        &[("style.unknown_reference", ".use(missing)")],
    );

    // 2. `hover_bg` on a `Text` in an unselected branch points at the branch name.
    expect(
        r#"
        style plain { color: #111 }
        style btn_like { hover_bg: #222 }
        component App {
            view {
                Text("hi").use(if true { plain } else { btn_like })
            }
        }
        "#,
        &[("style.target", "btn_like")],
    );

    // 3. `Column` with text properties (`size`, `weight`, `color`) in an unselected branch points
    //    at the branch name.
    expect(
        r#"
        style box_ok { bg: #111 }
        style has_size { size: 14 }
        style has_bold { bold: true }
        style has_color { color: #fff }
        component App {
            state a = true
            state b = false
            view {
                Column.use(if true { box_ok } else if a { has_size } else if b { has_bold } else { has_color })
            }
        }
        "#,
        &[
            ("style.target", "has_size"),
            ("style.target", "has_bold"),
            ("style.target", "has_color"),
        ],
    );

    // 4. Non-bool condition reports `type.mismatch` at the condition.
    expect(
        r#"
        style s1 { color: #111 }
        style s2 { color: #222 }
        component App {
            state n = 42
            view { Text("hi").use(if n { s1 } else { s2 }) }
        }
        "#,
        &[("type.mismatch", "n")],
    );

    // 5. Undefined name in a condition reports `name.undefined` at the name.
    expect(
        r#"
        style s1 { color: #111 }
        component App {
            view { Text("hi").use(if ghost { s1 }) }
        }
        "#,
        &[("name.undefined", "ghost")],
    );

    // 6. Token out of range in an unselected style reports `style.value` at the token.
    expect(
        r#"
        theme zero_gap { gap: 0 }
        style ok { color: #111 }
        style bad_size { size: theme.gap }
        component App {
            view { Text("hi").use(if true { ok } else { bad_size }) }
        }
        "#,
        &[("style.value", "theme.gap")],
    );

    // 7. Component invocation reports `style.target` once at the modifier and does not check the
    //    condition or the style names.
    expect(
        r#"
        component Child { view { Text("c") } }
        component App {
            view { Child().use(if undefined_cond { missing_style }) }
        }
        "#,
        &[("style.target", ".use(if undefined_cond { missing_style })")],
    );

    // 8. Loop and pattern bindings are in scope in conditional style conditions.
    valid(
        r#"
        record Task { id: int, title: string, done: bool = false }
        style s_done { color: #888 }
        style s_first { color: #111 }
        style s_plain { color: #333 }
        component App {
            state tasks: list<Task> = [Task(id: 1, title: "a")]
            state picked: option<Task> = none
            view {
                Column {
                    for task, idx in tasks key task.id {
                        Text(task.title).use(if task.done { s_done } else if idx == 0 { s_first } else { s_plain })
                    }
                    if some(current) = picked {
                        Text(current.title).use(if current.done { s_done })
                    }
                }
            }
        }
        "#,
    );

    // 9. Reactive view bindings include fields read in conditional style conditions.
    let analysis = valid(
        r#"
        style s1 { color: #111 }
        style s2 { color: #222 }
        component App {
            state a = true
            state b = false
            view {
                Text("static").use(if a { s1 } else if b { s2 })
            }
        }
        "#,
    );
    let bindings = &analysis.module.components[0].view_bindings;
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].node_path, "view[0]");
    assert_eq!(bindings[0].dependencies, ["a", "b"]);
}

#[test]
fn conditional_style_layers_preserve_order_linearity_and_named_argument_survival() {
    // 1. Modifiers before, between, and after two conditional modifiers stay as ordered layers.
    let analysis = valid(
        r#"
        style a1 { bg: #111111 padding_x: 10 }
        style a2 { bg: #222222 }
        style b1 { color: #eeeeee }
        component App {
            state c1 = true
            state c2 = false
            view {
                Text("hi")
                    .padding_y(4)
                    .use(if c1 { a1 } else { a2 })
                    .radius(6)
                    .use(if c2 { b1 })
                    .size(18)
            }
        }
        "#,
    );
    let prog = analysis.program.as_ref().unwrap();
    let el = prog.components()[0].nodes()[0].as_element().unwrap();
    assert_eq!(el.style().padding_y(), Some(NodeLength::Px(4.0)));
    assert_eq!(el.style().bg(), None);
    assert_eq!(el.style_layers().len(), 2);

    let layer0 = &el.style_layers()[0];
    assert_eq!(layer0.branches().len(), 1);
    assert_eq!(
        layer0.branches()[0].style().bg(),
        Some(StyleFill::Color(StyleColor::Literal(Rgba8([
            0x11, 0x11, 0x11, 0xff
        ]))))
    );
    assert_eq!(
        layer0.branches()[0].style().padding_x(),
        Some(NodeLength::Px(10.0))
    );
    assert_eq!(
        layer0.else_style().unwrap().bg(),
        Some(StyleFill::Color(StyleColor::Literal(Rgba8([
            0x22, 0x22, 0x22, 0xff
        ]))))
    );
    assert_eq!(layer0.else_style().unwrap().padding_x(), None);
    assert!(layer0.after().radius().is_some());

    let layer1 = &el.style_layers()[1];
    assert_eq!(layer1.branches().len(), 1);
    assert_eq!(
        layer1.branches()[0].style().color(),
        Some(StyleColor::Literal(Rgba8([0xee, 0xee, 0xee, 0xff])))
    );
    assert!(layer1.else_style().is_none());
    assert_eq!(layer1.after().size(), Some(NodeLength::Px(18.0)));

    // 2. Program size stays linear in the number of conditional modifiers (20 modifiers -> 20 layers).
    let mut linear_src = String::from(
        "style s1 { bg: #111 }\nstyle s2 { bg: #222 }\ncomponent App {\n  state a = true\n  view {\n    Column",
    );
    for _ in 0..20 {
        linear_src.push_str(".use(if a { s1 } else { s2 })");
    }
    linear_src.push_str("\n  }\n}\n");
    let linear = valid(&linear_src);
    let linear_el = linear.program.as_ref().unwrap().components()[0].nodes()[0]
        .as_element()
        .unwrap();
    assert_eq!(linear_el.style_layers().len(), 20);

    // 3. Named argument survival: survives when one branch leaves it uncovered, pruned when
    //    unconditionally overridden after or when every branch + else overrides it.
    let survive = valid(
        r#"
        style padded { padding: 10 }
        style plain { bg: #111 }
        component App {
            state a = true
            state z = 0
            view { Column(padding: 4 / z).use(if a { padded } else { plain }) }
        }
        "#,
    );
    let comp = &survive.program.as_ref().unwrap().components()[0];
    assert_eq!(comp.bindings().len(), 1);
    assert!(matches!(
        comp.nodes()[0].as_element().unwrap().style().padding_x(),
        Some(NodeLength::Binding(_))
    ));

    let pruned_after = valid(
        r#"
        style padded { padding: 10 }
        style plain { bg: #111 }
        component App {
            state a = true
            state z = 0
            view { Column(padding: 4 / z).use(if a { padded } else { plain }).padding(2) }
        }
        "#,
    );
    let comp = &pruned_after.program.as_ref().unwrap().components()[0];
    assert!(comp.bindings().is_empty());
    assert_eq!(
        comp.nodes()[0].as_element().unwrap().style().padding_x(),
        None
    );

    let pruned_all_branches = valid(
        r#"
        style p1 { padding: 10 }
        style p2 { padding: 20 }
        component App {
            state a = true
            state z = 0
            view { Column(padding: 4 / z).use(if a { p1 } else { p2 }) }
        }
        "#,
    );
    let comp = &pruned_all_branches.program.as_ref().unwrap().components()[0];
    assert!(comp.bindings().is_empty());
}

#[test]
fn style_sources_follow_selected_branch_fallback_and_later_overrides() {
    let styles_src = concat!(
        "pub style base_bg { bg: #111111 }\n",
        "pub style s_done { use: base_bg }\n",
        "pub style s_alt { bg: #222222 }\n",
        "pub style s_nobg { radius: 4 }\n",
    );
    let app_src = concat!(
        "import \"./styles.wf\" { s_done, s_alt, s_nobg }\n",
        "component App {\n",
        "  state a = true\n",
        "  state b = false\n",
        "  view {\n",
        "    Column {\n",
        "      Column.bg(#000000).use(if a { s_done } else { s_nobg })\n",
        "      Column.use(if a { s_done } else { s_alt }).bg(#333333)\n",
        "      Column.use(if a { s_done } else { s_alt }).use(if b { s_nobg })\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    let resolver = MemoryResolver {
        files: [
            ("app.wf".into(), app_src.to_string()),
            ("styles.wf".into(), styles_src.to_string()),
        ]
        .into(),
    };
    let entry = Path::new("app.wf");
    let (analysis, sources) =
        analyze_entry_with_style_sources(&resolver, entry, StyleProperty::parse("bg").unwrap())
            .unwrap();
    assert!(analysis.diagnostics.is_empty());
    let prog = analysis.program.as_ref().unwrap();
    let comp = &prog.components()[0];

    let span0 = comp.nodes()[1].span();
    let span1 = comp.nodes()[2].span();
    let span2 = comp.nodes()[3].span();

    // Node 0: Branch(0) -> inherited `base_bg` in styles.wf; Else -> fallback `.bg(#000000)` modifier.
    let s0_branch = sources
        .get_for_selection(entry, span0, &[StyleBranchSelection::Branch(0)])
        .expect("branch 0 source");
    assert_eq!(s0_branch.kind, "definition");
    assert_eq!(s0_branch.definition.as_deref(), Some("base_bg"));
    assert_eq!(s0_branch.file.as_ref(), Path::new("styles.wf"));

    let s0_else = sources
        .get_for_selection(entry, span0, &[StyleBranchSelection::Else])
        .expect("else fallback source");
    assert_eq!(s0_else.kind, "modifier");
    assert_eq!(s0_else.definition, None);
    assert_eq!(s0_else.file.as_ref(), entry);

    // Node 1: later `.bg(#333333)` wins regardless of selection.
    for sel in [StyleBranchSelection::Branch(0), StyleBranchSelection::Else] {
        let s1 = sources
            .get_for_selection(entry, span1, &[sel])
            .expect("override source");
        assert_eq!(s1.kind, "modifier");
        assert_eq!(s1.definition, None);
    }

    // Node 2: second layer (`s_nobg`) does not write `bg`, so first layer wins for both states.
    let s2_a = sources
        .get_for_selection(
            entry,
            span2,
            &[StyleBranchSelection::Branch(0), StyleBranchSelection::None],
        )
        .expect("layer 0 branch 0");
    assert_eq!(s2_a.definition.as_deref(), Some("base_bg"));

    let s2_b = sources
        .get_for_selection(
            entry,
            span2,
            &[StyleBranchSelection::Else, StyleBranchSelection::Branch(0)],
        )
        .expect("layer 0 else");
    assert_eq!(s2_b.definition.as_deref(), Some("s_alt"));
}

#[test]
fn record_results_are_typed_and_two_record_types_mismatch() {
    let preamble = "record Item { id: int, label: string = \"a\" }\nrecord Other { id: int }";
    let analysis = valid(&component(
        preamble,
        r#"state pick: bool = true
        derived chosen = if pick { Item(id: 1) } else { Item(id: 2, label: "b") }
        state current: Item = if pick { Item(id: 3) } else { Item(id: 4) }"#,
    ));
    assert_eq!(field_type_label(&analysis, "chosen"), "Item");
    assert_eq!(field_type_label(&analysis, "current"), "Item");

    expect(
        &component(
            preamble,
            "state pick = true\nderived x = if pick { Item(id: 1) } else { Other(id: 2) }",
        ),
        &[("type.mismatch", "Other(id: 2)")],
    );
}

#[test]
fn expected_types_reach_inside_callback_arguments_and_list_elements() {
    // Without the expected `list<float>`, `[1]` would anchor a `list<int>`.
    let callback = r#"component App {
        prop on_pick: action(list<float>)
        state flag: bool = true
        view { Button("go", on_click: { on_pick(if flag { [] } else { [1] }) }) }
    }"#;
    let element = r#"component App {
        state flag: bool = true
        state grid: list<list<float>> = [if flag { [] } else { [1] }]
        view { Text("x") }
    }"#;
    for src in [callback, element] {
        let printed = valid(src).program.expect("validated program").to_string();
        let start = src.find("[1]").expect("list literal") + 1;
        let span = format!("{start}..{}", start + 1);
        let converted = format!("int_to_float(1:int@{span}):float@{span}");
        assert!(
            printed.contains(&converted),
            "missing {converted}:\n{printed}"
        );
    }
}
