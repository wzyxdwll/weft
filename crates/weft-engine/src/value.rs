use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use weft_compiler::Number;

/// Maximum byte length of any single runtime-interpolated string so short acyclic derived DAGs
/// (e.g. `s1 = "{s0}{s0}"`, `s2 = "{s1}{s1}"`) cannot exhaust memory exponentially before
/// window creation or layout.
pub(crate) const DEFAULT_MAX_INTERPOLATED_STRING_BYTES: usize = 1024 * 1024;
/// Maximum cumulative byte budget retained across all distinct live interpolated strings in a
/// component instance (pure `TypedExprKind::FieldRead` aliases share immutable `SharedStr`
/// allocations at zero extra byte cost).
pub(crate) const DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES: usize = 4 * 1024 * 1024;
/// Maximum cumulative byte budget retained across all distinct live strings of all instances
/// of one program generation together (RFC 0007 Limits).
pub(crate) const DEFAULT_MAX_GENERATION_RETAINED_STRING_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of elements of one list (RFC 0006 Limits).
pub(crate) const MAX_LIST_LEN: usize = 65_536;
/// Maximum size of one value: its list elements, record fields and `some` values at every
/// nesting level (RFC 0006 Limits).
pub(crate) const MAX_VALUE_SIZE: usize = 65_536;
/// Maximum list elements, record fields and `some` values retained by all instances of one
/// program generation together (RFC 0007 Limits).
pub(crate) const DEFAULT_MAX_RETAINED_CELLS: usize = 1_048_576;

/// Internal evaluation error distinguishing recoverable cumulative-retention quota errors from
/// single-string size limits and ordinary runtime errors (such as division by zero).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EvalError {
    Runtime(String),
    SingleQuota(String),
    RetainedQuota(String),
}

impl EvalError {
    pub(crate) fn is_retained_quota(&self) -> bool {
        matches!(self, Self::RetainedQuota(_))
    }

    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Runtime(msg) | Self::SingleQuota(msg) | Self::RetainedQuota(msg) => msg,
        }
    }
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Runtime(msg) | Self::SingleQuota(msg) | Self::RetainedQuota(msg) => {
                f.write_str(msg)
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct RetainedTracker {
    pub(crate) bytes: usize,
    instance_bytes: Arc<AtomicUsize>,
    generation_bytes: Arc<AtomicUsize>,
    release_epoch: Arc<AtomicU64>,
}

impl Drop for RetainedTracker {
    fn drop(&mut self) {
        if self.bytes > 0 {
            self.instance_bytes.fetch_sub(self.bytes, Ordering::AcqRel);
            self.generation_bytes
                .fetch_sub(self.bytes, Ordering::AcqRel);
            // Release ordering publishes the preceding retained byte decrements to any thread
            // that observes the incremented epoch via `Acquire`.
            self.release_epoch.fetch_add(1, Ordering::Release);
        }
    }
}

/// Reference-counted immutable runtime string so derived aliases (`derived b = a`) and frame
/// display-list commands clone in `O(1)` without duplicating buffers, while distinct newly
/// interpolated strings account their exact retained byte footprint and bump `release_epoch`
/// automatically when the last owner drops.
#[derive(Debug, Clone)]
pub(crate) struct SharedStr {
    pub(crate) text: Arc<str>,
    pub(crate) tracker: Option<Arc<RetainedTracker>>,
}

impl SharedStr {
    pub(crate) fn empty() -> Self {
        Self {
            text: Arc::from(""),
            tracker: None,
        }
    }

    pub(crate) fn tracked_from_arc(
        text: Arc<str>,
        instance_bytes: Arc<AtomicUsize>,
        generation_bytes: Arc<AtomicUsize>,
        release_epoch: Arc<AtomicU64>,
    ) -> Self {
        let bytes = text.len();
        let tracker = if bytes > 0 {
            instance_bytes.fetch_add(bytes, Ordering::AcqRel);
            generation_bytes.fetch_add(bytes, Ordering::AcqRel);
            Some(Arc::new(RetainedTracker {
                bytes,
                instance_bytes,
                generation_bytes,
                release_epoch,
            }))
        } else {
            None
        };
        Self { text, tracker }
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.text
    }

    pub(crate) fn to_arc_str(&self) -> Arc<str> {
        Arc::clone(&self.text)
    }

    pub(crate) fn downgrade_exclusive(&self) -> Option<ExclusiveSlotRef> {
        let tracker = self.tracker.as_ref()?;
        Some(ExclusiveSlotRef {
            tracker: Arc::downgrade(tracker),
            text: Arc::downgrade(&self.text),
            instance_bytes: Arc::downgrade(&tracker.instance_bytes),
            bytes: tracker.bytes,
        })
    }

    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.text, &other.text)
    }
}

#[derive(Debug)]
pub(crate) struct ExclusiveSlotRef {
    tracker: Weak<RetainedTracker>,
    text: Weak<str>,
    instance_bytes: Weak<AtomicUsize>,
    pub(crate) bytes: usize,
}

impl ExclusiveSlotRef {
    /// Returns the reclaimable byte credit ONLY when this memo slot is the sole remaining owner
    /// of both the tracker and the `Arc<str>` buffer (no alias, external caller, or frame holds it).
    pub(crate) fn exclusive_reclaimable_bytes(&self) -> usize {
        if self.tracker.strong_count() == 1 && self.text.strong_count() == 1 {
            self.bytes
        } else {
            0
        }
    }

    /// Returns the reclaimable byte credit against `instance_bytes` only when this slot is the
    /// sole remaining owner AND the allocation was charged to `instance_bytes`.
    pub(crate) fn exclusive_reclaimable_bytes_for(
        &self,
        instance_bytes: &Arc<AtomicUsize>,
    ) -> usize {
        if self.instance_bytes.as_ptr() == Arc::as_ptr(instance_bytes) {
            self.exclusive_reclaimable_bytes()
        } else {
            0
        }
    }
}

impl PartialEq for SharedStr {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for SharedStr {}

impl fmt::Display for SharedStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&str> for SharedStr {
    fn from(s: &str) -> Self {
        Self {
            text: Arc::from(s),
            tracker: None,
        }
    }
}

impl From<String> for SharedStr {
    fn from(s: String) -> Self {
        Self {
            text: Arc::from(s),
            tracker: None,
        }
    }
}

/// Budget that every instance of one program generation shares (RFC 0007 Limits): the total
/// retained string bytes (16 MiB) and the list elements, record fields and `some` values
/// (1,048,576) retained by all instances of the generation together.
#[derive(Debug, Clone)]
pub(crate) struct GenerationBudget {
    pub(crate) max_string_bytes: usize,
    pub(crate) retained_string_bytes: Arc<AtomicUsize>,
    pub(crate) max_cells: usize,
    retained_cells: Arc<AtomicUsize>,
    pub(crate) release_epoch: Arc<AtomicU64>,
}

impl GenerationBudget {
    #[cfg(test)]
    pub(crate) fn new(max_cells: usize) -> Self {
        Self::with_limits(DEFAULT_MAX_GENERATION_RETAINED_STRING_BYTES, max_cells)
    }

    pub(crate) fn with_limits(max_string_bytes: usize, max_cells: usize) -> Self {
        Self {
            max_string_bytes,
            retained_string_bytes: Arc::new(AtomicUsize::new(0)),
            max_cells,
            retained_cells: Arc::new(AtomicUsize::new(0)),
            release_epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(crate) fn with_same_limits(&self) -> Self {
        Self::with_limits(self.max_string_bytes, self.max_cells)
    }

    /// String bytes currently charged across all instances of the generation.
    pub(crate) fn retained_string_bytes(&self) -> usize {
        self.retained_string_bytes.load(Ordering::Acquire)
    }

    /// List elements and record fields currently charged to the generation.
    pub(crate) fn retained_cells(&self) -> usize {
        self.retained_cells.load(Ordering::Acquire)
    }

    pub(crate) fn release_epoch(&self) -> u64 {
        self.release_epoch.load(Ordering::Acquire)
    }

    fn string_quota_error(&self) -> EvalError {
        EvalError::RetainedQuota(format!(
            "generation retained string memory exceeded maximum budget ({} bytes)",
            self.max_string_bytes
        ))
    }

    fn check_string_bytes(
        &self,
        candidate: usize,
        exclusive_credit: usize,
    ) -> Result<(), EvalError> {
        let effective = self
            .retained_string_bytes()
            .saturating_sub(exclusive_credit);
        match effective.checked_add(candidate) {
            Some(total) if total <= self.max_string_bytes => Ok(()),
            _ => Err(self.string_quota_error()),
        }
    }

    fn check_cells(&self, candidate: usize) -> Result<(), EvalError> {
        match self.retained_cells().checked_add(candidate) {
            Some(total) if total <= self.max_cells => Ok(()),
            _ => Err(EvalError::RetainedQuota(format!(
                "retained list elements, record fields and `some` values exceeded maximum budget ({} cells)",
                self.max_cells
            ))),
        }
    }
}

/// Charge of one retained list or record allocation against a [`GenerationBudget`], released
/// when the allocation is dropped.
#[derive(Debug)]
struct CellCharge {
    cells: usize,
    retained_cells: Arc<AtomicUsize>,
    release_epoch: Arc<AtomicU64>,
}

impl Drop for CellCharge {
    fn drop(&mut self) {
        if self.cells > 0 {
            self.retained_cells.fetch_sub(self.cells, Ordering::AcqRel);
            // As for strings: publish the release to memos that failed on a quota.
            self.release_epoch.fetch_add(1, Ordering::Release);
        }
    }
}

#[derive(Debug)]
struct Cells {
    items: Box<[Value]>,
    /// List elements and record fields at every nesting level, these items included.
    size: usize,
    /// Present once an instance retains this allocation. Every list, record and nonempty
    /// string inside a charged allocation is charged too.
    charge: Option<CellCharge>,
}

/// Immutable, shared storage of a list's elements or a record's fields. Cloning shares the
/// allocation, and the cached size makes the value size limit an `O(1)` check.
#[derive(Debug, Clone)]
pub(crate) struct Compound(Arc<Cells>);

impl Compound {
    /// Wrap `items` whose total size the caller has computed and checked against
    /// [`MAX_VALUE_SIZE`].
    pub(crate) fn new(items: Vec<Value>, size: usize) -> Self {
        Self(Arc::new(Cells {
            items: items.into_boxed_slice(),
            size,
            charge: None,
        }))
    }

    pub(crate) fn items(&self) -> &[Value] {
        &self.0.items
    }

    pub(crate) fn len(&self) -> usize {
        self.0.items.len()
    }

    /// List elements and record fields at every nesting level of this value.
    pub(crate) fn size(&self) -> usize {
        self.0.size
    }

    pub(crate) fn is_retained(&self) -> bool {
        self.0.charge.is_some()
    }

    /// The items of an allocation nothing retains yet: moved out when this is the only
    /// reference, copied when the allocation is shared.
    fn into_items(self) -> Vec<Value> {
        match Arc::try_unwrap(self.0) {
            Ok(cells) => cells.items.into_vec(),
            Err(shared) => shared.items.to_vec(),
        }
    }

    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Structural equality. Values are finite trees no deeper than the type nesting limit, so
/// the recursion is bounded by it.
impl PartialEq for Compound {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.items == other.0.items
    }
}

/// `list length` error for a list that would hold `len` elements.
pub(crate) fn check_list_len(len: usize) -> Result<(), EvalError> {
    if len > MAX_LIST_LEN {
        return Err(EvalError::Runtime(format!(
            "list length exceeded maximum ({MAX_LIST_LEN} elements)"
        )));
    }
    Ok(())
}

/// `value size` error for a value that would hold `size` list elements, record fields and
/// `some` values.
pub(crate) fn check_value_size(size: usize) -> Result<(), EvalError> {
    if size > MAX_VALUE_SIZE {
        return Err(EvalError::Runtime(format!(
            "value size exceeded maximum ({MAX_VALUE_SIZE} list elements, record fields and `some` values)"
        )));
    }
    Ok(())
}

/// What retaining a value would newly charge.
#[derive(Default)]
struct Retention {
    bytes: usize,
    cells: usize,
}

/// Allocations already rebound while migrating the states of a generation, so that values
/// that shared an allocation before a reload share one after it.
#[derive(Default)]
pub(crate) struct Rebound {
    strings: HashMap<*const str, SharedStr>,
    cells: HashMap<*const Cells, Compound>,
}

#[derive(Debug, Clone)]
pub(crate) struct StringMemoryBudget {
    pub(crate) max_single_bytes: usize,
    pub(crate) max_total_bytes: usize,
    pub(crate) retained_bytes: Arc<AtomicUsize>,
    /// Budget shared with the other instances of the same generation.
    pub(crate) generation: GenerationBudget,
}

impl StringMemoryBudget {
    pub(crate) fn new(max_single_bytes: usize, max_total_bytes: usize) -> Self {
        Self::for_instance(
            max_single_bytes,
            max_total_bytes,
            GenerationBudget::with_limits(
                DEFAULT_MAX_GENERATION_RETAINED_STRING_BYTES.max(max_total_bytes),
                DEFAULT_MAX_RETAINED_CELLS,
            ),
        )
    }

    pub(crate) fn for_instance(
        max_single_bytes: usize,
        max_total_bytes: usize,
        generation: GenerationBudget,
    ) -> Self {
        Self {
            max_single_bytes,
            max_total_bytes,
            retained_bytes: Arc::new(AtomicUsize::new(0)),
            generation,
        }
    }

    /// A fresh per-instance budget sharing the same generation budget and limits.
    pub(crate) fn new_instance_budget(&self) -> Self {
        Self::for_instance(
            self.max_single_bytes,
            self.max_total_bytes,
            self.generation.clone(),
        )
    }

    /// A budget for generation-owned stored defaults (RFC 0007 Limits): shares `self.generation`,
    /// uses its own byte counter so nothing counts toward any instance's `retained()`, and leaves
    /// cumulative string capping to `self.generation.max_string_bytes`.
    pub(crate) fn for_generation_defaults(&self) -> Self {
        Self::for_instance(self.max_single_bytes, usize::MAX, self.generation.clone())
    }

    /// An empty budget with the limits of `self`, for the candidate generation of a reload.
    pub(crate) fn with_same_limits(&self) -> Self {
        Self::for_instance(
            self.max_single_bytes,
            self.max_total_bytes,
            self.generation.with_same_limits(),
        )
    }

    pub(crate) fn retained(&self) -> usize {
        self.retained_bytes.load(Ordering::Acquire)
    }

    pub(crate) fn release_epoch(&self) -> u64 {
        self.generation.release_epoch()
    }

    /// Check only the single-string byte ceiling (used for all transient and retained string
    /// construction, independent of how full the component's retained storage quota is).
    pub(crate) fn check_single_len(&self, candidate_len: usize) -> Result<(), EvalError> {
        if candidate_len > self.max_single_bytes {
            return Err(EvalError::SingleQuota(format!(
                "interpolated string exceeded maximum byte budget ({} bytes)",
                self.max_single_bytes
            )));
        }
        Ok(())
    }

    /// Check single-string, per-instance cumulative, and generation cumulative retained byte
    /// budgets when committing a newly allocated string into component state or memo storage.
    fn check_retained_len(
        &self,
        candidate_len: usize,
        instance_credit: usize,
        generation_credit: usize,
    ) -> Result<(), EvalError> {
        self.check_single_len(candidate_len)?;
        let effective_retained = self.retained().saturating_sub(instance_credit);
        let projected_total = effective_retained
            .checked_add(candidate_len)
            .ok_or_else(|| self.retained_quota_error())?;
        if projected_total > self.max_total_bytes {
            return Err(self.retained_quota_error());
        }
        self.generation
            .check_string_bytes(candidate_len, generation_credit)?;
        Ok(())
    }

    fn retained_quota_error(&self) -> EvalError {
        EvalError::RetainedQuota(format!(
            "cumulative interpolated string memory exceeded maximum budget ({} bytes)",
            self.max_total_bytes
        ))
    }

    /// Commit a candidate `Value` into a retained component slot (`prop`, `state`, or `derived`),
    /// revalidating `old_slot_ref`'s exclusive ownership AFTER all RHS/memo dependencies have
    /// been pulled. Existing tracked aliases (`tracker.is_some()`) and empty strings share storage
    /// at zero additional retained byte cost.
    ///
    /// A list or record is charged by allocation: every list, record and nonempty string in it
    /// that no instance retains yet is charged once, and what is already retained is shared at
    /// no cost. Every budget is checked before anything is charged, so a value that does not
    /// fit charges nothing.
    pub(crate) fn commit_retained_value(
        &self,
        val: Value,
        old_slot_ref: Option<&ExclusiveSlotRef>,
    ) -> Result<Value, EvalError> {
        self.try_commit_retained_value(val, old_slot_ref)
            .map_err(|(_, err)| err)
    }

    /// Like [`Self::commit_retained_value`], returning the untouched candidate value alongside
    /// the error when a budget check fails so quota-reclaim callers can retry without cloning.
    pub(crate) fn try_commit_retained_value(
        &self,
        val: Value,
        old_slot_ref: Option<&ExclusiveSlotRef>,
    ) -> Result<Value, (Value, EvalError)> {
        match val {
            Value::String(s) => {
                if s.tracker.is_some() || s.as_str().is_empty() {
                    return Ok(Value::String(s));
                }
                let instance_credit = old_slot_ref.map_or(0, |r| {
                    r.exclusive_reclaimable_bytes_for(&self.retained_bytes)
                });
                let generation_credit =
                    old_slot_ref.map_or(0, ExclusiveSlotRef::exclusive_reclaimable_bytes);
                if let Err(err) =
                    self.check_retained_len(s.as_str().len(), instance_credit, generation_credit)
                {
                    return Err((Value::String(s), err));
                }
                Ok(Value::String(self.retain_string(s)))
            }
            Value::List(_) | Value::Record(_) | Value::Some(_) => {
                let mut needed = Retention::default();
                if let Err(err) = self.measure(&val, &mut needed) {
                    return Err((val, err));
                }
                match self.retained().checked_add(needed.bytes) {
                    Some(total) if total <= self.max_total_bytes => {}
                    _ => return Err((val, self.retained_quota_error())),
                }
                if let Err(err) = self.generation.check_string_bytes(needed.bytes, 0) {
                    return Err((val, err));
                }
                if let Err(err) = self.generation.check_cells(needed.cells) {
                    return Err((val, err));
                }
                Ok(self.retain(val))
            }
            Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Theme(_) | Value::None => {
                Ok(val)
            }
        }
    }

    /// Sum what [`Self::retain`] would charge for `value`, checking each string against the
    /// single-string limit.
    fn measure(&self, value: &Value, needed: &mut Retention) -> Result<(), EvalError> {
        match value {
            Value::String(s) if s.tracker.is_none() => {
                self.check_single_len(s.as_str().len())?;
                needed.bytes = needed.bytes.saturating_add(s.as_str().len());
            }
            Value::List(cells) | Value::Record(cells) | Value::Some(cells)
                if !cells.is_retained() =>
            {
                needed.cells = needed.cells.saturating_add(cells.len());
                for item in cells.items() {
                    self.measure(item, needed)?;
                }
            }
            Value::Int(_)
            | Value::Float(_)
            | Value::Bool(_)
            | Value::Theme(_)
            | Value::None
            | Value::String(_)
            | Value::List(_)
            | Value::Record(_)
            | Value::Some(_) => {}
        }
        Ok(())
    }

    /// Take ownership of every allocation in `value` that no instance retains yet and charge
    /// it. The caller has checked the budgets with [`Self::measure`].
    fn retain(&self, value: Value) -> Value {
        match value {
            Value::String(s) if s.tracker.is_none() && !s.as_str().is_empty() => {
                Value::String(self.retain_string(s))
            }
            Value::List(cells) if !cells.is_retained() => Value::List(self.retain_cells(cells)),
            Value::Record(cells) if !cells.is_retained() => Value::Record(self.retain_cells(cells)),
            Value::Some(cells) if !cells.is_retained() => Value::Some(self.retain_cells(cells)),
            Value::Int(_)
            | Value::Float(_)
            | Value::Bool(_)
            | Value::Theme(_)
            | Value::None
            | Value::String(_)
            | Value::List(_)
            | Value::Record(_)
            | Value::Some(_) => value,
        }
    }

    /// Charge a string that is not retained yet. A buffer that another reference still holds
    /// is copied first, so a retained string always owns the buffer it is charged for.
    fn retain_string(&self, s: SharedStr) -> SharedStr {
        let text = if Arc::strong_count(&s.text) > 1 {
            Arc::from(s.as_str())
        } else {
            s.text
        };
        SharedStr::tracked_from_arc(
            text,
            Arc::clone(&self.retained_bytes),
            Arc::clone(&self.generation.retained_string_bytes),
            Arc::clone(&self.generation.release_epoch),
        )
    }

    fn retain_cells(&self, cells: Compound) -> Compound {
        let size = cells.size();
        let items: Vec<Value> = cells
            .into_items()
            .into_iter()
            .map(|item| self.retain(item))
            .collect();
        self.charged_cells(items, size)
    }

    fn charged_cells(&self, items: Vec<Value>, size: usize) -> Compound {
        let cells = items.len();
        self.generation
            .retained_cells
            .fetch_add(cells, Ordering::AcqRel);
        Compound(Arc::new(Cells {
            items: items.into_boxed_slice(),
            size,
            charge: Some(CellCharge {
                cells,
                retained_cells: Arc::clone(&self.generation.retained_cells),
                release_epoch: Arc::clone(&self.generation.release_epoch),
            }),
        }))
    }

    /// Charge a value that another generation's instance retains to this budget, for a state
    /// that migrates across a reload. String buffers are shared with the old generation, and
    /// `seen` preserves the sharing between the migrated values.
    pub(crate) fn rebind(&self, value: &Value, seen: &mut Rebound) -> Result<Value, EvalError> {
        match value {
            Value::String(old) if !old.as_str().is_empty() => {
                let key = Arc::as_ptr(&old.text);
                if let Some(rebound) = seen.strings.get(&key) {
                    return Ok(Value::String(rebound.clone()));
                }
                self.check_retained_len(old.as_str().len(), 0, 0)?;
                let rebound = SharedStr::tracked_from_arc(
                    old.to_arc_str(),
                    Arc::clone(&self.retained_bytes),
                    Arc::clone(&self.generation.retained_string_bytes),
                    Arc::clone(&self.generation.release_epoch),
                );
                seen.strings.insert(key, rebound.clone());
                Ok(Value::String(rebound))
            }
            Value::List(old) | Value::Record(old) | Value::Some(old) => {
                let key = Arc::as_ptr(&old.0);
                let rebound = match seen.cells.get(&key) {
                    Some(rebound) => rebound.clone(),
                    None => {
                        self.generation.check_cells(old.len())?;
                        let items = old
                            .items()
                            .iter()
                            .map(|item| self.rebind(item, seen))
                            .collect::<Result<Vec<_>, _>>()?;
                        self.generation.check_cells(old.len())?;
                        let rebound = self.charged_cells(items, old.size());
                        seen.cells.insert(key, rebound.clone());
                        rebound
                    }
                };
                Ok(match value {
                    Value::List(_) => Value::List(rebound),
                    Value::Record(_) => Value::Record(rebound),
                    Value::Some(_) => Value::Some(rebound),
                    _ => unreachable!("matched List, Record or Some above"),
                })
            }
            Value::Int(_)
            | Value::Float(_)
            | Value::Bool(_)
            | Value::Theme(_)
            | Value::None
            | Value::String(_) => Ok(value.clone()),
        }
    }
}

/// Program-independent identity of a declared theme: its root-relative defining file
/// (`None` for single-buffer source analysis) and declaration name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThemeIdentity {
    pub(crate) file: Option<Arc<Path>>,
    pub(crate) name: Arc<str>,
}

impl ThemeIdentity {
    /// Root-relative defining file path, or `None` for single-buffer source analysis.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// Declared name of the theme.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Dynamic runtime value stored inside `weft-runtime` reactive Signals.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Int(i64),
    Float(f64),
    String(SharedStr),
    Bool(bool),
    /// A declared theme value, identified by defining file and name.
    Theme(ThemeIdentity),
    /// The elements of a list.
    List(Compound),
    /// The fields of a record, in declaration order.
    Record(Compound),
    /// An empty `option<T>`.
    None,
    /// A populated `option<T>`, storing its single inner value in a one-cell [`Compound`].
    Some(Compound),
}

impl Value {
    pub(crate) fn number(&self) -> Option<Number> {
        match *self {
            Self::Int(n) => Some(Number::Int(n)),
            Self::Float(n) => Some(Number::Float(n)),
            Self::String(_)
            | Self::Bool(_)
            | Self::Theme(_)
            | Self::List(_)
            | Self::Record(_)
            | Self::None
            | Self::Some(_) => None,
        }
    }

    /// List elements, record fields and `some` cells at every nesting level; 0 for scalars, themes and `none`.
    pub(crate) fn size(&self) -> usize {
        match self {
            Self::List(cells) | Self::Record(cells) | Self::Some(cells) => cells.size(),
            Self::Int(_)
            | Self::Float(_)
            | Self::String(_)
            | Self::Bool(_)
            | Self::Theme(_)
            | Self::None => 0,
        }
    }

    /// True when retaining `self` requires no new byte or cell charges (scalars, themes, `none`,
    /// empty strings, tracked strings, and already-retained lists/records/`some` values whose
    /// nested values are also retained).
    pub(crate) fn is_already_retained(&self) -> bool {
        match self {
            Self::Int(_) | Self::Float(_) | Self::Bool(_) | Self::Theme(_) | Self::None => true,
            Self::String(s) => s.tracker.is_some() || s.as_str().is_empty(),
            Self::List(cells) | Self::Record(cells) | Self::Some(cells) => cells.is_retained(),
        }
    }

    /// True when a surviving instance's loop or pattern binding is unchanged relative to `other`:
    /// equal scalar, theme or `none`, or the same string/list/record/`some` allocation.
    pub(crate) fn same_binding(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Theme(a), Self::Theme(b)) => a == b,
            (Self::None, Self::None) => true,
            (Self::String(a), Self::String(b)) => {
                a.ptr_eq(b) || (a.as_str().is_empty() && b.as_str().is_empty())
            }
            (Self::List(a), Self::List(b))
            | (Self::Record(a), Self::Record(b))
            | (Self::Some(a), Self::Some(b)) => a.ptr_eq(b),
            _ => false,
        }
    }

    pub(crate) fn into_arc_str(self) -> Arc<str> {
        match self {
            Value::String(s) => s.to_arc_str(),
            Value::Int(_)
            | Value::Float(_)
            | Value::Bool(_)
            | Value::Theme(_)
            | Value::List(_)
            | Value::Record(_)
            | Value::None
            | Value::Some(_) => Arc::from(self.to_string()),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(v) => write!(f, "{v}"),
            Value::Float(v) => write!(f, "{v}"),
            Value::String(s) => write!(f, "{s}"),
            Value::Bool(b) => write!(f, "{b}"),
            // Themes, lists, records and options are never displayed: the compiler rejects them
            // as labels and placeholders. This text only appears in internal error messages.
            Value::Theme(id) => write!(f, "<theme {}>", id.name),
            Value::List(cells) => write!(f, "<list of {}>", cells.len()),
            Value::Record(_) => f.write_str("<record>"),
            Value::None => f.write_str("none"),
            Value::Some(cells) => match cells.items().first() {
                Some(inner) => write!(f, "some({inner})"),
                None => f.write_str("some()"),
            },
        }
    }
}
