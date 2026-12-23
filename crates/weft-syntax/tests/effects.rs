//! Calls in style values (RFC 0014).

use weft_syntax::{parse, Diagnostic, Rgba8, StyleEntry, StyleValue};

fn at<'a>(src: &'a str, diagnostics: &[Diagnostic]) -> Vec<(&'static str, &'a str)> {
    diagnostics
        .iter()
        .map(|d| (d.code, &src[d.span.start..d.span.end]))
        .collect()
}

fn call<'a>(src: &str, value: &'a StyleValue) -> (&'a str, &'a [StyleValue]) {
    let StyleValue::Call {
        name,
        name_span,
        args,
        span,
    } = value
    else {
        panic!("expected a call");
    };
    assert_eq!(&src[name_span.start..name_span.end], name);
    assert!(src[span.start..span.end].starts_with(name.as_str()));
    assert!(src[span.start..span.end].ends_with(')'));
    (name, args)
}

fn names(entries: &[StyleEntry]) -> Vec<&str> {
    entries.iter().map(|entry| entry.name.as_str()).collect()
}

const BLACK: StyleValue = StyleValue::Color(Rgba8([0, 0, 0, 255]));
const WHITE: StyleValue = StyleValue::Color(Rgba8([255, 255, 255, 255]));

#[test]
fn gradients_parse_in_blocks_modifiers_and_theme_entries() {
    let src = r#"
        style s {
            bg: linear(-90, #000, theme.accent,)
            hover_bg: radial(#000, #fff)
            color: (linear(90, #000, #fff))
            border: (1, radial())
        }
        theme t { surface: linear(90, #000, #fff) text: radial(#000, #fff) }
        component C { view {
            Column.bg(linear(theme.gap, #000, #fff)).hover_bg(radial(#000, #fff))
        } }
    "#;
    let parsed = parse(src);
    assert_eq!(at(src, &parsed.diagnostics), []);
    let entries = &parsed.document.styles[0].entries;
    let (name, args) = call(src, &entries[0].args[0]);
    assert_eq!(name, "linear");
    assert_eq!(args.len(), 3);
    assert_eq!(args[0], StyleValue::Number(-90.0));
    assert_eq!(args[1], BLACK);
    assert!(matches!(&args[2], StyleValue::Token { name, .. } if name == "accent"));
    assert_eq!(
        call(src, &entries[1].args[0]),
        ("radial", &[BLACK, WHITE][..])
    );
    // Parentheses around one value make a list of one, as for `bg: (#fff)`.
    assert_eq!(entries[2].args.len(), 1);
    assert_eq!(call(src, &entries[2].args[0]).0, "linear");
    assert_eq!(entries[3].args.len(), 2);
    assert_eq!(call(src, &entries[3].args[1]), ("radial", &[][..]));
    let theme = &parsed.document.themes[0];
    assert_eq!(theme.entries.len(), 2);
    assert_eq!(call(src, &theme.entries[0].value).0, "linear");
    assert_eq!(call(src, &theme.entries[1].value).0, "radial");
    let node = parsed.document.components[0].view[0]
        .as_element()
        .expect("element");
    assert_eq!(names(&node.modifiers), ["bg", "hover_bg"]);
    assert_eq!(call(src, &node.modifiers[0].args[0]).1.len(), 3);
}

#[test]
fn a_faulty_call_in_a_block_gives_one_diagnostic_and_keeps_the_next_entry() {
    for (value, code, span) in [
        ("linear(radial(#000, #fff), #000)", "syntax.expected", "("),
        (
            "linear(90, radial(#000), radial(#fff))",
            "syntax.expected",
            "(",
        ),
        ("linear(90, -radial(#000), #fff)", "syntax.expected", "("),
        ("linear(90, #000, #fff", "syntax.expected", "radius"),
        ("linear(90, #000, #fff,", "syntax.expected", "radius"),
        ("linear(90 #000, #fff)", "syntax.expected", "#000"),
        ("linear(90, , #000)", "syntax.expected", ","),
        ("linear(, #000)", "syntax.expected", ","),
        ("linear(90, =, #fff)", "syntax.expected", "="),
        ("-linear(90, #000, #fff)", "syntax.expected", "-linear"),
    ] {
        let src = format!(
            "style s {{ bg: {value}\n radius: 3 }}\nstyle t {{ radius: 1 }}\ncomponent C {{ view {{ Column }} }}"
        );
        let parsed = parse(&src);
        assert_eq!(at(&src, &parsed.diagnostics), [(code, span)], "{value}");
        let styles = &parsed.document.styles;
        assert_eq!(names(&styles[0].entries), ["bg", "radius"], "{value}");
        assert_eq!(styles[0].entries[0].args, [StyleValue::Error], "{value}");
        assert_eq!(styles[0].entries[1].args, [StyleValue::Number(3.0)]);
        assert_eq!(styles.len(), 2, "{value}");
        assert_eq!(parsed.document.components.len(), 1);
    }
}

#[test]
fn a_faulty_call_in_a_modifier_keeps_the_next_modifier_and_declaration() {
    for (modifier, span) in [
        (".bg(linear(radial(#000, #fff), #000))", "("),
        (".bg(linear(90, #000, #fff)", "."),
        (".bg(linear(90, #000, #fff", "."),
        (".bg(linear(90 #000, #fff))", "#000"),
        (".bg(linear(90,, #000))", ","),
        (".bg(-linear(90, #000, #fff))", "-linear"),
    ] {
        let src = format!(
            "component C {{ view {{ Column{modifier}.radius(3) {{ Text(\"x\") }} }} }}\nstyle t {{}}"
        );
        let parsed = parse(&src);
        assert_eq!(
            at(&src, &parsed.diagnostics),
            [("syntax.expected", span)],
            "{modifier}"
        );
        let node = parsed.document.components[0].view[0]
            .as_element()
            .expect("element");
        assert_eq!(names(&node.modifiers), ["bg", "radius"], "{modifier}");
        assert_eq!(node.children.len(), 1, "{modifier}");
        assert_eq!(parsed.document.styles.len(), 1, "{modifier}");
    }
    // What follows a call without its `)` may be the next element.
    let src = "component C { view { Column { Column.bg(linear(90, #000, #fff\n Text(\"x\") } } }";
    let parsed = parse(src);
    assert_eq!(at(src, &parsed.diagnostics), [("syntax.expected", "Text")]);
    let root = parsed.document.components[0].view[0]
        .as_element()
        .expect("element");
    assert_eq!(root.children.len(), 2);
}

#[test]
fn a_gradient_cut_off_by_a_declaration_hands_it_back() {
    let src = "style s { bg: linear(90, #000\nstyle t { radius: 1 }";
    let parsed = parse(src);
    // The call lacks its `)` and the block its `}`.
    assert_eq!(
        at(src, &parsed.diagnostics),
        [("syntax.expected", "style"), ("syntax.expected", "style")]
    );
    assert_eq!(parsed.document.styles.len(), 2);
    assert_eq!(names(&parsed.document.styles[1].entries), ["radius"]);

    let src = "theme t { surface: linear(90, #000\n}\nstyle t { radius: 1 }";
    let parsed = parse(src);
    assert_eq!(at(src, &parsed.diagnostics), [("syntax.expected", "}")]);
    assert_eq!(parsed.document.styles.len(), 1);

    let src = "component C { view { Column.bg(linear(90, #000";
    assert!(!parse(src).diagnostics.is_empty());
}

#[test]
fn effect_names_stay_ordinary_names() {
    for name in ["linear", "radial", "opacity", "clip", "shadow"] {
        let src = format!(
            "style {name} {{ radius: 1 }}\n\
             style s {{ use: {name} }}\n\
             theme {name} {{ gap: 1 }}\n\
             record {name} {{ {name}: int }}\n\
             component {name} {{ state {name} = 1 view {{ Text(\"x\").use({name}) }} }}"
        );
        let parsed = parse(&src);
        assert_eq!(at(&src, &parsed.diagnostics), [], "{name}");
        assert_eq!(parsed.document.styles[0].name, name);
        assert_eq!(
            parsed.document.styles[1].entries[0].args,
            [StyleValue::Name(name.into())]
        );
    }
}
