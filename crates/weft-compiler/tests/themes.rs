//! RFC 0008 theme compiler tests: token vocabulary, declarations, namespace, imports,
//! `theme` type and `theme.context`, token references, graph-wide range checks, theme members,
//! shadowing, and cross-file theme identity.

use std::path::{Path, PathBuf};

use weft_compiler::{
    analyze_entry, analyze_module, analyze_source, Border, MemoryResolver, PixelRange, StyleColor,
    StyleLength, StyleNumber, ThemeToken, ThemeTokenKind, ThemeTokenValue, ThemeValues, ValueType,
    THEME_TOKENS,
};
use weft_syntax::{Diagnostic, Rgba8, Span};

fn files(items: &[(&str, &str)]) -> MemoryResolver {
    MemoryResolver {
        files: items
            .iter()
            .map(|(k, v)| (PathBuf::from(k), (*v).into()))
            .collect(),
    }
}

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
    diagnostics.iter().map(|d| d.code).collect()
}

#[test]
fn token_vocabulary_matches_rfc_0008_table_and_builtin_values() {
    assert_eq!(THEME_TOKENS.len(), 15);
    let expected: [(&str, ThemeTokenKind, Option<PixelRange>, ThemeTokenValue); 15] = [
        (
            "window_bg",
            ThemeTokenKind::Color,
            None,
            ThemeTokenValue::Color(Rgba8([0x18, 0x18, 0x18, 0xff])),
        ),
        (
            "text",
            ThemeTokenKind::Color,
            None,
            ThemeTokenValue::Color(Rgba8([0xff, 0xff, 0xff, 0xff])),
        ),
        (
            "button_bg",
            ThemeTokenKind::Color,
            None,
            ThemeTokenValue::Color(Rgba8([0x50, 0x50, 0x50, 0xff])),
        ),
        (
            "button_hover_bg",
            ThemeTokenKind::Color,
            None,
            ThemeTokenValue::Color(Rgba8([0x60, 0x60, 0x60, 0xff])),
        ),
        (
            "button_pressed_bg",
            ThemeTokenKind::Color,
            None,
            ThemeTokenValue::Color(Rgba8([0x40, 0x40, 0x40, 0xff])),
        ),
        (
            "surface",
            ThemeTokenKind::Color,
            None,
            ThemeTokenValue::Color(Rgba8([0x24, 0x24, 0x24, 0xff])),
        ),
        (
            "muted",
            ThemeTokenKind::Color,
            None,
            ThemeTokenValue::Color(Rgba8([0xa3, 0xa3, 0xa3, 0xff])),
        ),
        (
            "accent",
            ThemeTokenKind::Color,
            None,
            ThemeTokenValue::Color(Rgba8([0x3b, 0x82, 0xf6, 0xff])),
        ),
        (
            "on_accent",
            ThemeTokenKind::Color,
            None,
            ThemeTokenValue::Color(Rgba8([0xff, 0xff, 0xff, 0xff])),
        ),
        (
            "border",
            ThemeTokenKind::Color,
            None,
            ThemeTokenValue::Color(Rgba8([0x3a, 0x3a, 0x3a, 0xff])),
        ),
        (
            "danger",
            ThemeTokenKind::Color,
            None,
            ThemeTokenValue::Color(Rgba8([0xef, 0x44, 0x44, 0xff])),
        ),
        (
            "gap",
            ThemeTokenKind::Number,
            Some(PixelRange::Dimension),
            ThemeTokenValue::Number(10.0),
        ),
        (
            "button_padding",
            ThemeTokenKind::Number,
            Some(PixelRange::Dimension),
            ThemeTokenValue::Number(8.0),
        ),
        (
            "font_size",
            ThemeTokenKind::Number,
            Some(PixelRange::FontSize),
            ThemeTokenValue::Number(16.0),
        ),
        (
            "button_radius",
            ThemeTokenKind::Number,
            Some(PixelRange::Dimension),
            ThemeTokenValue::Number(0.0),
        ),
    ];
    for (spec, (name, kind, range, default_value)) in THEME_TOKENS.iter().zip(expected) {
        assert_eq!(spec.name, name);
        assert_eq!(spec.kind, kind);
        assert_eq!(spec.range, range);
        assert_eq!(spec.default_value, default_value);
        let looked = ThemeToken::from_name(name).expect("token lookup");
        assert_eq!(looked, spec.token);
        match default_value {
            ThemeTokenValue::Color(c) => {
                assert_eq!(ThemeValues::BUILTIN.color(looked), Some(c));
                assert_eq!(ThemeValues::BUILTIN.number(looked), None);
            }
            ThemeTokenValue::Number(n) => {
                assert_eq!(ThemeValues::BUILTIN.number(looked), Some(n));
                assert_eq!(ThemeValues::BUILTIN.color(looked), None);
            }
        }
    }
    assert!(ThemeToken::from_name("unknown_token").is_none());
}

#[test]
fn theme_token_diagnostics_report_unknown_tokens_in_entries_and_references() {
    let src = concat!(
        "theme t {\n",
        "    bogus_tok: #fff\n",
        "}\n",
        "style s {\n",
        "    bg: theme.no_color\n",
        "    padding: theme.no_num\n",
        "    border: (theme.no_w, theme.no_c)\n",
        "}\n",
        "component App {\n",
        "    view {\n",
        "        Text(\"x\").color(theme.no_mod_c).size(theme.no_mod_n)\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.program.is_none());
    let actual: Vec<(&str, &str)> = out
        .diagnostics
        .iter()
        .map(|d| (d.code, slice(src, d.span)))
        .collect();
    assert_eq!(
        actual,
        [
            ("theme.token", "theme.no_color"),
            ("theme.token", "theme.no_num"),
            ("theme.token", "theme.no_w"),
            ("theme.token", "theme.no_c"),
            ("theme.token", "bogus_tok"),
            ("theme.token", "theme.no_mod_c"),
            ("theme.token", "theme.no_mod_n"),
        ]
    );
}

#[test]
fn style_signature_reports_wrong_kind_in_theme_entries_and_token_references() {
    let entry_src = concat!(
        "theme bad {\n",
        "    text: 12\n",
        "    surface: true\n",
        "    accent: some_name\n",
        "    border: theme.text\n",
        "    gap: #ffffff\n",
        "    button_padding: false\n",
        "    font_size: ident_val\n",
        "    button_radius: theme.gap\n",
        "}\n",
        "component App { view { Text(\"ok\") } }\n",
    );
    let out = analyze_source(entry_src);
    assert!(out.program.is_none());
    let actual: Vec<(&str, &str)> = out
        .diagnostics
        .iter()
        .map(|d| (d.code, slice(entry_src, d.span)))
        .collect();
    assert_eq!(
        actual,
        [
            ("style.signature", "text: 12"),
            ("style.signature", "surface: true"),
            ("style.signature", "accent: some_name"),
            ("style.signature", "border: theme.text"),
            ("style.signature", "gap: #ffffff"),
            ("style.signature", "button_padding: false"),
            ("style.signature", "font_size: ident_val"),
            ("style.signature", "button_radius: theme.gap"),
        ]
    );

    let ref_src = concat!(
        "style s {\n",
        "    bg: theme.gap\n",
        "    padding: theme.text\n",
        "    grow: theme.accent\n",
        "    border: (theme.surface, theme.button_padding)\n",
        "}\n",
        "component App {\n",
        "    view {\n",
        "        Button(\"x\").hover_bg(theme.font_size).radius(theme.danger)\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(ref_src);
    assert!(out.program.is_none());
    let actual: Vec<(&str, &str)> = out
        .diagnostics
        .iter()
        .map(|d| (d.code, slice(ref_src, d.span)))
        .collect();
    assert_eq!(
        actual,
        [
            ("style.signature", "theme.gap"),
            ("style.signature", "theme.text"),
            ("style.signature", "theme.accent"),
            ("style.signature", "theme.surface"),
            ("style.signature", "theme.button_padding"),
            ("style.signature", "theme.font_size"),
            ("style.signature", "theme.danger"),
        ]
    );
}

#[test]
fn style_value_checks_theme_entries_builtin_theme_and_written_f64_values() {
    // Out-of-range theme entries.
    let entry_src = concat!(
        "theme bad {\n",
        "    gap: -1\n",
        "    button_padding: 1000000.1\n",
        "    font_size: 0\n",
        "    button_radius: -0.5\n",
        "}\n",
        "theme bad_font {\n",
        "    font_size: 10000.0001\n",
        "}\n",
        "component App { view { Text(\"ok\") } }\n",
    );
    let out = analyze_source(entry_src);
    assert!(out.program.is_none());
    let actual: Vec<(&str, &str)> = out
        .diagnostics
        .iter()
        .map(|d| (d.code, slice(entry_src, d.span)))
        .collect();
    assert_eq!(
        actual,
        [
            ("style.value", "gap: -1"),
            ("style.value", "button_padding: 1000000.1"),
            ("style.value", "font_size: 0"),
            ("style.value", "button_radius: -0.5"),
            ("style.value", "font_size: 10000.0001"),
        ]
    );

    // `.size(theme.button_radius)` without any theme declarations names `built-in theme`.
    let no_themes_src = "component App { view { Text(\"hi\").size(theme.button_radius) } }\n";
    let out = analyze_source(no_themes_src);
    assert!(out.program.is_none());
    assert_eq!(out.diagnostics.len(), 1);
    let d = &out.diagnostics[0];
    assert_eq!(d.code, "style.value");
    assert_eq!(slice(no_themes_src, d.span), "theme.button_radius");
    assert!(
        d.message.contains("built-in theme"),
        "expected built-in theme in: {}",
        d.message
    );
    assert!(d.message.contains("0"), "expected value in: {}", d.message);
    assert!(
        d.message.contains("(0, 10000]"),
        "expected range in: {}",
        d.message
    );

    // Even when a declared theme overrides `button_radius` to 16, built-in theme still fails first.
    let override_src = concat!(
        "theme custom { button_radius: 16 }\n",
        "component App { view { Text(\"hi\").size(theme.button_radius) } }\n",
    );
    let out = analyze_source(override_src);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].code, "style.value");
    assert!(out.diagnostics[0].message.contains("built-in theme"));

    // `gap: 10000.0001` is a valid dimension in a theme, but `.size(theme.gap)` fails on the written f64.
    let f64_theme_only = "theme hi { gap: 10000.0001 }\ncomponent App { view { Text(\"ok\") } }\n";
    let ok = analyze_source(f64_theme_only);
    assert!(
        ok.diagnostics.is_empty(),
        "gap: 10000.0001 must be valid as a dimension: {}",
        codes(&ok.diagnostics).join(", ")
    );

    let f64_size_ref = concat!(
        "theme hi { gap: 10000.0001 }\n",
        "component App { view { Text(\"hi\").size(theme.gap) } }\n",
    );
    let out = analyze_source(f64_size_ref);
    assert!(out.program.is_none());
    assert_eq!(out.diagnostics.len(), 1);
    let d = &out.diagnostics[0];
    assert_eq!(d.code, "style.value");
    assert_eq!(slice(f64_size_ref, d.span), "theme.gap");
    assert!(d.message.contains("hi"), "got: {}", d.message);
    assert!(d.message.contains("10000.0001"), "got: {}", d.message);
    assert!(d.message.contains("(0, 10000]"), "got: {}", d.message);
}

#[test]
fn style_value_checks_sibling_module_themes_in_both_import_orders_and_names_first_by_path() {
    let styles_src = concat!(
        "pub style heading { size: theme.gap }\n",
        "style unused_ref { size: theme.button_padding }\n",
    );
    let a_src = concat!(
        "pub style marker_a {}\n",
        "theme first_in_a { gap: 0 }\n",
        "theme second_in_a { gap: 20000 }\n",
    );
    let b_src = concat!(
        "pub style marker_b {}\n",
        "theme in_b { gap: 0 button_padding: 0 }\n",
    );

    for (order_label, app_src) in [
        (
            "styles then a then b",
            concat!(
                "import \"./styles.wf\" { heading }\n",
                "import \"./sub/a.wf\" { marker_a }\n",
                "import \"./z/b.wf\" { marker_b }\n",
                "component App { view { Text(\"hi\").use(heading) } }\n",
            ),
        ),
        (
            "b then a then styles",
            concat!(
                "import \"./z/b.wf\" { marker_b }\n",
                "import \"./sub/a.wf\" { marker_a }\n",
                "import \"./styles.wf\" { heading }\n",
                "component App { view { Text(\"hi\").use(heading) } }\n",
            ),
        ),
    ] {
        let resolver = files(&[
            ("app.wf", app_src),
            ("styles.wf", styles_src),
            ("sub/a.wf", a_src),
            ("z/b.wf", b_src),
        ]);
        let out = analyze_entry(&resolver, Path::new("app.wf")).expect("analyze entry");
        assert!(out.program.is_none(), "{order_label}");
        assert_eq!(
            codes(&out.diagnostics),
            ["style.value", "style.value"],
            "{order_label}"
        );

        // First reference (`theme.gap` in `heading`) fails in both `sub/a.wf` and `z/b.wf`;
        // it must report ONE diagnostic naming `first_in_a` (`sub/a.wf`), regardless of import order.
        let d_gap = &out.diagnostics[0];
        assert_eq!(
            d_gap.file.as_deref(),
            Some(Path::new("styles.wf")),
            "{order_label}"
        );
        assert_eq!(slice(styles_src, d_gap.span), "theme.gap", "{order_label}");
        assert!(
            d_gap.message.contains("first_in_a") && d_gap.message.contains("sub/a.wf"),
            "{order_label}: {}",
            d_gap.message
        );

        // Second reference (`theme.button_padding` in unused style) fails only in `z/b.wf`.
        let d_pad = &out.diagnostics[1];
        assert_eq!(
            d_pad.file.as_deref(),
            Some(Path::new("styles.wf")),
            "{order_label}"
        );
        assert_eq!(
            slice(styles_src, d_pad.span),
            "theme.button_padding",
            "{order_label}"
        );
        assert!(
            d_pad.message.contains("in_b") && d_pad.message.contains("z/b.wf"),
            "{order_label}: {}",
            d_pad.message
        );

        // `analyze_module` (where no program is emitted) also runs the graph-wide range check.
        let mod_out =
            analyze_module(&resolver, Path::new("app.wf"), Path::new("styles.wf")).unwrap();
        assert!(mod_out.program.is_none());
        assert_eq!(mod_out.diagnostics, out.diagnostics, "{order_label}");
        assert_eq!(mod_out.module.diagnostics.len(), 2, "{order_label}");
    }
}

#[test]
fn duplicate_diagnostics_cover_tokens_theme_members_declarations_and_record_named_theme() {
    // Repeated token in one theme.
    let dup_tok = concat!(
        "theme t {\n",
        "    gap: 8\n",
        "    gap: 12\n",
        "}\n",
        "component App { view { Text(\"ok\") } }\n",
    );
    let out = analyze_source(dup_tok);
    assert_eq!(codes(&out.diagnostics), ["name.duplicate"]);
    assert_eq!(slice(dup_tok, out.diagnostics[0].span), "gap: 12");

    // Second theme member in one component.
    let dup_member = concat!(
        "theme a {}\n",
        "theme b {}\n",
        "component App {\n",
        "    theme = a\n",
        "    theme = b\n",
        "    view { Text(\"ok\") }\n",
        "}\n",
    );
    let out = analyze_source(dup_member);
    assert_eq!(codes(&out.diagnostics), ["name.duplicate"]);
    assert_eq!(slice(dup_member, out.diagnostics[0].span), "theme = b");

    // Theme named like another declaration in the same file.
    for (label, src, expected_slice) in [
        (
            "two themes",
            "theme dup {}\ntheme dup {}\ncomponent App { view { Text(\"ok\") } }\n",
            "dup",
        ),
        (
            "style then theme",
            "style dup {}\ntheme dup {}\ncomponent App { view { Text(\"ok\") } }\n",
            "dup",
        ),
        (
            "theme then style",
            "theme dup {}\nstyle dup {}\ncomponent App { view { Text(\"ok\") } }\n",
            "style dup {}",
        ),
        (
            "record then theme",
            "record dup { x: int = 1 }\ntheme dup {}\ncomponent App { view { Text(\"ok\") } }\n",
            "dup",
        ),
        (
            "context then theme",
            "context dup: int = 1\ntheme dup {}\ncomponent App { view { Text(\"ok\") } }\n",
            "dup",
        ),
        (
            "component then theme",
            "component dup { view { Text(\"ok\") } }\ntheme dup {}\n",
            "dup",
        ),
        (
            "record named theme",
            "record theme { x: int = 1 }\ncomponent App { view { Text(\"ok\") } }\n",
            "theme",
        ),
    ] {
        let out = analyze_source(src);
        assert_eq!(codes(&out.diagnostics), ["name.duplicate"], "{label}");
        assert_eq!(
            slice(src, out.diagnostics[0].span),
            expected_slice,
            "{label}"
        );
    }
}

#[test]
fn theme_context_is_reported_for_every_invalid_annotated_and_inferred_position() {
    let src = concat!(
        "theme dark {}\n",
        "record BadRec { t: theme }\n",
        "context bad_list_ctx: list<theme> = []\n",
        "context bad_opt_ctx: option<theme> = none\n",
        "component App {\n",
        "    prop cb: action(theme)\n",
        "    state xs: list<theme> = []\n",
        "    state opt: option<theme> = none\n",
        "    derived n = [dark].len()\n",
        "    derived has = some(dark).is_some()\n",
        "    view { Text(\"ok\") }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.program.is_none());
    let actual: Vec<(&str, &str)> = out
        .diagnostics
        .iter()
        .map(|d| (d.code, slice(src, d.span)))
        .collect();
    assert_eq!(
        actual,
        [
            ("theme.context", "theme"),
            ("theme.context", "theme"),
            ("theme.context", "theme"),
            ("theme.context", "theme"),
            ("theme.context", "theme"),
            ("theme.context", "theme"),
            ("theme.context", "[dark]"),
            ("theme.context", "some(dark)"),
        ]
    );
}

#[test]
fn theme_type_mismatch_placeholders_ordering_and_no_default_rules() {
    // Non-theme expression in theme member, theme label, theme field in placeholder,
    // bare theme in placeholder, ordering comparison, and callback prop.
    let src = concat!(
        "theme dark {}\n",
        "theme light {}\n",
        "component Child {\n",
        "    prop on_done: action\n",
        "    view { Text(\"c\") }\n",
        "}\n",
        "component App {\n",
        "    state cur = dark\n",
        "    derived ordered = dark < light\n",
        "    theme = 42\n",
        "    view {\n",
        "        Column {\n",
        "            Text(dark)\n",
        "            Text(cur)\n",
        "            Text(\"{cur}\")\n",
        "            Text(\"{dark}\")\n",
        "            Child(on_done: dark)\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.program.is_none());
    let actual: Vec<(&str, &str)> = out
        .diagnostics
        .iter()
        .map(|d| (d.code, slice(src, d.span)))
        .collect();
    assert_eq!(
        actual,
        [
            ("type.mismatch", "dark < light"),
            ("type.mismatch", "theme = 42"),
            ("type.mismatch", "dark"),
            ("type.mismatch", "cur"),
            ("type.mismatch", "cur"),
            ("name.undefined", "dark"),
            ("type.mismatch", "on_done: dark"),
        ]
    );

    // `field.initializer` for state and context of type `theme`, and `prop.missing` for omitted prop.
    let no_default_src = concat!(
        "theme dark {}\n",
        "context global_theme: theme\n",
        "component Child {\n",
        "    prop skin: theme\n",
        "    view { Text(\"c\") }\n",
        "}\n",
        "component App {\n",
        "    state cur: theme\n",
        "    view { Child() }\n",
        "}\n",
    );
    let out = analyze_source(no_default_src);
    assert!(out.program.is_none());
    let actual: Vec<(&str, &str)> = out
        .diagnostics
        .iter()
        .map(|d| (d.code, slice(no_default_src, d.span)))
        .collect();
    assert_eq!(
        actual,
        [
            ("field.initializer", "context global_theme: theme"),
            ("field.initializer", "state cur: theme"),
            ("prop.missing", "Child"),
        ]
    );
}

#[test]
fn theme_imports_enforce_privacy_missing_export_non_reexport_and_duplicate_bindings() {
    let base = files(&[
        (
            "themes.wf",
            concat!(
                "import \"./inner.wf\" { indirect }\n",
                "pub theme dark { text: #fff }\n",
                "theme secret { text: #000 }\n",
                "pub style card { bg: theme.surface }\n",
            ),
        ),
        ("inner.wf", "pub theme indirect { gap: 12 }\n"),
    ]);

    for (label, app_src, expected_code, expected_slice) in [
        (
            "private theme",
            "import \"./themes.wf\" { secret }\ncomponent App { view { Text(\"ok\") } }\n",
            "module.private",
            "secret",
        ),
        (
            "missing theme",
            "import \"./themes.wf\" { missing }\ncomponent App { view { Text(\"ok\") } }\n",
            "module.missing_export",
            "missing",
        ),
        (
            "non-re-exported theme",
            "import \"./themes.wf\" { indirect }\ncomponent App { view { Text(\"ok\") } }\n",
            "module.missing_export",
            "indirect",
        ),
        (
            "duplicate theme import",
            "import \"./themes.wf\" { dark, dark }\ncomponent App { view { Text(\"ok\") } }\n",
            "name.duplicate",
            "dark",
        ),
    ] {
        let mut resolver = MemoryResolver {
            files: base.files.clone(),
        };
        resolver
            .files
            .insert(PathBuf::from("app.wf"), app_src.into());
        let out = analyze_entry(&resolver, Path::new("app.wf")).unwrap();
        assert!(out.program.is_none(), "{label}");
        assert_eq!(codes(&out.diagnostics), [expected_code], "{label}");
        assert_eq!(
            slice(app_src, out.diagnostics[0].span),
            expected_slice,
            "{label}"
        );
    }

    // Importing `pub theme` and `pub style` together in one import list succeeds.
    let mut resolver = MemoryResolver {
        files: base.files.clone(),
    };
    resolver.files.insert(
        PathBuf::from("app.wf"),
        concat!(
            "import \"./themes.wf\" { dark, card }\n",
            "component App {\n",
            "    theme = dark\n",
            "    view { Column.use(card) { Text(\"ok\") } }\n",
            "}\n",
        )
        .into(),
    );
    let out = analyze_entry(&resolver, Path::new("app.wf")).unwrap();
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    assert!(out.program.is_some());
}

#[test]
fn shadowing_cross_file_equality_private_theme_prop_and_token_style_overlay_succeed() {
    let resolver = files(&[
        (
            "themes.wf",
            concat!(
                "pub theme light { window_bg: #ffffff text: #111111 gap: 8 }\n",
                "pub style surface_card {\n",
                "    bg: theme.surface\n",
                "    padding: theme.button_padding\n",
                "    radius: theme.button_radius\n",
                "    border: (1, theme.border)\n",
                "    max_width: theme.gap\n",
                "}\n",
            ),
        ),
        (
            "panel.wf",
            concat!(
                "import \"./themes.wf\" { light }\n",
                "pub component Panel {\n",
                "    prop skin: theme\n",
                "    derived is_light = skin == light\n",
                "    theme = skin\n",
                "    view { Text(\"{is_light}\").color(theme.text) }\n",
                "}\n",
            ),
        ),
        (
            "app.wf",
            concat!(
                "import \"./themes.wf\" { light, surface_card }\n",
                "import \"./panel.wf\" { Panel }\n",
                "theme dark { window_bg: #111111 }\n",
                "context fallback: theme = dark\n",
                "component App {\n",
                "    state before_shadow = dark\n",
                "    state dark: int = 7\n",
                "    inject fallback\n",
                "    derived shadowed: int = dark\n",
                "    derived same: bool = before_shadow == light\n",
                "    derived chosen: theme = fallback\n",
                "    theme = chosen\n",
                "    view {\n",
                "        Column.use(surface_card).bg(theme.accent) {\n",
                "            Text(\"{shadowed} {same}\").size(theme.font_size)\n",
                "            Panel(skin: before_shadow)\n",
                "            Button(\"go\").hover_bg(theme.button_hover_bg)\n",
                "        }\n",
                "    }\n",
                "}\n",
            ),
        ),
    ]);

    let out = analyze_entry(&resolver, Path::new("app.wf")).unwrap();
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    let program = out.program.expect("validated program");
    assert_eq!(program.themes().len(), 2);
    assert_eq!(program.themes()[0].name(), "light");
    assert_eq!(program.themes()[1].name(), "dark");

    let app = program.component(program.runnable_component().expect("runnable"));
    assert_eq!(app.fields()[0].ty(), ValueType::Theme);
    assert_eq!(app.fields()[1].ty(), ValueType::Int);
    assert_eq!(app.fields()[2].ty(), ValueType::Theme);
    assert_eq!(app.fields()[3].ty(), ValueType::Int);
    let theme_member = app.theme().expect("App theme member");
    assert_eq!(theme_member.expr().ty(), ValueType::Theme);
    assert_eq!(theme_member.deps(), &[app.fields()[5].id()]);

    // Verify flattened style tokens and override (`bg` replaced `theme.surface` with `theme.accent`).
    let col = app.node(app.view_roots()[0]).as_element().expect("Column");
    assert_eq!(
        col.style().bg(),
        Some(StyleColor::Token(ThemeToken::Accent).into())
    );
    assert_eq!(
        col.style().padding_x(),
        Some(StyleLength::Token(ThemeToken::ButtonPadding))
            .map(|_| weft_compiler::program::NodeLength::Token(ThemeToken::ButtonPadding))
    );
    assert_eq!(
        col.style().radius(),
        Some(StyleNumber::Token(ThemeToken::ButtonRadius))
    );
    assert_eq!(
        col.style().border(),
        Some(Border {
            width: StyleNumber::Literal(1.0),
            color: StyleColor::Token(ThemeToken::Border),
        })
    );
    assert_eq!(
        col.style().max_width(),
        Some(StyleNumber::Token(ThemeToken::Gap))
    );

    // Column(gap: theme.gap) stays an expression reading a field named `theme`, not a token.
    let named_arg_src = concat!(
        "record Metrics { gap: int = 4 }\n",
        "component App {\n",
        "    state theme = Metrics(gap: 12)\n",
        "    view { Column(gap: theme.gap) { Text(\"ok\") } }\n",
        "}\n",
    );
    let named_ok = analyze_source(named_arg_src);
    assert!(
        named_ok.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&named_ok.diagnostics).join(", ")
    );
    let named_bad = analyze_source(
        "theme dark { gap: 12 }\ncomponent App { view { Column(gap: theme.gap) { Text(\"ok\") } } }\n",
    );
    assert_eq!(codes(&named_bad.diagnostics), ["name.undefined"]);

    // Type descriptor for `theme` is `"theme"`.
    assert_eq!(program.type_descriptor(ValueType::Theme), "theme");

    // Style target diagnostics fire for token-valued properties, and all 6 RFC 0009 slots accept tokens.
    let flex_and_targets = concat!(
        "style flex_tok {\n",
        "    grow: theme.gap\n",
        "    shrink: theme.button_radius\n",
        "    min_width: theme.button_padding\n",
        "    max_width: theme.gap\n",
        "    min_height: theme.button_radius\n",
        "    max_height: theme.font_size\n",
        "}\n",
        "component App {\n",
        "    view {\n",
        "        Row.use(flex_tok) {\n",
        "            Text(\"ok\").use(flex_tok)\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let flex_out = analyze_source(flex_and_targets);
    assert!(
        flex_out.diagnostics.is_empty(),
        "unexpected flex token diagnostics: {}",
        codes(&flex_out.diagnostics).join(", ")
    );
    let s = &flex_out.module.components[0].node_styles[0];
    assert_eq!(s.grow, Some(StyleNumber::Token(ThemeToken::Gap)));
    assert_eq!(s.shrink, Some(StyleNumber::Token(ThemeToken::ButtonRadius)));
    assert_eq!(
        s.min_width,
        Some(StyleNumber::Token(ThemeToken::ButtonPadding))
    );
    assert_eq!(s.max_width, Some(StyleNumber::Token(ThemeToken::Gap)));
    assert_eq!(
        s.min_height,
        Some(StyleNumber::Token(ThemeToken::ButtonRadius))
    );
    assert_eq!(s.max_height, Some(StyleNumber::Token(ThemeToken::FontSize)));

    let target_src = concat!(
        "component App {\n",
        "    view {\n",
        "        Column.color(theme.text) {\n",
        "            Text(\"x\").hover_bg(theme.accent)\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let target_out = analyze_source(target_src);
    assert_eq!(
        codes(&target_out.diagnostics),
        ["style.target", "style.target"]
    );
}
