use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use weft_compiler::program::{
    Action, ActionId, Align, Assignment, BindingId, Component, ComponentId, ExecutableProgram,
    Field, FieldId, NodeId, NodeLength, NodeStyle, StyleBinding, TemplatePart, TypedExpr,
    TypedExprKind, ViewNode,
};
use weft_compiler::{
    analyze_entry, analyze_entry_with_style_source, analyze_file, analyze_module, analyze_source,
    BuiltinElement, MemoryResolver, Number, StyleProperty, ValueType,
};
use weft_syntax::{BinOp, FieldKind, Span};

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
        | TypedExprKind::String(_) => false,
        TypedExprKind::FieldRead(id) => *id == target,
        TypedExprKind::Binary { lhs, rhs, .. } => {
            expr_mentions_field(lhs, target) || expr_mentions_field(rhs, target)
        }
        TypedExprKind::Template(parts) => parts.iter().any(|part| match part {
            TemplatePart::Literal(_) => false,
            TemplatePart::Field { field, .. } => *field == target,
        }),
        TypedExprKind::IntToFloat(inner) => expr_mentions_field(inner, target),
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
        TypedExprKind::Bool(_)
        | TypedExprKind::String(_)
        | TypedExprKind::FieldRead(_)
        | TypedExprKind::Template(_) => Err("non-numeric constant expression"),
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
    assert_send_sync_static::<Align>();
    assert_send_sync_static::<NodeLength>();
    assert_send_sync_static::<NodeStyle>();
    assert_send_sync_static::<StyleBinding>();
    assert_send_sync_static::<TemplatePart>();
    assert_send_sync_static::<TypedExpr>();
    assert_send_sync_static::<TypedExprKind>();
    assert_send_sync_static::<Assignment>();
    assert_send_sync_static::<Action>();
    assert_send_sync_static::<ViewNode>();
    assert_send_sync_static::<Field>();
    assert_send_sync_static::<Component>();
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
        // WP1 parity table cases (all 20 cases)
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
        // WP2 span & recovery test sources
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

    for (name, src) in sources {
        let out = analyze_source(src);
        assert_eq!(
            out.program.is_some(),
            out.diagnostics.is_empty(),
            "invariant violated on `{name}`: program_some={} diags={}",
            out.program.is_some(),
            out.diagnostics.len()
        );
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
    let assigns = comp.actions()[0].assignments();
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

    let root = comp.node(comp.view_roots()[0]);
    assert_eq!(root.children().len(), 4);

    // `"{s}"` lowers to Template([Field(s)]), NOT FieldRead(s).
    let n0 = comp.node(root.children()[0]);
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
    let n1 = comp.node(root.children()[1]);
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

    // `"\{a}"` keeps WP1/WP2 behavior: still interpolates `a` with exact byte span.
    let n2 = comp.node(root.children()[2]);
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
    let n3 = comp.node(root.children()[3]);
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

    let col = comp.node(comp.view_roots()[0]);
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
    let text_node = comp.node(col.children()[0]);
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
    let btn_node = comp.node(col.children()[1]);
    assert_eq!(btn_node.element(), BuiltinElement::Button);
    assert_eq!(btn_node.selector(), "view[0].1");
    let action_id = btn_node.on_click().expect("button action");
    let action = comp.action(action_id);
    assert_eq!(action.assignments().len(), 1);
    assert_eq!(action.assignments()[0].target(), p_id);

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
    let (analysis, source) = analyze_entry_with_style_source(
        &resolver,
        Path::new("app.wf"),
        0,
        &[0],
        StyleProperty::parse("padding_y").expect("padding_y property"),
    )
    .expect("analyze with style source");

    assert!(analysis.diagnostics.is_empty());
    let prog = analysis.program.as_ref().expect("program");
    let comp = prog.component(prog.runnable_component().expect("runnable"));
    let p_id = find_field(comp, "p").id();
    let z_id = find_field(comp, "z").id();
    let row = comp.node(comp.view_roots()[0]);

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
    let source = source.expect("padding_y style source");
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

    let btn = comp.node(comp.view_roots()[0]);
    let action_id = btn.on_click().expect("on_click action");
    let action = comp.action(action_id);
    let assigns = action.assignments();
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
    assert_eq!(first.nodes()[0].selector(), "view[0]");
    assert_eq!(first.nodes()[0].align(), Some(Align::Stretch));
    assert_eq!(first.nodes()[1].selector(), "view[0].0");
    assert_eq!(first.nodes()[2].selector(), "view[1]");
    assert_eq!(first.nodes()[2].align(), Some(Align::End));
    assert_eq!(first.nodes()[3].selector(), "view[1].0");

    let second = &prog.components()[1];
    assert_eq!(second.name(), "Second");
    let printed = prog.to_string();
    assert!(printed.contains("component c0 First"));
    assert!(printed.contains("= default"));
    assert!(printed.contains("component c1 Second"));
    assert!(printed.contains("int_to_float(1:int"));
    assert!(printed.contains("bindings=[b0(arg#0 padding "));
}
