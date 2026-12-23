//! RFC 0008 WP3a/WP3b engine tests: `Value::Theme` identity and switching, active themes,
//! token references and defaults, nested/slot theme scoping, `max_width` reflow, theme-driven
//! branches, button states, window background via `present_frame`, and theme hot reload.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use weft_compiler::program::NodeLength;
use weft_compiler::{
    analyze_entry, analyze_source, Border, MemoryResolver, StyleColor, StyleNumber, ThemeToken,
    ThemeValues,
};
use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};
use weft_syntax::Rgba8;

use crate::baseline_tests::fake_measure;
use crate::coordinator::{drive_window_redraw, FrameCoordinator, RedrawHost, RenderStepOutcome};
use crate::frame::{build_frame, prepare_frame, ResolvedBorder, DEFAULT_MAX_FRAME_TEXT_BYTES};
use crate::input::{FakeTextQuery, TextQuery};
use crate::live::{InstanceId, LiveComponent};
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{StringMemoryBudget, ThemeIdentity, Value};

fn measure(label: &str, size: f32, _: FontWeight, _: Option<f32>) -> Size {
    Size {
        width: (label.len().max(1)) as f32 * size * 0.5,
        height: size * 1.25,
    }
}

fn viewport() -> Size {
    Size {
        width: 800.0,
        height: 600.0,
    }
}

fn live_source(src: &str) -> Result<LiveComponent, String> {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    let comp = program.runnable_component().expect("runnable component");
    LiveComponent::instantiate(
        program,
        comp,
        StringMemoryBudget::new(1 << 20, 4 << 20),
        HashMap::new(),
    )
}

fn live_graph(files: &[(&str, &str)]) -> Result<LiveComponent, String> {
    let resolver = MemoryResolver {
        files: files
            .iter()
            .map(|(p, s)| (PathBuf::from(p), (*s).to_string()))
            .collect(),
    };
    let analysis = analyze_entry(&resolver, Path::new(files[0].0)).expect("analyze entry");
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    let comp = program.runnable_component().expect("runnable component");
    LiveComponent::instantiate(
        program,
        comp,
        StringMemoryBudget::new(1 << 20, 4 << 20),
        HashMap::new(),
    )
}

#[test]
fn theme_state_compares_by_defining_file_and_name_and_switches_in_action() {
    let mut live = live_graph(&[
        (
            "app.wf",
            concat!(
                "import \"./other.wf\" { dark_other, shared }\n",
                "import \"./panel.wf\" { Panel }\n",
                "theme dark { text: #111111 }\n",
                "context fallback: theme = shared\n",
                "component App {\n",
                "    state current: theme = dark\n",
                "    inject fallback\n",
                "    derived is_local_dark = current == dark\n",
                "    derived is_other_dark = current == dark_other\n",
                "    derived is_shared = current == shared\n",
                "    derived neq_other = current != dark_other\n",
                "    derived ctx_matches = fallback == shared\n",
                "    view {\n",
                "        Column {\n",
                "            Text(\"{is_local_dark} {is_other_dark} {is_shared} {neq_other} {ctx_matches}\")\n",
                "            Panel(skin: current)\n",
                "            Button(\"to_other\", on_click: { current = dark_other })\n",
                "            Button(\"to_shared\", on_click: { current = shared })\n",
                "        }\n",
                "    }\n",
                "}\n",
            ),
        ),
        (
            "other.wf",
            concat!(
                "pub theme dark_other { text: #222222 }\n",
                "pub theme shared { text: #333333 }\n",
            ),
        ),
        (
            "panel.wf",
            concat!(
                "import \"./other.wf\" { shared }\n",
                "theme dark { text: #444444 }\n",
                "pub component Panel {\n",
                "    prop skin: theme\n",
                "    derived same_as_panel_dark = skin == dark\n",
                "    derived same_as_shared = skin == shared\n",
                "    view { Text(\"{same_as_panel_dark}:{same_as_shared}\") }\n",
                "}\n",
            ),
        ),
    ])
    .expect("instantiate app");

    // Initial state: local `app.wf::dark`. Takes zero string and cell budget.
    assert_eq!(live.string_budget.retained(), 0);
    assert_eq!(live.string_budget.generation.retained_cells(), 0);
    assert_eq!(
        live.field_value("current"),
        Ok(Value::Theme(ThemeIdentity {
            file: Some(Arc::from(Path::new("app.wf"))),
            name: Arc::from("dark"),
        }))
    );
    assert_eq!(live.field_value("is_local_dark"), Ok(Value::Bool(true)));
    assert_eq!(live.field_value("is_other_dark"), Ok(Value::Bool(false)));
    assert_eq!(live.field_value("is_shared"), Ok(Value::Bool(false)));
    assert_eq!(live.field_value("neq_other"), Ok(Value::Bool(true)));
    assert_eq!(live.field_value("ctx_matches"), Ok(Value::Bool(true)));

    // Render frame 1: `app.wf::dark` != `panel.wf::dark` (same name, different defining files!).
    let frame1 = prepare_frame(&mut live, viewport(), DEFAULT_MAX_FRAME_TEXT_BYTES, measure)
        .expect("prepare frame 1");
    let panel_text1 = frame1
        .node_at(&[0, 1])
        .expect("Panel Text")
        .label_text()
        .expect("label");
    assert_eq!(panel_text1, "false:false");
    live.commit_preparation();

    // Switch to `other.wf::dark_other` via action 0.
    let to_other = live.component().actions()[0].id();
    live.run_action(to_other).expect("switch to dark_other");
    assert_eq!(
        live.field_value("current"),
        Ok(Value::Theme(ThemeIdentity {
            file: Some(Arc::from(Path::new("other.wf"))),
            name: Arc::from("dark_other"),
        }))
    );
    assert_eq!(live.field_value("is_local_dark"), Ok(Value::Bool(false)));
    assert_eq!(live.field_value("is_other_dark"), Ok(Value::Bool(true)));
    assert_eq!(live.field_value("neq_other"), Ok(Value::Bool(false)));

    // Switch to `other.wf::shared` via action 1: now matches `panel.wf`'s imported `shared`!
    let to_shared = live.component().actions()[1].id();
    live.run_action(to_shared).expect("switch to shared");
    assert_eq!(live.field_value("is_shared"), Ok(Value::Bool(true)));
    let frame2 = prepare_frame(&mut live, viewport(), DEFAULT_MAX_FRAME_TEXT_BYTES, measure)
        .expect("prepare frame 2");
    let panel_text2 = frame2
        .node_at(&[0, 1])
        .expect("Panel Text")
        .label_text()
        .expect("label");
    assert_eq!(panel_text2, "false:true");
    live.commit_preparation();

    // Theme values carry zero cell charge.
    assert_eq!(live.string_budget.generation.retained_cells(), 0);
}

#[test]
fn root_component_with_required_theme_prop_fails_before_first_frame() {
    let err = match live_source(
        "component App {\n    prop skin: theme\n    view { Text(\"hi\") }\n}\n",
    ) {
        Ok(_) => panic!("required theme prop on root must fail instantiation"),
        Err(err) => err,
    };
    assert!(
        err.contains("requires prop `skin`"),
        "unexpected error: {err}"
    );
}

#[test]
fn token_references_render_with_builtin_values_and_preserve_unresolved_style() {
    let mut live = live_source(concat!(
        "style card {\n",
        "    bg: theme.surface\n",
        "    padding: theme.button_padding\n",
        "    radius: theme.button_radius\n",
        "    border: (theme.gap, theme.border)\n",
        "    min_width: theme.gap\n",
        "}\n",
        "component App {\n",
        "    view {\n",
        "        Column.use(card) {\n",
        "            Text(\"hello\").color(theme.accent).size(theme.font_size)\n",
        "            Button(\"go\").bg(theme.danger).hover_bg(theme.button_hover_bg)\n",
        "        }\n",
        "    }\n",
        "}\n",
    ))
    .expect("instantiate app");

    // 1. `PreparedNode::style()` sees resolved built-in literals, while `unresolved_style()`
    //    preserves the raw token references for WP3b's `--explain`.
    let frame = prepare_frame(&mut live, viewport(), DEFAULT_MAX_FRAME_TEXT_BYTES, measure)
        .expect("prepare frame");

    let col = frame.node_at(&[0]).expect("Column");
    assert_eq!(col.style().bg(), Some(ThemeValues::BUILTIN.surface.into()));
    assert_eq!(col.padding(), (8.0, 8.0));
    assert_eq!(col.style().radius(), Some(0.0));
    assert_eq!(
        col.style().border(),
        Some(ResolvedBorder {
            width: 10.0,
            color: ThemeValues::BUILTIN.border,
        })
    );
    assert_eq!(col.min_width(), Some(10.0));
    assert_eq!(
        col.unresolved_style().bg(),
        Some(StyleColor::Token(ThemeToken::Surface).into())
    );
    assert_eq!(
        col.unresolved_style().padding_x(),
        Some(NodeLength::Token(ThemeToken::ButtonPadding))
    );
    assert_eq!(
        col.unresolved_style().radius(),
        Some(StyleNumber::Token(ThemeToken::ButtonRadius))
    );
    assert_eq!(
        col.unresolved_style().border(),
        Some(Border {
            width: StyleNumber::Token(ThemeToken::Gap),
            color: StyleColor::Token(ThemeToken::Border),
        })
    );
    assert_eq!(
        col.unresolved_style().min_width(),
        Some(StyleNumber::Token(ThemeToken::Gap))
    );

    let text = frame.node_at(&[0, 0]).expect("Text");
    assert_eq!(text.style().color(), Some(ThemeValues::BUILTIN.accent));
    assert_eq!(text.label_color(), Some(ThemeValues::BUILTIN.accent));
    assert_eq!(text.font_size(), Some(16.0));
    assert_eq!(
        text.unresolved_style().color(),
        Some(StyleColor::Token(ThemeToken::Accent))
    );
    assert_eq!(
        text.unresolved_style().size(),
        Some(NodeLength::Token(ThemeToken::FontSize))
    );

    let btn = frame.node_at(&[0, 1]).expect("Button");
    assert_eq!(btn.style().bg(), Some(ThemeValues::BUILTIN.danger.into()));
    assert_eq!(
        btn.style().hover_bg(),
        Some(ThemeValues::BUILTIN.button_hover_bg.into())
    );
    assert_eq!(btn.background(), Some(ThemeValues::BUILTIN.danger.into()));
    assert_eq!(
        btn.hover_background(),
        Some(ThemeValues::BUILTIN.button_hover_bg.into())
    );
    assert_eq!(
        btn.unresolved_style().bg(),
        Some(StyleColor::Token(ThemeToken::Danger).into())
    );
    assert_eq!(
        btn.unresolved_style().hover_bg(),
        Some(StyleColor::Token(ThemeToken::ButtonHoverBg).into())
    );
    live.commit_preparation();

    // 2. Paint path emits the built-in resolved colors and border width.
    let (dl, _) = build_frame(&mut live, viewport(), Some(0), None, measure).expect("build frame");
    let expected_surface = Color::from_rgba8(ThemeValues::BUILTIN.surface.0);
    let expected_border = Color::from_rgba8(ThemeValues::BUILTIN.border.0);
    let expected_accent = Color::from_rgba8(ThemeValues::BUILTIN.accent.0);
    let expected_hover = Color::from_rgba8(ThemeValues::BUILTIN.button_hover_bg.0);

    assert!(dl.commands().iter().any(|cmd| matches!(
        cmd,
        PaintCommand::FillRoundedRect { color, .. } if *color == expected_surface
    )));
    assert!(dl.commands().iter().any(|cmd| matches!(
        cmd,
        PaintCommand::StrokeRoundedRect { stroke_width, color, .. }
            if *stroke_width == 10.0 && *color == expected_border
    ) || matches!(
        cmd,
        PaintCommand::FillRoundedBorder { width, color, .. }
            if *width == 10.0 && *color == expected_border
    )));
    assert!(dl.commands().iter().any(|cmd| matches!(
        cmd,
        PaintCommand::DrawText { text, font_size, color, .. }
            if text.as_ref() == "hello" && *font_size == 16.0 && *color == expected_accent
    )));
    assert!(dl.commands().iter().any(|cmd| matches!(
        cmd,
        PaintCommand::FillRoundedRect { color, .. } if *color == expected_hover
    )));

    // 3. Single-buffer theme value has `file: None` and works identically.
    let mut single = live_source(concat!(
        "theme a { text: #111 }\n",
        "theme b { text: #222 }\n",
        "component App {\n",
        "    state cur = a\n",
        "    derived eq_a = cur == a\n",
        "    derived eq_b = cur == b\n",
        "    view { Button(\"{eq_a}:{eq_b}\", on_click: { cur = b }) }\n",
        "}\n",
    ))
    .expect("single-buffer app");
    assert_eq!(
        single.field_value("cur"),
        Ok(Value::Theme(ThemeIdentity {
            file: None,
            name: Arc::from("a"),
        }))
    );
    assert_eq!(single.field_value("eq_a"), Ok(Value::Bool(true)));
    assert_eq!(single.field_value("eq_b"), Ok(Value::Bool(false)));
    let act = single.component().actions()[0].id();
    single.run_action(act).expect("switch single-buffer theme");
    assert_eq!(single.field_value("eq_a"), Ok(Value::Bool(false)));
    assert_eq!(single.field_value("eq_b"), Ok(Value::Bool(true)));
}

struct ThemeRecordingHost {
    present_calls: usize,
    last_list: DisplayList,
    last_background: Option<Color>,
    status: FrameStatus,
}

impl ThemeRecordingHost {
    fn new() -> Self {
        Self {
            present_calls: 0,
            last_list: DisplayList::default(),
            last_background: None,
            status: FrameStatus::Rendered,
        }
    }
}

impl TextQuery for ThemeRecordingHost {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        FakeTextQuery.line_width(text, font_size, weight)
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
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

impl RedrawHost for ThemeRecordingHost {
    fn poll_device_health(&mut self) -> Result<bool, String> {
        Ok(false)
    }

    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size {
        fake_measure(text, font_size, weight, max_width)
    }

    fn present_frame(
        &mut self,
        display_list: &DisplayList,
        background: Color,
        _: f64,
    ) -> Result<FrameStatus, String> {
        self.present_calls += 1;
        self.last_list = display_list.clone();
        self.last_background = Some(background);
        Ok(self.status)
    }
}

fn revision_graph(files: &[(&str, &str)]) -> Revision {
    let resolver = MemoryResolver {
        files: files
            .iter()
            .map(|(p, s)| (PathBuf::from(p), (*s).to_string()))
            .collect(),
    };
    let analysis = analyze_entry(&resolver, Path::new(files[0].0)).expect("analyze entry");
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    Revision::new(PathBuf::from(files[0].0), program).expect("runnable component")
}

fn redraw_coord(coord: &mut FrameCoordinator, w: u32, h: u32) -> ThemeRecordingHost {
    let mut host = ThemeRecordingHost::new();
    let mut diag = Vec::new();
    let (outcome, _) = drive_window_redraw(coord, 1.0, w, h, &mut host, &mut diag);
    assert!(
        matches!(outcome, RenderStepOutcome::Continue { .. }),
        "unexpected redraw failure: {}",
        String::from_utf8_lossy(&diag)
    );
    assert!(
        diag.is_empty(),
        "unexpected diagnostics: {}",
        String::from_utf8_lossy(&diag)
    );
    host
}

fn click_point(coord: &mut FrameCoordinator, x: f32, y: f32) {
    coord.on_cursor_moved(f64::from(x), f64::from(y), 1.0);
    let mut diag = Vec::new();
    coord.on_mouse_pressed_at_scale(1.0, &mut FakeTextQuery, &mut diag);
    assert!(coord.on_mouse_released_at_scale(1.0, &mut diag));
    assert!(
        diag.is_empty(),
        "unexpected action error: {}",
        String::from_utf8_lossy(&diag)
    );
}

fn click_button(coord: &mut FrameCoordinator, button_idx: usize) {
    let rect = coord.hit_buttons[button_idx].rect;
    click_point(coord, rect.x + rect.width * 0.5, rect.y + rect.height * 0.5);
}

fn fill_for_rect(list: &DisplayList, target: Rect) -> Option<(Color, f32)> {
    list.commands().iter().find_map(|cmd| match *cmd {
        PaintCommand::FillRoundedRect {
            rect,
            radius,
            color,
        } if rect == target => Some((color, radius)),
        _ => None,
    })
}

fn draw_text_for_label(list: &DisplayList, label: &str) -> Option<(Rect, f32, f32, Color)> {
    list.commands().iter().find_map(|cmd| match cmd {
        PaintCommand::DrawText {
            rect,
            wrap_width,
            text,
            font_size,
            color,
            ..
        } if text.as_ref() == label => Some((*rect, *wrap_width, *font_size, *color)),
        _ => None,
    })
}

fn rgba(r: u8, g: u8, b: u8) -> Rgba8 {
    Rgba8([r, g, b, 255])
}

#[test]
fn theme_switch_updates_tokens_and_defaults_while_preserving_instances_and_scoped_child() {
    let src = concat!(
        "theme light {\n",
        "    window_bg: #f1f2f3\n",
        "    text: #111111\n",
        "    button_bg: #d0d1d2\n",
        "    button_hover_bg: #c0c1c2\n",
        "    button_pressed_bg: #b0b1b2\n",
        "    surface: #fafafa\n",
        "    accent: #0055ff\n",
        "    border: #cccccc\n",
        "    gap: 6\n",
        "    button_padding: 5\n",
        "    font_size: 14\n",
        "    button_radius: 3\n",
        "}\n",
        "theme dark {\n",
        "    window_bg: #101112\n",
        "    text: #eeeeee\n",
        "    button_bg: #303132\n",
        "    button_hover_bg: #404142\n",
        "    button_pressed_bg: #202122\n",
        "    surface: #222222\n",
        "    accent: #ff8800\n",
        "    border: #555555\n",
        "    gap: 22\n",
        "    button_padding: 15\n",
        "    font_size: 20\n",
        "    button_radius: 9\n",
        "}\n",
        "theme fixed {\n",
        "    text: #00aa44\n",
        "    button_bg: #123456\n",
        "    accent: #aa00aa\n",
        "    gap: 12\n",
        "    button_padding: 11\n",
        "    font_size: 18\n",
        "    button_radius: 7\n",
        "}\n",
        "component App {\n",
        "    state cur: theme = light\n",
        "    state mounts: int = 0\n",
        "    state unmounts: int = 0\n",
        "    theme = cur\n",
        "    view {\n",
        "        Column.bg(theme.surface).border(2, theme.border) {\n",
        "            InheritingChild(on_m: { mounts = mounts + 1 }, on_u: { unmounts = unmounts + 1 })\n",
        "            FixedChild(on_m: { mounts = mounts + 1 }, on_u: { unmounts = unmounts + 1 })\n",
        "            Button(\"Toggle\", on_click: { cur = dark })\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component InheritingChild {\n",
        "    prop on_m: action()\n",
        "    prop on_u: action()\n",
        "    state clicks: int = 0\n",
        "    on_mount { on_m() }\n",
        "    on_unmount { on_u() }\n",
        "    view {\n",
        "        Column.bg(theme.surface) {\n",
        "            Text(\"inh:{clicks}\")\n",
        "            Button(\"IncInh\", on_click: { clicks = clicks + 1 })\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component FixedChild {\n",
        "    prop on_m: action()\n",
        "    prop on_u: action()\n",
        "    state clicks: int = 0\n",
        "    theme = fixed\n",
        "    on_mount { on_m() }\n",
        "    on_unmount { on_u() }\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"fix:{clicks}\").color(theme.accent)\n",
        "            Button(\"IncFix\", on_click: { clicks = clicks + 1 })\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let mut coord = FrameCoordinator::new(live_source(src).expect("instantiate app"));

    // Frame 1: initial `light` theme.
    let host1 = redraw_coord(&mut coord, 800, 600);
    assert_eq!(
        host1.last_background,
        Some(Color::from_rgb8(0xf1, 0xf2, 0xf3))
    );
    assert_eq!(coord.component.live_instance_count(), 3);
    assert_eq!(coord.component.field_value("mounts"), Ok(Value::Int(2)));
    assert_eq!(coord.component.field_value("unmounts"), Ok(Value::Int(0)));

    // Mutate both children's internal states via clicks (button 0 = IncInh, 1 = IncFix, 2 = Toggle).
    let inh_owner_before = coord.hit_buttons[0].owner;
    let fix_owner_before = coord.hit_buttons[1].owner;
    click_button(&mut coord, 0);
    click_button(&mut coord, 1);
    coord.clear_pointer();
    let host_before = redraw_coord(&mut coord, 800, 600);
    assert_eq!(
        coord
            .component
            .instance_field_value(inh_owner_before, "clicks"),
        Ok(Value::Int(1))
    );
    assert_eq!(
        coord
            .component
            .instance_field_value(fix_owner_before, "clicks"),
        Ok(Value::Int(1))
    );

    // Inspect light-theme prepared nodes and painted geometry before switch.
    let frame_light = prepare_frame(
        &mut coord.component,
        viewport(),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare light frame");
    let root_col_light = frame_light.node_at(&[0]).expect("root Column");
    let inh_col_light = frame_light
        .node_at(&[0, 0])
        .expect("InheritingChild Column");
    let inh_txt_light = frame_light
        .node_at(&[0, 0, 0])
        .expect("InheritingChild Text");
    let inh_btn_light = frame_light
        .node_at(&[0, 0, 1])
        .expect("InheritingChild Button");
    let fix_col_light = frame_light.node_at(&[0, 1]).expect("FixedChild Column");
    let fix_txt_light = frame_light.node_at(&[0, 1, 0]).expect("FixedChild Text");
    let fix_btn_light = frame_light.node_at(&[0, 1, 1]).expect("FixedChild Button");

    assert_eq!(
        root_col_light.style().bg(),
        Some(rgba(0xfa, 0xfa, 0xfa).into())
    );
    assert_eq!(
        root_col_light.style().border(),
        Some(ResolvedBorder {
            width: 2.0,
            color: rgba(0xcc, 0xcc, 0xcc),
        })
    );
    assert_eq!(
        inh_col_light.style().bg(),
        Some(rgba(0xfa, 0xfa, 0xfa).into())
    );
    assert_eq!(inh_txt_light.label_color(), Some(rgba(0x11, 0x11, 0x11)));
    assert_eq!(inh_txt_light.font_size(), Some(14.0));
    assert_eq!(inh_btn_light.padding(), (5.0, 5.0));
    assert_eq!(inh_btn_light.radius(), 3.0);
    assert_eq!(
        inh_btn_light.background(),
        Some(rgba(0xd0, 0xd1, 0xd2).into())
    );
    let inh_gap_light = inh_btn_light.validated_rect().unwrap().y
        - (inh_txt_light.validated_rect().unwrap().y
            + inh_txt_light.validated_rect().unwrap().height);
    assert_eq!(inh_gap_light, 6.0);
    let root_gap_light = fix_col_light.validated_rect().unwrap().y
        - (inh_col_light.validated_rect().unwrap().y
            + inh_col_light.validated_rect().unwrap().height);
    assert_eq!(root_gap_light, 6.0);

    // FixedChild uses `fixed` before switch.
    assert_eq!(fix_txt_light.label_color(), Some(rgba(0xaa, 0x00, 0xaa)));
    assert_eq!(fix_txt_light.font_size(), Some(18.0));
    assert_eq!(fix_btn_light.padding(), (11.0, 11.0));
    assert_eq!(fix_btn_light.radius(), 7.0);
    assert_eq!(
        fix_btn_light.background(),
        Some(rgba(0x12, 0x34, 0x56).into())
    );
    let fix_gap_light = fix_btn_light.validated_rect().unwrap().y
        - (fix_txt_light.validated_rect().unwrap().y
            + fix_txt_light.validated_rect().unwrap().height);
    assert_eq!(fix_gap_light, 12.0);
    let _ = coord.component.commit_preparation();

    // Check paint commands before switch.
    assert_eq!(
        fill_for_rect(&host_before.last_list, coord.hit_buttons[0].rect),
        Some((Color::from_rgb8(0xd0, 0xd1, 0xd2), 3.0))
    );
    assert_eq!(
        fill_for_rect(&host_before.last_list, coord.hit_buttons[1].rect),
        Some((Color::from_rgb8(0x12, 0x34, 0x56), 7.0))
    );

    // Click Toggle (button 2) -> switches root `cur` from `light` to `dark`.
    click_button(&mut coord, 2);
    coord.clear_pointer();
    let host_after = redraw_coord(&mut coord, 800, 600);
    assert_eq!(
        host_after.last_background,
        Some(Color::from_rgb8(0x10, 0x11, 0x12))
    );

    // Every instance and its state survived, with no unmount or remount.
    assert_eq!(coord.component.live_instance_count(), 3);
    assert_eq!(coord.component.field_value("mounts"), Ok(Value::Int(2)));
    assert_eq!(coord.component.field_value("unmounts"), Ok(Value::Int(0)));
    assert_eq!(coord.hit_buttons[0].owner, inh_owner_before);
    assert_eq!(coord.hit_buttons[1].owner, fix_owner_before);
    assert_eq!(
        coord
            .component
            .instance_field_value(inh_owner_before, "clicks"),
        Ok(Value::Int(1))
    );
    assert_eq!(
        coord
            .component
            .instance_field_value(fix_owner_before, "clicks"),
        Ok(Value::Int(1))
    );

    // Inspect dark-theme prepared nodes after switch.
    let frame_dark = prepare_frame(
        &mut coord.component,
        viewport(),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        fake_measure,
    )
    .expect("prepare dark frame");
    let root_col_dark = frame_dark.node_at(&[0]).expect("root Column");
    let inh_col_dark = frame_dark.node_at(&[0, 0]).expect("InheritingChild Column");
    let inh_txt_dark = frame_dark
        .node_at(&[0, 0, 0])
        .expect("InheritingChild Text");
    let inh_btn_dark = frame_dark
        .node_at(&[0, 0, 1])
        .expect("InheritingChild Button");
    let fix_col_dark = frame_dark.node_at(&[0, 1]).expect("FixedChild Column");
    let fix_txt_dark = frame_dark.node_at(&[0, 1, 0]).expect("FixedChild Text");
    let fix_btn_dark = frame_dark.node_at(&[0, 1, 1]).expect("FixedChild Button");

    // Root and inheriting child switched all token-derived colors, gap, padding, font size, radius.
    assert_eq!(
        root_col_dark.style().bg(),
        Some(rgba(0x22, 0x22, 0x22).into())
    );
    assert_eq!(
        root_col_dark.style().border(),
        Some(ResolvedBorder {
            width: 2.0,
            color: rgba(0x55, 0x55, 0x55),
        })
    );
    assert_eq!(
        inh_col_dark.style().bg(),
        Some(rgba(0x22, 0x22, 0x22).into())
    );
    assert_eq!(inh_txt_dark.label_text(), Some("inh:1"));
    assert_eq!(inh_txt_dark.label_color(), Some(rgba(0xee, 0xee, 0xee)));
    assert_eq!(inh_txt_dark.font_size(), Some(20.0));
    assert_eq!(inh_btn_dark.padding(), (15.0, 15.0));
    assert_eq!(inh_btn_dark.radius(), 9.0);
    assert_eq!(inh_btn_dark.font_size(), Some(20.0));
    assert_eq!(inh_btn_dark.label_color(), Some(rgba(0xee, 0xee, 0xee)));
    assert_eq!(
        inh_btn_dark.background(),
        Some(rgba(0x30, 0x31, 0x32).into())
    );
    let inh_gap_dark = inh_btn_dark.validated_rect().unwrap().y
        - (inh_txt_dark.validated_rect().unwrap().y
            + inh_txt_dark.validated_rect().unwrap().height);
    assert_eq!(inh_gap_dark, 22.0);
    let root_gap_dark = fix_col_dark.validated_rect().unwrap().y
        - (inh_col_dark.validated_rect().unwrap().y
            + inh_col_dark.validated_rect().unwrap().height);
    assert_eq!(root_gap_dark, 22.0);

    // FixedChild kept every one of its own `fixed` token values and its state.
    assert_eq!(fix_txt_dark.label_text(), Some("fix:1"));
    assert_eq!(fix_txt_dark.label_color(), Some(rgba(0xaa, 0x00, 0xaa)));
    assert_eq!(fix_txt_dark.font_size(), Some(18.0));
    assert_eq!(fix_btn_dark.padding(), (11.0, 11.0));
    assert_eq!(fix_btn_dark.radius(), 7.0);
    assert_eq!(
        fix_btn_dark.background(),
        Some(rgba(0x12, 0x34, 0x56).into())
    );
    let fix_gap_dark = fix_btn_dark.validated_rect().unwrap().y
        - (fix_txt_dark.validated_rect().unwrap().y
            + fix_txt_dark.validated_rect().unwrap().height);
    assert_eq!(fix_gap_dark, 12.0);
    let _ = coord.component.commit_preparation();

    // Paint commands after switch confirm both button radius/bg and text color/font size changed.
    assert_eq!(
        fill_for_rect(&host_after.last_list, coord.hit_buttons[0].rect),
        Some((Color::from_rgb8(0x30, 0x31, 0x32), 9.0))
    );
    assert_eq!(
        fill_for_rect(&host_after.last_list, coord.hit_buttons[1].rect),
        Some((Color::from_rgb8(0x12, 0x34, 0x56), 7.0))
    );
    let (_, _, inh_size, inh_color) =
        draw_text_for_label(&host_after.last_list, "inh:1").expect("inh:1 DrawText");
    assert_eq!(inh_size, 20.0);
    assert_eq!(inh_color, Color::from_rgb8(0xee, 0xee, 0xee));
    let (_, _, fix_size, fix_color) =
        draw_text_for_label(&host_after.last_list, "fix:1").expect("fix:1 DrawText");
    assert_eq!(fix_size, 18.0);
    assert_eq!(fix_color, Color::from_rgb8(0xaa, 0x00, 0xaa));
}

#[test]
fn theme_switch_changing_max_width_updates_line_breaks_and_hit_areas() {
    let src = concat!(
        "theme wide { gap: 480 }\n",
        "theme narrow { gap: 50 }\n",
        "style wrapped { max_width: theme.gap }\n",
        "component App {\n",
        "    state cur: theme = wide\n",
        "    state hits: int = 0\n",
        "    theme = cur\n",
        "    view {\n",
        "        Column(gap: 10) {\n",
        "            Text(\"alpha beta gamma delta epsilon zeta\").use(wrapped)\n",
        "            Button(\"Switch\", on_click: { cur = narrow })\n",
        "            Button(\"Target\", on_click: { hits = hits + 1 })\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let mut coord = FrameCoordinator::new(live_source(src).expect("instantiate app"));

    // Frame 1 (`wide`): Text fits on one line (35 chars * 8px = 280px <= 480px).
    let host1 = redraw_coord(&mut coord, 600, 600);
    let (rect1, wrap1, _, _) =
        draw_text_for_label(&host1.last_list, "alpha beta gamma delta epsilon zeta")
            .expect("wide DrawText");
    assert_eq!(rect1.height, 20.0);
    assert!(wrap1 > 50.0, "expected single-line wrap width, got {wrap1}");
    let target_rect1 = coord.hit_buttons[1].rect;

    // Click Switch (button 0) -> `cur = narrow` (`max_width` becomes 50px).
    click_button(&mut coord, 0);
    let host2 = redraw_coord(&mut coord, 600, 600);
    let (rect2, wrap2, _, _) =
        draw_text_for_label(&host2.last_list, "alpha beta gamma delta epsilon zeta")
            .expect("narrow DrawText");
    assert!(
        rect2.height > rect1.height * 3.0,
        "expected wrapped multi-line height > {}, got {}",
        rect1.height * 3.0,
        rect2.height
    );
    assert_eq!(wrap2, 50.0);

    let target_rect2 = coord.hit_buttons[1].rect;
    assert!(
        target_rect2.y > target_rect1.y + target_rect1.height,
        "expected Target button to shift completely below its old hit rect: old_y={}..{}, new_y={}",
        target_rect1.y,
        target_rect1.y + target_rect1.height,
        target_rect2.y
    );

    // Clicking the old Target center no longer hits Target; clicking the new center does.
    click_point(
        &mut coord,
        target_rect1.x + target_rect1.width * 0.5,
        target_rect1.y + target_rect1.height * 0.5,
    );
    assert_eq!(coord.component.field_value("hits"), Ok(Value::Int(0)));
    click_point(
        &mut coord,
        target_rect2.x + target_rect2.width * 0.5,
        target_rect2.y + target_rect2.height * 0.5,
    );
    assert_eq!(coord.component.field_value("hits"), Ok(Value::Int(1)));
}

#[test]
fn theme_switch_updates_if_branch_and_disposes_only_removed_branch_instances() {
    let src = concat!(
        "theme light { text: #112233 }\n",
        "theme dark { text: #ddeeff }\n",
        "component App {\n",
        "    state cur: theme = light\n",
        "    state mounted: int = 0\n",
        "    state unmounted: int = 0\n",
        "    theme = cur\n",
        "    view {\n",
        "        Column {\n",
        "            Outside(on_m: { mounted = mounted + 1 }, on_u: { unmounted = unmounted + 1 })\n",
        "            if cur == light {\n",
        "                LightBranch(on_m: { mounted = mounted + 1 }, on_u: { unmounted = unmounted + 1 })\n",
        "            } else {\n",
        "                DarkBranch(on_m: { mounted = mounted + 1 }, on_u: { unmounted = unmounted + 1 })\n",
        "            }\n",
        "            Button(\"ToDark\", on_click: { cur = dark })\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Outside {\n",
        "    prop on_m: action()\n",
        "    prop on_u: action()\n",
        "    state n: int = 0\n",
        "    on_mount { on_m() }\n",
        "    on_unmount { on_u() }\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"outside:{n}\")\n",
        "            Button(\"Bump\", on_click: { n = n + 1 })\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component LightBranch {\n",
        "    prop on_m: action()\n",
        "    prop on_u: action()\n",
        "    on_mount { on_m() }\n",
        "    on_unmount { on_u() }\n",
        "    view {\n",
        "        Button(\"InLight\")\n",
        "    }\n",
        "}\n",
        "component DarkBranch {\n",
        "    prop on_m: action()\n",
        "    prop on_u: action()\n",
        "    on_mount { on_m() }\n",
        "    on_unmount { on_u() }\n",
        "    view {\n",
        "        Button(\"InDark\")\n",
        "    }\n",
        "}\n",
    );
    let mut coord = FrameCoordinator::new(live_source(src).expect("instantiate app"));
    let host1 = redraw_coord(&mut coord, 600, 400);
    assert!(draw_text_for_label(&host1.last_list, "InLight").is_some());
    assert!(draw_text_for_label(&host1.last_list, "InDark").is_none());
    assert_eq!(coord.component.live_instance_count(), 3);
    assert_eq!(coord.component.field_value("mounted"), Ok(Value::Int(2)));
    assert_eq!(coord.component.field_value("unmounted"), Ok(Value::Int(0)));

    let outside_id: InstanceId = coord.hit_buttons[0].owner;
    let light_branch_id: InstanceId = coord.hit_buttons[1].owner;
    // Increment Outside's state before the switch.
    click_button(&mut coord, 0);
    assert_eq!(
        coord.component.instance_field_value(outside_id, "n"),
        Ok(Value::Int(1))
    );

    // Click ToDark (button 2): switches both the active theme and the `if` branch in one frame.
    click_button(&mut coord, 2);
    let host2 = redraw_coord(&mut coord, 600, 400);

    assert!(draw_text_for_label(&host2.last_list, "InLight").is_none());
    let (_, _, _, dark_label_color) =
        draw_text_for_label(&host2.last_list, "InDark").expect("InDark in same frame");
    assert_eq!(dark_label_color, Color::from_rgb8(0xdd, 0xee, 0xff));
    let (_, _, _, outside_color) =
        draw_text_for_label(&host2.last_list, "outside:1").expect("outside:1 survived");
    assert_eq!(outside_color, Color::from_rgb8(0xdd, 0xee, 0xff));

    // Old branch instance is disposed, new branch instance is mounted, Outside survived intact.
    assert!(!coord.component.is_instance_alive(light_branch_id));
    assert!(coord.component.is_instance_alive(outside_id));
    assert_eq!(coord.hit_buttons[0].owner, outside_id);
    assert_ne!(coord.hit_buttons[1].owner, light_branch_id);
    assert_eq!(coord.component.live_instance_count(), 3);
    assert_eq!(coord.component.field_value("mounted"), Ok(Value::Int(3)));
    assert_eq!(coord.component.field_value("unmounted"), Ok(Value::Int(1)));
    assert_eq!(
        coord.component.instance_field_value(outside_id, "n"),
        Ok(Value::Int(1))
    );
}

#[test]
fn nested_theme_members_and_slot_content_follow_rendering_instance() {
    let mut live = live_graph(&[
        (
            "app.wf",
            concat!(
                "import \"./shells.wf\" { Outer, SlotInherit, SlotOwn, DynamicBox, ContextBox }\n",
                "theme root_t { text: #111111 surface: #101010 }\n",
                "theme private_t { text: #abcdef surface: #202020 }\n",
                "component App {\n",
                "    theme = root_t\n",
                "    view {\n",
                "        Column {\n",
                "            Text(\"root\")\n",
                "            Outer {\n",
                "                Text(\"default_slot\")\n",
                "                SlotInherit()\n",
                "                SlotOwn()\n",
                "                slot(footer) {\n",
                "                    Text(\"named_slot\")\n",
                "                }\n",
                "                slot(forwarded) {\n",
                "                    Text(\"forwarded_slot\")\n",
                "                }\n",
                "            }\n",
                "            DynamicBox(skin: private_t)\n",
                "            ContextBox()\n",
                "        }\n",
                "    }\n",
                "}\n",
            ),
        ),
        (
            "shells.wf",
            concat!(
                "theme outer_t { text: #222222 }\n",
                "theme inner_t { text: #333333 }\n",
                "theme slot_own_t { text: #444444 }\n",
                "pub component Outer {\n",
                "    theme = outer_t\n",
                "    view {\n",
                "        Column {\n",
                "            Text(\"outer_own\")\n",
                "            slot\n",
                "            slot(footer)\n",
                "            Inner {\n",
                "                slot(forwarded)\n",
                "            }\n",
                "        }\n",
                "    }\n",
                "}\n",
                "component Inner {\n",
                "    theme = inner_t\n",
                "    view {\n",
                "        Column {\n",
                "            Text(\"inner_own\")\n",
                "            slot\n",
                "        }\n",
                "    }\n",
                "}\n",
                "pub component SlotInherit {\n",
                "    view { Text(\"slot_child_inherit\") }\n",
                "}\n",
                "pub component SlotOwn {\n",
                "    theme = slot_own_t\n",
                "    view { Text(\"slot_child_own\") }\n",
                "}\n",
                "pub component DynamicBox {\n",
                "    prop skin: theme\n",
                "    theme = skin\n",
                "    view { Text(\"private_prop_theme\") }\n",
                "}\n",
                "context shared_skin: theme = inner_t\n",
                "pub component ContextBox {\n",
                "    inject shared_skin\n",
                "    theme = shared_skin\n",
                "    view { Text(\"context_theme\") }\n",
                "}\n",
            ),
        ),
    ])
    .expect("instantiate nested/slot graph");

    let frame = prepare_frame(&mut live, viewport(), DEFAULT_MAX_FRAME_TEXT_BYTES, measure)
        .expect("prepare frame");

    let id = |file: &str, name: &str| {
        Some(ThemeIdentity {
            file: Some(Arc::from(Path::new(file))),
            name: Arc::from(name),
        })
    };

    assert_eq!(frame.window_theme().cloned(), id("app.wf", "root_t"));
    // view[0].0 = Text("root") -> root_t
    let root_text = frame.node_at(&[0, 0]).expect("root Text");
    assert_eq!(root_text.theme().cloned(), id("app.wf", "root_t"));
    assert_eq!(root_text.label_color(), Some(rgba(0x11, 0x11, 0x11)));

    // view[0].1 = Outer's Column -> outer_t
    // view[0].1.0 = Text("outer_own") -> outer_t
    let outer_own = frame.node_at(&[0, 1, 0]).expect("outer_own");
    assert_eq!(outer_own.theme().cloned(), id("shells.wf", "outer_t"));
    assert_eq!(outer_own.label_color(), Some(rgba(0x22, 0x22, 0x22)));

    // view[0].1.1 = Text("default_slot") (lexical owner App, rendered by Outer) -> outer_t
    let def_slot = frame.node_at(&[0, 1, 1]).expect("default_slot");
    assert_eq!(def_slot.label_text(), Some("default_slot"));
    assert_eq!(def_slot.theme().cloned(), id("shells.wf", "outer_t"));
    assert_eq!(def_slot.label_color(), Some(rgba(0x22, 0x22, 0x22)));

    // view[0].1.2 = SlotInherit (created inside Outer's outlet) -> inherits Outer's outer_t
    let slot_inh = frame.node_at(&[0, 1, 2]).expect("slot_child_inherit");
    assert_eq!(slot_inh.label_text(), Some("slot_child_inherit"));
    assert_eq!(slot_inh.theme().cloned(), id("shells.wf", "outer_t"));
    assert_eq!(slot_inh.label_color(), Some(rgba(0x22, 0x22, 0x22)));

    // view[0].1.3 = SlotOwn (its own theme member overrides Outer) -> slot_own_t
    let slot_own = frame.node_at(&[0, 1, 3]).expect("slot_child_own");
    assert_eq!(slot_own.label_text(), Some("slot_child_own"));
    assert_eq!(slot_own.theme().cloned(), id("shells.wf", "slot_own_t"));
    assert_eq!(slot_own.label_color(), Some(rgba(0x44, 0x44, 0x44)));

    // view[0].1.4 = Text("named_slot") (rendered by Outer's footer outlet) -> outer_t
    let named_slot = frame.node_at(&[0, 1, 4]).expect("named_slot");
    assert_eq!(named_slot.label_text(), Some("named_slot"));
    assert_eq!(named_slot.theme().cloned(), id("shells.wf", "outer_t"));
    assert_eq!(named_slot.label_color(), Some(rgba(0x22, 0x22, 0x22)));

    // view[0].1.5.0 = Text("inner_own") -> inner_t
    let inner_own = frame.node_at(&[0, 1, 5, 0]).expect("inner_own");
    assert_eq!(inner_own.theme().cloned(), id("shells.wf", "inner_t"));
    assert_eq!(inner_own.label_color(), Some(rgba(0x33, 0x33, 0x33)));

    // view[0].1.5.1 = Text("forwarded_slot") (App -> Outer -> Inner) -> inner_t
    let fwd_slot = frame.node_at(&[0, 1, 5, 1]).expect("forwarded_slot");
    assert_eq!(fwd_slot.label_text(), Some("forwarded_slot"));
    assert_eq!(fwd_slot.theme().cloned(), id("shells.wf", "inner_t"));
    assert_eq!(fwd_slot.label_color(), Some(rgba(0x33, 0x33, 0x33)));

    // view[0].2 = DynamicBox receiving App's private theme via prop -> app.wf::private_t
    let dyn_box = frame.node_at(&[0, 2]).expect("private_prop_theme");
    assert_eq!(dyn_box.label_text(), Some("private_prop_theme"));
    assert_eq!(dyn_box.theme().cloned(), id("app.wf", "private_t"));
    assert_eq!(dyn_box.label_color(), Some(rgba(0xab, 0xcd, 0xef)));

    // view[0].3 = ContextBox setting `theme = shared_skin` from injected context -> shells.wf::inner_t
    let ctx_box = frame.node_at(&[0, 3]).expect("context_theme");
    assert_eq!(ctx_box.label_text(), Some("context_theme"));
    assert_eq!(ctx_box.theme().cloned(), id("shells.wf", "inner_t"));
    assert_eq!(ctx_box.label_color(), Some(rgba(0x33, 0x33, 0x33)));

    live.commit_preparation();
}

#[test]
fn button_backgrounds_cover_all_three_states_with_and_without_bg_and_hover_bg() {
    let mut live = live_source(concat!(
        "theme custom {\n",
        "    button_bg: #112233\n",
        "    button_hover_bg: #445566\n",
        "    button_pressed_bg: #778899\n",
        "    accent: #aa1122\n",
        "    danger: #bb3344\n",
        "}\n",
        "component App {\n",
        "    theme = custom\n",
        "    view {\n",
        "        Column {\n",
        "            Button(\"plain\")\n",
        "            Button(\"bg_only\").bg(theme.accent)\n",
        "            Button(\"hover_only\").hover_bg(theme.danger)\n",
        "            Button(\"both\").bg(theme.accent).hover_bg(theme.danger)\n",
        "        }\n",
        "    }\n",
        "}\n",
    ))
    .expect("instantiate buttons");

    let c_idle = Color::from_rgb8(0x11, 0x22, 0x33);
    let c_hover = Color::from_rgb8(0x44, 0x55, 0x66);
    let c_pressed = Color::from_rgb8(0x77, 0x88, 0x99);
    let c_bg = Color::from_rgb8(0xaa, 0x11, 0x22);
    let c_hbg = Color::from_rgb8(0xbb, 0x33, 0x44);

    // Check PreparedNode::background and hover_background.
    let prepared = prepare_frame(&mut live, viewport(), DEFAULT_MAX_FRAME_TEXT_BYTES, measure)
        .expect("prepare");
    let expected_prepared = [
        (rgba(0x11, 0x22, 0x33), rgba(0x44, 0x55, 0x66)),
        (rgba(0xaa, 0x11, 0x22), rgba(0xaa, 0x11, 0x22)),
        (rgba(0x11, 0x22, 0x33), rgba(0xbb, 0x33, 0x44)),
        (rgba(0xaa, 0x11, 0x22), rgba(0xbb, 0x33, 0x44)),
    ];
    for (idx, (exp_idle, exp_hover)) in expected_prepared.into_iter().enumerate() {
        let node = prepared.node_at(&[0, idx]).expect("button node");
        assert_eq!(node.background(), Some(exp_idle.into()));
        assert_eq!(node.hover_background(), Some(exp_hover.into()));
    }
    live.commit_preparation();

    // Check all three states via build_frame for each of the four button variants:
    // (not hovered, hovered not pressed, hovered while pressed).
    let expected_states = [
        (c_idle, c_hover, c_pressed), // plain
        (c_bg, c_bg, c_bg),           // bg_only
        (c_idle, c_hbg, c_hbg),       // hover_only
        (c_bg, c_hbg, c_hbg),         // both
    ];
    for (idx, (exp_idle, exp_hover, exp_pressed)) in expected_states.into_iter().enumerate() {
        let (dl_idle, btns) = build_frame(&mut live, viewport(), None, None, measure).unwrap();
        assert_eq!(
            fill_for_rect(&dl_idle, btns[idx].rect).map(|(c, _)| c),
            Some(exp_idle)
        );

        // Pressed while NOT hovered still paints the not-hovered background.
        let (dl_pressed_off, btns) =
            build_frame(&mut live, viewport(), None, Some(idx), measure).unwrap();
        assert_eq!(
            fill_for_rect(&dl_pressed_off, btns[idx].rect).map(|(c, _)| c),
            Some(exp_idle)
        );

        let (dl_hover, btns) =
            build_frame(&mut live, viewport(), Some(idx), None, measure).unwrap();
        assert_eq!(
            fill_for_rect(&dl_hover, btns[idx].rect).map(|(c, _)| c),
            Some(exp_hover)
        );

        let (dl_pressed, btns) =
            build_frame(&mut live, viewport(), Some(idx), Some(idx), measure).unwrap();
        assert_eq!(
            fill_for_rect(&dl_pressed, btns[idx].rect).map(|(c, _)| c),
            Some(exp_pressed)
        );
    }
}

#[test]
fn window_background_follows_root_active_theme_through_present_frame() {
    // 1. No theme member (including an empty rendered frame): present_frame receives built-in window_bg.
    let mut plain_coord = FrameCoordinator::new(
        live_source("component App { state show: bool = false view { if show { Text(\"x\") } } }")
            .expect("plain app"),
    );
    let plain_host = redraw_coord(&mut plain_coord, 400, 300);
    assert_eq!(plain_host.present_calls, 1);
    assert_eq!(
        plain_host.last_background,
        Some(Color::from_rgba8(ThemeValues::BUILTIN.window_bg.0))
    );

    // 2. Root theme switches between two themes; child's own theme does not override window_bg.
    let src = concat!(
        "theme light { window_bg: #f8fafc }\n",
        "theme dark { window_bg: #0f172a }\n",
        "theme child_only { window_bg: #ff00ff }\n",
        "component App {\n",
        "    state cur: theme = light\n",
        "    state fail: int = 1\n",
        "    derived ratio: int = 10 / fail\n",
        "    theme = cur\n",
        "    view {\n",
        "        Column {\n",
        "            Child()\n",
        "            Text(\"{ratio}\")\n",
        "            Button(\"Dark\", on_click: { cur = dark })\n",
        "            Button(\"Break\", on_click: { fail = 0 })\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Child {\n",
        "    theme = child_only\n",
        "    view { Text(\"child\") }\n",
        "}\n",
    );
    let mut coord = FrameCoordinator::new(live_source(src).expect("themed app"));
    let host1 = redraw_coord(&mut coord, 400, 300);
    assert_eq!(host1.present_calls, 1);
    assert_eq!(
        host1.last_background,
        Some(Color::from_rgb8(0xf8, 0xfa, 0xfc))
    );

    click_button(&mut coord, 0);
    let host2 = redraw_coord(&mut coord, 400, 300);
    assert_eq!(host2.present_calls, 1);
    assert_eq!(
        host2.last_background,
        Some(Color::from_rgb8(0x0f, 0x17, 0x2a))
    );

    // 3. A rejected reload keeps the current generation's background, not the candidate's.
    let failing_reload = revision_graph(&[(
        "app.wf",
        concat!(
            "theme broken { window_bg: #ff0000 }\n",
            "component App {\n",
            "    state z: int = 0\n",
            "    derived bad: int = 1 / z\n",
            "    theme = broken\n",
            "    view { Text(\"{bad}\") }\n",
            "}\n",
        ),
    )]);
    coord.accept_reload(ReloadUpdate::Ready(failing_reload));
    let mut host_reload_fail = ThemeRecordingHost::new();
    let mut reload_diag = Vec::new();
    let (reload_outcome, _) = drive_window_redraw(
        &mut coord,
        1.0,
        400,
        300,
        &mut host_reload_fail,
        &mut reload_diag,
    );
    assert!(matches!(reload_outcome, RenderStepOutcome::Continue { .. }));
    assert!(!reload_diag.is_empty());
    assert_eq!(host_reload_fail.present_calls, 1);
    assert_eq!(
        host_reload_fail.last_background,
        Some(Color::from_rgb8(0x0f, 0x17, 0x2a))
    );

    // 4. A failed frame does not call present_frame, preserving the presented frame's background.
    click_button(&mut coord, 1);
    let mut host3 = ThemeRecordingHost::new();
    let mut diag = Vec::new();
    let (outcome, _) = drive_window_redraw(&mut coord, 1.0, 400, 300, &mut host3, &mut diag);
    assert_eq!(
        outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert_eq!(host3.present_calls, 0);
    assert_eq!(host3.last_background, None);
    assert!(!diag.is_empty());
}

#[test]
fn theme_hot_reload_applies_token_edits_preserves_valid_state_and_resets_removed_theme() {
    let themes_v1 = concat!(
        "pub theme light {\n",
        "    window_bg: #f0f0f0\n",
        "    text: #111111\n",
        "    button_bg: #dddddd\n",
        "    button_radius: 2\n",
        "}\n",
        "pub theme dark {\n",
        "    window_bg: #101010\n",
        "    text: #eeeeee\n",
        "    button_bg: #333333\n",
        "    button_radius: 4\n",
        "}\n",
    );
    let app_v1 = concat!(
        "import \"./themes.wf\" { light, dark }\n",
        "component App {\n",
        "    state cur: theme = light\n",
        "    state count: int = 0\n",
        "    theme = cur\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"count:{count}\")\n",
        "            Button(\"UseDark\", on_click: { cur = dark count = count + 1 })\n",
        "            Child()\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Child {\n",
        "    state child_skin: theme = light\n",
        "    theme = child_skin\n",
        "    view { Button(\"ChildDark\", on_click: { child_skin = dark }) }\n",
        "}\n",
    );

    let mut coord = FrameCoordinator::from_revision(revision_graph(&[
        ("app.wf", app_v1),
        ("themes.wf", themes_v1),
    ]))
    .expect("from_revision");

    let h0 = redraw_coord(&mut coord, 500, 400);
    assert_eq!(h0.last_background, Some(Color::from_rgb8(0xf0, 0xf0, 0xf0)));

    // Switch both root and child states to `dark` and bump `count`.
    click_button(&mut coord, 0);
    click_button(&mut coord, 1);
    coord.clear_pointer();
    let h1 = redraw_coord(&mut coord, 500, 400);
    assert_eq!(h1.last_background, Some(Color::from_rgb8(0x10, 0x10, 0x10)));
    assert_eq!(coord.component.field_value("count"), Ok(Value::Int(1)));

    // 1. Edited token values in `dark` appear in the candidate's first frame while state survives.
    let themes_v2 = concat!(
        "pub theme dark {\n",
        "    window_bg: #1a2b3c\n",
        "    text: #abcdef\n",
        "    button_bg: #445566\n",
        "    button_radius: 12\n",
        "}\n",
        "pub theme light {\n",
        "    window_bg: #f0f0f0\n",
        "    text: #111111\n",
        "    button_bg: #dddddd\n",
        "    button_radius: 2\n",
        "}\n",
    );
    coord.accept_reload(ReloadUpdate::Ready(revision_graph(&[
        ("app.wf", app_v1),
        ("themes.wf", themes_v2),
    ])));
    let h2 = redraw_coord(&mut coord, 500, 400);
    assert_eq!(h2.last_background, Some(Color::from_rgb8(0x1a, 0x2b, 0x3c)));
    assert_eq!(coord.component.field_value("count"), Ok(Value::Int(1)));
    assert_eq!(
        coord.component.field_value("cur"),
        Ok(Value::Theme(ThemeIdentity {
            file: Some(Arc::from(Path::new("themes.wf"))),
            name: Arc::from("dark"),
        }))
    );
    let (_, _, _, text_color_v2) =
        draw_text_for_label(&h2.last_list, "count:1").expect("count:1 after token edit");
    assert_eq!(text_color_v2, Color::from_rgb8(0xab, 0xcd, 0xef));
    assert_eq!(
        fill_for_rect(&h2.last_list, coord.hit_buttons[0].rect),
        Some((Color::from_rgb8(0x44, 0x55, 0x66), 12.0))
    );
    assert_eq!(
        fill_for_rect(&h2.last_list, coord.hit_buttons[1].rect),
        Some((Color::from_rgb8(0x44, 0x55, 0x66), 12.0))
    );

    // 2. Unrelated edit preserves `theme` states (both root and child).
    let app_v3 = app_v1.replace("count:{count}", "items:{count}");
    coord.accept_reload(ReloadUpdate::Ready(revision_graph(&[
        ("app.wf", &app_v3),
        ("themes.wf", themes_v2),
    ])));
    let h3 = redraw_coord(&mut coord, 500, 400);
    assert_eq!(h3.last_background, Some(Color::from_rgb8(0x1a, 0x2b, 0x3c)));
    assert!(draw_text_for_label(&h3.last_list, "items:1").is_some());
    assert_eq!(
        coord.component.field_value("cur"),
        Ok(Value::Theme(ThemeIdentity {
            file: Some(Arc::from(Path::new("themes.wf"))),
            name: Arc::from("dark"),
        }))
    );
    let child_id = coord.hit_buttons[1].owner;
    assert_eq!(
        coord.component.instance_field_value(child_id, "child_skin"),
        Ok(Value::Theme(ThemeIdentity {
            file: Some(Arc::from(Path::new("themes.wf"))),
            name: Arc::from("dark"),
        }))
    );

    // 3. Removing `dark` resets both root and child `theme` states to their initializers (`light`),
    //    while `count` still migrates.
    let themes_v4 = concat!(
        "pub theme light {\n",
        "    window_bg: #f0f0f0\n",
        "    text: #111111\n",
        "    button_bg: #dddddd\n",
        "    button_radius: 2\n",
        "}\n",
    );
    let app_v4 = concat!(
        "import \"./themes.wf\" { light }\n",
        "component App {\n",
        "    state cur: theme = light\n",
        "    state count: int = 0\n",
        "    theme = cur\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"items:{count}\")\n",
        "            Button(\"UseLight\", on_click: { cur = light count = count + 1 })\n",
        "            Child()\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Child {\n",
        "    state child_skin: theme = light\n",
        "    theme = child_skin\n",
        "    view { Button(\"ChildLight\", on_click: { child_skin = light }) }\n",
        "}\n",
    );
    coord.accept_reload(ReloadUpdate::Ready(revision_graph(&[
        ("app.wf", app_v4),
        ("themes.wf", themes_v4),
    ])));
    let h4 = redraw_coord(&mut coord, 500, 400);
    assert_eq!(h4.last_background, Some(Color::from_rgb8(0xf0, 0xf0, 0xf0)));
    assert_eq!(coord.component.field_value("count"), Ok(Value::Int(1)));
    assert_eq!(
        coord.component.field_value("cur"),
        Ok(Value::Theme(ThemeIdentity {
            file: Some(Arc::from(Path::new("themes.wf"))),
            name: Arc::from("light"),
        }))
    );
    let child_id_v4 = coord.hit_buttons[1].owner;
    assert_eq!(
        coord
            .component
            .instance_field_value(child_id_v4, "child_skin"),
        Ok(Value::Theme(ThemeIdentity {
            file: Some(Arc::from(Path::new("themes.wf"))),
            name: Arc::from("light"),
        }))
    );
    assert_eq!(
        fill_for_rect(&h4.last_list, coord.hit_buttons[0].rect),
        Some((Color::from_rgb8(0xdd, 0xdd, 0xdd), 2.0))
    );

    // 4. Replacing `themes.wf::light` with a same-named `app.wf::light` resets `cur` to its
    //    initializer because defining file is part of theme identity.
    let app_v5 = concat!(
        "theme light { window_bg: #010203 }\n",
        "theme fallback { window_bg: #040506 }\n",
        "component App {\n",
        "    state cur: theme = fallback\n",
        "    state count: int = 0\n",
        "    theme = cur\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"items:{count}\")\n",
        "            Button(\"UseLight\", on_click: { cur = light })\n",
        "            Child()\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Child {\n",
        "    state child_skin: theme = fallback\n",
        "    theme = child_skin\n",
        "    view { Button(\"ChildFallback\") }\n",
        "}\n",
    );
    coord.accept_reload(ReloadUpdate::Ready(revision_graph(&[("app.wf", app_v5)])));
    let h5 = redraw_coord(&mut coord, 500, 400);
    assert_eq!(h5.last_background, Some(Color::from_rgb8(0x04, 0x05, 0x06)));
    assert_eq!(
        coord.component.field_value("cur"),
        Ok(Value::Theme(ThemeIdentity {
            file: Some(Arc::from(Path::new("app.wf"))),
            name: Arc::from("fallback"),
        }))
    );
}
