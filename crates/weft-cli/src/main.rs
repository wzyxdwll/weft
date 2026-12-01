mod app;

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use weft_compiler::analyze_source;
use weft_syntax::parse;

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().collect();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    run_cli(&args, &mut stdout, &mut stderr)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Ast,
    Check,
    Ir,
    Run,
}

fn parse_command(raw: &OsString) -> Option<Command> {
    match raw.to_str()? {
        "ast" => Some(Command::Ast),
        "check" => Some(Command::Check),
        "ir" => Some(Command::Ir),
        "run" => Some(Command::Run),
        _ => None,
    }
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
    F: FnOnce(weft_syntax::ComponentDecl, &weft_compiler::CompiledComponent) -> Result<(), String>,
{
    if args.len() != 3 {
        if args.len() > 3 {
            let _ = write_line_safe(
                stderr,
                "error: too many arguments (expected `<command> <file.wf>`)",
            );
        }
        print_usage(stderr);
        return ExitCode::FAILURE;
    }

    let Some(command) = parse_command(&args[1]) else {
        let _ = write_line_safe(
            stderr,
            &format!("error: unknown command `{}`", args[1].to_string_lossy()),
        );
        print_usage(stderr);
        return ExitCode::FAILURE;
    };

    let path = Path::new(&args[2]);
    let src = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) => {
            let _ = write_line_safe(
                stderr,
                &format!("error: failed to read `{}`: {err}", path.display()),
            );
            return ExitCode::FAILURE;
        }
    };

    match command {
        Command::Ast => {
            let parsed = parse(&src);
            if let Err(err) = write_line_safe(stdout, &format!("{:#?}", parsed.document)) {
                let _ = write_line_safe(stderr, &format!("error: failed to write output: {err}"));
                return ExitCode::FAILURE;
            }
            if !parsed.diagnostics.is_empty() {
                let _ = write_line_safe(stderr, "\nDiagnostics:");
                for diag in &parsed.diagnostics {
                    let _ = write_line_safe(
                        stderr,
                        &format!(
                            "  [{}..{}] {}",
                            diag.span.start, diag.span.end, diag.message
                        ),
                    );
                }
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Command::Check => {
            let analysis = analyze_source(&src);
            if analysis.diagnostics.is_empty() {
                if let Err(err) = write_line_safe(
                    stdout,
                    &format!(
                        "ok: `{}` passed syntax and semantic checks.",
                        path.display()
                    ),
                ) {
                    let _ =
                        write_line_safe(stderr, &format!("error: failed to write output: {err}"));
                    return ExitCode::FAILURE;
                }
                ExitCode::SUCCESS
            } else {
                for diag in &analysis.diagnostics {
                    let _ = write_line_safe(
                        stderr,
                        &format!(
                            "error [{}..{}]: {}",
                            diag.span.start, diag.span.end, diag.message
                        ),
                    );
                }
                ExitCode::FAILURE
            }
        }
        Command::Ir => {
            let analysis = analyze_source(&src);
            if let Err(err) = write_line_safe(stdout, &format!("{:#?}", analysis.module.components))
            {
                let _ = write_line_safe(stderr, &format!("error: failed to write output: {err}"));
                return ExitCode::FAILURE;
            }
            if !analysis.diagnostics.is_empty() {
                for diag in &analysis.diagnostics {
                    let _ = write_line_safe(
                        stderr,
                        &format!(
                            "error [{}..{}]: {}",
                            diag.span.start, diag.span.end, diag.message
                        ),
                    );
                }
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Command::Run => {
            let analysis = analyze_source(&src);
            if !analysis.diagnostics.is_empty() {
                for diag in &analysis.diagnostics {
                    let _ = write_line_safe(
                        stderr,
                        &format!(
                            "error [{}..{}]: {}",
                            diag.span.start, diag.span.end, diag.message
                        ),
                    );
                }
                return ExitCode::FAILURE;
            }
            let Some(component) = analysis.document.components.into_iter().next() else {
                let _ = write_line_safe(
                    stderr,
                    &format!("error: no component found in `{}`", path.display()),
                );
                return ExitCode::FAILURE;
            };
            let Some(compiled) = analysis.module.components.first() else {
                let _ = write_line_safe(
                    stderr,
                    &format!(
                        "error: compiled component metadata missing for `{}`",
                        path.display()
                    ),
                );
                return ExitCode::FAILURE;
            };
            if let Err(err) = run_component(component, compiled) {
                let single_line = sanitize_single_line(&format!("runtime error: {err}"));
                let _ = write_line_safe(stderr, &single_line);
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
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
        "  weft check <file.wf>   Run syntax + semantic diagnostics",
    );
    let _ = write_line_safe(
        stderr,
        "  weft ir <file.wf>      Inspect lowered reactive dependency graph",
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

    struct UniqueTempDir {
        path: std::path::PathBuf,
    }

    impl UniqueTempDir {
        fn new_in(parent: &Path) -> Self {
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
        F: FnOnce(
            weft_syntax::ComponentDecl,
            &weft_compiler::CompiledComponent,
        ) -> Result<(), String>,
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
                let mut exit = app::AppExit::default();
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
}
