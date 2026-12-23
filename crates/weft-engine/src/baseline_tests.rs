use std::borrow::Cow;
use std::fmt::{self, Write as _};
use std::path::Path;
use std::sync::Arc;

use weft_compiler::{analyze_entry, analyze_source, FileResolver};
use weft_layout::{Rect, Size};
use weft_render::{Color, DisplayList, FontWeight, PaintCommand, TextAlign};

use crate::frame::{build_frame, HitButton};
use crate::live::LiveComponent;
use crate::value::Value;

const GOLDEN_560X380_INITIAL: &str = include_str!("testdata/counter_560x380_initial.golden");
const GOLDEN_560X380_HOVER_0: &str = include_str!("testdata/counter_560x380_hover_0.golden");
const GOLDEN_560X380_PRESS_1: &str = include_str!("testdata/counter_560x380_press_1.golden");
const GOLDEN_560X380_AFTER_CLICKS: &str =
    include_str!("testdata/counter_560x380_after_clicks.golden");
const GOLDEN_320X240_INITIAL: &str = include_str!("testdata/counter_320x240_initial.golden");

/// Deterministic font-independent word-based text measurer matching `TextEngine::measure`'s
/// whole-pixel output contract (`crates/weft-render/src/lib.rs`) and RFC 0009:
/// - character width `c = size * 0.5` (`* 1.1` for bold);
/// - text split on single spaces: word of `n` chars is `n * c`, space is `c`;
/// - `None`: one line, width `ceil(text_chars * c).max(1.0)`, height `ceil(size * 1.25)`;
/// - `Some(w)`: greedy line filling (word that does not fit starts a new line, word wider than `w`
///   takes a line of its own), width `ceil(widest_line).max(1.0)`, height `ceil(lines * size * 1.25)`;
/// - `Some(0.0)`: one word per line, width `ceil(widest_word).max(1.0)`,
///   height `ceil(words * size * 1.25)`.
pub(super) fn fake_measure(
    text: &str,
    size: f32,
    weight: FontWeight,
    max_width: Option<f32>,
) -> Size {
    let weight_factor = match weight {
        FontWeight::Regular | FontWeight::Medium => 1.0,
        FontWeight::Bold => 1.1,
    };
    let char_w = size * 0.5 * weight_factor;
    let line_height = size * 1.25;
    match max_width {
        None => Size {
            width: (text.chars().count() as f32 * char_w).ceil().max(1.0),
            height: line_height.ceil(),
        },
        Some(max) => {
            let limit = max.max(0.0);
            let mut lines = 1usize;
            let mut line_w = 0.0_f32;
            let mut max_line_w = 0.0_f32;
            let mut has_word = false;
            for word in text.split(' ') {
                let word_w = word.chars().count() as f32 * char_w;
                if !has_word {
                    line_w = word_w;
                    has_word = true;
                } else if limit > 0.0 && line_w + char_w + word_w <= limit {
                    line_w += char_w + word_w;
                } else {
                    max_line_w = max_line_w.max(line_w);
                    lines += 1;
                    line_w = word_w;
                }
            }
            max_line_w = max_line_w.max(line_w);
            Size {
                width: max_line_w.ceil().max(1.0),
                height: (lines as f32 * line_height).ceil(),
            }
        }
    }
}

fn clean_zero(v: f32) -> f32 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

fn format_rect(r: Rect) -> String {
    format!(
        "({:.2},{:.2},{:.2},{:.2})",
        clean_zero(r.x),
        clean_zero(r.y),
        clean_zero(r.width),
        clean_zero(r.height),
    )
}

fn format_color(c: Color) -> String {
    let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        to_u8(c.r),
        to_u8(c.g),
        to_u8(c.b),
        to_u8(c.a),
    )
}

fn format_weight(w: FontWeight) -> &'static str {
    match w {
        FontWeight::Regular => "regular",
        FontWeight::Medium => "medium",
        FontWeight::Bold => "bold",
    }
}

fn format_align(a: TextAlign) -> &'static str {
    match a {
        TextAlign::Left => "left",
        TextAlign::Center => "center",
    }
}

fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Hand-written deterministic frame serializer: one line per paint command and per hit target.
/// Matches `PaintCommand` exhaustively so adding a new variant fails to compile here.
pub(super) fn serialize_frame(list: &DisplayList, hit_buttons: &[HitButton]) -> String {
    let mut out = String::new();
    for cmd in list.commands() {
        match cmd {
            PaintCommand::FillRoundedRect {
                rect,
                radius,
                color,
            } => {
                let _ = writeln!(
                    out,
                    "paint fill_rounded_rect rect={} radius={:.2} color={}",
                    format_rect(*rect),
                    clean_zero(*radius),
                    format_color(*color),
                );
            }
            PaintCommand::StrokeRoundedRect {
                rect,
                radius,
                stroke_width,
                color,
            } => {
                let _ = writeln!(
                    out,
                    "paint stroke_rounded_rect rect={} radius={:.2} stroke_width={:.2} color={}",
                    format_rect(*rect),
                    clean_zero(*radius),
                    clean_zero(*stroke_width),
                    format_color(*color),
                );
            }
            PaintCommand::FillRoundedBorder {
                rect,
                radius,
                width,
                color,
            } => {
                let _ = writeln!(
                    out,
                    "paint fill_rounded_border rect={} radius={:.2} width={:.2} color={}",
                    format_rect(*rect),
                    clean_zero(*radius),
                    clean_zero(*width),
                    format_color(*color),
                );
            }
            PaintCommand::DrawText {
                rect,
                wrap_width: _,
                text,
                font_size,
                weight,
                color,
                align,
            } => {
                let _ = writeln!(
                    out,
                    "paint draw_text rect={} size={:.2} weight={} align={} color={} text={}",
                    format_rect(*rect),
                    clean_zero(*font_size),
                    format_weight(*weight),
                    format_align(*align),
                    format_color(*color),
                    escape_text(text),
                );
            }
            PaintCommand::DrawTextLine {
                rect,
                offset_x,
                text,
                font_size,
                weight,
                color,
            } => {
                let _ = writeln!(
                    out,
                    "paint draw_text_line rect={} offset_x={:.2} size={:.2} weight={} color={} text={}",
                    format_rect(*rect),
                    clean_zero(*offset_x),
                    clean_zero(*font_size),
                    format_weight(*weight),
                    format_color(*color),
                    escape_text(text),
                );
            }
            PaintCommand::PushClip { rect, radius } => {
                let _ = writeln!(
                    out,
                    "paint push_clip rect={} radius={:.2}",
                    format_rect(*rect),
                    clean_zero(*radius),
                );
            }
            PaintCommand::PopClip => {
                let _ = writeln!(out, "paint pop_clip");
            }
            // No program paints these yet, so no golden frame contains them.
            PaintCommand::FillGradient { rect, .. } => {
                let _ = writeln!(out, "paint fill_gradient rect={}", format_rect(*rect));
            }
            PaintCommand::DrawShadow { rect, .. } => {
                let _ = writeln!(out, "paint draw_shadow rect={}", format_rect(*rect));
            }
            PaintCommand::PushOpacity { opacity } => {
                let _ = writeln!(out, "paint push_opacity opacity={opacity:.2}");
            }
            PaintCommand::PopOpacity => {
                let _ = writeln!(out, "paint pop_opacity");
            }
        }
    }
    for button in hit_buttons {
        let _ = writeln!(
            out,
            "hit index={} rect={} has_action={}",
            button.index,
            format_rect(button.rect),
            button.action.is_some(),
        );
    }
    out
}

pub(super) fn assert_golden(name: &str, actual: &str, expected: &str) {
    let expected_norm = expected.replace("\r\n", "\n");
    if actual != expected_norm {
        panic!(
            "golden mismatch for `{name}`\n--- expected ---\n{expected_norm}--- actual ---\n{actual}"
        );
    }
}

fn load_counter_live() -> LiveComponent {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter/app.wf");
    let resolver = FileResolver::new(&path).expect("resolve counter app.wf");
    let analysis = analyze_entry(&resolver, resolver.entry()).expect("analyze counter app.wf");
    if !analysis.diagnostics.is_empty() {
        let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
        panic!("counter app.wf produced diagnostics: {}", codes.join(", "));
    }
    let program = Arc::new(analysis.program.expect("validated counter program"));
    let comp_id = program.runnable_component().expect("counter component");
    LiveComponent::new(program, comp_id).expect("instantiate counter")
}

// ============================================================================
// A1. Deterministic frame goldens for the counter
// ============================================================================

#[test]
fn counter_frame_goldens_match_baseline() {
    let vp_default = Size {
        width: 560.0,
        height: 380.0,
    };
    let vp_compact = Size {
        width: 320.0,
        height: 240.0,
    };

    // Frame 1: viewport 560x380, no hover, no press.
    let mut live = load_counter_live();
    let (list1, buttons1) =
        build_frame(&mut live, vp_default, None, None, fake_measure).expect("frame 1");
    assert_golden(
        "counter_560x380_initial",
        &serialize_frame(&list1, &buttons1),
        GOLDEN_560X380_INITIAL,
    );

    // Frame 2: viewport 560x380, hovered button 0.
    let (list2, buttons2) =
        build_frame(&mut live, vp_default, Some(0), None, fake_measure).expect("frame 2");
    assert_golden(
        "counter_560x380_hover_0",
        &serialize_frame(&list2, &buttons2),
        GOLDEN_560X380_HOVER_0,
    );

    // Frame 3: viewport 560x380, pressed button 1.
    // Pressing a button in the runner occurs while hovering it (`pressed_button = hovered_button`),
    // so hovered_button = Some(1) and pressed_button = Some(1) matches the real runner state.
    let (list3, buttons3) =
        build_frame(&mut live, vp_default, Some(1), Some(1), fake_measure).expect("frame 3");
    let hit1_rect = buttons3[1].rect;
    let hit1_fill = list3.commands().iter().find_map(|cmd| match cmd {
        PaintCommand::FillRoundedRect { rect, color, .. } if *rect == hit1_rect => {
            Some(format_color(*color))
        }
        PaintCommand::FillRoundedRect { .. }
        | PaintCommand::StrokeRoundedRect { .. }
        | PaintCommand::FillRoundedBorder { .. }
        | PaintCommand::DrawText { .. }
        | PaintCommand::DrawTextLine { .. }
        | PaintCommand::PushClip { .. }
        | PaintCommand::PopClip
        | PaintCommand::FillGradient { .. }
        | PaintCommand::DrawShadow { .. }
        | PaintCommand::PushOpacity { .. }
        | PaintCommand::PopOpacity => None,
    });
    if hit1_fill.as_deref() != Some("#38bdf8ff") {
        panic!(
            "expected frame 3 hit 1 fill to be #38bdf8ff, got {}",
            hit1_fill.as_deref().unwrap_or("<missing>")
        );
    }
    assert_golden(
        "counter_560x380_press_1",
        &serialize_frame(&list3, &buttons3),
        GOLDEN_560X380_PRESS_1,
    );

    // Frame 4: click first button ("-1") twice via hit map, verify fields and frame; then click
    // reset once via hit map and verify the frame returns to the exact initial 560x380 baseline.
    let first_action = buttons1[0].action.expect("button 0 action");
    live.run_action(first_action).expect("first click on -1");
    let (_, buttons_after_one) =
        build_frame(&mut live, vp_default, None, None, fake_measure).expect("frame after 1 click");
    let second_action = buttons_after_one[0]
        .action
        .expect("button 0 action after first click");
    live.run_action(second_action).expect("second click on -1");
    let count_after_clicks = ParityValue::from_runtime(
        live.field_value("count")
            .expect("eval count after two -1 clicks"),
    );
    let doubled_after_clicks = ParityValue::from_runtime(
        live.field_value("doubled")
            .expect("eval doubled after two -1 clicks"),
    );
    if count_after_clicks != ParityValue::Int(-2) {
        panic!("expected count == Int(-2) after two -1 clicks, got {count_after_clicks}");
    }
    if doubled_after_clicks != ParityValue::Int(-4) {
        panic!("expected doubled == Int(-4) after two -1 clicks, got {doubled_after_clicks}");
    }
    let (list4, buttons4) =
        build_frame(&mut live, vp_default, None, None, fake_measure).expect("frame 4");
    assert_golden(
        "counter_560x380_after_clicks",
        &serialize_frame(&list4, &buttons4),
        GOLDEN_560X380_AFTER_CLICKS,
    );

    let reset_action = buttons4[2].action.expect("reset button action");
    live.run_action(reset_action).expect("click reset");
    let (list_reset, buttons_reset) =
        build_frame(&mut live, vp_default, None, None, fake_measure).expect("frame after reset");
    assert_golden(
        "counter_560x380_after_reset_matches_initial",
        &serialize_frame(&list_reset, &buttons_reset),
        GOLDEN_560X380_INITIAL,
    );

    // Frame 5: viewport 320x240, initial state (exercises narrow-box wrapping).
    let mut live_compact = load_counter_live();
    let (list5, buttons5) =
        build_frame(&mut live_compact, vp_compact, None, None, fake_measure).expect("frame 5");
    assert_golden(
        "counter_320x240_initial",
        &serialize_frame(&list5, &buttons5),
        GOLDEN_320X240_INITIAL,
    );
}

// ============================================================================
// A2. Evaluation and diagnostic parity table
// ============================================================================

#[derive(Clone, PartialEq)]
enum ParityValue {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
}

impl ParityValue {
    fn from_runtime(v: Value) -> Self {
        match v {
            Value::Int(n) => Self::Int(n),
            Value::Float(f) => Self::Float(f),
            Value::String(s) => Self::Str(s.as_str().to_owned()),
            Value::Bool(b) => Self::Bool(b),
            Value::Theme(_) | Value::List(_) | Value::Record(_) | Value::None | Value::Some(_) => {
                panic!("the parity table covers scalar values only")
            }
        }
    }
}

impl fmt::Display for ParityValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(n) => write!(f, "Int({n})"),
            Self::Float(v) => write!(f, "Float({v})"),
            Self::Str(s) => write!(f, "Str({})", escape_text(s)),
            Self::Bool(b) => write!(f, "Bool({b})"),
        }
    }
}

#[derive(Clone, PartialEq)]
enum Outcome {
    Diagnostics(Vec<&'static str>),
    InstantiateErr,
    FrameErr,
    ActionErr,
    EvalErr,
    Ok {
        fields: Vec<(String, ParityValue)>,
        labels: Vec<String>,
    },
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Diagnostics(codes) => write!(f, "Diagnostics([{}])", codes.join(", ")),
            Self::InstantiateErr => write!(f, "InstantiateErr"),
            Self::FrameErr => write!(f, "FrameErr"),
            Self::ActionErr => write!(f, "ActionErr"),
            Self::EvalErr => write!(f, "EvalErr"),
            Self::Ok { fields, labels } => {
                write!(f, "Ok(fields=[")?;
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{k}={v}")?;
                }
                write!(f, "], labels=[")?;
                for (i, label) in labels.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", escape_text(label))?;
                }
                write!(f, "])")
            }
        }
    }
}

struct ParityCase {
    name: &'static str,
    src: Cow<'static, str>,
    fields: &'static [&'static str],
    click_button: Option<usize>,
    expected: Outcome,
}

/// Single execution helper for all A2 parity cases so IR and engine refactors
/// adapt only this function and never the table expectations.
fn outcome(src: &str, fields: &[&str], click_button: Option<usize>) -> Outcome {
    let analysis = analyze_source(src);
    if !analysis.diagnostics.is_empty() {
        let mut codes: Vec<&'static str> = analysis.diagnostics.iter().map(|d| d.code).collect();
        codes.sort_unstable();
        return Outcome::Diagnostics(codes);
    }

    let Some(program) = analysis.program else {
        return Outcome::InstantiateErr;
    };
    let Some(comp_id) = program.runnable_component() else {
        return Outcome::InstantiateErr;
    };

    let Ok(mut live) = LiveComponent::new(Arc::new(program), comp_id) else {
        return Outcome::InstantiateErr;
    };

    let viewport = Size {
        width: 560.0,
        height: 380.0,
    };
    let Ok((mut list, buttons)) = build_frame(&mut live, viewport, None, None, fake_measure) else {
        return Outcome::FrameErr;
    };

    if let Some(button_index) = click_button {
        let Some(action) = buttons.get(button_index).and_then(|b| b.action) else {
            return Outcome::ActionErr;
        };
        if live.run_action(action).is_err() {
            return Outcome::ActionErr;
        }
        let Ok((next_list, _)) = build_frame(&mut live, viewport, None, None, fake_measure) else {
            return Outcome::FrameErr;
        };
        list = next_list;
    }

    let mut evaluated_fields = Vec::with_capacity(fields.len());
    for &field in fields {
        let Ok(val) = live.field_value(field) else {
            return Outcome::EvalErr;
        };
        evaluated_fields.push((field.to_owned(), ParityValue::from_runtime(val)));
    }

    let labels = list
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, .. } => Some(text.as_ref().to_owned()),
            PaintCommand::FillRoundedRect { .. }
            | PaintCommand::StrokeRoundedRect { .. }
            | PaintCommand::FillRoundedBorder { .. }
            | PaintCommand::DrawTextLine { .. }
            | PaintCommand::PushClip { .. }
            | PaintCommand::PopClip
            | PaintCommand::FillGradient { .. }
            | PaintCommand::DrawShadow { .. }
            | PaintCommand::PushOpacity { .. }
            | PaintCommand::PopOpacity => None,
        })
        .collect();

    Outcome::Ok {
        fields: evaluated_fields,
        labels,
    }
}

fn flat_sum_component(terms: usize) -> String {
    let expr = vec!["1"; terms].join(" + ");
    format!("component Sum{terms} {{ state s: int = {expr} view {{ Text(\"{{s}}\") }} }}")
}

#[test]
fn evaluation_and_diagnostic_parity_table() {
    let cases = vec![
        // Case 1: Int +, -, *, /, i64::MAX + 1 saturation, i64::MIN - 1 saturation
        // (MIN written as expression because the literal `-9223372036854775808` cannot be spelled), integer division truncation.
        ParityCase {
            name: "int_arithmetic_saturation_and_truncation",
            src: Cow::Borrowed(
                r#"component IntMath {
                    state add: int = 3 + 4
                    state sub: int = 3 - 10
                    state mul: int = 6 * 7
                    state div_pos: int = 7 / 2
                    state div_neg: int = (0 - 7) / 2
                    state max_sat: int = 9223372036854775807 + 1
                    state min_val: int = 0 - 9223372036854775807 - 1
                    state min_sat: int = min_val - 1
                    state min_div_neg1: int = min_val / (0 - 1)
                    view { Text("{add},{sub},{mul},{div_pos},{div_neg}") }
                }"#,
            ),
            fields: &[
                "add",
                "sub",
                "mul",
                "div_pos",
                "div_neg",
                "max_sat",
                "min_val",
                "min_sat",
                "min_div_neg1",
            ],
            click_button: None,
            expected: Outcome::Ok {
                fields: vec![
                    ("add".into(), ParityValue::Int(7)),
                    ("sub".into(), ParityValue::Int(-7)),
                    ("mul".into(), ParityValue::Int(42)),
                    ("div_pos".into(), ParityValue::Int(3)),
                    ("div_neg".into(), ParityValue::Int(-3)),
                    ("max_sat".into(), ParityValue::Int(i64::MAX)),
                    ("min_val".into(), ParityValue::Int(i64::MIN)),
                    ("min_sat".into(), ParityValue::Int(i64::MIN)),
                    ("min_div_neg1".into(), ParityValue::Int(i64::MAX)),
                ],
                labels: vec!["7,-7,42,3,-3".into()],
            },
        },
        // Case 2a: Float division 1.0 / 3.0 in a Text label, declared float state coerced from int,
        // and inferred float from mixed int+float expression.
        ParityCase {
            name: "float_division_and_declared_coercion",
            src: Cow::Borrowed(
                r#"component FloatMath {
                    state declared: float = 1
                    state inferred_mix = 1 + 0.5
                    derived third: float = 1.0 / 3.0
                    derived half = declared / 2
                    view { Text("{third}") }
                }"#,
            ),
            fields: &["declared", "inferred_mix", "third", "half"],
            click_button: None,
            expected: Outcome::Ok {
                fields: vec![
                    ("declared".into(), ParityValue::Float(1.0)),
                    ("inferred_mix".into(), ParityValue::Float(1.5)),
                    ("third".into(), ParityValue::Float(1.0 / 3.0)),
                    ("half".into(), ParityValue::Float(0.5)),
                ],
                labels: vec!["0.3333333333333333".into()],
            },
        },
        // Case 2b: Int-to-float coercion when assigning an int to an inferred float state.
        ParityCase {
            name: "inferred_float_coercion_on_assignment",
            src: Cow::Borrowed(
                r#"component InferredFloat {
                    state f = 2.0
                    derived half = f / 2
                    view {
                        Column {
                            Text("{half}")
                            Button("SetOne", on_click: { f = 1 })
                        }
                    }
                }"#,
            ),
            fields: &["f", "half"],
            click_button: Some(0),
            expected: Outcome::Ok {
                fields: vec![
                    ("f".into(), ParityValue::Float(1.0)),
                    ("half".into(), ParityValue::Float(0.5)),
                ],
                labels: vec!["0.5".into(), "SetOne".into()],
            },
        },
        // Case 3a: Division by zero in a state initializer (runtime error).
        // Current runtime message: "integer division by zero"
        ParityCase {
            name: "div_by_zero_state_initializer",
            src: Cow::Borrowed(
                r#"component DivZeroInit {
                    state z: int = 0
                    state n: int = 1 / z
                    view { Text("{n}") }
                }"#,
            ),
            fields: &["n"],
            click_button: None,
            expected: Outcome::InstantiateErr,
        },
        // Case 3b: Division by zero in a derived field (runtime error).
        // Current runtime message: "derived field `d` failed: integer division by zero"
        ParityCase {
            name: "div_by_zero_derived_field",
            src: Cow::Borrowed(
                r#"component DivZeroDerived {
                    state z: int = 0
                    derived d: int = 1 / z
                    view { Text("{d}") }
                }"#,
            ),
            fields: &["d"],
            click_button: None,
            expected: Outcome::InstantiateErr,
        },
        // Case 3c: Division by zero in an action (runtime error).
        // Current runtime message: "integer division by zero"
        ParityCase {
            name: "div_by_zero_action",
            src: Cow::Borrowed(
                r#"component DivZeroAction {
                    state z: int = 0
                    state n: int = 1
                    view { Button("Boom", on_click: { n = 1 / z }) }
                }"#,
            ),
            fields: &["n"],
            click_button: Some(0),
            expected: Outcome::ActionErr,
        },
        // Case 3d: Literal division by zero is diagnosed statically across state, derived and action.
        ParityCase {
            name: "div_by_zero_literal_compile_time",
            src: Cow::Borrowed(
                r#"component DivZeroLiteral {
                    state a: int = 1 / 0
                    derived b: int = 1 / 0
                    view { Button("Boom", on_click: { a = 1 / 0 }) }
                }"#,
            ),
            fields: &[],
            click_button: None,
            expected: Outcome::Diagnostics(vec![
                "number.division_by_zero",
                "number.division_by_zero",
                "number.division_by_zero",
            ]),
        },
        // Case 4a: Non-literal zero divisor `1 / (2 - 2)` in a state initializer passes `check`
        // and only fails at runtime instantiation.
        // PHASE: a state initializer fails at instantiation, a legacy dimension folds at analysis (preserved through M2.5)
        // Current runtime message: "integer division by zero"
        ParityCase {
            name: "nonliteral_div_by_zero_in_state_initializer",
            src: Cow::Borrowed(
                r#"component FoldGapField {
                    state n: int = 1 / (2 - 2)
                    view { Text("{n}") }
                }"#,
            ),
            fields: &["n"],
            click_button: None,
            expected: Outcome::InstantiateErr,
        },
        // Case 4b: Same `1 / (2 - 2)` in a legacy dimension argument is diagnosed while folding.
        // PHASE: a state initializer fails at instantiation, a legacy dimension folds at analysis (preserved through M2.5)
        ParityCase {
            name: "nonliteral_div_by_zero_in_legacy_dimension",
            src: Cow::Borrowed(
                r#"component FoldGapStyle {
                    view { Column(padding: 1 / (2 - 2)) { Text("hi") } }
                }"#,
            ),
            fields: &[],
            click_button: None,
            expected: Outcome::Diagnostics(vec!["style.value"]),
        },
        // Case 5: Out-of-range integer literal used as a divisor reports `syntax.number` only
        // (no spurious `number.division_by_zero`).
        ParityCase {
            name: "out_of_range_int_literal_divisor",
            src: Cow::Borrowed(
                r#"component OverflowDiv {
                    state n: int = 10 / 99999999999999999999
                    view { Text("{n}") }
                }"#,
            ),
            fields: &[],
            click_button: None,
            expected: Outcome::Diagnostics(vec!["syntax.number"]),
        },
        // Case 6a: Basic `{ident}` interpolation.
        ParityCase {
            name: "string_interpolation_ident",
            src: Cow::Borrowed(
                r#"component InterpIdent {
                    state count: int = 42
                    view { Text("count={count}") }
                }"#,
            ),
            fields: &["count"],
            click_button: None,
            expected: Outcome::Ok {
                fields: vec![("count".into(), ParityValue::Int(42))],
                labels: vec!["count=42".into()],
            },
        },
        // Case 6b: `\{ident}` in a string literal loses the backslash in the lexer and still
        // interpolates `ident` instead of producing literal `{ident}`.
        // KNOWN-DEFECT: backslash-brace-interpolates
        ParityCase {
            name: "string_interpolation_escaped_brace",
            src: Cow::Borrowed(
                r#"component InterpEscapedBrace {
                    state count: int = 42
                    view { Text("\{count}") }
                }"#,
            ),
            fields: &["count"],
            click_button: None,
            expected: Outcome::Ok {
                fields: vec![("count".into(), ParityValue::Int(42))],
                labels: vec!["42".into()],
            },
        },
        // Case 6c: Multibyte UTF-8 text around an interpolation reference.
        ParityCase {
            name: "string_interpolation_multibyte",
            src: Cow::Borrowed(
                "component InterpMultibyte {\n    state count: int = 7\n    view { Text(\"\u{8ba1}\u{6570} {count} \u{2713}\") }\n}",
            ),
            fields: &["count"],
            click_button: None,
            expected: Outcome::Ok {
                fields: vec![("count".into(), ParityValue::Int(7))],
                labels: vec!["\u{8ba1}\u{6570} 7 \u{2713}".into()],
            },
        },
        // Case 6d: Empty braces `{}` are preserved verbatim as literal text.
        ParityCase {
            name: "string_interpolation_empty_braces",
            src: Cow::Borrowed(
                r#"component InterpEmptyBraces {
                    view { Text("empty {}") }
                }"#,
            ),
            fields: &[],
            click_button: None,
            expected: Outcome::Ok {
                fields: vec![],
                labels: vec!["empty {}".into()],
            },
        },
        // Case 7: Prefix minus. RFC 0004 added it; this case used to expect three
        // `syntax.expected` diagnostics for `-1`.
        ParityCase {
            name: "unary_minus_negative_initializer",
            src: Cow::Borrowed(
                r#"component UnaryMinus {
                    state x: int = -1
                    view { Text("{x}") }
                }"#,
            ),
            fields: &["x"],
            click_button: None,
            expected: Outcome::Ok {
                fields: vec![("x".into(), ParityValue::Int(-1))],
                labels: vec!["-1".into()],
            },
        },
        // Case 8: Comparison operators. RFC 0004 added them; this case used to expect a
        // `syntax.character` diagnostic for `>`.
        ParityCase {
            name: "comparison_operator_in_derived_field",
            src: Cow::Borrowed(
                r#"component ComparisonOp {
                    state n: int = 5
                    derived big: bool = n > 3
                    view { Text("{big}") }
                }"#,
            ),
            fields: &["n", "big"],
            click_button: None,
            expected: Outcome::Ok {
                fields: vec![
                    ("n".into(), ParityValue::Int(5)),
                    ("big".into(), ParityValue::Bool(true)),
                ],
                labels: vec!["true".into()],
            },
        },
        // Case 9a: Flat sum with 64 terms fits within the default parser depth limit (64).
        ParityCase {
            name: "flat_sum_64_terms",
            src: Cow::Owned(flat_sum_component(64)),
            fields: &["s"],
            click_button: None,
            expected: Outcome::Ok {
                fields: vec![("s".into(), ParityValue::Int(64))],
                labels: vec!["64".into()],
            },
        },
        // Case 9b: Flat sum with 65 terms exceeds the default parser expression-height limit (64).
        // LIMIT: default expression height 64
        ParityCase {
            name: "flat_sum_65_terms",
            src: Cow::Owned(flat_sum_component(65)),
            fields: &[],
            click_button: None,
            expected: Outcome::Diagnostics(vec!["syntax.depth"]),
        },
        // Case 10a: A `derived` field declared before the `derived` field it reads resolves in
        // topological dependency order.
        ParityCase {
            name: "derived_declared_before_dependency",
            src: Cow::Borrowed(
                r#"component DerivedFieldOrder {
                    derived b: int = a * 2
                    derived a: int = n + 1
                    state n: int = 1
                    view { Text("{a},{b}") }
                }"#,
            ),
            fields: &["n", "a", "b"],
            click_button: None,
            expected: Outcome::Ok {
                fields: vec![
                    ("n".into(), ParityValue::Int(1)),
                    ("a".into(), ParityValue::Int(2)),
                    ("b".into(), ParityValue::Int(4)),
                ],
                labels: vec!["2,4".into()],
            },
        },
        // Case 10b: A `state` initializer reading a `state` declared after it is rejected with
        // `name.undefined` because `prop`/`state` initializers resolve in declaration order.
        ParityCase {
            name: "state_initializer_reads_later_state",
            src: Cow::Borrowed(
                r#"component StateFieldOrder {
                    state first: int = second + 1
                    state second: int = 10
                    view { Text("{first},{second}") }
                }"#,
            ),
            fields: &[],
            click_button: None,
            expected: Outcome::Diagnostics(vec!["name.undefined"]),
        },
    ];

    for case in &cases {
        let actual = outcome(&case.src, case.fields, case.click_button);
        if actual != case.expected {
            panic!(
                "parity case `{}` mismatch:\n  expected: {}\n  actual:   {}",
                case.name, case.expected, actual
            );
        }
    }
}

// ============================================================================
// A3. Action failure characterization
// ============================================================================

#[test]
fn action_failure_commits_preceding_write_returns_error_and_allows_later_clicks() {
    let src = r#"component PartialAction {
        state a: int = 0
        state b: int = 10
        state divisor: int = 0
        derived summary: string = "a={a},b={b}"

        view {
            Column {
                Text(summary)
                Button("Run", on_click: { a = a + 1, b = 100 / divisor })
                Button("Fix", on_click: { divisor = 4 })
            }
        }
    }"#;

    let analysis = analyze_source(src);
    if !analysis.diagnostics.is_empty() {
        let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
        panic!("unexpected diagnostics: {}", codes.join(", "));
    }

    let program = Arc::new(analysis.program.expect("validated PartialAction program"));
    let comp_id = program
        .runnable_component()
        .expect("PartialAction component");
    let mut live = LiveComponent::new(program, comp_id).expect("instantiate PartialAction");

    let viewport = Size {
        width: 560.0,
        height: 380.0,
    };
    let (_, buttons) =
        build_frame(&mut live, viewport, None, None, fake_measure).expect("initial frame");
    let run_action = buttons[0].action.expect("Run action");
    let fix_action = buttons[1].action.expect("Fix action");

    // First click: `a = a + 1` commits, then `b = 100 / divisor` fails (current runtime message:
    // "integer division by zero"). Today's runner is non-transactional across statements in an
    // action block, so `a` stays committed at 1 while `b` remains 10.
    let err = live.run_action(run_action);
    assert!(
        err.is_err(),
        "expected action with zero divisor to return an error"
    );

    let a_after_fail = ParityValue::from_runtime(live.field_value("a").expect("eval a after fail"));
    let b_after_fail = ParityValue::from_runtime(live.field_value("b").expect("eval b after fail"));
    let summary_after_fail = ParityValue::from_runtime(
        live.field_value("summary")
            .expect("eval summary after fail"),
    );
    if a_after_fail != ParityValue::Int(1) {
        panic!("expected first write `a` to be committed as Int(1), got {a_after_fail}");
    }
    if b_after_fail != ParityValue::Int(10) {
        panic!("expected failed write `b` to stay Int(10), got {b_after_fail}");
    }
    if summary_after_fail != ParityValue::Str("a=1,b=10".into()) {
        panic!("expected derived summary `a=1,b=10`, got {summary_after_fail}");
    }

    // A subsequent click on the same failing button still runs (commits `a = 2`, errors again).
    let err2 = live.run_action(run_action);
    assert!(
        err2.is_err(),
        "expected second click with zero divisor to still return an error"
    );
    let a_after_second =
        ParityValue::from_runtime(live.field_value("a").expect("eval a after second fail"));
    if a_after_second != ParityValue::Int(2) {
        panic!("expected later click to run and commit Int(2), got {a_after_second}");
    }

    // Repairing `divisor` via the second button lets a later click on the first button succeed
    // and update both states and rendered labels.
    assert!(
        live.run_action(fix_action).is_ok(),
        "expected Fix button click to succeed"
    );
    assert!(
        live.run_action(run_action).is_ok(),
        "expected Run button click to succeed after divisor is non-zero"
    );

    let a_final = ParityValue::from_runtime(live.field_value("a").expect("eval final a"));
    let b_final = ParityValue::from_runtime(live.field_value("b").expect("eval final b"));
    if a_final != ParityValue::Int(3) || b_final != ParityValue::Int(25) {
        panic!("expected final (a, b) = (Int(3), Int(25)), got ({a_final}, {b_final})");
    }

    let (frame, _) =
        build_frame(&mut live, viewport, None, None, fake_measure).expect("frame after recovery");
    let has_summary = frame.commands().iter().any(|cmd| match cmd {
        PaintCommand::DrawText { text, .. } => text.as_ref() == "a=3,b=25",
        PaintCommand::FillRoundedRect { .. }
        | PaintCommand::StrokeRoundedRect { .. }
        | PaintCommand::FillRoundedBorder { .. }
        | PaintCommand::DrawTextLine { .. }
        | PaintCommand::PushClip { .. }
        | PaintCommand::PopClip
        | PaintCommand::FillGradient { .. }
        | PaintCommand::DrawShadow { .. }
        | PaintCommand::PushOpacity { .. }
        | PaintCommand::PopOpacity => false,
    });
    assert!(
        has_summary,
        "expected rendered frame to show recovered summary `a=3,b=25`"
    );
}

#[test]
fn action_failure_on_same_target_commits_first_write_and_allows_second_button() {
    let src = r#"component SameTargetPartialAction {
        state n: int = 0
        state z: int = 0

        view {
            Column {
                Text("n={n},z={z}")
                Button("FailSameTarget", on_click: { n = n + 1, n = n / z })
                Button("ValidWrite", on_click: { n = n + 10 })
            }
        }
    }"#;

    let analysis = analyze_source(src);
    if !analysis.diagnostics.is_empty() {
        let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
        panic!("unexpected diagnostics: {}", codes.join(", "));
    }

    let program = Arc::new(
        analysis
            .program
            .expect("validated SameTargetPartialAction program"),
    );
    let comp_id = program
        .runnable_component()
        .expect("SameTargetPartialAction component");
    let mut live =
        LiveComponent::new(program, comp_id).expect("instantiate SameTargetPartialAction");

    let viewport = Size {
        width: 560.0,
        height: 380.0,
    };
    let (_, buttons) =
        build_frame(&mut live, viewport, None, None, fake_measure).expect("initial frame");
    let fail_action = buttons[0].action.expect("FailSameTarget action");
    let valid_action = buttons[1].action.expect("ValidWrite action");

    // First statement `n = n + 1` commits before `n = n / z` fails (current runtime message:
    // "integer division by zero"), leaving `n == 1`.
    assert!(
        live.run_action(fail_action).is_err(),
        "expected same-target division by zero action to return an error"
    );
    let n_after_fail =
        ParityValue::from_runtime(live.field_value("n").expect("eval n after failed click"));
    if n_after_fail != ParityValue::Int(1) {
        panic!("expected n == Int(1) after partial same-target failure, got {n_after_fail}");
    }

    // Dispatching the second, valid button still succeeds and applies its write on top of `n == 1`.
    assert!(
        live.run_action(valid_action).is_ok(),
        "expected second valid button click to succeed"
    );
    let n_after_valid =
        ParityValue::from_runtime(live.field_value("n").expect("eval n after valid click"));
    if n_after_valid != ParityValue::Int(11) {
        panic!("expected n == Int(11) after second valid button click, got {n_after_valid}");
    }
}
