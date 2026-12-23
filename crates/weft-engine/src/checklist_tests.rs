//! End-to-end engine tests for the multi-file `examples/checklist/` program: lifecycle mount
//! timing and redraw, list item toggling/removal/addition with mount/unmount counters, hiding and
//! showing completed items, reactive context propagation across component levels, light/dark theme
//! switching, `option<Task>` selection, and width-aware title wrapping.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use weft_compiler::{analyze_entry, MemoryResolver};
use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::baseline_tests::fake_measure;
use crate::coordinator::{drive_window_redraw, FrameCoordinator, RedrawHost, RenderStepOutcome};
use crate::input::{FakeTextQuery, Key, KeyPress, Modifiers, TextQuery};
use crate::live::LiveComponent;

const CHECKLIST_APP: &str = include_str!("../../../examples/checklist/app.wf");
const CHECKLIST_WIDGETS: &str = include_str!("../../../examples/checklist/widgets.wf");
const CHECKLIST_STYLES: &str = include_str!("../../../examples/checklist/styles.wf");

const LONG_TITLE_TEXT: &str = "Update checklist themes and wrapping rows";
const LONG_TITLE_ROW_LABEL: &str = "2. Update checklist themes and wrapping rows";

struct CaptureHost {
    list: DisplayList,
    background: Color,
}

impl CaptureHost {
    fn new() -> Self {
        Self {
            list: DisplayList::default(),
            background: Color::from_rgba8([0, 0, 0, 0]),
        }
    }
}

impl TextQuery for CaptureHost {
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

impl RedrawHost for CaptureHost {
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
        _scale_factor: f64,
    ) -> Result<FrameStatus, String> {
        self.list = display_list.clone();
        self.background = background;
        Ok(FrameStatus::Rendered)
    }
}

fn checklist_coordinator() -> FrameCoordinator {
    let mut resolver = MemoryResolver::default();
    resolver
        .files
        .insert(PathBuf::from("app.wf"), CHECKLIST_APP.to_owned());
    resolver
        .files
        .insert(PathBuf::from("widgets.wf"), CHECKLIST_WIDGETS.to_owned());
    resolver
        .files
        .insert(PathBuf::from("styles.wf"), CHECKLIST_STYLES.to_owned());

    let analysis = analyze_entry(&resolver, Path::new("app.wf")).expect("analyze checklist entry");
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected checklist diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated checklist program"));
    let comp = program.runnable_component().expect("runnable component");
    let live = LiveComponent::new(program, comp).expect("instantiate checklist");
    FrameCoordinator::new(live)
}

fn render_at(host: &mut FrameCoordinator, width: u32, height: u32) -> (DisplayList, Color, bool) {
    let mut capture = CaptureHost::new();
    let mut diag = Vec::new();
    let (outcome, _) = drive_window_redraw(host, 1.0, width, height, &mut capture, &mut diag);
    let diag_text = String::from_utf8(diag).expect("diag UTF-8");
    assert!(diag_text.is_empty(), "unexpected diagnostics: {diag_text}");
    let RenderStepOutcome::Continue { needs_redraw } = outcome else {
        panic!("expected Continue outcome");
    };
    (capture.list, capture.background, needs_redraw)
}

fn render_ok(host: &mut FrameCoordinator) -> (DisplayList, Color, bool) {
    render_at(host, 560, 380)
}

fn draw_texts(list: &DisplayList) -> Vec<String> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, .. } => Some(text.as_ref().to_owned()),
            _ => None,
        })
        .collect()
}

fn find_draw_text(list: &DisplayList, label: &str) -> (Rect, f32, Color) {
    list.commands()
        .iter()
        .find_map(|cmd| match cmd {
            PaintCommand::DrawText {
                rect,
                wrap_width,
                text,
                color,
                ..
            } if text.as_ref() == label => Some((*rect, *wrap_width, *color)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing DrawText `{label}`"))
}

fn fill_colors(list: &DisplayList) -> Vec<Color> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::FillRoundedRect { color, .. } => Some(*color),
            _ => None,
        })
        .collect()
}

fn border_colors(list: &DisplayList) -> Vec<Color> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::StrokeRoundedRect { color, .. }
            | PaintCommand::FillRoundedBorder { color, .. } => Some(*color),
            _ => None,
        })
        .collect()
}

fn text_colors(list: &DisplayList) -> Vec<Color> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { color, .. } => Some(*color),
            _ => None,
        })
        .collect()
}

fn click_button(host: &mut FrameCoordinator, button: usize) {
    let rect = host.hit_buttons[button].rect;
    host.on_cursor_moved(
        f64::from(rect.x + rect.width * 0.5),
        f64::from(rect.y + rect.height * 0.5),
        1.0,
    );
    host.on_mouse_pressed();
    let mut diag = Vec::new();
    assert!(
        host.on_mouse_released(&mut diag),
        "click on button {button} failed: {}",
        String::from_utf8_lossy(&diag)
    );
    let diag_text = String::from_utf8(diag).expect("diag UTF-8");
    assert!(
        diag_text.is_empty(),
        "unexpected click diagnostics: {diag_text}"
    );
    host.clear_pointer();
}

#[test]
fn checklist_initial_mount_and_ready_redraw() {
    let mut host = checklist_coordinator();

    // First frame shows the pre-mount state; committing it mounts the 3 rows and root, so the
    // coordinator requests a redraw.
    let (frame1, bg1, needs_redraw1) = render_ok(&mut host);
    assert_eq!(bg1, Color::from_rgb8(0x18, 0x18, 0x18));
    assert!(
        needs_redraw1,
        "committing initial frame must request redraw after on_mount writes"
    );
    let texts1 = draw_texts(&frame1);
    assert!(texts1.iter().any(|t| t == "Starting..."));
    assert!(!texts1.iter().any(|t| t == "Ready"));
    assert!(texts1
        .iter()
        .any(|t| t == "Mounted: 0 | Unmounted: 0 | Active: 0"));

    // Next frame reflects the root on_mount ready label and the 3 mounted task rows.
    let (frame2, bg2, needs_redraw2) = render_ok(&mut host);
    assert_eq!(bg2, Color::from_rgb8(0x18, 0x18, 0x18));
    assert!(
        !needs_redraw2,
        "steady frame after mount should not request another redraw"
    );
    let texts2 = draw_texts(&frame2);
    assert!(texts2.iter().any(|t| t == "Ready"));
    assert!(!texts2.iter().any(|t| t == "Starting..."));
    assert!(texts2
        .iter()
        .any(|t| t == "Mounted: 3 | Unmounted: 0 | Active: 3"));
}

#[test]
fn checklist_toggle_remove_add_hide_show_and_context() {
    let mut host = checklist_coordinator();

    // Settle initial mount.
    let (_, _, redraw) = render_ok(&mut host);
    assert!(redraw);
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(!redraw);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "Weft Checklist",
            "Light Theme",
            "+ Add",
            "Hide Done",
            "Scope: Work",
            "Tasks: 3",
            "Click a task title to select it, switch themes, or narrow the window to wrap long task titles.",
            "Nothing selected",
            "[x]",
            "[Work]",
            "1. Write RFC",
            "Del",
            "[ ]",
            "[Work]",
            LONG_TITLE_ROW_LABEL,
            "Del",
            "[ ]",
            "[Work]",
            "3. Run checks",
            "Del",
            "Ready",
            "Mounted: 3 | Unmounted: 0 | Active: 3",
        ]
    );

    // Button order in the initial frame:
    // 0: "Light Theme", 1: "+ Add", 2: "Hide Done", 3: "Scope: Work",
    // 4: row0 "[x]", 5: row0 title, 6: row0 "Del",
    // 7: row1 "[ ]", 8: row1 title, 9: row1 "Del",
    // 10: row2 "[ ]", 11: row2 title, 12: row2 "Del".

    // 1. Toggle row 1 (long title) from open to done; keyed row survives without remount.
    click_button(&mut host, 7);
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(
        !redraw,
        "toggling a surviving keyed row must not trigger mount/unmount redraw"
    );
    let texts = draw_texts(&dl);
    assert_eq!(
        texts.iter().filter(|t| t.as_str() == "[x]").count(),
        2,
        "two items should now be checked"
    );
    assert!(texts
        .iter()
        .any(|t| t == "Mounted: 3 | Unmounted: 0 | Active: 3"));

    // 2. Hide completed items: rows 0 and 1 unmount, leaving only row 2 ("Run checks").
    click_button(&mut host, 2);
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(redraw, "unmounting hidden rows writes unmounted_rows");
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Show All"));
    assert!(!texts.iter().any(|t| t == "1. Write RFC"));
    assert!(!texts.iter().any(|t| t == LONG_TITLE_ROW_LABEL));
    assert!(texts.iter().any(|t| t == "3. Run checks"));
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(!redraw);
    assert!(draw_texts(&dl)
        .iter()
        .any(|t| t == "Mounted: 3 | Unmounted: 2 | Active: 1"));

    // 3. Show completed items again: the two hidden rows mount as new instances.
    click_button(&mut host, 2);
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(
        redraw,
        "remounting previously hidden rows writes mounted_rows"
    );
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Hide Done"));
    assert!(texts.iter().any(|t| t == "1. Write RFC"));
    assert!(texts.iter().any(|t| t == LONG_TITLE_ROW_LABEL));
    assert!(texts.iter().any(|t| t == "3. Run checks"));
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(!redraw);
    assert!(draw_texts(&dl)
        .iter()
        .any(|t| t == "Mounted: 5 | Unmounted: 2 | Active: 3"));

    // 4. Remove row 0 ("Write RFC"): total drops to 2 and one row unmounts.
    click_button(&mut host, 6);
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(redraw, "removing a row writes unmounted_rows");
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Tasks: 2"));
    assert!(!texts.iter().any(|t| t == "1. Write RFC"));
    assert!(texts
        .iter()
        .any(|t| t == "1. Update checklist themes and wrapping rows"));
    assert!(texts.iter().any(|t| t == "2. Run checks"));
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(!redraw);
    assert!(draw_texts(&dl)
        .iter()
        .any(|t| t == "Mounted: 5 | Unmounted: 3 | Active: 2"));

    // 5. Add a new item: generated title "Task 4" with defaulted done=false mounts a new row.
    click_button(&mut host, 1);
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(redraw, "adding a row writes mounted_rows");
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Tasks: 3"));
    assert!(texts.iter().any(|t| t == "3. Task 4"));
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(!redraw);
    assert!(draw_texts(&dl)
        .iter()
        .any(|t| t == "Mounted: 6 | Unmounted: 3 | Active: 3"));

    // 6. Change the provided context value ("Work" -> "Home"): TagBadge 3 levels down updates.
    click_button(&mut host, 3);
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(!redraw);
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Scope: Home"));
    assert_eq!(
        texts.iter().filter(|t| t.as_str() == "[Home]").count(),
        3,
        "all three TagBadge instances should show the updated context value"
    );
    assert_eq!(
        texts.iter().filter(|t| t.as_str() == "[Work]").count(),
        0,
        "no TagBadge should retain the old context value"
    );
}

#[test]
fn checklist_theme_switch_updates_colors_and_preserves_state() {
    let mut host = checklist_coordinator();

    // Settle initial mount in `dark` theme.
    let (_, _, redraw) = render_ok(&mut host);
    assert!(redraw);
    let (dark_dl, dark_bg, redraw) = render_ok(&mut host);
    assert!(!redraw);
    assert_eq!(dark_bg, Color::from_rgb8(0x18, 0x18, 0x18));
    let dark_fills = fill_colors(&dark_dl);
    let dark_borders = border_colors(&dark_dl);
    let dark_texts = text_colors(&dark_dl);
    assert!(dark_fills.contains(&Color::from_rgb8(0x1e, 0x29, 0x3b))); // dark surface
    assert!(dark_fills.contains(&Color::from_rgb8(0x33, 0x41, 0x55))); // dark button_bg
    assert!(dark_fills.contains(&Color::from_rgb8(0x0e, 0xa5, 0xe9))); // dark accent
    assert!(dark_fills.contains(&Color::from_rgb8(0x99, 0x1b, 0x1b))); // dark danger
    assert!(dark_borders.contains(&Color::from_rgb8(0x33, 0x41, 0x55))); // dark border
    let (_, _, dark_heading_color) = find_draw_text(&dark_dl, "Weft Checklist");
    assert_eq!(dark_heading_color, Color::from_rgb8(0xf8, 0xfa, 0xfc));

    // Switch to `light` theme by clicking button 0 ("Light Theme").
    click_button(&mut host, 0);
    let (light_dl, light_bg, redraw) = render_ok(&mut host);
    assert!(
        !redraw,
        "switching themes must not mount or unmount any task rows"
    );
    assert_eq!(light_bg, Color::from_rgb8(0xf1, 0xf5, 0xf9));
    assert_ne!(light_bg, dark_bg);

    let light_fills = fill_colors(&light_dl);
    let light_borders = border_colors(&light_dl);
    assert_ne!(light_fills, dark_fills);
    assert_ne!(light_borders, dark_borders);
    assert!(light_fills.contains(&Color::from_rgb8(0xff, 0xff, 0xff))); // light surface
    assert!(light_fills.contains(&Color::from_rgb8(0xe2, 0xe8, 0xf0))); // light button_bg
    assert!(light_fills.contains(&Color::from_rgb8(0x03, 0x69, 0xa1))); // light accent
    assert!(light_fills.contains(&Color::from_rgb8(0xdc, 0x26, 0x26))); // light danger
    assert!(light_borders.contains(&Color::from_rgb8(0xcb, 0xd5, 0xe1))); // light border
    let (_, _, light_heading_color) = find_draw_text(&light_dl, "Weft Checklist");
    assert_eq!(light_heading_color, Color::from_rgb8(0x0f, 0x17, 0x2a));

    let light_labels = draw_texts(&light_dl);
    assert!(light_labels.iter().any(|t| t == "Dark Theme"));
    assert!(light_labels.iter().any(|t| t == "1. Write RFC"));
    assert!(light_labels.iter().any(|t| t == LONG_TITLE_ROW_LABEL));
    assert!(light_labels.iter().any(|t| t == "3. Run checks"));
    assert!(light_labels.iter().any(|t| t == "Scope: Work"));
    assert_eq!(
        light_labels
            .iter()
            .filter(|t| t.as_str() == "[Work]")
            .count(),
        3
    );
    assert!(light_labels
        .iter()
        .any(|t| t == "Mounted: 3 | Unmounted: 0 | Active: 3"));

    // Second click ("Dark Theme") restores the first frame's colors and window background.
    click_button(&mut host, 0);
    let (restored_dl, restored_bg, redraw) = render_ok(&mut host);
    assert!(!redraw);
    assert_eq!(restored_bg, dark_bg);
    assert_eq!(fill_colors(&restored_dl), dark_fills);
    assert_eq!(border_colors(&restored_dl), dark_borders);
    assert_eq!(text_colors(&restored_dl), dark_texts);
    let restored_labels = draw_texts(&restored_dl);
    assert!(restored_labels.iter().any(|t| t == "Light Theme"));
    assert!(restored_labels
        .iter()
        .any(|t| t == "Mounted: 3 | Unmounted: 0 | Active: 3"));
}

#[test]
fn checklist_selection_tracks_clicked_row_and_clears_on_remove() {
    let mut host = checklist_coordinator();

    // Settle initial mount.
    let (_, _, redraw) = render_ok(&mut host);
    assert!(redraw);
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(!redraw);
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Nothing selected"));
    assert!(!texts.iter().any(|t| t == "Selected:"));

    // Select row 0 ("Write RFC") by clicking its title button (index 5).
    click_button(&mut host, 5);
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(!redraw);
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Selected:"));
    assert!(texts.iter().any(|t| t == "Write RFC"));
    assert!(!texts.iter().any(|t| t == "Nothing selected"));

    // Select row 1 (long title) by clicking its title button (index 8).
    click_button(&mut host, 8);
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(!redraw);
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Selected:"));
    assert!(texts.iter().any(|t| t == LONG_TITLE_TEXT));
    assert!(!texts.iter().any(|t| t == "Write RFC"));
    assert!(!texts.iter().any(|t| t == "Nothing selected"));

    // Removing a task clears the selection back to "Nothing selected".
    click_button(&mut host, 9);
    let (dl, _, redraw) = render_ok(&mut host);
    assert!(redraw, "removing a row writes unmounted_rows");
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Nothing selected"));
    assert!(!texts.iter().any(|t| t == "Selected:"));
    assert!(!texts.iter().any(|t| t == LONG_TITLE_TEXT));
}

#[test]
fn checklist_long_title_wraps_taller_at_narrow_viewport() {
    let mut host = checklist_coordinator();

    // Settle initial mount at the default 560x380 window.
    let (_, _, redraw) = render_ok(&mut host);
    assert!(redraw);
    let (wide_dl, _, redraw) = render_ok(&mut host);
    assert!(!redraw);
    let (wide_rect, wide_wrap, _) = find_draw_text(&wide_dl, LONG_TITLE_ROW_LABEL);
    let wide_btn_rect = host.hit_buttons[8].rect;
    assert_eq!(wide_rect, wide_btn_rect.inset(6.0, 4.0));
    assert_eq!(wide_wrap, wide_rect.width);
    let single_line = fake_measure(LONG_TITLE_ROW_LABEL, 14.0, FontWeight::Regular, None);
    assert!(
        wide_rect.height > single_line.height,
        "long title should already wrap in the default 560x380 window (got {} vs single-line {})",
        wide_rect.height,
        single_line.height
    );

    // Narrow viewport (360x480): panel narrows, long title wraps onto more lines, and wrap_width
    // equals content width without overflowing the panel.
    let (narrow_dl, _, redraw) = render_at(&mut host, 360, 480);
    assert!(!redraw);
    let (narrow_rect, narrow_wrap, _) = find_draw_text(&narrow_dl, LONG_TITLE_ROW_LABEL);
    let narrow_btn_rect = host.hit_buttons[8].rect;
    assert_eq!(narrow_rect, narrow_btn_rect.inset(6.0, 4.0));
    assert_eq!(narrow_wrap, narrow_rect.width);
    assert!(
        narrow_rect.height > wide_rect.height,
        "long title at 360x480 ({}) must be taller than at 560x380 ({})",
        narrow_rect.height,
        wide_rect.height
    );

    let panel_rect = narrow_dl
        .commands()
        .iter()
        .find_map(|cmd| match cmd {
            PaintCommand::FillRoundedRect { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("panel FillRoundedRect");
    assert!(
        panel_rect.x >= 0.0 && panel_rect.x + panel_rect.width <= 360.0,
        "panel must fit inside 360px viewport"
    );
    for cmd in narrow_dl.commands() {
        let rect = match cmd {
            PaintCommand::FillRoundedRect { rect, .. }
            | PaintCommand::StrokeRoundedRect { rect, .. }
            | PaintCommand::FillRoundedBorder { rect, .. }
            | PaintCommand::DrawText { rect, .. }
            | PaintCommand::DrawTextLine { rect, .. }
            | PaintCommand::PushClip { rect, .. }
            | PaintCommand::FillGradient { rect, .. }
            | PaintCommand::DrawShadow { rect, .. } => *rect,
            PaintCommand::PopClip | PaintCommand::PushOpacity { .. } | PaintCommand::PopOpacity => {
                continue
            }
        };
        assert!(
            rect.x >= panel_rect.x
                && rect.x + rect.width <= panel_rect.x + panel_rect.width
                && rect.y >= panel_rect.y
                && rect.y + rect.height <= panel_rect.y + panel_rect.height,
            "element must not overflow the panel at 360x480"
        );
    }
}

fn press(host: &mut FrameCoordinator, key: Key) {
    let mut diag = Vec::new();
    let outcome = host.on_key_pressed(
        &KeyPress {
            key,
            text: None,
            modifiers: Modifiers::default(),
            repeat: false,
        },
        &mut diag,
    );
    assert!(outcome.consumed, "key was not consumed");
    assert!(diag.is_empty(), "{}", String::from_utf8_lossy(&diag));
}

/// Render until no mount or unmount write asks for another frame.
fn settle(host: &mut FrameCoordinator) -> DisplayList {
    for _ in 0..3 {
        let (list, _, needs_redraw) = render_ok(host);
        if !needs_redraw {
            return list;
        }
    }
    panic!("frames did not settle");
}

/// Label and color of the text drawn inside the control that has focus.
fn focused_label(host: &FrameCoordinator, list: &DisplayList) -> (String, Color) {
    let focus = host.focus.as_ref().expect("a control has focus");
    let rect = host
        .focus_order
        .iter()
        .find(|entry| &entry.occurrence == focus)
        .expect("focused control is rendered")
        .rect;
    let labels: Vec<(String, Color)> = list
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText {
                rect: text_rect,
                text,
                color,
                ..
            } if text_rect.x >= rect.x
                && text_rect.y >= rect.y
                && text_rect.x + text_rect.width <= rect.x + rect.width
                && text_rect.y + text_rect.height <= rect.y + rect.height =>
            {
                Some((text.as_ref().to_owned(), *color))
            }
            _ => None,
        })
        .collect();
    assert_eq!(labels.len(), 1, "one label per control");
    labels[0].clone()
}

/// Press Enter, Enter, Space, Space without Tab, checking the label and focus after each.
fn activate_four_times(host: &mut FrameCoordinator, initial: &str, activated: &str) {
    let focus = host.focus.clone();
    let list = settle(host);
    assert_eq!(focused_label(host, &list).0, initial);
    for (step, key) in [Key::Enter, Key::Enter, Key::Space, Key::Space]
        .into_iter()
        .enumerate()
    {
        press(host, key);
        let list = settle(host);
        let expected = if step % 2 == 0 { activated } else { initial };
        assert_eq!(
            host.focus, focus,
            "{initial}: focus after activation {step}"
        );
        assert_eq!(focused_label(host, &list).0, expected, "activation {step}");
        if initial == "Hide Done" {
            let finished_row_drawn = draw_texts(&list).iter().any(|t| t == "1. Write RFC");
            assert_eq!(finished_row_drawn, step % 2 == 1, "activation {step}");
        }
    }
}

#[test]
fn checklist_keyboard_activation_keeps_focus_on_two_state_controls() {
    let mut host = checklist_coordinator();
    let _ = settle(&mut host);

    // Focus order: theme, add, hide, scope, then toggle, title and delete of each row.
    press(&mut host, Key::Tab);
    activate_four_times(&mut host, "Light Theme", "Dark Theme");
    press(&mut host, Key::Tab);
    press(&mut host, Key::Tab);
    activate_four_times(&mut host, "Hide Done", "Show All");
    press(&mut host, Key::Tab);
    activate_four_times(&mut host, "Scope: Work", "Scope: Home");
    press(&mut host, Key::Tab);
    activate_four_times(&mut host, "[x]", "[ ]");
    let toggle = host.focus.clone();

    press(&mut host, Key::Tab);
    let title = host.focus.clone();
    let list = settle(&mut host);
    assert!(draw_texts(&list).iter().any(|t| t == "Nothing selected"));
    let done_color = focused_label(&host, &list).1;
    for key in [Key::Enter, Key::Enter, Key::Space, Key::Space] {
        press(&mut host, key);
        let list = settle(&mut host);
        assert_eq!(host.focus, title);
        assert_eq!(focused_label(&host, &list).0, "1. Write RFC");
        let texts = draw_texts(&list);
        assert!(texts
            .windows(2)
            .any(|pair| pair == ["Selected:", "Write RFC"]));
    }

    // Change the row's `done` without moving focus by running its toggle's action, which no
    // key or pointer input can do while the title keeps focus.
    let entry = host
        .focus_order
        .iter()
        .find(|entry| Some(&entry.occurrence) == toggle.as_ref())
        .expect("toggle of the first row");
    let (owner, action) = (entry.occurrence.owner, entry.action.expect("toggle action"));
    let loop_values = entry.loop_values.clone();
    host.component
        .run_action_in_with_loops_and_events(owner, action, &loop_values, &mut host.host_events)
        .expect("toggle row");
    let list = settle(&mut host);
    assert!(draw_texts(&list).iter().any(|t| t == "[ ]"));
    assert!(!draw_texts(&list).iter().any(|t| t == "[x]"));
    assert_eq!(host.focus, title, "title keeps focus when `done` changes");
    let (label, open_color) = focused_label(&host, &list);
    assert_eq!(label, "1. Write RFC");
    assert!(open_color != done_color, "title style follows `done`");
}
