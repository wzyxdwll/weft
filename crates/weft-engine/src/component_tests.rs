//! RFC 0007 component engine tests: component instances, reactive props, batch reads, slots,
//! fragments, cross-instance callbacks, limits, generation retained-value budgets, record
//! defaults, and multi-instance hot reload.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use weft_compiler::{analyze_entry, analyze_source, MemoryResolver};
use weft_layout::Size;
use weft_render::{DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::frame::{
    build_frame, prepare_frame, PreparedFrame, PreparedNode, DEFAULT_MAX_FRAME_TEXT_BYTES,
    MAX_RENDERED_ELEMENTS, MAX_RENDERED_ELEMENT_DEPTH,
};
use crate::live::{
    InstanceId, LiveComponent, MAX_CALLBACK_DEPTH, MAX_CALLBACK_INVOCATIONS,
    MAX_INSTANCES_PER_GENERATION, MAX_INSTANCE_DEPTH,
};
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{
    Compound, GenerationBudget, SharedStr, StringMemoryBudget, Value,
    DEFAULT_MAX_GENERATION_RETAINED_STRING_BYTES, DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
    DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
};

fn measure(label: &str, size: f32, _: FontWeight, _: Option<f32>) -> Size {
    Size {
        width: label.len() as f32 * size * 0.5,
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

fn revision_source(src: &str) -> Revision {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.is_empty(), "unexpected diagnostics: {codes:?}");
    let program = Arc::new(analysis.program.expect("validated program"));
    Revision::new("entry.wf".into(), program).expect("runnable component")
}

fn revision_files(files: &[(&str, &str)]) -> Revision {
    let resolver = MemoryResolver {
        files: files
            .iter()
            .map(|(path, src)| (path.into(), (*src).to_string()))
            .collect(),
    };
    let analysis = analyze_entry(&resolver, Path::new(files[0].0)).unwrap();
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.is_empty(), "unexpected diagnostics: {codes:?}");
    let program = Arc::new(analysis.program.expect("validated program"));
    Revision::new("entry.wf".into(), program).expect("runnable component")
}

fn prep(live: &mut LiveComponent) -> Result<PreparedFrame, String> {
    prepare_frame(live, viewport(), DEFAULT_MAX_FRAME_TEXT_BYTES, measure)
}

fn render_step(host: &mut FrameCoordinator) -> (DisplayList, String) {
    let mut submitted = DisplayList::default();
    let mut errors = Vec::new();
    let outcome = host.render_step_with_diag(
        viewport(),
        measure,
        |list| {
            submitted = list.clone();
            Ok(FrameStatus::Rendered)
        },
        &mut errors,
    );
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    (submitted, String::from_utf8(errors).unwrap())
}

fn click_expect_ok(host: &mut FrameCoordinator, button: usize) {
    let rect = host.hit_buttons[button].rect;
    host.on_cursor_moved(
        f64::from(rect.x + rect.width / 2.0),
        f64::from(rect.y + rect.height / 2.0),
        1.0,
    );
    host.on_mouse_pressed();
    let mut errors = Vec::new();
    assert!(
        host.on_mouse_released(&mut errors),
        "click failed: {}",
        String::from_utf8_lossy(&errors)
    );
    assert!(errors.is_empty(), "{}", String::from_utf8_lossy(&errors));
}

fn click_expect_err(host: &mut FrameCoordinator, button: usize) -> String {
    let rect = host.hit_buttons[button].rect;
    host.on_cursor_moved(
        f64::from(rect.x + rect.width / 2.0),
        f64::from(rect.y + rect.height / 2.0),
        1.0,
    );
    host.on_mouse_pressed();
    let mut errors = Vec::new();
    assert!(
        !host.on_mouse_released(&mut errors),
        "expected click action to fail"
    );
    String::from_utf8(errors).unwrap()
}

fn collect_labels(frame: &PreparedFrame) -> Vec<(String, &'static str, Option<String>)> {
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

fn draw_texts(list: &DisplayList) -> Vec<String> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, .. } => Some(text.as_ref().to_owned()),
            _ => None,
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

// ---------------------------------------------------------------------------
// Props and batches
// ---------------------------------------------------------------------------

#[test]
fn prop_reactivity_through_two_levels() {
    let src = r#"
        component App {
            state base: int = 2
            view {
                Column {
                    Mid(x: base * 10)
                    Button("inc", on_click: { base = base + 1 })
                }
            }
        }
        component Mid {
            prop x: int
            derived plus = x + 5
            view {
                Leaf(y: plus)
            }
        }
        component Leaf {
            prop y: int
            derived out = y + 1
            view {
                Text("leaf={out}")
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let (dl, err) = render_step(&mut host);
    assert!(err.is_empty());
    assert_eq!(draw_texts(&dl), vec!["leaf=26", "inc"]);

    // Verify source identity on the prepared node points to Leaf's Text node.
    let frame = prep(&mut host.component).unwrap();
    let leaf_text = frame.node_at(&[0, 0]).expect("leaf text node");
    assert_eq!(
        host.component
            .program
            .component(leaf_text.component_id())
            .name(),
        "Leaf"
    );
    assert_eq!(
        host.component
            .program
            .component(leaf_text.component_id())
            .node(leaf_text.node_id())
            .as_element()
            .unwrap()
            .element()
            .name(),
        "Text"
    );
    drop(frame);
    host.component.abandon_preparation();

    click_expect_ok(&mut host, 0);
    let (dl, err) = render_step(&mut host);
    assert!(err.is_empty());
    assert_eq!(draw_texts(&dl), vec!["leaf=36", "inc"]);
}

#[test]
fn batch_reads_observe_earlier_writes_without_frame_direct_and_forwarded() {
    let src = r#"
        component App {
            state count: int = 10
            view {
                Column {
                    Direct(n: count, bump: { count = count + 1 })
                    Forwarder(n: count, bump: { count = count + 5 })
                }
            }
        }
        component Direct {
            prop n: int
            prop bump: action
            state seen: int = -1
            derived doubled = n * 2
            state seen_derived: int = -1
            view {
                Button("direct", on_click: {
                    bump()
                    seen = n
                    seen_derived = doubled
                })
            }
        }
        component Forwarder {
            prop n: int
            prop bump: action
            view {
                Leaf(n: n, bump: bump)
            }
        }
        component Leaf {
            prop n: int
            prop bump: action
            state seen: int = -1
            view {
                Button("fwd", on_click: {
                    bump()
                    seen = n
                })
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    let direct_id = instances_of(&host.component, "Direct")[0];
    let leaf_id = instances_of(&host.component, "Leaf")[0];

    // Click Direct's button and immediately read state with NO frame prepared in between.
    click_expect_ok(&mut host, 0);
    assert_eq!(host.component.field_value("count"), Ok(Value::Int(11)));
    assert_eq!(
        host.component.instance_field_value(direct_id, "seen"),
        Ok(Value::Int(11))
    );
    assert_eq!(
        host.component
            .instance_field_value(direct_id, "seen_derived"),
        Ok(Value::Int(22))
    );

    // Click Leaf's button (forwarded callback) with NO frame prepared in between.
    click_expect_ok(&mut host, 1);
    assert_eq!(host.component.field_value("count"), Ok(Value::Int(16)));
    assert_eq!(
        host.component.instance_field_value(leaf_id, "seen"),
        Ok(Value::Int(16))
    );
}

#[test]
fn prop_expected_type_coerces_int_to_float_and_int_list_literal_to_float_list() {
    let src = r#"
        component App {
            state k: int = 5
            view {
                Column {
                    Child(ratio: k / 2, values: [7 / 2, k])
                    Button("inc", on_click: { k = k + 2 })
                }
            }
        }
        component Child {
            prop ratio: float
            prop values: list<float>
            view {
                Text("{ratio}")
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    let child_id = instances_of(&host.component, "Child")[0];
    assert_eq!(
        host.component.instance_field_value(child_id, "ratio"),
        Ok(Value::Float(2.0))
    );
    assert_eq!(
        host.component.instance_field_value(child_id, "values"),
        Ok(Value::List(Compound::new(
            vec![Value::Float(3.0), Value::Float(5.0)],
            2
        )))
    );

    click_expect_ok(&mut host, 0);
    assert_eq!(
        host.component.instance_field_value(child_id, "ratio"),
        Ok(Value::Float(3.0))
    );
    assert_eq!(
        host.component.instance_field_value(child_id, "values"),
        Ok(Value::List(Compound::new(
            vec![Value::Float(3.0), Value::Float(7.0)],
            2
        )))
    );
}

// ---------------------------------------------------------------------------
// Slots
// ---------------------------------------------------------------------------

#[test]
fn default_named_and_forwarded_slot_content_reads_caller_state_and_updates() {
    let src = r#"
        component App {
            state body: string = "body-1"
            state foot: string = "foot-1"
            view {
                Column {
                    slot
                    Wrapper {
                        Text(body)
                        Button("bump", on_click: {
                            body = "body-2"
                            foot = "foot-2"
                        })
                        slot(footer) {
                            Text(foot)
                        }
                    }
                }
            }
        }
        component Wrapper {
            view {
                Panel {
                    slot
                    slot(footer) {
                        slot(footer)
                    }
                }
            }
        }
        component Panel {
            view {
                Column {
                    Text("header")
                    slot
                    slot(empty_slot)
                    slot(footer)
                }
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let (dl, err) = render_step(&mut host);
    assert!(err.is_empty());
    // Root `slot` and unprovided `slot(empty_slot)` render nothing.
    assert_eq!(draw_texts(&dl), vec!["header", "body-1", "bump", "foot-1"]);

    // Verify source identity of forwarded slot content is App (lexical owner).
    let frame = prep(&mut host.component).unwrap();
    let body_node = frame.node_at(&[0, 0, 1]).expect("body text");
    assert_eq!(body_node.label_text(), Some("body-1"));
    assert_eq!(
        host.component
            .program
            .component(body_node.component_id())
            .name(),
        "App"
    );
    drop(frame);
    host.component.abandon_preparation();

    // Click the button authored inside slot content; it mutates App's state.
    click_expect_ok(&mut host, 0);
    let (dl, err) = render_step(&mut host);
    assert!(err.is_empty());
    assert_eq!(draw_texts(&dl), vec!["header", "body-2", "bump", "foot-2"]);
}

#[test]
fn slot_content_instance_has_outlet_instance_as_rendering_parent() {
    let src = r#"
        component App {
            view {
                Column {
                    DirectPanel {
                        DirectConsumer()
                    }
                    A {
                        ForwardedConsumer()
                    }
                }
            }
        }
        component DirectPanel {
            view {
                Column { slot }
            }
        }
        component DirectConsumer {
            view { Text("direct") }
        }
        component A {
            view {
                B { slot }
            }
        }
        component B {
            view {
                Column { slot }
            }
        }
        component ForwardedConsumer {
            view { Text("forwarded") }
        }
    "#;
    let mut component = live(src);
    prep(&mut component).unwrap();

    let panel_id = instances_of(&component, "DirectPanel")[0];
    let direct_consumer_id = instances_of(&component, "DirectConsumer")[0];
    assert_eq!(
        component.instance(direct_consumer_id).rendering_parent,
        Some(panel_id)
    );
    assert_eq!(
        component.instance(direct_consumer_id).owner,
        Some(InstanceId::ROOT)
    );

    let a_id = instances_of(&component, "A")[0];
    let b_id = instances_of(&component, "B")[0];
    let fwd_consumer_id = instances_of(&component, "ForwardedConsumer")[0];
    assert_eq!(
        component.instance(a_id).rendering_parent,
        Some(InstanceId::ROOT)
    );
    assert_eq!(component.instance(b_id).rendering_parent, Some(a_id));
    // Forwarded content gets the last outlet's rendering parent: B -> A -> App.
    assert_eq!(
        component.instance(fwd_consumer_id).rendering_parent,
        Some(b_id)
    );
    assert_eq!(
        component.instance(fwd_consumer_id).owner,
        Some(InstanceId::ROOT)
    );
    assert_eq!(component.instance(fwd_consumer_id).depth, 4);
}

// ---------------------------------------------------------------------------
// Fragments
// ---------------------------------------------------------------------------

#[test]
fn component_with_multiple_view_roots_splices_in_order_between_siblings() {
    let src = r#"
        component App {
            view {
                Column {
                    Text("before")
                    Empty()
                    Multi()
                    Text("after")
                }
            }
        }
        component Empty {
            view {
                slot
            }
        }
        component Multi {
            view {
                Text("m1")
                Button("m2")
                Inner()
            }
        }
        component Inner {
            view {
                Text("i1")
                Text("i2")
            }
        }
    "#;
    let mut component = live(src);
    let frame = prep(&mut component).unwrap();
    let labels = collect_labels(&frame);
    assert_eq!(
        labels,
        vec![
            ("view[0]".into(), "Column", None),
            ("view[0].0".into(), "Text", Some("before".into())),
            ("view[0].1".into(), "Text", Some("m1".into())),
            ("view[0].2".into(), "Button", Some("m2".into())),
            ("view[0].3".into(), "Text", Some("i1".into())),
            ("view[0].4".into(), "Text", Some("i2".into())),
            ("view[0].5".into(), "Text", Some("after".into())),
        ]
    );
}

// ---------------------------------------------------------------------------
// Callbacks (each scenario is a separate test)
// ---------------------------------------------------------------------------

#[test]
fn callback_assigns_caller_state_within_one_batch() {
    let src = r#"
        component App {
            state a: int = 0
            state b: int = 0
            view {
                Child(on_go: {
                    a = a + 10
                    b = a + 5
                })
            }
        }
        component Child {
            prop on_go: action
            state local: int = 0
            view {
                Button("go", on_click: {
                    local = 1
                    on_go()
                    local = 2
                })
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    // Attach an effect observing both caller signals; a single batch runs it once after click.
    let a_sig = host.component.signal_by_name("a").unwrap();
    let b_sig = host.component.signal_by_name("b").unwrap();
    let runs = Rc::new(Cell::new(0usize));
    let runs_in_effect = Rc::clone(&runs);
    host.component.runtime.create_effect(move |rt| {
        let _ = rt.get(a_sig);
        let _ = rt.get(b_sig);
        runs_in_effect.set(runs_in_effect.get() + 1);
    });
    assert_eq!(runs.get(), 1);

    click_expect_ok(&mut host, 0);
    assert_eq!(runs.get(), 2, "caller assignments must share one batch");
    assert_eq!(host.component.field_value("a"), Ok(Value::Int(10)));
    assert_eq!(host.component.field_value("b"), Ok(Value::Int(15)));
    let child_id = instances_of(&host.component, "Child")[0];
    assert_eq!(
        host.component.instance_field_value(child_id, "local"),
        Ok(Value::Int(2))
    );
}

#[test]
fn forwarded_callback_runs_in_author_instance() {
    let src = r#"
        component App {
            state hits: int = 0
            view {
                A(cb: { hits = hits + 7 })
            }
        }
        component A {
            prop cb: action
            state hits: int = 100
            view {
                B(cb: cb)
            }
        }
        component B {
            prop cb: action
            state hits: int = 200
            view {
                Column {
                    Button("invoke", on_click: { cb() })
                    Button("forward", on_click: cb)
                }
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    click_expect_ok(&mut host, 0);
    click_expect_ok(&mut host, 1);

    assert_eq!(host.component.field_value("hits"), Ok(Value::Int(14)));
    let a_id = instances_of(&host.component, "A")[0];
    let b_id = instances_of(&host.component, "B")[0];
    assert_eq!(
        host.component.instance_field_value(a_id, "hits"),
        Ok(Value::Int(100))
    );
    assert_eq!(
        host.component.instance_field_value(b_id, "hits"),
        Ok(Value::Int(200))
    );
}

#[test]
fn callback_parameter_reads_in_assignments_call_args_and_templates() {
    let src = r#"
        component App {
            state final_id: int = 0
            state final_ratio: float = 0.0
            state final_msg: string = ""
            view {
                Mid(on_outer: |id, ratio, note| {
                    final_id = id
                    final_ratio = ratio
                    final_msg = "outer:{note}={id}"
                })
            }
        }
        component Mid {
            prop on_outer: action(int, float, string)
            state mid_id: int = 0
            state mid_msg: string = ""
            view {
                Leaf(on_pick: |id, tag| {
                    mid_id = id
                    mid_msg = "{tag}#{id}"
                    on_outer(id + 1, id, "{tag}-{id}")
                })
            }
        }
        component Leaf {
            prop on_pick: action(int, string)
            view {
                Button("pick", on_click: { on_pick(41, "item") })
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    click_expect_ok(&mut host, 0);

    let mid_id = instances_of(&host.component, "Mid")[0];
    assert_eq!(
        host.component.instance_field_value(mid_id, "mid_id"),
        Ok(Value::Int(41))
    );
    assert_eq!(
        host.component.instance_field_value(mid_id, "mid_msg"),
        Ok(Value::String(SharedStr::from("item#41")))
    );
    assert_eq!(host.component.field_value("final_id"), Ok(Value::Int(42)));
    assert_eq!(
        host.component.field_value("final_ratio"),
        Ok(Value::Float(41.0))
    );
    assert_eq!(
        host.component.field_value("final_msg"),
        Ok(Value::String(SharedStr::from("outer:item-41=42")))
    );
}

#[test]
fn omitted_callback_does_nothing_and_still_evaluates_arguments() {
    let src = r#"
        component App {
            view {
                Child()
            }
        }
        component Child {
            prop on_plain: action
            prop on_val: action(int)
            state z: int = 0
            state step: int = 0
            view {
                Column {
                    Button("ok", on_click: {
                        step = 1
                        on_plain()
                        on_val(9)
                        step = 2
                    })
                    Button("bad-arg", on_click: {
                        step = 3
                        on_val(1 / z)
                        step = 4
                    })
                }
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    let child_id = instances_of(&host.component, "Child")[0];
    click_expect_ok(&mut host, 0);
    assert_eq!(
        host.component.instance_field_value(child_id, "step"),
        Ok(Value::Int(2))
    );

    let err = click_expect_err(&mut host, 1);
    assert!(err.contains("division by zero"), "{err}");
    assert_eq!(
        host.component.instance_field_value(child_id, "step"),
        Ok(Value::Int(3))
    );
}

#[test]
fn failure_inside_callback_stops_outer_action_keeping_earlier_writes_at_every_level() {
    let src = r#"
        component App {
            state z: int = 0
            state app_before: int = 0
            state app_after: int = 0
            view {
                Mid(on_app: {
                    app_before = 3
                    app_after = 1 / z
                })
            }
        }
        component Mid {
            prop on_app: action
            state mid_before: int = 0
            state mid_after: int = 0
            view {
                Leaf(on_mid: {
                    mid_before = 2
                    on_app()
                    mid_after = 20
                })
            }
        }
        component Leaf {
            prop on_mid: action
            state leaf_before: int = 0
            state leaf_after: int = 0
            view {
                Button("boom", on_click: {
                    leaf_before = 1
                    on_mid()
                    leaf_after = 10
                })
            }
        }
    "#;
    let mut host = FrameCoordinator::new(live(src));
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    let err = click_expect_err(&mut host, 0);
    assert!(err.contains("division by zero"), "{err}");

    let mid_id = instances_of(&host.component, "Mid")[0];
    let leaf_id = instances_of(&host.component, "Leaf")[0];
    assert_eq!(host.component.field_value("app_before"), Ok(Value::Int(3)));
    assert_eq!(host.component.field_value("app_after"), Ok(Value::Int(0)));
    assert_eq!(
        host.component.instance_field_value(mid_id, "mid_before"),
        Ok(Value::Int(2))
    );
    assert_eq!(
        host.component.instance_field_value(mid_id, "mid_after"),
        Ok(Value::Int(0))
    );
    assert_eq!(
        host.component.instance_field_value(leaf_id, "leaf_before"),
        Ok(Value::Int(1))
    );
    assert_eq!(
        host.component.instance_field_value(leaf_id, "leaf_after"),
        Ok(Value::Int(0))
    );
}

#[test]
fn callback_chain_doubling_stops_at_invocation_65537_with_earlier_writes_committed() {
    assert_eq!(MAX_CALLBACK_INVOCATIONS, 65_536);
    // 16 levels where each callback invokes its parent twice: 2^1 + ... + 2^16 = 131,070
    // invocations (depth <= 16), stopping at invocation 65,537.
    let mut src = String::from(
        "component C0 {\n\
             state hits: int = 0\n\
             view { C1(cb: { hits = hits + 1 }) }\n\
         }\n",
    );
    for i in 1..16 {
        src.push_str(&format!(
            "component C{i} {{\n\
                 prop cb: action\n\
                 view {{ C{}(cb: {{ cb() cb() }}) }}\n\
             }}\n",
            i + 1
        ));
    }
    src.push_str(
        "component C16 {\n\
             prop cb: action\n\
             state started: int = 0\n\
             state finished: int = 0\n\
             view { Button(\"run\", on_click: { started = 1 cb() cb() finished = 1 }) }\n\
         }\n",
    );
    let mut host = FrameCoordinator::new(live(&src));
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    let err = click_expect_err(&mut host, 0);
    assert!(err.contains("65536"), "expected count limit error: {err}");

    let c16_id = instances_of(&host.component, "C16")[0];
    assert_eq!(
        host.component.instance_field_value(c16_id, "started"),
        Ok(Value::Int(1))
    );
    assert_eq!(
        host.component.instance_field_value(c16_id, "finished"),
        Ok(Value::Int(0))
    );
    // The first top-level cb() executes a complete binary subtree of height 15:
    // 2^16 - 1 = 65,535 invocations, hitting C0 exactly 2^15 = 32,768 times.
    // The second top-level cb() enters C15 (invocation 65,536) and fails on its first call
    // to C14 (invocation 65,537), so C0's committed hit count is exactly 32,768.
    assert_eq!(host.component.field_value("hits"), Ok(Value::Int(32_768)));
}

#[test]
fn callback_chain_fails_at_depth_65_and_succeeds_at_depth_64() {
    assert_eq!(MAX_CALLBACK_DEPTH, 64);
    let build_chain = |depth: usize| -> String {
        let mut src = String::from(
            "component C0 {\n\
                 state hits: int = 0\n\
                 view { C1(cb: { hits = hits + 1 }) }\n\
             }\n",
        );
        for i in 1..depth {
            src.push_str(&format!(
                "component C{i} {{\n\
                     prop cb: action\n\
                     view {{ C{}(cb: {{ cb() }}) }}\n\
                 }}\n",
                i + 1
            ));
        }
        src.push_str(&format!(
            "component C{depth} {{\n\
                 prop cb: action\n\
                 state before: int = 0\n\
                 state after: int = 0\n\
                 view {{ Button(\"go\", on_click: {{ before = 1 cb() after = 1 }}) }}\n\
             }}\n"
        ));
        src
    };

    // Depth 64 succeeds.
    let mut at_limit = FrameCoordinator::new(live(&build_chain(MAX_CALLBACK_DEPTH)));
    let (_, err) = render_step(&mut at_limit);
    assert!(err.is_empty());
    click_expect_ok(&mut at_limit, 0);
    assert_eq!(at_limit.component.field_value("hits"), Ok(Value::Int(1)));
    let leaf64 = instances_of(&at_limit.component, "C64")[0];
    assert_eq!(
        at_limit.component.instance_field_value(leaf64, "after"),
        Ok(Value::Int(1))
    );

    // Depth 65 fails at invocation depth 65 with earlier writes committed.
    let mut over_limit = FrameCoordinator::new(live(&build_chain(MAX_CALLBACK_DEPTH + 1)));
    let (_, err) = render_step(&mut over_limit);
    assert!(err.is_empty());
    let err = click_expect_err(&mut over_limit, 0);
    assert!(err.contains("64"), "expected depth limit error: {err}");
    assert_eq!(over_limit.component.field_value("hits"), Ok(Value::Int(0)));
    let leaf65 = instances_of(&over_limit.component, "C65")[0];
    assert_eq!(
        over_limit.component.instance_field_value(leaf65, "before"),
        Ok(Value::Int(1))
    );
    assert_eq!(
        over_limit.component.instance_field_value(leaf65, "after"),
        Ok(Value::Int(0))
    );
}

// ---------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------

#[test]
fn instance_count_limit_allows_10000_and_fails_at_10001() {
    assert_eq!(MAX_INSTANCES_PER_GENERATION, 10_000);
    // App (1) + 99 * Group (99) + 99 * 100 * Leaf (9,900) = 10,000 instances.
    let groups = "Group()\n".repeat(99);
    let leaves = "Leaf()\n".repeat(100);
    let exact = format!(
        "component App {{ view {{ {groups} }} }}\n\
         component Group {{ view {{ {leaves} }} }}\n\
         component Leaf {{ view {{ Column {{}} }} }}\n"
    );
    let mut at_limit = live(&exact);
    prep(&mut at_limit).expect("10,000 instances must succeed");
    assert_eq!(at_limit.live_instance_count(), MAX_INSTANCES_PER_GENERATION);

    let over_src = format!(
        "component App {{ view {{ {groups} Leaf() }} }}\n\
         component Group {{ view {{ {leaves} }} }}\n\
         component Leaf {{ view {{ Column {{}} }} }}\n"
    );
    let mut over = live(&over_src);
    let err = prep(&mut over).err().expect("10,001st instance must fail");
    assert!(err.contains("10000"), "{err}");
}

#[test]
fn instance_depth_limit_allows_256_and_fails_at_257() {
    assert_eq!(MAX_INSTANCE_DEPTH, 256);
    let build_depth = |depth: usize| -> String {
        let mut src = String::from(
            "component C1 {\n\
                 state n: int = 1\n\
                 view { Column { C2(n: n + 1) Button(\"bump\", on_click: { n = n + 10 }) } }\n\
             }\n",
        );
        for i in 2..depth {
            src.push_str(&format!(
                "component C{i} {{ prop n: int view {{ C{}(n: n + 1) }} }}\n",
                i + 1
            ));
        }
        src.push_str(&format!(
            "component C{depth} {{ prop n: int view {{ Text(\"d{depth}={{n}}\") }} }}\n"
        ));
        src
    };

    let mut host = FrameCoordinator::new(live(&build_depth(MAX_INSTANCE_DEPTH)));
    let (dl, err) = render_step(&mut host);
    assert!(err.is_empty());
    assert_eq!(draw_texts(&dl), vec!["d256=256", "bump"]);
    assert_eq!(host.component.live_instance_count(), MAX_INSTANCE_DEPTH);

    // Mutate root state and verify the 255-deep prop memo chain updates iteratively.
    click_expect_ok(&mut host, 0);
    let (dl, err) = render_step(&mut host);
    assert!(err.is_empty());
    assert_eq!(draw_texts(&dl), vec!["d256=266", "bump"]);

    let mut over = live(&build_depth(MAX_INSTANCE_DEPTH + 1));
    let err = prep(&mut over).err().expect("instance depth 257 must fail");
    assert!(err.contains("256"), "{err}");
}

#[test]
fn rendered_element_count_limit_allows_20000_and_fails_at_20001() {
    assert_eq!(MAX_RENDERED_ELEMENTS, 20_000);
    // 200 Chunk calls * 100 Column elements = 20,000 rendered elements (201 instances).
    let chunks = "Chunk()\n".repeat(200);
    let cols = "Column {}\n".repeat(100);
    let exact = format!(
        "component App {{ view {{ {chunks} }} }}\n\
         component Chunk {{ view {{ {cols} }} }}\n"
    );
    let mut at_limit = live(&exact);
    let frame = prep(&mut at_limit).expect("20,000 elements must succeed");
    assert_eq!(frame.roots().len(), MAX_RENDERED_ELEMENTS);

    let over_src = format!(
        "component App {{ view {{ {chunks} Column {{}} }} }}\n\
         component Chunk {{ view {{ {cols} }} }}\n"
    );
    let mut over = live(&over_src);
    let err = prep(&mut over).err().expect("20,001st element must fail");
    assert!(err.contains("20000"), "{err}");
}

#[test]
fn rendered_element_depth_limit_allows_256_and_fails_at_257() {
    assert_eq!(MAX_RENDERED_ELEMENT_DEPTH, 256);
    // 16 components each nesting 16 Columns (parser depth < 24, instance depth 16, element depth 256).
    let wrap16 = |inner: &str| -> String {
        let mut s = inner.to_owned();
        for _ in 0..16 {
            s = format!("Column {{ {s} }}");
        }
        s
    };
    let build_nested = |extra_leaf: bool| -> String {
        let mut src = String::new();
        for i in 1..16 {
            let body = wrap16(&format!("D{}()", i + 1));
            src.push_str(&format!("component D{i} {{ view {{ {body} }} }}\n"));
        }
        let leaf_inner = if extra_leaf { "Text(\"over\")" } else { "" };
        let body16 = wrap16(leaf_inner);
        src.push_str(&format!("component D16 {{ view {{ {body16} }} }}\n"));
        src
    };

    let mut at_limit = live(&build_nested(false));
    build_frame(&mut at_limit, viewport(), None, None, measure)
        .expect("element depth 256 must prepare and paint");

    let mut over = live(&build_nested(true));
    let err = prep(&mut over).err().expect("element depth 257 must fail");
    assert!(err.contains("256"), "{err}");
}

// ---------------------------------------------------------------------------
// Retained values & Record defaults
// ---------------------------------------------------------------------------

#[test]
fn parent_string_passed_to_many_children_is_charged_once_to_parent_and_reclaims_across_instances() {
    let calls = "Child(label: msg)\n".repeat(12);
    let src = format!(
        r#"
        component App {{
            state msg: string = "0123456789"
            view {{
                Column {{
                    {calls}
                    Button("clear", on_click: {{ msg = "" }})
                    Button("replace", on_click: {{ msg = "abcdefghij" }})
                }}
            }}
        }}
        component Child {{
            prop label: string
            state copied: string = label
            derived alias: string = label
            view {{ Text(alias) }}
        }}
        "#
    );
    // 10-byte per-instance string limit: parent holds "0123456789" (10 bytes), all 12 children
    // share it at zero cost to themselves.
    let mut component = live_with_budget(&src, StringMemoryBudget::new(64, 10));
    prep(&mut component).unwrap();

    assert_eq!(component.string_budget.retained(), 10);
    assert_eq!(
        component.string_budget.generation.retained_string_bytes(),
        10
    );
    let children = instances_of(&component, "Child");
    assert_eq!(children.len(), 12);
    for &cid in &children {
        assert_eq!(component.instance(cid).string_budget.retained(), 0);
    }

    // Also test cross-instance quota reclaim when a child's stale prop memo pins parent's old string.
    let reclaim_src = r#"
        component App {
            state s: string = "123456"
            view {
                Column {
                    Watcher(p: s)
                    Button("swap", on_click: {
                        s = ""
                        s = "abcdef"
                    })
                }
            }
        }
        component Watcher {
            prop p: string
            view { Text(p) }
        }
    "#;
    let mut host = FrameCoordinator::new(live_with_budget(
        reclaim_src,
        StringMemoryBudget::new(64, 6),
    ));
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());
    assert_eq!(host.component.string_budget.retained(), 6);
    // Action sets `s = ""` (leaving Watcher's dirty prop memo pinning "123456") then writes
    // "abcdef" (6 bytes), which must pull Watcher's dirty prop memo to reclaim the 6 bytes.
    click_expect_ok(&mut host, 0);
    assert_eq!(
        host.component.field_value("s"),
        Ok(Value::String(SharedStr::from("abcdef")))
    );
    assert_eq!(host.component.string_budget.retained(), 6);
}

#[test]
fn string_computed_by_child_is_charged_to_child() {
    let src = r#"
        component App {
            state base: string = "abc"
            view {
                Child(shared: base, computed: "{base}!")
            }
        }
        component Child {
            prop shared: string
            prop computed: string
            state own: string = "{shared}-own"
            derived view_text: string = "{shared}-drv"
            view {
                Column {
                    Text(computed)
                    Text(own)
                    Text(view_text)
                }
            }
        }
    "#;
    let mut component = live(src);
    prep(&mut component).unwrap();

    let child_id = instances_of(&component, "Child")[0];
    // Parent owns only "abc" (3 bytes).
    assert_eq!(component.string_budget.retained(), 3);
    // Child owns "abc!" (4) + "abc-own" (7) + "abc-drv" (7) = 18 bytes; `shared` is 0 bytes.
    assert_eq!(component.instance(child_id).string_budget.retained(), 18);
    assert_eq!(
        component.string_budget.generation.retained_string_bytes(),
        21
    );
}

#[test]
fn instances_under_4mib_crossing_16mib_generation_limit_fail_with_earlier_writes_committed() {
    assert_eq!(DEFAULT_MAX_INTERPOLATED_STRING_BYTES, 1024 * 1024);
    assert_eq!(DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES, 4 * 1024 * 1024);
    assert_eq!(
        DEFAULT_MAX_GENERATION_RETAINED_STRING_BYTES,
        16 * 1024 * 1024
    );

    // 511 * 1024 = 523,264 bytes (~0.5 MiB).
    // 5 holders * 3 * (2 * 523,264) = 15,697,920 bytes, plus App's 523,264 = 16,221,184 bytes.
    // Free space left under 16 MiB (16,777,216): 556,032 bytes.
    // Holder #5 writes `a = "{half}!"` (523,265 bytes -> fits, total 16,744,449 <= 16 MiB),
    // then `b = "{half}!"` (523,265 bytes -> total 17,267,714 > 16 MiB -> fails!).
    let seed = "x".repeat(511);
    let src = format!(
        r#"
        component App {{
            state half: string = "{seed}"
            view {{
                Column {{
                    Button("prep", on_click: {{
                        half = "{{half}}{{half}}"
                        half = "{{half}}{{half}}"
                        half = "{{half}}{{half}}"
                        half = "{{half}}{{half}}"
                        half = "{{half}}{{half}}"
                        half = "{{half}}{{half}}"
                        half = "{{half}}{{half}}"
                        half = "{{half}}{{half}}"
                        half = "{{half}}{{half}}"
                        half = "{{half}}{{half}}"
                    }})
                    Holder(half: half)
                    Holder(half: half)
                    Holder(half: half)
                    Holder(half: half)
                    Holder(half: half)
                    LastHolder(half: half)
                }}
            }}
        }}
        component Holder {{
            prop half: string
            state a: string = ""
            state b: string = ""
            state c: string = ""
            view {{
                Button("fill", on_click: {{
                    a = "{{half}}{{half}}"
                    b = "{{half}}{{half}}"
                    c = "{{half}}{{half}}"
                }})
            }}
        }}
        component LastHolder {{
            prop half: string
            state a: string = ""
            state b: string = ""
            state done: int = 0
            view {{
                Button("cross", on_click: {{
                    a = "{{half}}!"
                    b = "{{half}}!"
                    done = 1
                }})
            }}
        }}
        "#
    );

    let mut host = FrameCoordinator::new(live(&src));
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    // Button 0 builds the 523,264-byte string in App. Until the child prop memos are read
    // they still pin the initial 511-byte seed charged to App; each holder click pulls its
    // `half` prop, releasing the seed once the last holder reads it.
    click_expect_ok(&mut host, 0);
    assert_eq!(host.component.string_budget.retained(), 523_264 + 511);

    // Buttons 1..=5 fill 5 Holders, each at 3,139,584 bytes (< 4 MiB per instance).
    let holders = instances_of(&host.component, "Holder");
    assert_eq!(holders.len(), 5);
    for idx in 1..=5 {
        click_expect_ok(&mut host, idx);
        let retained = host
            .component
            .instance(holders[idx - 1])
            .string_budget
            .retained();
        assert_eq!(retained, 3 * 2 * 523_264);
        assert!(retained < DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES);
    }

    // Button 6 (LastHolder) writes `a` (succeeds, and pulls `half` releasing the 511-byte seed)
    // and fails on `b` crossing 16 MiB.
    let err = click_expect_err(&mut host, 6);
    assert!(
        err.contains("16777216"),
        "expected 16 MiB generation string budget error: {err}"
    );
    assert_eq!(host.component.string_budget.retained(), 523_264);
    let last_id = instances_of(&host.component, "LastHolder")[0];
    let last_retained = host.component.instance(last_id).string_budget.retained();
    assert_eq!(last_retained, 523_265);
    assert!(last_retained < DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES);
    let Ok(Value::String(a_val)) = host.component.instance_field_value(last_id, "a") else {
        panic!("expected string `a`");
    };
    assert_eq!(a_val.as_str().len(), 523_265);
    assert_eq!(
        host.component.instance_field_value(last_id, "b"),
        Ok(Value::String(SharedStr::empty()))
    );
    assert_eq!(
        host.component.instance_field_value(last_id, "done"),
        Ok(Value::Int(0))
    );
}

#[test]
fn lists_and_records_count_against_generation_shared_cell_budget() {
    let src = r#"
        record Pair { a: int = 1, b: int = 2 }
        component App {
            state shared: list<int> = [1, 2, 3]
            view {
                Column {
                    Child(xs: shared)
                    Child(xs: shared)
                }
            }
        }
        component Child {
            prop xs: list<int>
            state own: list<int> = [10, 20]
            state pair: Pair = Pair()
            view {
                Button("grow", on_click: { own = own.append(30) })
            }
        }
    "#;
    // Budget of 13 cells:
    // - App.shared: 3 cells (shared by both children at 0 extra cost)
    // - Child#0: own (2) + pair (2) = 4 cells
    // - Child#1: own (2) + pair (2) = 4 cells
    // Initial total: 11 cells.
    let budget =
        StringMemoryBudget::for_instance(1024, 4096, GenerationBudget::with_limits(16_384, 13));
    let mut host = FrameCoordinator::new(live_with_budget(src, budget));
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());
    assert_eq!(host.component.string_budget.generation.retained_cells(), 11);

    // Growing Child#0's list allocates a 3-cell list while the old 2-cell list is still alive:
    // 11 + 3 = 14 > 13 -> fails without changing the retained cell count.
    let err = click_expect_err(&mut host, 0);
    assert!(err.contains("13 cells"), "{err}");
    assert_eq!(host.component.string_budget.generation.retained_cells(), 11);

    // With 14 cells of room, Child#0 grows (11 + 3 = 14, then old 2 released -> 12 cells),
    // and Child#1's grow fails (12 + 3 = 15 > 14), proving both instances share one budget.
    let budget14 =
        StringMemoryBudget::for_instance(1024, 4096, GenerationBudget::with_limits(16_384, 14));
    let mut host14 = FrameCoordinator::new(live_with_budget(src, budget14));
    let (_, err) = render_step(&mut host14);
    assert!(err.is_empty());
    assert_eq!(
        host14.component.string_budget.generation.retained_cells(),
        11
    );
    click_expect_ok(&mut host14, 0);
    assert_eq!(
        host14.component.string_budget.generation.retained_cells(),
        12
    );
    let err = click_expect_err(&mut host14, 1);
    assert!(err.contains("14 cells"), "{err}");
    assert_eq!(
        host14.component.string_budget.generation.retained_cells(),
        12
    );
}

#[test]
fn record_defaults_evaluated_once_per_generation_across_multiple_instances() {
    let mut src = String::from("record R0 { x: int = 7 }\n");
    for i in 1..=20 {
        src.push_str(&format!(
            "record R{i} {{ same: bool = R{}() == R{}() }}\n",
            i - 1,
            i - 1
        ));
    }
    let calls = "Worker()\n".repeat(15);
    src.push_str(&format!(
        "component App {{ state root_r: R20 view {{ Column {{ {calls} }} }} }}\n\
         component Worker {{ prop p: R20 state w = R20() view {{ Text(\"ok\") }} }}\n"
    ));

    let mut component = live(&src);
    // 21 records (R0..=R20), each with 1 default -> 21 evaluations before any instance exists.
    assert_eq!(component.record_default_eval_count(), 21);
    prep(&mut component).unwrap();
    assert_eq!(instances_of(&component, "Worker").len(), 15);
    // Creating 15 child instances that each construct R20 and take its type default evaluates
    // zero additional defaults.
    assert_eq!(component.record_default_eval_count(), 21);
    for wid in instances_of(&component, "Worker") {
        assert_eq!(
            component.instance_field_value(wid, "w"),
            Ok(Value::Record(Compound::new(vec![Value::Bool(true)], 1)))
        );
    }
}

// ---------------------------------------------------------------------------
// Hot reload (coordinator level)
// ---------------------------------------------------------------------------

#[test]
fn hot_reload_inserting_call_shifts_same_component_states_positionally() {
    let before = r#"
        component App {
            view {
                Column {
                    Counter(tag: "A")
                    Counter(tag: "B")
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
    let after = before.replace(
        "Counter(tag: \"A\")",
        "Counter(tag: \"NEW\")\n                    Counter(tag: \"A\")",
    );
    let mut host = FrameCoordinator::from_revision(revision_source(before)).unwrap();
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    // First Counter (A) -> 1, second Counter (B) -> 2.
    click_expect_ok(&mut host, 0);
    click_expect_ok(&mut host, 1);
    click_expect_ok(&mut host, 1);

    host.accept_reload(ReloadUpdate::Ready(revision_source(&after)));
    let (dl, err) = render_step(&mut host);
    assert!(err.is_empty());
    // Inserted call (NEW) takes first old state (1), second (A) takes second old state (2),
    // and third (B) starts fresh (0).
    assert_eq!(draw_texts(&dl), vec!["NEW:1", "A:2", "B:0"]);
}

#[test]
fn hot_reload_calls_to_different_component_are_unaffected() {
    let before = r#"
        component App {
            view {
                Column {
                    Counter()
                    Badge()
                    Counter()
                }
            }
        }
        component Counter {
            state n: int = 0
            view { Button("c:{n}", on_click: { n = n + 1 }) }
        }
        component Badge {
            state b: int = 10
            view { Button("b:{b}", on_click: { b = b + 5 }) }
        }
    "#;
    let after = before.replace(
        "Counter()\n                    Badge()",
        "Counter()\n                    Counter()\n                    Badge()",
    );
    let mut host = FrameCoordinator::from_revision(revision_source(before)).unwrap();
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    click_expect_ok(&mut host, 0); // Counter#0 -> 1
    click_expect_ok(&mut host, 1); // Badge#0 -> 15
    click_expect_ok(&mut host, 2); // Counter#1 -> 1
    click_expect_ok(&mut host, 2); // Counter#1 -> 2

    host.accept_reload(ReloadUpdate::Ready(revision_source(&after)));
    let (dl, err) = render_step(&mut host);
    assert!(err.is_empty());
    assert_eq!(draw_texts(&dl), vec!["c:1", "c:2", "b:15", "c:0"]);
}

#[test]
fn hot_reload_rebound_component_import_starts_fresh() {
    let a_wf = r#"
        pub component Counter {
            state n: int = 0
            view { Button("a:{n}", on_click: { n = n + 1 }) }
        }
    "#;
    let b_wf = r#"
        pub component Counter {
            state n: int = 0
            view { Button("b:{n}", on_click: { n = n + 1 }) }
        }
    "#;
    let app_a = r#"
        import "./a.wf" { Counter }
        component App { view { Counter() } }
    "#;
    let app_b = r#"
        import "./b.wf" { Counter }
        component App { view { Counter() } }
    "#;

    let mut host =
        FrameCoordinator::from_revision(revision_files(&[("app.wf", app_a), ("a.wf", a_wf)]))
            .unwrap();
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    click_expect_ok(&mut host, 0);
    click_expect_ok(&mut host, 0);
    let (dl, _) = render_step(&mut host);
    assert_eq!(draw_texts(&dl), vec!["a:2"]);

    // Rebinding Counter from a.wf to b.wf changes the callee's file in the CallSite.
    host.accept_reload(ReloadUpdate::Ready(revision_files(&[
        ("app.wf", app_b),
        ("b.wf", b_wf),
    ])));
    let (dl, err) = render_step(&mut host);
    assert!(err.is_empty());
    assert_eq!(draw_texts(&dl), vec!["b:0"]);
}

#[test]
fn hot_reload_preserves_sharing_between_two_instances_states() {
    let src = r#"
        record Boxed { label: string = "shared", nums: list<int> = [1, 2, 3] }
        component App {
            state shared_str: string = "hello-shared"
            state shared_box: Boxed = Boxed()
            view {
                Column {
                    Text(shared_str)
                    Child(s: shared_str, b: shared_box)
                }
            }
        }
        component Child {
            prop s: string
            prop b: Boxed
            state captured_s: string = s
            state captured_b: Boxed = b
            view {
                Text(captured_s)
            }
        }
    "#;
    let mut host = FrameCoordinator::from_revision(revision_source(src)).unwrap();
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    let old_gen_bytes = Arc::clone(
        &host
            .component
            .string_budget
            .generation
            .retained_string_bytes,
    );
    let old_cells = host.component.string_budget.generation.retained_cells();
    // "hello-shared" (12) + "shared" (6) = 18 bytes; Boxed (2 fields) + nums (3 elems) = 5 cells.
    assert_eq!(old_gen_bytes.load(Ordering::Acquire), 18);
    assert_eq!(old_cells, 5);

    let edited = src.replace("hello-shared", "unused-new-init");
    host.accept_reload(ReloadUpdate::Ready(revision_source(&edited)));
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    let child_id = instances_of(&host.component, "Child")[0];
    let Ok(Value::String(app_s)) = host.component.field_value("shared_str") else {
        panic!("expected App.shared_str");
    };
    let Ok(Value::String(child_s)) = host.component.instance_field_value(child_id, "captured_s")
    else {
        panic!("expected Child.captured_s");
    };
    assert_eq!(app_s.as_str(), "hello-shared");
    assert!(app_s.ptr_eq(&child_s));
    assert!(Arc::ptr_eq(
        app_s.tracker.as_ref().unwrap(),
        child_s.tracker.as_ref().unwrap()
    ));

    let Ok(Value::Record(app_b)) = host.component.field_value("shared_box") else {
        panic!("expected App.shared_box");
    };
    let Ok(Value::Record(child_b)) = host.component.instance_field_value(child_id, "captured_b")
    else {
        panic!("expected Child.captured_b");
    };
    assert!(app_b.ptr_eq(&child_b));
    drop((app_s, child_s, app_b, child_b));

    // Migrated states keep their sharing (18 bytes, 5 cells), alongside the new generation's own
    // stored `Boxed` defaults ("shared" = 6 bytes, `[1, 2, 3]` = 3 cells), and the old generation
    // dropped to zero.
    assert_eq!(
        host.component
            .string_budget
            .generation
            .retained_string_bytes(),
        24
    );
    assert_eq!(host.component.string_budget.generation.retained_cells(), 8);
    assert_eq!(old_gen_bytes.load(Ordering::Acquire), 0);
}

#[test]
fn hot_reload_failing_child_initializer_rolls_back_and_subsequent_valid_edit_migrates() {
    let v1 = r#"
        component App {
            view { Child() }
        }
        component Child {
            state n: int = 0
            view { Button("v1:{n}", on_click: { n = n + 1 }) }
        }
    "#;
    let broken = r#"
        component App {
            view { Child() }
        }
        component Child {
            state n: int = 0
            state z: int = 0
            state bad: int = 1 / z
            view { Button("broken:{n}", on_click: { n = n + 1 }) }
        }
    "#;
    let repaired = r#"
        component App {
            view { Child() }
        }
        component Child {
            state n: int = 0
            view { Button("v2:{n}", on_click: { n = n + 1 }) }
        }
    "#;

    let mut host = FrameCoordinator::from_revision(revision_source(v1)).unwrap();
    let (_, err) = render_step(&mut host);
    assert!(err.is_empty());

    click_expect_ok(&mut host, 0);
    click_expect_ok(&mut host, 0);
    let active_program = Arc::clone(&host.component.program);

    // Broken child initializer drops candidate and keeps active generation.
    host.accept_reload(ReloadUpdate::Ready(revision_source(broken)));
    let (_, err) = render_step(&mut host);
    assert!(err.contains("reload failed"), "{err}");
    assert!(Arc::ptr_eq(&active_program, &host.component.program));
    assert!(!host.has_pending_reload());

    // Active generation remains interactive; click advances n to 3.
    click_expect_ok(&mut host, 0);
    let (dl, err) = render_step(&mut host);
    assert!(err.is_empty());
    assert_eq!(draw_texts(&dl), vec!["v1:3"]);

    // Following valid edit migrates Child.n == 3 from active generation.
    host.accept_reload(ReloadUpdate::Ready(revision_source(repaired)));
    let (dl, err) = render_step(&mut host);
    assert!(err.is_empty());
    assert_eq!(draw_texts(&dl), vec!["v2:3"]);
}
