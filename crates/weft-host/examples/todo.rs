//! Native desktop Todo app host using `weft-host` (RFC 0010, RFC 0011).
//!
//! Usage: `cargo run -p weft-host --example todo -- [--watch] [TASKS_FILE]`

use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use weft_host::{App, ErrorFlow, HostError, HostValue, PatchOp, PathStep, Program};

const MAX_TASKS_FILE_BYTES: u64 = 1024 * 1024;
const USAGE: &str = "usage: todo [--watch] [TASKS_FILE]";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Task {
    id: i64,
    title: String,
    done: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Args {
    watch: bool,
    tasks_file: PathBuf,
}

struct Model {
    tasks: Vec<Task>,
    next_id: i64,
    save_tx: Option<mpsc::Sender<Vec<Task>>>,
}

impl Model {
    fn new() -> Self {
        Self {
            tasks: Vec::new(),
            next_id: 1,
            save_tx: None,
        }
    }

    fn schedule_save(&self) {
        if let Some(tx) = &self.save_tx {
            let _ = tx.send(self.tasks.clone());
        }
    }

    fn add_task<E>(
        &mut self,
        raw_title: &str,
        queue_patch: impl FnOnce(Vec<PatchOp>) -> Result<(), E>,
    ) -> Result<bool, E> {
        let Some(title) = normalize_add_title(raw_title) else {
            return Ok(false);
        };
        let task = Task {
            id: self.next_id,
            title,
            done: false,
        };
        let op = PatchOp::Push {
            path: Vec::new(),
            value: task_to_host_value(&task),
        };
        queue_patch(vec![op])?;
        self.next_id = self.next_id.saturating_add(1);
        self.tasks.push(task);
        self.schedule_save();
        Ok(true)
    }

    fn toggle_task<E>(
        &mut self,
        id: i64,
        done: bool,
        queue_patch: impl FnOnce(Vec<PatchOp>) -> Result<(), E>,
    ) -> Result<bool, E> {
        let Some(index) = self.tasks.iter().position(|task| task.id == id) else {
            return Ok(false);
        };
        let op = PatchOp::Set {
            path: vec![PathStep::Index(index), PathStep::Field("done".into())],
            value: HostValue::Bool(done),
        };
        queue_patch(vec![op])?;
        if let Some(task) = self.tasks.get_mut(index) {
            task.done = done;
        }
        self.schedule_save();
        Ok(true)
    }
}

fn default_tasks_file() -> PathBuf {
    env::temp_dir().join("weft-todo.txt")
}

fn todo_entry_path() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .map(|root| root.join("examples").join("todo").join("app.wf"))
        .unwrap_or_else(|| {
            manifest_dir
                .join("..")
                .join("..")
                .join("examples")
                .join("todo")
                .join("app.wf")
        })
}

fn parse_args<I, S>(args: I) -> Result<Args, &'static str>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut watch = false;
    let mut tasks_file: Option<PathBuf> = None;

    for raw in args {
        let arg: OsString = raw.into();
        if arg == "--watch" {
            if watch {
                return Err(USAGE);
            }
            watch = true;
            continue;
        }
        if arg.is_empty() || arg.as_encoded_bytes().starts_with(b"-") {
            return Err(USAGE);
        }
        if tasks_file.is_some() {
            return Err(USAGE);
        }
        tasks_file = Some(PathBuf::from(arg));
    }

    Ok(Args {
        watch,
        tasks_file: tasks_file.unwrap_or_else(default_tasks_file),
    })
}

fn normalize_add_title(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn task_to_host_value(task: &Task) -> HostValue {
    HostValue::Record(vec![
        ("id".into(), HostValue::Int(task.id)),
        ("title".into(), HostValue::String(task.title.clone())),
        ("done".into(), HostValue::Bool(task.done)),
    ])
}

fn tasks_to_host_value(tasks: &[Task]) -> HostValue {
    HostValue::List(tasks.iter().map(task_to_host_value).collect())
}

fn parse_tasks_bytes(bytes: &[u8]) -> Vec<Task> {
    let text = String::from_utf8_lossy(bytes);
    let mut tasks = Vec::new();
    let mut next_id: i64 = 1;
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let (done, title) = if let Some(rest) = line.strip_prefix("[ ] ") {
            (false, rest)
        } else if let Some(rest) = line.strip_prefix("[x] ") {
            (true, rest)
        } else {
            continue;
        };
        tasks.push(Task {
            id: next_id,
            title: title.to_owned(),
            done,
        });
        next_id = next_id.saturating_add(1);
    }
    tasks
}

fn sanitize_title_for_save(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut chars = title.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(' ');
            }
            '\n' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}' => {
                out.push(' ');
            }
            other => out.push(other),
        }
    }
    out
}

fn format_tasks(tasks: &[Task]) -> String {
    let mut out = String::new();
    for task in tasks {
        let prefix = if task.done { "[x] " } else { "[ ] " };
        out.push_str(prefix);
        out.push_str(&sanitize_title_for_save(&task.title));
        out.push('\n');
    }
    out
}

fn load_tasks_file(path: &Path) -> Result<Vec<Task>, String> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("failed to read `{}`: {err}", path.display())),
    };

    let mut bytes = Vec::new();
    file.take(MAX_TASKS_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("failed to read `{}`: {err}", path.display()))?;

    if bytes.len() as u64 > MAX_TASKS_FILE_BYTES {
        return Err(format!(
            "tasks file `{}` exceeds {} bytes",
            path.display(),
            MAX_TASKS_FILE_BYTES
        ));
    }

    Ok(parse_tasks_bytes(&bytes))
}

fn create_temp_file_in(dir: &Path) -> io::Result<(PathBuf, File)> {
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let pid = std::process::id();
    loop {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = dir.join(format!(".weft-todo.{pid}.{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
}

fn save_tasks_file(path: &Path, tasks: &[Task]) -> io::Result<()> {
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            fs::create_dir_all(parent)?;
            parent
        }
        _ => Path::new("."),
    };

    let content = format_tasks(tasks);
    let (tmp_path, mut tmp_file) = create_temp_file_in(dir)?;

    let write_result = (|| -> io::Result<()> {
        tmp_file.write_all(content.as_bytes())?;
        tmp_file.flush()?;
        Ok(())
    })();
    drop(tmp_file);

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

fn writer_loop(path: PathBuf, rx: mpsc::Receiver<Vec<Task>>) {
    while let Ok(mut latest) = rx.recv() {
        while let Ok(newer) = rx.try_recv() {
            latest = newer;
        }
        if let Err(err) = save_tasks_file(&path, &latest) {
            eprintln!("failed to save tasks to `{}`: {err}", path.display());
        }
    }
}

fn run_todo(args: Args) -> Result<(), String> {
    let program = Program::load(todo_entry_path()).map_err(|err| err.to_string())?;
    let mut app = App::new(program);
    app.title("Weft Todo");
    app.inner_size(560.0, 480.0);
    app.exit_on_escape(true);
    if args.watch {
        app.watch_sources();
    }
    app.set_prop("loading", HostValue::Bool(true))
        .map_err(|err| err.to_string())?;

    let model = Arc::new(Mutex::new(Model::new()));

    app.on_event("on_add", {
        let model = Arc::clone(&model);
        move |event, cx| {
            let [HostValue::String(title)] = event.args() else {
                return;
            };
            let mut model = model.lock().unwrap();
            if let Err(err) = model.add_task(title, |ops| cx.patch("tasks", ops)) {
                if !matches!(err, HostError::Closed) {
                    eprintln!("failed to add task: {err}");
                }
            }
        }
    })
    .map_err(|err| err.to_string())?;

    app.on_event("on_toggle", {
        let model = Arc::clone(&model);
        move |event, cx| {
            let [HostValue::Int(id), HostValue::Bool(done)] = event.args() else {
                return;
            };
            let mut model = model.lock().unwrap();
            if let Err(err) = model.toggle_task(*id, *done, |ops| cx.patch("tasks", ops)) {
                if !matches!(err, HostError::Closed) {
                    eprintln!("failed to toggle task: {err}");
                }
            }
        }
    })
    .map_err(|err| err.to_string())?;

    app.on_error(|error| {
        eprintln!("{error}");
        ErrorFlow::Continue
    });

    let (save_tx, save_rx) = mpsc::channel::<Vec<Task>>();
    let writer_path = args.tasks_file.clone();
    let writer = thread::Builder::new()
        .name("todo-writer".into())
        .spawn(move || writer_loop(writer_path, save_rx))
        .map_err(|err| format!("failed to start writer thread: {err}"))?;

    let handle = app.handle();
    let loader_model = Arc::clone(&model);
    let loader_path = args.tasks_file;
    let loader = thread::Builder::new()
        .name("todo-loader".into())
        .spawn(move || match load_tasks_file(&loader_path) {
            Ok(loaded) => {
                let host_value = tasks_to_host_value(&loaded);
                let next_id = loaded.last().map_or(1, |task| task.id.saturating_add(1));
                let mut model = loader_model.lock().unwrap();
                match handle.set_prop("tasks", host_value) {
                    Ok(()) => {
                        model.tasks = loaded;
                        model.next_id = next_id;
                        model.save_tx = Some(save_tx);
                    }
                    Err(HostError::Closed) => return,
                    Err(err) => {
                        eprintln!("failed to load tasks: {err}");
                        drop(save_tx);
                        model.tasks.clear();
                        model.next_id = 1;
                        model.save_tx = None;
                    }
                }
                let _ = handle.set_prop("loading", HostValue::Bool(false));
            }
            Err(err) => {
                eprintln!("{err}");
                drop(save_tx);
                let mut model = loader_model.lock().unwrap();
                model.tasks.clear();
                model.next_id = 1;
                model.save_tx = None;
                let _ = handle.set_prop("loading", HostValue::Bool(false));
            }
        })
        .map_err(|err| format!("failed to start loader thread: {err}"))?;

    let run_result = app.run().map_err(|err| err.to_string());

    let _ = loader.join();
    {
        model.lock().unwrap().save_tx = None;
    }
    let _ = writer.join();

    run_result
}

fn main() -> ExitCode {
    let args = match parse_args(env::args_os().skip(1)) {
        Ok(args) => args,
        Err(usage) => {
            eprintln!("{usage}");
            return ExitCode::from(2);
        }
    };

    eprintln!("tasks file: {}", args.tasks_file.display());

    match run_todo(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new() -> Self {
            static DIR_SEQ: AtomicU64 = AtomicU64::new(1);
            let pid = std::process::id();
            loop {
                let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
                let candidate = env::temp_dir().join(format!("weft_todo_test_{pid}_{seq}"));
                match fs::create_dir(&candidate) {
                    Ok(()) => return Self { path: candidate },
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(err) => panic!("failed to create test dir: {err}"),
                }
            }
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn format_round_trip() {
        let tasks = vec![
            Task {
                id: 1,
                title: "Buy milk".into(),
                done: false,
            },
            Task {
                id: 2,
                title: "Ship M3c".into(),
                done: true,
            },
            Task {
                id: 3,
                title: "中文任务".into(),
                done: false,
            },
        ];
        let encoded = format_tasks(&tasks);
        assert_eq!(encoded, "[ ] Buy milk\n[x] Ship M3c\n[ ] 中文任务\n");
        assert_eq!(parse_tasks_bytes(encoded.as_bytes()), tasks);
    }

    #[test]
    fn format_skips_empty_and_unrecognized_lines_and_handles_invalid_utf8() {
        let raw = b"\n   \n# comment\n[X] wrong case\n[ ]missing space\n[ ] First\nnot a task\n[x] caf\xff\n\n";
        let parsed = parse_tasks_bytes(raw);
        assert_eq!(
            parsed,
            vec![
                Task {
                    id: 1,
                    title: "First".into(),
                    done: false,
                },
                Task {
                    id: 2,
                    title: "caf\u{FFFD}".into(),
                    done: true,
                },
            ]
        );
    }

    #[test]
    fn format_strips_crlf_and_trailing_cr_on_load() {
        let raw = b"[ ] Alpha\r\n[x] Beta\r\n[ ] Gamma\r";
        let parsed = parse_tasks_bytes(raw);
        assert_eq!(
            parsed,
            vec![
                Task {
                    id: 1,
                    title: "Alpha".into(),
                    done: false,
                },
                Task {
                    id: 2,
                    title: "Beta".into(),
                    done: true,
                },
                Task {
                    id: 3,
                    title: "Gamma".into(),
                    done: false,
                },
            ]
        );
    }

    #[test]
    fn format_replaces_line_breaks_in_title_with_space_on_save() {
        let tasks = vec![
            Task {
                id: 1,
                title: "Line one\nLine two".into(),
                done: false,
            },
            Task {
                id: 2,
                title: "Win\r\nBreak\rOld".into(),
                done: true,
            },
        ];
        let encoded = format_tasks(&tasks);
        assert_eq!(encoded, "[ ] Line one Line two\n[x] Win Break Old\n");
        let reparsed = parse_tasks_bytes(encoded.as_bytes());
        assert_eq!(reparsed.len(), 2);
        assert_eq!(reparsed[0].title, "Line one Line two");
        assert_eq!(reparsed[1].title, "Win Break Old");
    }

    #[test]
    fn parse_args_covers_all_forms_and_rejects_unknown_flags() {
        assert_eq!(
            parse_args(Vec::<&str>::new()),
            Ok(Args {
                watch: false,
                tasks_file: default_tasks_file(),
            })
        );
        assert_eq!(
            parse_args(["--watch"]),
            Ok(Args {
                watch: true,
                tasks_file: default_tasks_file(),
            })
        );
        assert_eq!(
            parse_args(["my-tasks.txt"]),
            Ok(Args {
                watch: false,
                tasks_file: PathBuf::from("my-tasks.txt"),
            })
        );
        assert_eq!(
            parse_args(["--watch", "my-tasks.txt"]),
            Ok(Args {
                watch: true,
                tasks_file: PathBuf::from("my-tasks.txt"),
            })
        );
        assert_eq!(
            parse_args(["my-tasks.txt", "--watch"]),
            Ok(Args {
                watch: true,
                tasks_file: PathBuf::from("my-tasks.txt"),
            })
        );
        assert!(parse_args(["--unknown"]).is_err());
        assert!(parse_args(["-w"]).is_err());
        assert!(parse_args(["--watch", "--watch"]).is_err());
        assert!(parse_args(["a.txt", "b.txt"]).is_err());
    }

    #[test]
    fn on_add_trims_title_and_ignores_empty_titles() {
        let (tx, rx) = mpsc::channel();
        let mut model = Model {
            tasks: Vec::new(),
            next_id: 1,
            save_tx: Some(tx),
        };

        // Empty and whitespace-only titles are ignored without queueing a patch or saving.
        let mut called = false;
        assert_eq!(
            model.add_task("", |_| {
                called = true;
                Ok::<(), ()>(())
            }),
            Ok(false)
        );
        assert_eq!(
            model.add_task("   \t\n  ", |_| {
                called = true;
                Ok::<(), ()>(())
            }),
            Ok(false)
        );
        assert!(!called);
        assert!(model.tasks.is_empty());
        assert_eq!(model.next_id, 1);
        assert!(rx.try_recv().is_err());

        // Non-empty title is trimmed, patched via Push, added to model, and scheduled for save.
        let mut queued_ops = Vec::new();
        assert_eq!(
            model.add_task("  Buy milk  ", |ops| {
                queued_ops = ops;
                Ok::<(), ()>(())
            }),
            Ok(true)
        );
        assert_eq!(
            queued_ops,
            vec![PatchOp::Push {
                path: Vec::new(),
                value: HostValue::Record(vec![
                    ("id".into(), HostValue::Int(1)),
                    ("title".into(), HostValue::String("Buy milk".into())),
                    ("done".into(), HostValue::Bool(false)),
                ]),
            }]
        );
        assert_eq!(
            model.tasks,
            vec![Task {
                id: 1,
                title: "Buy milk".into(),
                done: false,
            }]
        );
        assert_eq!(model.next_id, 2);
        assert_eq!(rx.try_recv().unwrap(), model.tasks);

        // If queueing the patch fails, model and save channel stay untouched.
        assert_eq!(
            model.add_task("Ignored on error", |_| Err("full")),
            Err("full")
        );
        assert_eq!(model.tasks.len(), 1);
        assert_eq!(model.next_id, 2);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn file_io_missing_save_overwrite_and_size_limit() {
        let dir = TestTempDir::new();
        let path = dir.path.join("tasks.txt");

        // Missing file loads as empty list.
        assert_eq!(load_tasks_file(&path), Ok(Vec::new()));

        // Saving writes through a temp file and renames cleanly, including overwrites.
        let first = vec![Task {
            id: 1,
            title: "One".into(),
            done: false,
        }];
        save_tasks_file(&path, &first).unwrap();
        assert_eq!(load_tasks_file(&path), Ok(first));

        let second = vec![
            Task {
                id: 1,
                title: "One".into(),
                done: true,
            },
            Task {
                id: 2,
                title: "Two".into(),
                done: false,
            },
        ];
        save_tasks_file(&path, &second).unwrap();
        assert_eq!(load_tasks_file(&path), Ok(second));

        // Files larger than 1 MiB fail to load.
        let oversized = vec![b'a'; (MAX_TASKS_FILE_BYTES as usize) + 1];
        fs::write(&path, oversized).unwrap();
        assert!(load_tasks_file(&path).is_err());
    }

    #[test]
    fn on_toggle_patches_by_id_and_writer_drains_to_latest() {
        let (tx, rx) = mpsc::channel();
        let mut model = Model {
            tasks: vec![
                Task {
                    id: 10,
                    title: "First".into(),
                    done: false,
                },
                Task {
                    id: 20,
                    title: "Second".into(),
                    done: false,
                },
            ],
            next_id: 21,
            save_tx: Some(tx),
        };

        // Unknown id does nothing.
        assert_eq!(model.toggle_task(99, true, |_| Ok::<(), ()>(())), Ok(false));
        assert!(rx.try_recv().is_err());

        // Matching id sends PatchOp::Set at index 1, field `done`, and queues a save snapshot.
        let mut ops = Vec::new();
        assert_eq!(
            model.toggle_task(20, true, |patch_ops| {
                ops = patch_ops;
                Ok::<(), ()>(())
            }),
            Ok(true)
        );
        assert_eq!(
            ops,
            vec![PatchOp::Set {
                path: vec![PathStep::Index(1), PathStep::Field("done".into())],
                value: HostValue::Bool(true),
            }]
        );
        assert!(model.tasks[1].done);

        // Queue a second change so the writer drains to the latest snapshot.
        assert_eq!(model.toggle_task(10, true, |_| Ok::<(), ()>(())), Ok(true));
        model.save_tx = None;

        let dir = TestTempDir::new();
        let path = dir.path.join("drained.txt");
        writer_loop(path.clone(), rx);
        let saved = load_tasks_file(&path).unwrap();
        assert_eq!(saved.len(), 2);
        assert!(saved[0].done);
        assert!(saved[1].done);
    }
}
