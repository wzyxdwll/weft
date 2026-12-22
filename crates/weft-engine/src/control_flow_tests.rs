//! RFC 0007 control-flow engine tests: execution of `if`/`else` and keyed `for`, staged frame
//! preparation, instance disposal and slot reuse, loop bindings for props and callbacks,
//! button occurrences and presses, loop/instance/element/depth limits, staged retained charges,
//! and multi-instance hot reload with control flow.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use weft_compiler::analyze_source;
use weft_layout::Size;
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::frame::{
    prepare_frame, PreparedFrame, PreparedNode, DEFAULT_MAX_FRAME_TEXT_BYTES,
    MAX_LOOP_ITERATIONS_PER_FRAME, MAX_RENDERED_ELEMENTS, MAX_RENDERED_ELEMENT_DEPTH,
};
use crate::live::{
    InstanceId, LiveComponent, LoopKey, MAX_INSTANCES_PER_GENERATION, MAX_INSTANCE_DEPTH,
};
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{GenerationBudget, SharedStr, StringMemoryBudget, Value};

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
    assert!(codes.is_empty(), "unexpected diagnostics: {codes:?}");
    let program = Arc::new(analysis.program.expect("validated program"));
    let comp = program.runnable_component().expect("runnable component");
    LiveComponent::new(program, comp).expect("instantiate program")
}

fn live_with_budget(src: &str, budget: StringMemoryBudget) -> LiveComponent {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.is_empty(), "unexpected diagnostics: {codes:?}");
    let program = Arc::new(analysis.program.expect("validated program"));
    let comp = program.runnable_component().expect("runnable component");
    LiveComponent::instantiate(program, comp, budget, Default::default())
        .expect("instantiate program with budget")
}

fn revision(src: &str) -> Revision {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.is_empty(), "unexpected diagnostics: {codes:?}");
    let program = Arc::new(analysis.program.expect("validated program"));
    Revision::new("entry.wf".into(), program).expect("runnable component")
}

fn prep(live: &mut LiveComponent) -> Result<PreparedFrame, String> {
    prepare_frame(live, viewport(), DEFAULT_MAX_FRAME_TEXT_BYTES, measure)
}

fn render_with_status(
    host: &mut FrameCoordinator,
    status: FrameStatus,
) -> (DisplayList, String, RenderStepOutcome) {
    let mut submitted = DisplayList::default();
    let mut errors = Vec::new();
    let outcome = host.render_step_with_diag(
        viewport(),
        measure,
        |list| {
            submitted = list.clone();
            Ok(status)
        },
        &mut errors,
    );
    (submitted, String::from_utf8(errors).unwrap(), outcome)
}

fn render_ok(host: &mut FrameCoordinator) -> DisplayList {
    let (dl, err, outcome) = render_with_status(host, FrameStatus::Rendered);
    assert!(
        matches!(outcome, RenderStepOutcome::Continue { .. }),
        "unexpected outcome, diag: {err}"
    );
    assert!(err.is_empty(), "unexpected frame error: {err}");
    dl
}

fn hover_button(host: &mut FrameCoordinator, button: usize) {
    let rect = host.hit_buttons[button].rect;
    host.on_cursor_moved(
        f64::from(rect.x + rect.width * 0.5),
        f64::from(rect.y + rect.height * 0.5),
        1.0,
    );
}

fn click_ok(host: &mut FrameCoordinator, button: usize) {
    hover_button(host, button);
    host.on_mouse_pressed();
    let mut errors = Vec::new();
    assert!(
        host.on_mouse_released(&mut errors),
        "click failed: {}",
        String::from_utf8_lossy(&errors)
    );
    assert!(errors.is_empty(), "{}", String::from_utf8_lossy(&errors));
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

fn collect_paths(frame: &PreparedFrame) -> Vec<(String, &'static str, Option<String>)> {
    fn walk(
        path: &str,
        node: PreparedNode<'_>,
        out: &mut Vec<(String, &'static str, Option<String>)>,
    ) {
        out.push((
            path.to_owned(),
            node.tag(),
            node.label_text().map(str::to_owned),
        ));
        for (i, child) in node.children().enumerate() {
            walk(&format!("{path}.{i}"), child, out);
        }
    }
    let mut out = Vec::new();
    for (i, root) in frame.roots().enumerate() {
        walk(&format!("view[{i}]"), root, &mut out);
    }
    out
}

fn instances_of(live: &LiveComponent, name: &str) -> Vec<InstanceId> {
    live.instances
        .iter()
        .filter_map(|(id, inst)| {
            (live.program.component(inst.component_id).name() == name).then_some(id)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Control flow: if / else if / else
// ---------------------------------------------------------------------------

#[test]
fn if_else_if_else_switches_branches_and_disposes_only_on_submission() {
    let src = r#"
        component App {
            state mode: int = 0
            view {
                Column {
                    if mode == 0 {
                        BranchA()
                    } else if mode == 1 {
                        BranchB()
                    } else {
                        Text("else-branch")
                    }
                    if mode == 99 {
                        Text("never")
                    }
                    if mode == 0 {
                    } else {
                        Text("non-empty-else")
                    }
                    Button("to-1", on_click: { mode = 1 })
                    Button("to-2", on_click: { mode = 2 })
                    Button("to-0", on_click: { mode = 0 })
                }
            }
        }
        component BranchA {
            state n: int = 10
            view {
                Button("A:{n}", on_click: { n = n + 1 })
            }
        }
        component BranchB {
            state m: int = 20
            view {
                Button("B:{m}", on_click: { m = m + 5 })
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["A:10", "to-1", "to-2", "to-0"]);

    // Verify control flow adds no layout node and no snapshot path step.
    let frame = prep(&mut host.component).unwrap();
    assert_eq!(
        collect_paths(&frame),
        vec![
            ("view[0]".into(), "Column", None),
            ("view[0].0".into(), "Button", Some("A:10".into())),
            ("view[0].1".into(), "Button", Some("to-1".into())),
            ("view[0].2".into(), "Button", Some("to-2".into())),
            ("view[0].3".into(), "Button", Some("to-0".into())),
        ]
    );
    drop(frame);
    host.component.abandon_preparation();

    // Mutate BranchA's state -> n = 11.
    let branch_a_id = instances_of(&host.component, "BranchA")[0];
    click_ok(&mut host, 0);
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["A:11", "to-1", "to-2", "to-0"]);

    // Switch mode = 1, prepare a frame that is NOT submitted (Skipped):
    // BranchA stays alive and keeps its state, and BranchB provisional is disposed.
    click_ok(&mut host, 1); // to-1
    let (_, err, _) = render_with_status(&mut host, FrameStatus::Skipped);
    assert!(err.is_empty());
    assert!(host.component.is_instance_alive(branch_a_id));
    assert!(instances_of(&host.component, "BranchB").is_empty());
    assert_eq!(
        host.component.instance_field_value(branch_a_id, "n"),
        Ok(Value::Int(11))
    );
    // Clicking BranchA on the last submitted frame still works and mutates n -> 12.
    click_ok(&mut host, 0);
    assert_eq!(
        host.component.instance_field_value(branch_a_id, "n"),
        Ok(Value::Int(12))
    );
    // Switching back to mode = 0 before submission reattaches BranchA with n == 12.
    click_ok(&mut host, 3); // to-0
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["A:12", "to-1", "to-2", "to-0"]);
    assert_eq!(instances_of(&host.component, "BranchA"), vec![branch_a_id]);

    // Now switch mode = 1 AND submit: BranchA is disposed, BranchB is created.
    click_ok(&mut host, 1); // to-1
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec!["B:20", "non-empty-else", "to-1", "to-2", "to-0"]
    );
    assert!(!host.component.is_instance_alive(branch_a_id));
    let branch_b_id = instances_of(&host.component, "BranchB")[0];
    click_ok(&mut host, 0); // B -> 25
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec!["B:25", "non-empty-else", "to-1", "to-2", "to-0"]
    );

    // Switch to else branch (mode = 2) and submit: BranchB is disposed.
    click_ok(&mut host, 2); // to-2
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec!["else-branch", "non-empty-else", "to-1", "to-2", "to-0"]
    );
    assert!(!host.component.is_instance_alive(branch_b_id));
    assert_eq!(host.component.live_instance_count(), 1);

    // Return to mode = 0: BranchA starts fresh with n = 10.
    click_ok(&mut host, 2); // to-0 (now button index 2 since else-branch is Text)
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["A:10", "to-1", "to-2", "to-0"]);
    let fresh_a_id = instances_of(&host.component, "BranchA")[0];
    assert_ne!(fresh_a_id, branch_a_id);
}

// ---------------------------------------------------------------------------
// Control flow: keyed and unkeyed lists, loop variable reads and templates
// ---------------------------------------------------------------------------

#[test]
fn keyed_list_reorders_inserts_removes_and_renames_keeping_state_with_keys() {
    let src = r#"
        record Todo { id: int, title: string }
        component App {
            state items: list<Todo> = [
                Todo(id: 10, title: "Alpha"),
                Todo(id: 20, title: "Beta")
            ]
            view {
                Column {
                    for item, idx in items key item.id {
                        RowItem(title: item.title, pos: idx)
                    }
                    Button("reorder", on_click: {
                        items = [
                            Todo(id: 20, title: "Beta"),
                            Todo(id: 10, title: "Alpha")
                        ]
                    })
                    Button("insert", on_click: {
                        items = [
                            Todo(id: 20, title: "Beta"),
                            Todo(id: 30, title: "Gamma"),
                            Todo(id: 10, title: "Alpha")
                        ]
                    })
                    Button("rename", on_click: {
                        items = items.set_at(0, Todo(id: 20, title: "Beta-Edited"))
                    })
                    Button("remove", on_click: {
                        items = items.remove_at(1)
                    })
                }
            }
        }
        component RowItem {
            prop title: string
            prop pos: int
            state clicks: int = 0
            view {
                Button("{pos}:{title}={clicks}", on_click: { clicks = clicks + 1 })
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "0:Alpha=0",
            "1:Beta=0",
            "reorder",
            "insert",
            "rename",
            "remove"
        ]
    );
    assert_eq!(host.component.live_instance_count(), 3);

    // Click Alpha once (clicks=1) and Beta twice (clicks=2).
    click_ok(&mut host, 0);
    click_ok(&mut host, 1);
    click_ok(&mut host, 1);
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "0:Alpha=1",
            "1:Beta=2",
            "reorder",
            "insert",
            "rename",
            "remove"
        ]
    );

    // Reorder: Beta moves to index 0 keeping clicks=2; Alpha moves to index 1 keeping clicks=1.
    click_ok(&mut host, 2); // reorder
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "0:Beta=2",
            "1:Alpha=1",
            "reorder",
            "insert",
            "rename",
            "remove"
        ]
    );

    // Insert Gamma at index 1: fresh instance with clicks=0; Beta and Alpha keep state.
    click_ok(&mut host, 3); // insert
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "0:Beta=2",
            "1:Gamma=0",
            "2:Alpha=1",
            "reorder",
            "insert",
            "rename",
            "remove"
        ]
    );
    assert_eq!(host.component.live_instance_count(), 4);

    // Rename Beta -> Beta-Edited: surviving instance updates prop and keeps clicks=2.
    click_ok(&mut host, 5); // rename (index shifted by inserted Gamma button)
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "0:Beta-Edited=2",
            "1:Gamma=0",
            "2:Alpha=1",
            "reorder",
            "insert",
            "rename",
            "remove"
        ]
    );

    // Remove Gamma (at index 1): disposed on submission; live count drops back to 3.
    click_ok(&mut host, 6); // remove
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "0:Beta-Edited=2",
            "1:Alpha=1",
            "reorder",
            "insert",
            "rename",
            "remove"
        ]
    );
    assert_eq!(host.component.live_instance_count(), 3);
}

#[test]
fn unkeyed_list_keeps_state_by_index_and_reads_direct_and_template_loop_vars() {
    let src = r#"
        component App {
            state labels: list<string> = ["first", "second"]
            view {
                Column {
                    for label, idx in labels {
                        Text(label)
                        Text("item={label}#{idx}")
                        Counter(name: label)
                    }
                    Button("swap", on_click: {
                        labels = ["second", "first"]
                    })
                }
            }
        }
        component Counter {
            prop name: string
            state n: int = 0
            view {
                Button("{name}:{n}", on_click: { n = n + 1 })
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "first",
            "item=first#0",
            "first:0",
            "second",
            "item=second#1",
            "second:0",
            "swap"
        ]
    );

    // Click Counter at index 0 once -> n=1; Counter at index 1 twice -> n=2.
    click_ok(&mut host, 0);
    click_ok(&mut host, 1);
    click_ok(&mut host, 1);
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "first",
            "item=first#0",
            "first:1",
            "second",
            "item=second#1",
            "second:2",
            "swap"
        ]
    );

    // Swap list without explicit key: state follows the index (index 0 keeps 1, index 1 keeps 2).
    click_ok(&mut host, 2); // swap
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "second",
            "item=second#0",
            "second:1",
            "first",
            "item=first#1",
            "first:2",
            "swap"
        ]
    );
}

#[test]
fn duplicate_keys_fail_with_defined_messages_for_int_short_string_and_truncated_long_string() {
    // 1. Int duplicate key (positive and negative).
    let mut live_int = live(
        r#"component A {
            state xs: list<int> = [1, 2, 2]
            view { for x in xs key x { Text("{x}") } }
        }"#,
    );
    let err = prep(&mut live_int).err().expect("duplicate int key");
    assert_eq!(err, "duplicate key `2` in `for`");

    let mut live_neg = live(
        r#"component A {
            state xs: list<int> = [-7, 3, -7]
            view { for x in xs key x {} }
        }"#,
    );
    let err = prep(&mut live_neg).err().expect("duplicate negative key");
    assert_eq!(err, "duplicate key `-7` in `for`");

    // 2. Short string duplicate key (including escaping via Rust `{:?}`).
    let mut live_str = live(
        r#"component A {
            state xs: list<string> = ["a\tb", "x", "a\tb"]
            view { for x in xs key x { Text(x) } }
        }"#,
    );
    let err = prep(&mut live_str).err().expect("duplicate string key");
    assert_eq!(err, r#"duplicate key `"a\tb"` in `for`"#);

    // 3. Exactly 64 characters is NOT truncated.
    let s64 = "a".repeat(64);
    let src64 = format!(
        r#"component A {{
            state xs: list<string> = ["{s64}", "{s64}"]
            view {{ for x in xs key x {{ Text(x) }} }}
        }}"#
    );
    let mut live64 = live(&src64);
    let err64 = prep(&mut live64).err().expect("duplicate 64-char key");
    assert_eq!(err64, format!("duplicate key `{s64:?}` in `for`"));

    // 4. 65+ ASCII characters truncates to first 64 chars formatted with `{:?}` followed by `…`.
    let s70 = format!("{s64}ZZZZZZ");
    let src70 = format!(
        r#"component A {{
            state xs: list<string> = ["{s70}", "{s70}"]
            view {{ for x in xs key x {{ Text(x) }} }}
        }}"#
    );
    let mut live70 = live(&src70);
    let err70 = prep(&mut live70).err().expect("duplicate 70-char key");
    assert_eq!(err70, format!("duplicate key `{s64:?}\u{2026}` in `for`"));

    // 5. 65+ multi-byte UTF-8 characters truncates by Unicode scalar value (64 chars).
    let u64_prefix = "中".repeat(64);
    let u66 = format!("{u64_prefix}文!");
    let src_u = format!(
        r#"component A {{
            state xs: list<string> = ["{u66}", "{u66}"]
            view {{ for x in xs key x {{ Text(x) }} }}
        }}"#
    );
    let mut live_u = live(&src_u);
    let err_u = prep(&mut live_u).err().expect("duplicate utf8 key");
    assert_eq!(
        err_u,
        format!("duplicate key `{u64_prefix:?}\u{2026}` in `for`")
    );
}

#[test]
fn nested_loops_record_keys_outermost_first_and_distinguish_pairs() {
    let src = r#"
        component App {
            state rows: list<string> = ["r1", "r2"]
            state cols: list<int> = [1, 2]
            view {
                Column {
                    for r in rows key r {
                        Row {
                            for c in cols key c {
                                Cell(tag: "{r}-{c}")
                            }
                        }
                    }
                }
            }
        }
        component Cell {
            prop tag: string
            state hits: int = 0
            view {
                Button("{tag}:{hits}", on_click: { hits = hits + 1 })
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec!["r1-1:0", "r1-2:0", "r2-1:0", "r2-2:0"]
    );

    let cells = instances_of(&host.component, "Cell");
    assert_eq!(cells.len(), 4);
    let mut key_pairs: Vec<Vec<LoopKey>> = cells
        .iter()
        .map(|&id| {
            host.component
                .instance(id)
                .identity
                .step()
                .expect("child step")
                .keys
                .to_vec()
        })
        .collect();
    key_pairs.sort_by_key(|pair| match (&pair[0], &pair[1]) {
        (LoopKey::String(r), LoopKey::Int(c)) => (r.as_str().to_owned(), *c),
        _ => panic!("expected (String, Int) outermost first"),
    });
    assert_eq!(
        key_pairs,
        vec![
            vec![LoopKey::String(SharedStr::from("r1")), LoopKey::Int(1)],
            vec![LoopKey::String(SharedStr::from("r1")), LoopKey::Int(2)],
            vec![LoopKey::String(SharedStr::from("r2")), LoopKey::Int(1)],
            vec![LoopKey::String(SharedStr::from("r2")), LoopKey::Int(2)],
        ]
    );

    // Click each cell a distinct number of times to verify independent state per pair.
    click_ok(&mut host, 0);
    click_ok(&mut host, 2);
    click_ok(&mut host, 2);
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec!["r1-1:1", "r1-2:0", "r2-1:2", "r2-2:0"]
    );
}

#[test]
fn slot_content_inside_loop_reads_loop_names_and_carries_loop_keys() {
    let src = r#"
        record Group { id: string, title: string, items: list<int> }
        component App {
            state groups: list<Group> = [
                Group(id: "g1", title: "One", items: [10, 20]),
                Group(id: "g2", title: "Two", items: [30])
            ]
            state picked_id: string = ""
            state picked_title: string = ""
            view {
                Column {
                    for g, gi in groups key g.id {
                        Card(header: g.title) {
                            Text(g.title)
                            Text("idx:{gi}")
                            for n in g.items key n {
                                Leaf(group_id: g.id, num: n)
                            }
                            slot(footer) {
                                Button(g.id, on_click: {
                                    picked_id = g.id
                                    picked_title = g.title
                                })
                            }
                        }
                    }
                    Button("flip", on_click: {
                        groups = [
                            Group(id: "g2", title: "Two", items: [30]),
                            Group(id: "g1", title: "One", items: [20, 10])
                        ]
                    })
                }
            }
        }
        component Card {
            prop header: string
            view {
                Wrapper {
                    Text(header)
                    slot
                    slot(footer)
                }
            }
        }
        component Wrapper {
            view {
                Column { slot }
            }
        }
        component Leaf {
            prop group_id: string
            prop num: int
            state count: int = 0
            view {
                Button("{group_id}/{num}={count}", on_click: { count = count + 1 })
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "One", "One", "idx:0", "g1/10=0", "g1/20=0", "g1", "Two", "Two", "idx:1", "g2/30=0",
            "g2", "flip"
        ]
    );

    // Verify Leaf instances have Wrapper (the final forwarding outlet) as rendering parent
    // and carry [outer group key, inner item key] outermost first.
    let wrappers = instances_of(&host.component, "Wrapper");
    assert_eq!(wrappers.len(), 2);
    let leaves = instances_of(&host.component, "Leaf");
    assert_eq!(leaves.len(), 3);
    for &leaf_id in &leaves {
        let leaf = host.component.instance(leaf_id);
        assert!(wrappers.contains(&leaf.rendering_parent.expect("rendering parent")));
        let keys = &leaf.identity.step().expect("step").keys;
        assert_eq!(keys.len(), 2);
        assert!(matches!(&keys[0], LoopKey::String(_)));
        assert!(matches!(&keys[1], LoopKey::Int(_)));
    }

    // Increment g1/10 once (button 0), g1/20 twice (button 1), pick g2 (button 4).
    click_ok(&mut host, 0);
    click_ok(&mut host, 1);
    click_ok(&mut host, 1);
    click_ok(&mut host, 4); // g2 footer button
    assert_eq!(
        host.component.field_value("picked_id"),
        Ok(Value::String(SharedStr::from("g2")))
    );
    assert_eq!(
        host.component.field_value("picked_title"),
        Ok(Value::String(SharedStr::from("Two")))
    );

    // Flip groups and reverse g1's items: every Leaf keeps its state by key.
    click_ok(&mut host, 5); // flip
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec![
            "Two", "Two", "idx:0", "g2/30=0", "g2", "One", "One", "idx:1", "g1/20=2", "g1/10=1",
            "g1", "flip"
        ]
    );
}

#[test]
fn outlet_inside_if_branch_toggles_slot_content_and_instance_lifetime() {
    let src = r#"
        component App {
            state open: bool = true
            view {
                Column {
                    Guard(open: open) {
                        Inner()
                    }
                    Button("toggle", on_click: { open = !open })
                }
            }
        }
        component Guard {
            prop open: bool
            view {
                if open {
                    slot
                } else {
                    Text("closed")
                }
            }
        }
        component Inner {
            state n: int = 1
            view {
                Button("in:{n}", on_click: { n = n + 1 })
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["in:1", "toggle"]);
    let first_inner = instances_of(&host.component, "Inner")[0];

    click_ok(&mut host, 0); // in:2
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["in:2", "toggle"]);

    // Close Guard -> Inner disposed on submission.
    click_ok(&mut host, 1); // toggle
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["closed", "toggle"]);
    assert!(!host.component.is_instance_alive(first_inner));

    // Reopen Guard -> fresh Inner starts at n=1.
    click_ok(&mut host, 0); // toggle
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["in:1", "toggle"]);
    let second_inner = instances_of(&host.component, "Inner")[0];
    assert_ne!(second_inner, first_inner);
}

// ---------------------------------------------------------------------------
// Callbacks and button actions with loop bindings
// ---------------------------------------------------------------------------

#[test]
fn callbacks_capturing_loop_bindings_follow_reorder_submitted_rename_and_unsubmitted_rename() {
    let src = r#"
        record Item { id: int, label: string }
        component App {
            state items: list<Item> = [
                Item(id: 1, label: "one"),
                Item(id: 2, label: "two")
            ]
            state picked_id: int = 0
            state picked_label: string = ""
            state picked_tag: string = ""
            state picked_idx: int = -1
            view {
                Column {
                    for item, idx in items key item.id {
                        Forwarder(
                            text: item.label,
                            on_pick: |tag| {
                                picked_id = item.id
                                picked_label = item.label
                                picked_tag = tag
                                picked_idx = idx
                            }
                        )
                    }
                    Button("reorder", on_click: {
                        items = [
                            Item(id: 2, label: "two"),
                            Item(id: 1, label: "one")
                        ]
                    })
                    Button("rename", on_click: {
                        items = [
                            Item(id: 2, label: "TWO-V2"),
                            Item(id: 1, label: "ONE-V2")
                        ]
                    })
                    Button("rename-v3", on_click: {
                        items = [
                            Item(id: 2, label: "TWO-V3"),
                            Item(id: 1, label: "ONE-V3")
                        ]
                    })
                }
            }
        }
        component Forwarder {
            prop text: string
            prop on_pick: action(string)
            view {
                Leaf(text: text, on_pick: on_pick)
            }
        }
        component Leaf {
            prop text: string
            prop on_pick: action(string)
            view {
                Button(text, on_click: { on_pick("hit") })
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec!["one", "two", "reorder", "rename", "rename-v3"]
    );

    // 1. Invoking from child (through forwarded callback) sets parent's state from that item.
    click_ok(&mut host, 1); // "two"
    assert_eq!(host.component.field_value("picked_id"), Ok(Value::Int(2)));
    assert_eq!(
        host.component.field_value("picked_label"),
        Ok(Value::String(SharedStr::from("two")))
    );
    assert_eq!(
        host.component.field_value("picked_tag"),
        Ok(Value::String(SharedStr::from("hit")))
    );
    assert_eq!(host.component.field_value("picked_idx"), Ok(Value::Int(1)));

    // 2. After a submitted reorder, each callback still uses its own item (and updated idx).
    click_ok(&mut host, 2); // reorder
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec!["two", "one", "reorder", "rename", "rename-v3"]
    );
    click_ok(&mut host, 0); // now "two" at index 0
    assert_eq!(host.component.field_value("picked_id"), Ok(Value::Int(2)));
    assert_eq!(
        host.component.field_value("picked_label"),
        Ok(Value::String(SharedStr::from("two")))
    );
    assert_eq!(host.component.field_value("picked_idx"), Ok(Value::Int(0)));
    click_ok(&mut host, 1); // now "one" at index 1
    assert_eq!(host.component.field_value("picked_id"), Ok(Value::Int(1)));
    assert_eq!(
        host.component.field_value("picked_label"),
        Ok(Value::String(SharedStr::from("one")))
    );
    assert_eq!(host.component.field_value("picked_idx"), Ok(Value::Int(1)));

    // 3. After a submitted rename, the callback sees the new value.
    click_ok(&mut host, 3); // rename -> TWO-V2, ONE-V2
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec!["TWO-V2", "ONE-V2", "reorder", "rename", "rename-v3"]
    );
    click_ok(&mut host, 0);
    assert_eq!(
        host.component.field_value("picked_label"),
        Ok(Value::String(SharedStr::from("TWO-V2")))
    );

    // 4. After an unsubmitted rename (Skipped), the callback still sees the old value (V2).
    click_ok(&mut host, 4); // rename-v3 -> TWO-V3, ONE-V3
    let (_, err, _) = render_with_status(&mut host, FrameStatus::Skipped);
    assert!(err.is_empty());
    click_ok(&mut host, 0); // button 0 on submitted frame -> TWO-V2
    assert_eq!(
        host.component.field_value("picked_label"),
        Ok(Value::String(SharedStr::from("TWO-V2")))
    );
    click_ok(&mut host, 1); // button 1 on submitted frame -> ONE-V2
    assert_eq!(
        host.component.field_value("picked_label"),
        Ok(Value::String(SharedStr::from("ONE-V2")))
    );

    // Once submitted, it sees V3.
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec!["TWO-V3", "ONE-V3", "reorder", "rename", "rename-v3"]
    );
    click_ok(&mut host, 0);
    assert_eq!(
        host.component.field_value("picked_label"),
        Ok(Value::String(SharedStr::from("TWO-V3")))
    );
}

#[test]
fn button_actions_reading_loop_names_use_submitted_values_and_current_state() {
    let src = r#"
        component App {
            state items: list<string> = ["alpha", "beta"]
            state counter: int = 10
            state last: string = ""
            view {
                Column {
                    for name, i in items key name {
                        Button(name, on_click: {
                            counter = counter + 1
                            last = "{i}:{name}:{counter}"
                        })
                    }
                    Button("replace", on_click: { items = ["beta", "gamma"] })
                }
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["alpha", "beta", "replace"]);

    click_ok(&mut host, 0);
    assert_eq!(
        host.component.field_value("last"),
        Ok(Value::String(SharedStr::from("0:alpha:11")))
    );

    // Mutate items without submitting a new frame: button 0 still runs with submitted "alpha"
    // and current state `counter` (11 -> 12).
    click_ok(&mut host, 2); // replace
    let (_, err, _) = render_with_status(&mut host, FrameStatus::Skipped);
    assert!(err.is_empty());
    click_ok(&mut host, 0);
    assert_eq!(
        host.component.field_value("last"),
        Ok(Value::String(SharedStr::from("0:alpha:12")))
    );

    // Submit the new frame: button 0 now runs with "beta" at index 0.
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["beta", "gamma", "replace"]);
    click_ok(&mut host, 0);
    assert_eq!(
        host.component.field_value("last"),
        Ok(Value::String(SharedStr::from("0:beta:13")))
    );
}

// ---------------------------------------------------------------------------
// Limits: loop iterations, elements, element depth, instance depth, live count
// ---------------------------------------------------------------------------

#[test]
fn loop_iteration_limit_allows_100000_and_fails_at_100001_with_empty_bodies() {
    assert_eq!(MAX_LOOP_ITERATIONS_PER_FRAME, 100_000);
    // 200 outer iterations + 200 * 499 inner iterations = 200 + 99,800 = 100,000 iterations.
    let outer = vec!["1"; 200].join(",");
    let inner = vec!["1"; 499].join(",");
    let exact = format!(
        r#"component App {{
            state a: list<int> = [{outer}]
            state b: list<int> = [{inner}]
            view {{
                Text("ok")
                for x in a {{
                    for y in b {{}}
                }}
            }}
        }}"#
    );
    let mut ok_live = live(&exact);
    let frame = prep(&mut ok_live).expect("100,000 empty loop iterations must succeed");
    assert_eq!(frame.roots().len(), 1);

    // Adding a single extra 1-element loop brings total to 100,001 -> fails with exact message.
    let over = format!(
        r#"component App {{
            state a: list<int> = [{outer}]
            state b: list<int> = [{inner}]
            state c: list<int> = [1]
            view {{
                Text("over")
                for x in a {{
                    for y in b {{}}
                }}
                for z in c {{}}
            }}
        }}"#
    );
    let mut err_live = live(&over);
    let err = prep(&mut err_live)
        .err()
        .expect("100,001 loop iterations must fail");
    assert_eq!(err, "loop iterations per frame exceeded maximum (100000)");
}

#[test]
fn element_count_limit_reached_through_a_loop() {
    assert_eq!(MAX_RENDERED_ELEMENTS, 20_000);
    let outer = vec!["1"; 200].join(",");
    let inner = vec!["1"; 100].join(",");
    let exact = format!(
        r#"component App {{
            state a: list<int> = [{outer}]
            state b: list<int> = [{inner}]
            view {{
                for x in a {{
                    for y in b {{
                        Column {{}}
                    }}
                }}
            }}
        }}"#
    );
    let mut at_limit = live(&exact);
    let frame = prep(&mut at_limit).expect("20,000 elements via loops must succeed");
    assert_eq!(frame.roots().len(), MAX_RENDERED_ELEMENTS);

    let over_src = format!(
        r#"component App {{
            state a: list<int> = [{outer}]
            state b: list<int> = [{inner}]
            view {{
                for x in a {{
                    for y in b {{
                        Column {{}}
                    }}
                }}
                Column {{}}
            }}
        }}"#
    );
    let mut over = live(&over_src);
    let err = prep(&mut over).err().expect("20,001st element must fail");
    assert!(err.contains("20000"), "{err}");
}

#[test]
fn element_depth_and_instance_depth_limits_reached_through_one_item_loops() {
    assert_eq!(MAX_RENDERED_ELEMENT_DEPTH, 256);
    assert_eq!(MAX_INSTANCE_DEPTH, 256);

    // 1. Instance depth 256 vs 257 through one-item keyed loops.
    let build_inst = |depth: usize| -> String {
        let mut src = String::new();
        for i in 1..depth {
            src.push_str(&format!(
                "component C{i} {{ view {{ for k in [{i}] key k {{ C{}() }} }} }}\n",
                i + 1
            ));
        }
        src.push_str(&format!(
            "component C{depth} {{ view {{ Text(\"d{depth}\") }} }}\n"
        ));
        src
    };
    let mut ok_inst = live(&build_inst(MAX_INSTANCE_DEPTH));
    let frame = prep(&mut ok_inst).expect("instance depth 256 via loops must succeed");
    assert_eq!(frame.roots().len(), 1);
    assert_eq!(ok_inst.live_instance_count(), MAX_INSTANCE_DEPTH);

    let mut over_inst = live(&build_inst(MAX_INSTANCE_DEPTH + 1));
    let err = prep(&mut over_inst)
        .err()
        .expect("instance depth 257 via loops must fail");
    assert!(err.contains("256"), "{err}");
    // Abandoning the failed preparation must dispose all provisional instances (only ROOT stays).
    assert_eq!(over_inst.live_instance_count(), 1);

    // 2. Element depth 256 vs 257 through 16 components each nesting 16 Columns inside a 1-item loop.
    let wrap16 = |inner: &str| -> String {
        let mut s = inner.to_owned();
        for _ in 0..16 {
            s = format!("Column {{ {s} }}");
        }
        s
    };
    let build_elem = |extra_leaf: bool| -> String {
        let mut src = String::new();
        for i in 1..16 {
            let body = wrap16(&format!("for k in [1] key k {{ E{}() }}", i + 1));
            src.push_str(&format!("component E{i} {{ view {{ {body} }} }}\n"));
        }
        let leaf = if extra_leaf { "Text(\"over\")" } else { "" };
        let body16 = wrap16(leaf);
        src.push_str(&format!("component E16 {{ view {{ {body16} }} }}\n"));
        src
    };
    let mut ok_elem = live(&build_elem(false));
    prep(&mut ok_elem).expect("element depth 256 via loops must succeed");

    let mut over_elem = live(&build_elem(true));
    let err = prep(&mut over_elem)
        .err()
        .expect("element depth 257 via loops must fail");
    assert!(err.contains("256"), "{err}");
    assert_eq!(over_elem.live_instance_count(), 1);
}

#[test]
fn instance_limit_counts_detached_and_provisional_instances_together() {
    assert_eq!(MAX_INSTANCES_PER_GENERATION, 10_000);
    // Helper generating a component that renders `n` keyed Leaf instances starting at `offset`.
    let make_src = |n: usize| -> String {
        let items: String = (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        format!(
            r#"
            component App {{
                state xs: list<int> = [{items}]
                state offset: int = 0
                view {{
                    Button("swap", on_click: {{ offset = offset + 10000 }})
                    for x in xs key x + offset {{
                        Leaf()
                    }}
                }}
            }}
            component Leaf {{
                view {{}}
            }}
            "#
        )
    };
    // An empty view is rejected (`view.empty`), so Leaf's view is an `if` that renders nothing.
    let make_valid_src = |n: usize| -> String {
        make_src(n).replace("view {}", "view { if false { Text(\"x\") } }")
    };

    // 1. 5,000 old + 5,000 new + 1 root = 10,001 -> fails on key replacement; old 5,001 survive.
    let mut host_over = FrameCoordinator::new(live(&make_valid_src(5_000)));
    let _ = render_ok(&mut host_over);
    assert_eq!(host_over.component.live_instance_count(), 5_001);

    click_ok(&mut host_over, 0); // offset = 10000 -> all 5,000 keys change
    let (_, err, outcome) = render_with_status(&mut host_over, FrameStatus::Rendered);
    assert!(matches!(
        outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    ));
    assert!(
        err.contains("10000"),
        "expected instance limit error: {err}"
    );
    // All 4,999 provisional instances created before the limit were disposed on abandon.
    assert_eq!(host_over.component.live_instance_count(), 5_001);

    // 2. 4,999 old + 4,999 new + 1 root = 9,999 <= 10,000 -> succeeds, and drops to 5,000 on commit.
    let mut host_ok = FrameCoordinator::new(live(&make_valid_src(4_999)));
    let _ = render_ok(&mut host_ok);
    assert_eq!(host_ok.component.live_instance_count(), 5_000);

    click_ok(&mut host_ok, 0); // offset = 10000 -> all 4,999 keys change
    let _ = render_ok(&mut host_ok);
    assert_eq!(host_ok.component.live_instance_count(), 5_000);
}

// ---------------------------------------------------------------------------
// Disposal: dead scopes, slot reuse, stale handle panic, quota reclaim safety
// ---------------------------------------------------------------------------

#[test]
fn disposal_kills_scopes_reuses_slots_panics_on_stale_handles_and_cleans_quota_reclaim() {
    let src = r#"
        component App {
            state show: bool = true
            state s: string = "123456"
            view {
                Column {
                    if show {
                        Temp(label: s)
                    }
                    Keeper(label: s)
                    Button("hide", on_click: { show = false })
                    Button("show", on_click: { show = true })
                    Button("reclaim", on_click: {
                        s = ""
                        s = "abcdef"
                    })
                }
            }
        }
        component Temp {
            prop label: string
            derived derived_s: string = "{label}!"
            state x: int = 1
            view {
                Button(derived_s, on_click: { x = x + 1 })
            }
        }
        component Keeper {
            prop label: string
            view { Text(label) }
        }
    "#;
    // Per-instance 6-byte string budget so App's `reclaim` action MUST walk `string_memos`
    // and pull Keeper's dirty prop memo (which pins "123456"), while Temp has been disposed!
    // Temp's derived_s is 7 bytes ("123456!"), so give per-instance limit 8 bytes and App's state
    // "123456" + "abcdef" = 12 > 8, forcing reclaim on App!
    let mut host = FrameCoordinator::new(live_with_budget(src, StringMemoryBudget::new(64, 8)));
    let _ = render_ok(&mut host);

    let temp_id = instances_of(&host.component, "Temp")[0];
    let temp_scope = host.component.instance(temp_id).scope;
    let temp_slot = temp_id.slot();
    let temp_creation = temp_id.creation();
    let temp_action = host
        .component
        .program
        .component(host.component.instance(temp_id).component_id)
        .actions()[0]
        .id();
    assert!(host.component.runtime.is_scope_alive(temp_scope));
    assert!(host.component.string_memo_owners().contains(&temp_id));

    // Hide Temp and submit -> Temp is disposed.
    click_ok(&mut host, 1); // hide (button 0 is Temp's button)
    let _ = render_ok(&mut host);

    assert!(!host.component.is_instance_alive(temp_id));
    assert!(!host.component.runtime.is_scope_alive(temp_scope));
    assert!(!host.component.string_memo_owners().contains(&temp_id));

    // Stale handle panics while slot is free.
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _ = host.component.instance(temp_id);
        }))
        .is_err(),
        "stale InstanceId must panic while slot is free"
    );
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _ = host.component.instance_field_value(temp_id, "x");
        }))
        .is_err(),
        "instance_field_value on stale InstanceId must panic"
    );
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _ = host.component.run_action_in(temp_id, temp_action);
        }))
        .is_err(),
        "run_action_in on stale InstanceId must panic"
    );

    // Trigger quota reclaim AFTER Temp's removal: walks `string_memos` and must never touch
    // Temp's disposed memos!
    click_ok(&mut host, 2); // reclaim (buttons: 0=hide, 1=show, 2=reclaim)
    assert_eq!(
        host.component.field_value("s"),
        Ok(Value::String(SharedStr::from("abcdef")))
    );
    assert_eq!(host.component.string_budget.retained(), 6);

    // Show Temp again: reuses the exact freed slot with a higher creation number.
    click_ok(&mut host, 1); // show
    let _ = render_ok(&mut host);
    let new_temp_id = instances_of(&host.component, "Temp")[0];
    assert_eq!(new_temp_id.slot(), temp_slot);
    assert!(new_temp_id.creation() > temp_creation);
    assert_ne!(new_temp_id, temp_id);

    // Stale handle STILL panics even after its slot has been reused by `new_temp_id`!
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _ = host.component.instance(temp_id);
        }))
        .is_err(),
        "stale InstanceId must panic even after slot reuse"
    );
}

// ---------------------------------------------------------------------------
// Frames and input: late duplicate key, unsubmitted frames, presses, budgets
// ---------------------------------------------------------------------------

#[test]
fn late_duplicate_key_rolls_back_provisionals_and_surviving_bindings_then_recovers() {
    let src = r#"
        record Item { id: int, name: string }
        component App {
            state items: list<Item> = [Item(id: 1, name: "old")]
            state picked: string = ""
            state btn_picked: string = ""
            view {
                Column {
                    for item in items key item.id {
                        RowItem(
                            name: item.name,
                            on_pick: { picked = item.name }
                        )
                        Button(item.name, on_click: { btn_picked = item.name })
                    }
                    Button("break", on_click: {
                        items = [
                            Item(id: 1, name: "staged"),
                            Item(id: 2, name: "prov"),
                            Item(id: 2, name: "dup")
                        ]
                    })
                    Button("fix", on_click: {
                        items = [
                            Item(id: 1, name: "fixed"),
                            Item(id: 2, name: "second")
                        ]
                    })
                }
            }
        }
        component RowItem {
            prop name: string
            prop on_pick: action
            view {
                Button("cb:{name}", on_click: { on_pick() })
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["cb:old", "old", "break", "fix"]);
    assert_eq!(host.component.live_instance_count(), 2);

    // Mutate to a list that:
    // 1. updates surviving key=1 binding from "old" to "staged",
    // 2. creates provisional key=2 instance,
    // 3. fails late with duplicate key `2`.
    click_ok(&mut host, 2); // break
    let (_, err, outcome) = render_with_status(&mut host, FrameStatus::Rendered);
    assert!(matches!(
        outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    ));
    assert!(
        err.contains("duplicate key `2` in `for`"),
        "expected duplicate key diag, got: {err}"
    );
    // Provisional instance for key=2 was disposed; live count is unchanged (2).
    assert_eq!(host.component.live_instance_count(), 2);
    assert!(!host.component.has_open_preparation());

    // Clicking on the old submitted frame runs with the OLD bindings ("old"), both for the
    // callback reading surviving loop bindings and for the direct button action.
    click_ok(&mut host, 0); // cb:old
    assert_eq!(
        host.component.field_value("picked"),
        Ok(Value::String(SharedStr::from("old")))
    );
    click_ok(&mut host, 1); // btn:old
    assert_eq!(
        host.component.field_value("btn_picked"),
        Ok(Value::String(SharedStr::from("old")))
    );

    // Fixing state and retrying succeeds.
    click_ok(&mut host, 3); // fix
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        vec!["cb:fixed", "fixed", "cb:second", "second", "break", "fix"]
    );
    assert_eq!(host.component.live_instance_count(), 3);
    click_ok(&mut host, 0);
    assert_eq!(
        host.component.field_value("picked"),
        Ok(Value::String(SharedStr::from("fixed")))
    );
}

#[test]
fn unsubmitted_frames_abandon_provisionals_and_restore_bindings_for_skipped_needs_redraw_and_occluded(
) {
    let src = r#"
        record Item { id: int, name: string }
        component App {
            state items: list<Item> = [Item(id: 1, name: "v1")]
            state picked: string = ""
            view {
                Column {
                    for item in items key item.id {
                        RowItem(name: item.name, on_pick: { picked = item.name })
                    }
                    Button("upgrade", on_click: {
                        items = [
                            Item(id: 1, name: "v2"),
                            Item(id: 2, name: "new-item")
                        ]
                    })
                }
            }
        }
        component RowItem {
            prop name: string
            prop on_pick: action
            view {
                Button(name, on_click: { on_pick() })
            }
        }
    "#;

    for status in [
        FrameStatus::Skipped,
        FrameStatus::NeedsRedraw,
        FrameStatus::Occluded,
    ] {
        let mut host = FrameCoordinator::new(live(src));
        let dl = render_ok(&mut host);
        assert_eq!(draw_texts(&dl), vec!["v1", "upgrade"]);
        assert_eq!(host.component.live_instance_count(), 2);

        click_ok(&mut host, 1); // upgrade
        let (_, err, outcome) = render_with_status(&mut host, status);
        assert!(err.is_empty());
        assert_eq!(
            outcome,
            RenderStepOutcome::Continue {
                needs_redraw: status == FrameStatus::NeedsRedraw
            }
        );
        // Provisional instance (id=2) disposed, live count unchanged (2), no open prep.
        assert_eq!(host.component.live_instance_count(), 2);
        assert!(!host.component.has_open_preparation());

        // Click on the old frame sees the restored binding "v1".
        click_ok(&mut host, 0);
        assert_eq!(
            host.component.field_value("picked"),
            Ok(Value::String(SharedStr::from("v1")))
        );

        // Now submit Rendered -> commits id=2 and "v2".
        let dl = render_ok(&mut host);
        assert_eq!(draw_texts(&dl), vec!["v2", "new-item", "upgrade"]);
        assert_eq!(host.component.live_instance_count(), 3);
        click_ok(&mut host, 0);
        assert_eq!(
            host.component.field_value("picked"),
            Ok(Value::String(SharedStr::from("v2")))
        );
    }
}

#[test]
fn presses_follow_button_occurrence_across_keyed_unkeyed_skipped_and_recreated_instances() {
    // 1. Keyed list reordered between press and release runs NO action, and painting resolves
    //    hover/press by occurrence (not previous index).
    let keyed_src = r#"
        component App {
            state items: list<string> = ["A", "B"]
            state picked: string = ""
            view {
                Column {
                    for name in items key name {
                        Button(name, on_click: { picked = name }).width(100).height(30).bg(#112233).hover_bg(#aabbcc)
                    }
                    Button("reorder", on_click: { items = ["B", "A"] })
                }
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(keyed_src));
    let _ = render_ok(&mut host);
    let reorder_action = host.hit_buttons[2].action.unwrap();

    // Hover and press button 0 ("A").
    hover_button(&mut host, 0);
    host.on_mouse_pressed();

    // Reorder list programmatically while pressed, then render a new submitted frame.
    host.component.run_action(reorder_action).unwrap();
    let dl = render_ok(&mut host);
    // In the painted frame, "A" moved to button 1; its occurrence was hovered/pressed during paint,
    // NOT button 0 ("B")!
    let b_rect = host.hit_buttons[0].rect;
    let a_rect = host.hit_buttons[1].rect;
    let fill_of = |rect| {
        dl.commands()
            .iter()
            .find_map(|cmd| match cmd {
                PaintCommand::FillRoundedRect { rect: r, color, .. } if *r == rect => Some(*color),
                _ => None,
            })
            .expect("button fill")
    };
    assert_eq!(fill_of(b_rect), Color::from_rgb8(0x11, 0x22, 0x33));
    assert_eq!(fill_of(a_rect), Color::from_rgb8(0xaa, 0xbb, 0xcc));

    // Releasing without moving cursor (cursor is now over "B") must run NO action!
    let mut errs = Vec::new();
    assert!(host.on_mouse_released(&mut errs));
    assert!(errs.is_empty());
    assert_eq!(
        host.component.field_value("picked"),
        Ok(Value::String(SharedStr::from("")))
    );

    // 2. Skipped reorder followed by a click runs the old frame's item action ("A" at index 0).
    let mut host_skip = FrameCoordinator::new(live(keyed_src));
    let _ = render_ok(&mut host_skip);
    let reorder_act = host_skip.hit_buttons[2].action.unwrap();
    host_skip.component.run_action(reorder_act).unwrap();
    let (_, err, _) = render_with_status(&mut host_skip, FrameStatus::Skipped);
    assert!(err.is_empty());
    // Button 0 on the old submitted frame is still "A".
    click_ok(&mut host_skip, 0);
    assert_eq!(
        host_skip.component.field_value("picked"),
        Ok(Value::String(SharedStr::from("A")))
    );

    // 3. Unkeyed list reordered between press and release runs the item NOW at the pressed index.
    let unkeyed_src = r#"
        component App {
            state items: list<string> = ["A", "B"]
            state picked: string = ""
            view {
                Column {
                    for name in items {
                        Button(name, on_click: { picked = name }).width(100).height(30)
                    }
                    Button("reorder", on_click: { items = ["B", "A"] })
                }
            }
        }
    "#;
    let mut host_unkeyed = FrameCoordinator::new(live(unkeyed_src));
    let _ = render_ok(&mut host_unkeyed);
    let reorder_act = host_unkeyed.hit_buttons[2].action.unwrap();

    hover_button(&mut host_unkeyed, 0);
    host_unkeyed.on_mouse_pressed();

    host_unkeyed.component.run_action(reorder_act).unwrap();
    let _ = render_ok(&mut host_unkeyed);

    let mut errs = Vec::new();
    assert!(host_unkeyed.on_mouse_released(&mut errs));
    assert!(errs.is_empty());
    assert_eq!(
        host_unkeyed.component.field_value("picked"),
        Ok(Value::String(SharedStr::from("B")))
    );

    // 4. Press on an instance removed and recreated with the SAME identity before release runs
    //    NO action because its `InstanceId` creation number changed.
    let recreate_src = r#"
        component App {
            state show: bool = true
            state clicks: int = 0
            view {
                Column {
                    if show {
                        Child(on_hit: { clicks = clicks + 1 })
                    }
                    Button("hide", on_click: { show = false })
                    Button("show", on_click: { show = true })
                }
            }
        }
        component Child {
            prop on_hit: action
            view {
                Button("fire", on_click: { on_hit() }).width(100).height(30)
            }
        }
    "#;
    let mut host_rec = FrameCoordinator::new(live(recreate_src));
    let _ = render_ok(&mut host_rec);
    let first_child = instances_of(&host_rec.component, "Child")[0];
    let hide_act = host_rec.hit_buttons[1].action.unwrap();
    let show_act = host_rec.hit_buttons[2].action.unwrap();

    // Press Child's button (button 0).
    hover_button(&mut host_rec, 0);
    host_rec.on_mouse_pressed();

    // Remove Child (submit) then recreate Child with the same identity (submit, reusing slot).
    host_rec.component.run_action(hide_act).unwrap();
    let _ = render_ok(&mut host_rec);
    assert!(!host_rec.component.is_instance_alive(first_child));

    host_rec.component.run_action(show_act).unwrap();
    let _ = render_ok(&mut host_rec);
    let second_child = instances_of(&host_rec.component, "Child")[0];
    assert_eq!(second_child.slot(), first_child.slot());
    assert!(second_child.creation() > first_child.creation());

    // Release over the recreated button -> different creation number -> NO action runs!
    let mut errs = Vec::new();
    assert!(host_rec.on_mouse_released(&mut errs));
    assert!(errs.is_empty());
    assert_eq!(host_rec.component.field_value("clicks"), Ok(Value::Int(0)));

    // A fresh press + release on the recreated child succeeds.
    click_ok(&mut host_rec, 0);
    assert_eq!(host_rec.component.field_value("clicks"), Ok(Value::Int(1)));
}

#[test]
fn staged_loop_bindings_exceeding_retained_budget_fail_frame_and_keep_old_buttons_working() {
    let src = r#"
        component App {
            state big: bool = false
            state clicks: int = 0
            view {
                Column {
                    Button("count", on_click: { clicks = clicks + 1 })
                    Button("grow", on_click: { big = true })
                    if big {
                        for item in ["1234567890", "abcdefghij"] key item {
                            Holder(label: item)
                        }
                    } else {
                        for item in ["ok"] key item {
                            Holder(label: item)
                        }
                    }
                }
            }
        }
        component Holder {
            prop label: string
            view { Text(label) }
        }
    "#;
    // Generation string limit = 12 bytes:
    // - Initial frame retains "ok" (2 bytes, shared between key and binding of Holder).
    // - When `big = true`, the staged frame tries to retain "1234567890" (10 bytes) + "abcdefghij"
    //   (10 bytes) alongside detached "ok" (2 bytes) = 22 > 12 -> fails on retained budget!
    let budget = StringMemoryBudget::for_instance(64, 64, GenerationBudget::with_limits(12, 1024));
    let mut host = FrameCoordinator::new(live_with_budget(src, budget));
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["count", "grow", "ok"]);
    // Sharing check: "ok" is retained once (2 bytes) across key and loop binding!
    assert_eq!(
        host.component
            .string_budget
            .generation
            .retained_string_bytes(),
        2
    );

    click_ok(&mut host, 1); // grow -> big = true
    let (_, err, outcome) = render_with_status(&mut host, FrameStatus::Rendered);
    assert!(matches!(
        outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    ));
    assert!(err.contains("12 bytes"), "expected budget error: {err}");
    // All staged provisional charges released; only "ok" (2 bytes) remains.
    assert_eq!(
        host.component
            .string_budget
            .generation
            .retained_string_bytes(),
        2
    );

    // Button from last submitted frame keeps working (no retained string allocation).
    click_ok(&mut host, 0);
    assert_eq!(host.component.field_value("clicks"), Ok(Value::Int(1)));

    // Also test a SURVIVING instance whose staged loop binding exceeds the retained budget:
    // its previous binding is restored on abandon and buttons of the old frame keep working.
    let surviving_overflow = r#"
        component App {
            state seed: string = "123456"
            state extra: string = ""
            state clicks: int = 0
            view {
                Column {
                    Button("count", on_click: { clicks = clicks + 1 })
                    Button("grow", on_click: { extra = "!" })
                    for item in ["{seed}{extra}"] key 1 {
                        Holder(label: item)
                    }
                }
            }
        }
        component Holder {
            prop label: string
            view { Text(label) }
        }
    "#;
    // Generation budget = 16 bytes:
    // - App.seed holds "123456" (6 bytes).
    // - Initial frame: Holder (key 1) retains "123456" (6 bytes, from template `"{seed}{extra}"`)
    //   => 12 bytes total.
    // - Click "grow": App.extra = "!" (1 byte) => 13 bytes total.
    // - Next frame: surviving Holder (key 1) tries to retain new staged binding "123456!" (7 bytes)
    //   alongside old binding "123456" (6 bytes) => 13 + 7 = 20 > 16 -> fails!
    let surv_budget =
        StringMemoryBudget::for_instance(64, 64, GenerationBudget::with_limits(16, 1024));
    let mut surv_host = FrameCoordinator::new(live_with_budget(surviving_overflow, surv_budget));
    let dl = render_ok(&mut surv_host);
    assert_eq!(draw_texts(&dl), vec!["count", "grow", "123456"]);
    assert_eq!(
        surv_host
            .component
            .string_budget
            .generation
            .retained_string_bytes(),
        12
    );

    click_ok(&mut surv_host, 1); // extra = "!" -> 13 bytes
    let (_, err, outcome) = render_with_status(&mut surv_host, FrameStatus::Rendered);
    assert!(matches!(
        outcome,
        RenderStepOutcome::Continue {
            needs_redraw: false
        }
    ));
    assert!(
        err.contains("16 bytes"),
        "expected 16-byte budget error: {err}"
    );
    assert_eq!(
        surv_host
            .component
            .string_budget
            .generation
            .retained_string_bytes(),
        13
    );
    // Button from last submitted frame keeps working (no retained string allocation).
    click_ok(&mut surv_host, 0);
    assert_eq!(surv_host.component.field_value("clicks"), Ok(Value::Int(1)));
}

#[test]
fn loop_retention_reclaims_dirty_string_memo_before_failing_on_quota() {
    let src = r#"
        component App {
            state s: string = "123456"
            state phase: int = 0
            derived cached: string = "{s}"
            view {
                Column {
                    Text(cached)
                    Button("swap", on_click: {
                        s = ""
                        phase = 1
                    })
                    if phase == 1 {
                        for k in ["abcdef"] key k {
                            Holder(label: k)
                        }
                    }
                }
            }
        }
        component Holder {
            prop label: string
            view { Text(label) }
        }
    "#;
    // Generation string limit = 10 bytes. The source is rewritten to use 5-byte strings and to
    // drop `Text(cached)`, so nothing renders `cached` and its memo stays dirty until reclaim:
    // - initially `s` and `cached` each hold "12345": 5 + 5 = 10 bytes;
    // - `swap` sets `s = ""`, releasing 5 bytes, while the dirty `cached` still pins 5 bytes;
    // - retaining "abcdef" (6 bytes) for the loop then needs 5 + 6 = 11 > 10 bytes, so retention
    //   must reclaim `cached` (now "", 0 bytes) and then succeeds with 6 bytes retained.
    let reclaim_src = src.replace("123456", "12345").replace("Text(cached)\n", "");
    let budget = StringMemoryBudget::for_instance(64, 64, GenerationBudget::with_limits(10, 1024));
    let mut host = FrameCoordinator::new(live_with_budget(&reclaim_src, budget));
    let _ = render_ok(&mut host);
    assert_eq!(
        host.component
            .string_budget
            .generation
            .retained_string_bytes(),
        10
    );

    click_ok(&mut host, 0); // s = "" (5 bytes freed, dirty `cached` still pins 5 bytes), phase = 1
    assert_eq!(
        host.component
            .string_budget
            .generation
            .retained_string_bytes(),
        5
    );
    // Retaining "abcdef" (6 bytes) exceeds 10 - 5 = 5 until quota reclaim pulls dirty `cached`!
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["swap", "abcdef"]);
    assert_eq!(
        host.component
            .string_budget
            .generation
            .retained_string_bytes(),
        6
    );
}

#[test]
fn disposing_nested_component_subtree_disposes_each_scope_once_children_first() {
    let src = r#"
        component App {
            state show: bool = true
            view {
                Column {
                    if show {
                        Parent {
                            SlotChild()
                        }
                    }
                    Button("hide", on_click: { show = false })
                }
            }
        }
        component Parent {
            view {
                Column {
                    DirectChild()
                    slot
                }
            }
        }
        component DirectChild {
            view { Text("direct") }
        }
        component SlotChild {
            view { Text("slot") }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let _ = render_ok(&mut host);
    assert_eq!(host.component.live_instance_count(), 4);
    let parent_id = instances_of(&host.component, "Parent")[0];
    let direct_id = instances_of(&host.component, "DirectChild")[0];
    let slot_id = instances_of(&host.component, "SlotChild")[0];
    let parent_scope = host.component.instance(parent_id).scope;
    let direct_scope = host.component.instance(direct_id).scope;
    let slot_scope = host.component.instance(slot_id).scope;

    click_ok(&mut host, 0); // hide
    let _ = render_ok(&mut host);
    assert_eq!(host.component.live_instance_count(), 1);
    assert!(!host.component.runtime.is_scope_alive(parent_scope));
    assert!(!host.component.runtime.is_scope_alive(direct_scope));
    assert!(!host.component.runtime.is_scope_alive(slot_scope));
}

#[test]
fn same_iteration_retentions_share_allocation_and_abandon_releases_staged_charges() {
    // Computed record list: unretained until first child or button retains it in the iteration.
    let src = r#"
        record Rec { name: string }
        component App {
            state step: int = 0
            state chosen: string = ""
            view {
                Column {
                    for item in [Rec(name: "item-{step}")] key "k-{step}" {
                        ChildA(r: item)
                        ChildB(r: item)
                        Button("pick", on_click: { chosen = item.name })
                    }
                    Button("next", on_click: { step = step + 1 })
                }
            }
        }
        component ChildA {
            prop r: Rec
            view { Text(r.name) }
        }
        component ChildB {
            prop r: Rec
            view { Text(r.name) }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let _ = render_ok(&mut host);
    // "k-0" (3 bytes) + "item-0" (6 bytes) = 9 bytes total, shared across ChildA, ChildB and Button!
    // Rec (1 cell) charged once, shared across ChildA, ChildB and Button!
    assert_eq!(
        host.component
            .string_budget
            .generation
            .retained_string_bytes(),
        9
    );
    assert_eq!(host.component.string_budget.generation.retained_cells(), 1);

    // Advance step -> new key "k-1", prepare Skipped -> staged charges released on abandon!
    click_ok(&mut host, 1); // next
    let (_, err, _) = render_with_status(&mut host, FrameStatus::Skipped);
    assert!(err.is_empty());
    assert_eq!(
        host.component
            .string_budget
            .generation
            .retained_string_bytes(),
        9
    );
    assert_eq!(host.component.string_budget.generation.retained_cells(), 1);

    // Submit -> old charges drop, only "k-1" (3) + "item-1" (6) = 9 bytes and 1 cell remain.
    let _ = render_ok(&mut host);
    assert_eq!(
        host.component
            .string_budget
            .generation
            .retained_string_bytes(),
        9
    );
    assert_eq!(host.component.string_budget.generation.retained_cells(), 1);
}

// ---------------------------------------------------------------------------
// Hot reload with control flow
// ---------------------------------------------------------------------------

#[test]
fn hot_reload_migrates_per_instance_state_in_keyed_list() {
    let before = r#"
        record Task { id: string, title: string }
        component App {
            state tasks: list<Task> = [
                Task(id: "a", title: "Alpha"),
                Task(id: "b", title: "Beta")
            ]
            view {
                Column {
                    for t in tasks key t.id {
                        TaskRow(title: t.title)
                    }
                }
            }
        }
        component TaskRow {
            prop title: string
            state votes: int = 0
            view {
                Button("{title}:{votes}", on_click: { votes = votes + 1 })
            }
        }
    "#;
    let after = before.replace("{title}:{votes}", "[{title}={votes}]");

    let mut host = FrameCoordinator::from_revision(revision(before)).unwrap();
    let _ = render_ok(&mut host);
    click_ok(&mut host, 0); // Alpha -> 1
    click_ok(&mut host, 1); // Beta -> 1
    click_ok(&mut host, 1); // Beta -> 2

    host.accept_reload(ReloadUpdate::Ready(revision(&after)));
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["[Alpha=1]", "[Beta=2]"]);
}

#[test]
fn hot_reload_uses_migrated_parent_state_to_decide_which_children_exist() {
    let before = r#"
        component App {
            state show_extra: bool = false
            state keys: list<int> = [1]
            view {
                Column {
                    if show_extra {
                        Panel(tag: "extra")
                    }
                    for k in keys key k {
                        Item(k: k)
                    }
                    Button("enable", on_click: {
                        show_extra = true
                        keys = [1, 2]
                    })
                }
            }
        }
        component Panel {
            prop tag: string
            state n: int = 0
            view { Button("{tag}:{n}", on_click: { n = n + 1 }) }
        }
        component Item {
            prop k: int
            state v: int = 0
            view { Button("k{k}:{v}", on_click: { v = v + 1 }) }
        }
    "#;
    let after = before
        .replace(r#""extra""#, r#""EXTRA""#)
        .replace("k{k}:{v}", "K{k}={v}");

    let mut host = FrameCoordinator::from_revision(revision(before)).unwrap();
    let _ = render_ok(&mut host);
    // Enable `show_extra = true` and `keys = [1, 2]` (different from initial source defaults!).
    click_ok(&mut host, 1); // enable
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["extra:0", "k1:0", "k2:0", "enable"]);

    // Increment Panel -> 1 and Item(key=2) -> 3.
    click_ok(&mut host, 0); // Panel
    click_ok(&mut host, 2); // Item(2)
    click_ok(&mut host, 2);
    click_ok(&mut host, 2);

    // Reload: App's migrated `show_extra == true` and `keys == [1, 2]` must decide the tree
    // BEFORE Panel and Item(2) are created, so their states migrate too!
    host.accept_reload(ReloadUpdate::Ready(revision(&after)));
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["EXTRA:1", "K1=0", "K2=3", "enable"]);
}

#[test]
fn hot_reload_inserting_call_before_loop_of_same_component_starts_all_three_fresh() {
    let before = r#"
        component App {
            view {
                Column {
                    for k in [1, 2] key k {
                        Counter(tag: "L{k}")
                    }
                }
            }
        }
        component Counter {
            prop tag: string
            state n: int = 0
            view {
                Button("{tag}:{n}", on_click: { n = n + 1 })
            }
        }
    "#;
    let after = r#"
        component App {
            view {
                Column {
                    Counter(tag: "NEW")
                    for k in [1, 2] key k {
                        Counter(tag: "L{k}")
                    }
                }
            }
        }
        component Counter {
            prop tag: string
            state n: int = 0
            view {
                Button("{tag}:{n}", on_click: { n = n + 1 })
            }
        }
    "#;

    let mut host = FrameCoordinator::from_revision(revision(before)).unwrap();
    let _ = render_ok(&mut host);
    click_ok(&mut host, 0); // L1 -> 1
    click_ok(&mut host, 1); // L2 -> 1
    click_ok(&mut host, 1); // L2 -> 2
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["L1:1", "L2:2"]);

    // Inserting Counter() before the loop gives NEW ordinal 0 with no keys, and the loop
    // ordinal 1 with keys [1]/[2], so none matches old (ordinal 0 with keys [1]/[2]).
    host.accept_reload(ReloadUpdate::Ready(revision(after)));
    let dl = render_ok(&mut host);
    assert_eq!(draw_texts(&dl), vec!["NEW:0", "L1:0", "L2:0"]);
}

#[test]
fn hot_reload_asserts_old_generation_has_no_open_preparation() {
    let src = r#"component App { view { Text("hi") } }"#;
    let mut old = live(src);
    let _frame = prep(&mut old).unwrap();
    assert!(old.has_open_preparation());
    let next = revision(src);
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _ = old.migrate_and_prepare(
                &next,
                true,
                viewport(),
                DEFAULT_MAX_FRAME_TEXT_BYTES,
                &mut measure,
            );
        }))
        .is_err(),
        "migrate_and_prepare must assert old generation has no open preparation"
    );
}
