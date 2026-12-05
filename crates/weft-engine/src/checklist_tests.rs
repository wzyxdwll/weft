//! End-to-end engine tests for the multi-file `examples/checklist/` program: lifecycle mount
//! timing and redraw, list item toggling/removal/addition with mount/unmount counters, hiding and
//! showing completed items, and reactive context propagation across component levels.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use weft_compiler::{analyze_entry, MemoryResolver};
use weft_layout::Size;
use weft_render::{DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::live::LiveComponent;

const CHECKLIST_APP: &str = include_str!("../../../examples/checklist/app.wf");
const CHECKLIST_WIDGETS: &str = include_str!("../../../examples/checklist/widgets.wf");
const CHECKLIST_STYLES: &str = include_str!("../../../examples/checklist/styles.wf");

fn measure(label: &str, size: f32, _: FontWeight, _: Option<f32>) -> Size {
    Size {
        width: (label.len().max(1)) as f32 * size * 0.5,
        height: size * 1.25,
    }
}

fn viewport() -> Size {
    Size {
        width: 560.0,
        height: 380.0,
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

fn render_ok(host: &mut FrameCoordinator) -> (DisplayList, bool) {
    let mut submitted = DisplayList::default();
    let mut diag = Vec::new();
    let outcome = host.render_step_with_diag(
        viewport(),
        measure,
        |list| {
            submitted = list.clone();
            Ok(FrameStatus::Rendered)
        },
        &mut diag,
    );
    let diag_text = String::from_utf8(diag).expect("diag UTF-8");
    assert!(diag_text.is_empty(), "unexpected diagnostics: {diag_text}");
    let RenderStepOutcome::Continue { needs_redraw } = outcome else {
        panic!("expected Continue outcome");
    };
    (submitted, needs_redraw)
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
    let (frame1, needs_redraw1) = render_ok(&mut host);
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
    let (frame2, needs_redraw2) = render_ok(&mut host);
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
    let (_, redraw) = render_ok(&mut host);
    assert!(redraw);
    let (dl, redraw) = render_ok(&mut host);
    assert!(!redraw);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "Weft Checklist",
            "+ Add",
            "Hide Done",
            "Scope: Work",
            "Tasks: 3",
            "[x]",
            "[Work]",
            "1. Write RFC",
            "Del",
            "[ ]",
            "[Work]",
            "2. Add examples",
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
    // 0: "+ Add", 1: "Hide Done", 2: "Scope: Work",
    // 3: row0 "[x]", 4: row0 "Del",
    // 5: row1 "[ ]", 6: row1 "Del",
    // 7: row2 "[ ]", 8: row2 "Del".

    // 1. Toggle row 1 ("Add examples") from open to done; keyed row survives without remount.
    click_button(&mut host, 5);
    let (dl, redraw) = render_ok(&mut host);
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
    click_button(&mut host, 1);
    let (dl, redraw) = render_ok(&mut host);
    assert!(redraw, "unmounting hidden rows writes unmounted_rows");
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Show All"));
    assert!(!texts.iter().any(|t| t == "1. Write RFC"));
    assert!(!texts.iter().any(|t| t == "2. Add examples"));
    assert!(texts.iter().any(|t| t == "3. Run checks"));
    let (dl, redraw) = render_ok(&mut host);
    assert!(!redraw);
    assert!(draw_texts(&dl)
        .iter()
        .any(|t| t == "Mounted: 3 | Unmounted: 2 | Active: 1"));

    // 3. Show completed items again: the two hidden rows mount as new instances.
    click_button(&mut host, 1);
    let (dl, redraw) = render_ok(&mut host);
    assert!(
        redraw,
        "remounting previously hidden rows writes mounted_rows"
    );
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Hide Done"));
    assert!(texts.iter().any(|t| t == "1. Write RFC"));
    assert!(texts.iter().any(|t| t == "2. Add examples"));
    assert!(texts.iter().any(|t| t == "3. Run checks"));
    let (dl, redraw) = render_ok(&mut host);
    assert!(!redraw);
    assert!(draw_texts(&dl)
        .iter()
        .any(|t| t == "Mounted: 5 | Unmounted: 2 | Active: 3"));

    // 4. Remove row 0 ("Write RFC"): total drops to 2 and one row unmounts.
    click_button(&mut host, 4);
    let (dl, redraw) = render_ok(&mut host);
    assert!(redraw, "removing a row writes unmounted_rows");
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Tasks: 2"));
    assert!(!texts.iter().any(|t| t == "1. Write RFC"));
    assert!(texts.iter().any(|t| t == "1. Add examples"));
    assert!(texts.iter().any(|t| t == "2. Run checks"));
    let (dl, redraw) = render_ok(&mut host);
    assert!(!redraw);
    assert!(draw_texts(&dl)
        .iter()
        .any(|t| t == "Mounted: 5 | Unmounted: 3 | Active: 2"));

    // 5. Add a new item: generated title "Task 4" with defaulted done=false mounts a new row.
    click_button(&mut host, 0);
    let (dl, redraw) = render_ok(&mut host);
    assert!(redraw, "adding a row writes mounted_rows");
    let texts = draw_texts(&dl);
    assert!(texts.iter().any(|t| t == "Tasks: 3"));
    assert!(texts.iter().any(|t| t == "3. Task 4"));
    let (dl, redraw) = render_ok(&mut host);
    assert!(!redraw);
    assert!(draw_texts(&dl)
        .iter()
        .any(|t| t == "Mounted: 6 | Unmounted: 3 | Active: 3"));

    // 6. Change the provided context value ("Work" -> "Home"): TagBadge 3 levels down updates.
    click_button(&mut host, 2);
    let (dl, redraw) = render_ok(&mut host);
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
