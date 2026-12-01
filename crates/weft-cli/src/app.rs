mod reload;
#[cfg(test)]
mod reload_tests;
pub(super) mod snapshot;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::io::{self, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use crate::dev::{Program, ProjectWatch, Revision, Watcher};
use weft_compiler::{
    lookup_builtin_element, BuiltinElement, CompiledComponent, Number, PixelRange, ResolvedStyle,
    StyleLength, StyleWeight, ValueType, MAX_LAYOUT_DIM,
};
use weft_layout::{
    compute_layout, AlignItems, FlexDirection, JustifyContent, LayoutNodeResult, LayoutNodeSpec,
    LayoutStyle, Rect, Size,
};
use weft_render::{
    run_with_suppressed_panic_hook, should_redraw_after_occlusion, Color, DisplayList, FontWeight,
    FrameStatus, GpuWindowRenderer, PaintCommand, TextAlign, TextEngine,
};
use weft_runtime::{Runtime, SignalId, UntypedSignalId};
use weft_syntax::{
    parse_string_segments, ComponentDecl, ElementNode, Expr, FieldKind, Rgba8, StringSegment,
};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{CursorIcon, Window, WindowAttributes, WindowId};

#[derive(Debug, Clone, Copy)]
enum AppEvent {
    DeviceHealthChanged,
    SourceChanged,
}

fn write_diag_safe(writer: &mut impl Write, message: &str) {
    match writeln!(writer, "{message}") {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => {}
        Err(_) => {}
    }
}

/// Initial logical window size requested on startup.
const INITIAL_WINDOW_LOGICAL_WIDTH: f64 = 560.0;
const INITIAL_WINDOW_LOGICAL_HEIGHT: f64 = 380.0;
/// Maximum byte length of any single runtime-interpolated string so short acyclic derived DAGs
/// (e.g. `s1 = "{s0}{s0}"`, `s2 = "{s1}{s1}"`) cannot exhaust memory exponentially before
/// window creation or layout.
const DEFAULT_MAX_INTERPOLATED_STRING_BYTES: usize = 1024 * 1024;
/// Maximum cumulative byte budget retained across all distinct live interpolated strings in a
/// component instance (pure `Expr::Ident` aliases share immutable `SharedStr` allocations at
/// zero extra byte cost).
const DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES: usize = 4 * 1024 * 1024;
/// Maximum cumulative UTF-8 text bytes presented across all `Text` and `Button` elements in a
/// single frame (checked before text measurement / shaping, independent of component storage).
const DEFAULT_MAX_FRAME_TEXT_BYTES: usize = 512 * 1024;

/// Internal evaluation error distinguishing recoverable cumulative-retention quota errors from
/// single-string size limits and ordinary runtime errors (such as division by zero).
#[derive(Debug, Clone, PartialEq, Eq)]
enum EvalError {
    Runtime(String),
    SingleQuota(String),
    RetainedQuota(String),
}

impl EvalError {
    fn is_retained_quota(&self) -> bool {
        matches!(self, Self::RetainedQuota(_))
    }

    fn into_message(self) -> String {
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
struct RetainedTracker {
    bytes: usize,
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
pub struct SharedStr {
    text: Arc<str>,
    tracker: Option<Arc<RetainedTracker>>,
}

impl SharedStr {
    fn empty() -> Self {
        Self {
            text: Arc::from(""),
            tracker: None,
        }
    }

    fn tracked_from_arc(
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

    pub fn as_str(&self) -> &str {
        &self.text
    }

    fn to_arc_str(&self) -> Arc<str> {
        Arc::clone(&self.text)
    }

    fn downgrade_exclusive(&self) -> Option<ExclusiveSlotRef> {
        let tracker = self.tracker.as_ref()?;
        Some(ExclusiveSlotRef {
            tracker: Arc::downgrade(tracker),
            text: Arc::downgrade(&self.text),
            bytes: tracker.bytes,
        })
    }

    #[cfg(test)]
    fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.text, &other.text)
    }
}

#[derive(Debug)]
struct ExclusiveSlotRef {
    tracker: Weak<RetainedTracker>,
    text: Weak<str>,
    bytes: usize,
}

impl ExclusiveSlotRef {
    /// Returns the reclaimable byte credit ONLY when this memo slot is the sole remaining owner
    /// of both the tracker and the `Arc<str>` buffer (no alias, external caller, or frame holds it).
    fn exclusive_reclaimable_bytes(&self) -> usize {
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
struct StringMemoryBudget {
    max_single_bytes: usize,
    max_total_bytes: usize,
    retained_bytes: Arc<AtomicUsize>,
    release_epoch: Arc<AtomicU64>,
}

impl StringMemoryBudget {
    fn new(max_single_bytes: usize, max_total_bytes: usize) -> Self {
        Self {
            max_single_bytes,
            max_total_bytes,
            retained_bytes: Arc::new(AtomicUsize::new(0)),
            release_epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    fn retained(&self) -> usize {
        self.retained_bytes.load(Ordering::Acquire)
    }

    fn release_epoch(&self) -> u64 {
        self.release_epoch.load(Ordering::Acquire)
    }

    /// Check only the single-string byte ceiling (used for all transient and retained string
    /// construction, independent of how full the component's retained storage quota is).
    fn check_single_len(&self, candidate_len: usize) -> Result<(), EvalError> {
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
    fn commit_retained_value(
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
pub enum Value {
    Int(i64),
    Float(f64),
    String(SharedStr),
    Bool(bool),
}

impl Value {
    fn number(&self) -> Option<Number> {
        match *self {
            Self::Int(n) => Some(Number::Int(n)),
            Self::Float(n) => Some(Number::Float(n)),
            _ => None,
        }
    }
    fn default_for_type(ty: Option<ValueType>) -> Self {
        match ty {
            Some(ValueType::Float) => Value::Float(0.0),
            Some(ValueType::String) => Value::String(SharedStr::empty()),
            Some(ValueType::Bool) => Value::Bool(false),
            Some(ValueType::Int) | None => Value::Int(0),
        }
    }

    fn coerce_to(self, target: Option<ValueType>) -> Self {
        match (self, target) {
            (Value::Int(v), Some(ValueType::Float)) => Value::Float(v as f64),
            (other, _) => other,
        }
    }

    fn into_arc_str(self) -> Arc<str> {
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

type SignalCell = SignalId<Result<Value, EvalError>>;

struct StringMemo {
    id: SignalCell,
    calculation: Rc<DerivedCalculation>,
}

struct DerivedCalculation {
    expr: Expr,
    inputs: HashMap<String, SignalCell>,
    cached_string: RefCell<Option<ExclusiveSlotRef>>,
}

struct StringProjection {
    bytes: Option<usize>,
    pins_target: bool,
    grows: bool,
}

impl DerivedCalculation {
    /// Measure UTF-8 bytes without materializing dirty string memos or acquiring their buffers.
    /// The compiler supplies dependency order, so only settled strings and scalars need a read.
    fn projected_bytes(
        &self,
        rt: &mut Runtime,
        projections: &HashMap<UntypedSignalId, StringProjection>,
        max_single: usize,
    ) -> Option<usize> {
        let mut field_bytes = |name: &str| {
            let id = *self.inputs.get(name)?;
            if let Some(projected) = projections.get(&id.untyped()) {
                return projected.bytes;
            }
            match rt.get(id).as_ref().ok()? {
                Value::String(s) => Some(s.as_str().len()),
                scalar => Some(scalar.to_string().len()),
            }
        };
        match &self.expr {
            Expr::Ident(name) => field_bytes(name),
            Expr::String(template) => {
                parse_string_segments(template)
                    .into_iter()
                    .try_fold(0_usize, |sum, segment| {
                        let len = match segment {
                            StringSegment::Literal(s) => s.len(),
                            StringSegment::Interpolation(name) => field_bytes(name)?,
                        };
                        sum.checked_add(len).filter(|&n| n <= max_single)
                    })
            }
            _ => None,
        }
    }
}

/// Live reactive instance of a `.wf` component backed by `weft-runtime` Signals.
pub struct LiveComponent {
    decl: Arc<ComponentDecl>,
    node_styles: Arc<[ResolvedStyle]>,
    runtime: Runtime,
    signals: HashMap<String, SignalCell>,
    string_derived_memos: Vec<StringMemo>,
    field_types: HashMap<String, ValueType>,
    string_budget: StringMemoryBudget,
    /// Reactive epoch bumped whenever tracked string memory is released, allowing only
    /// quota-failed memos (and their downstream dependents) to re-evaluate once space frees up.
    quota_epoch: SignalId<u64>,
    last_synced_release_epoch: u64,
    #[cfg(test)]
    memo_capture_count: usize,
    #[cfg(test)]
    memo_recompute_counts: HashMap<String, Arc<AtomicUsize>>,
}

impl LiveComponent {
    pub fn new(decl: ComponentDecl, compiled: &CompiledComponent) -> Result<Self, String> {
        Self::new_with_string_limits(
            decl,
            compiled,
            DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
            DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
        )
    }

    pub fn new_with_string_limits(
        decl: ComponentDecl,
        compiled: &CompiledComponent,
        max_single_bytes: usize,
        max_total_bytes: usize,
    ) -> Result<Self, String> {
        Self::instantiate(
            Arc::new(decl),
            compiled,
            StringMemoryBudget::new(max_single_bytes, max_total_bytes),
            HashMap::new(),
        )
    }

    fn instantiate(
        decl: Arc<ComponentDecl>,
        compiled: &CompiledComponent,
        string_budget: StringMemoryBudget,
        mut preserved: HashMap<String, Value>,
    ) -> Result<Self, String> {
        let mut runtime = Runtime::new();
        let mut signals: HashMap<String, SignalCell> = HashMap::new();
        let mut string_derived_memos = Vec::new();
        let mut field_types: HashMap<String, ValueType> = HashMap::new();
        let quota_epoch = runtime.create_signal(0_u64);
        #[cfg(test)]
        let mut memo_capture_count = 0usize;
        #[cfg(test)]
        let mut memo_recompute_counts: HashMap<String, Arc<AtomicUsize>> = HashMap::new();

        // Require every field in `compiled.reactive_fields` to have a resolved concrete type.
        for (name, info) in &compiled.reactive_fields {
            let Some(ty) = info.ty else {
                return Err(format!(
                    "cannot run component `{}`: field `{name}` has unresolved type",
                    decl.name
                ));
            };
            field_types.insert(name.clone(), ty);
        }

        // 1. Initialize `prop` and `state` signals in source order; propagate eval errors.
        let mut derived_by_name = HashMap::new();
        for field in &decl.fields {
            let resolved_ty = field_types.get(&field.name).copied();
            if matches!(field.kind, FieldKind::Prop | FieldKind::State) {
                let initial = if let Some(value) = preserved.remove(&field.name) {
                    value
                } else if let Some(expr) = &field.init {
                    let raw = eval_expr(expr, &mut runtime, &signals, &string_budget)
                        .map_err(EvalError::into_message)?
                        .coerce_to(resolved_ty);
                    string_budget
                        .commit_retained_value(raw, None)
                        .map_err(EvalError::into_message)?
                } else {
                    Value::default_for_type(resolved_ty)
                };
                let id = runtime.create_signal(Ok(initial));
                signals.insert(field.name.clone(), id);
            } else {
                derived_by_name.insert(field.name.as_str(), field);
            }
        }

        // 2. Build derived memos strictly in compiler-provided dependency-first topological order,
        //    capturing ONLY the handles listed in `compiled.derived_deps` for each memo (O(E)).
        for name in &compiled.derived_order {
            let Some(&field) = derived_by_name.get(name.as_str()) else {
                continue;
            };
            let declared_ty = field_types.get(name).copied();
            let id = if let Some(expr) = &field.init {
                let dep_names = compiled
                    .derived_deps
                    .get(name)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let mut dep_signals = HashMap::with_capacity(dep_names.len());
                let mut static_dep_ids = Vec::with_capacity(dep_names.len());
                for dep in dep_names {
                    let Some(&handle) = signals.get(dep) else {
                        return Err(format!(
                            "derived field `{name}` depends on uninitialized field `{dep}`"
                        ));
                    };
                    dep_signals.insert(dep.clone(), handle);
                    static_dep_ids.push(handle.untyped());
                }
                #[cfg(test)]
                {
                    memo_capture_count += dep_signals.len();
                }
                #[cfg(test)]
                let recompute_counter = {
                    let c = Arc::new(AtomicUsize::new(0));
                    memo_recompute_counts.insert(name.clone(), Arc::clone(&c));
                    c
                };
                let budget_clone = string_budget.clone();
                let calculation = Rc::new(DerivedCalculation {
                    expr: expr.clone(),
                    inputs: dep_signals,
                    cached_string: RefCell::new(None),
                });
                let calc = Rc::clone(&calculation);
                let memo_id = runtime.create_memo_with_deps(&static_dep_ids, move |rt| {
                    #[cfg(test)]
                    recompute_counter.fetch_add(1, Ordering::Relaxed);
                    // Build candidate value bounded only by single-string limit first, then
                    // revalidate exclusive credit for the cached string AFTER all upstream memos
                    // finish pulling so newly created aliases are never over-credited.
                    let res = eval_expr(&calc.expr, rt, &calc.inputs, &budget_clone)
                        .map(|v| v.coerce_to(declared_ty))
                        .and_then(|v| {
                            budget_clone
                                .commit_retained_value(v, calc.cached_string.borrow().as_ref())
                        });
                    *calc.cached_string.borrow_mut() = match &res {
                        Ok(Value::String(s)) => s.downgrade_exclusive(),
                        _ => None,
                    };
                    if res.as_ref().is_err_and(EvalError::is_retained_quota) {
                        // Keep upstream subscriptions even if an earlier read failed.
                        for &dep_id in calc.inputs.values() {
                            let _ = rt.get(dep_id);
                        }
                        let _ = rt.get(quota_epoch);
                    }
                    res
                });
                if declared_ty == Some(ValueType::String) {
                    string_derived_memos.push(StringMemo {
                        id: memo_id,
                        calculation,
                    });
                }
                memo_id
            } else {
                runtime.create_signal(Ok(Value::default_for_type(declared_ty)))
            };
            signals.insert(name.clone(), id);
        }

        // Verify all derived memos initialized without runtime error.
        for name in &compiled.derived_order {
            if let Some(&id) = signals.get(name) {
                if let Err(err) = runtime.get(id).clone() {
                    return Err(format!("derived field `{name}` failed: {err}"));
                }
            }
        }

        let last_synced_release_epoch = string_budget.release_epoch();
        Ok(Self {
            decl,
            node_styles: Arc::from(compiled.node_styles.as_slice()),
            runtime,
            signals,
            string_derived_memos,
            field_types,
            string_budget,
            quota_epoch,
            last_synced_release_epoch,
            #[cfg(test)]
            memo_capture_count,
            #[cfg(test)]
            memo_recompute_counts,
        })
    }

    fn sync_quota_epoch(&mut self) {
        let current = self.string_budget.release_epoch();
        if current != self.last_synced_release_epoch {
            self.last_synced_release_epoch = current;
            self.runtime.set(self.quota_epoch, current);
        }
    }

    pub fn eval(&mut self, expr: &Expr) -> Result<Value, String> {
        self.sync_quota_epoch();
        let max_waves = self
            .string_derived_memos
            .len()
            .saturating_mul(2)
            .saturating_add(4);
        let mut waves = 0_usize;
        let mut candidates = Vec::new();
        loop {
            let res = eval_expr(expr, &mut self.runtime, &self.signals, &self.string_budget);
            if matches!(&res, Err(EvalError::RetainedQuota(_))) && waves < max_waves {
                waves += 1;
                if try_reclaim_string_quota(
                    &mut self.runtime,
                    &self.string_derived_memos,
                    &self.string_budget,
                    self.quota_epoch,
                    &mut self.last_synced_release_epoch,
                    None,
                    &mut candidates,
                ) {
                    continue;
                }
            }
            return res.map_err(EvalError::into_message);
        }
    }

    pub fn run_action(&mut self, expr: &Expr) -> Result<(), String> {
        let Expr::ActionBlock(stmts) = expr else {
            return Err("expected action block in event handler".to_string());
        };
        let field_types = &self.field_types;
        let signals = &self.signals;
        let string_derived_memos = &self.string_derived_memos;
        let string_budget = &self.string_budget;
        let quota_epoch = self.quota_epoch;
        let last_epoch = &mut self.last_synced_release_epoch;
        let max_waves = string_derived_memos
            .len()
            .saturating_mul(2)
            .saturating_add(4);
        self.runtime.batch(|rt| {
            for stmt in stmts {
                let Some(&sig_id) = signals.get(&stmt.target) else {
                    return Err(format!("undefined assignment target `{}`", stmt.target));
                };
                let target_ty = field_types.get(&stmt.target).copied();
                let mut waves = 0_usize;
                let mut candidates = Vec::new();
                let committed = loop {
                    let current_epoch = string_budget.release_epoch();
                    if current_epoch != *last_epoch {
                        *last_epoch = current_epoch;
                        rt.set(quota_epoch, current_epoch);
                    }
                    // Retain a weak ref to the target slot's current string BEFORE evaluating
                    // the RHS, then revalidate exclusive ownership AFTER RHS memos finish pulling.
                    let old_slot_ref = match rt.get(sig_id) {
                        Ok(Value::String(prev)) => prev.downgrade_exclusive(),
                        _ => None,
                    };
                    let attempt = eval_expr(&stmt.value, rt, signals, string_budget)
                        .map(|v| v.coerce_to(target_ty))
                        .and_then(|v| {
                            string_budget.commit_retained_value(v, old_slot_ref.as_ref())
                        });
                    match attempt {
                        Ok(val) => break val,
                        Err(EvalError::RetainedQuota(msg)) if waves < max_waves => {
                            waves += 1;
                            if try_reclaim_string_quota(
                                rt,
                                string_derived_memos,
                                string_budget,
                                quota_epoch,
                                last_epoch,
                                old_slot_ref.as_ref().map(|_| sig_id.untyped()),
                                &mut candidates,
                            ) {
                                continue;
                            }
                            return Err(msg);
                        }
                        Err(err) => return Err(err.into_message()),
                    }
                };
                rt.set(sig_id, Ok(committed));
                let after_epoch = string_budget.release_epoch();
                if after_epoch != *last_epoch {
                    *last_epoch = after_epoch;
                    rt.set(quota_epoch, after_epoch);
                }
            }
            Ok(())
        })
    }
}

/// Order dirty holders once per recovery pass. Projections guide the order only.
/// Each real commit still measures its candidate and rechecks both strong counts.
fn quota_reclaim_candidates(
    rt: &mut Runtime,
    memos: &[StringMemo],
    max_single: usize,
    target: Option<UntypedSignalId>,
) -> Vec<usize> {
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum Priority {
        ReleasesBytes,
        MayReleaseSharedStorage,
        Grows,
        PinsTarget,
    }

    let mut projections = HashMap::new();
    let mut candidates = Vec::new();
    for (index, memo) in memos.iter().enumerate() {
        if !rt.is_memo_dirty(memo.id) {
            continue;
        }
        let calc = &memo.calculation;
        let bytes = calc.projected_bytes(rt, &projections, max_single);
        let is_alias = matches!(calc.expr, Expr::Ident(_));
        let cached = calc.cached_string.borrow();
        let old_bytes = cached.as_ref().map_or(0, |old| old.bytes);
        let new_charge = if is_alias { 0 } else { bytes.unwrap_or(0) };
        let mut grows = new_charge > old_bytes;
        let mut pins_target = false;
        for input in calc.inputs.values() {
            let dep = input.untyped();
            pins_target |= is_alias && Some(dep) == target;
            if let Some(upstream) = projections.get(&dep) {
                pins_target |= upstream.pins_target;
                grows |= upstream.grows;
            }
        }
        projections.insert(
            memo.id.untyped(),
            StringProjection {
                bytes,
                pins_target,
                grows,
            },
        );
        if let Some(old) = cached.as_ref() {
            let priority = if pins_target {
                Priority::PinsTarget
            } else if grows {
                Priority::Grows
            } else if new_charge < old.exclusive_reclaimable_bytes() {
                Priority::ReleasesBytes
            } else {
                Priority::MayReleaseSharedStorage
            };
            candidates.push((priority, index));
        }
    }
    // pop() consumes ascending priority, then dependency order within each priority.
    candidates.sort_unstable_by(|a, b| b.cmp(a));
    candidates.into_iter().map(|(_, index)| index).collect()
}

/// Refresh one dirty holder, then give the caller a chance to commit with the released bytes
/// or newly exclusive slot. Empty and failed caches have no allocation to release.
fn try_reclaim_string_quota(
    rt: &mut Runtime,
    string_derived_memos: &[StringMemo],
    string_budget: &StringMemoryBudget,
    quota_epoch: SignalId<u64>,
    last_synced_epoch: &mut u64,
    assignment_target: Option<UntypedSignalId>,
    candidates: &mut Vec<usize>,
) -> bool {
    let before = string_budget.release_epoch();
    if before != *last_synced_epoch {
        *last_synced_epoch = before;
        rt.set(quota_epoch, before);
        return true;
    }
    // A demanded RHS or an earlier pull may have settled other candidates.
    let next_holder = |candidates: &mut Vec<usize>| {
        while let Some(i) = candidates.pop() {
            let memo = &string_derived_memos[i];
            if rt.is_memo_dirty(memo.id) && memo.calculation.cached_string.borrow().is_some() {
                return Some(memo.id);
            }
        }
        None
    };
    let candidate = next_holder(candidates).or_else(|| {
        *candidates = quota_reclaim_candidates(
            rt,
            string_derived_memos,
            string_budget.max_single_bytes,
            assignment_target,
        );
        candidates.pop().map(|i| string_derived_memos[i].id)
    });
    if let Some(id) = candidate {
        let _ = rt.get(id);
    }
    let after = string_budget.release_epoch();
    if after != *last_synced_epoch {
        *last_synced_epoch = after;
        rt.set(quota_epoch, after);
        return true;
    }
    candidate.is_some()
}

fn eval_expr(
    expr: &Expr,
    runtime: &mut Runtime,
    signals: &HashMap<String, SignalCell>,
    string_budget: &StringMemoryBudget,
) -> Result<Value, EvalError> {
    match expr {
        Expr::Int(v) => Ok(Value::Int(*v)),
        Expr::Float(v) => Ok(Value::Float(*v)),
        Expr::Bool(v) => Ok(Value::Bool(*v)),
        Expr::String(template) => {
            interpolate_string(template, runtime, signals, string_budget).map(Value::String)
        }
        Expr::Ident(name) => {
            let &id = signals
                .get(name)
                .ok_or_else(|| EvalError::Runtime(format!("undefined identifier `{name}`")))?;
            runtime.get(id).clone()
        }
        Expr::Binary { op, lhs, rhs } => {
            let l = eval_expr(lhs, runtime, signals, string_budget)?;
            let r = eval_expr(rhs, runtime, signals, string_budget)?;
            let (Some(a), Some(b)) = (l.number(), r.number()) else {
                return Err(EvalError::Runtime(format!(
                    "binary operator `{op:?}` cannot be applied to `{l}` and `{r}`"
                )));
            };
            match a.binary(*op, b).map_err(|e| EvalError::Runtime(e.into()))? {
                Number::Int(n) => Ok(Value::Int(n)),
                Number::Float(n) => Ok(Value::Float(n)),
            }
        }
        Expr::ActionBlock(_) => Err(EvalError::Runtime(
            "action block cannot be evaluated as a value".to_string(),
        )),
    }
}

fn append_within_single_budget(
    out: &mut String,
    piece: &str,
    budget: &StringMemoryBudget,
) -> Result<(), EvalError> {
    let next_len = out.len().checked_add(piece.len()).ok_or_else(|| {
        EvalError::SingleQuota(format!(
            "interpolated string exceeded maximum byte budget ({} bytes)",
            budget.max_single_bytes
        ))
    })?;
    budget.check_single_len(next_len)?;
    out.push_str(piece);
    Ok(())
}

/// Construct an ephemeral interpolated string bounded solely by `max_single_bytes`.
/// Retained cumulative quota (`max_total_bytes`) is checked separately by `commit_retained_value`
/// only when storing a newly allocated string into a component `prop`, `state`, or `derived` slot.
fn interpolate_string(
    template: &str,
    runtime: &mut Runtime,
    signals: &HashMap<String, SignalCell>,
    budget: &StringMemoryBudget,
) -> Result<SharedStr, EvalError> {
    let cap = template.len().min(budget.max_single_bytes);
    let mut out = String::with_capacity(cap);
    for seg in parse_string_segments(template) {
        match seg {
            StringSegment::Literal(lit) => {
                append_within_single_budget(&mut out, lit, budget)?;
            }
            StringSegment::Interpolation(key) => {
                let &id = signals.get(key).ok_or_else(|| {
                    EvalError::Runtime(format!(
                        "undefined identifier `{key}` in string interpolation"
                    ))
                })?;
                match runtime.get(id) {
                    Err(err) => return Err(err.clone()),
                    Ok(Value::String(s)) => {
                        append_within_single_budget(&mut out, s.as_str(), budget)?;
                    }
                    Ok(other) => {
                        let formatted = other.to_string();
                        append_within_single_budget(&mut out, &formatted, budget)?;
                    }
                }
            }
        }
    }
    budget.check_single_len(out.len())?;
    Ok(SharedStr::from(out))
}

#[derive(Debug, Clone)]
struct HitButton {
    index: usize,
    rect: Rect,
    action: Option<Expr>,
}

#[derive(Debug, Default)]
struct PointerState {
    physical_pos: Option<(f64, f64)>,
    cursor_pos: Option<(f32, f32)>,
    hovered_button: Option<usize>,
    pressed_button: Option<usize>,
}

impl PointerState {
    fn logical_position(&self, scale_factor: f64) -> Option<(f32, f32)> {
        self.physical_pos
            .map(|(x, y)| ((x / scale_factor) as f32, (y / scale_factor) as f32))
    }

    fn clear(&mut self) -> bool {
        self.physical_pos = None;
        self.cursor_pos = None;
        let had_hover = self.hovered_button.take().is_some();
        let had_press = self.pressed_button.take().is_some();
        had_hover || had_press
    }
}

fn checked_f32_value(tag: &str, arg: &str, raw: f64, range: PixelRange) -> Result<f32, String> {
    range
        .check(raw)
        .map_err(|err| format!("element `{tag}` argument `{arg}`: {err}, got `{raw}`"))
}

fn validate_measured_size(element_tag: &str, size: Size) -> Result<Size, String> {
    let max = MAX_LAYOUT_DIM as f32;
    if !size.width.is_finite()
        || !size.height.is_finite()
        || size.width < 0.0
        || size.height < 0.0
        || size.width > max
        || size.height > max
    {
        return Err(format!(
            "element `{element_tag}` produced invalid or out-of-range measured size ({}x{})",
            size.width, size.height
        ));
    }
    Ok(size)
}

fn validate_rect(element_tag: &str, rect: Rect) -> Result<Rect, String> {
    let right = rect.x + rect.width;
    let bottom = rect.y + rect.height;
    if !rect.x.is_finite()
        || !rect.y.is_finite()
        || !rect.width.is_finite()
        || !rect.height.is_finite()
        || !right.is_finite()
        || !bottom.is_finite()
        || rect.width < 0.0
        || rect.height < 0.0
    {
        return Err(format!(
            "element `{element_tag}` produced non-finite or invalid layout rect {rect:?}"
        ));
    }
    Ok(rect)
}

struct RenderElement {
    tag: &'static str,
    style: ResolvedStyle,
    padding: (f32, f32),
    content: RenderContent,
}

enum RenderContent {
    Children(Vec<RenderElement>),
    Label {
        text: Arc<str>,
        font_size: f32,
        weight: FontWeight,
        button: Option<(usize, Option<Expr>)>,
    },
}

impl RenderElement {
    fn content_rect(&self, rect: Rect) -> Rect {
        rect.inset(self.padding.0, self.padding.1)
    }

    fn background(
        &self,
        hovered_button: Option<usize>,
        pressed_button: Option<usize>,
    ) -> Option<Rgba8> {
        let RenderContent::Label {
            button: Some((index, _)),
            ..
        } = &self.content
        else {
            return self.style.bg;
        };
        let hovered = hovered_button == Some(*index);
        let neutral = if hovered && pressed_button == Some(*index) {
            64
        } else if hovered {
            96
        } else {
            80
        };
        self.style
            .hover_bg
            .filter(|_| hovered)
            .or(self.style.bg)
            .or(Some(Rgba8([neutral, neutral, neutral, 255])))
    }
}

fn charge_frame_text_bytes(
    used_bytes: &mut usize,
    element_tag: &str,
    text_bytes: usize,
    max_frame_text_bytes: usize,
) -> Result<(), String> {
    let next = used_bytes.checked_add(text_bytes).ok_or_else(|| {
        format!(
            "element `{element_tag}` exceeded per-frame text presentation budget ({max_frame_text_bytes} bytes)"
        )
    })?;
    if next > max_frame_text_bytes {
        return Err(format!(
            "element `{element_tag}` exceeded per-frame text presentation budget ({max_frame_text_bytes} bytes)"
        ));
    }
    *used_bytes = next;
    Ok(())
}

/// Headless-testable frame builder that turns a live `.wf` component into a
/// `DisplayList` + hit-testable buttons using any text measurement function.
#[cfg(test)]
fn build_frame<M>(
    component: &mut LiveComponent,
    viewport: Size,
    hovered_button: Option<usize>,
    pressed_button: Option<usize>,
    measure_text: M,
) -> Result<(DisplayList, Vec<HitButton>), String>
where
    M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
{
    build_frame_with_text_budget(
        component,
        viewport,
        hovered_button,
        pressed_button,
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        measure_text,
    )
}

struct PreparedFrame {
    elements: Vec<RenderElement>,
    spec: LayoutNodeSpec,
    layout: LayoutNodeResult,
}

impl PreparedFrame {
    fn button_at(&self, x: f32, y: f32) -> Option<usize> {
        fn find(
            elements: &[RenderElement],
            layouts: &[LayoutNodeResult],
            x: f32,
            y: f32,
        ) -> Option<usize> {
            // Descend in reverse paint order, including children that overflow their parent.
            elements
                .iter()
                .zip(layouts)
                .rev()
                .find_map(|(elem, layout)| match &elem.content {
                    RenderContent::Children(children) => find(children, &layout.children, x, y),
                    RenderContent::Label {
                        button: Some((index, _)),
                        ..
                    } if layout.rect.contains(x, y) => Some(*index),
                    _ => None,
                })
        }
        find(&self.elements, &self.layout.children, x, y)
    }

    fn paint(
        self,
        hovered_button: Option<usize>,
        pressed_button: Option<usize>,
    ) -> Result<(DisplayList, Vec<HitButton>), String> {
        let mut display_list = DisplayList::new();
        let mut hit_buttons = Vec::new();
        for (elem, res) in self.elements.into_iter().zip(&self.layout.children) {
            emit_element(
                elem,
                res,
                hovered_button,
                pressed_button,
                &mut display_list,
                &mut hit_buttons,
            )?;
        }
        Ok((display_list, hit_buttons))
    }
}

fn build_frame_with_text_budget<M>(
    component: &mut LiveComponent,
    viewport: Size,
    hovered_button: Option<usize>,
    pressed_button: Option<usize>,
    max_frame_text_bytes: usize,
    measure_text: M,
) -> Result<(DisplayList, Vec<HitButton>), String>
where
    M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
{
    prepare_frame(component, viewport, max_frame_text_bytes, measure_text)?
        .paint(hovered_button, pressed_button)
}

fn prepare_frame<M>(
    component: &mut LiveComponent,
    viewport: Size,
    max_frame_text_bytes: usize,
    mut measure_text: M,
) -> Result<PreparedFrame, String>
where
    M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
{
    if !viewport.width.is_finite()
        || !viewport.height.is_finite()
        || viewport.width < 0.0
        || viewport.height < 0.0
    {
        return Err(format!(
            "invalid viewport size ({}x{})",
            viewport.width, viewport.height
        ));
    }

    let decl = Arc::clone(&component.decl);
    let styles = Arc::clone(&component.node_styles);
    let mut builder = FrameBuilder {
        component,
        styles: styles.iter(),
        next_button: 0,
        text_bytes: 0,
        text_limit: max_frame_text_bytes,
        measure: &mut measure_text,
    };
    let (root_children_specs, root_children_elems) = builder.children(&decl.view)?;
    if builder.styles.next().is_some() {
        return Err("compiled style count exceeds view node count".into());
    }

    let mut viewport_spec = LayoutNodeSpec {
        style: LayoutStyle {
            direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            fill_width: true,
            fill_height: true,
            ..Default::default()
        },
        intrinsic_size: None,
        children: root_children_specs,
    };

    let mut layout_result = compute_layout(&viewport_spec, viewport);
    if update_wrapped_heights(
        &root_children_elems,
        &mut viewport_spec.children,
        &layout_result.children,
        &mut measure_text,
    )? {
        layout_result = compute_layout(&viewport_spec, viewport);
    }

    Ok(PreparedFrame {
        elements: root_children_elems,
        spec: viewport_spec,
        layout: layout_result,
    })
}

fn update_wrapped_heights(
    elements: &[RenderElement],
    specs: &mut [LayoutNodeSpec],
    layout: &[LayoutNodeResult],
    measure: &mut impl FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
) -> Result<bool, String> {
    let mut changed = false;
    for ((element, spec), node) in elements.iter().zip(specs).zip(layout) {
        match &element.content {
            RenderContent::Children(children) => {
                changed |=
                    update_wrapped_heights(children, &mut spec.children, &node.children, measure)?;
            }
            RenderContent::Label {
                text,
                font_size,
                weight,
                ..
            } => {
                let intrinsic = spec
                    .intrinsic_size
                    .as_mut()
                    .ok_or("label is missing its intrinsic size")?;
                let width = element.content_rect(node.rect).width;
                if spec.style.height.is_none() && width > 0.0 && width < intrinsic.width {
                    let wrapped = validate_measured_size(
                        element.tag,
                        measure(text, *font_size, *weight, Some(width)),
                    )?;
                    // Widths in the supported Flexbox rows and columns do not depend on
                    // height. Keep the natural width so the final layout uses this same box.
                    if wrapped.height != intrinsic.height {
                        intrinsic.height = wrapped.height;
                        changed = true;
                    }
                }
            }
        }
    }
    Ok(changed)
}

struct FrameBuilder<'a, M> {
    component: &'a mut LiveComponent,
    styles: std::slice::Iter<'a, ResolvedStyle>,
    next_button: usize,
    text_bytes: usize,
    text_limit: usize,
    measure: &'a mut M,
}

impl<M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size> FrameBuilder<'_, M> {
    fn children(
        &mut self,
        nodes: &[ElementNode],
    ) -> Result<(Vec<LayoutNodeSpec>, Vec<RenderElement>), String> {
        let mut layouts = Vec::with_capacity(nodes.len());
        let mut elements = Vec::with_capacity(nodes.len());
        for node in nodes {
            let (layout, element) = self.prepare(node)?;
            layouts.push(layout);
            elements.push(element);
        }
        Ok((layouts, elements))
    }

    fn prepare(&mut self, node: &ElementNode) -> Result<(LayoutNodeSpec, RenderElement), String> {
        let spec = lookup_builtin_element(&node.tag)
            .ok_or_else(|| format!("unsupported element `{}`", node.tag))?;
        let style = *self
            .styles
            .next()
            .ok_or("missing compiled style for view node")?;
        let is_button = spec.kind == BuiltinElement::Button;
        let fallback_padding = if is_button { 8.0 } else { 0.0 };
        let px = self
            .length(node, style.padding_x, PixelRange::Dimension)?
            .unwrap_or(fallback_padding);
        let py = if style.padding_y == style.padding_x {
            px
        } else {
            self.length(node, style.padding_y, PixelRange::Dimension)?
                .unwrap_or(fallback_padding)
        };
        let mut layout = LayoutNodeSpec {
            style: LayoutStyle {
                padding_x: Some(px),
                padding_y: Some(py),
                width: self.length(node, style.width, PixelRange::Dimension)?,
                height: self.length(node, style.height, PixelRange::Dimension)?,
                ..Default::default()
            },
            children: Vec::new(),
            intrinsic_size: None,
        };
        let content = match spec.kind {
            BuiltinElement::Column | BuiltinElement::Row => {
                layout.style.direction = if spec.kind == BuiltinElement::Row {
                    FlexDirection::Row
                } else {
                    FlexDirection::Column
                };
                layout.style.gap = match node.named_args.iter().find(|a| a.name == "gap") {
                    Some(arg) => self.number(node, arg, PixelRange::Dimension)?,
                    None => 10.0,
                };
                layout.style.justify_content = JustifyContent::Center;
                layout.style.align_items = match arg_ident(node, "align") {
                    Some("center") => AlignItems::Center,
                    Some("end") => AlignItems::End,
                    Some("stretch") => AlignItems::Stretch,
                    _ => AlignItems::Start,
                };
                let (children, elements) = self.children(&node.children)?;
                layout.children = children;
                RenderContent::Children(elements)
            }
            BuiltinElement::Text | BuiltinElement::Button => {
                let expr = node
                    .positional_args
                    .first()
                    .ok_or_else(|| format!("`{}` requires 1 positional argument", spec.name))?;
                let text = self.component.eval(expr)?.into_arc_str();
                charge_frame_text_bytes(
                    &mut self.text_bytes,
                    spec.name,
                    text.len(),
                    self.text_limit,
                )?;
                let font_size = self
                    .length(node, style.size, PixelRange::FontSize)?
                    .unwrap_or(16.0);
                let weight = match style.weight.unwrap_or(StyleWeight::Regular) {
                    StyleWeight::Bold => FontWeight::Bold,
                    StyleWeight::Medium => FontWeight::Medium,
                    StyleWeight::Regular => FontWeight::Regular,
                };
                layout.intrinsic_size = Some(validate_measured_size(
                    spec.name,
                    (self.measure)(&text, font_size, weight, None),
                )?);
                let button = is_button.then(|| {
                    let id = self.next_button;
                    self.next_button += 1;
                    let action = node
                        .named_args
                        .iter()
                        .find(|a| a.name == "on_click")
                        .map(|a| a.value.clone());
                    (id, action)
                });
                RenderContent::Label {
                    text,
                    font_size,
                    weight,
                    button,
                }
            }
        };
        Ok((
            layout,
            RenderElement {
                tag: spec.name,
                style,
                padding: (px, py),
                content,
            },
        ))
    }

    fn length(
        &mut self,
        node: &ElementNode,
        length: Option<StyleLength>,
        range: PixelRange,
    ) -> Result<Option<f32>, String> {
        match length {
            None => Ok(None),
            Some(StyleLength::Px(px)) => Ok(Some(px)),
            Some(StyleLength::Argument(i)) => {
                let arg = node
                    .named_args
                    .get(i)
                    .ok_or("missing compiled style argument")?;
                self.number(node, arg, range).map(Some)
            }
        }
    }

    fn number(
        &mut self,
        node: &ElementNode,
        arg: &weft_syntax::NamedArg,
        range: PixelRange,
    ) -> Result<f32, String> {
        let value = match self.component.eval(&arg.value)? {
            Value::Int(v) => v as f64,
            Value::Float(v) => v,
            other => {
                return Err(format!(
                    "element `{}` argument `{}` expected number, found `{other}`",
                    node.tag, arg.name
                ))
            }
        };
        checked_f32_value(&node.tag, &arg.name, value, range)
    }
}

fn emit_element(
    elem: RenderElement,
    layout: &LayoutNodeResult,
    hovered_button: Option<usize>,
    pressed_button: Option<usize>,
    display_list: &mut DisplayList,
    hit_buttons: &mut Vec<HitButton>,
) -> Result<(), String> {
    let rect = validate_rect(elem.tag, layout.rect)?;
    let style = elem.style;
    let border = style
        .border
        .map(|b| (b.width, Color::from_rgba8(b.color.0)));
    let bg = elem
        .background(hovered_button, pressed_button)
        .map(|c| Color::from_rgba8(c.0));
    let content_rect = elem.content_rect(rect);
    let radius = style.radius.unwrap_or(0.0);
    match elem.content {
        RenderContent::Children(children) => {
            display_list.paint_box(rect, radius, bg, border);
            for (child, child_layout) in children.into_iter().zip(&layout.children) {
                emit_element(
                    child,
                    child_layout,
                    hovered_button,
                    pressed_button,
                    display_list,
                    hit_buttons,
                )?;
            }
        }
        RenderContent::Label {
            text,
            font_size,
            weight,
            button,
        } => {
            if let Some((index, action)) = button {
                hit_buttons.push(HitButton {
                    index,
                    action,
                    rect,
                });
            }
            display_list.paint_box(rect, radius, bg, border);
            display_list.push(PaintCommand::DrawText {
                rect: content_rect,
                text,
                font_size,
                weight,
                color: style
                    .color
                    .map(|c| Color::from_rgba8(c.0))
                    .unwrap_or(Color::WHITE),
                align: TextAlign::Center,
            });
        }
    }
    Ok(())
}

fn arg_ident<'a>(node: &'a ElementNode, name: &str) -> Option<&'a str> {
    let arg = node.named_args.iter().find(|a| a.name == name)?;
    match &arg.value {
        Expr::Ident(s) => Some(s.as_str()),
        _ => None,
    }
}

/// Top-most (reverse draw order) hit test over committed buttons using half-open `Rect::contains`.
fn hit_test_buttons(buttons: &[HitButton], x: f32, y: f32) -> Option<usize> {
    buttons
        .iter()
        .rev()
        .find(|b| b.rect.contains(x, y))
        .map(|b| b.index)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RenderStepOutcome {
    Continue { needs_redraw: bool },
    ExitWithError,
}

struct FrameSubmission {
    list: DisplayList,
    buttons: Vec<HitButton>,
    replacement: Option<(LiveComponent, Option<usize>)>,
}

/// Headless-testable coordinator ensuring atomic candidate-frame commit (matching the last
/// successfully submitted frame on `FrameStatus::Rendered`, as native `wgpu::Queue::present`
/// does not surface present-time compositor `Outdated`/`Lost` outcomes while the device remains
/// healthy), first-frame error exit, reverse draw-order hit testing, DPI-synchronized pointer
/// coordinates, and occlusion tracking.
struct FrameCoordinator {
    component: LiveComponent,
    entry: Option<std::path::PathBuf>,
    pending: Option<Program>,
    hit_buttons: Vec<HitButton>,
    pointer: PointerState,
    /// Scale factor that was atomically committed alongside `hit_buttons` on the last
    /// `FrameStatus::Rendered` submission.
    committed_scale_factor: f64,
    /// Latest window scale factor observed from any render, pointer, or DPI event.
    window_scale_factor: f64,
    max_frame_text_bytes: usize,
    has_presented_frame: bool,
    occluded: bool,
    exit: AppExit,
}

#[derive(Default)]
pub(super) struct AppExit {
    first_error: Option<String>,
}

impl AppExit {
    pub(super) fn record(&mut self, error: String) {
        self.first_error.get_or_insert(error);
    }

    pub(super) fn finish(self, event_loop: Result<(), impl fmt::Display>) -> Result<(), String> {
        match self.first_error {
            Some(error) => Err(error),
            None => event_loop.map_err(|e| format!("event loop exited with error: {e}")),
        }
    }
}

impl FrameCoordinator {
    fn new(component: LiveComponent) -> Self {
        Self::with_frame_text_budget(component, DEFAULT_MAX_FRAME_TEXT_BYTES)
    }

    fn with_frame_text_budget(component: LiveComponent, max_frame_text_bytes: usize) -> Self {
        Self {
            component,
            entry: None,
            pending: None,
            hit_buttons: Vec::new(),
            pointer: PointerState::default(),
            committed_scale_factor: 1.0,
            window_scale_factor: 1.0,
            max_frame_text_bytes,
            has_presented_frame: false,
            occluded: false,
            exit: AppExit::default(),
        }
    }

    /// True after a DPI scale-factor change is observed until a frame rendered at that scale
    /// factor commits via `FrameStatus::Rendered`. While true, clicks are suspended so pointers
    /// cannot hit a mismatched button relative to the last submitted frame.
    fn is_scale_factor_pending(&self) -> bool {
        self.has_presented_frame
            && (self.window_scale_factor - self.committed_scale_factor).abs() > f64::EPSILON
    }

    /// Unified scale-factor synchronization point called from `render`, `ScaleFactorChanged`,
    /// `CursorMoved`, and `MouseInput` BEFORE any hit-test or frame-eval early return.
    fn sync_window_scale_factor(&mut self, scale_factor: f64) -> bool {
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            return false;
        }
        if !self.has_presented_frame {
            self.committed_scale_factor = scale_factor;
        }
        self.window_scale_factor = scale_factor;
        if self.is_scale_factor_pending() {
            self.pointer.cursor_pos = None;
            let had_hover = self.pointer.hovered_button.take().is_some();
            let had_press = self.pointer.pressed_button.take().is_some();
            return had_hover || had_press;
        }
        false
    }

    fn update_hover(&mut self) -> bool {
        if self.is_scale_factor_pending() {
            return self.pointer.hovered_button.take().is_some();
        }
        let next = self
            .pointer
            .cursor_pos
            .and_then(|(x, y)| hit_test_buttons(&self.hit_buttons, x, y));
        if next != self.pointer.hovered_button {
            self.pointer.hovered_button = next;
            true
        } else {
            false
        }
    }

    fn on_cursor_moved(&mut self, physical_x: f64, physical_y: f64, scale_factor: f64) -> bool {
        let cleared = self.sync_window_scale_factor(scale_factor);
        self.pointer.physical_pos = Some((physical_x, physical_y));
        if self.is_scale_factor_pending() {
            return cleared;
        }
        self.pointer.cursor_pos = Some((
            (physical_x / self.committed_scale_factor) as f32,
            (physical_y / self.committed_scale_factor) as f32,
        ));
        self.update_hover() || cleared
    }

    /// Record a window scale-factor change and suspend hover/press/click interactions until a
    /// frame rendered at `new_scale_factor` commits via `FrameStatus::Rendered`.
    fn on_scale_factor_changed(&mut self, new_scale_factor: f64) -> bool {
        if !new_scale_factor.is_finite() || new_scale_factor <= 0.0 {
            return false;
        }
        let cleared = self.sync_window_scale_factor(new_scale_factor);
        if self.is_scale_factor_pending() {
            return cleared;
        }
        if let Some(pos) = self.pointer.logical_position(self.committed_scale_factor) {
            self.pointer.cursor_pos = Some(pos);
            let mut changed = self.update_hover();
            if self.pointer.pressed_button.is_some()
                && self.pointer.pressed_button != self.pointer.hovered_button
            {
                self.pointer.pressed_button = None;
                changed = true;
            }
            changed
        } else {
            self.pointer.pressed_button.take().is_some()
        }
    }

    fn prepare_candidate_frame<M>(
        &mut self,
        viewport: Size,
        observed_scale_factor: f64,
        mut measure_text: M,
        diag_out: &mut impl Write,
    ) -> Result<FrameSubmission, RenderStepOutcome>
    where
        M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
    {
        // Sync window scale factor BEFORE any early return so a failed/NeedsRedraw candidate
        // frame at a newly observed DPI still suspends stale clicks immediately.
        let _ = self.sync_window_scale_factor(observed_scale_factor);
        if let Some(program) = self.pending.as_ref().filter(|_| self.has_presented_frame) {
            let preserve = self.entry.as_ref() == Some(&program.entry)
                && self.component.decl.name == program.decl.name;
            let candidate = self
                .component
                .migrate(program, preserve)
                .and_then(|mut live| {
                    let frame = prepare_frame(
                        &mut live,
                        viewport,
                        self.max_frame_text_bytes,
                        &mut measure_text,
                    )?;
                    let hover = self
                        .pointer
                        .logical_position(observed_scale_factor)
                        .and_then(|(x, y)| frame.button_at(x, y));
                    let (list, buttons) = frame.paint(hover, None)?;
                    Ok(FrameSubmission {
                        list,
                        buttons,
                        replacement: Some((live, hover)),
                    })
                });
            match candidate {
                Ok(frame) => return Ok(frame),
                Err(err) => {
                    write_diag_safe(diag_out, &format!("reload failed: {err}"));
                    self.pending = None;
                }
            }
        }
        match build_frame_with_text_budget(
            &mut self.component,
            viewport,
            self.pointer.hovered_button,
            self.pointer.pressed_button,
            self.max_frame_text_bytes,
            measure_text,
        ) {
            Ok((list, buttons)) => Ok(FrameSubmission {
                list,
                buttons,
                replacement: None,
            }),
            Err(err) => {
                if !self.has_presented_frame {
                    self.exit
                        .record(format!("initial frame evaluation failed: {err}"));
                    Err(RenderStepOutcome::ExitWithError)
                } else {
                    write_diag_safe(diag_out, &format!("frame evaluation error: {err}"));
                    Err(RenderStepOutcome::Continue {
                        needs_redraw: false,
                    })
                }
            }
        }
    }

    fn finish_present(
        &mut self,
        candidate: FrameSubmission,
        candidate_scale_factor: f64,
        status: Result<FrameStatus, String>,
    ) -> RenderStepOutcome {
        match status {
            Ok(FrameStatus::Rendered) => {
                self.occluded = false;
                self.hit_buttons = candidate.buttons;
                if let Some((component, painted_hover)) = candidate.replacement {
                    self.component = component;
                    self.entry = self.pending.take().map(|program| program.entry);
                    self.pointer.pressed_button = None;
                    self.pointer.hovered_button = painted_hover;
                }
                if candidate_scale_factor.is_finite() && candidate_scale_factor > 0.0 {
                    self.committed_scale_factor = candidate_scale_factor;
                }
                self.has_presented_frame = true;
                if !self.is_scale_factor_pending() {
                    if let Some(pos) = self.pointer.logical_position(self.committed_scale_factor) {
                        self.pointer.cursor_pos = Some(pos);
                    }
                }
                let hover_changed = self.update_hover();
                RenderStepOutcome::Continue {
                    needs_redraw: hover_changed || self.pending.is_some(),
                }
            }
            Ok(FrameStatus::Occluded) => {
                self.occluded = true;
                RenderStepOutcome::Continue {
                    needs_redraw: false,
                }
            }
            Ok(FrameStatus::Skipped) => RenderStepOutcome::Continue {
                needs_redraw: false,
            },
            Ok(FrameStatus::NeedsRedraw) => RenderStepOutcome::Continue { needs_redraw: true },
            Err(err) => {
                self.exit.record(format!("render error: {err}"));
                RenderStepOutcome::ExitWithError
            }
        }
    }

    #[cfg(test)]
    fn render_step<M, P>(
        &mut self,
        viewport: Size,
        measure_text: M,
        present: P,
    ) -> RenderStepOutcome
    where
        M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
        P: FnOnce(&DisplayList) -> Result<FrameStatus, String>,
    {
        let mut sink = Vec::new();
        self.render_step_with_scale_and_diag(
            viewport,
            self.window_scale_factor,
            measure_text,
            present,
            &mut sink,
        )
    }

    #[cfg(test)]
    fn render_step_with_diag<M, P>(
        &mut self,
        viewport: Size,
        measure_text: M,
        present: P,
        diag_out: &mut impl Write,
    ) -> RenderStepOutcome
    where
        M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
        P: FnOnce(&DisplayList) -> Result<FrameStatus, String>,
    {
        self.render_step_with_scale_and_diag(
            viewport,
            self.window_scale_factor,
            measure_text,
            present,
            diag_out,
        )
    }

    #[cfg(test)]
    fn render_step_with_scale_and_diag<M, P>(
        &mut self,
        viewport: Size,
        scale_factor: f64,
        measure_text: M,
        present: P,
        diag_out: &mut impl Write,
    ) -> RenderStepOutcome
    where
        M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
        P: FnOnce(&DisplayList) -> Result<FrameStatus, String>,
    {
        let candidate =
            match self.prepare_candidate_frame(viewport, scale_factor, measure_text, diag_out) {
                Ok(built) => built,
                Err(outcome) => return outcome,
            };
        let status = present(&candidate.list);
        self.finish_present(candidate, scale_factor, status)
    }

    fn on_mouse_pressed_at_scale(&mut self, scale_factor: f64) {
        let _ = self.sync_window_scale_factor(scale_factor);
        if self.is_scale_factor_pending() {
            self.pointer.pressed_button = None;
            return;
        }
        self.pointer.pressed_button = self.pointer.hovered_button;
    }

    #[cfg(test)]
    fn on_mouse_pressed(&mut self) {
        self.on_mouse_pressed_at_scale(self.window_scale_factor);
    }

    fn on_mouse_released_at_scale(&mut self, scale_factor: f64, diag_out: &mut impl Write) -> bool {
        let _ = self.sync_window_scale_factor(scale_factor);
        let clicked = self.pointer.pressed_button.take();
        if self.is_scale_factor_pending() {
            return true;
        }
        if let Some(idx) = clicked {
            if self.pointer.hovered_button == Some(idx) {
                if let Some(action) = self
                    .hit_buttons
                    .iter()
                    .find(|b| b.index == idx)
                    .and_then(|b| b.action.clone())
                {
                    if let Err(err) = self.component.run_action(&action) {
                        write_diag_safe(diag_out, &format!("action error: {err}"));
                        return false;
                    }
                }
            }
        }
        true
    }

    #[cfg(test)]
    fn on_mouse_released(&mut self, diag_out: &mut impl Write) -> bool {
        self.on_mouse_released_at_scale(self.window_scale_factor, diag_out)
    }

    fn on_occlusion_changed(&mut self, now_occluded: bool) -> bool {
        let should_redraw = should_redraw_after_occlusion(self.occluded, now_occluded);
        self.occluded = now_occluded;
        should_redraw
    }
}

/// Host seam shared directly by production `WeftApp::render` and headless redraw tests.
trait RedrawHost {
    fn take_reload(&mut self) -> Option<Revision> {
        None
    }

    fn poll_device_health(&mut self) -> Result<bool, String>;
    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size;
    fn present_frame(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f64,
    ) -> Result<FrameStatus, String>;
}

/// Production redraw entry sequence shared directly by `WeftApp::render` and headless tests:
/// 1. Synchronize window DPI scale factor FIRST (immediately clearing stale hover/press if DPI
///    changed, before device-recovery or zero-size early returns).
/// 2. Poll asynchronous GPU device health (even when minimized / 0x0).
/// 3. Return early on 0x0 physical dimensions (after DPI sync and device health check).
/// 4. Evaluate candidate frame, present via renderer, and atomically commit hit targets + DPI.
fn drive_window_redraw(
    coordinator: &mut FrameCoordinator,
    scale_factor: f64,
    phys_width: u32,
    phys_height: u32,
    host: &mut impl RedrawHost,
    diag_out: &mut impl Write,
) -> (RenderStepOutcome, bool) {
    let cursor_dirty = coordinator.sync_window_scale_factor(scale_factor);

    match host.poll_device_health() {
        Ok(true) => {
            return (
                RenderStepOutcome::Continue { needs_redraw: true },
                cursor_dirty,
            );
        }
        Ok(false) => {}
        Err(err) => {
            coordinator.exit.record(err);
            return (RenderStepOutcome::ExitWithError, cursor_dirty);
        }
    }

    if phys_width == 0 || phys_height == 0 {
        return (
            RenderStepOutcome::Continue {
                needs_redraw: false,
            },
            cursor_dirty,
        );
    }

    let viewport = Size {
        width: (f64::from(phys_width) / scale_factor) as f32,
        height: (f64::from(phys_height) / scale_factor) as f32,
    };

    let candidate = match coordinator.prepare_candidate_frame(
        viewport,
        scale_factor,
        |text, size, weight, width| host.measure_text(text, size, weight, width),
        diag_out,
    ) {
        Ok(built) => built,
        Err(outcome) => return (outcome, true),
    };

    // A newer result published during layout supersedes this candidate. Once handed to the
    // presenter a submission is in flight; later edits are handled by the next redraw.
    if candidate.replacement.is_some() {
        if let Some(latest) = host.take_reload() {
            coordinator.accept_reload(latest, diag_out);
            return (RenderStepOutcome::Continue { needs_redraw: true }, true);
        }
    }
    let status = host.present_frame(&candidate.list, scale_factor);
    let outcome = coordinator.finish_present(candidate, scale_factor, status);
    (outcome, true)
}

struct GpuRedrawHost<'a> {
    watcher: Option<&'a Watcher>,
    renderer: &'a mut Option<GpuWindowRenderer>,
    text_engine: &'a mut Option<TextEngine>,
    background: Color,
}

impl RedrawHost for GpuRedrawHost<'_> {
    fn take_reload(&mut self) -> Option<Revision> {
        self.watcher.and_then(Watcher::take)
    }

    fn poll_device_health(&mut self) -> Result<bool, String> {
        match self.renderer.as_mut() {
            Some(r) => r.poll_device_health(),
            None => Ok(false),
        }
    }

    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size {
        match self.text_engine.as_mut() {
            Some(te) => te.measure(text, font_size, weight, max_width),
            None => Size {
                width: 0.0,
                height: 0.0,
            },
        }
    }

    fn present_frame(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f64,
    ) -> Result<FrameStatus, String> {
        match (self.renderer.as_mut(), self.text_engine.as_mut()) {
            (Some(r), Some(te)) => r.render_frame(display_list, te, self.background, scale_factor),
            (None, _) => Err("GPU renderer not initialized".to_string()),
            (_, None) => Err("text engine not initialized".to_string()),
        }
    }
}

struct WeftApp {
    coordinator: FrameCoordinator,
    watcher: Option<Watcher>,
    proxy: EventLoopProxy<AppEvent>,
    window: Option<Arc<Window>>,
    renderer: Option<GpuWindowRenderer>,
    text_engine: Option<TextEngine>,
}

impl WeftApp {
    fn new(
        coordinator: FrameCoordinator,
        proxy: EventLoopProxy<AppEvent>,
        watch: Option<ProjectWatch>,
    ) -> Result<Self, String> {
        let source_proxy = proxy.clone();
        let watcher = watch
            .map(|watch| {
                watch.start(move || source_proxy.send_event(AppEvent::SourceChanged).is_ok())
            })
            .transpose()
            .map_err(|err| format!("failed to start file watcher: {err}"))?;
        Ok(Self {
            coordinator,
            watcher,
            proxy,
            window: None,
            renderer: None,
            text_engine: None,
        })
    }

    fn receive_reload(&mut self) -> bool {
        if let Some(revision) = self.watcher.as_ref().and_then(Watcher::take) {
            self.coordinator
                .accept_reload(revision, &mut io::stderr().lock());
            return true;
        }
        false
    }

    fn sync_cursor(&self) {
        if let Some(window) = self.window.as_ref() {
            window.set_cursor(if self.coordinator.pointer.hovered_button.is_some() {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            });
        }
    }

    fn handle_device_health(&mut self, event_loop: &ActiveEventLoop) -> bool {
        if let Some(renderer) = self.renderer.as_mut() {
            match renderer.poll_device_health() {
                Ok(true) => {
                    if let Some(window) = self.window.as_ref() {
                        window.request_redraw();
                    }
                    return true;
                }
                Ok(false) => {}
                Err(err) => {
                    self.coordinator.exit.record(err);
                    event_loop.exit();
                    return true;
                }
            }
        }
        false
    }

    fn render(&mut self, event_loop: &ActiveEventLoop) {
        self.receive_reload();
        let Some(window) = self.window.as_ref().map(Arc::clone) else {
            let _ = self.handle_device_health(event_loop);
            return;
        };
        let scale_factor = window.scale_factor();
        let phys = window.inner_size();
        let bg = Color::from_rgb8(24, 24, 24);

        let mut host = GpuRedrawHost {
            watcher: self.watcher.as_ref(),
            renderer: &mut self.renderer,
            text_engine: &mut self.text_engine,
            background: bg,
        };
        let prior_decl = self
            .coordinator
            .pending
            .as_ref()
            .map(|_| Arc::clone(&self.coordinator.component.decl));
        let mut stderr = io::stderr().lock();
        let (outcome, sync_cursor) = drive_window_redraw(
            &mut self.coordinator,
            scale_factor,
            phys.width,
            phys.height,
            &mut host,
            &mut stderr,
        );
        drop(stderr);
        if prior_decl.is_some_and(|decl| decl.name != self.coordinator.component.decl.name) {
            window.set_title(&format!("Weft — {}", self.coordinator.component.decl.name));
        }

        match outcome {
            RenderStepOutcome::Continue { needs_redraw } => {
                if sync_cursor {
                    self.sync_cursor();
                }
                if needs_redraw {
                    window.request_redraw();
                }
            }
            RenderStepOutcome::ExitWithError => {
                event_loop.exit();
            }
        }
    }

    fn clear_pointer_state(&mut self) {
        let changed = self.coordinator.pointer.clear();
        if let Some(window) = self.window.as_ref() {
            window.set_cursor(CursorIcon::Default);
            if changed {
                window.request_redraw();
            }
        }
    }
}

impl ApplicationHandler<AppEvent> for WeftApp {
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::SourceChanged => {
                if self.receive_reload() {
                    if let Some(window) = &self.window {
                        window.request_redraw();
                    }
                }
            }
            AppEvent::DeviceHealthChanged => {
                let _ = self.handle_device_health(event_loop);
            }
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let title = format!("Weft — {}", self.coordinator.component.decl.name);
        let wake_proxy = self.proxy.clone();
        let display_handle = event_loop.owned_display_handle();
        let startup = run_guarded_startup_sequence(
            || Ok::<_, String>(TextEngine::new()),
            || {
                let mut attrs = WindowAttributes::default().with_title(title);
                if is_current_env_x11() {
                    let monitor_sf = event_loop
                        .primary_monitor()
                        .or_else(|| event_loop.available_monitors().next())
                        .map_or(1.0, |m| m.scale_factor());
                    let (phys_w, phys_h) = validate_x11_physical_window_size(
                        INITIAL_WINDOW_LOGICAL_WIDTH,
                        INITIAL_WINDOW_LOGICAL_HEIGHT,
                        monitor_sf,
                    )?;
                    attrs = attrs
                        .with_inner_size(PhysicalSize::new(u32::from(phys_w), u32::from(phys_h)));
                } else {
                    attrs = attrs.with_inner_size(LogicalSize::new(
                        INITIAL_WINDOW_LOGICAL_WIDTH,
                        INITIAL_WINDOW_LOGICAL_HEIGHT,
                    ));
                }
                event_loop
                    .create_window(attrs)
                    .map(Arc::new)
                    .map_err(|err| err.to_string())
            },
            |window: &Arc<Window>| {
                GpuWindowRenderer::new_with_display_and_wakeup(
                    Arc::clone(window),
                    display_handle,
                    Arc::new(move || {
                        let _ = wake_proxy.send_event(AppEvent::DeviceHealthChanged);
                    }),
                )
            },
        );

        let (text_engine, window, renderer) = match startup {
            Ok(triple) => triple,
            Err(err) => {
                self.coordinator.exit.record(err);
                event_loop.exit();
                return;
            }
        };

        if std::env::var_os("WEFT_LOG_GPU_INFO").is_some() {
            let mut stdout = io::stdout().lock();
            write_diag_safe(
                &mut stdout,
                &format!(
                    "weft gpu: os={} arch={} adapter={}",
                    std::env::consts::OS,
                    std::env::consts::ARCH,
                    renderer.adapter_summary()
                ),
            );
        }

        let initial_sf = window.scale_factor();
        self.coordinator.committed_scale_factor = initial_sf;
        self.coordinator.window_scale_factor = initial_sf;
        window.request_redraw();
        self.text_engine = Some(text_engine);
        self.window = Some(window);
        self.renderer = Some(renderer);
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                if let Some(renderer) = self.renderer.as_mut() {
                    match renderer.resize(size.width, size.height) {
                        Ok(FrameStatus::NeedsRedraw) => {
                            if let Some(window) = self.window.as_ref() {
                                window.request_redraw();
                            }
                        }
                        Ok(
                            FrameStatus::Skipped | FrameStatus::Rendered | FrameStatus::Occluded,
                        ) => {}
                        Err(err) => {
                            self.coordinator.exit.record(format!("resize error: {err}"));
                            event_loop.exit();
                        }
                    }
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if self.coordinator.on_scale_factor_changed(scale_factor) {
                    self.sync_cursor();
                }
                if let Some(window) = self.window.as_ref() {
                    window.request_redraw();
                }
            }
            WindowEvent::Occluded(occluded) => {
                if self.coordinator.on_occlusion_changed(occluded) {
                    if let Some(window) = self.window.as_ref() {
                        window.request_redraw();
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(sf) = self.window.as_ref().map(|w| w.scale_factor()) {
                    if self.coordinator.on_cursor_moved(position.x, position.y, sf) {
                        self.sync_cursor();
                        if let Some(window) = self.window.as_ref() {
                            window.request_redraw();
                        }
                    }
                }
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::Focused(false) => {
                self.clear_pointer_state();
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                let sf = self
                    .window
                    .as_ref()
                    .map_or(self.coordinator.window_scale_factor, |w| w.scale_factor());
                match state {
                    ElementState::Pressed => {
                        self.coordinator.on_mouse_pressed_at_scale(sf);
                        self.sync_cursor();
                        if let Some(window) = self.window.as_ref() {
                            window.request_redraw();
                        }
                    }
                    ElementState::Released => {
                        let mut stderr = io::stderr().lock();
                        let _ = self.coordinator.on_mouse_released_at_scale(sf, &mut stderr);
                        drop(stderr);
                        self.sync_cursor();
                        if let Some(window) = self.window.as_ref() {
                            window.request_redraw();
                        }
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed
                    && event.logical_key == Key::Named(NamedKey::Escape)
                {
                    event_loop.exit();
                }
            }
            WindowEvent::RedrawRequested => {
                self.render(event_loop);
            }
            _ => {}
        }
    }
}

/// Determine whether `winit` will select its X11 backend on the current environment, mirroring
/// `winit 0.30.13`'s `platform_impl/linux/mod.rs` selection order (Wayland takes precedence when
/// `WAYLAND_DISPLAY` or `WAYLAND_SOCKET` is non-empty; X11 is only selected on X11-capable Unix
/// targets when `DISPLAY` is non-empty).
fn will_use_x11_backend(
    is_unix_x11_target: bool,
    wayland_display: Option<&str>,
    wayland_socket: Option<&str>,
    x11_display: Option<&str>,
) -> bool {
    if !is_unix_x11_target {
        return false;
    }
    let has_wayland = wayland_display.is_some_and(|v| !v.is_empty())
        || wayland_socket.is_some_and(|v| !v.is_empty());
    let has_x11 = x11_display.is_some_and(|v| !v.is_empty());
    !has_wayland && has_x11
}

fn is_current_env_x11() -> bool {
    let is_unix_x11_target = cfg!(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
    ));
    will_use_x11_backend(
        is_unix_x11_target,
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
        std::env::var("WAYLAND_SOCKET").ok().as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
    )
}

/// Validate that scaling a logical window size by `scale_factor` stays within X11's 16-bit
/// physical pixel protocol bounds (`1..=u16::MAX`), preventing `winit`'s X11 `create_window`
/// from panicking on `dimensions.try_into().unwrap()`.
fn validate_x11_physical_window_size(
    logical_width: f64,
    logical_height: f64,
    scale_factor: f64,
) -> Result<(u16, u16), String> {
    if !scale_factor.is_sign_positive() || !scale_factor.is_normal() {
        return Err(format!(
            "invalid X11 scale factor `{scale_factor}`: expected a positive normal float"
        ));
    }
    let phys_w = (logical_width * scale_factor).round();
    let phys_h = (logical_height * scale_factor).round();
    let max_u16 = f64::from(u16::MAX);
    if !phys_w.is_finite()
        || !phys_h.is_finite()
        || phys_w < 1.0
        || phys_h < 1.0
        || phys_w > max_u16
        || phys_h > max_u16
    {
        return Err(format!(
            "initial window size ({logical_width}x{logical_height}) at X11 scale factor `{scale_factor}` produces physical dimensions outside X11 16-bit bounds (1..={})",
            u16::MAX
        ));
    }
    Ok((phys_w as u16, phys_h as u16))
}

/// Validate an optional `WINIT_X11_SCALE_FACTOR` environment value using the exact rules
/// enforced by `winit`'s X11 RandR monitor initialization (`randr.rs`) plus X11's 16-bit
/// physical window bounds (`1..=u16::MAX`), converting invalid or out-of-range values into
/// a clean CLI error instead of letting `winit` panic during window startup.
fn validate_winit_x11_scale_factor(raw: Option<&str>) -> Result<(), String> {
    let Some(val) = raw else {
        return Ok(());
    };
    if val.is_empty() || val.to_lowercase() == "randr" {
        return Ok(());
    }
    if let Ok(dpi) = val.parse::<f64>() {
        if dpi.is_sign_positive() && dpi.is_normal() {
            validate_x11_physical_window_size(
                INITIAL_WINDOW_LOGICAL_WIDTH,
                INITIAL_WINDOW_LOGICAL_HEIGHT,
                dpi,
            )
            .map_err(|e| format!("invalid WINIT_X11_SCALE_FACTOR=`{val}`: {e}"))?;
            return Ok(());
        }
    }
    Err(format!(
        "invalid WINIT_X11_SCALE_FACTOR=`{val}`: expected a positive normal float or `randr`"
    ))
}

fn validate_startup_display_env(
    is_unix_x11_target: bool,
    wayland_display: Option<&str>,
    wayland_socket: Option<&str>,
    x11_display: Option<&str>,
    x11_scale_factor: Option<&str>,
) -> Result<(), String> {
    if !will_use_x11_backend(
        is_unix_x11_target,
        wayland_display,
        wayland_socket,
        x11_display,
    ) {
        return Ok(());
    }
    validate_winit_x11_scale_factor(x11_scale_factor)
}

/// Safely drop a partially constructed startup resource inside the suppressed panic boundary so
/// a secondary drop panic never replaces the primary startup error or prints default panic output.
fn drop_startup_resource_guarded<T>(resource: T) {
    let _ = run_with_suppressed_panic_hook("cleanup after startup failure", move || {
        drop(resource);
        Ok::<(), String>(())
    });
}

/// Production startup sequence pairing guarded font/text-engine initialization, guarded window
/// creation, and guarded GPU initialization. If any later stage fails or unwinds, all
/// already-constructed partial resources are dropped exactly once inside their own guarded
/// cleanup boundaries while preserving the primary startup error string.
pub(crate) fn run_guarded_startup_sequence<T, W, G, FText, FWin, FGpu>(
    init_text: FText,
    create_window: FWin,
    init_gpu: FGpu,
) -> Result<(T, W, G), String>
where
    FText: FnOnce() -> Result<T, String>,
    FWin: FnOnce() -> Result<W, String>,
    FGpu: FnOnce(&W) -> Result<G, String>,
{
    let text_engine =
        run_with_suppressed_panic_hook("failed to initialize text engine", init_text)?;
    let window =
        match run_with_suppressed_panic_hook("failed to create native window", create_window) {
            Ok(w) => w,
            Err(err) => {
                drop_startup_resource_guarded(text_engine);
                return Err(err);
            }
        };
    let gpu = match run_with_suppressed_panic_hook("failed to initialize GPU renderer", || {
        init_gpu(&window)
    }) {
        Ok(g) => g,
        Err(err) => {
            drop_startup_resource_guarded(window);
            drop_startup_resource_guarded(text_engine);
            return Err(err);
        }
    };
    Ok((text_engine, window, gpu))
}

pub fn run_component(decl: ComponentDecl, compiled: &CompiledComponent) -> Result<(), String> {
    run_window(
        || LiveComponent::new(decl, compiled).map(FrameCoordinator::new),
        None,
    )
}

pub(crate) fn run_dev(program: Program, watch: ProjectWatch) -> Result<(), String> {
    run_window(|| FrameCoordinator::from_program(program), Some(watch))
}

fn run_window(
    initialize: impl FnOnce() -> Result<FrameCoordinator, String>,
    watch: Option<ProjectWatch>,
) -> Result<(), String> {
    let is_unix_x11_target = cfg!(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
    ));
    validate_startup_display_env(
        is_unix_x11_target,
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
        std::env::var("WAYLAND_SOCKET").ok().as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
        std::env::var("WINIT_X11_SCALE_FACTOR").ok().as_deref(),
    )?;
    let coordinator = initialize()?;
    let event_loop = run_with_suppressed_panic_hook("failed to create event loop", || {
        EventLoop::<AppEvent>::with_user_event().build()
    })?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let mut app = WeftApp::new(coordinator, proxy, watch)?;
    let result = event_loop.run_app(&mut app);
    app.coordinator.exit.finish(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use weft_compiler::{analyze_source, BUILTIN_ELEMENTS};

    fn dummy_measure(text: &str, size: f32, _: FontWeight, _: Option<f32>) -> Size {
        Size {
            width: text.len() as f32 * size * 0.55,
            height: size * 1.25,
        }
    }

    #[test]
    fn live_component_updates_state_and_derived_reactively() {
        let src = r#"
            component Counter {
                state count: int = 0
                state step: int = 3
                derived doubled: int = count * 2

                view {
                    Column {
                        Text("Count: {count}, x2={doubled}")
                        Button("+3", on_click: { count = count + step })
                    }
                }
            }
        "#;

        let analysis = analyze_source(src);
        assert!(
            analysis.diagnostics.is_empty(),
            "{:?}",
            analysis.diagnostics
        );
        let mut live = LiveComponent::new(
            analysis.document.components[0].clone(),
            &analysis.module.components[0],
        )
        .unwrap();

        assert_eq!(live.eval(&Expr::Ident("count".into())), Ok(Value::Int(0)));
        assert_eq!(live.eval(&Expr::Ident("doubled".into())), Ok(Value::Int(0)));

        let btn = &live.decl.view[0].children[1];
        let action = btn.named_args[0].value.clone();
        live.run_action(&action).unwrap();

        assert_eq!(live.eval(&Expr::Ident("count".into())), Ok(Value::Int(3)));
        assert_eq!(live.eval(&Expr::Ident("doubled".into())), Ok(Value::Int(6)));
        assert_eq!(
            live.eval(&Expr::String("Count: {count}, x2={doubled}".into())),
            Ok(Value::String("Count: 3, x2=6".into()))
        );
    }

    #[test]
    fn derived_memos_capture_only_actual_dependencies_in_topo_order() {
        // 1. Constant derived fields capture ZERO handles
        let const_src = r#"
            component Consts {
                state unused: int = 1
                derived a = 10
                derived b = 20
                derived c = "hello"
                view { Text("{a} {b} {c}") }
            }
        "#;
        let c_analysis = analyze_source(const_src);
        assert!(c_analysis.diagnostics.is_empty());
        let c_live = LiveComponent::new(
            c_analysis.document.components[0].clone(),
            &c_analysis.module.components[0],
        )
        .unwrap();
        assert_eq!(c_live.memo_capture_count, 0);

        // 2. Reverse-declared chain + shared upstream + string interpolation captures exact edges
        let chain_src = r#"
            component ReverseChain {
                derived msg = "sum={total}"
                derived total = doubled + base
                derived doubled = base * 2
                state base: int = 5
                state unrelated: int = 99
                view { Text(msg) }
            }
        "#;
        let ch_analysis = analyze_source(chain_src);
        assert!(ch_analysis.diagnostics.is_empty());
        let mut ch_live = LiveComponent::new(
            ch_analysis.document.components[0].clone(),
            &ch_analysis.module.components[0],
        )
        .unwrap();
        // Edges: doubled->{base} (1), total->{doubled, base} (2), msg->{total} (1) => 4 total
        assert_eq!(ch_live.memo_capture_count, 4);
        assert_eq!(
            ch_live.eval(&Expr::Ident("msg".into())),
            Ok(Value::String("sum=15".into()))
        );
    }

    #[test]
    fn coerces_int_initializer_to_declared_float_for_accurate_division() {
        let src = r#"
            component FloatMath {
                state f: float = 1
                derived half: float = f / 2
                view {
                    Text("{half}")
                }
            }
        "#;
        let analysis = analyze_source(src);
        assert!(
            analysis.diagnostics.is_empty(),
            "{:?}",
            analysis.diagnostics
        );
        let mut live = LiveComponent::new(
            analysis.document.components[0].clone(),
            &analysis.module.components[0],
        )
        .unwrap();
        assert_eq!(live.eval(&Expr::Ident("f".into())), Ok(Value::Float(1.0)));
        assert_eq!(
            live.eval(&Expr::Ident("half".into())),
            Ok(Value::Float(0.5))
        );
    }

    #[test]
    fn coerces_int_assignment_to_inferred_float_state() {
        let src = r#"
            component InferredFloat {
                state f = 1.0
                derived half = f / 2
                view {
                    Column {
                        Text("{half}")
                        Button("SetOne", on_click: { f = 1 })
                    }
                }
            }
        "#;
        let analysis = analyze_source(src);
        assert!(
            analysis.diagnostics.is_empty(),
            "{:?}",
            analysis.diagnostics
        );
        let mut live = LiveComponent::new(
            analysis.document.components[0].clone(),
            &analysis.module.components[0],
        )
        .unwrap();
        assert_eq!(
            live.eval(&Expr::Ident("half".into())),
            Ok(Value::Float(0.5))
        );

        let action = live.decl.view[0].children[1].named_args[0].value.clone();
        live.run_action(&action).unwrap();
        assert_eq!(live.eval(&Expr::Ident("f".into())), Ok(Value::Float(1.0)));
        assert_eq!(
            live.eval(&Expr::Ident("half".into())),
            Ok(Value::Float(0.5))
        );
    }

    #[test]
    fn propagates_init_and_derived_division_by_zero_without_stale_values() {
        let src_init = r#"
            component BadInit {
                state z: int = 0
                state n: int = 1 / z
                view {
                    Text("{n}")
                }
            }
        "#;
        let analysis = analyze_source(src_init);
        assert!(LiveComponent::new(
            analysis.document.components[0].clone(),
            &analysis.module.components[0],
        )
        .is_err());

        let src_dynamic = r#"
            component DynamicDiv {
                state z: int = 2
                derived q: int = 10 / z
                view {
                    Column {
                        Text("{q}")
                        Button("Zero", on_click: { z = 0 })
                    }
                }
            }
        "#;
        let analysis = analyze_source(src_dynamic);
        assert!(
            analysis.diagnostics.is_empty(),
            "{:?}",
            analysis.diagnostics
        );
        let mut live = LiveComponent::new(
            analysis.document.components[0].clone(),
            &analysis.module.components[0],
        )
        .unwrap();
        assert_eq!(live.eval(&Expr::Ident("q".into())), Ok(Value::Int(5)));

        let action = live.decl.view[0].children[1].named_args[0].value.clone();
        live.run_action(&action).unwrap();
        assert!(live.eval(&Expr::Ident("q".into())).is_err());
        assert!(build_frame(
            &mut live,
            Size {
                width: 400.0,
                height: 300.0
            },
            None,
            None,
            dummy_measure,
        )
        .is_err());
    }

    #[test]
    fn validates_geometry_bounds_and_blocks_invalid_font_sizes_before_measure() {
        let measure_called = Cell::new(false);
        let vp = Size {
            width: 400.0,
            height: 300.0,
        };

        // 1. Finite f64 exceeding f32::MAX (and MAX_FONT_SIZE) is rejected before measure_text
        let huge_src = r#"
            component Huge {
                state s: float = 10000000000000000000000000000000000000000.0
                view { Text("hi", size: s) }
            }
        "#;
        let h_an = analyze_source(huge_src);
        assert!(h_an.diagnostics.is_empty(), "{:?}", h_an.diagnostics);
        let mut h_live = LiveComponent::new(
            h_an.document.components[0].clone(),
            &h_an.module.components[0],
        )
        .unwrap();
        let err = build_frame(&mut h_live, vp, None, None, |_, _, _, _| {
            measure_called.set(true);
            Size {
                width: 10.0,
                height: 10.0,
            }
        })
        .unwrap_err();
        assert!(err.contains("Text") && err.contains("size"), "{err}");
        assert!(
            !measure_called.get(),
            "measure_text must not be called with invalid font_size"
        );

        // 2. Zero font size rejected, zero gap/padding allowed, negative width rejected
        let zero_size_src = r#"
            component ZeroFont {
                state s: float = 0.0
                view { Text("hi", size: s) }
            }
        "#;
        let zs = analyze_source(zero_size_src);
        let mut zs_live =
            LiveComponent::new(zs.document.components[0].clone(), &zs.module.components[0])
                .unwrap();
        assert!(build_frame(&mut zs_live, vp, None, None, dummy_measure).is_err());

        let neg_width_src = r#"
            component NegW {
                state w: int = 0 - 10
                view { Column(width: w, gap: 0, padding: 0) { Text("ok") } }
            }
        "#;
        let nw = analyze_source(neg_width_src);
        let mut nw_live =
            LiveComponent::new(nw.document.components[0].clone(), &nw.module.components[0])
                .unwrap();
        let nw_err = build_frame(&mut nw_live, vp, None, None, dummy_measure).unwrap_err();
        assert!(nw_err.contains("Column") && nw_err.contains("width"));

        // 3. Dynamic click turning valid font size out of range fails frame build without calling measure_text
        let dyn_src = r#"
            component DynSize {
                state sz: float = 16.0
                view {
                    Column(gap: 0, padding: 0) {
                        Text("ok", size: sz)
                        Button("Boom", on_click: { sz = 50000.0 })
                    }
                }
            }
        "#;
        let da = analyze_source(dyn_src);
        let mut dl =
            LiveComponent::new(da.document.components[0].clone(), &da.module.components[0])
                .unwrap();
        let (_, btns) = build_frame(&mut dl, vp, None, None, dummy_measure).unwrap();
        dl.run_action(btns[0].action.as_ref().unwrap()).unwrap();
        measure_called.set(false);
        assert!(build_frame(&mut dl, vp, None, None, |_, _, _, _| {
            measure_called.set(true);
            Size {
                width: 10.0,
                height: 10.0,
            }
        })
        .is_err());
        assert!(!measure_called.get());

        // 4. Overflow in measured size + padding rejected
        let ok_src = "component Ok { view { Text(\"hi\") } }";
        let oa = analyze_source(ok_src);
        let mut ol =
            LiveComponent::new(oa.document.components[0].clone(), &oa.module.components[0])
                .unwrap();
        assert!(build_frame(&mut ol, vp, None, None, |_, _, _, _| Size {
            width: f32::MAX,
            height: 20.0
        })
        .is_err());
    }

    #[test]
    fn coordinator_handles_first_frame_failure_atomic_commit_and_hit_order() {
        let vp = Size {
            width: 500.0,
            height: 300.0,
        };

        // 1. First-frame runtime failure exits with error
        let div0_src = r#"
            component FirstFail {
                state z: int = 0
                view { Text(1 / z) }
            }
        "#;
        let f_an = analyze_source(div0_src);
        assert!(f_an.diagnostics.is_empty());
        let f_live = LiveComponent::new(
            f_an.document.components[0].clone(),
            &f_an.module.components[0],
        )
        .unwrap();
        let mut coord_fail = FrameCoordinator::new(f_live);
        let outcome = coord_fail.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered));
        assert_eq!(outcome, RenderStepOutcome::ExitWithError);
        assert!(coord_fail.exit.first_error.is_some());

        // 2. Atomic commit: Skipped frame preserves previous committed hit geometry;
        //    retry returning Rendered commits the updated geometry.
        let move_src = r#"
            component MoveBtn {
                state gap_sz: int = 0
                state clicks: int = 0
                view {
                    Column(gap: gap_sz) {
                        Text("Header")
                        Button("Tap", on_click: { clicks = clicks + 1, gap_sz = 80 })
                    }
                }
            }
        "#;
        let m_an = analyze_source(move_src);
        assert!(m_an.diagnostics.is_empty());
        let m_live = LiveComponent::new(
            m_an.document.components[0].clone(),
            &m_an.module.components[0],
        )
        .unwrap();
        let mut coord = FrameCoordinator::new(m_live);
        assert_eq!(
            coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
        let initial_rect = coord.hit_buttons[0].rect;

        // Click the button to move layout (`gap_sz = 80`)
        coord.on_cursor_moved(
            f64::from(initial_rect.x + 10.0),
            f64::from(initial_rect.y + 10.0),
            1.0,
        );
        coord.on_mouse_pressed();
        assert!(coord.on_mouse_released(&mut Vec::new()));
        assert_eq!(
            coord.component.eval(&Expr::Ident("clicks".into())),
            Ok(Value::Int(1))
        );

        // Next present returns Skipped -> committed hit_buttons MUST stay at initial_rect
        assert_eq!(
            coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Skipped)),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
        assert_eq!(coord.hit_buttons[0].rect, initial_rect);

        // Retry returns Rendered -> committed hit_buttons updates atomically
        assert!(matches!(
            coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
            RenderStepOutcome::Continue { .. }
        ));
        assert_ne!(coord.hit_buttons[0].rect, initial_rect);

        // 3. Reverse draw-order hit test for overlapping buttons + shared-edge + zero-area
        let buttons = vec![
            HitButton {
                index: 0,
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 40.0,
                },
                action: None,
            },
            HitButton {
                index: 1,
                rect: Rect {
                    x: 50.0,
                    y: 0.0,
                    width: 100.0,
                    height: 40.0,
                },
                action: None,
            },
            HitButton {
                index: 2,
                rect: Rect {
                    x: 150.0,
                    y: 0.0,
                    width: 100.0,
                    height: 40.0,
                },
                action: None,
            },
            HitButton {
                index: 3,
                rect: Rect {
                    x: 75.0,
                    y: 10.0,
                    width: 0.0,
                    height: 20.0,
                },
                action: None,
            },
        ];
        // Overlap region (75, 20): picks top-most non-zero button 1 (not 0, not zero-area 3)
        assert_eq!(hit_test_buttons(&buttons, 75.0, 20.0), Some(1));
        // Shared edge x = 150.0 between button 1 [50, 150) and button 2 [150, 250): picks 2
        assert_eq!(hit_test_buttons(&buttons, 150.0, 20.0), Some(2));
    }

    #[test]
    fn pointer_state_clear_resets_both_hover_and_pressed() {
        let mut pointer = PointerState {
            physical_pos: Some((100.0, 100.0)),
            cursor_pos: Some((100.0, 100.0)),
            hovered_button: Some(1),
            pressed_button: Some(1),
        };
        assert!(pointer.clear());
        assert_eq!(pointer.physical_pos, None);
        assert_eq!(pointer.cursor_pos, None);
        assert_eq!(pointer.hovered_button, None);
        assert_eq!(pointer.pressed_button, None);
    }

    #[test]
    fn headless_frame_builder_supports_every_registered_builtin_element() {
        let vp = Size {
            width: 560.0,
            height: 380.0,
        };
        for spec in BUILTIN_ELEMENTS {
            let body = match spec.kind {
                BuiltinElement::Column | BuiltinElement::Row => format!(
                    r#"{0} {{}} {0} {{ Text("child") }} {0}.width(8).height(4).bg(#12345600) {{}}"#,
                    spec.name
                ),
                BuiltinElement::Text => r#"Text("plain") Text("large", size: 36)"#.to_owned(),
                BuiltinElement::Button => r#"Button("+1") Button("Reset")"#.to_owned(),
            };
            let src = format!("component Sample {{ view {{ {body} }} }}");
            let analysis = analyze_source(&src);
            assert!(
                analysis.diagnostics.is_empty(),
                "builtin `{}` failed check: {:?}",
                spec.name,
                analysis.diagnostics
            );
            let mut live = LiveComponent::new(
                analysis.document.components[0].clone(),
                &analysis.module.components[0],
            )
            .unwrap();
            let (dl, hits) = build_frame(&mut live, vp, None, None, dummy_measure)
                .unwrap_or_else(|e| panic!("builtin `{}` failed build_frame: {e}", spec.name));
            match spec.kind {
                BuiltinElement::Column | BuiltinElement::Row => {
                    assert!(hits.is_empty());
                    assert!(matches!(dl.commands(), [
                        PaintCommand::DrawText { text, .. },
                        PaintCommand::FillRoundedRect { rect, radius: 0.0, color },
                    ] if text.as_ref() == "child" && (rect.width, rect.height) == (8.0, 4.0)
                        && *color == Color::from_rgba8([0x12, 0x34, 0x56, 0])));
                }
                BuiltinElement::Text => {
                    assert!(hits.is_empty());
                    assert_eq!(dl.commands().len(), 2);
                    for (cmd, (label, size)) in
                        dl.commands().iter().zip([("plain", 16.0), ("large", 36.0)])
                    {
                        assert!(matches!(cmd, PaintCommand::DrawText {
                            text, color, font_size, weight: FontWeight::Regular, ..
                        } if text.as_ref() == label && *font_size == size && *color == Color::WHITE));
                    }
                }
                BuiltinElement::Button => {
                    assert_eq!(hits.len(), 2);
                    assert_eq!(dl.commands().len(), 4);
                    let (pairs, _) = dl.commands().as_chunks::<2>();
                    for ((pair, hit), label) in pairs.iter().zip(&hits).zip(["+1", "Reset"]) {
                        assert!(matches!(pair, [
                            PaintCommand::FillRoundedRect { rect, radius: 0.0, color: fill },
                            PaintCommand::DrawText { rect: content, text, color, font_size: 16.0, weight: FontWeight::Regular, .. },
                        ] if *rect == hit.rect && *fill == Color::from_rgb8(80, 80, 80)
                            && *content == rect.inset(8.0, 8.0) && text.as_ref() == label && *color == Color::WHITE));
                        assert_eq!(
                            hit_test_buttons(&hits, hit.rect.x, hit.rect.y),
                            Some(hit.index)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn headless_frame_builder_computes_display_list_and_hit_targets() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter/app.wf");
        let analysis = weft_compiler::analyze_file(&path).unwrap();
        assert!(
            analysis.diagnostics.is_empty(),
            "example counter app.wf failed validation: {:?}",
            analysis.diagnostics
        );

        let mut live = LiveComponent::new(
            analysis.document.components[0].clone(),
            &analysis.module.components[0],
        )
        .unwrap();
        let (dl, buttons) = build_frame(
            &mut live,
            Size {
                width: 560.0,
                height: 380.0,
            },
            None,
            None,
            dummy_measure,
        )
        .unwrap();

        assert!(!dl.commands().is_empty());
        assert_eq!(buttons.len(), 3);
        let plus_action = buttons[1].action.as_ref().expect("button has action");
        live.run_action(plus_action).unwrap();
        assert_eq!(live.eval(&Expr::Ident("count".into())), Ok(Value::Int(1)));
        assert_eq!(live.eval(&Expr::Ident("doubled".into())), Ok(Value::Int(2)));
    }

    #[test]
    fn split_counter_resolves_palette_for_normal_hover_and_updated_frames() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter/app.wf");
        let analysis = weft_compiler::analyze_file(&path).unwrap();
        assert!(
            analysis.diagnostics.is_empty(),
            "{:?}",
            analysis.diagnostics
        );
        let mut live = LiveComponent::new(
            analysis.document.components[0].clone(),
            &analysis.module.components[0],
        )
        .unwrap();
        let vp = Size {
            width: 560.0,
            height: 380.0,
        };
        let (normal, buttons) = build_frame(&mut live, vp, None, None, dummy_measure).unwrap();
        assert_eq!(buttons.len(), 3);
        let fill = |list: &DisplayList, rect: Rect| {
            list.commands().iter().find_map(|c| match c {
                PaintCommand::FillRoundedRect {
                    rect: r,
                    color,
                    radius,
                } if *r == rect => Some((*color, *radius)),
                _ => None,
            })
        };
        for (button, color) in
            buttons
                .iter()
                .zip([[51, 65, 85, 255], [14, 165, 233, 255], [153, 27, 27, 255]])
        {
            assert_eq!(
                fill(&normal, button.rect),
                Some((Color::from_rgba8(color), 10.0))
            );
        }
        assert!(
            matches!(normal.commands()[0], PaintCommand::FillRoundedRect { radius: 16.0, color, .. }
            if color == Color::from_rgb8(30,41,59))
        );
        assert!(matches!(
            normal.commands()[1],
            PaintCommand::StrokeRoundedRect {
                radius: 15.5,
                stroke_width: 1.0,
                ..
            }
        ));
        live.run_action(buttons[1].action.as_ref().unwrap())
            .unwrap();
        let (hovered, _) = build_frame(&mut live, vp, Some(1), Some(1), dummy_measure).unwrap();
        assert_eq!(
            fill(&hovered, buttons[1].rect),
            Some((Color::from_rgb8(56, 189, 248), 10.0))
        );
        assert!(hovered
            .commands()
            .iter()
            .any(|c| matches!(c, PaintCommand::DrawText {
            text, color, font_size: 36.0, weight: FontWeight::Bold, ..
        } if text.as_ref() == "Count: 1" && *color == Color::from_rgb8(56,189,248))));
    }

    #[test]
    fn partial_legacy_padding_stays_reactive_after_style_flattening() {
        let src = r#"component C {
            state p = 3
            state zero = 0
            view { Column(padding: p, width: 1 / zero).padding_x(12).width(160).bg(#abc) {
                Button("Grow", on_click: { p = p + 5 }).width(80).height(30)
            } }
        }"#;
        let out = analyze_source(src);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let mut live = LiveComponent::new(
            out.document.components[0].clone(),
            &out.module.components[0],
        )
        .unwrap();
        let vp = Size {
            width: 320.0,
            height: 180.0,
        };
        for padding_y in [3.0, 8.0] {
            let (dl, buttons) = build_frame(&mut live, vp, None, None, dummy_measure).unwrap();
            let PaintCommand::FillRoundedRect { rect, .. } = dl.commands()[0] else {
                panic!("missing container fill")
            };
            let child = &buttons[0];
            assert_eq!(rect.width, 160.0);
            assert_eq!(rect.height, 30.0 + padding_y * 2.0);
            assert_eq!(
                (child.rect.x - rect.x, child.rect.y - rect.y),
                (12.0, padding_y)
            );
            live.run_action(child.action.as_ref().unwrap()).unwrap();
        }
    }

    #[test]
    fn measurement_and_paint_use_the_same_style_and_inset_content_box() {
        let src = r#"style label { padding: 7 padding_y: 3 size: 21 bold: true color: #1a2b3c80 border: (2, #f80) }
            component C { view { Button("Go").use(label).width(80).height(40) } }"#;
        let out = analyze_source(src);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let mut live = LiveComponent::new(
            out.document.components[0].clone(),
            &out.module.components[0],
        )
        .unwrap();
        let (dl, hits) = build_frame(
            &mut live,
            Size {
                width: 200.0,
                height: 100.0,
            },
            None,
            None,
            |text, size, weight, _| {
                assert_eq!((text, size, weight), ("Go", 21.0, FontWeight::Bold));
                Size {
                    width: 30.0,
                    height: 25.0,
                }
            },
        )
        .unwrap();
        let rect = hits[0].rect;
        assert_eq!((rect.width, rect.height), (80.0, 40.0));
        assert!(
            matches!(dl.commands()[1], PaintCommand::FillRoundedBorder { rect: r, width:2.0, color, .. }
            if r == rect && color == Color::from_rgb8(255,136,0))
        );
        assert!(
            matches!(dl.commands()[2], PaintCommand::DrawText { rect: r, font_size: 21.0, weight: FontWeight::Bold, color, .. }
            if r == rect.inset(7.0,3.0) && color == Color::from_rgba8([26,43,60,128]))
        );
    }

    #[test]
    fn wrapped_labels_follow_their_padded_width_and_reactive_parent() {
        let src = r#"component C {
            state w = 64
            view {
                Column(width: w, gap: 0, align: stretch) {
                    Text("auto text").padding_x(4).padding_y(2)
                    Text("fixed text").width(64).padding_x(4).padding_y(2)
                    Button("save file", on_click: { w = 160 }).width(64).padding_x(4).padding_y(2)
                    Text("next")
                    Text("fixed height").width(32).height(8)
                    Text("zero content").width(8).padding_x(4)
                }
            }
        }"#;
        let analysis = analyze_source(src);
        assert!(
            analysis.diagnostics.is_empty(),
            "{:?}",
            analysis.diagnostics
        );
        let mut live = LiveComponent::new(
            analysis.document.components[0].clone(),
            &analysis.module.components[0],
        )
        .unwrap();
        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };
        for (parent_width, auto_height) in [(64.0, 20.0), (160.0, 10.0)] {
            let mut remeasured = Vec::new();
            let (list, hits) = build_frame(&mut live, viewport, None, None, |text, _, _, limit| {
                let natural = text.len() as f32 * 8.0;
                if let Some(width) = limit {
                    assert_eq!(width, 56.0);
                    remeasured.push(text.to_owned());
                }
                let width = limit.unwrap_or(natural);
                Size {
                    width: width.min(natural),
                    height: (natural / width).ceil() * 10.0,
                }
            })
            .unwrap();
            let text_boxes: Vec<_> = list
                .commands()
                .iter()
                .filter_map(|command| match command {
                    PaintCommand::DrawText { rect, .. } => Some(*rect),
                    _ => None,
                })
                .collect();
            let [auto, fixed, button, next, short, empty] = text_boxes[..] else {
                panic!("expected six labels, got {text_boxes:?}");
            };
            assert_eq!((auto.width, auto.height), (parent_width - 8.0, auto_height));
            assert_eq!((fixed.width, fixed.height), (56.0, 20.0));
            assert_eq!(fixed.y, auto.y + auto.height + 4.0);
            assert_eq!(button, hits[0].rect.inset(4.0, 2.0));
            assert_eq!((button.width, button.height), (56.0, 20.0));
            assert_eq!(hits[0].rect.y, fixed.y + fixed.height + 2.0);
            assert_eq!(next.y, hits[0].rect.y + hits[0].rect.height);
            assert_eq!(hit_test_buttons(&hits, button.x, next.y - 1.0), Some(0));
            assert_eq!(hit_test_buttons(&hits, button.x, next.y), None);
            assert_eq!(short.height, 8.0);
            assert_eq!(empty.width, 0.0);
            let expected: &[&str] = if parent_width == 64.0 {
                &["auto text", "fixed text", "save file"]
            } else {
                &["fixed text", "save file"]
            };
            assert_eq!(remeasured, expected);
            live.run_action(hits[0].action.as_ref().unwrap()).unwrap();
        }
    }

    #[test]
    fn preserves_empty_braces_consistently_between_check_and_run() {
        let src = r#"
            component LiteralBraces {
                state s = "{}"
                view {
                    Text(s)
                }
            }
        "#;
        let analysis = analyze_source(src);
        assert!(
            analysis.diagnostics.is_empty(),
            "{:?}",
            analysis.diagnostics
        );
        let mut live = LiveComponent::new(
            analysis.document.components[0].clone(),
            &analysis.module.components[0],
        )
        .unwrap();
        assert_eq!(
            live.eval(&Expr::Ident("s".into())),
            Ok(Value::String("{}".into()))
        );
    }

    #[test]
    fn rejects_subnormal_f64_font_size_underflowing_to_zero_f32() {
        let tiny_underflow = f64::from(f32::from_bits(1)) / 4.0;
        assert!(tiny_underflow > 0.0);
        assert_eq!(tiny_underflow as f32, 0.0_f32);

        let err =
            checked_f32_value("Text", "size", tiny_underflow, PixelRange::FontSize).unwrap_err();
        assert!(err.contains("Text") && err.contains("size"), "{err}");

        // Smallest positive representable f32 and legal zero gap are accepted
        assert_eq!(
            checked_f32_value(
                "Text",
                "size",
                f64::from(f32::from_bits(1)),
                PixelRange::FontSize
            ),
            Ok(f32::from_bits(1))
        );
        assert_eq!(
            checked_f32_value("Column", "gap", 0.0, PixelRange::Dimension),
            Ok(0.0)
        );

        // Dynamic button turning valid font size into underflowing value via repeated division
        // must reject before calling measure_text.
        let src = r#"
            component UnderflowFont {
                state sz: float = 1.0
                view {
                    Column(gap: 0) {
                        Text("hi", size: sz)
                        Button("Shrink", on_click: { sz = sz / 100000000000000000000000000000000000000000000000.0 })
                    }
                }
            }
        "#;
        let analysis = analyze_source(src);
        assert!(
            analysis.diagnostics.is_empty(),
            "{:?}",
            analysis.diagnostics
        );
        let mut live = LiveComponent::new(
            analysis.document.components[0].clone(),
            &analysis.module.components[0],
        )
        .unwrap();
        let vp = Size {
            width: 400.0,
            height: 300.0,
        };
        let (_, btns) = build_frame(&mut live, vp, None, None, dummy_measure).unwrap();
        live.run_action(btns[0].action.as_ref().unwrap()).unwrap();
        let measured = Cell::new(false);
        let err = build_frame(&mut live, vp, None, None, |_, _, _, _| {
            measured.set(true);
            Size {
                width: 10.0,
                height: 10.0,
            }
        })
        .unwrap_err();
        assert!(err.contains("Text") && err.contains("size"), "{err}");
        assert!(!measured.get());
    }

    #[test]
    fn coordinator_handles_gpu_occlusion_dpi_scale_change_and_broken_pipe_diagnostics() {
        struct BrokenPipeWriter;
        impl Write for BrokenPipeWriter {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let vp = Size {
            width: 500.0,
            height: 300.0,
        };
        let src = r#"
            component TwoBtns {
                state a_clicks: int = 0
                state b_clicks: int = 0
                state div: int = 1
                view {
                    Row(gap: 0) {
                        Button("A", on_click: { a_clicks = a_clicks + 1, div = 0 })
                        Button("B", on_click: { b_clicks = b_clicks + 1 / div })
                        Text("{div}")
                    }
                }
            }
        "#;
        let an = analyze_source(src);
        assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
        let live = LiveComponent::new(an.document.components[0].clone(), &an.module.components[0])
            .unwrap();
        let mut coord = FrameCoordinator::new(live);

        // 1. Present initial frame cleanly
        assert_eq!(
            coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
        let btn_b_rect = coord.hit_buttons[1].rect;

        // 2. GPU returns Occluded -> coordinator records occluded=true -> later Occluded(false) wakes redraw
        assert_eq!(
            coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Occluded)),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
        assert!(coord.occluded);
        assert!(coord.on_occlusion_changed(false));
        assert!(!coord.occluded);

        // 3. DPI 1x -> 2x suspends hover/press/click until a frame rendered at 2x commits.
        coord.on_cursor_moved(
            f64::from(btn_b_rect.x + 10.0),
            f64::from(btn_b_rect.y + 10.0),
            1.0,
        );
        assert_eq!(coord.pointer.hovered_button, Some(1));
        coord.on_mouse_pressed();
        assert_eq!(coord.pointer.pressed_button, Some(1));
        assert!(coord.on_scale_factor_changed(2.0));
        assert!(coord.is_scale_factor_pending());
        assert_eq!(coord.pointer.pressed_button, None);
        assert!(coord.on_mouse_released(&mut BrokenPipeWriter));

        // While the 2x frame is NOT yet committed (returns NeedsRedraw), a full press+release
        // over Button A or Button B must fire ZERO actions (no wrong-button click).
        assert_eq!(
            coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::NeedsRedraw)),
            RenderStepOutcome::Continue { needs_redraw: true }
        );
        assert!(coord.is_scale_factor_pending());
        let btn_a_rect = coord.hit_buttons[0].rect;
        coord.on_cursor_moved(
            f64::from(btn_a_rect.x + 10.0) * 2.0,
            f64::from(btn_a_rect.y + 10.0) * 2.0,
            2.0,
        );
        coord.on_mouse_pressed();
        assert!(coord.on_mouse_released(&mut BrokenPipeWriter));
        coord.on_cursor_moved(
            f64::from(btn_b_rect.x + 10.0) * 2.0,
            f64::from(btn_b_rect.y + 10.0) * 2.0,
            2.0,
        );
        coord.on_mouse_pressed();
        assert!(coord.on_mouse_released(&mut BrokenPipeWriter));
        assert_eq!(
            coord.component.eval(&Expr::Ident("a_clicks".into())),
            Ok(Value::Int(0))
        );
        assert_eq!(
            coord.component.eval(&Expr::Ident("b_clicks".into())),
            Ok(Value::Int(0))
        );

        // Once a frame at 2x commits via Rendered, committed_scale_factor updates atomically
        // and pointer coordinates resync cleanly so clicks work at 2x.
        assert_eq!(
            coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
            RenderStepOutcome::Continue { needs_redraw: true }
        );
        assert!(!coord.is_scale_factor_pending());
        assert_eq!(coord.committed_scale_factor, 2.0);
        // Switch back to 1x and commit so step 4 exercises 1x coordinates below.
        let _ = coord.on_scale_factor_changed(1.0);
        let _ = coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered));
        assert!(!coord.is_scale_factor_pending());

        // 4. Post-first-frame action error + frame eval error with BrokenPipeWriter must not panic
        //    and must keep committed hit buttons intact.
        let btn_a_rect = coord.hit_buttons[0].rect;
        coord.on_cursor_moved(
            f64::from(btn_a_rect.x + 10.0),
            f64::from(btn_a_rect.y + 10.0),
            1.0,
        );
        coord.on_mouse_pressed();
        assert!(coord.on_mouse_released(&mut BrokenPipeWriter)); // sets div = 0

        coord.on_cursor_moved(
            f64::from(btn_b_rect.x + 10.0),
            f64::from(btn_b_rect.y + 10.0),
            1.0,
        );
        coord.on_mouse_pressed();
        // Action triggers 1 / 0 -> writes to BrokenPipeWriter without panicking
        assert!(!coord.on_mouse_released(&mut BrokenPipeWriter));
        assert_eq!(coord.hit_buttons.len(), 2);

        // Frame eval error after first frame (via division by zero in view) with BrokenPipeWriter
        let div_view_src = r#"
            component DivView {
                state z: int = 1
                view {
                    Column {
                        Text(10 / z)
                        Button("Zero", on_click: { z = 0 })
                    }
                }
            }
        "#;
        let dv_an = analyze_source(div_view_src);
        let dv_live = LiveComponent::new(
            dv_an.document.components[0].clone(),
            &dv_an.module.components[0],
        )
        .unwrap();
        let mut dv_coord = FrameCoordinator::new(dv_live);
        assert_eq!(
            dv_coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
        let btn_rect = dv_coord.hit_buttons[0].rect;
        dv_coord.on_cursor_moved(
            f64::from(btn_rect.x + 10.0),
            f64::from(btn_rect.y + 10.0),
            1.0,
        );
        dv_coord.on_mouse_pressed();
        assert!(dv_coord.on_mouse_released(&mut BrokenPipeWriter));
        assert_eq!(
            dv_coord.render_step_with_diag(
                vp,
                dummy_measure,
                |_| Ok(FrameStatus::Rendered),
                &mut BrokenPipeWriter,
            ),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
        assert_eq!(dv_coord.hit_buttons[0].rect, btn_rect);
    }

    #[test]
    fn button_click_updates_simultaneously_dirty_derived_chain_in_wf_frame() {
        let mut src = String::from("component SharedRootChain {\n    state s: int = 1\n");
        src.push_str("    derived d0: int = s\n");
        for i in 1..600 {
            src.push_str(&format!("    derived d{i}: int = s + d{}\n", i - 1));
        }
        src.push_str(
            "    view {\n        Column {\n            Text(\"sum={d599}\")\n            Button(\"SetTwo\", on_click: { s = 2 })\n        }\n    }\n}\n",
        );
        let an = analyze_source(&src);
        assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
        let mut live =
            LiveComponent::new(an.document.components[0].clone(), &an.module.components[0])
                .unwrap();
        let vp = Size {
            width: 400.0,
            height: 300.0,
        };
        let (_, btns) = build_frame(&mut live, vp, None, None, dummy_measure).unwrap();
        live.run_action(btns[0].action.as_ref().unwrap()).unwrap();
        let (dl, _) = build_frame(&mut live, vp, None, None, dummy_measure).unwrap();
        assert!(dl.commands().iter().any(|cmd| matches!(
            cmd,
            PaintCommand::DrawText { text, .. } if text.as_ref() == "sum=1200"
        )));
    }

    #[test]
    fn validates_winit_x11_scale_factor_only_on_x11_and_guards_platform_init_panics() {
        // Non-Unix/non-X11 targets (Windows/macOS) ignore X11-only env vars completely.
        assert_eq!(
            validate_startup_display_env(false, None, None, Some(":0"), Some("abc")),
            Ok(())
        );
        // Native Wayland sessions (WAYLAND_DISPLAY or WAYLAND_SOCKET set) ignore X11-only env vars
        // even when XWayland also sets DISPLAY.
        assert_eq!(
            validate_startup_display_env(true, Some("wayland-0"), None, Some(":0"), Some("abc")),
            Ok(())
        );
        assert_eq!(
            validate_startup_display_env(true, None, Some("3"), Some(":0"), Some("abc")),
            Ok(())
        );
        // No X11 DISPLAY set -> X11 backend won't initialize anyway (winit returns normal Err).
        assert_eq!(
            validate_startup_display_env(true, None, None, None, Some("abc")),
            Ok(())
        );

        // X11 backend active (Unix X11 target + DISPLAY + no Wayland) enforces exact randr.rs rules.
        for valid in [
            None,
            Some(""),
            Some("randr"),
            Some("RANDR"),
            Some("1"),
            Some("1.5"),
            Some("2.0"),
        ] {
            assert_eq!(
                validate_startup_display_env(true, None, None, Some(":0"), valid),
                Ok(()),
                "valid={valid:?}"
            );
        }
        for invalid in [
            "abc", " 1.5", "0", "-0.0", "-1.5", "NaN", "inf", "-inf", "1e-320", "200", "118",
            "1e-6",
        ] {
            let err = validate_startup_display_env(true, None, None, Some(":0"), Some(invalid))
                .unwrap_err();
            assert!(err.contains("WINIT_X11_SCALE_FACTOR"), "{err}");
            assert!(err.contains(invalid), "{err}");
        }

        // Physical X11 window dimension bounds (1..=u16::MAX) reject overflows & underflows.
        assert_eq!(
            validate_x11_physical_window_size(560.0, 380.0, 2.0),
            Ok((1120, 760))
        );
        assert!(validate_x11_physical_window_size(560.0, 380.0, 120.0).is_err());
        assert!(validate_x11_physical_window_size(560.0, 380.0, 0.0001).is_err());

        // Guarded platform startup turns X11 `.expect()`/`.unwrap()` panics into clean Err.
        let err =
            run_with_suppressed_panic_hook::<(), &str, _>("failed to create event loop", || {
                panic!("X server missing XInput extension");
            })
            .unwrap_err();
        assert!(err.contains("X server missing XInput extension"), "{err}");

        let err2 =
            run_with_suppressed_panic_hook::<(), &str, _>("failed to create native window", || {
                panic!("called `Result::unwrap()` on an `Err` value: TryFromIntError(())");
            })
            .unwrap_err();
        assert!(err2.contains("failed to create native window"), "{err2}");
    }

    #[test]
    fn quota_error_recovers_after_unrelated_string_release_in_both_read_orders() {
        let src = r#"
            component QuotaRecover {
                state hold: string = "12345"
                state n: int = 0
                derived d: string = "ab{n}"
                derived alias: string = d
                view {
                    Column {
                        Text(alias)
                        Button("Inc", on_click: { n = n + 10 })
                        Button("ClearHold", on_click: { hold = "" })
                    }
                }
            }
        "#;
        let an = analyze_source(src);
        assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
        let inc_action = an.document.components[0].view[0].children[1].named_args[0]
            .value
            .clone();
        let clear_action = an.document.components[0].view[0].children[2].named_args[0]
            .value
            .clone();

        // Order 1: n=10 -> read d (wants "ab10" 4B while hold retains 5B -> 5+4=9 > 8 fails with
        // quota) -> clear hold -> read d recovers to "ab10", and n=20 updates to "ab20".
        let mut live1 = LiveComponent::new_with_string_limits(
            an.document.components[0].clone(),
            &an.module.components[0],
            8,
            8,
        )
        .unwrap();
        assert_eq!(live1.string_budget.retained(), 8);
        live1.run_action(&inc_action).unwrap();
        assert!(
            live1.eval(&Expr::Ident("d".into())).is_err(),
            "reading d (4B) while unrelated hold retains 5B at 8/8 budget must fail with quota"
        );
        live1.run_action(&clear_action).unwrap();
        assert_eq!(
            live1.eval(&Expr::Ident("d".into())),
            Ok(Value::String("ab10".into()))
        );
        live1.run_action(&inc_action).unwrap();
        assert_eq!(
            live1.eval(&Expr::Ident("d".into())),
            Ok(Value::String("ab20".into()))
        );

        // Order 2: n=10 -> clear hold FIRST -> read d directly gives "ab10", then n=20 -> "ab20".
        let mut live2 = LiveComponent::new_with_string_limits(
            an.document.components[0].clone(),
            &an.module.components[0],
            8,
            8,
        )
        .unwrap();
        live2.run_action(&inc_action).unwrap();
        live2.run_action(&clear_action).unwrap();
        assert_eq!(
            live2.eval(&Expr::Ident("d".into())),
            Ok(Value::String("ab10".into()))
        );
        live2.run_action(&inc_action).unwrap();
        assert_eq!(
            live2.eval(&Expr::Ident("d".into())),
            Ok(Value::String("ab20".into()))
        );

        // Direct read of downstream alias after quota error + hold release also recovers to "ab10".
        let mut live3 = LiveComponent::new_with_string_limits(
            an.document.components[0].clone(),
            &an.module.components[0],
            8,
            8,
        )
        .unwrap();
        live3.run_action(&inc_action).unwrap();
        assert!(live3.eval(&Expr::Ident("d".into())).is_err());
        live3.run_action(&clear_action).unwrap();
        assert_eq!(
            live3.eval(&Expr::Ident("alias".into())),
            Ok(Value::String("ab10".into()))
        );

        // External caller holding old SharedStr prevents exclusive credit; dropping it frees
        // space and lets d recover to "ab1", and dropping the component returns retained to 0.
        let solo_src = r#"
            component SoloQuota {
                state hold: string = "12345"
                state n: int = 0
                derived d: string = "ab{n}"
                view {
                    Column {
                        Text(d)
                        Button("Inc", on_click: { n = n + 1 })
                    }
                }
            }
        "#;
        let solo_an = analyze_source(solo_src);
        let solo_inc = solo_an.document.components[0].view[0].children[1].named_args[0]
            .value
            .clone();
        let mut solo = LiveComponent::new_with_string_limits(
            solo_an.document.components[0].clone(),
            &solo_an.module.components[0],
            8,
            8,
        )
        .unwrap();
        let counter_ref = Arc::clone(&solo.string_budget.retained_bytes);
        let pinned_ext = solo.eval(&Expr::Ident("d".into())).unwrap();
        solo.run_action(&solo_inc).unwrap();
        assert!(
            solo.eval(&Expr::Ident("d".into())).is_err(),
            "externally held SharedStr must not be credited as reclaimable"
        );
        drop(pinned_ext);
        assert_eq!(
            solo.eval(&Expr::Ident("d".into())),
            Ok(Value::String("ab1".into()))
        );
        drop(solo);
        assert_eq!(
            counter_ref.load(Ordering::Relaxed),
            0,
            "retained counter must return to 0 after last reference drops"
        );

        // Persistent over-budget: hold is 5B and setting n = 10 makes d = "ab10" (4B), so
        // 5 + 4 = 9B > 8B permanently even after old "ab0" (3B) drops. Repeated reads must stay
        // strictly bounded with zero retry loop.
        let over_src = r#"
            component PersistOver {
                state hold: string = "12345"
                state n: int = 0
                derived d: string = "ab{n}"
                view {
                    Column {
                        Text(d)
                        Button("MakeTen", on_click: { n = 10 })
                    }
                }
            }
        "#;
        let over_an = analyze_source(over_src);
        let expand_act = over_an.document.components[0].view[0].children[1].named_args[0]
            .value
            .clone();
        let mut over = LiveComponent::new_with_string_limits(
            over_an.document.components[0].clone(),
            &over_an.module.components[0],
            8,
            8,
        )
        .unwrap();
        over.run_action(&expand_act).unwrap();
        assert!(over.eval(&Expr::Ident("d".into())).is_err());
        let after_first = over.memo_recompute_counts["d"].load(Ordering::Relaxed);
        assert!(
            after_first <= 3,
            "initial + bounded retry must stay small, got {after_first}"
        );
        for _ in 0..5 {
            assert!(over.eval(&Expr::Ident("d".into())).is_err());
        }
        let after_repeated = over.memo_recompute_counts["d"].load(Ordering::Relaxed);
        assert_eq!(
            after_repeated, after_first,
            "persistent over-budget must not re-run memo on repeated reads"
        );
    }

    #[test]
    fn frame_text_budget_counts_shared_text_and_button_uses_before_measure() {
        let vp = Size {
            width: 500.0,
            height: 300.0,
        };
        // 1. Two uses (Text + Button) of ONE 32-byte shared string fit in a 64-byte frame budget,
        //    while component storage holds only 32 bytes and DisplayList shares the same Arc<str>.
        let two_src = r#"
            component TwoUses {
                state s: string = "01234567890123456789012345678901"
                view {
                    Column {
                        Text(s)
                        Button(s)
                    }
                }
            }
        "#;
        let two_an = analyze_source(two_src);
        assert!(two_an.diagnostics.is_empty(), "{:?}", two_an.diagnostics);
        let mut two_live = LiveComponent::new(
            two_an.document.components[0].clone(),
            &two_an.module.components[0],
        )
        .unwrap();
        assert_eq!(two_live.string_budget.retained(), 32);
        let (dl, _) =
            build_frame_with_text_budget(&mut two_live, vp, None, None, 64, dummy_measure).unwrap();
        let draw_texts: Vec<&Arc<str>> = dl
            .commands()
            .iter()
            .filter_map(|cmd| match cmd {
                PaintCommand::DrawText { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(draw_texts.len(), 2);
        assert!(
            Arc::ptr_eq(draw_texts[0], draw_texts[1]),
            "DisplayList Text and Button commands must share the same Arc<str> without second copy"
        );

        // 2. Third reference (96B > 64B) MUST fail BEFORE calling measure_text on the 3rd element.
        let three_src = r#"
            component ThreeUses {
                state s: string = "01234567890123456789012345678901"
                view {
                    Column {
                        Text(s)
                        Button(s)
                        Text(s)
                    }
                }
            }
        "#;
        let three_an = analyze_source(three_src);
        let mut three_live = LiveComponent::new(
            three_an.document.components[0].clone(),
            &three_an.module.components[0],
        )
        .unwrap();
        assert_eq!(three_live.string_budget.retained(), 32);
        let measure_calls = Cell::new(0usize);
        let err = build_frame_with_text_budget(
            &mut three_live,
            vp,
            None,
            None,
            64,
            |text, size, weight, width| {
                measure_calls.set(measure_calls.get() + 1);
                dummy_measure(text, size, weight, width)
            },
        )
        .unwrap_err();
        assert!(err.contains("frame text presentation budget"), "{err}");
        assert_eq!(
            measure_calls.get(),
            2,
            "3rd element must fail before invoking measure_text"
        );

        // 3. Multi-byte UTF-8 text ("中文测试" = 12 UTF-8 bytes) + coordinator preserves old
        //    hit_buttons on failed candidate frame + next frame resets budget cleanly.
        let utf8_src = r#"
            component Utf8Frame {
                state label: string = "中文"
                state clicks: int = 0
                view {
                    Column {
                        Text(label)
                        Button(label, on_click: { clicks = clicks + 1 })
                        Button("Grow", on_click: { label = "中文测试超长" })
                    }
                }
            }
        "#;
        let utf8_an = analyze_source(utf8_src);
        let utf8_live = LiveComponent::new(
            utf8_an.document.components[0].clone(),
            &utf8_an.module.components[0],
        )
        .unwrap();
        // Frame budget = 20 bytes: initial frame = "中文"(6) + "中文"(6) + "Grow"(4) = 16B <= 20B.
        let mut coord = FrameCoordinator::with_frame_text_budget(utf8_live, 20);
        assert_eq!(
            coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
        let old_buttons = coord.hit_buttons.clone();
        assert_eq!(old_buttons.len(), 2);

        // Grow label to 18 UTF-8 bytes ("中文测试超长"): 18 + 18 + 4 = 40B > 20B -> frame fails,
        // old hit_buttons stays intact so clicking button 0 still works!
        let grow_rect = old_buttons[1].rect;
        coord.on_cursor_moved(
            f64::from(grow_rect.x + 10.0),
            f64::from(grow_rect.y + 10.0),
            1.0,
        );
        coord.on_mouse_pressed();
        assert!(coord.on_mouse_released(&mut Vec::new()));
        assert_eq!(
            coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
        assert_eq!(coord.hit_buttons.len(), 2);
        assert_eq!(coord.hit_buttons[0].rect, old_buttons[0].rect);

        // Clicking button 0 using preserved old hit target increments `clicks`, and if budget
        // increases or text shrinks back, next frame starts with a fresh 0-byte frame budget.
        let btn0_rect = old_buttons[0].rect;
        coord.on_cursor_moved(
            f64::from(btn0_rect.x + 10.0),
            f64::from(btn0_rect.y + 10.0),
            1.0,
        );
        coord.on_mouse_pressed();
        assert!(coord.on_mouse_released(&mut Vec::new()));
        assert_eq!(
            coord.component.eval(&Expr::Ident("clicks".into())),
            Ok(Value::Int(1))
        );
        coord.max_frame_text_bytes = 64;
        assert_eq!(
            coord.render_step(vp, dummy_measure, |_| Ok(FrameStatus::Rendered)),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
    }

    #[test]
    fn dpi_observed_before_scale_event_suspends_clicks() {
        let vp = Size {
            width: 500.0,
            height: 300.0,
        };
        let src = r#"
            component DpiTwoBtns {
                state a_clicks: int = 0
                state b_clicks: int = 0
                state bad: int = 1
                view {
                    Row(gap: 0) {
                        Button("A", on_click: { a_clicks = a_clicks + 1 })
                        Button("B", on_click: { b_clicks = b_clicks + 1 })
                        Text(10 / bad)
                    }
                }
            }
        "#;
        let an = analyze_source(src);
        let live = LiveComponent::new(an.document.components[0].clone(), &an.module.components[0])
            .unwrap();
        let mut coord = FrameCoordinator::new(live);

        // 1. Commit initial 1x frame and hover + press Button B at 1x.
        assert_eq!(
            coord.render_step_with_scale_and_diag(
                vp,
                1.0,
                dummy_measure,
                |_| Ok(FrameStatus::Rendered),
                &mut Vec::new(),
            ),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
        let btn_a = coord.hit_buttons[0].rect;
        let btn_b = coord.hit_buttons[1].rect;
        coord.on_cursor_moved(f64::from(btn_b.x + 10.0), f64::from(btn_b.y + 10.0), 1.0);
        assert_eq!(coord.pointer.hovered_button, Some(1));
        coord.on_mouse_pressed_at_scale(1.0);
        assert_eq!(coord.pointer.pressed_button, Some(1));

        // 2. Without any ScaleFactorChanged or CursorMoved, render observes 2x and returns
        //    NeedsRedraw, Skipped, and eval error -> hover/press cleared, clicks suspended!
        assert_eq!(
            coord.render_step_with_scale_and_diag(
                vp,
                2.0,
                dummy_measure,
                |_| Ok(FrameStatus::NeedsRedraw),
                &mut Vec::new(),
            ),
            RenderStepOutcome::Continue { needs_redraw: true }
        );
        assert!(coord.is_scale_factor_pending());
        assert_eq!(coord.pointer.hovered_button, None);
        assert_eq!(coord.pointer.pressed_button, None);

        assert_eq!(
            coord.render_step_with_scale_and_diag(
                vp,
                2.0,
                dummy_measure,
                |_| Ok(FrameStatus::Skipped),
                &mut Vec::new(),
            ),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );

        // Eval error at 2x (invalid negative viewport) also keeps 2x uncommitted & clicks suspended.
        let mut diag_sink = Vec::new();
        assert_eq!(
            coord.render_step_with_scale_and_diag(
                Size {
                    width: -1.0,
                    height: 300.0
                },
                2.0,
                dummy_measure,
                |_| Ok(FrameStatus::Rendered),
                &mut diag_sink,
            ),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
        assert!(coord.is_scale_factor_pending());

        // Mouse release from the old 1x press AND a fresh press+release at 2x must fire ZERO actions.
        assert!(coord.on_mouse_released_at_scale(2.0, &mut Vec::new()));
        coord.on_mouse_pressed_at_scale(2.0);
        assert!(coord.on_mouse_released_at_scale(2.0, &mut Vec::new()));
        assert_eq!(
            coord.component.eval(&Expr::Ident("a_clicks".into())),
            Ok(Value::Int(0))
        );
        assert_eq!(
            coord.component.eval(&Expr::Ident("b_clicks".into())),
            Ok(Value::Int(0))
        );

        // 3. Commit a 2x frame via Rendered -> BEFORE switching back to 1x, click A once and B once!
        assert_eq!(
            coord.render_step_with_scale_and_diag(
                vp,
                2.0,
                dummy_measure,
                |_| Ok(FrameStatus::Rendered),
                &mut Vec::new(),
            ),
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
        assert!(!coord.is_scale_factor_pending());
        assert_eq!(coord.committed_scale_factor, 2.0);

        let btn_a_2x = coord.hit_buttons[0].rect;
        let btn_b_2x = coord.hit_buttons[1].rect;
        coord.on_cursor_moved(
            f64::from(btn_a_2x.x + 10.0) * 2.0,
            f64::from(btn_a_2x.y + 10.0) * 2.0,
            2.0,
        );
        assert_eq!(coord.pointer.hovered_button, Some(0));
        coord.on_mouse_pressed_at_scale(2.0);
        assert!(coord.on_mouse_released_at_scale(2.0, &mut Vec::new()));

        coord.on_cursor_moved(
            f64::from(btn_b_2x.x + 10.0) * 2.0,
            f64::from(btn_b_2x.y + 10.0) * 2.0,
            2.0,
        );
        assert_eq!(coord.pointer.hovered_button, Some(1));
        coord.on_mouse_pressed_at_scale(2.0);
        assert!(coord.on_mouse_released_at_scale(2.0, &mut Vec::new()));

        assert_eq!(
            coord.component.eval(&Expr::Ident("a_clicks".into())),
            Ok(Value::Int(1))
        );
        assert_eq!(
            coord.component.eval(&Expr::Ident("b_clicks".into())),
            Ok(Value::Int(1))
        );
        let _ = btn_a;
    }

    #[test]
    fn shares_string_aliases_and_enforces_single_and_cumulative_byte_budgets() {
        // 1. Pure aliases (`Expr::Ident`) share ONE underlying SharedStr allocation at zero extra cost.
        let alias_src = r#"
            component AliasShare {
                derived s0 = "0123456789012345678901234567890123456789"
                derived a1 = s0
                derived a2 = a1
                derived a3 = a2
                derived a4 = a3
                derived a5 = a4
                view { Text(a5) }
            }
        "#;
        let alias_an = analyze_source(alias_src);
        assert!(
            alias_an.diagnostics.is_empty(),
            "{:?}",
            alias_an.diagnostics
        );
        // Single string = 40 bytes; total budget = 50 bytes -> 5 aliases MUST succeed via sharing!
        let mut alias_live = LiveComponent::new_with_string_limits(
            alias_an.document.components[0].clone(),
            &alias_an.module.components[0],
            64,
            50,
        )
        .expect("pure aliases must share buffer without exceeding 50-byte cumulative budget");
        assert_eq!(alias_live.string_budget.retained(), 40);
        let v0 = alias_live.eval(&Expr::Ident("s0".into())).unwrap();
        let v5 = alias_live.eval(&Expr::Ident("a5".into())).unwrap();
        match (v0, v5) {
            (Value::String(a), Value::String(b)) => assert!(a.ptr_eq(&b)),
            other => panic!("expected shared strings, got {other:?}"),
        }

        // 2. Multiple DISTINCT interpolated fields exceeding cumulative budget fail cleanly.
        let multi_src = r#"
            component MultiDistinct {
                derived base = "012345678901234567890123456789"
                derived d1 = "{base}_1"
                derived d2 = "{base}_2"
                derived d3 = "{base}_3"
                view { Text(d3) }
            }
        "#;
        let multi_an = analyze_source(multi_src);
        assert!(
            multi_an.diagnostics.is_empty(),
            "{:?}",
            multi_an.diagnostics
        );
        // base=30B, d1=32B (total 62B), d2=32B (total 94B), d3=32B (126B > 100B cumulative limit)
        let multi_err = LiveComponent::new_with_string_limits(
            multi_an.document.components[0].clone(),
            &multi_an.module.components[0],
            64,
            100,
        )
        .err()
        .expect("multi-field distinct strings must fail against 100-byte cumulative budget");
        assert!(multi_err.contains("cumulative"), "{multi_err}");

        // 3. Short exponential doubling chain fails against single-string 64-byte budget.
        let small_src = r#"
            component SmallBlowup {
                derived s0 = "abcdefgh"
                derived s1 = "{s0}{s0}"
                derived s2 = "{s1}{s1}"
                derived s3 = "{s2}{s2}"
                derived s4 = "{s3}{s3}"
                view { Text(s4) }
            }
        "#;
        let an = analyze_source(small_src);
        assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
        let err = LiveComponent::new_with_string_limits(
            an.document.components[0].clone(),
            &an.module.components[0],
            64,
            1024,
        )
        .err()
        .expect("exponential string blowup must fail against 64-byte budget");
        assert!(err.contains("maximum byte budget"), "{err}");

        // 4. 25-level doubling chain (~320 MiB unbounded) fails cleanly under default budgets.
        let mut big_src = String::from("component BigBlowup {\n    derived s0 = \"0123456789\"\n");
        for i in 1..=25 {
            big_src.push_str(&format!(
                "    derived s{i} = \"{{s{}}}{{s{}}}\"\n",
                i - 1,
                i - 1
            ));
        }
        big_src.push_str("    view { Text(s25) }\n}\n");
        let big_an = analyze_source(&big_src);
        assert!(big_an.diagnostics.is_empty(), "{:?}", big_an.diagnostics);
        let big_err = LiveComponent::new(
            big_an.document.components[0].clone(),
            &big_an.module.components[0],
        )
        .err()
        .expect("25-level doubling chain must fail under default budget");
        assert!(
            big_err.contains("maximum byte budget") || big_err.contains("cumulative"),
            "{big_err}"
        );
    }

    #[test]
    fn transient_text_at_full_retained_quota_uses_only_single_and_frame_limits() {
        let src = r#"
            component FullQuotaView {
                state s: string = "12345678"
                view {
                    Column {
                        Text("ok")
                        Text("{s}")
                        Button("go")
                    }
                }
            }
        "#;
        let an = analyze_source(src);
        assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
        let mut live = LiveComponent::new_with_string_limits(
            an.document.components[0].clone(),
            &an.module.components[0],
            8,
            8,
        )
        .expect("8-byte state fits 8-byte single & retained limits");
        assert_eq!(live.string_budget.retained(), 8);
        let epoch_before = live.string_budget.release_epoch();

        // With sufficient frame text budget (2 + 8 + 2 = 12 bytes), transient Text/Button
        // literals and interpolations succeed even when retained storage is 100% full (8/8).
        let (dl, buttons) = build_frame_with_text_budget(
            &mut live,
            Size {
                width: 400.0,
                height: 300.0,
            },
            None,
            None,
            12,
            |text, size, _, _| Size {
                width: text.len() as f32 * size * 0.5,
                height: size * 1.2,
            },
        )
        .expect("transient view text must not be blocked by full retained quota");
        assert_eq!(buttons.len(), 1);
        let texts: Vec<&str> = dl
            .commands()
            .iter()
            .filter_map(|cmd| match cmd {
                PaintCommand::DrawText { text, .. } => Some(text.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["ok", "12345678", "go"]);
        assert_eq!(live.string_budget.retained(), 8);
        assert_eq!(live.string_budget.release_epoch(), epoch_before);

        // Exceeding the per-frame text budget still fails cleanly with frame budget error.
        let frame_err = build_frame_with_text_budget(
            &mut live,
            Size {
                width: 400.0,
                height: 300.0,
            },
            None,
            None,
            10,
            |text, size, _, _| Size {
                width: text.len() as f32 * size * 0.5,
                height: size * 1.2,
            },
        )
        .unwrap_err();
        assert!(
            frame_err.contains("per-frame text presentation budget"),
            "{frame_err}"
        );
        assert_eq!(live.string_budget.retained(), 8);
        assert_eq!(live.string_budget.release_epoch(), epoch_before);

        // Exceeding the single-string limit (9B > 8B) still fails with single-string error.
        let single_err = live.eval(&Expr::String("{s}!".into())).unwrap_err();
        assert!(
            single_err.contains("interpolated string exceeded maximum byte budget"),
            "{single_err}"
        );
        assert_eq!(live.string_budget.retained(), 8);
        assert_eq!(live.string_budget.release_epoch(), epoch_before);
    }

    #[test]
    fn assignment_revalidates_exclusive_credit_after_rhs_pulls_alias() {
        let src = r#"
            component AliasCredit {
                state s: string = "a"
                derived alias = s
                view {
                    Column {
                        Button("set6", on_click: { s = "123456" })
                        Button("copy", on_click: { s = "{alias}" })
                        Button("swap", on_click: { s = "abcdef" })
                    }
                }
            }
        "#;
        let an = analyze_source(src);
        assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
        let set6 = an.document.components[0].view[0].children[0].named_args[0]
            .value
            .clone();
        let copy = an.document.components[0].view[0].children[1].named_args[0]
            .value
            .clone();
        let swap = an.document.components[0].view[0].children[2].named_args[0]
            .value
            .clone();

        // 1. Total limit = 8: `s = "123456"` (leaving `alias` unread/dirty), then `s = "{alias}"`
        //    pulls `alias`, making `alias` share `s`'s 6B buffer so old slot credit MUST drop to 0.
        //    6 + 6 = 12 > 8 -> assignment MUST be rejected and `s` preserved!
        let mut live8 = LiveComponent::new_with_string_limits(
            an.document.components[0].clone(),
            &an.module.components[0],
            16,
            8,
        )
        .unwrap();
        live8.run_action(&set6).unwrap();
        // Keep `alias` unread before `copy` runs!
        let err = live8.run_action(&copy).unwrap_err();
        assert!(err.contains("cumulative"), "{err}");
        assert_eq!(
            live8.eval(&Expr::Ident("s".into())).unwrap(),
            Value::String(SharedStr::from("123456"))
        );
        assert_eq!(live8.string_budget.retained(), 6);

        // 2. Total limit = 12: same sequence commits cleanly with two distinct buffers = 12 bytes
        //    immediately after `copy` (s owns new 6B buffer, dirty `alias` still holds old 6B buffer).
        //    Reading `alias` afterward re-aliases `s`'s new buffer and drops retained back to 6B.
        let mut live12 = LiveComponent::new_with_string_limits(
            an.document.components[0].clone(),
            &an.module.components[0],
            16,
            12,
        )
        .unwrap();
        live12.run_action(&set6).unwrap();
        live12.run_action(&copy).unwrap();
        assert_eq!(
            live12.string_budget.retained(),
            12,
            "commit must account both distinct 6B buffers (s new + alias old) = 12 bytes"
        );
        let sv = live12.eval(&Expr::Ident("s".into())).unwrap();
        let av = live12.eval(&Expr::Ident("alias".into())).unwrap();
        match (sv, av) {
            (Value::String(s_str), Value::String(a_str)) => {
                assert_eq!(s_str.as_str(), "123456");
                assert_eq!(a_str.as_str(), "123456");
                assert!(
                    s_str.ptr_eq(&a_str),
                    "after pulling dirty alias, alias shares s's new buffer"
                );
            }
            other => panic!("expected strings, got {other:?}"),
        }
        assert_eq!(live12.string_budget.retained(), 6);

        // 3. Truly exclusive same-size replacement (no alias holding `s`) succeeds at total limit = 8.
        let exclusive_src = r#"
            component ExclusiveSwap {
                state s: string = "123456"
                view {
                    Column {
                        Button("swap", on_click: { s = "abcdef" })
                    }
                }
            }
        "#;
        let ex_an = analyze_source(exclusive_src);
        assert!(ex_an.diagnostics.is_empty(), "{:?}", ex_an.diagnostics);
        let mut ex_live = LiveComponent::new_with_string_limits(
            ex_an.document.components[0].clone(),
            &ex_an.module.components[0],
            16,
            8,
        )
        .unwrap();
        assert_eq!(ex_live.string_budget.retained(), 6);
        ex_live.run_action(&swap).unwrap();
        assert_eq!(
            ex_live.eval(&Expr::Ident("s".into())).unwrap(),
            Value::String(SharedStr::from("abcdef"))
        );
        assert_eq!(ex_live.string_budget.retained(), 6);
    }

    #[test]
    fn action_quota_recovery_does_not_pin_target_through_unread_alias() {
        for fields in [
            "derived shrink = \"{n}\"\n derived alias = s",
            "derived alias = s\n derived shrink = \"{n}\"",
        ] {
            // Also cover an alias with a stale nonempty allocation of its own.
            for (initial, budget) in [("", 8), ("x", 9)] {
                let source = format!(
                    r#"
                    component Quota {{
                        state s = "{initial}"
                        state n = 1000
                        state clicks = 0
                        {fields}
                        view {{
                            Button("go", on_click: {{
                                clicks = clicks + 1
                                s = "1234"
                                n = 1
                                s = "abcde"
                            }})
                        }}
                    }}
                "#
                );
                let an = analyze_source(&source);
                assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
                let decl = &an.document.components[0];
                let mut live = LiveComponent::new_with_string_limits(
                    decl.clone(),
                    &an.module.components[0],
                    16,
                    budget,
                )
                .unwrap();
                live.run_action(&decl.view[0].named_args[0].value).unwrap();
                assert_eq!(live.eval(&Expr::Ident("clicks".into())), Ok(Value::Int(1)));
                assert_eq!(
                    live.memo_recompute_counts["alias"].load(Ordering::Relaxed),
                    1
                );
                let Ok(Value::String(s)) = live.eval(&Expr::Ident("s".into())) else {
                    panic!("expected string state")
                };
                let Ok(Value::String(alias)) = live.eval(&Expr::Ident("alias".into())) else {
                    panic!("expected string alias")
                };
                assert_eq!(s.as_str(), "abcde");
                assert!(s.ptr_eq(&alias));
                assert_eq!(live.string_budget.retained(), 6);
            }
        }
    }

    #[test]
    fn action_quota_recovery_leaves_an_unrelated_growing_cache_lazy() {
        let an = analyze_source(
            r#"
            component Quota {
                state s = ""
                state m = 1
                state n = 1000
                derived grow = "{m}"
                derived shrink = "{n}"
                view {
                    Button("go", on_click: {
                        s = "1234"
                        m = 12
                        n = 1
                        s = "abcdefgh"
                    })
                }
            }
        "#,
        );
        assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
        let decl = &an.document.components[0];
        let mut live =
            LiveComponent::new_with_string_limits(decl.clone(), &an.module.components[0], 16, 10)
                .unwrap();
        live.run_action(&decl.view[0].named_args[0].value).unwrap();
        assert_eq!(
            live.eval(&Expr::Ident("s".into())),
            Ok(Value::String("abcdefgh".into()))
        );
        assert_eq!(
            live.memo_recompute_counts["grow"].load(Ordering::Relaxed),
            1
        );
        assert_eq!(live.string_budget.retained(), 10);
    }

    #[test]
    fn frame_recovers_when_later_dirty_text_releases_quota() {
        for grow_first in [true, false] {
            let order_block = if grow_first {
                "Text(grow)\n Text(shrink)"
            } else {
                "Text(shrink)\n Text(grow)"
            };
            let src = format!(
                r#"
                component FrameOrderQuota {{
                    state g: int = 1
                    state s: int = 1000
                    derived grow = "{{g}}"
                    derived shrink = "{{s}}"
                    view {{
                        Column {{
                            {order_block}
                            Button("upd", on_click: {{
                                g = 123
                                s = 9
                            }})
                        }}
                    }}
                }}
                "#
            );
            let an = analyze_source(&src);
            assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
            let upd = an.document.components[0].view[0].children[2].named_args[0]
                .value
                .clone();

            // Budget = 5: initial grow ("1", 1B) + shrink ("1000", 4B) = 5B (100% full).
            let mut live = LiveComponent::new_with_string_limits(
                an.document.components[0].clone(),
                &an.module.components[0],
                16,
                5,
            )
            .unwrap();
            assert_eq!(live.string_budget.retained(), 5);

            // Update to grow ("123", 3B) + shrink ("9", 1B) = 4B <= 5B.
            live.run_action(&upd).unwrap();

            // Single build_frame MUST succeed in BOTH element orders!
            let (dl, _) = build_frame(
                &mut live,
                Size {
                    width: 400.0,
                    height: 300.0,
                },
                None,
                None,
                |text, size, _, _| Size {
                    width: text.len() as f32 * size * 0.5,
                    height: size * 1.2,
                },
            )
            .unwrap_or_else(|e| panic!("grow_first={grow_first} failed: {e}"));

            let texts: Vec<&str> = dl
                .commands()
                .iter()
                .filter_map(|cmd| match cmd {
                    PaintCommand::DrawText { text, .. } => Some(text.as_ref()),
                    _ => None,
                })
                .collect();
            if grow_first {
                assert_eq!(texts, vec!["123", "9", "upd"]);
            } else {
                assert_eq!(texts, vec!["9", "123", "upd"]);
            }
            assert_eq!(live.string_budget.retained(), 4);
        }
    }

    #[test]
    fn quota_recovery_handles_two_independent_alias_releases_in_one_read() {
        let src = r#"
            component TwoAliasPairs {
                state n1: int = 1000
                state n2: int = 2000
                derived a1 = "{n1}"
                derived b1 = a1
                derived a2 = "{n2}"
                derived b2 = a2
                view {
                    Column {
                        Button("shrink_both", on_click: {
                            n1 = 111
                            n2 = 222
                        })
                    }
                }
            }
        "#;
        let an = analyze_source(src);
        assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
        let shrink_both = an.document.components[0].view[0].children[0].named_args[0]
            .value
            .clone();

        for (template, expected) in [("{b1}-{b2}", "111-222"), ("{b2}-{b1}", "222-111")] {
            // Budget = 8: pair1 ("1000", 4B, shared by a1 & b1) + pair2 ("2000", 4B, shared by a2 & b2) = 8B.
            // Updating both to 3B requires TWO sequential alias-release waves:
            // wave 1 drops first pair's old 4B -> allocates first 3B (retained=7),
            // wave 2 hits 7+3=10>8 -> drops second pair's old 4B -> allocates second 3B (retained=6).
            let mut live = LiveComponent::new_with_string_limits(
                an.document.components[0].clone(),
                &an.module.components[0],
                16,
                8,
            )
            .unwrap();
            assert_eq!(live.string_budget.retained(), 8);

            live.run_action(&shrink_both).unwrap();
            let val = live
                .eval(&Expr::String(template.into()))
                .unwrap_or_else(|e| panic!("template={template} failed on first read: {e}"));
            assert_eq!(val, Value::String(SharedStr::from(expected)));
            assert_eq!(live.string_budget.retained(), 6);
        }
    }

    #[test]
    fn action_rhs_recovers_quota_without_replaying_prior_statements() {
        let src = r#"
            component ActionRecovery {
                state clicks: int = 0
                state n: int = 1000
                state extra: int = 1
                state target: string = ""
                derived old_buf = "{n}"
                derived alias = old_buf
                derived over = "{extra}"
                view {
                    Column {
                        Button("go", on_click: {
                            clicks = clicks + 1
                            n = 1
                            target = "1234"
                        })
                        Button("persist_over", on_click: { extra = 100000 })
                    }
                }
            }
        "#;
        let an = analyze_source(src);
        assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
        let go = an.document.components[0].view[0].children[0].named_args[0]
            .value
            .clone();
        let persist_over = an.document.components[0].view[0].children[1].named_args[0]
            .value
            .clone();

        // Budget = 6: initially old_buf ("1000", 4B, shared by `alias`) + over ("1", 1B) = 5B.
        // In `go`:
        //   stmt 1: clicks = 1
        //   stmt 2: n = 1 (dirties old_buf & alias; old_buf+alias still retain 4B -> retained=5B)
        //   stmt 3: target = "1234" (4B -> 5+4=9 > 6 -> RetainedQuota -> reclaim pulls old_buf &
        //           alias, dropping old 4B and retaining "1" (1B) -> retained=2B -> 2+4=6 <= 6!)
        //   Prior stmt `clicks = clicks + 1` MUST execute EXACTLY ONCE (`clicks == 1`, not 2)!
        let mut live = LiveComponent::new_with_string_limits(
            an.document.components[0].clone(),
            &an.module.components[0],
            16,
            6,
        )
        .unwrap();
        assert_eq!(live.string_budget.retained(), 5);

        live.run_action(&go).unwrap();
        assert_eq!(
            live.eval(&Expr::Ident("clicks".into())).unwrap(),
            Value::Int(1),
            "prior statement must not be replayed when retrying RHS quota recovery"
        );
        assert_eq!(
            live.eval(&Expr::Ident("target".into())).unwrap(),
            Value::String(SharedStr::from("1234"))
        );
        assert_eq!(
            live.eval(&Expr::Ident("alias".into())).unwrap(),
            Value::String(SharedStr::from("1"))
        );
        assert_eq!(live.string_budget.retained(), 6);

        // Persistent over-budget with no new releases: repeated reads fail stably with bounded
        // recomputation (0 additional recomputes after the initial failure stabilizes).
        live.run_action(&persist_over).unwrap();
        let err1 = live.eval(&Expr::Ident("over".into())).unwrap_err();
        assert!(err1.contains("cumulative"), "{err1}");
        let count_after_first = live.memo_recompute_counts["over"].load(Ordering::Relaxed);
        for _ in 0..5 {
            let err_n = live.eval(&Expr::Ident("over".into())).unwrap_err();
            assert!(err_n.contains("cumulative"), "{err_n}");
        }
        assert_eq!(
            live.memo_recompute_counts["over"].load(Ordering::Relaxed),
            count_after_first,
            "repeated reads under persistent over-budget must stay strictly bounded"
        );
    }

    #[test]
    fn observing_release_epoch_makes_retained_decrement_visible() {
        use std::sync::Barrier;
        use std::thread;

        // Repeat across many iterations so any Acquire/Release ordering gap is stressed.
        // Assert `budget.retained() == 0` strictly AFTER observing the bumped `release_epoch`
        // and strictly BEFORE `handle.join()` provides any thread-join synchronization.
        for _ in 0..64 {
            let budget = StringMemoryBudget::new(64, 64);
            let tracked = SharedStr::tracked_from_arc(
                Arc::from("01234567890123456789012345678901"),
                Arc::clone(&budget.retained_bytes),
                Arc::clone(&budget.release_epoch),
            );
            assert_eq!(budget.retained(), 32);
            let epoch0 = budget.release_epoch();
            let barrier = Arc::new(Barrier::new(2));
            let b_worker = Arc::clone(&barrier);

            let handle = thread::spawn(move || {
                b_worker.wait();
                drop(tracked);
            });

            barrier.wait();
            while budget.release_epoch() == epoch0 {
                std::hint::spin_loop();
            }
            // Strictly BEFORE `handle.join()`: Release/Acquire on `release_epoch` MUST make
            // the preceding `retained_bytes` decrement immediately visible!
            assert_eq!(
                budget.retained(),
                0,
                "retained bytes decrement must be visible as soon as release_epoch advances"
            );
            handle.join().unwrap();
        }
    }

    #[test]
    fn production_redraw_syncs_dpi_before_zero_size_and_device_recovery() {
        let src = r#"
            component DpiRedrawOrder {
                state a_clicks: int = 0
                state b_clicks: int = 0
                view {
                    Row(gap: 16) {
                        Button("A", on_click: { a_clicks = a_clicks + 1 })
                        Button("B", on_click: { b_clicks = b_clicks + 1 })
                    }
                }
            }
        "#;
        let an = analyze_source(src);
        assert!(an.diagnostics.is_empty(), "{:?}", an.diagnostics);
        let live = LiveComponent::new(an.document.components[0].clone(), &an.module.components[0])
            .unwrap();
        struct MockRedrawHost {
            health: Result<bool, String>,
            health_polls: usize,
            present_result: Result<FrameStatus, String>,
            present_calls: usize,
        }

        impl RedrawHost for MockRedrawHost {
            fn poll_device_health(&mut self) -> Result<bool, String> {
                self.health_polls += 1;
                self.health.clone()
            }

            fn measure_text(
                &mut self,
                text: &str,
                font_size: f32,
                _: FontWeight,
                _: Option<f32>,
            ) -> Size {
                Size {
                    width: text.len() as f32 * font_size * 0.5,
                    height: font_size * 1.2,
                }
            }

            fn present_frame(&mut self, _: &DisplayList, _: f64) -> Result<FrameStatus, String> {
                self.present_calls += 1;
                self.present_result.clone()
            }
        }

        let mut coord = FrameCoordinator::new(live);
        let mut diag = Vec::new();

        // Commit initial 1x frame (400x200 physical @ 1.0x).
        let mut host = MockRedrawHost {
            health: Ok(false),
            health_polls: 0,
            present_result: Ok(FrameStatus::Rendered),
            present_calls: 0,
        };
        let (outcome, _) = drive_window_redraw(&mut coord, 1.0, 400, 200, &mut host, &mut diag);
        assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
        assert_eq!(host.present_calls, 1);
        assert_eq!(coord.hit_buttons.len(), 2);
        let btn_a_1x = coord.hit_buttons[0].rect;
        let ax_1x = f64::from(btn_a_1x.x + btn_a_1x.width * 0.5);
        let ay_1x = f64::from(btn_a_1x.y + btn_a_1x.height * 0.5);

        // 1. Press A at 1x, then receive a 2x redraw that hits the ZERO-SIZE (0x0) early return,
        //    then release back at 1x -> stale 1x press MUST be cleared and NOT trigger A!
        coord.on_cursor_moved(ax_1x, ay_1x, 1.0);
        coord.on_mouse_pressed_at_scale(1.0);
        assert_eq!(coord.pointer.pressed_button, Some(0));

        host.health = Ok(false);
        host.health_polls = 0;
        host.present_calls = 0;
        let (zero_outcome, zero_cursor_dirty) =
            drive_window_redraw(&mut coord, 2.0, 0, 0, &mut host, &mut diag);
        assert_eq!(
            host.health_polls, 1,
            "zero-size redraw must still check device health"
        );
        assert_eq!(host.present_calls, 0, "zero-size redraw must not present");
        assert_eq!(
            zero_outcome,
            RenderStepOutcome::Continue {
                needs_redraw: false
            }
        );
        assert!(zero_cursor_dirty);
        assert!(coord.is_scale_factor_pending());
        assert_eq!(coord.pointer.pressed_button, None);
        assert_eq!(coord.pointer.hovered_button, None);

        coord.on_mouse_released_at_scale(1.0, &mut diag);
        assert_eq!(
            coord.component.eval(&Expr::Ident("a_clicks".into())),
            Ok(Value::Int(0)),
            "stale 1x release after 2x zero-size redraw must not trigger A"
        );

        // 2. Press A at 1x again, then receive a 2x redraw that returns early on DEVICE RECOVERY
        //    (`poll_device_health() -> Ok(true)`), then release back at 1x -> stale 1x press
        //    MUST be cleared and NOT trigger A!
        coord.on_cursor_moved(ax_1x, ay_1x, 1.0);
        coord.on_mouse_pressed_at_scale(1.0);
        assert_eq!(coord.pointer.pressed_button, Some(0));

        host.health = Ok(true);
        host.present_calls = 0;
        let (rec_outcome, rec_cursor_dirty) =
            drive_window_redraw(&mut coord, 2.0, 800, 400, &mut host, &mut diag);
        assert_eq!(host.present_calls, 0);
        assert_eq!(
            rec_outcome,
            RenderStepOutcome::Continue { needs_redraw: true }
        );
        assert!(rec_cursor_dirty);
        assert!(coord.is_scale_factor_pending());
        assert_eq!(coord.pointer.pressed_button, None);
        assert_eq!(coord.pointer.hovered_button, None);

        coord.on_mouse_released_at_scale(1.0, &mut diag);
        assert_eq!(
            coord.component.eval(&Expr::Ident("a_clicks".into())),
            Ok(Value::Int(0)),
            "stale 1x release after 2x device-recovery redraw must not trigger A"
        );

        // 3. Commit the new 2x frame (800x400 physical @ 2.0x -> 400x200 logical).
        //    Now new 2x press + release accurately hits both A and B!
        host.health = Ok(false);
        host.present_result = Ok(FrameStatus::Rendered);
        host.present_calls = 0;
        let (commit_2x, _) = drive_window_redraw(&mut coord, 2.0, 800, 400, &mut host, &mut diag);
        assert_eq!(host.present_calls, 1);
        assert!(matches!(commit_2x, RenderStepOutcome::Continue { .. }));
        assert!(!coord.is_scale_factor_pending());

        let btn_a_2x = coord.hit_buttons[0].rect;
        let btn_b_2x = coord.hit_buttons[1].rect;
        coord.on_cursor_moved(
            f64::from(btn_a_2x.x + btn_a_2x.width * 0.5) * 2.0,
            f64::from(btn_a_2x.y + btn_a_2x.height * 0.5) * 2.0,
            2.0,
        );
        coord.on_mouse_pressed_at_scale(2.0);
        coord.on_mouse_released_at_scale(2.0, &mut diag);
        assert_eq!(
            coord.component.eval(&Expr::Ident("a_clicks".into())),
            Ok(Value::Int(1))
        );

        coord.on_cursor_moved(
            f64::from(btn_b_2x.x + btn_b_2x.width * 0.5) * 2.0,
            f64::from(btn_b_2x.y + btn_b_2x.height * 0.5) * 2.0,
            2.0,
        );
        coord.on_mouse_pressed_at_scale(2.0);
        coord.on_mouse_released_at_scale(2.0, &mut diag);
        assert_eq!(
            coord.component.eval(&Expr::Ident("b_clicks".into())),
            Ok(Value::Int(1))
        );
        assert!(diag.is_empty());
    }
}
