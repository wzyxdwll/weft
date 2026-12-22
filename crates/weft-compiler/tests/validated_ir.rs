use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use weft_compiler::program::{
    Action, ActionId, ActionParam, ActionStmt, Align, Assignment, BindingId, CallViewNode,
    Component, ComponentId, ElementViewNode, ExecutableProgram, Field, FieldId, ForViewNode,
    IfBranch, IfViewNode, Invocation, LoopVar, LoopVarId, NodeId, NodeLength, NodeStyle,
    OutletViewNode, ParamId, PropArg, PropArgValue, SlotContent, StyleBinding, TemplatePart, Theme,
    ThemeEntry, ThemeId, ThemeMember, TypedExpr, TypedExprKind, ViewNode, ViewNodeKind,
};
use weft_compiler::{
    analyze_entry, analyze_entry_with_style_sources, analyze_file, analyze_module, analyze_source,
    BuiltinElement, MemoryResolver, Number, StyleColor, StyleNumber, StyleProperty, ThemeToken,
    ThemeTokenKind, ThemeTokenSpec, ThemeTokenValue, ThemeValues, ValueType,
};
use weft_syntax::{BinOp, FieldKind, Span, UnaryOp};

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

fn find_field<'a>(comp: &'a Component, name: &str) -> &'a Field {
    comp.fields()
        .iter()
        .find(|f| f.name() == name)
        .unwrap_or_else(|| panic!("missing field `{name}`"))
}

fn expr_mentions_field(expr: &TypedExpr, target: FieldId) -> bool {
    match expr.kind() {
        TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::String(_)
        | TypedExprKind::ParamRead(_)
        | TypedExprKind::LoopRead(_)
        | TypedExprKind::Theme(_)
        | TypedExprKind::None => false,
        TypedExprKind::FieldRead(id) => *id == target,
        TypedExprKind::Binary { lhs, rhs, .. }
        | TypedExprKind::Compare { lhs, rhs, .. }
        | TypedExprKind::Logical { lhs, rhs, .. } => {
            expr_mentions_field(lhs, target) || expr_mentions_field(rhs, target)
        }
        TypedExprKind::Unary { operand, .. } => expr_mentions_field(operand, target),
        TypedExprKind::Template(parts) => parts.iter().any(|part| match part {
            TemplatePart::Literal(_) | TemplatePart::Param { .. } | TemplatePart::Loop { .. } => {
                false
            }
            TemplatePart::Field { field, .. } => *field == target,
        }),
        TypedExprKind::IntToFloat(inner) => expr_mentions_field(inner, target),
        TypedExprKind::List(items) => items.iter().any(|item| expr_mentions_field(item, target)),
        TypedExprKind::Record { fields, .. } => fields
            .iter()
            .any(|(_, value)| expr_mentions_field(value, target)),
        TypedExprKind::FieldGet { target: base, .. } => expr_mentions_field(base, target),
        TypedExprKind::RecordWith { base, fields } => {
            expr_mentions_field(base, target)
                || fields
                    .iter()
                    .any(|(_, value)| expr_mentions_field(value, target))
        }
        TypedExprKind::ListLen(list) => expr_mentions_field(list, target),
        TypedExprKind::ListAppend { list, item } => {
            expr_mentions_field(list, target) || expr_mentions_field(item, target)
        }
        TypedExprKind::ListRemoveAt { list, index } => {
            expr_mentions_field(list, target) || expr_mentions_field(index, target)
        }
        TypedExprKind::ListSetAt { list, index, item } => {
            expr_mentions_field(list, target)
                || expr_mentions_field(index, target)
                || expr_mentions_field(item, target)
        }
        TypedExprKind::Some(inner)
        | TypedExprKind::OptionIsSome(inner)
        | TypedExprKind::OptionIsNone(inner) => expr_mentions_field(inner, target),
        TypedExprKind::OptionUnwrapOr { option, default } => {
            expr_mentions_field(option, target) || expr_mentions_field(default, target)
        }
        TypedExprKind::If(if_expr) => {
            if_expr.branches().iter().any(|branch| {
                expr_mentions_field(branch.condition(), target)
                    || expr_mentions_field(branch.value(), target)
            }) || expr_mentions_field(if_expr.else_value(), target)
        }
    }
}

/// Test-only numeric evaluator over IR literals, coercions and binary nodes delegating
/// directly to `Number::binary`.
fn eval_numeric_ir(expr: &TypedExpr) -> Result<Number, &'static str> {
    match expr.kind() {
        TypedExprKind::Int(n) => Ok(Number::Int(*n)),
        TypedExprKind::Float(n) => Ok(Number::Float(*n)),
        TypedExprKind::IntToFloat(inner) => match eval_numeric_ir(inner)? {
            Number::Int(n) => Ok(Number::Float(n as f64)),
            Number::Float(n) => Ok(Number::Float(n)),
        },
        TypedExprKind::Binary { op, lhs, rhs } => {
            let l = eval_numeric_ir(lhs)?;
            let r = eval_numeric_ir(rhs)?;
            l.binary(*op, r)
        }
        TypedExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        } => Ok(eval_numeric_ir(operand)?.negate()),
        TypedExprKind::Unary { .. }
        | TypedExprKind::Compare { .. }
        | TypedExprKind::Logical { .. }
        | TypedExprKind::Bool(_)
        | TypedExprKind::String(_)
        | TypedExprKind::FieldRead(_)
        | TypedExprKind::ParamRead(_)
        | TypedExprKind::LoopRead(_)
        | TypedExprKind::Theme(_)
        | TypedExprKind::Template(_)
        | TypedExprKind::List(_)
        | TypedExprKind::Record { .. }
        | TypedExprKind::FieldGet { .. }
        | TypedExprKind::RecordWith { .. }
        | TypedExprKind::ListLen(_)
        | TypedExprKind::ListAppend { .. }
        | TypedExprKind::ListRemoveAt { .. }
        | TypedExprKind::ListSetAt { .. }
        | TypedExprKind::None
        | TypedExprKind::Some(_)
        | TypedExprKind::OptionIsSome(_)
        | TypedExprKind::OptionIsNone(_)
        | TypedExprKind::OptionUnwrapOr { .. }
        | TypedExprKind::If(_) => Err("non-numeric constant expression"),
    }
}

#[test]
fn executable_program_and_all_ir_types_are_send_sync_static() {
    fn assert_send_sync_static<T: Send + Sync + 'static>() {}

    assert_send_sync_static::<ExecutableProgram>();
    assert_send_sync_static::<ComponentId>();
    assert_send_sync_static::<FieldId>();
    assert_send_sync_static::<NodeId>();
    assert_send_sync_static::<ActionId>();
    assert_send_sync_static::<BindingId>();
    assert_send_sync_static::<ParamId>();
    assert_send_sync_static::<LoopVarId>();
    assert_send_sync_static::<LoopVar>();
    assert_send_sync_static::<Align>();
    assert_send_sync_static::<NodeLength>();
    assert_send_sync_static::<NodeStyle>();
    assert_send_sync_static::<StyleBinding>();
    assert_send_sync_static::<TemplatePart>();
    assert_send_sync_static::<TypedExpr>();
    assert_send_sync_static::<TypedExprKind>();
    assert_send_sync_static::<Assignment>();
    assert_send_sync_static::<Invocation>();
    assert_send_sync_static::<ActionStmt>();
    assert_send_sync_static::<ActionParam>();
    assert_send_sync_static::<Action>();
    assert_send_sync_static::<ElementViewNode>();
    assert_send_sync_static::<PropArgValue>();
    assert_send_sync_static::<PropArg>();
    assert_send_sync_static::<SlotContent>();
    assert_send_sync_static::<CallViewNode>();
    assert_send_sync_static::<OutletViewNode>();
    assert_send_sync_static::<IfBranch>();
    assert_send_sync_static::<IfViewNode>();
    assert_send_sync_static::<ForViewNode>();
    assert_send_sync_static::<ViewNodeKind>();
    assert_send_sync_static::<ViewNode>();
    assert_send_sync_static::<Field>();
    assert_send_sync_static::<Component>();
    assert_send_sync_static::<ThemeId>();
    assert_send_sync_static::<ThemeEntry>();
    assert_send_sync_static::<Theme>();
    assert_send_sync_static::<ThemeMember>();
    assert_send_sync_static::<ThemeToken>();
    assert_send_sync_static::<ThemeTokenKind>();
    assert_send_sync_static::<ThemeTokenSpec>();
    assert_send_sync_static::<ThemeTokenValue>();
    assert_send_sync_static::<ThemeValues>();
    assert_send_sync_static::<StyleColor>();
    assert_send_sync_static::<StyleNumber>();
}

// ============================================================================
// Acceptance test 1: Validation boundary across module graphs
// ============================================================================

#[test]
fn boundary_rejects_unused_semantic_and_syntax_errors_in_imports_and_recovers_on_repair() {
    let entry = Path::new("app.wf");
    let dep = Path::new("styles.wf");
    let app_src = concat!(
        "import \"styles.wf\" { card }\n",
        "component App {\n",
        "    view {\n",
        "        Column.use(card) { Text(\"ok\") }\n",
        "    }\n",
        "}\n",
    );

    // 1a. Unused `pub style` with a semantic error (unknown style reference).
    let broken_unused_style =
        "pub style card { bg: #123 }\npub style unused { use: missing_style }\n";
    let mut resolver = MemoryResolver {
        files: [
            (PathBuf::from("app.wf"), app_src.to_string()),
            (PathBuf::from("styles.wf"), broken_unused_style.to_string()),
        ]
        .into(),
    };
    let out = analyze_entry(&resolver, entry).expect("analyze entry");
    assert!(out.program.is_none());
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].code, "style.unknown_reference");
    assert_eq!(out.diagnostics[0].file.as_deref(), Some(dep));
    assert_eq!(
        slice(broken_unused_style, out.diagnostics[0].span),
        "use: missing_style"
    );
    // Partial analysis remains available for editor / tooling consumers.
    assert_eq!(out.document.components.len(), 1);
    assert_eq!(out.module.components.len(), 1);
    assert!(out.module.visible_styles.contains_key("card"));

    // 1b. Unused component in dependency with an undefined identifier.
    let broken_unused_comp = concat!(
        "pub style card { bg: #123 }\n",
        "component Unused { view { Text(ghost_field) } }\n",
    );
    resolver
        .files
        .insert(PathBuf::from("styles.wf"), broken_unused_comp.to_string());
    let out = analyze_entry(&resolver, entry).expect("analyze entry");
    assert!(out.program.is_none());
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].code, "name.undefined");
    assert_eq!(out.diagnostics[0].file.as_deref(), Some(dep));
    assert_eq!(
        slice(broken_unused_comp, out.diagnostics[0].span),
        "ghost_field"
    );
    assert_eq!(out.document.components.len(), 1);
    assert!(out.module.visible_styles.contains_key("card"));

    // 1c. Repair dependency -> program now exists; `analyze_module` still carries no program.
    let valid_styles = "pub style card { bg: #123 }\n";
    resolver
        .files
        .insert(PathBuf::from("styles.wf"), valid_styles.to_string());
    let repaired = analyze_entry(&resolver, entry).expect("analyze repaired entry");
    assert!(repaired.diagnostics.is_empty());
    let program = repaired.program.as_ref().expect("validated program");
    assert_eq!(program.entry_file(), Some(entry));
    let runnable = program.runnable_component().expect("runnable component");
    assert_eq!(program.component(runnable).name(), "App");
    assert_eq!(program.component(runnable).file(), Some(entry));

    // `analyze_module` never carries a program even for a valid graph (including when module == entry).
    let dep_mod = analyze_module(&resolver, entry, dep).expect("analyze dependency module");
    assert!(dep_mod.diagnostics.is_empty());
    assert!(dep_mod.program.is_none());
    let entry_mod = analyze_module(&resolver, entry, entry).expect("analyze entry via module api");
    assert!(entry_mod.diagnostics.is_empty());
    assert!(entry_mod.program.is_none());

    // 1d. Repeat with a syntax error in the dependency.
    let broken_syntax = "pub style card { bg: #123 }\ncomponent Broken { view { @ } }\n";
    resolver
        .files
        .insert(PathBuf::from("styles.wf"), broken_syntax.to_string());
    let syntax_out = analyze_entry(&resolver, entry).expect("analyze syntax-broken graph");
    assert!(syntax_out.program.is_none());
    assert_eq!(syntax_out.diagnostics.len(), 1);
    assert_eq!(syntax_out.diagnostics[0].code, "syntax.character");
    assert_eq!(syntax_out.diagnostics[0].file.as_deref(), Some(dep));
    assert_eq!(slice(broken_syntax, syntax_out.diagnostics[0].span), "@");
    assert_eq!(syntax_out.document.components.len(), 1);
    assert!(syntax_out.module.visible_styles.contains_key("card"));

    // Repair again -> program exists once more.
    resolver
        .files
        .insert(PathBuf::from("styles.wf"), valid_styles.to_string());
    let repaired_again = analyze_entry(&resolver, entry).expect("analyze repaired graph");
    assert!(repaired_again.diagnostics.is_empty());
    assert!(repaired_again.program.is_some());
}

// ============================================================================
// Acceptance test 2: Invariant `program.is_some() == diagnostics.is_empty()`
// ============================================================================

fn flat_sum_component(terms: usize) -> String {
    let expr = vec!["1"; terms].join(" + ");
    format!("component Sum{terms} {{ state s: int = {expr} view {{ Text(\"{{s}}\") }} }}")
}

#[test]
fn validation_invariant_holds_across_wp1_wp2_r1_counter_and_style_only_entries() {
    let huge_int = "99999999999999999999";
    let huge_float = format!("{}.0", "9".repeat(320));
    let wp2_overflow_int = format!(
        concat!(
            "component OverflowInt {{\n",
            "    state n: int = 10 / {huge_int}\n",
            "    state other: int = missing_name\n",
            "    view {{ Column(width: 10 / {huge_int}) {{ Text(\"{{n}}\") }} }}\n",
            "}}\n",
        ),
        huge_int = huge_int,
    );
    let wp2_overflow_float = format!(
        concat!(
            "style bad {{ padding: {huge_float} }}\n",
            "component OverflowFloat {{\n",
            "    state f: float = 10.0 / {huge_float}\n",
            "    state other: int = missing_float_peer\n",
            "    view {{ Text(\"{{f}}\") }}\n",
            "}}\n",
        ),
        huge_float = huge_float,
    );
    let sum64 = flat_sum_component(64);
    let sum65 = flat_sum_component(65);

    let sources: Vec<(&str, &str)> = vec![
        // Baseline parity table cases (all 20 cases)
        (
            "wp1_int_math",
            r#"component IntMath {
                state add: int = 3 + 4
                state sub: int = 3 - 10
                state mul: int = 6 * 7
                state div_pos: int = 7 / 2
                state div_neg: int = (0 - 7) / 2
                state max_sat: int = 9223372036854775807 + 1
                state min_val: int = 0 - 9223372036854775807 - 1
                state min_sat: int = min_val - 1
                state min_div_neg1: int = min_val / (0 - 1)
                view { Text("{add},{sub},{mul},{div_pos},{div_neg}") }
            }"#,
        ),
        (
            "wp1_float_math",
            r#"component FloatMath {
                state declared: float = 1
                state inferred_mix = 1 + 0.5
                derived third: float = 1.0 / 3.0
                derived half = declared / 2
                view { Text("{third}") }
            }"#,
        ),
        (
            "wp1_inferred_float_assign",
            r#"component InferredFloat {
                state f = 2.0
                derived half = f / 2
                view {
                    Column {
                        Text("{half}")
                        Button("SetOne", on_click: { f = 1 })
                    }
                }
            }"#,
        ),
        (
            "wp1_div_zero_init",
            r#"component DivZeroInit { state z: int = 0 state n: int = 1 / z view { Text("{n}") } }"#,
        ),
        (
            "wp1_div_zero_derived",
            r#"component DivZeroDerived { state z: int = 0 derived d: int = 1 / z view { Text("{d}") } }"#,
        ),
        (
            "wp1_div_zero_action",
            r#"component DivZeroAction { state z: int = 0 state n: int = 1 view { Button("Boom", on_click: { n = 1 / z }) } }"#,
        ),
        (
            "wp1_div_zero_literal",
            r#"component DivZeroLiteral { state a: int = 1 / 0 derived b: int = 1 / 0 view { Button("Boom", on_click: { a = 1 / 0 }) } }"#,
        ),
        (
            "wp1_nonliteral_div_zero_field",
            r#"component FoldGapField { state n: int = 1 / (2 - 2) view { Text("{n}") } }"#,
        ),
        (
            "wp1_nonliteral_div_zero_style",
            r#"component FoldGapStyle { view { Column(padding: 1 / (2 - 2)) { Text("hi") } } }"#,
        ),
        (
            "wp1_overflow_divisor",
            r#"component OverflowDiv { state n: int = 10 / 99999999999999999999 view { Text("{n}") } }"#,
        ),
        (
            "wp1_interp_ident",
            r#"component InterpIdent { state count: int = 42 view { Text("count={count}") } }"#,
        ),
        (
            "wp1_interp_escaped_brace",
            r#"component InterpEscapedBrace { state count: int = 42 view { Text("\{count}") } }"#,
        ),
        (
            "wp1_interp_multibyte",
            "component InterpMultibyte {\n    state count: int = 7\n    view { Text(\"\u{8ba1}\u{6570} {count} \u{2713}\") }\n}",
        ),
        (
            "wp1_interp_empty_braces",
            r#"component InterpEmptyBraces { view { Text("empty {}") } }"#,
        ),
        (
            "wp1_unary_minus",
            r#"component UnaryMinus { state x: int = -1 view { Text("{x}") } }"#,
        ),
        (
            "wp1_comparison",
            r#"component ComparisonOp { state n: int = 5 derived big: bool = n > 3 view { Text("{big}") } }"#,
        ),
        ("wp1_flat_sum_64", sum64.as_str()),
        ("wp1_flat_sum_65", sum65.as_str()),
        (
            "wp1_derived_forward",
            r#"component DerivedFieldOrder { derived b: int = a * 2 derived a: int = n + 1 state n: int = 1 view { Text("{a},{b}") } }"#,
        ),
        (
            "wp1_state_reads_later",
            r#"component StateFieldOrder { state first: int = second + 1 state second: int = 10 view { Text("{first},{second}") } }"#,
        ),
        // Span & recovery test sources
        (
            "wp2_exact_spans",
            concat!(
                "component ExactSpans {\n",
                "    state count: int = 1\n",
                "    derived imm: int = count\n",
                "    derived nested = (1 + missing_left) * (missing_right + missing_left)\n",
                "    derived bad_op = 1 + (\"txt\" + 2)\n",
                "    derived bad_div = 1 + (10 / 0)\n",
                "    derived bad_act = 1 + { count = 2 }\n",
                "    state field_mismatch: int = \"wrong\"\n",
                "    view {\n",
                "        Column(align: middle, gap: \"wide\", width: 1 + (4 / (3 - 3)), height: 0 - 1) {\n",
                "            Text(\"中文😀\\n\\\"quote\\\" {missing} 结束 {missing}\")\n",
                "            Button(\"Go\", on_click: { ghost = 1, imm = 2, count = \"bad\" })\n",
                "        }\n",
                "    }\n",
                "}\n",
            ),
        ),
        ("wp2_overflow_int", wp2_overflow_int.as_str()),
        ("wp2_overflow_float", wp2_overflow_float.as_str()),
        (
            "wp2_control_div_zero",
            "component Control { state n: int = 10 / 0 view { Text(\"{n}\") } }",
        ),
        (
            "wp2_comparison_and_later",
            concat!(
                "component ComparisonAndLater {\n",
                "    state n: int = 5\n",
                "    derived big: bool = n > 3\n",
                "    derived later_undef: int = unknown_later\n",
                "    state later_type: int = \"wrong\"\n",
                "    view { Text(\"{big}\") }\n",
                "}\n",
            ),
        ),
        ("wp2_trailing_style", "style s { padding: 4 @ }"),
        (
            "wp2_trailing_arg",
            "component A { view { Column(gap: 12 @) { Text(\"x\") } } }",
        ),
        // R1 table: Group A (1..=14) and Group B (15..=24)
        (
            "r1_01",
            "import \"styles.wf\" { card @ }\ncomponent A { view { Text(\"x\") } }",
        ),
        (
            "r1_02",
            "component A { state @count = 1 view { Text(\"x\") } }",
        ),
        (
            "r1_03",
            "component A { state n: @int = 1 view { Text(\"x\") } }",
        ),
        ("r1_04", "component A { view { Text @(\"x\") } }"),
        ("r1_05", "component A { view { Text(\"x\").@size(4) } }"),
        ("r1_06", "component A @ { view { Text(\"x\") } }"),
        ("r1_07", "@ component A { view { Text(\"x\") } }"),
        (
            "r1_08",
            "style s { padding: @ 4 }\ncomponent A { view { Text(\"x\").use(s) } }",
        ),
        (
            "r1_09",
            "style s { padding @: 4 }\ncomponent A { view { Text(\"x\").use(s) } }",
        ),
        (
            "r1_10",
            "style s @ { padding: 4 }\ncomponent A { view { Text(\"x\").use(s) } }",
        ),
        (
            "r1_11",
            "component A { state n = 1 view { Button(\"x\", on_click: { n @= 1 }) } }",
        ),
        ("r1_12", "component A { view { Text(\"x\") } } $"),
        ("r1_13", "component A { view @ { Text(\"x\") } }"),
        (
            "r1_14",
            "component A { view { Column { @ Text(\"x\") } } }",
        ),
        (
            "r1_15",
            "component A { view { Column(gap: 12 @) { Text(\"x\") } } }",
        ),
        (
            "r1_16",
            "component A { state n = 1 view { Button(\"x\", on_click: { n = n @ 1 }) } }",
        ),
        (
            "r1_17",
            "component A { state n = 1 derived d: bool = n >> 3 view { Text(\"x\") } }",
        ),
        (
            "r1_18",
            "component A { state n = 1 derived d: bool = n >= 3 view { Text(\"x\") } }",
        ),
        (
            "r1_19",
            "component A { derived d = 1 > 2 derived e: int = \"s\" view { Text(\"x\") } }",
        ),
        (
            "r1_20",
            "component A { state b = true derived d = b && b view { Text(\"x\") } }",
        ),
        ("r1_21", "component A { view { Text(\"x\" @ \"y\") } }"),
        (
            "r1_22",
            "component A { state n = 1 derived d = (n > 1) + 2 view { Text(\"x\") } }",
        ),
        (
            "r1_23",
            "component A { state n = 1 derived d: bool = n > state m = zz view { Text(\"x\") } }",
        ),
        (
            "r1_24",
            "component A { prop p: int = 1 ~ state n = 1 view { Text(\"{p} {zz}\") } }",
        ),
    ];

    for &(name, src) in &sources {
        let out = analyze_source(src);
        assert_eq!(
            out.program.is_some(),
            out.diagnostics.is_empty(),
            "invariant violated on `{name}`: program_some={} diags={}",
            out.program.is_some(),
            out.diagnostics.len()
        );
    }

    // RFC 0004 changed r1_17..r1_20, r1_22 and r1_23 on purpose: `>`, `>=`, `&&` and a trailing
    // `>` are operators now, so only some of these sources remain invalid. The invariant above
    // holds for each; this pins which side of it each one lands on.
    for (name, valid) in [
        ("r1_17", false),
        ("r1_18", true),
        ("r1_19", false),
        ("r1_20", true),
        ("r1_22", false),
        ("r1_23", false),
    ] {
        let (_, src) = sources
            .iter()
            .find(|(candidate, _)| *candidate == name)
            .unwrap_or_else(|| panic!("missing source `{name}`"));
        assert_eq!(analyze_source(src).program.is_some(), valid, "{name}");
    }

    // R1 case 1 with a real MemoryResolver graph as well.
    let r1_graph = MemoryResolver {
        files: [
            (
                PathBuf::from("app.wf"),
                "import \"styles.wf\" { card @ }\ncomponent A { view { Text(\"x\") } }".into(),
            ),
            (PathBuf::from("styles.wf"), "pub style card {}".into()),
        ]
        .into(),
    };
    let r1_out = analyze_entry(&r1_graph, Path::new("app.wf")).expect("analyze r1 graph");
    assert_eq!(r1_out.program.is_some(), r1_out.diagnostics.is_empty());
    assert!(r1_out.program.is_none());

    // `examples/counter/app.wf`
    let counter_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter/app.wf");
    let counter_out = analyze_file(&counter_path).expect("analyze counter example");
    assert!(counter_out.diagnostics.is_empty());
    let counter_prog = counter_out
        .program
        .as_ref()
        .expect("counter example program");
    assert_eq!(
        counter_out.program.is_some(),
        counter_out.diagnostics.is_empty()
    );
    assert_eq!(counter_prog.components().len(), 1);
    let comp_id = counter_prog
        .runnable_component()
        .expect("counter runnable component");
    assert_eq!(counter_prog.component(comp_id).name(), "Counter");

    // Style-only entry yields a valid program with zero components and no runnable component.
    let style_only_src = "pub style card { padding: 12 bg: #1e293b }";
    let style_only_inline = analyze_source(style_only_src);
    assert!(style_only_inline.diagnostics.is_empty());
    let inline_prog = style_only_inline
        .program
        .as_ref()
        .expect("style-only program");
    assert!(inline_prog.components().is_empty());
    assert!(inline_prog.runnable_component().is_none());
    assert_eq!(inline_prog.to_string(), "program runnable=none");

    let style_only_graph = MemoryResolver {
        files: [(PathBuf::from("theme.wf"), style_only_src.into())].into(),
    };
    let style_only_entry =
        analyze_entry(&style_only_graph, Path::new("theme.wf")).expect("analyze style-only entry");
    assert!(style_only_entry.diagnostics.is_empty());
    let entry_prog = style_only_entry
        .program
        .as_ref()
        .expect("style-only entry program");
    assert!(entry_prog.components().is_empty());
    assert!(entry_prog.runnable_component().is_none());
    assert_eq!(
        entry_prog.to_string(),
        "program file=theme.wf runnable=none"
    );
}

// ============================================================================
// Acceptance test 3: Semantics on the IR directly
// ============================================================================

#[test]
fn coercion_wraps_complete_initializers_derived_and_action_rhs_only() {
    let src = concat!(
        "component Coercions {\n",
        "    prop p: float = 3\n",
        "    state f: float = 1\n",
        "    state f_sum: float = 1 + 2\n",
        "    state inferred = 2.0\n",
        "    state n: int = 7\n",
        "    derived d: float = n / 2\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"{f}\")\n",
        "            Button(\"Go\", on_click: { f = n + 1, inferred = 4 * 5 })\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.diagnostics.is_empty());
    let prog = out.program.as_ref().expect("program");
    let comp = prog.component(prog.runnable_component().expect("runnable"));

    // `prop p: float = 3` -> IntToFloat(Int(3))
    let p_init = find_field(comp, "p").init().expect("p init");
    assert_eq!(p_init.ty(), ValueType::Float);
    let TypedExprKind::IntToFloat(inner) = p_init.kind() else {
        panic!("expected IntToFloat on prop p");
    };
    assert_eq!(inner.ty(), ValueType::Int);
    assert!(matches!(inner.kind(), TypedExprKind::Int(3)));

    // `state f: float = 1` -> IntToFloat(Int(1))
    let f_init = find_field(comp, "f").init().expect("f init");
    assert_eq!(f_init.ty(), ValueType::Float);
    let TypedExprKind::IntToFloat(inner) = f_init.kind() else {
        panic!("expected IntToFloat on state f");
    };
    assert_eq!(inner.ty(), ValueType::Int);
    assert!(matches!(inner.kind(), TypedExprKind::Int(1)));

    // `state f_sum: float = 1 + 2` -> IntToFloat(Binary(Add, Int(1), Int(2))) (no inner coercions)
    let f_sum_init = find_field(comp, "f_sum").init().expect("f_sum init");
    assert_eq!(f_sum_init.ty(), ValueType::Float);
    let TypedExprKind::IntToFloat(inner) = f_sum_init.kind() else {
        panic!("expected IntToFloat around complete expression `1 + 2`");
    };
    let TypedExprKind::Binary { op, lhs, rhs } = inner.kind() else {
        panic!("expected Binary inside IntToFloat");
    };
    assert_eq!(*op, BinOp::Add);
    assert!(matches!(lhs.kind(), TypedExprKind::Int(1)));
    assert!(matches!(rhs.kind(), TypedExprKind::Int(2)));

    // `derived d: float = n / 2` -> IntToFloat(Binary(Div, FieldRead(n), Int(2)))
    let n_id = find_field(comp, "n").id();
    let d_init = find_field(comp, "d").init().expect("d init");
    assert_eq!(d_init.ty(), ValueType::Float);
    let TypedExprKind::IntToFloat(inner) = d_init.kind() else {
        panic!("expected IntToFloat around derived `n / 2`");
    };
    let TypedExprKind::Binary { op, lhs, rhs } = inner.kind() else {
        panic!("expected Binary inside derived IntToFloat");
    };
    assert_eq!(*op, BinOp::Div);
    assert!(matches!(lhs.kind(), TypedExprKind::FieldRead(id) if *id == n_id));
    assert!(matches!(rhs.kind(), TypedExprKind::Int(2)));

    // Action assignments `{ f = n + 1, inferred = 4 * 5 }` each wrap their whole RHS.
    let f_id = find_field(comp, "f").id();
    let inferred_id = find_field(comp, "inferred").id();
    assert_eq!(comp.actions().len(), 1);
    let assigns: Vec<&Assignment> = comp.actions()[0]
        .statements()
        .iter()
        .map(|stmt| match stmt {
            ActionStmt::Assign(a) => a,
            ActionStmt::Invoke(_) => panic!("expected assignment statement"),
        })
        .collect();
    assert_eq!(assigns.len(), 2);

    assert_eq!(assigns[0].target(), f_id);
    assert_eq!(assigns[0].value().ty(), ValueType::Float);
    let TypedExprKind::IntToFloat(rhs0) = assigns[0].value().kind() else {
        panic!("expected IntToFloat on `f = n + 1`");
    };
    let TypedExprKind::Binary { op, lhs, rhs } = rhs0.kind() else {
        panic!("expected Binary inside action IntToFloat");
    };
    assert_eq!(*op, BinOp::Add);
    assert!(matches!(lhs.kind(), TypedExprKind::FieldRead(id) if *id == n_id));
    assert!(matches!(rhs.kind(), TypedExprKind::Int(1)));

    assert_eq!(assigns[1].target(), inferred_id);
    assert_eq!(assigns[1].value().ty(), ValueType::Float);
    let TypedExprKind::IntToFloat(rhs1) = assigns[1].value().kind() else {
        panic!("expected IntToFloat on `inferred = 4 * 5`");
    };
    assert!(matches!(
        rhs1.kind(),
        TypedExprKind::Binary { op: BinOp::Mul, .. }
    ));
}

#[test]
fn forward_derived_order_and_deps_match_compiled_component() {
    let src = concat!(
        "component ForwardOrder {\n",
        "    derived b: int = a * 2\n",
        "    derived a: int = n + 1\n",
        "    state n: int = 1\n",
        "    prop p: string = \"ok\"\n",
        "    view { Text(\"{p}:{b}\") }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.diagnostics.is_empty());
    let prog = out.program.as_ref().expect("program");
    let comp = prog.component(prog.runnable_component().expect("runnable"));
    let compiled = &out.module.components[0];

    let a_id = find_field(comp, "a").id();
    let b_id = find_field(comp, "b").id();
    let n_id = find_field(comp, "n").id();
    let p_id = find_field(comp, "p").id();

    // Interleaved prop/state initialization order preserved.
    assert_eq!(comp.init_order(), &[n_id, p_id]);
    // Derived evaluation order puts `a` before `b`.
    assert_eq!(comp.derived_order(), &[a_id, b_id]);
    assert_eq!(comp.derived_deps(a_id), &[n_id]);
    assert_eq!(comp.derived_deps(b_id), &[a_id]);

    // Exact match against `CompiledComponent` after mapping names to `FieldId`s.
    let name_to_id: BTreeMap<&str, FieldId> =
        comp.fields().iter().map(|f| (f.name(), f.id())).collect();
    let expected_order: Vec<FieldId> = compiled
        .derived_order
        .iter()
        .map(|name| name_to_id[name.as_str()])
        .collect();
    assert_eq!(comp.derived_order(), expected_order.as_slice());

    for (name, deps) in &compiled.derived_deps {
        let field_id = name_to_id[name.as_str()];
        let expected_deps: Vec<FieldId> = deps.iter().map(|dep| name_to_id[dep.as_str()]).collect();
        assert_eq!(comp.derived_deps(field_id), expected_deps.as_slice());
    }
}

#[test]
fn ir_arithmetic_evaluator_matches_saturation_truncation_and_coercion_semantics() {
    let src = concat!(
        "component Arith {\n",
        "    state max_sat: int = 9223372036854775807 + 1\n",
        "    state min_sat: int = 0 - 9223372036854775807 - 1 - 1\n",
        "    state div_pos: int = 7 / 2\n",
        "    state div_neg: int = (0 - 7) / 2\n",
        "    state coerced_div: float = 7 / 2\n",
        "    state mixed_div: float = 7 / 2.0\n",
        "    view { Text(\"{max_sat}\") }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.diagnostics.is_empty());
    let prog = out.program.as_ref().expect("program");
    let comp = prog.component(prog.runnable_component().expect("runnable"));

    let eval_field = |name: &str| {
        let init = find_field(comp, name).init().expect("field init");
        eval_numeric_ir(init).expect("evaluate numeric IR")
    };

    assert_eq!(eval_field("max_sat"), Number::Int(i64::MAX));
    assert_eq!(eval_field("min_sat"), Number::Int(i64::MIN));
    assert_eq!(eval_field("div_pos"), Number::Int(3));
    assert_eq!(eval_field("div_neg"), Number::Int(-3));
    // Coercion wraps the complete `7 / 2` int division (producing 3.0, not 3.5).
    assert_eq!(eval_field("coerced_div"), Number::Float(3.0));
    // Mixed int/float binary expression evaluates in float directly (3.5) with no IntToFloat node.
    assert!(!matches!(
        find_field(comp, "mixed_div")
            .init()
            .expect("mixed_div")
            .kind(),
        TypedExprKind::IntToFloat(_)
    ));
    assert_eq!(eval_field("mixed_div"), Number::Float(3.5));
}

#[test]
fn phase_distinction_preserves_state_initializer_vs_legacy_dimension_folding() {
    let state_src = "component S { state x: int = 1 / (2 - 2) view { Text(\"{x}\") } }";
    let state_out = analyze_source(state_src);
    assert!(state_out.diagnostics.is_empty());
    let prog = state_out.program.as_ref().expect("valid state IR program");
    let comp = prog.component(prog.runnable_component().expect("runnable"));
    let x_init = find_field(comp, "x").init().expect("x init");
    assert_eq!(
        eval_numeric_ir(x_init),
        Number::Int(1).binary(BinOp::Div, Number::Int(0))
    );

    let style_src = "component S { view { Column(padding: 1 / (2 - 2)) { Text(\"ok\") } } }";
    let style_out = analyze_source(style_src);
    assert!(style_out.program.is_none());
    let codes: Vec<&str> = style_out.diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(codes, vec!["style.value"]);
}

#[test]
fn templates_never_simplify_to_field_reads_and_preserve_repeated_refs_braces_and_escapes() {
    let src = concat!(
        "component Tpl {\n",
        "    state s: string = \"hello\"\n",
        "    state a: int = 1\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"{s}\")\n",
        "            Text(\"{a}{a}{}\")\n",
        "            Text(\"\\{a}\")\n",
        "            Text(s)\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.diagnostics.is_empty());
    let prog = out.program.as_ref().expect("program");
    let comp = prog.component(prog.runnable_component().expect("runnable"));
    let s_id = find_field(comp, "s").id();
    let a_id = find_field(comp, "a").id();

    let root = comp.node(comp.view_roots()[0]).as_element().expect("root");
    assert_eq!(root.children().len(), 4);

    // `"{s}"` lowers to Template([Field(s)]), NOT FieldRead(s).
    let n0 = comp.node(root.children()[0]).as_element().expect("n0");
    let label0 = n0.label().expect("label 0");
    assert_eq!(label0.ty(), ValueType::String);
    let TypedExprKind::Template(parts0) = label0.kind() else {
        panic!("expected `\"{{s}}\"` to lower to Template, not FieldRead");
    };
    assert_eq!(parts0.len(), 1);
    let TemplatePart::Field { field, span } = parts0[0] else {
        panic!("expected field part");
    };
    assert_eq!(field, s_id);
    assert_eq!(slice(src, span), "s");

    // `"{a}{a}{}"` keeps both `a` references (distinct spans) and literal `{}`.
    let n1 = comp.node(root.children()[1]).as_element().expect("n1");
    let TypedExprKind::Template(parts1) = n1.label().expect("label 1").kind() else {
        panic!("expected Template for `\"{{a}}{{a}}{{}}\"`");
    };
    assert_eq!(parts1.len(), 3);
    let TemplatePart::Field {
        field: f_first,
        span: s_first,
    } = parts1[0]
    else {
        panic!("expected first field ref");
    };
    let TemplatePart::Field {
        field: f_second,
        span: s_second,
    } = parts1[1]
    else {
        panic!("expected second field ref");
    };
    assert_eq!(f_first, a_id);
    assert_eq!(f_second, a_id);
    assert_ne!(s_first, s_second);
    assert_eq!(slice(src, s_first), "a");
    assert_eq!(slice(src, s_second), "a");
    assert_eq!(parts1[2], TemplatePart::Literal("{}".to_string()));

    // `"\{a}"` keeps baseline template behavior: still interpolates `a` with exact byte span.
    let n2 = comp.node(root.children()[2]).as_element().expect("n2");
    let TypedExprKind::Template(parts2) = n2.label().expect("label 2").kind() else {
        panic!("expected Template for `\"\\{{a}}\"`");
    };
    assert_eq!(parts2.len(), 1);
    let TemplatePart::Field {
        field: f_esc,
        span: s_esc,
    } = parts2[0]
    else {
        panic!("expected escaped-brace interpolation");
    };
    assert_eq!(f_esc, a_id);
    assert_eq!(slice(src, s_esc), "a");

    // Direct identifier `Text(s)` lowers to `FieldRead(s_id)`.
    let n3 = comp.node(root.children()[3]).as_element().expect("n3");
    assert!(matches!(
        n3.label().expect("label 3").kind(),
        TypedExprKind::FieldRead(id) if *id == s_id
    ));
}

// ============================================================================
// Acceptance test 4: Surviving bindings, styles, and immutable targets
// ============================================================================

#[test]
fn surviving_bindings_prune_overridden_args_and_reject_immutable_action_targets() {
    let src = concat!(
        "component Bindings {\n",
        "    state p: int = 4\n",
        "    state z: int = 0\n",
        "    view {\n",
        "        Column(padding: p, width: 1 / z).padding_x(12).width(160) {\n",
        "            Text(\"p={p}\")\n",
        "            Button(\"+\", on_click: { p = p + 1 })\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.diagnostics.is_empty());
    let prog = out.program.as_ref().expect("program");
    let comp = prog.component(prog.runnable_component().expect("runnable"));

    let p_id = find_field(comp, "p").id();
    let z_id = find_field(comp, "z").id();

    let col = comp.node(comp.view_roots()[0]).as_element().expect("col");
    assert_eq!(col.element(), BuiltinElement::Column);
    assert_eq!(col.selector(), "view[0]");
    assert_eq!(col.children().len(), 2);

    // Width fixed at 160, horizontal padding fixed at 12, vertical padding bound to `p`.
    assert_eq!(col.style().width(), Some(NodeLength::Px(160.0)));
    assert_eq!(col.style().padding_x(), Some(NodeLength::Px(12.0)));
    assert_eq!(col.bindings().len(), 1);
    let binding_id = col.bindings()[0];
    assert_eq!(
        col.style().padding_y(),
        Some(NodeLength::Binding(binding_id))
    );

    let binding = comp.binding(binding_id);
    assert_eq!(binding.id(), binding_id);
    assert_eq!(binding.arg_name(), "padding");
    assert_eq!(binding.arg_index(), 0);
    assert_eq!(slice(src, binding.span()), "padding: p");
    assert!(matches!(
        binding.expr().kind(),
        TypedExprKind::FieldRead(id) if *id == p_id
    ));

    // Nothing reads `z` in any surviving node binding.
    for b in comp.bindings() {
        assert!(!expr_mentions_field(b.expr(), z_id));
    }

    // Text("p={p}") -> Literal("p="), Field(p_id).
    let text_node = comp.node(col.children()[0]).as_element().expect("text");
    assert_eq!(text_node.element(), BuiltinElement::Text);
    assert_eq!(text_node.selector(), "view[0].0");
    let TypedExprKind::Template(parts) = text_node.label().expect("text label").kind() else {
        panic!("expected template on Text");
    };
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0], TemplatePart::Literal("p=".to_string()));
    let TemplatePart::Field { field, span } = parts[1] else {
        panic!("expected field ref in Text");
    };
    assert_eq!(field, p_id);
    assert_eq!(slice(src, span), "p");

    // Button("+", on_click: { p = p + 1 }) targets `p_id`.
    let btn_node = comp.node(col.children()[1]).as_element().expect("btn");
    assert_eq!(btn_node.element(), BuiltinElement::Button);
    assert_eq!(btn_node.selector(), "view[0].1");
    let action_id = btn_node.on_click().expect("button action");
    let action = comp.action(action_id);
    assert_eq!(action.statements().len(), 1);
    let ActionStmt::Assign(assign) = &action.statements()[0] else {
        panic!("expected assignment statement");
    };
    assert_eq!(assign.target(), p_id);

    // Changing the button's target to a `prop` or `derived` yields `action.immutable` and no program.
    for bad_src in [
        concat!(
            "component BadProp {\n",
            "    prop p: int = 4\n",
            "    view { Button(\"+\", on_click: { p = p + 1 }) }\n",
            "}\n",
        ),
        concat!(
            "component BadDerived {\n",
            "    state x: int = 4\n",
            "    derived d: int = x + 1\n",
            "    view { Button(\"+\", on_click: { d = x + 2 }) }\n",
            "}\n",
        ),
    ] {
        let bad = analyze_source(bad_src);
        assert!(bad.program.is_none());
        let codes: Vec<&str> = bad.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, vec!["action.immutable"]);
    }
}

// ============================================================================
// Acceptance test 5: Style source query with shared binding and unfolded gap
// ============================================================================

#[test]
fn style_source_query_returns_program_unfolded_gap_shared_padding_binding_and_source() {
    let src = concat!(
        "component Layout {\n",
        "    state p: int = 4\n",
        "    state z: int = 0\n",
        "    view {\n",
        "        Row(gap: 1 + 2, width: 1 / z, padding: p).width(160)\n",
        "    }\n",
        "}\n",
    );
    let resolver = MemoryResolver {
        files: [(PathBuf::from("app.wf"), src.to_string())].into(),
    };
    let (analysis, sources) = analyze_entry_with_style_sources(
        &resolver,
        Path::new("app.wf"),
        StyleProperty::parse("padding_y").expect("padding_y property"),
    )
    .expect("analyze with style sources");

    assert!(analysis.diagnostics.is_empty());
    let prog = analysis.program.as_ref().expect("program");
    let comp = prog.component(prog.runnable_component().expect("runnable"));
    let p_id = find_field(comp, "p").id();
    let z_id = find_field(comp, "z").id();
    let row = comp.node(comp.view_roots()[0]).as_element().expect("row");

    // `gap` stays a Binary expression (1 + 2), never constant-folded.
    let gap = row.gap().expect("row gap");
    assert_eq!(gap.ty(), ValueType::Int);
    let TypedExprKind::Binary { op, lhs, rhs } = gap.kind() else {
        panic!("expected Binary for `gap: 1 + 2`");
    };
    assert_eq!(*op, BinOp::Add);
    assert!(matches!(lhs.kind(), TypedExprKind::Int(1)));
    assert!(matches!(rhs.kind(), TypedExprKind::Int(2)));

    // One shared `padding` binding at original named-argument index 2, referenced by both axes.
    assert_eq!(row.bindings().len(), 1);
    let binding_id = row.bindings()[0];
    assert_eq!(
        row.style().padding_x(),
        Some(NodeLength::Binding(binding_id))
    );
    assert_eq!(
        row.style().padding_y(),
        Some(NodeLength::Binding(binding_id))
    );
    assert_eq!(row.style().width(), Some(NodeLength::Px(160.0)));

    let binding = comp.binding(binding_id);
    assert_eq!(binding.arg_name(), "padding");
    assert_eq!(binding.arg_index(), 2);
    assert_eq!(slice(src, binding.span()), "padding: p");
    assert!(matches!(
        binding.expr().kind(),
        TypedExprKind::FieldRead(id) if *id == p_id
    ));
    assert!(!expr_mentions_field(binding.expr(), z_id));

    // Returned `StyleSource` span slices to `padding: p`.
    let row_node = comp.node(comp.view_roots()[0]);
    let source = sources
        .get(comp.file().expect("component file"), row_node.span())
        .expect("padding_y style source");
    assert_eq!(source.kind, "argument");
    assert_eq!(source.definition, None);
    assert_eq!(source.file.as_ref(), Path::new("app.wf"));
    assert_eq!(slice(src, source.span), "padding: p");
}

// ============================================================================
// Acceptance test 6: Action structure in source order
// ============================================================================

#[test]
fn action_lowers_four_assignments_in_source_order_with_targets_and_typed_rhs() {
    let src = concat!(
        "component Seq {\n",
        "    state n: int = 0\n",
        "    state seen: int = 0\n",
        "    state result: int = 0\n",
        "    state z: int = 0\n",
        "    view {\n",
        "        Button(\"Run\", on_click: { n = n + 1, seen = n, result = 1 / z, n = 99 })\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.diagnostics.is_empty());
    let prog = out.program.as_ref().expect("program");
    let comp = prog.component(prog.runnable_component().expect("runnable"));

    let n_id = find_field(comp, "n").id();
    let seen_id = find_field(comp, "seen").id();
    let result_id = find_field(comp, "result").id();
    let z_id = find_field(comp, "z").id();

    let btn = comp.node(comp.view_roots()[0]).as_element().expect("btn");
    let action_id = btn.on_click().expect("on_click action");
    let action = comp.action(action_id);
    let assigns: Vec<&Assignment> = action
        .statements()
        .iter()
        .map(|stmt| match stmt {
            ActionStmt::Assign(a) => a,
            ActionStmt::Invoke(_) => panic!("expected assignment statement"),
        })
        .collect();
    assert_eq!(assigns.len(), 4);

    // 1. `n = n + 1`
    assert_eq!(assigns[0].target(), n_id);
    assert_eq!(slice(src, assigns[0].target_span()), "n");
    assert_eq!(slice(src, assigns[0].span()), "n = n + 1");
    assert_eq!(assigns[0].value().ty(), ValueType::Int);
    let TypedExprKind::Binary { op, lhs, rhs } = assigns[0].value().kind() else {
        panic!("expected Binary for `n + 1`");
    };
    assert_eq!(*op, BinOp::Add);
    assert!(matches!(lhs.kind(), TypedExprKind::FieldRead(id) if *id == n_id));
    assert!(matches!(rhs.kind(), TypedExprKind::Int(1)));

    // 2. `seen = n`
    assert_eq!(assigns[1].target(), seen_id);
    assert_eq!(slice(src, assigns[1].target_span()), "seen");
    assert_eq!(slice(src, assigns[1].span()), "seen = n");
    assert_eq!(assigns[1].value().ty(), ValueType::Int);
    assert!(matches!(
        assigns[1].value().kind(),
        TypedExprKind::FieldRead(id) if *id == n_id
    ));

    // 3. `result = 1 / z`
    assert_eq!(assigns[2].target(), result_id);
    assert_eq!(slice(src, assigns[2].target_span()), "result");
    assert_eq!(slice(src, assigns[2].span()), "result = 1 / z");
    assert_eq!(assigns[2].value().ty(), ValueType::Int);
    let TypedExprKind::Binary { op, lhs, rhs } = assigns[2].value().kind() else {
        panic!("expected Binary for `1 / z`");
    };
    assert_eq!(*op, BinOp::Div);
    assert!(matches!(lhs.kind(), TypedExprKind::Int(1)));
    assert!(matches!(rhs.kind(), TypedExprKind::FieldRead(id) if *id == z_id));

    // 4. `n = 99`
    assert_eq!(assigns[3].target(), n_id);
    assert_eq!(slice(src, assigns[3].target_span()), "n");
    assert_eq!(slice(src, assigns[3].span()), "n = 99");
    assert_eq!(assigns[3].value().ty(), ValueType::Int);
    assert!(matches!(assigns[3].value().kind(), TypedExprKind::Int(99)));
}

#[test]
fn multi_component_and_multi_root_program_preserves_order_selectors_and_align() {
    let src = concat!(
        "component First {\n",
        "    state x: int\n",
        "    view {\n",
        "        Column(align: stretch) { Text(x) }\n",
        "        Row(align: end) { Text(\"b\") }\n",
        "    }\n",
        "}\n",
        "component Second {\n",
        "    state f: float = 1\n",
        "    view { Column(padding: f) }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.diagnostics.is_empty());
    let prog = out.program.as_ref().expect("program");
    assert_eq!(prog.components().len(), 2);
    assert_eq!(prog.runnable_component(), Some(prog.components()[0].id()));

    let first = &prog.components()[0];
    assert_eq!(first.name(), "First");
    assert_eq!(first.fields()[0].kind(), FieldKind::State);
    assert_eq!(first.fields()[0].ty(), ValueType::Int);
    assert!(first.fields()[0].init().is_none());
    assert_eq!(first.view_roots().len(), 2);
    assert_eq!(first.nodes().len(), 4);
    let n0 = first.nodes()[0].as_element().expect("n0");
    let n1 = first.nodes()[1].as_element().expect("n1");
    let n2 = first.nodes()[2].as_element().expect("n2");
    let n3 = first.nodes()[3].as_element().expect("n3");
    assert_eq!(n0.selector(), "view[0]");
    assert_eq!(n0.align(), Some(Align::Stretch));
    assert_eq!(n1.selector(), "view[0].0");
    assert_eq!(n2.selector(), "view[1]");
    assert_eq!(n2.align(), Some(Align::End));
    assert_eq!(n3.selector(), "view[1].0");

    let second = &prog.components()[1];
    assert_eq!(second.name(), "Second");
    let printed = prog.to_string();
    assert!(printed.contains("component c0 First"));
    assert!(printed.contains("= default"));
    assert!(printed.contains("component c1 Second"));
    assert!(printed.contains("int_to_float(1:int"));
    assert!(printed.contains("bindings=[b0(arg#0 padding "));
}

// ============================================================================
// RFC 0004: comparison, logical and unary operators
// ============================================================================

/// Analyze a component whose single `derived d = <expr>` is the expression under test.
fn analyze_operator_expr(expr: &str) -> (String, weft_compiler::AnalysisOutput) {
    let src = format!(
        "component C {{ state i = 1 state f = 1.5 state s = \"a\" state b = true derived d = {expr} view {{ Text(\"x\") }} }}"
    );
    let out = analyze_source(&src);
    (src, out)
}

#[test]
fn operator_types_table_accepts_every_valid_row_and_types_the_result() {
    for (expr, ty) in [
        ("-i", ValueType::Int),
        ("-f", ValueType::Float),
        ("- - i", ValueType::Int),
        ("-(i + 1)", ValueType::Int),
        ("!b", ValueType::Bool),
        ("!!b", ValueType::Bool),
        ("!(i < 2)", ValueType::Bool),
        ("i == i", ValueType::Bool),
        ("i == f", ValueType::Bool),
        ("f != i", ValueType::Bool),
        ("f == f", ValueType::Bool),
        ("s == s", ValueType::Bool),
        ("s != \"b\"", ValueType::Bool),
        ("b == b", ValueType::Bool),
        ("b != true", ValueType::Bool),
        ("i < i", ValueType::Bool),
        ("i <= f", ValueType::Bool),
        ("f > i", ValueType::Bool),
        ("f >= f", ValueType::Bool),
        ("b && b", ValueType::Bool),
        ("b || !b", ValueType::Bool),
        ("i > 0 && f < 2.0 || s == \"a\"", ValueType::Bool),
        ("(b == b) == b", ValueType::Bool),
    ] {
        let (src, out) = analyze_operator_expr(expr);
        assert!(out.diagnostics.is_empty(), "{expr}: {:?}", out.diagnostics);
        let prog = out.program.as_ref().unwrap_or_else(|| panic!("{src}"));
        let comp = prog.component(prog.runnable_component().unwrap());
        assert_eq!(find_field(comp, "d").ty(), ty, "{expr}");
    }
}

#[test]
fn operator_types_table_rejects_every_other_combination_with_type_mismatch_on_the_operator_span() {
    for expr in [
        // Prefix operators.
        "-s",
        "-b",
        "!i",
        "!f",
        "!s",
        // Equality needs two numbers, two strings or two bools.
        "s == i",
        "i == s",
        "b == i",
        "f != b",
        "s != b",
        "b == s",
        // Ordering is for numbers only.
        "s < s",
        "s >= \"a\"",
        "b < b",
        "b <= true",
        "i < s",
        "f > b",
        // Logical operators need two bools.
        "b && i",
        "i || b",
        "s && s",
        "f || f",
        "b && 1",
    ] {
        let (src, out) = analyze_operator_expr(expr);
        assert_eq!(out.diagnostics.len(), 1, "{expr}: {:?}", out.diagnostics);
        let diagnostic = &out.diagnostics[0];
        assert_eq!(diagnostic.code, "type.mismatch", "{expr}");
        assert_eq!(slice(&src, diagnostic.span), expr, "{expr}");
        assert!(out.program.is_none(), "{expr}");
    }
}

#[test]
fn operand_errors_do_not_cascade_through_the_new_operators() {
    // Each source holds exactly one root-cause diagnostic; the operators above it stay silent.
    for (expr, code, culprit) in [
        ("-ghost", "name.undefined", "ghost"),
        ("!ghost", "name.undefined", "ghost"),
        ("ghost < 1", "name.undefined", "ghost"),
        ("1 == ghost", "name.undefined", "ghost"),
        ("ghost && ghost2", "name.undefined", "ghost"),
        ("-(1 + \"x\")", "type.mismatch", "1 + \"x\""),
        ("!(1 + \"x\")", "type.mismatch", "1 + \"x\""),
        ("(1 + \"x\") == 2", "type.mismatch", "1 + \"x\""),
        ("(1 + \"x\") < 2", "type.mismatch", "1 + \"x\""),
        ("(1 + \"x\") && b", "type.mismatch", "1 + \"x\""),
        ("b || (1 + \"x\")", "type.mismatch", "1 + \"x\""),
        ("-(-s)", "type.mismatch", "-s"),
    ] {
        let (src, out) = analyze_operator_expr(expr);
        let first = out.diagnostics.first().unwrap_or_else(|| panic!("{expr}"));
        assert_eq!(first.code, code, "{expr}");
        assert_eq!(slice(&src, first.span), culprit, "{expr}");
        if !expr.contains("ghost2") {
            assert_eq!(out.diagnostics.len(), 1, "{expr}: {:?}", out.diagnostics);
        }
    }
}

#[test]
fn comparison_and_logical_results_feed_bool_and_string_slots_but_not_numeric_arguments() {
    // A bool result can initialize a bool field and be displayed.
    let ok = analyze_source(
        "component C { state n = 5 derived big: bool = n > 3 view { Text(big) Text(n > 3) Text(\"{big}\") } }",
    );
    assert!(ok.diagnostics.is_empty(), "{:?}", ok.diagnostics);

    // An int result is not a bool.
    let bad =
        analyze_source("component C { state n = 5 derived big: bool = -n view { Text(\"x\") } }");
    assert_eq!(bad.diagnostics.len(), 1);
    assert_eq!(bad.diagnostics[0].code, "type.mismatch");

    // A bool in a numeric argument is a `type.mismatch`, as before.
    let gap = analyze_source("component C { state n = 5 view { Column(gap: n > 3) } }");
    let codes: Vec<&str> = gap.diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(codes, vec!["type.mismatch"]);
}

#[test]
fn mixed_comparison_has_no_int_to_float_node_and_every_new_form_prints_in_ir() {
    let src = concat!(
        "component C {\n",
        "    state i = 3\n",
        "    state f = 1.5\n",
        "    state b = true\n",
        "    derived neg = -i\n",
        "    derived negf = -f\n",
        "    derived inv = !b\n",
        "    derived mixed = i < f\n",
        "    derived same = i == 3\n",
        "    derived both = b && i > 2\n",
        "    derived either = b || !b\n",
        "    derived grouped = -(i + 1) >= 0\n",
        "    view { Text(\"x\") }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    let printed = out.program.as_ref().expect("program").to_string();

    // f0 = i, f1 = f, f2 = b.
    let neg_start = src.find("-i").unwrap();
    let neg_span = format!("@{neg_start}..{}", neg_start + 2);
    let i_in_neg = format!("@{}..{}", neg_start + 1, neg_start + 2);
    assert!(
        printed.contains(&format!("= (-f0:int{i_in_neg}):int{neg_span}")),
        "{printed}"
    );
    let negf_start = src.find("-f").unwrap();
    assert!(
        printed.contains(&format!(
            "= (-f1:float@{}..{}):float@{negf_start}..{}",
            negf_start + 1,
            negf_start + 2,
            negf_start + 2
        )),
        "{printed}"
    );
    let inv_start = src.find("!b\n").unwrap();
    assert!(
        printed.contains(&format!(
            "= (!f2:bool@{}..{}):bool@{inv_start}..{}",
            inv_start + 1,
            inv_start + 2,
            inv_start + 2
        )),
        "{printed}"
    );
    // The mixed comparison keeps both operand types and never inserts a coercion.
    let mixed = src.find("i < f").unwrap();
    assert!(
        printed.contains(&format!(
            "= (f0:int@{mixed}..{} < f1:float@{}..{}):bool@{mixed}..{}",
            mixed + 1,
            mixed + 4,
            mixed + 5,
            mixed + 5
        )),
        "{printed}"
    );
    assert!(!printed.contains("int_to_float"), "{printed}");
    let same = src.find("i == 3").unwrap();
    assert!(
        printed.contains(&format!(
            "= (f0:int@{same}..{} == 3:int@{}..{}):bool@{same}..{}",
            same + 1,
            same + 5,
            same + 6,
            same + 6
        )),
        "{printed}"
    );
    for symbol in [" && ", " || ", " >= ", " > ", " < ", " == "] {
        assert!(printed.contains(symbol), "missing `{symbol}` in {printed}");
    }
    assert!(printed.contains("(-(f0:int"), "{printed}");
    assert!(printed.contains("(!f2:bool"), "{printed}");
}
