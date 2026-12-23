use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

mod data;
mod modules;
mod numeric;
mod records;
mod theme;
mod types;
use numeric::is_literal_zero;
pub use numeric::Number;
pub mod program;
pub use program::ExecutableProgram;
mod style;
pub use modules::{
    analyze_entry, analyze_entry_with_style_sources, analyze_file, analyze_module, FileResolver,
    MemoryResolver, SourceResolver,
};
pub use style::{
    Border, PixelRange, ResolvedStyle, StyleBranchSelection, StyleColor, StyleFill, StyleGradient,
    StyleGradientKind, StyleLength, StyleNumber, StyleProperty, StyleShadow, StyleSource,
    StyleSources, StyleTable, StyleWeight, MAX_FONT_SIZE, MAX_GRADIENT_COLORS, MAX_LAYOUT_DIM,
};
pub use theme::{
    ThemeToken, ThemeTokenKind, ThemeTokenSpec, ThemeTokenValue, ThemeValues, THEME_TOKENS,
};
pub use types::{
    ActionTypeId, ListTypeId, OptionTypeId, RecordDef, RecordField, RecordId, TypeTable, ValueType,
    MAX_TYPE_DEPTH,
};

use program::{
    compare_op_symbol, logic_op_symbol, Action, ActionId, ActionParam, ActionStmt, Align,
    Assignment, BindingId, CallViewNode, Component, ComponentId, Context, ContextId,
    ElementViewNode, Field, FieldId, ForViewNode, IfBranch as IrIfBranch, IfViewNode, Invocation,
    LoopVar, LoopVarId, NodeId, NodeLength, NodeStyle, OutletViewNode, ParamId, PropArg,
    PropArgValue, Provide, SlotContent, StyleBinding, StyleBranch, StyleLayer, TemplatePart, Theme,
    ThemeId, ThemeMember, TypedExpr, TypedExprKind, ViewNode, ViewNodeKind,
};
use theme::{check_token_ranges, lower_themes, ThemeRangeRecord, TokenRangeRef};
use weft_syntax::{
    parse, ActionBlock, ActionStmt as AstActionStmt, BinOp, CallStmt, CompareOp, ComponentDecl,
    Diagnostic, Document, ElementNode, Expr, ExprKind, FieldDecl, FieldKind, ForNode, HookKind,
    IfNode, Node, SlotNodeKind, Span, StringSegment, UnaryOp, ViewBlockState,
};

/// Typed identifier for every built-in `.wf` UI element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltinElement {
    Column,
    Row,
    Text,
    Button,
    TextInput,
    ScrollView,
}

impl BuiltinElement {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Column => "Column",
            Self::Row => "Row",
            Self::Text => "Text",
            Self::Button => "Button",
            Self::TextInput => "TextInput",
            Self::ScrollView => "ScrollView",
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
    ElementSpec {
        kind: BuiltinElement::TextInput,
        name: "TextInput",
        positional_range: (0, 1),
        allowed_named: &["bind", "on_change", "on_submit", "placeholder"],
        allows_children: false,
    },
    ElementSpec {
        kind: BuiltinElement::ScrollView,
        name: "ScrollView",
        positional_range: (0, 0),
        allowed_named: &["gap", "padding", "align", "width", "height"],
        allows_children: true,
    },
];

/// Names of currently supported `.wf` built-in elements, derived from [`BUILTIN_ELEMENTS`].
pub const SUPPORTED_ELEMENTS: &[&str] = &[
    BUILTIN_ELEMENTS[0].name,
    BUILTIN_ELEMENTS[1].name,
    BUILTIN_ELEMENTS[2].name,
    BUILTIN_ELEMENTS[3].name,
    BUILTIN_ELEMENTS[4].name,
    BUILTIN_ELEMENTS[5].name,
];

/// Look up a built-in `.wf` element specification by tag name.
pub fn lookup_builtin_element(tag: &str) -> Option<&'static ElementSpec> {
    BUILTIN_ELEMENTS.iter().find(|spec| spec.name == tag)
}

/// Built-in element names and `slot` cannot name a component (RFC 0007).
pub(crate) fn is_reserved_component_name(name: &str) -> bool {
    name == "slot" || lookup_builtin_element(name).is_some()
}

pub const VALID_ALIGN_VALUES: &[&str] = &["start", "center", "end", "stretch"];
pub const VALID_WEIGHT_VALUES: &[&str] = &["regular", "medium", "bold"];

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
    let mut types = TypeTable::default();
    let mut contexts = Vec::new();
    let mut themes = Vec::new();
    let compiled = compile_document(
        &parsed.document,
        None,
        &mut types,
        &mut contexts,
        &mut themes,
    );
    let mut diagnostics = parsed.diagnostics;
    diagnostics.extend(compiled.module.diagnostics.iter().cloned());
    let program = finalize_program(None, compiled.lowered, &mut diagnostics).map(|p| {
        p.with_types(types)
            .with_contexts(contexts)
            .with_themes(themes)
            .with_source_visible_themes(compiled.visible_themes)
    });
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
    compile_document(
        document,
        None,
        &mut TypeTable::default(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .module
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

/// Resolved signature of one `prop` field on a component.
#[derive(Debug, Clone)]
pub(crate) struct PropSignature {
    pub(crate) id: FieldId,
    pub(crate) name: String,
    pub(crate) ty: Option<ValueType>,
    pub(crate) has_init: bool,
}

/// Resolved signature of a component (its graph-wide provisional id, props and declared outlets),
/// available before any view in the module or importing modules is checked.
#[derive(Debug, Clone)]
pub(crate) struct ComponentSignature {
    pub(crate) id: ComponentId,
    pub(crate) name: String,
    pub(crate) props: Vec<PropSignature>,
    pub(crate) has_default_outlet: bool,
    pub(crate) named_outlets: BTreeSet<String>,
}

/// Component names visible in one module: its imports and its own declarations. A name bound to
/// `None` was imported across the back edge of a module import cycle, so calls to it stay silent
/// and add no cycle edge.
pub(crate) type ComponentScope = BTreeMap<Arc<str>, Option<Arc<ComponentSignature>>>;

/// Resolved metadata of one file-level `context` declaration, shared across importing modules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ContextInfo {
    pub(crate) id: ContextId,
    pub(crate) ty: Option<ValueType>,
}

/// Context names visible in one module: its imports and its own declarations. A name bound to
/// `None` was imported across the back edge of a module import cycle, so `provide` and `inject`
/// stay silent.
pub(crate) type ContextScope = BTreeMap<Arc<str>, Option<ContextInfo>>;

/// Theme names visible in one module: its imports and its own declarations. A name bound to
/// `None` was imported across the back edge of a module import cycle, so references stay silent.
pub(crate) type ThemeScope = BTreeMap<Arc<str>, Option<ThemeId>>;

pub(crate) struct CompileResult {
    pub(crate) module: CompiledModule,
    pub(crate) lowered: Result<Vec<Component>, LoweringError>,
    /// Records declared by this module and bound in its namespace, with their visibility.
    pub(crate) records: Vec<(Arc<str>, RecordId, bool)>,
    /// Contexts declared by this module and bound in its namespace, for its export table.
    pub(crate) contexts: Vec<(Arc<str>, ContextInfo)>,
    /// Themes declared by this module and bound in its namespace, for its export table.
    pub(crate) themes: Vec<(Arc<str>, ThemeId)>,
    /// All themes visible in this module (imported and declared), keyed by bare name.
    pub(crate) visible_themes: BTreeMap<Arc<str>, ThemeId>,
    /// Components declared by this module and bound in its namespace, for its export table.
    pub(crate) components: Vec<(Arc<str>, Arc<ComponentSignature>)>,
}

/// Record names visible in one module: its imports and its own declarations. A name bound to
/// `None` is poisoned by an earlier error, so uses of it stay silent.
pub(crate) type RecordScope = BTreeMap<Arc<str>, Option<RecordId>>;

/// Shared state of the checkers: the analysis-wide type table and the visible record/theme names.
pub(crate) struct Cx<'a> {
    pub(crate) types: &'a mut TypeTable,
    pub(crate) records: &'a RecordScope,
    pub(crate) themes: &'a ThemeScope,
    /// Record constructions seen since the last drain, which the default-recursion check turns
    /// into dependency edges.
    pub(crate) constructed: Vec<(RecordId, Span)>,
}

/// Fields of the component being checked, by name. Record field defaults are checked with an
/// empty scope.
pub(crate) type Scope = BTreeMap<String, PendingField>;

/// What a position expects of the expression in it. Only a list literal reads it: the
/// literal takes its element type from the expected type instead of inferring it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Expected {
    /// No expected type: a list literal infers its element type from its elements.
    Infer,
    /// The position expects this type.
    Type(ValueType),
    /// The position has an expected type that failed to resolve. A list literal there has an
    /// unknown type and reports nothing itself, so the earlier error does not cascade.
    Poisoned,
}

impl Expected {
    /// Expected type of a position whose type, when known, is `ty`.
    fn resolved(ty: Option<ValueType>) -> Self {
        ty.map_or(Self::Poisoned, Self::Type)
    }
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

fn compile_document(
    document: &Document,
    file: Option<&Arc<Path>>,
    types: &mut TypeTable,
    lowered_contexts: &mut Vec<Context>,
    lowered_themes: &mut Vec<Theme>,
) -> CompileResult {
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
    let mut next_context_id = 0usize;
    let mut next_theme_id = 0usize;
    let mut next_component_id = 0usize;
    let mut range_records = Vec::new();
    let mut token_refs = Vec::new();
    let mut result = compile_with_imports(
        document,
        StyleTable::new(),
        RecordScope::new(),
        ComponentScope::new(),
        ContextScope::new(),
        ThemeScope::new(),
        diagnostics,
        None,
        file,
        types,
        lowered_contexts,
        &mut next_context_id,
        lowered_themes,
        &mut next_theme_id,
        &mut range_records,
        &mut token_refs,
        &mut next_component_id,
    );
    check_token_ranges(&range_records, &token_refs, &mut result.module.diagnostics);
    result
}

#[allow(clippy::too_many_arguments)]
fn lower_contexts(
    document: &Document,
    file: Option<&Arc<Path>>,
    cx: &mut Cx<'_>,
    context_scope: &mut ContextScope,
    lowered_contexts: &mut Vec<Context>,
    next_context_id: &mut usize,
    lowering_error: &mut Option<LoweringError>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<(Arc<str>, ContextInfo)> {
    let no_fields = Scope::new();
    let mut local_contexts = Vec::new();
    for decl in &document.contexts {
        let id = ContextId::new(*next_context_id);
        *next_context_id += 1;

        let resolved_ty = records::resolve_annotation(
            cx,
            &decl.ty,
            records::TypePosition::FieldOrContext,
            diagnostics,
        );
        let expected = Expected::resolved(resolved_ty);
        let mut default_ok = true;
        let lowered_default = match &decl.default {
            Some(default_expr) => {
                let checked = check_expr(cx, default_expr, expected, &no_fields, diagnostics);
                cx.constructed.clear();
                match resolved_ty {
                    Some(declared) => match coerce_checked(declared, checked) {
                        Ok(Some(expr)) => Some(expr),
                        Ok(None) => {
                            default_ok = false;
                            None
                        }
                        Err(found) => {
                            diagnostics.push(Diagnostic::coded(
                                "type.mismatch",
                                format!(
                                    "type mismatch on context `{}`: declared `{}`, default has type `{}`",
                                    decl.name,
                                    cx.types.label(declared),
                                    cx.types.label(found)
                                ),
                                decl.span,
                            ));
                            default_ok = false;
                            None
                        }
                    },
                    None => {
                        default_ok = false;
                        None
                    }
                }
            }
            None => {
                if let Some(declared) = resolved_ty {
                    if !cx.types.has_default(declared) {
                        diagnostics.push(Diagnostic::coded(
                            "field.initializer",
                            format!(
                                "context `{}` of type `{}` has no default value and needs a default expression",
                                decl.name,
                                cx.types.label(declared)
                            ),
                            decl.span,
                        ));
                        default_ok = false;
                    }
                }
                None
            }
        };

        let info = ContextInfo {
            id,
            ty: resolved_ty,
        };
        if !context_scope.contains_key(decl.name.as_str()) {
            let key: Arc<str> = Arc::from(decl.name.as_str());
            context_scope.insert(Arc::clone(&key), Some(info));
            local_contexts.push((key, info));
        }

        if let Some(ty) = resolved_ty {
            if default_ok {
                lowered_contexts.push(Context::new(
                    id,
                    decl.name.clone(),
                    file.cloned(),
                    decl.public,
                    ty,
                    lowered_default,
                    decl.span,
                ));
            } else {
                record_lowering_error(
                    lowering_error,
                    format!("failed to lower default for context `{}`", decl.name),
                    decl.span,
                );
            }
        } else {
            record_lowering_error(
                lowering_error,
                format!(
                    "context `{}` has unresolved type during lowering",
                    decl.name
                ),
                decl.span,
            );
        }
    }
    local_contexts
}

#[allow(clippy::too_many_arguments)]
fn compile_with_imports(
    document: &Document,
    imports: StyleTable,
    record_imports: RecordScope,
    component_imports: ComponentScope,
    context_imports: ContextScope,
    theme_imports: ThemeScope,
    mut diagnostics: Vec<Diagnostic>,
    trace: Option<&mut style::StyleTrace>,
    file: Option<&Arc<Path>>,
    types: &mut TypeTable,
    lowered_contexts: &mut Vec<Context>,
    next_context_id: &mut usize,
    lowered_themes: &mut Vec<Theme>,
    next_theme_id: &mut usize,
    range_records: &mut Vec<ThemeRangeRecord>,
    token_refs: &mut Vec<TokenRangeRef>,
    next_component_id: &mut usize,
) -> CompileResult {
    let imported_styles: Vec<Arc<str>> = imports.keys().cloned().collect();
    let visible_styles =
        style::resolve_definitions(document, imports, file, token_refs, &mut diagnostics, trace);
    records::check_namespace(
        document,
        &imported_styles,
        &record_imports,
        &component_imports,
        &context_imports,
        &theme_imports,
        &mut diagnostics,
    );
    let mut lowering_error: Option<LoweringError> = None;
    let mut theme_scope = theme_imports;
    let local_themes = lower_themes(
        document,
        file,
        &mut theme_scope,
        lowered_themes,
        range_records,
        next_theme_id,
        &mut lowering_error,
        &mut diagnostics,
    );
    let mut record_scope = record_imports;
    let local_records = records::lower_records(
        document,
        file,
        types,
        &mut record_scope,
        &theme_scope,
        &mut diagnostics,
    );
    let mut cx = Cx {
        types,
        records: &record_scope,
        themes: &theme_scope,
        constructed: Vec::new(),
    };
    let mut context_scope = context_imports;
    let local_contexts = lower_contexts(
        document,
        file,
        &mut cx,
        &mut context_scope,
        lowered_contexts,
        next_context_id,
        &mut lowering_error,
        &mut diagnostics,
    );
    let mut component_scope = component_imports;
    let mut local_components: Vec<(Arc<str>, Arc<ComponentSignature>)> = Vec::new();
    let mut seen_components = BTreeSet::new();
    let mut prepared_components: Vec<PreparedComponent<'_>> = Vec::new();
    let mut local_by_id: BTreeMap<ComponentId, usize> = BTreeMap::new();

    // Pass 1: prepare every local component's fields and signature before checking any view,
    // so declaration order within a file does not matter.
    for comp in &document.components {
        let reserved = is_reserved_component_name(&comp.name);
        if !reserved && !seen_components.insert(comp.name.clone()) {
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
        let comp_id = ComponentId::new(*next_component_id);
        *next_component_id += 1;
        let local_index = prepared_components.len();
        local_by_id.insert(comp_id, local_index);
        let prepared = prepare_component(comp_id, comp, &context_scope, &mut cx, &mut diagnostics);
        if !reserved && !component_scope.contains_key(comp.name.as_str()) {
            let key: Arc<str> = Arc::from(comp.name.as_str());
            component_scope.insert(Arc::clone(&key), Some(Arc::clone(&prepared.sig)));
            local_components.push((key, Arc::clone(&prepared.sig)));
        }
        prepared_components.push(prepared);
    }

    // Pass 2: validate and lower every component's view using the full component scope.
    let mut components = Vec::with_capacity(prepared_components.len());
    let mut lowered_components = Vec::with_capacity(prepared_components.len());
    let mut call_edges: Vec<Vec<(usize, Span)>> = vec![Vec::new(); prepared_components.len()];
    let local_decls: Vec<&ComponentDecl> = prepared_components.iter().map(|p| p.decl).collect();

    for (local_index, prepared) in prepared_components.into_iter().enumerate() {
        let (compiled_comp, lowered_comp) = finish_component(
            prepared,
            file,
            &visible_styles,
            &component_scope,
            &local_by_id,
            &mut call_edges[local_index],
            token_refs,
            &mut cx,
            &mut diagnostics,
        );
        components.push(compiled_comp);
        match lowered_comp {
            Ok(component) => lowered_components.push(component),
            Err(err) => record_lowering_error(&mut lowering_error, err.message, err.span),
        }
    }

    // Pass 3: report `component.cycle` once per local component participating in a call cycle.
    let sccs = records::dependency_components(&call_edges);
    for members in sccs {
        let is_cycle = members.len() > 1
            || (members.len() == 1
                && call_edges[members[0]]
                    .iter()
                    .any(|&(target, _)| target == members[0]));
        if is_cycle {
            for member in members {
                let decl = local_decls[member];
                diagnostics.push(Diagnostic::coded(
                    "component.cycle",
                    format!("component `{}` cannot transitively call itself", decl.name),
                    decl.name_span,
                ));
                record_lowering_error(
                    &mut lowering_error,
                    format!("cyclic component `{}` during lowering", decl.name),
                    decl.name_span,
                );
            }
        }
    }

    let lowered = match lowering_error {
        Some(err) => Err(err),
        None => Ok(lowered_components),
    };

    let visible_themes = theme_scope
        .into_iter()
        .filter_map(|(name, id)| id.map(|id| (name, id)))
        .collect();

    CompileResult {
        module: CompiledModule {
            components,
            visible_styles,
            diagnostics,
        },
        lowered,
        records: local_records,
        contexts: local_contexts,
        themes: local_themes,
        visible_themes,
        components: local_components,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScopeEntryKind {
    Field { id: FieldId, kind: FieldKind },
    Param { id: ParamId },
    LoopVar { id: LoopVarId },
}

#[derive(Debug, Clone)]
pub(crate) struct PendingField {
    pub(crate) kind: ScopeEntryKind,
    pub(crate) ty: Option<ValueType>,
}

struct FieldDraft {
    id: FieldId,
    name: String,
    kind: FieldKind,
    ty: Option<ValueType>,
    init: Option<TypedExpr>,
    has_init_ast: bool,
    context: Option<ContextId>,
    span: Span,
}

pub(crate) struct CheckedExpr {
    ty: Option<ValueType>,
    expr: Option<TypedExpr>,
}

impl CheckedExpr {
    /// An expression whose type is unknown because of an earlier error.
    pub(crate) const fn unknown() -> Self {
        Self {
            ty: None,
            expr: None,
        }
    }
}

fn type_mismatch(message: String, span: Span, diagnostics: &mut Vec<Diagnostic>) -> CheckedExpr {
    diagnostics.push(Diagnostic::coded("type.mismatch", message, span));
    CheckedExpr::unknown()
}

/// Operand types accepted by `==` and `!=`: two numbers in any mix, or two values of one
/// `string`, `bool`, record or list type. List types are invariant, so `list<int>` and
/// `list<float>` do not compare.
fn comparable_for_equality(lt: ValueType, rt: ValueType) -> bool {
    (lt.is_numeric() && rt.is_numeric()) || lt == rt
}

struct ViewLowering<'a> {
    actions: Vec<Action>,
    bindings: Vec<StyleBinding>,
    loop_vars: Vec<LoopVar>,
    nodes: Vec<ViewNode>,
    call_ordinals: BTreeMap<ComponentId, usize>,
    seen_default_outlet: bool,
    seen_named_outlets: BTreeSet<String>,
    file: Option<Arc<Path>>,
    token_refs: &'a mut Vec<TokenRangeRef>,
    error: Option<LoweringError>,
}

impl<'a> ViewLowering<'a> {
    fn new(
        error: Option<LoweringError>,
        file: Option<Arc<Path>>,
        token_refs: &'a mut Vec<TokenRangeRef>,
    ) -> Self {
        Self {
            actions: Vec::new(),
            bindings: Vec::new(),
            loop_vars: Vec::new(),
            nodes: Vec::new(),
            call_ordinals: BTreeMap::new(),
            seen_default_outlet: false,
            seen_named_outlets: BTreeSet::new(),
            file,
            token_refs,
            error,
        }
    }

    fn next_call_ordinal(&mut self, callee: ComponentId) -> usize {
        let slot = self.call_ordinals.entry(callee).or_insert(0);
        let ordinal = *slot;
        *slot += 1;
        ordinal
    }

    fn fail(&mut self, message: impl Into<String>, span: Span) {
        record_lowering_error(&mut self.error, message, span);
    }
}

/// Iteratively collect every slot outlet (`slot` and `slot(name)`) appearing anywhere in `nodes`,
/// including inside element children, slot content providers, `if` branches and `for` loop bodies.
/// Outlets inside `for` bodies still declare their slots to callers even though they report
/// `slot.context`.
fn collect_outlets(nodes: &[Node]) -> (bool, BTreeSet<String>) {
    let mut has_default = false;
    let mut named = BTreeSet::new();
    let mut stack: Vec<&Node> = nodes.iter().rev().collect();
    while let Some(node) = stack.pop() {
        match node {
            Node::Element(el) => stack.extend(el.children.iter().rev()),
            Node::Slot(slot) => match &slot.kind {
                SlotNodeKind::Outlet { name: None } => has_default = true,
                SlotNodeKind::Outlet {
                    name: Some((name, _)),
                } => {
                    named.insert(name.clone());
                }
                SlotNodeKind::Provider { children, .. } => {
                    stack.extend(children.iter().rev());
                }
            },
            Node::If(if_node) => {
                if let Some(else_children) = &if_node.else_children {
                    stack.extend(else_children.iter().rev());
                }
                for branch in if_node.branches.iter().rev() {
                    stack.extend(branch.children.iter().rev());
                }
            }
            Node::For(for_node) => stack.extend(for_node.children.iter().rev()),
        }
    }
    (has_default, named)
}

struct PreparedComponent<'a> {
    comp_id: ComponentId,
    decl: &'a ComponentDecl,
    scope: Scope,
    field_drafts: Vec<FieldDraft>,
    provides: Vec<Provide>,
    theme: Option<ThemeMember>,
    init_order: Vec<FieldId>,
    derived_deps: BTreeMap<String, Vec<String>>,
    topo_order: Vec<String>,
    lowering_error: Option<LoweringError>,
    sig: Arc<ComponentSignature>,
}

fn prepare_component<'a>(
    comp_id: ComponentId,
    comp: &'a ComponentDecl,
    contexts: &ContextScope,
    cx: &mut Cx<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> PreparedComponent<'a> {
    let mut scope = Scope::new();
    let mut declared_so_far = Scope::new();
    let mut derived_fields: Vec<&FieldDecl> = Vec::new();
    let mut derived_by_name: BTreeMap<String, (FieldId, &FieldDecl)> = BTreeMap::new();
    let mut field_drafts: Vec<FieldDraft> = Vec::new();
    let mut init_order: Vec<FieldId> = Vec::new();
    let mut annotations: BTreeMap<String, Expected> = BTreeMap::new();
    let mut lowering_error: Option<LoweringError> = None;

    // Pass 1: validate field uniqueness, type annotations, injected contexts, and prop/state
    // initializers in source order.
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

        if field.kind == FieldKind::Inject {
            let (context_id, resolved_ty) = match contexts.get(field.name.as_str()) {
                Some(&Some(info)) => {
                    if info.ty.is_none() {
                        record_lowering_error(
                            &mut lowering_error,
                            format!(
                                "injected context `{}` has unresolved type during lowering",
                                field.name
                            ),
                            field.span,
                        );
                    }
                    (Some(info.id), info.ty)
                }
                // Imported across the back edge of a module cycle: stay silent.
                Some(&None) => {
                    record_lowering_error(
                        &mut lowering_error,
                        format!(
                            "unresolved context `{}` across import cycle during lowering",
                            field.name
                        ),
                        field.span,
                    );
                    (None, None)
                }
                None => {
                    diagnostics.push(Diagnostic::coded(
                        "name.undefined",
                        format!("undefined context `{}`", field.name),
                        field.name_span,
                    ));
                    record_lowering_error(
                        &mut lowering_error,
                        format!("undefined context `{}` in inject", field.name),
                        field.name_span,
                    );
                    (None, None)
                }
            };
            scope.insert(
                field.name.clone(),
                PendingField {
                    kind: ScopeEntryKind::Field {
                        id: field_id,
                        kind: FieldKind::Inject,
                    },
                    ty: resolved_ty,
                },
            );
            field_drafts.push(FieldDraft {
                id: field_id,
                name: field.name.clone(),
                kind: FieldKind::Inject,
                ty: resolved_ty,
                init: None,
                has_init_ast: false,
                context: context_id,
                span: field.span,
            });
            continue;
        }

        let position = if field.kind == FieldKind::Prop {
            records::TypePosition::PropType
        } else {
            records::TypePosition::FieldOrContext
        };
        let (annotated_ty, expected) = match &field.ty {
            Some(ty) => {
                let resolved = records::resolve_annotation(cx, ty, position, diagnostics);
                (resolved, Expected::resolved(resolved))
            }
            None => (None, Expected::Infer),
        };
        annotations.insert(field.name.clone(), expected);

        if matches!(field.kind, FieldKind::Prop | FieldKind::State) {
            init_order.push(field_id);
            let callback_prop = matches!(annotated_ty, Some(ValueType::Action(_)));
            if let (true, Some(init)) = (callback_prop, &field.init) {
                // A callback prop has no initializer; the caller supplies the block.
                diagnostics.push(Diagnostic::coded(
                    "action.context",
                    format!("callback prop `{}` cannot have an initializer", field.name),
                    init.span,
                ));
            }
            let checked_init = field
                .init
                .as_ref()
                .filter(|_| !callback_prop)
                .map(|expr| check_expr(cx, expr, expected, &declared_so_far, diagnostics));

            let (resolved_ty, lowered_init) = match (annotated_ty, checked_init) {
                (Some(ann), Some(checked)) => match coerce_checked(ann, checked) {
                    Ok(expr) => (Some(ann), expr),
                    Err(inf) => {
                        diagnostics.push(Diagnostic::coded(
                            "type.mismatch",
                            format!(
                                "type mismatch on field `{}`: declared `{}`, initializer has type `{}`",
                                field.name,
                                cx.types.label(ann),
                                cx.types.label(inf)
                            ),
                            field.span,
                        ));
                        (Some(ann), None)
                    }
                },
                (Some(ann), None) => {
                    if field.kind == FieldKind::State && !cx.types.has_default(ann) {
                        diagnostics.push(Diagnostic::coded(
                            "field.initializer",
                            format!(
                                "state `{}` of type `{}` has no default value and needs an initializer",
                                field.name,
                                cx.types.label(ann)
                            ),
                            field.span,
                        ));
                    }
                    (Some(ann), None)
                }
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
                kind: ScopeEntryKind::Field {
                    id: field_id,
                    kind: field.kind,
                },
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
                context: None,
                span: field.span,
            });
        } else {
            // Do NOT invent a provisional Int type for unannotated derived fields.
            scope.insert(
                field.name.clone(),
                PendingField {
                    kind: ScopeEntryKind::Field {
                        id: field_id,
                        kind: FieldKind::Derived,
                    },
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
                context: None,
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

        let expected = annotations
            .get(&field.name)
            .copied()
            .unwrap_or(Expected::Infer);
        let annotated_ty = match expected {
            Expected::Type(ty) => Some(ty),
            Expected::Infer | Expected::Poisoned => None,
        };
        let checked = check_expr(cx, init, expected, &scope, diagnostics);
        let is_cyclic = cyclic_nodes.contains(name.as_str());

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
                            cx.types.label(ann),
                            cx.types.label(inf)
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

    // Pass 3.5: validate and lower `provide` members after all derived field types are resolved.
    let mut provides: Vec<Provide> = Vec::with_capacity(comp.provides.len());
    let mut seen_provides: BTreeSet<ContextId> = BTreeSet::new();
    for provide in &comp.provides {
        match contexts.get(provide.name.as_str()) {
            Some(&Some(info)) => {
                let is_duplicate = !seen_provides.insert(info.id);
                if is_duplicate {
                    diagnostics.push(Diagnostic::coded(
                        "name.duplicate",
                        format!(
                            "component `{}` already provides context `{}`",
                            comp.name, provide.name
                        ),
                        provide.name_span,
                    ));
                    record_lowering_error(
                        &mut lowering_error,
                        format!("duplicate provide of `{}` during lowering", provide.name),
                        provide.name_span,
                    );
                }
                let checked = check_expr(
                    cx,
                    &provide.value,
                    Expected::resolved(info.ty),
                    &scope,
                    diagnostics,
                );
                if let Some(expected_ty) = info.ty {
                    match coerce_checked(expected_ty, checked) {
                        Ok(Some(expr)) => {
                            if !is_duplicate {
                                provides.push(Provide::new(info.id, expr, provide.span));
                            }
                        }
                        Ok(None) => {
                            record_lowering_error(
                                &mut lowering_error,
                                format!(
                                    "failed to lower provide expression for `{}`",
                                    provide.name
                                ),
                                provide.span,
                            );
                        }
                        Err(found) => {
                            diagnostics.push(Diagnostic::coded(
                                "type.mismatch",
                                format!(
                                    "type mismatch on `provide {}`: context expects `{}`, expression has type `{}`",
                                    provide.name,
                                    cx.types.label(expected_ty),
                                    cx.types.label(found)
                                ),
                                provide.span,
                            ));
                            record_lowering_error(
                                &mut lowering_error,
                                format!("type mismatch on provide `{}`", provide.name),
                                provide.span,
                            );
                        }
                    }
                } else {
                    record_lowering_error(
                        &mut lowering_error,
                        format!("provided context `{}` has unresolved type", provide.name),
                        provide.span,
                    );
                }
            }
            // Imported across the back edge of a module cycle: stay silent.
            Some(&None) => {
                check_expr(cx, &provide.value, Expected::Poisoned, &scope, diagnostics);
                record_lowering_error(
                    &mut lowering_error,
                    format!(
                        "unresolved context `{}` across import cycle during lowering",
                        provide.name
                    ),
                    provide.span,
                );
            }
            None => {
                diagnostics.push(Diagnostic::coded(
                    "name.undefined",
                    format!("undefined context `{}`", provide.name),
                    provide.name_span,
                ));
                check_expr(cx, &provide.value, Expected::Infer, &scope, diagnostics);
                record_lowering_error(
                    &mut lowering_error,
                    format!("undefined context `{}` in provide", provide.name),
                    provide.name_span,
                );
            }
        }
    }

    // Pass 3.6: validate and lower `theme = expr` members after all derived field types are resolved.
    let mut lowered_theme: Option<ThemeMember> = None;
    let mut seen_theme = false;
    for member in &comp.themes {
        let is_duplicate = seen_theme;
        seen_theme = true;
        if is_duplicate {
            diagnostics.push(Diagnostic::coded(
                "name.duplicate",
                format!(
                    "component `{}` already declares a `theme` member",
                    comp.name
                ),
                member.span,
            ));
            record_lowering_error(
                &mut lowering_error,
                format!("duplicate `theme` member in component `{}`", comp.name),
                member.span,
            );
        }
        let checked = check_expr(
            cx,
            &member.value,
            Expected::Type(ValueType::Theme),
            &scope,
            diagnostics,
        );
        match coerce_checked(ValueType::Theme, checked) {
            Ok(Some(expr)) => {
                if !is_duplicate {
                    let mut deps = Vec::new();
                    collect_typed_expr_fields(&expr, &mut deps);
                    deps.sort_unstable();
                    deps.dedup();
                    lowered_theme = Some(ThemeMember::new(expr, deps, member.span));
                }
            }
            Ok(None) => {
                record_lowering_error(
                    &mut lowering_error,
                    format!(
                        "failed to lower `theme` member in component `{}`",
                        comp.name
                    ),
                    member.span,
                );
            }
            Err(found) => {
                diagnostics.push(Diagnostic::coded(
                    "type.mismatch",
                    format!(
                        "type mismatch on `theme` member: expects `theme`, expression has type `{}`",
                        cx.types.label(found)
                    ),
                    member.span,
                ));
                record_lowering_error(
                    &mut lowering_error,
                    format!(
                        "type mismatch on `theme` member in component `{}`",
                        comp.name
                    ),
                    member.span,
                );
            }
        }
    }

    let props = field_drafts
        .iter()
        .filter(|draft| draft.kind == FieldKind::Prop)
        .map(|draft| PropSignature {
            id: draft.id,
            name: draft.name.clone(),
            ty: draft.ty,
            has_init: draft.has_init_ast,
        })
        .collect();
    let (has_default_outlet, named_outlets) = collect_outlets(&comp.view);
    let sig = Arc::new(ComponentSignature {
        id: comp_id,
        name: comp.name.clone(),
        props,
        has_default_outlet,
        named_outlets,
    });

    PreparedComponent {
        comp_id,
        decl: comp,
        scope,
        field_drafts,
        provides,
        theme: lowered_theme,
        init_order,
        derived_deps,
        topo_order,
        lowering_error,
        sig,
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_component(
    prepared: PreparedComponent<'_>,
    file: Option<&Arc<Path>>,
    styles: &StyleTable,
    components: &ComponentScope,
    local_by_id: &BTreeMap<ComponentId, usize>,
    call_edges: &mut Vec<(usize, Span)>,
    token_refs: &mut Vec<TokenRangeRef>,
    cx: &mut Cx<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> (CompiledComponent, Result<Component, LoweringError>) {
    let PreparedComponent {
        comp_id,
        decl: comp,
        scope,
        field_drafts,
        provides,
        theme,
        init_order,
        derived_deps,
        topo_order,
        lowering_error,
        sig: _,
    } = prepared;

    // Pass 4: validate view tree nodes (elements, component invocations and slot nodes)
    // and collect reactive bindings alongside lowered view IR nodes.
    let mut view_bindings = Vec::new();
    let mut node_styles = Vec::new();
    let mut view_lowering = ViewLowering::new(lowering_error, file.cloned(), token_refs);
    let mut view_roots = Vec::with_capacity(comp.view.len());
    for (idx, node) in comp.view.iter().enumerate() {
        if let Some(root_id) = validate_and_collect_node(
            cx,
            node,
            &format!("view[{idx}]"),
            &scope,
            false,
            components,
            local_by_id,
            call_edges,
            &mut view_bindings,
            styles,
            &mut node_styles,
            &mut view_lowering,
            diagnostics,
        ) {
            view_roots.push(root_id);
        }
    }

    // Pass 4.5: validate and lower lifecycle hooks (`on_mount` and `on_unmount`).
    // Checked in source order; lowered action IDs follow all view actions with `on_mount` before
    // `on_unmount`.
    let mut lowered_mount: Option<(Vec<ActionParam>, Vec<ActionStmt>, Span, Span)> = None;
    let mut lowered_unmount: Option<(Vec<ActionParam>, Vec<ActionStmt>, Span, Span)> = None;
    let mut seen_mount = false;
    let mut seen_unmount = false;
    for hook in &comp.hooks {
        let (hook_name, seen_slot, lowered_slot) = match hook.kind {
            HookKind::Mount => ("on_mount", &mut seen_mount, &mut lowered_mount),
            HookKind::Unmount => ("on_unmount", &mut seen_unmount, &mut lowered_unmount),
        };
        let is_duplicate = *seen_slot;
        *seen_slot = true;
        if is_duplicate {
            diagnostics.push(Diagnostic::coded(
                "name.duplicate",
                format!("duplicate `{hook_name}` hook in component"),
                hook.keyword_span,
            ));
            view_lowering.fail(
                format!("duplicate `{hook_name}` hook during lowering"),
                hook.keyword_span,
            );
        }
        let checked =
            validate_action_block(cx, hook.block_span, &hook.block, &[], &scope, diagnostics);
        if !is_duplicate {
            if let Some((params, statements)) = checked {
                *lowered_slot = Some((params, statements, hook.block_span, hook.span));
            } else {
                view_lowering.fail(format!("failed to lower `{hook_name}` hook"), hook.span);
            }
        }
    }
    let on_mount = lowered_mount.map(|(params, statements, block_span, hook_span)| {
        let action_id = ActionId::new(view_lowering.actions.len());
        view_lowering
            .actions
            .push(Action::new(action_id, params, statements, block_span));
        (action_id, hook_span)
    });
    let on_unmount = lowered_unmount.map(|(params, statements, block_span, hook_span)| {
        let action_id = ActionId::new(view_lowering.actions.len());
        view_lowering
            .actions
            .push(Action::new(action_id, params, statements, block_span));
        (action_id, hook_span)
    });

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
        if let Some(PendingField {
            kind: ScopeEntryKind::Field { id, .. },
            ..
        }) = scope.get(name)
        {
            derived_order_ids.push(*id);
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
        if draft.kind == FieldKind::Inject && draft.context.is_none() {
            view_lowering.fail(
                format!(
                    "injected field `{}` has no resolved context during lowering",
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
                    if let Some(PendingField {
                        kind: ScopeEntryKind::Field { id, .. },
                        ..
                    }) = scope.get(dep_name)
                    {
                        dep_ids.push(*id);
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
            draft.id,
            draft.name,
            draft.kind,
            ty,
            draft.init,
            dep_ids,
            draft.context,
            draft.span,
        ));
    }

    let lowered_component = match view_lowering.error {
        Some(err) => Err(err),
        None => Ok(Component::new(
            comp_id,
            comp.name.clone(),
            comp.public,
            file.cloned(),
            comp.span,
            lowered_fields,
            provides,
            theme,
            init_order,
            derived_order_ids,
            view_lowering.actions,
            on_mount,
            on_unmount,
            view_lowering.bindings,
            view_lowering.loop_vars,
            view_lowering.nodes,
            view_roots,
        )),
    };

    let reactive_fields = scope
        .into_iter()
        .filter_map(|(k, v)| match v.kind {
            ScopeEntryKind::Field { kind, .. } => Some((k, CompiledField { kind, ty: v.ty })),
            ScopeEntryKind::Param { .. } | ScopeEntryKind::LoopVar { .. } => None,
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
pub(crate) fn coerce_checked(
    target: ValueType,
    checked: CheckedExpr,
) -> Result<Option<TypedExpr>, ValueType> {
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

/// Check `expr` and lower it. `expected` is the type its position expects, which a list
/// literal uses for its elements; the caller still compares the result with that type.
pub(crate) fn check_expr(
    cx: &mut Cx<'_>,
    expr: &Expr,
    expected: Expected,
    scope: &Scope,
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
                            Some(entry) => match entry.ty {
                                Some(ty) if !ty.is_scalar() => {
                                    diagnostics.push(Diagnostic::coded(
                                        "type.mismatch",
                                        format!(
                                            "placeholder `{name}` has type `{}`; a string template displays only `int`, `float`, `string` and `bool` values",
                                            cx.types.label(ty)
                                        ),
                                        span,
                                    ));
                                    all_resolved = false;
                                }
                                _ => match entry.kind {
                                    ScopeEntryKind::Field { id, .. } => {
                                        parts.push(TemplatePart::Field { field: id, span });
                                    }
                                    ScopeEntryKind::Param { id } => {
                                        if entry.ty.is_some() {
                                            parts.push(TemplatePart::Param { param: id, span });
                                        } else {
                                            all_resolved = false;
                                        }
                                    }
                                    ScopeEntryKind::LoopVar { id } => {
                                        if entry.ty.is_some() {
                                            parts.push(TemplatePart::Loop { var: id, span });
                                        } else {
                                            all_resolved = false;
                                        }
                                    }
                                },
                            },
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
            Some(entry) if matches!(entry.ty, Some(ValueType::Action(_))) => {
                // A callback is not a value: it cannot be stored or computed with.
                diagnostics.push(Diagnostic::coded(
                    "action.context",
                    format!("callback `{name}` cannot be used as a value"),
                    expr.span,
                ));
                CheckedExpr::unknown()
            }
            Some(entry) => CheckedExpr {
                ty: entry.ty,
                expr: match (entry.kind, entry.ty) {
                    (ScopeEntryKind::Field { id, .. }, Some(ty)) => {
                        Some(TypedExpr::new(ty, expr.span, TypedExprKind::FieldRead(id)))
                    }
                    (ScopeEntryKind::Param { id }, Some(ty)) => {
                        Some(TypedExpr::new(ty, expr.span, TypedExprKind::ParamRead(id)))
                    }
                    (ScopeEntryKind::LoopVar { id }, Some(ty)) => {
                        Some(TypedExpr::new(ty, expr.span, TypedExprKind::LoopRead(id)))
                    }
                    _ => None,
                },
            },
            None => match cx.themes.get(name.as_str()) {
                Some(&Some(theme_id)) => CheckedExpr {
                    ty: Some(ValueType::Theme),
                    expr: Some(TypedExpr::new(
                        ValueType::Theme,
                        expr.span,
                        TypedExprKind::Theme(theme_id),
                    )),
                },
                // Imported across the back edge of a module cycle: stay silent.
                Some(&None) => CheckedExpr::unknown(),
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
        },
        ExprKind::Binary { op, lhs, rhs } => {
            let l = check_expr(cx, lhs, Expected::Infer, scope, diagnostics);
            let r = check_expr(cx, rhs, Expected::Infer, scope, diagnostics);
            match (l.ty, r.ty) {
                (Some(lt), Some(rt)) => {
                    if lt.is_numeric() && rt.is_numeric() {
                        if matches!(op, BinOp::Div) && is_literal_zero(rhs) {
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
                                cx.types.label(lt),
                                cx.types.label(rt)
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
        ExprKind::Unary { op, operand } => {
            let inner = check_expr(cx, operand, Expected::Infer, scope, diagnostics);
            let Some(ty) = inner.ty else {
                return CheckedExpr::unknown();
            };
            let accepted = match op {
                UnaryOp::Neg => ty.is_numeric(),
                UnaryOp::Not => ty == ValueType::Bool,
            };
            if !accepted {
                let (symbol, expected) = match op {
                    UnaryOp::Neg => ("-", "a numeric operand"),
                    UnaryOp::Not => ("!", "a `bool` operand"),
                };
                return type_mismatch(
                    format!(
                        "prefix operator `{symbol}` requires {expected}, found `{}`",
                        cx.types.label(ty)
                    ),
                    expr.span,
                    diagnostics,
                );
            }
            CheckedExpr {
                ty: Some(ty),
                expr: inner.expr.map(|operand| {
                    TypedExpr::new(
                        ty,
                        expr.span,
                        TypedExprKind::Unary {
                            op: *op,
                            operand: Box::new(operand),
                        },
                    )
                }),
            }
        }
        ExprKind::Compare { op, lhs, rhs } => {
            let equality = matches!(op, CompareOp::Eq | CompareOp::Ne);
            // A list literal, `none`, or `some(...)` compared with anything outside that set takes
            // the other operand's type as its expected type, on either side. Two such operands are
            // each typed on their own.
            let lhs_literal = matches!(
                lhs.kind,
                ExprKind::List(_) | ExprKind::None | ExprKind::Some(_)
            );
            let rhs_literal = matches!(
                rhs.kind,
                ExprKind::List(_) | ExprKind::None | ExprKind::Some(_)
            );
            let (l, r) = if equality && rhs_literal && !lhs_literal {
                let l = check_expr(cx, lhs, Expected::Infer, scope, diagnostics);
                let r = check_expr(cx, rhs, Expected::resolved(l.ty), scope, diagnostics);
                (l, r)
            } else if equality && lhs_literal && !rhs_literal {
                let r = check_expr(cx, rhs, Expected::Infer, scope, diagnostics);
                let l = check_expr(cx, lhs, Expected::resolved(r.ty), scope, diagnostics);
                (l, r)
            } else {
                let l = check_expr(cx, lhs, Expected::Infer, scope, diagnostics);
                let r = check_expr(cx, rhs, Expected::Infer, scope, diagnostics);
                (l, r)
            };
            let (Some(lt), Some(rt)) = (l.ty, r.ty) else {
                return CheckedExpr::unknown();
            };
            let accepted = if equality {
                comparable_for_equality(lt, rt)
            } else {
                lt.is_numeric() && rt.is_numeric()
            };
            if !accepted {
                let requires = if equality {
                    "two numbers or two values of the same type"
                } else {
                    "two numbers"
                };
                return type_mismatch(
                    format!(
                        "comparison `{}` requires {requires}, found `{}` and `{}`",
                        compare_op_symbol(*op),
                        cx.types.label(lt),
                        cx.types.label(rt)
                    ),
                    expr.span,
                    diagnostics,
                );
            }
            CheckedExpr {
                ty: Some(ValueType::Bool),
                expr: match (l.expr, r.expr) {
                    (Some(lhs_ir), Some(rhs_ir)) => Some(TypedExpr::new(
                        ValueType::Bool,
                        expr.span,
                        TypedExprKind::Compare {
                            op: *op,
                            lhs: Box::new(lhs_ir),
                            rhs: Box::new(rhs_ir),
                        },
                    )),
                    _ => None,
                },
            }
        }
        ExprKind::Logical { op, lhs, rhs } => {
            let l = check_expr(cx, lhs, Expected::Infer, scope, diagnostics);
            let r = check_expr(cx, rhs, Expected::Infer, scope, diagnostics);
            let (Some(lt), Some(rt)) = (l.ty, r.ty) else {
                return CheckedExpr::unknown();
            };
            if lt != ValueType::Bool || rt != ValueType::Bool {
                return type_mismatch(
                    format!(
                        "logical operator `{}` requires two `bool` operands, found `{}` and `{}`",
                        logic_op_symbol(*op),
                        cx.types.label(lt),
                        cx.types.label(rt)
                    ),
                    expr.span,
                    diagnostics,
                );
            }
            CheckedExpr {
                ty: Some(ValueType::Bool),
                expr: match (l.expr, r.expr) {
                    (Some(lhs_ir), Some(rhs_ir)) => Some(TypedExpr::new(
                        ValueType::Bool,
                        expr.span,
                        TypedExprKind::Logical {
                            op: *op,
                            lhs: Box::new(lhs_ir),
                            rhs: Box::new(rhs_ir),
                        },
                    )),
                    _ => None,
                },
            }
        }
        ExprKind::ActionBlock(_) => {
            diagnostics.push(Diagnostic::coded(
                "action.context",
                "action block is only valid for `on_click` or a callback prop",
                expr.span,
            ));
            CheckedExpr {
                ty: None,
                expr: None,
            }
        }
        ExprKind::None => data::check_none(cx, expr, expected, diagnostics),
        ExprKind::Some(args) => data::check_some(cx, expr, args, expected, scope, diagnostics),
        ExprKind::List(items) => data::check_list(cx, expr, items, expected, scope, diagnostics),
        ExprKind::Call(call) => data::check_call(cx, expr, call, scope, diagnostics),
        ExprKind::Field {
            target,
            name,
            name_span,
        } => data::check_field(cx, expr, target, name, *name_span, scope, diagnostics),
        ExprKind::MethodCall(call) => data::check_method(cx, expr, call, scope, diagnostics),
        ExprKind::If(cond_expr) => {
            data::check_if(cx, expr, cond_expr, expected, scope, diagnostics)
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
fn validate_and_collect_node(
    cx: &mut Cx<'_>,
    node: &Node,
    path: &str,
    scope: &Scope,
    in_for: bool,
    components: &ComponentScope,
    local_by_id: &BTreeMap<ComponentId, usize>,
    call_edges: &mut Vec<(usize, Span)>,
    out: &mut Vec<ViewBinding>,
    styles: &StyleTable,
    node_styles: &mut Vec<ResolvedStyle>,
    lowering: &mut ViewLowering<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<NodeId> {
    match node {
        Node::Slot(slot) => match &slot.kind {
            SlotNodeKind::Outlet { name: None } => {
                if in_for {
                    diagnostics.push(Diagnostic::coded(
                        "slot.context",
                        "a `slot` outlet cannot appear inside a `for` loop body",
                        slot.span,
                    ));
                    lowering.fail("slot outlet inside `for` loop body", slot.span);
                    return None;
                }
                if lowering.seen_default_outlet {
                    diagnostics.push(Diagnostic::coded(
                        "slot.duplicate",
                        "duplicate default `slot` outlet in component",
                        slot.span,
                    ));
                    lowering.fail("duplicate default slot outlet", slot.span);
                    return None;
                }
                lowering.seen_default_outlet = true;
                let id = NodeId::new(lowering.nodes.len());
                lowering.nodes.push(ViewNode::new(
                    id,
                    slot.span,
                    ViewNodeKind::Outlet(OutletViewNode::new(None)),
                ));
                Some(id)
            }
            SlotNodeKind::Outlet {
                name: Some((slot_name, _)),
            } => {
                if in_for {
                    diagnostics.push(Diagnostic::coded(
                        "slot.context",
                        format!(
                            "`slot({slot_name})` outlet cannot appear inside a `for` loop body"
                        ),
                        slot.span,
                    ));
                    lowering.fail(
                        format!("slot outlet `{slot_name}` inside `for` loop body"),
                        slot.span,
                    );
                    return None;
                }
                if !lowering.seen_named_outlets.insert(slot_name.clone()) {
                    diagnostics.push(Diagnostic::coded(
                        "slot.duplicate",
                        format!("duplicate `slot({slot_name})` outlet in component"),
                        slot.span,
                    ));
                    lowering.fail(format!("duplicate slot outlet `{slot_name}`"), slot.span);
                    return None;
                }
                let id = NodeId::new(lowering.nodes.len());
                lowering.nodes.push(ViewNode::new(
                    id,
                    slot.span,
                    ViewNodeKind::Outlet(OutletViewNode::new(Some(slot_name.clone()))),
                ));
                Some(id)
            }
            SlotNodeKind::Provider { name, children, .. } => {
                diagnostics.push(Diagnostic::coded(
                    "slot.context",
                    format!(
                        "`slot({name})` content is only valid directly inside a component invocation"
                    ),
                    slot.span,
                ));
                lowering.fail(format!("misplaced slot provider `{name}`"), slot.span);
                for (idx, child) in children.iter().enumerate() {
                    validate_and_collect_node(
                        cx,
                        child,
                        &format!("{path}.slot({name})[{idx}]"),
                        scope,
                        in_for,
                        components,
                        local_by_id,
                        call_edges,
                        out,
                        styles,
                        node_styles,
                        lowering,
                        diagnostics,
                    );
                }
                None
            }
        },
        Node::If(if_node) => validate_and_collect_if(
            cx,
            if_node,
            path,
            scope,
            in_for,
            components,
            local_by_id,
            call_edges,
            out,
            styles,
            node_styles,
            lowering,
            diagnostics,
        ),
        Node::For(for_node) => validate_and_collect_for(
            cx,
            for_node,
            path,
            scope,
            components,
            local_by_id,
            call_edges,
            out,
            styles,
            node_styles,
            lowering,
            diagnostics,
        ),
        Node::Element(el) => {
            if let Some(spec) = lookup_builtin_element(&el.tag) {
                validate_and_collect_element(
                    cx,
                    el,
                    Some(spec),
                    path,
                    scope,
                    in_for,
                    components,
                    local_by_id,
                    call_edges,
                    out,
                    styles,
                    node_styles,
                    lowering,
                    diagnostics,
                )
            } else if let Some(entry) = components.get(el.tag.as_str()) {
                match entry {
                    Some(callee) => validate_and_collect_call(
                        cx,
                        el,
                        callee,
                        path,
                        scope,
                        in_for,
                        components,
                        local_by_id,
                        call_edges,
                        out,
                        styles,
                        node_styles,
                        lowering,
                        diagnostics,
                    ),
                    // Imported across the back edge of a module cycle: stay silent and add no edge.
                    None => {
                        lowering.fail(
                            format!("unresolved component `{}` across import cycle", el.tag),
                            el.span,
                        );
                        None
                    }
                }
            } else {
                validate_and_collect_element(
                    cx,
                    el,
                    None,
                    path,
                    scope,
                    in_for,
                    components,
                    local_by_id,
                    call_edges,
                    out,
                    styles,
                    node_styles,
                    lowering,
                    diagnostics,
                )
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_and_collect_if(
    cx: &mut Cx<'_>,
    if_node: &IfNode,
    path: &str,
    scope: &Scope,
    in_for: bool,
    components: &ComponentScope,
    local_by_id: &BTreeMap<ComponentId, usize>,
    call_edges: &mut Vec<(usize, Span)>,
    out: &mut Vec<ViewBinding>,
    styles: &StyleTable,
    node_styles: &mut Vec<ResolvedStyle>,
    lowering: &mut ViewLowering<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<NodeId> {
    let node_id = NodeId::new(lowering.nodes.len());
    lowering.nodes.push(ViewNode::new(
        node_id,
        if_node.span,
        ViewNodeKind::If(IfViewNode::new(Vec::new(), Vec::new())),
    ));

    let mut refs = Vec::new();
    let mut lowered_branches = Vec::with_capacity(if_node.branches.len());
    let mut all_ok = true;

    for (b_idx, branch) in if_node.branches.iter().enumerate() {
        branch.condition.collect_identifiers(&mut refs);
        let checked = check_expr(cx, &branch.condition, Expected::Infer, scope, diagnostics);
        let owned_scope;
        let (binding_id, cond_expr, branch_scope): (Option<LoopVarId>, Option<TypedExpr>, &Scope) =
            if let Some((name, name_span)) = &branch.pattern {
                let inner_ty = match checked.ty {
                    Some(ValueType::Option(opt_id)) => {
                        if checked.expr.is_none() {
                            lowering.fail(
                                "failed to lower `if some(...)` scrutinee",
                                branch.condition.span,
                            );
                            all_ok = false;
                        }
                        Some(cx.types.option_inner(opt_id))
                    }
                    Some(found) => {
                        diagnostics.push(Diagnostic::coded(
                            "type.mismatch",
                            format!(
                                "`if some(...)` expects an `option`, found `{}`",
                                cx.types.label(found)
                            ),
                            branch.condition.span,
                        ));
                        lowering.fail("non-option `if some(...)` scrutinee", branch.condition.span);
                        all_ok = false;
                        None
                    }
                    None => {
                        lowering.fail("unresolved `if some(...)` scrutinee", branch.condition.span);
                        all_ok = false;
                        None
                    }
                };
                let mut local = scope.clone();
                let binding_id = if local.contains_key(name) {
                    diagnostics.push(Diagnostic::coded(
                        "name.duplicate",
                        format!("pattern variable `{name}` repeats an existing name"),
                        *name_span,
                    ));
                    lowering.fail(format!("duplicate pattern variable `{name}`"), *name_span);
                    all_ok = false;
                    None
                } else if let Some(ty) = inner_ty {
                    let id = LoopVarId::new(lowering.loop_vars.len());
                    lowering
                        .loop_vars
                        .push(LoopVar::new(id, name.clone(), ty, *name_span));
                    local.insert(
                        name.clone(),
                        PendingField {
                            kind: ScopeEntryKind::LoopVar { id },
                            ty: Some(ty),
                        },
                    );
                    Some(id)
                } else {
                    let id = LoopVarId::new(lowering.loop_vars.len());
                    local.insert(
                        name.clone(),
                        PendingField {
                            kind: ScopeEntryKind::LoopVar { id },
                            ty: None,
                        },
                    );
                    None
                };
                owned_scope = local;
                (binding_id, checked.expr, &owned_scope)
            } else {
                let cond_expr = match checked.ty {
                    Some(ValueType::Bool) => {
                        if checked.expr.is_none() {
                            lowering.fail("failed to lower `if` condition", branch.condition.span);
                            all_ok = false;
                        }
                        checked.expr
                    }
                    Some(found) => {
                        diagnostics.push(Diagnostic::coded(
                            "type.mismatch",
                            format!(
                                "`if` condition expects `bool`, found `{}`",
                                cx.types.label(found)
                            ),
                            branch.condition.span,
                        ));
                        lowering.fail("non-bool `if` condition", branch.condition.span);
                        all_ok = false;
                        None
                    }
                    None => {
                        lowering.fail("unresolved `if` condition", branch.condition.span);
                        all_ok = false;
                        None
                    }
                };
                (None, cond_expr, scope)
            };

        let mut child_ids = Vec::with_capacity(branch.children.len());
        for (c_idx, child) in branch.children.iter().enumerate() {
            if let Some(child_id) = validate_and_collect_node(
                cx,
                child,
                &format!("{path}.branch({b_idx})[{c_idx}]"),
                branch_scope,
                in_for,
                components,
                local_by_id,
                call_edges,
                out,
                styles,
                node_styles,
                lowering,
                diagnostics,
            ) {
                child_ids.push(child_id);
            }
        }
        if child_ids.len() != branch.children.len() {
            lowering.fail("failed to lower `if` branch body", branch.span);
            all_ok = false;
        }
        if let Some(cond) = cond_expr {
            if branch.pattern.is_none() || binding_id.is_some() {
                lowered_branches.push(IrIfBranch::new(binding_id, cond, child_ids, branch.span));
            }
        }
    }

    let mut else_ids = Vec::new();
    if let Some(else_children) = &if_node.else_children {
        else_ids.reserve(else_children.len());
        for (c_idx, child) in else_children.iter().enumerate() {
            if let Some(child_id) = validate_and_collect_node(
                cx,
                child,
                &format!("{path}.else[{c_idx}]"),
                scope,
                in_for,
                components,
                local_by_id,
                call_edges,
                out,
                styles,
                node_styles,
                lowering,
                diagnostics,
            ) {
                else_ids.push(child_id);
            }
        }
        if else_ids.len() != else_children.len() {
            lowering.fail(
                "failed to lower `else` branch body",
                if_node.else_span.unwrap_or(if_node.span),
            );
            all_ok = false;
        }
    }

    let deps = filter_scope_deps(&refs, scope);
    if !deps.is_empty() {
        out.push(ViewBinding {
            node_path: path.to_string(),
            tag: "if".to_string(),
            dependencies: deps,
        });
    }

    if all_ok {
        if let Some(slot) = lowering.nodes.get_mut(node_id.index()) {
            slot.set_if_contents(lowered_branches, else_ids);
        } else {
            lowering.fail(
                "missing view node slot for `if` during lowering",
                if_node.span,
            );
        }
        Some(node_id)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_and_collect_for(
    cx: &mut Cx<'_>,
    for_node: &ForNode,
    path: &str,
    scope: &Scope,
    components: &ComponentScope,
    local_by_id: &BTreeMap<ComponentId, usize>,
    call_edges: &mut Vec<(usize, Span)>,
    out: &mut Vec<ViewBinding>,
    styles: &StyleTable,
    node_styles: &mut Vec<ResolvedStyle>,
    lowering: &mut ViewLowering<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<NodeId> {
    let mut refs = Vec::new();
    for_node.list.collect_identifiers(&mut refs);
    let checked_list = check_expr(cx, &for_node.list, Expected::Infer, scope, diagnostics);
    let elem_ty = match checked_list.ty {
        Some(ValueType::List(list_id)) => {
            if checked_list.expr.is_none() {
                lowering.fail("failed to lower `for` list expression", for_node.list.span);
            }
            Some(cx.types.list_element(list_id))
        }
        Some(found) => {
            diagnostics.push(Diagnostic::coded(
                "type.mismatch",
                format!("`for` expects a `list`, found `{}`", cx.types.label(found)),
                for_node.list.span,
            ));
            lowering.fail("non-list `for` expression", for_node.list.span);
            None
        }
        None => {
            lowering.fail("unresolved `for` list expression", for_node.list.span);
            None
        }
    };

    // Bind `item` for `key` and body, unless it repeats an existing name.
    let mut key_scope = scope.clone();
    let item_var_id = if key_scope.contains_key(&for_node.item) {
        diagnostics.push(Diagnostic::coded(
            "name.duplicate",
            format!("loop variable `{}` repeats an existing name", for_node.item),
            for_node.item_span,
        ));
        lowering.fail(
            format!("duplicate loop variable `{}`", for_node.item),
            for_node.item_span,
        );
        None
    } else if let Some(ty) = elem_ty {
        let id = LoopVarId::new(lowering.loop_vars.len());
        lowering.loop_vars.push(LoopVar::new(
            id,
            for_node.item.clone(),
            ty,
            for_node.item_span,
        ));
        key_scope.insert(
            for_node.item.clone(),
            PendingField {
                kind: ScopeEntryKind::LoopVar { id },
                ty: Some(ty),
            },
        );
        Some(id)
    } else {
        let id = LoopVarId::new(lowering.loop_vars.len());
        key_scope.insert(
            for_node.item.clone(),
            PendingField {
                kind: ScopeEntryKind::LoopVar { id },
                ty: None,
            },
        );
        None
    };

    // Check optional `key` expression with `item` in scope, before `index` is bound.
    let mut lowered_key = None;
    let mut key_ok = true;
    if let Some(key_expr) = &for_node.key {
        key_expr.collect_identifiers(&mut refs);
        let checked_key = check_expr(cx, key_expr, Expected::Infer, &key_scope, diagnostics);
        match checked_key.ty {
            Some(ValueType::Int | ValueType::String) => {
                if let Some(expr) = checked_key.expr {
                    lowered_key = Some(expr);
                } else {
                    lowering.fail("failed to lower `for` key expression", key_expr.span);
                    key_ok = false;
                }
            }
            Some(found) => {
                diagnostics.push(Diagnostic::coded(
                    "type.mismatch",
                    format!(
                        "`for` key expects `int` or `string`, found `{}`",
                        cx.types.label(found)
                    ),
                    key_expr.span,
                ));
                lowering.fail("invalid `for` key type", key_expr.span);
                key_ok = false;
            }
            None => {
                lowering.fail("unresolved `for` key expression", key_expr.span);
                key_ok = false;
            }
        }
    }

    // Bind optional `index` for the loop body, unless it repeats `item` or an outer name.
    let mut body_scope = key_scope;
    let mut index_var_id = None;
    let mut index_ok = true;
    if let Some((index_name, index_span)) = &for_node.index {
        if body_scope.contains_key(index_name) {
            diagnostics.push(Diagnostic::coded(
                "name.duplicate",
                format!("loop variable `{index_name}` repeats an existing name"),
                *index_span,
            ));
            lowering.fail(
                format!("duplicate loop variable `{index_name}`"),
                *index_span,
            );
            index_ok = false;
        } else {
            let id = LoopVarId::new(lowering.loop_vars.len());
            lowering.loop_vars.push(LoopVar::new(
                id,
                index_name.clone(),
                ValueType::Int,
                *index_span,
            ));
            body_scope.insert(
                index_name.clone(),
                PendingField {
                    kind: ScopeEntryKind::LoopVar { id },
                    ty: Some(ValueType::Int),
                },
            );
            index_var_id = Some(id);
        }
    }

    let deps = filter_scope_deps(&refs, scope);
    if !deps.is_empty() {
        out.push(ViewBinding {
            node_path: path.to_string(),
            tag: "for".to_string(),
            dependencies: deps,
        });
    }

    let node_id = match (item_var_id, checked_list.expr) {
        (Some(item_id), Some(list_expr)) if key_ok && index_ok => {
            let id = NodeId::new(lowering.nodes.len());
            lowering.nodes.push(ViewNode::new(
                id,
                for_node.span,
                ViewNodeKind::For(Box::new(ForViewNode::new(
                    item_id,
                    index_var_id,
                    list_expr,
                    lowered_key,
                    Vec::new(),
                ))),
            ));
            Some(id)
        }
        _ => None,
    };

    let mut body_ids = Vec::with_capacity(for_node.children.len());
    for (idx, child) in for_node.children.iter().enumerate() {
        if let Some(child_id) = validate_and_collect_node(
            cx,
            child,
            &format!("{path}.for[{idx}]"),
            &body_scope,
            true,
            components,
            local_by_id,
            call_edges,
            out,
            styles,
            node_styles,
            lowering,
            diagnostics,
        ) {
            body_ids.push(child_id);
        }
    }

    if let Some(id) = node_id {
        if body_ids.len() != for_node.children.len() {
            lowering.fail("failed to lower `for` loop body", for_node.span);
            None
        } else if let Some(slot) = lowering.nodes.get_mut(id.index()) {
            slot.set_for_body(body_ids);
            Some(id)
        } else {
            lowering.fail(
                "missing view node slot for `for` during lowering",
                for_node.span,
            );
            None
        }
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_and_collect_call(
    cx: &mut Cx<'_>,
    node: &ElementNode,
    callee: &ComponentSignature,
    path: &str,
    scope: &Scope,
    in_for: bool,
    components: &ComponentScope,
    local_by_id: &BTreeMap<ComponentId, usize>,
    call_edges: &mut Vec<(usize, Span)>,
    out: &mut Vec<ViewBinding>,
    styles: &StyleTable,
    node_styles: &mut Vec<ResolvedStyle>,
    lowering: &mut ViewLowering<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<NodeId> {
    if let Some(&target_local) = local_by_id.get(&callee.id) {
        call_edges.push((target_local, node.tag_span));
    }

    for arg in &node.positional_args {
        diagnostics.push(Diagnostic::coded(
            "element.arity",
            format!(
                "component `{}` takes named `prop` arguments only",
                callee.name
            ),
            arg.span,
        ));
        check_expr(cx, arg, Expected::Poisoned, scope, diagnostics);
        lowering.fail(
            format!("positional argument on component `{}`", callee.name),
            arg.span,
        );
    }

    for modifier in &node.modifiers {
        diagnostics.push(Diagnostic::coded(
            "style.target",
            format!(
                "style modifier `.{}` cannot be applied to component `{}`",
                modifier.name, callee.name
            ),
            modifier.span,
        ));
        lowering.fail(
            format!("modifier on component invocation `{}`", callee.name),
            modifier.span,
        );
    }

    let mut refs = Vec::new();
    let mut supplied_props: BTreeSet<FieldId> = BTreeSet::new();
    let mut lowered_args: Vec<PropArg> = Vec::with_capacity(node.named_args.len());
    for arg in &node.named_args {
        let Some(prop) = callee.props.iter().find(|p| p.name == arg.name) else {
            diagnostics.push(Diagnostic::coded(
                "argument.unsupported",
                format!(
                    "component `{}` has no `prop` named `{}`",
                    callee.name, arg.name
                ),
                arg.span,
            ));
            check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
            lowering.fail(
                format!("unsupported prop `{}` on `{}`", arg.name, callee.name),
                arg.span,
            );
            continue;
        };
        let is_duplicate = !supplied_props.insert(prop.id);
        if is_duplicate {
            diagnostics.push(Diagnostic::coded(
                "argument.duplicate",
                format!("duplicate argument `{}`", arg.name),
                arg.span,
            ));
            lowering.fail(
                format!("duplicate prop `{}` on `{}`", arg.name, callee.name),
                arg.span,
            );
        }
        match prop.ty {
            Some(ValueType::Action(expected_action_ty)) => {
                let expected_params = cx.types.action_params(expected_action_ty).to_vec();
                match &arg.value.kind {
                    ExprKind::ActionBlock(block) => {
                        let checked_block = validate_action_block(
                            cx,
                            arg.value.span,
                            block,
                            &expected_params,
                            scope,
                            diagnostics,
                        );
                        if !is_duplicate {
                            if let Some((params, statements)) = checked_block {
                                let action_id = ActionId::new(lowering.actions.len());
                                lowering.actions.push(Action::new(
                                    action_id,
                                    params,
                                    statements,
                                    arg.value.span,
                                ));
                                lowered_args.push(PropArg::new(
                                    prop.id,
                                    PropArgValue::Action(action_id),
                                    arg.span,
                                ));
                            } else {
                                lowering.fail(
                                    format!("failed to lower callback prop `{}`", arg.name),
                                    arg.span,
                                );
                            }
                        }
                    }
                    ExprKind::Ident(name) => match scope.get(name) {
                        Some(PendingField {
                            kind:
                                ScopeEntryKind::Field {
                                    id: caller_field_id,
                                    ..
                                },
                            ty: Some(ValueType::Action(actual_action_ty)),
                        }) => {
                            if *actual_action_ty == expected_action_ty {
                                if !is_duplicate {
                                    lowered_args.push(PropArg::new(
                                        prop.id,
                                        PropArgValue::ForwardCallback(*caller_field_id),
                                        arg.span,
                                    ));
                                }
                            } else {
                                diagnostics.push(Diagnostic::coded(
                                    "type.mismatch",
                                    format!(
                                        "forwarded callback `{name}` has type `{}`, expected `{}`",
                                        cx.types.label(ValueType::Action(*actual_action_ty)),
                                        cx.types.label(ValueType::Action(expected_action_ty))
                                    ),
                                    arg.span,
                                ));
                                lowering.fail(
                                    format!("callback type mismatch on prop `{}`", arg.name),
                                    arg.span,
                                );
                            }
                        }
                        Some(PendingField { ty: None, .. }) => {
                            lowering.fail(
                                format!("unresolved argument on callback prop `{}`", arg.name),
                                arg.span,
                            );
                        }
                        Some(PendingField {
                            ty: Some(found_ty), ..
                        }) => {
                            if !is_duplicate {
                                diagnostics.push(Diagnostic::coded(
                                    "type.mismatch",
                                    format!(
                                        "prop `{}` expects `{}`, found `{}`",
                                        arg.name,
                                        cx.types.label(ValueType::Action(expected_action_ty)),
                                        cx.types.label(*found_ty)
                                    ),
                                    arg.span,
                                ));
                            }
                            lowering.fail(
                                format!("non-callback value on callback prop `{}`", arg.name),
                                arg.span,
                            );
                        }
                        None => match cx.themes.get(name.as_str()) {
                            Some(&Some(_)) => {
                                if !is_duplicate {
                                    diagnostics.push(Diagnostic::coded(
                                        "type.mismatch",
                                        format!(
                                            "prop `{}` expects `{}`, found `theme`",
                                            arg.name,
                                            cx.types.label(ValueType::Action(expected_action_ty)),
                                        ),
                                        arg.span,
                                    ));
                                }
                                lowering.fail(
                                    format!("theme value on callback prop `{}`", arg.name),
                                    arg.span,
                                );
                            }
                            Some(&None) => {
                                lowering.fail(
                                    format!(
                                        "unresolved theme `{name}` across import cycle on prop `{}`",
                                        arg.name
                                    ),
                                    arg.span,
                                );
                            }
                            None => {
                                diagnostics.push(Diagnostic::coded(
                                    "name.undefined",
                                    format!("undefined identifier `{name}`"),
                                    arg.value.span,
                                ));
                                lowering.fail(
                                    format!("undefined identifier `{name}` on prop `{}`", arg.name),
                                    arg.span,
                                );
                            }
                        },
                    },
                    ExprKind::Error => {
                        lowering.fail(
                            format!("syntax error in callback prop `{}`", arg.name),
                            arg.span,
                        );
                    }
                    ExprKind::List(items) => {
                        for item in items {
                            check_expr(cx, item, Expected::Poisoned, scope, diagnostics);
                        }
                        if !is_duplicate {
                            diagnostics.push(Diagnostic::coded(
                                "type.mismatch",
                                format!(
                                    "prop `{}` expects `{}`, found a list",
                                    arg.name,
                                    cx.types.label(ValueType::Action(expected_action_ty))
                                ),
                                arg.span,
                            ));
                        }
                        lowering.fail(
                            format!("list passed to callback prop `{}`", arg.name),
                            arg.span,
                        );
                    }
                    ExprKind::None => {
                        if !is_duplicate {
                            diagnostics.push(Diagnostic::coded(
                                "type.mismatch",
                                format!(
                                    "prop `{}` expects `{}`, found `none`",
                                    arg.name,
                                    cx.types.label(ValueType::Action(expected_action_ty))
                                ),
                                arg.span,
                            ));
                        }
                        lowering.fail(
                            format!("`none` passed to callback prop `{}`", arg.name),
                            arg.span,
                        );
                    }
                    ExprKind::Some(args) => {
                        for item in args {
                            check_expr(cx, &item.value, Expected::Poisoned, scope, diagnostics);
                        }
                        if !is_duplicate {
                            diagnostics.push(Diagnostic::coded(
                                "type.mismatch",
                                format!(
                                    "prop `{}` expects `{}`, found an option",
                                    arg.name,
                                    cx.types.label(ValueType::Action(expected_action_ty))
                                ),
                                arg.span,
                            ));
                        }
                        lowering.fail(
                            format!("option passed to callback prop `{}`", arg.name),
                            arg.span,
                        );
                    }
                    _ => {
                        let checked =
                            check_expr(cx, &arg.value, Expected::Infer, scope, diagnostics);
                        if !is_duplicate {
                            if let Some(found) = checked.ty {
                                diagnostics.push(Diagnostic::coded(
                                    "type.mismatch",
                                    format!(
                                        "prop `{}` expects `{}`, found `{}`",
                                        arg.name,
                                        cx.types.label(ValueType::Action(expected_action_ty)),
                                        cx.types.label(found)
                                    ),
                                    arg.span,
                                ));
                            }
                        }
                        lowering.fail(
                            format!("non-callback value on callback prop `{}`", arg.name),
                            arg.span,
                        );
                    }
                }
            }
            Some(prop_ty) => {
                arg.value.collect_identifiers(&mut refs);
                let checked =
                    check_expr(cx, &arg.value, Expected::Type(prop_ty), scope, diagnostics);
                if !is_duplicate {
                    match coerce_checked(prop_ty, checked) {
                        Ok(Some(expr)) => {
                            lowered_args.push(PropArg::new(
                                prop.id,
                                PropArgValue::Expr(expr),
                                arg.span,
                            ));
                        }
                        Ok(None) => {
                            lowering.fail(format!("failed to lower prop `{}`", arg.name), arg.span);
                        }
                        Err(found) => {
                            diagnostics.push(Diagnostic::coded(
                                "type.mismatch",
                                format!(
                                    "prop `{}` expects `{}`, found `{}`",
                                    arg.name,
                                    cx.types.label(prop_ty),
                                    cx.types.label(found)
                                ),
                                arg.span,
                            ));
                            lowering
                                .fail(format!("type mismatch on prop `{}`", arg.name), arg.span);
                        }
                    }
                }
            }
            None => {
                if !matches!(arg.value.kind, ExprKind::ActionBlock(_)) {
                    check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
                }
                lowering.fail(
                    format!(
                        "unresolved type for prop `{}` on `{}`",
                        arg.name, callee.name
                    ),
                    arg.span,
                );
            }
        }
    }

    for prop in &callee.props {
        if supplied_props.contains(&prop.id) || prop.has_init {
            continue;
        }
        let Some(ty) = prop.ty else {
            continue;
        };
        if !cx.types.has_default(ty) {
            diagnostics.push(Diagnostic::coded(
                "prop.missing",
                format!(
                    "missing required prop `{}` for component `{}`",
                    prop.name, callee.name
                ),
                node.tag_span,
            ));
            lowering.fail(
                format!(
                    "missing required prop `{}` on call to `{}`",
                    prop.name, callee.name
                ),
                node.tag_span,
            );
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

    let site_ordinal = lowering.next_call_ordinal(callee.id);
    let node_id = NodeId::new(lowering.nodes.len());
    lowering.nodes.push(ViewNode::new(
        node_id,
        node.span,
        ViewNodeKind::Call(CallViewNode::new(
            callee.id,
            site_ordinal,
            lowered_args,
            Vec::new(),
            Vec::new(),
        )),
    ));

    let mut default_nodes = Vec::new();
    let mut named_slots = Vec::new();
    let mut seen_providers: BTreeSet<&str> = BTreeSet::new();
    let mut has_default_content = false;
    let mut default_expected = 0usize;

    for child in &node.children {
        match child {
            Node::Slot(slot) => match &slot.kind {
                SlotNodeKind::Provider {
                    name,
                    name_span,
                    children,
                } => {
                    let is_duplicate = !seen_providers.insert(name.as_str());
                    let is_known = callee.named_outlets.contains(name.as_str());
                    if is_duplicate {
                        diagnostics.push(Diagnostic::coded(
                            "slot.duplicate",
                            format!(
                                "duplicate `slot({name})` content in call to `{}`",
                                callee.name
                            ),
                            slot.span,
                        ));
                        lowering.fail(
                            format!("duplicate slot provider `{name}` on `{}`", callee.name),
                            slot.span,
                        );
                    } else if !is_known {
                        diagnostics.push(Diagnostic::coded(
                            "slot.unknown",
                            format!("component `{}` has no `slot({name})` outlet", callee.name),
                            *name_span,
                        ));
                        lowering.fail(
                            format!("unknown slot `{name}` on `{}`", callee.name),
                            *name_span,
                        );
                    }
                    let mut slot_nodes = Vec::with_capacity(children.len());
                    for (c_idx, grand_child) in children.iter().enumerate() {
                        if let Some(child_id) = validate_and_collect_node(
                            cx,
                            grand_child,
                            &format!("{path}.slot({name})[{c_idx}]"),
                            scope,
                            in_for,
                            components,
                            local_by_id,
                            call_edges,
                            out,
                            styles,
                            node_styles,
                            lowering,
                            diagnostics,
                        ) {
                            slot_nodes.push(child_id);
                        }
                    }
                    if slot_nodes.len() != children.len() {
                        lowering.fail(format!("failed to lower slot `{name}` content"), slot.span);
                    }
                    if !is_duplicate && is_known {
                        named_slots.push(SlotContent::new(name.clone(), slot.span, slot_nodes));
                    }
                }
                SlotNodeKind::Outlet { .. } => {
                    has_default_content = true;
                    let d_idx = default_expected;
                    default_expected += 1;
                    if let Some(child_id) = validate_and_collect_node(
                        cx,
                        child,
                        &format!("{path}.{d_idx}"),
                        scope,
                        in_for,
                        components,
                        local_by_id,
                        call_edges,
                        out,
                        styles,
                        node_styles,
                        lowering,
                        diagnostics,
                    ) {
                        default_nodes.push(child_id);
                    }
                }
            },
            Node::Element(_) | Node::If(_) | Node::For(_) => {
                has_default_content = true;
                let d_idx = default_expected;
                default_expected += 1;
                if let Some(child_id) = validate_and_collect_node(
                    cx,
                    child,
                    &format!("{path}.{d_idx}"),
                    scope,
                    in_for,
                    components,
                    local_by_id,
                    call_edges,
                    out,
                    styles,
                    node_styles,
                    lowering,
                    diagnostics,
                ) {
                    default_nodes.push(child_id);
                }
            }
        }
    }

    if has_default_content && !callee.has_default_outlet {
        diagnostics.push(Diagnostic::coded(
            "element.children",
            format!("component `{}` has no default `slot` outlet", callee.name),
            node.span,
        ));
        lowering.fail(
            format!("unexpected default content on component `{}`", callee.name),
            node.span,
        );
    }

    if default_nodes.len() != default_expected {
        lowering.fail(
            format!("failed to lower default content of `{}`", callee.name),
            node.span,
        );
    } else if let Some(slot) = lowering.nodes.get_mut(node_id.index()) {
        slot.set_call_content(default_nodes, named_slots);
    } else {
        lowering.fail(
            format!("missing view node slot for `{}` during lowering", node.tag),
            node.span,
        );
    }

    Some(node_id)
}

#[allow(clippy::too_many_arguments)]
fn validate_and_collect_element(
    cx: &mut Cx<'_>,
    node: &ElementNode,
    spec: Option<&'static ElementSpec>,
    path: &str,
    scope: &Scope,
    in_for: bool,
    components: &ComponentScope,
    local_by_id: &BTreeMap<ComponentId, usize>,
    call_edges: &mut Vec<(usize, Span)>,
    out: &mut Vec<ViewBinding>,
    styles: &StyleTable,
    node_styles: &mut Vec<ResolvedStyle>,
    lowering: &mut ViewLowering<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<NodeId> {
    let is_text_input = spec.map(|s| s.kind) == Some(BuiltinElement::TextInput);
    let has_bind = is_text_input && node.named_args.iter().any(|arg| arg.name == "bind");
    let has_on_change = is_text_input && node.named_args.iter().any(|arg| arg.name == "on_change");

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
        } else if is_text_input && count == 0 && !has_bind {
            diagnostics.push(Diagnostic::coded(
                "element.arity",
                "element `TextInput` requires a value or `bind` argument",
                node.span,
            ));
            lowering.fail(
                "element `TextInput` requires a value or `bind` argument",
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
    let mut value: Option<TypedExpr> = None;
    let expects_label = matches!(
        spec.map(|s| s.kind),
        Some(BuiltinElement::Text | BuiltinElement::Button)
    );
    for (pos_idx, arg) in node.positional_args.iter().enumerate() {
        let checked = if pos_idx == 0 && expects_label {
            check_label(cx, arg, scope, diagnostics)
        } else if pos_idx == 0 && is_text_input {
            check_expr(
                cx,
                arg,
                Expected::Type(ValueType::String),
                scope,
                diagnostics,
            )
        } else {
            check_expr(cx, arg, Expected::Infer, scope, diagnostics)
        };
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
        } else if pos_idx == 0 && is_text_input {
            match coerce_checked(ValueType::String, checked) {
                Ok(Some(expr)) => value = Some(expr),
                Ok(None) => {
                    lowering.fail(
                        format!("failed to lower value expression on `{}`", node.tag),
                        arg.span,
                    );
                }
                Err(found) => {
                    diagnostics.push(Diagnostic::coded(
                        "type.mismatch",
                        format!(
                            "element `TextInput` value expects `string`, found `{}`",
                            cx.types.label(found)
                        ),
                        arg.span,
                    ));
                    lowering.fail(
                        format!("non-string value expression on `{}`", node.tag),
                        arg.span,
                    );
                }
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
    let mut style_plan = style::element_style(
        node,
        spec.map(|s| s.kind),
        styles,
        lowering.file.as_ref(),
        lowering.token_refs,
        diagnostics,
    );
    style_plan.prune_overridden_arguments();
    let style = style_plan.base;
    node_styles.push(style);
    let mut align: Option<Align> = None;
    let mut gap: Option<TypedExpr> = None;
    let mut placeholder: Option<TypedExpr> = None;
    let mut on_click: Option<ActionId> = None;
    let mut on_change: Option<ActionId> = None;
    let mut on_submit: Option<ActionId> = None;
    let mut surviving_bindings: BTreeMap<usize, BindingId> = BTreeMap::new();
    let mut node_bindings: Vec<BindingId> = Vec::new();
    for (index, arg) in node.named_args.iter().enumerate() {
        let is_duplicate = !seen_named.insert(arg.name.as_str());
        if is_duplicate {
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
                        cx,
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
                    check_expr(cx, &arg.value, Expected::Infer, scope, diagnostics);
                }
            }
            "weight" => {
                if supported_on_element {
                    if check_enum_arg(
                        cx,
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
                    check_expr(cx, &arg.value, Expected::Infer, scope, diagnostics);
                }
            }
            "gap" | "padding" | "width" | "height" | "size" => {
                let checked = check_expr(cx, &arg.value, Expected::Infer, scope, diagnostics);
                if let Some(ty) = checked.ty {
                    if supported_on_element && !ty.is_numeric() {
                        diagnostics.push(Diagnostic::coded(
                            "type.mismatch",
                            format!(
                                "argument `{}` expects a number, found `{}`",
                                arg.name,
                                cx.types.label(ty)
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
                let lowered_action = validate_action(
                    cx,
                    "on_click",
                    &arg.value,
                    &[],
                    scope,
                    arg.span,
                    diagnostics,
                );
                if supported_on_element {
                    if let Some((params, statements)) = lowered_action {
                        let action_id = ActionId::new(lowering.actions.len());
                        lowering.actions.push(Action::new(
                            action_id,
                            params,
                            statements,
                            arg.value.span,
                        ));
                        on_click = Some(action_id);
                    } else {
                        lowering.fail("failed to lower `on_click` action", arg.span);
                    }
                }
            }
            "on_change" => {
                let lowered_action = validate_action(
                    cx,
                    "on_change",
                    &arg.value,
                    &[ValueType::String],
                    scope,
                    arg.span,
                    diagnostics,
                );
                if supported_on_element && is_text_input {
                    if let Some((params, statements)) = lowered_action {
                        if !is_duplicate {
                            let action_id = ActionId::new(lowering.actions.len());
                            lowering.actions.push(Action::new(
                                action_id,
                                params,
                                statements,
                                arg.value.span,
                            ));
                            on_change = Some(action_id);
                        }
                    } else {
                        lowering.fail("failed to lower `on_change` action", arg.span);
                    }
                }
            }
            "on_submit" => {
                let lowered_action = validate_action(
                    cx,
                    "on_submit",
                    &arg.value,
                    &[],
                    scope,
                    arg.span,
                    diagnostics,
                );
                if supported_on_element && is_text_input {
                    if let Some((params, statements)) = lowered_action {
                        if !is_duplicate {
                            let action_id = ActionId::new(lowering.actions.len());
                            lowering.actions.push(Action::new(
                                action_id,
                                params,
                                statements,
                                arg.value.span,
                            ));
                            on_submit = Some(action_id);
                        }
                    } else {
                        lowering.fail("failed to lower `on_submit` action", arg.span);
                    }
                }
            }
            "placeholder" => {
                if supported_on_element && is_text_input {
                    let checked = check_expr(
                        cx,
                        &arg.value,
                        Expected::Type(ValueType::String),
                        scope,
                        diagnostics,
                    );
                    arg.value.collect_identifiers(&mut refs);
                    match coerce_checked(ValueType::String, checked) {
                        Ok(Some(expr)) => {
                            if !is_duplicate {
                                placeholder = Some(expr);
                            }
                        }
                        Ok(None) => {
                            lowering.fail("failed to lower `placeholder` expression", arg.span);
                        }
                        Err(found) => {
                            diagnostics.push(Diagnostic::coded(
                                "type.mismatch",
                                format!(
                                    "argument `placeholder` expects `string`, found `{}`",
                                    cx.types.label(found)
                                ),
                                arg.value.span,
                            ));
                            lowering.fail("non-string `placeholder` argument", arg.span);
                        }
                    }
                } else {
                    check_expr(cx, &arg.value, Expected::Infer, scope, diagnostics);
                }
            }
            "bind" => {
                if supported_on_element && is_text_input {
                    let has_conflict = !node.positional_args.is_empty() || has_on_change;
                    if has_conflict {
                        diagnostics.push(Diagnostic::coded(
                            "bind.conflict",
                            "`bind` cannot be combined with a positional value or `on_change`",
                            arg.span,
                        ));
                        lowering.fail("conflicting `bind` argument on `TextInput`", arg.span);
                    }
                    match &arg.value.kind {
                        ExprKind::Ident(name) => {
                            arg.value.collect_identifiers(&mut refs);
                            match scope.get(name) {
                                None => {
                                    if cx.themes.contains_key(name.as_str()) {
                                        diagnostics.push(Diagnostic::coded(
                                            "bind.target",
                                            format!(
                                                "cannot bind to theme `{name}`; `bind` requires a `state` field"
                                            ),
                                            arg.value.span,
                                        ));
                                    } else {
                                        diagnostics.push(Diagnostic::coded(
                                            "name.undefined",
                                            format!("undefined identifier `{name}`"),
                                            arg.value.span,
                                        ));
                                    }
                                    lowering.fail(
                                        format!("invalid `bind` target `{name}`"),
                                        arg.value.span,
                                    );
                                }
                                Some(PendingField {
                                    kind:
                                        ScopeEntryKind::Field {
                                            id,
                                            kind: FieldKind::State,
                                        },
                                    ty,
                                }) => match ty {
                                    Some(ValueType::String) => {
                                        if !has_conflict && !is_duplicate {
                                            value = Some(TypedExpr::new(
                                                ValueType::String,
                                                arg.value.span,
                                                TypedExprKind::FieldRead(*id),
                                            ));
                                            let action_id = ActionId::new(lowering.actions.len());
                                            let param_id = ParamId::new(0);
                                            let param = ActionParam::new(
                                                param_id,
                                                "text".to_string(),
                                                ValueType::String,
                                                arg.span,
                                            );
                                            let param_read = TypedExpr::new(
                                                ValueType::String,
                                                arg.span,
                                                TypedExprKind::ParamRead(param_id),
                                            );
                                            let assign = Assignment::new(
                                                *id,
                                                arg.value.span,
                                                param_read,
                                                arg.span,
                                            );
                                            lowering.actions.push(Action::new(
                                                action_id,
                                                vec![param],
                                                vec![ActionStmt::Assign(assign)],
                                                arg.span,
                                            ));
                                            on_change = Some(action_id);
                                        }
                                    }
                                    Some(other_ty) => {
                                        diagnostics.push(Diagnostic::coded(
                                            "type.mismatch",
                                            format!(
                                                "`bind` target `{name}` has type `{}`, expected `string`",
                                                cx.types.label(*other_ty)
                                            ),
                                            arg.value.span,
                                        ));
                                        lowering.fail(
                                            format!("non-string `bind` target `{name}`"),
                                            arg.value.span,
                                        );
                                    }
                                    None => {
                                        lowering.fail(
                                            format!("unresolved `bind` target `{name}`"),
                                            arg.value.span,
                                        );
                                    }
                                },
                                Some(PendingField {
                                    kind: ScopeEntryKind::Field { kind, .. },
                                    ..
                                }) => {
                                    let kind_label = match kind {
                                        FieldKind::Prop => "prop",
                                        FieldKind::Derived => "derived",
                                        FieldKind::Inject => "inject",
                                        FieldKind::State => "state",
                                    };
                                    diagnostics.push(Diagnostic::coded(
                                        "bind.target",
                                        format!(
                                            "cannot bind to `{kind_label}` field `{name}`; `bind` requires a `state` field"
                                        ),
                                        arg.value.span,
                                    ));
                                    lowering.fail(
                                        format!("non-state `bind` target `{name}`"),
                                        arg.value.span,
                                    );
                                }
                                Some(PendingField {
                                    kind: ScopeEntryKind::LoopVar { .. },
                                    ..
                                }) => {
                                    diagnostics.push(Diagnostic::coded(
                                        "bind.target",
                                        format!(
                                            "cannot bind to loop or pattern binding `{name}`; `bind` requires a `state` field"
                                        ),
                                        arg.value.span,
                                    ));
                                    lowering.fail(
                                        format!("loop/pattern `bind` target `{name}`"),
                                        arg.value.span,
                                    );
                                }
                                Some(PendingField {
                                    kind: ScopeEntryKind::Param { .. },
                                    ..
                                }) => {
                                    diagnostics.push(Diagnostic::coded(
                                        "bind.target",
                                        format!(
                                            "cannot bind to parameter `{name}`; `bind` requires a `state` field"
                                        ),
                                        arg.value.span,
                                    ));
                                    lowering.fail(
                                        format!("parameter `bind` target `{name}`"),
                                        arg.value.span,
                                    );
                                }
                            }
                        }
                        ExprKind::Error => {
                            lowering.fail("malformed `bind` target", arg.value.span);
                        }
                        _ => {
                            diagnostics.push(Diagnostic::coded(
                                "bind.target",
                                "`bind` target must be a `state` field name",
                                arg.value.span,
                            ));
                            check_expr(cx, &arg.value, Expected::Infer, scope, diagnostics);
                            lowering.fail("non-identifier `bind` target", arg.value.span);
                        }
                    }
                } else {
                    check_expr(cx, &arg.value, Expected::Infer, scope, diagnostics);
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
                check_expr(cx, &arg.value, Expected::Infer, scope, diagnostics);
            }
        }
    }

    let style_layers = if style_plan.layers.is_empty() {
        Vec::new()
    } else {
        lower_style_layers(
            cx,
            style_plan.layers,
            scope,
            &mut refs,
            lowering,
            diagnostics,
        )
    };

    let deps = filter_scope_deps(&refs, scope);
    if !deps.is_empty() {
        out.push(ViewBinding {
            node_path: path.to_string(),
            tag: node.tag.clone(),
            dependencies: deps,
        });
    }

    let map_length = |slot: Option<StyleLength>,
                      lowering: &mut ViewLowering<'_>|
     -> Option<NodeLength> {
        match slot {
            None => None,
            Some(StyleLength::Px(px)) => Some(NodeLength::Px(px)),
            Some(StyleLength::Token(token)) => Some(NodeLength::Token(token)),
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
        style.grow,
        style.shrink,
        style.min_width,
        style.max_width,
        style.min_height,
        style.max_height,
        style.opacity,
        style.clip,
        style.shadow,
    );

    if is_text_input && value.is_none() {
        lowering.fail(
            format!("element `{}` is missing a lowered value", node.tag),
            node.span,
        );
    }

    let node_id = spec.map(|spec| {
        let id = NodeId::new(lowering.nodes.len());
        lowering.nodes.push(ViewNode::new(
            id,
            node.span,
            ViewNodeKind::Element(Box::new(ElementViewNode::new(
                spec.kind,
                path.to_string(),
                node_style,
                style_layers,
                align,
                gap,
                label,
                value,
                placeholder,
                on_click,
                on_change,
                on_submit,
                Vec::new(),
                node_bindings,
            ))),
        ));
        id
    });

    let mut child_ids = Vec::with_capacity(node.children.len());
    for (idx, child) in node.children.iter().enumerate() {
        if let Some(child_id) = validate_and_collect_node(
            cx,
            child,
            &format!("{path}.{idx}"),
            scope,
            in_for,
            components,
            local_by_id,
            call_edges,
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
            slot.set_element_children(child_ids);
        } else {
            lowering.fail(
                format!("missing view node slot for `{}` during lowering", node.tag),
                node.span,
            );
        }
    }

    node_id
}

#[inline(never)]
fn lower_style_layers(
    cx: &mut Cx<'_>,
    layers: Vec<style::ResolvedStyleLayer<'_>>,
    scope: &Scope,
    refs: &mut Vec<String>,
    lowering: &mut ViewLowering<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<StyleLayer> {
    let mut lowered = Vec::with_capacity(layers.len());
    for layer in layers {
        let mut branches = Vec::with_capacity(layer.branches.len());
        for (cond_expr, patch) in layer.branches {
            cond_expr.collect_identifiers(refs);
            if let Some(cond) = data::check_bool_condition(cx, cond_expr, scope, diagnostics) {
                branches.push(StyleBranch::new(cond, NodeStyle::from_static(patch)));
            } else {
                lowering.fail(
                    "failed to lower conditional style condition",
                    cond_expr.span,
                );
            }
        }
        let else_style = layer.else_style.map(NodeStyle::from_static);
        let after = NodeStyle::from_static(layer.after);
        lowered.push(StyleLayer::new(branches, else_style, after));
    }
    lowered
}

fn check_enum_arg<'a>(
    cx: &mut Cx<'_>,
    arg_name: &str,
    expr: &'a Expr,
    allowed: &[&str],
    scope: &Scope,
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
            // The values of a conditional are usually enum names, which would each report
            // `name.undefined` if checked (RFC 0012: no cascade).
            if !matches!(expr.kind, ExprKind::If(_)) {
                check_expr(cx, expr, Expected::Infer, scope, diagnostics);
            }
            None
        }
    }
}

/// Check the label of a `Text` or `Button`, which displays `int`, `float`, `string` and
/// `bool` values only.
fn check_label(
    cx: &mut Cx<'_>,
    arg: &Expr,
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> CheckedExpr {
    let callback = match &arg.kind {
        ExprKind::Ident(name) => scope
            .get(name)
            .and_then(|field| field.ty)
            .filter(|ty| matches!(ty, ValueType::Action(_))),
        _ => None,
    };
    let checked = match callback {
        Some(ty) => CheckedExpr {
            ty: Some(ty),
            expr: None,
        },
        None => check_expr(cx, arg, Expected::Infer, scope, diagnostics),
    };
    match checked.ty {
        Some(ty) if !ty.is_scalar() => type_mismatch(
            format!(
                "a label displays only `int`, `float`, `string` and `bool` values, found `{}`",
                cx.types.label(ty)
            ),
            arg.span,
            diagnostics,
        ),
        _ => checked,
    }
}

fn validate_action(
    cx: &mut Cx<'_>,
    arg_name: &str,
    expr: &Expr,
    expected_params: &[ValueType],
    scope: &Scope,
    arg_span: Span,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<(Vec<ActionParam>, Vec<ActionStmt>)> {
    match &expr.kind {
        ExprKind::ActionBlock(block) => {
            validate_action_block(cx, expr.span, block, expected_params, scope, diagnostics)
        }
        ExprKind::Ident(name) => {
            if let Some(PendingField {
                kind: ScopeEntryKind::Field { id, .. },
                ty: Some(ValueType::Action(action_ty)),
            }) = scope.get(name)
            {
                let actual_params = cx.types.action_params(*action_ty);
                if actual_params == expected_params {
                    let mut params = Vec::with_capacity(expected_params.len());
                    let mut args = Vec::with_capacity(expected_params.len());
                    for (idx, &ty) in expected_params.iter().enumerate() {
                        let param_id = ParamId::new(idx);
                        let param_name = if expected_params.len() == 1 {
                            "text".to_string()
                        } else {
                            format!("p{idx}")
                        };
                        params.push(ActionParam::new(param_id, param_name, ty, expr.span));
                        args.push(TypedExpr::new(
                            ty,
                            expr.span,
                            TypedExprKind::ParamRead(param_id),
                        ));
                    }
                    return Some((
                        params,
                        vec![ActionStmt::Invoke(Invocation::new(
                            *id, expr.span, args, expr.span,
                        ))],
                    ));
                }
                let expected_ty = cx.types.action_of(expected_params);
                diagnostics.push(Diagnostic::coded(
                    "type.mismatch",
                    format!(
                        "forwarded callback `{name}` has type `{}`, expected `{}`",
                        cx.types.label(ValueType::Action(*action_ty)),
                        cx.types.label(expected_ty)
                    ),
                    arg_span,
                ));
                return None;
            }
            diagnostics.push(Diagnostic::coded(
                "action.context",
                format!("`{arg_name}` expects an action block or a matching callback prop"),
                arg_span,
            ));
            check_expr(cx, expr, Expected::Infer, scope, diagnostics);
            None
        }
        ExprKind::Error => None,
        _ => {
            diagnostics.push(Diagnostic::coded(
                "action.context",
                format!("`{arg_name}` expects an action block or a matching callback prop"),
                arg_span,
            ));
            check_expr(cx, expr, Expected::Infer, scope, diagnostics);
            None
        }
    }
}

/// Check an inline action block against `expected_params` and lower its parameters and
/// statements in source order.
fn validate_action_block(
    cx: &mut Cx<'_>,
    block_span: Span,
    block: &ActionBlock,
    expected_params: &[ValueType],
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<(Vec<ActionParam>, Vec<ActionStmt>)> {
    let count_matches = block.params.len() == expected_params.len();
    if !count_matches {
        let span = block.params_span.unwrap_or(block_span);
        diagnostics.push(Diagnostic::coded(
            "type.mismatch",
            format!(
                "action block declares {} parameter(s), expected {}",
                block.params.len(),
                expected_params.len()
            ),
            span,
        ));
    }

    let mut all_lowered = count_matches;
    let mut lowered_params = Vec::with_capacity(block.params.len());
    let owned_scope;
    let body_scope: &Scope = if block.params.is_empty() {
        scope
    } else {
        let mut local = scope.clone();
        for (idx, param) in block.params.iter().enumerate() {
            if local.contains_key(&param.name) {
                diagnostics.push(Diagnostic::coded(
                    "name.duplicate",
                    format!("parameter `{}` repeats an existing name", param.name),
                    param.span,
                ));
                all_lowered = false;
                continue;
            }
            let param_id = ParamId::new(idx);
            let ty = count_matches.then(|| expected_params[idx]);
            if let Some(ty) = ty {
                lowered_params.push(ActionParam::new(
                    param_id,
                    param.name.clone(),
                    ty,
                    param.span,
                ));
            }
            local.insert(
                param.name.clone(),
                PendingField {
                    kind: ScopeEntryKind::Param { id: param_id },
                    ty,
                },
            );
        }
        owned_scope = local;
        &owned_scope
    };

    let mut statements = Vec::with_capacity(block.stmts.len());
    for stmt in &block.stmts {
        match stmt {
            AstActionStmt::Assign(stmt) => {
                // The value of an assignment to a state field is checked against that field's type.
                let entry = body_scope.get(&stmt.target);
                let expected = match entry {
                    Some(PendingField {
                        kind:
                            ScopeEntryKind::Field {
                                kind: FieldKind::State,
                                ..
                            },
                        ty,
                    }) => Expected::resolved(*ty),
                    _ => Expected::Poisoned,
                };
                let checked = check_expr(cx, &stmt.value, expected, body_scope, diagnostics);
                match entry {
                    None => {
                        diagnostics.push(Diagnostic::coded(
                            "name.undefined",
                            format!("cannot assign to undefined field `{}`", stmt.target),
                            stmt.target_span,
                        ));
                        all_lowered = false;
                    }
                    Some(PendingField {
                        kind: ScopeEntryKind::Param { .. },
                        ..
                    }) => {
                        diagnostics.push(Diagnostic::coded(
                            "action.immutable",
                            format!(
                                "cannot assign to callback parameter `{}`; parameters are read-only",
                                stmt.target
                            ),
                            stmt.target_span,
                        ));
                        all_lowered = false;
                    }
                    Some(PendingField {
                        kind: ScopeEntryKind::LoopVar { .. },
                        ..
                    }) => {
                        diagnostics.push(Diagnostic::coded(
                            "action.immutable",
                            format!(
                                "cannot assign to loop variable `{}`; loop variables are read-only",
                                stmt.target
                            ),
                            stmt.target_span,
                        ));
                        all_lowered = false;
                    }
                    Some(PendingField {
                        kind: ScopeEntryKind::Field { kind, .. },
                        ..
                    }) if *kind != FieldKind::State => {
                        diagnostics.push(Diagnostic::coded(
                            "action.immutable",
                            format!(
                                "cannot mutate {:?} field `{}`; only `state` fields can be assigned",
                                kind, stmt.target
                            ),
                            stmt.target_span,
                        ));
                        all_lowered = false;
                    }
                    Some(PendingField {
                        kind: ScopeEntryKind::Field { id, .. },
                        ty: Some(target_ty),
                    }) => match coerce_checked(*target_ty, checked) {
                        Ok(Some(value)) => {
                            statements.push(ActionStmt::Assign(Assignment::new(
                                *id,
                                stmt.target_span,
                                value,
                                stmt.span,
                            )));
                        }
                        Ok(None) => {
                            all_lowered = false;
                        }
                        Err(rhs_ty) => {
                            diagnostics.push(Diagnostic::coded(
                                "type.mismatch",
                                format!(
                                    "cannot assign `{}` value to `state {}: {}`",
                                    cx.types.label(rhs_ty),
                                    stmt.target,
                                    cx.types.label(*target_ty)
                                ),
                                stmt.span,
                            ));
                            all_lowered = false;
                        }
                    },
                    Some(PendingField { ty: None, .. }) => {
                        all_lowered = false;
                    }
                }
            }
            AstActionStmt::Call(call) => {
                if let Some(inv) = check_call_stmt(cx, call, body_scope, diagnostics) {
                    statements.push(ActionStmt::Invoke(inv));
                } else {
                    all_lowered = false;
                }
            }
        }
    }
    all_lowered.then_some((lowered_params, statements))
}

/// Check a `name(args)` call statement inside an action block and lower it to an [`Invocation`].
fn check_call_stmt(
    cx: &mut Cx<'_>,
    call: &CallStmt,
    scope: &Scope,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<Invocation> {
    let (field_id, params) = match scope.get(&call.callee) {
        Some(PendingField {
            kind: ScopeEntryKind::Field { id, .. },
            ty: Some(ValueType::Action(action_ty)),
        }) => (*id, cx.types.action_params(*action_ty).to_vec()),
        Some(PendingField {
            kind: ScopeEntryKind::Param { .. },
            ..
        }) => {
            diagnostics.push(Diagnostic::coded(
                "call.unknown",
                format!("parameter `{}` is not a callback", call.callee),
                call.callee_span,
            ));
            for arg in &call.args {
                check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
            }
            return None;
        }
        Some(PendingField {
            kind: ScopeEntryKind::LoopVar { .. },
            ..
        }) => {
            diagnostics.push(Diagnostic::coded(
                "call.unknown",
                format!("loop variable `{}` is not a callback", call.callee),
                call.callee_span,
            ));
            for arg in &call.args {
                check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
            }
            return None;
        }
        Some(PendingField {
            kind: ScopeEntryKind::Field { .. },
            ty: Some(ty),
        }) => {
            diagnostics.push(Diagnostic::coded(
                "call.unknown",
                format!(
                    "field `{}` has type `{}` and is not a callback",
                    call.callee,
                    cx.types.label(*ty)
                ),
                call.callee_span,
            ));
            for arg in &call.args {
                check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
            }
            return None;
        }
        Some(PendingField {
            kind: ScopeEntryKind::Field { .. },
            ty: None,
        }) => {
            for arg in &call.args {
                check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
            }
            return None;
        }
        None if cx.records.contains_key(call.callee.as_str()) => {
            diagnostics.push(Diagnostic::coded(
                "call.unknown",
                format!(
                    "record `{}` is not a callback and cannot be invoked as a statement",
                    call.callee
                ),
                call.callee_span,
            ));
            for arg in &call.args {
                check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
            }
            return None;
        }
        None => {
            diagnostics.push(Diagnostic::coded(
                "name.undefined",
                format!("undefined callback `{}`", call.callee),
                call.callee_span,
            ));
            for arg in &call.args {
                check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
            }
            return None;
        }
    };

    let mut lowered = Some(Vec::with_capacity(params.len()));
    if call.args.len() != params.len() {
        diagnostics.push(Diagnostic::coded(
            "call.arity",
            format!(
                "callback `{}` takes {} argument(s), found {}",
                call.callee,
                params.len(),
                call.args.len()
            ),
            call.callee_span,
        ));
        for arg in &call.args {
            if arg.name.is_some() {
                diagnostics.push(Diagnostic::coded(
                    "element.arity",
                    format!("callback `{}` takes positional arguments only", call.callee),
                    arg.span,
                ));
            }
            check_expr(cx, &arg.value, Expected::Poisoned, scope, diagnostics);
        }
        return None;
    }

    for (arg, &param) in call.args.iter().zip(&params) {
        if arg.name.is_some() {
            diagnostics.push(Diagnostic::coded(
                "element.arity",
                format!("callback `{}` takes positional arguments only", call.callee),
                arg.span,
            ));
            lowered = None;
        }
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
                        call.callee,
                        cx.types.label(param),
                        cx.types.label(found)
                    ),
                    arg.span,
                ));
                lowered = None;
            }
        }
    }

    lowered.map(|args| Invocation::new(field_id, call.callee_span, args, call.span))
}

fn collect_typed_expr_fields(expr: &TypedExpr, out: &mut Vec<FieldId>) {
    let mut stack = vec![expr];
    while let Some(current) = stack.pop() {
        match current.kind() {
            TypedExprKind::Int(_)
            | TypedExprKind::Float(_)
            | TypedExprKind::Bool(_)
            | TypedExprKind::String(_)
            | TypedExprKind::ParamRead(_)
            | TypedExprKind::LoopRead(_)
            | TypedExprKind::Theme(_)
            | TypedExprKind::None => {}
            TypedExprKind::FieldRead(id) => out.push(*id),
            TypedExprKind::Binary { lhs, rhs, .. }
            | TypedExprKind::Compare { lhs, rhs, .. }
            | TypedExprKind::Logical { lhs, rhs, .. } => {
                stack.push(rhs);
                stack.push(lhs);
            }
            TypedExprKind::Unary { operand, .. }
            | TypedExprKind::IntToFloat(operand)
            | TypedExprKind::FieldGet {
                target: operand, ..
            }
            | TypedExprKind::ListLen(operand)
            | TypedExprKind::Some(operand)
            | TypedExprKind::OptionIsSome(operand)
            | TypedExprKind::OptionIsNone(operand) => stack.push(operand),
            TypedExprKind::Template(parts) => {
                for part in parts {
                    if let TemplatePart::Field { field, .. } = part {
                        out.push(*field);
                    }
                }
            }
            TypedExprKind::List(items) => stack.extend(items.iter().rev()),
            TypedExprKind::Record { fields, .. } => {
                stack.extend(fields.iter().rev().map(|(_, value)| value));
            }
            TypedExprKind::RecordWith { base, fields } => {
                stack.extend(fields.iter().rev().map(|(_, value)| value));
                stack.push(base);
            }
            TypedExprKind::ListAppend { list, item } => {
                stack.push(item);
                stack.push(list);
            }
            TypedExprKind::ListRemoveAt { list, index } => {
                stack.push(index);
                stack.push(list);
            }
            TypedExprKind::ListSetAt { list, index, item } => {
                stack.push(item);
                stack.push(index);
                stack.push(list);
            }
            TypedExprKind::OptionUnwrapOr { option, default } => {
                stack.push(default);
                stack.push(option);
            }
            TypedExprKind::If(if_expr) => {
                stack.push(if_expr.else_value());
                for branch in if_expr.branches().iter().rev() {
                    stack.push(branch.value());
                    stack.push(branch.condition());
                }
            }
        }
    }
}

fn filter_scope_deps(refs: &[String], scope: &Scope) -> Vec<String> {
    let mut unique = BTreeSet::new();
    for name in refs {
        if matches!(
            scope.get(name),
            Some(PendingField {
                kind: ScopeEntryKind::Field { .. },
                ..
            })
        ) {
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
        assert_eq!(
            nested_err_view.document.components[0].view[0]
                .as_element()
                .expect("element")
                .tag,
            "Column"
        );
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
                BuiltinElement::TextInput => "TextInput(\"hi\")".to_string(),
                BuiltinElement::ScrollView => "ScrollView {}".to_string(),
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
