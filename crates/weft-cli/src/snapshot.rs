use std::fmt::{self, Write as _};
use std::path::Path;
use std::sync::Arc;

use weft_compiler::program::{ComponentId, NodeLength};
use weft_compiler::{
    ExecutableProgram, StyleColor, StyleFill, StyleGradient, StyleGradientKind, StyleNumber,
    StyleProperty, StyleShadow, StyleSource, StyleSources, ThemeToken,
};
use weft_engine::{
    prepare_frame, LiveComponent, PreparedNode, ResolvedFill, ThemeIdentity,
    DEFAULT_MAX_FRAME_TEXT_BYTES,
};
use weft_layout::{Rect, Size};
use weft_render::{run_with_suppressed_panic_hook, FontWeight, GradientKind, TextEngine};
use weft_syntax::Rgba8;

use crate::args::SnapshotOptions;
use crate::json::{path_text, span_json, Quoted, SCHEMA_VERSION};
use weft_host::DEFAULT_INNER_SIZE;

fn text_json(node: PreparedNode<'_>) -> String {
    node.label_text()
        .map_or_else(|| "null".into(), |text| Quoted(text).to_string())
}

fn rect_json(r: Rect) -> String {
    format!(
        r#"{{"x":{},"y":{},"width":{},"height":{}}}"#,
        r.x, r.y, r.width, r.height
    )
}

fn color_json(color: Option<Rgba8>) -> String {
    match color {
        Some(Rgba8([r, g, b, a])) => format!("\"#{r:02x}{g:02x}{b:02x}{a:02x}\""),
        None => "null".into(),
    }
}

fn theme_json(theme: Option<&ThemeIdentity>, entry_file: &Path) -> String {
    match theme {
        Some(theme) => {
            let file = theme.file().unwrap_or(entry_file);
            format!(
                r#"{{"file":{},"name":{}}}"#,
                Quoted(&path_text(file)),
                Quoted(theme.name()),
            )
        }
        None => "null".into(),
    }
}

fn opt_token_json(token: Option<ThemeToken>) -> String {
    token.map_or_else(|| "null".into(), |t| Quoted(t.name()).to_string())
}

fn explanation_token_json(node: PreparedNode<'_>, property: StyleProperty) -> String {
    let style = node.unresolved_style();
    let is_button = node.button_index().is_some();
    let is_text_input = node.is_text_input();
    let is_label = node.label_text().is_some();
    let length_token = |len: Option<NodeLength>, default: Option<ThemeToken>| match len {
        Some(NodeLength::Token(token)) => opt_token_json(Some(token)),
        Some(NodeLength::Px(_) | NodeLength::Binding(_)) => "null".into(),
        None => opt_token_json(default),
    };
    let color_token = |color: Option<StyleColor>, default: Option<ThemeToken>| match color {
        Some(StyleColor::Token(token)) => opt_token_json(Some(token)),
        Some(StyleColor::Literal(_)) => "null".into(),
        None => opt_token_json(default),
    };
    let fill_token = |fill: Option<StyleFill>, default: Option<ThemeToken>| match fill {
        Some(StyleFill::Color(color)) => color_token(Some(color), default),
        Some(StyleFill::Gradient(gradient)) => gradient_token_json(&gradient),
        None => opt_token_json(default),
    };
    let number_token = |num: Option<StyleNumber>, default: Option<ThemeToken>| match num {
        Some(StyleNumber::Token(token)) => opt_token_json(Some(token)),
        Some(StyleNumber::Literal(_)) => "null".into(),
        None => opt_token_json(default),
    };
    match property.name() {
        "padding_x" => length_token(
            style.padding_x(),
            (is_button || is_text_input).then_some(ThemeToken::ButtonPadding),
        ),
        "padding_y" => length_token(
            style.padding_y(),
            (is_button || is_text_input).then_some(ThemeToken::ButtonPadding),
        ),
        "width" => length_token(style.width(), None),
        "height" => length_token(style.height(), None),
        "bg" => fill_token(
            style.bg(),
            if is_button {
                Some(ThemeToken::ButtonBg)
            } else if is_text_input {
                Some(ThemeToken::Surface)
            } else {
                None
            },
        ),
        "hover_bg" => match style.hover_bg() {
            Some(fill) => fill_token(Some(fill), None),
            None if is_button => fill_token(style.bg(), Some(ThemeToken::ButtonHoverBg)),
            None => "null".into(),
        },
        "opacity" => number_token(style.opacity(), None),
        "shadow" => style
            .shadow()
            .map_or_else(|| "null".into(), |shadow| shadow_token_json(&shadow)),
        "radius" => number_token(
            style.radius(),
            (is_button || is_text_input).then_some(ThemeToken::ButtonRadius),
        ),
        "border" => match style.border() {
            Some(border) => {
                let width = match border.width {
                    StyleNumber::Token(token) => Some(token),
                    StyleNumber::Literal(_) => None,
                };
                let color = match border.color {
                    StyleColor::Token(token) => Some(token),
                    StyleColor::Literal(_) => None,
                };
                if width.is_none() && color.is_none() {
                    "null".into()
                } else {
                    format!(
                        r#"{{"width":{},"color":{}}}"#,
                        opt_token_json(width),
                        opt_token_json(color),
                    )
                }
            }
            None if is_text_input => r#"{"width":null,"color":"border"}"#.into(),
            None => "null".into(),
        },
        "size" => length_token(style.size(), is_label.then_some(ThemeToken::FontSize)),
        "color" => color_token(style.color(), is_label.then_some(ThemeToken::Text)),
        "grow" => number_token(style.grow(), None),
        "shrink" => number_token(style.shrink(), None),
        "min_width" => number_token(style.min_width(), None),
        "max_width" => number_token(style.max_width(), None),
        "min_height" => number_token(style.min_height(), None),
        "max_height" => number_token(style.max_height(), None),
        _ => "null".into(),
    }
}

fn number_token_of(number: StyleNumber) -> Option<ThemeToken> {
    match number {
        StyleNumber::Token(token) => Some(token),
        StyleNumber::Literal(_) => None,
    }
}

fn color_token_of(color: StyleColor) -> Option<ThemeToken> {
    match color {
        StyleColor::Token(token) => Some(token),
        StyleColor::Literal(_) => None,
    }
}

/// `{"angle":TOKEN,"colors":[TOKEN,...]}`, without the angle for a radial gradient, or `null` when
/// no token is used.
fn gradient_token_json(gradient: &StyleGradient) -> String {
    let angle = match gradient.kind() {
        StyleGradientKind::Linear { angle } => Some(number_token_of(angle)),
        StyleGradientKind::Radial => None,
    };
    let colors: Vec<_> = gradient
        .colors()
        .iter()
        .map(|&color| color_token_of(color))
        .collect();
    if angle.flatten().is_none() && colors.iter().all(Option::is_none) {
        return "null".into();
    }
    let angle = angle.map_or_else(String::new, |token| {
        format!(r#""angle":{},"#, opt_token_json(token))
    });
    let colors: Vec<_> = colors.into_iter().map(opt_token_json).collect();
    format!(r#"{{{angle}"colors":[{}]}}"#, colors.join(","))
}

fn shadow_token_json(shadow: &StyleShadow) -> String {
    let tokens = [
        number_token_of(shadow.x),
        number_token_of(shadow.y),
        number_token_of(shadow.blur),
        color_token_of(shadow.color),
    ];
    if tokens.iter().all(Option::is_none) {
        return "null".into();
    }
    let [x, y, blur, color] = tokens.map(opt_token_json);
    format!(r#"{{"x":{x},"y":{y},"blur":{blur},"color":{color}}}"#)
}

/// A color as a string, or a gradient as an object.
fn fill_json(fill: Option<ResolvedFill>) -> String {
    let gradient = match fill {
        None => return "null".into(),
        Some(ResolvedFill::Color(color)) => return color_json(Some(color)),
        Some(ResolvedFill::Gradient(gradient)) => gradient,
    };
    let kind = match gradient.kind() {
        GradientKind::Linear { angle } => format!(r#""linear","angle":{angle}"#),
        GradientKind::Radial => r#""radial""#.into(),
    };
    let colors: Vec<_> = gradient
        .colors()
        .iter()
        .map(|&color| color_json(Some(color)))
        .collect();
    format!(r#"{{"kind":{kind},"colors":[{}]}}"#, colors.join(","))
}

fn source_json(source: Option<&StyleSource>) -> String {
    source.map_or_else(
        || "null".into(),
        |s| {
            format!(
                r#"{{"kind":{},"definition":{},"file":{},"span":{}}}"#,
                Quoted(s.kind),
                s.definition
                    .as_deref()
                    .map_or_else(|| "null".into(), |s| Quoted(s).to_string()),
                Quoted(&path_text(&s.file)),
                span_json(s.span)
            )
        },
    )
}

/// A compact preorder index lets a client discover node paths without fetching every box and style.
fn index_node(out: &mut String, root_path: String, root: PreparedNode<'_>) -> fmt::Result {
    let mut stack = vec![(root_path, root)];
    let mut first = true;
    while let Some((path, node)) = stack.pop() {
        if !first {
            out.push(',');
        }
        first = false;
        write!(
            out,
            r#"{{"path":{},"tag":{},"text":{}}}"#,
            Quoted(&path),
            Quoted(node.tag()),
            text_json(node)
        )?;
        let count = node.children().len();
        if count > 0 {
            let children: Vec<_> = node.children().enumerate().collect();
            for (i, child) in children.into_iter().rev() {
                stack.push((format!("{path}.{i}"), child));
            }
        }
    }
    Ok(())
}

fn style_json(node: PreparedNode<'_>) -> String {
    let style = node.style();
    let border = style.border().map_or_else(
        || "null".into(),
        |b| {
            format!(
                r#"{{"width":{},"color":{}}}"#,
                b.width,
                color_json(Some(b.color))
            )
        },
    );
    let (size, weight, color) = match (node.font_size(), node.font_weight()) {
        (Some(font_size), Some(weight)) => {
            let weight = match weight {
                FontWeight::Regular => r#""regular""#,
                FontWeight::Medium => r#""medium""#,
                FontWeight::Bold => r#""bold""#,
            };
            (font_size.to_string(), weight, node.label_color())
        }
        _ => ("null".to_owned(), "null", None),
    };
    let pixels = |v: Option<f32>| v.map_or_else(|| "null".into(), |px| px.to_string());
    let padding = node.padding();
    format!(
        concat!(
            r#"{{"padding_x":{},"padding_y":{},"width":{},"height":{},"bg":{},"hover_bg":{},"#,
            r#""radius":{},"border":{},"size":{},"weight":{},"color":{},"#,
            r#""grow":{},"shrink":{},"min_width":{},"max_width":{},"min_height":{},"max_height":{},"#,
            r#""opacity":{},"clip":{},"shadow":{}}}"#
        ),
        padding.0,
        padding.1,
        pixels(node.requested_width()),
        pixels(node.requested_height()),
        fill_json(style.bg()),
        fill_json(style.hover_bg()),
        node.radius(),
        border,
        size,
        weight,
        color_json(color),
        node.grow(),
        node.shrink(),
        pixels(node.min_width()),
        pixels(node.max_width()),
        pixels(node.min_height()),
        pixels(node.max_height()),
        style.opacity(),
        match node.tag() {
            "Column" | "Row" =>
                if style.clip() {
                    "true"
                } else {
                    "false"
                },
            _ => "null",
        },
        style.shadow().map_or_else(
            || "null".into(),
            |shadow| {
                format!(
                    r#"{{"x":{},"y":{},"blur":{},"color":{}}}"#,
                    shadow.x,
                    shadow.y,
                    shadow.blur,
                    color_json(Some(shadow.color))
                )
            },
        ),
    )
}

#[derive(Debug)]
pub(crate) struct Failure(pub &'static str, pub String);

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self("snapshot.frame", message)
    }
}

pub(crate) fn capture(
    program: Arc<ExecutableProgram>,
    component_id: ComponentId,
    file: &Path,
    options: &SnapshotOptions<'_>,
    style_sources: Option<&StyleSources>,
) -> Result<String, Failure> {
    let comp_name = program.component(component_id).name().to_owned();
    let viewport = options.viewport.unwrap_or(Size {
        width: DEFAULT_INNER_SIZE.0 as f32,
        height: DEFAULT_INNER_SIZE.1 as f32,
    });
    let mut live = LiveComponent::new(Arc::clone(&program), component_id)?;
    let frame = run_with_suppressed_panic_hook("unable to build snapshot", || {
        let mut engine = TextEngine::new();
        prepare_frame(
            &mut live,
            viewport,
            DEFAULT_MAX_FRAME_TEXT_BYTES,
            |text, size, weight, width| engine.measure(text, size, weight, width),
        )
    })?;
    let mut out = format!(
        r#"{{"schema_version":{SCHEMA_VERSION},"ok":true,"file":{},"component":{},"viewport":{{"width":{},"height":{}}},"window":{{"background":{},"theme":{}}}"#,
        Quoted(&path_text(file)),
        Quoted(&comp_name),
        viewport.width,
        viewport.height,
        color_json(Some(frame.window_background())),
        theme_json(frame.window_theme(), file)
    );
    match options.node.as_ref() {
        Some(selector) => {
            let node = frame.node_at(&selector.indices).ok_or_else(|| {
                Failure("snapshot.node", format!("no node at {}", selector.label))
            })?;
            let owner = program.component(node.component_id());
            let owner_file = owner.file().unwrap_or(file);
            let span = owner.node(node.node_id()).span();
            let rect = node.validated_rect()?;
            let content_rect = node.content_rect()?;
            write!(
                out,
                r#","node":{{"path":{},"tag":{},"file":{},"component":{},"span":{},"text":{},"theme":{}"#,
                Quoted(selector.label),
                Quoted(node.tag()),
                Quoted(&path_text(owner_file)),
                Quoted(owner.name()),
                span_json(span),
                text_json(node),
                theme_json(node.theme(), file)
            )
            .expect("writing to a String");
            write!(
                out,
                r#","rect":{},"content_rect":{},"hit_rect":{},"style":{}"#,
                rect_json(rect),
                rect_json(content_rect),
                match node.hit_rect()? {
                    Some(hit_rect) => rect_json(hit_rect),
                    None => "null".into(),
                },
                style_json(node)
            )
            .expect("writing to a String");
            write!(
                out,
                r#","paint":{{"background":{},"hover_background":{}}}}}"#,
                fill_json(node.background()),
                fill_json(node.hover_background())
            )
            .expect("writing to a String");
            if let Some(property) = options.property {
                let source = style_sources.and_then(|sources| {
                    sources.get_for_selection(owner_file, span, node.style_selections())
                });
                write!(
                    out,
                    r#","explanation":{{"property":{},"source":{},"token":{}}}"#,
                    Quoted(property.name()),
                    source_json(source),
                    explanation_token_json(node, property)
                )
                .expect("writing to a String");
            }
        }
        None => {
            out.push_str(r#","nodes":["#);
            for (i, node) in frame.roots().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                index_node(&mut out, format!("view[{i}]"), node).expect("writing to a String");
            }
            out.push(']');
        }
    }
    out.push('}');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::NodeSelector;
    use std::path::PathBuf;
    use weft_compiler::{
        analyze_entry, analyze_entry_with_style_sources, FileResolver, MemoryResolver,
        StyleProperty,
    };
    use weft_engine::build_frame;
    use weft_render::{Color, PaintCommand};

    #[test]
    fn snapshot_evaluates_legacy_dimensions_and_distinguishes_implicit_button_paint() {
        let out = weft_compiler::analyze_source(
            r#"component C {
            state w = 69
            view { Column(width: w, padding: w / 3).padding_x(2) { Button("Save") } }
        }"#,
        );
        assert!(out.diagnostics.is_empty());
        let program = Arc::new(out.program.unwrap());
        let comp_id = program.runnable_component().unwrap();
        let entry = Path::new("app.wf");
        let options = SnapshotOptions {
            node: Some(NodeSelector {
                label: "view[0]",
                indices: vec![0],
            }),
            ..SnapshotOptions::default()
        };
        let parent = capture(Arc::clone(&program), comp_id, entry, &options, None).unwrap();
        assert!(parent.contains(r#""padding_x":2,"padding_y":23,"width":69,"height":null"#));
        assert!(parent.contains(r#""hit_rect":null"#));
        let options = SnapshotOptions {
            node: Some(NodeSelector {
                label: "view[0].0",
                indices: vec![0, 0],
            }),
            property: StyleProperty::parse("hover_bg"),
            ..SnapshotOptions::default()
        };
        let leaf = capture(program, comp_id, entry, &options, None).unwrap();
        assert!(leaf.contains(r#""bg":null,"hover_bg":null"#));
        assert!(
            leaf.contains(r##""paint":{"background":"#505050ff","hover_background":"#606060ff"}"##)
        );
        assert!(leaf.contains(
            r#""explanation":{"property":"hover_bg","source":null,"token":"button_hover_bg"}"#
        ));
    }

    #[test]
    fn counter_snapshot_matches_native_paint_text_hit_geometry_and_source() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter/app.wf");
        let resolver = FileResolver::new(&path).unwrap();
        let indices = vec![0, 3, 2];
        let property = StyleProperty::parse("hover_bg").unwrap();
        let (analysis, sources) =
            analyze_entry_with_style_sources(&resolver, resolver.entry(), property).unwrap();
        assert!(analysis.diagnostics.is_empty());
        let program = Arc::new(analysis.program.unwrap());
        let comp_id = program.runnable_component().unwrap();
        let viewport = Size {
            width: 480.0,
            height: 320.0,
        };
        let mut live = LiveComponent::new(Arc::clone(&program), comp_id).unwrap();
        let mut fonts = TextEngine::new();
        let (list, buttons) = build_frame(&mut live, viewport, Some(2), None, |s, px, w, max| {
            fonts.measure(s, px, w, max)
        })
        .unwrap();
        let hit = buttons[2].rect();
        let mut found_text = false;
        for command in list.commands() {
            if let PaintCommand::DrawText { rect, text, .. } = command {
                if text.as_ref() == "Reset" {
                    assert_eq!(*rect, hit.inset(12.0, 12.0));
                    found_text = true;
                }
            }
        }
        assert!(found_text);
        assert!(list.commands().iter().any(
            |c| matches!(c, PaintCommand::FillRoundedRect { rect, color, .. }
            if *rect == hit && *color == Color::from_rgb8(0x47, 0x55, 0x69))
        ));
        let options = SnapshotOptions {
            node: Some(NodeSelector {
                label: "view[0].3.2",
                indices,
            }),
            viewport: Some(viewport),
            property: Some(property),
        };
        let report = capture(
            Arc::clone(&program),
            comp_id,
            resolver.entry(),
            &options,
            Some(&sources),
        )
        .unwrap();
        for field in [
            format!(r#""hit_rect":{}"#, rect_json(hit)),
            format!(r#""content_rect":{}"#, rect_json(hit.inset(12.0, 12.0))),
            r##""paint":{"background":"#991b1bff","hover_background":"#475569ff"}"##.into(),
            r#""kind":"definition","definition":"btn","file":"styles.wf""#.into(),
        ] {
            assert!(report.contains(&field), "{report}");
        }
        let index = capture(
            program,
            comp_id,
            resolver.entry(),
            &SnapshotOptions::default(),
            None,
        )
        .unwrap();
        assert!(index.contains(r#""path":"view[0].3.2","tag":"Button","text":"Reset""#));
    }

    fn report(source: &str, path: &[usize], property: Option<&str>) -> String {
        let property = property.map(|name| StyleProperty::parse(name).expect("property"));
        let resolver = MemoryResolver {
            files: [(PathBuf::from("app.wf"), source.to_owned())]
                .into_iter()
                .collect(),
        };
        let entry = Path::new("app.wf");
        let (analysis, sources) = match property {
            Some(property) => {
                let (analysis, sources) =
                    analyze_entry_with_style_sources(&resolver, entry, property).unwrap();
                (analysis, Some(sources))
            }
            None => (analyze_entry(&resolver, entry).unwrap(), None),
        };
        assert!(analysis.diagnostics.is_empty());
        let program = Arc::new(analysis.program.unwrap());
        let component = program.runnable_component().unwrap();
        let options = SnapshotOptions {
            node: Some(NodeSelector {
                label: "node",
                indices: path.to_vec(),
            }),
            property,
            ..SnapshotOptions::default()
        };
        capture(program, component, entry, &options, sources.as_ref()).unwrap()
    }

    #[test]
    fn snapshot_reports_the_values_of_the_effects_exactly() {
        let source = r#"component C { view { Column {
            Row(width: 10, height: 10).opacity(0.25).clip().shadow(0, 8, 24, #00000066)
                .bg(linear(180, #1e293b, #0f172a)) {}
            Button("b").bg(radial(#000, #ffffff80)).shadow(1, -2, 3, #00000000)
            Text("t")
        } } }"#;
        let row = report(source, &[0, 0], None);
        let linear = r##"{"kind":"linear","angle":180,"colors":["#1e293bff","#0f172aff"]}"##;
        for field in [
            r##","opacity":0.25,"clip":true,"shadow":{"x":0,"y":8,"blur":24,"color":"#00000066"}}"##
                .to_owned(),
            format!(r#""bg":{linear},"hover_bg":null"#),
            format!(r#""paint":{{"background":{linear},"hover_background":null}}"#),
        ] {
            assert!(row.contains(&field), "{row}");
        }
        let button = report(source, &[0, 1], None);
        let radial = r##"{"kind":"radial","colors":["#000000ff","#ffffff80"]}"##;
        for field in [
            r##","opacity":1,"clip":null,"shadow":{"x":1,"y":-2,"blur":3,"color":"#00000000"}}"##
                .to_owned(),
            format!(r#""bg":{radial},"hover_bg":null"#),
            format!(r#""paint":{{"background":{radial},"#),
        ] {
            assert!(button.contains(&field), "{button}");
        }
        let text = report(source, &[0, 2], None);
        assert!(
            text.contains(r#","opacity":1,"clip":null,"shadow":null}"#),
            "{text}"
        );
        let column = report(source, &[0], None);
        assert!(
            column.contains(r#","opacity":1,"clip":false,"shadow":null}"#),
            "{column}"
        );
    }

    #[test]
    fn snapshot_fails_on_a_fourth_translucent_element() {
        let out = weft_compiler::analyze_source(
            "component C { view { Column.opacity(0.5) { Column.opacity(0.5) {\
             Column.opacity(0.5) { Text(\"x\").opacity(0.5) } } } } }",
        );
        assert!(out.diagnostics.is_empty());
        let program = Arc::new(out.program.unwrap());
        let component = program.runnable_component().unwrap();
        let options = SnapshotOptions::default();
        let failure = capture(program, component, Path::new("app.wf"), &options, None).unwrap_err();
        assert_eq!(failure.0, "snapshot.frame");
        assert_eq!(
            failure.1,
            "unable to build snapshot: element `Text` in component `C`: \
             more than 3 nested elements have an opacity between 0 and 1"
        );
    }

    #[test]
    fn snapshot_reports_the_visible_part_of_a_control_inside_a_clip() {
        // Every size is fixed, so that the result does not depend on the system font.
        let source = r#"component C { view { Row(gap: 10, width: 10, height: 10, padding: 0).clip() {
            Button("aaaa").width(36).height(10).padding_x(0).padding_y(0).shrink(0)
            Button("b").width(24).shrink(0)
        } } }"#;
        let first = report(source, &[0, 0], None);
        for field in [
            r#""rect":{"x":245,"y":185,"width":36,"height":10}"#,
            r#""hit_rect":{"x":275,"y":185,"width":6,"height":10}"#,
        ] {
            assert!(first.contains(field), "{first}");
        }
        let second = report(source, &[0, 1], None);
        assert!(second.contains(r#""hit_rect":null"#), "{second}");
    }

    #[test]
    fn snapshot_explains_the_tokens_of_the_effects() {
        let source = r#"component C { view { Column {
            Row.bg(linear(theme.gap, theme.accent, #000)).shadow(#000000) {}
            Row.bg(radial(theme.accent, #000)) {}
            Row.bg(linear(90, #fff, #000)).opacity(theme.gap) {}
            Button("b").bg(radial(#000, theme.accent))
            Button("c").bg(linear(0, #000, #fff)).shadow(theme.gap, 1, theme.gap, theme.accent)
        } } }"#
            .replace(".shadow(#000000)", ".shadow(1, 2, 3, #000000)")
            .replace("opacity(theme.gap)", "opacity(theme.button_radius)");
        for (node, property, token) in [
            (0, "bg", r#"{"angle":"gap","colors":["accent",null]}"#),
            (0, "shadow", "null"),
            (1, "bg", r#"{"colors":["accent",null]}"#),
            (2, "bg", "null"),
            (2, "opacity", r#""button_radius""#),
            (3, "bg", r#"{"colors":[null,"accent"]}"#),
            (3, "hover_bg", r#"{"colors":[null,"accent"]}"#),
            (4, "hover_bg", "null"),
            (
                4,
                "shadow",
                r#"{"x":"gap","y":null,"blur":"gap","color":"accent"}"#,
            ),
            (4, "clip", "null"),
        ] {
            let out = report(&source, &[0, node], Some(property));
            let expected = format!(r#""token":{token}}}"#);
            assert!(out.contains(&expected), "{node} {property}: {out}");
        }
    }

    #[test]
    fn snapshot_reports_frame_failure_before_resolving_missing_selector() {
        let out = weft_compiler::analyze_source(
            r#"component R {
                state z: int = 0
                derived d: int = 1 / z
                view { Column { Text("child") } }
            }"#,
        );
        assert!(out.diagnostics.is_empty());
        let program = Arc::new(out.program.expect("validated program"));
        let comp_id = program.runnable_component().expect("runnable component");
        let entry = Path::new("app.wf");

        let missing = SnapshotOptions {
            node: Some(NodeSelector {
                label: "view[1]",
                indices: vec![1],
            }),
            ..SnapshotOptions::default()
        };
        let missing_err = capture(Arc::clone(&program), comp_id, entry, &missing, None)
            .expect_err("instantiation failure must surface before resolving selector");
        assert_eq!(missing_err.0, "snapshot.frame");

        let existing = SnapshotOptions {
            node: Some(NodeSelector {
                label: "view[0].0",
                indices: vec![0, 0],
            }),
            ..SnapshotOptions::default()
        };
        let frame_err = capture(program, comp_id, entry, &existing, None)
            .expect_err("valid selector must surface instantiation failure");
        assert_eq!(frame_err.0, "snapshot.frame");
        assert!(
            frame_err.1.contains("`d`"),
            "expected instantiation error to name `d`, got: {}",
            frame_err.1
        );
    }

    #[test]
    fn snapshot_explain_tracks_conditional_style_selection_and_later_modifier() {
        let styles_src = concat!(
            "pub style s_on { bg: #11aa33 }\n",
            "pub style s_off { bg: theme.accent }\n",
        );
        let run_case = |flag_value: &str| {
            let app_src = format!(
                concat!(
                    "import \"./styles.wf\" {{ s_on, s_off }}\n",
                    "component App {{\n",
                    "  state flag: bool = {flag}\n",
                    "  view {{\n",
                    "    Column {{\n",
                    "      Button(\"pick\").use(if flag {{ s_on }} else {{ s_off }})\n",
                    "      Button(\"over\").use(if flag {{ s_on }} else {{ s_off }}).bg(#990000)\n",
                    "    }}\n",
                    "  }}\n",
                    "}}\n",
                ),
                flag = flag_value
            );
            let resolver = weft_compiler::MemoryResolver {
                files: [
                    ("app.wf".into(), app_src),
                    ("styles.wf".into(), styles_src.to_string()),
                ]
                .into(),
            };
            let entry = Path::new("app.wf");
            let property = StyleProperty::parse("bg").unwrap();
            let (analysis, sources) =
                analyze_entry_with_style_sources(&resolver, entry, property).unwrap();
            assert!(analysis.diagnostics.is_empty());
            let program = Arc::new(analysis.program.expect("validated program"));
            let comp_id = program.runnable_component().expect("runnable component");

            let pick_opts = SnapshotOptions {
                node: Some(NodeSelector {
                    label: "view[0].0",
                    indices: vec![0, 0],
                }),
                property: Some(property),
                ..SnapshotOptions::default()
            };
            let pick = capture(
                Arc::clone(&program),
                comp_id,
                entry,
                &pick_opts,
                Some(&sources),
            )
            .unwrap();

            let over_opts = SnapshotOptions {
                node: Some(NodeSelector {
                    label: "view[0].1",
                    indices: vec![0, 1],
                }),
                property: Some(property),
                ..SnapshotOptions::default()
            };
            let over = capture(program, comp_id, entry, &over_opts, Some(&sources)).unwrap();
            (pick, over)
        };

        let (pick_true, over_true) = run_case("true");
        assert!(
            pick_true.contains(r#""kind":"definition","definition":"s_on","file":"styles.wf""#),
            "{pick_true}"
        );
        assert!(pick_true.contains(r##""bg":"#11aa33ff""##), "{pick_true}");
        assert!(pick_true.contains(r#""token":null"#), "{pick_true}");
        assert!(
            over_true.contains(r#""kind":"modifier","definition":null,"file":"app.wf""#),
            "{over_true}"
        );
        assert!(over_true.contains(r##""bg":"#990000ff""##), "{over_true}");

        let (pick_false, over_false) = run_case("false");
        assert!(
            pick_false.contains(r#""kind":"definition","definition":"s_off","file":"styles.wf""#),
            "{pick_false}"
        );
        assert!(pick_false.contains(r#""token":"accent""#), "{pick_false}");
        assert!(
            over_false.contains(r#""kind":"modifier","definition":null,"file":"app.wf""#),
            "{over_false}"
        );
    }
}
