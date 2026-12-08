//! Checking and lowering of the record and list expressions of RFC 0006: list literals,
//! record constructions, field access and method calls.

use std::collections::BTreeSet;

use weft_syntax::{CallArg, CallExpr, Diagnostic, Expr, MethodCallExpr, Span};

use crate::program::{TypedExpr, TypedExprKind};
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
