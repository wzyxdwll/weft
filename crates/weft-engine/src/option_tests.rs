//! RFC 0006 M3b `option<T>` engine tests: defaults, equality, methods, short-circuit `unwrap_or`,
//! value size and retained-cell budgets, pattern-branch identity/staging/unmount, and hot reload.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use weft_compiler::{analyze_entry, analyze_source, MemoryResolver};
use weft_layout::Size;
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::frame::{prepare_frame, DEFAULT_MAX_FRAME_TEXT_BYTES};
use crate::live::{LiveComponent, LoopKey};
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{Compound, GenerationBudget, Rebound, StringMemoryBudget, Value};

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

fn live(src: &str) -> Result<LiveComponent, String> {
    live_with_budget(src, StringMemoryBudget::new(1 << 20, 4 << 20))
}

fn live_with_budget(src: &str, budget: StringMemoryBudget) -> Result<LiveComponent, String> {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.is_empty(), "unexpected diagnostics: {codes:?}");
    let program = Arc::new(analysis.program.expect("validated program"));
    let comp = program.runnable_component().expect("runnable component");
    LiveComponent::instantiate(program, comp, budget, HashMap::new())
}

fn revision(src: &str) -> Revision {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.is_empty(), "unexpected diagnostics: {codes:?}");
    let program = Arc::new(analysis.program.expect("validated program"));
    Revision::new(PathBuf::from("entry.wf"), program).expect("runnable component")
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
    assert!(codes.is_empty(), "unexpected diagnostics: {codes:?}");
    let program = Arc::new(analysis.program.expect("validated program"));
    Revision::new(PathBuf::from(files[0].0), program).expect("runnable component")
}

fn act(live: &mut LiveComponent, index: usize) -> Result<(), String> {
    let action = live.component().actions()[index].id();
    live.run_action(action)
}

fn cells(live: &LiveComponent) -> usize {
    live.string_budget.generation.retained_cells()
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

fn some_val(inner: Value) -> Value {
    let size = 1 + inner.size();
    Value::Some(Compound::new(vec![inner], size))
}

#[test]
fn option_defaults_equality_methods_and_short_circuit_unwrap_or() {
    let mut live = live(
        r#"
        record Todo { id: int, title: string = "a" }
        context ctx_opt: option<Todo>
        component App {
            prop p_opt: option<Todo>
            state default_opt: option<int>
            state a: option<int> = some(1)
            state b: option<int> = none
            state ratio: option<float> = some(7 / 2)
            state neg_zero: option<float> = some(-0.0)
            state pos_zero: option<float> = some(0.0)
            state n1: option<option<int>> = some(none)
            state n2: option<option<int>> = some(some(5))
            state n3: option<option<int>> = none
            state z: int = 1
            state fallback: int = 99
            derived bad_div: int = 1 / z
            derived eq_none = b == none && none == b && !(b != none)
            derived eq_some = a == some(1) && some(1) == a && a != some(2) && a != none && none != a
            derived eq_float_zero = neg_zero == pos_zero
            derived eq_nested =
                n1 == some(none)
                && n1 != none
                && n2 == some(some(5))
                && n2 != some(some(6))
                && n2 != n1
                && n3 == none
            derived a_is_some = a.is_some()
            derived a_is_none = a.is_none()
            derived b_is_some = b.is_some()
            derived b_is_none = b.is_none()
            derived n1_is_some = n1.is_some()
            derived n1_is_none = n1.is_none()
            derived short_ok = a.unwrap_or(1 / z)
            derived short_derived = a.unwrap_or(bad_div)
            derived unwrapped_b = b.unwrap_or(fallback)
            derived unwrapped_ratio = ratio.unwrap_or(0)
            inject ctx_opt
            view {
                Column {
                    Button("zero_z", on_click: { z = 0 })
                    Button("clear_a", on_click: { a = none })
                    Button("bump_fallback", on_click: { fallback = 123 })
                }
            }
        }
        "#,
    )
    .expect("instantiate");

    assert_eq!(live.field_value("p_opt"), Ok(Value::None));
    assert_eq!(live.field_value("default_opt"), Ok(Value::None));
    assert_eq!(live.field_value("ctx_opt"), Ok(Value::None));
    assert_eq!(live.field_value("ratio"), Ok(some_val(Value::Float(3.0))));
    assert_eq!(live.field_value("eq_none"), Ok(Value::Bool(true)));
    assert_eq!(live.field_value("eq_some"), Ok(Value::Bool(true)));
    assert_eq!(live.field_value("eq_float_zero"), Ok(Value::Bool(true)));
    assert_eq!(live.field_value("eq_nested"), Ok(Value::Bool(true)));
    assert_eq!(live.field_value("a_is_some"), Ok(Value::Bool(true)));
    assert_eq!(live.field_value("a_is_none"), Ok(Value::Bool(false)));
    assert_eq!(live.field_value("b_is_some"), Ok(Value::Bool(false)));
    assert_eq!(live.field_value("b_is_none"), Ok(Value::Bool(true)));
    assert_eq!(live.field_value("n1_is_some"), Ok(Value::Bool(true)));
    assert_eq!(live.field_value("n1_is_none"), Ok(Value::Bool(false)));

    // Set `z = 0` so both `1 / z` and `bad_div` hold an error, then confirm `unwrap_or` skips
    // them while `a` is `some(1)`.
    act(&mut live, 0).expect("zero_z");
    assert!(live.field_value("bad_div").is_err());
    assert_eq!(live.field_value("short_ok"), Ok(Value::Int(1)));
    assert_eq!(live.field_value("short_derived"), Ok(Value::Int(1)));
    assert_eq!(live.field_value("unwrapped_b"), Ok(Value::Int(99)));
    assert_eq!(live.field_value("unwrapped_ratio"), Ok(Value::Float(3.0)));

    // `derived` still depends on `fallback` inside `unwrap_or(fallback)`.
    act(&mut live, 2).expect("bump_fallback");
    assert_eq!(live.field_value("unwrapped_b"), Ok(Value::Int(123)));

    // Once `a` becomes `none`, the previously skipped `1 / z` and `bad_div` evaluate and fail.
    act(&mut live, 1).expect("clear_a");
    assert!(live.field_value("short_ok").is_err());
    assert!(live.field_value("short_derived").is_err());
}

#[test]
fn some_counts_toward_value_size_and_retained_cell_budgets_and_rebind() {
    // 1. Retained cells: `some([1, 2, 3])` charges 1 + 3 = 4 cells; `none` charges 0.
    let src = r#"
        component App {
            state box_opt: option<list<int>> = none
            view {
                Column {
                    Button("set", on_click: { box_opt = some([1, 2, 3]) })
                    Button("clear", on_click: { box_opt = none })
                }
            }
        }
    "#;
    let tight_ok = StringMemoryBudget::for_instance(
        1 << 20,
        4 << 20,
        GenerationBudget::with_limits(16 << 20, 4),
    );
    let mut live_ok = live_with_budget(src, tight_ok).expect("instantiate with 4 cells");
    assert_eq!(cells(&live_ok), 0);
    act(&mut live_ok, 0).expect("4 cells fits");
    assert_eq!(cells(&live_ok), 4);
    act(&mut live_ok, 1).expect("clear to none");
    assert_eq!(cells(&live_ok), 0);

    // Budget of 3 cells rejects `some([1, 2, 3])` (needs 4) and leaves `box_opt` at `none`.
    let too_tight = StringMemoryBudget::for_instance(
        1 << 20,
        4 << 20,
        GenerationBudget::with_limits(16 << 20, 3),
    );
    let mut live_fail = live_with_budget(src, too_tight).expect("instantiate with 3 cells");
    assert!(act(&mut live_fail, 0).is_err());
    assert_eq!(cells(&live_fail), 0);
    assert_eq!(live_fail.field_value("box_opt"), Ok(Value::None));

    // 2. Reload migration via `rebind` charges 1 + 3 = 4 cells in the new generation.
    act(&mut live_ok, 0).expect("populate before reload");
    assert_eq!(cells(&live_ok), 4);
    let stored = live_ok.field_value("box_opt").expect("stored option");
    assert!(stored.same_binding(&stored));
    assert!(Value::None.same_binding(&Value::None));
    assert!(!Value::None.same_binding(&stored));
    assert_eq!(Value::None.to_string(), "none");
    assert_eq!(stored.to_string(), "some(<list of 3>)");

    // Rebinding `some([1, 2, 3])` into a 3-cell generation budget fails (needs 1 + 3 = 4 cells).
    let rebind_tight = StringMemoryBudget::for_instance(
        1 << 20,
        4 << 20,
        GenerationBudget::with_limits(16 << 20, 3),
    );
    let mut seen = Rebound::default();
    assert!(rebind_tight.rebind(&stored, &mut seen).is_err());

    let edited = src.replace("\"clear\"", "\"reset\"");
    let rev = revision(&edited);
    let (mut migrated, _frame) = live_ok
        .migrate_and_prepare(
            &rev,
            true,
            viewport(),
            DEFAULT_MAX_FRAME_TEXT_BYTES,
            &mut measure,
        )
        .expect("migrate some([1, 2, 3])");
    assert_eq!(cells(&migrated), 4);
    let migrated_val = migrated.field_value("box_opt").expect("migrated box_opt");
    assert!(!stored.same_binding(&migrated_val));
    assert_eq!(
        migrated_val,
        some_val(Value::List(Compound::new(
            vec![Value::Int(1), Value::Int(2), Value::Int(3)],
            3,
        )))
    );

    // 3. Value size limit (65,536): `row` has 256 ints (size 256); `grid` has 255 copies of `row`
    //    (size 255 + 255 * 256 = 65,535); `some(grid)` has size 65,536 (OK); `some(some(grid))`
    //    has size 65,537 (exceeds limit).
    let row_elems = vec!["0"; 256].join(", ");
    let grid_elems = vec!["row"; 255].join(", ");
    let size_src = format!(
        "component App {{\n\
             state row: list<int> = [{row_elems}]\n\
             state grid: list<list<int>> = [{grid_elems}]\n\
             state ok_wrap: option<list<list<int>>> = some(grid)\n\
             state too_big: option<option<list<list<int>>>> = none\n\
             view {{ Button(\"wrap\", on_click: {{ too_big = some(ok_wrap) }}) }}\n\
         }}"
    );
    let mut size_live = live(&size_src).expect("size 65,536 must instantiate");
    let ok_val = size_live
        .field_value("ok_wrap")
        .expect("size 65,536 must succeed");
    assert_eq!(ok_val.size(), 65_536);
    let err = act(&mut size_live, 0).expect_err("size 65,537 must fail");
    assert!(err.contains("65536"), "unexpected error: {err}");
}

#[test]
fn pattern_branch_keeps_instance_identity_updates_props_and_unmounts_on_none() {
    let src = r#"
        component App {
            state picked: option<int> = some(1)
            state fallback: option<int> = some(99)
            state mounts: int = 0
            state unmounts: int = 0
            state reported: int = 0
            view {
                Column {
                    if some(n) = picked {
                        Panel {
                            Text("slot={n}")
                            Counter(
                                value: n,
                                on_mounted: { mounts = mounts + 1 },
                                on_unmounted: { unmounts = unmounts + 1 },
                                on_report: |v| { reported = v + n },
                            )
                        }
                    } else if some(m) = fallback {
                        Text("fallback={m}")
                    } else {
                        Text("empty")
                    }
                    Button("to_2", on_click: { picked = some(2) })
                    Button("to_none", on_click: { picked = none })
                    Button("to_3", on_click: { picked = some(3) })
                    Button("clear_fb", on_click: { fallback = none })
                }
            }
        }
        component Panel {
            view {
                Column {
                    slot
                }
            }
        }
        component Counter {
            prop value: int = 0
            prop on_mounted: action
            prop on_unmounted: action
            prop on_report: action(int)
            state clicks: int = 0
            on_mount { on_mounted() }
            on_unmount { on_unmounted() }
            view {
                Column {
                    Text("val={value} clicks={clicks}")
                    Button("inc", on_click: { clicks = clicks + 1 })
                    Button("report", on_click: { on_report(value) })
                }
            }
        }
    "#;
    let mut host = FrameCoordinator::from_revision(revision(src)).unwrap();

    // Frame 1: `picked = some(1)`. Counter mounts once.
    let dl1 = render_ok(&mut host);
    assert!(draw_texts(&dl1).contains(&"slot=1".to_string()));
    assert!(draw_texts(&dl1).contains(&"val=1 clicks=0".to_string()));
    assert_eq!(host.component.field_value("mounts"), Ok(Value::Int(1)));
    assert_eq!(host.component.field_value("unmounts"), Ok(Value::Int(0)));

    // Verify Counter's button and instance carry zero keys from the pattern branch.
    assert!(host.hit_buttons[0].keys.is_empty());

    // Click Counter's "inc" (button 0) and "report" (button 1).
    click_ok(&mut host, 0);
    click_ok(&mut host, 1);
    assert_eq!(host.component.field_value("reported"), Ok(Value::Int(2)));
    let dl2 = render_ok(&mut host);
    assert!(draw_texts(&dl2).contains(&"val=1 clicks=1".to_string()));

    // Change `picked` from `some(1)` to `some(2)` (button 2: "to_2").
    // Counter MUST keep `clicks = 1`, update `value = 2`, and run NO mount/unmount hooks.
    click_ok(&mut host, 2);
    let dl3 = render_ok(&mut host);
    assert!(draw_texts(&dl3).contains(&"slot=2".to_string()));
    assert!(draw_texts(&dl3).contains(&"val=2 clicks=1".to_string()));
    assert_eq!(host.component.field_value("mounts"), Ok(Value::Int(1)));
    assert_eq!(host.component.field_value("unmounts"), Ok(Value::Int(0)));

    // Callback inside pattern branch also observes the updated `n = 2` (2 + 2 = 4).
    click_ok(&mut host, 1);
    assert_eq!(host.component.field_value("reported"), Ok(Value::Int(4)));

    // Switch `picked` to `none` (button 3: "to_none"): branch falls through to `else if some(m) = fallback`,
    // Counter detaches and runs `on_unmount`.
    click_ok(&mut host, 3);
    let dl4 = render_ok(&mut host);
    assert!(draw_texts(&dl4).contains(&"fallback=99".to_string()));
    assert!(!draw_texts(&dl4).iter().any(|t| t.starts_with("val=")));
    assert_eq!(host.component.field_value("mounts"), Ok(Value::Int(1)));
    assert_eq!(host.component.field_value("unmounts"), Ok(Value::Int(1)));

    // Clear `fallback` too (button 3: "clear_fb" since Counter's 2 buttons are gone: to_2=0, to_none=1, to_3=2, clear_fb=3).
    click_ok(&mut host, 3);
    let dl5 = render_ok(&mut host);
    assert!(draw_texts(&dl5).contains(&"empty".to_string()));

    // Switch `picked` back to `some(3)` (button 2: "to_3"): fresh Counter mounts with `clicks = 0`.
    click_ok(&mut host, 2);
    let dl6 = render_ok(&mut host);
    assert!(draw_texts(&dl6).contains(&"val=3 clicks=0".to_string()));
    assert_eq!(host.component.field_value("mounts"), Ok(Value::Int(2)));
    assert_eq!(host.component.field_value("unmounts"), Ok(Value::Int(1)));
}

#[test]
fn abandoned_preparation_keeps_submitted_pattern_binding_for_buttons_and_props() {
    let src = r#"
        component App {
            state picked: option<int> = some(10)
            state seen: int = 0
            state bad_keys: list<int> = [1, 2]
            view {
                Column {
                    if some(x) = picked {
                        Button("capture", on_click: { seen = x })
                        Child(v: x)
                    }
                    for k in bad_keys key k {
                        Text("k={k}")
                    }
                    Button("to_20", on_click: { picked = some(20) })
                    Button("to_30_bad", on_click: {
                        picked = some(30)
                        bad_keys = [1, 1]
                    })
                    Button("fix_keys", on_click: { bad_keys = [1, 2] })
                }
            }
        }
        component Child {
            prop v: int = 0
            view { Text("child={v}") }
        }
    "#;
    let mut host = FrameCoordinator::from_revision(revision(src)).unwrap();

    // 1. Submit initial frame with `picked = some(10)`.
    let dl1 = render_ok(&mut host);
    assert!(draw_texts(&dl1).contains(&"child=10".to_string()));

    // 2. Change `picked` to `some(20)`, then prepare a frame that is NOT submitted (Skipped).
    click_ok(&mut host, 1); // "to_20"
    let (_dl_skipped, err, outcome) = render_with_status(&mut host, FrameStatus::Skipped);
    assert!(err.is_empty(), "{err}");
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));

    // Clicking "capture" (button 0) on the still-submitted frame MUST read `x = 10`, not `20`.
    click_ok(&mut host, 0);
    assert_eq!(host.component.field_value("seen"), Ok(Value::Int(10)));

    // 3. Change `picked` to `some(30)` AND break `bad_keys` so the next preparation FAILS late.
    click_ok(&mut host, 2); // "to_30_bad"
    let (_dl_fail, fail_err, _outcome) = render_with_status(&mut host, FrameStatus::Rendered);
    assert!(
        fail_err.contains("duplicate key"),
        "expected duplicate key error, got: {fail_err}"
    );

    // Clicking "capture" on the old submitted frame STILL reads `x = 10`.
    click_ok(&mut host, 0);
    assert_eq!(host.component.field_value("seen"), Ok(Value::Int(10)));

    // 4. Repair `bad_keys`, submit the new frame (`picked = some(30)`), then click "capture".
    click_ok(&mut host, 3); // "fix_keys"
    let dl_ok = render_ok(&mut host);
    assert!(draw_texts(&dl_ok).contains(&"child=30".to_string()));
    click_ok(&mut host, 0);
    assert_eq!(host.component.field_value("seen"), Ok(Value::Int(30)));
}

#[test]
fn option_state_survives_unrelated_reload_and_resets_when_record_changes() {
    let model_v1 = "pub record Todo { id: int, title: string = \"a\" }\n";
    let app_v1 = r#"
        import "./model.wf" { Todo }
        component App {
            state picked: option<Todo> = none
            state nums: option<list<int>> = none
            view {
                Column {
                    Text("v1")
                    if some(t) = picked {
                        Text(t.id)
                        Text(t.title)
                    } else {
                        Text("picked:none")
                    }
                    Button("pick", on_click: {
                        picked = some(Todo(id: 7, title: "Milk"))
                        nums = some([10, 20, 30])
                    })
                }
            }
        }
    "#;

    let mut host = FrameCoordinator::from_revision(revision_graph(&[
        ("app.wf", app_v1),
        ("model.wf", model_v1),
    ]))
    .unwrap();
    let dl1 = render_ok(&mut host);
    assert!(draw_texts(&dl1).contains(&"picked:none".to_string()));

    // Populate `picked` and `nums`.
    click_ok(&mut host, 0);
    let dl2 = render_ok(&mut host);
    assert!(draw_texts(&dl2).contains(&"7".to_string()));
    assert!(draw_texts(&dl2).contains(&"Milk".to_string()));
    // Retained cells: `picked` has `some` (1) + `Todo` (2) = 3; `nums` has `some` (1) + list (3) = 4; total = 7.
    assert_eq!(cells(&host.component), 7);

    // Unrelated edit in `app.wf`: both `picked` and `nums` survive, with all 7 cells re-charged.
    let app_v2 = app_v1.replace("Text(\"v1\")", "Text(\"v2\")");
    host.accept_reload(ReloadUpdate::Ready(revision_graph(&[
        ("app.wf", &app_v2),
        ("model.wf", model_v1),
    ])));
    let dl3 = render_ok(&mut host);
    assert!(draw_texts(&dl3).contains(&"v2".to_string()));
    assert!(draw_texts(&dl3).contains(&"7".to_string()));
    assert!(draw_texts(&dl3).contains(&"Milk".to_string()));
    assert_eq!(cells(&host.component), 7);

    // Change `Todo` in `model.wf`: `picked: option<Todo>` resets to `none`, while `nums` survives (4 cells).
    let model_v2 = "pub record Todo { id: int, title: string = \"a\", done: bool = false }\n";
    host.accept_reload(ReloadUpdate::Ready(revision_graph(&[
        ("app.wf", &app_v2),
        ("model.wf", model_v2),
    ])));
    let dl4 = render_ok(&mut host);
    assert!(draw_texts(&dl4).contains(&"picked:none".to_string()));
    assert_eq!(host.component.field_value("picked"), Ok(Value::None));
    assert_eq!(
        host.component.field_value("nums"),
        Ok(some_val(Value::List(Compound::new(
            vec![Value::Int(10), Value::Int(20), Value::Int(30)],
            3,
        ))))
    );
    assert_eq!(cells(&host.component), 4);
}

#[test]
fn prepare_frame_exposes_pattern_branch_without_adding_layout_nodes_or_for_keys() {
    let src = r#"
        component App {
            state items: list<int> = [10, 20]
            state prefix: option<string> = some("A")
            state last: string = ""
            view {
                Column {
                    for id in items key id {
                        if some(p) = prefix {
                            Button("btn-{p}-{id}", on_click: { last = "{p}:{id}" })
                            RowItem(tag: "{p}-{id}")
                        }
                    }
                    Button("swap_prefix", on_click: { prefix = some("B") })
                }
            }
        }
        component RowItem {
            prop tag: string = ""
            state hits: int = 0
            view {
                Row {
                    Text("{tag}:{hits}")
                    Button("hit", on_click: { hits = hits + 1 })
                }
            }
        }
    "#;
    let mut host = FrameCoordinator::from_revision(revision(src)).unwrap();
    let dl1 = render_ok(&mut host);
    assert!(draw_texts(&dl1).contains(&"A-10:0".to_string()));
    assert!(draw_texts(&dl1).contains(&"A-20:0".to_string()));

    // Inside `for id in items key id { if some(p) = prefix { Button(...) RowItem(...) } }`:
    // - App's buttons (indices 0 and 2) carry ONLY the 1 `for` key (`10` and `20`), no pattern key.
    assert_eq!(host.hit_buttons[0].keys.as_ref(), &[LoopKey::Int(10)]);
    assert_eq!(host.hit_buttons[2].keys.as_ref(), &[LoopKey::Int(20)]);

    // Click App's first button (0), then RowItem's first "hit" button (1), then "swap_prefix" (4).
    // Both RowItems keep their identity (first keeps `hits = 1`) and update `tag` to `"B-..."`.
    click_ok(&mut host, 0);
    assert_eq!(
        host.component.field_value("last"),
        Ok(Value::String("A:10".into()))
    );
    click_ok(&mut host, 1);
    click_ok(&mut host, 4); // "swap_prefix"
    let dl2 = render_ok(&mut host);
    assert!(draw_texts(&dl2).contains(&"B-10:1".to_string()));
    assert!(draw_texts(&dl2).contains(&"B-20:0".to_string()));
    click_ok(&mut host, 0);
    assert_eq!(
        host.component.field_value("last"),
        Ok(Value::String("B:10".into()))
    );

    // Also exercise `prepare_frame` directly and confirm no extra layout wrapper node is inserted.
    let frame = prepare_frame(
        &mut host.component,
        viewport(),
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        measure,
    )
    .expect("prepare_frame");
    let root = frame.roots().next().expect("Column root");
    assert_eq!(root.tag(), "Column");
    // Column children: 2 * (Button + RowItem's Row) + 1 swap_prefix Button = 5 children.
    assert_eq!(root.children().count(), 5);
    host.component.abandon_preparation();
}

#[test]
fn press_in_pattern_branch_survives_value_change_and_follows_commit_or_abandon() {
    let src = r#"
        component App {
            state picked: option<int> = some(1)
            state seen: int = 0
            state runs: int = 0
            view {
                Column {
                    if some(x) = picked {
                        Button("use", on_click: {
                            seen = x
                            runs = runs + 1
                        }).width(100).height(30).bg(#112233).hover_bg(#aabbcc)
                    }
                    Button("set2", on_click: { picked = some(2) })
                }
            }
        }
    "#;

    // 1. Submitted case: button keeps its occurrence and rectangle across `some(1)` -> `some(2)`,
    //    stays hovered and pressed, and release runs the action once with `2`.
    let mut host = FrameCoordinator::from_revision(revision(src)).unwrap();
    let _ = render_ok(&mut host);
    let initial_rect = host.hit_buttons[0].rect;
    let set2_action = host.hit_buttons[1].action.unwrap();

    hover_button(&mut host, 0);
    host.on_mouse_pressed();

    host.component.run_action(set2_action).unwrap();
    let dl = render_ok(&mut host);
    assert_eq!(host.hit_buttons[0].rect, initial_rect);
    assert_eq!(host.pointer.hovered_button, host.button_occurrence(0));
    assert_eq!(host.pointer.pressed_button, host.button_occurrence(0));
    let fill = dl
        .commands()
        .iter()
        .find_map(|cmd| match cmd {
            PaintCommand::FillRoundedRect { rect, color, .. } if *rect == initial_rect => {
                Some(*color)
            }
            _ => None,
        })
        .expect("button fill");
    assert_eq!(fill, Color::from_rgb8(0xaa, 0xbb, 0xcc));

    let mut errs = Vec::new();
    assert!(host.on_mouse_released(&mut errs));
    assert!(errs.is_empty(), "{}", String::from_utf8_lossy(&errs));
    assert_eq!(host.component.field_value("seen"), Ok(Value::Int(2)));
    assert_eq!(host.component.field_value("runs"), Ok(Value::Int(1)));

    // A second release without a new press changes nothing.
    assert!(host.on_mouse_released(&mut errs));
    assert!(errs.is_empty());
    assert_eq!(host.component.field_value("seen"), Ok(Value::Int(2)));
    assert_eq!(host.component.field_value("runs"), Ok(Value::Int(1)));

    // 2. Abandoned case: preparation after the change is skipped, so release reads `1`.
    let mut host_skip = FrameCoordinator::from_revision(revision(src)).unwrap();
    let _ = render_ok(&mut host_skip);
    let set2_action = host_skip.hit_buttons[1].action.unwrap();

    hover_button(&mut host_skip, 0);
    host_skip.on_mouse_pressed();

    host_skip.component.run_action(set2_action).unwrap();
    let (_, err, outcome) = render_with_status(&mut host_skip, FrameStatus::Skipped);
    assert!(err.is_empty(), "{err}");
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));

    let mut errs = Vec::new();
    assert!(host_skip.on_mouse_released(&mut errs));
    assert!(errs.is_empty(), "{}", String::from_utf8_lossy(&errs));
    assert_eq!(host_skip.component.field_value("seen"), Ok(Value::Int(1)));
    assert_eq!(host_skip.component.field_value("runs"), Ok(Value::Int(1)));
}

#[test]
fn aliased_some_strings_are_charged_once_to_the_new_generation() {
    let src =
        r#"component A { state a = some("abcd") state b = a view { Text(b.unwrap_or("")) } }"#;
    let mut host = FrameCoordinator::from_revision(revision(src)).unwrap();
    render_ok(&mut host);
    let old_budget = Arc::clone(&host.component.string_budget.retained_bytes);
    host.component.string_budget.max_total_bytes = 4;
    host.accept_reload(ReloadUpdate::Ready(revision(
        &src.replace("abcd", "edited"),
    )));
    render_ok(&mut host);

    let Value::Some(a_cells) = host.component.field_value("a").unwrap() else {
        panic!("expected `some` in `a`");
    };
    let Value::Some(b_cells) = host.component.field_value("b").unwrap() else {
        panic!("expected `some` in `b`");
    };
    assert!(a_cells.ptr_eq(&b_cells));
    let Value::String(a_str) = &a_cells.items()[0] else {
        panic!("expected string inside `a`");
    };
    let Value::String(b_str) = &b_cells.items()[0] else {
        panic!("expected string inside `b`");
    };
    assert_eq!(a_str.as_str(), "abcd");
    assert!(a_str.ptr_eq(b_str));
    assert!(Arc::ptr_eq(
        a_str.tracker.as_ref().unwrap(),
        b_str.tracker.as_ref().unwrap()
    ));
    assert_eq!(host.component.string_budget.retained(), 4);
    assert_eq!(old_budget.load(Ordering::Acquire), 0);
}

#[test]
fn press_on_keyed_button_in_pattern_branch_cancels_when_key_changes() {
    let src = r#"
        component App {
            state selected: option<int> = some(1)
            state count: int = 0
            view {
                Column {
                    if some(x) = selected {
                        for k in [x] key k {
                            Button("item-{k}", on_click: { count = count + 1 })
                                .width(100)
                                .height(30)
                        }
                    }
                    Button("set2", on_click: { selected = some(2) })
                }
            }
        }
    "#;

    let mut host = FrameCoordinator::from_revision(revision(src)).unwrap();
    let _ = render_ok(&mut host);
    assert_eq!(host.hit_buttons[0].keys.as_ref(), &[LoopKey::Int(1)]);
    let set2_action = host.hit_buttons[1].action.unwrap();

    hover_button(&mut host, 0);
    host.on_mouse_pressed();

    host.component.run_action(set2_action).unwrap();
    let _ = render_ok(&mut host);
    assert_eq!(host.hit_buttons[0].keys.as_ref(), &[LoopKey::Int(2)]);

    let mut errs = Vec::new();
    assert!(host.on_mouse_released(&mut errs));
    assert!(errs.is_empty(), "{}", String::from_utf8_lossy(&errs));
    assert_eq!(host.component.field_value("count"), Ok(Value::Int(0)));
}
