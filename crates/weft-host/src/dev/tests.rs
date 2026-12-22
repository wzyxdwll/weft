use super::*;
use crate::test_support::UniqueTempDir;
use std::fs;

const ENTRY: &str = r#"import "./theme.wf" { card }
component Counter { view { Column.use(card) { Text("counter") } } }"#;
const THEME: &str = r#"import "./token.wf" { base } pub style card { use: base }"#;
const TOKEN: &str = "pub style base { bg: #123 }";

#[test]
fn polls_transitive_content_missing_inputs_and_the_current_graph_only() {
    let dir = UniqueTempDir::new_in(&std::env::temp_dir());
    let entry = dir.path.join("app.wf");
    let theme = dir.path.join("theme.wf");
    let token = dir.path.join("token.wf");
    fs::write(&entry, ENTRY).unwrap();
    fs::write(&theme, THEME).unwrap();
    fs::write(&token, TOKEN).unwrap();
    let (mut watch, initial) = ProjectWatch::load(&entry);
    assert!(initial.is_ok());
    assert!(watch.poll().is_none());
    let mtime = fs::metadata(&token).unwrap().modified().unwrap();
    fs::write(&token, TOKEN.replace("#123", "#456")).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&token)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    assert!(watch.poll().unwrap().is_ok());
    assert!(watch.poll().is_none());

    let incoming = dir.path.join("atomic-save.tmp");
    fs::write(&incoming, THEME.replace("token.wf", "added.wf")).unwrap();
    fs::rename(incoming, &theme).unwrap();
    assert!(matches!(watch.poll(), Some(Err(LoadError::Diagnostics(_)))));
    assert!(watch.poll().is_none());
    fs::write(dir.path.join("added.wf"), TOKEN).unwrap();
    assert!(watch.poll().unwrap().is_ok());
    fs::remove_file(&token).unwrap();
    assert!(watch.poll().is_none());

    fs::remove_file(&entry).unwrap();
    assert!(matches!(
        watch.poll(),
        Some(Err(LoadError::Unreadable { .. }))
    ));
    assert!(watch.poll().is_none());
    fs::write(&entry, ENTRY).unwrap();
    assert!(watch.poll().unwrap().is_ok());
    fs::remove_file(&theme).unwrap();
    assert!(watch.poll().unwrap().is_err());
    fs::write(&theme, "pub style card {}").unwrap();
    assert!(watch.poll().unwrap().is_ok());
}

#[test]
fn watcher_recovers_from_invalid_utf8_and_oversized_sources() {
    let dir = UniqueTempDir::new_in(&std::env::temp_dir());
    let entry = dir.path.join("app.wf");
    fs::write(&entry, [0xff, 0xfe]).unwrap();
    let (mut watch, initial) = ProjectWatch::load(&entry);
    assert!(initial.is_err());
    assert!(watch.poll().is_none());
    fs::File::create(&entry)
        .unwrap()
        .set_len((1 << 20) + 1)
        .unwrap();
    assert!(watch.poll().unwrap().is_err());
    assert!(watch.poll().is_none());
    fs::write(entry, r#"component A { view { Text("ok") } }"#).unwrap();
    assert!(watch.poll().unwrap().is_ok());
}

#[test]
fn comparison_stops_at_the_byte_limit_seen_by_the_compiler() {
    let bytes = vec![1, 2, 3];
    let mut sample = Sample {
        bytes: bytes.clone(),
        end: None,
    };
    assert!(sample.matches(&[1, 2, 3, 4][..]));
    assert!(sample.matches(&bytes[..]));
    assert!(!sample.matches(&[1, 2][..]));
    assert!(!sample.matches(&[0, 2, 3][..]));
    sample.end = Some(Ok(()));
    assert!(!sample.matches(&[1, 2, 3, 4][..]));
    assert!(sample.matches(&bytes[..]));
}

#[test]
fn worker_wakes_idle_host_for_dependency_errors_and_recovers_on_repair() {
    let dir = UniqueTempDir::new_in(&std::env::temp_dir());
    let entry = dir.path.join("app.wf");
    let theme = dir.path.join("theme.wf");
    fs::write(&entry, ENTRY).unwrap();
    fs::write(&theme, "pub style card {}").unwrap();
    let (project, initial) = ProjectWatch::load(&entry);
    initial.unwrap();
    let (wake, events) = mpsc::channel();
    let watcher = project.start(move || wake.send(()).is_ok()).unwrap();
    fs::remove_file(&theme).unwrap();
    events.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(watcher.take().unwrap().is_err());
    fs::write(theme, "pub style card {}").unwrap();
    events.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(watcher.take().unwrap().is_ok());
    assert!(watcher.take().is_none());
    drop(watcher);
    assert!(events.recv().is_err());
}

#[test]
fn rapid_saves_replace_a_full_mailbox_and_wake_once_until_drained() {
    let dir = UniqueTempDir::new_in(&std::env::temp_dir());
    let entry = dir.path.join("app.wf");
    let save = |name: &str, view: &str| {
        fs::write(&entry, format!("component {name} {{ view {{ {view} }} }}")).unwrap();
    };
    save("Initial", "Column");
    let (mut watch, initial) = ProjectWatch::load(&entry);
    initial.unwrap();
    let slot = Mutex::new(None);
    let wakes = std::cell::Cell::new(0);
    let wake = || {
        assert!(slot.try_lock().unwrap().is_some());
        wakes.set(wakes.get() + 1);
        true
    };

    save("First", "Row");
    assert!(watch.poll_and_wake(&slot, &wake));
    save("Broken", "MissingElement");
    assert!(watch.poll_and_wake(&slot, &wake));
    assert_eq!(wakes.get(), 1);
    let error = slot.lock().unwrap().take().unwrap().unwrap_err();
    let LoadError::Diagnostics(diags) = error else {
        panic!("expected the latest source diagnostic")
    };
    assert!(diags
        .diagnostics()
        .iter()
        .any(|d| d.file.as_deref() == Some(Path::new("app.wf"))
            && d.message.contains("MissingElement")));

    save("Fixed", "Row");
    assert!(watch.poll_and_wake(&slot, &wake));
    save("BrokenAgain", "AnotherMissingElement");
    assert!(watch.poll_and_wake(&slot, &wake));
    save("Intermediate", "Column");
    save("Latest", "Row");
    assert!(watch.poll_and_wake(&slot, &wake));
    assert_eq!(wakes.get(), 2);
    let latest = slot.lock().unwrap().take().unwrap().unwrap();
    assert_eq!(latest.component_name(), "Latest");
    assert!(watch.poll_and_wake(&slot, &wake));
    assert_eq!(wakes.get(), 2);
    assert!(slot.lock().unwrap().is_none());
}

#[cfg(any(unix, windows))]
#[test]
fn follows_retargeted_canonical_entry_and_import_aliases_even_for_identical_bytes() {
    use crate::test_support::link_dir;

    let dir = UniqueTempDir::new_in(&std::env::temp_dir());
    let first = dir.path.join("first");
    let second = dir.path.join("second");
    let link = dir.path.join("alias");
    for target in [&first, &second] {
        fs::create_dir(target).unwrap();
        fs::write(target.join("app.wf"), ENTRY).unwrap();
        fs::write(target.join("theme.wf"), "pub style card {}").unwrap();
    }
    link_dir(&first, &link);
    let root = dir.path.join("root.wf");
    fs::write(&root, ENTRY.replace("./theme.wf", "./alias/theme.wf")).unwrap();
    let (mut imports, initial) = ProjectWatch::load(&root);
    initial.unwrap();
    let (mut entry, initial) = ProjectWatch::load(&link.join("app.wf"));
    let original_entry = initial.unwrap().entry().to_path_buf();
    #[cfg(unix)]
    fs::remove_file(&link).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&link).unwrap();
    link_dir(&second, &link);
    imports.poll().unwrap().unwrap();
    assert_ne!(
        original_entry.as_path(),
        entry.poll().unwrap().unwrap().entry()
    );
    assert!(imports.poll().is_none());
    assert!(entry.poll().is_none());
}

#[test]
fn large_graphs_space_out_idle_reads() {
    let mut inputs = Inputs::default();
    assert_eq!(inputs.poll_interval(), Duration::from_millis(40));
    inputs.reads.insert(
        "file.wf".into(),
        Ok(Sample {
            bytes: vec![0; 1 << 20],
            end: Some(Ok(())),
        }),
    );
    assert_eq!(inputs.poll_interval(), Duration::from_millis(64));
    for i in 0..1024 {
        inputs
            .aliases
            .insert(format!("{i}.wf").into(), Ok("file.wf".into()));
    }
    assert!(inputs.poll_interval() >= Duration::from_millis(256));
}
