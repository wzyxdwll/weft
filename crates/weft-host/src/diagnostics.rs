//! Text formatting for syntax and semantic diagnostics.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use weft_syntax::{Diagnostic, Span};

use crate::write_line_safe;

/// Diagnostics produced while analyzing a `.wf` entry file and its reachable imports,
/// paired with the analyzed source texts so positions render without re-reading disk.
#[derive(Debug, Clone)]
pub struct Diagnostics {
    inner: Box<DiagnosticsInner>,
}

#[derive(Debug, Clone)]
struct DiagnosticsInner {
    typed_entry: PathBuf,
    canonical_entry: PathBuf,
    entry_id: PathBuf,
    diagnostics: Vec<Diagnostic>,
    sources: BTreeMap<Arc<Path>, Arc<str>>,
}

impl Diagnostics {
    pub(crate) fn new(
        typed_entry: PathBuf,
        canonical_entry: PathBuf,
        entry_id: PathBuf,
        diagnostics: Vec<Diagnostic>,
        sources: BTreeMap<Arc<Path>, Arc<str>>,
    ) -> Self {
        Self {
            inner: Box::new(DiagnosticsInner {
                typed_entry,
                canonical_entry,
                entry_id,
                diagnostics,
                sources,
            }),
        }
    }

    /// Entry path as supplied by the caller.
    pub fn typed_entry(&self) -> &Path {
        &self.inner.typed_entry
    }

    /// Canonical entry path resolved on disk when analysis ran.
    pub fn canonical_entry(&self) -> &Path {
        &self.inner.canonical_entry
    }

    /// Ordered diagnostics reported for the analyzed module graph.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.inner.diagnostics
    }

    /// Source texts captured during analysis, indexed by root-relative module path.
    pub fn sources(&self) -> &BTreeMap<Arc<Path>, Arc<str>> {
        &self.inner.sources
    }

    /// Write the diagnostics in Weft's standard text form (`<path>:<line>:<col>: error[<code>]: <message>`),
    /// one line per diagnostic, treating `BrokenPipe` cleanly.
    pub fn write_text(&self, out: &mut impl Write) -> io::Result<()> {
        write_diagnostics(
            &self.inner.diagnostics,
            &self.inner.sources,
            &self.inner.typed_entry,
            &self.inner.entry_id,
            out,
        )
    }
}

impl fmt::Display for Diagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut line_indices: HashMap<&Path, LineIndex> = HashMap::new();
        for (idx, diag) in self.inner.diagnostics.iter().enumerate() {
            if idx > 0 {
                f.write_str("\n")?;
            }
            let file = diag
                .file
                .as_deref()
                .unwrap_or(self.inner.entry_id.as_path());
            let source = self.inner.sources.get(file).map(|src| {
                let index = line_indices
                    .entry(file)
                    .or_insert_with(|| LineIndex::new(src));
                (src.as_ref(), &*index)
            });
            let display_path =
                display_diagnostic_path(&self.inner.typed_entry, &self.inner.entry_id, file);
            let line = format_text_diagnostic(
                &display_path,
                diag.code,
                Some(diag.span),
                &diag.message,
                source,
            );
            f.write_str(&line)?;
        }
        Ok(())
    }
}

struct LineIndex {
    line_starts: Vec<usize>,
}

impl LineIndex {
    fn new(src: &str) -> Self {
        let mut line_starts = vec![0];
        let bytes = src.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'\r' => {
                    if bytes.get(i + 1) == Some(&b'\n') {
                        i += 2;
                    } else {
                        i += 1;
                    }
                    line_starts.push(i);
                }
                b'\n' => {
                    i += 1;
                    line_starts.push(i);
                }
                _ => i += 1,
            }
        }
        Self { line_starts }
    }

    fn line_col(&self, src: &str, offset: usize) -> Option<(usize, usize)> {
        if offset > src.len() {
            return None;
        }
        let mut safe_offset = offset;
        while safe_offset > 0 && !src.is_char_boundary(safe_offset) {
            safe_offset -= 1;
        }
        let line_idx = self
            .line_starts
            .partition_point(|&start| start <= safe_offset)
            .saturating_sub(1);
        let line_start = self.line_starts[line_idx];
        let col = src[line_start..safe_offset].chars().count() + 1;
        Some((line_idx + 1, col))
    }
}

/// Resolve a root-relative diagnostic module path to a user-openable path derived from
/// the entry argument as typed (never exposing the canonical root).
fn display_diagnostic_path<'a>(
    typed_entry: &'a Path,
    entry_id: &Path,
    file: &Path,
) -> Cow<'a, Path> {
    if file == entry_id {
        return Cow::Borrowed(typed_entry);
    }
    match typed_entry.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => Cow::Owned(parent.join(file)),
        _ => Cow::Owned(file.to_path_buf()),
    }
}

fn format_text_diagnostic(
    path: &Path,
    code: &str,
    span: Option<Span>,
    message: &str,
    source: Option<(&str, &LineIndex)>,
) -> String {
    if let (Some(span), Some((src, index))) = (span, source) {
        if let Some((line, col)) = index.line_col(src, span.start) {
            return format!("{}:{line}:{col}: error[{code}]: {message}", path.display());
        }
    }
    format!("{}: error[{code}]: {message}", path.display())
}

/// Write diagnostics in Weft's standard text form (`<path>:<line>:<col>: error[<code>]: <message>`),
/// one line per diagnostic, treating `BrokenPipe` cleanly.
///
/// Used by `weft check`, `weft ast`, `weft ir`, `weft run`, `weft dev`, and embedded hosts so
/// every tool prints the same text lines.
pub fn write_diagnostics(
    diagnostics: &[Diagnostic],
    sources: &BTreeMap<Arc<Path>, Arc<str>>,
    typed_entry: &Path,
    entry_id: &Path,
    out: &mut impl Write,
) -> io::Result<()> {
    let mut line_indices: HashMap<&Path, LineIndex> = HashMap::new();
    for diag in diagnostics {
        let file = diag.file.as_deref().unwrap_or(entry_id);
        let source = sources.get(file).map(|src| {
            let index = line_indices
                .entry(file)
                .or_insert_with(|| LineIndex::new(src));
            (src.as_ref(), &*index)
        });
        let display_path = display_diagnostic_path(typed_entry, entry_id, file);
        let line = format_text_diagnostic(
            &display_path,
            diag.code,
            Some(diag.span),
            &diag.message,
            source,
        );
        write_line_safe(out, &line)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::dev::ProjectWatch;
    use crate::test_support::UniqueTempDir;
    use crate::{write_default_error, Error};

    #[test]
    fn display_diagnostic_path_uses_typed_entry_and_parent_join() {
        let entry_id = Path::new("app.wf");
        let import_rel = Path::new("lib").join("styles.wf");

        // Relative entry `proj/app.wf` prints as typed for entry, and parent.join(rel) for imports.
        let rel_entry = Path::new("proj/app.wf");
        assert_eq!(
            display_diagnostic_path(rel_entry, entry_id, entry_id).as_ref(),
            rel_entry
        );
        assert_eq!(
            display_diagnostic_path(rel_entry, entry_id, &import_rel).as_ref(),
            Path::new("proj").join(&import_rel)
        );

        // Bare entry file name has empty parent, so imports stay root-relative.
        let bare_entry = Path::new("app.wf");
        assert_eq!(
            display_diagnostic_path(bare_entry, entry_id, entry_id).as_ref(),
            bare_entry
        );
        assert_eq!(
            display_diagnostic_path(bare_entry, entry_id, &import_rel).as_ref(),
            import_rel
        );

        // Dot-prefixed relative entry preserves `./` prefix for entry and joins `.` for imports.
        let dot_entry = Path::new(".").join("app.wf");
        assert_eq!(
            display_diagnostic_path(&dot_entry, entry_id, entry_id).as_ref(),
            dot_entry
        );
        assert_eq!(
            display_diagnostic_path(&dot_entry, entry_id, &import_rel).as_ref(),
            Path::new(".").join(&import_rel)
        );
    }

    #[test]
    fn text_diagnostics_compute_positions_from_analyzed_revision_and_handle_spanless() {
        let dir = UniqueTempDir::new_in(&env::temp_dir());
        let lib_dir = dir.path.join("lib");
        fs::create_dir(&lib_dir).unwrap();
        let entry = dir.path.join("app.wf");
        let styles = lib_dir.join("styles.wf");

        let app_src =
            "import \"lib/styles.wf\" { card }\r\ncomponent App { view { Column.use(card) } }\r\n";
        let valid_styles = "pub style card { bg: #123 }\r\n";
        let broken_styles = "// 注释\r\npub style card { bg: #123 }\r\ncomponent Bad { view { Text(\"中😀 {missing}\") } }\r\n";
        fs::write(&entry, app_src).unwrap();
        fs::write(&styles, valid_styles).unwrap();

        let (mut watch, initial) = ProjectWatch::load(&entry);
        assert!(initial.is_ok());

        // Break the imported file so `watch.poll()` returns a reload diagnostic revision.
        fs::write(&styles, broken_styles).unwrap();
        let err = watch
            .poll()
            .expect("expected reload revision")
            .expect_err("expected reload diagnostics");

        // Mutate and remove files on disk BEFORE reporting to prove printing never re-reads disk.
        fs::write(&styles, "pub style card { bg: #fff }\n").unwrap();
        fs::remove_file(&styles).unwrap();
        fs::remove_file(&entry).unwrap();

        let mut rendered = Vec::new();
        write_default_error(&Error::Watch(err), &mut rendered);
        let rendered_text = String::from_utf8(rendered).unwrap();
        assert_eq!(rendered_text.lines().count(), 1, "{rendered_text}");
        let expected_prefix = format!(
            "{}:3:34: error[name.undefined]: ",
            dir.path.join("lib").join("styles.wf").display()
        );
        assert!(
            rendered_text.starts_with(&expected_prefix),
            "expected prefix `{expected_prefix}`, got `{rendered_text}`"
        );
        assert!(!rendered_text.contains(r"\\?\"), "{rendered_text}");

        // Without a span (or without source text), print `<path>: error[<code>]: <message>`.
        let spanless = format_text_diagnostic(
            Path::new("styles.wf"),
            "io.entry",
            None,
            "entry unreadable",
            None,
        );
        assert_eq!(spanless, "styles.wf: error[io.entry]: entry unreadable");

        let no_source = format_text_diagnostic(
            Path::new("styles.wf"),
            "name.undefined",
            Some(Span::new(0, 4)),
            "undefined",
            None,
        );
        assert_eq!(no_source, "styles.wf: error[name.undefined]: undefined");
    }
}
