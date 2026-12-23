use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component as PathComponent, Path, PathBuf};
use std::sync::Arc;

use weft_syntax::{parse, Diagnostic, ParseOutput, Span};

use crate::program::{format_path, Component, ComponentId, Context, Theme, ThemeId, ViewNodeKind};
use crate::style::{dependency_order, StyleProperty, StyleSource, StyleSources, StyleTrace};
use crate::theme::{check_token_ranges, ThemeRangeRecord, TokenRangeRef};
use crate::types::{RecordId, TypeTable};
use crate::{
    compile_with_imports, AnalysisOutput, ComponentScope, ComponentSignature, ContextInfo,
    ContextScope, ExecutableProgram, LoweringError, RecordScope, ResolvedStyle, StyleTable,
    ThemeScope,
};

pub(crate) const FILE_BYTES: usize = 1 << 20;
const GRAPH_BYTES: usize = 8 << 20;
const MAX_FILES: usize = 128;
const MAX_DEPTH: usize = 64;
const MAX_IMPORTS: usize = 4096;
const PATH_BYTES: usize = 1024;

/// Module IDs are normalized, root-relative paths. Implementations may canonicalize aliases.
/// The compiler owns bounded reads and UTF-8 validation for every resolver.
pub trait SourceResolver {
    fn identify(&self, path: &Path) -> io::Result<PathBuf> {
        let mut id = PathBuf::new();
        for part in path.components() {
            match part {
                PathComponent::CurDir => {}
                PathComponent::Normal(name) => id.push(name),
                _ => return Err(invalid("expected normalized root-relative module path")),
            }
        }
        Ok(id)
    }
    fn open(&self, id: &Path) -> io::Result<Box<dyn Read + '_>>;
}

#[derive(Default)]
pub struct MemoryResolver {
    pub files: BTreeMap<PathBuf, String>,
}

impl SourceResolver for MemoryResolver {
    fn open(&self, id: &Path) -> io::Result<Box<dyn Read + '_>> {
        let src = self.files.get(id).ok_or(io::ErrorKind::NotFound)?;
        Ok(Box::new(src.as_bytes()))
    }
}

pub struct FileResolver {
    root: PathBuf,
    entry: PathBuf,
}

impl FileResolver {
    pub fn new(entry: &Path) -> io::Result<Self> {
        let full = fs::canonicalize(entry)?;
        let name = full
            .file_name()
            .ok_or_else(|| invalid("expected entry file"))?;
        Ok(Self {
            root: full.parent().expect("file has parent").into(),
            entry: name.into(),
        })
    }

    pub fn entry(&self) -> &Path {
        &self.entry
    }

    /// Absolute canonical identity of the entry selected when this resolver was created.
    pub fn entry_path(&self) -> PathBuf {
        self.root.join(&self.entry)
    }

    pub fn read_entry(&self) -> io::Result<String> {
        let mut remaining = FILE_BYTES;
        read_source(self, self.entry(), &mut remaining)
    }
}

impl SourceResolver for FileResolver {
    fn identify(&self, path: &Path) -> io::Result<PathBuf> {
        let full = fs::canonicalize(self.root.join(path))?;
        full.strip_prefix(&self.root)
            .map(Path::to_owned)
            .map_err(|_| invalid("module path escapes the entry directory"))
    }

    fn open(&self, id: &Path) -> io::Result<Box<dyn Read + '_>> {
        let full = self.root.join(self.identify(id)?);
        let metadata = fs::metadata(&full)?;
        if !metadata.is_file() {
            return Err(invalid("expected a regular module file"));
        }
        if metadata.len() > FILE_BYTES as u64 {
            return Err(size_error());
        }
        Ok(Box::new(File::open(full)?))
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn size_error() -> io::Error {
    invalid("module or graph source byte limit exceeded")
}

/// Charge every byte read, including invalid UTF-8 and partial I/O failures.
fn read_source(
    resolver: &dyn SourceResolver,
    id: &Path,
    remaining: &mut usize,
) -> io::Result<String> {
    let limit = FILE_BYTES.min(*remaining);
    let mut bytes = Vec::new();
    let result = resolver
        .open(id)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes);
    *remaining = remaining.saturating_sub(bytes.len());
    result?;
    if bytes.len() > limit {
        return Err(size_error());
    }
    String::from_utf8(bytes).map_err(|_| invalid("module source must be UTF-8"))
}

fn portable_part(part: &str) -> bool {
    if part.ends_with([' ', '.'])
        || part.contains(|c: char| c.is_control() || "<>:\"|?*".contains(c))
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn import_path(owner: &Path, root: &Path, raw: &str) -> io::Result<PathBuf> {
    if raw.len() > PATH_BYTES {
        return Err(invalid("import path length limit exceeded"));
    }
    if raw.starts_with(['/', '\\']) || !raw.ends_with(".wf") {
        return Err(invalid("expected a relative .wf import path"));
    }
    let mut path = owner.parent().unwrap_or(root).to_owned();
    for part in raw.split(['/', '\\']) {
        match part {
            "." | "" => {}
            ".." if path != root && path.pop() => {}
            ".." => return Err(invalid("module path escapes the entry directory")),
            part if portable_part(part) => path.push(part),
            _ => return Err(invalid("invalid portable import path component")),
        }
    }
    if path.extension().is_none_or(|ext| ext != "wf") {
        return Err(invalid("expected a .wf file"));
    }
    Ok(path)
}

struct Loaded {
    file: Arc<Path>,
    source: Arc<str>,
    parsed: ParseOutput,
    targets: Vec<Option<usize>>,
    errors: Vec<Diagnostic>,
    depth: usize,
}

/// A name that a module declares at file level and that an `import` list can name.
#[derive(Clone)]
enum Export {
    /// `None` for a private style. Boxed to keep the other variants small.
    Style(Option<Box<ResolvedStyle>>),
    /// `id` is `None` until the declaring module is compiled, which an import sees only
    /// across a module cycle, and uses of the name then stay silent.
    Record { id: Option<RecordId>, public: bool },
    /// `sig` is `None` until the declaring module is compiled, which an import sees only
    /// across a module cycle, and calls to the name then stay silent and add no cycle edge.
    Component {
        sig: Option<Arc<ComponentSignature>>,
        public: bool,
    },
    /// `info` is `None` until the declaring module is compiled, which an import sees only
    /// across a module cycle, and `provide`/`inject` uses of the name then stay silent.
    Context {
        info: Option<ContextInfo>,
        public: bool,
    },
    /// `id` is `None` until the declaring module is compiled, which an import sees only
    /// across a module cycle, and references to the name then stay silent.
    Theme { id: Option<ThemeId>, public: bool },
}

impl Loaded {
    fn new(path: &Path, src: String, depth: usize) -> Self {
        let source: Arc<str> = Arc::from(src);
        let parsed = parse(&source);
        Self {
            file: Arc::from(path),
            source,
            targets: vec![None; parsed.document.imports.len()],
            parsed,
            errors: Vec::new(),
            depth,
        }
    }
}

pub fn analyze_file(entry: &Path) -> io::Result<AnalysisOutput> {
    let fs = FileResolver::new(entry)?;
    analyze_entry(&fs, fs.entry())
}

/// Analyze all reachable files. Entry I/O failure is returned directly. Import I/O and
/// language errors carry the owning source and span in the analysis result.
pub fn analyze_entry(resolver: &dyn SourceResolver, entry: &Path) -> io::Result<AnalysisOutput> {
    let entry = resolver.identify(entry)?;
    analyze_reachable(resolver, &entry, &entry, None, true).map(|(analysis, _)| analysis)
}

/// Analyze the same graph as [`analyze_entry`], returning the requested module's document
/// and IR with diagnostics from every reachable source. Both paths use the resolver's
/// namespace. The requested module must be readable and reachable from the entry.
/// Never carries an [`crate::ExecutableProgram`].
pub fn analyze_module(
    resolver: &dyn SourceResolver,
    entry: &Path,
    module: &Path,
) -> io::Result<AnalysisOutput> {
    let entry = resolver.identify(entry)?;
    let module = resolver.identify(module)?;
    analyze_reachable(resolver, &entry, &module, None, false).map(|(analysis, _)| analysis)
}

/// Compile once and record the winning write for `property` on every built-in element of every
/// component in every reachable module.
///
/// The returned [`StyleSources`] table is keyed by each element's normalized root-relative file
/// path and source [`Span`]. Elements using an implicit default have no entry, and an invalid
/// project returns an empty table.
pub fn analyze_entry_with_style_sources(
    resolver: &dyn SourceResolver,
    entry: &Path,
    property: StyleProperty,
) -> io::Result<(AnalysisOutput, StyleSources)> {
    let entry = resolver.identify(entry)?;
    analyze_reachable(resolver, &entry, &entry, Some(property), true)
}

fn analyze_reachable(
    resolver: &dyn SourceResolver,
    entry: &Path,
    selected: &Path,
    property: Option<StyleProperty>,
    emit_program: bool,
) -> io::Result<(AnalysisOutput, StyleSources)> {
    if entry
        .components()
        .any(|c| !matches!(c, PathComponent::Normal(_) | PathComponent::CurDir))
    {
        return Err(invalid("expected root-relative entry identity"));
    }
    let root = entry
        .parent()
        .ok_or_else(|| invalid("expected entry file"))?;
    let mut remaining = GRAPH_BYTES;
    let source = read_source(resolver, entry, &mut remaining)?;
    let mut loaded = vec![Loaded::new(entry, source, 1)];
    // Cache failed opens too. Aliases share the same byte and file budgets.
    let mut ids: HashMap<PathBuf, io::Result<usize>> = HashMap::from([(entry.to_owned(), Ok(0))]);
    let mut clauses = 0;
    let mut i = 0;
    while i < loaded.len() {
        for k in 0..loaded[i].targets.len() {
            let import = &loaded[i].parsed.document.imports[k];
            let span = import.span;
            if clauses == MAX_IMPORTS {
                loaded[i].errors.push(Diagnostic::coded(
                    "module.limit",
                    "module import clause limit exceeded",
                    span,
                ));
                break;
            }
            clauses += 1;
            let relative = import_path(&loaded[i].file, root, &import.path);
            let result = relative.and_then(|relative| {
                let id = resolver.identify(&relative)?;
                if !id.starts_with(root)
                    || id
                        .components()
                        .any(|c| !matches!(c, PathComponent::Normal(_)))
                    || id.extension().is_none_or(|ext| ext != "wf")
                {
                    return Err(invalid(
                        "canonical import must be a .wf file inside the entry directory",
                    ));
                }
                if let Some(known) = ids.get(&id) {
                    return copy_read_result(known);
                }
                if ids.len() == MAX_FILES {
                    return Err(invalid("module file count limit exceeded"));
                }
                let depth = loaded[i].depth + 1;
                if depth > MAX_DEPTH {
                    return Err(invalid("module import depth limit exceeded"));
                }
                let result = read_source(resolver, &id, &mut remaining).map(|src| {
                    let next = loaded.len();
                    loaded.push(Loaded::new(&id, src, depth));
                    next
                });
                ids.insert(id, copy_read_result(&result));
                result
            });
            match result {
                Ok(id) => loaded[i].targets[k] = Some(id),
                Err(e) => {
                    let path = &loaded[i].parsed.document.imports[k].path;
                    let message = format!("cannot import {path:?}: {e}");
                    loaded[i]
                        .errors
                        .push(Diagnostic::coded("module.import", message, span));
                }
            }
        }
        i += 1;
    }
    let selected = ids.remove(selected).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("module {selected:?} is not reachable from entry {entry:?}"),
        )
    })??;
    Ok(compile_graph(loaded, selected, property, emit_program))
}

fn copy_read_result(result: &io::Result<usize>) -> io::Result<usize> {
    result
        .as_ref()
        .copied()
        .map_err(|err| io::Error::new(err.kind(), err.to_string()))
}

fn compile_graph(
    mut loaded: Vec<Loaded>,
    selected: usize,
    property: Option<StyleProperty>,
    emit_program: bool,
) -> (AnalysisOutput, StyleSources) {
    let edges: Vec<Vec<(usize, Span)>> = loaded
        .iter()
        .map(|m| {
            m.targets
                .iter()
                .zip(&m.parsed.document.imports)
                .filter_map(|(id, import)| id.map(|id| (id, import.span)))
                .collect()
        })
        .collect();
    let order = dependency_order(&edges, |i, span| {
        loaded[i].errors.push(Diagnostic::coded(
            "module.cycle",
            "circular module import",
            span,
        ));
    });
    let mut heights = vec![1; loaded.len()];
    // Bind names before lowering values. A back edge already has a cycle diagnostic.
    // Public names on that edge must not also produce false missing-export errors.
    let mut exports: Vec<BTreeMap<Arc<str>, Export>> = loaded
        .iter()
        .map(|m| {
            let document = &m.parsed.document;
            let mut decls: Vec<(usize, &str, Export)> = Vec::with_capacity(
                document.styles.len()
                    + document.themes.len()
                    + document.records.len()
                    + document.contexts.len()
                    + document.components.len(),
            );
            for decl in &document.styles {
                decls.push((
                    decl.span.start,
                    decl.name.as_str(),
                    Export::Style(decl.public.then(Box::default)),
                ));
            }
            for decl in &document.themes {
                decls.push((
                    decl.span.start,
                    decl.name.as_str(),
                    Export::Theme {
                        id: None,
                        public: decl.public,
                    },
                ));
            }
            for decl in &document.records {
                decls.push((
                    decl.span.start,
                    decl.name.as_str(),
                    Export::Record {
                        id: None,
                        public: decl.public,
                    },
                ));
            }
            for decl in &document.contexts {
                decls.push((
                    decl.span.start,
                    decl.name.as_str(),
                    Export::Context {
                        info: None,
                        public: decl.public,
                    },
                ));
            }
            for decl in &document.components {
                decls.push((
                    decl.span.start,
                    decl.name.as_str(),
                    Export::Component {
                        sig: None,
                        public: decl.public,
                    },
                ));
            }
            decls.sort_by_key(|&(start, ..)| start);
            let mut names = BTreeMap::new();
            // A declaration that repeats an earlier declaration's name is reported in its own
            // module and does not overwrite the earlier export slot.
            for (_, name, export) in decls {
                names.entry(Arc::from(name)).or_insert(export);
            }
            names
        })
        .collect();
    // One type table for the whole graph, so a type means the same in every module.
    let mut types = TypeTable::default();
    let mut lowered_contexts: Vec<Context> = Vec::new();
    let mut next_context_id = 0usize;
    let mut lowered_themes: Vec<Theme> = Vec::new();
    let mut next_theme_id = 0usize;
    let mut graph_theme_records: Vec<ThemeRangeRecord> = Vec::new();
    let mut graph_token_refs: Vec<TokenRangeRef> = Vec::new();
    let mut diagnostics = Vec::new();
    let mut selected_module = None;
    let mut next_component_id = 0usize;
    let mut lowered_by_module: Vec<Option<Result<Vec<Component>, LoweringError>>> =
        (0..loaded.len()).map(|_| None).collect();
    let mut visible_themes_by_module: Vec<BTreeMap<Arc<str>, ThemeId>> =
        (0..loaded.len()).map(|_| BTreeMap::new()).collect();
    let mut style_sources = StyleSources::default();
    let mut origins =
        property.map(|_| vec![BTreeMap::<Arc<str>, StyleSource>::new(); loaded.len()]);
    for i in order {
        let m = &mut loaded[i];
        // Breadth-first loading bounds I/O depth. This second pass includes longer
        // paths to a shared dependency that was first discovered by a shortcut.
        for &(target, span) in &edges[i] {
            let height = heights[target] + 1;
            if height > MAX_DEPTH && heights[i] <= MAX_DEPTH {
                m.errors.push(Diagnostic::coded(
                    "module.limit",
                    "module import depth limit exceeded",
                    span,
                ));
            }
            heights[i] = heights[i].max(height);
        }
        let mut imports = StyleTable::new();
        let mut record_imports = RecordScope::new();
        let mut component_imports = ComponentScope::new();
        let mut context_imports = ContextScope::new();
        let mut theme_imports = ThemeScope::new();
        let mut trace = property.map(|property| StyleTrace {
            property,
            file: m.file.clone(),
            names: BTreeMap::new(),
        });
        for (decl, target) in m.parsed.document.imports.iter().zip(&m.targets) {
            let Some(target) = target else { continue };
            for (name, span) in &decl.names {
                let (code, err) = match exports[*target].get_key_value(name.as_str()) {
                    Some((key, Export::Style(Some(_))))
                        if record_imports.contains_key(key)
                            || component_imports.contains_key(key)
                            || context_imports.contains_key(key)
                            || theme_imports.contains_key(key) =>
                    {
                        ("name.duplicate", format!("`{name}` is already imported"))
                    }
                    Some((key, Export::Style(Some(style)))) => {
                        if imports.insert(key.clone(), **style).is_none() {
                            if let (Some(trace), Some(origins)) = (&mut trace, &origins) {
                                if let Some(writer) = origins[*target].get(key) {
                                    trace.names.insert(key.clone(), writer.clone());
                                }
                            }
                            continue;
                        }
                        (
                            "style.duplicate",
                            format!("duplicate style binding `{name}`"),
                        )
                    }
                    Some((key, Export::Record { id, public: true })) => {
                        if !imports.contains_key(key)
                            && !record_imports.contains_key(key)
                            && !component_imports.contains_key(key)
                            && !context_imports.contains_key(key)
                            && !theme_imports.contains_key(key)
                        {
                            record_imports.insert(key.clone(), *id);
                            continue;
                        }
                        ("name.duplicate", format!("`{name}` is already imported"))
                    }
                    Some((key, Export::Component { sig, public: true })) => {
                        if !imports.contains_key(key)
                            && !record_imports.contains_key(key)
                            && !component_imports.contains_key(key)
                            && !context_imports.contains_key(key)
                            && !theme_imports.contains_key(key)
                        {
                            component_imports.insert(key.clone(), sig.clone());
                            continue;
                        }
                        ("name.duplicate", format!("`{name}` is already imported"))
                    }
                    Some((key, Export::Context { info, public: true })) => {
                        if !imports.contains_key(key)
                            && !record_imports.contains_key(key)
                            && !component_imports.contains_key(key)
                            && !context_imports.contains_key(key)
                            && !theme_imports.contains_key(key)
                        {
                            context_imports.insert(key.clone(), *info);
                            continue;
                        }
                        ("name.duplicate", format!("`{name}` is already imported"))
                    }
                    Some((key, Export::Theme { id, public: true })) => {
                        if !imports.contains_key(key)
                            && !record_imports.contains_key(key)
                            && !component_imports.contains_key(key)
                            && !context_imports.contains_key(key)
                            && !theme_imports.contains_key(key)
                        {
                            theme_imports.insert(key.clone(), *id);
                            continue;
                        }
                        ("name.duplicate", format!("`{name}` is already imported"))
                    }
                    Some((_, Export::Style(None))) => (
                        "module.private",
                        format!("cannot import private style `{name}`"),
                    ),
                    Some((_, Export::Record { public: false, .. })) => (
                        "module.private",
                        format!("cannot import private record `{name}`"),
                    ),
                    Some((_, Export::Component { public: false, .. })) => (
                        "module.private",
                        format!("cannot import private component `{name}`"),
                    ),
                    Some((_, Export::Context { public: false, .. })) => (
                        "module.private",
                        format!("cannot import private context `{name}`"),
                    ),
                    Some((_, Export::Theme { public: false, .. })) => (
                        "module.private",
                        format!("cannot import private theme `{name}`"),
                    ),
                    None => (
                        "module.missing_export",
                        format!("module does not export `{name}`"),
                    ),
                };
                m.errors.push(Diagnostic::coded(code, err, *span));
            }
        }
        let compiled = compile_with_imports(
            &m.parsed.document,
            imports,
            record_imports,
            component_imports,
            context_imports,
            theme_imports,
            std::mem::take(&mut m.errors),
            trace.as_mut(),
            Some(&m.file),
            &mut types,
            &mut lowered_contexts,
            &mut next_context_id,
            &mut lowered_themes,
            &mut next_theme_id,
            &mut graph_theme_records,
            &mut graph_token_refs,
            &mut next_component_id,
        );
        let mut module = compiled.module;
        if let (Some(trace), Some(origins)) = (trace, &mut origins) {
            trace.collect_document(&m.parsed.document, &mut style_sources);
            origins[i] = trace.names;
        }
        for (name, exported) in &mut exports[i] {
            if matches!(exported, Export::Style(Some(_))) {
                *exported = Export::Style(module.visible_styles.get(name).copied().map(Box::new));
            }
        }
        for (name, record, _) in &compiled.records {
            if let Some(Export::Record { id, .. }) = exports[i].get_mut(name) {
                *id = Some(*record);
            }
        }
        for (name, info) in &compiled.contexts {
            if let Some(Export::Context { info: slot, .. }) = exports[i].get_mut(name) {
                *slot = Some(*info);
            }
        }
        for (name, theme_id) in &compiled.themes {
            if let Some(Export::Theme { id: slot, .. }) = exports[i].get_mut(name) {
                *slot = Some(*theme_id);
            }
        }
        for (name, sig) in &compiled.components {
            if let Some(Export::Component { sig: slot, .. }) = exports[i].get_mut(name) {
                *slot = Some(Arc::clone(sig));
            }
        }
        for d in m
            .parsed
            .diagnostics
            .iter_mut()
            .chain(&mut module.diagnostics)
        {
            d.file = Some(Arc::clone(&m.file));
        }
        diagnostics.append(&mut m.parsed.diagnostics);
        if emit_program {
            lowered_by_module[i] = Some(compiled.lowered);
            visible_themes_by_module[i] = compiled.visible_themes;
        }
        if i == selected {
            diagnostics.extend(module.diagnostics.iter().cloned());
            selected_module = Some(module);
        } else {
            diagnostics.append(&mut module.diagnostics);
        }
    }
    let mut range_diags = Vec::new();
    check_token_ranges(&graph_theme_records, &graph_token_refs, &mut range_diags);
    if let Some(selected_mod) = selected_module.as_mut() {
        let selected_file = loaded[selected].file.as_ref();
        for d in &range_diags {
            if d.file.as_deref() == Some(selected_file) {
                selected_mod.diagnostics.push(d.clone());
            }
        }
    }
    diagnostics.append(&mut range_diags);
    let program = if emit_program {
        finalize_graph_program(
            selected,
            &loaded,
            lowered_by_module,
            visible_themes_by_module,
            next_component_id,
            types,
            lowered_contexts,
            lowered_themes,
            &mut diagnostics,
        )
    } else {
        None
    };
    let style_sources = if diagnostics.is_empty() {
        style_sources
    } else {
        StyleSources::default()
    };
    let document = std::mem::take(&mut loaded[selected].parsed.document);
    let sources = loaded.into_iter().map(|m| (m.file, m.source)).collect();
    (
        AnalysisOutput {
            document,
            module: selected_module.expect("selected module has a graph node"),
            diagnostics,
            sources,
            program,
        },
        style_sources,
    )
}

#[allow(clippy::too_many_arguments)]
fn finalize_graph_program(
    entry_module: usize,
    loaded: &[Loaded],
    lowered_by_module: Vec<Option<Result<Vec<Component>, LoweringError>>>,
    visible_themes_by_module: Vec<BTreeMap<Arc<str>, ThemeId>>,
    provisional_count: usize,
    types: TypeTable,
    contexts: Vec<Context>,
    themes: Vec<Theme>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<ExecutableProgram> {
    if !diagnostics.is_empty() {
        return None;
    }
    let mut by_provisional: Vec<Option<(usize, usize, Component)>> =
        (0..provisional_count).map(|_| None).collect();
    let mut entry_prov_ids: Vec<ComponentId> = Vec::new();
    for (mod_idx, slot) in lowered_by_module.into_iter().enumerate() {
        let Some(result) = slot else {
            let mut diag = Diagnostic::coded(
                "internal.lowering",
                "module missing lowered components",
                Span::default(),
            );
            diag.file = Some(Arc::clone(&loaded[mod_idx].file));
            diagnostics.push(diag);
            return None;
        };
        let components = match result {
            Ok(components) => components,
            Err(err) => {
                let mut diag = Diagnostic::coded("internal.lowering", err.message, err.span);
                diag.file = Some(Arc::clone(&loaded[mod_idx].file));
                diagnostics.push(diag);
                return None;
            }
        };
        for (local_idx, comp) in components.into_iter().enumerate() {
            let prov_id = comp.id();
            if mod_idx == entry_module {
                entry_prov_ids.push(prov_id);
            }
            by_provisional[prov_id.index()] = Some((mod_idx, local_idx, comp));
        }
    }

    // Collect every non-entry component transitively reached from the entry file's components.
    let mut visited = vec![false; provisional_count];
    let mut queue = VecDeque::new();
    let mut reached_non_entry: Vec<(usize, usize, ComponentId)> = Vec::new();
    for &prov_id in &entry_prov_ids {
        visited[prov_id.index()] = true;
        queue.push_back(prov_id);
    }
    while let Some(prov_id) = queue.pop_front() {
        let (_, _, comp) = by_provisional[prov_id.index()]
            .as_ref()
            .expect("provisional component id exists");
        for node in comp.nodes() {
            if let ViewNodeKind::Call(call) = node.kind() {
                let callee = call.callee();
                if !visited[callee.index()] {
                    visited[callee.index()] = true;
                    let (mod_idx, local_idx, _) = by_provisional[callee.index()]
                        .as_ref()
                        .expect("callee provisional id exists");
                    if *mod_idx != entry_module {
                        reached_non_entry.push((*mod_idx, *local_idx, callee));
                    }
                    queue.push_back(callee);
                }
            }
        }
    }

    // Entry components come first in source order, then reached non-entry components ordered
    // by root-relative path with `/` separators and then by source order.
    let slash_paths: Vec<String> = loaded
        .iter()
        .map(|m| format_path(&m.file).into_owned())
        .collect();
    reached_non_entry.sort_by(|&(a_mod, a_local, _), &(b_mod, b_local, _)| {
        slash_paths[a_mod]
            .cmp(&slash_paths[b_mod])
            .then_with(|| a_local.cmp(&b_local))
    });

    let mut final_order = Vec::with_capacity(entry_prov_ids.len() + reached_non_entry.len());
    final_order.extend_from_slice(&entry_prov_ids);
    final_order.extend(reached_non_entry.into_iter().map(|(_, _, id)| id));

    let mut remap: Vec<Option<ComponentId>> = vec![None; provisional_count];
    for (new_idx, &prov_id) in final_order.iter().enumerate() {
        remap[prov_id.index()] = Some(ComponentId::new(new_idx));
    }

    let mut final_components = Vec::with_capacity(final_order.len());
    for prov_id in final_order {
        let (_, _, mut comp) = by_provisional[prov_id.index()]
            .take()
            .expect("component appears once in final order");
        comp.remap_component_ids(&remap);
        final_components.push(comp);
    }

    let file_visible_themes: BTreeMap<Arc<Path>, BTreeMap<Arc<str>, ThemeId>> = loaded
        .iter()
        .zip(visible_themes_by_module)
        .map(|(m, visible)| (Arc::clone(&m.file), visible))
        .collect();
    let entry_file = Arc::clone(&loaded[entry_module].file);
    Some(
        ExecutableProgram::new(Some(entry_file), final_components)
            .with_types(types)
            .with_contexts(contexts)
            .with_themes(themes)
            .with_file_visible_themes(file_visible_themes),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selecting_a_module_requires_a_readable_reachable_file() {
        let entry = Path::new("app.wf");
        let loaded = Path::new("loaded.wf");
        let oversized = Path::new("oversized.wf");
        let unrelated = Path::new("unrelated.wf");
        let resolver = MemoryResolver {
            files: [
                (
                    entry.into(),
                    r#"import "loaded.wf" { s } import "oversized.wf" { x }"#.into(),
                ),
                (loaded.into(), "pub style s {}".into()),
                (oversized.into(), " ".repeat(FILE_BYTES + 1)),
                (unrelated.into(), "style t {}".into()),
            ]
            .into(),
        };
        let output = analyze_module(&resolver, entry, loaded).unwrap();
        assert_eq!(output.document.styles[0].name, "s");
        assert!(output.module.visible_styles.contains_key("s"));
        assert_eq!(output.diagnostics.len(), 1);
        assert_eq!(output.diagnostics[0].file.as_deref(), Some(entry));
        assert!(output.diagnostics[0].message.contains("byte limit"));
        assert_eq!(
            analyze_module(&resolver, entry, oversized)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            analyze_module(&resolver, entry, unrelated)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn invalid_import_paths_escape_control_characters_in_diagnostics() {
        let entry = Path::new("app.wf");
        let path = "tab\there.wf";
        let source = format!("import \"{path}\" {{ x }}");
        let resolver = MemoryResolver {
            files: [(entry.into(), source)].into(),
        };
        let output = analyze_entry(&resolver, entry).unwrap();
        assert_eq!(output.diagnostics.len(), 1);
        assert!(output.diagnostics[0].message.contains(r#""tab\there.wf""#));
        assert!(!output.diagnostics[0].message.chars().any(char::is_control));
    }

    #[test]
    fn failed_modules_share_one_bounded_read_and_charge_the_graph_budget() {
        use std::cell::{Cell, RefCell};
        use std::io::Cursor;
        struct Fixture {
            entry: String,
            opens: Cell<usize>,
            bytes: RefCell<Vec<(String, usize)>>,
        }
        struct CountingReader<'a> {
            id: String,
            src: io::Take<io::Repeat>,
            counts: &'a RefCell<Vec<(String, usize)>>,
            total: usize,
        }
        impl Read for CountingReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = self.src.read(buf)?;
                self.total += n;
                Ok(n)
            }
        }
        impl Drop for CountingReader<'_> {
            fn drop(&mut self) {
                self.counts.borrow_mut().push((self.id.clone(), self.total));
            }
        }
        impl SourceResolver for Fixture {
            fn open(&self, id: &Path) -> io::Result<Box<dyn Read + '_>> {
                if id == Path::new("app.wf") {
                    return Ok(Box::new(Cursor::new(self.entry.as_bytes())));
                }
                self.opens.set(self.opens.get() + 1);
                Ok(Box::new(CountingReader {
                    id: id.display().to_string(),
                    src: io::repeat(255).take(FILE_BYTES as u64),
                    total: 0,
                    counts: &self.bytes,
                }))
            }
        }
        let repeat = r#"import "0.wf" { absent } "#;
        let mut entry = repeat.repeat(100);
        for i in 1..10 {
            entry.push_str(&format!("import \"{i}.wf\" {{ absent }} "));
        }
        let fixture = Fixture {
            entry,
            opens: Cell::new(0),
            bytes: RefCell::default(),
        };
        let out = analyze_entry(&fixture, Path::new("app.wf")).unwrap();
        assert_eq!(fixture.opens.get(), 10);
        assert!(out.diagnostics.iter().any(|d| d.message.contains("UTF-8")));
        assert!(out
            .diagnostics
            .iter()
            .any(|d| d.message.contains("byte limit")));
        let counts = fixture.bytes.borrow();
        assert_eq!(counts.last().unwrap().1, 1); // Only the oversize sentinel after the budget is full.
        let total: usize = counts.iter().map(|(_, n)| n).sum();
        assert!(total + fixture.entry.len() <= GRAPH_BYTES + 10);
    }

    #[test]
    fn module_depth_limit_includes_shared_suffixes_discovered_by_shortcuts() {
        fn chain(n: usize, shortcut: bool) -> Vec<Diagnostic> {
            let mut memory = MemoryResolver::default();
            for i in 0..n {
                let mut src = format!("pub style s{i} {{}} ");
                if shortcut && i == 0 {
                    src.push_str(&format!("import \"{}.wf\" {{ s{} }} ", n - 1, n - 1));
                }
                if i + 1 < n {
                    src.push_str(&format!("import \"{}.wf\" {{ s{} }}", i + 1, i + 1));
                }
                memory.files.insert(format!("{i}.wf").into(), src);
            }
            analyze_entry(&memory, Path::new("0.wf"))
                .unwrap()
                .diagnostics
        }
        for shortcut in [false, true] {
            assert!(chain(MAX_DEPTH, shortcut).is_empty());
            assert!(chain(MAX_DEPTH + 1, shortcut)
                .iter()
                .any(|d| d.message.contains("depth limit")));
        }
    }

    #[test]
    fn file_count_and_clause_limits_are_inclusive() {
        let mut memory = MemoryResolver::default();
        let mut entry = String::new();
        for i in 1..=MAX_FILES {
            memory
                .files
                .insert(format!("{i}.wf").into(), format!("pub style s{i} {{}}"));
            entry.push_str(&format!("import \"{i}.wf\" {{ s{i} }}\n"));
            if i == MAX_FILES - 1 {
                memory.files.insert("app.wf".into(), entry.clone());
                assert!(analyze_entry(&memory, Path::new("app.wf"))
                    .unwrap()
                    .diagnostics
                    .is_empty());
            }
        }
        memory.files.insert("app.wf".into(), entry);
        let out = analyze_entry(&memory, Path::new("app.wf")).unwrap();
        assert!(out
            .diagnostics
            .iter()
            .any(|d| d.message.contains("file count limit")));

        let mut entry = String::new();
        let mut styles = String::new();
        for i in 0..=MAX_IMPORTS {
            styles.push_str(&format!("pub style n{i} {{}}\n"));
            entry.push_str(&format!("import \"styles.wf\" {{ n{i} }}\n"));
            if i == MAX_IMPORTS - 1 {
                memory.files.insert("styles.wf".into(), styles.clone());
                memory.files.insert("app.wf".into(), entry.clone());
                assert!(analyze_entry(&memory, Path::new("app.wf"))
                    .unwrap()
                    .diagnostics
                    .is_empty());
            }
        }
        memory.files.insert("styles.wf".into(), styles);
        memory.files.insert("app.wf".into(), entry);
        let out = analyze_entry(&memory, Path::new("app.wf")).unwrap();
        assert!(out
            .diagnostics
            .iter()
            .any(|d| d.message.contains("clause limit")));
    }

    #[test]
    fn enforces_file_and_total_byte_limits_before_parsing() {
        let mut memory = MemoryResolver::default();
        let entry = Path::new("app.wf");
        let exact = " ".repeat(FILE_BYTES);
        memory.files.insert(entry.into(), exact.clone());
        assert!(analyze_entry(&memory, entry)
            .unwrap()
            .diagnostics
            .is_empty());
        memory.files.insert(entry.into(), format!("{exact} "));
        assert!(analyze_entry(&memory, entry).is_err());
        assert!(!crate::analyze_source(&memory.files[entry])
            .diagnostics
            .is_empty());

        // Fill the budget exactly including the entry, then cross it by one byte.
        let count = GRAPH_BYTES / FILE_BYTES;
        let mut app = String::new();
        for i in 1..=count {
            app.push_str(&format!("import \"{i}.wf\" {{ s{i} }}\n"));
            let mut doc = format!("pub style s{i} {{}}");
            if i < count {
                doc.push_str(&" ".repeat(FILE_BYTES - doc.len()));
            }
            memory.files.insert(format!("{i}.wf").into(), doc);
        }
        let last: PathBuf = format!("{count}.wf").into();
        let remaining = FILE_BYTES - app.len() - memory.files[&last].len();
        memory
            .files
            .get_mut(&last)
            .unwrap()
            .push_str(&" ".repeat(remaining));
        memory.files.insert(entry.into(), app);
        assert!(analyze_entry(&memory, entry)
            .unwrap()
            .diagnostics
            .is_empty());
        memory.files.get_mut(&last).unwrap().push(' ');
        let err = analyze_entry(&memory, entry).unwrap().diagnostics;
        assert_eq!(err.len(), 1);
        assert!(err[0].message.contains("byte limit"));
    }
}
