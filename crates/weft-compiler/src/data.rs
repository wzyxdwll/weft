//! Checking and lowering of the record and list expressions of RFC 0006: list literals,
//! record constructions, field access and method calls.

use std::collections::BTreeSet;

use weft_syntax::{CallArg, CallExpr, Diagnostic, Expr, ExprKind, IfExpr, MethodCallExpr, Span};

use crate::program::{TypedExpr, TypedExprKind, TypedIfBranch, TypedIfExpr};
use crate::records::type_depth;
use crate::types::{ListTypeId, OptionTypeId, RecordId, ValueType, MAX_TYPE_DEPTH};
use crate::{check_expr, coerce_checked, CheckedExpr, Cx, Expected, Scope};

fn diagnostic(
    code: &'static str,
    message: String,
    span: Span,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    diagnostics.push(Diagnostic::coded(code, message, span));
    CheckedExpr::unknown()
}

/// Check argument values whose expected type is unknown because the call itself is in error.
fn check_arguments_only(
    cx: &mut Cx<'_>,
    args: &[CallArg],
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for arg in args {
        check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
    }
}

/// `none`.
pub(crate) fn check_none(
    cx: &mut Cx<'_>,
    expr: &Expr,
    expected: Expected,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    match expected {
        Expected::Type(ty @ ValueType::Option(_)) => CheckedExpr {
            ty: Some(ty),
            expr: Some(TypedExpr::new(ty, expr.span, TypedExprKind::None)),
        },
        Expected::Type(other) => diagnostic(
            "type.mismatch",
            format!("expected `{}`, found `none`", cx.types.label(other)),
            expr.span,
            diagnostics,
        ),
        Expected::Poisoned => CheckedExpr::unknown(),
        Expected::Infer => diagnostic(
            "type.inference",
            "cannot infer the type of `none`; add a type annotation".to_string(),
            expr.span,
            diagnostics,
        ),
    }
}

/// `some(args)`.
pub(crate) fn check_some(
    cx: &mut Cx<'_>,
    expr: &Expr,
    args: &[CallArg],
    expected: Expected,
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    let mut has_named = false;
    for arg in args {
        if arg.name.is_some() {
            diagnostics.push(Diagnostic::coded(
                "element.arity",
                "`some` takes a positional argument only",
                arg.span,
            ));
            has_named = true;
        }
    }
    if args.len() != 1 {
        diagnostics.push(Diagnostic::coded(
            "call.arity",
            format!("`some` takes 1 argument, found {}", args.len()),
            expr.span,
        ));
        check_arguments_only(cx, args, scope, diagnostics);
        return CheckedExpr::unknown();
    }
    if has_named {
        check_arguments_only(cx, args, scope, diagnostics);
        return CheckedExpr::unknown();
    }
    let arg = &args[0];
    match expected {
        Expected::Type(ty @ ValueType::Option(opt_id)) => {
            let inner = cx.types.option_inner(opt_id);
            let checked = check_expr(cx, &arg.value, Expected::Type(inner), scope, diagnostics);
            let lowered = match coerce_checked(inner, checked) {
                Ok(Some(value)) => Some(TypedExpr::new(
                    ty,
                    expr.span,
                    TypedExprKind::Some(Box::new(value)),
                )),
                Ok(None) => None,
                Err(found) => {
                    diagnostics.push(Diagnostic::coded(
                        "type.mismatch",
                        format!(
                            "`some` argument has type `{}`, expected `{}`",
                            cx.types.label(found),
                            cx.types.label(inner)
                        ),
                        arg.value.span,
                    ));
                    None
                }
            };
            CheckedExpr {
                ty: Some(ty),
                expr: lowered,
            }
        }
        Expected::Type(other) => {
            diagnostics.push(Diagnostic::coded(
                "type.mismatch",
                format!("expected `{}`, found an option", cx.types.label(other)),
                expr.span,
            ));
            check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
            CheckedExpr::unknown()
        }
        Expected::Poisoned => {
            check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
            CheckedExpr::unknown()
        }
        Expected::Infer => {
            let checked = check_expr(cx, &arg.value, Expected::Infer, scope, diagnostics);
            let Some(inner) = checked.ty else {
                return CheckedExpr::unknown();
            };
            if inner == ValueType::Theme {
                return diagnostic(
                    "theme.context",
                    "type `theme` cannot be stored inside an `option`".to_string(),
                    expr.span,
                    diagnostics,
                );
            }
            if cx.types.depth(inner) + 1 > MAX_TYPE_DEPTH {
                diagnostics.push(type_depth(expr.span));
                return CheckedExpr::unknown();
            }
            let ty = cx.types.option_of(inner);
            CheckedExpr {
                ty: Some(ty),
                expr: checked.expr.map(|value| {
                    TypedExpr::new(ty, expr.span, TypedExprKind::Some(Box::new(value)))
                }),
            }
        }
    }
}

/// `[a, b, c]`.
pub(crate) fn check_list(
    cx: &mut Cx<'_>,
    expr: &Expr,
    items: &[Expr],
    expected: Expected,
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    match expected {
        Expected::Type(ValueType::List(list)) => {
            check_list_as(cx, expr, items, list, scope, diagnostics)
        }
        Expected::Type(other) => {
            diagnostics.push(Diagnostic::coded(
                "type.mismatch",
                format!("expected `{}`, found a list", cx.types.label(other)),
                expr.span,
            ));
            for item in items {
                check_expr(cx, item, Expected::Poisoned, scope, diagnostics);
            }
            CheckedExpr::unknown()
        }
        Expected::Poisoned => {
            for item in items {
                check_expr(cx, item, Expected::Poisoned, scope, diagnostics);
            }
            CheckedExpr::unknown()
        }
        Expected::Infer => infer_list(cx, expr, items, scope, diagnostics),
    }
}

/// A list literal in a position that expects `list<T>`: every element is checked against `T`,
/// and an `int` element of a `list<float>` converts after its own evaluation.
fn check_list_as(
    cx: &mut Cx<'_>,
    expr: &Expr,
    items: &[Expr],
    list: ListTypeId,
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    let element = cx.types.list_element(list);
    let mut lowered = Some(Vec::with_capacity(items.len()));
    for item in items {
        let checked = check_expr(cx, item, Expected::Type(element), scope, diagnostics);
        match coerce_checked(element, checked) {
            Ok(Some(item)) => {
                if let Some(list) = &mut lowered {
                    list.push(item);
                }
            }
            Ok(None) => lowered = None,
            Err(found) => {
                diagnostics.push(Diagnostic::coded(
                    "type.mismatch",
                    format!(
                        "list element has type `{}`, expected `{}`",
                        cx.types.label(found),
                        cx.types.label(element)
                    ),
                    item.span,
                ));
                lowered = None;
            }
        }
    }
    let ty = ValueType::List(list);
    CheckedExpr {
        ty: Some(ty),
        expr: lowered.map(|items| TypedExpr::new(ty, expr.span, TypedExprKind::List(items))),
    }
}

/// A list literal without an expected type: the element type is the common type of the
/// elements, where a mix of `int` and `float` becomes `float`.
fn infer_list(
    cx: &mut Cx<'_>,
    expr: &Expr,
    items: &[Expr],
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    if items.is_empty() {
        return diagnostic(
            "type.inference",
            "cannot infer the element type of an empty list; add a type annotation".to_string(),
            expr.span,
            diagnostics,
        );
    }
    let mut common: Option<ValueType> = None;
    let mut known = true;
    let mut checked_items = Vec::with_capacity(items.len());
    for item in items {
        let checked = check_expr(cx, item, Expected::Infer, scope, diagnostics);
        match (common, checked.ty) {
            (_, None) => known = false,
            (None, Some(ty)) => common = Some(ty),
            (Some(seen), Some(ty)) if seen == ty => {}
            (Some(seen), Some(ty)) if seen.is_numeric() && ty.is_numeric() => {
                common = Some(ValueType::Float);
            }
            (Some(seen), Some(ty)) => {
                diagnostics.push(Diagnostic::coded(
                    "type.mismatch",
                    format!(
                        "list element has type `{}`, but earlier elements have type `{}`",
                        cx.types.label(ty),
                        cx.types.label(seen)
                    ),
                    item.span,
                ));
                known = false;
            }
        }
        checked_items.push(checked);
    }
    let Some(element) = common.filter(|_| known) else {
        return CheckedExpr::unknown();
    };
    if element == ValueType::Theme {
        return diagnostic(
            "theme.context",
            "type `theme` cannot be stored inside a `list`".to_string(),
            expr.span,
            diagnostics,
        );
    }
    if cx.types.depth(element) + 1 > MAX_TYPE_DEPTH {
        diagnostics.push(type_depth(expr.span));
        return CheckedExpr::unknown();
    }
    let ty = cx.types.list_of(element);
    let lowered: Option<Vec<TypedExpr>> = checked_items
        .into_iter()
        .map(|checked| coerce_checked(element, checked).ok().flatten())
        .collect();
    CheckedExpr {
        ty: Some(ty),
        expr: lowered.map(|items| TypedExpr::new(ty, expr.span, TypedExprKind::List(items))),
    }
}

fn is_conditional_literal(expr: &Expr) -> bool {
    matches!(
        expr.kind,
        ExprKind::None | ExprKind::Some(_) | ExprKind::List(_)
    )
}

fn is_untyped_conditional_literal(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::None => true,
        ExprKind::List(items) => items.is_empty(),
        _ => false,
    }
}

/// Choose the anchor value index of an unannotated conditional purely from syntax,
/// where `0..branches.len()` are branch values and `branches.len()` is `else_value`.
fn choose_conditional_anchor(if_expr: &IfExpr) -> Option<usize> {
    let values = if_expr
        .branches
        .iter()
        .map(|branch| &branch.value)
        .chain(std::iter::once(&if_expr.else_value));
    if let Some((idx, _)) = values
        .clone()
        .enumerate()
        .find(|(_, value)| !is_conditional_literal(value))
    {
        return Some(idx);
    }
    values
        .enumerate()
        .find(|(_, value)| !is_untyped_conditional_literal(value))
        .map(|(idx, _)| idx)
}

fn conditional_value(if_expr: &IfExpr, idx: usize) -> &Expr {
    if idx < if_expr.branches.len() {
        &if_expr.branches[idx].value
    } else {
        &if_expr.else_value
    }
}

fn build_typed_if(
    ty: ValueType,
    span: Span,
    conds: Vec<TypedExpr>,
    mut vals: Vec<TypedExpr>,
) -> CheckedExpr {
    let else_value = vals
        .pop()
        .expect("conditional expression always has an else value");
    let branches = conds
        .into_iter()
        .zip(vals)
        .map(|(condition, value)| TypedIfBranch::new(condition, value))
        .collect();
    CheckedExpr {
        ty: Some(ty),
        expr: Some(TypedExpr::new(
            ty,
            span,
            TypedExprKind::If(Box::new(TypedIfExpr::new(branches, else_value))),
        )),
    }
}

#[derive(Clone, Copy)]
enum IfCheckMode {
    Expected(ValueType),
    Poisoned,
    InferNoAnchor,
    InferWaitAnchor,
    InferNumeric {
        anchor: ValueType,
        result: ValueType,
    },
    InferExact(ValueType),
    InferAnchorFailed,
}

#[derive(Clone, Copy)]
enum IfCheckStep {
    Anchor,
    Condition(usize),
    Value(usize),
}

struct IfCheckState {
    mode: IfCheckMode,
    anchor_idx: Option<usize>,
    anchor_diags: Option<Vec<Diagnostic>>,
    anchor_checked: Option<CheckedExpr>,
    cursor: usize,
    lowered_conds: Option<Vec<TypedExpr>>,
    lowered_vals: Option<Vec<TypedExpr>>,
    numeric_vals: Option<Vec<CheckedExpr>>,
}

/// Validate a checked expression as a `bool` condition, emitting `type.mismatch` at `cond.span`
/// when it has any other known type.
pub(crate) fn finish_bool_condition(
    cx: &Cx<'_>,
    cond: &Expr,
    checked: CheckedExpr,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<TypedExpr> {
    match checked.ty {
        Some(ValueType::Bool) => checked.expr,
        Some(ty) => {
            diagnostics.push(Diagnostic::coded(
                "type.mismatch",
                format!("condition expects `bool`, found `{}`", cx.types.label(ty)),
                cond.span,
            ));
            None
        }
        None => None,
    }
}

/// Check `cond` in `scope` and require it to have type `bool`.
#[inline(never)]
pub(crate) fn check_bool_condition(
    cx: &mut Cx<'_>,
    cond: &Expr,
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<TypedExpr> {
    let checked = check_expr(cx, cond, Expected::Infer, scope, diagnostics);
    finish_bool_condition(cx, cond, checked, diagnostics)
}

/// `if cond { value } { else if cond { value } } else { value }`.
/// Chain state lives on the heap and all bookkeeping stays in non-recursive helpers so nested
/// conditionals add one small frame per level.
#[inline(never)]
pub(crate) fn check_if(
    cx: &mut Cx<'_>,
    expr: &Expr,
    if_expr: &IfExpr,
    expected: Expected,
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    let mut state = init_if_check(if_expr, expected);
    while let Some((step, target_expr, step_expected)) =
        next_if_check_step(&mut state, if_expr, diagnostics)
    {
        let out_diags = if matches!(step, IfCheckStep::Anchor) {
            state.anchor_diags.as_mut().expect("anchor diagnostics")
        } else {
            &mut *diagnostics
        };
        let checked = check_expr(cx, target_expr, step_expected, scope, out_diags);
        record_if_check_step(cx, &mut state, if_expr, step, checked, diagnostics);
    }
    finish_if_check(expr.span, state)
}

#[inline(never)]
fn init_if_check(if_expr: &IfExpr, expected: Expected) -> Box<IfCheckState> {
    let branch_count = if_expr.branches.len();
    match expected {
        Expected::Type(target) => Box::new(IfCheckState {
            mode: IfCheckMode::Expected(target),
            anchor_idx: None,
            anchor_diags: None,
            anchor_checked: None,
            cursor: 0,
            lowered_conds: Some(Vec::with_capacity(branch_count)),
            lowered_vals: Some(Vec::with_capacity(branch_count + 1)),
            numeric_vals: None,
        }),
        Expected::Poisoned => Box::new(IfCheckState {
            mode: IfCheckMode::Poisoned,
            anchor_idx: None,
            anchor_diags: None,
            anchor_checked: None,
            cursor: 0,
            lowered_conds: None,
            lowered_vals: None,
            numeric_vals: None,
        }),
        Expected::Infer => match choose_conditional_anchor(if_expr) {
            Some(anchor_idx) => Box::new(IfCheckState {
                mode: IfCheckMode::InferWaitAnchor,
                anchor_idx: Some(anchor_idx),
                anchor_diags: Some(Vec::new()),
                anchor_checked: None,
                cursor: 0,
                lowered_conds: None,
                lowered_vals: None,
                numeric_vals: None,
            }),
            None => Box::new(IfCheckState {
                mode: IfCheckMode::InferNoAnchor,
                anchor_idx: None,
                anchor_diags: None,
                anchor_checked: None,
                cursor: 0,
                lowered_conds: None,
                lowered_vals: None,
                numeric_vals: None,
            }),
        },
    }
}

#[inline(never)]
fn next_if_check_step<'a>(
    state: &mut IfCheckState,
    if_expr: &'a IfExpr,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<(IfCheckStep, &'a Expr, Expected)> {
    if matches!(state.mode, IfCheckMode::InferWaitAnchor) {
        let idx = state.anchor_idx.expect("anchor index");
        return Some((
            IfCheckStep::Anchor,
            conditional_value(if_expr, idx),
            Expected::Infer,
        ));
    }
    let branch_count = if_expr.branches.len();
    let total_slots = branch_count * 2;
    while state.cursor <= total_slots {
        let pos = state.cursor;
        state.cursor += 1;
        if pos < total_slots && pos.is_multiple_of(2) {
            let idx = pos / 2;
            return Some((
                IfCheckStep::Condition(idx),
                &if_expr.branches[idx].condition,
                Expected::Infer,
            ));
        }
        let idx = if pos == total_slots {
            branch_count
        } else {
            pos / 2
        };
        let val_expr = conditional_value(if_expr, idx);
        if state.anchor_idx == Some(idx) {
            diagnostics.extend(state.anchor_diags.take().expect("anchor diagnostics once"));
            let checked = state.anchor_checked.take().expect("anchor value once");
            match state.mode {
                IfCheckMode::InferNumeric { .. } => {
                    if checked.expr.is_none() {
                        state.numeric_vals = None;
                    } else if let Some(vals) = &mut state.numeric_vals {
                        vals.push(checked);
                    }
                }
                IfCheckMode::InferExact(_) => match checked.expr {
                    Some(value) => {
                        if let Some(vals) = &mut state.lowered_vals {
                            vals.push(value);
                        }
                    }
                    None => state.lowered_vals = None,
                },
                IfCheckMode::InferAnchorFailed => {}
                _ => unreachable!("only inferred conditionals have an anchor"),
            }
            continue;
        }
        let step_expected = match state.mode {
            IfCheckMode::Expected(target) | IfCheckMode::InferExact(target) => {
                Expected::Type(target)
            }
            IfCheckMode::Poisoned | IfCheckMode::InferAnchorFailed => Expected::resolved(None),
            IfCheckMode::InferNoAnchor => Expected::Infer,
            IfCheckMode::InferNumeric { anchor, .. } => {
                if is_conditional_literal(val_expr) {
                    Expected::Type(anchor)
                } else {
                    Expected::Infer
                }
            }
            IfCheckMode::InferWaitAnchor => unreachable!("anchor handled above"),
        };
        return Some((IfCheckStep::Value(idx), val_expr, step_expected));
    }
    None
}

#[inline(never)]
fn record_if_check_step(
    cx: &Cx<'_>,
    state: &mut IfCheckState,
    if_expr: &IfExpr,
    step: IfCheckStep,
    checked: CheckedExpr,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match step {
        IfCheckStep::Anchor => {
            let branch_count = if_expr.branches.len();
            match checked.ty {
                Some(ty) if ty.is_numeric() => {
                    state.mode = IfCheckMode::InferNumeric {
                        anchor: ty,
                        result: ty,
                    };
                    state.lowered_conds = Some(Vec::with_capacity(branch_count));
                    state.numeric_vals = Some(Vec::with_capacity(branch_count + 1));
                }
                Some(ty) => {
                    state.mode = IfCheckMode::InferExact(ty);
                    state.lowered_conds = Some(Vec::with_capacity(branch_count));
                    state.lowered_vals = Some(Vec::with_capacity(branch_count + 1));
                }
                None => {
                    state.mode = IfCheckMode::InferAnchorFailed;
                }
            }
            state.anchor_checked = Some(checked);
        }
        IfCheckStep::Condition(idx) => {
            let cond = &if_expr.branches[idx].condition;
            match finish_bool_condition(cx, cond, checked, diagnostics) {
                Some(expr) => {
                    if let Some(conds) = &mut state.lowered_conds {
                        conds.push(expr);
                    }
                }
                None => state.lowered_conds = None,
            }
        }
        IfCheckStep::Value(idx) => {
            let val_expr = conditional_value(if_expr, idx);
            match &mut state.mode {
                IfCheckMode::Expected(target) | IfCheckMode::InferExact(target) => {
                    let target = *target;
                    match coerce_checked(target, checked) {
                        Ok(Some(value)) => {
                            if let Some(vals) = &mut state.lowered_vals {
                                vals.push(value);
                            }
                        }
                        Ok(None) => state.lowered_vals = None,
                        Err(found) => {
                            diagnostics.push(Diagnostic::coded(
                                "type.mismatch",
                                format!(
                                    "conditional branch has type `{}`, expected `{}`",
                                    cx.types.label(found),
                                    cx.types.label(target)
                                ),
                                val_expr.span,
                            ));
                            state.lowered_vals = None;
                        }
                    }
                }
                IfCheckMode::InferNumeric { anchor, result } => {
                    if is_conditional_literal(val_expr) {
                        state.numeric_vals = None;
                    } else {
                        match checked.ty {
                            Some(ty) if ty.is_numeric() => {
                                if ty == ValueType::Float {
                                    *result = ValueType::Float;
                                }
                                if checked.expr.is_none() {
                                    state.numeric_vals = None;
                                } else if let Some(vals) = &mut state.numeric_vals {
                                    vals.push(checked);
                                }
                            }
                            Some(found) => {
                                diagnostics.push(Diagnostic::coded(
                                    "type.mismatch",
                                    format!(
                                        "conditional branch has type `{}`, expected `{}`",
                                        cx.types.label(found),
                                        cx.types.label(*anchor)
                                    ),
                                    val_expr.span,
                                ));
                                state.numeric_vals = None;
                            }
                            None => state.numeric_vals = None,
                        }
                    }
                }
                IfCheckMode::Poisoned
                | IfCheckMode::InferNoAnchor
                | IfCheckMode::InferAnchorFailed => {}
                IfCheckMode::InferWaitAnchor => unreachable!("anchor handled before values"),
            }
        }
    }
}

#[inline(never)]
fn finish_if_check(span: Span, state: Box<IfCheckState>) -> CheckedExpr {
    match state.mode {
        IfCheckMode::Expected(ty) | IfCheckMode::InferExact(ty) => {
            match (state.lowered_conds, state.lowered_vals) {
                (Some(conds), Some(vals)) => build_typed_if(ty, span, conds, vals),
                _ => CheckedExpr::unknown(),
            }
        }
        IfCheckMode::InferNumeric { result, .. } => {
            let (Some(conds), Some(checked_vals)) = (state.lowered_conds, state.numeric_vals)
            else {
                return CheckedExpr::unknown();
            };
            let vals: Option<Vec<TypedExpr>> = checked_vals
                .into_iter()
                .map(|checked| coerce_checked(result, checked).ok().flatten())
                .collect();
            match vals {
                Some(vals) => build_typed_if(result, span, conds, vals),
                None => CheckedExpr::unknown(),
            }
        }
        IfCheckMode::Poisoned
        | IfCheckMode::InferNoAnchor
        | IfCheckMode::InferAnchorFailed
        | IfCheckMode::InferWaitAnchor => CheckedExpr::unknown(),
    }
}

/// `Name(field: value, ...)` in expression position, which must construct a record.
pub(crate) fn check_call(
    cx: &mut Cx<'_>,
    expr: &Expr,
    call: &CallExpr,
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    let record = match cx.records.get(call.name.as_str()) {
        Some(&Some(record)) if !cx.types.record(record).broken => record,
        // The record's declaration or import already has a diagnostic.
        Some(_) => {
            check_arguments_only(cx, &call.args, scope, diagnostics);
            return CheckedExpr::unknown();
        }
        None => {
            let is_callback = scope
                .get(&call.name)
                .is_some_and(|field| matches!(field.ty, Some(ValueType::Action(_))));
            let (code, message) = if is_callback {
                (
                    "action.context",
                    format!(
                        "callback `{}` can only be invoked as a statement of an action block",
                        call.name
                    ),
                )
            } else {
                (
                    "name.undefined",
                    format!("undefined record `{}`", call.name),
                )
            };
            diagnostics.push(Diagnostic::coded(code, message, call.name_span));
            check_arguments_only(cx, &call.args, scope, diagnostics);
            return CheckedExpr::unknown();
        }
    };
    cx.constructed.push((record, expr.span));
    let (supplied, fields) = check_field_arguments(cx, record, &call.args, scope, diagnostics);
    let mut complete = true;
    let definition = cx.types.record(record);
    for (index, field) in definition.fields().iter().enumerate() {
        if !field.has_default() && !supplied.contains(&index) {
            diagnostics.push(Diagnostic::coded(
                "record.field",
                format!(
                    "missing required field `{}` of record `{}`",
                    field.name(),
                    definition.name()
                ),
                call.name_span,
            ));
            complete = false;
        }
    }
    let ty = ValueType::Record(record);
    CheckedExpr {
        ty: Some(ty),
        expr: fields
            .filter(|_| complete)
            .map(|fields| TypedExpr::new(ty, expr.span, TypedExprKind::Record { record, fields })),
    }
}

/// Check the arguments of a record construction or `with`: named arguments only, each naming
/// a distinct field and checked against the field's type. Returns the fields that were named
/// and, when every argument is valid, the lowered `(field index, value)` pairs in source order.
fn check_field_arguments(
    cx: &mut Cx<'_>,
    record: RecordId,
    args: &[CallArg],
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> (BTreeSet<usize>, Option<Vec<(usize, TypedExpr)>>) {
    let mut supplied = BTreeSet::new();
    let mut lowered = Some(Vec::with_capacity(args.len()));
    for arg in args {
        let Some((name, name_span)) = &arg.name else {
            check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
            diagnostics.push(Diagnostic::coded(
                "element.arity",
                format!(
                    "record `{}` takes named arguments only, such as `field: value`",
                    cx.types.record(record).name()
                ),
                arg.span,
            ));
            lowered = None;
            continue;
        };
        let Some(index) = cx.types.record(record).field_index(name) else {
            check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
            diagnostics.push(Diagnostic::coded(
                "record.field",
                format!(
                    "record `{}` has no field `{name}`",
                    cx.types.record(record).name()
                ),
                *name_span,
            ));
            lowered = None;
            continue;
        };
        let field_ty = cx.types.record(record).fields()[index].ty();
        let checked = check_expr(cx, &arg.value, Expected::Type(field_ty), scope, diagnostics);
        if !supplied.insert(index) {
            diagnostics.push(Diagnostic::coded(
                "argument.duplicate",
                format!("duplicate argument `{name}`"),
                arg.span,
            ));
            lowered = None;
            continue;
        }
        match coerce_checked(field_ty, checked) {
            Ok(Some(value)) => {
                if let Some(list) = &mut lowered {
                    list.push((index, value));
                }
            }
            Ok(None) => lowered = None,
            Err(found) => {
                diagnostics.push(Diagnostic::coded(
                    "type.mismatch",
                    format!(
                        "field `{name}` expects `{}`, found `{}`",
                        cx.types.label(field_ty),
                        cx.types.label(found)
                    ),
                    arg.span,
                ));
                lowered = None;
            }
        }
    }
    (supplied, lowered)
}

/// `target.name`.
pub(crate) fn check_field(
    cx: &mut Cx<'_>,
    expr: &Expr,
    target: &Expr,
    name: &str,
    name_span: Span,
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    let checked = check_expr(cx, target, Expected::Infer, scope, diagnostics);
    let Some(target_ty) = checked.ty else {
        return CheckedExpr::unknown();
    };
    let field = match target_ty {
        ValueType::Record(record) => cx
            .types
            .record(record)
            .field_index(name)
            .map(|index| (index, cx.types.record(record).fields()[index].ty())),
        _ => None,
    };
    let Some((index, ty)) = field else {
        return diagnostic(
            "record.field",
            format!("type `{}` has no field `{name}`", cx.types.label(target_ty)),
            name_span,
            diagnostics,
        );
    };
    CheckedExpr {
        ty: Some(ty),
        expr: checked.expr.map(|target| {
            TypedExpr::new(
                ty,
                expr.span,
                TypedExprKind::FieldGet {
                    target: Box::new(target),
                    index,
                },
            )
        }),
    }
}

/// `target.name(args)`: `with` on a record, or a list method.
pub(crate) fn check_method(
    cx: &mut Cx<'_>,
    expr: &Expr,
    call: &MethodCallExpr,
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    let target = check_expr(cx, &call.target, Expected::Infer, scope, diagnostics);
    let Some(target_ty) = target.ty else {
        check_arguments_only(cx, &call.args, scope, diagnostics);
        return CheckedExpr::unknown();
    };
    match target_ty {
        ValueType::Record(record) if call.name == "with" => {
            let (_, fields) = check_field_arguments(cx, record, &call.args, scope, diagnostics);
            CheckedExpr {
                ty: Some(target_ty),
                expr: target.expr.zip(fields).map(|(base, fields)| {
                    TypedExpr::new(
                        target_ty,
                        expr.span,
                        TypedExprKind::RecordWith {
                            base: Box::new(base),
                            fields,
                        },
                    )
                }),
            }
        }
        ValueType::List(list) => {
            check_list_method(cx, expr, call, list, target, scope, diagnostics)
        }
        ValueType::Option(option) => {
            check_option_method(cx, expr, call, option, target, scope, diagnostics)
        }
        _ => {
            check_arguments_only(cx, &call.args, scope, diagnostics);
            diagnostic(
                "call.unknown",
                format!(
                    "type `{}` has no method `{}`",
                    cx.types.label(target_ty),
                    call.name
                ),
                call.name_span,
                diagnostics,
            )
        }
    }
}

fn check_list_method(
    cx: &mut Cx<'_>,
    expr: &Expr,
    call: &MethodCallExpr,
    list: ListTypeId,
    target: CheckedExpr,
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    let list_ty = ValueType::List(list);
    let element = cx.types.list_element(list);
    let (params, result): (&[ValueType], ValueType) = match call.name.as_str() {
        "len" => (&[], ValueType::Int),
        "append" => (&[element], list_ty),
        "remove_at" => (&[ValueType::Int], list_ty),
        "set_at" => (&[ValueType::Int, element], list_ty),
        _ => {
            check_arguments_only(cx, &call.args, scope, diagnostics);
            return diagnostic(
                "call.unknown",
                format!(
                    "type `{}` has no method `{}` (methods: len, append, remove_at, set_at)",
                    cx.types.label(list_ty),
                    call.name
                ),
                call.name_span,
                diagnostics,
            );
        }
    };
    let mut lowered = Some(Vec::with_capacity(params.len()));
    for arg in &call.args {
        if arg.name.is_some() {
            diagnostics.push(Diagnostic::coded(
                "element.arity",
                format!(
                    "list method `{}` takes positional arguments only",
                    call.name
                ),
                arg.span,
            ));
            lowered = None;
        }
    }
    if call.args.len() != params.len() {
        check_arguments_only(cx, &call.args, scope, diagnostics);
        diagnostics.push(Diagnostic::coded(
            "call.arity",
            format!(
                "list method `{}` takes {} argument(s), found {}",
                call.name,
                params.len(),
                call.args.len()
            ),
            call.name_span,
        ));
        return CheckedExpr {
            ty: Some(result),
            expr: None,
        };
    }
    for (arg, &param) in call.args.iter().zip(params) {
        let checked = check_expr(cx, &arg.value, Expected::Type(param), scope, diagnostics);
        match coerce_checked(param, checked) {
            Ok(Some(value)) => {
                if let Some(list) = &mut lowered {
                    list.push(value);
                }
            }
            Ok(None) => lowered = None,
            Err(found) => {
                diagnostics.push(Diagnostic::coded(
                    "type.mismatch",
                    format!(
                        "argument of `{}` expects `{}`, found `{}`",
                        call.name,
                        cx.types.label(param),
                        cx.types.label(found)
                    ),
                    arg.span,
                ));
                lowered = None;
            }
        }
    }
    let lowered = target.expr.zip(lowered).map(|(list, args)| {
        let list = Box::new(list);
        let mut args = args.into_iter().map(Box::new);
        let kind = match (call.name.as_str(), args.next(), args.next()) {
            ("append", Some(item), None) => TypedExprKind::ListAppend { list, item },
            ("remove_at", Some(index), None) => TypedExprKind::ListRemoveAt { list, index },
            ("set_at", Some(index), Some(item)) => TypedExprKind::ListSetAt { list, index, item },
            _ => TypedExprKind::ListLen(list),
        };
        TypedExpr::new(result, expr.span, kind)
    });
    CheckedExpr {
        ty: Some(result),
        expr: lowered,
    }
}

fn check_option_method(
    cx: &mut Cx<'_>,
    expr: &Expr,
    call: &MethodCallExpr,
    option: OptionTypeId,
    target: CheckedExpr,
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    let option_ty = ValueType::Option(option);
    let inner = cx.types.option_inner(option);
    let (params, result): (&[ValueType], ValueType) = match call.name.as_str() {
        "is_some" | "is_none" => (&[], ValueType::Bool),
        "unwrap_or" => (&[inner], inner),
        _ => {
            check_arguments_only(cx, &call.args, scope, diagnostics);
            return diagnostic(
                "call.unknown",
                format!(
                    "type `{}` has no method `{}` (methods: is_some, is_none, unwrap_or)",
                    cx.types.label(option_ty),
                    call.name
                ),
                call.name_span,
                diagnostics,
            );
        }
    };
    let mut lowered = Some(Vec::with_capacity(params.len()));
    for arg in &call.args {
        if arg.name.is_some() {
            diagnostics.push(Diagnostic::coded(
                "element.arity",
                format!(
                    "option method `{}` takes positional arguments only",
                    call.name
                ),
                arg.span,
            ));
            lowered = None;
        }
    }
    if call.args.len() != params.len() {
        check_arguments_only(cx, &call.args, scope, diagnostics);
        diagnostics.push(Diagnostic::coded(
            "call.arity",
            format!(
                "option method `{}` takes {} argument(s), found {}",
                call.name,
                params.len(),
                call.args.len()
            ),
            call.name_span,
        ));
        return CheckedExpr {
            ty: Some(result),
            expr: None,
        };
    }
    for (arg, &param) in call.args.iter().zip(params) {
        let checked = check_expr(cx, &arg.value, Expected::Type(param), scope, diagnostics);
        match coerce_checked(param, checked) {
            Ok(Some(value)) => {
                if let Some(list) = &mut lowered {
                    list.push(value);
                }
            }
            Ok(None) => lowered = None,
            Err(found) => {
                diagnostics.push(Diagnostic::coded(
                    "type.mismatch",
                    format!(
                        "argument of `{}` expects `{}`, found `{}`",
                        call.name,
                        cx.types.label(param),
                        cx.types.label(found)
                    ),
                    arg.span,
                ));
                lowered = None;
            }
        }
    }
    let lowered = target.expr.zip(lowered).map(|(option, args)| {
        let option = Box::new(option);
        let mut args = args.into_iter().map(Box::new);
        let kind = match (call.name.as_str(), args.next()) {
            ("is_some", None) => TypedExprKind::OptionIsSome(option),
            ("is_none", None) => TypedExprKind::OptionIsNone(option),
            ("unwrap_or", Some(default)) => TypedExprKind::OptionUnwrapOr { option, default },
            _ => unreachable!("checked option method arity"),
        };
        TypedExpr::new(result, expr.span, kind)
    });
    CheckedExpr {
        ty: Some(result),
        expr: lowered,
    }
}
