use std::path::{Path, PathBuf};
use std::process::Command;

const COUNTER_IR_GOLDEN: &str = include_str!("testdata/counter_ir.golden");

fn counter_entry_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter/app.wf")
}

#[test]
fn cli_ir_output_for_counter_matches_checked_in_golden() {
    let entry = counter_entry_path();
    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "expected empty stderr, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let expected = COUNTER_IR_GOLDEN.replace("\r\n", "\n");
    if actual != expected {
        panic!("counter IR golden mismatch\n--- expected ---\n{expected}--- actual ---\n{actual}");
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cli_ir_invalid_graph_writes_zero_stdout_and_reports_wp2_text_diagnostics() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_invalid_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let dep = dir.join("styles.wf");

    std::fs::write(
        &entry,
        "import \"styles.wf\" { card }\ncomponent App { view { Column.use(card) } }\n",
    )
    .expect("write app.wf");
    std::fs::write(
        &dep,
        "pub style card { bg: #123 }\ncomponent Unused { view { Text(missing_var) } }\n",
    )
    .expect("write styles.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");

    assert_eq!(output.status.code(), Some(1));
    assert!(
        output.stdout.is_empty(),
        "expected zero bytes on stdout, got {} bytes",
        output.stdout.len()
    );
    let stderr = String::from_utf8(output.stderr).expect("stderr must be UTF-8");
    let expected_prefix = format!("{}:2:32: error[name.undefined]: ", dep.display());
    assert!(
        stderr.starts_with(&expected_prefix),
        "expected WP2 text diagnostic prefix `{expected_prefix}`, got `{stderr}`"
    );
}
