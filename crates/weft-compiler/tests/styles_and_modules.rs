use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use weft_compiler::{
    analyze_entry, analyze_source, Border, MemoryResolver, SourceResolver, StyleColor, StyleLength,
    StyleNumber, StyleWeight,
};
use weft_syntax::Rgba8;

fn files(items: &[(&str, &str)]) -> MemoryResolver {
    MemoryResolver {
        files: items
            .iter()
            .map(|(k, v)| (PathBuf::from(k), (*v).into()))
            .collect(),
    }
}

#[test]
fn overlays_follow_source_order_across_forward_repeated_and_diamond_uses() {
    let out = analyze_source(
        r#"
        style panel { padding_x: 31 use: left padding_y: 33 use: right use: base padding_y: 35 }
        style left { use: base padding_x: 10 width: 21 }
        style right { use: base padding_y: 20 height: 22 }
        style base { padding: 2 border: (0.5, #fea0cc80) bg: #123 radius: 9 }
        component A { state n = 27 view {
            Row(padding: n, width: 3).padding_x(11).use(panel).padding_y(1.5) {
                Text("x", size: n, weight: medium).size(12).bold().color(#aBc)
                Button("ok").use(panel)
            }
            Column(padding: n).padding_x(0)
            Column(padding: n).padding_x(2).padding(5)
        } }
    "#,
    );
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    let comp = &out.module.components[0];
    let s = &comp.node_styles;
    let px = |v| Some(StyleLength::Px(v));
    assert_eq!(s.len(), 5);
    assert_eq!(
        (s[0].padding_x, s[0].padding_y, s[0].width, s[0].height),
        (px(2.0), px(1.5), px(21.0), px(22.0))
    );
    assert_eq!(s[0].radius, Some(StyleNumber::Literal(9.0)));
    assert_eq!(
        s[0].border,
        Some(Border {
            width: StyleNumber::Literal(0.5),
            color: StyleColor::Literal(Rgba8([254, 160, 204, 128]))
        })
    );
    assert_eq!(s[1].size, px(12.0));
    assert_eq!(s[1].weight, Some(StyleWeight::Bold));
    assert_eq!(
        s[1].color,
        Some(StyleColor::Literal(Rgba8([170, 187, 204, 255])))
    );
    assert_eq!((s[2].padding_x, s[2].padding_y), (px(2.0), px(35.0)));
    assert_eq!(
        (s[3].padding_x, s[3].padding_y),
        (px(0.0), Some(StyleLength::Argument(0)))
    );
    assert_eq!((s[4].padding_x, s[4].padding_y), (px(5.0), px(5.0)));
    assert_eq!(comp.view_bindings.len(), 1);
    assert_eq!(comp.view_bindings[0].node_path, "view[1]");
}

#[test]
fn validates_every_static_property_even_when_unused_or_overridden() {
    for bad in [
        "padding: -1",
        "padding_x: true",
        "padding_y: #123",
        "width: missing",
        "height: 1000000.1",
        "radius: -0.1",
        "size: 0",
        "size: 10001",
        "size: 0.00000000000000000000000000000000000000000000000001",
        "bg: 123",
        "hover_bg: true",
        "border: (#123, 1)",
        "border: (-1, #000)",
        "border: (1)",
        "border: (1, #abc, #abc)",
        "color: false",
        "bold: 1",
        "use: (base, base)",
        "use: absent",
        "size_typo: 12",
    ] {
        let out = analyze_source(&format!(
            "style base {{}} pub style unused {{ {bad} size: 1 }}"
        ));
        assert!(!out.diagnostics.is_empty(), "{bad}");
        assert!(out.diagnostics.iter().all(|d| d.span.end > d.span.start));
    }
    for bad in [
        ".bold(false)",
        ".size()",
        ".use()",
        ".bg(#abc,#def)",
        ".border(0)",
        ".radius(-1)",
        ".width(1000001)",
        ".use(unknown)",
        ".bogus(1)",
        ".size(2+2)",
    ] {
        let src = format!("component A {{ view {{ Button(\"x\"){bad}.size(1) }} }}");
        assert!(!analyze_source(&src).diagnostics.is_empty(), "{bad}");
    }
    for (node, reason) in [
        ("Column.use(font)", "text styling"),
        ("Text(\"x\").use(hover)", "hover_bg"),
    ] {
        let out = analyze_source(&format!("style font {{ bold: false }} style hover {{ hover_bg: #def }} component C {{ view {{ {node} }} }}"));
        assert!(out.diagnostics.iter().any(|d| d.message.contains(reason)));
    }
}

#[test]
fn static_legacy_expressions_use_runtime_numeric_semantics_and_bounds() {
    let out = analyze_source(
        r#"component C { view { Text("ok", size: (17 / 2) + 0.5, weight: medium) } }"#,
    );
    assert!(out.diagnostics.is_empty());
    assert_eq!(
        out.module.components[0].node_styles[0].size,
        Some(StyleLength::Px(8.5))
    );
    assert_eq!(
        out.module.components[0].node_styles[0].weight,
        Some(StyleWeight::Medium)
    );
    for invalid in ["0 - 1", "0.0", "1 / (3 - 3)", "9000000 * 4000000000000000"] {
        let src = format!("component C {{ view {{ Text(\"x\", size: {invalid}).size(12) }} }}");
        assert!(!analyze_source(&src).diagnostics.is_empty(), "{invalid}");
    }
}

#[test]
fn deep_inheritance_and_shared_diamonds_are_resolved_without_stack_or_expansion() {
    let mut src = String::new();
    for i in 0..6000 {
        src.push_str(&format!(
            "style s{i} {{ use: s{} use: s{} }}\n",
            i + 1,
            i + 1
        ));
    }
    src.push_str("style s6000 { radius: 7 }");
    let out = analyze_source(&src);
    assert!(out.diagnostics.is_empty());
    assert_eq!(
        out.module.visible_styles["s0"].radius,
        Some(StyleNumber::Literal(7.0))
    );
    src.push_str(
        " style loop1 { use: loop2 } style loop2 { use: loop1 } style direct { use: direct }",
    );
    let out = analyze_source(&src);
    assert_eq!(
        out.diagnostics
            .iter()
            .filter(|d| d.message.contains("circular style"))
            .count(),
        2
    );
}

struct CountingResolver {
    memory: MemoryResolver,
    reads: RefCell<BTreeMap<PathBuf, usize>>,
}
impl SourceResolver for CountingResolver {
    fn open(&self, id: &Path) -> io::Result<Box<dyn io::Read + '_>> {
        *self.reads.borrow_mut().entry(id.into()).or_default() += 1;
        self.memory.open(id)
    }
}

#[test]
fn resolves_relative_to_each_owner_and_shares_canonical_diamond_modules() {
    let resolver = CountingResolver {
        memory: files(&[
            (
                "ui/app.wf",
                r#"import "./sub\left.wf" { left } import "./right.wf" { right } component C { view { Row.use(left).use(right) } }"#,
            ),
            (
                "ui/sub/left.wf",
                r#"import "../common.wf" { exported } pub style left { use: exported padding_x: 2 }"#,
            ),
            (
                "ui/right.wf",
                r#"import "sub/../common.wf" { exported } pub style right { use: exported padding_y: 4 }"#,
            ),
            (
                "ui/common.wf",
                "style hidden { radius: 6 } pub style exported { use: hidden }",
            ),
        ]),
        reads: RefCell::default(),
    };
    let out = analyze_entry(&resolver, Path::new("./ui/app.wf")).unwrap();
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    assert_eq!(resolver.reads.borrow().len(), 4);
    assert!(resolver.reads.borrow().values().all(|&n| n == 1));
    assert_eq!(out.module.visible_styles.len(), 2);
    assert_eq!(
        out.module.components[0].node_styles[0].radius,
        Some(StyleNumber::Literal(6.0))
    );
}

#[test]
fn rejects_missing_private_reexported_duplicate_and_cyclic_imports() {
    for (src, reason) in [
        (r#"import "missing.wf" { x }"#, "cannot import"),
        (r#"import "style.wf" { absent }"#, "does not export"),
        (r#"import "style.wf" { hidden }"#, "private style"),
        (r#"import "style.wf" { indirect }"#, "does not export"),
        (r#"import "style.wf" { a, a }"#, "duplicate style"),
        (
            r#"import "style.wf" { a } import "./style.wf" { a }"#,
            "duplicate style",
        ),
        (r#"style a {} import "style.wf" { a }"#, "duplicate style"),
        ("style a {} pub style a {}", "duplicate style"),
        (
            r#"import "./app.wf" { a } pub style a {}"#,
            "circular module",
        ),
    ] {
        let resolver = files(&[
            ("app.wf", src),
            (
                "style.wf",
                r#"import "other.wf" { indirect } style hidden {} pub style a { use: hidden }"#,
            ),
            ("other.wf", "pub style indirect {}"),
        ]);
        let out = analyze_entry(&resolver, Path::new("app.wf")).unwrap();
        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.message.contains(reason)
                    && d.file.as_deref() == Some(Path::new("app.wf"))),
            "{src}: {:?}",
            out.diagnostics
        );
    }
    let resolver = files(&[
        ("app.wf", r#"import "other.wf" { b } pub style a {}"#),
        ("other.wf", r#"import "app.wf" { a } pub style b {}"#),
    ]);
    let out = analyze_entry(&resolver, Path::new("app.wf")).unwrap();
    assert!(out
        .diagnostics
        .iter()
        .any(|d| d.message.contains("circular module")
            && d.file.as_deref() == Some(Path::new("other.wf"))));
    assert!(!analyze_source(r#"import "other.wf" { b }"#)
        .diagnostics
        .is_empty());
}

#[test]
fn rejects_nonportable_and_escaping_paths_before_reading_a_dependency() {
    for bad in [
        "../outside.wf",
        "q/../../outside.wf",
        "/abs.wf",
        r"C:\abs.wf",
        r"\\server\lib.wf",
        "C:drive.wf",
        "q/CON.wf",
        "x./y.wf",
        "a:b.wf",
        "foo?.wf",
        "a\u{0}b.wf",
        "q.txt",
        "ext.WF",
        ".wf",
        &format!("{}.wf", "a".repeat(1024)),
    ] {
        let src = format!("import \"{bad}\" {{ x }}");
        let resolver = CountingResolver {
            memory: files(&[("app.wf", &src)]),
            reads: RefCell::default(),
        };
        let out = analyze_entry(&resolver, Path::new("app.wf")).unwrap();
        assert_eq!(out.diagnostics.len(), 1, "{bad}");
        assert_eq!(resolver.reads.borrow().len(), 1);
    }
}

#[test]
fn long_style_names_do_not_multiply_diagnostic_bytes() {
    let check = |len| {
        let src = format!(
            "style {} {{ {} }}",
            "s".repeat(len),
            "bg: true ".repeat(500)
        );
        let out = analyze_source(&src);
        assert_eq!(out.diagnostics.len(), 500);
        out.diagnostics
            .iter()
            .map(|d| d.message.len())
            .sum::<usize>()
    };
    assert_eq!(check(1), check(16000));
}

#[test]
fn style_queries_find_the_winning_write_in_the_same_project_read() {
    use weft_compiler::{analyze_entry_with_style_sources, StyleProperty};
    use weft_syntax::Span;

    let entry = Path::new("app.wf");
    let memory = files(&[
        (
            "app.wf",
            r#"import "styles.wf" { card }
            component Other { view { Row } }
            component C { state w = 42 view {
                Column(width: w, padding: 6).use(card).padding_y(3) {
                    Text("ok", weight: regular).bold()
                }
            } }"#,
        ),
        (
            "styles.wf",
            r#"import "colors.wf" { palette }
            style first { padding_x: 8 }
            pub style card { use: palette use: first use: palette bg: #abc }"#,
        ),
        (
            "colors.wf",
            "style private { padding_x: 4 bg: #abc } pub style palette { use: private }",
        ),
    ]);
    let resolver = CountingResolver {
        memory,
        reads: RefCell::default(),
    };
    let mut column_span = Span::default();
    for (node, property, file, spelling, kind, definition) in [
        (
            &[0][..],
            "padding_x",
            "colors.wf",
            "padding_x: 4",
            "definition",
            Some("private"),
        ),
        (
            &[0][..],
            "padding_y",
            "app.wf",
            ".padding_y(3)",
            "modifier",
            None,
        ),
        (&[0][..], "width", "app.wf", "width: w", "argument", None),
        (
            &[0][..],
            "bg",
            "styles.wf",
            "bg: #abc",
            "definition",
            Some("card"),
        ),
        (&[0, 0][..], "weight", "app.wf", ".bold()", "modifier", None),
    ] {
        resolver.reads.borrow_mut().clear();
        let (out, sources) = analyze_entry_with_style_sources(
            &resolver,
            entry,
            StyleProperty::parse(property).unwrap(),
        )
        .unwrap();
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let (&first, rest) = node.split_first().unwrap();
        let root = out.document.components[1].view[first].as_element().unwrap();
        let target = rest
            .iter()
            .fold(root, |n, &j| n.children[j].as_element().unwrap());
        if node == [0] {
            column_span = target.span;
        }
        let source = sources.get(entry, target.span).expect(property);
        assert_eq!(source.file.as_ref(), Path::new(file));
        assert_eq!(source.definition.as_deref(), definition);
        assert_eq!(source.kind, kind);
        assert_eq!(
            &resolver.memory.files[Path::new(file)][source.span.start..source.span.end],
            spelling
        );
        let reads = resolver.reads.borrow();
        assert_eq!(reads.len(), 3);
        assert!(reads.values().all(|&n| n == 1));
    }
    let (_, border_sources) =
        analyze_entry_with_style_sources(&resolver, entry, StyleProperty::parse("border").unwrap())
            .unwrap();
    for (file, span) in [
        (entry, column_span),
        (entry, Span::new(999, 1000)),
        (Path::new("other.wf"), column_span),
    ] {
        assert!(border_sources.get(file, span).is_none());
    }
    assert!(border_sources.is_empty());
}

#[test]
fn deep_style_queries_preserve_diamond_sharing_and_suppress_invalid_origins() {
    use weft_compiler::{analyze_entry_with_style_sources, StyleProperty};

    let entry = Path::new("app.wf");
    let property = StyleProperty::parse("bg").unwrap();
    let mut text = String::from("component C { view { Row.use(s0) } } ");
    for i in 0..4000 {
        text.push_str(&format!("style s{i} {{ use: s{j} use: s{j} }} ", j = i + 1));
    }
    text.push_str("style s4000 { bg: #abc }");
    let mut resolver = files(&[("app.wf", &text)]);
    let (analysis, sources) = analyze_entry_with_style_sources(&resolver, entry, property).unwrap();
    assert!(analysis.diagnostics.is_empty());
    let row_span = analysis.document.components[0].view[0].span();
    assert_eq!(
        sources.get(entry, row_span).unwrap().definition.as_deref(),
        Some("s4000")
    );
    resolver
        .files
        .get_mut(entry)
        .unwrap()
        .push_str(" style unused { use: unused }");
    let (analysis, sources) = analyze_entry_with_style_sources(&resolver, entry, property).unwrap();
    assert!(analysis.diagnostics.iter().any(|d| d.code == "style.cycle"));
    assert!(sources.get(entry, row_span).is_none());
    assert!(sources.is_empty());
}

#[test]
fn style_sources_resolve_per_module_bindings_and_default_and_named_slot_content() {
    use weft_compiler::{analyze_entry_with_style_sources, StyleProperty};
    use weft_syntax::Span;

    let theme_src = "pub style pill {\n    bg: #112233\n}\n";
    let card_src = concat!(
        "import \"./theme.wf\" { pill }\n",
        "pub component Card {\n",
        "    prop width: int = 10\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"card\").use(pill)\n",
        "            slot\n",
        "            slot(footer)\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let app_src = concat!(
        "import \"./card.wf\" { Card }\n",
        "style pill {\n",
        "    bg: #445566\n",
        "}\n",
        "component App {\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"app\").use(pill)\n",
        "            Card(width: 24) {\n",
        "                Text(\"default\").use(pill)\n",
        "                slot(footer) {\n",
        "                    Row(width: 40) {\n",
        "                        Text(\"footer\").use(pill)\n",
        "                    }\n",
        "                }\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
    );

    let span_of = |src: &str, needle: &str| {
        let start = src.find(needle).expect("fixture needle present");
        assert_eq!(src.matches(needle).count(), 1);
        Span::new(start, start + needle.len())
    };

    let entry = Path::new("app.wf");
    let card_path = Path::new("card.wf");
    let theme_path = Path::new("theme.wf");
    let resolver = CountingResolver {
        memory: files(&[
            ("theme.wf", theme_src),
            ("card.wf", card_src),
            ("app.wf", app_src),
        ]),
        reads: RefCell::default(),
    };

    let (analysis, bg_sources) =
        analyze_entry_with_style_sources(&resolver, entry, StyleProperty::parse("bg").unwrap())
            .unwrap();
    assert!(analysis.diagnostics.is_empty());
    assert_eq!(resolver.reads.borrow().len(), 3);
    assert!(resolver.reads.borrow().values().all(|&n| n == 1));

    let card_text = span_of(card_src, r#"Text("card").use(pill)"#);
    let card_src_entry = bg_sources
        .get(card_path, card_text)
        .expect("card element bg source");
    assert_eq!(card_src_entry.file.as_ref(), theme_path);
    assert_eq!(card_src_entry.kind, "definition");
    assert_eq!(card_src_entry.definition.as_deref(), Some("pill"));
    assert_eq!(
        &theme_src[card_src_entry.span.start..card_src_entry.span.end],
        "bg: #112233"
    );

    for needle in [
        r#"Text("app").use(pill)"#,
        r#"Text("default").use(pill)"#,
        r#"Text("footer").use(pill)"#,
    ] {
        let el_span = span_of(app_src, needle);
        let src_entry = bg_sources.get(entry, el_span).expect("app bg source");
        assert_eq!(src_entry.file.as_ref(), entry);
        assert_eq!(src_entry.kind, "definition");
        assert_eq!(src_entry.definition.as_deref(), Some("pill"));
        assert_eq!(
            &app_src[src_entry.span.start..src_entry.span.end],
            "bg: #445566"
        );
    }

    // Elements without a writer for `radius` have no recorded source.
    let (analysis, radius_sources) =
        analyze_entry_with_style_sources(&resolver, entry, StyleProperty::parse("radius").unwrap())
            .unwrap();
    assert!(analysis.diagnostics.is_empty());
    assert!(radius_sources.get(card_path, card_text).is_none());
    assert!(radius_sources
        .get(entry, span_of(app_src, r#"Text("default").use(pill)"#))
        .is_none());
    assert!(radius_sources.is_empty());

    // Component invocation `prop` arguments named after style properties are not recorded as
    // element style writers, while built-in elements inside named slot content are recorded.
    let (analysis, width_sources) =
        analyze_entry_with_style_sources(&resolver, entry, StyleProperty::parse("width").unwrap())
            .unwrap();
    assert!(analysis.diagnostics.is_empty());
    let call_needle = concat!(
        "Card(width: 24) {\n",
        "                Text(\"default\").use(pill)\n",
        "                slot(footer) {\n",
        "                    Row(width: 40) {\n",
        "                        Text(\"footer\").use(pill)\n",
        "                    }\n",
        "                }\n",
        "            }",
    );
    assert!(width_sources
        .get(entry, span_of(app_src, call_needle))
        .is_none());
    let row_needle = concat!(
        "Row(width: 40) {\n",
        "                        Text(\"footer\").use(pill)\n",
        "                    }",
    );
    let row_source = width_sources
        .get(entry, span_of(app_src, row_needle))
        .expect("named slot Row width source");
    assert_eq!(row_source.file.as_ref(), entry);
    assert_eq!(row_source.kind, "argument");
    assert_eq!(row_source.definition, None);
    assert_eq!(
        &app_src[row_source.span.start..row_source.span.end],
        "width: 40"
    );
}

#[test]
fn flex_style_properties_parse_in_styles_and_modifiers_on_all_four_elements() {
    use weft_compiler::{analyze_entry_with_style_sources, StyleProperty};

    let src = concat!(
        "style flex_all {\n",
        "    grow: 1.5\n",
        "    shrink: 0\n",
        "    min_width: 0\n",
        "    max_width: 1000000\n",
        "    min_height: 12.5\n",
        "    max_height: 400\n",
        "}\n",
        "component App {\n",
        "    view {\n",
        "        Column.use(flex_all) {\n",
        "            Row.use(flex_all) {\n",
        "                Text(\"a\").use(flex_all)\n",
        "                Button(\"b\").use(flex_all)\n",
        "            }\n",
        "            Column.grow(0).shrink(1000000).min_width(10).max_width(200).min_height(5).max_height(80) {\n",
        "                Row.grow(0.25).shrink(2).min_width(20).max_width(300).min_height(8).max_height(90) {\n",
        "                    Text(\"c\").grow(1).shrink(0.5).min_width(30).max_width(150).min_height(10).max_height(60)\n",
        "                    Button(\"d\").grow(2).shrink(0).min_width(40).max_width(160).min_height(14).max_height(70)\n",
        "                }\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let styles = &out.module.components[0].node_styles;
    assert_eq!(styles.len(), 8);
    let num = |v| Some(StyleNumber::Literal(v));
    // Elements 0..4 use `flex_all` across Column, Row, Text, Button.
    for style in &styles[0..4] {
        assert_eq!(style.grow, num(1.5));
        assert_eq!(style.shrink, num(0.0));
        assert_eq!(style.min_width, num(0.0));
        assert_eq!(style.max_width, num(1_000_000.0));
        assert_eq!(style.min_height, num(12.5));
        assert_eq!(style.max_height, num(400.0));
    }
    // Elements 4..8 use direct modifiers on Column, Row, Text, Button.
    assert_eq!(
        (
            styles[4].grow,
            styles[4].shrink,
            styles[4].min_width,
            styles[4].max_width,
            styles[4].min_height,
            styles[4].max_height
        ),
        (
            num(0.0),
            num(1_000_000.0),
            num(10.0),
            num(200.0),
            num(5.0),
            num(80.0)
        )
    );
    assert_eq!(
        (
            styles[7].grow,
            styles[7].shrink,
            styles[7].min_width,
            styles[7].max_width,
            styles[7].min_height,
            styles[7].max_height
        ),
        (
            num(2.0),
            num(0.0),
            num(40.0),
            num(160.0),
            num(14.0),
            num(70.0)
        )
    );

    // Lowered program preserves all six slots.
    let program = out.program.expect("validated program");
    let comp = program.component(program.runnable_component().expect("runnable"));
    let root_el = comp.node(comp.view_roots()[0]).as_element().expect("root");
    assert_eq!(root_el.style().grow(), num(1.5));
    assert_eq!(root_el.style().shrink(), num(0.0));
    assert_eq!(root_el.style().min_width(), num(0.0));
    assert_eq!(root_el.style().max_width(), num(1_000_000.0));
    assert_eq!(root_el.style().min_height(), num(12.5));
    assert_eq!(root_el.style().max_height(), num(400.0));

    // StyleProperty::parse accepts all six properties and style-source queries trace them.
    let resolver = files(&[("app.wf", src)]);
    let entry = Path::new("app.wf");
    for prop_name in [
        "grow",
        "shrink",
        "min_width",
        "max_width",
        "min_height",
        "max_height",
    ] {
        let prop = StyleProperty::parse(prop_name).expect("known flex style property");
        assert_eq!(prop.name(), prop_name);
        let (analysis, sources) =
            analyze_entry_with_style_sources(&resolver, entry, prop).expect("style sources");
        assert!(analysis.diagnostics.is_empty());
        assert!(!sources.is_empty());
    }

    // Named arguments are not accepted for the six properties.
    for arg in [
        "grow: 1",
        "shrink: 0",
        "min_width: 10",
        "max_width: 100",
        "min_height: 10",
        "max_height: 100",
    ] {
        let bad_src = format!("component App {{ view {{ Text(\"x\", {arg}) }} }}");
        let bad = analyze_source(&bad_src);
        assert!(
            bad.diagnostics
                .iter()
                .any(|d| d.code == "argument.unsupported"),
            "expected argument.unsupported for `{arg}`"
        );
    }
}

#[test]
fn flex_style_properties_diagnose_out_of_range_and_signature_errors_with_exact_spans() {
    let props = [
        "grow",
        "shrink",
        "min_width",
        "max_width",
        "min_height",
        "max_height",
    ];
    for prop in props {
        for bad_val in ["-1", "-0.1", "1000001", "1000000.1"] {
            let entry = format!("{prop}: {bad_val}");
            let src =
                format!("style s {{ {entry} }}\ncomponent C {{ view {{ Text(\"x\").use(s) }} }}\n");
            let out = analyze_source(&src);
            assert_eq!(out.diagnostics.len(), 1, "entry `{entry}`");
            let d = &out.diagnostics[0];
            assert_eq!(d.code, "style.value", "entry `{entry}`");
            assert_eq!(&src[d.span.start..d.span.end], entry);

            let modifier = format!(".{prop}({bad_val})");
            let mod_src = format!("component C {{ view {{ Text(\"x\"){modifier} }} }}\n");
            let mod_out = analyze_source(&mod_src);
            assert_eq!(mod_out.diagnostics.len(), 1, "modifier `{modifier}`");
            let md = &mod_out.diagnostics[0];
            assert_eq!(md.code, "style.value", "modifier `{modifier}`");
            assert_eq!(&mod_src[md.span.start..md.span.end], modifier);
        }

        for bad_sig in ["#fff", "foo", "(1, 2)"] {
            let entry = format!("{prop}: {bad_sig}");
            let src =
                format!("style s {{ {entry} }}\ncomponent C {{ view {{ Text(\"x\").use(s) }} }}\n");
            let out = analyze_source(&src);
            assert_eq!(out.diagnostics.len(), 1, "entry `{entry}`");
            let d = &out.diagnostics[0];
            assert_eq!(d.code, "style.signature", "entry `{entry}`");
            assert_eq!(&src[d.span.start..d.span.end], entry);
        }

        for bad_mod in [
            format!(".{prop}(#fff)"),
            format!(".{prop}(foo)"),
            format!(".{prop}(1, 2)"),
            format!(".{prop}()"),
        ] {
            let src = format!("component C {{ view {{ Text(\"x\"){bad_mod} }} }}\n");
            let out = analyze_source(&src);
            assert_eq!(out.diagnostics.len(), 1, "modifier `{bad_mod}`");
            let d = &out.diagnostics[0];
            assert_eq!(d.code, "style.signature", "modifier `{bad_mod}`");
            assert_eq!(&src[d.span.start..d.span.end], bad_mod);
        }
    }
}

#[test]
fn flex_style_properties_follow_later_writes_and_use_overlays() {
    let src = concat!(
        "style base {\n",
        "    grow: 1\n",
        "    shrink: 2\n",
        "    min_width: 10\n",
        "    max_width: 200\n",
        "    min_height: 20\n",
        "    max_height: 300\n",
        "}\n",
        "style patch {\n",
        "    shrink: 0\n",
        "    max_width: 150\n",
        "    min_height: 30\n",
        "}\n",
        "style combined {\n",
        "    grow: 5\n",
        "    use: base\n",
        "    use: patch\n",
        "    max_height: 250\n",
        "}\n",
        "component App {\n",
        "    view {\n",
        "        Row.min_width(4).use(combined).grow(3).min_width(40).max_width(120)\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let num = |v| Some(StyleNumber::Literal(v));
    let s = out.module.components[0].node_styles[0];
    assert_eq!(s.grow, num(3.0));
    assert_eq!(s.shrink, num(0.0));
    assert_eq!(s.min_width, num(40.0));
    assert_eq!(s.max_width, num(120.0));
    assert_eq!(s.min_height, num(30.0));
    assert_eq!(s.max_height, num(250.0));
}
