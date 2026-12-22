//! Byte-exact CLI integration tests for `weft run` and `weft dev` failure paths (RFC 0010 §5 CLI).

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

struct UniqueTempDir {
    path: PathBuf,
}

impl UniqueTempDir {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let pid = std::process::id();
        let parent = env::temp_dir();
        loop {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!("weft_run_dev_contract_{pid}_{seq}"));
            match fs::create_dir(&candidate) {
                Ok(()) => return Self { path: candidate },
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("failed to create temp dir: {err}"),
            }
        }
    }
}

impl Drop for UniqueTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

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

fn assert_cli_failure_bytes(cmd: &str, entry: &Path, expected_stderr: &[u8]) {
    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg(cmd)
        .arg(entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(1),
        "cmd={cmd} status={:?} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "cmd={cmd} expected empty stdout, got: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(
        output.stderr,
        expected_stderr,
        "cmd={cmd} stderr bytes mismatch:\n  actual:   {:?}\n  expected: {:?}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(expected_stderr)
    );
}

#[test]
fn run_and_dev_unreadable_entry_bytes() {
    let dir = UniqueTempDir::new();
    let missing = dir.path.join("does_not_exist.wf");
    let io_err = fs::canonicalize(&missing).unwrap_err();
    let raw = format!("failed to read `{}`: {io_err}", missing.display());

    let expected_run = format!("error: {raw}\n");
    let expected_dev = format!("error: {}\n", sanitize_single_line(&raw));

    assert_cli_failure_bytes("run", &missing, expected_run.as_bytes());
    assert_cli_failure_bytes("dev", &missing, expected_dev.as_bytes());
}

#[cfg(unix)]
#[test]
fn run_and_dev_unreadable_entry_with_newline_in_path_bytes() {
    let dir = UniqueTempDir::new();
    let missing = dir.path.join("missing\nentry.wf");
    let io_err = fs::canonicalize(&missing).unwrap_err();
    let raw = format!("failed to read `{}`: {io_err}", missing.display());

    // `run` prints load errors unescaped; `dev` escapes CR and LF.
    let expected_run = format!("error: {raw}\n");
    let expected_dev = format!("error: {}\n", sanitize_single_line(&raw));
    assert_ne!(expected_run, expected_dev);

    assert_cli_failure_bytes("run", &missing, expected_run.as_bytes());
    assert_cli_failure_bytes("dev", &missing, expected_dev.as_bytes());
}

#[test]
fn run_and_dev_diagnostics_bytes() {
    let dir = UniqueTempDir::new();
    let entry = dir.path.join("broken.wf");
    fs::write(&entry, "component App { view { Text(missing) } }\n").unwrap();

    let expected = format!(
        "{}:1:29: error[name.undefined]: undefined identifier `missing`\n",
        entry.display()
    );
    assert_cli_failure_bytes("run", &entry, expected.as_bytes());
    assert_cli_failure_bytes("dev", &entry, expected.as_bytes());
}

#[test]
fn run_and_dev_no_component_bytes() {
    let dir = UniqueTempDir::new();
    let entry = dir.path.join("styles.wf");
    fs::write(&entry, "style card { bg: #abc }\n").unwrap();

    let expected = format!("error: no component found in `{}`\n", entry.display());
    assert_cli_failure_bytes("run", &entry, expected.as_bytes());
    assert_cli_failure_bytes("dev", &entry, expected.as_bytes());
}

#[test]
fn run_and_dev_failing_initializers_bytes() {
    let dir = UniqueTempDir::new();

    // 1. Missing required root prop.
    let missing_prop = dir.path.join("missing_prop.wf");
    fs::write(
        &missing_prop,
        "record Todo { id: int, title: string = \"\" }\n\
         component App { prop todo: Todo view { Text(\"hi\") } }\n",
    )
    .unwrap();
    assert_cli_failure_bytes(
        "run",
        &missing_prop,
        b"runtime error: root component `App` requires prop `todo`\n",
    );
    assert_cli_failure_bytes(
        "dev",
        &missing_prop,
        b"error: root component `App` requires prop `todo`\n",
    );

    // 2. Initializer dividing by a zero state.
    let div_zero = dir.path.join("div_zero.wf");
    fs::write(
        &div_zero,
        "component App { state z = 0 state bad = 1 / z view { Text(\"{bad}\") } }\n",
    )
    .unwrap();
    assert_cli_failure_bytes(
        "run",
        &div_zero,
        b"runtime error: integer division by zero\n",
    );
    assert_cli_failure_bytes("dev", &div_zero, b"error: integer division by zero\n");
}
