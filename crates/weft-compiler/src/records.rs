//! Record declarations and type annotations (RFC 0006): the namespace that components,
//! records and styles share in one file, field types, the recursion and nesting checks, and
//! constant field defaults.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use weft_syntax::{Diagnostic, Document, RecordDecl, Span, TypeExpr, TypeExprKind};

use crate::types::{RecordDef, RecordField, RecordId, TypeTable, ValueType, MAX_TYPE_DEPTH};
use crate::{
    check_expr, coerce_checked, is_reserved_component_name, ComponentScope, ContextScope, Cx,
    Expected, RecordScope, Scope, ThemeScope,
};

/// Type names that are not reserved words but cannot name a record.
const BUILTIN_TYPE_NAMES: &[&str] = &[
    "int", "float", "string", "bool", "theme", "list", "option", "action",
];

/// Where a type annotation appears, which decides whether `action` and `theme` types are allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TypePosition {
    /// The whole type of a `prop`: allows `action` and `theme`.
    PropType,
    /// The whole type of a `state`, `derived` or `context`: allows `theme`, rejects `action`.
    FieldOrContext,
    /// A record field type, `list<T>` or `option<T>` argument, or `action(...)` parameter:
    /// rejects both `action` and `theme`.
    Nested,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NameKind {
    Component,
    Context,
    Record,
    Style,
    Theme,
}

impl NameKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Component => "component",
            Self::Context => "context",
            Self::Record => "record",
            Self::Style => "style",
            Self::Theme => "theme",
        }
    }
}

/// Report names that two declarations of one file share. Imported names are bound first, then
/// local declarations in source order, and the later declaration is reported. Two styles and
/// two components keep their existing diagnostics, which other passes report.
pub(crate) fn check_namespace(
    document: &Document,
    imported_styles: &[Arc<str>],
    imported_records: &RecordScope,
    imported_components: &ComponentScope,
    imported_contexts: &ContextScope,
    imported_themes: &ThemeScope,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut bound: BTreeMap<&str, NameKind> = BTreeMap::new();
    for name in imported_styles {
        bound.insert(name, NameKind::Style);
    }
    for name in imported_records.keys() {
        bound.entry(name).or_insert(NameKind::Record);
    }
    for name in imported_components.keys() {
        bound.entry(name).or_insert(NameKind::Component);
    }
    for name in imported_contexts.keys() {
        bound.entry(name).or_insert(NameKind::Context);
    }
    for name in imported_themes.keys() {
        bound.entry(name).or_insert(NameKind::Theme);
    }
    let mut declarations: Vec<(usize, NameKind, &str, Span)> = Vec::new();
    for comp in &document.components {
        let span = if is_reserved_component_name(&comp.name) {
            comp.name_span
        } else {
            comp.span
        };
        declarations.push((comp.span.start, NameKind::Component, &comp.name, span));
    }
    for style in &document.styles {
        declarations.push((style.span.start, NameKind::Style, &style.name, style.span));
    }
    for theme in &document.themes {
        declarations.push((
            theme.span.start,
            NameKind::Theme,
            &theme.name,
            theme.name_span,
        ));
    }
    for record in &document.records {
        declarations.push((
            record.span.start,
            NameKind::Record,
            &record.name,
            record.name_span,
        ));
    }
    for context in &document.contexts {
        declarations.push((
            context.span.start,
            NameKind::Context,
            &context.name,
            context.name_span,
        ));
    }
    declarations.sort_by_key(|&(start, ..)| start);

    let mut components: BTreeSet<&str> = BTreeSet::new();
    let mut styles: BTreeSet<&str> = imported_styles.iter().map(|name| &**name).collect();
    for (_, kind, name, span) in declarations {
        if kind == NameKind::Record && BUILTIN_TYPE_NAMES.contains(&name) {
            diagnostics.push(Diagnostic::coded(
                "name.duplicate",
                format!("record `{name}` uses the name of a built-in type"),
                span,
            ));
            continue;
        }
        if kind == NameKind::Component && is_reserved_component_name(name) {
            diagnostics.push(Diagnostic::coded(
                "name.duplicate",
                format!("component `{name}` uses a reserved element or slot name"),
                span,
            ));
            continue;
        }
        let reported_elsewhere = match kind {
            NameKind::Component => !components.insert(name),
            NameKind::Style => !styles.insert(name),
            NameKind::Record | NameKind::Context | NameKind::Theme => false,
        };
        match bound.get(name) {
            Some(_) if reported_elsewhere => {}
            Some(previous) => diagnostics.push(Diagnostic::coded(
                "name.duplicate",
                format!(
                    "{} `{name}` repeats the name of a {} in this file",
                    kind.label(),
                    previous.label()
                ),
                span,
            )),
            None => {
                bound.insert(name, kind);
            }
        }
    }
}

/// Resolve a type annotation without checking the nesting limit. Record field types use this
/// directly, because the depth of a record they mention is not known yet.
fn resolve_type(
    types: &mut TypeTable,
    records: &RecordScope,
    ty: &TypeExpr,
    position: TypePosition,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<ValueType> {
    let unknown = |message: String, diagnostics: &mut Vec<Diagnostic>| {
        diagnostics.push(Diagnostic::coded("type.unknown", message, ty.span));
        None
    };
    match &ty.kind {
        // The parser has reported the malformed annotation.
        TypeExprKind::Error => None,
        TypeExprKind::Name(name) => match name.as_str() {
            "int" => Some(ValueType::Int),
            "float" => Some(ValueType::Float),
            "string" => Some(ValueType::String),
            "bool" => Some(ValueType::Bool),
            "theme" => {
                if position == TypePosition::Nested {
                    diagnostics.push(Diagnostic::coded(
                        "theme.context",
                        "type `theme` is only valid as the whole type of a field or context",
                        ty.span,
                    ));
                    return None;
                }
                Some(ValueType::Theme)
            }
            "list" => unknown(
                "type `list` needs an element type, as in `list<int>`".to_string(),
                diagnostics,
            ),
            "option" => unknown(
                "type `option` needs an inner type, as in `option<int>`".to_string(),
                diagnostics,
            ),
            _ => match records.get(name.as_str()) {
                Some(&Some(id)) if !types.record(id).broken => Some(ValueType::Record(id)),
                // The record's own declaration already has a diagnostic.
                Some(_) => None,
                None => unknown(
                    format!(
                        "unknown type `{name}` (expected int, float, string, bool, theme, list<T>, option<T> or a record name)"
                    ),
                    diagnostics,
                ),
            },
        },
        TypeExprKind::Generic { name, args } => match (name.as_str(), args.as_slice()) {
            ("list", [element]) => {
                let element =
                    resolve_type(types, records, element, TypePosition::Nested, diagnostics)?;
                Some(types.list_of(element))
            }
            ("list", _) => unknown(
                "type `list` takes exactly one type argument".to_string(),
                diagnostics,
            ),
            ("option", [inner]) => {
                let inner =
                    resolve_type(types, records, inner, TypePosition::Nested, diagnostics)?;
                Some(types.option_of(inner))
            }
            ("option", _) => unknown(
                "type `option` takes exactly one type argument".to_string(),
                diagnostics,
            ),
            _ => unknown(
                format!("type `{name}` takes no type argument"),
                diagnostics,
            ),
        },
        TypeExprKind::Action(params) => {
            if position != TypePosition::PropType {
                diagnostics.push(Diagnostic::coded(
                    "action.context",
                    "an `action` type is only valid as the whole type of a `prop`",
                    ty.span,
                ));
                return None;
            }
            let mut resolved = Some(Vec::with_capacity(params.len()));
            for param in params {
                match resolve_type(types, records, param, TypePosition::Nested, diagnostics) {
                    Some(param) => {
                        if let Some(list) = &mut resolved {
                            list.push(param);
                        }
                    }
                    None => resolved = None,
                }
            }
            resolved.map(|params| types.action_of(&params))
        }
    }
}

/// Deepest list and record nesting among the type itself and, for an `action`, its
/// parameters.
fn nesting(types: &TypeTable, ty: ValueType) -> usize {
    match ty {
        ValueType::Action(id) => types
            .action_params(id)
            .iter()
            .map(|&param| types.depth(param))
            .max()
            .unwrap_or(0),
        other => types.depth(other),
    }
}

/// Resolve the annotation of a component field and enforce the type nesting limit.
pub(crate) fn resolve_annotation(
    cx: &mut Cx<'_>,
    ty: &TypeExpr,
    position: TypePosition,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<ValueType> {
    let resolved = resolve_type(cx.types, cx.records, ty, position, diagnostics)?;
    if nesting(cx.types, resolved) > MAX_TYPE_DEPTH {
        diagnostics.push(type_depth(ty.span));
        return None;
    }
    Some(resolved)
}

pub(crate) fn type_depth(span: Span) -> Diagnostic {
    Diagnostic::coded(
        "type.depth",
        format!("type nests lists and records more than {MAX_TYPE_DEPTH} levels deep"),
        span,
    )
}

/// Strongly connected components of a graph in dependency-first order, each with its members
/// in ascending order. Iterative, so a long chain of records cannot exhaust the native stack.
pub(crate) fn dependency_components(edges: &[Vec<(usize, Span)>]) -> Vec<Vec<usize>> {
    const UNVISITED: usize = usize::MAX;
    let mut index = vec![UNVISITED; edges.len()];
    let mut low = vec![0usize; edges.len()];
    let mut on_stack = vec![false; edges.len()];
    let mut stack: Vec<usize> = Vec::new();
    let mut work: Vec<(usize, usize)> = Vec::new();
    let mut next = 0usize;
    let mut components = Vec::new();
    for root in 0..edges.len() {
        if index[root] != UNVISITED {
            continue;
        }
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        work.push((root, 0));
        while let Some((node, cursor)) = work.last_mut() {
            let node = *node;
            if let Some(&(child, _)) = edges[node].get(*cursor) {
                *cursor += 1;
                if index[child] == UNVISITED {
                    index[child] = next;
                    low[child] = next;
                    next += 1;
                    stack.push(child);
                    on_stack[child] = true;
                    work.push((child, 0));
                } else if on_stack[child] {
                    low[node] = low[node].min(index[child]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == index[node] {
                let mut members = Vec::new();
                while let Some(member) = stack.pop() {
                    on_stack[member] = false;
                    members.push(member);
                    if member == node {
                        break;
                    }
                }
                members.sort_unstable();
                components.push(members);
            }
        }
    }
    components
}

/// Report `type.recursive` once for each record on a cycle of `edges`, at the first edge of
/// that record that stays inside the cycle, and mark the record broken. Returns the
/// components in dependency-first order.
fn report_cycles(
    edges: &[Vec<(usize, Span)>],
    ids: &[RecordId],
    types: &mut TypeTable,
    message: impl Fn(&str) -> String,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<Vec<usize>> {
    let components = dependency_components(edges);
    let mut component_of = vec![0usize; edges.len()];
    for (component, members) in components.iter().enumerate() {
        for &member in members {
            component_of[member] = component;
        }
    }
    for members in &components {
        for &member in members {
            let on_cycle = edges[member]
                .iter()
                .find(|&&(target, _)| component_of[target] == component_of[member]);
            let Some(&(_, span)) = on_cycle else {
                continue;
            };
            let record = types.record_mut(ids[member]);
            record.broken = true;
            diagnostics.push(Diagnostic::coded(
                "type.recursive",
                message(&record.name),
                span,
            ));
        }
    }
    components
}

/// Lower the record declarations of one module into the shared type table and bind their
/// names in `scope`, which holds the imported records on entry. Returns the records this
/// module binds, with their visibility, for its export table.
pub(crate) fn lower_records(
    document: &Document,
    file: Option<&Arc<Path>>,
    types: &mut TypeTable,
    scope: &mut RecordScope,
    themes: &ThemeScope,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<(Arc<str>, RecordId, bool)> {
    let records: &[RecordDecl] = &document.records;
    let first_local = types.next_record_id().index();
    let local = |id: RecordId| id.index().checked_sub(first_local);

    // Register every declaration first, so field types and defaults can refer to records in
    // any order. The first record bound to a name keeps it; `check_namespace` reports the rest.
    let mut ids = Vec::with_capacity(records.len());
    let mut bound = Vec::new();
    for decl in records {
        let id = types.add_record(RecordDef {
            name: decl.name.clone(),
            file: file.cloned(),
            public: decl.public,
            span: decl.span,
            fields: Vec::new(),
            depth: 1,
            broken: false,
        });
        ids.push(id);
        if !BUILTIN_TYPE_NAMES.contains(&decl.name.as_str())
            && !scope.contains_key(decl.name.as_str())
        {
            let name: Arc<str> = Arc::from(decl.name.as_str());
            scope.insert(Arc::clone(&name), Some(id));
            bound.push((name, id, decl.public));
        }
    }

    // Field names and types. `slots[r][f]` is the lowered index of declared field `f`.
    let mut slots: Vec<Vec<Option<usize>>> = Vec::with_capacity(records.len());
    let mut type_edges: Vec<Vec<(usize, Span)>> = vec![Vec::new(); records.len()];
    for (index, decl) in records.iter().enumerate() {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut field_slots = Vec::with_capacity(decl.fields.len());
        for field in &decl.fields {
            let resolved = resolve_type(types, scope, &field.ty, TypePosition::Nested, diagnostics);
            if !seen.insert(field.name.as_str()) {
                diagnostics.push(Diagnostic::coded(
                    "name.duplicate",
                    format!("duplicate field `{}` in record `{}`", field.name, decl.name),
                    field.name_span,
                ));
                types.record_mut(ids[index]).broken = true;
                field_slots.push(None);
                continue;
            }
            let Some(ty) = resolved else {
                types.record_mut(ids[index]).broken = true;
                field_slots.push(None);
                continue;
            };
            if let Some(target) = types.mentioned_record(ty).and_then(local) {
                type_edges[index].push((target, field.ty.span));
            }
            let record = types.record_mut(ids[index]);
            field_slots.push(Some(record.fields.len()));
            record.fields.push(RecordField {
                name: field.name.clone(),
                ty,
                has_default: field.default.is_some(),
                default: None,
                span: field.span,
            });
        }
        slots.push(field_slots);
    }

    // A record that contains itself has no finite values.
    let components = report_cycles(
        &type_edges,
        &ids,
        types,
        |name| format!("record `{name}` contains itself through this field"),
        diagnostics,
    );

    // Nesting depth, dependencies first. A record that mentions a broken record is broken
    // without a further diagnostic.
    for &index in components.iter().flatten() {
        if types.record(ids[index]).broken {
            continue;
        }
        let mut depth = 0usize;
        let mut broken = false;
        for (field, slot) in records[index].fields.iter().zip(&slots[index]) {
            let Some(slot) = *slot else { continue };
            let ty = types.record(ids[index]).fields[slot].ty;
            if types
                .mentioned_record(ty)
                .is_some_and(|id| types.record(id).broken)
            {
                broken = true;
                continue;
            }
            let field_depth = types.depth(ty);
            if field_depth > MAX_TYPE_DEPTH {
                diagnostics.push(type_depth(field.ty.span));
                broken = true;
            }
            depth = depth.max(field_depth);
        }
        if !broken && depth + 1 > MAX_TYPE_DEPTH {
            diagnostics.push(type_depth(records[index].name_span));
            broken = true;
        }
        let record = types.record_mut(ids[index]);
        record.depth = depth + 1;
        record.broken = broken;
    }

    // Constant defaults: checked with no field in scope, so any name is undefined. Each
    // record a default constructs is a dependency of the declaring record.
    let no_fields = Scope::new();
    let mut default_edges: Vec<Vec<(usize, Span)>> = vec![Vec::new(); records.len()];
    let mut cx = Cx {
        types,
        records: scope,
        themes,
        constructed: Vec::new(),
    };
    for (index, decl) in records.iter().enumerate() {
        for (field, slot) in decl.fields.iter().zip(&slots[index]) {
            let Some(default) = &field.default else {
                continue;
            };
            let declared = slot.map(|slot| cx.types.record(ids[index]).fields[slot].ty);
            let expected = declared.map_or(Expected::Poisoned, Expected::Type);
            let checked = check_expr(&mut cx, default, expected, &no_fields, diagnostics);
            for (constructed, _) in cx.constructed.drain(..) {
                if let Some(target) = local(constructed) {
                    default_edges[index].push((target, default.span));
                }
            }
            let (Some(slot), Some(declared)) = (*slot, declared) else {
                continue;
            };
            match coerce_checked(declared, checked) {
                Ok(lowered) => cx.types.record_mut(ids[index]).fields[slot].default = lowered,
                Err(found) => diagnostics.push(Diagnostic::coded(
                    "type.mismatch",
                    format!(
                        "type mismatch on record field `{}`: declared `{}`, default has type `{}`",
                        field.name,
                        cx.types.label(declared),
                        cx.types.label(found)
                    ),
                    field.span,
                )),
            }
        }
    }

    // A default that needs its own record's defaults could never be evaluated.
    let components = report_cycles(
        &default_edges,
        &ids,
        types,
        |name| format!("a default of record `{name}` constructs the record itself"),
        diagnostics,
    );
    for &index in components.iter().flatten() {
        types.push_default_order(ids[index]);
    }
    bound
}
