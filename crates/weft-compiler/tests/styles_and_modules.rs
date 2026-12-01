use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use weft_compiler::{
    analyze_entry, analyze_source, Border, MemoryResolver, SourceResolver, StyleLength, StyleWeight,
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
    assert_eq!(s[0].radius, Some(9.0));
    assert_eq!(
        s[0].border,
        Some(Border {
            width: 0.5,
            color: Rgba8([254, 160, 204, 128])
        })
    );
    assert_eq!(s[1].size, px(12.0));
    assert_eq!(s[1].weight, Some(StyleWeight::Bold));
    assert_eq!(s[1].color, Some(Rgba8([170, 187, 204, 255])));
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
    assert_eq!(out.module.visible_styles["s0"].radius, Some(7.0));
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
    assert_eq!(out.module.components[0].node_styles[0].radius, Some(6.0));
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
    use weft_compiler::{analyze_entry_with_style_source, StyleProperty};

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
        let (out, source) = analyze_entry_with_style_source(
            &resolver,
            entry,
            1,
            node,
            StyleProperty::parse(property).unwrap(),
        )
        .unwrap();
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let source = source.expect(property);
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
    for (component, node) in [(1, &[0][..]), (1, &[99][..]), (8, &[0][..])] {
        let (_, source) = analyze_entry_with_style_source(
            &resolver,
            entry,
            component,
            node,
            StyleProperty::parse("border").unwrap(),
        )
        .unwrap();
        assert!(source.is_none());
    }
}

#[test]
fn deep_style_queries_preserve_diamond_sharing_and_suppress_invalid_origins() {
    use weft_compiler::{analyze_entry_with_style_source, StyleProperty};

    let entry = Path::new("app.wf");
    let property = StyleProperty::parse("bg").unwrap();
    let mut text = String::from("component C { view { Row.use(s0) } } ");
    for i in 0..4000 {
        text.push_str(&format!("style s{i} {{ use: s{j} use: s{j} }} ", j = i + 1));
    }
    text.push_str("style s4000 { bg: #abc }");
    let mut resolver = files(&[("app.wf", &text)]);
    let (analysis, source) =
        analyze_entry_with_style_source(&resolver, entry, 0, &[0], property).unwrap();
    assert!(analysis.diagnostics.is_empty());
    assert_eq!(source.unwrap().definition.as_deref(), Some("s4000"));
    resolver
        .files
        .get_mut(entry)
        .unwrap()
        .push_str(" style unused { use: unused }");
    let (analysis, source) =
        analyze_entry_with_style_source(&resolver, entry, 0, &[0], property).unwrap();
    assert!(analysis.diagnostics.iter().any(|d| d.code == "style.cycle"));
    assert!(source.is_none());
}
