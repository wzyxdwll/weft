use std::path::{Path, PathBuf};

use weft_compiler::{analyze_entry, analyze_source, MemoryResolver};
use weft_syntax::{Diagnostic, Span};

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

fn find_diags<'a>(diags: &'a [Diagnostic], code: &str) -> Vec<&'a Diagnostic> {
    diags.iter().filter(|d| d.code == code).collect()
}

#[test]
fn nested_binary_and_multibyte_escaped_template_report_exact_byte_spans() {
    let src = concat!(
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
    );

    let out = analyze_source(src);
    let diags = &out.diagnostics;

    // 1. Nested binary expression undefined identifiers: each occurrence has its exact span.
    let undef = find_diags(diags, "name.undefined");
    assert_eq!(undef.len(), 6);

    let first_left = src.find("missing_left").expect("first missing_left");
    let right_pos = src.find("missing_right").expect("missing_right");
    let second_left = src.rfind("missing_left").expect("second missing_left");
    assert_ne!(first_left, second_left);

    assert_eq!(
        undef[0].span,
        Span::new(first_left, first_left + "missing_left".len())
    );
    assert_eq!(slice(src, undef[0].span), "missing_left");
    assert_eq!(
        undef[1].span,
        Span::new(right_pos, right_pos + "missing_right".len())
    );
    assert_eq!(slice(src, undef[1].span), "missing_right");
    assert_eq!(
        undef[2].span,
        Span::new(second_left, second_left + "missing_left".len())
    );
    assert_eq!(slice(src, undef[2].span), "missing_left");

    // 2. Template with multibyte text, raw `\n`, escaped quote `\"`, and two `{missing}` refs.
    let first_tpl_missing = src.find("{missing}").expect("first {missing}") + 1;
    let second_tpl_missing = src.rfind("{missing}").expect("second {missing}") + 1;
    assert_ne!(first_tpl_missing, second_tpl_missing);

    assert_eq!(
        undef[3].span,
        Span::new(first_tpl_missing, first_tpl_missing + "missing".len())
    );
    assert_eq!(slice(src, undef[3].span), "missing");
    assert_eq!(
        undef[4].span,
        Span::new(second_tpl_missing, second_tpl_missing + "missing".len())
    );
    assert_eq!(slice(src, undef[4].span), "missing");

    // 3. Action assignment undefined target uses target span.
    let ghost_pos = src.find("ghost").expect("ghost");
    assert_eq!(
        undef[5].span,
        Span::new(ghost_pos, ghost_pos + "ghost".len())
    );
    assert_eq!(slice(src, undef[5].span), "ghost");

    // 4. Expression-level diagnostics point at their exact sub-expressions.
    let div_zero = find_diags(diags, "number.division_by_zero");
    assert_eq!(div_zero.len(), 1);
    assert_eq!(slice(src, div_zero[0].span), "10 / 0");

    let action_ctx = find_diags(diags, "action.context");
    assert_eq!(action_ctx.len(), 1);
    assert_eq!(slice(src, action_ctx[0].span), "{ count = 2 }");

    let enum_errs = find_diags(diags, "argument.enum");
    assert_eq!(enum_errs.len(), 1);
    assert_eq!(slice(src, enum_errs[0].span), "middle");

    let imm_errs = find_diags(diags, "action.immutable");
    assert_eq!(imm_errs.len(), 1);
    assert_eq!(slice(src, imm_errs[0].span), "imm");

    // 5. Constant folding division by zero points at the division sub-expression;
    //    range check keeps the argument span.
    let style_errs = find_diags(diags, "style.value");
    assert_eq!(style_errs.len(), 2);
    assert_eq!(slice(src, style_errs[0].span), "4 / (3 - 3)");
    assert_eq!(slice(src, style_errs[1].span), "height: 0 - 1");

    // 6. Operand mismatch uses binary sub-expression span; field, argument, and assignment
    //    type mismatches keep field/argument/statement spans.
    let type_errs = find_diags(diags, "type.mismatch");
    assert_eq!(type_errs.len(), 4);
    assert_eq!(
        slice(src, type_errs[0].span),
        "state field_mismatch: int = \"wrong\""
    );
    assert_eq!(slice(src, type_errs[1].span), "\"txt\" + 2");
    assert_eq!(slice(src, type_errs[2].span), "gap: \"wide\"");
    assert_eq!(slice(src, type_errs[3].span), "count = \"bad\"");
}

#[test]
fn overflowing_int_and_float_divisors_produce_no_derivative_diagnostics() {
    let huge_int = "99999999999999999999";
    let int_src = format!(
        concat!(
            "component OverflowInt {{\n",
            "    state n: int = 10 / {huge_int}\n",
            "    state other: int = missing_name\n",
            "    view {{ Column(width: 10 / {huge_int}) {{ Text(\"{{n}}\") }} }}\n",
            "}}\n",
        ),
        huge_int = huge_int,
    );
    let out = analyze_source(&int_src);
    let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(
        codes,
        vec!["syntax.number", "syntax.number", "name.undefined"]
    );
    assert_eq!(slice(&int_src, out.diagnostics[0].span), huge_int);
    assert_eq!(slice(&int_src, out.diagnostics[1].span), huge_int);
    assert_eq!(slice(&int_src, out.diagnostics[2].span), "missing_name");

    // Same treatment for an out-of-range float literal.
    let huge_float = format!("{}.0", "9".repeat(320));
    let float_src = format!(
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
    let out_float = analyze_source(&float_src);
    let float_codes: Vec<&str> = out_float.diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(
        float_codes,
        vec!["syntax.number", "syntax.number", "name.undefined"]
    );
    assert_eq!(slice(&float_src, out_float.diagnostics[0].span), huge_float);
    assert_eq!(slice(&float_src, out_float.diagnostics[1].span), huge_float);
    assert_eq!(
        slice(&float_src, out_float.diagnostics[2].span),
        "missing_float_peer"
    );

    // Control: `10 / 0` still reports `number.division_by_zero` on the division expression.
    let control_src = "component Control { state n: int = 10 / 0 view { Text(\"{n}\") } }";
    let control = analyze_source(control_src);
    assert_eq!(control.diagnostics.len(), 1);
    assert_eq!(control.diagnostics[0].code, "number.division_by_zero");
    assert_eq!(slice(control_src, control.diagnostics[0].span), "10 / 0");
}

#[test]
fn unexpected_char_in_derived_absorbs_without_derivative_errors_and_preserves_later_errors() {
    let single_src = concat!(
        "component OnlyComparison {\n",
        "    state n: int = 5\n",
        "    derived big: bool = n @ 3\n",
        "    view { Text(\"{big}\") }\n",
        "}\n",
    );
    let single = analyze_source(single_src);
    assert_eq!(single.diagnostics.len(), 1);
    assert_eq!(single.diagnostics[0].code, "syntax.character");
    assert_eq!(slice(single_src, single.diagnostics[0].span), "@");

    let combined_src = concat!(
        "component ComparisonAndLater {\n",
        "    state n: int = 5\n",
        "    derived big: bool = n @ 3\n",
        "    derived later_undef: int = unknown_later\n",
        "    state later_type: int = \"wrong\"\n",
        "    view { Text(\"{big}\") }\n",
        "}\n",
    );
    let combined = analyze_source(combined_src);
    let codes: Vec<&str> = combined.diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(
        codes,
        vec!["syntax.character", "type.mismatch", "name.undefined"]
    );
    assert_eq!(slice(combined_src, combined.diagnostics[0].span), "@");
    assert_eq!(
        slice(combined_src, combined.diagnostics[1].span),
        "state later_type: int = \"wrong\""
    );
    assert_eq!(
        slice(combined_src, combined.diagnostics[2].span),
        "unknown_later"
    );

    // Independent module errors also keep their owning file and byte spans.
    let app_src = concat!(
        "import \"styles.wf\" { card }\n",
        "component App {\n",
        "    state bad: int = app_missing\n",
        "    view { Column.use(card) { Text(\"{bad}\") } }\n",
        "}\n",
    );
    let styles_src = concat!(
        "pub style card { bg: #123 }\n",
        "component Helper {\n",
        "    state n: int = 5\n",
        "    derived big: bool = n @ 3\n",
        "    view { Text(\"{big}\") }\n",
        "}\n",
    );
    let resolver = MemoryResolver {
        files: [
            (PathBuf::from("app.wf"), app_src.to_string()),
            (PathBuf::from("styles.wf"), styles_src.to_string()),
        ]
        .into(),
    };
    let graph = analyze_entry(&resolver, Path::new("app.wf")).expect("analyze graph");
    assert_eq!(graph.diagnostics.len(), 2);
    assert_eq!(graph.diagnostics[0].code, "syntax.character");
    assert_eq!(
        graph.diagnostics[0].file.as_deref(),
        Some(Path::new("styles.wf"))
    );
    assert_eq!(slice(styles_src, graph.diagnostics[0].span), "@");
    assert_eq!(graph.diagnostics[1].code, "name.undefined");
    assert_eq!(
        graph.diagnostics[1].file.as_deref(),
        Some(Path::new("app.wf"))
    );
    assert_eq!(slice(app_src, graph.diagnostics[1].span), "app_missing");
    assert_eq!(
        graph.sources.get(Path::new("app.wf")).map(AsRef::as_ref),
        Some(app_src)
    );
    assert_eq!(
        graph.sources.get(Path::new("styles.wf")).map(AsRef::as_ref),
        Some(styles_src)
    );
}

#[test]
fn unexpected_characters_stay_invisible_outside_expressions_and_recover_inside_expressions() {
    struct Case {
        id: usize,
        src: &'static str,
        parse_only: bool,
        expected_parse_codes: Option<&'static [&'static str]>,
        expected_analysis_codes: Option<&'static [&'static str]>,
        expected_slices: &'static [(&'static str, &'static str)],
    }

    let cases: &[Case] = &[
        // Group A: non-expression positions must report only `syntax.character`.
        Case {
            id: 1,
            src: "import \"styles.wf\" { card @ }\ncomponent A { view { Text(\"x\") } }",
            parse_only: true,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: None,
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 2,
            src: "component A { state @count = 1 view { Text(\"x\") } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 3,
            src: "component A { state n: @int = 1 view { Text(\"x\") } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 4,
            src: "component A { view { Text @(\"x\") } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 5,
            src: "component A { view { Text(\"x\").@size(4) } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 6,
            src: "component A @ { view { Text(\"x\") } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 7,
            src: "@ component A { view { Text(\"x\") } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 8,
            src: "style s { padding: @ 4 }\ncomponent A { view { Text(\"x\").use(s) } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 9,
            src: "style s { padding @: 4 }\ncomponent A { view { Text(\"x\").use(s) } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 10,
            src: "style s @ { padding: 4 }\ncomponent A { view { Text(\"x\").use(s) } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 11,
            src: "component A { state n = 1 view { Button(\"x\", on_click: { n @= 1 }) } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 12,
            src: "component A { view { Text(\"x\") } } $",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "$")],
        },
        Case {
            id: 13,
            src: "component A { view @ { Text(\"x\") } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 14,
            src: "component A { view { Column { @ Text(\"x\") } } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        // Group B: expression positions absorb into error expressions.
        Case {
            id: 15,
            src: "component A { view { Column(gap: 12 @) { Text(\"x\") } } }",
            parse_only: false,
            expected_parse_codes: None,
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 16,
            src: "component A { state n = 1 view { Button(\"x\", on_click: { n = n @ 1 }) } }",
            parse_only: false,
            expected_parse_codes: None,
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 17,
            src: "component A { state n = 1 derived d: bool = n >> 3 view { Text(\"x\") } }",
            parse_only: false,
            expected_parse_codes: None,
            // RFC 0004: `>>` lexes as two `>` operators. The second one has no left operand, so
            // this recovers exactly like `n + + 3` (see the `+` comparison test below).
            expected_analysis_codes: Some(&[
                "field.initializer",
                "syntax.expected",
                "syntax.expected",
                "syntax.expected",
            ]),
            expected_slices: &[],
        },
        Case {
            id: 18,
            // RFC 0004: `>=` is now a valid comparison.
            src: "component A { state n = 1 derived d: bool = n >= 3 view { Text(\"x\") } }",
            parse_only: false,
            expected_parse_codes: None,
            expected_analysis_codes: Some(&[]),
            expected_slices: &[],
        },
        Case {
            id: 19,
            // RFC 0004: `1 > 2` is valid, so only the unrelated type error remains.
            src: "component A { derived d = 1 > 2 derived e: int = \"s\" view { Text(\"x\") } }",
            parse_only: false,
            expected_parse_codes: None,
            expected_analysis_codes: Some(&["type.mismatch"]),
            expected_slices: &[("type.mismatch", "derived e: int = \"s\"")],
        },
        Case {
            id: 20,
            // RFC 0004: `&&` over two bools is now valid.
            src: "component A { state b = true derived d = b && b view { Text(\"x\") } }",
            parse_only: false,
            expected_parse_codes: None,
            expected_analysis_codes: Some(&[]),
            expected_slices: &[],
        },
        Case {
            id: 21,
            src: "component A { view { Text(\"x\" @ \"y\") } }",
            parse_only: false,
            expected_parse_codes: None,
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 22,
            src: "component A { state n = 1 derived d = (n > 1) + 2 view { Text(\"x\") } }",
            parse_only: false,
            expected_parse_codes: None,
            // RFC 0004: `(n > 1)` is a bool, and `bool + int` is an ordinary type error.
            expected_analysis_codes: Some(&["type.mismatch"]),
            expected_slices: &[("type.mismatch", "(n > 1) + 2")],
        },
        Case {
            id: 23,
            // RFC 0004: `n >` is a comparison missing its right operand, which recovers exactly
            // like `n +` (see the `+` comparison test below).
            src: "component A { state n = 1 derived d: bool = n > state m = zz view { Text(\"x\") } }",
            parse_only: false,
            expected_parse_codes: None,
            expected_analysis_codes: Some(&["field.initializer", "name.undefined", "syntax.expected"]),
            expected_slices: &[("name.undefined", "zz"), ("syntax.expected", "state")],
        },
        Case {
            id: 24,
            src: "component A { prop p: int = 1 ~ state n = 1 view { Text(\"{p} {zz}\") } }",
            parse_only: false,
            expected_parse_codes: None,
            expected_analysis_codes: Some(&["name.undefined", "syntax.character"]),
            expected_slices: &[("name.undefined", "zz"), ("syntax.character", "~")],
        },
        // Group C: new operator tokens in expression recovery (RFC 0004).
        Case {
            id: 25,
            src: "component A { view { Text(\"x\" @ -1) } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "@")],
        },
        Case {
            id: 26,
            src: "component A { state n = 1 derived d: bool = n < 3 < 5 view { Text(\"x\") } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.expected"]),
            expected_analysis_codes: Some(&["syntax.expected"]),
            expected_slices: &[("syntax.expected", "<")],
        },
        Case {
            id: 27,
            src: "component A { state n = 1 derived d = n == 1 == true view { Text(\"{d}\") } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.expected"]),
            expected_analysis_codes: Some(&["syntax.expected"]),
            expected_slices: &[("syntax.expected", "==")],
        },
        Case {
            id: 28,
            src: "component A { view { Text(\"x\" & 1) } }",
            parse_only: false,
            expected_parse_codes: Some(&["syntax.character"]),
            expected_analysis_codes: Some(&["syntax.character"]),
            expected_slices: &[("syntax.character", "&")],
        },
    ];

    for case in cases {
        if let Some(expected) = case.expected_parse_codes {
            let parsed = weft_syntax::parse(case.src);
            let mut actual: Vec<&str> = parsed.diagnostics.iter().map(|d| d.code).collect();
            actual.sort_unstable();
            assert_eq!(
                actual.as_slice(),
                expected,
                "case {} parse codes mismatch: expected [{}], got [{}]",
                case.id,
                expected.join(", "),
                actual.join(", ")
            );
            for &(code, expected_slice) in case.expected_slices {
                let matching: Vec<&str> = parsed
                    .diagnostics
                    .iter()
                    .filter(|d| d.code == code)
                    .map(|d| slice(case.src, d.span))
                    .collect();
                assert_eq!(
                    matching.as_slice(),
                    &[expected_slice],
                    "case {} parse span slice mismatch for code {code}",
                    case.id
                );
            }
        }

        if !case.parse_only {
            let expected = case
                .expected_analysis_codes
                .expect("non-parse-only case must specify expected analysis codes");
            let analyzed = analyze_source(case.src);
            let mut actual: Vec<&str> = analyzed.diagnostics.iter().map(|d| d.code).collect();
            actual.sort_unstable();
            assert_eq!(
                actual.as_slice(),
                expected,
                "case {} analysis codes mismatch: expected [{}], got [{}]",
                case.id,
                expected.join(", "),
                actual.join(", ")
            );
            for &(code, expected_slice) in case.expected_slices {
                let matching: Vec<&str> = analyzed
                    .diagnostics
                    .iter()
                    .filter(|d| d.code == code)
                    .map(|d| slice(case.src, d.span))
                    .collect();
                assert_eq!(
                    matching.as_slice(),
                    &[expected_slice],
                    "case {} analysis span slice mismatch for code {code}",
                    case.id
                );
            }
        }
    }

    // Verify `prev_span()` never returns a skipped `InvalidChar` span on trailing declarations/args.
    let trailing_style = weft_syntax::parse("style s { padding: 4 @ }");
    assert_eq!(
        slice(
            "style s { padding: 4 @ }",
            trailing_style.document.styles[0].entries[0].span
        ),
        "padding: 4"
    );
    let trailing_arg =
        weft_syntax::parse("component A { view { Column(gap: 12 @) { Text(\"x\") } } }");
    assert_eq!(
        slice(
            "component A { view { Column(gap: 12 @) { Text(\"x\") } } }",
            trailing_arg.document.components[0].view[0]
                .as_element()
                .expect("element")
                .named_args[0]
                .span
        ),
        "gap: 12"
    );
}

/// Case 29 changed on purpose (RFC 0006): a lone `|` is a token now, not an invalid
/// character, so it is reported like any other token that cannot continue an expression.
#[test]
fn lone_pipe_is_a_token_and_recovers_like_other_stray_tokens() {
    fn found(src: &str, diagnostics: &[Diagnostic]) -> Vec<(&'static str, String)> {
        diagnostics
            .iter()
            .map(|d| (d.code, slice(src, d.span).to_string()))
            .collect()
    }

    let pipe = "component A { state n = 1 derived d = n | 1 view { Text(\"x\") } }";
    let expected = vec![
        ("syntax.expected", "|".to_string()),
        ("syntax.expected", "1".to_string()),
    ];
    assert_eq!(found(pipe, &weft_syntax::parse(pipe).diagnostics), expected);
    assert_eq!(found(pipe, &analyze_source(pipe).diagnostics), expected);

    let paren = pipe.replace('|', ")");
    let codes = |src: &str| -> Vec<&'static str> {
        analyze_source(src)
            .diagnostics
            .iter()
            .map(|d| d.code)
            .collect()
    };
    assert_eq!(codes(pipe), codes(&paren));
}

/// Cases 17 and 23 changed on purpose: a missing right operand after a new operator must
/// recover exactly as it does after `+`.
///
/// RFC 0006 changed `n || || 3` on purpose: `||` now starts an empty-parameter action block
/// (`|| { ... }`), so the second `||` parses as a parameter list missing `{` rather than a
/// stray binary operator.
#[test]
fn new_operators_with_a_missing_operand_recover_like_plus() {
    fn codes(src: &str) -> Vec<&'static str> {
        let analyzed = analyze_source(src);
        let mut codes: Vec<&'static str> = analyzed.diagnostics.iter().map(|d| d.code).collect();
        codes.sort_unstable();
        codes
    }

    for operator in [">", ">=", "<", "<=", "==", "!=", "&&", "||"] {
        for template in [
            "component A { state n = 1 derived d: bool = n OP OP 3 view { Text(\"x\") } }",
            "component A { state n = 1 derived d: bool = n OP state m = zz view { Text(\"x\") } }",
            "component A { state n = 1 derived d: bool = n OP view { Text(\"x\") } }",
        ] {
            let plus = template.replace("OP", "+");
            let new = template.replace("OP", operator);
            if operator == "||" && template.contains("OP OP") {
                assert_eq!(
                    codes(&new),
                    vec!["syntax.expected", "syntax.expected"],
                    "`{operator}` in {template}"
                );
            } else {
                assert_eq!(codes(&plus), codes(&new), "`{operator}` in {template}");
            }
        }
    }
}

#[test]
fn prefix_chain_over_the_limit_reports_only_syntax_depth() {
    for operator in ["-", "!"] {
        let chain = operator.repeat(100);
        let src =
            format!("component A {{ state n = {chain}1 derived d = n view {{ Text(\"x\") }} }}");
        let analyzed = analyze_source(&src);
        let codes: Vec<&str> = analyzed.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, vec!["syntax.depth"], "{operator}");
    }
}

#[test]
fn chained_comparison_does_not_cascade_into_type_diagnostics() {
    // `n < 3 < 5` would be `bool < int`, a `type.mismatch`, if the chain were typed.
    let src =
        "component A { state n = 1 derived d = n < 3 < 5 derived e: int = d view { Text(\"x\") } }";
    let analyzed = analyze_source(src);
    let codes: Vec<&str> = analyzed.diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(codes, vec!["syntax.expected"]);
}
