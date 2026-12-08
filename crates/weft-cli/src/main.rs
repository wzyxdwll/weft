mod app;
mod args;
mod dev;
mod json;

use args::Command;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::ffi::OsString;
#[cfg(test)]
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use weft_compiler::program::ComponentId;
use weft_compiler::{
    analyze_entry, analyze_entry_with_style_sources, ExecutableProgram, FileResolver,
};
use weft_syntax::{parse, Span};

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().collect();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    run_cli(&args, &mut stdout, &mut stderr)
}

/// Escape embedded CR/LF line breaks so runtime CLI error diagnostics stay strictly single-line
/// (terminated by a single `\n`) while preserving full upstream multiline error context.
fn sanitize_single_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out
}

/// Write formatted output while treating `BrokenPipe` cleanly instead of panicking.
fn write_line_safe(writer: &mut impl Write, text: &str) -> io::Result<()> {
    match writeln!(writer, "{text}") {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(err),
    }
}

fn run_cli(args: &[OsString], stdout: &mut impl Write, stderr: &mut impl Write) -> ExitCode {
    run_cli_with_runner(args, stdout, stderr, app::run_component)
}

fn run_cli_with_runner<F>(
    args: &[OsString],
    stdout: &mut impl Write,
    stderr: &mut impl Write,
    run_component: F,
) -> ExitCode
where
    F: FnOnce(Arc<ExecutableProgram>, ComponentId) -> Result<(), String>,
{
    let invocation = match args::parse(args) {
        Ok(options) => options,
        Err(message) => {
            let _ = write_line_safe(stderr, &format!("error: {message}"));
            print_usage(stderr);
            return ExitCode::FAILURE;
        }
    };
    let command = invocation.command;
    let path = invocation.path;
    if command == Command::Dev {
        let (watch, revision) = dev::ProjectWatch::load(path);
        let result = revision
            .and_then(|program| app::run_dev(program, watch).map_err(dev::DevError::Message));
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                error.report(stderr);
                ExitCode::FAILURE
            }
        };
    }
    let read_error = |stdout: &mut _, stderr: &mut _, err: io::Error| {
        if invocation.json {
            return json_status(
                json::error(stdout, "io.entry", path, &err.to_string()),
                stderr,
                false,
            );
        }
        let _ = write_line_safe(
            stderr,
            &format!("error: failed to read `{}`: {err}", path.display()),
        );
        ExitCode::FAILURE
    };
    let files = match FileResolver::new(path) {
        Ok(files) => files,
        Err(err) => return read_error(stdout, stderr, err),
    };
    if command == Command::Ast {
        let src = match files.read_entry() {
            Ok(src) => src,
            Err(err) => return read_error(stdout, stderr, err),
        };
        let parsed = parse(&src);
        if let Err(err) = write_line_safe(stdout, &format!("{:#?}", parsed.document)) {
            let _ = write_line_safe(stderr, &format!("error: failed to write output: {err}"));
            return ExitCode::FAILURE;
        }
        let mut sources = BTreeMap::new();
        sources.insert(Arc::from(files.entry()), Arc::from(src));
        return report_diagnostics(&parsed.diagnostics, &sources, path, files.entry(), stderr);
    }

    let result = match invocation.snapshot.property {
        Some(property) => analyze_entry_with_style_sources(&files, files.entry(), property)
            .map(|(analysis, sources)| (analysis, Some(sources))),
        None => analyze_entry(&files, files.entry()).map(|analysis| (analysis, None)),
    };
    let (analysis, style_sources) = match result {
        Ok(result) => result,
        Err(err) => return read_error(stdout, stderr, err),
    };
    if invocation.json && (command == Command::Check || !analysis.diagnostics.is_empty()) {
        let result = json::diagnostics(stdout, &analysis.diagnostics, files.entry());
        return json_status(result, stderr, analysis.diagnostics.is_empty());
    }
    if !analysis.diagnostics.is_empty() {
        return report_diagnostics(
            &analysis.diagnostics,
            &analysis.sources,
            path,
            files.entry(),
            stderr,
        );
    }
    match command {
        Command::Dev => unreachable!("dev uses a tracked resolver at startup"),
        Command::Ast => ExitCode::SUCCESS,
        Command::Ir => {
            let Some(program) = analysis.program.as_ref() else {
                let _ = write_line_safe(
                    stderr,
                    &format!("error: validated program missing for `{}`", path.display()),
                );
                return ExitCode::FAILURE;
            };
            match write_line_safe(stdout, &program.to_string()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let _ =
                        write_line_safe(stderr, &format!("error: failed to write output: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        Command::Check => {
            match write_line_safe(
                stdout,
                &format!(
                    "ok: `{}` passed syntax and semantic checks.",
                    path.display()
                ),
            ) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let _ =
                        write_line_safe(stderr, &format!("error: failed to write output: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        Command::Snapshot => {
            let result = match analysis.program {
                Some(program) => match program.runnable_component() {
                    Some(component) => app::snapshot::capture(
                        Arc::new(program),
                        component,
                        files.entry(),
                        &invocation.snapshot,
                        style_sources.as_ref(),
                    ),
                    None => Err(app::snapshot::Failure(
                        "snapshot.component",
                        "no component in entry module".into(),
                    )),
                },
                None => Err(app::snapshot::Failure(
                    "snapshot.frame",
                    format!("validated program missing for `{}`", path.display()),
                )),
            };
            match result {
                Ok(report) => json_status(write_line_safe(stdout, &report), stderr, true),
                Err(app::snapshot::Failure(code, message)) => json_status(
                    json::error(stdout, code, files.entry(), &message),
                    stderr,
                    false,
                ),
            }
        }
        Command::Run => {
            let Some(program) = analysis.program else {
                let _ = write_line_safe(
                    stderr,
                    &format!("error: validated program missing for `{}`", path.display()),
                );
                return ExitCode::FAILURE;
            };
            let Some(component) = program.runnable_component() else {
                let _ = write_line_safe(
                    stderr,
                    &format!("error: no component found in `{}`", path.display()),
                );
                return ExitCode::FAILURE;
            };
            if let Err(err) = run_component(Arc::new(program), component) {
                let single_line = sanitize_single_line(&format!("runtime error: {err}"));
                let _ = write_line_safe(stderr, &single_line);
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
    }
}

fn json_status(output: io::Result<()>, stderr: &mut impl Write, success: bool) -> ExitCode {
    if let Err(error) = output {
        if error.kind() != io::ErrorKind::BrokenPipe {
            let _ = write_line_safe(stderr, &format!("error: failed to write output: {error}"));
            return ExitCode::FAILURE;
        }
    }
    if success {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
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

fn report_diagnostics(
    diagnostics: &[weft_syntax::Diagnostic],
    sources: &BTreeMap<Arc<Path>, Arc<str>>,
    typed_entry: &Path,
    entry_id: &Path,
    stderr: &mut impl Write,
) -> ExitCode {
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
        let _ = write_line_safe(stderr, &line);
    }
    if diagnostics.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn print_usage(stderr: &mut impl Write) {
    let _ = write_line_safe(stderr, "Weft CLI (`.wf` UI language & GPU engine)");
    let _ = write_line_safe(stderr, "");
    let _ = write_line_safe(stderr, "Usage:");
    let _ = write_line_safe(
        stderr,
        "  weft run <file.wf>     Launch native GPU window for a `.wf` component",
    );
    let _ = write_line_safe(stderr, "  weft ast <file.wf>     Parse and print the AST");
    let _ = write_line_safe(
        stderr,
        "  weft dev <file.wf>     Watch the entry and imported styles in a live GPU window",
    );
    let _ = write_line_safe(
        stderr,
        "  weft check <file.wf> [--format text|json]   Run syntax + semantic diagnostics",
    );
    let _ = write_line_safe(
        stderr,
        "  weft ir <file.wf>      Inspect reactive dependencies and flattened styles",
    );
    let _ = write_line_safe(
        stderr,
        "  weft snapshot <file.wf> [--viewport WIDTHxHEIGHT] [--node PATH [--explain PROPERTY]]",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    struct BrokenPipeWriter;

    impl Write for BrokenPipeWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn validates_command_before_reading_file_and_rejects_extra_args() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_cli(
            &[
                OsString::from("weft"),
                OsString::from("bogus"),
                OsString::from("definitely_missing_file.wf"),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, ExitCode::FAILURE);
        let err_str = String::from_utf8_lossy(&err);
        assert!(err_str.contains("unknown command `bogus`"), "{err_str}");
        assert!(!err_str.contains("failed to read"), "{err_str}");

        let mut out2 = Vec::new();
        let mut err2 = Vec::new();
        let code2 = run_cli(
            &[
                OsString::from("weft"),
                OsString::from("check"),
                OsString::from("examples/counter/app.wf"),
                OsString::from("extra_arg"),
            ],
            &mut out2,
            &mut err2,
        );
        assert_eq!(code2, ExitCode::FAILURE);
        assert!(String::from_utf8_lossy(&err2).contains("too many arguments"));
    }

    #[test]
    fn handles_non_unicode_os_args_without_panicking() {
        #[cfg(windows)]
        let bad_os = {
            use std::os::windows::ffi::OsStringExt;
            OsString::from_wide(&[0xD800, b'.' as u16, b'w' as u16, b'f' as u16])
        };
        #[cfg(unix)]
        let bad_os = {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(vec![0xFF, b'.', b'w', b'f'])
        };

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_cli(
            &[OsString::from("weft"), OsString::from("check"), bad_os],
            &mut out,
            &mut err,
        );
        assert_eq!(code, ExitCode::FAILURE);
        assert!(String::from_utf8_lossy(&err).contains("failed to read"));
    }

    pub(crate) struct UniqueTempDir {
        pub(crate) path: std::path::PathBuf,
    }

    impl UniqueTempDir {
        pub(crate) fn new_in(parent: &Path) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(1);
            let pid = std::process::id();
            loop {
                let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
                let candidate = parent.join(format!("weft_cli_test_{pid}_{seq}"));
                match fs::create_dir(&candidate) {
                    Ok(()) => return Self { path: candidate },
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(err) => panic!("failed to create unique test dir: {err}"),
                }
            }
        }
    }

    impl Drop for UniqueTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn json_check_preserves_exit_codes_and_reports_real_modules() {
        let dir = UniqueTempDir::new_in(&env::temp_dir());
        let entry = dir.path.join("app.wf");
        let lib = dir.path.join("styles.wf");
        let args = [
            "weft".into(),
            "check".into(),
            "--format".into(),
            "json".into(),
            entry.as_os_str().into(),
        ];
        let invoke = || {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = run_cli(&args, &mut out, &mut err);
            assert!(err.is_empty(), "{}", String::from_utf8_lossy(&err));
            (code, String::from_utf8(out).unwrap())
        };
        let (code, report) = invoke();
        assert_eq!(code, ExitCode::FAILURE);
        assert!(report.contains(r#""code":"io.entry""#) && report.contains(r#""span":null"#));
        fs::write(&entry, r#"import "styles.wf" { card }"#).unwrap();
        let bad = "// 注释\npub style card { bg: false }";
        fs::write(&lib, bad).unwrap();
        let (code, report) = invoke();
        assert_eq!(code, ExitCode::FAILURE);
        assert!(report.contains(r#""files":["styles.wf"]"#), "{report}");
        assert!(report.contains(r#""code":"style.signature","severity":"error","file":0"#));
        let start = bad.find("bg: false").unwrap();
        assert!(report.contains(&json::span_json(weft_syntax::Span::new(start, start + 9))));
        fs::write(&lib, "pub style card { bg: #abc }").unwrap();
        assert_eq!(
            invoke(),
            (
                ExitCode::SUCCESS,
                "{\"schema_version\":1,\"ok\":true,\"files\":[],\"diagnostics\":[]}\n".into()
            )
        );

        let mut pipe = BrokenPipeWriter;
        assert_eq!(
            run_cli(&args, &mut pipe, &mut Vec::new()),
            ExitCode::SUCCESS
        );
        fs::write(&lib, bad).unwrap();
        assert_eq!(
            run_cli(&args, &mut pipe, &mut Vec::new()),
            ExitCode::FAILURE
        );
    }

    #[test]
    fn snapshot_errors_are_machine_readable_before_window_startup() {
        let dir = UniqueTempDir::new_in(&env::temp_dir());
        let entry = dir.path.join("app.wf");
        let invoke = |src, options: &[&str], expected: &str| {
            fs::write(&entry, src).unwrap();
            let mut args = vec!["weft".into(), "snapshot".into(), entry.as_os_str().into()];
            args.extend(options.iter().map(OsString::from));
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = run_cli_with_runner(&args, &mut out, &mut err, |_, _| {
                panic!("snapshot started a window")
            });
            assert_eq!(code, ExitCode::FAILURE);
            assert!(err.is_empty());
            let report = String::from_utf8(out).unwrap();
            assert!(
                report.contains(&format!(r#""code":"{expected}""#)),
                "{report}"
            );
        };
        invoke("style local {}", &[], "snapshot.component");
        invoke(
            "component C { view { Row } }",
            &["--node", "view[1]"],
            "snapshot.node",
        );
        invoke(
            "component C { view { Row.use(missing) } }",
            &[],
            "style.unknown_reference",
        );
        invoke(
            "component C { state w = 0 view { Row(width: 1/w) } }",
            &[],
            "snapshot.frame",
        );
    }

    #[test]
    fn a_root_prop_without_a_value_fails_run_dev_and_snapshot_before_the_first_frame() {
        let dir = UniqueTempDir::new_in(&env::temp_dir());
        let entry = dir.path.join("app.wf");
        fs::write(
            &entry,
            "record Todo { id: int, title: string = \"\" }\n\
             component App { prop count: int prop todo: Todo view { Text(\"{count}\") } }\n",
        )
        .unwrap();
        let invoke = |cmd: &str| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            // The real runner: instantiation fails before `run` and `dev` create an event loop,
            // so no window opens.
            let status = run_cli(
                &["weft".into(), cmd.into(), entry.as_os_str().into()],
                &mut out,
                &mut err,
            );
            assert_eq!(status, ExitCode::FAILURE, "cmd={cmd}");
            (
                String::from_utf8(out).unwrap(),
                String::from_utf8(err).unwrap(),
            )
        };
        let named = "root component `App` requires prop `todo`";
        assert_eq!(
            invoke("run"),
            (String::new(), format!("runtime error: {named}\n"))
        );
        assert_eq!(invoke("dev"), (String::new(), format!("error: {named}\n")));
        let (report, err) = invoke("snapshot");
        assert!(err.is_empty());
        assert!(
            report.contains(r#""ok":false"#) && report.contains(r#""code":"snapshot.frame""#),
            "{report}"
        );
        assert!(
            report.contains(&format!(r#""message":"{named}""#)),
            "{report}"
        );
        // The program itself is valid: only starting it needs the prop.
        for cmd in ["check", "ir"] {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let args = ["weft".into(), cmd.into(), entry.as_os_str().into()];
            assert_eq!(run_cli(&args, &mut out, &mut err), ExitCode::SUCCESS);
            assert!(err.is_empty());
        }
    }

    #[test]
    fn a_failing_record_default_fails_startup_even_when_the_record_is_unused() {
        let dir = UniqueTempDir::new_in(&env::temp_dir());
        let entry = dir.path.join("app.wf");
        fs::write(
            &entry,
            "record Unused { ratio: int = 1 / (2 - 2) }\n\
             component App { state n = 0 view { Text(\"{n}\") } }\n",
        )
        .unwrap();
        for cmd in ["run", "dev", "snapshot"] {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let status = run_cli(
                &["weft".into(), cmd.into(), entry.as_os_str().into()],
                &mut out,
                &mut err,
            );
            assert_eq!(status, ExitCode::FAILURE, "cmd={cmd}");
            let text = String::from_utf8(if cmd == "snapshot" { out } else { err }).unwrap();
            assert!(
                text.contains("`ratio`") && text.contains("`Unused`"),
                "cmd={cmd}: {text}"
            );
            assert_eq!(text.lines().count(), 1, "cmd={cmd}: {text}");
        }
    }

    #[test]
    fn file_commands_share_styles_and_reject_invalid_imports_before_starting_a_window() {
        let dir = UniqueTempDir::new_in(&env::temp_dir());
        let entry = dir.path.join("app.wf");
        let styles = dir.path.join("styles.wf");
        fs::write(
            &entry,
            r#"import "./styles.wf" { card } component C { view { Column.use(card) } }"#,
        )
        .unwrap();
        fs::write(&styles, "pub style card { bg: #abc }").unwrap();
        let invoke = |cmd: &str, allow_run: bool| {
            let mut out = Vec::new();
            let mut err = Vec::new();
            let status = run_cli_with_runner(
                &["weft".into(), cmd.into(), entry.as_os_str().into()],
                &mut out,
                &mut err,
                |program, comp_id| {
                    assert!(allow_run, "invalid imports must prevent native startup");
                    assert_eq!(
                        program.component(comp_id).nodes()[0]
                            .as_element()
                            .unwrap()
                            .style()
                            .bg(),
                        Some(weft_compiler::StyleColor::Literal(weft_syntax::Rgba8([
                            170, 187, 204, 255,
                        ])))
                    );
                    Ok(())
                },
            );
            (
                status,
                String::from_utf8(out).unwrap(),
                String::from_utf8(err).unwrap(),
            )
        };
        for (cmd, needle) in [
            ("ast", "ImportDecl"),
            ("ir", "bg=#aabbccff"),
            ("check", "passed"),
            ("snapshot", r#""path":"view[0]","tag":"Column""#),
            ("run", ""),
        ] {
            let (status, out, err) = invoke(cmd, true);
            assert_eq!(status, ExitCode::SUCCESS, "{err}");
            assert!(out.contains(needle), "cmd={cmd} stdout: {out}");
        }
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let status = run_cli(
            &[
                "weft".into(),
                "snapshot".into(),
                entry.as_os_str().into(),
                "--node".into(),
                "view[0]".into(),
                "--explain".into(),
                "bg".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(
            status,
            ExitCode::SUCCESS,
            "{}",
            String::from_utf8_lossy(&err)
        );
        let snapshot = String::from_utf8(out).unwrap();
        assert!(snapshot.contains(r#""kind":"definition","definition":"card","file":"styles.wf""#));
        assert!(snapshot.contains(r##""bg":"#aabbccff""##));
        fs::write(
            &styles,
            "pub style card {} style unused { bg: false radius: -1 }",
        )
        .unwrap();
        for cmd in ["check", "ir", "run", "dev"] {
            let (status, out, err) = invoke(cmd, false);
            assert_eq!(status, ExitCode::FAILURE);
            if cmd == "ir" {
                assert!(
                    out.is_empty(),
                    "invalid graph must print zero bytes on stdout for `weft ir`, got: {out}"
                );
            }
            assert_eq!(err.matches("styles.wf").count(), 2, "{err}");
            assert!(
                err.contains(&format!(
                    "{}:1:34: error[style.signature]:",
                    styles.display()
                )) && err.contains(&format!("{}:1:44: error[style.value]:", styles.display())),
                "{err}"
            );
            assert!(!err.contains(r"\\?\"), "{err}");
        }
        fs::write(&styles, [255, 254]).unwrap();
        let (status, _, err) = invoke("check", false);
        assert_eq!(status, ExitCode::FAILURE);
        assert!(err.contains("cannot import") && err.contains("styles.wf"));

        fs::write(&entry, "import \"a\tb.wf\" { card }").unwrap();
        let (status, _, err) = invoke("check", false);
        assert_eq!(status, ExitCode::FAILURE);
        assert_eq!(err.lines().count(), 1, "{err}");
        assert!(
            err.starts_with(&format!("{}:1:1: error[module.import]:", entry.display())),
            "{err}"
        );
        assert!(err.contains(r"a\tb.wf"), "{err}");
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_dir(target, link) {
            // An unprivileged Windows account can exercise the same canonical-root
            // boundary with a directory junction. Pass paths as data to PowerShell.
            assert_eq!(
                e.raw_os_error(),
                Some(1314),
                "failed to create test symlink: {e}"
            );
            let output = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command",
                    "$ErrorActionPreference='Stop'\nNew-Item -ItemType Junction -Path $env:WEFT_TEST_LINK -Target $env:WEFT_TEST_TARGET | Out-Null"])
                .env("WEFT_TEST_LINK", link)
                .env("WEFT_TEST_TARGET", target)
                .output().unwrap();
            assert!(
                output.status.success(),
                "junction setup: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn filesystem_resolver_checks_link_targets_against_entry_root() {
        let dir = UniqueTempDir::new_in(&env::temp_dir());
        let root = dir.path.join("project");
        let outside = dir.path.join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.wf"), "pub style secret {}").unwrap();
        let entry = root.join("app.wf");
        fs::write(&entry, r#"import "./alias/secret.wf" { secret }"#).unwrap();
        link_dir(&outside, &root.join("alias"));
        let out = weft_compiler::analyze_file(&entry).unwrap();
        assert!(out
            .diagnostics
            .iter()
            .any(|d| d.message.contains("escapes the entry directory")));
    }

    #[test]
    fn handles_broken_pipe_without_panic_and_preserves_failure_status() {
        let parent = UniqueTempDir::new_in(&env::temp_dir());
        let sentinel = parent.path.join("valid.wf");
        fs::write(&sentinel, "SENTINEL_DO_NOT_TOUCH").unwrap();

        let run_case = |root: &Path| {
            let dir = UniqueTempDir::new_in(root);
            let valid_path = dir.path.join("valid.wf");
            let invalid_path = dir.path.join("invalid.wf");
            fs::write(&valid_path, "component Ok { view { Text(\"hi\") } }").unwrap();
            fs::write(&invalid_path, "component Bad { view { Text(missing) } }").unwrap();

            let mut stderr = Vec::new();
            let ok_code = run_cli(
                &[
                    OsString::from("weft"),
                    OsString::from("ir"),
                    valid_path.as_os_str().to_os_string(),
                ],
                &mut BrokenPipeWriter,
                &mut stderr,
            );
            assert_eq!(ok_code, ExitCode::SUCCESS);

            let mut stderr2 = Vec::new();
            let fail_code = run_cli(
                &[
                    OsString::from("weft"),
                    OsString::from("ir"),
                    invalid_path.as_os_str().to_os_string(),
                ],
                &mut BrokenPipeWriter,
                &mut stderr2,
            );
            assert_eq!(fail_code, ExitCode::FAILURE);
            assert!(String::from_utf8_lossy(&stderr2).contains("undefined identifier `missing`"));
        };

        let p1 = parent.path.clone();
        let p2 = parent.path.clone();
        let t1 = std::thread::spawn(move || run_case(&p1));
        let t2 = std::thread::spawn(move || run_case(&p2));
        t1.join().unwrap();
        t2.join().unwrap();

        assert_eq!(
            fs::read_to_string(&sentinel).unwrap(),
            "SENTINEL_DO_NOT_TOUCH"
        );
    }

    #[test]
    fn subprocess_run_cli_maps_guarded_window_and_gpu_startup_failures_to_exit_1() {
        if let Ok(mode) = env::var("WEFT_TEST_RUN_CLI_SUBPROCESS_MODE") {
            let dir = UniqueTempDir::new_in(&env::temp_dir());
            let wf_path = dir.path.join("app.wf");
            fs::write(&wf_path, "component App { view { Text(\"hi\") } }").unwrap();
            let args = vec![
                OsString::from("weft"),
                OsString::from("run"),
                wf_path.as_os_str().to_os_string(),
            ];
            let mut stdout = io::stdout().lock();
            let mut stderr = io::stderr().lock();
            let code = run_cli_with_runner(&args, &mut stdout, &mut stderr, |_decl, _comp| {
                match mode.as_str() {
                    "window_panic" => app::run_guarded_startup_sequence(
                        || Ok(()),
                        || -> Result<(), String> { panic!("X server missing XKB extension") },
                        |_| Ok(()),
                    )
                    .map(|_| ()),
                    "gpu_panic" => {
                        let partial_dropped =
                            std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
                        struct DropCount(std::sync::Arc<std::sync::atomic::AtomicUsize>);
                        impl Drop for DropCount {
                            fn drop(&mut self) {
                                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            }
                        }
                        let flag = std::sync::Arc::clone(&partial_dropped);
                        let res = app::run_guarded_startup_sequence(
                            || Ok(()),
                            move || Ok::<_, String>(DropCount(flag)),
                            |_partial_win| -> Result<(), String> {
                                panic!("EGL 1.5 unavailable on surfaceless display")
                            },
                        )
                        .map(|_| ());
                        assert_eq!(
                            partial_dropped.load(std::sync::atomic::Ordering::SeqCst),
                            1,
                            "partially constructed window resource must be dropped exactly once on GPU failure"
                        );
                        res
                    }
                    "normal_err" => app::run_guarded_startup_sequence(
                        || Ok(()),
                        || Ok(()),
                        |_| Err::<(), String>("no compatible GPU adapter found".to_string()),
                    )
                    .map(|_| ()),
                    other => Err(format!("unknown test mode {other}")),
                }
            });
            drop(dir);
            exit_cli_subprocess(code);
        }

        let exe = env::current_exe().expect("test binary path");
        for (mode, expected_line) in [
            (
                "window_panic",
                "runtime error: failed to create native window: X server missing XKB extension\n",
            ),
            (
                "gpu_panic",
                "runtime error: failed to initialize GPU renderer: EGL 1.5 unavailable on surfaceless display\n",
            ),
            (
                "normal_err",
                "runtime error: failed to initialize GPU renderer: no compatible GPU adapter found\n",
            ),
        ] {
            let output = std::process::Command::new(&exe)
                .arg("--exact")
                .arg("tests::subprocess_run_cli_maps_guarded_window_and_gpu_startup_failures_to_exit_1")
                .env("WEFT_TEST_RUN_CLI_SUBPROCESS_MODE", mode)
                .output()
                .expect("spawn run_cli subprocess");
            assert_eq!(output.status.code(), Some(1), "mode={mode}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                !stderr.contains("panicked at"),
                "mode={mode} leaked panic hook: {stderr:?}"
            );
            assert_eq!(
                stderr.as_ref(),
                expected_line,
                "mode={mode} stderr must be exact single line with single trailing newline"
            );
        }
    }

    fn exit_cli_subprocess(code: ExitCode) -> ! {
        // ExitCode has no portable numeric accessor. Preserve the dispatcher's exact byte
        // so a future status such as 2 cannot satisfy a regression that requires status 1.
        let byte = (0..=u8::MAX)
            .find(|&byte| ExitCode::from(byte) == code)
            .expect("CLI exit codes fit in a byte");
        std::process::exit(i32::from(byte));
    }

    fn run_cli_subprocess_child<F>(runner: F) -> !
    where
        F: FnOnce(Arc<ExecutableProgram>, ComponentId) -> Result<(), String>,
    {
        let dir = UniqueTempDir::new_in(&env::temp_dir());
        let wf_path = dir.path.join("app.wf");
        fs::write(&wf_path, "component App { view { Text(\"hi\") } }").unwrap();
        let args = vec![
            OsString::from("weft"),
            OsString::from("run"),
            wf_path.as_os_str().to_os_string(),
        ];
        let mut stdout = io::stdout().lock();
        let mut stderr = io::stderr().lock();
        let code = run_cli_with_runner(&args, &mut stdout, &mut stderr, runner);
        drop(dir);
        exit_cli_subprocess(code);
    }

    fn assert_single_line_stderr(stderr_bytes: &[u8], expected_exact: &str, label: &str) {
        let stderr = std::str::from_utf8(stderr_bytes).expect("stderr must be valid UTF-8");
        assert!(
            !stderr.contains("panicked at"),
            "{label}: leaked default panic hook output: {stderr:?}"
        );
        assert!(
            stderr.ends_with('\n'),
            "{label}: stderr must end with single LF: {stderr:?}"
        );
        let body = &stderr[..stderr.len() - 1];
        assert!(
            !body.contains('\n') && !body.contains('\r'),
            "{label}: stderr body must contain no interior CR/LF: {stderr:?}"
        );
        assert_eq!(stderr, expected_exact, "{label}: exact byte match mismatch");
    }

    #[test]
    fn subprocess_multiline_startup_error_and_panic_use_one_stderr_line() {
        if let Ok(mode) = env::var("WEFT_TEST_MULTILINE_MODE") {
            run_cli_subprocess_child(|_decl, _comp| {
                match mode.as_str() {
                "multiline_err" => app::run_guarded_startup_sequence(
                    || Ok(()),
                    || Ok(()),
                    |_| {
                        Err::<(), String>(
                            "wgpu validation failed:\r\n  line 2: unsupported format\n  line 3: adapter detail"
                                .to_string(),
                        )
                    },
                )
                .map(|_| ()),
                "multiline_panic" => app::run_guarded_startup_sequence(
                    || Ok(()),
                    || -> Result<(), String> {
                        panic!("wayland connect failed\r\nsecond panic line\nthird panic line")
                    },
                    |_| Ok(()),
                )
                .map(|_| ()),
                other => Err(format!("unknown mode {other}")),
            }
            });
        }

        let exe = env::current_exe().expect("test binary path");
        for (mode, expected) in [
            (
                "multiline_err",
                "runtime error: failed to initialize GPU renderer: wgpu validation failed:\\r\\n  line 2: unsupported format\\n  line 3: adapter detail\n",
            ),
            (
                "multiline_panic",
                "runtime error: failed to create native window: wayland connect failed\\r\\nsecond panic line\\nthird panic line\n",
            ),
        ] {
            let output = std::process::Command::new(&exe)
                .arg("--exact")
                .arg("tests::subprocess_multiline_startup_error_and_panic_use_one_stderr_line")
                .env("WEFT_TEST_MULTILINE_MODE", mode)
                .output()
                .expect("spawn multiline subprocess");
            assert_eq!(output.status.code(), Some(1), "mode={mode}");
            assert_single_line_stderr(&output.stderr, expected, mode);
        }
    }

    #[test]
    fn subprocess_font_startup_panic_maps_to_exit_1() {
        if env::var_os("WEFT_TEST_FONT_PANIC_CHILD").is_some() {
            run_cli_subprocess_child(|_decl, _comp| {
                let win_called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let wc = std::sync::Arc::clone(&win_called);
                let res = app::run_guarded_startup_sequence(
                    || -> Result<(), String> {
                        panic!("DirectWrite system font collection unavailable")
                    },
                    move || {
                        wc.store(true, std::sync::atomic::Ordering::SeqCst);
                        Ok::<(), String>(())
                    },
                    |_| Ok(()),
                )
                .map(|_| ());
                assert!(
                    !win_called.load(std::sync::atomic::Ordering::SeqCst),
                    "window creation must not run after text-engine startup failure"
                );
                res
            });
        }

        let exe = env::current_exe().expect("test binary path");
        let output = std::process::Command::new(&exe)
            .arg("--exact")
            .arg("tests::subprocess_font_startup_panic_maps_to_exit_1")
            .env("WEFT_TEST_FONT_PANIC_CHILD", "1")
            .output()
            .expect("spawn font panic subprocess");
        assert_eq!(output.status.code(), Some(1));
        assert_single_line_stderr(
            &output.stderr,
            "runtime error: failed to initialize text engine: DirectWrite system font collection unavailable\n",
            "font_panic",
        );
    }

    #[test]
    fn subprocess_startup_cleanup_keeps_primary_error_with_nested_panicking_payloads() {
        const CHILD: &str = "WEFT_TEST_NESTED_STARTUP_CLEANUP";
        if env::var_os(CHILD).is_some() {
            run_cli_subprocess_child(|_, _| {
                struct TextResource<'a>(&'a std::cell::Cell<usize>);
                impl Drop for TextResource<'_> {
                    fn drop(&mut self) {
                        self.0.set(self.0.get() + 1);
                    }
                }
                struct CleanupPanic(u8);
                impl Drop for CleanupPanic {
                    fn drop(&mut self) {
                        if self.0 == 0 {
                            panic!("nested window cleanup panic");
                        }
                        std::panic::panic_any(Self(self.0 - 1));
                    }
                }
                let drops = std::cell::Cell::new(0);
                let result = app::run_guarded_startup_sequence(
                    || Ok(TextResource(&drops)),
                    || Ok(CleanupPanic(2)),
                    |_| Err::<(), _>("primary GPU startup failure".to_string()),
                )
                .map(|_| ());
                assert_eq!(drops.get(), 1);
                result
            });
        }
        let output = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", "tests::subprocess_startup_cleanup_keeps_primary_error_with_nested_panicking_payloads"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            output.stderr,
            b"runtime error: failed to initialize GPU renderer: primary GPU startup failure\n"
        );
    }

    #[test]
    fn subprocess_primary_startup_error_survives_event_loop_teardown_error() {
        const CHILD: &str = "WEFT_TEST_EVENT_LOOP_TEARDOWN";
        if let Ok(mode) = env::var(CHILD) {
            run_cli_subprocess_child(|_, _| {
                let mut exit = weft_engine::AppExit::default();
                if mode == "both" {
                    let startup = app::run_guarded_startup_sequence(
                        || Ok(()),
                        || Ok(()),
                        |_| Err::<(), _>("adapter failed".to_string()),
                    );
                    exit.record(startup.unwrap_err());
                    exit.record("later application error".into());
                }
                exit.finish(Err("X11 sync failed"))
            });
        }
        for (mode, expected) in [
            (
                "both",
                "runtime error: failed to initialize GPU renderer: adapter failed\n",
            ),
            (
                "teardown",
                "runtime error: event loop exited with error: X11 sync failed\n",
            ),
        ] {
            let output = std::process::Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::subprocess_primary_startup_error_survives_event_loop_teardown_error",
                ])
                .env(CHILD, mode)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1), "{mode}");
            assert_eq!(output.stderr, expected.as_bytes(), "{mode}");
        }
    }

    #[test]
    fn subprocess_gpu_failure_keeps_primary_error_when_window_drop_panics() {
        if env::var_os("WEFT_TEST_WINDOW_DROP_PANIC_CHILD").is_some() {
            run_cli_subprocess_child(|_decl, _comp| {
                let text_drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let win_drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
                struct TextRes(std::sync::Arc<std::sync::atomic::AtomicUsize>);
                impl Drop for TextRes {
                    fn drop(&mut self) {
                        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
                struct PanickingWindow(std::sync::Arc<std::sync::atomic::AtomicUsize>);
                impl Drop for PanickingWindow {
                    fn drop(&mut self) {
                        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        panic!("secondary window drop boom");
                    }
                }
                let td = std::sync::Arc::clone(&text_drops);
                let wd = std::sync::Arc::clone(&win_drops);
                let res = app::run_guarded_startup_sequence(
                    move || Ok::<_, String>(TextRes(td)),
                    move || Ok::<_, String>(PanickingWindow(wd)),
                    |_win| Err::<(), String>("primary GPU adapter init failure".to_string()),
                )
                .map(|_| ());
                assert_eq!(
                    win_drops.load(std::sync::atomic::Ordering::SeqCst),
                    1,
                    "partial window must be dropped exactly once"
                );
                assert_eq!(
                    text_drops.load(std::sync::atomic::Ordering::SeqCst),
                    1,
                    "partial text engine must still be dropped exactly once even after window drop panics"
                );
                res
            });
        }

        let exe = env::current_exe().expect("test binary path");
        let output = std::process::Command::new(&exe)
            .arg("--exact")
            .arg("tests::subprocess_gpu_failure_keeps_primary_error_when_window_drop_panics")
            .env("WEFT_TEST_WINDOW_DROP_PANIC_CHILD", "1")
            .output()
            .expect("spawn window drop panic subprocess");
        assert_eq!(output.status.code(), Some(1));
        assert_single_line_stderr(
            &output.stderr,
            "runtime error: failed to initialize GPU renderer: primary GPU adapter init failure\n",
            "gpu_fail_window_drop_panic",
        );
    }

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
    fn text_diagnostics_report_crlf_unicode_positions_and_json_keeps_v1_byte_spans() {
        let dir = UniqueTempDir::new_in(&env::temp_dir());
        let lib_dir = dir.path.join("lib");
        fs::create_dir(&lib_dir).unwrap();
        let entry = dir.path.join("app.wf");
        let styles = lib_dir.join("styles.wf");

        let app_src =
            "import \"lib/styles.wf\" { card }\r\ncomponent App { view { Column.use(card) } }\r\n";
        let styles_src = concat!(
            "// 注释 line 1\r\n",
            "pub style card { bg: #123 }\r\n",
            "component Broken { view { Text(\"中文😀 {missing}\") } }\r\n",
        );
        fs::write(&entry, app_src).unwrap();
        fs::write(&styles, styles_src).unwrap();

        let missing_start = styles_src.find("missing").unwrap();
        let missing_end = missing_start + "missing".len();
        assert_eq!(&styles_src[missing_start..missing_end], "missing");

        let expected_prefix = format!(
            "{}:3:38: error[name.undefined]: ",
            dir.path.join("lib").join("styles.wf").display()
        );
        for cmd in ["check", "ir", "run", "dev"] {
            let mut out = Vec::new();
            let mut err = Vec::new();
            let status = run_cli_with_runner(
                &["weft".into(), cmd.into(), entry.as_os_str().into()],
                &mut out,
                &mut err,
                |_, _| panic!("invalid project must not start runner"),
            );
            assert_eq!(status, ExitCode::FAILURE, "cmd={cmd}");
            let err_text = String::from_utf8(err).unwrap();
            assert_eq!(err_text.lines().count(), 1, "cmd={cmd}: {err_text}");
            assert!(
                err_text.starts_with(&expected_prefix),
                "cmd={cmd}: expected prefix `{expected_prefix}`, got `{err_text}`"
            );
            assert!(!err_text.contains(r"\\?\"), "cmd={cmd}: {err_text}");
        }

        // JSON check for the exact same project keeps schema v1 root-relative `/`-separated file
        // index and raw UTF-8 byte span.
        let mut json_out = Vec::new();
        let mut json_err = Vec::new();
        let status = run_cli(
            &[
                "weft".into(),
                "check".into(),
                "--format".into(),
                "json".into(),
                entry.as_os_str().into(),
            ],
            &mut json_out,
            &mut json_err,
        );
        assert_eq!(status, ExitCode::FAILURE);
        assert!(json_err.is_empty());
        let report = String::from_utf8(json_out).unwrap();
        assert!(
            report.contains(r#""schema_version":1,"ok":false"#),
            "{report}"
        );
        assert!(report.contains(r#""files":["lib/styles.wf"]"#), "{report}");
        assert!(
            report.contains(r#""code":"name.undefined","severity":"error","file":0"#),
            "{report}"
        );
        assert!(
            report.contains(&json::span_json(Span::new(missing_start, missing_end))),
            "{report}"
        );

        // `weft ast` prints the entry argument as typed with `<line>:<col>: error[<code>]:`.
        let ast_entry = dir.path.join("ast_bad.wf");
        let ast_src = concat!(
            "// 注释\r\n",
            "component Bad { state ok: string = \"中😀\" derived x: bool = 1 @ 2 view { Text(\"x\") } }\r\n",
        );
        fs::write(&ast_entry, ast_src).unwrap();
        let mut ast_out = Vec::new();
        let mut ast_err = Vec::new();
        let ast_status = run_cli(
            &["weft".into(), "ast".into(), ast_entry.as_os_str().into()],
            &mut ast_out,
            &mut ast_err,
        );
        assert_eq!(ast_status, ExitCode::FAILURE);
        let ast_err_text = String::from_utf8(ast_err).unwrap();
        assert_eq!(ast_err_text.lines().count(), 1, "{ast_err_text}");
        let expected_ast_prefix =
            format!("{}:2:61: error[syntax.character]: ", ast_entry.display());
        assert!(
            ast_err_text.starts_with(&expected_ast_prefix),
            "expected prefix `{expected_ast_prefix}`, got `{ast_err_text}`"
        );
        assert!(!ast_err_text.contains(r"\\?\"), "{ast_err_text}");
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

        let (mut watch, initial) = dev::ProjectWatch::load(&entry);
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
        err.report(&mut rendered);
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
