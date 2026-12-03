//! File-aware reload input tracking. The compiler decides which aliases and bounded byte
//! ranges matter, including when an import or an incomplete editor save fails.
#[cfg(test)]
mod tests;

use std::cell::{RefCell, RefMut};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use weft_compiler::{analyze_entry, FileResolver, SourceResolver};
use weft_engine::{ReloadUpdate, Revision};
use weft_syntax::Diagnostic;

#[derive(Debug)]
pub(crate) enum DevError {
    Diagnostics {
        typed_entry: PathBuf,
        entry_id: PathBuf,
        diagnostics: Vec<Diagnostic>,
        sources: BTreeMap<Arc<Path>, Arc<str>>,
    },
    Message(String),
}

impl DevError {
    pub(crate) fn report(self, out: &mut impl Write) {
        match self {
            Self::Diagnostics {
                typed_entry,
                entry_id,
                diagnostics,
                sources,
            } => {
                let _ =
                    crate::report_diagnostics(&diagnostics, &sources, &typed_entry, &entry_id, out);
            }
            Self::Message(message) => {
                let _ = crate::write_line_safe(
                    out,
                    &format!("error: {}", crate::sanitize_single_line(&message)),
                );
            }
        }
    }
}

pub(crate) type WatchResult = Result<Revision, DevError>;

pub(crate) fn into_reload_update(
    result: WatchResult,
    diagnostics: &mut impl Write,
) -> ReloadUpdate {
    match result {
        Ok(revision) => ReloadUpdate::Ready(revision),
        Err(error) => {
            error.report(diagnostics);
            ReloadUpdate::Invalidated
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct IoFailure(io::ErrorKind, String);

impl From<io::Error> for IoFailure {
    fn from(error: io::Error) -> Self {
        Self(error.kind(), error.to_string())
    }
}

#[derive(Default)]
struct Sample {
    bytes: Vec<u8>,
    // None means the compiler stopped at a byte limit without observing EOF.
    end: Option<Result<(), IoFailure>>,
}

struct RecordingReader<'a> {
    inner: Box<dyn Read + 'a>,
    sample: RefMut<'a, Sample>,
}

impl Read for RecordingReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.inner.read(buf);
        match &result {
            Ok(0) if !buf.is_empty() => self.sample.end = Some(Ok(())),
            Ok(n) => self.sample.bytes.extend_from_slice(&buf[..*n]),
            Err(e) if e.kind() != io::ErrorKind::Interrupted => {
                self.sample.end = Some(Err(IoFailure(e.kind(), e.to_string())));
            }
            Err(_) => {}
        }
        result
    }
}

impl Sample {
    fn matches(&self, mut reader: impl Read) -> bool {
        let mut buf = [0; 8192];
        for expected in self.bytes.chunks(buf.len()) {
            let part = &mut buf[..expected.len()];
            if reader.read_exact(part).is_err() || part != expected {
                return false;
            }
        }
        let Some(expected) = &self.end else {
            return true;
        };
        loop {
            return match reader.read(&mut buf[..1]) {
                Ok(0) => expected.is_ok(),
                Ok(_) => false,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => expected.as_ref().err() == Some(&e.into()),
            };
        }
    }
}

#[derive(Default)]
struct Inputs {
    aliases: BTreeMap<PathBuf, Result<PathBuf, IoFailure>>,
    reads: BTreeMap<PathBuf, Result<Sample, IoFailure>>,
}

impl Inputs {
    /// Amortize idle reads of large graphs. Small projects retain the 40 ms edit cadence.
    fn poll_interval(&self) -> Duration {
        let bytes: usize = self
            .reads
            .values()
            .filter_map(|read| read.as_ref().ok())
            .map(|sample| sample.bytes.len())
            .sum();
        let paths = self.aliases.len() + self.reads.len();
        Duration::from_millis(40.max(bytes.div_ceil(16 * 1024)).max(paths.div_ceil(4)) as u64)
    }

    fn unchanged(&self, files: &FileResolver) -> bool {
        self.aliases
            .iter()
            .all(|(path, seen)| &files.identify(path).map_err(IoFailure::from) == seen)
            && self
                .reads
                .iter()
                .all(|(id, seen)| match (files.open(id), seen) {
                    (Ok(reader), Ok(sample)) => sample.matches(reader),
                    (Err(current), Err(previous)) => IoFailure::from(current) == *previous,
                    _ => false,
                })
    }
}

struct RecordingResolver<'a> {
    files: &'a FileResolver,
    inputs: RefCell<Inputs>,
}

impl SourceResolver for RecordingResolver<'_> {
    fn identify(&self, path: &Path) -> io::Result<PathBuf> {
        if let Some(seen) = self.inputs.borrow().aliases.get(path) {
            return seen
                .as_ref()
                .cloned()
                .map_err(|e| io::Error::new(e.0, e.1.clone()));
        }
        let result = self.files.identify(path);
        let observed = result
            .as_ref()
            .cloned()
            .map_err(|e| IoFailure(e.kind(), e.to_string()));
        self.inputs
            .borrow_mut()
            .aliases
            .insert(path.to_owned(), observed);
        result
    }

    fn open(&self, id: &Path) -> io::Result<Box<dyn Read + '_>> {
        let mut inputs = self.inputs.borrow_mut();
        match self.files.open(id) {
            Ok(inner) => {
                let sample = RefMut::map(inputs, |inputs| {
                    inputs
                        .reads
                        .entry(id.to_owned())
                        .or_insert_with(|| Ok(Sample::default()))
                        .as_mut()
                        .expect("compiler opens each canonical module once")
                });
                Ok(Box::new(RecordingReader { inner, sample }))
            }
            Err(e) => {
                inputs
                    .reads
                    .insert(id.to_owned(), Err(IoFailure(e.kind(), e.to_string())));
                Err(e)
            }
        }
    }
}

pub(crate) struct ProjectWatch {
    path: PathBuf,
    identity: Result<PathBuf, IoFailure>,
    inputs: Inputs,
}

impl ProjectWatch {
    pub(crate) fn load(path: &Path) -> (Self, WatchResult) {
        Self::analyze(path, FileResolver::new(path))
    }

    fn analyze(path: &Path, files: io::Result<FileResolver>) -> (Self, WatchResult) {
        let identity = files
            .as_ref()
            .map(FileResolver::entry_path)
            .map_err(|e| IoFailure(e.kind(), e.to_string()));
        let error =
            |e: io::Error| DevError::Message(format!("failed to read `{}`: {e}", path.display()));
        let (inputs, revision) = match files {
            Ok(files) => {
                let resolver = RecordingResolver {
                    files: &files,
                    inputs: RefCell::default(),
                };
                let revision = analyze_entry(&resolver, files.entry())
                    .map_err(error)
                    .and_then(|result| {
                        if !result.diagnostics.is_empty() {
                            return Err(DevError::Diagnostics {
                                typed_entry: path.to_owned(),
                                entry_id: files.entry().to_owned(),
                                diagnostics: result.diagnostics,
                                sources: result.sources,
                            });
                        }
                        let program = result.program.ok_or_else(|| {
                            DevError::Message(format!(
                                "validated program missing for `{}`",
                                path.display()
                            ))
                        })?;
                        Revision::new(files.entry_path(), Arc::new(program)).ok_or_else(|| {
                            DevError::Message(format!("no component found in `{}`", path.display()))
                        })
                    });
                (resolver.inputs.into_inner(), revision)
            }
            Err(e) => (Inputs::default(), Err(error(e))),
        };
        (
            Self {
                path: path.to_owned(),
                identity,
                inputs,
            },
            revision,
        )
    }

    pub(crate) fn poll(&mut self) -> Option<WatchResult> {
        let files = FileResolver::new(&self.path);
        let unchanged = match (&files, &self.identity) {
            (Ok(files), Ok(entry)) => &files.entry_path() == entry && self.inputs.unchanged(files),
            (Err(e), Err(previous)) => IoFailure(e.kind(), e.to_string()) == *previous,
            _ => false,
        };
        if unchanged {
            return None;
        }
        let (next, revision) = Self::analyze(&self.path, files);
        *self = next;
        Some(revision)
    }

    /// Keep the latest observed revision. Only an empty mailbox needs a new wakeup.
    /// A failed wakeup means the event loop has closed.
    fn poll_and_wake(
        &mut self,
        slot: &Mutex<Option<WatchResult>>,
        wake: &impl Fn() -> bool,
    ) -> bool {
        let Some(revision) = self.poll() else {
            return true;
        };
        let needs_wake = slot
            .lock()
            .expect("reload mailbox")
            .replace(revision)
            .is_none();
        !needs_wake || wake()
    }

    pub(crate) fn start(mut self, wake: impl Fn() -> bool + Send + 'static) -> io::Result<Watcher> {
        let (stop, stopped) = mpsc::channel::<()>();
        let slot = Arc::new(Mutex::new(None));
        let sender = Arc::clone(&slot);
        let worker = thread::Builder::new()
            .name("weft-dev".into())
            .spawn(move || {
                while matches!(
                    stopped.recv_timeout(self.inputs.poll_interval()),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    if !self.poll_and_wake(&sender, &wake) {
                        break;
                    }
                }
            })?;
        Ok(Watcher {
            stop: Some(stop),
            worker: Some(worker),
            slot,
        })
    }
}

pub(crate) struct Watcher {
    stop: Option<mpsc::Sender<()>>,
    worker: Option<JoinHandle<()>>,
    slot: Arc<Mutex<Option<WatchResult>>>,
}

impl Watcher {
    pub(crate) fn take(&self) -> Option<WatchResult> {
        self.slot.lock().expect("reload mailbox").take()
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
