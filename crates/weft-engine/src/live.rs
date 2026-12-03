use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use weft_compiler::program::{
    ActionId, Component, ComponentId, FieldId, TemplatePart, TypedExpr, TypedExprKind,
};
use weft_compiler::{ExecutableProgram, Number, ValueType};
use weft_runtime::{Runtime, SignalId, UntypedSignalId};
use weft_syntax::FieldKind;

use crate::value::{
    EvalError, ExclusiveSlotRef, SharedStr, StringMemoryBudget, Value,
    DEFAULT_MAX_INTERPOLATED_STRING_BYTES, DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
};

pub(crate) type SignalCell = SignalId<Result<Value, EvalError>>;

trait SignalLookup {
    fn lookup(&self, id: FieldId) -> Option<SignalCell>;
}

impl SignalLookup for [SignalCell] {
    fn lookup(&self, id: FieldId) -> Option<SignalCell> {
        self.get(id.index()).copied()
    }
}

impl SignalLookup for [Option<SignalCell>] {
    fn lookup(&self, id: FieldId) -> Option<SignalCell> {
        self.get(id.index()).copied().flatten()
    }
}

impl SignalLookup for [(FieldId, SignalCell)] {
    fn lookup(&self, id: FieldId) -> Option<SignalCell> {
        self.binary_search_by_key(&id, |&(fid, _)| fid)
            .ok()
            .map(|idx| self[idx].1)
    }
}

struct StringMemo {
    id: SignalCell,
    calculation: Rc<DerivedCalculation>,
}

struct DerivedCalculation {
    program: Arc<ExecutableProgram>,
    component_id: ComponentId,
    field_id: FieldId,
    inputs: Box<[(FieldId, SignalCell)]>,
    cached_string: RefCell<Option<ExclusiveSlotRef>>,
}

struct StringProjection {
    bytes: Option<usize>,
    pins_target: bool,
    grows: bool,
}

impl DerivedCalculation {
    fn expr(&self) -> Option<&TypedExpr> {
        self.program
            .component(self.component_id)
            .field(self.field_id)
            .init()
    }

    /// Measure UTF-8 bytes without materializing dirty string memos or acquiring their buffers.
    /// The compiler supplies dependency order, so only settled strings and scalars need a read.
    fn projected_bytes(
        &self,
        rt: &mut Runtime,
        projections: &HashMap<UntypedSignalId, StringProjection>,
        max_single: usize,
    ) -> Option<usize> {
        let expr = self.expr()?;
        let mut field_bytes = |field_id: FieldId| {
            let id = self.inputs.lookup(field_id)?;
            if let Some(projected) = projections.get(&id.untyped()) {
                return projected.bytes;
            }
            match rt.get(id).as_ref().ok()? {
                Value::String(s) => Some(s.as_str().len()),
                scalar => Some(scalar.to_string().len()),
            }
        };
        match expr.kind() {
            TypedExprKind::FieldRead(field_id) => field_bytes(*field_id),
            TypedExprKind::String(lit) => (lit.len() <= max_single).then_some(lit.len()),
            TypedExprKind::Template(parts) => parts.iter().try_fold(0_usize, |sum, part| {
                let len = match part {
                    TemplatePart::Literal(s) => s.len(),
                    TemplatePart::Field { field, .. } => field_bytes(*field)?,
                };
                sum.checked_add(len).filter(|&n| n <= max_single)
            }),
            _ => None,
        }
    }
}

/// Live reactive instance of a `.wf` component backed by `weft-runtime` Signals.
pub struct LiveComponent {
    pub(crate) program: Arc<ExecutableProgram>,
    pub(crate) component_id: ComponentId,
    pub(crate) runtime: Runtime,
    pub(crate) signals: Vec<SignalCell>,
    string_derived_memos: Vec<StringMemo>,
    pub(crate) string_budget: StringMemoryBudget,
    /// Reactive epoch bumped whenever tracked string memory is released, allowing only
    /// quota-failed memos (and their downstream dependents) to re-evaluate once space frees up.
    quota_epoch: SignalId<u64>,
    last_synced_release_epoch: u64,
    #[cfg(test)]
    pub(crate) memo_capture_count: usize,
    #[cfg(test)]
    pub(crate) memo_recompute_counts: HashMap<String, Arc<AtomicUsize>>,
}

impl LiveComponent {
    pub fn new(program: Arc<ExecutableProgram>, component_id: ComponentId) -> Result<Self, String> {
        Self::instantiate(
            program,
            component_id,
            StringMemoryBudget::new(
                DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
                DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
            ),
            HashMap::new(),
        )
    }

    #[cfg(test)]
    pub(crate) fn new_with_string_limits(
        program: Arc<ExecutableProgram>,
        component_id: ComponentId,
        max_single_bytes: usize,
        max_total_bytes: usize,
    ) -> Result<Self, String> {
        Self::instantiate(
            program,
            component_id,
            StringMemoryBudget::new(max_single_bytes, max_total_bytes),
            HashMap::new(),
        )
    }

    pub(crate) fn component(&self) -> &Component {
        self.program.component(self.component_id)
    }

    pub(crate) fn instantiate(
        program: Arc<ExecutableProgram>,
        component_id: ComponentId,
        string_budget: StringMemoryBudget,
        mut preserved: HashMap<String, Value>,
    ) -> Result<Self, String> {
        let comp = program.component(component_id);
        let mut runtime = Runtime::new();
        let mut signal_slots: Vec<Option<SignalCell>> = vec![None; comp.fields().len()];
        let mut string_derived_memos = Vec::new();
        let quota_epoch = runtime.create_signal(0_u64);
        #[cfg(test)]
        let mut memo_capture_count = 0usize;
        #[cfg(test)]
        let mut memo_recompute_counts: HashMap<String, Arc<AtomicUsize>> = HashMap::new();

        // 1. Initialize `prop` and `state` signals in compiler `init_order`; propagate eval errors.
        for &field_id in comp.init_order() {
            let field = comp.field(field_id);
            let preserved_val = if field.kind() == FieldKind::State {
                preserved.remove(field.name())
            } else {
                None
            };
            let initial = if let Some(value) = preserved_val {
                value
            } else if let Some(expr) = field.init() {
                let raw = eval_expr(expr, &mut runtime, signal_slots.as_slice(), &string_budget)
                    .map_err(EvalError::into_message)?;
                string_budget
                    .commit_retained_value(raw, None)
                    .map_err(EvalError::into_message)?
            } else {
                Value::default_for_type(field.ty())
            };
            let id = runtime.create_signal(Ok(initial));
            signal_slots[field_id.index()] = Some(id);
        }

        // 2. Build derived memos strictly in compiler-provided dependency-first topological order,
        //    capturing ONLY the handles listed in `derived_deps` for each memo (O(E)).
        for &field_id in comp.derived_order() {
            let field = comp.field(field_id);
            let id = if field.init().is_some() {
                let dep_ids = comp.derived_deps(field_id);
                let mut dep_signals = Vec::with_capacity(dep_ids.len());
                let mut static_dep_ids = Vec::with_capacity(dep_ids.len());
                for &dep_field_id in dep_ids {
                    let Some(handle) = signal_slots[dep_field_id.index()] else {
                        return Err(format!(
                            "derived field `{}` depends on uninitialized field `{}`",
                            field.name(),
                            comp.field(dep_field_id).name()
                        ));
                    };
                    dep_signals.push((dep_field_id, handle));
                    static_dep_ids.push(handle.untyped());
                }
                dep_signals.sort_unstable_by_key(|&(fid, _)| fid);
                #[cfg(test)]
                {
                    memo_capture_count += dep_signals.len();
                }
                #[cfg(test)]
                let recompute_counter = {
                    let c = Arc::new(AtomicUsize::new(0));
                    memo_recompute_counts.insert(field.name().to_owned(), Arc::clone(&c));
                    c
                };
                let budget_clone = string_budget.clone();
                let calculation = Rc::new(DerivedCalculation {
                    program: Arc::clone(&program),
                    component_id,
                    field_id,
                    inputs: dep_signals.into_boxed_slice(),
                    cached_string: RefCell::new(None),
                });
                let calc = Rc::clone(&calculation);
                let memo_id = runtime.create_memo_with_deps(&static_dep_ids, move |rt| {
                    #[cfg(test)]
                    recompute_counter.fetch_add(1, Ordering::Relaxed);
                    // Build candidate value bounded only by single-string limit first, then
                    // revalidate exclusive credit for the cached string AFTER all upstream memos
                    // finish pulling so newly created aliases are never over-credited.
                    let res = match calc.expr() {
                        Some(expr) => eval_expr(expr, rt, calc.inputs.as_ref(), &budget_clone)
                            .and_then(|v| {
                                budget_clone
                                    .commit_retained_value(v, calc.cached_string.borrow().as_ref())
                            }),
                        None => Ok(Value::default_for_type(
                            calc.program
                                .component(calc.component_id)
                                .field(calc.field_id)
                                .ty(),
                        )),
                    };
                    *calc.cached_string.borrow_mut() = match &res {
                        Ok(Value::String(s)) => s.downgrade_exclusive(),
                        _ => None,
                    };
                    if res.as_ref().is_err_and(EvalError::is_retained_quota) {
                        // Keep upstream subscriptions even if an earlier read failed.
                        for &(_, dep_id) in calc.inputs.iter() {
                            let _ = rt.get(dep_id);
                        }
                        let _ = rt.get(quota_epoch);
                    }
                    res
                });
                if field.ty() == ValueType::String {
                    string_derived_memos.push(StringMemo {
                        id: memo_id,
                        calculation,
                    });
                }
                memo_id
            } else {
                runtime.create_signal(Ok(Value::default_for_type(field.ty())))
            };
            signal_slots[field_id.index()] = Some(id);
        }

        let signals: Vec<SignalCell> = signal_slots
            .into_iter()
            .enumerate()
            .map(|(i, slot)| {
                slot.ok_or_else(|| {
                    format!(
                        "component `{}` field `{}` was not initialized",
                        comp.name(),
                        comp.fields()[i].name()
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        // Verify all derived memos initialized without runtime error.
        for &field_id in comp.derived_order() {
            let id = signals[field_id.index()];
            if let Err(err) = runtime.get(id).clone() {
                return Err(format!(
                    "derived field `{}` failed: {err}",
                    comp.field(field_id).name()
                ));
            }
        }

        let last_synced_release_epoch = string_budget.release_epoch();
        Ok(Self {
            program,
            component_id,
            runtime,
            signals,
            string_derived_memos,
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

    fn eval_with_reclaim(
        &mut self,
        mut eval_once: impl FnMut(
            &mut Runtime,
            &[SignalCell],
            &StringMemoryBudget,
        ) -> Result<Value, EvalError>,
    ) -> Result<Value, String> {
        self.sync_quota_epoch();
        let max_waves = self
            .string_derived_memos
            .len()
            .saturating_mul(2)
            .saturating_add(4);
        let mut waves = 0_usize;
        let mut candidates = Vec::new();
        loop {
            let res = eval_once(
                &mut self.runtime,
                self.signals.as_slice(),
                &self.string_budget,
            );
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

    pub(crate) fn eval(&mut self, expr: &TypedExpr) -> Result<Value, String> {
        self.eval_with_reclaim(|rt, signals, budget| eval_expr(expr, rt, signals, budget))
    }

    #[cfg(test)]
    pub(crate) fn field_id(&self, name: &str) -> Option<FieldId> {
        self.component()
            .fields()
            .iter()
            .find(|f| f.name() == name)
            .map(|f| f.id())
    }

    #[cfg(test)]
    pub(crate) fn signal_by_name(&self, name: &str) -> Option<SignalCell> {
        self.field_id(name).map(|id| self.signals[id.index()])
    }

    #[cfg(test)]
    pub(crate) fn field_value(&mut self, name: &str) -> Result<Value, String> {
        let Some(field_id) = self.field_id(name) else {
            return Err(format!("undefined identifier `{name}`"));
        };
        let sig_id = self.signals[field_id.index()];
        self.eval_with_reclaim(|rt, _, _| rt.get(sig_id).clone())
    }

    #[cfg(test)]
    pub(crate) fn eval_template(&mut self, parts: &[TemplatePart]) -> Result<Value, String> {
        self.eval_with_reclaim(|rt, signals, budget| {
            interpolate_template(parts, rt, signals, budget).map(Value::String)
        })
    }

    pub(crate) fn run_action(&mut self, action_id: ActionId) -> Result<(), String> {
        let program = Arc::clone(&self.program);
        let action = program
            .component(self.component_id)
            .actions()
            .get(action_id.index())
            .ok_or_else(|| format!("invalid action id `{action_id}`"))?;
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
            for stmt in action.assignments() {
                let Some(&sig_id) = signals.get(stmt.target().index()) else {
                    return Err(format!("undefined assignment target `{}`", stmt.target()));
                };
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
                    let attempt = eval_expr(stmt.value(), rt, signals.as_slice(), string_budget)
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
        let is_alias = matches!(
            calc.expr().map(TypedExpr::kind),
            Some(TypedExprKind::FieldRead(_))
        );
        let cached = calc.cached_string.borrow();
        let old_bytes = cached.as_ref().map_or(0, |old| old.bytes);
        let new_charge = if is_alias { 0 } else { bytes.unwrap_or(0) };
        let mut grows = new_charge > old_bytes;
        let mut pins_target = false;
        for &(_, input) in calc.inputs.iter() {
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
    expr: &TypedExpr,
    runtime: &mut Runtime,
    signals: &(impl SignalLookup + ?Sized),
    string_budget: &StringMemoryBudget,
) -> Result<Value, EvalError> {
    match expr.kind() {
        TypedExprKind::Int(v) => Ok(Value::Int(*v)),
        TypedExprKind::Float(v) => Ok(Value::Float(*v)),
        TypedExprKind::Bool(v) => Ok(Value::Bool(*v)),
        TypedExprKind::String(lit) => {
            string_budget.check_single_len(lit.len())?;
            Ok(Value::String(SharedStr::from(lit.as_str())))
        }
        TypedExprKind::Template(parts) => {
            interpolate_template(parts, runtime, signals, string_budget).map(Value::String)
        }
        TypedExprKind::FieldRead(field_id) => {
            let id = signals
                .lookup(*field_id)
                .ok_or_else(|| EvalError::Runtime(format!("uninitialized field `{field_id}`")))?;
            runtime.get(id).clone()
        }
        TypedExprKind::Binary { op, lhs, rhs } => {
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
        TypedExprKind::IntToFloat(inner) => {
            match eval_expr(inner, runtime, signals, string_budget)? {
                Value::Int(v) => Ok(Value::Float(v as f64)),
                Value::Float(v) => Ok(Value::Float(v)),
                other => Err(EvalError::Runtime(format!(
                    "expected int for float coercion, found `{other}`"
                ))),
            }
        }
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
fn interpolate_template(
    parts: &[TemplatePart],
    runtime: &mut Runtime,
    signals: &(impl SignalLookup + ?Sized),
    budget: &StringMemoryBudget,
) -> Result<SharedStr, EvalError> {
    let lit_len: usize = parts
        .iter()
        .map(|part| match part {
            TemplatePart::Literal(s) => s.len(),
            TemplatePart::Field { .. } => 0,
        })
        .fold(0_usize, usize::saturating_add);
    let mut out = String::with_capacity(lit_len.min(budget.max_single_bytes));
    for part in parts {
        match part {
            TemplatePart::Literal(lit) => {
                append_within_single_budget(&mut out, lit, budget)?;
            }
            TemplatePart::Field { field, .. } => {
                let id = signals.lookup(*field).ok_or_else(|| {
                    EvalError::Runtime(format!(
                        "uninitialized field `{field}` in string interpolation"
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
