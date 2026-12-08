//! RFC 0009 flex sizing, width-aware text measurement, deep-tree relay, wrap-width painting,
//! and measurement limit / error recovery tests.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use weft_compiler::analyze_source;
use weft_layout::{Rect, Size};
use weft_render::{DisplayList, FontWeight, FrameStatus, PaintCommand, TextAlign};

use crate::baseline_tests::fake_measure;
use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::frame::{build_frame, LabelHeightCache, LabelMeasureEntry};
use crate::live::LiveComponent;
use crate::reload::Revision;
use crate::value::Value;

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
    LiveComponent::new(program, comp).expect("instantiate component")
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
    Revision::new(PathBuf::from("entry.wf"), program).expect("runnable component")
}

fn draw_text_cmds(list: &DisplayList) -> Vec<(String, Rect, f32, TextAlign)> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText {
                rect,
                wrap_width,
                text,
                align,
                ..
            } => Some((text.as_ref().to_owned(), *rect, *wrap_width, *align)),
            _ => None,
        })
        .collect()
}

fn find_text(list: &DisplayList, label: &str) -> (Rect, f32, TextAlign) {
    draw_text_cmds(list)
        .into_iter()
        .find_map(|(t, rect, wrap, align)| (t == label).then_some((rect, wrap, align)))
        .unwrap_or_else(|| panic!("missing DrawText `{label}`"))
}

#[test]
fn wrapping_by_parent_viewport_and_column_alignments() {
    // 1. Long Text view root wraps at the viewport width.
    let mut root_text = live(r#"component App { view { Text("alpha beta gamma delta") } }"#);
    // Words at size 16 Regular (c = 8): alpha=40, beta=32, gamma=40, delta=40.
    // At viewport width 100: "alpha beta" (80), "gamma delta" (88) -> 2 lines (40px).
    let (dl, _) = build_frame(
        &mut root_text,
        Size {
            width: 100.0,
            height: 200.0,
        },
        None,
        None,
        fake_measure,
    )
    .unwrap();
    let (rect, wrap, _) = find_text(&dl, "alpha beta gamma delta");
    assert_eq!(rect.width, 100.0);
    assert_eq!(rect.height, 40.0);
    assert_eq!(wrap, 100.0);

    // 2. Long Text in a Column with width and align: start, center, or stretch wraps at the
    //    column's content width.
    for align in ["start", "center", "stretch"] {
        let src = format!(
            r#"component App {{
                view {{
                    Column(align: {align}, gap: 0).width(100).padding_x(10) {{
                        Text("alpha beta gamma delta")
                    }}
                }}
            }}"#
        );
        // Column content width = 100 - 20 = 80: "alpha beta" (80), "gamma" (40), "delta" (40) -> 60px.
        let mut comp = live(&src);
        let (dl, _) = build_frame(
            &mut comp,
            Size {
                width: 400.0,
                height: 300.0,
            },
            None,
            None,
            fake_measure,
        )
        .unwrap();
        let (rect, wrap, _) = find_text(&dl, "alpha beta gamma delta");
        assert_eq!(rect.width, 80.0, "align={align}");
        assert_eq!(rect.height, 60.0, "align={align}");
        assert_eq!(wrap, 80.0, "align={align}");
    }
}

#[test]
fn row_with_growing_text_and_buttons_under_reactive_column_width() {
    // At size 16 Regular (c = 8):
    // - Text("alpha beta gamma"): natural = 16*8 = 128, min = 40 ("alpha"/"gamma").
    // - Button("Save File") has default padding_x = 8 (16 total):
    //   natural content = 9*8 = 72 -> border = 88; min content = 4*8 = 32 -> border = 48.
    // - Button("Delete") has default padding_x = 8 (16 total):
    //   natural = min content = 6*8 = 48 -> border = 64.
    let src = r#"
        component App {
            state col_w: int = 340
            view {
                Column(width: col_w, gap: 0, align: stretch) {
                    Row(gap: 0) {
                        Text("alpha beta gamma").grow(1)
                        Button("Save File", on_click: { col_w = 240 }).shrink(0)
                    }
                    Row(gap: 0) {
                        Text("alpha beta gamma").grow(1)
                        Button("Open Docs", on_click: { col_w = 140 })
                    }
                    Row(gap: 0) {
                        Text("alpha beta gamma").grow(1)
                        Button("Delete", on_click: { col_w = 90 })
                    }
                }
            }
        }
    "#;
    let mut comp = live(src);
    let vp = Size {
        width: 500.0,
        height: 400.0,
    };

    // Wide frame (340px): growing text takes free width (340 - 88 = 252) on one line;
    // all buttons keep their natural widths.
    let (dl_wide, hits_wide) = build_frame(&mut comp, vp, None, None, fake_measure).unwrap();
    let cmds_wide = draw_text_cmds(&dl_wide);
    assert_eq!(cmds_wide[0].1.width, 252.0);
    assert_eq!(cmds_wide[0].1.height, 20.0);
    assert_eq!(hits_wide[0].rect.width, 88.0);
    assert_eq!(hits_wide[1].rect.width, 88.0);
    assert_eq!(hits_wide[2].rect.width, 64.0);

    // Click button 0: narrows column to 240 -> row 0 text gets 240 - 88 = 152 (still 1 line),
    // then click button 1: narrows column to 140:
    // - Row 0: Save File has shrink: 0 -> keeps natural 88; text gets 140 - 88 = 52 -> wraps to 3 lines (60px)!
    // - Row 1: Open Docs has default shrink: 1 -> shrinks below natural 88 and wraps to 2 lines (40px)!
    comp.run_action(hits_wide[1].action.unwrap()).unwrap();
    let (dl_mid, hits_mid) = build_frame(&mut comp, vp, None, None, fake_measure).unwrap();
    let cmds_mid = draw_text_cmds(&dl_mid);
    // Row 0: growing text wraps; shrink: 0 button keeps natural width 88 and 1-line text.
    assert_eq!(hits_mid[0].rect.width, 88.0);
    assert_eq!(cmds_mid[0].1.width, 52.0);
    assert_eq!(cmds_mid[0].1.height, 60.0);
    assert_eq!(cmds_mid[1].1.height, 20.0);
    // Row 1: default-shrink two-word button narrows below 88 and wraps its label.
    assert!(hits_mid[1].rect.width < 88.0);
    assert_eq!(cmds_mid[3].1.height, 40.0);

    // Click button 2: narrows column to 90 -> one-word Button("Delete") never narrows below its
    // word width + padding (48 + 16 = 64).
    comp.run_action(hits_mid[2].action.unwrap()).unwrap();
    let (_dl_narrow, hits_narrow) = build_frame(&mut comp, vp, None, None, fake_measure).unwrap();
    assert_eq!(hits_narrow[2].rect.width, 64.0);
}

#[test]
fn unbounded_row_keeps_single_line_while_max_width_stretch_and_nested_row_wrap() {
    let narrow_vp = Size {
        width: 80.0,
        height: 200.0,
    };

    // 1. Row view root without width keeps a long Text on one line in a narrow viewport.
    let mut unbounded =
        live(r#"component App { view { Row(gap: 0) { Text("one two three four") } } }"#);
    let (dl1, _) = build_frame(&mut unbounded, narrow_vp, None, None, fake_measure).unwrap();
    let (rect1, wrap1, _) = find_text(&dl1, "one two three four");
    assert_eq!(rect1.width, 144.0);
    assert_eq!(rect1.height, 20.0);
    assert_eq!(wrap1, 144.0);

    // 2. The same Row with max_width: 80 shrinks its text and wraps it.
    let mut max_w_row = live(
        r#"component App { view { Row(gap: 0).max_width(80) { Text("one two three four") } } }"#,
    );
    let (dl2, _) = build_frame(&mut max_w_row, narrow_vp, None, None, fake_measure).unwrap();
    let (rect2, wrap2, _) = find_text(&dl2, "one two three four");
    assert_eq!(rect2.width, 80.0);
    assert!(rect2.height > 20.0);
    assert_eq!(wrap2, 80.0);

    // 3. The same Row stretched by a Column with width: 80 shrinks its text and wraps it.
    let mut stretched = live(
        r#"component App {
            view {
                Column(align: stretch, gap: 0).width(80) {
                    Row(gap: 0) { Text("one two three four") }
                }
            }
        }"#,
    );
    let (dl3, _) = build_frame(
        &mut stretched,
        Size {
            width: 300.0,
            height: 200.0,
        },
        None,
        None,
        fake_measure,
    )
    .unwrap();
    let (rect3, wrap3, _) = find_text(&dl3, "one two three four");
    assert_eq!(rect3.width, 80.0);
    assert!(rect3.height > 20.0);
    assert_eq!(wrap3, 80.0);

    // 4. A Text with max_width in the unbounded Row wraps within its maximum.
    let mut bounded_text = live(
        r#"component App {
            view {
                Row(gap: 0) { Text("one two three four").max_width(80) }
            }
        }"#,
    );
    let (dl4, _) = build_frame(&mut bounded_text, narrow_vp, None, None, fake_measure).unwrap();
    let (rect4, wrap4, _) = find_text(&dl4, "one two three four");
    assert_eq!(rect4.width, 80.0);
    assert!(rect4.height > 20.0);
    assert_eq!(wrap4, 80.0);

    // 5. The same Row with min_width: 0 as the only item of a 60px Row gets 60px and wraps at 60px.
    let mut nested = live(
        r#"component App {
            view {
                Row(gap: 0).width(60) {
                    Row(gap: 0).min_width(0) {
                        Text("one two three four")
                    }
                }
            }
        }"#,
    );
    let (dl5, _) = build_frame(
        &mut nested,
        Size {
            width: 300.0,
            height: 200.0,
        },
        None,
        None,
        fake_measure,
    )
    .unwrap();
    let (rect5, wrap5, _) = find_text(&dl5, "one two three four");
    assert_eq!(rect5.width, 60.0);
    assert!(rect5.height > 20.0);
    assert_eq!(wrap5, 60.0);
}

#[test]
fn box_sizes_overflow_height_auto_min_max_width_zero_content_and_border() {
    let vp = Size {
        width: 400.0,
        height: 400.0,
    };

    // 1. Word wider than its box overflows while box keeps its assigned width.
    let mut overflow = live(r#"component App { view { Text("superlongword").width(40) } }"#);
    let (dl, _) = build_frame(&mut overflow, vp, None, None, fake_measure).unwrap();
    let (rect, wrap, _) = find_text(&dl, "superlongword");
    assert_eq!(rect.width, 40.0);
    assert_eq!(rect.height, 20.0);
    assert_eq!(wrap, 40.0);

    // 2. Label with height: 100 whose text wraps to 60 keeps 100 in a Column with room,
    //    shrinks only to 60 in a 40px Column, and shrinks to 40 with min_height: 0.
    //    ("aa bb cc" at width 24 -> 3 lines -> 60px).
    let mut roomy = live(
        r#"component App {
            view {
                Column(gap: 0).height(200) {
                    Text("aa bb cc").width(24).height(100)
                }
            }
        }"#,
    );
    let (dl_roomy, _) = build_frame(&mut roomy, vp, None, None, fake_measure).unwrap();
    assert_eq!(find_text(&dl_roomy, "aa bb cc").0.height, 100.0);

    let mut tight_auto = live(
        r#"component App {
            view {
                Column(gap: 0).height(40) {
                    Text("aa bb cc").width(24).height(100)
                }
            }
        }"#,
    );
    let (dl_tight, _) = build_frame(&mut tight_auto, vp, None, None, fake_measure).unwrap();
    assert_eq!(find_text(&dl_tight, "aa bb cc").0.height, 60.0);

    let mut tight_zero_min = live(
        r#"component App {
            view {
                Column(gap: 0).height(40) {
                    Text("aa bb cc").width(24).height(100).min_height(0)
                }
            }
        }"#,
    );
    let (dl_zero_min, _) = build_frame(&mut tight_zero_min, vp, None, None, fake_measure).unwrap();
    assert_eq!(find_text(&dl_zero_min, "aa bb cc").0.height, 40.0);

    // 3. max_width on a Text wraps it within the maximum.
    let mut max_w = live(r#"component App { view { Text("aa bb cc dd").max_width(40) } }"#);
    let (dl_max_w, _) = build_frame(&mut max_w, vp, None, None, fake_measure).unwrap();
    let (rect_max_w, wrap_max_w, _) = find_text(&dl_max_w, "aa bb cc dd");
    assert_eq!(rect_max_w.width, 40.0);
    assert_eq!(rect_max_w.height, 40.0);
    assert_eq!(wrap_max_w, 40.0);

    // 4. Label whose content width is 0 takes the height of its text at width 0, and the
    //    element after it is placed below that height.
    let mut zero_w = live(
        r#"component App {
            view {
                Column(gap: 0) {
                    Text("aa bb cc").width(8).padding_x(4)
                    Text("below")
                }
            }
        }"#,
    );
    let (dl_zero, _) = build_frame(&mut zero_w, vp, None, None, fake_measure).unwrap();
    let (z_rect, z_wrap, _) = find_text(&dl_zero, "aa bb cc");
    let (below_rect, _, _) = find_text(&dl_zero, "below");
    assert_eq!(z_rect.width, 0.0);
    assert_eq!(z_rect.height, 60.0);
    assert_eq!(z_wrap, 0.0);
    assert_eq!(below_rect.y, z_rect.y + 60.0);

    // 5. Adding a border to the items of a Row changes neither their widths nor their labels'
    //    wrap widths.
    let row_without_border = r#"component App {
        view {
            Row(gap: 0).width(160) {
                Text("alpha beta gamma").grow(1)
                Button("Save File")
            }
        }
    }"#;
    let row_with_border = r#"component App {
        view {
            Row(gap: 0).width(160) {
                Text("alpha beta gamma").grow(1).border(6, #ffffff)
                Button("Save File").border(6, #ffffff)
            }
        }
    }"#;
    let mut no_border = live(row_without_border);
    let mut with_border = live(row_with_border);
    let (dl_nb, hits_nb) = build_frame(&mut no_border, vp, None, None, fake_measure).unwrap();
    let (dl_wb, hits_wb) = build_frame(&mut with_border, vp, None, None, fake_measure).unwrap();
    let nb_text = find_text(&dl_nb, "alpha beta gamma");
    let wb_text = find_text(&dl_wb, "alpha beta gamma");
    let nb_btn = find_text(&dl_nb, "Save File");
    let wb_btn = find_text(&dl_wb, "Save File");
    assert_eq!(nb_text.0.width, wb_text.0.width);
    assert_eq!(nb_text.1, wb_text.1);
    assert_eq!(nb_btn.0.width, wb_btn.0.width);
    assert_eq!(nb_btn.1, wb_btn.1);
    assert_eq!(hits_nb[0].rect.width, hits_wb[0].rect.width);
}

#[test]
fn measurement_count_matches_rfc_0009_contract() {
    let src = r#"
        component App {
            view {
                Column(gap: 0) {
                    Text("short")
                    Column(gap: 0).width(60) {
                        Text("one two three")
                    }
                    Text("zero width text").width(8).padding_x(4)
                    Row(gap: 0).width(40) {
                        Text("row fixed height").height(50)
                    }
                    Column(gap: 0).height(40) {
                        Text("col fixed with min").width(40).height(100).min_height(0)
                    }
                    Column(gap: 0).height(40) {
                        Text("col fixed auto min").width(40).height(100)
                    }
                }
            }
        }
    "#;
    let mut comp = live(src);
    let vp = Size {
        width: 400.0,
        height: 400.0,
    };

    #[derive(Default)]
    struct Counts {
        natural: usize,
        zero: usize,
        positive: Vec<f32>,
    }
    let log: RefCell<HashMap<String, Counts>> = RefCell::new(HashMap::new());
    let _ = build_frame(&mut comp, vp, None, None, |text, size, weight, limit| {
        let mut map = log.borrow_mut();
        let entry = map.entry(text.to_owned()).or_default();
        match limit {
            None => entry.natural += 1,
            Some(0.0) => entry.zero += 1,
            Some(w) => {
                assert!(w > 0.0, "host must never be asked for negative width: {w}");
                entry.positive.push(w);
            }
        }
        drop(map);
        fake_measure(text, size, weight, limit)
    })
    .unwrap();

    let log = log.into_inner();
    for (label, expected_positive) in [
        ("short", &[][..]),
        ("one two three", &[60.0][..]),
        ("zero width text", &[][..]),
        ("row fixed height", &[][..]),
        ("col fixed with min", &[][..]),
        ("col fixed auto min", &[40.0][..]),
    ] {
        let entry = log
            .get(label)
            .unwrap_or_else(|| panic!("missing calls for `{label}`"));
        assert_eq!(entry.natural, 1, "natural count for `{label}`");
        assert_eq!(entry.zero, 1, "zero-width count for `{label}`");
        let nat_w = fake_measure(label, 16.0, FontWeight::Regular, None).width;
        for &w in &entry.positive {
            assert!(
                w < nat_w,
                "height query width {w} must be strictly below natural {nat_w} for `{label}`"
            );
        }
        assert_eq!(
            entry.positive.as_slice(),
            expected_positive,
            "positive-width height calls for `{label}`"
        );
    }
}

#[test]
fn measurement_cache_enforces_16_distinct_width_limit_and_stops_host_calls() {
    let mut cache = LabelHeightCache::new(vec![
        LabelMeasureEntry::new(
            "Text",
            Arc::from("one two three"),
            16.0,
            FontWeight::Regular,
            Size {
                width: 200.0,
                height: 20.0,
            },
        ),
        LabelMeasureEntry::new(
            "Button",
            Arc::from("other label"),
            16.0,
            FontWeight::Regular,
            Size {
                width: 200.0,
                height: 24.0,
            },
        ),
    ]);

    let host_calls = Cell::new(0usize);
    let mut host = |_text: &str, _size: f32, _weight: FontWeight, limit: Option<f32>| -> Size {
        host_calls.set(host_calls.get() + 1);
        let w = limit.expect("positive wrap width");
        Size {
            width: w,
            height: 30.0 + w,
        }
    };

    // 16 distinct positive widths succeed.
    for i in 1..=16 {
        let w = i as f32 * 5.0;
        assert_eq!(cache.measure_height(0, w, &mut host), 30.0 + w);
    }
    assert_eq!(host_calls.get(), 16);

    // Repeating cached widths hits the cache without calling the host or tripping the limit.
    for i in 1..=16 {
        let w = i as f32 * 5.0;
        assert_eq!(cache.measure_height(0, w, &mut host), 30.0 + w);
    }
    assert_eq!(host_calls.get(), 16);

    // 17th distinct positive width stops calling the host and returns the label's natural height.
    assert_eq!(cache.measure_height(0, 95.0, &mut host), 20.0);
    assert_eq!(host_calls.get(), 16);

    // After the first error, another label also gets its natural height with zero host calls.
    assert_eq!(cache.measure_height(1, 50.0, &mut host), 24.0);
    assert_eq!(host_calls.get(), 16);

    let err = cache
        .finish()
        .expect_err("17th distinct width must fail the frame");
    assert!(err.contains("Text"), "error must name element: {err}");
    assert!(err.contains("16"), "error must mention limit: {err}");
}

#[test]
fn deep_tree_measures_on_preparing_thread_and_wraps_innermost_label() {
    // 38 nested Columns (> DEEP_LAYOUT_DEPTH_THRESHOLD = 32) around a wrapping Text.
    let mut body = r#"Text("alpha beta gamma delta")"#.to_owned();
    for _ in 0..38 {
        body = format!("Column(gap: 0).width(80) {{ {body} }}");
    }
    let src = format!("component DeepApp {{ view {{ {body} }} }}");
    let mut comp = live(&src);
    let vp = Size {
        width: 200.0,
        height: 300.0,
    };

    let caller_tid = std::thread::current().id();
    let seen_threads = RefCell::new(Vec::new());
    let positive_calls = Cell::new(0usize);
    let (dl, _) = build_frame(&mut comp, vp, None, None, |text, size, weight, limit| {
        seen_threads.borrow_mut().push(std::thread::current().id());
        if limit.is_some_and(|w| w > 0.0) {
            positive_calls.set(positive_calls.get() + 1);
        }
        fake_measure(text, size, weight, limit)
    })
    .unwrap();

    let threads = seen_threads.into_inner();
    assert!(!threads.is_empty());
    assert!(threads.iter().all(|&tid| tid == caller_tid));
    assert!(positive_calls.get() >= 1);

    let (rect, wrap, _) = find_text(&dl, "alpha beta gamma delta");
    assert_eq!(rect.width, 80.0);
    assert_eq!(rect.height, 60.0);
    assert_eq!(wrap, 80.0);
}

#[test]
fn paint_draw_text_carries_unrounded_wrap_width_for_fractional_and_growing_labels() {
    let vp = Size {
        width: 400.0,
        height: 300.0,
    };

    // 1. Fractional flexed width: 3 equal items in a 100px Row each get unrounded width 100/3
    //    (~33.333332). Taffy's layout rounding gives the middle item rounded width 34 (round(66.67)
    //    - round(33.33) = 67 - 33 = 34). At size 13.4 (char_w = 6.7), "aa bb" is 33.5 wide:
    //    it wraps to 2 lines at 33.333332 but would fit on 1 line at 34.0.
    let mut fractional = live(
        r#"component App {
            view {
                Row(gap: 0).width(100) {
                    Text("aa bb").size(13.4).width(0).grow(1)
                    Text("aa bb").size(13.4).width(0).grow(1)
                    Text("aa bb").size(13.4).width(0).grow(1)
                }
            }
        }"#,
    );
    let (dl_frac, _) = build_frame(&mut fractional, vp, None, None, fake_measure).unwrap();
    let cmds = draw_text_cmds(&dl_frac);
    assert_eq!(cmds.len(), 3);
    let (_, mid_rect, mid_wrap, _) = &cmds[1];
    assert_eq!(mid_rect.width, 34.0);
    assert!((*mid_wrap - (100.0 / 3.0)).abs() < 1e-4, "wrap={mid_wrap}");
    assert!(*mid_wrap < 33.5 && 33.5 < mid_rect.width);
    let measured_at_wrap = fake_measure("aa bb", 13.4, FontWeight::Regular, Some(*mid_wrap));
    let measured_at_rounded =
        fake_measure("aa bb", 13.4, FontWeight::Regular, Some(mid_rect.width));
    assert!(measured_at_wrap.height > measured_at_rounded.height);
    assert_eq!(mid_rect.height, measured_at_wrap.height);

    // 2. A short centered label that grows in a wide Row paints with the full width it was given.
    let mut growing = live(
        r#"component App {
            view {
                Row(gap: 0).width(200) {
                    Text("hi").grow(1)
                }
            }
        }"#,
    );
    let (dl_grow, _) = build_frame(&mut growing, vp, None, None, fake_measure).unwrap();
    let (rect, wrap, align) = find_text(&dl_grow, "hi");
    assert_eq!(rect.width, 200.0);
    assert_eq!(wrap, 200.0);
    assert_eq!(align, TextAlign::Center);
}

#[test]
fn invalid_measures_premeasure_shallow_and_deep_fail_cleanly_and_recover() {
    let vp = Size {
        width: 300.0,
        height: 300.0,
    };

    // 1. Invalid natural size fails before zero-width or layout calls.
    let mut pre_nat =
        live(r#"component App { view { Column(gap: 0).width(60) { Text("one two three") } } }"#);
    let pre_nat_calls = RefCell::new(Vec::new());
    let err = build_frame(&mut pre_nat, vp, None, None, |_, _, _, limit| {
        pre_nat_calls.borrow_mut().push(limit);
        Size {
            width: f32::NAN,
            height: 20.0,
        }
    })
    .unwrap_err();
    assert!(err.contains("Text"), "{err}");
    assert_eq!(pre_nat_calls.into_inner(), vec![None]);

    // 2. Invalid zero-width size fails before layout starts (no positive-width calls).
    let mut pre_zero =
        live(r#"component App { view { Column(gap: 0).width(60) { Text("one two three") } } }"#);
    let pre_zero_calls = RefCell::new(Vec::new());
    let err = build_frame(
        &mut pre_zero,
        vp,
        None,
        None,
        |text, size, weight, limit| {
            pre_zero_calls.borrow_mut().push(limit);
            if limit == Some(0.0) {
                Size {
                    width: -1.0,
                    height: 20.0,
                }
            } else {
                fake_measure(text, size, weight, limit)
            }
        },
    )
    .unwrap_err();
    assert!(err.contains("Text"), "{err}");
    assert_eq!(pre_zero_calls.into_inner(), vec![None, Some(0.0)]);

    // 3. Shallow invalid height during layout via FrameCoordinator fails cleanly, keeps submitted
    //    frame and input interactive, and recovers on a later valid preparation.
    let shallow_src = r#"
        component App {
            state clicks: int = 0
            view {
                Column(gap: 0).width(60) {
                    Text("one two three")
                    Button("Hit", on_click: { clicks = clicks + 1 })
                }
            }
        }
    "#;
    let mut shallow_host = FrameCoordinator::from_revision(revision(shallow_src)).unwrap();
    let mut errs = Vec::new();
    let outcome = shallow_host.render_step_with_diag(
        vp,
        fake_measure,
        |_| Ok(FrameStatus::Rendered),
        &mut errs,
    );
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert!(errs.is_empty());
    let btn_rect = shallow_host.hit_buttons[0].rect;

    // Trigger a bad height during layout.
    errs.clear();
    let _ = shallow_host.render_step_with_diag(
        vp,
        |text, size, weight, limit| {
            if limit.is_some_and(|w| w > 0.0) {
                Size {
                    width: 60.0,
                    height: f32::INFINITY,
                }
            } else {
                fake_measure(text, size, weight, limit)
            }
        },
        |_| Ok(FrameStatus::Rendered),
        &mut errs,
    );
    let err_str = String::from_utf8(errs).unwrap();
    assert!(
        err_str.contains("invalid or out-of-range measured size"),
        "expected invalid measure error, got: {err_str}"
    );
    // Submitted frame and input remain unchanged: clicking the old button still works.
    assert_eq!(shallow_host.hit_buttons[0].rect, btn_rect);
    shallow_host.on_cursor_moved(
        f64::from(btn_rect.x + btn_rect.width * 0.5),
        f64::from(btn_rect.y + btn_rect.height * 0.5),
        1.0,
    );
    shallow_host.on_mouse_pressed();
    let mut click_errs = Vec::new();
    assert!(shallow_host.on_mouse_released(&mut click_errs));
    assert!(click_errs.is_empty());
    assert_eq!(
        shallow_host.component.field_value("clicks"),
        Ok(Value::Int(1))
    );

    // Later valid preparation succeeds.
    let mut recover_errs = Vec::new();
    let outcome = shallow_host.render_step_with_diag(
        vp,
        fake_measure,
        |_| Ok(FrameStatus::Rendered),
        &mut recover_errs,
    );
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert!(recover_errs.is_empty());

    // 4. Deep (> 32 levels) layout with TWO wrapping labels: return an invalid height on the
    //    first positive-width call while the second label still needs a height measurement.
    //    The frame fails with that first error, the host gets zero further calls, the worker
    //    finishes, submitted frame & input stay intact, and a later preparation succeeds.
    let mut inner = concat!(
        "Column(gap: 0).width(60) {\n",
        "    Text(\"first wrapping label\")\n",
        "    Text(\"second wrapping label\")\n",
        "    Button(\"DeepBtn\", on_click: { clicks = clicks + 1 })\n",
        "}\n",
    )
    .to_owned();
    for _ in 0..36 {
        inner = format!("Column(gap: 0).width(80) {{ {inner} }}");
    }
    let deep_src =
        format!("component DeepErr {{\n    state clicks: int = 0\n    view {{ {inner} }}\n}}");
    let mut deep_host = FrameCoordinator::from_revision(revision(&deep_src)).unwrap();
    let mut deep_errs = Vec::new();
    let initial_deep_positive = Cell::new(0usize);
    let outcome = deep_host.render_step_with_diag(
        vp,
        |text, size, weight, limit| {
            if limit.is_some_and(|w| w > 0.0) {
                initial_deep_positive.set(initial_deep_positive.get() + 1);
            }
            fake_measure(text, size, weight, limit)
        },
        |_| Ok(FrameStatus::Rendered),
        &mut deep_errs,
    );
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert!(deep_errs.is_empty());
    assert_eq!(
        initial_deep_positive.get(),
        2,
        "both wrapping labels must request layout height measurements when valid"
    );
    let deep_btn_rect = deep_host.hit_buttons[0].rect;

    let failed_yet = Cell::new(false);
    let calls_after_error = Cell::new(0usize);
    let positive_calls = Cell::new(0usize);
    deep_errs.clear();
    let _ = deep_host.render_step_with_diag(
        vp,
        |text, size, weight, limit| {
            if failed_yet.get() {
                calls_after_error.set(calls_after_error.get() + 1);
            }
            if limit.is_some_and(|w| w > 0.0) {
                positive_calls.set(positive_calls.get() + 1);
                failed_yet.set(true);
                return Size {
                    width: 60.0,
                    height: f32::NAN,
                };
            }
            fake_measure(text, size, weight, limit)
        },
        |_| Ok(FrameStatus::Rendered),
        &mut deep_errs,
    );
    let deep_err_str = String::from_utf8(deep_errs).unwrap();
    assert!(
        deep_err_str.contains("element `Text` produced invalid or out-of-range measured size"),
        "unexpected deep error: {deep_err_str}"
    );
    assert_eq!(positive_calls.get(), 1);
    assert_eq!(
        calls_after_error.get(),
        0,
        "host must receive no further calls after the first layout measurement error"
    );

    // Submitted frame and input remain unchanged on deep failure.
    assert_eq!(deep_host.hit_buttons[0].rect, deep_btn_rect);
    deep_host.on_cursor_moved(
        f64::from(deep_btn_rect.x + deep_btn_rect.width * 0.5),
        f64::from(deep_btn_rect.y + deep_btn_rect.height * 0.5),
        1.0,
    );
    deep_host.on_mouse_pressed();
    let mut deep_click_errs = Vec::new();
    assert!(deep_host.on_mouse_released(&mut deep_click_errs));
    assert!(deep_click_errs.is_empty());
    assert_eq!(deep_host.component.field_value("clicks"), Ok(Value::Int(1)));

    // Later preparation with valid measures succeeds.
    let mut deep_recover_errs = Vec::new();
    let outcome = deep_host.render_step_with_diag(
        vp,
        fake_measure,
        |_| Ok(FrameStatus::Rendered),
        &mut deep_recover_errs,
    );
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    assert!(deep_recover_errs.is_empty());
}
