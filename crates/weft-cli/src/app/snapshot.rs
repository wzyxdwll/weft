use super::*;
use crate::args::SnapshotOptions;
use crate::json::{path_text, span_json, Quoted, SCHEMA_VERSION};
use std::fmt::Write as _;
use std::path::Path;
use weft_compiler::StyleSource;

fn descend<'a, T>(
    roots: &'a [T],
    indices: &[usize],
    children: impl Fn(&T) -> &[T],
) -> Option<&'a T> {
    let (&first, rest) = indices.split_first()?;
    rest.iter()
        .try_fold(roots.get(first)?, |node, &i| children(node).get(i))
}

fn children(element: &RenderElement) -> &[RenderElement] {
    match &element.content {
        RenderContent::Children(nodes) => nodes,
        RenderContent::Label { .. } => &[],
    }
}

fn text_json(element: &RenderElement) -> String {
    match &element.content {
        RenderContent::Label { text, .. } => Quoted(text).to_string(),
        RenderContent::Children(_) => "null".into(),
    }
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
fn index_node(out: &mut String, path: &str, node: &RenderElement) -> fmt::Result {
    write!(
        out,
        r#"{{"path":{},"tag":{},"text":{}}}"#,
        Quoted(path),
        Quoted(node.tag),
        text_json(node)
    )?;
    for (i, child) in children(node).iter().enumerate() {
        out.push(',');
        index_node(out, &format!("{path}.{i}"), child)?;
    }
    Ok(())
}

fn style_json(node: &RenderElement, layout: &LayoutStyle) -> String {
    let style = node.style;
    let border = style.border.map_or_else(
        || "null".into(),
        |b| {
            format!(
                r#"{{"width":{},"color":{}}}"#,
                b.width,
                color_json(Some(b.color))
            )
        },
    );
    let (size, weight, color) = match &node.content {
        RenderContent::Children(_) => ("null".to_owned(), "null", None),
        RenderContent::Label {
            font_size, weight, ..
        } => {
            let weight = match weight {
                FontWeight::Regular => r#""regular""#,
                FontWeight::Medium => r#""medium""#,
                FontWeight::Bold => r#""bold""#,
            };
            (
                font_size.to_string(),
                weight,
                Some(style.color.unwrap_or(Rgba8([255; 4]))),
            )
        }
    };
    let pixels = |v: Option<f32>| v.map_or_else(|| "null".into(), |px| px.to_string());
    format!(
        concat!(
            r#"{{"padding_x":{},"padding_y":{},"width":{},"height":{},"bg":{},"hover_bg":{},"#,
            r#""radius":{},"border":{},"size":{},"weight":{},"color":{}}}"#
        ),
        node.padding.0,
        node.padding.1,
        pixels(layout.width),
        pixels(layout.height),
        color_json(style.bg),
        color_json(style.hover_bg),
        style.radius.unwrap_or(0.0),
        border,
        size,
        weight,
        color_json(color)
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
    decl: ComponentDecl,
    compiled: &CompiledComponent,
    file: &Path,
    options: &SnapshotOptions<'_>,
    source: Option<&StyleSource>,
) -> Result<String, Failure> {
    let selected = options
        .node
        .as_ref()
        .map(|selector| {
            descend(&decl.view, &selector.indices, |n| &n.children)
                .map(|n| (selector, n.span))
                .ok_or_else(|| Failure("snapshot.node", format!("no node at {}", selector.label)))
        })
        .transpose()?;
    let viewport = options.viewport.unwrap_or(Size {
        width: INITIAL_WINDOW_LOGICAL_WIDTH as f32,
        height: INITIAL_WINDOW_LOGICAL_HEIGHT as f32,
    });
    let mut live = LiveComponent::new(decl, compiled)?;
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
        r#"{{"schema_version":{SCHEMA_VERSION},"ok":true,"file":{},"component":{},"viewport":{{"width":{},"height":{}}}"#,
        Quoted(&path_text(file)),
        Quoted(&compiled.name),
        viewport.width,
        viewport.height
    );
    match selected {
        Some((selector, span)) => {
            let path = &selector.indices;
            let node = descend(&frame.elements, path, children)
                .ok_or_else(|| "missing prepared node".to_owned())?;
            let layout = descend(&frame.layout.children, path, |n| &n.children)
                .ok_or_else(|| "missing node geometry".to_owned())?;
            let spec = descend(&frame.spec.children, path, |n| &n.children)
                .ok_or_else(|| "missing layout style".to_owned())?;
            let rect = validate_rect(node.tag, layout.rect)?;
            let button = match &node.content {
                RenderContent::Label { button, .. } => button.as_ref().map(|b| b.0),
                _ => None,
            };
            let hover = button.and_then(|index| node.background(Some(index), None));
            write!(
                out,
                r#","node":{{"path":{},"tag":{},"span":{},"text":{}"#,
                Quoted(selector.label),
                Quoted(node.tag),
                span_json(span),
                text_json(node)
            )
            .expect("writing to a String");
            write!(
                out,
                r#","rect":{},"content_rect":{},"hit_rect":{},"style":{}"#,
                rect_json(rect),
                rect_json(node.content_rect(rect)),
                button.map_or_else(|| "null".into(), |_| rect_json(rect)),
                style_json(node, &spec.style)
            )
            .expect("writing to a String");
            write!(
                out,
                r#","paint":{{"background":{},"hover_background":{}}}}}"#,
                color_json(node.background(None, None)),
                color_json(hover)
            )
            .expect("writing to a String");
            if let Some(property) = options.property {
                write!(
                    out,
                    r#","explanation":{{"property":{},"source":{}}}"#,
                    Quoted(property.name()),
                    source_json(source)
                )
                .expect("writing to a String");
            }
        }
        None => {
            out.push_str(r#","nodes":["#);
            for (i, node) in frame.elements.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                index_node(&mut out, &format!("view[{i}]"), node).expect("writing to a String");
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
    use weft_compiler::{analyze_entry_with_style_source, FileResolver, StyleProperty};

    #[test]
    fn snapshot_evaluates_legacy_dimensions_and_distinguishes_implicit_button_paint() {
        let out = weft_compiler::analyze_source(
            r#"component C {
            state w = 69
            view { Column(width: w, padding: w / 3).padding_x(2) { Button("Save") } }
        }"#,
        );
        assert!(out.diagnostics.is_empty());
        let decl = &out.document.components[0];
        let compiled = &out.module.components[0];
        let entry = Path::new("app.wf");
        let options = SnapshotOptions {
            node: Some(NodeSelector {
                label: "view[0]",
                indices: vec![0],
            }),
            ..SnapshotOptions::default()
        };
        let parent = capture(decl.clone(), compiled, entry, &options, None).unwrap();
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
        let leaf = capture(decl.clone(), compiled, entry, &options, None).unwrap();
        assert!(leaf.contains(r#""bg":null,"hover_bg":null"#));
        assert!(
            leaf.contains(r##""paint":{"background":"#505050ff","hover_background":"#606060ff"}"##)
        );
        assert!(leaf.contains(r#""explanation":{"property":"hover_bg","source":null}"#));
    }

    #[test]
    fn counter_snapshot_matches_native_paint_text_hit_geometry_and_source() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter/app.wf");
        let resolver = FileResolver::new(&path).unwrap();
        let indices = vec![0, 3, 2];
        let property = StyleProperty::parse("hover_bg").unwrap();
        let (analysis, source) =
            analyze_entry_with_style_source(&resolver, resolver.entry(), 0, &indices, property)
                .unwrap();
        assert!(analysis.diagnostics.is_empty());
        let component = &analysis.document.components[0];
        let compiled = &analysis.module.components[0];
        let viewport = Size {
            width: 480.0,
            height: 320.0,
        };
        let mut live = LiveComponent::new(component.clone(), compiled).unwrap();
        let mut fonts = TextEngine::new();
        let (list, buttons) = build_frame(&mut live, viewport, Some(2), None, |s, px, w, max| {
            fonts.measure(s, px, w, max)
        })
        .unwrap();
        let hit = buttons[2].rect;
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
            component.clone(),
            compiled,
            resolver.entry(),
            &options,
            source.as_ref(),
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
            component.clone(),
            compiled,
            resolver.entry(),
            &SnapshotOptions::default(),
            None,
        )
        .unwrap();
        assert!(index.contains(r#""path":"view[0].3.2","tag":"Button","text":"Reset""#));
    }
}
