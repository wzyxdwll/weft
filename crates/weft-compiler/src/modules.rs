use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use weft_syntax::{parse, Diagnostic, ParseOutput, Span};

use crate::style::{dependency_order, StyleProperty, StyleSource, StyleTrace};
use crate::{
    compile_with_imports, finalize_program, AnalysisOutput, LoweringError, ResolvedStyle,
    StyleTable,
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
                Component::CurDir => {}
                Component::Normal(name) => id.push(name),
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

#[derive(Clone, Copy)]
struct SourceQuery<'a> {
    component: usize,
    node: &'a [usize],
    property: StyleProperty,
}

/// Compile once and trace the winning write for a single slot in the entry component tree.
/// Nodes use zero-based child indices, starting with an index in the component's view.
/// An implicit default, an absent node or an invalid project has no source.
pub fn analyze_entry_with_style_source(
    resolver: &dyn SourceResolver,
    entry: &Path,
    component: usize,
    node: &[usize],
    property: StyleProperty,
) -> io::Result<(AnalysisOutput, Option<StyleSource>)> {
    let entry = resolver.identify(entry)?;
    analyze_reachable(
        resolver,
        &entry,
        &entry,
        Some(SourceQuery {
            component,
            node,
            property,
        }),
        true,
    )
}

fn analyze_reachable(
    resolver: &dyn SourceResolver,
    entry: &Path,
    selected: &Path,
    query: Option<SourceQuery<'_>>,
    emit_program: bool,
) -> io::Result<(AnalysisOutput, Option<StyleSource>)> {
    if entry
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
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
                    || id.components().any(|c| !matches!(c, Component::Normal(_)))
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
    Ok(compile_graph(loaded, selected, query, emit_program))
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
    query: Option<SourceQuery<'_>>,
    emit_program: bool,
) -> (AnalysisOutput, Option<StyleSource>) {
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
    let mut exports: Vec<BTreeMap<Arc<str>, Option<ResolvedStyle>>> = loaded
        .iter()
        .map(|m| {
            m.parsed
                .document
                .styles
                .iter()
                .map(|decl| {
                    (
                        Arc::from(decl.name.as_str()),
                        decl.public.then(ResolvedStyle::default),
                    )
                })
                .collect()
        })
        .collect();
    let mut diagnostics = Vec::new();
    let mut selected_module = None;
    let mut selected_lowered = None;
    let mut source = None;
    let mut origins = query.map(|_| vec![BTreeMap::<Arc<str>, StyleSource>::new(); loaded.len()]);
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
        let mut trace = query.map(|q| StyleTrace {
            property: q.property,
            file: m.file.clone(),
            names: BTreeMap::new(),
        });
        for (decl, target) in m.parsed.document.imports.iter().zip(&m.targets) {
            let Some(target) = target else { continue };
            for (name, span) in &decl.names {
                let (code, err) = match exports[*target].get_key_value(name.as_str()) {
                    Some((key, Some(style))) => {
                        if imports.insert(key.clone(), *style).is_none() {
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
                    Some((_, None)) => (
                        "module.private",
                        format!("cannot import private style `{name}`"),
                    ),
                    None => (
                        "module.missing_export",
                        format!("module does not export style `{name}`"),
                    ),
                };
                m.errors.push(Diagnostic::coded(code, err, *span));
            }
        }
        let compiled = compile_with_imports(
            &m.parsed.document,
            imports,
            std::mem::take(&mut m.errors),
            trace.as_mut(),
            Some(&m.file),
        );
        let mut module = compiled.module;
        if let (Some(trace), Some(origins), Some(query)) = (trace, &mut origins, query) {
            if i == selected {
                source = m
                    .parsed
                    .document
                    .components
                    .get(query.component)
                    .and_then(|c| {
                        let (&first, rest) = query.node.split_first()?;
                        rest.iter()
                            .try_fold(c.view.get(first)?, |node, &j| node.children.get(j))
                    })
                    .and_then(|n| trace.on_element(n));
            }
            origins[i] = trace.names;
        }
        for (name, exported) in &mut exports[i] {
            if exported.is_some() {
                *exported = module.visible_styles.get(name).copied();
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
        if i == selected {
            diagnostics.extend(module.diagnostics.iter().cloned());
            selected_module = Some(module);
            if emit_program {
                selected_lowered = Some(compiled.lowered);
            }
        } else {
            diagnostics.append(&mut module.diagnostics);
        }
    }
    let program = if emit_program {
        let entry_file = Arc::clone(&loaded[selected].file);
        let lowered = selected_lowered.unwrap_or_else(|| {
            Err(LoweringError::new(
                "entry module missing lowered components",
                Span::default(),
            ))
        });
        finalize_program(Some(entry_file), lowered, &mut diagnostics)
    } else {
        None
    };
    let source = if diagnostics.is_empty() { source } else { None };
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
        source,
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
