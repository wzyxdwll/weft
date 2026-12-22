//! Embedding API and native desktop host for `.wf` UI programs (RFC 0010).
//!
//! `weft-host` loads a `.wf` entry file and its import graph, runs the desktop window, GPU
//! presentation, system text layout, optional hot-reload watcher, and provides the asynchronous
//! host bridge for supplying root prop values, applying partial patches, and receiving bound root
//! callback events.
//!
//! # Overview
//!
//! ```no_run
//! use std::sync::{Arc, Mutex};
//! use weft_host::{App, ErrorFlow, HostValue, PatchOp, PathStep, Program};
//!
//! struct Task {
//!     id: i64,
//!     title: String,
//!     done: bool,
//! }
//!
//! fn load_tasks() -> Vec<Task> {
//!     Vec::new()
//! }
//!
//! fn to_host_value(tasks: &[Task]) -> HostValue {
//!     HostValue::List(
//!         tasks
//!             .iter()
//!             .map(|task| {
//!                 HostValue::Record(vec![
//!                     ("id".into(), HostValue::Int(task.id)),
//!                     ("title".into(), HostValue::String(task.title.clone())),
//!                     ("done".into(), HostValue::Bool(task.done)),
//!                 ])
//!             })
//!             .collect(),
//!     )
//! }
//!
//! fn main() -> Result<(), weft_host::Error> {
//!     let program = Program::load("examples/todo/app.wf")?;
//!     let mut app = App::new(program);
//!     app.set_prop("loading", HostValue::Bool(true))?;
//!
//!     let tasks = Arc::new(Mutex::new(Vec::<Task>::new()));
//!
//!     app.on_event("on_toggle", {
//!         let tasks = Arc::clone(&tasks);
//!         move |event, cx| {
//!             let [HostValue::Int(id), HostValue::Bool(done)] = event.args() else {
//!                 return;
//!             };
//!             let mut tasks = tasks.lock().unwrap();
//!             let Some(index) = tasks.iter().position(|task| task.id == *id) else {
//!                 return;
//!             };
//!             let path = vec![PathStep::Index(index), PathStep::Field("done".into())];
//!             let set = PatchOp::Set {
//!                 path,
//!                 value: HostValue::Bool(*done),
//!             };
//!             if cx.patch("tasks", vec![set]).is_ok() {
//!                 tasks[index].done = *done;
//!             }
//!         }
//!     })?;
//!
//!     app.on_error(|error| {
//!         eprintln!("{error}");
//!         ErrorFlow::Continue
//!     });
//!
//!     let handle = app.handle();
//!     std::thread::spawn(move || {
//!         let loaded = load_tasks();
//!         let mut tasks = tasks.lock().unwrap();
//!         if handle.set_prop("tasks", to_host_value(&loaded)).is_ok() {
//!             *tasks = loaded;
//!         }
//!         let _ = handle.set_prop("loading", HostValue::Bool(false));
//!     });
//!
//!     app.run()
//! }
//! ```

#![warn(missing_docs)]

mod core;
mod dev;
mod diagnostics;
mod queue;
mod timing;
mod window;

#[cfg(test)]
mod frame_tests;
#[cfg(test)]
mod host_tests;
#[cfg(test)]
mod reload_tests;

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Write};
use std::marker::PhantomData;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;

use weft_compiler::program::ComponentId;
use weft_compiler::ExecutableProgram;
use weft_engine::{
    check_host_binding, check_host_write, release_host_write, HostSetup, HostWrite, Revision,
    RuntimeErrorSink,
};

pub use weft_engine::HostEvent as Event;
pub use weft_engine::{HostError, HostValue, PatchOp, PathStep, RuntimeError};
pub use weft_syntax::{Diagnostic, Span};

pub use crate::diagnostics::{write_diagnostics, Diagnostics};
pub use crate::queue::{
    AppHandle, Context, MAX_QUEUED_CALLS, MAX_QUEUED_ENTRIES, MAX_QUEUED_STRING_BYTES,
};
#[doc(hidden)]
pub use crate::timing::FrameRecorder;
pub use crate::timing::{FrameStage, FrameStats, FrameTiming};
#[doc(hidden)]
pub use crate::window::run_guarded_startup_sequence;
pub use crate::window::DEFAULT_INNER_SIZE;

#[cfg(test)]
use crate::core::HostCore;
use crate::core::{ErrorHandler, EventHandler, FrameHandler};
use crate::dev::ProjectWatch;
use crate::queue::{EndOnDrop, InitialValues, SharedState};
use crate::window::run_app_window;

/// Flow control returned by an error handler registered via [`App::on_error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorFlow {
    /// Keep the app running after handling this non-fatal error.
    Continue,
    /// End the app immediately and return this error from [`App::run`].
    Stop,
}

/// Errors produced when loading, configuring, watching, or running a Weft program (RFC 0010).
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// Fatal error loading a `.wf` entry file in [`Program::load`].
    Load(LoadError),
    /// Non-fatal error re-analyzing watched sources after an edit.
    Watch(LoadError),
    /// Non-fatal runtime error reported by the engine while the app stays interactive.
    Runtime(RuntimeError),
    /// Fatal error during startup, first frame, presentation, event loop, or a handler panic.
    Fatal(String),
    /// Fatal set-up validation error returned by [`App::set_prop`] or [`App::on_event`].
    Host(HostError),
}

impl Error {
    /// Returns `true` for fatal errors (`Load`, `Fatal`, `Host`) and `false` for non-fatal
    /// errors (`Watch`, `Runtime`).
    pub fn is_fatal(&self) -> bool {
        matches!(self, Self::Load(_) | Self::Fatal(_) | Self::Host(_))
    }

    /// Returns the target root prop name for a failed host write (`Runtime(HostWrite)` or a
    /// `Host` error naming a prop), or `None` otherwise.
    pub fn prop(&self) -> Option<&str> {
        match self {
            Self::Runtime(err) => err.prop(),
            Self::Host(err) => err.prop(),
            Self::Load(_) | Self::Watch(_) | Self::Fatal(_) => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(err) | Self::Watch(err) => fmt::Display::fmt(err, f),
            Self::Runtime(err) => fmt::Display::fmt(err, f),
            Self::Fatal(text) => f.write_str(text),
            Self::Host(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Load(err) | Self::Watch(err) => Some(err),
            Self::Runtime(err) => Some(err),
            Self::Host(err) => Some(err),
            Self::Fatal(_) => None,
        }
    }
}

impl From<HostError> for Error {
    fn from(error: HostError) -> Self {
        Self::Host(error)
    }
}

/// Cause of a failure in [`Program::load`] or a watched source reload (RFC 0010).
#[derive(Debug)]
#[non_exhaustive]
pub enum LoadError {
    /// Syntax or semantic diagnostics were reported in the entry file or a reachable import.
    Diagnostics(Diagnostics),
    /// The entry file could not be resolved or read.
    Unreadable {
        /// Entry path as supplied by the caller.
        path: PathBuf,
        /// Underlying I/O error.
        error: io::Error,
    },
    /// The entry file had no diagnostics but declared no component.
    NoComponent {
        /// Entry path as supplied by the caller.
        path: PathBuf,
    },
    /// Defensive case: analysis reported no diagnostics but produced no executable program.
    #[doc(hidden)]
    MissingProgram {
        /// Entry path as supplied by the caller.
        path: PathBuf,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Diagnostics(diags) => fmt::Display::fmt(diags, f),
            Self::Unreadable { path, error } => {
                write!(f, "failed to read `{}`: {error}", path.display())
            }
            Self::NoComponent { path } => {
                write!(f, "no component found in `{}`", path.display())
            }
            Self::MissingProgram { path } => {
                write!(f, "validated program missing for `{}`", path.display())
            }
        }
    }
}

impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unreadable { error, .. } => Some(error),
            Self::Diagnostics(_) | Self::NoComponent { .. } | Self::MissingProgram { .. } => None,
        }
    }
}

/// A validated `.wf` program loaded from an entry file, ready to be run in an [`App`].
///
/// Loading also records the files and byte ranges read by the compiler so [`App::watch_sources`]
/// can start watching from that exact baseline and detect edits made between [`Program::load`]
/// and [`App::run`].
pub struct Program {
    revision: Revision,
    watch: Option<ProjectWatch>,
}

impl Program {
    /// Load and validate the `.wf` entry file and its reachable imports.
    pub fn load(entry: impl AsRef<Path>) -> Result<Program, Error> {
        let entry = entry.as_ref();
        let (watch, result) = ProjectWatch::load(entry);
        let revision = result.map_err(Error::Load)?;
        Ok(Self {
            revision,
            watch: Some(watch),
        })
    }

    pub(crate) fn executable(&self) -> &Arc<ExecutableProgram> {
        self.revision.program()
    }

    pub(crate) fn component_id(&self) -> ComponentId {
        self.revision.component_id()
    }

    pub(crate) fn take_watch(&mut self) -> Option<ProjectWatch> {
        self.watch.take()
    }

    pub(crate) fn into_revision(self) -> Revision {
        self.revision
    }

    pub(crate) fn into_executable_and_root(self) -> (Arc<ExecutableProgram>, ComponentId) {
        let program = Arc::clone(self.revision.program());
        let root = self.revision.component_id();
        (program, root)
    }

    /// Internal accessor used by `weft-cli` unit tests to inspect the loaded executable program.
    #[doc(hidden)]
    pub fn executable_program(&self) -> (&Arc<ExecutableProgram>, ComponentId) {
        (self.executable(), self.component_id())
    }
}

/// Configurable Weft desktop application host (RFC 0010).
///
/// An `App` stays on the UI thread (it is not `Send`). Configure initial root props, event
/// handlers, error handling, window options, and optional source watching before calling
/// [`App::run`]. Dropping an `App` without calling `run` ends it so any outstanding
/// [`AppHandle`] reports [`HostError::Closed`].
pub struct App {
    program: Program,
    initial_values: InitialValues,
    event_handlers: HashMap<String, EventHandler>,
    bound_callbacks: Vec<String>,
    error_handler: Option<ErrorHandler>,
    frame_handler: Option<FrameHandler>,
    watch_sources: bool,
    exit_on_escape: bool,
    custom_title: Option<String>,
    inner_size: (f64, f64),
    shared: Arc<SharedState>,
    end_guard: EndOnDrop,
    _not_send: PhantomData<Rc<()>>,
}

impl App {
    /// Create a new `App` for `program` without opening a window or instantiating components yet.
    pub fn new(program: Program) -> App {
        let shared = Arc::new(SharedState::new(
            Arc::clone(program.executable()),
            program.component_id(),
        ));
        let end_guard = EndOnDrop::new(Arc::clone(&shared));
        Self {
            program,
            initial_values: InitialValues::default(),
            event_handlers: HashMap::new(),
            bound_callbacks: Vec::new(),
            error_handler: None,
            frame_handler: None,
            watch_sources: false,
            exit_on_escape: false,
            custom_title: None,
            inner_size: DEFAULT_INNER_SIZE,
            shared,
            end_guard,
            _not_send: PhantomData,
        }
    }

    /// Supply an initial value for the root component's `prop` before [`App::run`].
    ///
    /// Replaces any previous initial value for the same prop. Initializers in the root component
    /// observe this value when the root instance is created.
    pub fn set_prop(&mut self, prop: &str, value: HostValue) -> Result<(), HostError> {
        let write = HostWrite::Set {
            prop: prop.to_owned(),
            value,
        };
        if let Err(err) = check_host_write(
            self.program.executable(),
            self.program.component_id(),
            &write,
        ) {
            release_host_write(write);
            return Err(err);
        }
        if let HostWrite::Set { prop, value } = write {
            self.initial_values.insert(prop, value);
        }
        Ok(())
    }

    /// Bind an `action`-typed root callback prop `prop` to `handler`.
    ///
    /// Fails with [`HostError::UnknownProp`], [`HostError::NonActionPropBinding`], or
    /// [`HostError::DuplicateBinding`] when invalid.
    pub fn on_event(
        &mut self,
        prop: &str,
        handler: impl FnMut(&Event, &mut Context) + 'static,
    ) -> Result<(), HostError> {
        check_host_binding(self.program.executable(), self.program.component_id(), prop)?;
        if self.event_handlers.contains_key(prop) {
            return Err(HostError::DuplicateBinding {
                prop: prop.to_owned(),
            });
        }
        self.event_handlers
            .insert(prop.to_owned(), Box::new(handler));
        self.bound_callbacks.push(prop.to_owned());
        Ok(())
    }

    /// Install a handler for non-fatal errors ([`Error::Runtime`] and [`Error::Watch`]).
    ///
    /// Without an error handler, non-fatal errors print to `stderr` in the format used by
    /// `weft run` and `weft dev`.
    pub fn on_error(&mut self, handler: impl FnMut(&Error) -> ErrorFlow + 'static) {
        self.error_handler = Some(Box::new(handler));
    }

    /// Install a handler that receives the timing of every submitted frame (RFC 0013).
    ///
    /// The handler runs on the window thread after the frame is presented and its events and
    /// errors are delivered, and not when one of those ends the app. Its own time belongs to no
    /// record. It receives no [`Context`], so it cannot write props directly; it can use an
    /// [`AppHandle`]. A second call replaces the first handler. A panic in it ends the app like a
    /// panic in an event handler.
    ///
    /// The times are CPU time on the window thread, not GPU time. Without a handler no clock is
    /// read.
    pub fn on_frame(&mut self, handler: impl FnMut(&FrameTiming) + 'static) {
        self.frame_handler = Some(Box::new(handler));
    }

    /// Enable the development file watcher so edits to the entry file or its imports reload live.
    pub fn watch_sources(&mut self) {
        self.watch_sources = true;
    }

    /// Configure whether pressing `Escape` closes the window (default: `false`).
    pub fn exit_on_escape(&mut self, enabled: bool) {
        self.exit_on_escape = enabled;
    }

    /// Override the window title.
    ///
    /// Without a custom title, the window uses `Weft — <root component>` and tracks root component
    /// renames across reloads.
    pub fn title(&mut self, title: impl Into<String>) {
        self.custom_title = Some(title.into());
    }

    /// Set the initial window inner size in logical pixels (default: [`DEFAULT_INNER_SIZE`]).
    pub fn inner_size(&mut self, width: f64, height: f64) {
        self.inner_size = (width, height);
    }

    /// Return a cloneable, thread-safe [`AppHandle`] for queueing writes and exit requests.
    pub fn handle(&self) -> AppHandle {
        AppHandle::new(Arc::clone(&self.shared))
    }

    /// Instantiate the root component, drain queued writes, open the window, and run the event
    /// loop on the current (main) thread until the window closes, exit is requested, or an error
    /// ends the app.
    pub fn run(mut self) -> Result<(), Error> {
        let setup = HostSetup {
            values: self.initial_values.take_all(),
            bindings: self.bound_callbacks,
        };
        run_app_window(
            self.program,
            setup,
            self.watch_sources,
            self.shared,
            self.end_guard,
            self.event_handlers,
            self.error_handler,
            self.frame_handler,
            self.custom_title,
            self.inner_size,
            self.exit_on_escape,
        )
    }

    #[cfg(test)]
    pub(crate) fn start_core_for_test(
        mut self,
        default_error_sink: Option<Arc<Mutex<Vec<u8>>>>,
    ) -> Result<(HostCore, Option<ProjectWatch>), Error> {
        let watch = if self.watch_sources {
            self.program.take_watch()
        } else {
            None
        };
        let setup = HostSetup {
            values: self.initial_values.take_all(),
            bindings: self.bound_callbacks,
        };
        let mut core = HostCore::start(
            self.program,
            setup,
            self.watch_sources,
            self.shared,
            self.end_guard,
            self.event_handlers,
            self.error_handler,
            default_error_sink,
        )?;
        if let Some(handler) = self.frame_handler {
            core.set_frame_handler(handler);
        }
        Ok((core, watch))
    }
}

/// Escape embedded CR/LF line breaks so single-line error messages stay on one line while
/// preserving full upstream multiline error context.
pub(crate) fn sanitize_single_line(text: &str) -> String {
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
pub(crate) fn write_line_safe(writer: &mut impl Write, text: &str) -> io::Result<()> {
    match writeln!(writer, "{text}") {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(err),
    }
}

/// Default non-fatal error printer used when no `App::on_error` handler is installed.
pub(crate) fn write_default_error(error: &Error, out: &mut impl Write) {
    match error {
        Error::Runtime(runtime_err) => {
            RuntimeErrorSink::report(out, runtime_err.clone());
        }
        Error::Watch(LoadError::Diagnostics(diags)) => {
            let _ = diags.write_text(out);
        }
        Error::Watch(other) => {
            let _ = write_line_safe(
                out,
                &format!("error: {}", sanitize_single_line(&other.to_string())),
            );
        }
        other => {
            let _ = write_line_safe(out, &sanitize_single_line(&other.to_string()));
        }
    }
}

fn drop_silencing_panics<T>(value: T) {
    if let Err(payload) = catch_unwind(AssertUnwindSafe(move || drop(value))) {
        if let Err(nested) = catch_unwind(AssertUnwindSafe(move || drop(payload))) {
            std::mem::forget(nested);
        }
    }
}

pub(crate) fn panic_payload_to_string(payload: Box<dyn std::any::Any + Send>) -> String {
    let message = if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic payload".to_string()
    };
    drop_silencing_panics(payload);
    message
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};

    pub(crate) struct UniqueTempDir {
        pub(crate) path: PathBuf,
    }

    impl UniqueTempDir {
        pub(crate) fn new_in(parent: &Path) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(1);
            let pid = std::process::id();
            loop {
                let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
                let candidate = parent.join(format!("weft_host_test_{pid}_{seq}"));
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

    #[cfg(any(unix, windows))]
    pub(crate) fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_dir(target, link) {
            assert_eq!(
                e.raw_os_error(),
                Some(1314),
                "failed to create test symlink: {e}"
            );
            let output = std::process::Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "$ErrorActionPreference='Stop'\nNew-Item -ItemType Junction -Path $env:WEFT_TEST_LINK -Target $env:WEFT_TEST_TARGET | Out-Null",
                ])
                .env("WEFT_TEST_LINK", link)
                .env("WEFT_TEST_TARGET", target)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "junction setup: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
