//! Records and lists (RFC 0006): evaluation, limits, retained accounting and hot reload.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use weft_compiler::{analyze_entry, analyze_source, MemoryResolver};
use weft_layout::Size;
use weft_render::FrameStatus;

use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::live::LiveComponent;
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{
    Compound, GenerationBudget, StringMemoryBudget, Value, DEFAULT_MAX_RETAINED_CELLS,
    MAX_LIST_LEN, MAX_VALUE_SIZE,
};

fn compound(items: Vec<Value>) -> Compound {
    let size = items
        .iter()
        .fold(items.len(), |size, item| size + item.size());
    Compound::new(items, size)
}

fn list(items: Vec<Value>) -> Value {
    Value::List(compound(items))
}

fn record(fields: Vec<Value>) -> Value {
    Value::Record(compound(fields))
}

fn ints(values: &[i64]) -> Value {
    list(values.iter().map(|&v| Value::Int(v)).collect())
}

fn text(value: &str) -> Value {
    Value::String(value.into())
}

fn live(src: &str) -> Result<LiveComponent, String> {
    live_with_budget(src, StringMemoryBudget::new(1 << 20, 4 << 20))
}

fn live_with_budget(src: &str, budget: StringMemoryBudget) -> Result<LiveComponent, String> {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.is_empty(), "unexpected diagnostics: {codes:?}");
    let program = Arc::new(analysis.program.expect("validated program"));
    let component = program.runnable_component().expect("runnable component");
    LiveComponent::instantiate(program, component, budget, HashMap::new())
}

/// Run the `index`-th action of the component in declaration order.
fn act(live: &mut LiveComponent, index: usize) -> Result<(), String> {
    let action = live.component().actions()[index].id();
    live.run_action(action)
}

fn cells(live: &LiveComponent) -> usize {
    live.string_budget.generation.retained_cells()
}

fn bytes(live: &LiveComponent) -> usize {
    live.string_budget.retained()
}

fn items(value: &Value) -> &Compound {
    match value {
        Value::List(items) | Value::Record(items) => items,
        _ => panic!("expected a list or record"),
    }
}

#[test]
fn records_construct_with_defaults_read_fields_and_update_with() {
    let mut live = live(
        r#"
        record Point { x: float = 0, y: float = 1 / 2 }
        record Todo { id: int, title: string = "untitled", done: bool = false, at: Point = Point(x: 2) }
        component App {
            prop origin: Point
            state todo = Todo(id: 7)
            state named = Todo(done: true, title: "Milk", id: 1 + 1)
            derived title = todo.title
            derived x = todo.at.x
            derived moved = todo.with(done: true, at: todo.at.with(y: 9)).at.y
            derived unchanged = todo.with().id
            view { Button("rename", on_click: { todo = todo.with(title: "Bread") }) }
        }
        "#,
    )
    .unwrap();
    let point = |x: f64, y: f64| record(vec![Value::Float(x), Value::Float(y)]);
    // `1 / 2` is an `int` division that converts afterwards, and an omitted record field of a
    // prop's type default takes the stored value too.
    assert_eq!(live.field_value("origin"), Ok(point(0.0, 0.0)));
    assert_eq!(
        live.field_value("todo"),
        Ok(record(vec![
            Value::Int(7),
            text("untitled"),
            Value::Bool(false),
            point(2.0, 0.0),
        ]))
    );
    assert_eq!(
        live.field_value("named"),
        Ok(record(vec![
            Value::Int(2),
            text("Milk"),
            Value::Bool(true),
            point(2.0, 0.0),
        ]))
    );
    assert_eq!(live.field_value("title"), Ok(text("untitled")));
    assert_eq!(live.field_value("x"), Ok(Value::Float(2.0)));
    assert_eq!(live.field_value("moved"), Ok(Value::Float(9.0)));
    assert_eq!(live.field_value("unchanged"), Ok(Value::Int(7)));

    act(&mut live, 0).unwrap();
    assert_eq!(live.field_value("title"), Ok(text("Bread")));
    assert_eq!(live.field_value("unchanged"), Ok(Value::Int(7)));
}

#[test]
fn list_literal_elements_convert_to_float_after_their_own_evaluation() {
    let mut live = live(
        r#"
        record Sample { values: list<float> = [7 / 2] }
        component App {
            state fs: list<float> = [7 / 2, 1.5]
            state mixed = [1, 2.5]
            state sample = Sample()
            state built = Sample(values: [9 / 2])
            derived same = fs == [3, 1.5]
            view { Button("set", on_click: { fs = [5 / 2] fs = fs.append(1 / 2) fs = fs.set_at(0, 7 / 2) }) }
        }
        "#,
    )
    .unwrap();
    let floats = |values: &[f64]| list(values.iter().map(|&v| Value::Float(v)).collect());
    assert_eq!(live.field_value("fs"), Ok(floats(&[3.0, 1.5])));
    assert_eq!(live.field_value("mixed"), Ok(floats(&[1.0, 2.5])));
    assert_eq!(live.field_value("sample"), Ok(record(vec![floats(&[3.0])])));
    assert_eq!(live.field_value("built"), Ok(record(vec![floats(&[4.0])])));
    assert_eq!(live.field_value("same"), Ok(Value::Bool(true)));
    act(&mut live, 0).unwrap();
    assert_eq!(live.field_value("fs"), Ok(floats(&[3.0, 0.0])));
    assert_eq!(live.field_value("same"), Ok(Value::Bool(false)));
}

#[test]
fn a_chain_of_forty_records_evaluates_every_default_once() {
    // Each record's default compares two constructions of the previous record. Evaluating a
    // default inside each construction would take 2^40 steps; stored defaults take 40.
    let mut src = String::from("record R0 { x: int = 1 }\n");
    for i in 1..=40 {
        src.push_str(&format!(
            "record R{i} {{ same: bool = R{}() == R{}() }}\n",
            i - 1,
            i - 1
        ));
    }
    src.push_str(
        "component App { state last = R40() derived ok = last.same view { Text(\"{ok}\") } }",
    );
    let mut live = live(&src).unwrap();
    assert_eq!(live.field_value("ok"), Ok(Value::Bool(true)));
    assert_eq!(
        live.field_value("last"),
        Ok(record(vec![Value::Bool(true)]))
    );
}

#[test]
fn a_failing_default_fails_instantiation_even_in_an_unused_record() {
    let unused = live(
        r#"
        record Unused { n: int = 1 / (1 - 1) }
        component App { state n = 0 view { Text("{n}") } }
        "#,
    );
    let message = unused.err().expect("the default divides by zero");
    assert!(message.contains("`n`") && message.contains("`Unused`"));

    let too_long = format!(
        "record Big {{ xs: list<int> = [{}0] }} component App {{ view {{ Text(\"x\") }} }}",
        "0, ".repeat(MAX_LIST_LEN)
    );
    assert!(live(&too_long).is_err());
}

#[test]
fn records_and_lists_compare_structurally() {
    let mut live = live(
        r#"
        record Point { x: float = 0, y: float = 0 }
        record Line { from: Point = Point(), to: Point = Point(x: 1), tags: list<string> = [] }
        component App {
            state a = Line(tags: ["a", "b"])
            state b = Line(to: Point(x: 2 - 1), tags: ["a", "b"])
            state c = Line(tags: ["a"])
            state xs = [[1, 2], [3]]
            state ys = [[1, 2], [3]]
            derived same_record = a == b
            derived other_record = a != c
            derived nested = a.to == b.to && a.from != a.to
            derived same_list = xs == ys && xs == [[1, 2], [3]]
            derived longer = xs != ys.append([])
            derived order = xs.set_at(0, [2, 1]) == ys
            derived zero = [0.0] == [-0.0]
            derived empty = xs.remove_at(0).remove_at(0) == []
            view { Text("x") }
        }
        "#,
    )
    .unwrap();
    for field in [
        "same_record",
        "other_record",
        "nested",
        "same_list",
        "longer",
        "zero",
        "empty",
    ] {
        assert_eq!(live.field_value(field), Ok(Value::Bool(true)), "{field}");
    }
    assert_eq!(live.field_value("order"), Ok(Value::Bool(false)));
}

#[test]
fn list_methods_return_new_lists_and_check_indexes() {
    let mut live = live(
        r#"
        component App {
            state xs = [10, 20, 30]
            state i = 0
            derived n = xs.len()
            derived appended = xs.append(40)
            derived removed = xs.remove_at(1)
            derived replaced = xs.set_at(2, 0 - 1)
            derived bad = xs.remove_at(i)
            view {
                Button("past the end", on_click: { i = 3 })
                Button("negative", on_click: { i = 0 - 1 })
                Button("set past the end", on_click: { xs = xs.set_at(xs.len(), 1) })
                Button("remove from empty", on_click: { xs = [] xs = xs.remove_at(0) })
                Button("last", on_click: { i = 2 })
            }
        }
        "#,
    )
    .unwrap();
    assert_eq!(live.field_value("n"), Ok(Value::Int(3)));
    assert_eq!(live.field_value("appended"), Ok(ints(&[10, 20, 30, 40])));
    assert_eq!(live.field_value("removed"), Ok(ints(&[10, 30])));
    assert_eq!(live.field_value("replaced"), Ok(ints(&[10, 20, -1])));
    // The methods leave their receiver unchanged.
    assert_eq!(live.field_value("xs"), Ok(ints(&[10, 20, 30])));
    assert_eq!(live.field_value("bad"), Ok(ints(&[20, 30])));

    // An index outside `0..len` is an evaluation error, for a derived field and in an action.
    act(&mut live, 0).unwrap();
    assert!(live.field_value("bad").is_err());
    act(&mut live, 1).unwrap();
    assert!(live.field_value("bad").is_err());
    act(&mut live, 4).unwrap();
    assert_eq!(live.field_value("bad"), Ok(ints(&[10, 20])));

    assert!(act(&mut live, 2).is_err());
    assert_eq!(live.field_value("xs"), Ok(ints(&[10, 20, 30])));
    // The first statement stays committed when the second one fails.
    assert!(act(&mut live, 3).is_err());
    assert_eq!(live.field_value("xs"), Ok(ints(&[])));
    assert_eq!(live.field_value("n"), Ok(Value::Int(0)));
}

#[test]
fn list_length_and_value_size_limits_are_evaluation_errors() {
    // A list of exactly the maximum length is valid; one more element is not.
    let full = format!(
        "component App {{ state xs = [{}0] derived n = xs.len() view {{ Button(\"more\", on_click: {{ xs = xs.append(0) }}) }} }}",
        "0, ".repeat(MAX_LIST_LEN - 1)
    );
    let mut at_limit = live(&full).unwrap();
    assert_eq!(
        at_limit.field_value("n"),
        Ok(Value::Int(MAX_LIST_LEN as i64))
    );
    assert!(act(&mut at_limit, 0).is_err());
    assert_eq!(
        at_limit.field_value("n"),
        Ok(Value::Int(MAX_LIST_LEN as i64))
    );
    let over = full.replacen("[", "[0, ", 1);
    assert!(live(&over).is_err());

    // The size of a value counts elements and fields at every level: each appended row adds
    // one element and the row's own 255.
    let row = "0, ".repeat(254);
    let mut grid = live(&format!(
        r#"
        record Cell {{ row: list<int> = [{row}0] }}
        component App {{
            state row = [{row}0]
            state grid: list<list<int>> = []
            state cells: list<Cell> = []
            derived size = grid.len()
            view {{
                Button("row", on_click: {{ grid = grid.append(row) }})
                Button("cell", on_click: {{ cells = cells.append(Cell()) }})
                Button("wide", on_click: {{ grid = grid.set_at(0, row.append(0)) }})
            }}
        }}
        "#
    ))
    .unwrap();
    let rows = MAX_VALUE_SIZE / 256;
    for _ in 0..rows {
        act(&mut grid, 0).unwrap();
    }
    assert_eq!(
        items(&grid.field_value("grid").unwrap()).size(),
        MAX_VALUE_SIZE
    );
    assert!(act(&mut grid, 0).is_err());
    assert!(act(&mut grid, 2).is_err());
    assert_eq!(grid.field_value("size"), Ok(Value::Int(rows as i64)));
    // A record field counts like a list element: each `Cell` holds 1 field and 255 elements.
    for _ in 0..MAX_VALUE_SIZE / 257 {
        act(&mut grid, 1).unwrap();
    }
    assert!(act(&mut grid, 1).is_err());
    assert!(items(&grid.field_value("cells").unwrap()).size() <= MAX_VALUE_SIZE);
}

#[test]
fn retained_cells_are_charged_once_per_allocation_and_released() {
    let mut live = live(
        r#"
        record Pair { left: list<int> = [1, 2], right: list<int> = [] }
        component App {
            state xs = [1, 2, 3]
            state alias = [0]
            state pair: Pair
            derived twice = [xs, xs]
            view {
                Button("alias", on_click: { alias = xs })
                Button("grow", on_click: { xs = xs.append(4) })
                Button("share", on_click: { pair = pair.with(right: xs) })
                Button("clear", on_click: { xs = [] alias = [] pair = Pair(left: []) })
            }
        }
        "#,
    )
    .unwrap();
    // `xs` 3, `alias` 1, `pair` 2 fields (sharing the 2 elements of `Pair.left`'s stored default),
    // and the derived list's own 2 elements: both of them share the allocation of `xs`.
    assert_eq!(cells(&live), 10);
    let twice = live.field_value("twice").unwrap();
    assert_eq!(cells(&live), 10);
    let xs = live.field_value("xs").unwrap();
    assert!(items(&twice)
        .items()
        .iter()
        .all(|inner| items(inner).ptr_eq(items(&xs))));
    drop((twice, xs));

    // Aliasing a retained list charges nothing and releases the replaced list.
    act(&mut live, 0).unwrap();
    assert_eq!(cells(&live), 9);
    let (xs, alias) = (
        live.field_value("xs").unwrap(),
        live.field_value("alias").unwrap(),
    );
    assert!(items(&xs).ptr_eq(items(&alias)));
    drop((xs, alias));

    // `append` allocates 4 new elements. The old 3 stay charged while `alias` and the stale
    // derived value hold them, and the derived value's 2 are replaced when it is read again.
    act(&mut live, 1).unwrap();
    assert_eq!(cells(&live), 13);
    live.field_value("twice").unwrap();
    assert_eq!(cells(&live), 13);

    // `with` allocates the record's 2 fields again and shares both lists.
    act(&mut live, 2).unwrap();
    assert_eq!(cells(&live), 13);

    act(&mut live, 3).unwrap();
    live.field_value("twice").unwrap();
    // `pair` keeps 2 fields, `twice` 2 elements, and `Pair.left`'s stored default keeps its 2
    // cells until the generation drops.
    assert_eq!(cells(&live), 6);
    drop(live);
}

#[test]
fn strings_inside_lists_and_records_are_charged_once_and_released() {
    let mut live = live(
        r#"
        record Todo { title: string, tags: list<string> = ["new"] }
        component App {
            state todos: list<Todo> = []
            state names = ["ab", "cde"]
            derived first = names
            view {
                Button("add", on_click: { todos = todos.append(Todo(title: "Milk")) })
                Button("name", on_click: { names = names.append("x") })
                Button("clear", on_click: { names = [] todos = [] })
            }
        }
        "#,
    )
    .unwrap();
    // The stored default `Todo.tags = ["new"]` charges 3 string bytes and 1 cell to the
    // generation without charging the root instance's byte budget.
    assert_eq!((bytes(&live), cells(&live)), (5, 3));
    assert_eq!(live.string_budget.generation.retained_string_bytes(), 8);
    assert_eq!(live.field_value("first"), live.field_value("names"));
    assert_eq!((bytes(&live), cells(&live)), (5, 3));

    // Each retained record shares the stored default `tags` at no cost: only "Milk" (4 bytes),
    // the list (1 cell), and the record's 2 fields are newly charged.
    act(&mut live, 0).unwrap();
    assert_eq!((bytes(&live), cells(&live)), (9, 6));
    assert_eq!(live.string_budget.generation.retained_string_bytes(), 12);
    act(&mut live, 0).unwrap();
    // The first record is shared by the new list; the second record shares `tags` too.
    assert_eq!((bytes(&live), cells(&live)), (13, 9));
    assert_eq!(live.string_budget.generation.retained_string_bytes(), 16);

    // Appending shares the existing strings and charges the new one.
    act(&mut live, 1).unwrap();
    live.field_value("first").unwrap();
    assert_eq!((bytes(&live), cells(&live)), (14, 10));
    assert_eq!(live.string_budget.generation.retained_string_bytes(), 17);

    act(&mut live, 2).unwrap();
    live.field_value("first").unwrap();
    // Instance charges return to 0; the generation still holds `Todo.tags`'s stored default.
    assert_eq!((bytes(&live), cells(&live)), (0, 1));
    assert_eq!(live.string_budget.generation.retained_string_bytes(), 3);
}

#[test]
fn a_failed_assignment_charges_nothing_and_keeps_the_previous_value() {
    let src = r#"
        record Note { text: string, more: list<string> = [] }
        component App {
            state notes = [Note(text: "12345")]
            state xs = [1, 2, 3]
            view {
                Button("long", on_click: { notes = notes.append(Note(text: "1234567890", more: ["abcdef"])) })
                Button("short", on_click: { notes = notes.append(Note(text: "123")) })
                Button("cells", on_click: { xs = xs.append(4) })
                Button("drop", on_click: { xs = [] })
            }
        }
    "#;
    // 20 bytes of retained strings, and room for 16 retained cells.
    let mut budget = StringMemoryBudget::new(64, 20);
    budget.generation = GenerationBudget::new(16);
    let mut live = live_with_budget(src, budget).unwrap();
    let before = live.field_value("notes").unwrap();
    assert_eq!((bytes(&live), cells(&live)), (5, 6));

    // 16 more bytes do not fit: nothing is charged, not even the part that would have fit.
    assert!(act(&mut live, 0).is_err());
    assert_eq!((bytes(&live), cells(&live)), (5, 6));
    assert_eq!(live.field_value("notes"), Ok(before));

    // Each append allocates the longer list and a record of 2 fields, and releases the
    // list it replaces.
    act(&mut live, 1).unwrap();
    assert_eq!((bytes(&live), cells(&live)), (8, 9));
    act(&mut live, 1).unwrap();
    assert_eq!((bytes(&live), cells(&live)), (11, 12));
    // A list of 4 and a record of 2 do not fit next to the 12 retained cells.
    let before = live.field_value("notes").unwrap();
    assert!(act(&mut live, 1).is_err());
    assert_eq!((bytes(&live), cells(&live)), (11, 12));
    assert_eq!(live.field_value("notes"), Ok(before));

    // A list of 4 fits the budget exactly while the list it replaces is still charged.
    act(&mut live, 2).unwrap();
    assert_eq!(cells(&live), 13);
    assert!(act(&mut live, 2).is_err());
    assert_eq!(cells(&live), 13);
    assert_eq!(live.field_value("xs"), Ok(ints(&[1, 2, 3, 4])));

    // Releasing cells makes room for the assignment that failed before.
    act(&mut live, 3).unwrap();
    assert_eq!(cells(&live), 9);
    act(&mut live, 1).unwrap();
    assert_eq!((bytes(&live), cells(&live)), (14, 12));
}

#[test]
fn the_default_cell_budget_is_the_documented_generation_limit() {
    assert_eq!(DEFAULT_MAX_RETAINED_CELLS, 1_048_576);
    let budget = StringMemoryBudget::new(1, 1);
    assert_eq!(budget.generation.max_cells, DEFAULT_MAX_RETAINED_CELLS);
    assert_eq!(budget.with_same_limits().generation.retained_cells(), 0);

    // An instantiation that does not fit fails and releases what it had charged.
    let mut small = StringMemoryBudget::new(64, 64);
    small.generation = GenerationBudget::new(4);
    let generation = small.generation.clone();
    let result = live_with_budget(
        r#"component App { state a = [1, 2, 3] state b = [4, 5] view { Text("x") } }"#,
        small,
    );
    assert!(result.is_err());
    assert_eq!(generation.retained_cells(), 0);
}

#[test]
fn root_props_take_their_initializer_or_type_default() {
    let mut live = live(
        r#"
        record Settings { name: string = "weft", sizes: list<int> = [1, 2] }
        component App {
            prop settings: Settings
            prop items: list<string>
            prop title: string
            prop count: int = 3
            prop on_done: action
            prop on_pick: action(int, Settings)
            view { Text("{title}{count}") }
        }
        "#,
    )
    .unwrap();
    assert_eq!(
        live.field_value("settings"),
        Ok(record(vec![text("weft"), ints(&[1, 2])]))
    );
    assert_eq!(live.field_value("items"), Ok(list(Vec::new())));
    assert_eq!(live.field_value("title"), Ok(text("")));
    assert_eq!(live.field_value("count"), Ok(Value::Int(3)));
    // The root prop shares `Settings`'s stored field defaults ("weft" = 4 generation bytes,
    // `[1, 2]` = 2 generation cells) at zero instance string cost and adds its own 2 record fields.
    assert_eq!((bytes(&live), cells(&live)), (0, 4));
    assert_eq!(live.string_budget.generation.retained_string_bytes(), 4);
}

#[test]
fn a_root_prop_without_initializer_or_default_names_the_prop() {
    let result = live(
        r#"
        record Todo { id: int, title: string = "" }
        component App {
            prop count: int
            prop todo: Todo
            view { Text("{count}") }
        }
        "#,
    );
    assert_eq!(
        result.err().as_deref(),
        Some("root component `App` requires prop `todo`")
    );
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
    assert!(codes.is_empty(), "unexpected diagnostics: {codes:?}");
    let program = analysis.program.expect("validated program");
    Revision::new("entry.wf".into(), Arc::new(program)).expect("runnable component")
}

fn frame(host: &mut FrameCoordinator) -> String {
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
    assert!(host.on_mouse_released(&mut errors));
    assert!(errors.is_empty());
}

const RELOAD_APP: &str = r#"
    import "./model.wf" { Todo }
    component App {
        state todos: list<Todo> = []
        state current = Todo(id: 0)
        state names: list<string> = []
        derived n = todos.len()
        view {
            Column {
                Text("Count: {n}")
                Button("add", on_click: {
                    current = current.with(id: n + 1, title: "Milk")
                    todos = todos.append(current)
                    names = names.append(current.title)
                })
            }
        }
    }
"#;
const RELOAD_MODEL: &str = r#"pub record Todo { id: int, title: string = "untitled" }"#;

/// A host with two clicks applied: `todos` holds two records, the second shared with `current`.
fn reload_host() -> FrameCoordinator {
    let mut host = FrameCoordinator::from_revision(revision(&[
        ("app.wf", RELOAD_APP),
        ("model.wf", RELOAD_MODEL),
    ]))
    .unwrap();
    assert!(frame(&mut host).is_empty());
    click(&mut host, 0);
    click(&mut host, 0);
    assert_eq!(host.component.field_value("n"), Ok(Value::Int(2)));
    host
}

fn todo(id: i64, title: &str) -> Value {
    record(vec![Value::Int(id), text(title)])
}

#[test]
fn list_and_record_states_survive_an_unrelated_edit_with_their_sharing() {
    let mut host = reload_host();
    let old_program = Arc::clone(&host.component.program);
    let (old_bytes, old_cells) = (bytes(&host.component), cells(&host.component));

    let edited = RELOAD_APP.replace("Count:", "Todos:");
    host.accept_reload(ReloadUpdate::Ready(revision(&[
        ("app.wf", &edited),
        ("model.wf", RELOAD_MODEL),
    ])));
    assert!(frame(&mut host).is_empty());
    assert!(!Arc::ptr_eq(&old_program, &host.component.program));

    let todos = host.component.field_value("todos").unwrap();
    let current = host.component.field_value("current").unwrap();
    assert_eq!(todos, list(vec![todo(1, "Milk"), todo(2, "Milk")]));
    assert_eq!(current, todo(2, "Milk"));
    assert_eq!(
        host.component.field_value("names"),
        Ok(list(vec![text("Milk"), text("Milk")]))
    );
    // The record that `current` and the list shared before the reload is still one allocation,
    // and the candidate generation is charged exactly what the old one was.
    assert!(items(&items(&todos).items()[1]).ptr_eq(items(&current)));
    drop((todos, current));
    assert_eq!(
        (bytes(&host.component), cells(&host.component)),
        (old_bytes, old_cells)
    );

    click(&mut host, 0);
    assert_eq!(host.component.field_value("n"), Ok(Value::Int(3)));
}

#[test]
fn a_state_resets_when_its_record_type_changes() {
    let reset = |app: &str, files: &[(&str, &str)]| {
        let mut host = reload_host();
        let mut sources = vec![("app.wf", app)];
        sources.extend_from_slice(files);
        host.accept_reload(ReloadUpdate::Ready(revision(&sources)));
        assert!(frame(&mut host).is_empty());
        (
            host.component.field_value("todos").unwrap(),
            host.component.field_value("current").unwrap(),
            host.component.field_value("names").unwrap(),
        )
    };
    let kept_names = list(vec![text("Milk"), text("Milk")]);

    // Field order.
    let (todos, current, names) = reset(
        RELOAD_APP,
        &[(
            "model.wf",
            r#"pub record Todo { title: string = "untitled", id: int }"#,
        )],
    );
    assert_eq!(todos, list(Vec::new()));
    assert_eq!(current, record(vec![text("untitled"), Value::Int(0)]));
    assert_eq!(names, kept_names);

    // A field type.
    let (todos, current, names) = reset(
        &RELOAD_APP.replace("id: n + 1,", ""),
        &[(
            "model.wf",
            r#"pub record Todo { id: float, title: string = "untitled" }"#,
        )],
    );
    assert_eq!(todos, list(Vec::new()));
    assert_eq!(current, record(vec![Value::Float(0.0), text("untitled")]));
    assert_eq!(names, kept_names);

    // A field name.
    let (todos, _, names) = reset(
        &RELOAD_APP.replace("id:", "key:"),
        &[(
            "model.wf",
            r#"pub record Todo { key: int, title: string = "untitled" }"#,
        )],
    );
    assert_eq!(todos, list(Vec::new()));
    assert_eq!(names, kept_names);

    // The defining file: the same declaration, moved.
    let (todos, current, names) = reset(
        &RELOAD_APP.replace("./model.wf", "./moved.wf"),
        &[("moved.wf", RELOAD_MODEL)],
    );
    assert_eq!(todos, list(Vec::new()));
    assert_eq!(current, todo(0, "untitled"));
    assert_eq!(names, kept_names);

    // A default is not part of the type: the states migrate.
    let (todos, current, _) = reset(
        RELOAD_APP,
        &[(
            "model.wf",
            r#"pub record Todo { id: int, title: string = "new default" }"#,
        )],
    );
    assert_eq!(todos, list(vec![todo(1, "Milk"), todo(2, "Milk")]));
    assert_eq!(current, todo(2, "Milk"));
}

#[test]
fn a_reload_whose_new_default_fails_keeps_the_current_generation() {
    let mut host = reload_host();
    let active = Arc::clone(&host.component.program);
    let charged = (bytes(&host.component), cells(&host.component));

    host.accept_reload(ReloadUpdate::Ready(revision(&[
        ("app.wf", RELOAD_APP),
        (
            "model.wf",
            r#"pub record Todo { id: int, title: string = "untitled" }
               record Unused { broken: int = 1 / (2 - 2) }"#,
        ),
    ])));
    let errors = frame(&mut host);
    assert!(errors.contains("reload failed"));
    assert!(Arc::ptr_eq(&active, &host.component.program));
    assert!(host.pending.is_none());
    assert_eq!((bytes(&host.component), cells(&host.component)), charged);

    click(&mut host, 0);
    assert_eq!(host.component.field_value("n"), Ok(Value::Int(3)));
    assert_eq!(host.component.field_value("current"), Ok(todo(3, "Milk")));
}
