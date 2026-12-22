//! RFC 0010 WP1 headless engine tests: host value mapping, call-time checks and depth safety,
//! `current_schema()`, batched root-prop writes and budgets, atomic structural patches, stopped
//! patches, host events and bounds, hot-reload carry-over, and `RuntimeError` values.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use weft_compiler::program::ComponentId;
use weft_compiler::{analyze_entry, analyze_source, ExecutableProgram, MemoryResolver, ValueType};
use weft_layout::Size;
use weft_render::{Color, DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::coordinator::{drive_window_redraw, FrameCoordinator, RedrawHost, RenderStepOutcome};
use crate::host::{
    check_host_binding, check_host_write, release_host_value, HostError, HostEvent, HostEventQueue,
    HostSetup, HostValue, HostWrite, PatchOp, PathStep, RuntimeError, RuntimeErrorBuffer,
    MAX_HOST_EVENTS, MAX_HOST_EVENT_CELLS, MAX_HOST_EVENT_STRING_BYTES,
};
use crate::input::{FakeTextQuery, TextQuery};
use crate::live::{compound_size, InstanceId, LiveComponent};
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{
    Compound, GenerationBudget, SharedStr, StringMemoryBudget, Value,
    DEFAULT_MAX_INTERPOLATED_STRING_BYTES, DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES, MAX_LIST_LEN,
    MAX_VALUE_SIZE,
};

fn measure(label: &str, size: f32, _: FontWeight, _: Option<f32>) -> Size {
    Size {
        width: (label.len().max(1)) as f32 * size * 0.5,
        height: size * 1.25,
    }
}

fn compile_source(src: &str) -> (Arc<ExecutableProgram>, ComponentId) {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    let root = program.runnable_component().expect("runnable component");
    (program, root)
}

fn compile_graph(files: &[(&str, &str)]) -> (Arc<ExecutableProgram>, ComponentId) {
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
    let root = program.runnable_component().expect("runnable component");
    (program, root)
}

fn revision_source(entry: &str, src: &str) -> Revision {
    let (program, _) = compile_source(src);
    Revision::new(PathBuf::from(entry), program).expect("runnable revision")
}

fn revision_graph(entry: &str, files: &[(&str, &str)]) -> Revision {
    let (program, _) = compile_graph(files);
    Revision::new(PathBuf::from(entry), program).expect("runnable revision")
}

struct CaptureHost {
    status: FrameStatus,
    presented: DisplayList,
    background: Color,
    submissions: usize,
}

impl CaptureHost {
    fn new(status: FrameStatus) -> Self {
        Self {
            status,
            presented: DisplayList::default(),
            background: Color::from_rgb8(0, 0, 0),
            submissions: 0,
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
        measure(text, font_size, weight, max_width)
    }

    fn present_frame(
        &mut self,
        display_list: &DisplayList,
        background: Color,
        _scale_factor: f64,
    ) -> Result<FrameStatus, String> {
        self.submissions += 1;
        self.presented = display_list.clone();
        self.background = background;
        Ok(self.status)
    }
}

fn present_frame(
    coordinator: &mut FrameCoordinator,
    status: FrameStatus,
    errors: &mut RuntimeErrorBuffer,
) -> (RenderStepOutcome, DisplayList, Color) {
    let mut host = CaptureHost::new(status);
    let (outcome, _) = drive_window_redraw(coordinator, 1.0, 800, 600, &mut host, errors);
    (outcome, host.presented, host.background)
}

fn assert_display_lists_equal(a: &DisplayList, b: &DisplayList) {
    assert_eq!(a.commands().len(), b.commands().len());
    for (ca, cb) in a.commands().iter().zip(b.commands()) {
        match (ca, cb) {
            (
                PaintCommand::FillRoundedRect {
                    rect: ra,
                    radius: rada,
                    color: cola,
                },
                PaintCommand::FillRoundedRect {
                    rect: rb,
                    radius: radb,
                    color: colb,
                },
            ) => {
                assert_eq!(ra, rb);
                assert_eq!(rada.to_bits(), radb.to_bits());
                assert_eq!(cola, colb);
            }
            (
                PaintCommand::StrokeRoundedRect {
                    rect: ra,
                    radius: rada,
                    stroke_width: swa,
                    color: cola,
                },
                PaintCommand::StrokeRoundedRect {
                    rect: rb,
                    radius: radb,
                    stroke_width: swb,
                    color: colb,
                },
            ) => {
                assert_eq!(ra, rb);
                assert_eq!(rada.to_bits(), radb.to_bits());
                assert_eq!(swa.to_bits(), swb.to_bits());
                assert_eq!(cola, colb);
            }
            (
                PaintCommand::FillRoundedBorder {
                    rect: ra,
                    radius: rada,
                    width: wa,
                    color: cola,
                },
                PaintCommand::FillRoundedBorder {
                    rect: rb,
                    radius: radb,
                    width: wb,
                    color: colb,
                },
            ) => {
                assert_eq!(ra, rb);
                assert_eq!(rada.to_bits(), radb.to_bits());
                assert_eq!(wa.to_bits(), wb.to_bits());
                assert_eq!(cola, colb);
            }
            (
                PaintCommand::DrawText {
                    rect: ra,
                    wrap_width: wwa,
                    text: ta,
                    font_size: fsa,
                    weight: wta,
                    color: cola,
                    align: ala,
                },
                PaintCommand::DrawText {
                    rect: rb,
                    wrap_width: wwb,
                    text: tb,
                    font_size: fsb,
                    weight: wtb,
                    color: colb,
                    align: alb,
                },
            ) => {
                assert_eq!(ra, rb);
                assert_eq!(wwa.to_bits(), wwb.to_bits());
                assert_eq!(ta.as_ref(), tb.as_ref());
                assert_eq!(fsa.to_bits(), fsb.to_bits());
                assert_eq!(wta, wtb);
                assert_eq!(cola, colb);
                assert_eq!(ala, alb);
            }
            _ => panic!("display list paint commands differ in kind"),
        }
    }
}

fn frame_texts(list: &DisplayList) -> Vec<String> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, .. } => Some(text.as_ref().to_owned()),
            _ => None,
        })
        .collect()
}

fn click_button(
    coordinator: &mut FrameCoordinator,
    index: usize,
    errors: &mut RuntimeErrorBuffer,
) -> bool {
    let rect = coordinator.hit_buttons[index].rect;
    coordinator.on_cursor_moved(
        f64::from(rect.x + rect.width * 0.5),
        f64::from(rect.y + rect.height * 0.5),
        1.0,
    );
    coordinator.on_mouse_pressed_at_scale(1.0, &mut FakeTextQuery, errors);
    coordinator.on_mouse_released_at_scale(1.0, errors)
}

#[test]
fn host_types_and_check_inputs_are_send_sync_and_cross_thread_safe() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ExecutableProgram>();
    assert_send_sync::<ComponentId>();
    assert_send_sync::<HostValue>();
    assert_send_sync::<PathStep>();
    assert_send_sync::<PatchOp>();
    assert_send_sync::<HostEvent>();
    assert_send_sync::<HostWrite>();
    assert_send_sync::<HostSetup>();
    assert_send_sync::<HostError>();
    assert_send_sync::<RuntimeError>();

    let (program, root) = compile_source(
        r#"
        component App {
            prop count: int = 0
            prop on_go: action(int)
            view { Text("{count}") }
        }
        "#,
    );
    let handle = std::thread::spawn(move || {
        let write = HostWrite::Set {
            prop: "count".into(),
            value: HostValue::Int(7),
        };
        assert_eq!(check_host_write(&program, root, &write), Ok(()));
        assert_eq!(check_host_binding(&program, root, "on_go"), Ok(()));
    });
    handle.join().expect("worker thread completed");
}

#[test]
fn mapping_covers_every_type_accepted_and_rejected_including_themes() {
    let (program, root) = compile_graph(&[
        (
            "app.wf",
            r#"
            import "./themes.wf" { imported_theme }
            import "./other.wf" { Child }

            theme local_theme { window_bg: #112233 }

            record Item {
                id: int,
                title: string = "untitled",
                score: float = 0.0,
            }

            component App {
                prop i: int = 0
                prop f: float = 0.0
                prop s: string = ""
                prop b: bool = false
                prop xs: list<list<int>> = []
                prop item: Item = Item(id: 0)
                prop opt: option<list<option<Item>>> = none
                prop skin: theme = local_theme
                prop on_hit: action(int)
                state hidden: int = 0
                view {
                    Column {
                        Text("{i} {f} {s} {b} {hidden}")
                        Child()
                    }
                }
            }
            "#,
        ),
        (
            "themes.wf",
            r#"
            pub theme imported_theme { window_bg: #223344 }
            pub theme unimported_theme { window_bg: #334455 }
            "#,
        ),
        (
            "other.wf",
            r#"
            import "./themes.wf" { unimported_theme }
            pub component Child {
                theme = unimported_theme
                view { Text("child") }
            }
            "#,
        ),
    ]);

    let ok_writes = vec![
        HostWrite::Set {
            prop: "i".into(),
            value: HostValue::Int(-42),
        },
        HostWrite::Set {
            prop: "f".into(),
            value: HostValue::Float(-0.0),
        },
        HostWrite::Set {
            prop: "s".into(),
            value: HostValue::String("hello".into()),
        },
        HostWrite::Set {
            prop: "b".into(),
            value: HostValue::Bool(true),
        },
        HostWrite::Set {
            prop: "xs".into(),
            value: HostValue::List(vec![
                HostValue::List(vec![HostValue::Int(1), HostValue::Int(2)]),
                HostValue::List(vec![]),
            ]),
        },
        // Record with fields out of order and omitted default fields.
        HostWrite::Set {
            prop: "item".into(),
            value: HostValue::Record(vec![
                ("score".into(), HostValue::Float(1.5)),
                ("id".into(), HostValue::Int(9)),
            ]),
        },
        HostWrite::Set {
            prop: "opt".into(),
            value: HostValue::None,
        },
        HostWrite::Set {
            prop: "opt".into(),
            value: HostValue::Some(Box::new(HostValue::List(vec![
                HostValue::None,
                HostValue::Some(Box::new(HostValue::Record(vec![(
                    "id".into(),
                    HostValue::Int(3),
                )]))),
            ]))),
        },
        HostWrite::Set {
            prop: "skin".into(),
            value: HostValue::Theme("local_theme".into()),
        },
        HostWrite::Set {
            prop: "skin".into(),
            value: HostValue::Theme("imported_theme".into()),
        },
    ];
    for w in &ok_writes {
        assert_eq!(check_host_write(&program, root, w), Ok(()));
    }

    // No Int -> Float conversion.
    let err = check_host_write(
        &program,
        root,
        &HostWrite::Set {
            prop: "f".into(),
            value: HostValue::Int(1),
        },
    )
    .unwrap_err();
    assert!(matches!(
        err,
        HostError::TypeMismatch { ref prop, ref expected, ref found, .. }
            if prop == "f" && expected == "float" && found == "int"
    ));

    // Non-finite floats: NaN, +inf, -inf.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let err = check_host_write(
            &program,
            root,
            &HostWrite::Set {
                prop: "f".into(),
                value: HostValue::Float(bad),
            },
        )
        .unwrap_err();
        assert!(matches!(err, HostError::NonFiniteFloat { ref prop, .. } if prop == "f"));
    }

    // Missing required record field, unknown record field, duplicate record field.
    let missing = check_host_write(
        &program,
        root,
        &HostWrite::Set {
            prop: "item".into(),
            value: HostValue::Record(vec![("title".into(), HostValue::String("x".into()))]),
        },
    )
    .unwrap_err();
    assert!(matches!(
        missing,
        HostError::MissingRecordField { ref prop, ref record, ref field, .. }
            if prop == "item" && record == "Item" && field == "id"
    ));

    let unknown_field = check_host_write(
        &program,
        root,
        &HostWrite::Set {
            prop: "item".into(),
            value: HostValue::Record(vec![
                ("id".into(), HostValue::Int(1)),
                ("extra".into(), HostValue::Int(2)),
            ]),
        },
    )
    .unwrap_err();
    assert!(matches!(
        unknown_field,
        HostError::UnknownRecordField { ref prop, ref record, ref field, .. }
            if prop == "item" && record == "Item" && field == "extra"
    ));

    let dup_field = check_host_write(
        &program,
        root,
        &HostWrite::Set {
            prop: "item".into(),
            value: HostValue::Record(vec![
                ("id".into(), HostValue::Int(1)),
                ("id".into(), HostValue::Int(2)),
            ]),
        },
    )
    .unwrap_err();
    assert!(matches!(
        dup_field,
        HostError::DuplicateRecordField { ref prop, ref record, ref field, .. }
            if prop == "item" && record == "Item" && field == "id"
    ));

    // Nested mismatch reports path and expected type label.
    let nested = check_host_write(
        &program,
        root,
        &HostWrite::Set {
            prop: "opt".into(),
            value: HostValue::Some(Box::new(HostValue::List(vec![HostValue::Some(Box::new(
                HostValue::Record(vec![
                    ("id".into(), HostValue::Int(1)),
                    ("title".into(), HostValue::Bool(false)),
                ]),
            ))]))),
        },
    )
    .unwrap_err();
    assert!(matches!(
        nested,
        HostError::TypeMismatch { ref prop, ref path, ref expected, ref found }
            if prop == "opt" && path == "[0].title" && expected == "string" && found == "bool"
    ));

    // Theme neither declared in nor imported into root file (even though used by a child!).
    let unimported = check_host_write(
        &program,
        root,
        &HostWrite::Set {
            prop: "skin".into(),
            value: HostValue::Theme("unimported_theme".into()),
        },
    )
    .unwrap_err();
    assert!(matches!(
        unimported,
        HostError::UnknownTheme { ref prop, ref theme }
            if prop == "skin" && theme == "unimported_theme"
    ));

    // Action prop, unknown prop, state field, and binding checks.
    let action_val = check_host_write(
        &program,
        root,
        &HostWrite::Set {
            prop: "on_hit".into(),
            value: HostValue::Int(0),
        },
    )
    .unwrap_err();
    assert!(matches!(action_val, HostError::ActionPropValue { ref prop } if prop == "on_hit"));

    let unknown_prop = check_host_write(
        &program,
        root,
        &HostWrite::Set {
            prop: "missing".into(),
            value: HostValue::Int(0),
        },
    )
    .unwrap_err();
    assert!(matches!(unknown_prop, HostError::UnknownProp { ref prop } if prop == "missing"));

    // A `state` field is not a root prop.
    let state_prop = check_host_write(
        &program,
        root,
        &HostWrite::Set {
            prop: "hidden".into(),
            value: HostValue::Int(1),
        },
    )
    .unwrap_err();
    assert!(matches!(state_prop, HostError::UnknownProp { ref prop } if prop == "hidden"));

    assert_eq!(check_host_binding(&program, root, "on_hit"), Ok(()));
    assert!(matches!(
        check_host_binding(&program, root, "i").unwrap_err(),
        HostError::NonActionPropBinding { ref prop } if prop == "i"
    ));
    assert!(matches!(
        check_host_binding(&program, root, "hidden").unwrap_err(),
        HostError::UnknownProp { ref prop } if prop == "hidden"
    ));

    // Every HostError Display is single-line and names its prop.
    for e in [
        err,
        missing,
        unknown_field,
        dup_field,
        nested,
        unimported,
        action_val,
        unknown_prop,
        state_prop,
    ] {
        let text = e.to_string();
        assert!(!text.contains('\n') && !text.contains('\r'));
        assert!(text.contains(e.prop().expect("prop name")));
    }
}

#[test]
fn call_time_limits_enforce_list_len_value_size_single_string_and_4mib_supplied_strings() {
    let big_default = "d".repeat(512 * 1024);
    let src = format!(
        r#"
        record SharedDefault {{
            payload: string = "{big_default}",
        }}

        component App {{
            prop ints: list<int> = []
            prop nested: list<list<int>> = []
            prop text: string = ""
            prop texts: list<string> = []
            prop rows: list<SharedDefault> = []
            view {{ Text("ok") }}
        }}
        "#
    );
    let (program, root) = compile_source(&src);

    // 65,536 elements accepted; 65,537 rejected.
    let exact_list = HostWrite::Set {
        prop: "ints".into(),
        value: HostValue::List(vec![HostValue::Int(0); MAX_LIST_LEN]),
    };
    assert_eq!(check_host_write(&program, root, &exact_list), Ok(()));
    let over_list = HostWrite::Set {
        prop: "ints".into(),
        value: HostValue::List(vec![HostValue::Int(0); MAX_LIST_LEN + 1]),
    };
    assert!(matches!(
        check_host_write(&program, root, &over_list).unwrap_err(),
        HostError::ListTooLong { ref prop, len, max, .. }
            if prop == "ints" && len == MAX_LIST_LEN + 1 && max == MAX_LIST_LEN
    ));

    // 65,536 cells accepted (1 outer + 65,535 inner); 65,537 cells rejected (1 outer + 65,536 inner).
    let exact_cells = HostWrite::Set {
        prop: "nested".into(),
        value: HostValue::List(vec![HostValue::List(vec![
            HostValue::Int(1);
            MAX_VALUE_SIZE - 1
        ])]),
    };
    assert_eq!(check_host_write(&program, root, &exact_cells), Ok(()));
    let over_cells = HostWrite::Set {
        prop: "nested".into(),
        value: HostValue::List(vec![HostValue::List(vec![
            HostValue::Int(1);
            MAX_VALUE_SIZE
        ])]),
    };
    assert!(matches!(
        check_host_write(&program, root, &over_cells).unwrap_err(),
        HostError::ValueTooLarge { ref prop, size, max, .. }
            if prop == "nested" && size == MAX_VALUE_SIZE + 1 && max == MAX_VALUE_SIZE
    ));

    // 1 MiB string accepted; 1 MiB + 1 rejected.
    let exact_str = HostWrite::Set {
        prop: "text".into(),
        value: HostValue::String("a".repeat(DEFAULT_MAX_INTERPOLATED_STRING_BYTES)),
    };
    assert_eq!(check_host_write(&program, root, &exact_str), Ok(()));
    let over_str = HostWrite::Set {
        prop: "text".into(),
        value: HostValue::String("a".repeat(DEFAULT_MAX_INTERPOLATED_STRING_BYTES + 1)),
    };
    assert!(matches!(
        check_host_write(&program, root, &over_str).unwrap_err(),
        HostError::StringTooLong { ref prop, bytes, max, .. }
            if prop == "text"
                && bytes == DEFAULT_MAX_INTERPOLATED_STRING_BYTES + 1
                && max == DEFAULT_MAX_INTERPOLATED_STRING_BYTES
    ));

    // 4 MiB supplied strings accepted; 5 x 900 KiB (> 4 MiB, each < 1 MiB) rejected.
    let four_mib = HostWrite::Set {
        prop: "texts".into(),
        value: HostValue::List(vec![
            HostValue::String(
                "b".repeat(DEFAULT_MAX_INTERPOLATED_STRING_BYTES)
            );
            4
        ]),
    };
    assert_eq!(check_host_write(&program, root, &four_mib), Ok(()));
    let over_four_mib = HostWrite::Set {
        prop: "texts".into(),
        value: HostValue::List(vec![HostValue::String("c".repeat(900 * 1024)); 5]),
    };
    assert!(matches!(
        check_host_write(&program, root, &over_four_mib).unwrap_err(),
        HostError::SuppliedStringsTooLarge { ref prop, max, .. }
            if prop == "texts" && max == DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES
    ));

    // Omitted string default (512 KiB) shared by 20 records (10 MiB unshared) counts toward
    // neither the 4 MiB call-time limit nor the root instance's 4 MiB budget.
    let shared_rows = HostWrite::Set {
        prop: "rows".into(),
        value: HostValue::List(vec![HostValue::Record(vec![]); 20]),
    };
    assert_eq!(check_host_write(&program, root, &shared_rows), Ok(()));

    let live = LiveComponent::new(Arc::clone(&program), root).expect("instantiate");
    let mut coord = FrameCoordinator::new(live);
    let mut errors = RuntimeErrorBuffer::new();
    assert!(coord.apply_host_writes(vec![shared_rows], &mut errors));
    assert!(errors.is_empty());
    assert_eq!(coord.component.string_budget.retained(), 0);
}

#[test]
fn deeply_nested_some_and_list_chains_fail_without_recursion_and_release_safely() {
    let (program, root) = compile_source(
        r#"
        component App {
            prop opt: option<int> = none
            prop xs: list<int> = []
            view { Text("depth") }
        }
        "#,
    );

    const DEPTH: usize = 1_000_000;

    // 1,000,000-deep `Some` chain checked against `option<int>`.
    let mut deep_some = HostValue::Int(1);
    for _ in 0..DEPTH {
        deep_some = HostValue::Some(Box::new(deep_some));
    }
    let some_write = HostWrite::Set {
        prop: "opt".into(),
        value: deep_some,
    };
    let err = check_host_write(&program, root, &some_write).unwrap_err();
    assert!(matches!(
        err,
        HostError::TypeMismatch { ref prop, ref expected, ref found, .. }
            if prop == "opt" && expected == "int" && found == "some"
    ));
    let HostWrite::Set { value, .. } = some_write else {
        unreachable!();
    };
    release_host_value(value);

    // 1,000,000-deep `List` chain checked against `list<int>`.
    let mut deep_list = HostValue::Int(1);
    for _ in 0..DEPTH {
        deep_list = HostValue::List(vec![deep_list]);
    }
    let list_write = HostWrite::Set {
        prop: "xs".into(),
        value: deep_list,
    };
    let err = check_host_write(&program, root, &list_write).unwrap_err();
    assert!(matches!(
        err,
        HostError::TypeMismatch { ref prop, ref expected, ref found, .. }
            if prop == "xs" && expected == "int" && found == "list"
    ));

    // Also verify `apply_host_writes` releases a rejected deeply nested value safely.
    let live = LiveComponent::new(Arc::clone(&program), root).expect("instantiate");
    let mut coord = FrameCoordinator::new(live);
    let mut errors = RuntimeErrorBuffer::new();
    assert!(!coord.apply_host_writes(vec![list_write], &mut errors));
    assert_eq!(errors.len(), 1);
    assert_eq!(errors.as_slice()[0].prop(), Some("xs"));
}

#[test]
fn current_schema_changes_only_when_reload_candidate_submits() {
    let rev0 = revision_source(
        "app.wf",
        r#"
        component App {
            prop label: string = "v0"
            view { Text(label) }
        }
        "#,
    );
    let rev_fail = revision_source(
        "app.wf",
        r#"
        record Bad { x: int = 1 / (2 - 2) }
        component App {
            prop label: string = "fail"
            view { Text(label) }
        }
        "#,
    );
    let rev1 = revision_source(
        "app.wf",
        r#"
        component App {
            prop label: string = "v1"
            prop extra: int = 1
            view { Text("{label} {extra}") }
        }
        "#,
    );
    let prog0 = Arc::clone(&rev0.program);
    let prog1 = Arc::clone(&rev1.program);

    let mut coord = FrameCoordinator::from_revision(rev0).expect("start");
    assert!(Arc::ptr_eq(&coord.current_schema().0, &prog0));

    let mut errors = RuntimeErrorBuffer::new();
    let (outcome, _, _) = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert!(errors.is_empty());
    assert!(Arc::ptr_eq(&coord.current_schema().0, &prog0));

    // Failed reload candidate leaves `current_schema()` unchanged and reports `RuntimeError::Reload`.
    coord.accept_reload(ReloadUpdate::Ready(rev_fail));
    let _ = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(Arc::ptr_eq(&coord.current_schema().0, &prog0));
    assert_eq!(errors.len(), 1);
    assert!(matches!(errors.as_slice()[0], RuntimeError::Reload(_)));
    errors.take();

    // Valid candidate whose presentation is skipped never changes `current_schema()`.
    coord.accept_reload(ReloadUpdate::Ready(rev1));
    let _ = present_frame(&mut coord, FrameStatus::Skipped, &mut errors);
    assert!(errors.is_empty());
    assert!(Arc::ptr_eq(&coord.current_schema().0, &prog0));

    // Submitting the candidate switches `current_schema()` to the new generation.
    let _ = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());
    assert!(Arc::ptr_eq(&coord.current_schema().0, &prog1));
}

#[test]
fn writes_apply_in_one_batch_before_one_frame_and_leave_press_state_untouched() {
    let (program, root) = compile_source(
        r#"
        component App {
            prop a: int = 1
            prop b: int = 2
            state clicks: int = 0
            derived sum: int = a + b
            view {
                Column {
                    Text("sum={sum} clicks={clicks}")
                    Button("Hit", on_click: { clicks = clicks + 1 })
                }
            }
        }
        "#,
    );
    let live = LiveComponent::new(program, root).expect("instantiate");
    let mut coord = FrameCoordinator::new(live);
    let mut errors = RuntimeErrorBuffer::new();

    let (_, list0, _) = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());
    assert!(frame_texts(&list0).iter().any(|t| t == "sum=3 clicks=0"));

    // Hover and press the button before applying host writes.
    let rect = coord.hit_buttons[0].rect;
    coord.on_cursor_moved(
        f64::from(rect.x + rect.width * 0.5),
        f64::from(rect.y + rect.height * 0.5),
        1.0,
    );
    coord.on_mouse_pressed_at_scale(1.0, &mut FakeTextQuery, &mut errors);
    assert!(coord.pointer.pressed_button.is_some());

    let before_recomputes = coord
        .component
        .memo_recompute_counts
        .get("sum")
        .expect("sum counter")
        .load(Ordering::Relaxed);

    // Two writes apply together inside one batch before one frame.
    let redraw = coord.apply_host_writes(
        vec![
            HostWrite::Set {
                prop: "a".into(),
                value: HostValue::Int(10),
            },
            HostWrite::Set {
                prop: "b".into(),
                value: HostValue::Int(20),
            },
        ],
        &mut errors,
    );
    assert!(redraw);
    assert!(errors.is_empty());
    // Press state was not disturbed by host writes.
    assert!(coord.pointer.pressed_button.is_some());

    // One frame sees both writes and recomputed `sum` once.
    let (_, list1, _) = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());
    assert!(frame_texts(&list1).iter().any(|t| t == "sum=30 clicks=0"));
    let after_recomputes = coord
        .component
        .memo_recompute_counts
        .get("sum")
        .expect("sum counter")
        .load(Ordering::Relaxed);
    assert_eq!(after_recomputes - before_recomputes, 1);

    // Releasing the pressed button still executes its click action.
    assert!(coord.on_mouse_released_at_scale(1.0, &mut errors));
    assert!(errors.is_empty());
    assert_eq!(coord.component.field_value("clicks"), Ok(Value::Int(1)));
}

#[test]
fn write_exceeding_4mib_budget_keeps_old_value_and_later_writes_apply() {
    let (program, root) = compile_source(
        r#"
        component App {
            prop a: string = ""
            prop b: string = "keep-b"
            prop c: string = "before"
            prop hold: list<string> = []
            view { Text("{b} {c}") }
        }
        "#,
    );
    let live = LiveComponent::new(program, root).expect("instantiate");
    let mut coord = FrameCoordinator::new(live);
    let mut errors = RuntimeErrorBuffer::new();

    // Fill 3.6 MiB of the root instance's 4 MiB string budget.
    let chunk = "x".repeat(900 * 1024);
    assert!(coord.apply_host_writes(
        vec![HostWrite::Set {
            prop: "hold".into(),
            value: HostValue::List(vec![
                HostValue::String(chunk.clone()),
                HostValue::String(chunk.clone()),
                HostValue::String(chunk.clone()),
                HostValue::String(chunk.clone()),
            ]),
        }],
        &mut errors,
    ));
    assert!(errors.is_empty());

    // Write to `b` (1 MiB) exceeds 4 MiB beside `hold`; write to `c` after it still applies.
    let applied = coord.apply_host_writes(
        vec![
            HostWrite::Set {
                prop: "b".into(),
                value: HostValue::String("y".repeat(DEFAULT_MAX_INTERPOLATED_STRING_BYTES)),
            },
            HostWrite::Set {
                prop: "c".into(),
                value: HostValue::String("after".into()),
            },
        ],
        &mut errors,
    );
    assert!(applied);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors.as_slice()[0].prop(), Some("b"));
    assert!(errors.as_slice()[0]
        .to_string()
        .starts_with("host write failed: b: "));
    assert_eq!(
        coord.component.field_value("b"),
        Ok(Value::String("keep-b".into()))
    );
    assert_eq!(
        coord.component.field_value("c"),
        Ok(Value::String("after".into()))
    );
}

#[test]
fn top_level_string_replacement_uses_exclusive_credit_only_when_unshared() {
    let chunk = "h".repeat(900 * 1024);
    let initial_target = "t".repeat(900 * 1024);
    let replacement = "r".repeat(800 * 1024);

    // Case 1: only the prop holds the old 900 KiB string -> replacement succeeds with credit.
    let (prog_unshared, root_unshared) = compile_source(
        r#"
        component App {
            prop hold: list<string> = []
            prop target: string = ""
            view { Text("ok") }
        }
        "#,
    );
    let setup_unshared = HostSetup {
        values: vec![
            (
                "hold".into(),
                HostValue::List(vec![
                    HostValue::String(chunk.clone()),
                    HostValue::String(chunk.clone()),
                    HostValue::String(chunk.clone()),
                ]),
            ),
            ("target".into(), HostValue::String(initial_target.clone())),
        ],
        bindings: vec![],
    };
    let live_unshared =
        LiveComponent::new_with_host(prog_unshared, root_unshared, setup_unshared).expect("init");
    let mut coord_unshared = FrameCoordinator::new(live_unshared);
    let mut errors = RuntimeErrorBuffer::new();
    // 2.7 MiB (hold) + 0.9 MiB (target) = 3.6 MiB; replacing with 0.8 MiB needs credit (3.6 + 0.8 > 4.0).
    assert!(coord_unshared.apply_host_writes(
        vec![HostWrite::Set {
            prop: "target".into(),
            value: HostValue::String(replacement.clone()),
        }],
        &mut errors,
    ));
    assert!(errors.is_empty());
    assert_eq!(
        coord_unshared.component.field_value("target"),
        Ok(Value::String(replacement.as_str().into()))
    );

    // Case 2: a `state` initialized from `target` shares the old string -> no credit -> fails.
    let (prog_shared, root_shared) = compile_source(
        r#"
        component App {
            prop hold: list<string> = []
            prop target: string = ""
            state copy: string = target
            view { Text("ok") }
        }
        "#,
    );
    let setup_shared = HostSetup {
        values: vec![
            (
                "hold".into(),
                HostValue::List(vec![
                    HostValue::String(chunk.clone()),
                    HostValue::String(chunk.clone()),
                    HostValue::String(chunk),
                ]),
            ),
            ("target".into(), HostValue::String(initial_target.clone())),
        ],
        bindings: vec![],
    };
    let live_shared =
        LiveComponent::new_with_host(prog_shared, root_shared, setup_shared).expect("init");
    let mut coord_shared = FrameCoordinator::new(live_shared);
    let mut shared_errors = RuntimeErrorBuffer::new();
    assert!(!coord_shared.apply_host_writes(
        vec![HostWrite::Set {
            prop: "target".into(),
            value: HostValue::String(replacement),
        }],
        &mut shared_errors,
    ));
    assert_eq!(shared_errors.len(), 1);
    assert_eq!(shared_errors.as_slice()[0].prop(), Some("target"));
    assert_eq!(
        coord_shared.component.field_value("target"),
        Ok(Value::String(initial_target.as_str().into()))
    );
}

#[test]
fn initial_values_supply_required_props_reject_missing_and_fail_fatally_on_budget() {
    let (program, root) = compile_source(
        r#"
        theme dark { window_bg: #102030 }

        record Todo {
            id: int,
            title: string = "default-title",
        }

        component App {
            prop todo: Todo
            prop skin: theme
            prop count: int = 1
            state captured: int = count
            derived shown: int = count * 2
            derived todo_id: int = todo.id
            derived todo_title: string = todo.title
            theme = skin
            view { Text("{todo_id}:{todo_title} captured={captured} shown={shown}") }
        }
        "#,
    );

    // Missing required prop keeps RFC 0006's named error.
    let missing_err = LiveComponent::new(Arc::clone(&program), root)
        .err()
        .expect("missing required prop fails");
    assert_eq!(missing_err, "root component `App` requires prop `todo`");

    // Supplying both required props plus `count` succeeds; `state captured` sees initial `count`.
    let setup = HostSetup {
        values: vec![
            (
                "todo".into(),
                HostValue::Record(vec![("id".into(), HostValue::Int(7))]),
            ),
            ("skin".into(), HostValue::Theme("dark".into())),
            ("count".into(), HostValue::Int(5)),
        ],
        bindings: vec![],
    };
    let live = LiveComponent::new_with_host(Arc::clone(&program), root, setup).expect("start");
    let mut coord = FrameCoordinator::new(live);
    let mut errors = RuntimeErrorBuffer::new();

    // A handle write applied BEFORE the first frame updates `count` and `shown`, while `captured`
    // keeps the initial value `5`.
    assert!(coord.apply_host_writes(
        vec![HostWrite::Set {
            prop: "count".into(),
            value: HostValue::Int(12),
        }],
        &mut errors,
    ));
    assert!(errors.is_empty());

    let (_, list, bg) = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());
    assert_eq!(bg, Color::from_rgb8(0x10, 0x20, 0x30));
    assert!(frame_texts(&list)
        .iter()
        .any(|t| t == "7:default-title captured=5 shown=24"));

    // A budget failure during creation with HostSetup is fatal and names the offending prop.
    let budget = StringMemoryBudget::new(1024, 64);
    let over_setup = HostSetup {
        values: vec![
            (
                "todo".into(),
                HostValue::Record(vec![
                    ("id".into(), HostValue::Int(1)),
                    ("title".into(), HostValue::String("x".repeat(128))),
                ]),
            ),
            ("skin".into(), HostValue::Theme("dark".into())),
        ],
        bindings: vec![],
    };
    let budget_err = LiveComponent::new_with_host_and_budget(program, root, budget, over_setup)
        .err()
        .expect("over-budget initial value fails");
    assert!(budget_err.contains("todo"));
}

#[test]
fn checks_when_applied_catch_removed_default_and_redirected_theme_after_reload() {
    // Part 1: reload removes default of field `b` that a queued write omits.
    let rev0 = revision_source(
        "app.wf",
        r#"
        record Config { a: int = 1, b: int = 2 }
        component App {
            prop cfg: Config
            view { Text("{cfg.a}:{cfg.b}") }
        }
        "#,
    );
    let rev1 = revision_source(
        "app.wf",
        r#"
        record Config { a: int = 1, b: int }
        component App {
            prop cfg: Config = Config(a: 1, b: 2)
            view { Text("{cfg.a}:{cfg.b}") }
        }
        "#,
    );
    let mut coord = FrameCoordinator::from_revision(rev0).expect("start");
    let mut errors = RuntimeErrorBuffer::new();
    let _ = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());

    // Queue write checked against Gen 0 where `b` has a default.
    let queued = HostWrite::Set {
        prop: "cfg".into(),
        value: HostValue::Record(vec![("a".into(), HostValue::Int(9))]),
    };
    let (schema_prog, schema_root) = coord.current_schema();
    assert_eq!(check_host_write(&schema_prog, schema_root, &queued), Ok(()));

    // Commit Gen 1 (removing `b`'s default; type descriptor is identical).
    coord.accept_reload(ReloadUpdate::Ready(rev1));
    let _ = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());

    // Applying the queued write in Gen 1 fails non-fatally and keeps old value.
    assert!(!coord.apply_host_writes(vec![queued], &mut errors));
    assert_eq!(errors.len(), 1);
    assert_eq!(errors.as_slice()[0].prop(), Some("cfg"));

    // Part 2: reload redirects imported theme name to a different declaration.
    let theme_rev0 = revision_graph(
        "app.wf",
        &[
            (
                "app.wf",
                r#"
                import "./a.wf" { accent_theme }
                component App {
                    prop skin: theme = accent_theme
                    theme = skin
                    view { Text("themed") }
                }
                "#,
            ),
            ("a.wf", "pub theme accent_theme { window_bg: #aa0000 }"),
            ("b.wf", "pub theme accent_theme { window_bg: #00bb00 }"),
        ],
    );
    let theme_rev1 = revision_graph(
        "app.wf",
        &[
            (
                "app.wf",
                r#"
                import "./b.wf" { accent_theme }
                component App {
                    prop skin: theme = accent_theme
                    theme = skin
                    view { Text("themed") }
                }
                "#,
            ),
            ("a.wf", "pub theme accent_theme { window_bg: #aa0000 }"),
            ("b.wf", "pub theme accent_theme { window_bg: #00bb00 }"),
        ],
    );

    let mut tcoord = FrameCoordinator::from_revision(theme_rev0).expect("start theme");
    let mut terrors = RuntimeErrorBuffer::new();
    let (_, _, bg0) = present_frame(&mut tcoord, FrameStatus::Rendered, &mut terrors);
    assert!(terrors.is_empty());
    assert_eq!(bg0, Color::from_rgb8(0xaa, 0x00, 0x00));

    let queued_theme = HostWrite::Set {
        prop: "skin".into(),
        value: HostValue::Theme("accent_theme".into()),
    };
    let (tp0, tr0) = tcoord.current_schema();
    assert_eq!(check_host_write(&tp0, tr0, &queued_theme), Ok(()));

    tcoord.accept_reload(ReloadUpdate::Ready(theme_rev1));
    let _ = present_frame(&mut tcoord, FrameStatus::Rendered, &mut terrors);
    assert!(terrors.is_empty());

    assert!(tcoord.apply_host_writes(vec![queued_theme], &mut terrors));
    assert!(terrors.is_empty());
    let (_, _, bg1) = present_frame(&mut tcoord, FrameStatus::Rendered, &mut terrors);
    assert!(terrors.is_empty());
    assert_eq!(bg1, Color::from_rgb8(0x00, 0xbb, 0x00));
}

#[test]
fn patches_match_equivalent_whole_writes_and_preserve_keyed_for_instances() {
    let src = r#"
        record Task {
            id: int,
            title: string = "",
            done: bool = false,
        }

        component App {
            prop tasks: list<Task> = []
            view {
                Column {
                    for t in tasks key t.id {
                        RowItem(task: t)
                    }
                }
            }
        }

        component RowItem {
            prop task: Task
            state local_clicks: int = 0
            derived tid: int = task.id
            derived ttitle: string = task.title
            derived tdone: bool = task.done
            view {
                Row {
                    Text("{tid}:{ttitle}:{tdone}:local={local_clicks}")
                    Button("Inc", on_click: { local_clicks = local_clicks + 1 })
                }
            }
        }
    "#;
    let (program, root) = compile_source(src);
    let task = |id: i64, title: &str, done: bool| {
        HostValue::Record(vec![
            ("id".into(), HostValue::Int(id)),
            ("title".into(), HostValue::String(title.into())),
            ("done".into(), HostValue::Bool(done)),
        ])
    };
    let initial = HostValue::List(vec![task(1, "Alpha", false), task(2, "Beta", false)]);

    let mut patched = FrameCoordinator::new(
        LiveComponent::new_with_host(
            Arc::clone(&program),
            root,
            HostSetup {
                values: vec![("tasks".into(), initial.clone())],
                bindings: vec![],
            },
        )
        .expect("patched"),
    );
    let mut whole = FrameCoordinator::new(
        LiveComponent::new_with_host(
            Arc::clone(&program),
            root,
            HostSetup {
                values: vec![("tasks".into(), initial)],
                bindings: vec![],
            },
        )
        .expect("whole"),
    );

    let mut p_err = RuntimeErrorBuffer::new();
    let mut w_err = RuntimeErrorBuffer::new();
    let _ = present_frame(&mut patched, FrameStatus::Rendered, &mut p_err);
    let _ = present_frame(&mut whole, FrameStatus::Rendered, &mut w_err);
    assert!(p_err.is_empty() && w_err.is_empty());

    // Click item 2's local button in both coordinators so item 2 holds local state `1`.
    assert!(click_button(&mut patched, 1, &mut p_err));
    assert!(click_button(&mut whole, 1, &mut w_err));
    let _ = present_frame(&mut patched, FrameStatus::Rendered, &mut p_err);
    let _ = present_frame(&mut whole, FrameStatus::Rendered, &mut w_err);

    // Record item 2's live InstanceId before patching.
    let child_ids: Vec<InstanceId> = patched
        .component
        .instances
        .iter()
        .map(|(id, _)| id)
        .filter(|&id| id != InstanceId::ROOT)
        .collect();
    let item2_id_before = child_ids
        .into_iter()
        .find(|&id| {
            patched
                .component
                .instance_field_value(id, "local_clicks")
                .ok()
                == Some(Value::Int(1))
        })
        .expect("item 2 instance");

    // Sequence of (patch op, equivalent whole list) covering Set field, Push, Insert, Remove.
    let steps: Vec<(PatchOp, HostValue)> = vec![
        (
            PatchOp::Set {
                path: vec![PathStep::Index(0), PathStep::Field("done".into())],
                value: HostValue::Bool(true),
            },
            HostValue::List(vec![task(1, "Alpha", true), task(2, "Beta", false)]),
        ),
        (
            PatchOp::Push {
                path: vec![],
                value: task(3, "Gamma", false),
            },
            HostValue::List(vec![
                task(1, "Alpha", true),
                task(2, "Beta", false),
                task(3, "Gamma", false),
            ]),
        ),
        (
            PatchOp::Insert {
                path: vec![],
                index: 1,
                value: task(4, "Inserted", false),
            },
            HostValue::List(vec![
                task(1, "Alpha", true),
                task(4, "Inserted", false),
                task(2, "Beta", false),
                task(3, "Gamma", false),
            ]),
        ),
        (
            PatchOp::Remove {
                path: vec![],
                index: 0,
            },
            HostValue::List(vec![
                task(4, "Inserted", false),
                task(2, "Beta", false),
                task(3, "Gamma", false),
            ]),
        ),
    ];

    for (op, expected_whole) in steps {
        let write_patch = HostWrite::Patch {
            prop: "tasks".into(),
            ops: vec![op],
        };
        let write_whole = HostWrite::Set {
            prop: "tasks".into(),
            value: expected_whole,
        };
        assert_eq!(check_host_write(&program, root, &write_patch), Ok(()));
        assert!(patched.apply_host_writes(vec![write_patch], &mut p_err));
        assert!(whole.apply_host_writes(vec![write_whole], &mut w_err));
        assert!(p_err.is_empty() && w_err.is_empty());
        assert_eq!(
            patched.component.field_value("tasks"),
            whole.component.field_value("tasks")
        );
        let (_, p_list, _) = present_frame(&mut patched, FrameStatus::Rendered, &mut p_err);
        let (_, w_list, _) = present_frame(&mut whole, FrameStatus::Rendered, &mut w_err);
        assert!(p_err.is_empty() && w_err.is_empty());
        assert_display_lists_equal(&p_list, &w_list);
        // Untouched item 2 kept its exact InstanceId and local state `1`.
        assert!(patched.component.is_instance_alive(item2_id_before));
        assert_eq!(
            patched
                .component
                .instance_field_value(item2_id_before, "local_clicks"),
            Ok(Value::Int(1))
        );
    }
}

#[test]
fn patch_failures_are_atomic_and_enforce_limits_once_on_final_result() {
    let (program, root) = compile_source(
        r#"
        record Boxed { x: int = 0 }
        component App {
            prop xs: list<int> = [10, 20]
            prop opt: option<Boxed> = none
            prop rec: Boxed = Boxed(x: 1)
            view { Text("ok") }
        }
        "#,
    );

    // Call-time path errors: path into option, undeclared field, index on non-list, list op on non-list.
    assert!(matches!(
        check_host_write(
            &program,
            root,
            &HostWrite::Patch {
                prop: "opt".into(),
                ops: vec![PatchOp::Set {
                    path: vec![PathStep::Field("x".into())],
                    value: HostValue::Int(1),
                }],
            }
        )
        .unwrap_err(),
        HostError::PathIntoOption { ref prop, .. } if prop == "opt"
    ));
    assert!(matches!(
        check_host_write(
            &program,
            root,
            &HostWrite::Patch {
                prop: "rec".into(),
                ops: vec![PatchOp::Set {
                    path: vec![PathStep::Field("missing".into())],
                    value: HostValue::Int(1),
                }],
            }
        )
        .unwrap_err(),
        HostError::UnknownPathField { ref prop, ref field, .. }
            if prop == "rec" && field == "missing"
    ));
    assert!(matches!(
        check_host_write(
            &program,
            root,
            &HostWrite::Patch {
                prop: "rec".into(),
                ops: vec![PatchOp::Set {
                    path: vec![PathStep::Index(0)],
                    value: HostValue::Int(1),
                }],
            }
        )
        .unwrap_err(),
        HostError::IndexOnNonList { ref prop, .. } if prop == "rec"
    ));
    assert!(matches!(
        check_host_write(
            &program,
            root,
            &HostWrite::Patch {
                prop: "rec".into(),
                ops: vec![PatchOp::Push {
                    path: vec![],
                    value: HostValue::Int(1),
                }],
            }
        )
        .unwrap_err(),
        HostError::ListOpOnNonList { ref prop, .. } if prop == "rec"
    ));

    // Index out of range and second op failing apply nothing.
    let mut coord =
        FrameCoordinator::new(LiveComponent::new(Arc::clone(&program), root).expect("instantiate"));
    let mut errors = RuntimeErrorBuffer::new();
    let applied = coord.apply_host_writes(
        vec![HostWrite::Patch {
            prop: "xs".into(),
            ops: vec![
                PatchOp::Push {
                    path: vec![],
                    value: HostValue::Int(30),
                },
                PatchOp::Remove {
                    path: vec![],
                    index: 99,
                },
            ],
        }],
        &mut errors,
    );
    assert!(!applied);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors.as_slice()[0].prop(), Some("xs"));
    // First op did not apply: `xs` is still `[10, 20]`.
    let Ok(Value::List(xs_after_fail)) = coord.component.field_value("xs") else {
        panic!("expected list");
    };
    assert_eq!(xs_after_fail.items(), &[Value::Int(10), Value::Int(20)]);

    // Fill `xs` to 65,536 elements (whole write also resumes patching).
    errors.take();
    let full = vec![HostValue::Int(1); MAX_LIST_LEN];
    assert!(coord.apply_host_writes(
        vec![HostWrite::Set {
            prop: "xs".into(),
            value: HostValue::List(full),
        }],
        &mut errors,
    ));
    assert!(errors.is_empty());

    // Push onto 65,536-element list followed by removal in ONE patch succeeds.
    assert!(coord.apply_host_writes(
        vec![HostWrite::Patch {
            prop: "xs".into(),
            ops: vec![
                PatchOp::Push {
                    path: vec![],
                    value: HostValue::Int(999),
                },
                PatchOp::Remove {
                    path: vec![],
                    index: 0,
                },
            ],
        }],
        &mut errors,
    ));
    assert!(errors.is_empty());
    let Ok(Value::List(xs_rolled)) = coord.component.field_value("xs") else {
        panic!("expected list");
    };
    assert_eq!(xs_rolled.len(), MAX_LIST_LEN);
    assert_eq!(xs_rolled.items().last(), Some(&Value::Int(999)));

    // Push alone onto 65,536-element list fails when applied.
    assert!(!coord.apply_host_writes(
        vec![HostWrite::Patch {
            prop: "xs".into(),
            ops: vec![PatchOp::Push {
                path: vec![],
                value: HostValue::Int(1000),
            }],
        }],
        &mut errors,
    ));
    assert_eq!(errors.len(), 1);
    assert_eq!(errors.as_slice()[0].prop(), Some("xs"));
}

#[test]
fn patch_shares_untouched_strings_and_enforces_cell_limit_per_allocation() {
    // Part 1: patching one bool field in a list whose strings fill 3.6 MiB succeeds where the
    // equivalent whole write fails.
    let (program, root) = compile_source(
        r#"
        record Doc {
            body: string = "",
            done: bool = false,
        }
        component App {
            prop docs: list<Doc> = []
            view { Text("ok") }
        }
        "#,
    );
    let body = "s".repeat(900 * 1024);
    let docs_init: Vec<HostValue> = (0..4)
        .map(|_| {
            HostValue::Record(vec![
                ("body".into(), HostValue::String(body.clone())),
                ("done".into(), HostValue::Bool(false)),
            ])
        })
        .collect();
    let docs_whole: Vec<HostValue> = (0..4)
        .map(|i| {
            HostValue::Record(vec![
                ("body".into(), HostValue::String(body.clone())),
                ("done".into(), HostValue::Bool(i == 0)),
            ])
        })
        .collect();

    let mut whole_coord = FrameCoordinator::new(
        LiveComponent::new_with_host(
            Arc::clone(&program),
            root,
            HostSetup {
                values: vec![("docs".into(), HostValue::List(docs_init.clone()))],
                bindings: vec![],
            },
        )
        .expect("whole start"),
    );
    let mut whole_errors = RuntimeErrorBuffer::new();
    assert!(!whole_coord.apply_host_writes(
        vec![HostWrite::Set {
            prop: "docs".into(),
            value: HostValue::List(docs_whole),
        }],
        &mut whole_errors,
    ));
    assert_eq!(whole_errors.len(), 1);
    assert_eq!(whole_errors.as_slice()[0].prop(), Some("docs"));

    let mut patch_coord = FrameCoordinator::new(
        LiveComponent::new_with_host(
            program,
            root,
            HostSetup {
                values: vec![("docs".into(), HostValue::List(docs_init))],
                bindings: vec![],
            },
        )
        .expect("patch start"),
    );
    let mut patch_errors = RuntimeErrorBuffer::new();
    assert!(patch_coord.apply_host_writes(
        vec![HostWrite::Patch {
            prop: "docs".into(),
            ops: vec![PatchOp::Set {
                path: vec![PathStep::Index(0), PathStep::Field("done".into())],
                value: HostValue::Bool(true),
            }],
        }],
        &mut patch_errors,
    ));
    assert!(patch_errors.is_empty());

    // Part 2: at the generation's cell limit (10 cells), changing one element of a 10-element
    // list fails because rebuilding the list needs 10 cells, while clearing to `[]` needs 0 cells
    // and succeeds.
    let (cell_prog, cell_root) = compile_source(
        r#"
        component App {
            prop xs: list<int> = []
            view { Text("cells") }
        }
        "#,
    );
    let tight_budget = StringMemoryBudget::for_instance(
        DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
        DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
        GenerationBudget::new(10),
    );
    let live_cells = LiveComponent::new_with_host_and_budget(
        cell_prog,
        cell_root,
        tight_budget,
        HostSetup {
            values: vec![("xs".into(), HostValue::List(vec![HostValue::Int(1); 10]))],
            bindings: vec![],
        },
    )
    .expect("exact 10 cells fit");
    let mut cell_coord = FrameCoordinator::new(live_cells);
    let mut cell_errors = RuntimeErrorBuffer::new();

    // Changing one element needs 10 cells for the rebuilt list -> fails (10 + 10 > 10).
    assert!(!cell_coord.apply_host_writes(
        vec![HostWrite::Patch {
            prop: "xs".into(),
            ops: vec![PatchOp::Set {
                path: vec![PathStep::Index(0)],
                value: HostValue::Int(2),
            }],
        }],
        &mut cell_errors,
    ));
    assert_eq!(cell_errors.len(), 1);
    assert_eq!(cell_errors.as_slice()[0].prop(), Some("xs"));

    // Clearing to `[]` needs 0 cells -> succeeds even at the cell limit.
    cell_errors.take();
    assert!(cell_coord.apply_host_writes(
        vec![HostWrite::Set {
            prop: "xs".into(),
            value: HostValue::List(vec![]),
        }],
        &mut cell_errors,
    ));
    assert!(cell_errors.is_empty());
    let Ok(Value::List(cleared)) = cell_coord.component.field_value("xs") else {
        panic!("expected list");
    };
    assert!(cleared.items().is_empty());
}

#[test]
fn patch_paths_resolve_by_name_after_reload_swapping_or_removing_fields() {
    let rev0 = revision_source(
        "app.wf",
        r#"
        record Pair { a: int = 1, b: int = 2 }
        component App {
            prop pair: Pair
            derived pa: int = pair.a
            derived pb: int = pair.b
            view { Text("a={pa} b={pb}") }
        }
        "#,
    );
    let rev_swapped = revision_source(
        "app.wf",
        r#"
        record Pair { b: int = 2, a: int = 1 }
        component App {
            prop pair: Pair
            derived pa: int = pair.a
            derived pb: int = pair.b
            view { Text("a={pa} b={pb}") }
        }
        "#,
    );
    let rev_removed = revision_source(
        "app.wf",
        r#"
        record Pair { b: int = 2 }
        component App {
            prop pair: Pair
            derived pb: int = pair.b
            view { Text("b={pb}") }
        }
        "#,
    );

    // Swap `a` and `b`: queued patch of `a` (checked against Gen 0) modifies `a` in Gen 1.
    let mut coord = FrameCoordinator::from_revision(rev0).expect("start");
    let mut errors = RuntimeErrorBuffer::new();
    let _ = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());

    let queued_patch = HostWrite::Patch {
        prop: "pair".into(),
        ops: vec![PatchOp::Set {
            path: vec![PathStep::Field("a".into())],
            value: HostValue::Int(99),
        }],
    };
    let (p0, r0) = coord.current_schema();
    assert_eq!(check_host_write(&p0, r0, &queued_patch), Ok(()));

    coord.accept_reload(ReloadUpdate::Ready(rev_swapped));
    let _ = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());

    assert!(coord.apply_host_writes(vec![queued_patch], &mut errors));
    assert!(errors.is_empty());
    let (_, list, _) = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());
    assert!(frame_texts(&list).iter().any(|t| t == "a=99 b=2"));

    // Remove `a`: a fresh coordinator (where `pair` is not yet written) commits the reload and
    // rejects a queued two-op patch touching `b` then `a`, applying neither.
    let rev0_again = revision_source(
        "app.wf",
        r#"
        record Pair { a: int = 1, b: int = 2 }
        component App {
            prop pair: Pair
            derived pa: int = pair.a
            derived pb: int = pair.b
            view { Text("a={pa} b={pb}") }
        }
        "#,
    );
    let mut coord2 = FrameCoordinator::from_revision(rev0_again).expect("start 2");
    let _ = present_frame(&mut coord2, FrameStatus::Rendered, &mut errors);
    let queued_two = HostWrite::Patch {
        prop: "pair".into(),
        ops: vec![
            PatchOp::Set {
                path: vec![PathStep::Field("b".into())],
                value: HostValue::Int(50),
            },
            PatchOp::Set {
                path: vec![PathStep::Field("a".into())],
                value: HostValue::Int(99),
            },
        ],
    };
    let (p2, r2) = coord2.current_schema();
    assert_eq!(check_host_write(&p2, r2, &queued_two), Ok(()));

    coord2.accept_reload(ReloadUpdate::Ready(rev_removed));
    let _ = present_frame(&mut coord2, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());

    assert!(!coord2.apply_host_writes(vec![queued_two], &mut errors));
    assert_eq!(errors.len(), 1);
    assert_eq!(errors.as_slice()[0].prop(), Some("pair"));
    let (_, list2, _) = present_frame(&mut coord2, FrameStatus::Rendered, &mut errors);
    assert!(frame_texts(&list2).iter().any(|t| t == "b=2"));
}

#[test]
fn failed_write_stops_patches_across_reloads_until_whole_write_applies() {
    let rev0 = revision_source(
        "app.wf",
        r#"
        component App {
            prop xs: list<int> = [1, 2]
            prop ys: list<int> = [10]
            view { Text("v0") }
        }
        "#,
    );
    let rev_bad = revision_source(
        "app.wf",
        r#"
        record Bad { x: int = 1 / (2 - 2) }
        component App {
            prop xs: list<int> = [1, 2]
            prop ys: list<int> = [10]
            view { Text("bad") }
        }
        "#,
    );
    let rev1 = revision_source(
        "app.wf",
        r#"
        component App {
            prop xs: list<int> = [1, 2]
            prop ys: list<int> = [10]
            view { Text("v1") }
        }
        "#,
    );

    let mut coord = FrameCoordinator::from_revision(rev0).expect("start");
    let mut errors = RuntimeErrorBuffer::new();
    let _ = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());

    // Cause a patch to `xs` to fail when it applies (out-of-range remove).
    assert!(!coord.apply_host_writes(
        vec![HostWrite::Patch {
            prop: "xs".into(),
            ops: vec![PatchOp::Remove {
                path: vec![],
                index: 5,
            }],
        }],
        &mut errors,
    ));
    assert_eq!(errors.len(), 1);
    assert_eq!(errors.as_slice()[0].prop(), Some("xs"));
    errors.take();

    // A later valid patch to `xs` fails without applying and says a whole write is needed, while
    // patching `ys` still succeeds.
    assert!(coord.apply_host_writes(
        vec![
            HostWrite::Patch {
                prop: "xs".into(),
                ops: vec![PatchOp::Push {
                    path: vec![],
                    value: HostValue::Int(3),
                }],
            },
            HostWrite::Patch {
                prop: "ys".into(),
                ops: vec![PatchOp::Push {
                    path: vec![],
                    value: HostValue::Int(20),
                }],
            },
        ],
        &mut errors,
    ));
    assert_eq!(errors.len(), 1);
    assert_eq!(errors.as_slice()[0].prop(), Some("xs"));
    assert!(errors.as_slice()[0].to_string().contains("whole write"));
    let Ok(Value::List(xs_still)) = coord.component.field_value("xs") else {
        panic!("expected list");
    };
    assert_eq!(xs_still.items(), &[Value::Int(1), Value::Int(2)]);
    let Ok(Value::List(ys_updated)) = coord.component.field_value("ys") else {
        panic!("expected list");
    };
    assert_eq!(ys_updated.items(), &[Value::Int(10), Value::Int(20)]);

    // Rejected reload keeps patches stopped.
    errors.take();
    coord.accept_reload(ReloadUpdate::Ready(rev_bad));
    let _ = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert_eq!(errors.len(), 1);
    errors.take();

    // Committed reload ALSO keeps patches to `xs` stopped (even though `xs` was never written).
    coord.accept_reload(ReloadUpdate::Ready(rev1));
    let _ = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());

    assert!(!coord.apply_host_writes(
        vec![HostWrite::Patch {
            prop: "xs".into(),
            ops: vec![PatchOp::Push {
                path: vec![],
                value: HostValue::Int(4),
            }],
        }],
        &mut errors,
    ));
    assert_eq!(errors.len(), 1);
    assert_eq!(errors.as_slice()[0].prop(), Some("xs"));
    assert!(errors.as_slice()[0].to_string().contains("whole write"));
    errors.take();

    // A whole write to `xs` applies and resumes patching.
    assert!(coord.apply_host_writes(
        vec![HostWrite::Set {
            prop: "xs".into(),
            value: HostValue::List(vec![HostValue::Int(1), HostValue::Int(2)]),
        }],
        &mut errors,
    ));
    assert!(errors.is_empty());
    assert!(coord.apply_host_writes(
        vec![HostWrite::Patch {
            prop: "xs".into(),
            ops: vec![PatchOp::Push {
                path: vec![],
                value: HostValue::Int(9),
            }],
        }],
        &mut errors,
    ));
    assert!(errors.is_empty());
    let Ok(Value::List(xs_resumed)) = coord.component.field_value("xs") else {
        panic!("expected list");
    };
    assert_eq!(
        xs_resumed.items(),
        &[Value::Int(1), Value::Int(2), Value::Int(9)]
    );
}

#[test]
fn events_follow_rfc0006_forwarding_hooks_and_handler_writes() {
    let (program, root) = compile_source(
        r#"
        record Payload {
            id: int,
            label: string = "x",
        }

        component App {
            prop reply: string = "waiting"
            prop on_first: action(int)
            prop on_second: action(int)
            prop on_unbound: action(int)
            prop on_confirm: action
            prop on_payload: action(int, float, Payload, option<string>)
            state zero: int = 0
            state scratch: int = 0
            view {
                Column {
                    Text(reply)
                    Button("TwoAndFail", on_click: {
                        on_first(10)
                        on_unbound(99)
                        on_second(20)
                        scratch = 1 / zero
                    })
                    Button("DirectConfirm", on_click: on_confirm)
                    Leaf(on_child_click: on_confirm, on_child_data: on_payload)
                }
            }
        }

        component Leaf {
            prop on_child_click: action
            prop on_child_data: action(int, float, Payload, option<string>)
            on_mount {
                on_child_data(7, 3, Payload(label: "hi", id: 1), some("yes"))
            }
            view {
                Button("Leaf", on_click: on_child_click)
            }
        }
        "#,
    );

    let setup = HostSetup {
        values: vec![],
        bindings: vec![
            "on_first".into(),
            "on_second".into(),
            "on_confirm".into(),
            "on_payload".into(),
        ],
    };
    let live = LiveComponent::new_with_host(program, root, setup).expect("start");
    let mut coord = FrameCoordinator::new(live);
    let mut errors = RuntimeErrorBuffer::new();

    // First frame submission runs Leaf's `on_mount`, queueing `on_payload` with field declaration
    // order (`id` before `label`) and `int` coerced to `float`.
    let _ = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());
    let mount_events = coord.take_host_events();
    assert_eq!(mount_events.len(), 1);
    assert_eq!(mount_events[0].name(), "on_payload");
    assert_eq!(
        mount_events[0].args(),
        &[
            HostValue::Int(7),
            HostValue::Float(3.0),
            HostValue::Record(vec![
                ("id".into(), HostValue::Int(1)),
                ("label".into(), HostValue::String("hi".into())),
            ]),
            HostValue::Some(Box::new(HostValue::String("yes".into()))),
        ]
    );
    assert!(coord.take_host_events().is_empty());

    // RFC 0006 M3c test: two bound callbacks of the same type before a failing statement queue
    // both events in order (unbound callback queues nothing); caller delivers events before errors.
    assert!(!click_button(&mut coord, 0, &mut errors));
    let events = coord.take_host_events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].name(), "on_first");
    assert_eq!(events[0].args(), &[HostValue::Int(10)]);
    assert_eq!(events[1].name(), "on_second");
    assert_eq!(events[1].args(), &[HostValue::Int(20)]);
    let reported = errors.take();
    assert_eq!(reported.len(), 1);
    assert!(matches!(reported[0], RuntimeError::Action(_)));

    // Direct `on_click: on_confirm` and forwarded child `on_click: on_child_click` both queue
    // under the root prop's name `"on_confirm"`.
    assert!(click_button(&mut coord, 1, &mut errors));
    assert!(click_button(&mut coord, 2, &mut errors));
    assert!(errors.is_empty());
    let confirm_events = coord.take_host_events();
    assert_eq!(confirm_events.len(), 2);
    assert_eq!(confirm_events[0].name(), "on_confirm");
    assert!(confirm_events[0].args().is_empty());
    assert_eq!(confirm_events[1].name(), "on_confirm");
    assert!(confirm_events[1].args().is_empty());

    // A write made after taking events (as an event handler would) applies before the next frame.
    assert!(coord.apply_host_writes(
        vec![HostWrite::Set {
            prop: "reply".into(),
            value: HostValue::String("handled".into()),
        }],
        &mut errors,
    ));
    let (_, list, _) = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());
    assert!(frame_texts(&list).iter().any(|t| t == "handled"));
}

#[test]
fn event_queue_bounds_fail_at_exceeding_invocation_across_actions_and_hooks() {
    // Part 1: 16 MiB copied string bytes across 17 invocations in one click action (real limit).
    // Each `on_big(big)` charges 6 bytes for `"on_big"` plus 1 MiB for `big`, so 15 fit and the
    // 16th fails before anything is copied.
    let (prog_bytes, root_bytes) = compile_source(
        r#"
        component App {
            prop big: string = ""
            prop on_big: action(string)
            view {
                Button("Emit17", on_click: {
                    on_big(big) on_big(big) on_big(big) on_big(big)
                    on_big(big) on_big(big) on_big(big) on_big(big)
                    on_big(big) on_big(big) on_big(big) on_big(big)
                    on_big(big) on_big(big) on_big(big) on_big(big)
                    on_big(big)
                })
            }
        }
        "#,
    );
    let one_mib = "m".repeat(DEFAULT_MAX_INTERPOLATED_STRING_BYTES);
    let mut coord_bytes = FrameCoordinator::new(
        LiveComponent::new_with_host(
            prog_bytes,
            root_bytes,
            HostSetup {
                values: vec![("big".into(), HostValue::String(one_mib.clone()))],
                bindings: vec!["on_big".into()],
            },
        )
        .expect("start"),
    );
    let mut errors = RuntimeErrorBuffer::new();
    let _ = present_frame(&mut coord_bytes, FrameStatus::Rendered, &mut errors);
    assert!(!click_button(&mut coord_bytes, 0, &mut errors));
    let evs = coord_bytes.take_host_events();
    assert_eq!(evs.len(), 15);
    assert_eq!(errors.len(), 1);
    assert!(matches!(errors.as_slice()[0], RuntimeError::Action(_)));
    assert!(errors.as_slice()[0]
        .to_string()
        .contains(&MAX_HOST_EVENT_STRING_BYTES.to_string()));
    drop(evs);

    // Part 2: 16 MiB copied string bytes across multiple `on_mount` hooks of one submission.
    let (prog_hooks, root_hooks) = compile_source(
        r#"
        component App {
            prop big: string = ""
            prop ids: list<int> = []
            prop on_big: action(string)
            view {
                Column {
                    for id in ids key id {
                        Child(payload: big, emit: on_big)
                    }
                }
            }
        }
        component Child {
            prop payload: string
            prop emit: action(string)
            on_mount { emit(payload) }
            view { Text("c") }
        }
        "#,
    );
    let mut coord_hooks = FrameCoordinator::new(
        LiveComponent::new_with_host(
            prog_hooks,
            root_hooks,
            HostSetup {
                values: vec![
                    ("big".into(), HostValue::String(one_mib)),
                    (
                        "ids".into(),
                        HostValue::List((0..18).map(HostValue::Int).collect()),
                    ),
                ],
                bindings: vec!["on_big".into()],
            },
        )
        .expect("start hooks"),
    );
    let mut hook_errors = RuntimeErrorBuffer::new();
    let _ = present_frame(&mut coord_hooks, FrameStatus::Rendered, &mut hook_errors);
    let hook_evs = coord_hooks.take_host_events();
    assert_eq!(hook_evs.len(), 15);
    // Hooks 16, 17 and 18 each failed on the event queue bound while hooks 1..=15 stayed queued.
    assert_eq!(hook_errors.len(), 3);
    assert!(matches!(hook_errors.as_slice()[0], RuntimeError::Action(_)));
    assert!(matches!(hook_errors.as_slice()[1], RuntimeError::Action(_)));
    assert!(matches!(hook_errors.as_slice()[2], RuntimeError::Action(_)));
    drop(hook_evs);

    // Part 3: 1,048,576 cell bound (each 65,536-elem list argument counts 65,537 cells; 15 fit,
    // 16th fails before copying).
    let (prog_cells, root_cells) = compile_source(
        r#"
        component App {
            prop xs: list<int> = []
            prop on_xs: action(list<int>)
            view {
                Button("Emit16", on_click: {
                    on_xs(xs) on_xs(xs) on_xs(xs) on_xs(xs)
                    on_xs(xs) on_xs(xs) on_xs(xs) on_xs(xs)
                    on_xs(xs) on_xs(xs) on_xs(xs) on_xs(xs)
                    on_xs(xs) on_xs(xs) on_xs(xs) on_xs(xs)
                })
            }
        }
        "#,
    );
    let mut coord_cells = FrameCoordinator::new(
        LiveComponent::new_with_host(
            prog_cells,
            root_cells,
            HostSetup {
                values: vec![(
                    "xs".into(),
                    HostValue::List(vec![HostValue::Int(1); MAX_LIST_LEN]),
                )],
                bindings: vec!["on_xs".into()],
            },
        )
        .expect("start cells"),
    );
    let mut cell_errors = RuntimeErrorBuffer::new();
    let _ = present_frame(&mut coord_cells, FrameStatus::Rendered, &mut cell_errors);
    assert!(!click_button(&mut coord_cells, 0, &mut cell_errors));
    let cell_evs = coord_cells.take_host_events();
    assert_eq!(cell_evs.len(), 15);
    assert_eq!(cell_errors.len(), 1);
    assert!(cell_errors.as_slice()[0]
        .to_string()
        .contains(&MAX_HOST_EVENT_CELLS.to_string()));
    drop(cell_evs);

    // Part 4: real 65,536 event count bound across two clicks and reset on `take_host_events()`.
    // A 15-level doubling component chain emits 2^15 = 32,768 events per click (within the
    // 65,536 per-action callback budget). Two clicks queue 65,536 events; a third fails on the
    // very first event, keeping all 65,536 queued events, and `take_host_events()` resets the bound.
    let mut doubling_src = String::from(
        r#"
        component Leaf {
            prop cb: action
            view { Button("Burst", on_click: { cb() }) }
        }
        "#,
    );
    for level in 1..=15 {
        let child = if level == 1 {
            "Leaf".to_string()
        } else {
            format!("L{}", level - 1)
        };
        doubling_src.push_str(&format!(
            "component L{level} {{ prop cb: action view {{ {child}(cb: {{ cb(), cb() }}) }} }}\n"
        ));
    }
    let full_count_src = format!(
        "component App {{ prop on_ping: action view {{ L15(cb: on_ping) }} }}\n{doubling_src}"
    );
    let (prog_count, root_count) = compile_source(&full_count_src);
    let mut coord_count = FrameCoordinator::new(
        LiveComponent::new_with_host(
            prog_count,
            root_count,
            HostSetup {
                values: vec![],
                bindings: vec!["on_ping".into()],
            },
        )
        .expect("start count"),
    );
    let mut count_errors = RuntimeErrorBuffer::new();
    let _ = present_frame(&mut coord_count, FrameStatus::Rendered, &mut count_errors);
    assert!(count_errors.is_empty());
    // Click 1: 32,768 events. Click 2: 65,536 events (at the exact bound).
    assert!(click_button(&mut coord_count, 0, &mut count_errors));
    assert!(click_button(&mut coord_count, 0, &mut count_errors));
    assert!(count_errors.is_empty());
    // Click 3: event #65,537 fails immediately and keeps all 65,536 prior events.
    assert!(!click_button(&mut coord_count, 0, &mut count_errors));
    assert_eq!(coord_count.take_host_events().len(), MAX_HOST_EVENTS);
    assert_eq!(count_errors.len(), 1);
    assert!(count_errors.as_slice()[0]
        .to_string()
        .contains(&MAX_HOST_EVENTS.to_string()));

    // After `take_host_events()`, the queue is reset and accepts another 32,768 events.
    count_errors.take();
    assert!(click_button(&mut coord_count, 0, &mut count_errors));
    assert!(count_errors.is_empty());
    assert_eq!(coord_count.take_host_events().len(), 32_768);
}

fn callback_param_types<'a>(
    program: &'a ExecutableProgram,
    root: ComponentId,
    prop_name: &str,
) -> &'a [ValueType] {
    let field = program.components()[root.index()]
        .fields()
        .iter()
        .find(|f| f.name() == prop_name)
        .expect("callback prop");
    let ValueType::Action(action_id) = field.ty() else {
        panic!("expected action prop");
    };
    program.types().action_params(action_id)
}

#[test]
fn event_queue_counts_prop_name_bytes() {
    let (program, root) = compile_source(
        r#"
        component App {
            prop on_notify: action(string)
            prop on_ping: action
            view { Text("") }
        }
        "#,
    );

    // Payload `"hello"` (5 bytes) alone fits under limit 13, but `"on_notify"` (9 bytes) + 5 = 14.
    let notify_params = callback_param_types(&program, root, "on_notify");
    let payload = [Value::String(SharedStr::from("hello"))];
    let total = "on_notify".len() + "hello".len();
    assert_eq!(total, 14);

    let mut under = HostEventQueue::with_limits(16, total - 1, 64);
    let err = under
        .push_event(&program, "on_notify", notify_params, &payload)
        .expect_err("payload plus prop name exceeding limit must fail");
    assert!(err.contains(&(total - 1).to_string()));
    assert!(under.events().is_empty());
    assert_eq!(under.string_bytes(), 0);
    assert_eq!(under.cells(), 0);

    let mut exact = HostEventQueue::with_limits(16, total, 64);
    exact
        .push_event(&program, "on_notify", notify_params, &payload)
        .expect("payload plus prop name equal to limit must succeed");
    assert_eq!(exact.events().len(), 1);
    assert_eq!(exact.string_bytes(), total);
    assert_eq!(exact.cells(), 1);
    assert_eq!(exact.events()[0].name(), "on_notify");
    assert_eq!(
        exact.events()[0].args(),
        &[HostValue::String("hello".into())]
    );

    // Zero-argument callback still charges its prop name bytes.
    let ping_params = callback_param_types(&program, root, "on_ping");
    let ping_total = "on_ping".len();
    let mut ping_under = HostEventQueue::with_limits(16, ping_total - 1, 64);
    let ping_err = ping_under
        .push_event(&program, "on_ping", ping_params, &[])
        .expect_err("prop name alone exceeding limit must fail");
    assert!(ping_err.contains(&(ping_total - 1).to_string()));
    assert!(ping_under.events().is_empty());
    assert_eq!(ping_under.string_bytes(), 0);
    assert_eq!(ping_under.cells(), 0);

    let mut ping_exact = HostEventQueue::with_limits(16, ping_total, 64);
    ping_exact
        .push_event(&program, "on_ping", ping_params, &[])
        .expect("prop name equal to limit must succeed");
    assert_eq!(ping_exact.events().len(), 1);
    assert_eq!(ping_exact.string_bytes(), ping_total);
    assert_eq!(ping_exact.cells(), 0);
}

#[test]
fn event_queue_counts_record_field_name_bytes() {
    let (program, root) = compile_source(
        r#"
        record Item {
            alpha: string,
            count: int,
            title: string,
        }
        record Wrapper {
            inner: Item,
            note: string,
        }
        component App {
            prop on_item: action(Item)
            prop on_items: action(list<Item>)
            prop on_opt_item: action(option<Item>)
            prop on_wrapper: action(Wrapper)
            view { Text("") }
        }
        "#,
    );

    let make_item = |alpha: &str, count: i64, title: &str| {
        let fields = vec![
            Value::String(SharedStr::from(alpha)),
            Value::Int(count),
            Value::String(SharedStr::from(title)),
        ];
        let size = compound_size(&fields);
        Value::Record(Compound::new(fields, size))
    };

    let assert_exact_bound = |prop_name: &str,
                              param_types: &[ValueType],
                              args: &[Value],
                              expected_bytes: usize,
                              expected_cells: usize| {
        let mut under = HostEventQueue::with_limits(16, expected_bytes - 1, 64);
        let err = under
            .push_event(&program, prop_name, param_types, args)
            .expect_err("one byte under total must fail");
        assert!(err.contains(&(expected_bytes - 1).to_string()));
        assert!(under.events().is_empty());
        assert_eq!(under.string_bytes(), 0);
        assert_eq!(under.cells(), 0);

        let mut exact = HostEventQueue::with_limits(16, expected_bytes, 64);
        exact
            .push_event(&program, prop_name, param_types, args)
            .expect("exact total must succeed");
        assert_eq!(exact.events().len(), 1);
        assert_eq!(exact.string_bytes(), expected_bytes);
        assert_eq!(exact.cells(), expected_cells);
        exact.take()
    };

    let item_field_names = "alpha".len() + "count".len() + "title".len();
    assert_eq!(item_field_names, 15);

    // 1. Record argument with empty strings: prop name + all 3 field names (including `int` field).
    let on_item_params = callback_param_types(&program, root, "on_item");
    let empty_item = make_item("", 7, "");
    let item_events = assert_exact_bound(
        "on_item",
        on_item_params,
        &[empty_item],
        "on_item".len() + item_field_names,
        4,
    );
    assert_eq!(
        item_events[0].args(),
        &[HostValue::Record(vec![
            ("alpha".into(), HostValue::String(String::new())),
            ("count".into(), HostValue::Int(7)),
            ("title".into(), HostValue::String(String::new())),
        ])]
    );

    // 2. List of records: every element contributes all field names plus its string payloads.
    let on_items_params = callback_param_types(&program, root, "on_items");
    let list_elems = vec![make_item("ab", 1, ""), make_item("", 2, "cde")];
    let list_size = compound_size(&list_elems);
    let list_val = Value::List(Compound::new(list_elems, list_size));
    let list_total = "on_items".len() + 2 * item_field_names + "ab".len() + "cde".len();
    let list_events = assert_exact_bound("on_items", on_items_params, &[list_val], list_total, 9);
    assert_eq!(list_events[0].name(), "on_items");

    // 3. Record inside `some`: prop name + inner record's field names + payloads.
    let on_opt_params = callback_param_types(&program, root, "on_opt_item");
    let opt_inner = make_item("hi", 3, "yo");
    let opt_some = Value::Some(Compound::new(vec![opt_inner.clone()], 1 + opt_inner.size()));
    let opt_some_total = "on_opt_item".len() + item_field_names + "hi".len() + "yo".len();
    let opt_events =
        assert_exact_bound("on_opt_item", on_opt_params, &[opt_some], opt_some_total, 5);
    assert_eq!(opt_events[0].name(), "on_opt_item");

    // `none` for `option<Item>` charges only the prop name, not the absent record's field names.
    let _ = assert_exact_bound(
        "on_opt_item",
        on_opt_params,
        &[Value::None],
        "on_opt_item".len(),
        1,
    );

    // 4. Nested record: both outer and inner field names count.
    let on_wrapper_params = callback_param_types(&program, root, "on_wrapper");
    let wrapper_fields = vec![make_item("x", 0, ""), Value::String(SharedStr::from("y"))];
    let wrapper_size = compound_size(&wrapper_fields);
    let wrapper_val = Value::Record(Compound::new(wrapper_fields, wrapper_size));
    let wrapper_total = "on_wrapper".len()
        + "inner".len()
        + item_field_names
        + "x".len()
        + "note".len()
        + "y".len();
    let _ = assert_exact_bound(
        "on_wrapper",
        on_wrapper_params,
        &[wrapper_val],
        wrapper_total,
        6,
    );

    // 5. A record value whose field count differs from its type is left for `value_to_host`.
    let malformed = Value::Record(Compound::new(
        vec![Value::String(SharedStr::from("only"))],
        1,
    ));
    let mut mismatch_queue = HostEventQueue::with_limits(16, "on_item".len(), 64);
    let mismatch_err = mismatch_queue
        .push_event(&program, "on_item", on_item_params, &[malformed])
        .expect_err("wrong field count must fail in conversion");
    assert!(mismatch_err.contains("expected 3 field(s), found 1"));
    assert!(mismatch_queue.events().is_empty());
    assert_eq!(mismatch_queue.string_bytes(), 0);
    assert_eq!(mismatch_queue.cells(), 0);
}

#[test]
fn event_queue_rejection_leaves_prior_events_and_counters_unchanged() {
    let (program, root) = compile_source(
        r#"
        record Item {
            alpha: string,
            count: int,
            title: string,
        }
        component App {
            prop on_notify: action(string)
            prop on_item: action(Item)
            view { Text("") }
        }
        "#,
    );

    let on_notify_params = callback_param_types(&program, root, "on_notify");
    let on_item_params = callback_param_types(&program, root, "on_item");
    let make_item = |alpha: &str, count: i64, title: &str| {
        let fields = vec![
            Value::String(SharedStr::from(alpha)),
            Value::Int(count),
            Value::String(SharedStr::from(title)),
        ];
        let size = compound_size(&fields);
        Value::Record(Compound::new(fields, size))
    };

    let first_bytes = "on_notify".len() + "ok".len(); // 11
    let second_bytes = "on_item".len() + "alpha".len() + "count".len() + "title".len() + 2; // 24
    let limit = first_bytes + second_bytes - 1; // 34: 1 byte short for the second event

    let mut queue = HostEventQueue::with_limits(16, limit, 64);
    queue
        .push_event(
            &program,
            "on_notify",
            on_notify_params,
            &[Value::String(SharedStr::from("ok"))],
        )
        .expect("first event fits");
    assert_eq!(queue.events().len(), 1);
    assert_eq!(queue.string_bytes(), first_bytes);
    assert_eq!(queue.cells(), 1);

    let err = queue
        .push_event(
            &program,
            "on_item",
            on_item_params,
            &[make_item("a", 1, "b")],
        )
        .expect_err("second event exceeds limit by 1 byte");
    assert!(err.contains(&limit.to_string()));
    assert_eq!(queue.events().len(), 1);
    assert_eq!(queue.string_bytes(), first_bytes);
    assert_eq!(queue.cells(), 1);
    assert_eq!(queue.events()[0].name(), "on_notify");
    assert_eq!(queue.events()[0].args(), &[HostValue::String("ok".into())]);

    // An event that fits within the remaining capacity still succeeds afterwards.
    let empty_item_bytes = "on_item".len() + "alpha".len() + "count".len() + "title".len(); // 22
    queue
        .push_event(&program, "on_item", on_item_params, &[make_item("", 2, "")])
        .expect("smaller record event fits in remaining bytes");
    assert_eq!(queue.events().len(), 2);
    assert_eq!(queue.string_bytes(), first_bytes + empty_item_bytes);
    assert_eq!(queue.cells(), 5);

    let taken = queue.take();
    assert_eq!(taken.len(), 2);
    assert_eq!(taken[0].name(), "on_notify");
    assert_eq!(taken[0].args(), &[HostValue::String("ok".into())]);
    assert_eq!(taken[1].name(), "on_item");
    assert!(queue.events().is_empty());
    assert_eq!(queue.string_bytes(), 0);
    assert_eq!(queue.cells(), 0);
}

#[test]
fn reload_carries_over_written_props_and_bindings_even_on_root_rename_and_rejects_incompatibilities(
) {
    let rev0 = revision_source(
        "app.wf",
        r#"
        theme dark { window_bg: #111111 }
        component App {
            prop title: string = "init"
            prop skin: theme = dark
            prop on_go: action(int)
            state counter: int = 10
            view {
                Column {
                    Text("{title}:{counter}")
                    Button("Go", on_click: { counter = counter + 1, on_go(counter) })
                }
            }
        }
        "#,
    );
    let rev_renamed = revision_source(
        "app.wf",
        r#"
        theme dark { window_bg: #222222 }
        component RenamedApp {
            prop title: string = "fresh-default"
            prop skin: theme = dark
            prop on_go: action(int)
            state counter: int = 10
            theme = skin
            view {
                Column {
                    Text("{title}:{counter}")
                    Button("Go", on_click: { counter = counter + 1, on_go(counter) })
                }
            }
        }
        "#,
    );

    let mut coord = FrameCoordinator::from_revision_with_host(
        rev0,
        HostSetup {
            values: vec![
                ("title".into(), HostValue::String("host-title".into())),
                ("skin".into(), HostValue::Theme("dark".into())),
            ],
            bindings: vec!["on_go".into()],
        },
    )
    .expect("start");
    let mut errors = RuntimeErrorBuffer::new();
    let _ = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());

    // Advance `counter` to 11 so we can verify `state` resets on root rename while host props stay.
    assert!(click_button(&mut coord, 0, &mut errors));
    assert_eq!(coord.take_host_events()[0].args(), &[HostValue::Int(11)]);

    // Reload renaming `App` -> `RenamedApp`: host-written `title`, `skin` and `on_go` survive;
    // `state counter` resets to 10.
    coord.accept_reload(ReloadUpdate::Ready(rev_renamed));
    let (_, list, bg) = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
    assert!(errors.is_empty());
    assert_eq!(bg, Color::from_rgb8(0x22, 0x22, 0x22));
    assert!(frame_texts(&list).iter().any(|t| t == "host-title:10"));
    assert!(click_button(&mut coord, 0, &mut errors));
    let evs = coord.take_host_events();
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].name(), "on_go");
    assert_eq!(evs[0].args(), &[HostValue::Int(11)]);

    let (active_prog, _) = coord.current_schema();

    // Incompatible candidates: prop type change, prop removal, callback signature change,
    // callback removal, and removed theme declaration each reject and name the prop.
    let bad_candidates: [(&str, &str); 5] = [
        (
            "title",
            r#"
            theme dark { window_bg: #222222 }
            component RenamedApp {
                prop title: int = 0
                prop skin: theme = dark
                prop on_go: action(int)
                view { Text("{title}") }
            }
            "#,
        ),
        (
            "title",
            r#"
            theme dark { window_bg: #222222 }
            component RenamedApp {
                prop skin: theme = dark
                prop on_go: action(int)
                view { Text("no-title") }
            }
            "#,
        ),
        (
            "on_go",
            r#"
            theme dark { window_bg: #222222 }
            component RenamedApp {
                prop title: string = ""
                prop skin: theme = dark
                prop on_go: action(string)
                view { Text(title) }
            }
            "#,
        ),
        (
            "on_go",
            r#"
            theme dark { window_bg: #222222 }
            component RenamedApp {
                prop title: string = ""
                prop skin: theme = dark
                view { Text(title) }
            }
            "#,
        ),
        (
            "skin",
            r#"
            theme other { window_bg: #333333 }
            component RenamedApp {
                prop title: string = ""
                prop skin: theme = other
                prop on_go: action(int)
                view { Text(title) }
            }
            "#,
        ),
    ];

    for (expected_prop, src) in bad_candidates {
        let cand = revision_source("app.wf", src);
        coord.accept_reload(ReloadUpdate::Ready(cand));
        let _ = present_frame(&mut coord, FrameStatus::Rendered, &mut errors);
        let reported = errors.take();
        assert_eq!(reported.len(), 1);
        assert!(matches!(reported[0], RuntimeError::Reload(_)));
        assert!(reported[0].to_string().contains(expected_prop));
        assert!(Arc::ptr_eq(&coord.current_schema().0, &active_prog));
    }
}

#[test]
fn runtime_error_display_matches_legacy_lines_and_prop_accessor() {
    let action = RuntimeError::Action("integer division by zero".into());
    let frame = RuntimeError::Frame("duplicate key `1` in `for`".into());
    let reload = RuntimeError::Reload("host prop `tasks` changed type".into());
    let host_write = RuntimeError::HostWrite {
        prop: "tasks".into(),
        reason: "list index 5 is out of range for a list of 2 element(s)".into(),
    };

    assert_eq!(action.to_string(), "action error: integer division by zero");
    assert_eq!(
        frame.to_string(),
        "frame evaluation error: duplicate key `1` in `for`"
    );
    assert_eq!(
        reload.to_string(),
        "reload failed: host prop `tasks` changed type"
    );
    assert_eq!(
        host_write.to_string(),
        "host write failed: tasks: list index 5 is out of range for a list of 2 element(s)"
    );

    assert_eq!(action.prop(), None);
    assert_eq!(frame.prop(), None);
    assert_eq!(reload.prop(), None);
    assert_eq!(host_write.prop(), Some("tasks"));

    // Writing through `io::Write` produces exact newline-terminated lines matching `Display`.
    let mut bytes: Vec<u8> = Vec::new();
    let mut buf = RuntimeErrorBuffer::new();
    for err in [action, frame, reload, host_write] {
        use crate::host::RuntimeErrorSink;
        bytes.report(err.clone());
        buf.report(err);
    }
    let expected: String = buf.as_slice().iter().map(|e| format!("{e}\n")).collect();
    assert_eq!(String::from_utf8(bytes).expect("utf8"), expected);
}
