use std::cell::Cell;
use std::io::{self, Write};
use std::ops::Range;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use weft_compiler::program::{ComponentId, TemplatePart};
use weft_compiler::{
    analyze_source, BuiltinElement, ExecutableProgram, PixelRange, BUILTIN_ELEMENTS,
};
use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};
use weft_syntax::Span;

use crate::baseline_tests;
use crate::coordinator::{
    drive_window_redraw, FrameCoordinator, PointerState, RedrawHost, RenderStepOutcome,
};
use crate::frame::{
    build_frame, build_frame_with_text_budget, checked_f32_value, hit_test_buttons,
    ButtonOccurrence, FocusKind, HitButton,
};
use crate::input::{FakeTextQuery, TextQuery};
use crate::live::{InstanceId, LiveComponent};
use crate::value::{SharedStr, StringMemoryBudget, Value};

fn dummy_measure(text: &str, size: f32, _: FontWeight, _: Option<f32>) -> Size {
    Size {
        width: text.len() as f32 * size * 0.55,
        height: size * 1.25,
    }
}

fn runnable_from(analysis: weft_compiler::AnalysisOutput) -> (Arc<ExecutableProgram>, ComponentId) {
    let program = Arc::new(analysis.program.expect("validated program"));
    let comp_id = program.runnable_component().expect("runnable component");
    (program, comp_id)
}

fn live_from(analysis: weft_compiler::AnalysisOutput) -> Result<LiveComponent, String> {
    let (program, comp_id) = runnable_from(analysis);
    LiveComponent::new(program, comp_id)
}

#[test]
fn live_component_updates_state_and_derived_reactively() {
    let src = r#"
        component Counter {
            state count: int = 0
            state step: int = 3
            derived doubled: int = count * 2

            view {
                Column {
                    Text("Count: {count}, x2={doubled}")
                    Button("+3", on_click: { count = count + step })
                }
            }
        }
    "#;

    let analysis = analyze_source(src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();

    assert_eq!(live.field_value("count"), Ok(Value::Int(0)));
    assert_eq!(live.field_value("doubled"), Ok(Value::Int(0)));

    let action = live.component().actions()[0].id();
    live.run_action(action).unwrap();

    assert_eq!(live.field_value("count"), Ok(Value::Int(3)));
    assert_eq!(live.field_value("doubled"), Ok(Value::Int(6)));
    let root_id = live.component().view_roots()[0];
    let text_id = live
        .component()
        .node(root_id)
        .as_element()
        .unwrap()
        .children()[0];
    let label = live
        .component()
        .node(text_id)
        .as_element()
        .unwrap()
        .label()
        .unwrap()
        .clone();
    assert_eq!(
        live.eval(&label),
        Ok(Value::String("Count: 3, x2=6".into()))
    );
}

#[test]
fn derived_memos_capture_only_actual_dependencies_in_topo_order() {
    // 1. Constant derived fields capture ZERO handles
    let const_src = r#"
        component Consts {
            state unused: int = 1
            derived a = 10
            derived b = 20
            derived c = "hello"
            view { Text("{a} {b} {c}") }
        }
    "#;
    let c_analysis = analyze_source(const_src);
    assert!(c_analysis.diagnostics.is_empty());
    let c_live = live_from(c_analysis).unwrap();
    assert_eq!(c_live.memo_capture_count, 0);

    // 2. Reverse-declared chain + shared upstream + string interpolation captures exact edges
    let chain_src = r#"
        component ReverseChain {
            derived msg = "sum={total}"
            derived total = doubled + base
            derived doubled = base * 2
            state base: int = 5
            state unrelated: int = 99
            view { Text(msg) }
        }
    "#;
    let ch_analysis = analyze_source(chain_src);
    assert!(ch_analysis.diagnostics.is_empty());
    let mut ch_live = live_from(ch_analysis).unwrap();
    // Edges: doubled->{base} (1), total->{doubled, base} (2), msg->{total} (1) => 4 total
    assert_eq!(ch_live.memo_capture_count, 4);
    assert_eq!(
        ch_live.field_value("msg"),
        Ok(Value::String("sum=15".into()))
    );
}

#[test]
fn coerces_int_initializer_to_declared_float_for_accurate_division() {
    let src = r#"
        component FloatMath {
            state f: float = 1
            derived half: float = f / 2
            view {
                Text("{half}")
            }
        }
    "#;
    let analysis = analyze_source(src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();
    assert_eq!(live.field_value("f"), Ok(Value::Float(1.0)));
    assert_eq!(live.field_value("half"), Ok(Value::Float(0.5)));
}

#[test]
fn coerces_int_assignment_to_inferred_float_state() {
    let src = r#"
        component InferredFloat {
            state f = 1.0
            derived half = f / 2
            view {
                Column {
                    Text("{half}")
                    Button("SetOne", on_click: { f = 1 })
                }
            }
        }
    "#;
    let analysis = analyze_source(src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();
    assert_eq!(live.field_value("half"), Ok(Value::Float(0.5)));

    let action = live.component().actions()[0].id();
    live.run_action(action).unwrap();
    assert_eq!(live.field_value("f"), Ok(Value::Float(1.0)));
    assert_eq!(live.field_value("half"), Ok(Value::Float(0.5)));
}

#[test]
fn propagates_init_and_derived_division_by_zero_without_stale_values() {
    let src_init = r#"
        component BadInit {
            state z: int = 0
            state n: int = 1 / z
            view {
                Text("{n}")
            }
        }
    "#;
    let analysis = analyze_source(src_init);
    assert!(live_from(analysis).is_err());

    let src_dynamic = r#"
        component DynamicDiv {
            state z: int = 2
            derived q: int = 10 / z
            view {
                Column {
                    Text("{q}")
                    Button("Zero", on_click: { z = 0 })
                }
            }
        }
    "#;
    let analysis = analyze_source(src_dynamic);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();
    assert_eq!(live.field_value("q"), Ok(Value::Int(5)));

    let action = live.component().actions()[0].id();
    live.run_action(action).unwrap();
    assert!(live.field_value("q").is_err());
    assert!(build_frame(
        &mut live,
        Size {
            width: 400.0,
            height: 300.0
        },
        None,
        None,
        dummy_measure,
    )
    .is_err());
}

#[test]
fn validates_geometry_bounds_and_blocks_invalid_font_sizes_before_measure() {
    let measure_called = Cell::new(false);
    let vp = Size {
        width: 400.0,
        height: 300.0,
    };

    // 1. Finite f64 exceeding f32::MAX (and MAX_FONT_SIZE) is rejected before measure_text
    let huge_src = r#"
        component Huge {
            state s: float = 10000000000000000000000000000000000000000.0
            view { Text("hi", size: s) }
        }
    "#;
    let h_an = analyze_source(huge_src);
    assert!(h_an.diagnostics.is_empty(), "{:?}", h_an.diagnostics);
    let mut h_live = live_from(h_an).unwrap();
    let err = build_frame(&mut h_live, vp, None, None, |_, _, _, _| {
        measure_called.set(true);
        Size {
            width: 10.0,
            height: 10.0,
        }
    })
    .unwrap_err();
    assert!(err.contains("Text") && err.contains("size"), "{err}");
    assert!(
        !measure_called.get(),
        "measure_text must not be called with invalid font_size"
    );

    // 2. Zero font size rejected, zero gap/padding allowed, negative width rejected
    let zero_size_src = r#"
        component ZeroFont {
            state s: float = 0.0
            view { Text("hi", size: s) }
        }
    "#;
    let zs = analyze_source(zero_size_src);
    let mut zs_live = live_from(zs).unwrap();
    assert!(build_frame(&mut zs_live, vp, None, None, dummy_measure).is_err());

    let neg_width_src = r#"
        component NegW {
            state w: int = 0 - 10
            view { Column(width: w, gap: 0, padding: 0) { Text("ok") } }
        }
    "#;
    let nw = analyze_source(neg_width_src);
    let mut nw_live = live_from(nw).unwrap();
    let nw_err = build_frame(&mut nw_live, vp, None, None, dummy_measure).unwrap_err();
    assert!(nw_err.contains("Column") && nw_err.contains("width"));

    // 3. Dynamic click turning valid font size out of range fails frame build without calling measure_text
    let dyn_src = r#"
        component DynSize {
            state sz: float = 16.0
            view {
                Column(gap: 0, padding: 0) {
                    Text("ok", size: sz)
                    Button("Boom", on_click: { sz = 50000.0 })
                }
            }
        }
    "#;
    let da = analyze_source(dyn_src);
    let mut dl = live_from(da).unwrap();
    let (_, btns) = build_frame(&mut dl, vp, None, None, dummy_measure).unwrap();
    dl.run_action(btns[0].action.unwrap()).unwrap();
    measure_called.set(false);
    assert!(build_frame(&mut dl, vp, None, None, |_, _, _, _| {
        measure_called.set(true);
        Size {
            width: 10.0,
            height: 10.0,
        }
    })
    .is_err());
    assert!(!measure_called.get());

    // 4. Overflow in measured size + padding rejected
    let ok_src = "component Ok { view { Text(\"hi\") } }";
    let oa = analyze_source(ok_src);
    let mut ol = live_from(oa).unwrap();
    assert!(build_frame(&mut ol, vp, None, None, |_, _, _, _| Size {
        width: f32::MAX,
        height: 20.0
    })
    .is_err());
}

#[test]
fn coordinator_handles_first_frame_failure_atomic_commit_and_hit_order() {
    let vp = Size {
        width: 500.0,
        height: 300.0,
    };

    // 1. First-frame runtime failure exits with error
    let div0_src = r#"
        component FirstFail {
            state z: int = 0
            view { Text(1 / z) }
        }
    "#;
    let f_an = analyze_source(div0_src);
    assert!(f_an.diagnostics.is_empty());
    let f_live = live_from(f_an).unwrap();
    let mut coord_fail = FrameCoordinator::new(f_live);
    let outcome = coord_fail.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered));
    assert_eq!(outcome, RenderStepOutcome::ExitWithError);
    assert!(coord_fail.exit.first_error.is_some());

    // 2. Atomic commit: Skipped frame preserves previous committed hit geometry;
    //    retry returning Rendered commits the updated geometry.
    let move_src = r#"
        component MoveBtn {
            state gap_sz: int = 0
            state clicks: int = 0
            view {
                Column(gap: gap_sz) {
                    Text("Header")
                    Button("Tap", on_click: { clicks = clicks + 1, gap_sz = 80 })
                }
            }
        }
    "#;
    let m_an = analyze_source(move_src);
    assert!(m_an.diagnostics.is_empty());
    let m_live = live_from(m_an).unwrap();
    let mut coord = FrameCoordinator::new(m_live);
    assert_eq!(
        coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    let initial_rect = coord.hit_buttons[0].rect;

    // Click the button to move layout (`gap_sz = 80`)
    coord.on_cursor_moved(
        f64::from(initial_rect.x + 10.0),
        f64::from(initial_rect.y + 10.0),
        1.0,
    );
    coord.on_mouse_pressed();
    assert!(coord.on_mouse_released(&mut Vec::new()));
    assert_eq!(coord.component.field_value("clicks"), Ok(Value::Int(1)));

    // Next present returns Skipped -> committed hit_buttons MUST stay at initial_rect
    assert_eq!(
        coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Skipped)),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert_eq!(coord.hit_buttons[0].rect, initial_rect);

    // Retry returns Rendered -> committed hit_buttons updates atomically
    assert!(matches!(
        coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
        RenderStepOutcome::Continue { .. }
    ));
    assert_ne!(coord.hit_buttons[0].rect, initial_rect);

    // 3. Reverse draw-order hit test for overlapping buttons + shared-edge + zero-area
    let dummy_node = coord.component.component().view_roots()[0];
    let buttons = vec![
        HitButton {
            index: 0,
            kind: FocusKind::Button,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 40.0,
            },
            clips: None,
            owner: InstanceId::ROOT,
            node: dummy_node,
            keys: Box::new([]),
            action: None,
            loop_values: Box::new([]),
        },
        HitButton {
            index: 1,
            kind: FocusKind::Button,
            rect: Rect {
                x: 50.0,
                y: 0.0,
                width: 100.0,
                height: 40.0,
            },
            clips: None,
            owner: InstanceId::ROOT,
            node: dummy_node,
            keys: Box::new([]),
            action: None,
            loop_values: Box::new([]),
        },
        HitButton {
            index: 2,
            kind: FocusKind::Button,
            rect: Rect {
                x: 150.0,
                y: 0.0,
                width: 100.0,
                height: 40.0,
            },
            clips: None,
            owner: InstanceId::ROOT,
            node: dummy_node,
            keys: Box::new([]),
            action: None,
            loop_values: Box::new([]),
        },
        HitButton {
            index: 3,
            kind: FocusKind::Button,
            rect: Rect {
                x: 75.0,
                y: 10.0,
                width: 0.0,
                height: 20.0,
            },
            clips: None,
            owner: InstanceId::ROOT,
            node: dummy_node,
            keys: Box::new([]),
            action: None,
            loop_values: Box::new([]),
        },
    ];
    // Overlap region (75, 20): picks top-most non-zero button 1 (not 0, not zero-area 3)
    assert_eq!(hit_test_buttons(&buttons, 75.0, 20.0), Some(1));
    // Shared edge x = 150.0 between button 1 [50, 150) and button 2 [150, 250): picks 2
    assert_eq!(hit_test_buttons(&buttons, 150.0, 20.0), Some(2));
}

#[test]
fn pointer_state_clear_resets_both_hover_and_pressed() {
    let live = live_from(analyze_source(r#"component C { view { Button("a") } }"#)).unwrap();
    let occ = ButtonOccurrence {
        generation: 0,
        owner: InstanceId::ROOT,
        node: live.component().view_roots()[0],
        keys: Box::new([]),
    };
    let mut pointer = PointerState {
        physical_pos: Some((100.0, 100.0)),
        cursor_pos: Some((100.0, 100.0)),
        hovered_button: Some(occ.clone()),
        pressed_button: Some(occ),
    };
    assert!(pointer.clear());
    assert_eq!(pointer.physical_pos, None);
    assert_eq!(pointer.cursor_pos, None);
    assert_eq!(pointer.hovered_button, None);
    assert_eq!(pointer.pressed_button, None);
}

#[test]
fn headless_frame_builder_supports_every_registered_builtin_element() {
    let vp = Size {
        width: 560.0,
        height: 380.0,
    };
    for spec in BUILTIN_ELEMENTS {
        let body = match spec.kind {
            BuiltinElement::Column | BuiltinElement::Row => format!(
                r#"{0} {{}} {0} {{ Text("child") }} {0}.width(8).height(4).bg(#12345600) {{}}"#,
                spec.name
            ),
            BuiltinElement::Text => r#"Text("plain") Text("large", size: 36)"#.to_owned(),
            BuiltinElement::Button => r#"Button("+1") Button("Reset")"#.to_owned(),
            BuiltinElement::TextInput => {
                r#"TextInput("hello") TextInput("", placeholder: "hint")"#.to_owned()
            }
            BuiltinElement::ScrollView => {
                r#"ScrollView {} ScrollView { Text("child") } ScrollView.width(8).height(4).bg(#12345600) {}"#
                    .to_owned()
            }
        };
        let src = format!("component Sample {{ view {{ {body} }} }}");
        let analysis = analyze_source(&src);
        assert!(
            analysis.diagnostics.is_empty(),
            "builtin `{}` failed check: {:?}",
            spec.name,
            analysis.diagnostics
        );
        let mut live = live_from(analysis).unwrap();
        let (dl, hits) = build_frame(&mut live, vp, None, None, dummy_measure)
            .unwrap_or_else(|e| panic!("builtin `{}` failed build_frame: {e}", spec.name));
        match spec.kind {
            BuiltinElement::Column | BuiltinElement::Row => {
                assert!(hits.is_empty());
                assert!(matches!(dl.commands(), [
                    PaintCommand::DrawText { text, .. },
                    PaintCommand::FillRoundedRect { rect, radius: 0.0, color },
                ] if text.as_ref() == "child" && (rect.width, rect.height) == (8.0, 4.0)
                    && *color == Color::from_rgba8([0x12, 0x34, 0x56, 0])));
            }
            BuiltinElement::Text => {
                assert!(hits.is_empty());
                assert_eq!(dl.commands().len(), 2);
                for (cmd, (label, size)) in
                    dl.commands().iter().zip([("plain", 16.0), ("large", 36.0)])
                {
                    assert!(matches!(cmd, PaintCommand::DrawText {
                        text, color, font_size, weight: FontWeight::Regular, ..
                    } if text.as_ref() == label && *font_size == size && *color == Color::WHITE));
                }
            }
            BuiltinElement::Button => {
                assert_eq!(hits.len(), 2);
                assert_eq!(dl.commands().len(), 4);
                let (pairs, _) = dl.commands().as_chunks::<2>();
                for ((pair, hit), label) in pairs.iter().zip(&hits).zip(["+1", "Reset"]) {
                    assert!(matches!(pair, [
                        PaintCommand::FillRoundedRect { rect, radius: 0.0, color: fill },
                        PaintCommand::DrawText { rect: content, text, color, font_size: 16.0, weight: FontWeight::Regular, .. },
                    ] if *rect == hit.rect && *fill == Color::from_rgb8(80, 80, 80)
                        && *content == rect.inset(8.0, 8.0) && text.as_ref() == label && *color == Color::WHITE));
                    assert_eq!(
                        hit_test_buttons(&hits, hit.rect.x, hit.rect.y),
                        Some(hit.index)
                    );
                }
            }
            BuiltinElement::TextInput => {
                assert_eq!(hits.len(), 2);
                assert_eq!(dl.commands().len(), 6);
                let (triples, _) = dl.commands().as_chunks::<3>();
                let expected_surface =
                    Color::from_rgba8(weft_compiler::ThemeValues::BUILTIN.surface.0);
                let expected_border =
                    Color::from_rgba8(weft_compiler::ThemeValues::BUILTIN.border.0);
                let expected_text = Color::from_rgba8(weft_compiler::ThemeValues::BUILTIN.text.0);
                let expected_muted = Color::from_rgba8(weft_compiler::ThemeValues::BUILTIN.muted.0);
                for ((triple, hit), (expected_line, expected_color)) in triples
                    .iter()
                    .zip(&hits)
                    .zip([("hello", expected_text), ("hint", expected_muted)])
                {
                    assert!(matches!(triple, [
                        PaintCommand::FillRoundedRect { rect, radius: 0.0, color: fill },
                        PaintCommand::FillRoundedBorder { rect: border_rect, radius: 0.0, width: 1.0, color: border },
                        PaintCommand::DrawTextLine { rect: content, offset_x: 0.0, text, font_size: 16.0, weight: FontWeight::Regular, color },
                    ] if *rect == hit.rect
                        && *rect == *border_rect
                        && rect.width == 176.0
                        && rect.height == 36.0
                        && *fill == expected_surface
                        && *border == expected_border
                        && *content == rect.inset(8.0, 8.0)
                        && text.as_ref() == expected_line
                        && *color == expected_color));
                    assert_eq!(
                        hit_test_buttons(&hits, hit.rect.x, hit.rect.y),
                        Some(hit.index)
                    );
                }
            }
            BuiltinElement::ScrollView => {
                assert!(hits.is_empty());
                assert!(matches!(dl.commands(), [
                    PaintCommand::PushClip { radius: 0.0, .. },
                    PaintCommand::PopClip,
                    PaintCommand::PushClip { radius: 0.0, .. },
                    PaintCommand::DrawText { text, .. },
                    PaintCommand::PopClip,
                    PaintCommand::FillRoundedRect { rect: bg_rect, radius: 0.0, color },
                    PaintCommand::PushClip { rect: clip_rect, radius: 0.0 },
                    PaintCommand::PopClip,
                ] if text.as_ref() == "child"
                    && *bg_rect == *clip_rect
                    && (bg_rect.width, bg_rect.height) == (8.0, 4.0)
                    && *color == Color::from_rgba8([0x12, 0x34, 0x56, 0])));
            }
        }
    }
}

#[test]
fn headless_frame_builder_computes_display_list_and_hit_targets() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter/app.wf");
    let analysis = weft_compiler::analyze_file(&path).unwrap();
    assert!(
        analysis.diagnostics.is_empty(),
        "example counter app.wf failed validation: {:?}",
        analysis.diagnostics
    );

    let mut live = live_from(analysis).unwrap();
    let (dl, buttons) = build_frame(
        &mut live,
        Size {
            width: 560.0,
            height: 380.0,
        },
        None,
        None,
        dummy_measure,
    )
    .unwrap();

    assert!(!dl.commands().is_empty());
    assert_eq!(buttons.len(), 3);
    let plus_action = buttons[1].action.expect("button has action");
    live.run_action(plus_action).unwrap();
    assert_eq!(live.field_value("count"), Ok(Value::Int(1)));
    assert_eq!(live.field_value("doubled"), Ok(Value::Int(2)));
}

#[test]
fn split_counter_resolves_palette_for_normal_hover_and_updated_frames() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter/app.wf");
    let analysis = weft_compiler::analyze_file(&path).unwrap();
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();
    let vp = Size {
        width: 560.0,
        height: 380.0,
    };
    let (normal, buttons) = build_frame(&mut live, vp, None, None, dummy_measure).unwrap();
    assert_eq!(buttons.len(), 3);
    let fill = |list: &DisplayList, rect: Rect| {
        list.commands().iter().find_map(|c| match c {
            PaintCommand::FillRoundedRect {
                rect: r,
                color,
                radius,
            } if *r == rect => Some((*color, *radius)),
            _ => None,
        })
    };
    for (button, color) in
        buttons
            .iter()
            .zip([[51, 65, 85, 255], [14, 165, 233, 255], [153, 27, 27, 255]])
    {
        assert_eq!(
            fill(&normal, button.rect),
            Some((Color::from_rgba8(color), 10.0))
        );
    }
    assert!(
        matches!(normal.commands()[0], PaintCommand::FillRoundedRect { radius: 16.0, color, .. }
        if color == Color::from_rgb8(30,41,59))
    );
    assert!(matches!(
        normal.commands()[1],
        PaintCommand::StrokeRoundedRect {
            radius: 15.5,
            stroke_width: 1.0,
            ..
        }
    ));
    live.run_action(buttons[1].action.unwrap()).unwrap();
    let (hovered, _) = build_frame(&mut live, vp, Some(1), Some(1), dummy_measure).unwrap();
    assert_eq!(
        fill(&hovered, buttons[1].rect),
        Some((Color::from_rgb8(56, 189, 248), 10.0))
    );
    assert!(hovered
        .commands()
        .iter()
        .any(|c| matches!(c, PaintCommand::DrawText {
        text, color, font_size: 36.0, weight: FontWeight::Bold, ..
    } if text.as_ref() == "Count: 1" && *color == Color::from_rgb8(56,189,248))));
}

#[test]
fn partial_legacy_padding_stays_reactive_after_style_flattening() {
    let src = r#"component C {
        state p = 3
        state zero = 0
        view { Column(padding: p, width: 1 / zero).padding_x(12).width(160).bg(#abc) {
            Button("Grow", on_click: { p = p + 5 }).width(80).height(30)
        } }
    }"#;
    let out = analyze_source(src);
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    let mut live = live_from(out).unwrap();
    let vp = Size {
        width: 320.0,
        height: 180.0,
    };
    for padding_y in [3.0, 8.0] {
        let (dl, buttons) = build_frame(&mut live, vp, None, None, dummy_measure).unwrap();
        let PaintCommand::FillRoundedRect { rect, .. } = dl.commands()[0] else {
            panic!("missing container fill")
        };
        let child = &buttons[0];
        assert_eq!(rect.width, 160.0);
        assert_eq!(rect.height, 30.0 + padding_y * 2.0);
        assert_eq!(
            (child.rect.x - rect.x, child.rect.y - rect.y),
            (12.0, padding_y)
        );
        live.run_action(child.action.unwrap()).unwrap();
    }
}

#[test]
fn measurement_and_paint_use_the_same_style_and_inset_content_box() {
    let src = r#"style label { padding: 7 padding_y: 3 size: 21 bold: true color: #1a2b3c80 border: (2, #f80) }
        component C { view { Button("Go").use(label).width(80).height(40) } }"#;
    let out = analyze_source(src);
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    let mut live = live_from(out).unwrap();
    let (dl, hits) = build_frame(
        &mut live,
        Size {
            width: 200.0,
            height: 100.0,
        },
        None,
        None,
        |text, size, weight, _| {
            assert_eq!((text, size, weight), ("Go", 21.0, FontWeight::Bold));
            Size {
                width: 30.0,
                height: 25.0,
            }
        },
    )
    .unwrap();
    let rect = hits[0].rect;
    assert_eq!((rect.width, rect.height), (80.0, 40.0));
    assert!(
        matches!(dl.commands()[1], PaintCommand::FillRoundedBorder { rect: r, width:2.0, color, .. }
        if r == rect && color == Color::from_rgb8(255,136,0))
    );
    assert!(
        matches!(dl.commands()[2], PaintCommand::DrawText { rect: r, font_size: 21.0, weight: FontWeight::Bold, color, .. }
        if r == rect.inset(7.0,3.0) && color == Color::from_rgba8([26,43,60,128]))
    );
}

#[test]
fn wrapped_labels_follow_their_padded_width_and_reactive_parent() {
    let src = r#"component C {
        state w = 64
        view {
            Column(width: w, gap: 0, align: stretch) {
                Text("auto text").padding_x(4).padding_y(2)
                Text("fixed text").width(64).padding_x(4).padding_y(2)
                Button("save file", on_click: { w = 160 }).width(64).padding_x(4).padding_y(2)
                Text("next")
                Text("fixed height").width(32).height(8)
                Text("zero content").width(8).padding_x(4)
            }
        }
    }"#;
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let mut live = live_from(analysis).unwrap();
    let viewport = Size {
        width: 400.0,
        height: 300.0,
    };
    for (parent_width, auto_height) in [(64.0, 40.0), (160.0, 20.0)] {
        let mut height_queries = Vec::new();
        let (list, hits) = build_frame(
            &mut live,
            viewport,
            None,
            None,
            |text, size, weight, limit| {
                if let Some(width) = limit.filter(|&w| w > 0.0) {
                    height_queries.push((text.to_owned(), width));
                }
                baseline_tests::fake_measure(text, size, weight, limit)
            },
        )
        .unwrap();
        let text_boxes: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                PaintCommand::DrawText { rect, .. } => Some(*rect),
                _ => None,
            })
            .collect();
        let [auto, fixed, button, next, short, empty] = text_boxes[..] else {
            panic!("expected six labels, got {}", text_boxes.len());
        };
        assert_eq!((auto.width, auto.height), (parent_width - 8.0, auto_height));
        assert_eq!((fixed.width, fixed.height), (56.0, 40.0));
        assert_eq!(fixed.y, auto.y + auto.height + 4.0);
        assert_eq!(button, hits[0].rect.inset(4.0, 2.0));
        assert_eq!((button.width, button.height), (56.0, 40.0));
        assert_eq!(hits[0].rect.y, fixed.y + fixed.height + 2.0);
        assert_eq!(next.y, hits[0].rect.y + hits[0].rect.height);
        assert_eq!(hit_test_buttons(&hits, button.x, next.y - 1.0), Some(0));
        assert_eq!(hit_test_buttons(&hits, button.x, next.y), None);
        assert_eq!(short.height, 8.0);
        assert_eq!(empty.width, 0.0);
        // Zero content width takes the pre-measured `Some(0.0)` height (2 words = 40px) without
        // a positive-width callback.
        assert_eq!(empty.height, 40.0);
        let expected: &[(&str, f32)] = if parent_width == 64.0 {
            &[
                ("auto text", 56.0),
                ("fixed text", 56.0),
                ("save file", 56.0),
                ("fixed height", 32.0),
            ]
        } else {
            &[
                ("fixed text", 56.0),
                ("save file", 56.0),
                ("fixed height", 32.0),
            ]
        };
        let actual: Vec<(&str, f32)> = height_queries
            .iter()
            .map(|(t, w)| (t.as_str(), *w))
            .collect();
        assert_eq!(actual, expected);
        live.run_action(hits[0].action.unwrap()).unwrap();
    }
}

#[test]
fn preserves_empty_braces_consistently_between_check_and_run() {
    let src = r#"
        component LiteralBraces {
            state s = "{}"
            view {
                Text(s)
            }
        }
    "#;
    let analysis = analyze_source(src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();
    assert_eq!(live.field_value("s"), Ok(Value::String("{}".into())));
}

#[test]
fn rejects_subnormal_f64_font_size_underflowing_to_zero_f32() {
    let tiny_underflow = f64::from(f32::from_bits(1)) / 4.0;
    assert!(tiny_underflow > 0.0);
    assert_eq!(tiny_underflow as f32, 0.0_f32);

    let err = checked_f32_value("Text", "size", tiny_underflow, PixelRange::FontSize).unwrap_err();
    assert!(err.contains("Text") && err.contains("size"), "{err}");

    // Smallest positive representable f32 and legal zero gap are accepted
    assert_eq!(
        checked_f32_value(
            "Text",
            "size",
            f64::from(f32::from_bits(1)),
            PixelRange::FontSize
        ),
        Ok(f32::from_bits(1))
    );
    assert_eq!(
        checked_f32_value("Column", "gap", 0.0, PixelRange::Dimension),
        Ok(0.0)
    );

    // Dynamic button turning valid font size into underflowing value via repeated division
    // must reject before calling measure_text.
    let src = r#"
        component UnderflowFont {
            state sz: float = 1.0
            view {
                Column(gap: 0) {
                    Text("hi", size: sz)
                    Button("Shrink", on_click: { sz = sz / 100000000000000000000000000000000000000000000000.0 })
                }
            }
        }
    "#;
    let analysis = analyze_source(src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();
    let vp = Size {
        width: 400.0,
        height: 300.0,
    };
    let (_, btns) = build_frame(&mut live, vp, None, None, dummy_measure).unwrap();
    live.run_action(btns[0].action.unwrap()).unwrap();
    let measured = Cell::new(false);
    let err = build_frame(&mut live, vp, None, None, |_, _, _, _| {
        measured.set(true);
        Size {
            width: 10.0,
            height: 10.0,
        }
    })
    .unwrap_err();
    assert!(err.contains("Text") && err.contains("size"), "{err}");
    assert!(!measured.get());
}

#[test]
fn coordinator_handles_gpu_occlusion_dpi_scale_change_and_broken_pipe_diagnostics() {
    struct BrokenPipeWriter;
    impl Write for BrokenPipeWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let vp = Size {
        width: 500.0,
        height: 300.0,
    };
    let src = r#"
        component TwoBtns {
            state a_clicks: int = 0
            state b_clicks: int = 0
            state div: int = 1
            view {
                Row(gap: 0) {
                    Button("A", on_click: { a_clicks = a_clicks + 1, div = 0 })
                    Button("B", on_click: { b_clicks = b_clicks + 1 / div })
                    Text("{div}")
                }
            }
        }
    "#;
    let an = analyze_source(src);
    assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
    let live = live_from(an).unwrap();
    let mut coord = FrameCoordinator::new(live);

    // 1. Present initial frame cleanly
    assert_eq!(
        coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    let btn_b_rect = coord.hit_buttons[1].rect;

    // 2. GPU returns Occluded -> coordinator records occluded=true -> later Occluded(false) wakes redraw
    assert_eq!(
        coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Occluded)),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert!(coord.occluded);
    assert!(coord.on_occlusion_changed(false));
    assert!(!coord.occluded);

    // 3. DPI 1x -> 2x suspends hover/press/click until a frame rendered at 2x commits.
    coord.on_cursor_moved(
        f64::from(btn_b_rect.x + 10.0),
        f64::from(btn_b_rect.y + 10.0),
        1.0,
    );
    assert_eq!(coord.pointer.hovered_button, coord.button_occurrence(1));
    coord.on_mouse_pressed();
    assert_eq!(coord.pointer.pressed_button, coord.button_occurrence(1));
    assert!(coord.on_scale_factor_changed(2.0));
    assert!(coord.is_scale_factor_pending());
    assert_eq!(coord.pointer.pressed_button, None);
    assert!(coord.on_mouse_released(&mut BrokenPipeWriter));

    // While the 2x frame is NOT yet committed (returns NeedsRedraw), a full press+release
    // over Button A or Button B must fire ZERO actions (no wrong-button click).
    assert_eq!(
        coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::NeedsRedraw)),
        RenderStepOutcome::Continue { needs_redraw: true }
    );
    assert!(coord.is_scale_factor_pending());
    let btn_a_rect = coord.hit_buttons[0].rect;
    coord.on_cursor_moved(
        f64::from(btn_a_rect.x + 10.0) * 2.0,
        f64::from(btn_a_rect.y + 10.0) * 2.0,
        2.0,
    );
    coord.on_mouse_pressed();
    assert!(coord.on_mouse_released(&mut BrokenPipeWriter));
    coord.on_cursor_moved(
        f64::from(btn_b_rect.x + 10.0) * 2.0,
        f64::from(btn_b_rect.y + 10.0) * 2.0,
        2.0,
    );
    coord.on_mouse_pressed();
    assert!(coord.on_mouse_released(&mut BrokenPipeWriter));
    assert_eq!(coord.component.field_value("a_clicks"), Ok(Value::Int(0)));
    assert_eq!(coord.component.field_value("b_clicks"), Ok(Value::Int(0)));

    // Once a frame at 2x commits via Rendered, committed_scale_factor updates atomically
    // and pointer coordinates resync cleanly so clicks work at 2x.
    assert_eq!(
        coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
        RenderStepOutcome::Continue { needs_redraw: true }
    );
    assert!(!coord.is_scale_factor_pending());
    assert_eq!(coord.committed_scale_factor, 2.0);
    // Switch back to 1x and commit so step 4 exercises 1x coordinates below.
    let _ = coord.on_scale_factor_changed(1.0);
    let _ = coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered));
    assert!(!coord.is_scale_factor_pending());

    // 4. Post-first-frame action error + frame eval error with BrokenPipeWriter must not panic
    //    and must keep committed hit buttons intact.
    let btn_a_rect = coord.hit_buttons[0].rect;
    coord.on_cursor_moved(
        f64::from(btn_a_rect.x + 10.0),
        f64::from(btn_a_rect.y + 10.0),
        1.0,
    );
    coord.on_mouse_pressed();
    assert!(coord.on_mouse_released(&mut BrokenPipeWriter)); // sets div = 0

    coord.on_cursor_moved(
        f64::from(btn_b_rect.x + 10.0),
        f64::from(btn_b_rect.y + 10.0),
        1.0,
    );
    coord.on_mouse_pressed();
    // Action triggers 1 / 0 -> writes to BrokenPipeWriter without panicking
    assert!(!coord.on_mouse_released(&mut BrokenPipeWriter));
    assert_eq!(coord.hit_buttons.len(), 2);

    // Frame eval error after first frame (via division by zero in view) with BrokenPipeWriter
    let div_view_src = r#"
        component DivView {
            state z: int = 1
            view {
                Column {
                    Text(10 / z)
                    Button("Zero", on_click: { z = 0 })
                }
            }
        }
    "#;
    let dv_an = analyze_source(div_view_src);
    let dv_live = live_from(dv_an).unwrap();
    let mut dv_coord = FrameCoordinator::new(dv_live);
    assert_eq!(
        dv_coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    let btn_rect = dv_coord.hit_buttons[0].rect;
    dv_coord.on_cursor_moved(
        f64::from(btn_rect.x + 10.0),
        f64::from(btn_rect.y + 10.0),
        1.0,
    );
    dv_coord.on_mouse_pressed();
    assert!(dv_coord.on_mouse_released(&mut BrokenPipeWriter));
    assert_eq!(
        dv_coord.render_step_with_diag(
            vp,
            dummy_measure,
            |_| Ok(FrameStatus::Rendered),
            &mut BrokenPipeWriter,
        ),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert_eq!(dv_coord.hit_buttons[0].rect, btn_rect);
}

#[test]
fn button_click_updates_simultaneously_dirty_derived_chain_in_wf_frame() {
    let mut src = String::from("component SharedRootChain {\n    state s: int = 1\n");
    src.push_str("    derived d0: int = s\n");
    for i in 1..600 {
        src.push_str(&format!("    derived d{i}: int = s + d{}\n", i - 1));
    }
    src.push_str(
        "    view {\n        Column {\n            Text(\"sum={d599}\")\n            Button(\"SetTwo\", on_click: { s = 2 })\n        }\n    }\n}\n",
    );
    let an = analyze_source(&src);
    assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
    let mut live = live_from(an).unwrap();
    let vp = Size {
        width: 400.0,
        height: 300.0,
    };
    let (_, btns) = build_frame(&mut live, vp, None, None, dummy_measure).unwrap();
    live.run_action(btns[0].action.unwrap()).unwrap();
    let (dl, _) = build_frame(&mut live, vp, None, None, dummy_measure).unwrap();
    assert!(dl.commands().iter().any(|cmd| matches!(
        cmd,
        PaintCommand::DrawText { text, .. } if text.as_ref() == "sum=1200"
    )));
}

#[test]
fn quota_error_recovers_after_unrelated_string_release_in_both_read_orders() {
    let src = r#"
        component QuotaRecover {
            state hold: string = "12345"
            state n: int = 0
            derived d: string = "ab{n}"
            derived alias: string = d
            view {
                Column {
                    Text(alias)
                    Button("Inc", on_click: { n = n + 10 })
                    Button("ClearHold", on_click: { hold = "" })
                }
            }
        }
    "#;
    let an = analyze_source(src);
    assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
    let (prog, comp_id) = runnable_from(an);
    let inc_action = prog.component(comp_id).actions()[0].id();
    let clear_action = prog.component(comp_id).actions()[1].id();

    // Order 1: n=10 -> read d (wants "ab10" 4B while hold retains 5B -> 5+4=9 > 8 fails with
    // quota) -> clear hold -> read d recovers to "ab10", and n=20 updates to "ab20".
    let mut live1 =
        LiveComponent::new_with_string_limits(Arc::clone(&prog), comp_id, 8, 8).unwrap();
    assert_eq!(live1.string_budget.retained(), 8);
    live1.run_action(inc_action).unwrap();
    assert!(
        live1.field_value("d").is_err(),
        "reading d (4B) while unrelated hold retains 5B at 8/8 budget must fail with quota"
    );
    live1.run_action(clear_action).unwrap();
    assert_eq!(live1.field_value("d"), Ok(Value::String("ab10".into())));
    live1.run_action(inc_action).unwrap();
    assert_eq!(live1.field_value("d"), Ok(Value::String("ab20".into())));

    // Order 2: n=10 -> clear hold FIRST -> read d directly gives "ab10", then n=20 -> "ab20".
    let mut live2 =
        LiveComponent::new_with_string_limits(Arc::clone(&prog), comp_id, 8, 8).unwrap();
    live2.run_action(inc_action).unwrap();
    live2.run_action(clear_action).unwrap();
    assert_eq!(live2.field_value("d"), Ok(Value::String("ab10".into())));
    live2.run_action(inc_action).unwrap();
    assert_eq!(live2.field_value("d"), Ok(Value::String("ab20".into())));

    // Direct read of downstream alias after quota error + hold release also recovers to "ab10".
    let mut live3 = LiveComponent::new_with_string_limits(prog, comp_id, 8, 8).unwrap();
    live3.run_action(inc_action).unwrap();
    assert!(live3.field_value("d").is_err());
    live3.run_action(clear_action).unwrap();
    assert_eq!(live3.field_value("alias"), Ok(Value::String("ab10".into())));

    // External caller holding old SharedStr prevents exclusive credit; dropping it frees
    // space and lets d recover to "ab1", and dropping the component returns retained to 0.
    let solo_src = r#"
        component SoloQuota {
            state hold: string = "12345"
            state n: int = 0
            derived d: string = "ab{n}"
            view {
                Column {
                    Text(d)
                    Button("Inc", on_click: { n = n + 1 })
                }
            }
        }
    "#;
    let solo_an = analyze_source(solo_src);
    let (solo_prog, solo_comp) = runnable_from(solo_an);
    let solo_inc = solo_prog.component(solo_comp).actions()[0].id();
    let mut solo = LiveComponent::new_with_string_limits(solo_prog, solo_comp, 8, 8).unwrap();
    let counter_ref = Arc::clone(&solo.string_budget.retained_bytes);
    let pinned_ext = solo.field_value("d").unwrap();
    solo.run_action(solo_inc).unwrap();
    assert!(
        solo.field_value("d").is_err(),
        "externally held SharedStr must not be credited as reclaimable"
    );
    drop(pinned_ext);
    assert_eq!(solo.field_value("d"), Ok(Value::String("ab1".into())));
    drop(solo);
    assert_eq!(
        counter_ref.load(Ordering::Relaxed),
        0,
        "retained counter must return to 0 after last reference drops"
    );

    // Persistent over-budget: hold is 5B and setting n = 10 makes d = "ab10" (4B), so
    // 5 + 4 = 9B > 8B permanently even after old "ab0" (3B) drops. Repeated reads must stay
    // strictly bounded with zero retry loop.
    let over_src = r#"
        component PersistOver {
            state hold: string = "12345"
            state n: int = 0
            derived d: string = "ab{n}"
            view {
                Column {
                    Text(d)
                    Button("MakeTen", on_click: { n = 10 })
                }
            }
        }
    "#;
    let over_an = analyze_source(over_src);
    let (over_prog, over_comp) = runnable_from(over_an);
    let expand_act = over_prog.component(over_comp).actions()[0].id();
    let mut over = LiveComponent::new_with_string_limits(over_prog, over_comp, 8, 8).unwrap();
    over.run_action(expand_act).unwrap();
    assert!(over.field_value("d").is_err());
    let after_first = over.memo_recompute_counts["d"].load(Ordering::Relaxed);
    assert!(
        after_first <= 3,
        "initial + bounded retry must stay small, got {after_first}"
    );
    for _ in 0..5 {
        assert!(over.field_value("d").is_err());
    }
    let after_repeated = over.memo_recompute_counts["d"].load(Ordering::Relaxed);
    assert_eq!(
        after_repeated, after_first,
        "persistent over-budget must not re-run memo on repeated reads"
    );
}

#[test]
fn frame_text_budget_counts_shared_text_and_button_uses_before_measure() {
    let vp = Size {
        width: 500.0,
        height: 300.0,
    };
    // 1. Two uses (Text + Button) of ONE 32-byte shared string fit in a 64-byte frame budget,
    //    while component storage holds only 32 bytes and DisplayList shares the same Arc<str>.
    let two_src = r#"
        component TwoUses {
            state s: string = "01234567890123456789012345678901"
            view {
                Column {
                    Text(s)
                    Button(s)
                }
            }
        }
    "#;
    let two_an = analyze_source(two_src);
    assert!(two_an.diagnostics.is_empty(), "{:?}", two_an.diagnostics);
    let mut two_live = live_from(two_an).unwrap();
    assert_eq!(two_live.string_budget.retained(), 32);
    let (dl, _) =
        build_frame_with_text_budget(&mut two_live, vp, None, None, 64, dummy_measure).unwrap();
    let draw_texts: Vec<&Arc<str>> = dl
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(draw_texts.len(), 2);
    assert!(
        Arc::ptr_eq(draw_texts[0], draw_texts[1]),
        "DisplayList Text and Button commands must share the same Arc<str> without second copy"
    );

    // 2. Third reference (96B > 64B) MUST fail BEFORE calling measure_text on the 3rd element.
    let three_src = r#"
        component ThreeUses {
            state s: string = "01234567890123456789012345678901"
            view {
                Column {
                    Text(s)
                    Button(s)
                    Text(s)
                }
            }
        }
    "#;
    let three_an = analyze_source(three_src);
    let mut three_live = live_from(three_an).unwrap();
    assert_eq!(three_live.string_budget.retained(), 32);
    let measure_calls = Cell::new(0usize);
    let natural_calls = Cell::new(0usize);
    let zero_calls = Cell::new(0usize);
    let err = build_frame_with_text_budget(
        &mut three_live,
        vp,
        None,
        None,
        64,
        |text, size, weight, width| {
            measure_calls.set(measure_calls.get() + 1);
            match width {
                None => natural_calls.set(natural_calls.get() + 1),
                Some(0.0) => zero_calls.set(zero_calls.get() + 1),
                Some(_) => {}
            }
            dummy_measure(text, size, weight, width)
        },
    )
    .unwrap_err();
    assert!(err.contains("frame text presentation budget"), "{err}");
    assert_eq!(
        (measure_calls.get(), natural_calls.get(), zero_calls.get()),
        (4, 2, 2),
        "each accepted label makes natural + zero-width pre-measures; 3rd element must fail before measure_text"
    );

    // 3. Multi-byte UTF-8 text ("中文测试" = 12 UTF-8 bytes) + coordinator preserves old
    //    hit_buttons on failed candidate frame + next frame resets budget cleanly.
    let utf8_src = r#"
        component Utf8Frame {
            state label: string = "中文"
            state clicks: int = 0
            view {
                Column {
                    Text(label)
                    Button(label, on_click: { clicks = clicks + 1 })
                    Button("Grow", on_click: { label = "中文测试超长" })
                }
            }
        }
    "#;
    let utf8_an = analyze_source(utf8_src);
    let utf8_live = live_from(utf8_an).unwrap();
    // Frame budget = 20 bytes: initial frame = "中文"(6) + "中文"(6) + "Grow"(4) = 16B <= 20B.
    let mut coord = FrameCoordinator::with_frame_text_budget(utf8_live, 20);
    assert_eq!(
        coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    let old_buttons = coord.hit_buttons.clone();
    assert_eq!(old_buttons.len(), 2);

    // Grow label to 18 UTF-8 bytes ("中文测试超长"): 18 + 18 + 4 = 40B > 20B -> frame fails,
    // old hit_buttons stays intact so clicking button 0 still works!
    let grow_rect = old_buttons[1].rect;
    coord.on_cursor_moved(
        f64::from(grow_rect.x + 10.0),
        f64::from(grow_rect.y + 10.0),
        1.0,
    );
    coord.on_mouse_pressed();
    assert!(coord.on_mouse_released(&mut Vec::new()));
    assert_eq!(
        coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert_eq!(coord.hit_buttons.len(), 2);
    assert_eq!(coord.hit_buttons[0].rect, old_buttons[0].rect);

    // Clicking button 0 using preserved old hit target increments `clicks`, and if budget
    // increases or text shrinks back, next frame starts with a fresh 0-byte frame budget.
    let btn0_rect = old_buttons[0].rect;
    coord.on_cursor_moved(
        f64::from(btn0_rect.x + 10.0),
        f64::from(btn0_rect.y + 10.0),
        1.0,
    );
    coord.on_mouse_pressed();
    assert!(coord.on_mouse_released(&mut Vec::new()));
    assert_eq!(coord.component.field_value("clicks"), Ok(Value::Int(1)));
    coord.max_frame_text_bytes = 64;
    assert_eq!(
        coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
}

#[test]
fn dpi_observed_before_scale_event_suspends_clicks() {
    let vp = Size {
        width: 500.0,
        height: 300.0,
    };
    let src = r#"
        component DpiTwoBtns {
            state a_clicks: int = 0
            state b_clicks: int = 0
            state bad: int = 1
            view {
                Row(gap: 0) {
                    Button("A", on_click: { a_clicks = a_clicks + 1 })
                    Button("B", on_click: { b_clicks = b_clicks + 1 })
                    Text(10 / bad)
                }
            }
        }
    "#;
    let an = analyze_source(src);
    let live = live_from(an).unwrap();
    let mut coord = FrameCoordinator::new(live);

    // 1. Commit initial 1x frame and hover + press Button B at 1x.
    assert_eq!(
        coord.render_step_with_scale_and_diag(
            vp,
            1.0,
            dummy_measure,
            |_| Ok(FrameStatus::Rendered),
            &mut Vec::new(),
        ),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    let btn_a = coord.hit_buttons[0].rect;
    let btn_b = coord.hit_buttons[1].rect;
    coord.on_cursor_moved(f64::from(btn_b.x + 10.0), f64::from(btn_b.y + 10.0), 1.0);
    assert_eq!(coord.pointer.hovered_button, coord.button_occurrence(1));
    coord.on_mouse_pressed_at_scale(1.0, &mut FakeTextQuery, &mut Vec::new());
    assert_eq!(coord.pointer.pressed_button, coord.button_occurrence(1));

    // 2. Without any ScaleFactorChanged or CursorMoved, render observes 2x and returns
    //    NeedsRedraw, Skipped, and eval error -> hover/press cleared, clicks suspended!
    assert_eq!(
        coord.render_step_with_scale_and_diag(
            vp,
            2.0,
            dummy_measure,
            |_| Ok(FrameStatus::NeedsRedraw),
            &mut Vec::new(),
        ),
        RenderStepOutcome::Continue { needs_redraw: true }
    );
    assert!(coord.is_scale_factor_pending());
    assert_eq!(coord.pointer.hovered_button, None);
    assert_eq!(coord.pointer.pressed_button, None);

    assert_eq!(
        coord.render_step_with_scale_and_diag(
            vp,
            2.0,
            dummy_measure,
            |_| Ok(FrameStatus::Skipped),
            &mut Vec::new(),
        ),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );

    // Eval error at 2x (invalid negative viewport) also keeps 2x uncommitted & clicks suspended.
    let mut diag_sink = Vec::new();
    assert_eq!(
        coord.render_step_with_scale_and_diag(
            Size {
                width: -1.0,
                height: 300.0
            },
            2.0,
            dummy_measure,
            |_| Ok(FrameStatus::Rendered),
            &mut diag_sink,
        ),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert!(coord.is_scale_factor_pending());

    // Mouse release from the old 1x press AND a fresh press+release at 2x must fire ZERO actions.
    assert!(coord.on_mouse_released_at_scale(2.0, &mut Vec::new()));
    coord.on_mouse_pressed_at_scale(2.0, &mut FakeTextQuery, &mut Vec::new());
    assert!(coord.on_mouse_released_at_scale(2.0, &mut Vec::new()));
    assert_eq!(coord.component.field_value("a_clicks"), Ok(Value::Int(0)));
    assert_eq!(coord.component.field_value("b_clicks"), Ok(Value::Int(0)));

    // 3. Commit a 2x frame via Rendered -> BEFORE switching back to 1x, click A once and B once!
    assert_eq!(
        coord.render_step_with_scale_and_diag(
            vp,
            2.0,
            dummy_measure,
            |_| Ok(FrameStatus::Rendered),
            &mut Vec::new(),
        ),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert!(!coord.is_scale_factor_pending());
    assert_eq!(coord.committed_scale_factor, 2.0);

    let btn_a_2x = coord.hit_buttons[0].rect;
    let btn_b_2x = coord.hit_buttons[1].rect;
    coord.on_cursor_moved(
        f64::from(btn_a_2x.x + 10.0) * 2.0,
        f64::from(btn_a_2x.y + 10.0) * 2.0,
        2.0,
    );
    assert_eq!(coord.pointer.hovered_button, coord.button_occurrence(0));
    coord.on_mouse_pressed_at_scale(2.0, &mut FakeTextQuery, &mut Vec::new());
    assert!(coord.on_mouse_released_at_scale(2.0, &mut Vec::new()));

    coord.on_cursor_moved(
        f64::from(btn_b_2x.x + 10.0) * 2.0,
        f64::from(btn_b_2x.y + 10.0) * 2.0,
        2.0,
    );
    assert_eq!(coord.pointer.hovered_button, coord.button_occurrence(1));
    coord.on_mouse_pressed_at_scale(2.0, &mut FakeTextQuery, &mut Vec::new());
    assert!(coord.on_mouse_released_at_scale(2.0, &mut Vec::new()));

    assert_eq!(coord.component.field_value("a_clicks"), Ok(Value::Int(1)));
    assert_eq!(coord.component.field_value("b_clicks"), Ok(Value::Int(1)));
    let _ = btn_a;
}

#[test]
fn shares_string_aliases_and_enforces_single_and_cumulative_byte_budgets() {
    // 1. Pure aliases (`TypedExprKind::FieldRead`) share ONE underlying SharedStr allocation at zero extra cost.
    let alias_src = r#"
        component AliasShare {
            derived s0 = "0123456789012345678901234567890123456789"
            derived a1 = s0
            derived a2 = a1
            derived a3 = a2
            derived a4 = a3
            derived a5 = a4
            view { Text(a5) }
        }
    "#;
    let alias_an = analyze_source(alias_src);
    assert!(
        alias_an.diagnostics.is_empty(),
        "{:?}",
        alias_an.diagnostics
    );
    // Single string = 40 bytes; total budget = 50 bytes -> 5 aliases MUST succeed via sharing!
    let (alias_prog, alias_comp) = runnable_from(alias_an);
    let mut alias_live = LiveComponent::new_with_string_limits(alias_prog, alias_comp, 64, 50)
        .expect("pure aliases must share buffer without exceeding 50-byte cumulative budget");
    assert_eq!(alias_live.string_budget.retained(), 40);
    let v0 = alias_live.field_value("s0").unwrap();
    let v5 = alias_live.field_value("a5").unwrap();
    match (v0, v5) {
        (Value::String(a), Value::String(b)) => assert!(a.ptr_eq(&b)),
        other => panic!("expected shared strings, got {other:?}"),
    }

    // 2. Multiple DISTINCT interpolated fields exceeding cumulative budget fail cleanly.
    let multi_src = r#"
        component MultiDistinct {
            derived base = "012345678901234567890123456789"
            derived d1 = "{base}_1"
            derived d2 = "{base}_2"
            derived d3 = "{base}_3"
            view { Text(d3) }
        }
    "#;
    let multi_an = analyze_source(multi_src);
    assert!(
        multi_an.diagnostics.is_empty(),
        "{:?}",
        multi_an.diagnostics
    );
    // base=30B, d1=32B (total 62B), d2=32B (total 94B), d3=32B (126B > 100B cumulative limit)
    let (multi_prog, multi_comp) = runnable_from(multi_an);
    let multi_err = LiveComponent::new_with_string_limits(multi_prog, multi_comp, 64, 100)
        .err()
        .expect("multi-field distinct strings must fail against 100-byte cumulative budget");
    assert!(multi_err.contains("cumulative"), "{multi_err}");

    // 3. Short exponential doubling chain fails against single-string 64-byte budget.
    let small_src = r#"
        component SmallBlowup {
            derived s0 = "abcdefgh"
            derived s1 = "{s0}{s0}"
            derived s2 = "{s1}{s1}"
            derived s3 = "{s2}{s2}"
            derived s4 = "{s3}{s3}"
            view { Text(s4) }
        }
    "#;
    let an = analyze_source(small_src);
    assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
    let (small_prog, small_comp) = runnable_from(an);
    let err = LiveComponent::new_with_string_limits(small_prog, small_comp, 64, 1024)
        .err()
        .expect("exponential string blowup must fail against 64-byte budget");
    assert!(err.contains("maximum byte budget"), "{err}");

    // 4. 25-level doubling chain (~320 MiB unbounded) fails cleanly under default budgets.
    let mut big_src = String::from("component BigBlowup {\n    derived s0 = \"0123456789\"\n");
    for i in 1..=25 {
        big_src.push_str(&format!(
            "    derived s{i} = \"{{s{}}}{{s{}}}\"\n",
            i - 1,
            i - 1
        ));
    }
    big_src.push_str("    view { Text(s25) }\n}\n");
    let big_an = analyze_source(&big_src);
    assert!(big_an.diagnostics.is_empty(), "{:?}", big_an.diagnostics);
    let big_err = live_from(big_an)
        .err()
        .expect("25-level doubling chain must fail under default budget");
    assert!(
        big_err.contains("maximum byte budget") || big_err.contains("cumulative"),
        "{big_err}"
    );
}

#[test]
fn transient_text_at_full_retained_quota_uses_only_single_and_frame_limits() {
    let src = r#"
        component FullQuotaView {
            state s: string = "12345678"
            view {
                Column {
                    Text("ok")
                    Text("{s}")
                    Button("go")
                }
            }
        }
    "#;
    let an = analyze_source(src);
    assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
    let (prog, comp_id) = runnable_from(an);
    let mut live = LiveComponent::new_with_string_limits(prog, comp_id, 8, 8)
        .expect("8-byte state fits 8-byte single & retained limits");
    assert_eq!(live.string_budget.retained(), 8);
    let epoch_before = live.string_budget.release_epoch();

    // With sufficient frame text budget (2 + 8 + 2 = 12 bytes), transient Text/Button
    // literals and interpolations succeed even when retained storage is 100% full (8/8).
    let (dl, buttons) = build_frame_with_text_budget(
        &mut live,
        Size {
            width: 400.0,
            height: 300.0,
        },
        None,
        None,
        12,
        |text, size, _, _| Size {
            width: text.len() as f32 * size * 0.5,
            height: size * 1.2,
        },
    )
    .expect("transient view text must not be blocked by full retained quota");
    assert_eq!(buttons.len(), 1);
    let texts: Vec<&str> = dl
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, .. } => Some(text.as_ref()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["ok", "12345678", "go"]);
    assert_eq!(live.string_budget.retained(), 8);
    assert_eq!(live.string_budget.release_epoch(), epoch_before);

    // Exceeding the per-frame text budget still fails cleanly with frame budget error.
    let frame_err = build_frame_with_text_budget(
        &mut live,
        Size {
            width: 400.0,
            height: 300.0,
        },
        None,
        None,
        10,
        |text, size, _, _| Size {
            width: text.len() as f32 * size * 0.5,
            height: size * 1.2,
        },
    )
    .unwrap_err();
    assert!(
        frame_err.contains("per-frame text presentation budget"),
        "{frame_err}"
    );
    assert_eq!(live.string_budget.retained(), 8);
    assert_eq!(live.string_budget.release_epoch(), epoch_before);

    // Exceeding the single-string limit (9B > 8B) still fails with single-string error.
    let s_id = live.field_id("s").unwrap();
    let single_err = live
        .eval_template(&[
            TemplatePart::Field {
                field: s_id,
                span: Span::default(),
            },
            TemplatePart::Literal("!".into()),
        ])
        .unwrap_err();
    assert!(
        single_err.contains("interpolated string exceeded maximum byte budget"),
        "{single_err}"
    );
    assert_eq!(live.string_budget.retained(), 8);
    assert_eq!(live.string_budget.release_epoch(), epoch_before);
}

#[test]
fn assignment_revalidates_exclusive_credit_after_rhs_pulls_alias() {
    let src = r#"
        component AliasCredit {
            state s: string = "a"
            derived alias = s
            view {
                Column {
                    Button("set6", on_click: { s = "123456" })
                    Button("copy", on_click: { s = "{alias}" })
                    Button("swap", on_click: { s = "abcdef" })
                }
            }
        }
    "#;
    let an = analyze_source(src);
    assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
    let (prog, comp_id) = runnable_from(an);
    let set6 = prog.component(comp_id).actions()[0].id();
    let copy = prog.component(comp_id).actions()[1].id();

    // 1. Total limit = 8: `s = "123456"` (leaving `alias` unread/dirty), then `s = "{alias}"`
    //    pulls `alias`, making `alias` share `s`'s 6B buffer so old slot credit MUST drop to 0.
    //    6 + 6 = 12 > 8 -> assignment MUST be rejected and `s` preserved!
    let mut live8 =
        LiveComponent::new_with_string_limits(Arc::clone(&prog), comp_id, 16, 8).unwrap();
    live8.run_action(set6).unwrap();
    // Keep `alias` unread before `copy` runs!
    let err = live8.run_action(copy).unwrap_err();
    assert!(err.contains("cumulative"), "{err}");
    assert_eq!(
        live8.field_value("s").unwrap(),
        Value::String(SharedStr::from("123456"))
    );
    assert_eq!(live8.string_budget.retained(), 6);

    // 2. Total limit = 12: same sequence commits cleanly with two distinct buffers = 12 bytes
    //    immediately after `copy` (s owns new 6B buffer, dirty `alias` still holds old 6B buffer).
    //    Reading `alias` afterward re-aliases `s`'s new buffer and drops retained back to 6B.
    let mut live12 = LiveComponent::new_with_string_limits(prog, comp_id, 16, 12).unwrap();
    live12.run_action(set6).unwrap();
    live12.run_action(copy).unwrap();
    assert_eq!(
        live12.string_budget.retained(),
        12,
        "commit must account both distinct 6B buffers (s new + alias old) = 12 bytes"
    );
    let sv = live12.field_value("s").unwrap();
    let av = live12.field_value("alias").unwrap();
    match (sv, av) {
        (Value::String(s_str), Value::String(a_str)) => {
            assert_eq!(s_str.as_str(), "123456");
            assert_eq!(a_str.as_str(), "123456");
            assert!(
                s_str.ptr_eq(&a_str),
                "after pulling dirty alias, alias shares s's new buffer"
            );
        }
        other => panic!("expected strings, got {other:?}"),
    }
    assert_eq!(live12.string_budget.retained(), 6);

    // 3. Truly exclusive same-size replacement (no alias holding `s`) succeeds at total limit = 8.
    let exclusive_src = r#"
        component ExclusiveSwap {
            state s: string = "123456"
            view {
                Column {
                    Button("swap", on_click: { s = "abcdef" })
                }
            }
        }
    "#;
    let ex_an = analyze_source(exclusive_src);
    assert!(ex_an.diagnostics.is_empty(), "{:?}", ex_an.diagnostics);
    let (ex_prog, ex_comp) = runnable_from(ex_an);
    let swap = ex_prog.component(ex_comp).actions()[0].id();
    let mut ex_live = LiveComponent::new_with_string_limits(ex_prog, ex_comp, 16, 8).unwrap();
    assert_eq!(ex_live.string_budget.retained(), 6);
    ex_live.run_action(swap).unwrap();
    assert_eq!(
        ex_live.field_value("s").unwrap(),
        Value::String(SharedStr::from("abcdef"))
    );
    assert_eq!(ex_live.string_budget.retained(), 6);
}

#[test]
fn action_quota_recovery_does_not_pin_target_through_unread_alias() {
    for fields in [
        "derived shrink = \"{n}\"\n derived alias = s",
        "derived alias = s\n derived shrink = \"{n}\"",
    ] {
        // Also cover an alias with a stale nonempty allocation of its own.
        for (initial, budget) in [("", 8), ("x", 9)] {
            let source = format!(
                r#"
                component Quota {{
                    state s = "{initial}"
                    state n = 1000
                    state clicks = 0
                    {fields}
                    view {{
                        Button("go", on_click: {{
                            clicks = clicks + 1
                            s = "1234"
                            n = 1
                            s = "abcde"
                        }})
                    }}
                }}
            "#
            );
            let an = analyze_source(&source);
            assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
            let (prog, comp_id) = runnable_from(an);
            let go = prog.component(comp_id).actions()[0].id();
            let mut live =
                LiveComponent::new_with_string_limits(prog, comp_id, 16, budget).unwrap();
            live.run_action(go).unwrap();
            assert_eq!(live.field_value("clicks"), Ok(Value::Int(1)));
            assert_eq!(
                live.memo_recompute_counts["alias"].load(Ordering::Relaxed),
                1
            );
            let Ok(Value::String(s)) = live.field_value("s") else {
                panic!("expected string state")
            };
            let Ok(Value::String(alias)) = live.field_value("alias") else {
                panic!("expected string alias")
            };
            assert_eq!(s.as_str(), "abcde");
            assert!(s.ptr_eq(&alias));
            assert_eq!(live.string_budget.retained(), 6);
        }
    }
}

#[test]
fn action_quota_recovery_leaves_an_unrelated_growing_cache_lazy() {
    let an = analyze_source(
        r#"
        component Quota {
            state s = ""
            state m = 1
            state n = 1000
            derived grow = "{m}"
            derived shrink = "{n}"
            view {
                Button("go", on_click: {
                    s = "1234"
                    m = 12
                    n = 1
                    s = "abcdefgh"
                })
            }
        }
    "#,
    );
    assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
    let (prog, comp_id) = runnable_from(an);
    let go = prog.component(comp_id).actions()[0].id();
    let mut live = LiveComponent::new_with_string_limits(prog, comp_id, 16, 10).unwrap();
    live.run_action(go).unwrap();
    assert_eq!(live.field_value("s"), Ok(Value::String("abcdefgh".into())));
    assert_eq!(
        live.memo_recompute_counts["grow"].load(Ordering::Relaxed),
        1
    );
    assert_eq!(live.string_budget.retained(), 10);
}

#[test]
fn frame_recovers_when_later_dirty_text_releases_quota() {
    for grow_first in [true, false] {
        let order_block = if grow_first {
            "Text(grow)\n Text(shrink)"
        } else {
            "Text(shrink)\n Text(grow)"
        };
        let src = format!(
            r#"
            component FrameOrderQuota {{
                state g: int = 1
                state s: int = 1000
                derived grow = "{{g}}"
                derived shrink = "{{s}}"
                view {{
                    Column {{
                        {order_block}
                        Button("upd", on_click: {{
                            g = 123
                            s = 9
                        }})
                    }}
                }}
            }}
            "#
        );
        let an = analyze_source(&src);
        assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
        let (prog, comp_id) = runnable_from(an);
        let upd = prog.component(comp_id).actions()[0].id();

        // Budget = 5: initial grow ("1", 1B) + shrink ("1000", 4B) = 5B (100% full).
        let mut live = LiveComponent::new_with_string_limits(prog, comp_id, 16, 5).unwrap();
        assert_eq!(live.string_budget.retained(), 5);

        // Update to grow ("123", 3B) + shrink ("9", 1B) = 4B <= 5B.
        live.run_action(upd).unwrap();

        // Single build_frame MUST succeed in BOTH element orders!
        let (dl, _) = build_frame(
            &mut live,
            Size {
                width: 400.0,
                height: 300.0,
            },
            None,
            None,
            |text, size, _, _| Size {
                width: text.len() as f32 * size * 0.5,
                height: size * 1.2,
            },
        )
        .unwrap_or_else(|e| panic!("grow_first={grow_first} failed: {e}"));

        let texts: Vec<&str> = dl
            .commands()
            .iter()
            .filter_map(|cmd| match cmd {
                PaintCommand::DrawText { text, .. } => Some(text.as_ref()),
                _ => None,
            })
            .collect();
        if grow_first {
            assert_eq!(texts, vec!["123", "9", "upd"]);
        } else {
            assert_eq!(texts, vec!["9", "123", "upd"]);
        }
        assert_eq!(live.string_budget.retained(), 4);
    }
}

#[test]
fn quota_recovery_handles_two_independent_alias_releases_in_one_read() {
    let src = r#"
        component TwoAliasPairs {
            state n1: int = 1000
            state n2: int = 2000
            derived a1 = "{n1}"
            derived b1 = a1
            derived a2 = "{n2}"
            derived b2 = a2
            view {
                Column {
                    Button("shrink_both", on_click: {
                        n1 = 111
                        n2 = 222
                    })
                }
            }
        }
    "#;
    let an = analyze_source(src);
    assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
    let (prog, comp_id) = runnable_from(an);
    let shrink_both = prog.component(comp_id).actions()[0].id();

    for (first_name, second_name, expected) in [("b1", "b2", "111-222"), ("b2", "b1", "222-111")] {
        // Budget = 8: pair1 ("1000", 4B, shared by a1 & b1) + pair2 ("2000", 4B, shared by a2 & b2) = 8B.
        // Updating both to 3B requires TWO sequential alias-release waves:
        // wave 1 drops first pair's old 4B -> allocates first 3B (retained=7),
        // wave 2 hits 7+3=10>8 -> drops second pair's old 4B -> allocates second 3B (retained=6).
        let mut live =
            LiveComponent::new_with_string_limits(Arc::clone(&prog), comp_id, 16, 8).unwrap();
        assert_eq!(live.string_budget.retained(), 8);

        live.run_action(shrink_both).unwrap();
        let parts = [
            TemplatePart::Field {
                field: live.field_id(first_name).unwrap(),
                span: Span::default(),
            },
            TemplatePart::Literal("-".into()),
            TemplatePart::Field {
                field: live.field_id(second_name).unwrap(),
                span: Span::default(),
            },
        ];
        let val = live.eval_template(&parts).unwrap_or_else(|e| {
            panic!("template={{{first_name}}}-{{{second_name}}} failed on first read: {e}")
        });
        assert_eq!(val, Value::String(SharedStr::from(expected)));
        assert_eq!(live.string_budget.retained(), 6);
    }
}

#[test]
fn action_rhs_recovers_quota_without_replaying_prior_statements() {
    let src = r#"
        component ActionRecovery {
            state clicks: int = 0
            state n: int = 1000
            state extra: int = 1
            state target: string = ""
            derived old_buf = "{n}"
            derived alias = old_buf
            derived over = "{extra}"
            view {
                Column {
                    Button("go", on_click: {
                        clicks = clicks + 1
                        n = 1
                        target = "1234"
                    })
                    Button("persist_over", on_click: { extra = 100000 })
                }
            }
        }
    "#;
    let an = analyze_source(src);
    assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
    let (prog, comp_id) = runnable_from(an);
    let go = prog.component(comp_id).actions()[0].id();
    let persist_over = prog.component(comp_id).actions()[1].id();

    // Budget = 6: initially old_buf ("1000", 4B, shared by `alias`) + over ("1", 1B) = 5B.
    // In `go`:
    //   stmt 1: clicks = 1
    //   stmt 2: n = 1 (dirties old_buf & alias; old_buf+alias still retain 4B -> retained=5B)
    //   stmt 3: target = "1234" (4B -> 5+4=9 > 6 -> RetainedQuota -> reclaim pulls old_buf &
    //           alias, dropping old 4B and retaining "1" (1B) -> retained=2B -> 2+4=6 <= 6!)
    //   Prior stmt `clicks = clicks + 1` MUST execute EXACTLY ONCE (`clicks == 1`, not 2)!
    let mut live = LiveComponent::new_with_string_limits(prog, comp_id, 16, 6).unwrap();
    assert_eq!(live.string_budget.retained(), 5);

    live.run_action(go).unwrap();
    assert_eq!(
        live.field_value("clicks").unwrap(),
        Value::Int(1),
        "prior statement must not be replayed when retrying RHS quota recovery"
    );
    assert_eq!(
        live.field_value("target").unwrap(),
        Value::String(SharedStr::from("1234"))
    );
    assert_eq!(
        live.field_value("alias").unwrap(),
        Value::String(SharedStr::from("1"))
    );
    assert_eq!(live.string_budget.retained(), 6);

    // Persistent over-budget with no new releases: repeated reads fail stably with bounded
    // recomputation (0 additional recomputes after the initial failure stabilizes).
    live.run_action(persist_over).unwrap();
    let err1 = live.field_value("over").unwrap_err();
    assert!(err1.contains("cumulative"), "{err1}");
    let count_after_first = live.memo_recompute_counts["over"].load(Ordering::Relaxed);
    for _ in 0..5 {
        let err_n = live.field_value("over").unwrap_err();
        assert!(err_n.contains("cumulative"), "{err_n}");
    }
    assert_eq!(
        live.memo_recompute_counts["over"].load(Ordering::Relaxed),
        count_after_first,
        "repeated reads under persistent over-budget must stay strictly bounded"
    );
}

#[test]
fn observing_release_epoch_makes_retained_decrement_visible() {
    use std::sync::Barrier;
    use std::thread;

    // Repeat across many iterations so any Acquire/Release ordering gap is stressed.
    // Assert `budget.retained() == 0` strictly AFTER observing the bumped `release_epoch`
    // and strictly BEFORE `handle.join()` provides any thread-join synchronization.
    for _ in 0..64 {
        let budget = StringMemoryBudget::new(64, 64);
        let tracked = SharedStr::tracked_from_arc(
            Arc::from("01234567890123456789012345678901"),
            Arc::clone(&budget.retained_bytes),
            Arc::clone(&budget.generation.retained_string_bytes),
            Arc::clone(&budget.generation.release_epoch),
        );
        assert_eq!(budget.retained(), 32);
        let epoch0 = budget.release_epoch();
        let barrier = Arc::new(Barrier::new(2));
        let b_worker = Arc::clone(&barrier);

        let handle = thread::spawn(move || {
            b_worker.wait();
            drop(tracked);
        });

        barrier.wait();
        while budget.release_epoch() == epoch0 {
            std::hint::spin_loop();
        }
        // Strictly BEFORE `handle.join()`: Release/Acquire on `release_epoch` MUST make
        // the preceding `retained_bytes` decrement immediately visible!
        assert_eq!(
            budget.retained(),
            0,
            "retained bytes decrement must be visible as soon as release_epoch advances"
        );
        assert_eq!(
            budget.generation.retained_string_bytes(),
            0,
            "generation retained string bytes decrement must be visible as soon as release_epoch advances"
        );
        handle.join().unwrap();
    }
}

#[test]
fn production_redraw_syncs_dpi_before_zero_size_and_device_recovery() {
    let src = r#"
        component DpiRedrawOrder {
            state a_clicks: int = 0
            state b_clicks: int = 0
            view {
                Row(gap: 16) {
                    Button("A", on_click: { a_clicks = a_clicks + 1 })
                    Button("B", on_click: { b_clicks = b_clicks + 1 })
                }
            }
        }
    "#;
    let an = analyze_source(src);
    assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
    let live = live_from(an).unwrap();
    struct MockRedrawHost {
        health: Result<bool, String>,
        health_polls: usize,
        present_result: Result<FrameStatus, String>,
        present_calls: usize,
    }

    impl TextQuery for MockRedrawHost {
        fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
            FakeTextQuery.line_width(text, font_size, weight)
        }

        fn line_caret_x(
            &mut self,
            text: &str,
            font_size: f32,
            weight: FontWeight,
            byte: usize,
        ) -> f32 {
            FakeTextQuery.line_caret_x(text, font_size, weight, byte)
        }

        fn line_boundary_at(
            &mut self,
            text: &str,
            font_size: f32,
            weight: FontWeight,
            x: f32,
        ) -> Option<usize> {
            FakeTextQuery.line_boundary_at(text, font_size, weight, x)
        }

        fn line_spans(
            &mut self,
            text: &str,
            font_size: f32,
            weight: FontWeight,
            range: Range<usize>,
        ) -> Vec<(f32, f32)> {
            FakeTextQuery.line_spans(text, font_size, weight, range)
        }
    }

    impl RedrawHost for MockRedrawHost {
        fn poll_device_health(&mut self) -> Result<bool, String> {
            self.health_polls += 1;
            self.health.clone()
        }

        fn measure_text(
            &mut self,
            text: &str,
            font_size: f32,
            _: FontWeight,
            _: Option<f32>,
        ) -> Size {
            Size {
                width: text.len() as f32 * font_size * 0.5,
                height: font_size * 1.2,
            }
        }

        fn present_frame(
            &mut self,
            _: &DisplayList,
            _: Color,
            _: f64,
        ) -> Result<FrameStatus, String> {
            self.present_calls += 1;
            self.present_result.clone()
        }
    }

    let mut coord = FrameCoordinator::new(live);
    let mut diag = Vec::new();

    // Commit initial 1x frame (400x200 physical @ 1.0x).
    let mut host = MockRedrawHost {
        health: Ok(false),
        health_polls: 0,
        present_result: Ok(FrameStatus::Rendered),
        present_calls: 0,
    };
    let (outcome, _) = drive_window_redraw(&mut coord, 1.0, 400, 200, &mut host, &mut diag);
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert_eq!(host.present_calls, 1);
    assert_eq!(coord.hit_buttons.len(), 2);
    let btn_a_1x = coord.hit_buttons[0].rect;
    let ax_1x = f64::from(btn_a_1x.x + btn_a_1x.width * 0.5);
    let ay_1x = f64::from(btn_a_1x.y + btn_a_1x.height * 0.5);

    // 1. Press A at 1x, then receive a 2x redraw that hits the ZERO-SIZE (0x0) early return,
    //    then release back at 1x -> stale 1x press MUST be cleared and NOT trigger A!
    coord.on_cursor_moved(ax_1x, ay_1x, 1.0);
    coord.on_mouse_pressed_at_scale(1.0, &mut FakeTextQuery, &mut diag);
    assert_eq!(coord.pointer.pressed_button, coord.button_occurrence(0));

    host.health = Ok(false);
    host.health_polls = 0;
    host.present_calls = 0;
    let (zero_outcome, zero_cursor_dirty) =
        drive_window_redraw(&mut coord, 2.0, 0, 0, &mut host, &mut diag);
    assert_eq!(
        host.health_polls, 1,
        "zero-size redraw must still check device health"
    );
    assert_eq!(host.present_calls, 0, "zero-size redraw must not present");
    assert_eq!(
        zero_outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert!(zero_cursor_dirty);
    assert!(coord.is_scale_factor_pending());
    assert_eq!(coord.pointer.pressed_button, None);
    assert_eq!(coord.pointer.hovered_button, None);

    coord.on_mouse_released_at_scale(1.0, &mut diag);
    assert_eq!(
        coord.component.field_value("a_clicks"),
        Ok(Value::Int(0)),
        "stale 1x release after 2x zero-size redraw must not trigger A"
    );

    // 2. Press A at 1x again, then receive a 2x redraw that returns early on DEVICE RECOVERY
    //    (`poll_device_health() -> Ok(true)`), then release back at 1x -> stale 1x press
    //    MUST be cleared and NOT trigger A!
    coord.on_cursor_moved(ax_1x, ay_1x, 1.0);
    coord.on_mouse_pressed_at_scale(1.0, &mut FakeTextQuery, &mut diag);
    assert_eq!(coord.pointer.pressed_button, coord.button_occurrence(0));

    host.health = Ok(true);
    host.present_calls = 0;
    let (rec_outcome, rec_cursor_dirty) =
        drive_window_redraw(&mut coord, 2.0, 800, 400, &mut host, &mut diag);
    assert_eq!(host.present_calls, 0);
    assert_eq!(
        rec_outcome,
        RenderStepOutcome::Continue { needs_redraw: true }
    );
    assert!(rec_cursor_dirty);
    assert!(coord.is_scale_factor_pending());
    assert_eq!(coord.pointer.pressed_button, None);
    assert_eq!(coord.pointer.hovered_button, None);

    coord.on_mouse_released_at_scale(1.0, &mut diag);
    assert_eq!(
        coord.component.field_value("a_clicks"),
        Ok(Value::Int(0)),
        "stale 1x release after 2x device-recovery redraw must not trigger A"
    );

    // 3. Commit the new 2x frame (800x400 physical @ 2.0x -> 400x200 logical).
    //    Now new 2x press + release accurately hits both A and B!
    host.health = Ok(false);
    host.present_result = Ok(FrameStatus::Rendered);
    host.present_calls = 0;
    let (commit_2x, _) = drive_window_redraw(&mut coord, 2.0, 800, 400, &mut host, &mut diag);
    assert_eq!(host.present_calls, 1);
    assert!(matches!(commit_2x, RenderStepOutcome::Continue { .. }));
    assert!(!coord.is_scale_factor_pending());

    let btn_a_2x = coord.hit_buttons[0].rect;
    let btn_b_2x = coord.hit_buttons[1].rect;
    coord.on_cursor_moved(
        f64::from(btn_a_2x.x + btn_a_2x.width * 0.5) * 2.0,
        f64::from(btn_a_2x.y + btn_a_2x.height * 0.5) * 2.0,
        2.0,
    );
    coord.on_mouse_pressed_at_scale(2.0, &mut FakeTextQuery, &mut diag);
    coord.on_mouse_released_at_scale(2.0, &mut diag);
    assert_eq!(coord.component.field_value("a_clicks"), Ok(Value::Int(1)));

    coord.on_cursor_moved(
        f64::from(btn_b_2x.x + btn_b_2x.width * 0.5) * 2.0,
        f64::from(btn_b_2x.y + btn_b_2x.height * 0.5) * 2.0,
        2.0,
    );
    coord.on_mouse_pressed_at_scale(2.0, &mut FakeTextQuery, &mut diag);
    coord.on_mouse_released_at_scale(2.0, &mut diag);
    assert_eq!(coord.component.field_value("b_clicks"), Ok(Value::Int(1)));
    assert!(diag.is_empty());
}

#[test]
fn ir_action_execution_commits_visible_prefix_and_stops_on_error() {
    let src = r#"
        component IrActionOrder {
            state n: int = 10
            state seen: int = 0
            state result: int = 42
            state z: int = 0
            view {
                Column {
                    Text("{n},{seen},{result}")
                    Button("Run", on_click: { n = n + 1, seen = n, result = 1 / z, n = 99 })
                    Button("Valid", on_click: { n = n + 5, seen = seen + 100 })
                }
            }
        }
    "#;
    let analysis = analyze_source(src);
    assert!(analysis.diagnostics.is_empty());
    let (program, comp_id) = runnable_from(analysis);
    let live = LiveComponent::new(Arc::clone(&program), comp_id).expect("instantiate");
    let mut coord = FrameCoordinator::new(live);
    let vp = Size {
        width: 560.0,
        height: 380.0,
    };
    assert_eq!(
        coord.render_step(vp, baseline_tests::fake_measure, |_| Ok(
            FrameStatus::Rendered
        )),
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert_eq!(coord.hit_buttons.len(), 2);

    // Click button 0: `{ n = n + 1, seen = n, result = 1 / z, n = 99 }`
    let btn0 = coord.hit_buttons[0].rect;
    coord.on_cursor_moved(
        f64::from(btn0.x + btn0.width * 0.5),
        f64::from(btn0.y + btn0.height * 0.5),
        1.0,
    );
    coord.on_mouse_pressed();
    let mut diag = Vec::new();
    assert!(
        !coord.on_mouse_released(&mut diag),
        "failing action click must report an error"
    );
    assert_eq!(
        std::str::from_utf8(&diag).expect("diagnostic output is UTF-8"),
        "action error: integer division by zero\n"
    );
    assert_eq!(coord.component.field_value("n"), Ok(Value::Int(11)));
    assert_eq!(coord.component.field_value("seen"), Ok(Value::Int(11)));
    assert_eq!(coord.component.field_value("result"), Ok(Value::Int(42)));

    // Click button 1 afterwards: valid action still works.
    let btn1 = coord.hit_buttons[1].rect;
    coord.on_cursor_moved(
        f64::from(btn1.x + btn1.width * 0.5),
        f64::from(btn1.y + btn1.height * 0.5),
        1.0,
    );
    coord.on_mouse_pressed();
    let mut diag2 = Vec::new();
    assert!(
        coord.on_mouse_released(&mut diag2),
        "subsequent valid button click must succeed"
    );
    assert!(diag2.is_empty());
    assert_eq!(coord.component.field_value("n"), Ok(Value::Int(16)));
    assert_eq!(coord.component.field_value("seen"), Ok(Value::Int(111)));
    assert_eq!(coord.component.field_value("result"), Ok(Value::Int(42)));

    // Direct `run_action` check on a fresh LiveComponent built from the same program.
    let mut direct = LiveComponent::new(program, comp_id).expect("instantiate direct");
    let first_action = direct.component().actions()[0].id();
    let second_action = direct.component().actions()[1].id();
    let err = direct
        .run_action(first_action)
        .expect_err("direct run_action with zero divisor must return Err");
    assert!(
        err.contains("division by zero"),
        "expected division-by-zero error, got: {err}"
    );
    assert_eq!(direct.field_value("n"), Ok(Value::Int(11)));
    assert_eq!(direct.field_value("seen"), Ok(Value::Int(11)));
    assert_eq!(direct.field_value("result"), Ok(Value::Int(42)));

    assert!(
        direct.run_action(second_action).is_ok(),
        "second button action must succeed directly"
    );
    assert_eq!(direct.field_value("n"), Ok(Value::Int(16)));
    assert_eq!(direct.field_value("seen"), Ok(Value::Int(111)));
    assert_eq!(direct.field_value("result"), Ok(Value::Int(42)));
}

#[test]
fn shared_padding_binding_updates_both_axes_and_reports_range_error() {
    let src = r#"
        component ReactivePadding {
            state p: int = 4
            view {
                Column(padding: p).bg(#123456) {
                    Button("Grow", on_click: { p = 18 }).width(80).height(30)
                    Button("Bad", on_click: { p = 0 - 1 }).width(80).height(30)
                }
            }
        }
    "#;
    let analysis = analyze_source(src);
    assert!(analysis.diagnostics.is_empty());
    let mut live = live_from(analysis).expect("instantiate");
    let vp = Size {
        width: 560.0,
        height: 380.0,
    };

    let (dl1, buttons1) =
        build_frame(&mut live, vp, None, None, baseline_tests::fake_measure).expect("frame 1");
    let PaintCommand::FillRoundedRect { rect: col1, .. } = dl1.commands()[0] else {
        panic!("expected Column background rect");
    };
    let btn0_1 = buttons1[0].rect;
    let btn1_1 = buttons1[1].rect;
    assert_eq!((col1.width, col1.height), (88.0, 78.0));
    assert_eq!((btn0_1.x - col1.x, btn0_1.y - col1.y), (4.0, 4.0));
    assert_eq!(
        (
            col1.x + col1.width - (btn0_1.x + btn0_1.width),
            col1.y + col1.height - (btn1_1.y + btn1_1.height),
        ),
        (4.0, 4.0)
    );

    // Changing `p` updates both horizontal and vertical padding in the next frame.
    live.run_action(buttons1[0].action.expect("Grow action"))
        .expect("grow padding");
    let (dl2, buttons2) =
        build_frame(&mut live, vp, None, None, baseline_tests::fake_measure).expect("frame 2");
    let PaintCommand::FillRoundedRect { rect: col2, .. } = dl2.commands()[0] else {
        panic!("expected Column background rect");
    };
    let btn0_2 = buttons2[0].rect;
    let btn1_2 = buttons2[1].rect;
    assert_eq!((col2.width, col2.height), (116.0, 106.0));
    assert_eq!((btn0_2.x - col2.x, btn0_2.y - col2.y), (18.0, 18.0));
    assert_eq!(
        (
            col2.x + col2.width - (btn0_2.x + btn0_2.width),
            col2.y + col2.height - (btn1_2.y + btn1_2.height),
        ),
        (18.0, 18.0)
    );

    // Setting `p = 0 - 1` fails the frame naming `argument `padding``.
    live.run_action(buttons2[1].action.expect("Bad action"))
        .expect("set negative padding");
    let err = build_frame(&mut live, vp, None, None, baseline_tests::fake_measure)
        .expect_err("negative padding must fail frame build");
    assert!(
        err.contains("element `Column` argument `padding`"),
        "unexpected range error: {err}"
    );
}

#[test]
fn template_derived_charges_budget_while_field_read_alias_charges_nothing() {
    // `derived t: string = s` stays an alias and charges nothing beyond `s`.
    let alias_src = r#"
        component DerivedAlias {
            state s: string = "123456"
            derived t: string = s
            view { Text(t) }
        }
    "#;
    let alias_an = analyze_source(alias_src);
    assert!(alias_an.diagnostics.is_empty());
    let (alias_prog, alias_comp) = runnable_from(alias_an);
    let mut alias_live = LiveComponent::new_with_string_limits(alias_prog, alias_comp, 16, 6)
        .expect("alias fits within 6-byte retained budget");
    assert_eq!(alias_live.string_budget.retained(), 6);
    let Value::String(s_val) = alias_live.field_value("s").unwrap() else {
        panic!("expected string");
    };
    let Value::String(t_val) = alias_live.field_value("t").unwrap() else {
        panic!("expected string");
    };
    assert_eq!(t_val.as_str(), "123456");
    assert!(s_val.ptr_eq(&t_val));

    // `derived t: string = "{s}"` builds a new budgeted string and charges the budget.
    let template_src = r#"
        component DerivedTemplate {
            state s: string = "123456"
            derived t: string = "{s}"
            view { Text(t) }
        }
    "#;
    let tpl_an = analyze_source(template_src);
    assert!(tpl_an.diagnostics.is_empty());
    let (tpl_prog, tpl_comp) = runnable_from(tpl_an);

    let err = LiveComponent::new_with_string_limits(Arc::clone(&tpl_prog), tpl_comp, 16, 6)
        .err()
        .expect("template copy must exceed 6-byte retained budget");
    assert!(err.contains("cumulative"), "{err}");

    let mut tpl_live = LiveComponent::new_with_string_limits(tpl_prog, tpl_comp, 16, 12)
        .expect("template copy fits within 12-byte retained budget");
    assert_eq!(tpl_live.string_budget.retained(), 12);
    let Value::String(s_val2) = tpl_live.field_value("s").unwrap() else {
        panic!("expected string");
    };
    let Value::String(t_val2) = tpl_live.field_value("t").unwrap() else {
        panic!("expected string");
    };
    assert_eq!(t_val2.as_str(), "123456");
    assert!(!s_val2.ptr_eq(&t_val2));
}

#[test]
fn bare_string_literal_enforces_single_string_budget_before_measurement() {
    let src = r#"component BareLiteralLimit { view { Column { Text("éé") } } }"#;
    let analysis = analyze_source(src);
    assert!(analysis.diagnostics.is_empty());
    let (prog, comp_id) = runnable_from(analysis);
    let mut live = LiveComponent::new_with_string_limits(prog, comp_id, 3, 1024)
        .expect("component has no retained strings at instantiation");

    let measure_called = Cell::new(false);
    let err = build_frame_with_text_budget(
        &mut live,
        Size {
            width: 400.0,
            height: 300.0,
        },
        None,
        None,
        1024,
        |text, size, weight, max_width| {
            measure_called.set(true);
            baseline_tests::fake_measure(text, size, weight, max_width)
        },
    )
    .expect_err("4-byte bare literal must fail 3-byte single-string limit");
    assert_eq!(
        err,
        "interpolated string exceeded maximum byte budget (3 bytes)"
    );
    assert!(
        !measure_called.get(),
        "measurer must not be called when bare literal exceeds single-string budget"
    );
}

// ---------------------------------------------------------------------------
// RFC 0004: comparison, logical and unary operators
// ---------------------------------------------------------------------------

/// Build a component from `derived` or `state` lines and return its live instance.
fn live_with_fields(fields: &str) -> Result<LiveComponent, String> {
    let src = format!("component Ops {{ {fields} view {{ Text(\"x\") }} }}");
    let analysis = analyze_source(&src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{fields}: {:?}",
        analysis.diagnostics
    );
    live_from(analysis)
}

fn evaluates_to(expr: &str, expected: Value) {
    let mut live = live_with_fields(&format!("derived d = {expr}"))
        .unwrap_or_else(|err| panic!("`{expr}` failed to instantiate: {err}"));
    assert_eq!(live.field_value("d"), Ok(expected), "{expr}");
}

#[test]
fn comparisons_over_ints_floats_and_mixed_operands_follow_the_rfc() {
    for (expr, expected) in [
        // Two ints compare exactly as i64, even where f64 could not tell them apart.
        ("1 < 2", true),
        ("2 < 2", false),
        ("2 <= 2", true),
        ("3 > 2", true),
        ("2 >= 3", false),
        ("2 == 2", true),
        ("2 != 2", false),
        ("-1 < 0", true),
        ("9007199254740993 == 9007199254740992", false),
        ("9007199254740993 > 9007199254740992", true),
        ("9223372036854775807 > 9223372036854775806", true),
        // Two floats.
        ("1.5 < 2.5", true),
        ("2.5 <= 2.5", true),
        ("0.1 + 0.2 == 0.3", false),
        ("0.1 + 0.2 > 0.3", true),
        // Negative zero equals zero.
        ("0.0 == -0.0", true),
        ("-0.0 < 0.0", false),
        ("-0.0 >= 0.0", true),
        ("0.0 != -0.0", false),
        // Mixed operands promote the int with `as f64`, in either order.
        ("1 < 1.5", true),
        ("1.5 > 1", true),
        ("2 == 2.0", true),
        ("2.0 != 2", false),
        ("3 >= 3.5", false),
        // Above 2^53 the promotion rounds, as the RFC documents.
        ("9007199254740993 == 9007199254740992.0", true),
        ("9007199254740992.0 == 9007199254740993", true),
        ("9223372036854775807 == 9223372036854775808.0", true),
        ("9007199254740993 > 9007199254740992.0", false),
    ] {
        evaluates_to(expr, Value::Bool(expected));
    }
}

#[test]
fn string_and_bool_equality_compare_by_value() {
    for (expr, expected) in [
        ("\"a\" == \"a\"", true),
        ("\"a\" == \"b\"", false),
        ("\"a\" != \"b\"", true),
        ("\"\" == \"\"", true),
        ("\"a\" == \"A\"", false),
        // Interpolated strings compare by their produced text.
        ("\"n={n}\" == \"n=7\"", true),
        ("\"n={n}\" != \"n=8\"", true),
        ("label == \"hi\"", true),
        // Exact UTF-8 bytes: precomposed and decomposed forms are different strings.
        ("\"\u{e9}\" == \"e\u{301}\"", false),
        ("\"\u{e9}\" == \"\u{e9}\"", true),
        ("true == true", true),
        ("true == false", false),
        ("true != false", true),
        ("flag == !flag", false),
        ("(1 < 2) == (3 < 4)", true),
    ] {
        let mut live = live_with_fields(&format!(
            "state n = 7 state label = \"hi\" state flag = true derived d = {expr}"
        ))
        .unwrap();
        assert_eq!(live.field_value("d"), Ok(Value::Bool(expected)), "{expr}");
    }
}

#[test]
fn logical_operators_short_circuit_and_skipped_operands_cannot_fail() {
    // `1 / z` fails at run time because `z` is zero, but only when it is evaluated.
    for (expr, expected) in [
        ("false && 1 / z == 0", false),
        ("true || 1 / z == 0", true),
        ("false && true && 1 / z == 0", false),
        ("true || false || 1 / z == 0", true),
        ("(false && 1 / z == 0) || true", true),
        ("!(false && 1 / z == 0)", true),
        ("false && (1 / z == 0 || 1 / z == 1)", false),
    ] {
        let mut live = live_with_fields(&format!("state z = 0 derived d = {expr}"))
            .unwrap_or_else(|err| panic!("`{expr}` failed to instantiate: {err}"));
        assert_eq!(live.field_value("d"), Ok(Value::Bool(expected)), "{expr}");
    }

    // The operand is evaluated when the left side does not decide the result.
    for expr in [
        "true && 1 / z == 0",
        "false || 1 / z == 0",
        // Operands evaluate left to right, so a failing left operand is reached first.
        "1 / z == 0 && false",
        "1 / z == 0 || true",
    ] {
        let err = live_with_fields(&format!("state z = 0 derived d = {expr}"))
            .err()
            .unwrap_or_else(|| panic!("`{expr}` must fail"));
        assert!(err.contains("division by zero"), "{expr}: {err}");
    }

    // Short-circuiting also applies to state initializers and to actions.
    let mut live = live_with_fields(
        "state z = 0 state ok: bool = false && 1 / z == 0 state hit: bool = false",
    )
    .unwrap();
    assert_eq!(live.field_value("ok"), Ok(Value::Bool(false)));
    assert_eq!(live.field_value("hit"), Ok(Value::Bool(false)));
}

#[test]
fn short_circuit_in_a_button_action_skips_the_failing_operand() {
    let src = r#"
        component Guard {
            state z: int = 0
            state out: bool = true
            view {
                Column {
                    Button("skip", on_click: { out = z != 0 && 1 / z == 1 })
                    Button("fail", on_click: { out = z == 0 && 1 / z == 1 })
                }
            }
        }
    "#;
    let analysis = analyze_source(src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();
    let skip = live.component().actions()[0].id();
    let fail = live.component().actions()[1].id();
    live.run_action(skip).unwrap();
    assert_eq!(live.field_value("out"), Ok(Value::Bool(false)));
    assert!(live.run_action(fail).is_err());
    assert_eq!(live.field_value("out"), Ok(Value::Bool(false)));
}

#[test]
fn negation_saturates_integers_and_negative_zero_displays_as_minus_zero() {
    evaluates_to("-5", Value::Int(-5));
    evaluates_to("- -5", Value::Int(5));
    evaluates_to("-(2 - 7)", Value::Int(5));
    evaluates_to("-2.5", Value::Float(-2.5));
    evaluates_to("-(-2.5)", Value::Float(2.5));
    evaluates_to("-(1 + 2) * 3", Value::Int(-9));
    evaluates_to("!true", Value::Bool(false));
    evaluates_to("!!true", Value::Bool(true));
    evaluates_to("!(1 > 2)", Value::Bool(true));
    // The most negative integer saturates to the largest one, as in the other integer operators.
    evaluates_to(
        "-(-9223372036854775807 - 1)",
        Value::Int(9_223_372_036_854_775_807),
    );
    evaluates_to(
        "-9223372036854775807",
        Value::Int(-9_223_372_036_854_775_807),
    );
    let mut live = live_with_fields("state m = -9223372036854775807 - 1 derived neg = -m").unwrap();
    assert_eq!(live.field_value("m"), Ok(Value::Int(i64::MIN)));
    assert_eq!(live.field_value("neg"), Ok(Value::Int(i64::MAX)));

    // Float negation flips the sign; the negation of `0.0` is negative zero shown as `-0`.
    let mut live =
        live_with_fields("state zero = 0.0 derived nz = -zero derived shown = \"{nz}\"").unwrap();
    match live.field_value("nz") {
        Ok(Value::Float(v)) => assert!(v == 0.0 && v.is_sign_negative()),
        other => panic!("expected a float, got {other:?}"),
    }
    assert_eq!(live.field_value("shown"), Ok(Value::String("-0".into())));
    assert_eq!(live.field_value("zero"), Ok(Value::Float(0.0)));
}

#[test]
fn derived_conjunction_updates_when_the_second_operand_changes_after_the_first() {
    let src = r#"
        component Gate {
            state flag: bool = false
            state x: int = 0
            derived hit: bool = flag && x > 3
            derived either: bool = flag || x > 3
            view {
                Column {
                    Text(hit)
                    Button("flag", on_click: { flag = true })
                    Button("unflag", on_click: { flag = false })
                    Button("big", on_click: { x = 5 })
                    Button("small", on_click: { x = 1 })
                }
            }
        }
    "#;
    let analysis = analyze_source(src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();
    let ids: Vec<_> = live.component().actions().iter().map(|a| a.id()).collect();
    let (flag_on, flag_off, big, small) = (ids[0], ids[1], ids[2], ids[3]);
    let check = |live: &mut LiveComponent, hit: bool, either: bool, step: &str| {
        assert_eq!(live.field_value("hit"), Ok(Value::Bool(hit)), "{step}");
        assert_eq!(
            live.field_value("either"),
            Ok(Value::Bool(either)),
            "{step}"
        );
    };
    check(&mut live, false, false, "initial");
    // `x` becomes large while `flag` is still false: both stay false.
    live.run_action(big).unwrap();
    check(&mut live, false, true, "x = 5, flag false");
    // `flag` turns on afterwards: the conjunction now becomes true.
    live.run_action(flag_on).unwrap();
    check(&mut live, true, true, "flag set after x");
    live.run_action(small).unwrap();
    check(&mut live, false, true, "x = 1, flag true");
    // `x` changes after `flag` was already true: the conjunction follows it.
    live.run_action(big).unwrap();
    check(&mut live, true, true, "x = 5 after flag");
    live.run_action(flag_off).unwrap();
    check(&mut live, false, true, "flag cleared");
    live.run_action(small).unwrap();
    check(&mut live, false, false, "both cleared");
    // Starting from a false `flag` with a small `x`, flag first and x second.
    live.run_action(flag_on).unwrap();
    check(&mut live, false, true, "flag first");
    live.run_action(big).unwrap();
    check(&mut live, true, true, "x second");
}

#[test]
fn bool_results_display_as_true_and_false_in_text() {
    let src = r#"
        component Shown {
            state count: int = 2
            view {
                Column {
                    Text(count > 3)
                    Text("big: {big}")
                    Button("+2", on_click: { count = count + 2 })
                }
            }
            derived big: bool = count > 3
        }
    "#;
    let analysis = analyze_source(src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();
    let root = live.component().view_roots()[0];
    let children = live
        .component()
        .node(root)
        .as_element()
        .unwrap()
        .children()
        .to_vec();
    let labels: Vec<_> = children[..2]
        .iter()
        .map(|id| {
            live.component()
                .node(*id)
                .as_element()
                .unwrap()
                .label()
                .unwrap()
                .clone()
        })
        .collect();
    let shown = |live: &mut LiveComponent, label: &_| {
        live.eval(label)
            .expect("label evaluates")
            .into_arc_str()
            .to_string()
    };
    assert_eq!(shown(&mut live, &labels[0]), "false");
    assert_eq!(shown(&mut live, &labels[1]), "big: false");
    let action = live.component().actions()[0].id();
    live.run_action(action).unwrap();
    assert_eq!(shown(&mut live, &labels[0]), "true");
    assert_eq!(shown(&mut live, &labels[1]), "big: true");
}

#[test]
fn skipped_operand_naming_an_errored_field_keeps_the_guarded_value_until_the_guard_opens() {
    let src = r#"
        component Guarded {
            state z: int = 1
            state gate: bool = false
            derived bad: bool = 10 / z > 1
            derived d: bool = gate && bad
            view {
                Column {
                    Text(d)
                    Button("zero", on_click: { z = 0 })
                    Button("open", on_click: { gate = true })
                }
            }
        }
    "#;
    let analysis = analyze_source(src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();
    let ids: Vec<_> = live.component().actions().iter().map(|a| a.id()).collect();
    let frame = |live: &mut LiveComponent| {
        build_frame(
            live,
            Size {
                width: 400.0,
                height: 300.0,
            },
            None,
            None,
            dummy_measure,
        )
    };
    assert_eq!(live.field_value("d"), Ok(Value::Bool(false)));

    // `bad` now holds a division-by-zero error, but `d` does not evaluate it.
    live.run_action(ids[0]).unwrap();
    assert!(live.field_value("bad").is_err());
    assert_eq!(live.field_value("d"), Ok(Value::Bool(false)));
    let (list, _) = frame(&mut live).expect("a frame that shows only `d` builds");
    let texts: Vec<String> = list
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, .. } => Some(text.as_ref().to_owned()),
            _ => None,
        })
        .collect();
    assert!(texts.contains(&"false".to_owned()), "{texts:?}");

    // Once the guard opens, `d` reads the failing field and fails with it.
    live.run_action(ids[1]).unwrap();
    let err = live
        .field_value("d")
        .expect_err("d must fail once gate opens");
    assert!(err.contains("division by zero"), "{err}");
    assert!(frame(&mut live).is_err());
}

#[test]
fn guarded_chain_beyond_the_dynamic_depth_limit_activates_without_a_depth_error() {
    // 300 guarded fields: `d0 = gate`, `d_i = gate && d_{i-1}`. Flipping `gate` makes every field
    // active at once, which must be pulled iteratively.
    let links = 300;
    let mut fields = String::from("state gate: bool = false derived d0: bool = gate ");
    for i in 1..links {
        fields.push_str(&format!("derived d{i}: bool = gate && d{} ", i - 1));
    }
    let src = format!(
        "component Chain {{ {fields} view {{ Column {{ Text(d{last}) Button(\"open\", on_click: {{ gate = true }}) Button(\"close\", on_click: {{ gate = false }}) }} }} }}",
        last = links - 1
    );
    let analysis = analyze_source(&src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();
    let ids: Vec<_> = live.component().actions().iter().map(|a| a.id()).collect();
    let last = format!("d{}", links - 1);
    assert_eq!(live.field_value(&last), Ok(Value::Bool(false)));
    live.run_action(ids[0]).unwrap();
    assert_eq!(live.field_value(&last), Ok(Value::Bool(true)));
    assert_eq!(live.field_value("d0"), Ok(Value::Bool(true)));
    live.run_action(ids[1]).unwrap();
    assert_eq!(live.field_value(&last), Ok(Value::Bool(false)));
    live.run_action(ids[0]).unwrap();
    assert_eq!(live.field_value(&last), Ok(Value::Bool(true)));
}

#[test]
fn closed_guard_leaves_a_skipped_field_stale_until_its_own_recomputation_precleans_it() {
    let src = r#"
        component Guarded {
            state tick: int = 0
            state n: int = 1
            derived bad: bool = n > 1
            derived out: bool = (tick < 0) && bad
            view {
                Column {
                    Text(out)
                    Button("input", on_click: { n = 2 })
                    Button("tick", on_click: { tick = 1 })
                }
            }
        }
    "#;
    let analysis = analyze_source(src);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let mut live = live_from(analysis).unwrap();
    let ids: Vec<_> = live.component().actions().iter().map(|a| a.id()).collect();
    let bad_runs = |live: &LiveComponent| live.memo_recompute_counts["bad"].load(Ordering::Relaxed);
    assert_eq!(live.field_value("out"), Ok(Value::Bool(false)));
    let initial = bad_runs(&live);

    // `bad`'s input changes, but `out` last read only `tick`, so its read stays clean.
    live.run_action(ids[0]).unwrap();
    assert_eq!(live.field_value("out"), Ok(Value::Bool(false)));
    assert_eq!(
        bad_runs(&live),
        initial,
        "a clean read must leave `bad` stale"
    );

    // `tick` changes, so `out` recomputes and first brings `bad` up to date.
    live.run_action(ids[1]).unwrap();
    assert_eq!(live.field_value("out"), Ok(Value::Bool(false)));
    assert_eq!(
        bad_runs(&live),
        initial + 1,
        "the recomputation of `out` precleans `bad` once"
    );
}
