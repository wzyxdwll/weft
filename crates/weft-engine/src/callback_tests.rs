//! RFC 0006 callback engine tests: invocation order, unbound root callbacks, argument
//! evaluation, partial-commit failure semantics and the per-action invocation budget.

use std::collections::HashMap;
use std::sync::Arc;

use weft_compiler::analyze_source;
use weft_layout::Size;
use weft_render::FrameStatus;

use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::live::{LiveComponent, MAX_CALLBACK_DEPTH, MAX_CALLBACK_INVOCATIONS};
use crate::value::{StringMemoryBudget, Value};

fn live(src: &str) -> LiveComponent {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.is_empty(), "unexpected diagnostics: {codes:?}");
    let program = Arc::new(analysis.program.expect("validated program"));
    let component = program.runnable_component().expect("runnable component");
    LiveComponent::instantiate(
        program,
        component,
        StringMemoryBudget::new(1 << 20, 4 << 20),
        HashMap::new(),
    )
    .expect("instantiate component")
}

fn act(live: &mut LiveComponent, index: usize) -> Result<(), String> {
    let action = live.component().actions()[index].id();
    live.run_action(action)
}

#[test]
fn root_callback_invoked_between_assignments_commits_both_and_does_nothing_else() {
    let mut live = live(
        r#"
        record Todo { id: int, title: string = "untitled" }
        component App {
            prop on_done: action
            prop on_pick: action(int, float, list<Todo>)
            state first: int = 0
            state second: int = 0
            view {
                Button("go", on_click: {
                    first = 10
                    on_done()
                    on_pick(first, 7 / 2, [Todo(id: first)])
                    second = first + 5
                })
            }
        }
        "#,
    );
    // Callback props occupy no reactive signal slot, and subsequent field lookups still resolve.
    assert!(live.signal_by_name("on_done").is_none());
    assert!(live.signal_by_name("on_pick").is_none());
    assert!(live.signal_by_name("first").is_some());
    assert!(live.signal_by_name("second").is_some());

    act(&mut live, 0).expect("invocation between assignments succeeds");
    assert_eq!(live.field_value("first"), Ok(Value::Int(10)));
    assert_eq!(live.field_value("second"), Ok(Value::Int(15)));
}

#[test]
fn forwarded_on_click_on_unbound_root_callback_is_a_no_op() {
    let src = r#"
        component App {
            prop on_confirm: action
            state count: int = 3
            view {
                Column {
                    Text("{count}")
                    Button("Confirm", on_click: on_confirm)
                }
            }
        }
    "#;
    let mut comp = live(src);
    act(&mut comp, 0).expect("forwarded unbound callback must not fail");
    assert_eq!(comp.field_value("count"), Ok(Value::Int(3)));

    // Also exercise clicking the forwarded button through FrameCoordinator.
    let mut host = FrameCoordinator::new(live(src));
    let mut errors = Vec::new();
    let outcome = host.render_step_with_diag(
        Size {
            width: 300.0,
            height: 200.0,
        },
        |label, size, _, _| Size {
            width: label.len() as f32 * size * 0.5,
            height: size * 1.25,
        },
        |_| Ok(FrameStatus::Rendered),
        &mut errors,
    );
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert!(errors.is_empty());
    let rect = host.hit_buttons[0].rect;
    host.on_cursor_moved(
        f64::from(rect.x + rect.width / 2.0),
        f64::from(rect.y + rect.height / 2.0),
        1.0,
    );
    host.on_mouse_pressed();
    assert!(host.on_mouse_released(&mut errors));
    assert!(errors.is_empty());
    assert_eq!(host.component.field_value("count"), Ok(Value::Int(3)));
}

#[test]
fn failing_statement_after_invocation_keeps_earlier_assignment_committed() {
    let mut live = live(
        r#"
        component App {
            prop on_done: action
            state z: int = 0
            state first: int = 0
            state second: int = 0
            view {
                Button("go", on_click: {
                    first = 7
                    on_done()
                    second = 1 / z
                })
            }
        }
        "#,
    );
    let err = act(&mut live, 0).expect_err("division by zero must fail the action");
    assert!(err.contains("division by zero"), "unexpected error: {err}");
    assert_eq!(live.field_value("first"), Ok(Value::Int(7)));
    assert_eq!(live.field_value("second"), Ok(Value::Int(0)));
}

#[test]
fn failing_callback_argument_stops_action_and_keeps_earlier_assignment_committed() {
    let mut live = live(
        r#"
        component App {
            prop on_pair: action(int, int)
            state z: int = 0
            state xs: list<int> = [10]
            state first: int = 0
            state second: int = 0
            view {
                Column {
                    Button("div0 first arg", on_click: {
                        first = 42
                        on_pair(1 / z, xs.remove_at(9).len())
                        second = 99
                    })
                    Button("div0 second arg", on_click: {
                        first = 55
                        on_pair(first, 1 / z)
                        second = 99
                    })
                }
            }
        }
        "#,
    );
    // Arguments evaluate left to right: the first argument's division by zero fires before the
    // second argument's out-of-range index, stopping the action while keeping `first = 42`.
    let err0 = act(&mut live, 0).expect_err("first failing arg must stop action");
    assert!(
        err0.contains("division by zero"),
        "unexpected error: {err0}"
    );
    assert_eq!(live.field_value("first"), Ok(Value::Int(42)));
    assert_eq!(live.field_value("second"), Ok(Value::Int(0)));

    let err1 = act(&mut live, 1).expect_err("second failing arg must stop action");
    assert!(
        err1.contains("division by zero"),
        "unexpected error: {err1}"
    );
    assert_eq!(live.field_value("first"), Ok(Value::Int(55)));
    assert_eq!(live.field_value("second"), Ok(Value::Int(0)));
}

#[test]
fn invocation_budget_allows_65536_and_fails_at_65537_preserving_earlier_assignment() {
    assert_eq!(MAX_CALLBACK_DEPTH, 64);
    assert_eq!(MAX_CALLBACK_INVOCATIONS, 65_536);

    // Exactly 65,536 invocations succeed, committing both assignments.
    let at_limit_calls = "f() ".repeat(MAX_CALLBACK_INVOCATIONS);
    let at_limit_src = format!(
        "component App {{\n\
             prop f: action\n\
             state a: int = 0\n\
             state b: int = 0\n\
             view {{ Button(\"ok\", on_click: {{ a = 1 {at_limit_calls} b = 2 }}) }}\n\
         }}"
    );
    let mut at_limit = live(&at_limit_src);
    act(&mut at_limit, 0).expect("exactly 65,536 invocations must succeed");
    assert_eq!(at_limit.field_value("a"), Ok(Value::Int(1)));
    assert_eq!(at_limit.field_value("b"), Ok(Value::Int(2)));

    // 1. an assignment;
    // 2. 65,536 invocations of an unbound callback;
    // 3. one more invocation (with a failing argument, to prove limits check before args);
    // 4. a second assignment.
    // Fails at invocation 65,537: the first assignment stays committed, and the second never runs.
    let over_limit_src = format!(
        "component App {{\n\
             prop f: action\n\
             prop g: action(int)\n\
             state z: int = 0\n\
             state a: int = 0\n\
             state b: int = 0\n\
             view {{\n\
                 Column {{\n\
                     Button(\"over\", on_click: {{ a = 1 {at_limit_calls} g(1 / z) b = 2 }})\n\
                     Button(\"after\", on_click: {{ b = 3 }})\n\
                 }}\n\
             }}\n\
         }}"
    );
    let mut over = live(&over_limit_src);
    let err = act(&mut over, 0).expect_err("65,537th invocation must fail");
    assert!(
        err.contains("65536"),
        "expected invocation limit error (checked before arg eval), got: {err}"
    );
    assert_eq!(over.field_value("a"), Ok(Value::Int(1)));
    assert_eq!(over.field_value("b"), Ok(Value::Int(0)));

    // Subsequent actions get a fresh invocation budget and continue to work.
    act(&mut over, 1).expect("subsequent action must get a fresh budget");
    assert_eq!(over.field_value("b"), Ok(Value::Int(3)));
}
