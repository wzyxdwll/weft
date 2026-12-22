//! Bounded thread-safe write queue, handles, and event-handler contexts (RFC 0010).

use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use weft_compiler::program::ComponentId;
use weft_compiler::ExecutableProgram;
use weft_engine::{
    check_host_write, release_host_value, release_host_write, HostError, HostValue, HostWrite,
    PatchOp, PathStep,
};

/// Maximum number of pending write or patch calls in the host write queue (RFC 0010).
pub const MAX_QUEUED_CALLS: usize = 65_536;

/// Maximum total string bytes kept in the host write queue (RFC 0010).
pub const MAX_QUEUED_STRING_BYTES: usize = 16 * 1024 * 1024;

/// Maximum total entries (list elements, record fields, `some` values, patch operations,
/// and path steps) kept in the host write queue (RFC 0010).
pub const MAX_QUEUED_ENTRIES: usize = 1_048_576;

pub(crate) type WakerFn = Arc<dyn Fn() + Send + Sync>;

struct WriteGuard(Option<HostWrite>);

impl WriteGuard {
    fn new(write: HostWrite) -> Self {
        Self(Some(write))
    }

    fn as_ref(&self) -> Option<&HostWrite> {
        self.0.as_ref()
    }

    fn as_mut(&mut self) -> Option<&mut HostWrite> {
        self.0.as_mut()
    }

    fn take(&mut self) -> Option<HostWrite> {
        self.0.take()
    }
}

impl Drop for WriteGuard {
    fn drop(&mut self) {
        if let Some(write) = self.0.take() {
            release_host_write(write);
        }
    }
}

#[derive(Default)]
pub(crate) struct InitialValues(Vec<(String, HostValue)>);

impl InitialValues {
    pub(crate) fn insert(&mut self, prop: String, value: HostValue) {
        if let Some((_, existing)) = self.0.iter_mut().find(|(name, _)| *name == prop) {
            let old = std::mem::replace(existing, value);
            release_host_value(old);
        } else {
            self.0.push((prop, value));
        }
    }

    pub(crate) fn take_all(&mut self) -> Vec<(String, HostValue)> {
        std::mem::take(&mut self.0)
    }
}

impl Drop for InitialValues {
    fn drop(&mut self) {
        for (_, value) in self.0.drain(..) {
            release_host_value(value);
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct QueueCost {
    calls: usize,
    string_bytes: usize,
    entries: usize,
}

fn shrink_and_measure_value(root: &mut HostValue, string_bytes: &mut usize, entries: &mut usize) {
    let mut stack = Vec::new();
    stack.push(root);
    while let Some(current) = stack.pop() {
        match current {
            HostValue::String(s) | HostValue::Theme(s) => {
                s.shrink_to_fit();
                *string_bytes = string_bytes.saturating_add(s.len());
            }
            HostValue::List(items) => {
                items.shrink_to_fit();
                *entries = entries.saturating_add(items.len());
                for item in items.iter_mut() {
                    stack.push(item);
                }
            }
            HostValue::Record(fields) => {
                fields.shrink_to_fit();
                *entries = entries.saturating_add(fields.len());
                for (name, val) in fields.iter_mut() {
                    name.shrink_to_fit();
                    *string_bytes = string_bytes.saturating_add(name.len());
                    stack.push(val);
                }
            }
            HostValue::Some(inner) => {
                *entries = entries.saturating_add(1);
                stack.push(inner.as_mut());
            }
            HostValue::Int(_) | HostValue::Float(_) | HostValue::Bool(_) | HostValue::None => {}
        }
    }
}

fn shrink_and_measure_path(
    path: &mut Vec<PathStep>,
    string_bytes: &mut usize,
    entries: &mut usize,
) {
    path.shrink_to_fit();
    *entries = entries.saturating_add(path.len());
    for step in path.iter_mut() {
        if let PathStep::Field(name) = step {
            name.shrink_to_fit();
            *string_bytes = string_bytes.saturating_add(name.len());
        }
    }
}

fn shrink_and_measure_write(write: &mut HostWrite) -> QueueCost {
    let mut string_bytes = 0usize;
    let mut entries = 0usize;
    match write {
        HostWrite::Set { prop, value } => {
            prop.shrink_to_fit();
            string_bytes = string_bytes.saturating_add(prop.len());
            shrink_and_measure_value(value, &mut string_bytes, &mut entries);
        }
        HostWrite::Patch { prop, ops } => {
            prop.shrink_to_fit();
            string_bytes = string_bytes.saturating_add(prop.len());
            ops.shrink_to_fit();
            entries = entries.saturating_add(ops.len());
            for op in ops.iter_mut() {
                match op {
                    PatchOp::Set { path, value }
                    | PatchOp::Push { path, value }
                    | PatchOp::Insert { path, value, .. } => {
                        shrink_and_measure_path(path, &mut string_bytes, &mut entries);
                        shrink_and_measure_value(value, &mut string_bytes, &mut entries);
                    }
                    PatchOp::Remove { path, .. } => {
                        shrink_and_measure_path(path, &mut string_bytes, &mut entries);
                    }
                }
            }
        }
    }
    QueueCost {
        calls: 1,
        string_bytes,
        entries,
    }
}

struct QueueState {
    ended: bool,
    exit_requested: bool,
    writes: Vec<HostWrite>,
    calls: usize,
    string_bytes: usize,
    entries: usize,
    wake_pending: bool,
    waker: Option<WakerFn>,
}

impl QueueState {
    fn new() -> Self {
        Self {
            ended: false,
            exit_requested: false,
            writes: Vec::new(),
            calls: 0,
            string_bytes: 0,
            entries: 0,
            wake_pending: false,
            waker: None,
        }
    }
}

pub(crate) struct SharedState {
    schema: Mutex<(Arc<ExecutableProgram>, ComponentId)>,
    queue: Mutex<QueueState>,
    ended: AtomicBool,
    exit_requested: AtomicBool,
}

impl SharedState {
    pub(crate) fn new(program: Arc<ExecutableProgram>, root: ComponentId) -> Self {
        Self {
            schema: Mutex::new((program, root)),
            queue: Mutex::new(QueueState::new()),
            ended: AtomicBool::new(false),
            exit_requested: AtomicBool::new(false),
        }
    }

    pub(crate) fn current_schema(&self) -> (Arc<ExecutableProgram>, ComponentId) {
        let guard = self.schema.lock().unwrap_or_else(|e| e.into_inner());
        (Arc::clone(&guard.0), guard.1)
    }

    pub(crate) fn publish_schema(&self, program: Arc<ExecutableProgram>, root: ComponentId) {
        let mut guard = self.schema.lock().unwrap_or_else(|e| e.into_inner());
        *guard = (program, root);
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    pub(crate) fn is_exit_requested(&self) -> bool {
        self.exit_requested.load(Ordering::Acquire)
    }

    pub(crate) fn enqueue_write(&self, write: HostWrite) -> Result<(), HostError> {
        let mut guard = WriteGuard::new(write);

        // Step 1: fast ended check before validation or shrinking.
        if self.ended.load(Ordering::Acquire) {
            return Err(HostError::Closed);
        }

        // Step 2: check against the current schema outside any lock.
        let (program, root) = self.current_schema();
        if let Some(write_ref) = guard.as_ref() {
            check_host_write(&program, root, write_ref)?;
        }

        // Step 3: shrink all owned buffers and measure iteratively.
        let cost = match guard.as_mut() {
            Some(write_mut) => shrink_and_measure_write(write_mut),
            None => return Err(HostError::Closed),
        };

        // Step 4: take queue lock, check ended and bounds, push, and wake if needed.
        let waker = {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if q.ended {
                return Err(HostError::Closed);
            }
            let next_calls = q.calls.checked_add(cost.calls);
            let next_bytes = q.string_bytes.checked_add(cost.string_bytes);
            let next_entries = q.entries.checked_add(cost.entries);
            match (next_calls, next_bytes, next_entries) {
                (Some(calls), Some(string_bytes), Some(entries))
                    if calls <= MAX_QUEUED_CALLS
                        && string_bytes <= MAX_QUEUED_STRING_BYTES
                        && entries <= MAX_QUEUED_ENTRIES =>
                {
                    if let Some(write) = guard.take() {
                        q.writes.push(write);
                        q.calls = calls;
                        q.string_bytes = string_bytes;
                        q.entries = entries;
                    }
                }
                _ => return Err(HostError::QueueFull),
            }
            if !q.wake_pending {
                q.wake_pending = true;
                q.waker.clone()
            } else {
                None
            }
        };

        if let Some(wake) = waker {
            wake();
        }
        Ok(())
    }

    pub(crate) fn request_exit(&self) {
        let waker = {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if q.ended {
                return;
            }
            q.exit_requested = true;
            self.exit_requested.store(true, Ordering::Release);
            q.wake_pending = true;
            q.waker.clone()
        };
        if let Some(wake) = waker {
            wake();
        }
    }

    pub(crate) fn install_waker(&self, waker: WakerFn) {
        let should_wake = {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if q.ended {
                return;
            }
            q.waker = Some(Arc::clone(&waker));
            q.wake_pending || q.exit_requested || !q.writes.is_empty()
        };
        if should_wake {
            waker();
        }
    }

    pub(crate) fn drain(&self) -> Vec<HostWrite> {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.calls = 0;
        q.string_bytes = 0;
        q.entries = 0;
        q.wake_pending = false;
        std::mem::take(&mut q.writes)
    }

    pub(crate) fn end(&self) {
        let leftover = {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.ended = true;
            self.ended.store(true, Ordering::Release);
            q.calls = 0;
            q.string_bytes = 0;
            q.entries = 0;
            q.wake_pending = false;
            q.waker = None;
            std::mem::take(&mut q.writes)
        };
        for write in leftover {
            release_host_write(write);
        }
    }

    #[cfg(test)]
    pub(crate) fn inspect_queue_stats(&self) -> (usize, usize, usize) {
        let q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        (q.calls, q.string_bytes, q.entries)
    }

    #[cfg(test)]
    pub(crate) fn inspect_queued_writes<R>(&self, f: impl FnOnce(&[HostWrite]) -> R) -> R {
        let q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        f(&q.writes)
    }
}

pub(crate) struct EndOnDrop(Arc<SharedState>);

impl EndOnDrop {
    pub(crate) fn new(shared: Arc<SharedState>) -> Self {
        Self(shared)
    }
}

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.end();
    }
}

/// Thread-safe handle to a running or not-yet-started [`crate::App`].
///
/// `AppHandle` is `Send`, `Sync`, and `Clone`, allowing background threads to push root prop
/// writes and patches or request that the app exit. Once the app ends, all write and patch
/// calls return [`HostError::Closed`] and [`AppHandle::is_closed`] returns `true`.
#[derive(Clone)]
pub struct AppHandle {
    shared: Arc<SharedState>,
}

impl AppHandle {
    pub(crate) fn new(shared: Arc<SharedState>) -> Self {
        Self { shared }
    }

    /// Queue a whole-value replacement for the root prop `prop`.
    ///
    /// Validates `value` against the current generation's schema outside any lock, shrinks owned
    /// buffers, checks queue capacity, and wakes the UI loop when needed.
    pub fn set_prop(&self, prop: &str, value: HostValue) -> Result<(), HostError> {
        self.shared.enqueue_write(HostWrite::Set {
            prop: prop.to_owned(),
            value,
        })
    }

    /// Queue a partial update (`ops`) for the root prop `prop`.
    ///
    /// Validates every path and replacement value against the current generation's schema outside
    /// any lock, shrinks owned buffers, checks queue capacity, and wakes the UI loop when needed.
    pub fn patch(&self, prop: &str, ops: Vec<PatchOp>) -> Result<(), HostError> {
        self.shared.enqueue_write(HostWrite::Patch {
            prop: prop.to_owned(),
            ops,
        })
    }

    /// Request that the app exit cleanly, equivalent to closing the window.
    pub fn exit(&self) {
        self.shared.request_exit();
    }

    /// Returns `true` once the app has ended (whether `run` returned or the `App` was dropped).
    pub fn is_closed(&self) -> bool {
        self.shared.is_closed()
    }

    #[cfg(test)]
    pub(crate) fn inspect_queue_stats(&self) -> (usize, usize, usize) {
        self.shared.inspect_queue_stats()
    }

    #[cfg(test)]
    pub(crate) fn inspect_queued_writes<R>(&self, f: impl FnOnce(&[HostWrite]) -> R) -> R {
        self.shared.inspect_queued_writes(f)
    }

    #[cfg(test)]
    pub(crate) fn install_waker_for_test(&self, waker: WakerFn) {
        self.shared.install_waker(waker);
    }

    #[cfg(test)]
    pub(crate) fn drain_for_test(&self) -> Vec<HostWrite> {
        self.shared.drain()
    }
}

/// UI-thread context passed to event handlers bound with [`crate::App::on_event`].
///
/// `Context` is not `Send`: it stays on the UI thread, queues root prop writes and patches that
/// apply after the current event delivery completes, and can produce an [`AppHandle`] for
/// background work.
pub struct Context {
    shared: Arc<SharedState>,
    _not_send: PhantomData<Rc<()>>,
}

impl Context {
    pub(crate) fn new(shared: Arc<SharedState>) -> Self {
        Self {
            shared,
            _not_send: PhantomData,
        }
    }

    /// Queue a whole-value replacement for the root prop `prop`.
    pub fn set_prop(&mut self, prop: &str, value: HostValue) -> Result<(), HostError> {
        self.shared.enqueue_write(HostWrite::Set {
            prop: prop.to_owned(),
            value,
        })
    }

    /// Queue a partial update (`ops`) for the root prop `prop`.
    pub fn patch(&mut self, prop: &str, ops: Vec<PatchOp>) -> Result<(), HostError> {
        self.shared.enqueue_write(HostWrite::Patch {
            prop: prop.to_owned(),
            ops,
        })
    }

    /// Request that the app exit cleanly, equivalent to closing the window.
    pub fn exit(&mut self) {
        self.shared.request_exit();
    }

    /// Return a thread-safe [`AppHandle`] for this app.
    pub fn handle(&self) -> AppHandle {
        AppHandle::new(Arc::clone(&self.shared))
    }
}
