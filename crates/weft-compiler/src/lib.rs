use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

mod modules;
mod numeric;
pub use numeric::Number;
pub mod program;
pub use program::ExecutableProgram;
mod style;
pub use modules::{
    analyze_entry, analyze_entry_with_style_source, analyze_file, analyze_module, FileResolver,
    MemoryResolver, SourceResolver,
};
pub use style::{
    Border, PixelRange, ResolvedStyle, StyleLength, StyleProperty, StyleSource, StyleTable,
    StyleWeight, MAX_FONT_SIZE, MAX_LAYOUT_DIM,
};

use program::{
    Action, ActionId, Align, Assignment, BindingId, Component, ComponentId, Field, FieldId, NodeId,
    NodeLength, NodeStyle, StyleBinding, TemplatePart, TypedExpr, TypedExprKind, ViewNode,
};
use weft_syntax::{
    parse, BinOp, ComponentDecl, Diagnostic, Document, ElementNode, Expr, ExprKind, FieldDecl,
    FieldKind, Span, StringSegment, ViewBlockState,
};

/// Typed identifier for every built-in `.wf` UI element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltinElement {
    Column,
    Row,
    Text,
    Button,
}

impl BuiltinElement {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Column => "Column",
            Self::Row => "Row",
            Self::Text => "Text",
            Self::Button => "Button",
        }
    }
}

/// Complete static specification for a built-in `.wf` element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElementSpec {
    pub kind: BuiltinElement,
    pub name: &'static str,
    pub positional_range: (usize, usize),
    pub allowed_named: &'static [&'static str],
    pub allows_children: bool,
}

/// Single source of truth for all currently implemented `.wf` built-in elements.
/// Compiler validation, LSP completions, and the CLI runtime all derive from this table.
pub const BUILTIN_ELEMENTS: &[ElementSpec] = &[
    ElementSpec {
        kind: BuiltinElement::Column,
        name: "Column",
        positional_range: (0, 0),
        allowed_named: &["gap", "padding", "align", "width", "height"],
        allows_children: true,
    },
    ElementSpec {
        kind: BuiltinElement::Row,
        name: "Row",
        positional_range: (0, 0),
        allowed_named: &["gap", "padding", "align", "width", "height"],
        allows_children: true,
    },
    ElementSpec {
        kind: BuiltinElement::Text,
        name: "Text",
        positional_range: (1, 1),
        allowed_named: &["size", "weight"],
        allows_children: false,
    },
    ElementSpec {
        kind: BuiltinElement::Button,
        name: "Button",
        positional_range: (1, 1),
        allowed_named: &["on_click"],
        allows_children: false,
    },
];

/// Names of currently supported `.wf` built-in elements, derived from [`BUILTIN_ELEMENTS`].
pub const SUPPORTED_ELEMENTS: &[&str] = &[
    BUILTIN_ELEMENTS[0].name,
    BUILTIN_ELEMENTS[1].name,
    BUILTIN_ELEMENTS[2].name,
    BUILTIN_ELEMENTS[3].name,
];

/// Look up a built-in `.wf` element specification by tag name.
pub fn lookup_builtin_element(tag: &str) -> Option<&'static ElementSpec> {
    BUILTIN_ELEMENTS.iter().find(|spec| spec.name == tag)
}

pub const VALID_ALIGN_VALUES: &[&str] = &["start", "center", "end", "stretch"];
pub const VALID_WEIGHT_VALUES: &[&str] = &["regular", "medium", "bold"];

/// Static `.wf` primitive value types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueType {
    Int,
    Float,
    String,
    Bool,
}

impl ValueType {
    pub fn from_annotation(name: &str) -> Option<Self> {
        match name {
            "int" => Some(Self::Int),
            "float" => Some(Self::Float),
            "string" => Some(Self::String),
            "bool" => Some(Self::Bool),
            _ => None,
        }
    }

    pub fn is_numeric(self) -> bool {
        matches!(self, Self::Int | Self::Float)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Float => "float",
            Self::String => "string",
            Self::Bool => "bool",
        }
    }
}

/// Combined syntax + semantic analysis output shared by CLI and LSP.
#[derive(Debug, Clone)]
pub struct AnalysisOutput {
    pub document: Document,
    pub module: CompiledModule,
    pub diagnostics: Vec<Diagnostic>,
    /// Source text of every module loaded during analysis, keyed by root-relative path.
    pub sources: BTreeMap<Arc<Path>, Arc<str>>,
    /// Validated executable program, present if and only if the entire analyzed graph is
    /// error-free (and always `None` for [`analyze_module`]).
    pub program: Option<ExecutableProgram>,
}

/// Parse and semantically analyze a `.wf` source string.
pub fn analyze_source(src: &str) -> AnalysisOutput {
    if src.len() > modules::FILE_BYTES {
        let document = Document::default();
        return AnalysisOutput {
            module: compile(&document),
            document,
            diagnostics: vec![Diagnostic::coded(
                "module.limit",
                "module source byte limit exceeded",
                Span::new(0, src.len()),
            )],
            sources: BTreeMap::new(),
            program: None,
        };
    }
    let parsed = parse(src);
    let compiled = compile_document(&parsed.document, None);
    let mut diagnostics = parsed.diagnostics;
    diagnostics.extend(compiled.module.diagnostics.iter().cloned());
    let program = finalize_program(None, compiled.lowered, &mut diagnostics);
    AnalysisOutput {
        document: parsed.document,
        module: compiled.module,
        diagnostics,
        sources: BTreeMap::new(),
        program,
    }
}

/// Compiled reactive intermediate representation for a `.wf` file.
#[derive(Debug, Clone)]
pub struct CompiledModule {
    pub components: Vec<CompiledComponent>,
    pub visible_styles: StyleTable,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone)]
pub struct CompiledField {
    pub kind: FieldKind,
    /// Resolved static type, or `None` when type inference failed due to diagnostics.
    pub ty: Option<ValueType>,
}

#[derive(Debug, Clone)]
pub struct CompiledComponent {
    pub name: String,
    pub reactive_fields: BTreeMap<String, CompiledField>,
    /// Derived field -> reactive dependencies it reads.
    pub derived_deps: BTreeMap<String, Vec<String>>,
    /// Derived fields in dependency-first topological order.
    pub derived_order: Vec<String>,
    /// View bindings: (element tag + path) -> reactive dependencies it reads.
    pub view_bindings: Vec<ViewBinding>,
    /// One flattened style per view node in AST preorder (including unbound nodes).
    pub node_styles: Vec<ResolvedStyle>,
}

#[derive(Debug, Clone)]
pub struct ViewBinding {
    pub node_path: String,
    pub tag: String,
    pub dependencies: Vec<String>,
}

pub fn compile(document: &Document) -> CompiledModule {
    compile_document(document, None).module
}

pub(crate) struct LoweringError {
    pub(crate) message: String,
    pub(crate) span: Span,
}

impl LoweringError {
    pub(crate) fn new(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span,
        }
    }
}

pub(crate) struct CompileResult {
    pub(crate) module: CompiledModule,
    pub(crate) lowered: Result<Vec<Component>, LoweringError>,
}

fn record_lowering_error(slot: &mut Option<LoweringError>, message: impl Into<String>, span: Span) {
    if slot.is_none() {
        *slot = Some(LoweringError::new(message, span));
    }
}

pub(crate) fn finalize_program(
    entry_file: Option<Arc<Path>>,
    lowered: Result<Vec<Component>, LoweringError>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<ExecutableProgram> {
    if !diagnostics.is_empty() {
        return None;
    }
    match lowered {
        Ok(components) => Some(ExecutableProgram::new(entry_file, components)),
        Err(err) => {
            let mut diag = Diagnostic::coded("internal.lowering", err.message, err.span);
            diag.file = entry_file;
            diagnostics.push(diag);
            None
        }
    }
}

fn compile_document(document: &Document, file: Option<&Arc<Path>>) -> CompileResult {
    let diagnostics = document
        .imports
        .iter()
        .map(|import| {
            Diagnostic::coded(
                "module.resolver",
                "import requires a module source resolver",
                import.span,
            )
        })
        .collect();
    compile_with_imports(document, StyleTable::new(), diagnostics, None, file)
}

fn compile_with_imports(
    document: &Document,
    imports: StyleTable,
    mut diagnostics: Vec<Diagnostic>,
    trace: Option<&mut style::StyleTrace>,
    file: Option<&Arc<Path>>,
) -> CompileResult {
    let visible_styles = style::resolve_definitions(document, imports, &mut diagnostics, trace);
    let mut seen_components = BTreeSet::new();
    let mut components = Vec::new();
    let mut lowered_components = Vec::new();
    let mut lowering_error: Option<LoweringError> = None;

    for comp in &document.components {
        if !seen_components.insert(comp.name.clone()) {
            diagnostics.push(Diagnostic::coded(
                "name.duplicate",
                format!("duplicate component `{}`", comp.name),
                comp.span,
            ));
            record_lowering_error(
                &mut lowering_error,
                format!("duplicate component `{}` during lowering", comp.name),
                comp.span,
            );
            continue;
        }
        let comp_id = ComponentId::new(components.len());
        let (compiled_comp, lowered_comp) =
            compile_component(comp_id, comp, file, &visible_styles, &mut diagnostics);
        components.push(compiled_comp);
        match lowered_comp {
            Ok(component) => lowered_components.push(component),
            Err(err) => record_lowering_error(&mut lowering_error, err.message, err.span),
        }
    }

    let lowered = match lowering_error {
        Some(err) => Err(err),
        None => Ok(lowered_components),
    };

    CompileResult {
        module: CompiledModule {
            components,
            visible_styles,
            diagnostics,
        },
        lowered,
    }
}

#[derive(Debug, Clone)]
struct PendingField {
    id: FieldId,
    kind: FieldKind,
    ty: Option<ValueType>,
}

struct FieldDraft {
    id: FieldId,
    name: String,
    kind: FieldKind,
    ty: Option<ValueType>,
    init: Option<TypedExpr>,
    has_init_ast: bool,
    span: Span,
}

struct CheckedExpr {
    ty: Option<ValueType>,
    expr: Option<TypedExpr>,
}

struct ViewLowering {
    actions: Vec<Action>,
    bindings: Vec<StyleBinding>,
    nodes: Vec<ViewNode>,
    error: Option<LoweringError>,
}

impl ViewLowering {
    fn new(error: Option<LoweringError>) -> Self {
        Self {
            actions: Vec::new(),
            bindings: Vec::new(),
            nodes: Vec::new(),
            error,
        }
    }

    fn fail(&mut self, message: impl Into<String>, span: Span) {
        record_lowering_error(&mut self.error, message, span);
    }
}

fn compile_component(
    comp_id: ComponentId,
    comp: &ComponentDecl,
    file: Option<&Arc<Path>>,
    styles: &StyleTable,
    diagnostics: &mut Vec<Diagnostic>,
) -> (CompiledComponent, Result<Component, LoweringError>) {
    let mut scope: BTreeMap<String, PendingField> = BTreeMap::new();
    let mut declared_so_far: BTreeMap<String, PendingField> = BTreeMap::new();
    let mut derived_fields: Vec<&FieldDecl> = Vec::new();
    let mut derived_by_name: BTreeMap<String, (FieldId, &FieldDecl)> = BTreeMap::new();
    let mut field_drafts: Vec<FieldDraft> = Vec::new();
    let mut init_order: Vec<FieldId> = Vec::new();
    let mut lowering_error: Option<LoweringError> = None;

    // Pass 1: validate field uniqueness, type annotations, and prop/state initializers in source order.
    for field in &comp.fields {
        if scope.contains_key(&field.name) {
            diagnostics.push(Diagnostic::coded(
                "name.duplicate",
                format!("duplicate field `{}` in component", field.name),
                field.span,
            ));
            record_lowering_error(
                &mut lowering_error,
                format!("duplicate field `{}` during lowering", field.name),
                field.span,
            );
            continue;
        }

        let field_id = FieldId::new(field_drafts.len());

        let annotated_ty = match &field.ty {
            Some(name) => match ValueType::from_annotation(name) {
                Some(ty) => Some(ty),
                None => {
                    diagnostics.push(Diagnostic::coded(
                        "type.unknown",
                        format!(
                            "unknown type `{name}` on field `{}` (expected int, float, string, or bool)",
                            field.name
                        ),
                        field.span,
                    ));
                    None
                }
            },
            None => None,
        };

        if matches!(field.kind, FieldKind::Prop | FieldKind::State) {
            init_order.push(field_id);
            let checked_init = field
                .init
                .as_ref()
                .map(|expr| check_expr(expr, &declared_so_far, diagnostics));

            let (resolved_ty, lowered_init) = match (annotated_ty, checked_init) {
                (Some(ann), Some(checked)) => match coerce_checked(ann, checked) {
                    Ok(expr) => (Some(ann), expr),
                    Err(inf) => {
                        diagnostics.push(Diagnostic::coded(
                            "type.mismatch",
                            format!(
                                "type mismatch on field `{}`: declared `{}`, initializer has type `{}`",
                                field.name,
                                ann.label(),
                                inf.label()
                            ),
                            field.span,
                        ));
                        (Some(ann), None)
                    }
                },
                (Some(ann), None) => (Some(ann), None),
                (None, Some(checked)) => (checked.ty, checked.expr),
                (None, None) => {
                    if field.ty.is_none() && field.init.is_none() {
                        diagnostics.push(Diagnostic::coded(
                            "field.initializer",
                            format!(
                                "field `{}` requires a type annotation or initializer",
                                field.name
                            ),
                            field.span,
                        ));
                    }
                    (None, None)
                }
            };

            let pending = PendingField {
                id: field_id,
                kind: field.kind,
                ty: resolved_ty,
            };
            scope.insert(field.name.clone(), pending.clone());
            declared_so_far.insert(field.name.clone(), pending);
            field_drafts.push(FieldDraft {
                id: field_id,
                name: field.name.clone(),
                kind: field.kind,
                ty: resolved_ty,
                init: lowered_init,
                has_init_ast: field.init.is_some(),
                span: field.span,
            });
        } else {
            // Do NOT invent a provisional Int type for unannotated derived fields.
            scope.insert(
                field.name.clone(),
                PendingField {
                    id: field_id,
                    kind: FieldKind::Derived,
                    ty: annotated_ty,
                },
            );
            field_drafts.push(FieldDraft {
                id: field_id,
                name: field.name.clone(),
                kind: FieldKind::Derived,
                ty: annotated_ty,
                init: None,
                has_init_ast: field.init.is_some(),
                span: field.span,
            });
            derived_fields.push(field);
            derived_by_name.insert(field.name.clone(), (field_id, field));
        }
    }

    // Pass 2: extract derived dependency graph and detect cycles BEFORE type inference.
    let mut derived_deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for field in &derived_fields {
        let mut refs = Vec::new();
        if let Some(init) = &field.init {
            init.collect_identifiers(&mut refs);
        } else {
            diagnostics.push(Diagnostic::coded(
                "field.initializer",
                format!(
                    "derived field `{}` must have an initializer expression",
                    field.name
                ),
                field.span,
            ));
        }
        derived_deps.insert(field.name.clone(), filter_scope_deps(&refs, &scope));
    }

    let (topo_order, cyclic_nodes) =
        analyze_derived_graph(&derived_fields, &derived_deps, diagnostics);
    if !cyclic_nodes.is_empty() {
        record_lowering_error(
            &mut lowering_error,
            format!(
                "cyclic derived fields in component `{}` during lowering",
                comp.name
            ),
            comp.span,
        );
    }

    // Pass 3: type-check derived fields strictly in dependency topological order
    // (dependencies are inferred before dependents so forward-declared derived fields are accurately typed).
    // Cyclic derived fields still have their initializer expressions name-checked so independent
    // undefined identifiers are not hidden behind cycle diagnostics.
    for name in &topo_order {
        let Some(&(field_id, field)) = derived_by_name.get(name) else {
            continue;
        };
        let Some(init) = &field.init else {
            continue;
        };

        let checked = check_expr(init, &scope, diagnostics);
        let is_cyclic = cyclic_nodes.contains(name.as_str());
        let annotated_ty = field.ty.as_deref().and_then(ValueType::from_annotation);

        match annotated_ty {
            Some(ann) => match coerce_checked(ann, checked) {
                Ok(expr) => {
                    if !is_cyclic {
                        if let Some(draft) = field_drafts.get_mut(field_id.index()) {
                            draft.init = expr;
                        } else {
                            record_lowering_error(
                                &mut lowering_error,
                                format!("missing field draft for derived field `{}`", field.name),
                                field.span,
                            );
                        }
                    }
                }
                Err(inf) => {
                    diagnostics.push(Diagnostic::coded(
                        "type.mismatch",
                        format!(
                            "type mismatch on derived field `{}`: declared `{}`, expression has type `{}`",
                            field.name,
                            ann.label(),
                            inf.label()
                        ),
                        field.span,
                    ));
                }
            },
            None => {
                if !is_cyclic {
                    if let Some(inf) = checked.ty {
                        if let Some(entry) = scope.get_mut(&field.name) {
                            entry.ty = Some(inf);
                        }
                        if let Some(draft) = field_drafts.get_mut(field_id.index()) {
                            draft.ty = Some(inf);
                            draft.init = checked.expr;
                        } else {
                            record_lowering_error(
                                &mut lowering_error,
                                format!("missing field draft for derived field `{}`", field.name),
                                field.span,
                            );
                        }
                    }
                }
            }
        }
    }

    // Pass 4: validate view tree elements (per-element positional args, named args, and children)
    // and collect reactive bindings alongside lowered view IR nodes.
    let mut view_bindings = Vec::new();
    let mut node_styles = Vec::new();
    let mut view_lowering = ViewLowering::new(lowering_error);
    let mut view_roots = Vec::with_capacity(comp.view.len());
    for (idx, node) in comp.view.iter().enumerate() {
        if let Some(root_id) = validate_and_collect_view(
            node,
            &format!("view[{idx}]"),
            &scope,
            &mut view_bindings,
            styles,
            &mut node_styles,
            &mut view_lowering,
            diagnostics,
        ) {
            view_roots.push(root_id);
        }
    }

    match comp.view_state {
        ViewBlockState::Missing => {
            diagnostics.push(Diagnostic::coded(
                "view.missing",
                format!("component `{}` has no `view` block", comp.name),
                Span::new(comp.span.start, comp.span.end),
            ));
            view_lowering.fail(
                format!(
                    "component `{}` has no `view` block during lowering",
                    comp.name
                ),
                comp.span,
            );
        }
        ViewBlockState::Present if comp.view.is_empty() => {
            diagnostics.push(Diagnostic::coded(
                "view.empty",
                format!("component `{}` has an empty `view` block", comp.name),
                Span::new(comp.span.start, comp.span.end),
            ));
            view_lowering.fail(
                format!(
                    "component `{}` has an empty `view` block during lowering",
                    comp.name
                ),
                comp.span,
            );
        }
        ViewBlockState::Malformed => {
            view_lowering.fail(
                format!(
                    "component `{}` has a malformed `view` block during lowering",
                    comp.name
                ),
                comp.span,
            );
        }
        ViewBlockState::Present => {
            if view_roots.len() != comp.view.len() {
                view_lowering.fail(
                    format!(
                        "component `{}` failed to lower one or more view roots",
                        comp.name
                    ),
                    comp.span,
                );
            }
        }
    }

    let mut derived_order_ids = Vec::with_capacity(topo_order.len());
    for name in &topo_order {
        if let Some(entry) = scope.get(name) {
            derived_order_ids.push(entry.id);
        } else {
            view_lowering.fail(
                format!("derived field `{name}` missing from scope during lowering"),
                comp.span,
            );
        }
    }

    let mut lowered_fields = Vec::with_capacity(field_drafts.len());
    for draft in field_drafts {
        let Some(ty) = draft.ty else {
            view_lowering.fail(
                format!("field `{}` has unresolved type during lowering", draft.name),
                draft.span,
            );
            continue;
        };
        if draft.has_init_ast && draft.init.is_none() {
            view_lowering.fail(
                format!("failed to lower initializer for field `{}`", draft.name),
                draft.span,
            );
            continue;
        }
        if draft.kind == FieldKind::Derived && draft.init.is_none() {
            view_lowering.fail(
                format!(
                    "derived field `{}` has no lowered initializer during lowering",
                    draft.name
                ),
                draft.span,
            );
            continue;
        }
        let mut dep_ids = Vec::new();
        if draft.kind == FieldKind::Derived {
            if let Some(names) = derived_deps.get(&draft.name) {
                dep_ids.reserve(names.len());
                for dep_name in names {
                    if let Some(dep_entry) = scope.get(dep_name) {
                        dep_ids.push(dep_entry.id);
                    } else {
                        view_lowering.fail(
                            format!(
                                "derived dependency `{dep_name}` of `{}` missing from scope",
                                draft.name
                            ),
                            draft.span,
                        );
                    }
                }
            }
        }
        lowered_fields.push(Field::new(
            draft.id, draft.name, draft.kind, ty, draft.init, dep_ids, draft.span,
        ));
    }

    let lowered_component = match view_lowering.error {
        Some(err) => Err(err),
        None => Ok(Component::new(
            comp_id,
            comp.name.clone(),
            file.cloned(),
            comp.span,
            lowered_fields,
            init_order,
            derived_order_ids,
            view_lowering.actions,
            view_lowering.bindings,
            view_lowering.nodes,
            view_roots,
        )),
    };

    let reactive_fields = scope
        .into_iter()
        .map(|(k, v)| {
            (
                k,
                CompiledField {
                    kind: v.kind,
                    ty: v.ty,
                },
            )
        })
        .collect();

    (
        CompiledComponent {
            name: comp.name.clone(),
            reactive_fields,
            derived_deps,
            derived_order: topo_order,
            view_bindings,
            node_styles,
        },
        lowered_component,
    )
}

/// Single implementation of assignability and implicit int-to-float coercion.
/// Returns `Err(value_ty)` when `value_ty` is not assignable to `target`, or
/// `Ok(expr)` with an explicit [`TypedExprKind::IntToFloat`] node wrapping the
/// complete expression whenever `target == Float && value_ty == Int`.
fn coerce_checked(target: ValueType, checked: CheckedExpr) -> Result<Option<TypedExpr>, ValueType> {
    let Some(value_ty) = checked.ty else {
        return Ok(None);
    };
    if target == value_ty {
        Ok(checked.expr)
    } else if target == ValueType::Float && value_ty == ValueType::Int {
        Ok(checked.expr.map(|expr| {
            let span = expr.span();
            TypedExpr::new(
                ValueType::Float,
                span,
                TypedExprKind::IntToFloat(Box::new(expr)),
            )
        }))
    } else {
        Err(value_ty)
    }
}

fn check_expr(
    expr: &Expr,
    scope: &BTreeMap<String, PendingField>,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    match &expr.kind {
        ExprKind::Int(v) => CheckedExpr {
            ty: Some(ValueType::Int),
            expr: Some(TypedExpr::new(
                ValueType::Int,
                expr.span,
                TypedExprKind::Int(*v),
            )),
        },
        ExprKind::Float(v) => CheckedExpr {
            ty: Some(ValueType::Float),
            expr: Some(TypedExpr::new(
                ValueType::Float,
                expr.span,
                TypedExprKind::Float(*v),
            )),
        },
        ExprKind::Bool(v) => CheckedExpr {
            ty: Some(ValueType::Bool),
            expr: Some(TypedExpr::new(
                ValueType::Bool,
                expr.span,
                TypedExprKind::Bool(*v),
            )),
        },
        ExprKind::Error => CheckedExpr {
            ty: None,
            expr: None,
        },
        ExprKind::String(lit) => {
            let mut has_interpolation = false;
            let mut all_resolved = true;
            let mut parts: Vec<TemplatePart> = Vec::new();
            for seg in lit.segments() {
                match seg {
                    StringSegment::Literal(text) => {
                        if let Some(TemplatePart::Literal(prev)) = parts.last_mut() {
                            prev.push_str(text);
                        } else if !text.is_empty() {
                            parts.push(TemplatePart::Literal(text.to_string()));
                        }
                    }
                    StringSegment::Interpolation { name, span } => {
                        has_interpolation = true;
                        match scope.get(name) {
                            Some(field) => {
                                parts.push(TemplatePart::Field {
                                    field: field.id,
                                    span,
                                });
                            }
                            None => {
                                diagnostics.push(Diagnostic::coded(
                                    "name.undefined",
                                    format!(
                                        "undefined identifier `{name}` in string interpolation"
                                    ),
                                    span,
                                ));
                                all_resolved = false;
                            }
                        }
                    }
                }
            }
            let typed = if !all_resolved {
                None
            } else if has_interpolation {
                Some(TypedExpr::new(
                    ValueType::String,
                    expr.span,
                    TypedExprKind::Template(parts),
                ))
            } else {
                Some(TypedExpr::new(
                    ValueType::String,
                    expr.span,
                    TypedExprKind::String(lit.value.clone()),
                ))
            };
            CheckedExpr {
                ty: Some(ValueType::String),
                expr: typed,
            }
        }
        ExprKind::Ident(name) => match scope.get(name) {
            Some(field) => CheckedExpr {
                ty: field.ty,
                expr: field
                    .ty
                    .map(|ty| TypedExpr::new(ty, expr.span, TypedExprKind::FieldRead(field.id))),
            },
            None => {
                diagnostics.push(Diagnostic::coded(
                    "name.undefined",
                    format!("undefined identifier `{name}`"),
                    expr.span,
                ));
                CheckedExpr {
                    ty: None,
                    expr: None,
                }
            }
        },
        ExprKind::Binary { op, lhs, rhs } => {
            let l = check_expr(lhs, scope, diagnostics);
            let r = check_expr(rhs, scope, diagnostics);
            match (l.ty, r.ty) {
                (Some(lt), Some(rt)) => {
                    if lt.is_numeric() && rt.is_numeric() {
                        if matches!(op, BinOp::Div)
                            && matches!(rhs.kind, ExprKind::Int(0) | ExprKind::Float(0.0))
                        {
                            diagnostics.push(Diagnostic::coded(
                                "number.division_by_zero",
                                "division by zero",
                                expr.span,
                            ));
                        }
                        let result_ty = if lt == ValueType::Float || rt == ValueType::Float {
                            ValueType::Float
                        } else {
                            ValueType::Int
                        };
                        let typed = match (l.expr, r.expr) {
                            (Some(lhs_ir), Some(rhs_ir)) => Some(TypedExpr::new(
                                result_ty,
                                expr.span,
                                TypedExprKind::Binary {
                                    op: *op,
                                    lhs: Box::new(lhs_ir),
                                    rhs: Box::new(rhs_ir),
                                },
                            )),
                            _ => None,
                        };
                        CheckedExpr {
                            ty: Some(result_ty),
                            expr: typed,
                        }
                    } else {
                        diagnostics.push(Diagnostic::coded(
                            "type.mismatch",
                            format!(
                                "binary operator `{op:?}` requires numeric operands, found `{}` and `{}`",
                                lt.label(),
                                rt.label()
                            ),
                            expr.span,
                        ));
                        CheckedExpr {
                            ty: None,
                            expr: None,
                        }
                    }
                }
                _ => CheckedExpr {
                    ty: None,
                    expr: None,
                },
            }
        }
        ExprKind::ActionBlock(_) => {
            diagnostics.push(Diagnostic::coded(
                "action.context",
                "action block is only valid in event handlers such as `on_click`",
                expr.span,
            ));
            CheckedExpr {
                ty: None,
                expr: None,
            }
        }
    }
}

/// Iterative Tarjan's SCC over derived fields: returns fields in dependency-first
/// topological order and identifies every member of every cycle (including overlapping
/// multi-node cycles and self-loops) without recursing on the native call stack.
fn analyze_derived_graph<'a>(
    derived_fields: &[&'a FieldDecl],
    derived_deps: &'a BTreeMap<String, Vec<String>>,
    diagnostics: &mut Vec<Diagnostic>,
) -> (Vec<String>, BTreeSet<&'a str>) {
    let spans: BTreeMap<&str, Span> = derived_fields
        .iter()
        .map(|f| (f.name.as_str(), f.span))
        .collect();

    let mut next_index = 0usize;
    let mut indices: BTreeMap<&str, usize> = BTreeMap::new();
    let mut lowlink: BTreeMap<&str, usize> = BTreeMap::new();
    let mut on_stack: BTreeSet<&str> = BTreeSet::new();
    let mut tarjan_stack: Vec<&str> = Vec::new();
    let mut order: Vec<String> = Vec::new();
    let mut cyclic: BTreeSet<&str> = BTreeSet::new();

    struct Frame<'a> {
        node: &'a str,
        neighbors: Vec<&'a str>,
        next_neighbor: usize,
    }

    let collect_derived_neighbors = |node: &str| -> Vec<&'a str> {
        derived_deps
            .get(node)
            .map(|list| {
                list.iter()
                    .filter_map(|w| spans.get_key_value(w.as_str()).map(|(&k, _)| k))
                    .collect()
            })
            .unwrap_or_default()
    };

    for field in derived_fields {
        let start = field.name.as_str();
        if indices.contains_key(start) {
            continue;
        }

        let mut dfs: Vec<Frame<'a>> = Vec::new();
        indices.insert(start, next_index);
        lowlink.insert(start, next_index);
        next_index += 1;
        tarjan_stack.push(start);
        on_stack.insert(start);
        dfs.push(Frame {
            node: start,
            neighbors: collect_derived_neighbors(start),
            next_neighbor: 0,
        });

        while let Some(frame) = dfs.last_mut() {
            let v = frame.node;
            if frame.next_neighbor < frame.neighbors.len() {
                let w = frame.neighbors[frame.next_neighbor];
                frame.next_neighbor += 1;

                if !indices.contains_key(w) {
                    indices.insert(w, next_index);
                    lowlink.insert(w, next_index);
                    next_index += 1;
                    tarjan_stack.push(w);
                    on_stack.insert(w);
                    dfs.push(Frame {
                        node: w,
                        neighbors: collect_derived_neighbors(w),
                        next_neighbor: 0,
                    });
                } else if on_stack.contains(w) {
                    let iw = indices[w];
                    let lv = lowlink[v];
                    lowlink.insert(v, lv.min(iw));
                }
            } else {
                let finished = dfs.pop().expect("frame present").node;
                if let Some(parent) = dfs.last() {
                    let lf = lowlink[finished];
                    let lp = lowlink[parent.node];
                    lowlink.insert(parent.node, lp.min(lf));
                }

                if lowlink[finished] == indices[finished] {
                    let mut component = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        on_stack.remove(w);
                        component.push(w);
                        if w == finished {
                            break;
                        }
                    }
                    let is_cycle = component.len() > 1
                        || derived_deps
                            .get(finished)
                            .is_some_and(|list| list.iter().any(|d| d == finished));
                    if is_cycle {
                        for &member in &component {
                            if cyclic.insert(member) {
                                let span = spans.get(member).copied().unwrap_or_default();
                                diagnostics.push(Diagnostic::coded(
                                    "reactive.cycle",
                                    format!(
                                        "circular dependency detected involving derived field `{member}`"
                                    ),
                                    span,
                                ));
                            }
                        }
                    }
                    for member in component {
                        order.push(member.to_string());
                    }
                }
            }
        }
    }

    (order, cyclic)
}

#[allow(clippy::too_many_arguments)]
fn validate_and_collect_view(
    node: &ElementNode,
    path: &str,
    scope: &BTreeMap<String, PendingField>,
    out: &mut Vec<ViewBinding>,
    styles: &StyleTable,
    node_styles: &mut Vec<ResolvedStyle>,
    lowering: &mut ViewLowering,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<NodeId> {
    let spec = lookup_builtin_element(&node.tag);
    if let Some(spec) = &spec {
        let count = node.positional_args.len();
        let (min_pos, max_pos) = spec.positional_range;
        if count < min_pos || count > max_pos {
            diagnostics.push(Diagnostic::coded(
                "element.arity",
                format!(
                    "element `{}` expects between {min_pos} and {max_pos} positional argument(s), found {count}",
                    node.tag
                ),
                node.span,
            ));
            lowering.fail(
                format!("invalid positional arity on element `{}`", node.tag),
                node.span,
            );
        }
        if !spec.allows_children && !node.children.is_empty() {
            diagnostics.push(Diagnostic::coded(
                "element.children",
                format!("element `{}` does not accept child elements", node.tag),
                node.span,
            ));
            lowering.fail(
                format!("unexpected children on element `{}`", node.tag),
                node.span,
            );
        }
    } else {
        diagnostics.push(Diagnostic::coded(
            "element.unknown",
            format!(
                "unknown or unsupported element `{}` (supported: {})",
                node.tag,
                SUPPORTED_ELEMENTS.join(", ")
            ),
            node.span,
        ));
        lowering.fail(
            format!("unknown element `{}` during lowering", node.tag),
            node.span,
        );
    }

    let mut refs = Vec::new();
    let mut label: Option<TypedExpr> = None;
    let expects_label = matches!(
        spec.map(|s| s.kind),
        Some(BuiltinElement::Text | BuiltinElement::Button)
    );
    for (pos_idx, arg) in node.positional_args.iter().enumerate() {
        let checked = check_expr(arg, scope, diagnostics);
        arg.collect_identifiers(&mut refs);
        if pos_idx == 0 && expects_label {
            if let Some(expr) = checked.expr {
                label = Some(expr);
            } else {
                lowering.fail(
                    format!("failed to lower label expression on `{}`", node.tag),
                    arg.span,
                );
            }
        }
    }
    if expects_label && label.is_none() {
        lowering.fail(
            format!("element `{}` is missing a lowered label", node.tag),
            node.span,
        );
    }

    let mut seen_named = BTreeSet::new();
    let style = style::element_style(node, spec.map(|s| s.kind), styles, diagnostics);
    node_styles.push(style);
    let mut align: Option<Align> = None;
    let mut gap: Option<TypedExpr> = None;
    let mut on_click: Option<ActionId> = None;
    let mut surviving_bindings: BTreeMap<usize, BindingId> = BTreeMap::new();
    let mut node_bindings: Vec<BindingId> = Vec::new();
    for (index, arg) in node.named_args.iter().enumerate() {
        if !seen_named.insert(arg.name.as_str()) {
            diagnostics.push(Diagnostic::coded(
                "argument.duplicate",
                format!("duplicate argument `{}`", arg.name),
                arg.span,
            ));
            lowering.fail(
                format!("duplicate argument `{}` during lowering", arg.name),
                arg.span,
            );
        }

        let mut supported_on_element = true;
        if let Some(spec) = &spec {
            if !spec.allowed_named.contains(&arg.name.as_str()) {
                diagnostics.push(Diagnostic::coded(
                    "argument.unsupported",
                    format!(
                        "argument `{}` is not supported on element `{}` (allowed: {})",
                        arg.name,
                        node.tag,
                        spec.allowed_named.join(", ")
                    ),
                    arg.span,
                ));
                supported_on_element = false;
                lowering.fail(
                    format!(
                        "unsupported argument `{}` on `{}` during lowering",
                        arg.name, node.tag
                    ),
                    arg.span,
                );
            }
        }

        match arg.name.as_str() {
            "align" => {
                if supported_on_element {
                    if let Some(val) = check_enum_arg(
                        &arg.name,
                        &arg.value,
                        VALID_ALIGN_VALUES,
                        scope,
                        arg.span,
                        diagnostics,
                    ) {
                        if let Some(parsed) = Align::from_name(val) {
                            align = Some(parsed);
                        } else {
                            lowering.fail(
                                format!("unrecognized `align` value `{val}` during lowering"),
                                arg.value.span,
                            );
                        }
                    } else {
                        lowering.fail("failed to lower `align` argument", arg.span);
                    }
                } else if !matches!(arg.value.kind, ExprKind::Ident(_)) {
                    check_expr(&arg.value, scope, diagnostics);
                }
            }
            "weight" => {
                if supported_on_element {
                    if check_enum_arg(
                        &arg.name,
                        &arg.value,
                        VALID_WEIGHT_VALUES,
                        scope,
                        arg.span,
                        diagnostics,
                    )
                    .is_none()
                    {
                        lowering.fail("failed to lower `weight` argument", arg.span);
                    }
                } else if !matches!(arg.value.kind, ExprKind::Ident(_)) {
                    check_expr(&arg.value, scope, diagnostics);
                }
            }
            "gap" | "padding" | "width" | "height" | "size" => {
                let checked = check_expr(&arg.value, scope, diagnostics);
                if let Some(ty) = checked.ty {
                    if supported_on_element && !ty.is_numeric() {
                        diagnostics.push(Diagnostic::coded(
                            "type.mismatch",
                            format!(
                                "argument `{}` expects a number, found `{}`",
                                arg.name,
                                ty.label()
                            ),
                            arg.span,
                        ));
                        lowering.fail(
                            format!("non-numeric argument `{}` during lowering", arg.name),
                            arg.span,
                        );
                    }
                } else {
                    lowering.fail(
                        format!("failed to type-check argument `{}`", arg.name),
                        arg.span,
                    );
                }
                if arg.name == "gap" {
                    arg.value.collect_identifiers(&mut refs);
                    if supported_on_element {
                        if let Some(expr) = checked.expr {
                            gap = Some(expr);
                        } else {
                            lowering.fail("failed to lower `gap` expression", arg.span);
                        }
                    }
                } else if [
                    style.padding_x,
                    style.padding_y,
                    style.width,
                    style.height,
                    style.size,
                ]
                .contains(&Some(StyleLength::Argument(index)))
                {
                    arg.value.collect_identifiers(&mut refs);
                    if let Some(expr) = checked.expr {
                        let binding_id = BindingId::new(lowering.bindings.len());
                        lowering.bindings.push(StyleBinding::new(
                            binding_id,
                            arg.name.clone(),
                            index,
                            expr,
                            arg.span,
                        ));
                        surviving_bindings.insert(index, binding_id);
                        node_bindings.push(binding_id);
                    } else {
                        lowering.fail(
                            format!("failed to lower surviving style argument `{}`", arg.name),
                            arg.span,
                        );
                    }
                }
            }
            "on_click" => {
                let lowered_assignments = validate_action(&arg.value, scope, arg.span, diagnostics);
                if supported_on_element {
                    if let Some(assignments) = lowered_assignments {
                        let action_id = ActionId::new(lowering.actions.len());
                        lowering
                            .actions
                            .push(Action::new(action_id, assignments, arg.value.span));
                        on_click = Some(action_id);
                    } else {
                        lowering.fail("failed to lower `on_click` action", arg.span);
                    }
                }
            }
            other => {
                if supported_on_element {
                    diagnostics.push(Diagnostic::coded(
                        "argument.unknown",
                        format!("unknown argument `{other}`"),
                        arg.span,
                    ));
                    lowering.fail(
                        format!("unknown argument `{other}` during lowering"),
                        arg.span,
                    );
                }
                check_expr(&arg.value, scope, diagnostics);
            }
        }
    }

    let deps = filter_scope_deps(&refs, scope);
    if !deps.is_empty() {
        out.push(ViewBinding {
            node_path: path.to_string(),
            tag: node.tag.clone(),
            dependencies: deps,
        });
    }

    let map_length = |slot: Option<StyleLength>,
                      lowering: &mut ViewLowering|
     -> Option<NodeLength> {
        match slot {
            None => None,
            Some(StyleLength::Px(px)) => Some(NodeLength::Px(px)),
            Some(StyleLength::Argument(orig_index)) => match surviving_bindings.get(&orig_index) {
                Some(&binding_id) => Some(NodeLength::Binding(binding_id)),
                None => {
                    lowering.fail(
                        format!(
                            "surviving style argument index {orig_index} on `{}` has no lowered binding",
                            node.tag
                        ),
                        node.span,
                    );
                    None
                }
            },
        }
    };
    let node_style = NodeStyle::new(
        map_length(style.padding_x, lowering),
        map_length(style.padding_y, lowering),
        map_length(style.width, lowering),
        map_length(style.height, lowering),
        style.bg,
        style.hover_bg,
        style.radius,
        style.border,
        map_length(style.size, lowering),
        style.weight,
        style.color,
    );

    let node_id = spec.map(|spec| {
        let id = NodeId::new(lowering.nodes.len());
        lowering.nodes.push(ViewNode::new(
            id,
            spec.kind,
            path.to_string(),
            node.span,
            node_style,
            align,
            gap,
            label,
            on_click,
            Vec::new(),
            node_bindings,
        ));
        id
    });

    let mut child_ids = Vec::with_capacity(node.children.len());
    for (idx, child) in node.children.iter().enumerate() {
        if let Some(child_id) = validate_and_collect_view(
            child,
            &format!("{path}.{idx}"),
            scope,
            out,
            styles,
            node_styles,
            lowering,
            diagnostics,
        ) {
            child_ids.push(child_id);
        }
    }

    if let Some(id) = node_id {
        if child_ids.len() != node.children.len() {
            lowering.fail(
                format!("failed to lower child node of `{}`", node.tag),
                node.span,
            );
        } else if let Some(slot) = lowering.nodes.get_mut(id.index()) {
            slot.set_children(child_ids);
        } else {
            lowering.fail(
                format!("missing view node slot for `{}` during lowering", node.tag),
                node.span,
            );
        }
    }

    node_id
}

fn check_enum_arg<'a>(
    arg_name: &str,
    expr: &'a Expr,
    allowed: &[&str],
    scope: &BTreeMap<String, PendingField>,
    arg_span: Span,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<&'a str> {
    match &expr.kind {
        ExprKind::Ident(val) if allowed.contains(&val.as_str()) => Some(val.as_str()),
        ExprKind::Ident(val) => {
            diagnostics.push(Diagnostic::coded(
                "argument.enum",
                format!(
                    "invalid value `{val}` for `{arg_name}` (allowed: {})",
                    allowed.join(", ")
                ),
                expr.span,
            ));
            None
        }
        ExprKind::Error => None,
        _ => {
            diagnostics.push(Diagnostic::coded(
                "argument.enum",
                format!(
                    "argument `{arg_name}` expects one of: {}",
                    allowed.join(", ")
                ),
                arg_span,
            ));
            check_expr(expr, scope, diagnostics);
            None
        }
    }
}

fn validate_action(
    expr: &Expr,
    scope: &BTreeMap<String, PendingField>,
    arg_span: Span,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<Vec<Assignment>> {
    match &expr.kind {
        ExprKind::ActionBlock(stmts) => {
            let mut assignments = Vec::with_capacity(stmts.len());
            let mut all_lowered = true;
            for stmt in stmts {
                let checked = check_expr(&stmt.value, scope, diagnostics);
                match scope.get(&stmt.target) {
                    None => {
                        diagnostics.push(Diagnostic::coded(
                            "name.undefined",
                            format!("cannot assign to undefined field `{}`", stmt.target),
                            stmt.target_span,
                        ));
                        all_lowered = false;
                    }
                    Some(field) if field.kind != FieldKind::State => {
                        diagnostics.push(Diagnostic::coded(
                            "action.immutable",
                            format!(
                                "cannot mutate {:?} field `{}`; only `state` fields can be assigned",
                                field.kind, stmt.target
                            ),
                            stmt.target_span,
                        ));
                        all_lowered = false;
                    }
                    Some(field) => {
                        if let Some(target_ty) = field.ty {
                            match coerce_checked(target_ty, checked) {
                                Ok(Some(value)) => {
                                    assignments.push(Assignment::new(
                                        field.id,
                                        stmt.target_span,
                                        value,
                                        stmt.span,
                                    ));
                                }
                                Ok(None) => {
                                    all_lowered = false;
                                }
                                Err(rhs_ty) => {
                                    diagnostics.push(Diagnostic::coded(
                                        "type.mismatch",
                                        format!(
                                            "cannot assign `{}` value to `state {}: {}`",
                                            rhs_ty.label(),
                                            stmt.target,
                                            target_ty.label()
                                        ),
                                        stmt.span,
                                    ));
                                    all_lowered = false;
                                }
                            }
                        } else {
                            all_lowered = false;
                        }
                    }
                }
            }
            all_lowered.then_some(assignments)
        }
        ExprKind::Error => None,
        _ => {
            diagnostics.push(Diagnostic::coded(
                "action.context",
                "`on_click` expects an action block such as `{ count = count + 1 }`",
                arg_span,
            ));
            check_expr(expr, scope, diagnostics);
            None
        }
    }
}

fn filter_scope_deps(refs: &[String], scope: &BTreeMap<String, PendingField>) -> Vec<String> {
    let mut unique = BTreeSet::new();
    for name in refs {
        if scope.contains_key(name) {
            unique.insert(name.clone());
        }
    }
    unique.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_fine_grained_reactive_bindings() {
        let src = r#"
            component Counter {
                state count: int = 0
                derived doubled: int = count * 2

                view {
                    Column(gap: 8, align: center) {
                        Text("Count: {count}", size: 16, weight: bold)
                        Text("Doubled: {doubled}")
                        Button("+1", on_click: { count = count + 1 })
                    }
                }
            }
        "#;

        let out = analyze_source(src);
        assert!(
            out.diagnostics.is_empty(),
            "diagnostics: {:?}",
            out.diagnostics
        );
        assert_eq!(out.module.components.len(), 1);

        let comp = &out.module.components[0];
        assert_eq!(
            comp.derived_deps.get("doubled").map(Vec::as_slice),
            Some(&["count".to_string()][..])
        );
        assert_eq!(comp.view_bindings.len(), 2);
        assert_eq!(comp.view_bindings[0].dependencies, vec!["count"]);
        assert_eq!(comp.view_bindings[1].dependencies, vec!["doubled"]);
    }

    #[test]
    fn rejects_type_mismatch_cycles_unknown_idents_and_derived_mutation() {
        let src = r#"
            component Broken {
                state n: int = "wrong"
                derived a: int = b + 1
                derived b: int = a + 1
                view {
                    Text(unknown)
                    Button("mutate", on_click: { a = 7 })
                }
            }
        "#;

        let out = analyze_source(src);
        let messages: Vec<&str> = out.diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert!(
            messages
                .iter()
                .any(|m| m.contains("type mismatch on field `n`")),
            "expected type mismatch diagnostic, got: {messages:?}"
        );
        assert!(
            messages.iter().any(|m| m.contains("circular dependency")),
            "expected cycle diagnostic, got: {messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m.contains("undefined identifier `unknown`")),
            "expected undefined identifier diagnostic, got: {messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m.contains("cannot mutate Derived field `a`")),
            "expected derived mutation diagnostic, got: {messages:?}"
        );
    }

    #[test]
    fn catches_forward_derived_type_error_in_dependency_order() {
        let src = r#"
            component ForwardDerived {
                derived n = s + 1
                derived s = "x"
                view {
                    Text("{s}")
                }
            }
        "#;
        let out = analyze_source(src);
        let messages: Vec<&str> = out.diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert!(
            messages
                .iter()
                .any(|m| m.contains("requires numeric operands") && m.contains("string")),
            "expected numeric operand error for `s + 1`, got: {messages:?}"
        );
    }

    #[test]
    fn validates_per_element_args_and_children() {
        let src = r#"
            component BadText {
                view {
                    Text("A", "B", gap: 8) {
                        Button("OK")
                    }
                }
            }
        "#;
        let out = analyze_source(src);
        let messages: Vec<&str> = out.diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert!(
            messages.iter().any(|m| m.contains("positional argument")),
            "expected positional arg count error, got: {messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m.contains("argument `gap` is not supported on element `Text`")),
            "expected unsupported named arg error, got: {messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m.contains("does not accept child elements")),
            "expected child elements error, got: {messages:?}"
        );
    }

    #[test]
    fn rejects_unknown_element_and_invalid_enum_arg() {
        let src = r#"
            component BadView {
                view {
                    Column(align: middle) {
                        FancyWidget("hi")
                    }
                }
            }
        "#;
        let out = analyze_source(src);
        let messages: Vec<&str> = out.diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert!(messages
            .iter()
            .any(|m| m.contains("invalid value `middle`")));
        assert!(messages
            .iter()
            .any(|m| m.contains("unknown or unsupported element `FancyWidget`")));
    }

    #[test]
    fn distinguishes_missing_view_block_from_empty_view_block() {
        let missing = analyze_source("component NoView { state x: int = 0 }");
        assert!(missing
            .diagnostics
            .iter()
            .any(|d| d.message.contains("has no `view` block")));

        let empty = analyze_source("component EmptyView { view {} }");
        assert!(empty
            .diagnostics
            .iter()
            .any(|d| d.message.contains("has an empty `view` block")));
        assert!(!empty
            .diagnostics
            .iter()
            .any(|d| d.message.contains("has no `view` block")));

        let malformed = analyze_source("component MalformedView { view }");
        assert!(malformed
            .diagnostics
            .iter()
            .any(|d| d.message.contains("expected '{'")));
        assert!(!malformed
            .diagnostics
            .iter()
            .any(|d| d.message.contains("empty `view` block")));
        assert!(!malformed
            .diagnostics
            .iter()
            .any(|d| d.message.contains("has no `view` block")));

        let unclosed = analyze_source("component UnclosedView { view {");
        assert!(unclosed
            .diagnostics
            .iter()
            .any(|d| d.message.contains("expected '}'")));
        assert!(!unclosed
            .diagnostics
            .iter()
            .any(|d| d.message.contains("empty `view` block")));
        assert!(!unclosed
            .diagnostics
            .iter()
            .any(|d| d.message.contains("has no `view` block")));

        let broken_body = analyze_source("component BrokenBodyView { view { 123 } }");
        assert!(broken_body
            .diagnostics
            .iter()
            .any(|d| d.message.contains("expected element name")));
        assert!(!broken_body
            .diagnostics
            .iter()
            .any(|d| d.message.contains("empty `view` block")));
        assert!(!broken_body
            .diagnostics
            .iter()
            .any(|d| d.message.contains("has no `view` block")));

        let lex_err_view = analyze_source("component LexErrView { view { @ } }");
        assert_eq!(
            lex_err_view.document.components[0].view_state,
            weft_syntax::ViewBlockState::Malformed
        );
        assert!(lex_err_view
            .diagnostics
            .iter()
            .any(|d| d.message.contains("unexpected character '@'")));
        assert!(!lex_err_view
            .diagnostics
            .iter()
            .any(|d| d.message.contains("empty `view` block")));

        let nested_err_view = analyze_source("component NestedErrView { view { Column { 123 } } }");
        assert_eq!(
            nested_err_view.document.components[0].view_state,
            weft_syntax::ViewBlockState::Malformed
        );
        assert_eq!(nested_err_view.document.components[0].view.len(), 1);
        assert_eq!(nested_err_view.document.components[0].view[0].tag, "Column");
        assert!(nested_err_view
            .diagnostics
            .iter()
            .any(|d| d.message.contains("expected element name")));
        assert!(!nested_err_view
            .diagnostics
            .iter()
            .any(|d| d.message.contains("empty `view` block")));
    }

    #[test]
    fn tarjan_scc_reports_all_members_of_overlapping_cycles() {
        let src = r#"
            component OverlapCycle {
                derived a = b + c
                derived b = a
                derived c = b
                view { Text("ok") }
            }
        "#;
        let out = analyze_source(src);
        let messages: Vec<&str> = out.diagnostics.iter().map(|d| d.message.as_str()).collect();
        for name in ["`a`", "`b`", "`c`"] {
            assert!(
                messages
                    .iter()
                    .any(|m| m.contains("circular dependency") && m.contains(name)),
                "expected cycle diagnostic for {name}, got: {messages:?}"
            );
        }
    }

    #[test]
    fn reports_independent_name_errors_in_cyclic_derived_and_invalid_assignments() {
        let src = r#"
            component Errors {
                derived a = a + missing
                view {
                    Button("Go", on_click: { unknown_target = unknown_rhs })
                }
            }
        "#;
        let out = analyze_source(src);
        let messages: Vec<&str> = out.diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert!(messages
            .iter()
            .any(|m| m.contains("circular dependency") && m.contains("`a`")));
        assert!(messages
            .iter()
            .any(|m| m.contains("undefined identifier `missing`")));
        assert!(messages
            .iter()
            .any(|m| m.contains("cannot assign to undefined field `unknown_target`")));
        assert!(messages
            .iter()
            .any(|m| m.contains("undefined identifier `unknown_rhs`")));
        // `a` must not have a fabricated `int` type
        assert_eq!(out.module.components[0].reactive_fields["a"].ty, None);
    }

    #[test]
    fn iterative_tarjan_handles_long_forward_declared_derived_chain() {
        let mut src = String::from("component DeepChain {\n");
        let n = 1500usize;
        for i in 0..n {
            src.push_str(&format!("    derived d{i} = d{}\n", i + 1));
        }
        src.push_str(&format!("    state d{n}: int = 1\n"));
        src.push_str("    view { Text(\"{d0}\") }\n}\n");

        let out = analyze_source(&src);
        assert!(
            out.diagnostics.is_empty(),
            "unexpected diagnostics: {:?}",
            out.diagnostics
        );
        assert_eq!(out.module.components[0].derived_order.len(), n);
        assert_eq!(
            out.module.components[0].derived_order[0],
            format!("d{}", n - 1)
        );
        assert_eq!(out.module.components[0].derived_order[n - 1], "d0");
        assert_eq!(
            out.module.components[0].reactive_fields["d0"].ty,
            Some(ValueType::Int)
        );
    }

    #[test]
    fn builtin_element_registry_is_consistent_and_minimal_instances_validate() {
        assert_eq!(BUILTIN_ELEMENTS.len(), SUPPORTED_ELEMENTS.len());
        for (spec, &name) in BUILTIN_ELEMENTS.iter().zip(SUPPORTED_ELEMENTS.iter()) {
            assert_eq!(spec.name, name);
            assert_eq!(lookup_builtin_element(name), Some(spec));

            let instance = match spec.kind {
                BuiltinElement::Column => "Column {}".to_string(),
                BuiltinElement::Row => "Row {}".to_string(),
                BuiltinElement::Text => "Text(\"hi\")".to_string(),
                BuiltinElement::Button => "Button(\"ok\")".to_string(),
            };
            let src = format!("component C {{ view {{ {instance} }} }}");
            let out = analyze_source(&src);
            assert!(
                out.diagnostics.is_empty(),
                "minimal instance for {} failed: {:?}",
                spec.name,
                out.diagnostics
            );
        }
        assert!(lookup_builtin_element("UnknownWidget").is_none());
    }

    #[test]
    fn reports_independent_diagnostics_on_unsupported_args_cyclic_types_and_bad_on_click() {
        let src = r#"
            component MultiDiag {
                derived a: int = "value={a}"
                view {
                    Column(align: center) {
                        Text("x", width: missing_w + 1, align: missing_align + 1, weight: bold)
                        Button("go", on_click: missing_cb + 1)
                    }
                }
            }
        "#;
        let out = analyze_source(src);
        let msgs: Vec<&str> = out.diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert!(msgs
            .iter()
            .any(|m| m.contains("circular dependency") && m.contains("`a`")));
        assert!(msgs
            .iter()
            .any(|m| m.contains("type mismatch on derived field `a`")));
        assert!(msgs
            .iter()
            .any(|m| m.contains("argument `width` is not supported on element `Text`")));
        assert!(msgs
            .iter()
            .any(|m| m.contains("undefined identifier `missing_w`")));
        assert!(msgs
            .iter()
            .any(|m| m.contains("argument `align` is not supported on element `Text`")));
        assert!(msgs
            .iter()
            .any(|m| m.contains("undefined identifier `missing_align`")));
        assert!(msgs.iter().any(|m| m.contains("expects an action block")));
        assert!(msgs
            .iter()
            .any(|m| m.contains("undefined identifier `missing_cb`")));
        // Valid enum literals (`align: center`, `weight: bold`) produce no false diagnostics
        assert!(!msgs
            .iter()
            .any(|m| m.contains("center") || m.contains("bold")));
    }

    #[test]
    fn interpolation_diagnostics_scale_linearly_not_quadratically() {
        let make_src = |k: usize| {
            let mut body = String::new();
            for _ in 0..k {
                body.push_str("{miss} ");
            }
            format!("component S {{ view {{ Text(\"{body}\") }} }}")
        };
        let d20 = analyze_source(&make_src(20)).diagnostics;
        let d40 = analyze_source(&make_src(40)).diagnostics;
        let bytes20: usize = d20.iter().map(|d| d.message.len()).sum();
        let bytes40: usize = d40.iter().map(|d| d.message.len()).sum();
        assert_eq!(d20.len(), 20);
        assert_eq!(d40.len(), 40);
        // Doubling k doubles total diagnostic bytes (strictly linear, not 4x quadratic)
        assert_eq!(bytes40, bytes20 * 2);
    }

    #[test]
    fn align_enum_matches_valid_align_values_table() {
        assert_eq!(VALID_ALIGN_VALUES.len(), 4);
        for &name in VALID_ALIGN_VALUES {
            let align = Align::from_name(name).expect("valid align name");
            assert_eq!(align.label(), name);
            assert_eq!(align.to_string(), name);
        }
        assert!(Align::from_name("middle").is_none());
    }

    #[test]
    fn internal_lowering_failure_preserves_validation_invariant_without_panicking() {
        let entry: Arc<Path> = Arc::from(Path::new("app.wf"));
        let mut diagnostics = Vec::new();
        let err = LoweringError::new("simulated unlowerable construct `Demo`", Span::new(4, 10));
        let program = finalize_program(Some(Arc::clone(&entry)), Err(err), &mut diagnostics);
        assert!(program.is_none());
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "internal.lowering");
        assert_eq!(diagnostics[0].span, Span::new(4, 10));
        assert_eq!(diagnostics[0].file.as_deref(), Some(Path::new("app.wf")));
        assert!(!diagnostics[0].message.is_empty());
        assert_eq!(program.is_some(), diagnostics.is_empty());

        // When diagnostics are already non-empty, lowering errors do not append `internal.lowering`.
        let mut existing = vec![Diagnostic::coded(
            "name.undefined",
            "missing",
            Span::new(0, 1),
        )];
        let program2 = finalize_program(
            None,
            Err(LoweringError::new("ignored", Span::new(0, 1))),
            &mut existing,
        );
        assert!(program2.is_none());
        assert_eq!(existing.len(), 1);
        assert_eq!(existing[0].code, "name.undefined");
        assert_eq!(program2.is_some(), existing.is_empty());
    }
}
