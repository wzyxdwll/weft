//! RFC 0007 lifecycle engine tests: lifecycle hooks (`on_mount`, `on_unmount`), commit ordering,
//! post-submission root mount timing, removed-parent lifetimes during unmount, abandoned
//! preparations, detached/reattached instances, redraw signaling, hook failures and budgets,
//! hot-reload identity rules, and `build_frame` helper behavior.

use std::sync::Arc;

use weft_compiler::analyze_source;
use weft_layout::Size;
use weft_render::{DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::frame::build_frame;
use crate::live::{InstanceId, LiveComponent};
use crate::reload::{ReloadUpdate, Revision};
use crate::value::Value;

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

fn live(src: &str) -> LiveComponent {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    let comp = program.runnable_component().expect("runnable component");
    LiveComponent::new(program, comp).expect("instantiate program")
}

fn revision(src: &str) -> Revision {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    Revision::new("entry.wf".into(), program).expect("runnable component")
}

fn render_step(
    host: &mut FrameCoordinator,
    status: FrameStatus,
) -> (DisplayList, String, RenderStepOutcome) {
    let mut submitted = DisplayList::default();
    let mut diag = Vec::new();
    let outcome = host.render_step_with_diag(
        viewport(),
        measure,
        |list| {
            submitted = list.clone();
            Ok(status)
        },
        &mut diag,
    );
    (submitted, String::from_utf8(diag).unwrap(), outcome)
}

fn render_ok(host: &mut FrameCoordinator) -> (DisplayList, bool) {
    let (dl, diag, outcome) = render_step(host, FrameStatus::Rendered);
    assert!(diag.is_empty(), "unexpected diagnostics: {diag}");
    let RenderStepOutcome::Continue { needs_redraw } = outcome else {
        panic!("expected Continue outcome");
    };
    (dl, needs_redraw)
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
        "click failed: {}",
        String::from_utf8_lossy(&diag)
    );
    assert!(diag.is_empty(), "{}", String::from_utf8_lossy(&diag));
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

fn string_list_field(host: &mut FrameCoordinator, field: &str) -> Vec<String> {
    let val = host
        .component
        .field_value(field)
        .expect("read list<string> field");
    let Value::List(list) = val else {
        panic!("expected list value for `{field}`");
    };
    list.items()
        .iter()
        .map(|item| match item {
            Value::String(s) => s.as_str().to_owned(),
            _ => panic!("expected string item in `{field}`"),
        })
        .collect()
}

fn instances_of(live: &LiveComponent, name: &str) -> Vec<InstanceId> {
    live.instances
        .iter()
        .filter_map(|(id, inst)| {
            (live.program.component(inst.component_id).name() == name).then_some(id)
        })
        .collect()
}

#[test]
fn mount_and_unmount_run_in_postorder_unmounts_before_mounts_including_empty_views() {
    let src = r#"
        component App {
            state phase: int = 0
            state log: list<string> = []
            derived count: int = log.len()
            on_mount { log = log.append("mount:App") }
            view {
                Column {
                    Text("count:{count}")
                    if phase == 0 {
                        Branch(name: "L", first: "L1", second: "L2", on_log: |s| { log = log.append(s) })
                    } else {
                        Branch(name: "R", first: "R1", second: "R2", on_log: |s| { log = log.append(s) })
                    }
                    SlotHost(name: "S", extra: "S2", on_log: |s| { log = log.append(s) }) {
                        Leaf(name: "S1", on_log: |s| { log = log.append(s) })
                    }
                    if phase == 0 {
                        Empty(name: "E", on_log: |s| { log = log.append(s) })
                    }
                    Button("Switch", on_click: { phase = 1 })
                }
            }
        }
        component Leaf {
            prop name: string
            prop on_log: action(string)
            on_mount { on_log("mount:{name}") }
            on_unmount { on_log("unmount:{name}") }
            view { Text(name) }
        }
        component Branch {
            prop name: string
            prop first: string
            prop second: string
            prop on_log: action(string)
            on_mount { on_log("mount:{name}") }
            on_unmount { on_log("unmount:{name}") }
            view {
                Column {
                    Leaf(name: first, on_log: on_log)
                    Leaf(name: second, on_log: on_log)
                }
            }
        }
        component SlotHost {
            prop name: string
            prop extra: string
            prop on_log: action(string)
            on_mount { on_log("mount:{name}") }
            on_unmount { on_log("unmount:{name}") }
            view {
                Column {
                    slot
                    Leaf(name: extra, on_log: on_log)
                }
            }
        }
        component Empty {
            prop name: string
            prop on_log: action(string)
            on_mount { on_log("mount:{name}") }
            on_unmount { on_log("unmount:{name}") }
            view {
                if false {
                    Text("never")
                }
            }
        }
    "#;

    let mut host = FrameCoordinator::new(live(src));

    // First submission: frame shows pre-hook state (`count:0`), then children mount before
    // parents, siblings in rendered order, zero-element `Empty` included, and root last.
    let (dl1, needs_redraw1) = render_ok(&mut host);
    assert_eq!(draw_texts(&dl1)[0], "count:0");
    assert!(needs_redraw1);
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec![
            "mount:L1",
            "mount:L2",
            "mount:L",
            "mount:S1",
            "mount:S2",
            "mount:S",
            "mount:E",
            "mount:App",
        ]
    );

    // Follow-up frame sees the updated log count and runs no further hooks.
    let (dl2, needs_redraw2) = render_ok(&mut host);
    assert_eq!(draw_texts(&dl2)[0], "count:8");
    assert!(!needs_redraw2);
    assert_eq!(string_list_field(&mut host, "log").len(), 8);

    // Switch phase: removes L1, L2, L, E and adds R1, R2, R while keeping S, S1, S2, App.
    click_button(&mut host, 0);
    let (_, needs_redraw3) = render_ok(&mut host);
    assert!(needs_redraw3);
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec![
            "mount:L1",
            "mount:L2",
            "mount:L",
            "mount:S1",
            "mount:S2",
            "mount:S",
            "mount:E",
            "mount:App",
            "unmount:L1",
            "unmount:L2",
            "unmount:L",
            "unmount:E",
            "mount:R1",
            "mount:R2",
            "mount:R",
        ]
    );
}

#[test]
fn root_on_mount_runs_after_first_submitted_frame() {
    let src = r#"
        component App {
            state label: string = "before"
            on_mount { label = "after" }
            view { Text(label) }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));

    let (dl1, redraw1) = render_ok(&mut host);
    assert_eq!(draw_texts(&dl1), vec!["before"]);
    assert!(redraw1);

    let (dl2, redraw2) = render_ok(&mut host);
    assert_eq!(draw_texts(&dl2), vec!["after"]);
    assert!(!redraw2);
}

#[test]
fn unmount_hook_invokes_callback_of_removed_parent_before_disposal() {
    let src = r#"
        context tag: string = "default"
        component App {
            state show: bool = true
            state log: list<string> = []
            view {
                Column {
                    if show {
                        Parent(on_report: |entry| { log = log.append(entry) })
                    }
                    Button("Hide", on_click: { show = false })
                }
            }
        }
        component Parent {
            prop on_report: action(string)
            state seen: string = "none"
            provide tag = "from-parent"
            on_unmount { on_report("parent:{seen}") }
            view {
                Child(on_child_unmount: |msg| {
                    seen = msg
                    on_report("via-parent:{msg}")
                })
            }
        }
        component Child {
            prop on_child_unmount: action(string)
            inject tag
            on_unmount { on_child_unmount("child:{tag}") }
            view { Text("child") }
        }
    "#;

    let mut host = FrameCoordinator::new(live(src));
    let (_, redraw1) = render_ok(&mut host);
    assert!(!redraw1);
    assert_eq!(host.component.live_instance_count(), 3);

    click_button(&mut host, 0);
    let (_, redraw2) = render_ok(&mut host);
    assert!(redraw2);
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec!["via-parent:child:from-parent", "parent:child:from-parent"]
    );
    // Both removed instances are disposed after all unmount hooks finish.
    assert_eq!(host.component.live_instance_count(), 1);
}

#[test]
fn abandoned_preparations_run_no_hooks_and_provisional_instances_never_mount_or_unmount() {
    let src = r#"
        component App {
            state mode: int = 0
            state keys: list<int> = [1, 2]
            state log: list<string> = []
            on_mount { log = log.append("mount:App") }
            view {
                Column {
                    if mode == 0 {
                        Item(name: "A", on_log: |s| { log = log.append(s) })
                    } else {
                        Item(name: "Temp", on_log: |s| { log = log.append(s) })
                    }
                    for k in keys key k {
                        Text("{k}")
                    }
                    Button("ToTemp", on_click: { mode = 1 })
                    Button("ToDup", on_click: { mode = 1, keys = [1, 1] })
                    Button("ToA", on_click: { mode = 0, keys = [1, 2] })
                }
            }
        }
        component Item {
            prop name: string
            prop on_log: action(string)
            on_mount { on_log("mount:{name}") }
            on_unmount { on_log("unmount:{name}") }
            view { Text(name) }
        }
    "#;

    let mut host = FrameCoordinator::new(live(src));

    // Unsubmitted initial frames (Skipped, NeedsRedraw, Occluded) run no mount hooks.
    for status in [
        FrameStatus::Skipped,
        FrameStatus::NeedsRedraw,
        FrameStatus::Occluded,
    ] {
        let (_, diag, _) = render_step(&mut host, status);
        assert!(diag.is_empty());
        assert!(string_list_field(&mut host, "log").is_empty());
        // Provisional `A` disposed on abandon, only root remains alive.
        assert_eq!(host.component.live_instance_count(), 1);
    }

    // First submitted frame mounts A and App.
    let (_, redraw) = render_ok(&mut host);
    assert!(redraw);
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec!["mount:A", "mount:App"]
    );

    // Switch to `Temp` and abandon via Skipped, NeedsRedraw, and Occluded: no hooks run.
    click_button(&mut host, 0); // ToTemp
    for status in [
        FrameStatus::Skipped,
        FrameStatus::NeedsRedraw,
        FrameStatus::Occluded,
    ] {
        let (_, diag, _) = render_step(&mut host, status);
        assert!(diag.is_empty());
        assert_eq!(
            string_list_field(&mut host, "log"),
            vec!["mount:A", "mount:App"]
        );
    }

    // Trigger a failed preparation (duplicate key after creating provisional `Temp`): no hooks run.
    click_button(&mut host, 1); // ToDup
    let (_, diag, outcome) = render_step(&mut host, FrameStatus::Rendered);
    assert!(diag.contains("frame evaluation error:"));
    assert_eq!(
        outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec!["mount:A", "mount:App"]
    );

    // Return to mode 0 and submit: `Temp` never mounted or unmounted, and `A` never unmounted.
    click_button(&mut host, 2); // ToA
    let (_, redraw_after) = render_ok(&mut host);
    assert!(!redraw_after);
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec!["mount:A", "mount:App"]
    );
}

#[test]
fn detached_instance_handles_click_and_reattaches_without_running_hooks() {
    let src = r#"
        component App {
            state show: bool = true
            state log: list<string> = []
            view {
                Column {
                    if show {
                        Child(
                            on_keep: { show = true },
                            on_log: |s| { log = log.append(s) }
                        )
                    }
                    Button("Hide", on_click: { show = false })
                }
            }
        }
        component Child {
            prop on_keep: action
            prop on_log: action(string)
            state clicks: int = 0
            on_mount { on_log("mount:child") }
            on_unmount { on_log("unmount:child") }
            view {
                Button("clicks:{clicks}", on_click: {
                    clicks = clicks + 1
                    on_keep()
                })
            }
        }
    "#;

    let mut host = FrameCoordinator::new(live(src));
    let (dl1, redraw1) = render_ok(&mut host);
    assert_eq!(draw_texts(&dl1), vec!["clicks:0", "Hide"]);
    assert!(redraw1);
    assert_eq!(string_list_field(&mut host, "log"), vec!["mount:child"]);
    let child_id = instances_of(&host.component, "Child")[0];

    // Hide Child and prepare an unsubmitted frame (`Skipped`): Child stays alive and mounted.
    click_button(&mut host, 1); // Hide
    let (_, diag, _) = render_step(&mut host, FrameStatus::Skipped);
    assert!(diag.is_empty());
    assert!(host.component.is_instance_alive(child_id));
    assert_eq!(string_list_field(&mut host, "log"), vec!["mount:child"]);

    // Click Child's button on the last submitted frame; it mutates its own state and reattaches.
    click_button(&mut host, 0); // clicks:0
    let (dl2, redraw2) = render_ok(&mut host);
    assert_eq!(draw_texts(&dl2), vec!["clicks:1", "Hide"]);
    assert!(!redraw2);
    assert_eq!(instances_of(&host.component, "Child"), vec![child_id]);
    assert_eq!(string_list_field(&mut host, "log"), vec!["mount:child"]);
}

#[test]
fn mount_hook_writing_state_requests_redraw_and_silent_hook_requests_none() {
    // 1. Child whose view is `if shown { Text("ready") }` and `on_mount` sets `shown = true`.
    let shown_src = r#"
        component App {
            view { Child() }
        }
        component Child {
            state shown: bool = false
            on_mount { shown = true }
            view {
                if shown {
                    Text("ready")
                }
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(shown_src));
    let (dl1, redraw1) = render_ok(&mut host);
    assert!(draw_texts(&dl1).is_empty());
    assert!(redraw1);

    let (dl2, redraw2) = render_ok(&mut host);
    assert_eq!(draw_texts(&dl2), vec!["ready"]);
    assert!(!redraw2);

    // 2. A hook that writes no state (empty block and unbound callback) requests no redraw.
    let noop_src = r#"
        component App {
            state show: bool = true
            on_mount {}
            view {
                Column {
                    if show { Child() }
                    Button("Hide", on_click: { show = false })
                }
            }
        }
        component Child {
            prop on_noop: action
            on_mount { on_noop() }
            on_unmount {}
            view { Text("static") }
        }
    "#;
    let mut noop_host = FrameCoordinator::new(live(noop_src));
    let (_, noop_redraw1) = render_ok(&mut noop_host);
    assert!(!noop_redraw1);
    click_button(&mut noop_host, 0);
    let (_, noop_redraw2) = render_ok(&mut noop_host);
    assert!(!noop_redraw2);

    // 3. Writing an equal value still counts as a state write and requests a redraw.
    let eq_src = r#"
        component App {
            state n: int = 5
            on_mount { n = 5 }
            view { Text("{n}") }
        }
    "#;
    let mut eq_host = FrameCoordinator::new(live(eq_src));
    let (_, eq_redraw1) = render_ok(&mut eq_host);
    assert!(eq_redraw1);
    let (_, eq_redraw2) = render_ok(&mut eq_host);
    assert!(!eq_redraw2);
}

#[test]
fn failing_hook_preserves_writes_prints_action_error_runs_remaining_hooks_and_requests_redraw() {
    let src = r#"
        component App {
            state log: list<string> = []
            on_mount { log = log.append("root-ok") }
            view {
                Column {
                    Failing(on_log: |s| { log = log.append(s) })
                    After(on_log: |s| { log = log.append(s) })
                }
            }
        }
        component Failing {
            prop on_log: action(string)
            state z: int = 0
            state saved: int = 0
            on_mount {
                saved = 42
                on_log("before-fail")
                z = 1 / z
                on_log("unreachable")
            }
            view { Text("saved:{saved}") }
        }
        component After {
            prop on_log: action(string)
            on_mount { on_log("after-ok") }
            view { Text("after") }
        }
    "#;

    let mut host = FrameCoordinator::new(live(src));
    let (dl1, diag, outcome) = render_step(&mut host, FrameStatus::Rendered);
    assert_eq!(draw_texts(&dl1), vec!["saved:0", "after"]);
    assert_eq!(outcome, RenderStepOutcome::Continue { needs_redraw: true });
    assert_eq!(diag.lines().count(), 1);
    assert!(diag.starts_with("action error: "), "got: {diag}");
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec!["before-fail", "after-ok", "root-ok"]
    );

    // Next frame sees `saved:42` committed before the failing statement.
    let (dl2, redraw2) = render_ok(&mut host);
    assert_eq!(draw_texts(&dl2), vec!["saved:42", "after"]);
    assert!(!redraw2);

    // A failing hook that wrote no state (with no other state-writing hooks) requests no redraw,
    // and still prints `action error: ...` and runs remaining hooks in order.
    let no_write_fail_src = r#"
        component App {
            state z: int = 0
            on_mount { z = 1 / z }
            view { FailOnly() }
        }
        component FailOnly {
            prop on_fail: action(int)
            state z: int = 0
            on_mount { on_fail(1 / z) }
            view { Text("f") }
        }
    "#;
    let mut fail_host = FrameCoordinator::new(live(no_write_fail_src));
    let (_, diag2, outcome2) = render_step(&mut fail_host, FrameStatus::Rendered);
    assert_eq!(
        outcome2,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    let lines: Vec<&str> = diag2.lines().collect();
    assert_eq!(lines.len(), 2, "expected two hook errors, got: {diag2}");
    assert!(lines[0].starts_with("action error: "));
    assert!(lines[1].starts_with("action error: "));

    // Unmount and mount hook errors in one commit are reported in exact execution order:
    // unmount error first, then mount error.
    let order_err_src = r#"
        component App {
            state phase: int = 0
            view {
                Column {
                    if phase == 0 {
                        Leaving()
                    } else {
                        Entering()
                    }
                    Button("Swap", on_click: { phase = 1 })
                }
            }
        }
        component Leaving {
            state z: int = 0
            on_unmount { z = 1 / z }
            view { Text("leaving") }
        }
        component Entering {
            state xs: list<int> = []
            on_mount { xs = xs.remove_at(5) }
            view { Text("entering") }
        }
    "#;
    let mut order_host = FrameCoordinator::new(live(order_err_src));
    let (_, r1) = render_ok(&mut order_host);
    assert!(!r1);
    click_button(&mut order_host, 0);
    let (_, diag3, outcome3) = render_step(&mut order_host, FrameStatus::Rendered);
    assert_eq!(
        outcome3,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    let err_lines: Vec<&str> = diag3.lines().collect();
    assert_eq!(err_lines.len(), 2, "got: {diag3}");
    assert!(
        err_lines[0].contains("division by zero"),
        "expected unmount error first, got: {diag3}"
    );
    assert!(
        err_lines[1].contains("out of range") || err_lines[1].contains("index"),
        "expected mount error second, got: {diag3}"
    );
}

#[test]
fn hot_reload_mounts_only_added_identities_skips_unmount_and_ignores_failed_or_unsubmitted_candidates(
) {
    let v1 = r#"
        component App {
            state log: list<string> = []
            on_mount { log = log.append("mount:App") }
            on_unmount { log = log.append("unmount:App") }
            view {
                Column {
                    Keep(on_log: |s| { log = log.append(s) })
                    DropMe(on_log: |s| { log = log.append(s) })
                }
            }
        }
        component Keep {
            prop on_log: action(string)
            state n: int = 1
            on_mount { on_log("mount:Keep") }
            on_unmount { on_log("unmount:Keep") }
            view { Text("Keep:{n}") }
        }
        component DropMe {
            prop on_log: action(string)
            on_mount { on_log("mount:DropMe") }
            on_unmount { on_log("unmount:DropMe") }
            view { Text("DropMe") }
        }
    "#;

    let mut host = FrameCoordinator::from_revision(revision(v1)).expect("start v1");
    let (_, redraw1) = render_ok(&mut host);
    assert!(redraw1);
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec!["mount:Keep", "mount:DropMe", "mount:App"]
    );

    // 1. A reload candidate that fails frame preparation (duplicate key) runs no hook.
    let bad_v2 = r#"
        component App {
            state log: list<string> = []
            state xs: list<int> = [1, 1]
            on_mount { log = log.append("mount:BadApp") }
            view {
                Column {
                    Added(on_log: |s| { log = log.append(s) })
                    for x in xs key x { Text("{x}") }
                }
            }
        }
        component Added {
            prop on_log: action(string)
            on_mount { on_log("mount:BadAdded") }
            view { Text("Added") }
        }
    "#;
    host.accept_reload(ReloadUpdate::Ready(revision(bad_v2)));
    let (_, diag, outcome) = render_step(&mut host, FrameStatus::Rendered);
    assert!(diag.contains("reload failed:"), "got: {diag}");
    assert_eq!(
        outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    );
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec!["mount:Keep", "mount:DropMe", "mount:App"]
    );

    // 2. A valid reload that keeps `Keep`, removes `DropMe` and adds `Added`:
    //    unsubmitted candidate frames run no hook; on submission only `Added` mounts,
    //    surviving `Keep` and `App` run no hook, and removed `DropMe` runs no `on_unmount`.
    let v2 = r#"
        component App {
            state log: list<string> = []
            on_mount { log = log.append("mount:App") }
            on_unmount { log = log.append("unmount:App") }
            view {
                Column {
                    Keep(on_log: |s| { log = log.append(s) })
                    Added(on_log: |s| { log = log.append(s) })
                }
            }
        }
        component Keep {
            prop on_log: action(string)
            state n: int = 1
            on_mount { on_log("mount:Keep") }
            on_unmount { on_log("unmount:Keep") }
            view { Text("Keep:{n}") }
        }
        component Added {
            prop on_log: action(string)
            on_mount { on_log("mount:Added") }
            on_unmount { on_log("unmount:Added") }
            view { Text("Added") }
        }
    "#;
    host.accept_reload(ReloadUpdate::Ready(revision(v2)));
    for status in [
        FrameStatus::Skipped,
        FrameStatus::NeedsRedraw,
        FrameStatus::Occluded,
    ] {
        let (_, diag, _) = render_step(&mut host, status);
        assert!(diag.is_empty());
        assert!(host.has_pending_reload());
        assert_eq!(
            string_list_field(&mut host, "log"),
            vec!["mount:Keep", "mount:DropMe", "mount:App"]
        );
    }

    let (dl_v2, redraw_v2) = render_ok(&mut host);
    assert_eq!(draw_texts(&dl_v2), vec!["Keep:1", "Added"]);
    assert!(redraw_v2);
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec!["mount:Keep", "mount:DropMe", "mount:App", "mount:Added"]
    );

    // 3. A candidate whose present returns `Err(...)` is abandoned without running hooks.
    let v3 = r#"
        component App {
            state log: list<string> = []
            on_mount { log = log.append("mount:AppV3") }
            view { AddedV3(on_log: |s| { log = log.append(s) }) }
        }
        component AddedV3 {
            prop on_log: action(string)
            on_mount { on_log("mount:AddedV3") }
            view { Text("V3") }
        }
    "#;
    host.accept_reload(ReloadUpdate::Ready(revision(v3)));
    let mut diag = Vec::new();
    let outcome = host.render_step_with_diag(
        viewport(),
        measure,
        |_| Err("present failed".to_string()),
        &mut diag,
    );
    assert_eq!(outcome, RenderStepOutcome::ExitWithError);
    assert!(diag.is_empty());
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec!["mount:Keep", "mount:DropMe", "mount:App", "mount:Added"]
    );
}

#[test]
fn hot_reload_inserted_call_mounts_only_the_last_shifted_call() {
    let v1 = r#"
        component App {
            state log: list<string> = []
            view {
                Column {
                    Item(tag: "first", on_log: |s| { log = log.append(s) })
                    Item(tag: "second", on_log: |s| { log = log.append(s) })
                }
            }
        }
        component Item {
            prop tag: string
            prop on_log: action(string)
            state origin: string = tag
            on_mount { on_log("mount:{tag}:{origin}") }
            on_unmount { on_log("unmount:{tag}") }
            view { Text("{tag}:{origin}") }
        }
    "#;

    let mut host = FrameCoordinator::from_revision(revision(v1)).expect("start v1");
    let (dl1, redraw1) = render_ok(&mut host);
    assert_eq!(draw_texts(&dl1), vec!["first:first", "second:second"]);
    assert!(redraw1);
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec!["mount:first:first", "mount:second:second"]
    );

    // Insert a new `Item` call before the two existing ones:
    // ordinal 0 ("inserted") takes over old ordinal 0's state ("first"),
    // ordinal 1 ("first") takes over old ordinal 1's state ("second"),
    // ordinal 2 ("second") is the only newly added identity and the only one that mounts.
    let v2 = r#"
        component App {
            state log: list<string> = []
            view {
                Column {
                    Item(tag: "inserted", on_log: |s| { log = log.append(s) })
                    Item(tag: "first", on_log: |s| { log = log.append(s) })
                    Item(tag: "second", on_log: |s| { log = log.append(s) })
                }
            }
        }
        component Item {
            prop tag: string
            prop on_log: action(string)
            state origin: string = tag
            on_mount { on_log("mount:{tag}:{origin}") }
            on_unmount { on_log("unmount:{tag}") }
            view { Text("{tag}:{origin}") }
        }
    "#;
    host.accept_reload(ReloadUpdate::Ready(revision(v2)));
    let (dl2, redraw2) = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl2),
        vec!["inserted:first", "first:second", "second:second"]
    );
    assert!(redraw2);
    assert_eq!(
        string_list_field(&mut host, "log"),
        vec![
            "mount:first:first",
            "mount:second:second",
            "mount:second:second",
        ]
    );
}

#[test]
fn build_frame_helper_commits_and_runs_hooks_dropping_report() {
    let src = r#"
        component App {
            state label: string = "before"
            state z: int = 0
            on_mount {
                label = "after"
                z = 1 / z
            }
            view { Text(label) }
        }
    "#;
    let mut comp = live(src);
    let (dl1, _) = build_frame(&mut comp, viewport(), None, None, measure).expect("frame 1");
    assert_eq!(draw_texts(&dl1), vec!["before"]);
    // `on_mount` ran during commit (kept `label = "after"`, dropped hook error report).
    let (dl2, _) = build_frame(&mut comp, viewport(), None, None, measure).expect("frame 2");
    assert_eq!(draw_texts(&dl2), vec!["after"]);
}

#[test]
fn each_hook_runs_with_its_own_callback_invocation_budget() {
    // L0's `on_mount` calls `cb`. In each of L1..L16 that callback is a block calling the next
    // `cb` twice, and the chain ends in App's block. One call from L0 therefore makes
    // 2^17 - 1 = 131,071 invocations, more than the 65,536 allowed per hook, so L0's hook fails
    // during its first call, after earlier invocations have incremented `hits`. Sibling's hook
    // runs later in the same commit with a fresh budget and succeeds.
    let mut src = String::from(
        "component App {\n\
            state hits: int = 0\n\
            state ok_after: int = 0\n\
            view {\n\
                Column {\n\
                    L16(cb: { hits = hits + 1 })\n\
                    Sibling(cb: { ok_after = ok_after + 1 })\n\
                }\n\
            }\n\
        }\n\
        component Sibling {\n\
            prop cb: action\n\
            on_mount { cb() }\n\
            view { Text(\"s\") }\n\
        }\n\
        component L0 {\n\
            prop cb: action\n\
            on_mount {\n\
                cb()\n\
                cb()\n\
            }\n\
            view { Text(\"leaf\") }\n\
        }\n",
    );
    for level in 1..=16 {
        let prev = level - 1;
        src.push_str(&format!(
            "component L{level} {{\n\
                prop cb: action\n\
                view {{ L{prev}(cb: {{ cb(), cb() }}) }}\n\
            }}\n"
        ));
    }

    let mut host = FrameCoordinator::new(live(&src));
    let (_, diag, outcome) = render_step(&mut host, FrameStatus::Rendered);
    assert_eq!(outcome, RenderStepOutcome::Continue { needs_redraw: true });
    assert_eq!(diag.lines().count(), 1, "expected one budget error: {diag}");
    assert!(diag.starts_with("action error: "), "got: {diag}");
    // Earlier writes stayed before budget overflow, and Sibling's own hook ran with a fresh budget.
    assert!(matches!(host.component.field_value("hits"), Ok(Value::Int(n)) if n > 0));
    assert_eq!(host.component.field_value("ok_after"), Ok(Value::Int(1)));
}
