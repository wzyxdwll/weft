//! Budget accounting of stored record and context defaults (RFC 0007 Limits):
//! charging at instantiation, budget enforcement on record/context/string defaults,
//! zero-cost sharing by instances, release on generation drop, and hot-reload rollback.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use weft_compiler::{analyze_entry, analyze_source, MemoryResolver};
use weft_layout::Size;
use weft_render::FrameStatus;

use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::live::LiveComponent;
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{Compound, GenerationBudget, StringMemoryBudget, Value};

fn live(src: &str) -> Result<LiveComponent, String> {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    let component = program.runnable_component().expect("runnable component");
    LiveComponent::new(program, component)
}

fn live_with_budget(src: &str, budget: StringMemoryBudget) -> Result<LiveComponent, String> {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    let component = program.runnable_component().expect("runnable component");
    LiveComponent::instantiate(program, component, budget, HashMap::new())
}

fn revision(files: &[(&str, &str)]) -> Revision {
    let resolver = MemoryResolver {
        files: files
            .iter()
            .map(|(path, src)| (path.into(), (*src).to_string()))
            .collect(),
    };
    let analysis = analyze_entry(&resolver, Path::new(files[0].0)).unwrap();
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = analysis.program.expect("validated program");
    Revision::new("entry.wf".into(), Arc::new(program)).expect("runnable component")
}

fn render_step(host: &mut FrameCoordinator) -> String {
    let mut errors = Vec::new();
    let outcome = host.render_step_with_diag(
        Size {
            width: 400.0,
            height: 300.0,
        },
        |label, size, _, _| Size {
            width: label.len() as f32 * size * 0.5,
            height: size * 1.25,
        },
        |_| Ok(FrameStatus::Rendered),
        &mut errors,
    );
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    String::from_utf8(errors).unwrap()
}

fn click(host: &mut FrameCoordinator, button: usize) {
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

fn compound(value: &Value) -> &Compound {
    match value {
        Value::List(items) | Value::Record(items) => items,
        _ => panic!("expected a list or record"),
    }
}

#[test]
fn stored_record_and_context_defaults_are_charged_to_generation_at_instantiation() {
    let rec_only = live(
        r#"
        record R { a: list<int> = [1, 2, 3], s: string = "abc", }
        component App {
            view { Text("ok") }
        }
        "#,
    )
    .expect("instantiate record defaults");
    assert_eq!(rec_only.string_budget.generation.retained_cells(), 3);
    assert_eq!(rec_only.string_budget.generation.retained_string_bytes(), 3);
    assert_eq!(rec_only.string_budget.retained(), 0);

    // A context default list adds its cells to the generation total while keeping root retained 0.
    let with_ctx_list = live(
        r#"
        record R { a: list<int> = [1, 2, 3], s: string = "abc", }
        context items: list<int> = [10, 20]
        component App {
            view { Text("ok") }
        }
        "#,
    )
    .expect("instantiate record and context list defaults");
    assert_eq!(with_ctx_list.string_budget.generation.retained_cells(), 5);
    assert_eq!(
        with_ctx_list
            .string_budget
            .generation
            .retained_string_bytes(),
        3
    );
    assert_eq!(with_ctx_list.string_budget.retained(), 0);

    // A context without a default expression charges its type default record (2 fields) while
    // sharing the stored record field defaults at no cost, and a chained record default does not
    // double-charge allocations it reads from earlier defaults.
    let with_implicit_and_chain = live(
        r#"
        record R { a: list<int> = [1, 2, 3], s: string = "abc", }
        record S { alias: list<int> = R().a, grown: list<int> = R().a.append(4), }
        context implicit_r: R
        context note: string = "xy"
        component App {
            view { Text("ok") }
        }
        "#,
    )
    .expect("instantiate chained and implicit defaults");
    // Cells: R.a (3) + S.alias (0, shared) + S.grown (4) + implicit_r (2 record fields) = 9.
    // Strings: R.s ("abc", 3) + note ("xy", 2) = 5.
    assert_eq!(
        with_implicit_and_chain
            .string_budget
            .generation
            .retained_cells(),
        9
    );
    assert_eq!(
        with_implicit_and_chain
            .string_budget
            .generation
            .retained_string_bytes(),
        5
    );
    assert_eq!(with_implicit_and_chain.string_budget.retained(), 0);

    // Stored default strings are checked against the generation string budget, not any instance's
    // per-instance string limit (here 4 bytes < 6-byte default <= 16-byte generation limit).
    let tight_instance =
        StringMemoryBudget::for_instance(64, 4, GenerationBudget::with_limits(16, 100));
    let over_instance_cap = live_with_budget(
        r#"
        record BigStr { s: string = "123456" }
        component App {
            state alias: string = BigStr().s
            view { Text(alias) }
        }
        "#,
        tight_instance,
    )
    .expect("default exceeding per-instance string limit fits generation limit");
    assert_eq!(
        over_instance_cap
            .string_budget
            .generation
            .retained_string_bytes(),
        6
    );
    assert_eq!(over_instance_cap.string_budget.retained(), 0);
}

#[test]
fn defaults_exceeding_generation_budgets_fail_instantiation_and_release_charges() {
    let sixty = format!("[{}0]", "0, ".repeat(59));

    // 1. Record defaults exceeding the generation cell limit name the second field and its record.
    let gen_rec_cells = GenerationBudget::with_limits(1024, 100);
    let rec_cells_err = live_with_budget(
        &format!(
            r#"
            record R {{ a: list<int> = {sixty} }}
            record S {{ b: list<int> = R().a.set_at(0, 1) }}
            component App {{ view {{ Text("ok") }} }}
            "#
        ),
        StringMemoryBudget::for_instance(64, 64, gen_rec_cells.clone()),
    )
    .err()
    .expect("120 cells must exceed 100-cell generation budget");
    assert!(
        rec_cells_err.starts_with("default of field `b` of record `S` failed: "),
        "unexpected error: {rec_cells_err}"
    );
    assert!(
        rec_cells_err.contains("100 cells"),
        "expected cell budget message: {rec_cells_err}"
    );
    assert_eq!(gen_rec_cells.retained_cells(), 0);
    assert_eq!(gen_rec_cells.retained_string_bytes(), 0);

    // 2. Context default expression exceeding the generation cell limit names the context.
    let gen_ctx_cells = GenerationBudget::with_limits(1024, 100);
    let ctx_cells_err = live_with_budget(
        &format!(
            r#"
            record R {{ a: list<int> = {sixty} }}
            context copied: list<int> = R().a.set_at(0, 1)
            component App {{ view {{ Text("ok") }} }}
            "#
        ),
        StringMemoryBudget::for_instance(64, 64, gen_ctx_cells.clone()),
    )
    .err()
    .expect("120 cells must exceed 100-cell generation budget");
    assert!(
        ctx_cells_err.starts_with("default of context `copied` failed: "),
        "unexpected error: {ctx_cells_err}"
    );
    assert!(
        ctx_cells_err.contains("100 cells"),
        "expected cell budget message: {ctx_cells_err}"
    );
    assert_eq!(gen_ctx_cells.retained_cells(), 0);

    // 2b. Implicit type default on a context without a default expression also respects the limit.
    let ninety_nine = format!("[{}0]", "0, ".repeat(98));
    let gen_implicit_ctx = GenerationBudget::with_limits(1024, 100);
    let implicit_ctx_err = live_with_budget(
        &format!(
            r#"
            record R {{ a: list<int> = {ninety_nine}, tag: int = 1 }}
            context implicit_r: R
            component App {{ view {{ Text("ok") }} }}
            "#
        ),
        StringMemoryBudget::for_instance(64, 64, gen_implicit_ctx.clone()),
    )
    .err()
    .expect("99 + 2 record cells must exceed 100-cell generation budget");
    assert!(
        implicit_ctx_err.starts_with("default of context `implicit_r` failed: "),
        "unexpected error: {implicit_ctx_err}"
    );
    assert!(
        implicit_ctx_err.contains("100 cells"),
        "expected cell budget message: {implicit_ctx_err}"
    );
    assert_eq!(gen_implicit_ctx.retained_cells(), 0);

    // 3. Default strings exceeding a small generation string limit fail and release charges.
    let gen_rec_str = GenerationBudget::with_limits(10, 100);
    let rec_str_err = live_with_budget(
        r#"
        record A { s: string = "123456" }
        record B { t: string = "abcdef" }
        component App { view { Text("ok") } }
        "#,
        StringMemoryBudget::for_instance(64, 64, gen_rec_str.clone()),
    )
    .err()
    .expect("12 bytes must exceed 10-byte generation string budget");
    assert!(
        rec_str_err.starts_with("default of field `t` of record `B` failed: "),
        "unexpected error: {rec_str_err}"
    );
    assert!(
        rec_str_err
            .contains("generation retained string memory exceeded maximum budget (10 bytes)"),
        "expected generation string budget message: {rec_str_err}"
    );
    assert_eq!(gen_rec_str.retained_string_bytes(), 0);

    let gen_ctx_str = GenerationBudget::with_limits(10, 100);
    let ctx_str_err = live_with_budget(
        r#"
        record A { s: string = "123456" }
        context banner: string = "abcdef"
        component App { view { Text("ok") } }
        "#,
        StringMemoryBudget::for_instance(64, 64, gen_ctx_str.clone()),
    )
    .err()
    .expect("12 bytes must exceed 10-byte generation string budget");
    assert!(
        ctx_str_err.starts_with("default of context `banner` failed: "),
        "unexpected error: {ctx_str_err}"
    );
    assert!(
        ctx_str_err
            .contains("generation retained string memory exceeded maximum budget (10 bytes)"),
        "expected generation string budget message: {ctx_str_err}"
    );
    assert_eq!(gen_ctx_str.retained_string_bytes(), 0);
}

#[test]
fn instances_share_stored_default_allocations_and_pay_only_for_new_allocations() {
    let base = live(
        r#"
        record R { a: list<int> = [1, 2, 3], s: string = "abc", }
        component App {
            view { Text("ok") }
        }
        "#,
    )
    .expect("base");
    let base_cells = base.string_budget.generation.retained_cells();
    let base_bytes = base.string_budget.generation.retained_string_bytes();
    assert_eq!(
        (base_cells, base_bytes, base.string_budget.retained()),
        (3, 3, 0)
    );

    // `state xs: list<int> = R().a` shares the stored list and adds 0 cells.
    let with_xs = live(
        r#"
        record R { a: list<int> = [1, 2, 3], s: string = "abc", }
        component App {
            state xs: list<int> = R().a
            view { Text("ok") }
        }
        "#,
    )
    .expect("with xs");
    assert_eq!(
        with_xs.string_budget.generation.retained_cells(),
        base_cells
    );
    assert_eq!(
        with_xs.string_budget.generation.retained_string_bytes(),
        base_bytes
    );
    assert_eq!(with_xs.string_budget.retained(), 0);

    // `state t: R = R()` adds only the record's own 2 fields and shares `a` and `s`.
    let with_t = live(
        r#"
        record R { a: list<int> = [1, 2, 3], s: string = "abc", }
        component App {
            state t: R = R()
            view { Text("ok") }
        }
        "#,
    )
    .expect("with t");
    assert_eq!(
        with_t.string_budget.generation.retained_cells(),
        base_cells + 2
    );
    assert_eq!(
        with_t.string_budget.generation.retained_string_bytes(),
        base_bytes
    );
    assert_eq!(with_t.string_budget.retained(), 0);

    // `state u: list<int> = R().a.append(4)` allocates a new 4-element list and adds 4 cells.
    let with_u = live(
        r#"
        record R { a: list<int> = [1, 2, 3], s: string = "abc", }
        component App {
            state u: list<int> = R().a.append(4)
            view { Text("ok") }
        }
        "#,
    )
    .expect("with u");
    assert_eq!(
        with_u.string_budget.generation.retained_cells(),
        base_cells + 4
    );
    assert_eq!(
        with_u.string_budget.generation.retained_string_bytes(),
        base_bytes
    );
    assert_eq!(with_u.string_budget.retained(), 0);

    // Combined in one root: `xs` and `t.a` point to the exact same stored allocation, and total
    // generation cells are 3 (stored `R.a`) + 0 (`xs`) + 2 (`t`) + 4 (`u`) = 9.
    let mut all = live(
        r#"
        record R { a: list<int> = [1, 2, 3], s: string = "abc", }
        component App {
            state xs: list<int> = R().a
            state t: R = R()
            state u: list<int> = R().a.append(4)
            view { Text("ok") }
        }
        "#,
    )
    .expect("with all");
    assert_eq!(all.string_budget.generation.retained_cells(), 9);
    assert_eq!(all.string_budget.generation.retained_string_bytes(), 3);
    assert_eq!(all.string_budget.retained(), 0);
    let xs_val = all.field_value("xs").unwrap();
    let t_val = all.field_value("t").unwrap();
    let u_val = all.field_value("u").unwrap();
    assert!(compound(&xs_val).ptr_eq(compound(&compound(&t_val).items()[0])));
    assert!(!compound(&xs_val).ptr_eq(compound(&u_val)));
}

#[test]
fn dropping_generation_releases_stored_default_charges() {
    let live = live(
        r#"
        record R { a: list<int> = [1, 2, 3], s: string = "abc", }
        context items: list<int> = [10, 20]
        context label: string = "hello"
        context implicit_r: R
        component App {
            view { Text("ok") }
        }
        "#,
    )
    .expect("instantiate");
    let generation = live.string_budget.generation.clone();
    // 3 (`R.a`) + 2 (`items`) + 2 (`implicit_r` fields) = 7 cells; 3 (`R.s`) + 5 (`label`) = 8 bytes.
    assert_eq!(generation.retained_cells(), 7);
    assert_eq!(generation.retained_string_bytes(), 8);
    assert_eq!(live.string_budget.retained(), 0);

    drop(live);
    assert_eq!(generation.retained_cells(), 0);
    assert_eq!(generation.retained_string_bytes(), 0);
}

#[test]
fn reload_with_over_budget_defaults_keeps_current_generation_and_recovers() {
    let v1 = r#"
        component App {
            state count: int = 0
            view {
                Column {
                    Text("Count: {count}")
                    Button("inc", on_click: { count = count + 1 })
                }
            }
        }
    "#;
    let mut host = FrameCoordinator::from_revision(revision(&[("app.wf", v1)])).unwrap();
    assert!(render_step(&mut host).is_empty());
    click(&mut host, 0);
    assert_eq!(host.component.field_value("count"), Ok(Value::Int(1)));

    // Generate an over-budget revision: 4,096-element list + 257 records copying it with `set_at`
    // (1,056,768 cells total, exceeding the 1,048,576-cell generation budget at C255).
    let zeros = format!("[{}0]", "0, ".repeat(4095));
    let mut over_budget = format!("record Big {{ a: list<int> = {zeros} }}\n");
    for n in 0..257 {
        over_budget.push_str(&format!(
            "record C{n} {{ c: list<int> = Big().a.set_at(0, {n}) }}\n"
        ));
    }
    over_budget.push_str(v1);

    let active = Arc::clone(&host.component.program);
    host.accept_reload(ReloadUpdate::Ready(revision(&[("app.wf", &over_budget)])));
    let errors = render_step(&mut host);
    assert!(
        errors.contains("reload failed"),
        "expected reload failure diagnostic, got: {errors}"
    );
    assert!(
        errors.contains("default of field `c` of record `C255` failed: "),
        "expected C255 field default prefix, got: {errors}"
    );
    assert!(
        errors.contains("1048576 cells"),
        "expected 1048576-cell budget message, got: {errors}"
    );
    assert!(Arc::ptr_eq(&active, &host.component.program));
    assert!(host.pending.is_none());

    // Current generation stays interactive after the failed reload.
    click(&mut host, 0);
    assert_eq!(host.component.field_value("count"), Ok(Value::Int(2)));

    // A later valid revision reloads normally and migrates state.
    let v3 = r#"
        record Note { tags: list<int> = [1, 2, 3] }
        component App {
            state count: int = 0
            view {
                Column {
                    Text("Recovered: {count}")
                    Button("inc", on_click: { count = count + 1 })
                }
            }
        }
    "#;
    host.accept_reload(ReloadUpdate::Ready(revision(&[("app.wf", v3)])));
    let errors = render_step(&mut host);
    assert!(errors.is_empty(), "unexpected reload error: {errors}");
    assert!(!Arc::ptr_eq(&active, &host.component.program));
    assert_eq!(host.component.field_value("count"), Ok(Value::Int(2)));
    assert_eq!(host.component.string_budget.generation.retained_cells(), 3);
    click(&mut host, 0);
    assert_eq!(host.component.field_value("count"), Ok(Value::Int(3)));
}
