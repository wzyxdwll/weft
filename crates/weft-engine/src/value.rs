use std::fmt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use weft_compiler::{Number, ValueType};

/// Maximum byte length of any single runtime-interpolated string so short acyclic derived DAGs
/// (e.g. `s1 = "{s0}{s0}"`, `s2 = "{s1}{s1}"`) cannot exhaust memory exponentially before
/// window creation or layout.
pub(crate) const DEFAULT_MAX_INTERPOLATED_STRING_BYTES: usize = 1024 * 1024;
/// Maximum cumulative byte budget retained across all distinct live interpolated strings in a
/// component instance (pure `TypedExprKind::FieldRead` aliases share immutable `SharedStr`
/// allocations at zero extra byte cost).
pub(crate) const DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES: usize = 4 * 1024 * 1024;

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
    retained_bytes: Arc<AtomicUsize>,
    release_epoch: Arc<AtomicU64>,
}

impl Drop for RetainedTracker {
    fn drop(&mut self) {
        if self.bytes > 0 {
            self.retained_bytes.fetch_sub(self.bytes, Ordering::AcqRel);
            // Release ordering publishes the preceding `retained_bytes` decrement to any thread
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
        retained_bytes: Arc<AtomicUsize>,
        release_epoch: Arc<AtomicU64>,
    ) -> Self {
        let bytes = text.len();
        let tracker = if bytes > 0 {
            retained_bytes.fetch_add(bytes, Ordering::AcqRel);
            Some(Arc::new(RetainedTracker {
                bytes,
                retained_bytes,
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
            bytes: tracker.bytes,
        })
    }

    #[cfg(test)]
    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.text, &other.text)
    }
}

#[derive(Debug)]
pub(crate) struct ExclusiveSlotRef {
    tracker: Weak<RetainedTracker>,
    text: Weak<str>,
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

#[derive(Debug, Clone)]
pub(crate) struct StringMemoryBudget {
    pub(crate) max_single_bytes: usize,
    pub(crate) max_total_bytes: usize,
    pub(crate) retained_bytes: Arc<AtomicUsize>,
    pub(crate) release_epoch: Arc<AtomicU64>,
}

impl StringMemoryBudget {
    pub(crate) fn new(max_single_bytes: usize, max_total_bytes: usize) -> Self {
        Self {
            max_single_bytes,
            max_total_bytes,
            retained_bytes: Arc::new(AtomicUsize::new(0)),
            release_epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(crate) fn retained(&self) -> usize {
        self.retained_bytes.load(Ordering::Acquire)
    }

    pub(crate) fn release_epoch(&self) -> u64 {
        self.release_epoch.load(Ordering::Acquire)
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

    /// Check single-string and cumulative retained byte budgets when committing a newly
    /// allocated string into component state or derived memo storage.
    fn check_retained_len(
        &self,
        candidate_len: usize,
        exclusive_credit: usize,
    ) -> Result<(), EvalError> {
        self.check_single_len(candidate_len)?;
        let effective_retained = self.retained().saturating_sub(exclusive_credit);
        let projected_total = effective_retained
            .checked_add(candidate_len)
            .ok_or_else(|| {
                EvalError::RetainedQuota(format!(
                    "cumulative interpolated string memory exceeded maximum budget ({} bytes)",
                    self.max_total_bytes
                ))
            })?;
        if projected_total > self.max_total_bytes {
            return Err(EvalError::RetainedQuota(format!(
                "cumulative interpolated string memory exceeded maximum budget ({} bytes)",
                self.max_total_bytes
            )));
        }
        Ok(())
    }

    /// Commit a candidate `Value` into a retained component slot (`prop`, `state`, or `derived`),
    /// revalidating `old_slot_ref`'s exclusive ownership AFTER all RHS/memo dependencies have
    /// been pulled. Existing tracked aliases (`tracker.is_some()`) and empty strings share storage
    /// at zero additional retained byte cost.
    pub(crate) fn commit_retained_value(
        &self,
        val: Value,
        old_slot_ref: Option<&ExclusiveSlotRef>,
    ) -> Result<Value, EvalError> {
        match val {
            Value::String(s) => {
                if s.tracker.is_some() || s.as_str().is_empty() {
                    return Ok(Value::String(s));
                }
                let exclusive_credit =
                    old_slot_ref.map_or(0, ExclusiveSlotRef::exclusive_reclaimable_bytes);
                self.check_retained_len(s.as_str().len(), exclusive_credit)?;
                Ok(Value::String(SharedStr::tracked_from_arc(
                    s.text,
                    Arc::clone(&self.retained_bytes),
                    Arc::clone(&self.release_epoch),
                )))
            }
            other => Ok(other),
        }
    }
}

/// Dynamic runtime value stored inside `weft-runtime` reactive Signals.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Int(i64),
    Float(f64),
    String(SharedStr),
    Bool(bool),
}

impl Value {
    pub(crate) fn number(&self) -> Option<Number> {
        match *self {
            Self::Int(n) => Some(Number::Int(n)),
            Self::Float(n) => Some(Number::Float(n)),
            _ => None,
        }
    }

    pub(crate) fn default_for_type(ty: ValueType) -> Self {
        match ty {
            ValueType::Float => Value::Float(0.0),
            ValueType::String => Value::String(SharedStr::empty()),
            ValueType::Bool => Value::Bool(false),
            ValueType::Int => Value::Int(0),
        }
    }

    pub(crate) fn into_arc_str(self) -> Arc<str> {
        match self {
            Value::String(s) => s.to_arc_str(),
            other => Arc::from(other.to_string()),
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
        }
    }
}
