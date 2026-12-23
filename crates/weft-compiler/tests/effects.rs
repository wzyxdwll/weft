//! Gradients, `opacity`, `clip` and `shadow` (RFC 0014).

use std::path::Path;

use weft_compiler::{
    analyze_entry_with_style_sources, analyze_source, MemoryResolver, ResolvedStyle, StyleColor,
    StyleFill, StyleGradientKind, StyleNumber, StyleProperty, StyleShadow, ThemeToken,
};
use weft_syntax::Rgba8;

const BLACK: StyleColor = StyleColor::Literal(Rgba8([0, 0, 0, 255]));
const WHITE: StyleColor = StyleColor::Literal(Rgba8([255, 255, 255, 255]));
const ELEMENTS: [&str; 6] = [
    "Column",
    "Row",
    "ScrollView",
    "Text(\"x\")",
    "Button(\"x\")",
    "TextInput(\"x\")",
];

fn found(src: &str) -> Vec<(&'static str, String)> {
    analyze_source(src)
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

/// The styles of the elements of the only component of a valid source.
fn styles(src: &str) -> Vec<ResolvedStyle> {
    expect(src, &[]);
    analyze_source(src).module.components[0].node_styles.clone()
}

/// The style of a `Column` with `modifiers`, after `preamble`.
fn column(preamble: &str, modifiers: &str) -> ResolvedStyle {
    styles(&format!(
        "{preamble}\ncomponent App {{ view {{ Column{modifiers} }} }}"
    ))[0]
}

/// One entry of an unused style, so that only the entry's own diagnostics appear.
fn entry(entry: &str) -> String {
    format!("pub style unused {{ {entry} }} component App {{ view {{ Column }} }}")
}

fn colors(fill: Option<StyleFill>) -> (StyleGradientKind, Vec<StyleColor>) {
    match fill {
        Some(StyleFill::Gradient(gradient)) => (gradient.kind(), gradient.colors().to_vec()),
        _ => panic!("expected a gradient"),
    }
}

fn number(value: f32) -> StyleNumber {
    StyleNumber::Literal(value)
}

#[test]
fn every_property_lowers_literals_and_tokens_from_blocks_and_modifiers() {
    let accent = StyleColor::Token(ThemeToken::Accent);
    for style in [
        column(
            "style s { bg: linear(180, #000, theme.accent) \
             opacity: 0.5 clip: true shadow: (1, -2, 3, #000) }",
            ".use(s)",
        ),
        column(
            "",
            ".bg(linear(180, #000, theme.accent)).opacity(0.5).clip().shadow(1, -2, 3, #000)",
        ),
    ] {
        assert_eq!(
            colors(style.bg),
            (
                StyleGradientKind::Linear {
                    angle: number(180.0)
                },
                vec![BLACK, accent]
            )
        );
        assert_eq!(style.opacity, Some(number(0.5)));
        assert_eq!(style.clip, Some(true));
        assert_eq!(
            style.shadow,
            Some(StyleShadow {
                x: number(1.0),
                y: number(-2.0),
                blur: number(3.0),
                color: BLACK
            })
        );
    }
    let styles = styles(
        "component App { view { Button(\"x\").bg(theme.accent).hover_bg(radial(#fff, theme.accent)) } }",
    );
    assert_eq!(styles[0].bg, Some(StyleFill::Color(accent)));
    assert_eq!(
        colors(styles[0].hover_bg),
        (StyleGradientKind::Radial, vec![WHITE, accent])
    );

    // Tokens in every numeric place, of a token that is 0 in the built-in theme.
    let token = StyleNumber::Token(ThemeToken::ButtonRadius);
    let style = column(
        "",
        ".bg(linear(theme.button_radius, #000, #fff)).opacity(theme.button_radius)\
         .shadow(theme.button_radius, theme.button_radius, theme.button_radius, theme.accent)",
    );
    assert_eq!(
        colors(style.bg).0,
        StyleGradientKind::Linear { angle: token }
    );
    assert_eq!(style.opacity, Some(token));
    assert_eq!(
        style.shadow,
        Some(StyleShadow {
            x: token,
            y: token,
            blur: token,
            color: accent
        })
    );
}

#[test]
fn equality_compares_the_colors_of_a_gradient_only() {
    let two = column("", ".bg(radial(#000, #000))");
    let three = column("", ".bg(radial(#000, #000, #000))");
    assert_ne!(two.bg, three.bg);
    assert_eq!(two.bg, column("", ".bg(radial(#000, #000))").bg);
}

#[test]
fn gradients_take_two_to_eight_colors() {
    let list = |count: usize| vec!["#000"; count].join(", ");
    for count in [2, 8] {
        let style = column("", &format!(".bg(radial({}))", list(count)));
        assert_eq!(colors(style.bg).1.len(), count);
        let style = column("", &format!(".bg(linear(0, {}))", list(count)));
        assert_eq!(colors(style.bg).1.len(), count);
    }
    for call in [
        "radial()".to_string(),
        "linear()".to_string(),
        "radial(#000)".to_string(),
        "linear(90)".to_string(),
        "linear(90, #000)".to_string(),
        format!("radial({})", list(9)),
        format!("linear(90, {})", list(9)),
        "linear(#000, #fff)".to_string(),
        "linear(true, #000, #fff)".to_string(),
        "radial(90, #000, #fff)".to_string(),
        "radial(#000, name)".to_string(),
        "conic(#000, #fff)".to_string(),
    ] {
        let bg = format!("bg: {call}");
        expect(&entry(&bg), &[("style.signature", &bg)]);
    }
}

#[test]
fn shapes_and_calls_where_none_is_allowed_give_one_diagnostic() {
    for bad in [
        "color: linear(0, #000, #fff)",
        "border: (1, radial(#000, #fff))",
        "border: linear(0, #000, #fff)",
        "shadow: (1, 1, 1, radial(#000, #fff))",
        "shadow: radial(#000, #fff)",
        "shadow: (1, 1, 1)",
        "shadow: (1, 1, 1, #000, #000)",
        "shadow: (#000, 1, 1, 1)",
        "shadow: #000",
        "opacity: true",
        "opacity: (1, 1)",
        "opacity: radial(#000, #fff)",
        "clip: 1",
        "clip: (true, false)",
        "use: radial(#000, #fff)",
        "padding: radial(#000, #fff)",
    ] {
        expect(&entry(bad), &[("style.signature", bad)]);
    }
    for modifier in [
        ".clip(true)",
        ".opacity()",
        ".shadow()",
        ".color(radial(#000, #fff))",
    ] {
        let src = format!("component App {{ view {{ Column{modifier} }} }}");
        expect(&src, &[("style.signature", modifier)]);
    }
    expect(&entry("clip: (true)"), &[]);
    expect(
        "theme t { surface: linear(90, #000, #fff) gap: radial(#000, #fff) } component App { view { Column } }",
        &[
            ("style.signature", "surface: linear(90, #000, #fff)"),
            ("style.signature", "gap: radial(#000, #fff)"),
        ],
    );
    // The parser's diagnostic is the only one for a faulty call.
    expect(
        &entry("bg: linear(90, radial(#000), #fff)"),
        &[("syntax.expected", "(")],
    );
}

#[test]
fn unknown_and_wrong_kind_tokens_report_at_the_token() {
    for bad in [
        "bg: linear(theme.nope, #000, #fff)",
        "bg: radial(theme.nope, #000)",
        "opacity: theme.nope",
        "shadow: (theme.nope, 0, 0, #000)",
        "shadow: (0, 0, 0, theme.nope)",
    ] {
        expect(&entry(bad), &[("theme.token", "theme.nope")]);
    }
    for (bad, token) in [
        ("bg: linear(theme.accent, #000, #fff)", "theme.accent"),
        ("bg: radial(theme.gap, #000)", "theme.gap"),
        ("opacity: theme.accent", "theme.accent"),
        ("shadow: (0, theme.accent, 0, #000)", "theme.accent"),
        ("shadow: (0, 0, 0, theme.gap)", "theme.gap"),
    ] {
        expect(&entry(bad), &[("style.signature", token)]);
    }
}

#[test]
fn ranges_accept_both_ends_and_reject_what_is_beyond() {
    let cases = [
        ("opacity: V", "0", "-0.001"),
        ("opacity: V", "1", "1.001"),
        ("bg: linear(V, #000, #fff)", "-360", "-360.001"),
        ("bg: linear(V, #000, #fff)", "360", "360.001"),
        ("shadow: (V, 0, 0, #000)", "-1000", "-1000.001"),
        ("shadow: (V, 0, 0, #000)", "1000", "1000.001"),
        ("shadow: (0, V, 0, #000)", "-1000", "-1000.001"),
        ("shadow: (0, V, 0, #000)", "1000", "1000.001"),
        ("shadow: (0, 0, V, #000)", "0", "-0.001"),
        ("shadow: (0, 0, V, #000)", "200", "200.001"),
    ];
    for (template, inside, outside) in cases {
        expect(&entry(&template.replace('V', inside)), &[]);
        let bad = template.replace('V', outside);
        expect(&entry(&bad), &[("style.value", &bad)]);
    }
    // -0 becomes 0.
    let style = column("", ".opacity(-0.0).shadow(-0.0, -0.0, -0.0, #000)");
    let is_positive_zero = |n: Option<StyleNumber>| match n {
        Some(StyleNumber::Literal(n)) => n == 0.0 && n.is_sign_positive(),
        _ => false,
    };
    let shadow = style.shadow.expect("shadow");
    assert!(is_positive_zero(style.opacity));
    assert!(is_positive_zero(Some(shadow.x)));
    assert!(is_positive_zero(Some(shadow.blur)));
}

#[test]
fn number_tokens_are_checked_against_every_theme() {
    let app = |modifier: &str| {
        format!(
            "theme low {{ gap: 1 }} theme high {{ gap: 500 }} \
             component App {{ view {{ Column{modifier} }} }}"
        )
    };
    // 10 in the built-in theme, 1 and 500 in the declared ones.
    for modifier in [
        ".shadow(theme.gap, theme.gap, 0, #000)",
        ".bg(linear(theme.button_radius, #000, #fff))",
    ] {
        expect(&app(modifier), &[]);
    }
    expect(
        &app(".shadow(0, 0, theme.gap, #000)"),
        &[("style.value", "theme.gap")],
    );
    expect(
        &app(".bg(linear(theme.gap, #000, #fff))"),
        &[("style.value", "theme.gap")],
    );
    expect(
        "component App { view { Column.opacity(theme.gap) } }",
        &[("style.value", "theme.gap")],
    );
    expect(
        "component App { view { Column.opacity(theme.button_radius) } }",
        &[],
    );
}

#[test]
fn every_property_applies_to_every_element_except_clip() {
    for element in ELEMENTS {
        for modifier in [
            ".bg(radial(#000, #fff))",
            ".opacity(0.5)",
            ".shadow(0, 0, 0, #000)",
        ] {
            expect(
                &format!("component App {{ view {{ {element}{modifier} }} }}"),
                &[],
            );
        }
        let hover = ".hover_bg(radial(#000, #fff))";
        let src = format!("component App {{ view {{ {element}{hover} }} }}");
        if element.starts_with("Button") {
            expect(&src, &[]);
        } else {
            expect(&src, &[("style.target", hover)]);
        }
    }
}

#[test]
fn clip_is_for_column_and_row_however_it_is_written() {
    let preamble = "style c { clip: true } style off { clip: false } style via { use: c }";
    for element in ELEMENTS {
        let allowed = matches!(element, "Column" | "Row");
        for (modifier, span) in [
            (".clip()", ".clip()"),
            (".use(c)", ".use(c)"),
            (".use(off)", ".use(off)"),
            (".use(via)", ".use(via)"),
            (".use(if true { c })", "c"),
            (".use(if true { via } else { c })", "via"),
        ] {
            let src = format!("{preamble}\ncomponent App {{ view {{ {element}{modifier} }} }}");
            let actual = found(&src);
            if allowed {
                assert_eq!(actual, [], "{src}");
            } else {
                assert!(!actual.is_empty(), "{src}");
                assert!(
                    actual.iter().all(|(code, _)| *code == "style.target"),
                    "{src}"
                );
                assert_eq!(actual[0].1, span, "{src}");
            }
        }
    }
    let actual = found(
        "style c { clip: true } component App { view { Text(\"x\").use(if true { c } else { c }) } }",
    );
    assert_eq!(actual.len(), 2);
}

#[test]
fn a_color_replaces_a_gradient_and_the_reverse() {
    let preamble = "style g { bg: radial(#000, #fff) shadow: (1, 1, 1, #000) } \
                    style k { bg: #000 } \
                    style g_then_k { use: g use: k } style k_then_g { use: k use: g }";
    let black = Some(StyleFill::Color(BLACK));
    for (modifiers, gradient) in [
        (".use(g).use(k)", false),
        (".use(k).use(g)", true),
        (".use(g).bg(#000)", false),
        (".bg(#000).use(g)", true),
        (".bg(#000).bg(radial(#000, #fff))", true),
        (".bg(radial(#000, #fff)).bg(#000)", false),
        (".use(g_then_k)", false),
        (".use(k_then_g)", true),
    ] {
        let style = column(preamble, modifiers);
        if gradient {
            assert_eq!(colors(style.bg).1, [BLACK, WHITE], "{modifiers}");
        } else {
            assert_eq!(style.bg, black, "{modifiers}");
        }
    }
}

#[test]
fn conditional_layers_and_ir_print_the_new_values() {
    let src = r#"
        style card { bg: linear(180, #1e293b, theme.surface) clip: true shadow: (0, 8, 24, #00000066) }
        style dim { opacity: 0.5 bg: #000 }
        style lit { bg: radial(theme.accent, #fff) clip: false }
        component App {
            state a = true
            view {
                Column.use(card).use(if a { dim }).use(if a { dim } else { lit }).opacity(theme.button_radius)
            }
        }
    "#;
    expect(src, &[]);
    let program = analyze_source(src).program.expect("program");
    let element = program.components()[0].nodes()[0]
        .as_element()
        .expect("element");
    assert_eq!(element.style().clip(), Some(true));
    assert!(matches!(element.style().bg(), Some(StyleFill::Gradient(_))));
    let without_else = &element.style_layers()[0];
    assert_eq!(
        without_else.branches()[0].style().bg(),
        Some(StyleFill::Color(BLACK))
    );
    assert!(without_else.else_style().is_none());
    let with_else = &element.style_layers()[1];
    assert!(matches!(
        with_else.else_style().expect("else").bg(),
        Some(StyleFill::Gradient(_))
    ));
    assert_eq!(
        with_else.after().opacity(),
        Some(StyleNumber::Token(ThemeToken::ButtonRadius))
    );

    let ir = program.to_string();
    for expected in [
        "style={bg=linear(180, #1e293bff, theme.surface), clip=true, shadow=(0, 8, 24, #00000066)}",
        "{bg=#000000ff, opacity=0.5}",
        "else {bg=radial(theme.accent, #ffffffff), clip=false}",
        "style={opacity=theme.button_radius}",
    ] {
        assert!(ir.contains(expected), "{expected} in:\n{ir}");
    }

    let program = analyze_source(
        "component App { view { Button(\"x\").hover_bg(radial(#000, #fff)).grow(1).max_height(9).shadow(1, 2, 3, theme.border).opacity(1) } }",
    )
    .program
    .expect("program");
    let ir = program.to_string();
    let expected = "style={hover_bg=radial(#000000ff, #ffffffff), grow=1, max_height=9, opacity=1, shadow=(1, 2, 3, theme.border)}";
    assert!(ir.contains(expected), "{ir}");
}

#[test]
fn style_sources_find_the_writers_of_the_new_properties() {
    let app = concat!(
        "style s { opacity: 0.5 clip: true shadow: (1, 1, 1, #000) bg: radial(#000, #fff) }\n",
        "component App { view { Column { Column.use(s) Row.opacity(1).clip().shadow(0, 0, 0, #000).bg(#000) } } }\n",
    );
    let resolver = MemoryResolver {
        files: [("app.wf".into(), app.to_string())].into(),
    };
    let entry = Path::new("app.wf");
    for name in ["opacity", "clip", "shadow", "bg"] {
        let property = StyleProperty::parse(name).expect("known property");
        assert_eq!(property.name(), name);
        let (analysis, sources) =
            analyze_entry_with_style_sources(&resolver, entry, property).unwrap();
        assert!(
            analysis.diagnostics.is_empty(),
            "{:?}",
            analysis.diagnostics
        );
        let program = analysis.program.as_ref().expect("program");
        let nodes = program.components()[0].nodes();
        let from_style = sources.get(entry, nodes[1].span()).expect("definition");
        assert_eq!(from_style.definition.as_deref(), Some("s"), "{name}");
        let from_modifier = sources.get(entry, nodes[2].span()).expect("modifier");
        assert_eq!(from_modifier.kind, "modifier", "{name}");
        let span = from_modifier.span;
        assert!(app[span.start..span.end].starts_with(&format!(".{name}(")));
    }
}
