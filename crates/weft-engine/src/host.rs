//! Host value mapping, call-time validation, root-prop patching, host events and non-fatal
//! runtime error values (RFC 0006, RFC 0010).

use std::collections::{BTreeSet, HashMap};
use std::error::Error;
use std::fmt;
use std::io::Write;

use weft_compiler::program::{ComponentId, Field};
use weft_compiler::{ExecutableProgram, ValueType};
use weft_syntax::FieldKind;

use crate::live::{compound_size, RecordDefaults};
use crate::value::{
    check_list_len, check_value_size, Compound, EvalError, SharedStr, Value,
    DEFAULT_MAX_INTERPOLATED_STRING_BYTES, DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES, MAX_LIST_LEN,
    MAX_VALUE_SIZE,
};
use crate::write_diag_safe;

/// Maximum number of undelivered host events held before hand-over (RFC 0010).
pub const MAX_HOST_EVENTS: usize = 65_536;
/// Maximum total copied UTF-8 string bytes held by undelivered host events (RFC 0010).
pub const MAX_HOST_EVENT_STRING_BYTES: usize = 16 * 1024 * 1024;
/// Maximum total cells (arguments plus nested list elements, record fields and `some` values)
/// held by undelivered host events (RFC 0010).
pub const MAX_HOST_EVENT_CELLS: usize = 1_048_576;

/// Rust form of a `.wf` runtime value exchanged across the host boundary (RFC 0006, RFC 0010).
///
/// This type intentionally does not implement [`Drop`] so hosts can move out of its variants.
/// Call [`release_host_value`] to drop untrusted or arbitrarily deeply nested values without
/// recursion.
#[derive(Debug, Clone, PartialEq)]
pub enum HostValue {
    /// A 64-bit signed integer (`.wf` `int`).
    Int(i64),
    /// A finite 64-bit floating-point number (`.wf` `float`).
    Float(f64),
    /// A UTF-8 string (`.wf` `string`).
    String(String),
    /// A boolean value (`.wf` `bool`).
    Bool(bool),
    /// An ordered sequence of elements (`.wf` `list<T>`).
    List(Vec<HostValue>),
    /// A record value as `(field_name, value)` pairs.
    Record(Vec<(String, HostValue)>),
    /// An empty option (`.wf` `none`).
    None,
    /// A populated option (`.wf` `some(x)`).
    Some(Box<HostValue>),
    /// A theme name visible in the root component's file (`.wf` `theme`).
    Theme(String),
}

impl HostValue {
    fn kind_label(&self) -> &'static str {
        match self {
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::String(_) => "string",
            Self::Bool(_) => "bool",
            Self::List(_) => "list",
            Self::Record(_) => "record",
            Self::None => "none",
            Self::Some(_) => "some",
            Self::Theme(_) => "theme",
        }
    }
}

/// One navigation step along a patch path from a root prop's value (RFC 0010).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathStep {
    /// Enter a record field by its declared name.
    Field(String),
    /// Enter a list element by its zero-based index.
    Index(usize),
}

/// One partial-update operation in a [`HostWrite::Patch`] (RFC 0010).
#[derive(Debug, Clone, PartialEq)]
pub enum PatchOp {
    /// Replace the value at `path`. An empty path replaces the whole prop value.
    Set {
        /// Path from the prop's root value to the target slot.
        path: Vec<PathStep>,
        /// Replacement value.
        value: HostValue,
    },
    /// Append `value` to the end of the list at `path`.
    Push {
        /// Path to the target list.
        path: Vec<PathStep>,
        /// Element value to append.
        value: HostValue,
    },
    /// Insert `value` at `index` (`0..=len`) in the list at `path`.
    Insert {
        /// Path to the target list.
        path: Vec<PathStep>,
        /// Zero-based insertion position (`0..=len`).
        index: usize,
        /// Element value to insert.
        value: HostValue,
    },
    /// Remove the element at `index` (`0..len`) from the list at `path`.
    Remove {
        /// Path to the target list.
        path: Vec<PathStep>,
        /// Zero-based index of the element to remove (`0..len`).
        index: usize,
    },
}

/// Event queued by invoking a host-bound root callback prop (RFC 0006, RFC 0010).
#[derive(Debug, Clone, PartialEq)]
pub struct HostEvent {
    name: String,
    args: Vec<HostValue>,
}

impl HostEvent {
    pub(crate) fn new(name: String, args: Vec<HostValue>) -> Self {
        Self { name, args }
    }

    /// Name of the root callback prop that queued this event.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Evaluated argument values converted to [`HostValue`] copies.
    pub fn args(&self) -> &[HostValue] {
        &self.args
    }
}

/// A host write targeting one root prop, applied on the UI thread between frames (RFC 0010).
#[derive(Debug, Clone, PartialEq)]
pub enum HostWrite {
    /// Replace the whole value of `prop`.
    Set {
        /// Name of the target root prop.
        prop: String,
        /// Replacement value.
        value: HostValue,
    },
    /// Apply `ops` in order as a single atomic update to `prop`.
    Patch {
        /// Name of the target root prop.
        prop: String,
        /// Ordered patch operations.
        ops: Vec<PatchOp>,
    },
}

impl HostWrite {
    /// Name of the root prop targeted by this write.
    pub fn prop(&self) -> &str {
        match self {
            Self::Set { prop, .. } | Self::Patch { prop, .. } => prop,
        }
    }
}

/// Initial root prop values and callback bindings supplied when creating the root instance
/// (RFC 0010).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct HostSetup {
    /// Initial values for non-action root props, applied before initializers run.
    pub values: Vec<(String, HostValue)>,
    /// Names of `action`-typed root props to bind to the host event queue.
    pub bindings: Vec<String>,
}

/// Call-time validation error for a host prop write, patch or callback binding (RFC 0010).
///
/// Its [`fmt::Display`] representation is always a single line, naming the target prop when one
/// applies.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HostError {
    /// `prop` is not a declared `prop` of the root component.
    UnknownProp {
        /// Name of the prop.
        prop: String,
    },
    /// Attempted to supply a value or patch for an `action`-typed root prop.
    ActionPropValue {
        /// Name of the prop.
        prop: String,
    },
    /// Attempted to bind a non-`action` root prop as an event callback.
    NonActionPropBinding {
        /// Name of the prop.
        prop: String,
    },
    /// Attempted to bind the same root callback prop more than once.
    DuplicateBinding {
        /// Name of the prop.
        prop: String,
    },
    /// Supplied value did not match the declared `.wf` type.
    TypeMismatch {
        /// Name of the prop.
        prop: String,
        /// Path within the prop where the mismatch occurred (empty for the root value).
        path: String,
        /// Full spelling of the expected `.wf` type.
        expected: String,
        /// Kind of the supplied [`HostValue`].
        found: String,
    },
    /// Supplied `float` value was NaN or infinite.
    NonFiniteFloat {
        /// Name of the prop.
        prop: String,
        /// Path within the prop.
        path: String,
    },
    /// Supplied record contained a field the record type does not declare.
    UnknownRecordField {
        /// Name of the prop.
        prop: String,
        /// Path to the record within the prop.
        path: String,
        /// Name of the record type.
        record: String,
        /// Undeclared field name.
        field: String,
    },
    /// Supplied record repeated a field name.
    DuplicateRecordField {
        /// Name of the prop.
        prop: String,
        /// Path to the record within the prop.
        path: String,
        /// Name of the record type.
        record: String,
        /// Repeated field name.
        field: String,
    },
    /// Supplied record omitted a required field that has no default.
    MissingRecordField {
        /// Name of the prop.
        prop: String,
        /// Path to the record within the prop.
        path: String,
        /// Name of the record type.
        record: String,
        /// Missing required field name.
        field: String,
    },
    /// Supplied theme name is neither declared in nor imported into the root component's file.
    UnknownTheme {
        /// Name of the prop.
        prop: String,
        /// Theme name supplied by the host.
        theme: String,
    },
    /// Supplied list exceeded the 65,536-element limit.
    ListTooLong {
        /// Name of the prop.
        prop: String,
        /// Path to the list within the prop.
        path: String,
        /// Number of elements supplied.
        len: usize,
        /// Maximum allowed length.
        max: usize,
    },
    /// Supplied value exceeded the 65,536-cell limit across all nesting levels.
    ValueTooLarge {
        /// Name of the prop.
        prop: String,
        /// Path where the limit was exceeded.
        path: String,
        /// Cell count that exceeded the limit.
        size: usize,
        /// Maximum allowed cells.
        max: usize,
    },
    /// A single supplied string exceeded the 1 MiB UTF-8 byte limit.
    StringTooLong {
        /// Name of the prop.
        prop: String,
        /// Path to the string within the prop.
        path: String,
        /// Byte length of the string.
        bytes: usize,
        /// Maximum allowed bytes.
        max: usize,
    },
    /// All strings supplied by one value together exceeded the 4 MiB root instance limit.
    SuppliedStringsTooLarge {
        /// Name of the prop.
        prop: String,
        /// Total supplied UTF-8 bytes.
        bytes: usize,
        /// Maximum allowed bytes.
        max: usize,
    },
    /// A patch path selected a field that the type at that step does not have.
    UnknownPathField {
        /// Name of the prop.
        prop: String,
        /// Path up to the failing step.
        path: String,
        /// Requested field name.
        field: String,
        /// Type at the failing step.
        ty: String,
    },
    /// A patch path used [`PathStep::Index`] on a value that is not a list.
    IndexOnNonList {
        /// Name of the prop.
        prop: String,
        /// Path up to the failing step.
        path: String,
        /// Type at the failing step.
        ty: String,
    },
    /// A patch path attempted to descend inside an `option<T>` value.
    PathIntoOption {
        /// Name of the prop.
        prop: String,
        /// Path up to the failing step.
        path: String,
        /// Option type at the failing step.
        ty: String,
    },
    /// A list patch operation (`Push`, `Insert`, or `Remove`) targeted a non-list value.
    ListOpOnNonList {
        /// Name of the prop.
        prop: String,
        /// Path to the non-list target.
        path: String,
        /// Type at the target.
        ty: String,
    },
    /// The host write queue has reached its call, string-byte, or entry limit.
    QueueFull,
    /// The app has ended and can no longer accept host writes.
    Closed,
}

fn sanitize_inline(text: &str) -> String {
    if !text.contains(['\r', '\n']) {
        return text.to_owned();
    }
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

fn format_path_prefix(path: &str) -> String {
    if path.is_empty() {
        String::new()
    } else {
        format!("at `{}`: ", sanitize_inline(path))
    }
}

impl HostError {
    /// Name of the root prop associated with this error, if any.
    pub fn prop(&self) -> Option<&str> {
        match self {
            Self::UnknownProp { prop }
            | Self::ActionPropValue { prop }
            | Self::NonActionPropBinding { prop }
            | Self::DuplicateBinding { prop }
            | Self::TypeMismatch { prop, .. }
            | Self::NonFiniteFloat { prop, .. }
            | Self::UnknownRecordField { prop, .. }
            | Self::DuplicateRecordField { prop, .. }
            | Self::MissingRecordField { prop, .. }
            | Self::UnknownTheme { prop, .. }
            | Self::ListTooLong { prop, .. }
            | Self::ValueTooLarge { prop, .. }
            | Self::StringTooLong { prop, .. }
            | Self::SuppliedStringsTooLarge { prop, .. }
            | Self::UnknownPathField { prop, .. }
            | Self::IndexOnNonList { prop, .. }
            | Self::PathIntoOption { prop, .. }
            | Self::ListOpOnNonList { prop, .. } => Some(prop.as_str()),
            Self::QueueFull | Self::Closed => None,
        }
    }

    pub(crate) fn reason(&self) -> String {
        match self {
            Self::UnknownProp { .. } => "unknown root prop".to_string(),
            Self::ActionPropValue { .. } => {
                "cannot supply a value for an `action` prop".to_string()
            }
            Self::NonActionPropBinding { .. } => {
                "cannot bind a non-`action` prop as an event callback".to_string()
            }
            Self::DuplicateBinding { .. } => "callback prop is already bound".to_string(),
            Self::TypeMismatch {
                path,
                expected,
                found,
                ..
            } => format!(
                "{}expected `{expected}`, found `{found}`",
                format_path_prefix(path)
            ),
            Self::NonFiniteFloat { path, .. } => format!(
                "{}float value must be finite",
                format_path_prefix(path)
            ),
            Self::UnknownRecordField {
                path,
                record,
                field,
                ..
            } => format!(
                "{}record `{record}` has no field `{}`",
                format_path_prefix(path),
                sanitize_inline(field)
            ),
            Self::DuplicateRecordField {
                path,
                record,
                field,
                ..
            } => format!(
                "{}duplicate field `{}` in record `{record}`",
                format_path_prefix(path),
                sanitize_inline(field)
            ),
            Self::MissingRecordField {
                path,
                record,
                field,
                ..
            } => format!(
                "{}missing required field `{}` of record `{record}`",
                format_path_prefix(path),
                sanitize_inline(field)
            ),
            Self::UnknownTheme { theme, .. } => {
                format!("unknown theme `{}`", sanitize_inline(theme))
            }
            Self::ListTooLong {
                path, len, max, ..
            } => format!(
                "{}list length {len} exceeded maximum ({max} elements)",
                format_path_prefix(path)
            ),
            Self::ValueTooLarge {
                path, size, max, ..
            } => format!(
                "{}value size {size} exceeded maximum ({max} list elements, record fields and `some` values)",
                format_path_prefix(path)
            ),
            Self::StringTooLong {
                path, bytes, max, ..
            } => format!(
                "{}string byte length {bytes} exceeded maximum ({max} bytes)",
                format_path_prefix(path)
            ),
            Self::SuppliedStringsTooLarge { bytes, max, .. } => format!(
                "supplied string memory {bytes} exceeded maximum budget ({max} bytes)"
            ),
            Self::UnknownPathField {
                path, field, ty, ..
            } => format!(
                "{}type `{ty}` has no field `{}`",
                format_path_prefix(path),
                sanitize_inline(field)
            ),
            Self::IndexOnNonList { path, ty, .. } => format!(
                "{}cannot index into non-list type `{ty}`",
                format_path_prefix(path)
            ),
            Self::PathIntoOption { path, ty, .. } => format!(
                "{}cannot patch inside option type `{ty}`",
                format_path_prefix(path)
            ),
            Self::ListOpOnNonList { path, ty, .. } => format!(
                "{}list operation requires a list, found `{ty}`",
                format_path_prefix(path)
            ),
            Self::QueueFull => "the host write queue is full".to_string(),
            Self::Closed => "the app has ended".to_string(),
        }
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.prop() {
            Some(prop) => write!(f, "prop `{}`: {}", sanitize_inline(prop), self.reason()),
            None => f.write_str(&self.reason()),
        }
    }
}

impl Error for HostError {}

/// Non-fatal runtime error reported by [`crate::FrameCoordinator`] while the app remains
/// interactive (RFC 0010).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    /// A click action or lifecycle hook failed; earlier assignments stayed committed.
    Action(String),
    /// A frame preparation after the first submitted frame failed; the previous frame stayed live.
    Frame(String),
    /// Migrating or preparing a hot-reload candidate failed; the active generation stayed live.
    Reload(String),
    /// A host write or patch failed when it applied; the prop kept its previous value.
    HostWrite {
        /// Name of the target root prop.
        prop: String,
        /// Reason the write failed.
        reason: String,
    },
}

impl RuntimeError {
    /// Name of the prop that failed for a [`RuntimeError::HostWrite`], or `None` for other kinds.
    pub fn prop(&self) -> Option<&str> {
        match self {
            Self::HostWrite { prop, .. } => Some(prop.as_str()),
            Self::Action(_) | Self::Frame(_) | Self::Reload(_) => None,
        }
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Action(msg) => write!(f, "action error: {msg}"),
            Self::Frame(msg) => write!(f, "frame evaluation error: {msg}"),
            Self::Reload(msg) => write!(f, "reload failed: {msg}"),
            Self::HostWrite { prop, reason } => {
                write!(f, "host write failed: {}: {reason}", sanitize_inline(prop))
            }
        }
    }
}

impl Error for RuntimeError {}

/// Sink that receives non-fatal [`RuntimeError`] values from [`crate::FrameCoordinator`].
///
/// Implemented for every [`std::io::Write`] (printing one line per error using the same
/// broken-pipe-tolerant behavior as `weft run`/`weft dev`) and for [`RuntimeErrorBuffer`] so a
/// host can buffer errors and report them after delivering queued [`HostEvent`]s (RFC 0010).
pub trait RuntimeErrorSink {
    /// Record one non-fatal runtime error.
    fn report(&mut self, error: RuntimeError);
}

impl<W: Write + ?Sized> RuntimeErrorSink for W {
    fn report(&mut self, error: RuntimeError) {
        write_diag_safe(self, &error.to_string());
    }
}

/// Buffering [`RuntimeErrorSink`] that collects [`RuntimeError`] values in report order.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RuntimeErrorBuffer {
    errors: Vec<RuntimeError>,
}

impl RuntimeErrorBuffer {
    /// Create an empty error buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// True when no errors have been recorded.
    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    /// Number of buffered errors.
    pub fn len(&self) -> usize {
        self.errors.len()
    }

    /// Borrow buffered errors in report order.
    pub fn as_slice(&self) -> &[RuntimeError] {
        &self.errors
    }

    /// Drain and return all buffered errors in report order.
    pub fn take(&mut self) -> Vec<RuntimeError> {
        std::mem::take(&mut self.errors)
    }

    /// Consume the buffer and return its collected errors.
    pub fn into_vec(self) -> Vec<RuntimeError> {
        self.errors
    }
}

impl RuntimeErrorSink for RuntimeErrorBuffer {
    fn report(&mut self, error: RuntimeError) {
        self.errors.push(error);
    }
}

/// Drop a [`HostValue`] of arbitrary nesting depth without recursion using an explicit heap stack.
pub fn release_host_value(value: HostValue) {
    let mut stack = Vec::new();
    stack.push(value);
    while let Some(current) = stack.pop() {
        match current {
            HostValue::List(mut items) => {
                stack.append(&mut items);
            }
            HostValue::Record(fields) => {
                for (name, val) in fields {
                    drop(name);
                    stack.push(val);
                }
            }
            HostValue::Some(inner) => {
                stack.push(*inner);
            }
            HostValue::Int(_)
            | HostValue::Float(_)
            | HostValue::String(_)
            | HostValue::Bool(_)
            | HostValue::None
            | HostValue::Theme(_) => {}
        }
    }
}

/// Drop a [`HostWrite`] and every [`HostValue`] inside it without recursion.
pub fn release_host_write(write: HostWrite) {
    match write {
        HostWrite::Set { prop, value } => {
            drop(prop);
            release_host_value(value);
        }
        HostWrite::Patch { prop, ops } => {
            drop(prop);
            release_patch_ops(ops);
        }
    }
}

pub(crate) fn release_patch_op(op: PatchOp) {
    match op {
        PatchOp::Set { path, value }
        | PatchOp::Push { path, value }
        | PatchOp::Insert { path, value, .. } => {
            drop(path);
            release_host_value(value);
        }
        PatchOp::Remove { path, .. } => {
            drop(path);
        }
    }
}

pub(crate) fn release_patch_ops(ops: Vec<PatchOp>) {
    for op in ops {
        release_patch_op(op);
    }
}

/// Map of initial host prop values whose `Drop` releases any unconsumed values iteratively.
#[derive(Default)]
pub(crate) struct HostValueMap {
    values: HashMap<String, HostValue>,
}

impl HostValueMap {
    pub(crate) fn insert(&mut self, prop: String, value: HostValue) {
        if let Some(old) = self.values.insert(prop, value) {
            release_host_value(old);
        }
    }

    pub(crate) fn remove(&mut self, prop: &str) -> Option<HostValue> {
        self.values.remove(prop)
    }
}

impl Drop for HostValueMap {
    fn drop(&mut self) {
        for (_, value) in self.values.drain() {
            release_host_value(value);
        }
    }
}

/// Guard for a `Vec<PatchOp>` whose `Drop` releases all remaining ops iteratively.
struct PatchOpsGuard(std::vec::IntoIter<PatchOp>);

impl PatchOpsGuard {
    fn new(ops: Vec<PatchOp>) -> Self {
        Self(ops.into_iter())
    }

    fn next(&mut self) -> Option<PatchOp> {
        self.0.next()
    }
}

impl Drop for PatchOpsGuard {
    fn drop(&mut self) {
        for op in self.0.by_ref() {
            release_patch_op(op);
        }
    }
}

/// Guard for `HostSetup.values` whose `Drop` releases all remaining values iteratively.
pub(crate) struct HostValuesGuard(std::vec::IntoIter<(String, HostValue)>);

impl HostValuesGuard {
    pub(crate) fn new(values: Vec<(String, HostValue)>) -> Self {
        Self(values.into_iter())
    }

    pub(crate) fn next(&mut self) -> Option<(String, HostValue)> {
        self.0.next()
    }
}

impl Drop for HostValuesGuard {
    fn drop(&mut self) {
        for (_, value) in self.0.by_ref() {
            release_host_value(value);
        }
    }
}

/// Per-generation host state tracked on the root component (RFC 0010).
#[derive(Debug, Default, Clone)]
pub(crate) struct HostRootState {
    /// Root props that have received an initial host value or a successful host write/patch.
    pub(crate) written_props: BTreeSet<String>,
    /// Root `action` props bound to the host event queue.
    pub(crate) bound_callbacks: BTreeSet<String>,
    /// Root props whose patches are stopped after a failed write until a whole write applies.
    /// Kept by name across every reload, committed or not.
    pub(crate) stopped_patches: BTreeSet<String>,
}

/// Bounded queue of undelivered [`HostEvent`]s awaiting hand-over to the host (RFC 0010).
#[derive(Debug)]
pub(crate) struct HostEventQueue {
    events: Vec<HostEvent>,
    string_bytes: usize,
    cells: usize,
    max_events: usize,
    max_string_bytes: usize,
    max_cells: usize,
}

impl Default for HostEventQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl HostEventQueue {
    pub(crate) fn new() -> Self {
        Self {
            events: Vec::new(),
            string_bytes: 0,
            cells: 0,
            max_events: MAX_HOST_EVENTS,
            max_string_bytes: MAX_HOST_EVENT_STRING_BYTES,
            max_cells: MAX_HOST_EVENT_CELLS,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_limits(
        max_events: usize,
        max_string_bytes: usize,
        max_cells: usize,
    ) -> Self {
        Self {
            events: Vec::new(),
            string_bytes: 0,
            cells: 0,
            max_events,
            max_string_bytes,
            max_cells,
        }
    }

    #[cfg(test)]
    pub(crate) fn events(&self) -> &[HostEvent] {
        &self.events
    }

    #[cfg(test)]
    pub(crate) fn string_bytes(&self) -> usize {
        self.string_bytes
    }

    #[cfg(test)]
    pub(crate) fn cells(&self) -> usize {
        self.cells
    }

    /// Measure `prop_name` and `args` against the remaining queue capacity before allocating or
    /// copying anything, then convert and push the [`HostEvent`].
    pub(crate) fn push_event(
        &mut self,
        program: &ExecutableProgram,
        prop_name: &str,
        param_types: &[ValueType],
        args: &[Value],
    ) -> Result<(), String> {
        if param_types.len() != args.len() {
            return Err(format!(
                "host callback `{prop_name}` expected {} argument(s), got {}",
                param_types.len(),
                args.len()
            ));
        }
        if self.events.len() >= self.max_events {
            return Err(format!(
                "host event queue exceeded maximum ({} events)",
                self.max_events
            ));
        }
        let mut event_bytes = prop_name.len();
        let mut event_cells = 0usize;
        for (arg, &ty) in args.iter().zip(param_types) {
            measure_event_value(program, arg, ty, &mut event_bytes);
            event_cells = event_cells.saturating_add(1).saturating_add(arg.size());
        }
        let next_bytes = self
            .string_bytes
            .checked_add(event_bytes)
            .filter(|&n| n <= self.max_string_bytes)
            .ok_or_else(|| {
                format!(
                    "host event queue exceeded maximum copied string memory ({} bytes)",
                    self.max_string_bytes
                )
            })?;
        let next_cells = self
            .cells
            .checked_add(event_cells)
            .filter(|&n| n <= self.max_cells)
            .ok_or_else(|| {
                format!(
                    "host event queue exceeded maximum ({} cells)",
                    self.max_cells
                )
            })?;

        let mut host_args = Vec::with_capacity(args.len());
        for (arg, &ty) in args.iter().zip(param_types) {
            host_args.push(value_to_host(program, arg, ty)?);
        }
        self.events
            .push(HostEvent::new(prop_name.to_owned(), host_args));
        self.string_bytes = next_bytes;
        self.cells = next_cells;
        Ok(())
    }

    /// Hand all queued events to the caller and reset the queue's usage counters.
    pub(crate) fn take(&mut self) -> Vec<HostEvent> {
        self.string_bytes = 0;
        self.cells = 0;
        std::mem::take(&mut self.events)
    }
}

fn measure_event_value(
    program: &ExecutableProgram,
    value: &Value,
    ty: ValueType,
    bytes: &mut usize,
) {
    match (ty, value) {
        (ValueType::String, Value::String(s)) => {
            *bytes = bytes.saturating_add(s.as_str().len());
        }
        (ValueType::List(list_id), Value::List(cells)) => {
            let elem_ty = program.types().list_element(list_id);
            for item in cells.items() {
                measure_event_value(program, item, elem_ty, bytes);
            }
        }
        (ValueType::Record(rec_id), Value::Record(cells)) => {
            let fields = program.types().record(rec_id).fields();
            if fields.len() != cells.len() {
                return;
            }
            for (field, val) in fields.iter().zip(cells.items()) {
                *bytes = bytes.saturating_add(field.name().len());
                measure_event_value(program, val, field.ty(), bytes);
            }
        }
        (ValueType::Option(opt_id), Value::Some(cells)) => {
            if let Some(inner) = cells.items().first() {
                let inner_ty = program.types().option_inner(opt_id);
                measure_event_value(program, inner, inner_ty, bytes);
            }
        }
        _ => {}
    }
}

fn value_to_host(
    program: &ExecutableProgram,
    value: &Value,
    ty: ValueType,
) -> Result<HostValue, String> {
    match (ty, value) {
        (ValueType::Int, Value::Int(v)) => Ok(HostValue::Int(*v)),
        (ValueType::Float, Value::Float(v)) => Ok(HostValue::Float(*v)),
        (ValueType::String, Value::String(s)) => Ok(HostValue::String(s.as_str().to_owned())),
        (ValueType::Bool, Value::Bool(b)) => Ok(HostValue::Bool(*b)),
        (ValueType::List(list_id), Value::List(cells)) => {
            let elem_ty = program.types().list_element(list_id);
            let mut out = Vec::with_capacity(cells.len());
            for item in cells.items() {
                out.push(value_to_host(program, item, elem_ty)?);
            }
            Ok(HostValue::List(out))
        }
        (ValueType::Record(rec_id), Value::Record(cells)) => {
            let rec = program.types().record(rec_id);
            let fields = rec.fields();
            if fields.len() != cells.len() {
                return Err(format!(
                    "record `{}` expected {} field(s), found {}",
                    rec.name(),
                    fields.len(),
                    cells.len()
                ));
            }
            let mut out = Vec::with_capacity(fields.len());
            for (field, val) in fields.iter().zip(cells.items()) {
                out.push((
                    field.name().to_owned(),
                    value_to_host(program, val, field.ty())?,
                ));
            }
            Ok(HostValue::Record(out))
        }
        (ValueType::Option(_), Value::None) => Ok(HostValue::None),
        (ValueType::Option(opt_id), Value::Some(cells)) => {
            let inner = cells
                .items()
                .first()
                .ok_or_else(|| "malformed `some` value in host event".to_string())?;
            let inner_ty = program.types().option_inner(opt_id);
            Ok(HostValue::Some(Box::new(value_to_host(
                program, inner, inner_ty,
            )?)))
        }
        (ValueType::Theme, _) => {
            Err("`theme` values cannot be passed as host event arguments".to_string())
        }
        (ValueType::Action(_), _) => {
            Err("`action` values cannot be passed as host event arguments".to_string())
        }
        (expected, other) => Err(format!(
            "host event argument expected `{}`, found `{other}`",
            program.types().label(expected)
        )),
    }
}

pub(crate) fn lookup_root_prop<'a>(
    program: &'a ExecutableProgram,
    root: ComponentId,
    prop: &str,
) -> Result<&'a Field, HostError> {
    let comp = program
        .components()
        .get(root.index())
        .ok_or_else(|| HostError::UnknownProp {
            prop: prop.to_owned(),
        })?;
    comp.fields()
        .iter()
        .find(|f| f.kind() == FieldKind::Prop && f.name() == prop)
        .ok_or_else(|| HostError::UnknownProp {
            prop: prop.to_owned(),
        })
}

/// Check that `prop` is an `action`-typed root prop of `root` in `program` (RFC 0010).
///
/// Safe to call from any thread: its inputs are `Send + Sync`.
pub fn check_host_binding(
    program: &ExecutableProgram,
    root: ComponentId,
    prop: &str,
) -> Result<(), HostError> {
    let field = lookup_root_prop(program, root, prop)?;
    if matches!(field.ty(), ValueType::Action(_)) {
        Ok(())
    } else {
        Err(HostError::NonActionPropBinding {
            prop: prop.to_owned(),
        })
    }
}

/// Check a [`HostWrite`] against `root` in `program` without a live instance (RFC 0010).
///
/// Safe to call from any thread: its inputs are `Send + Sync`. Checking stops at the first
/// mismatch and never descends deeper than the declared type.
pub fn check_host_write(
    program: &ExecutableProgram,
    root: ComponentId,
    write: &HostWrite,
) -> Result<(), HostError> {
    let prop = write.prop();
    let field = lookup_root_prop(program, root, prop)?;
    if matches!(field.ty(), ValueType::Action(_)) {
        return Err(HostError::ActionPropValue {
            prop: prop.to_owned(),
        });
    }
    match write {
        HostWrite::Set { value, .. } => {
            let mut limits = ValueCheckLimits::new(
                DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
                DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
            );
            let mut path = String::new();
            check_value(
                program,
                root,
                prop,
                value,
                field.ty(),
                &mut path,
                &mut limits,
            )
        }
        HostWrite::Patch { ops, .. } => {
            for op in ops {
                check_patch_op(program, root, prop, field.ty(), op)?;
            }
            Ok(())
        }
    }
}

struct ValueCheckLimits {
    cells: usize,
    supplied_string_bytes: usize,
    max_single_string_bytes: usize,
    max_supplied_string_bytes: usize,
}

impl ValueCheckLimits {
    fn new(max_single_string_bytes: usize, max_supplied_string_bytes: usize) -> Self {
        Self {
            cells: 0,
            supplied_string_bytes: 0,
            max_single_string_bytes,
            max_supplied_string_bytes,
        }
    }

    fn add_cells(&mut self, count: usize, prop: &str, path: &str) -> Result<(), HostError> {
        let next = self.cells.saturating_add(count);
        if next > MAX_VALUE_SIZE {
            return Err(HostError::ValueTooLarge {
                prop: prop.to_owned(),
                path: path.to_owned(),
                size: next,
                max: MAX_VALUE_SIZE,
            });
        }
        self.cells = next;
        Ok(())
    }

    fn add_string(&mut self, len: usize, prop: &str, path: &str) -> Result<(), HostError> {
        if len > self.max_single_string_bytes {
            return Err(HostError::StringTooLong {
                prop: prop.to_owned(),
                path: path.to_owned(),
                bytes: len,
                max: self.max_single_string_bytes,
            });
        }
        let next = self.supplied_string_bytes.saturating_add(len);
        if next > self.max_supplied_string_bytes {
            return Err(HostError::SuppliedStringsTooLarge {
                prop: prop.to_owned(),
                bytes: next,
                max: self.max_supplied_string_bytes,
            });
        }
        self.supplied_string_bytes = next;
        Ok(())
    }
}

fn push_field_path(path: &mut String, name: &str) -> usize {
    let mark = path.len();
    if !path.is_empty() {
        path.push('.');
    }
    path.push_str(name);
    mark
}

fn push_index_path(path: &mut String, index: usize) -> usize {
    let mark = path.len();
    let _ = fmt::Write::write_fmt(path, format_args!("[{index}]"));
    mark
}

fn resolve_patch_path_type(
    program: &ExecutableProgram,
    prop: &str,
    mut ty: ValueType,
    steps: &[PathStep],
    path: &mut String,
) -> Result<ValueType, HostError> {
    for step in steps {
        if matches!(ty, ValueType::Option(_)) {
            return Err(HostError::PathIntoOption {
                prop: prop.to_owned(),
                path: path.clone(),
                ty: program.types().label(ty),
            });
        }
        match (step, ty) {
            (PathStep::Field(field_name), ValueType::Record(rec_id)) => {
                let rec = program.types().record(rec_id);
                let Some(idx) = rec.field_index(field_name) else {
                    return Err(HostError::UnknownPathField {
                        prop: prop.to_owned(),
                        path: path.clone(),
                        field: field_name.clone(),
                        ty: program.types().label(ty),
                    });
                };
                push_field_path(path, field_name);
                ty = rec.fields()[idx].ty();
            }
            (PathStep::Field(field_name), other) => {
                return Err(HostError::UnknownPathField {
                    prop: prop.to_owned(),
                    path: path.clone(),
                    field: field_name.clone(),
                    ty: program.types().label(other),
                });
            }
            (PathStep::Index(idx), ValueType::List(list_id)) => {
                push_index_path(path, *idx);
                ty = program.types().list_element(list_id);
            }
            (PathStep::Index(_), other) => {
                return Err(HostError::IndexOnNonList {
                    prop: prop.to_owned(),
                    path: path.clone(),
                    ty: program.types().label(other),
                });
            }
        }
    }
    Ok(ty)
}

fn check_patch_op(
    program: &ExecutableProgram,
    root: ComponentId,
    prop: &str,
    root_ty: ValueType,
    op: &PatchOp,
) -> Result<(), HostError> {
    let mut path = String::new();
    match op {
        PatchOp::Set { path: steps, value } => {
            let target_ty = resolve_patch_path_type(program, prop, root_ty, steps, &mut path)?;
            let mut limits = ValueCheckLimits::new(
                DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
                DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
            );
            check_value(
                program,
                root,
                prop,
                value,
                target_ty,
                &mut path,
                &mut limits,
            )
        }
        PatchOp::Push { path: steps, value }
        | PatchOp::Insert {
            path: steps, value, ..
        } => {
            let target_ty = resolve_patch_path_type(program, prop, root_ty, steps, &mut path)?;
            let ValueType::List(list_id) = target_ty else {
                return Err(HostError::ListOpOnNonList {
                    prop: prop.to_owned(),
                    path,
                    ty: program.types().label(target_ty),
                });
            };
            let elem_ty = program.types().list_element(list_id);
            let mut limits = ValueCheckLimits::new(
                DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
                DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
            );
            check_value(program, root, prop, value, elem_ty, &mut path, &mut limits)
        }
        PatchOp::Remove { path: steps, .. } => {
            let target_ty = resolve_patch_path_type(program, prop, root_ty, steps, &mut path)?;
            if matches!(target_ty, ValueType::List(_)) {
                Ok(())
            } else {
                Err(HostError::ListOpOnNonList {
                    prop: prop.to_owned(),
                    path,
                    ty: program.types().label(target_ty),
                })
            }
        }
    }
}

fn check_value(
    program: &ExecutableProgram,
    root: ComponentId,
    prop: &str,
    value: &HostValue,
    expected_ty: ValueType,
    path: &mut String,
    limits: &mut ValueCheckLimits,
) -> Result<(), HostError> {
    match (expected_ty, value) {
        (ValueType::Int, HostValue::Int(_)) | (ValueType::Bool, HostValue::Bool(_)) => Ok(()),
        (ValueType::Float, HostValue::Float(v)) => {
            if v.is_finite() {
                Ok(())
            } else {
                Err(HostError::NonFiniteFloat {
                    prop: prop.to_owned(),
                    path: path.clone(),
                })
            }
        }
        (ValueType::String, HostValue::String(s)) => limits.add_string(s.len(), prop, path),
        (ValueType::Theme, HostValue::Theme(name)) => {
            if program.visible_theme(root, name).is_some() {
                Ok(())
            } else {
                Err(HostError::UnknownTheme {
                    prop: prop.to_owned(),
                    theme: name.clone(),
                })
            }
        }
        (ValueType::Option(_), HostValue::None) => Ok(()),
        (ValueType::Option(opt_id), HostValue::Some(inner)) => {
            limits.add_cells(1, prop, path)?;
            let inner_ty = program.types().option_inner(opt_id);
            check_value(program, root, prop, inner, inner_ty, path, limits)
        }
        (ValueType::List(list_id), HostValue::List(items)) => {
            if items.len() > MAX_LIST_LEN {
                return Err(HostError::ListTooLong {
                    prop: prop.to_owned(),
                    path: path.clone(),
                    len: items.len(),
                    max: MAX_LIST_LEN,
                });
            }
            limits.add_cells(items.len(), prop, path)?;
            let elem_ty = program.types().list_element(list_id);
            for (idx, item) in items.iter().enumerate() {
                let mark = push_index_path(path, idx);
                let res = check_value(program, root, prop, item, elem_ty, path, limits);
                path.truncate(mark);
                res?;
            }
            Ok(())
        }
        (ValueType::Record(rec_id), HostValue::Record(pairs)) => {
            let rec = program.types().record(rec_id);
            let fields = rec.fields();
            limits.add_cells(fields.len(), prop, path)?;
            let mut seen = vec![false; fields.len()];
            for (name, val) in pairs {
                let Some(idx) = rec.field_index(name) else {
                    return Err(HostError::UnknownRecordField {
                        prop: prop.to_owned(),
                        path: path.clone(),
                        record: rec.name().to_owned(),
                        field: name.clone(),
                    });
                };
                if seen[idx] {
                    return Err(HostError::DuplicateRecordField {
                        prop: prop.to_owned(),
                        path: path.clone(),
                        record: rec.name().to_owned(),
                        field: name.clone(),
                    });
                }
                seen[idx] = true;
                let mark = push_field_path(path, name);
                let res = check_value(program, root, prop, val, fields[idx].ty(), path, limits);
                path.truncate(mark);
                res?;
            }
            for (idx, field) in fields.iter().enumerate() {
                if !seen[idx] && !field.has_default() {
                    return Err(HostError::MissingRecordField {
                        prop: prop.to_owned(),
                        path: path.clone(),
                        record: rec.name().to_owned(),
                        field: field.name().to_owned(),
                    });
                }
            }
            Ok(())
        }
        (ValueType::Action(_), _) => Err(HostError::ActionPropValue {
            prop: prop.to_owned(),
        }),
        (expected, other) => Err(HostError::TypeMismatch {
            prop: prop.to_owned(),
            path: path.clone(),
            expected: program.types().label(expected),
            found: other.kind_label().to_owned(),
        }),
    }
}

/// Convert a [`HostValue`] into a runtime [`Value`] against the active generation's types,
/// stored record defaults and visible themes. Any rejected or unconsumed [`HostValue`] is
/// released iteratively without recursion.
#[allow(clippy::too_many_arguments)]
pub(crate) fn convert_host_value(
    program: &ExecutableProgram,
    root: ComponentId,
    defaults: &RecordDefaults,
    prop: &str,
    expected_ty: ValueType,
    value: HostValue,
    max_single_bytes: usize,
    max_supplied_bytes: usize,
) -> Result<Value, HostError> {
    let mut supplied_bytes = 0usize;
    let mut path = String::new();
    convert_value_inner(
        program,
        root,
        defaults,
        prop,
        expected_ty,
        value,
        &mut path,
        &mut supplied_bytes,
        max_single_bytes,
        max_supplied_bytes,
    )
}

#[allow(clippy::too_many_arguments)]
fn convert_value_inner(
    program: &ExecutableProgram,
    root: ComponentId,
    defaults: &RecordDefaults,
    prop: &str,
    expected_ty: ValueType,
    value: HostValue,
    path: &mut String,
    supplied_bytes: &mut usize,
    max_single_bytes: usize,
    max_supplied_bytes: usize,
) -> Result<Value, HostError> {
    match (expected_ty, value) {
        (ValueType::Int, HostValue::Int(v)) => Ok(Value::Int(v)),
        (ValueType::Bool, HostValue::Bool(b)) => Ok(Value::Bool(b)),
        (ValueType::Float, HostValue::Float(v)) => {
            if v.is_finite() {
                Ok(Value::Float(v))
            } else {
                Err(HostError::NonFiniteFloat {
                    prop: prop.to_owned(),
                    path: path.clone(),
                })
            }
        }
        (ValueType::String, HostValue::String(s)) => {
            let len = s.len();
            if len > max_single_bytes {
                return Err(HostError::StringTooLong {
                    prop: prop.to_owned(),
                    path: path.clone(),
                    bytes: len,
                    max: max_single_bytes,
                });
            }
            let next = supplied_bytes.saturating_add(len);
            if next > max_supplied_bytes {
                return Err(HostError::SuppliedStringsTooLarge {
                    prop: prop.to_owned(),
                    bytes: next,
                    max: max_supplied_bytes,
                });
            }
            *supplied_bytes = next;
            Ok(Value::String(SharedStr::from(s)))
        }
        (ValueType::Theme, HostValue::Theme(name)) => {
            let Some(theme_id) = program.visible_theme(root, &name) else {
                return Err(HostError::UnknownTheme {
                    prop: prop.to_owned(),
                    theme: name,
                });
            };
            let identity = defaults
                .theme(theme_id)
                .map_err(|_| HostError::UnknownTheme {
                    prop: prop.to_owned(),
                    theme: name,
                })?;
            Ok(Value::Theme(identity))
        }
        (ValueType::Option(_), HostValue::None) => Ok(Value::None),
        (ValueType::Option(opt_id), HostValue::Some(inner)) => {
            let inner_ty = program.types().option_inner(opt_id);
            let converted = convert_value_inner(
                program,
                root,
                defaults,
                prop,
                inner_ty,
                *inner,
                path,
                supplied_bytes,
                max_single_bytes,
                max_supplied_bytes,
            )?;
            let size = 1usize.saturating_add(converted.size());
            if size > MAX_VALUE_SIZE {
                return Err(HostError::ValueTooLarge {
                    prop: prop.to_owned(),
                    path: path.clone(),
                    size,
                    max: MAX_VALUE_SIZE,
                });
            }
            Ok(Value::Some(Compound::new(vec![converted], size)))
        }
        (ValueType::List(list_id), HostValue::List(items)) => {
            let len = items.len();
            if len > MAX_LIST_LEN {
                for item in items {
                    release_host_value(item);
                }
                return Err(HostError::ListTooLong {
                    prop: prop.to_owned(),
                    path: path.clone(),
                    len,
                    max: MAX_LIST_LEN,
                });
            }
            let elem_ty = program.types().list_element(list_id);
            let mut size = len;
            if size > MAX_VALUE_SIZE {
                for item in items {
                    release_host_value(item);
                }
                return Err(HostError::ValueTooLarge {
                    prop: prop.to_owned(),
                    path: path.clone(),
                    size,
                    max: MAX_VALUE_SIZE,
                });
            }
            let mut values = Vec::with_capacity(len);
            let mut iter = items.into_iter().enumerate();
            while let Some((idx, item)) = iter.next() {
                let mark = push_index_path(path, idx);
                let res = convert_value_inner(
                    program,
                    root,
                    defaults,
                    prop,
                    elem_ty,
                    item,
                    path,
                    supplied_bytes,
                    max_single_bytes,
                    max_supplied_bytes,
                );
                path.truncate(mark);
                let converted = match res {
                    Ok(v) => v,
                    Err(err) => {
                        for (_, rest) in iter {
                            release_host_value(rest);
                        }
                        return Err(err);
                    }
                };
                size = size.saturating_add(converted.size());
                if size > MAX_VALUE_SIZE {
                    for (_, rest) in iter {
                        release_host_value(rest);
                    }
                    return Err(HostError::ValueTooLarge {
                        prop: prop.to_owned(),
                        path: path.clone(),
                        size,
                        max: MAX_VALUE_SIZE,
                    });
                }
                values.push(converted);
            }
            Ok(Value::List(Compound::new(values, size)))
        }
        (ValueType::Record(rec_id), HostValue::Record(pairs)) => {
            let rec = program.types().record(rec_id);
            let fields = rec.fields();
            let stored = match defaults.of(rec_id) {
                Ok(stored) => stored,
                Err(_) => {
                    for (_, val) in pairs {
                        release_host_value(val);
                    }
                    return Err(HostError::UnknownRecordField {
                        prop: prop.to_owned(),
                        path: path.clone(),
                        record: rec.name().to_owned(),
                        field: String::new(),
                    });
                }
            };
            let mut supplied: Vec<Option<Value>> = vec![None; fields.len()];
            let mut iter = pairs.into_iter();
            while let Some((name, val)) = iter.next() {
                let Some(idx) = rec.field_index(&name) else {
                    release_host_value(val);
                    for (_, rest) in iter {
                        release_host_value(rest);
                    }
                    return Err(HostError::UnknownRecordField {
                        prop: prop.to_owned(),
                        path: path.clone(),
                        record: rec.name().to_owned(),
                        field: name,
                    });
                };
                if supplied[idx].is_some() {
                    release_host_value(val);
                    for (_, rest) in iter {
                        release_host_value(rest);
                    }
                    return Err(HostError::DuplicateRecordField {
                        prop: prop.to_owned(),
                        path: path.clone(),
                        record: rec.name().to_owned(),
                        field: name,
                    });
                }
                let mark = push_field_path(path, &name);
                let res = convert_value_inner(
                    program,
                    root,
                    defaults,
                    prop,
                    fields[idx].ty(),
                    val,
                    path,
                    supplied_bytes,
                    max_single_bytes,
                    max_supplied_bytes,
                );
                path.truncate(mark);
                let converted = match res {
                    Ok(v) => v,
                    Err(err) => {
                        for (_, rest) in iter {
                            release_host_value(rest);
                        }
                        return Err(err);
                    }
                };
                supplied[idx] = Some(converted);
            }
            let mut items = Vec::with_capacity(fields.len());
            for (idx, (val_opt, default_opt)) in supplied.into_iter().zip(stored).enumerate() {
                let val = match val_opt {
                    Some(v) => v,
                    None => match default_opt {
                        Some(d) => d.clone(),
                        None => {
                            return Err(HostError::MissingRecordField {
                                prop: prop.to_owned(),
                                path: path.clone(),
                                record: rec.name().to_owned(),
                                field: fields[idx].name().to_owned(),
                            });
                        }
                    },
                };
                items.push(val);
            }
            let size = compound_size(&items);
            if size > MAX_VALUE_SIZE {
                return Err(HostError::ValueTooLarge {
                    prop: prop.to_owned(),
                    path: path.clone(),
                    size,
                    max: MAX_VALUE_SIZE,
                });
            }
            Ok(Value::Record(Compound::new(items, size)))
        }
        (ValueType::Action(_), other) => {
            release_host_value(other);
            Err(HostError::ActionPropValue {
                prop: prop.to_owned(),
            })
        }
        (expected, other) => {
            let found = other.kind_label().to_owned();
            release_host_value(other);
            Err(HostError::TypeMismatch {
                prop: prop.to_owned(),
                path: path.clone(),
                expected: program.types().label(expected),
                found,
            })
        }
    }
}

enum PatchLeafAction {
    Set(HostValue),
    Push(HostValue),
    Insert { index: usize, value: HostValue },
    Remove { index: usize },
}

impl PatchLeafAction {
    fn release(self) {
        match self {
            Self::Set(v) | Self::Push(v) | Self::Insert { value: v, .. } => {
                release_host_value(v);
            }
            Self::Remove { .. } => {}
        }
    }
}

/// Apply a sequence of [`PatchOp`]s in order onto `current`, resolving every path step by name
/// against `program` and checking list-length and value-size limits once on the resulting value.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_patch_ops(
    program: &ExecutableProgram,
    root: ComponentId,
    defaults: &RecordDefaults,
    prop: &str,
    prop_ty: ValueType,
    current: Value,
    ops: Vec<PatchOp>,
    max_single_bytes: usize,
    max_supplied_bytes: usize,
) -> Result<Value, String> {
    let mut working = current;
    let mut guard = PatchOpsGuard::new(ops);
    while let Some(op) = guard.next() {
        let (steps, action) = match op {
            PatchOp::Set { path, value } => (path, PatchLeafAction::Set(value)),
            PatchOp::Push { path, value } => (path, PatchLeafAction::Push(value)),
            PatchOp::Insert { path, index, value } => {
                (path, PatchLeafAction::Insert { index, value })
            }
            PatchOp::Remove { path, index } => (path, PatchLeafAction::Remove { index }),
        };
        let mut path_str = String::new();
        working = patch_at(
            program,
            root,
            defaults,
            prop,
            prop_ty,
            working,
            &steps,
            action,
            &mut path_str,
            max_single_bytes,
            max_supplied_bytes,
        )?;
    }
    validate_patched_result(&working).map_err(EvalError::into_message)?;
    Ok(working)
}

#[allow(clippy::too_many_arguments)]
fn patch_at(
    program: &ExecutableProgram,
    root: ComponentId,
    defaults: &RecordDefaults,
    prop: &str,
    ty: ValueType,
    current: Value,
    steps: &[PathStep],
    action: PatchLeafAction,
    path: &mut String,
    max_single_bytes: usize,
    max_supplied_bytes: usize,
) -> Result<Value, String> {
    let Some((step, rest)) = steps.split_first() else {
        return apply_patch_leaf(
            program,
            root,
            defaults,
            prop,
            ty,
            current,
            action,
            path,
            max_single_bytes,
            max_supplied_bytes,
        );
    };

    if matches!(ty, ValueType::Option(_)) {
        action.release();
        return Err(HostError::PathIntoOption {
            prop: prop.to_owned(),
            path: path.clone(),
            ty: program.types().label(ty),
        }
        .reason());
    }

    match (step, ty, current) {
        (PathStep::Field(field_name), ValueType::Record(rec_id), Value::Record(rec_cells)) => {
            let rec = program.types().record(rec_id);
            let Some(field_idx) = rec.field_index(field_name) else {
                action.release();
                return Err(HostError::UnknownPathField {
                    prop: prop.to_owned(),
                    path: path.clone(),
                    field: field_name.clone(),
                    ty: program.types().label(ty),
                }
                .reason());
            };
            let Some(old_child) = rec_cells.items().get(field_idx).cloned() else {
                action.release();
                return Err(format!(
                    "record `{}` is missing field #{field_idx}",
                    rec.name()
                ));
            };
            let field_ty = rec.fields()[field_idx].ty();
            let old_child_size = old_child.size();
            let mark = push_field_path(path, field_name);
            let res = patch_at(
                program,
                root,
                defaults,
                prop,
                field_ty,
                old_child,
                rest,
                action,
                path,
                max_single_bytes,
                max_supplied_bytes,
            );
            path.truncate(mark);
            let new_child = res?;
            let new_size = rec_cells
                .size()
                .saturating_sub(old_child_size)
                .checked_add(new_child.size())
                .ok_or_else(|| {
                    format!(
                        "value size exceeded maximum ({MAX_VALUE_SIZE} list elements, record fields and `some` values)"
                    )
                })?;
            let mut items = rec_cells.items().to_vec();
            items[field_idx] = new_child;
            Ok(Value::Record(Compound::new(items, new_size)))
        }
        (PathStep::Field(field_name), other_ty, _) => {
            action.release();
            Err(HostError::UnknownPathField {
                prop: prop.to_owned(),
                path: path.clone(),
                field: field_name.clone(),
                ty: program.types().label(other_ty),
            }
            .reason())
        }
        (PathStep::Index(idx), ValueType::List(list_id), Value::List(list_cells)) => {
            let Some(old_child) = list_cells.items().get(*idx).cloned() else {
                action.release();
                return Err(format!(
                    "{}list index {idx} is out of range for a list of {} element(s)",
                    format_path_prefix(path),
                    list_cells.len()
                ));
            };
            let elem_ty = program.types().list_element(list_id);
            let old_child_size = old_child.size();
            let mark = push_index_path(path, *idx);
            let res = patch_at(
                program,
                root,
                defaults,
                prop,
                elem_ty,
                old_child,
                rest,
                action,
                path,
                max_single_bytes,
                max_supplied_bytes,
            );
            path.truncate(mark);
            let new_child = res?;
            let new_size = list_cells
                .size()
                .saturating_sub(old_child_size)
                .checked_add(new_child.size())
                .ok_or_else(|| {
                    format!(
                        "value size exceeded maximum ({MAX_VALUE_SIZE} list elements, record fields and `some` values)"
                    )
                })?;
            let mut items = list_cells.items().to_vec();
            items[*idx] = new_child;
            Ok(Value::List(Compound::new(items, new_size)))
        }
        (PathStep::Index(_), other_ty, _) => {
            action.release();
            Err(HostError::IndexOnNonList {
                prop: prop.to_owned(),
                path: path.clone(),
                ty: program.types().label(other_ty),
            }
            .reason())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_patch_leaf(
    program: &ExecutableProgram,
    root: ComponentId,
    defaults: &RecordDefaults,
    prop: &str,
    ty: ValueType,
    current: Value,
    action: PatchLeafAction,
    path: &mut String,
    max_single_bytes: usize,
    max_supplied_bytes: usize,
) -> Result<Value, String> {
    match action {
        PatchLeafAction::Set(host_val) => {
            let mut supplied_bytes = 0usize;
            convert_value_inner(
                program,
                root,
                defaults,
                prop,
                ty,
                host_val,
                path,
                &mut supplied_bytes,
                max_single_bytes,
                max_supplied_bytes,
            )
            .map_err(|err| err.reason())
        }
        PatchLeafAction::Push(host_val) => {
            let (ValueType::List(list_id), Value::List(list)) = (ty, current) else {
                release_host_value(host_val);
                return Err(HostError::ListOpOnNonList {
                    prop: prop.to_owned(),
                    path: path.clone(),
                    ty: program.types().label(ty),
                }
                .reason());
            };
            let elem_ty = program.types().list_element(list_id);
            let mut supplied_bytes = 0usize;
            let elem = convert_value_inner(
                program,
                root,
                defaults,
                prop,
                elem_ty,
                host_val,
                path,
                &mut supplied_bytes,
                max_single_bytes,
                max_supplied_bytes,
            )
            .map_err(|err| err.reason())?;
            let new_size = list
                .size()
                .checked_add(1)
                .and_then(|n| n.checked_add(elem.size()))
                .ok_or_else(|| {
                    format!(
                        "value size exceeded maximum ({MAX_VALUE_SIZE} list elements, record fields and `some` values)"
                    )
                })?;
            let mut items = Vec::with_capacity(list.len().saturating_add(1));
            items.extend_from_slice(list.items());
            items.push(elem);
            Ok(Value::List(Compound::new(items, new_size)))
        }
        PatchLeafAction::Insert {
            index,
            value: host_val,
        } => {
            let (ValueType::List(list_id), Value::List(list)) = (ty, current) else {
                release_host_value(host_val);
                return Err(HostError::ListOpOnNonList {
                    prop: prop.to_owned(),
                    path: path.clone(),
                    ty: program.types().label(ty),
                }
                .reason());
            };
            if index > list.len() {
                release_host_value(host_val);
                return Err(format!(
                    "{}list insert index {index} is out of range for a list of {} element(s)",
                    format_path_prefix(path),
                    list.len()
                ));
            }
            let elem_ty = program.types().list_element(list_id);
            let mut supplied_bytes = 0usize;
            let elem = convert_value_inner(
                program,
                root,
                defaults,
                prop,
                elem_ty,
                host_val,
                path,
                &mut supplied_bytes,
                max_single_bytes,
                max_supplied_bytes,
            )
            .map_err(|err| err.reason())?;
            let new_size = list
                .size()
                .checked_add(1)
                .and_then(|n| n.checked_add(elem.size()))
                .ok_or_else(|| {
                    format!(
                        "value size exceeded maximum ({MAX_VALUE_SIZE} list elements, record fields and `some` values)"
                    )
                })?;
            let mut items = Vec::with_capacity(list.len().saturating_add(1));
            items.extend_from_slice(&list.items()[..index]);
            items.push(elem);
            items.extend_from_slice(&list.items()[index..]);
            Ok(Value::List(Compound::new(items, new_size)))
        }
        PatchLeafAction::Remove { index } => {
            let (ValueType::List(_), Value::List(list)) = (ty, current) else {
                return Err(HostError::ListOpOnNonList {
                    prop: prop.to_owned(),
                    path: path.clone(),
                    ty: program.types().label(ty),
                }
                .reason());
            };
            let Some(removed) = list.items().get(index) else {
                return Err(format!(
                    "{}list index {index} is out of range for a list of {} element(s)",
                    format_path_prefix(path),
                    list.len()
                ));
            };
            let new_size = list
                .size()
                .saturating_sub(1usize.saturating_add(removed.size()));
            let mut items = Vec::with_capacity(list.len() - 1);
            items.extend_from_slice(&list.items()[..index]);
            items.extend_from_slice(&list.items()[index + 1..]);
            Ok(Value::List(Compound::new(items, new_size)))
        }
    }
}

/// Check the total value-size limit and every modified (unretained) list's length once on the
/// final value produced by a patch. Already-retained subtrees were validated when retained.
fn validate_patched_result(value: &Value) -> Result<(), EvalError> {
    check_value_size(value.size())?;
    validate_unretained_lists(value)
}

fn validate_unretained_lists(value: &Value) -> Result<(), EvalError> {
    match value {
        Value::List(cells) if !cells.is_retained() => {
            check_list_len(cells.len())?;
            for item in cells.items() {
                validate_unretained_lists(item)?;
            }
            Ok(())
        }
        Value::Record(cells) | Value::Some(cells) if !cells.is_retained() => {
            for item in cells.items() {
                validate_unretained_lists(item)?;
            }
            Ok(())
        }
        Value::Int(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Bool(_)
        | Value::Theme(_)
        | Value::None
        | Value::List(_)
        | Value::Record(_)
        | Value::Some(_) => Ok(()),
    }
}
