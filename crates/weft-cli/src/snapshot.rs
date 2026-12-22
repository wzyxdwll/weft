use std::fmt::{self, Write as _};
use std::path::Path;
use std::sync::Arc;

use weft_compiler::program::{ComponentId, NodeLength};
use weft_compiler::{
    ExecutableProgram, StyleColor, StyleNumber, StyleProperty, StyleSource, StyleSources,
    ThemeToken,
};
use weft_engine::{
    prepare_frame, LiveComponent, PreparedNode, ThemeIdentity, DEFAULT_MAX_FRAME_TEXT_BYTES,
};
use weft_layout::{Rect, Size};
use weft_render::{run_with_suppressed_panic_hook, FontWeight, TextEngine};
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
        "bg" => color_token(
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
            Some(StyleColor::Token(token)) => opt_token_json(Some(token)),
            Some(StyleColor::Literal(_)) => "null".into(),
            None if is_button => match style.bg() {
                Some(StyleColor::Token(token)) => opt_token_json(Some(token)),
                Some(StyleColor::Literal(_)) => "null".into(),
                None => opt_token_json(Some(ThemeToken::ButtonHoverBg)),
            },
            None => "null".into(),
        },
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
            r#""grow":{},"shrink":{},"min_width":{},"max_width":{},"min_height":{},"max_height":{}}}"#
        ),
        padding.0,
        padding.1,
        pixels(node.requested_width()),
        pixels(node.requested_height()),
        color_json(style.bg()),
        color_json(style.hover_bg()),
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
                color_json(node.background()),
                color_json(node.hover_background())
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
    use weft_compiler::{analyze_entry_with_style_sources, FileResolver, StyleProperty};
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
