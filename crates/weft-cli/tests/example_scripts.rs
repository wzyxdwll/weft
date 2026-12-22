//! Every `examples/*/*.play` runs with `weft play` against the `.wf` file of the same stem.

use std::path::{Path, PathBuf};
use std::process::Command;

fn scripts() -> Vec<PathBuf> {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples");
    let entries = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    };
    let mut scripts: Vec<PathBuf> = entries(&examples)
        .iter()
        .filter(|path| path.is_dir())
        .flat_map(|dir| entries(dir))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "play")
        })
        .collect();
    scripts.sort();
    scripts
}

#[test]
fn every_example_script_passes() {
    let scripts = scripts();
    assert!(
        scripts.len() >= 3,
        "expected at least 3 example scripts, found {}",
        scripts.len()
    );

    let mut failures = Vec::new();
    for script in &scripts {
        let output = Command::new(env!("CARGO_BIN_EXE_weft"))
            .arg("play")
            .arg(script.with_extension("wf"))
            .arg(script)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() || !stdout.contains(r#""ok":true"#) {
            failures.push(format!(
                "{}: {}\nstdout: {stdout}\nstderr: {}",
                script.display(),
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
