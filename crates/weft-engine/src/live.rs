use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::rc::Rc;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use weft_compiler::program::{
    Action, ActionId, ActionStmt, CallViewNode, Component, ComponentId, ContextId, FieldId,
    LoopVarId, NodeId, PropArgValue, Provide, TemplatePart, ThemeId, ThemeMember, TypedExpr,
    TypedExprKind, TypedIfExpr,
};
use weft_compiler::{ExecutableProgram, Number, RecordId, ThemeValues, ValueType};
use weft_runtime::{Runtime, ScopeId, SignalId, UntypedSignalId};
use weft_syntax::{CompareOp, FieldKind, LogicOp, UnaryOp};

use crate::host::{
    apply_patch_ops, convert_host_value, lookup_root_prop, release_host_value, release_patch_ops,
    HostError, HostEventQueue, HostRootState, HostSetup, HostValueMap, HostValuesGuard, HostWrite,
    RuntimeError,
};
use crate::reload::MigrationContext;
use crate::value::{
    check_list_len, check_value_size, Compound, EvalError, ExclusiveSlotRef, GenerationBudget,
    SharedStr, StringMemoryBudget, ThemeIdentity, Value, DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
    DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
};

/// Maximum nesting depth of callback invocations within one outer action (RFC 0006 Limits).
pub(crate) const MAX_CALLBACK_DEPTH: usize = 64;
/// Maximum total callback invocations within one outer action (RFC 0006 Limits).
pub(crate) const MAX_CALLBACK_INVOCATIONS: usize = 65_536;
/// Maximum live component instances in one program generation, root included (RFC 0007 Limits).
pub(crate) const MAX_INSTANCES_PER_GENERATION: usize = 10_000;
/// Maximum component instance nesting depth, with the root at depth 1 (RFC 0007 Limits).
pub(crate) const MAX_INSTANCE_DEPTH: usize = 256;

/// Generational handle to a live component instance within one program generation.
///
/// Carries a slot index and a creation number that the generation never reuses. Using a handle
/// whose instance was disposed panics even after its slot is reused by a newer instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct InstanceId {
    slot: usize,
    creation: u64,
}

impl InstanceId {
    pub(crate) const ROOT: Self = Self {
        slot: 0,
        creation: 0,
    };

    #[cfg(test)]
    pub(crate) const fn slot(self) -> usize {
        self.slot
    }

    #[cfg(test)]
    pub(crate) const fn creation(self) -> u64 {
        self.creation
    }
}

struct InstanceSlot {
    creation: u64,
    instance: Option<Instance>,
}

/// Arena of live component instances with generational handles and slot reuse after disposal.
pub(crate) struct InstanceTable {
    slots: Vec<InstanceSlot>,
    free: Vec<usize>,
    live_count: usize,
    next_creation: u64,
}

impl InstanceTable {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            live_count: 0,
            next_creation: 0,
        }
    }

    pub(crate) fn live_count(&self) -> usize {
        self.live_count
    }

    fn reserve(&mut self) -> InstanceId {
        let creation = self.next_creation;
        self.next_creation = self
            .next_creation
            .checked_add(1)
            .expect("instance creation counter overflow");
        let slot = if let Some(slot) = self.free.pop() {
            self.slots[slot] = InstanceSlot {
                creation,
                instance: None,
            };
            slot
        } else {
            let slot = self.slots.len();
            self.slots.push(InstanceSlot {
                creation,
                instance: None,
            });
            slot
        };
        InstanceId { slot, creation }
    }

    fn fill_reserved(&mut self, id: InstanceId, instance: Instance) {
        let slot = &mut self.slots[id.slot];
        debug_assert_eq!(slot.creation, id.creation);
        debug_assert!(slot.instance.is_none());
        slot.instance = Some(instance);
        self.live_count += 1;
    }

    fn cancel_reserved(&mut self, id: InstanceId) {
        let slot = &mut self.slots[id.slot];
        debug_assert_eq!(slot.creation, id.creation);
        debug_assert!(slot.instance.is_none());
        self.free.push(id.slot);
    }

    pub(crate) fn get(&self, id: InstanceId) -> &Instance {
        let slot = self
            .slots
            .get(id.slot)
            .expect("InstanceId refers to a disposed instance");
        assert_eq!(
            slot.creation, id.creation,
            "InstanceId refers to a disposed instance"
        );
        slot.instance
            .as_ref()
            .expect("InstanceId refers to a disposed instance")
    }

    pub(crate) fn get_mut(&mut self, id: InstanceId) -> &mut Instance {
        let slot = self
            .slots
            .get_mut(id.slot)
            .expect("InstanceId refers to a disposed instance");
        assert_eq!(
            slot.creation, id.creation,
            "InstanceId refers to a disposed instance"
        );
        slot.instance
            .as_mut()
            .expect("InstanceId refers to a disposed instance")
    }

    fn remove(&mut self, id: InstanceId) -> Instance {
        let slot = self
            .slots
            .get_mut(id.slot)
            .expect("InstanceId refers to a disposed instance");
        assert_eq!(
            slot.creation, id.creation,
            "InstanceId refers to a disposed instance"
        );
        let instance = slot
            .instance
            .take()
            .expect("InstanceId refers to a disposed instance");
        self.live_count -= 1;
        self.free.push(id.slot);
        instance
    }

    #[cfg(test)]
    pub(crate) fn is_alive(&self, id: InstanceId) -> bool {
        self.slots
            .get(id.slot)
            .is_some_and(|slot| slot.creation == id.creation && slot.instance.is_some())
    }

    #[cfg(test)]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (InstanceId, &Instance)> {
        self.slots.iter().enumerate().filter_map(|(slot, entry)| {
            entry.instance.as_ref().map(|inst| {
                (
                    InstanceId {
                        slot,
                        creation: entry.creation,
                    },
                    inst,
                )
            })
        })
    }
}

/// Loop variable values captured by a submitted button hit entry.
pub(crate) type CapturedLoopValues = Box<[(LoopVarId, Value)]>;

/// Enclosing loop keys and captured action loop values retained for one prepared button.
pub(crate) type RetainedButtonLoops = (Box<[LoopKey]>, CapturedLoopValues);

/// Program-independent identity of a component declaration (defining file and name).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ComponentKey {
    file: Option<Arc<Path>>,
    name: Arc<str>,
}

impl ComponentKey {
    pub(crate) fn from_component(comp: &Component) -> Self {
        Self {
            file: comp.file().map(Arc::<Path>::from),
            name: Arc::<str>::from(comp.name()),
        }
    }
}

/// One lexical call site in an owner component targeting a callee component (RFC 0007).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CallSite {
    owner: ComponentKey,
    callee: ComponentKey,
    site_ordinal: usize,
}

/// Key value for one `for` iteration (RFC 0007 Control flow / Keys).
///
/// Compared and hashed by value so instance identities match across program generations.
#[derive(Debug, Clone)]
pub(crate) enum LoopKey {
    Int(i64),
    String(SharedStr),
}

impl LoopKey {
    pub(crate) fn is_already_retained(&self) -> bool {
        match self {
            Self::Int(_) => true,
            Self::String(s) => s.tracker.is_some() || s.as_str().is_empty(),
        }
    }

    /// Format the duplicate key frame error message defined by RFC 0007:
    /// ``duplicate key `K` in `for` ``.
    pub(crate) fn format_duplicate_error(&self) -> String {
        match self {
            Self::Int(n) => format!("duplicate key `{n}` in `for`"),
            Self::String(s) => {
                let text = s.as_str();
                match text.char_indices().nth(64) {
                    Some((byte_idx, _)) => {
                        let prefix = &text[..byte_idx];
                        format!("duplicate key `{prefix:?}\u{2026}` in `for`")
                    }
                    None => format!("duplicate key `{text:?}` in `for`"),
                }
            }
        }
    }
}

impl PartialEq for LoopKey {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::String(a), Self::String(b)) => a.as_str() == b.as_str(),
            _ => false,
        }
    }
}

impl Eq for LoopKey {}

impl Hash for LoopKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Int(n) => {
                0_u8.hash(state);
                n.hash(state);
            }
            Self::String(s) => {
                1_u8.hash(state);
                s.as_str().hash(state);
            }
        }
    }
}

/// One enclosing `for` iteration or `if some(...)` pattern binding on a persistent [`LoopEnv`]
/// chain. Pattern frames carry `key: None`, so they add nothing to instance or button-hit keys.
#[derive(Debug)]
struct LoopFrame {
    parent: Option<Rc<LoopFrame>>,
    item_var: LoopVarId,
    item: RefCell<Value>,
    index_var: Option<LoopVarId>,
    index: i64,
    key: Option<RefCell<LoopKey>>,
}

/// Persistent `O(1)`-extendable chain of enclosing `for` iterations and `if some(...)` pattern
/// bindings for an owner's view walk.
///
/// When a retention charges an item or key for the first time, it writes the retained allocation
/// back into the frame so later retentions in the same iteration share it at zero extra cost.
#[derive(Debug, Clone, Default)]
pub(crate) struct LoopEnv {
    top: Option<Rc<LoopFrame>>,
}

impl LoopEnv {
    pub(crate) fn empty() -> Self {
        Self { top: None }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.top.is_none()
    }

    pub(crate) fn extend(
        &self,
        item_var: LoopVarId,
        item: Value,
        index_var: Option<LoopVarId>,
        index: i64,
        key: LoopKey,
    ) -> Self {
        Self {
            top: Some(Rc::new(LoopFrame {
                parent: self.top.clone(),
                item_var,
                item: RefCell::new(item),
                index_var,
                index,
                key: Some(RefCell::new(key)),
            })),
        }
    }

    /// Bind an `if some(var) = expr` pattern name without adding an identity key.
    pub(crate) fn extend_pattern(&self, var: LoopVarId, value: Value) -> Self {
        Self {
            top: Some(Rc::new(LoopFrame {
                parent: self.top.clone(),
                item_var: var,
                item: RefCell::new(value),
                index_var: None,
                index: 0,
                key: None,
            })),
        }
    }

    fn find_frame(&self, var: LoopVarId) -> Option<Rc<LoopFrame>> {
        let mut cur = self.top.as_ref();
        while let Some(frame) = cur {
            if frame.item_var == var || frame.index_var == Some(var) {
                return Some(Rc::clone(frame));
            }
            cur = frame.parent.as_ref();
        }
        None
    }

    pub(crate) fn lookup_value(&self, var: LoopVarId) -> Option<Value> {
        let mut cur = self.top.as_ref();
        while let Some(frame) = cur {
            if frame.item_var == var {
                return Some(frame.item.borrow().clone());
            }
            if frame.index_var == Some(var) {
                return Some(Value::Int(frame.index));
            }
            cur = frame.parent.as_ref();
        }
        None
    }

    fn frames_outermost_first(&self) -> Vec<Rc<LoopFrame>> {
        let mut frames = Vec::new();
        let mut cur = self.top.as_ref();
        while let Some(frame) = cur {
            frames.push(Rc::clone(frame));
            cur = frame.parent.as_ref();
        }
        frames.reverse();
        frames
    }

    pub(crate) fn keys_outermost_first(&self) -> Box<[LoopKey]> {
        if self.top.is_none() {
            return Box::new([]);
        }
        self.frames_outermost_first()
            .into_iter()
            .filter_map(|frame| frame.key.as_ref().map(|k| k.borrow().clone()))
            .collect()
    }
}

pub(crate) trait LoopLookup {
    fn lookup_loop(&self, var: LoopVarId, runtime: &mut Runtime) -> Result<Value, EvalError>;
}

struct NoLoops;

impl LoopLookup for NoLoops {
    fn lookup_loop(&self, var: LoopVarId, _runtime: &mut Runtime) -> Result<Value, EvalError> {
        Err(EvalError::Runtime(format!(
            "undefined loop variable `{var}`"
        )))
    }
}

impl LoopLookup for LoopEnv {
    fn lookup_loop(&self, var: LoopVarId, _runtime: &mut Runtime) -> Result<Value, EvalError> {
        self.lookup_value(var)
            .ok_or_else(|| EvalError::Runtime(format!("undefined loop variable `{var}`")))
    }
}

struct KeyLoopEnv<'a> {
    parent: &'a LoopEnv,
    item_var: LoopVarId,
    item: &'a Value,
}

impl LoopLookup for KeyLoopEnv<'_> {
    fn lookup_loop(&self, var: LoopVarId, runtime: &mut Runtime) -> Result<Value, EvalError> {
        if var == self.item_var {
            Ok(self.item.clone())
        } else {
            self.parent.lookup_loop(var, runtime)
        }
    }
}

struct SliceLoopValues<'a>(&'a [(LoopVarId, Value)]);

impl LoopLookup for SliceLoopValues<'_> {
    fn lookup_loop(&self, var: LoopVarId, _runtime: &mut Runtime) -> Result<Value, EvalError> {
        self.0
            .binary_search_by_key(&var, |&(id, _)| id)
            .ok()
            .map(|idx| self.0[idx].1.clone())
            .ok_or_else(|| EvalError::Runtime(format!("undefined loop variable `{var}`")))
    }
}

struct SliceLoopSignals<'a>(&'a [(LoopVarId, SignalCell)]);

impl LoopLookup for SliceLoopSignals<'_> {
    fn lookup_loop(&self, var: LoopVarId, runtime: &mut Runtime) -> Result<Value, EvalError> {
        let id = self
            .0
            .binary_search_by_key(&var, |&(id, _)| id)
            .ok()
            .map(|idx| self.0[idx].1)
            .ok_or_else(|| EvalError::Runtime(format!("undefined loop variable `{var}`")))?;
        runtime.get(id).clone()
    }
}

/// One rendering-tree edge from a rendering parent instance to a child instance.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct InstanceStep {
    pub(crate) site: CallSite,
    pub(crate) keys: Box<[LoopKey]>,
}

#[derive(Debug)]
enum InstanceIdentityNode {
    Root {
        entry: Option<Arc<Path>>,
        component: Arc<str>,
    },
    Child {
        parent: InstanceIdentity,
        step: InstanceStep,
    },
}

/// Canonical identity of a component instance, comparable across program generations without
/// relying on generation-local `ComponentId`s (RFC 0007 Instance identity).
#[derive(Debug, Clone)]
pub(crate) struct InstanceIdentity(Arc<InstanceIdentityNode>);

impl InstanceIdentity {
    pub(crate) fn root(entry: Option<Arc<Path>>, component: Arc<str>) -> Self {
        Self(Arc::new(InstanceIdentityNode::Root { entry, component }))
    }

    pub(crate) fn child(&self, step: InstanceStep) -> Self {
        Self(Arc::new(InstanceIdentityNode::Child {
            parent: self.clone(),
            step,
        }))
    }

    pub(crate) fn step(&self) -> Option<&InstanceStep> {
        match &*self.0 {
            InstanceIdentityNode::Root { .. } => None,
            InstanceIdentityNode::Child { step, .. } => Some(step),
        }
    }
}

impl PartialEq for InstanceIdentity {
    fn eq(&self, other: &Self) -> bool {
        let mut a = self;
        let mut b = other;
        loop {
            if Arc::ptr_eq(&a.0, &b.0) {
                return true;
            }
            match (&*a.0, &*b.0) {
                (
                    InstanceIdentityNode::Root {
                        entry: ea,
                        component: ca,
                    },
                    InstanceIdentityNode::Root {
                        entry: eb,
                        component: cb,
                    },
                ) => return ea == eb && ca == cb,
                (
                    InstanceIdentityNode::Child {
                        parent: pa,
                        step: sa,
                    },
                    InstanceIdentityNode::Child {
                        parent: pb,
                        step: sb,
                    },
                ) => {
                    if sa != sb {
                        return false;
                    }
                    a = pa;
                    b = pb;
                }
                _ => return false,
            }
        }
    }
}

impl Eq for InstanceIdentity {}

impl Hash for InstanceIdentity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let mut cur = self;
        loop {
            match &*cur.0 {
                InstanceIdentityNode::Root { entry, component } => {
                    0_u8.hash(state);
                    entry.hash(state);
                    component.hash(state);
                    break;
                }
                InstanceIdentityNode::Child { parent, step } => {
                    1_u8.hash(state);
                    step.hash(state);
                    cur = parent;
                }
            }
        }
    }
}

/// Runtime binding of a component's callback `prop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallbackBinding {
    Unbound,
    Bound {
        author: InstanceId,
        action: ActionId,
        /// Instance holding the loop-binding signals read by this action block, when authored
        /// inside a `for` body (the instance created by the call that passes the block).
        loop_holder: Option<InstanceId>,
    },
    /// Host-bound root callback prop; invoking it queues a [`crate::HostEvent`] under the root
    /// prop's name, including when forwarded to child components or `on_click`.
    Host {
        /// `FieldId` of the bound `action` prop on the root component.
        prop: FieldId,
    },
}

/// Shared invocation depth and count budget threaded through an outer action and any callbacks
/// it invokes.
#[derive(Debug, Default)]
struct ActionBudget {
    depth: usize,
    invocations: usize,
}

impl ActionBudget {
    /// Check both limits and reserve one invocation slot before evaluating arguments.
    fn enter_invocation(&mut self) -> Result<(), String> {
        let next_depth = self.depth + 1;
        if next_depth > MAX_CALLBACK_DEPTH {
            return Err(format!(
                "callback invocation depth exceeded maximum ({MAX_CALLBACK_DEPTH})"
            ));
        }
        let next_invocations = self.invocations + 1;
        if next_invocations > MAX_CALLBACK_INVOCATIONS {
            return Err(format!(
                "callback invocations exceeded maximum ({MAX_CALLBACK_INVOCATIONS}) in one action"
            ));
        }
        self.depth = next_depth;
        self.invocations = next_invocations;
        Ok(())
    }

    fn leave_invocation(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }
}

/// Look up the runtime binding of a callback `prop` in the invoking instance.
fn resolve_callback(
    callbacks: &[Option<CallbackBinding>],
    callee: FieldId,
) -> Result<CallbackBinding, String> {
    callbacks
        .get(callee.index())
        .copied()
        .flatten()
        .ok_or_else(|| format!("undefined callback `{callee}`"))
}

pub(crate) type SignalCell = SignalId<Result<Value, EvalError>>;

trait SignalLookup {
    fn lookup(&self, id: FieldId) -> Option<SignalCell>;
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

/// Collect every `FieldId` read anywhere in `expr` (sorted and deduplicated).
fn collect_expr_fields(expr: &TypedExpr, out: &mut Vec<FieldId>) {
    match expr.kind() {
        TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::String(_)
        | TypedExprKind::ParamRead(_)
        | TypedExprKind::LoopRead(_)
        | TypedExprKind::Theme(_)
        | TypedExprKind::None => {}
        TypedExprKind::FieldRead(fid) => out.push(*fid),
        TypedExprKind::Binary { lhs, rhs, .. }
        | TypedExprKind::Compare { lhs, rhs, .. }
        | TypedExprKind::Logical { lhs, rhs, .. } => {
            collect_expr_fields(lhs, out);
            collect_expr_fields(rhs, out);
        }
        TypedExprKind::Unary { operand, .. }
        | TypedExprKind::IntToFloat(operand)
        | TypedExprKind::FieldGet {
            target: operand, ..
        }
        | TypedExprKind::ListLen(operand)
        | TypedExprKind::Some(operand)
        | TypedExprKind::OptionIsSome(operand)
        | TypedExprKind::OptionIsNone(operand) => collect_expr_fields(operand, out),
        TypedExprKind::Template(parts) => {
            for part in parts {
                if let TemplatePart::Field { field, .. } = part {
                    out.push(*field);
                }
            }
        }
        TypedExprKind::List(items) => {
            for item in items {
                collect_expr_fields(item, out);
            }
        }
        TypedExprKind::Record { fields, .. } => {
            for (_, value) in fields {
                collect_expr_fields(value, out);
            }
        }
        TypedExprKind::RecordWith { base, fields } => {
            collect_expr_fields(base, out);
            for (_, value) in fields {
                collect_expr_fields(value, out);
            }
        }
        TypedExprKind::ListAppend { list, item } => {
            collect_expr_fields(list, out);
            collect_expr_fields(item, out);
        }
        TypedExprKind::ListRemoveAt { list, index } => {
            collect_expr_fields(list, out);
            collect_expr_fields(index, out);
        }
        TypedExprKind::ListSetAt { list, index, item } => {
            collect_expr_fields(list, out);
            collect_expr_fields(index, out);
            collect_expr_fields(item, out);
        }
        TypedExprKind::OptionUnwrapOr { option, default } => {
            collect_expr_fields(option, out);
            collect_expr_fields(default, out);
        }
        TypedExprKind::If(if_expr) => {
            for branch in if_expr.branches() {
                collect_expr_fields(branch.condition(), out);
                collect_expr_fields(branch.value(), out);
            }
            collect_expr_fields(if_expr.else_value(), out);
        }
    }
}

/// Collect every `LoopVarId` read anywhere in `expr`.
fn collect_expr_loop_vars(expr: &TypedExpr, out: &mut Vec<LoopVarId>) {
    match expr.kind() {
        TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::String(_)
        | TypedExprKind::FieldRead(_)
        | TypedExprKind::ParamRead(_)
        | TypedExprKind::Theme(_)
        | TypedExprKind::None => {}
        TypedExprKind::LoopRead(var) => out.push(*var),
        TypedExprKind::Binary { lhs, rhs, .. }
        | TypedExprKind::Compare { lhs, rhs, .. }
        | TypedExprKind::Logical { lhs, rhs, .. } => {
            collect_expr_loop_vars(lhs, out);
            collect_expr_loop_vars(rhs, out);
        }
        TypedExprKind::Unary { operand, .. }
        | TypedExprKind::IntToFloat(operand)
        | TypedExprKind::FieldGet {
            target: operand, ..
        }
        | TypedExprKind::ListLen(operand)
        | TypedExprKind::Some(operand)
        | TypedExprKind::OptionIsSome(operand)
        | TypedExprKind::OptionIsNone(operand) => collect_expr_loop_vars(operand, out),
        TypedExprKind::Template(parts) => {
            for part in parts {
                if let TemplatePart::Loop { var, .. } = part {
                    out.push(*var);
                }
            }
        }
        TypedExprKind::List(items) => {
            for item in items {
                collect_expr_loop_vars(item, out);
            }
        }
        TypedExprKind::Record { fields, .. } => {
            for (_, value) in fields {
                collect_expr_loop_vars(value, out);
            }
        }
        TypedExprKind::RecordWith { base, fields } => {
            collect_expr_loop_vars(base, out);
            for (_, value) in fields {
                collect_expr_loop_vars(value, out);
            }
        }
        TypedExprKind::ListAppend { list, item } => {
            collect_expr_loop_vars(list, out);
            collect_expr_loop_vars(item, out);
        }
        TypedExprKind::ListRemoveAt { list, index } => {
            collect_expr_loop_vars(list, out);
            collect_expr_loop_vars(index, out);
        }
        TypedExprKind::ListSetAt { list, index, item } => {
            collect_expr_loop_vars(list, out);
            collect_expr_loop_vars(index, out);
            collect_expr_loop_vars(item, out);
        }
        TypedExprKind::OptionUnwrapOr { option, default } => {
            collect_expr_loop_vars(option, out);
            collect_expr_loop_vars(default, out);
        }
        TypedExprKind::If(if_expr) => {
            for branch in if_expr.branches() {
                collect_expr_loop_vars(branch.condition(), out);
                collect_expr_loop_vars(branch.value(), out);
            }
            collect_expr_loop_vars(if_expr.else_value(), out);
        }
    }
}

/// Collect every `LoopVarId` read anywhere in `action`.
fn collect_action_loop_vars(action: &Action, out: &mut Vec<LoopVarId>) {
    for stmt in action.statements() {
        match stmt {
            ActionStmt::Assign(stmt) => collect_expr_loop_vars(stmt.value(), out),
            ActionStmt::Invoke(inv) => {
                for arg in inv.args() {
                    collect_expr_loop_vars(arg, out);
                }
            }
        }
    }
}

/// Collect every `LoopVarId` read by any argument (value expression or action block) of `call`.
fn collect_call_loop_vars(owner_comp: &Component, call: &CallViewNode, out: &mut Vec<LoopVarId>) {
    for arg in call.args() {
        match arg.value() {
            PropArgValue::Expr(expr) => collect_expr_loop_vars(expr, out),
            PropArgValue::Action(action_id) => {
                collect_action_loop_vars(owner_comp.action(*action_id), out);
            }
            PropArgValue::ForwardCallback(_) => {}
        }
    }
}

fn action_reads_loop_vars(action: &Action) -> bool {
    let mut vars = Vec::new();
    collect_action_loop_vars(action, &mut vars);
    !vars.is_empty()
}

/// Field defaults of every record of a program, evaluated once per generation before any
/// instance exists (RFC 0006 Records, RFC 0007 Limits). Each stored default is charged to the
/// generation's cell and string totals, not to any instance's per-instance string budget, and
/// instances share its allocations at no cost.
#[derive(Debug)]
pub(crate) struct RecordDefaults {
    /// Indexed by record, then by field. `None` for a field without a default.
    fields: Vec<Box<[Option<Value>]>>,
    /// Theme identities of the program generation, indexed by `ThemeId`.
    themes: Box<[ThemeIdentity]>,
    #[cfg(test)]
    eval_count: usize,
}

impl RecordDefaults {
    /// Evaluate every default in the compiler's order, in which a record follows the records
    /// its defaults construct, so each construction finds the values it needs already stored
    /// and no default is evaluated twice.
    fn evaluate(
        program: &ExecutableProgram,
        runtime: &mut Runtime,
        string_budget: &StringMemoryBudget,
    ) -> Result<Self, String> {
        let types = program.types();
        let themes = program
            .themes()
            .iter()
            .map(|theme| ThemeIdentity {
                file: theme.file_arc().cloned(),
                name: Arc::from(theme.name()),
            })
            .collect();
        let mut defaults = Self {
            fields: types
                .records()
                .iter()
                .map(|record| vec![None; record.fields().len()].into_boxed_slice())
                .collect(),
            themes,
            #[cfg(test)]
            eval_count: 0,
        };
        // A default is a constant expression: it reads no field or parameter.
        let no_fields: &[Option<SignalCell>] = &[];
        for &record in types.default_order() {
            let definition = types.record(record);
            for (index, field) in definition.fields().iter().enumerate() {
                let Some(expr) = field.default() else {
                    continue;
                };
                #[cfg(test)]
                {
                    defaults.eval_count += 1;
                }
                let value = eval_expr(
                    expr,
                    runtime,
                    no_fields,
                    &[],
                    &NoLoops,
                    string_budget,
                    &defaults,
                )
                .and_then(|value| string_budget.commit_retained_value(value, None))
                .map_err(|err| {
                    format!(
                        "default of field `{}` of record `{}` failed: {err}",
                        field.name(),
                        definition.name()
                    )
                })?;
                defaults.fields[record.index()][index] = Some(value);
            }
        }
        Ok(defaults)
    }

    pub(crate) fn of(&self, record: RecordId) -> Result<&[Option<Value>], EvalError> {
        self.fields
            .get(record.index())
            .map(|fields| &**fields)
            .ok_or_else(|| EvalError::Runtime("unknown record type".to_string()))
    }

    pub(crate) fn theme(&self, id: ThemeId) -> Result<ThemeIdentity, EvalError> {
        self.themes
            .get(id.index())
            .cloned()
            .ok_or_else(|| EvalError::Runtime(format!("unknown theme `{id}`")))
    }
}

/// Default values of every context of a program, evaluated once per generation after record
/// defaults and before any instance exists (RFC 0007 Context, RFC 0007 Limits). Each stored
/// default, including the type default for a context without a default expression, is charged to
/// the generation's cell and string totals, not to any instance's per-instance string budget, and
/// instances share its allocations at no cost.
#[derive(Debug)]
pub(crate) struct ContextDefaults {
    /// Read-only runtime signal holding each context's stored default, indexed by `ContextId`.
    signals: Box<[SignalCell]>,
    #[cfg(test)]
    eval_count: usize,
}

impl ContextDefaults {
    fn evaluate(
        program: &ExecutableProgram,
        runtime: &mut Runtime,
        string_budget: &StringMemoryBudget,
        record_defaults: &RecordDefaults,
    ) -> Result<Self, String> {
        let no_fields: &[Option<SignalCell>] = &[];
        let mut signals = Vec::with_capacity(program.contexts().len());
        #[cfg(test)]
        let mut eval_count = 0usize;
        for context in program.contexts() {
            #[cfg(test)]
            {
                eval_count += 1;
            }
            let value = match context.default() {
                Some(expr) => eval_expr(
                    expr,
                    runtime,
                    no_fields,
                    &[],
                    &NoLoops,
                    string_budget,
                    record_defaults,
                ),
                None => default_value(context.ty(), record_defaults).and_then(|value| {
                    value.ok_or_else(|| {
                        EvalError::Runtime(format!(
                            "context `{}` has no default value",
                            context.name()
                        ))
                    })
                }),
            }
            .and_then(|value| string_budget.commit_retained_value(value, None))
            .map_err(|err| format!("default of context `{}` failed: {err}", context.name()))?;
            signals.push(runtime.create_signal(Ok(value)));
        }
        Ok(Self {
            signals: signals.into_boxed_slice(),
            #[cfg(test)]
            eval_count,
        })
    }

    fn signal(&self, id: ContextId) -> Option<SignalCell> {
        self.signals.get(id.index()).copied()
    }
}

/// Table of context providers visible to an instance's rendered children, shared via [`Rc`]
/// whenever an instance provides no contexts of its own.
pub(crate) type ProviderTable = Rc<HashMap<ContextId, SignalCell>>;

/// Size of a list or record that holds `items`: one per item plus the size of each.
pub(crate) fn compound_size(items: &[Value]) -> usize {
    items
        .iter()
        .fold(items.len(), |size, item| size.saturating_add(item.size()))
}

/// The default value of a type (RFC 0006 Type syntax), or `None` for a type without one: a
/// record with a field that declares no default, or a callback, which holds no value.
fn default_value(ty: ValueType, defaults: &RecordDefaults) -> Result<Option<Value>, EvalError> {
    Ok(Some(match ty {
        ValueType::Int => Value::Int(0),
        ValueType::Float => Value::Float(0.0),
        ValueType::String => Value::String(SharedStr::empty()),
        ValueType::Bool => Value::Bool(false),
        ValueType::List(_) => Value::List(Compound::new(Vec::new(), 0)),
        ValueType::Option(_) => Value::None,
        ValueType::Record(record) => {
            let stored: Option<Vec<Value>> = defaults.of(record)?.iter().cloned().collect();
            let Some(items) = stored else {
                return Ok(None);
            };
            let size = compound_size(&items);
            check_value_size(size)?;
            Value::Record(Compound::new(items, size))
        }
        ValueType::Action(_) | ValueType::Theme => return Ok(None),
    }))
}

struct StringMemo {
    owner: InstanceId,
    id: SignalCell,
    calculation: Rc<MemoCalculation>,
}

enum MemoExprSource {
    Derived {
        component_id: ComponentId,
        field_id: FieldId,
    },
    PropArg {
        owner_component_id: ComponentId,
        call_node: NodeId,
        arg_index: usize,
    },
    Provide {
        component_id: ComponentId,
        provide_index: usize,
    },
    Theme {
        component_id: ComponentId,
    },
}

struct MemoCalculation {
    program: Arc<ExecutableProgram>,
    defaults: Arc<RecordDefaults>,
    source: MemoExprSource,
    inputs: Box<[(FieldId, SignalCell)]>,
    loop_inputs: Box<[(LoopVarId, SignalCell)]>,
    cached_string: RefCell<Option<ExclusiveSlotRef>>,
}

struct StringProjection {
    bytes: Option<usize>,
    pins_target: bool,
    grows: bool,
}

impl MemoCalculation {
    fn expr(&self) -> Option<&TypedExpr> {
        match self.source {
            MemoExprSource::Derived {
                component_id,
                field_id,
            } => self.program.component(component_id).field(field_id).init(),
            MemoExprSource::PropArg {
                owner_component_id,
                call_node,
                arg_index,
            } => match self
                .program
                .component(owner_component_id)
                .node(call_node)
                .as_call()?
                .args()
                .get(arg_index)?
                .value()
            {
                PropArgValue::Expr(expr) => Some(expr),
                PropArgValue::Action(_) | PropArgValue::ForwardCallback(_) => None,
            },
            MemoExprSource::Provide {
                component_id,
                provide_index,
            } => self
                .program
                .component(component_id)
                .provides()
                .get(provide_index)
                .map(Provide::expr),
            MemoExprSource::Theme { component_id } => self
                .program
                .component(component_id)
                .theme()
                .map(ThemeMember::expr),
        }
    }

    /// Measure UTF-8 bytes without materializing dirty string memos or acquiring their buffers.
    /// Memos are registered in dependency order across the generation, so only settled strings
    /// and scalars need a read.
    fn projected_bytes(
        &self,
        rt: &mut Runtime,
        projections: &HashMap<UntypedSignalId, StringProjection>,
        max_single: usize,
    ) -> Option<usize> {
        let expr = self.expr()?;
        let mut signal_bytes = |id: SignalCell| {
            if let Some(projected) = projections.get(&id.untyped()) {
                return projected.bytes;
            }
            match rt.get(id).as_ref().ok()? {
                Value::String(s) => Some(s.as_str().len()),
                Value::Int(v) => Some(v.to_string().len()),
                Value::Float(v) => Some(v.to_string().len()),
                Value::Bool(v) => Some(v.to_string().len()),
                Value::Theme(_)
                | Value::List(_)
                | Value::Record(_)
                | Value::None
                | Value::Some(_) => None,
            }
        };
        let lookup_loop = |var: LoopVarId| {
            self.loop_inputs
                .binary_search_by_key(&var, |&(id, _)| id)
                .ok()
                .map(|idx| self.loop_inputs[idx].1)
        };
        match expr.kind() {
            TypedExprKind::FieldRead(field_id) => signal_bytes(self.inputs.lookup(*field_id)?),
            TypedExprKind::LoopRead(var) => signal_bytes(lookup_loop(*var)?),
            TypedExprKind::String(lit) => (lit.len() <= max_single).then_some(lit.len()),
            TypedExprKind::Template(parts) => parts.iter().try_fold(0_usize, |sum, part| {
                let len = match part {
                    TemplatePart::Literal(s) => s.len(),
                    TemplatePart::Field { field, .. } => signal_bytes(self.inputs.lookup(*field)?)?,
                    TemplatePart::Loop { var, .. } => signal_bytes(lookup_loop(*var)?)?,
                    TemplatePart::Param { .. } => return None,
                };
                sum.checked_add(len).filter(|&n| n <= max_single)
            }),
            _ => None,
        }
    }
}

/// One live component instance inside a generation's instance tree.
pub(crate) struct Instance {
    pub(crate) component_id: ComponentId,
    pub(crate) scope: ScopeId,
    pub(crate) signals: Vec<Option<SignalCell>>,
    pub(crate) loop_bindings: Box<[(LoopVarId, SignalCell)]>,
    pub(crate) callbacks: Vec<Option<CallbackBinding>>,
    pub(crate) providers: ProviderTable,
    pub(crate) theme_source: Option<SignalCell>,
    pub(crate) rendering_parent: Option<InstanceId>,
    pub(crate) owner: Option<InstanceId>,
    pub(crate) call_node: Option<NodeId>,
    pub(crate) identity: InstanceIdentity,
    pub(crate) depth: usize,
    pub(crate) string_budget: StringMemoryBudget,
    pub(crate) children: HashMap<InstanceStep, InstanceId>,
}

/// Open staged frame preparation owned by a [`LiveComponent`] between [`prepare_frame`] and
/// submission commit or abandon.
struct Preparation {
    /// Provisional instances created during this preparation, in creation order.
    provisional: Vec<InstanceId>,
    /// All instances reached during this preparation (ROOT, surviving members, and provisionals).
    reached: HashSet<InstanceId>,
    /// Postorder of all rendered instances (children before parents, siblings in rendered order).
    postorder: Vec<InstanceId>,
    /// Previous values of surviving loop-binding signals modified during this preparation.
    saved_bindings: Vec<(SignalCell, Value)>,
}

/// Result of committing a staged frame preparation and running its lifecycle hooks.
#[derive(Debug, Default)]
pub(crate) struct CommitReport {
    /// Errors from failing lifecycle hooks, in the order the hooks ran.
    pub(crate) errors: Vec<String>,
    /// Whether any hook (directly or through a callback) executed a state assignment.
    pub(crate) wrote_state: bool,
}

/// Live reactive program generation owning one [`Runtime`], shared record defaults,
/// generation-wide retained-value budgets, and the live component instance tree rooted at the
/// entry component.
pub struct LiveComponent {
    pub(crate) program: Arc<ExecutableProgram>,
    pub(crate) component_id: ComponentId,
    component_keys: Box<[ComponentKey]>,
    pub(crate) runtime: Runtime,
    pub(crate) instances: InstanceTable,
    pub(crate) instances_by_identity: HashMap<InstanceIdentity, InstanceId>,
    /// Postorder of the last submitted instance tree (empty until the first commit).
    submitted_postorder: Vec<InstanceId>,
    /// Identities mounted in the old generation's last submitted tree when this generation is a
    /// hot-reload candidate; consumed on the candidate's first commit so surviving identities do
    /// not run `on_mount`.
    prior_mounted_identities: Option<HashSet<InstanceIdentity>>,
    /// Currently open staged frame preparation, if any.
    preparation: Option<Preparation>,
    string_memos: Vec<StringMemo>,
    /// Root instance's retained-string budget (also carries the generation budget and default
    /// per-instance limits inherited by child instances and reload candidates).
    pub(crate) string_budget: StringMemoryBudget,
    /// Stored record field defaults of this generation, evaluated once before any instance exists.
    defaults: Arc<RecordDefaults>,
    /// Stored context defaults of this generation, evaluated once after record defaults and
    /// before any instance exists.
    context_defaults: Arc<ContextDefaults>,
    /// Shared empty provider table for the root instance (and any descendant chain that provides
    /// nothing).
    empty_providers: ProviderTable,
    /// Resolved token tables of every theme declared in this generation, keyed by identity.
    theme_values: HashMap<ThemeIdentity, ThemeValues>,
    /// Reactive epoch bumped whenever tracked string or cell memory is released in this
    /// generation, allowing quota-failed memos across all instances to re-evaluate once space
    /// frees up.
    quota_epoch: SignalId<u64>,
    last_synced_release_epoch: u64,
    /// Host-written root prop names, bound root callback names, and stopped-patch flags (RFC 0010).
    pub(crate) host_state: HostRootState,
    #[cfg(test)]
    pub(crate) memo_capture_count: usize,
    #[cfg(test)]
    pub(crate) memo_recompute_counts: HashMap<String, Arc<AtomicUsize>>,
}

impl LiveComponent {
    pub fn new(program: Arc<ExecutableProgram>, component_id: ComponentId) -> Result<Self, String> {
        Self::new_with_host(program, component_id, HostSetup::default())
    }

    /// Create the root component instance with host-supplied initial root prop values and callback
    /// bindings (RFC 0010).
    pub fn new_with_host(
        program: Arc<ExecutableProgram>,
        component_id: ComponentId,
        setup: HostSetup,
    ) -> Result<Self, String> {
        let entry = program.entry_file().map(Arc::<Path>::from);
        Self::instantiate_entry_with_host(
            program,
            component_id,
            entry,
            StringMemoryBudget::new(
                DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
                DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
            ),
            HashMap::new(),
            setup,
        )
    }

    #[cfg(test)]
    pub(crate) fn new_with_host_and_budget(
        program: Arc<ExecutableProgram>,
        component_id: ComponentId,
        string_budget: StringMemoryBudget,
        setup: HostSetup,
    ) -> Result<Self, String> {
        let entry = program.entry_file().map(Arc::<Path>::from);
        Self::instantiate_entry_with_host(
            program,
            component_id,
            entry,
            string_budget,
            HashMap::new(),
            setup,
        )
    }

    #[cfg(test)]
    pub(crate) fn new_with_string_limits(
        program: Arc<ExecutableProgram>,
        component_id: ComponentId,
        max_single_bytes: usize,
        max_total_bytes: usize,
    ) -> Result<Self, String> {
        let entry = program.entry_file().map(Arc::<Path>::from);
        Self::instantiate_entry(
            program,
            component_id,
            entry,
            StringMemoryBudget::new(max_single_bytes, max_total_bytes),
            HashMap::new(),
        )
    }

    pub(crate) fn component(&self) -> &Component {
        self.program.component(self.component_id)
    }

    pub(crate) fn instance_component_id(&self, instance_id: InstanceId) -> ComponentId {
        self.instances.get(instance_id).component_id
    }

    pub(crate) fn instance_call_site(
        &self,
        instance_id: InstanceId,
    ) -> Option<(InstanceId, NodeId)> {
        let inst = self.instances.get(instance_id);
        Some((inst.owner?, inst.call_node?))
    }

    /// Resolve the active theme identity (or `None` for the built-in theme) and token values of
    /// `instance_id`.
    pub(crate) fn active_theme(
        &mut self,
        instance_id: InstanceId,
    ) -> Result<(Option<ThemeIdentity>, ThemeValues), String> {
        let Some(sig_id) = self.instances.get(instance_id).theme_source else {
            return Ok((None, ThemeValues::BUILTIN));
        };
        let value = self.eval_with_reclaim(instance_id, |rt, _, _, _| rt.get(sig_id).clone())?;
        let Value::Theme(identity) = value else {
            return Err(format!("active theme expected `theme`, found `{value}`"));
        };
        let values = self
            .theme_values
            .get(&identity)
            .copied()
            .ok_or_else(|| format!("unknown active theme `{}`", identity.name))?;
        Ok((Some(identity), values))
    }

    pub(crate) fn has_open_preparation(&self) -> bool {
        self.preparation.is_some()
    }

    /// Open a new staged frame preparation, abandoning any already-open preparation first.
    pub(crate) fn open_preparation(&mut self) {
        if self.preparation.is_some() {
            self.abandon_preparation();
        }
        let mut reached = HashSet::new();
        reached.insert(InstanceId::ROOT);
        self.preparation = Some(Preparation {
            provisional: Vec::new(),
            reached,
            postorder: Vec::new(),
            saved_bindings: Vec::new(),
        });
    }

    /// Record an instance in the open preparation's postorder (children before parents, siblings
    /// in rendered order).
    pub(crate) fn record_instance_postorder(&mut self, id: InstanceId) {
        self.preparation
            .as_mut()
            .expect("open preparation")
            .postorder
            .push(id);
    }

    /// Record every instance identity mounted in `old`'s last submitted tree so this reload
    /// candidate does not run `on_mount` for surviving identities on its first commit.
    pub(crate) fn record_prior_mounted_from(&mut self, old: &Self) {
        self.prior_mounted_identities = Some(
            old.submitted_postorder
                .iter()
                .map(|&id| old.instances.get(id).identity.clone())
                .collect(),
        );
    }

    /// Commit the open staged preparation on a successful frame submission:
    /// 1. Compute unreached members of the previous submitted tree in its postorder.
    /// 2. Run `on_unmount` hooks of removed instances while all removed instances remain alive.
    /// 3. Dispose removed instances children first.
    /// 4. Replace `submitted_postorder` with the preparation's postorder.
    /// 5. Run `on_mount` hooks of newly added instances in the new postorder.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn commit_preparation(&mut self) -> CommitReport {
        let mut ignored = HostEventQueue::new();
        self.commit_preparation_with_events(&mut ignored)
    }

    /// Commit the open staged preparation on a successful frame submission, collecting any host
    /// events queued by `on_unmount` and `on_mount` hooks into `host_events` in invocation order.
    pub(crate) fn commit_preparation_with_events(
        &mut self,
        host_events: &mut HostEventQueue,
    ) -> CommitReport {
        let Some(prep) = self.preparation.take() else {
            return CommitReport::default();
        };
        drop(prep.saved_bindings);
        self.sync_quota_epoch();
        let prior_mounted = self.prior_mounted_identities.take();

        let removed: Vec<InstanceId> = self
            .submitted_postorder
            .iter()
            .copied()
            .filter(|id| !prep.reached.contains(id))
            .collect();

        let mut report = CommitReport::default();

        for &id in &removed {
            let comp_id = self.instances.get(id).component_id;
            if let Some(action_id) = self.program.component(comp_id).on_unmount() {
                let (res, wrote) = self.run_action_tracked(id, action_id, &[], &[], host_events);
                report.wrote_state |= wrote;
                if let Err(err) = res {
                    report.errors.push(err);
                }
            }
        }

        if !removed.is_empty() {
            self.dispose_instances(&removed);
            self.sync_quota_epoch();
        }

        let prev_submitted: HashSet<InstanceId> =
            std::mem::replace(&mut self.submitted_postorder, prep.postorder)
                .into_iter()
                .collect();
        let added: Vec<InstanceId> = self
            .submitted_postorder
            .iter()
            .copied()
            .filter(|id| {
                if prev_submitted.contains(id) {
                    return false;
                }
                if let Some(prior) = &prior_mounted {
                    if prior.contains(&self.instances.get(*id).identity) {
                        return false;
                    }
                }
                true
            })
            .collect();
        drop(prior_mounted);

        for id in added {
            let comp_id = self.instances.get(id).component_id;
            if let Some(action_id) = self.program.component(comp_id).on_mount() {
                let (res, wrote) = self.run_action_tracked(id, action_id, &[], &[], host_events);
                report.wrote_state |= wrote;
                if let Err(err) = res {
                    report.errors.push(err);
                }
            }
        }

        self.sync_quota_epoch();
        report
    }

    /// Abandon the open staged preparation without changing membership:
    /// dispose provisional instances in reverse creation order (children before parents) and
    /// restore every changed surviving loop binding in reverse order.
    pub(crate) fn abandon_preparation(&mut self) {
        let Some(mut prep) = self.preparation.take() else {
            return;
        };
        if !prep.provisional.is_empty() {
            prep.provisional.reverse();
            self.dispose_instances(&prep.provisional);
        }
        if !prep.saved_bindings.is_empty() {
            self.runtime.batch(|rt| {
                for (sig_id, old_val) in prep.saved_bindings.drain(..).rev() {
                    rt.set(sig_id, Ok(old_val));
                }
            });
        }
        self.sync_quota_epoch();
    }

    /// Dispose a set of instances ordered children before parents so each scope is disposed
    /// exactly once and no memo of a disposed instance remains reachable by quota reclaim.
    fn dispose_instances(&mut self, ids_postorder: &[InstanceId]) {
        if ids_postorder.is_empty() {
            return;
        }
        let disposed: HashSet<InstanceId> = ids_postorder.iter().copied().collect();
        self.string_memos
            .retain(|memo| !disposed.contains(&memo.owner));
        for &id in ids_postorder {
            let inst = self.instances.remove(id);
            let removed_ident = self.instances_by_identity.remove(&inst.identity);
            debug_assert_eq!(removed_ident, Some(id));
            if let (Some(parent_id), Some(step)) = (inst.rendering_parent, inst.identity.step()) {
                let removed_child = self.instances.get_mut(parent_id).children.remove(step);
                debug_assert_eq!(removed_child, Some(id));
            }
            self.runtime.dispose_scope(inst.scope);
        }
    }

    #[cfg(test)]
    pub(crate) fn live_instance_count(&self) -> usize {
        self.instances.live_count()
    }

    #[cfg(test)]
    pub(crate) fn instance(&self, id: InstanceId) -> &Instance {
        self.instances.get(id)
    }

    #[cfg(test)]
    pub(crate) fn is_instance_alive(&self, id: InstanceId) -> bool {
        self.instances.is_alive(id)
    }

    #[cfg(test)]
    pub(crate) fn string_memo_owners(&self) -> Vec<InstanceId> {
        self.string_memos.iter().map(|m| m.owner).collect()
    }

    #[cfg(test)]
    pub(crate) fn instantiate(
        program: Arc<ExecutableProgram>,
        component_id: ComponentId,
        string_budget: StringMemoryBudget,
        preserved: HashMap<String, Value>,
    ) -> Result<Self, String> {
        let entry = program.entry_file().map(Arc::<Path>::from);
        Self::instantiate_entry(program, component_id, entry, string_budget, preserved)
    }

    #[cfg(test)]
    pub(crate) fn instantiate_entry(
        program: Arc<ExecutableProgram>,
        component_id: ComponentId,
        entry: Option<Arc<Path>>,
        string_budget: StringMemoryBudget,
        preserved: HashMap<String, Value>,
    ) -> Result<Self, String> {
        Self::instantiate_entry_inner(
            program,
            component_id,
            entry,
            string_budget,
            preserved,
            HashMap::new(),
            HostValueMap::default(),
            HostRootState::default(),
        )
    }

    pub(crate) fn instantiate_entry_with_host(
        program: Arc<ExecutableProgram>,
        component_id: ComponentId,
        entry: Option<Arc<Path>>,
        string_budget: StringMemoryBudget,
        preserved: HashMap<String, Value>,
        setup: HostSetup,
    ) -> Result<Self, String> {
        let mut values_guard = HostValuesGuard::new(setup.values);
        let mut host_state = HostRootState::default();
        for name in setup.bindings {
            let field =
                lookup_root_prop(&program, component_id, &name).map_err(|err| err.to_string())?;
            if !matches!(field.ty(), ValueType::Action(_)) {
                return Err(HostError::NonActionPropBinding { prop: name }.to_string());
            }
            if !host_state.bound_callbacks.insert(name.clone()) {
                return Err(HostError::DuplicateBinding { prop: name }.to_string());
            }
        }
        let mut initial_host_values = HostValueMap::default();
        while let Some((name, value)) = values_guard.next() {
            let field = match lookup_root_prop(&program, component_id, &name) {
                Ok(field) => field,
                Err(err) => {
                    release_host_value(value);
                    return Err(err.to_string());
                }
            };
            if matches!(field.ty(), ValueType::Action(_)) {
                release_host_value(value);
                return Err(HostError::ActionPropValue { prop: name }.to_string());
            }
            host_state.written_props.insert(name.clone());
            initial_host_values.insert(name, value);
        }
        Self::instantiate_entry_inner(
            program,
            component_id,
            entry,
            string_budget,
            preserved,
            HashMap::new(),
            initial_host_values,
            host_state,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn instantiate_entry_inner(
        program: Arc<ExecutableProgram>,
        component_id: ComponentId,
        entry: Option<Arc<Path>>,
        string_budget: StringMemoryBudget,
        preserved: HashMap<String, Value>,
        preserved_root_props: HashMap<String, Value>,
        host_initial_props: HostValueMap,
        host_state: HostRootState,
    ) -> Result<Self, String> {
        let mut runtime = Runtime::new();
        let quota_epoch = runtime.create_signal(0_u64);
        // Stored defaults belong to the generation: charge their cells and string bytes to the
        // generation's totals without charging the root instance's per-instance string budget.
        let defaults_budget = string_budget.for_generation_defaults();
        // Record field defaults come first: evaluated once per generation before any instance
        // exists, even for records that are never used.
        let defaults = Arc::new(RecordDefaults::evaluate(
            &program,
            &mut runtime,
            &defaults_budget,
        )?);
        // Context defaults follow immediately after record defaults and before any instance
        // exists, even for contexts that are never used.
        let context_defaults = Arc::new(ContextDefaults::evaluate(
            &program,
            &mut runtime,
            &defaults_budget,
            &defaults,
        )?);
        let empty_providers = Rc::new(HashMap::new());
        let theme_values: HashMap<ThemeIdentity, ThemeValues> = defaults
            .themes
            .iter()
            .zip(program.themes())
            .map(|(identity, theme)| (identity.clone(), *theme.values()))
            .collect();
        let component_keys: Box<[ComponentKey]> = program
            .components()
            .iter()
            .map(ComponentKey::from_component)
            .collect();
        let root_name = Arc::<str>::from(program.component(component_id).name());
        let root_identity = InstanceIdentity::root(entry, root_name);
        let last_synced_release_epoch = string_budget.release_epoch();
        let bound_root_callbacks = host_state.bound_callbacks.clone();

        let mut live = Self {
            program,
            component_id,
            component_keys,
            runtime,
            instances: InstanceTable::new(),
            instances_by_identity: HashMap::new(),
            submitted_postorder: Vec::new(),
            prior_mounted_identities: None,
            preparation: None,
            string_memos: Vec::new(),
            string_budget: string_budget.clone(),
            defaults,
            context_defaults,
            empty_providers,
            theme_values,
            quota_epoch,
            last_synced_release_epoch,
            host_state,
            #[cfg(test)]
            memo_capture_count: 0,
            #[cfg(test)]
            memo_recompute_counts: HashMap::new(),
        };

        let root_id = live.instances.reserve();
        debug_assert_eq!(root_id, InstanceId::ROOT);
        let root_instance = match live.create_instance(
            root_id,
            component_id,
            None,
            None,
            None,
            root_identity.clone(),
            1,
            string_budget,
            preserved,
            preserved_root_props,
            host_initial_props,
            Some(&bound_root_callbacks),
            Vec::new(),
        ) {
            Ok(inst) => inst,
            Err(err) => {
                live.instances.cancel_reserved(root_id);
                return Err(err);
            }
        };
        live.instances.fill_reserved(root_id, root_instance);
        live.instances_by_identity.insert(root_identity, root_id);
        live.last_synced_release_epoch = live.string_budget.release_epoch();
        Ok(live)
    }

    fn retain_value_with_reclaim(
        &mut self,
        budget: &StringMemoryBudget,
        value: Value,
    ) -> Result<Value, String> {
        if value.is_already_retained() {
            return Ok(value);
        }
        self.sync_quota_epoch();
        let max_waves = self.string_memos.len().saturating_mul(2).saturating_add(4);
        let mut waves = 0_usize;
        let mut candidates = Vec::new();
        let max_single = self.string_budget.max_single_bytes;
        loop {
            match budget.commit_retained_value(value.clone(), None) {
                Ok(retained) => return Ok(retained),
                Err(EvalError::RetainedQuota(msg)) if waves < max_waves => {
                    waves += 1;
                    if try_reclaim_string_quota(
                        &mut self.runtime,
                        &self.string_memos,
                        &self.string_budget.generation,
                        max_single,
                        self.quota_epoch,
                        &mut self.last_synced_release_epoch,
                        None,
                        &mut candidates,
                    ) {
                        continue;
                    }
                    return Err(msg);
                }
                Err(err) => return Err(err.into_message()),
            }
        }
    }

    fn retain_key_with_reclaim(
        &mut self,
        budget: &StringMemoryBudget,
        key: LoopKey,
    ) -> Result<LoopKey, String> {
        if key.is_already_retained() {
            return Ok(key);
        }
        match key {
            LoopKey::Int(n) => Ok(LoopKey::Int(n)),
            LoopKey::String(s) => match self.retain_value_with_reclaim(budget, Value::String(s))? {
                Value::String(retained) => Ok(LoopKey::String(retained)),
                _ => unreachable!("retaining a string always returns a string"),
            },
        }
    }

    /// Retain the enclosing loop keys in `env` outermost first against `budget`, writing each
    /// newly retained key back into its frame so later retentions in the same iteration share it.
    fn retain_env_keys(
        &mut self,
        env: &LoopEnv,
        budget: &StringMemoryBudget,
    ) -> Result<Box<[LoopKey]>, String> {
        if env.is_empty() {
            return Ok(Box::new([]));
        }
        let frames = env.frames_outermost_first();
        let mut keys = Vec::new();
        for frame in frames {
            let Some(key_cell) = frame.key.as_ref() else {
                continue;
            };
            let raw = key_cell.borrow().clone();
            let retained = if raw.is_already_retained() {
                raw
            } else {
                let retained = self.retain_key_with_reclaim(budget, raw.clone())?;
                *key_cell.borrow_mut() = retained.clone();
                if let (LoopKey::String(old_k), LoopKey::String(new_k)) = (&raw, &retained) {
                    let mut item = frame.item.borrow_mut();
                    if matches!(&*item, Value::String(s) if s.ptr_eq(old_k)) {
                        *item = Value::String(new_k.clone());
                    }
                }
                retained
            };
            keys.push(retained);
        }
        Ok(keys.into_boxed_slice())
    }

    /// Retain loop variable `var` from `env` against `budget`, writing a newly retained item back
    /// into its frame so later retentions in the same iteration share it.
    fn retain_env_var(
        &mut self,
        env: &LoopEnv,
        var: LoopVarId,
        budget: &StringMemoryBudget,
    ) -> Result<Value, String> {
        let frame = env
            .find_frame(var)
            .ok_or_else(|| format!("undefined loop variable `{var}`"))?;
        if frame.index_var == Some(var) {
            return Ok(Value::Int(frame.index));
        }
        let raw = frame.item.borrow().clone();
        if raw.is_already_retained() {
            return Ok(raw);
        }
        let retained = self.retain_value_with_reclaim(budget, raw.clone())?;
        *frame.item.borrow_mut() = retained.clone();
        if let (Value::String(old_s), Value::String(new_s)) = (&raw, &retained) {
            if let Some(key_cell) = frame.key.as_ref() {
                let mut key = key_cell.borrow_mut();
                if matches!(&*key, LoopKey::String(k) if k.ptr_eq(old_s)) {
                    *key = LoopKey::String(new_s.clone());
                }
            }
        }
        Ok(retained)
    }

    /// Retain the enclosing loop keys in `env` for a `ScrollView` occurrence, charging `owner`'s
    /// budget and sharing retained allocations back into `env` (RFC 0011 Retained identities).
    pub(crate) fn retain_scroll_view_keys(
        &mut self,
        owner: InstanceId,
        env: &LoopEnv,
    ) -> Result<Box<[LoopKey]>, String> {
        if env.is_empty() {
            return Ok(Box::new([]));
        }
        let owner_budget = self.instances.get(owner).string_budget.clone();
        self.retain_env_keys(env, &owner_budget)
    }

    /// Retain the enclosing loop keys and any loop variables read by `action_id` for a button
    /// hit entry, charging `owner`'s budget and sharing retained allocations back into `env`.
    pub(crate) fn retain_button_loops(
        &mut self,
        owner: InstanceId,
        env: &LoopEnv,
        action_id: Option<ActionId>,
    ) -> Result<RetainedButtonLoops, String> {
        if env.is_empty() {
            return Ok((Box::new([]), Box::new([])));
        }
        let owner_budget = self.instances.get(owner).string_budget.clone();
        let keys = self.retain_env_keys(env, &owner_budget)?;
        let Some(action_id) = action_id else {
            return Ok((keys, Box::new([])));
        };
        let owner_comp_id = self.instances.get(owner).component_id;
        let mut loop_vars = Vec::new();
        collect_action_loop_vars(
            self.program.component(owner_comp_id).action(action_id),
            &mut loop_vars,
        );
        loop_vars.sort_unstable();
        loop_vars.dedup();
        let mut values = Vec::with_capacity(loop_vars.len());
        for var in loop_vars {
            let retained = self.retain_env_var(env, var, &owner_budget)?;
            values.push((var, retained));
        }
        Ok((keys, values.into_boxed_slice()))
    }

    /// Retain the enclosing loop keys and any loop or pattern variables read by a `TextInput`'s
    /// `value` expression, `on_change`, or `on_submit` actions, charging `owner`'s budget and
    /// sharing retained allocations back into `env` (RFC 0011 Retained identities).
    pub(crate) fn retain_text_input_loops(
        &mut self,
        owner: InstanceId,
        env: &LoopEnv,
        value_expr: &TypedExpr,
        on_change: Option<ActionId>,
        on_submit: Option<ActionId>,
    ) -> Result<RetainedButtonLoops, String> {
        if env.is_empty() {
            return Ok((Box::new([]), Box::new([])));
        }
        let owner_budget = self.instances.get(owner).string_budget.clone();
        let keys = self.retain_env_keys(env, &owner_budget)?;
        let owner_comp_id = self.instances.get(owner).component_id;
        let owner_comp = self.program.component(owner_comp_id);
        let mut loop_vars = Vec::new();
        collect_expr_loop_vars(value_expr, &mut loop_vars);
        if let Some(action_id) = on_change {
            collect_action_loop_vars(owner_comp.action(action_id), &mut loop_vars);
        }
        if let Some(action_id) = on_submit {
            collect_action_loop_vars(owner_comp.action(action_id), &mut loop_vars);
        }
        loop_vars.sort_unstable();
        loop_vars.dedup();
        let mut values = Vec::with_capacity(loop_vars.len());
        for var in loop_vars {
            let retained = self.retain_env_var(env, var, &owner_budget)?;
            values.push((var, retained));
        }
        Ok((keys, values.into_boxed_slice()))
    }

    /// Look up or provisionally create the child instance rendered at `rendering_parent` for
    /// `(owner, call_node)` with the keys and bindings of `env`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ensure_child_instance(
        &mut self,
        rendering_parent: InstanceId,
        owner: InstanceId,
        call_node: NodeId,
        callee: ComponentId,
        site_ordinal: usize,
        env: &LoopEnv,
        migration: Option<&mut MigrationContext<'_>>,
    ) -> Result<InstanceId, String> {
        let owner_comp_id = self.instances.get(owner).component_id;
        let site = CallSite {
            owner: self.component_keys[owner_comp_id.index()].clone(),
            callee: self.component_keys[callee.index()].clone(),
            site_ordinal,
        };
        let lookup_step = InstanceStep {
            site: site.clone(),
            keys: env.keys_outermost_first(),
        };
        if let Some(&existing_id) = self
            .instances
            .get(rendering_parent)
            .children
            .get(&lookup_step)
        {
            self.preparation
                .as_mut()
                .expect("open preparation")
                .reached
                .insert(existing_id);
            let bindings: Vec<(LoopVarId, SignalCell)> =
                self.instances.get(existing_id).loop_bindings.to_vec();
            if !bindings.is_empty() {
                let budget = self.instances.get(existing_id).string_budget.clone();
                for (var, sig_id) in bindings {
                    let current_val = self
                        .runtime
                        .get(sig_id)
                        .clone()
                        .map_err(EvalError::into_message)?;
                    let env_val = env
                        .lookup_value(var)
                        .ok_or_else(|| format!("undefined loop variable `{var}`"))?;
                    if current_val.same_binding(&env_val) {
                        continue;
                    }
                    let retained = self.retain_env_var(env, var, &budget)?;
                    self.preparation
                        .as_mut()
                        .expect("open preparation")
                        .saved_bindings
                        .push((sig_id, current_val));
                    self.runtime.set(sig_id, Ok(retained));
                }
            }
            return Ok(existing_id);
        }

        let next_depth = self.instances.get(rendering_parent).depth + 1;
        if next_depth > MAX_INSTANCE_DEPTH {
            return Err(format!(
                "instance depth exceeded maximum ({MAX_INSTANCE_DEPTH})"
            ));
        }
        if self.instances.live_count() >= MAX_INSTANCES_PER_GENERATION {
            return Err(format!(
                "live component instances exceeded maximum ({MAX_INSTANCES_PER_GENERATION})"
            ));
        }

        let child_budget = self.string_budget.new_instance_budget();
        let retained_keys = self.retain_env_keys(env, &child_budget)?;
        let retained_step = InstanceStep {
            site,
            keys: retained_keys,
        };
        let identity = self
            .instances
            .get(rendering_parent)
            .identity
            .child(retained_step.clone());
        let preserved = match migration {
            Some(ctx) => {
                ctx.extract_migrated_state(&identity, &self.program, callee, &child_budget)?
            }
            None => HashMap::new(),
        };

        let mut call_loop_vars = Vec::new();
        {
            let owner_comp = self.program.component(owner_comp_id);
            let call = owner_comp
                .node(call_node)
                .as_call()
                .ok_or_else(|| format!("missing call node `{call_node}`"))?;
            collect_call_loop_vars(owner_comp, call, &mut call_loop_vars);
        }
        call_loop_vars.sort_unstable();
        call_loop_vars.dedup();
        let mut initial_loop_values = Vec::with_capacity(call_loop_vars.len());
        for var in call_loop_vars {
            let retained = self.retain_env_var(env, var, &child_budget)?;
            initial_loop_values.push((var, retained));
        }

        let child_id = self.instances.reserve();
        let instance = match self.create_instance(
            child_id,
            callee,
            Some(rendering_parent),
            Some(owner),
            Some(call_node),
            identity.clone(),
            next_depth,
            child_budget,
            preserved,
            HashMap::new(),
            HostValueMap::default(),
            None,
            initial_loop_values,
        ) {
            Ok(inst) => inst,
            Err(err) => {
                self.instances.cancel_reserved(child_id);
                return Err(err);
            }
        };
        self.instances.fill_reserved(child_id, instance);
        self.instances_by_identity.insert(identity, child_id);
        self.instances
            .get_mut(rendering_parent)
            .children
            .insert(retained_step, child_id);
        let prep = self.preparation.as_mut().expect("open preparation");
        prep.provisional.push(child_id);
        prep.reached.insert(child_id);
        Ok(child_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn create_instance(
        &mut self,
        instance_id: InstanceId,
        component_id: ComponentId,
        rendering_parent: Option<InstanceId>,
        owner: Option<InstanceId>,
        call_node: Option<NodeId>,
        identity: InstanceIdentity,
        depth: usize,
        instance_budget: StringMemoryBudget,
        mut preserved: HashMap<String, Value>,
        mut preserved_root_props: HashMap<String, Value>,
        mut host_initial_props: HostValueMap,
        bound_root_callbacks: Option<&BTreeSet<String>>,
        initial_loop_values: Vec<(LoopVarId, Value)>,
    ) -> Result<Instance, String> {
        let parent_scope = rendering_parent.map(|pid| self.instances.get(pid).scope);
        let scope = self.runtime.create_scope(parent_scope);
        let memo_mark = self.string_memos.len();
        let is_root = owner.is_none();

        let program = Arc::clone(&self.program);
        let defaults = Arc::clone(&self.defaults);
        let context_defaults = Arc::clone(&self.context_defaults);
        let parent_providers = rendering_parent.map_or_else(
            || Rc::clone(&self.empty_providers),
            |pid| Rc::clone(&self.instances.get(pid).providers),
        );
        let parent_theme_source =
            rendering_parent.and_then(|pid| self.instances.get(pid).theme_source);
        let quota_epoch = self.quota_epoch;
        let existing_string_memos = &self.string_memos;
        let generation = &self.string_budget.generation;
        let max_single = self.string_budget.max_single_bytes;
        let last_epoch = &mut self.last_synced_release_epoch;
        let owner_info = match (owner, call_node) {
            (Some(owner_id), Some(call_node_id)) => {
                let owner_inst = self.instances.get(owner_id);
                Some((
                    owner_id,
                    owner_inst.component_id,
                    call_node_id,
                    owner_inst.signals.clone(),
                    owner_inst.callbacks.clone(),
                ))
            }
            _ => None,
        };

        let mut new_string_memos = Vec::new();
        #[cfg(test)]
        let mut root_capture_count = 0usize;
        #[cfg(test)]
        let mut root_recompute_counts: HashMap<String, Arc<AtomicUsize>> = HashMap::new();

        let init_result = self.runtime.run_in_scope(scope, |rt| -> Result<_, String> {
            let comp = program.component(component_id);
            let mut signal_slots: Vec<Option<SignalCell>> = vec![None; comp.fields().len()];
            let mut callbacks: Vec<Option<CallbackBinding>> = vec![None; comp.fields().len()];
            let mut passed_prop_memos: Vec<(FieldId, SignalCell)> = Vec::new();
            let max_waves = existing_string_memos
                .len()
                .saturating_mul(2)
                .saturating_add(4);

            // 0. Create loop-binding signals in this instance's scope (sorted by LoopVarId).
            let loop_bindings: Box<[(LoopVarId, SignalCell)]> = initial_loop_values
                .into_iter()
                .map(|(var, val)| (var, rt.create_signal(Ok(val))))
                .collect();

            // Initialize every callback prop to unbound; host bindings (for root) or passed
            // arguments (for child calls) override below.
            for field in comp.fields() {
                if matches!(field.ty(), ValueType::Action(_)) {
                    let binding = if bound_root_callbacks
                        .is_some_and(|bound| bound.contains(field.name()))
                    {
                        CallbackBinding::Host { prop: field.id() }
                    } else {
                        CallbackBinding::Unbound
                    };
                    callbacks[field.id().index()] = Some(binding);
                }
            }

            // 1. Create passed-prop memos and callback bindings from the call node.
            if let Some((owner_id, owner_comp_id, call_node_id, owner_signals, owner_callbacks)) =
                &owner_info
            {
                let owner_comp = program.component(*owner_comp_id);
                let call = owner_comp
                    .node(*call_node_id)
                    .as_call()
                    .ok_or_else(|| format!("missing call node `{call_node_id}`"))?;
                for (arg_index, arg) in call.args().iter().enumerate() {
                    let prop_id = arg.prop();
                    let prop_field = comp.field(prop_id);
                    match arg.value() {
                        PropArgValue::Expr(expr) => {
                            let mut dep_fields = Vec::new();
                            collect_expr_fields(expr, &mut dep_fields);
                            dep_fields.sort_unstable();
                            dep_fields.dedup();
                            let mut dep_loops = Vec::new();
                            collect_expr_loop_vars(expr, &mut dep_loops);
                            dep_loops.sort_unstable();
                            dep_loops.dedup();
                            let mut dep_signals = Vec::with_capacity(dep_fields.len());
                            let mut dep_loop_signals = Vec::with_capacity(dep_loops.len());
                            let mut static_dep_ids =
                                Vec::with_capacity(dep_fields.len() + dep_loops.len());
                            for dep_field_id in dep_fields {
                                let Some(handle) =
                                    owner_signals.get(dep_field_id.index()).copied().flatten()
                                else {
                                    return Err(format!(
                                        "prop `{}` of component `{}` depends on uninitialized caller field `{dep_field_id}`",
                                        prop_field.name(),
                                        comp.name()
                                    ));
                                };
                                dep_signals.push((dep_field_id, handle));
                                static_dep_ids.push(handle.untyped());
                            }
                            for dep_loop_id in dep_loops {
                                let Some(handle) = loop_bindings
                                    .binary_search_by_key(&dep_loop_id, |&(id, _)| id)
                                    .ok()
                                    .map(|idx| loop_bindings[idx].1)
                                else {
                                    return Err(format!(
                                        "prop `{}` of component `{}` depends on unbound loop variable `{dep_loop_id}`",
                                        prop_field.name(),
                                        comp.name()
                                    ));
                                };
                                dep_loop_signals.push((dep_loop_id, handle));
                                static_dep_ids.push(handle.untyped());
                            }
                            let budget_clone = instance_budget.clone();
                            let calculation = Rc::new(MemoCalculation {
                                program: Arc::clone(&program),
                                defaults: Arc::clone(&defaults),
                                source: MemoExprSource::PropArg {
                                    owner_component_id: *owner_comp_id,
                                    call_node: *call_node_id,
                                    arg_index,
                                },
                                inputs: dep_signals.into_boxed_slice(),
                                loop_inputs: dep_loop_signals.into_boxed_slice(),
                                cached_string: RefCell::new(None),
                            });
                            let calc = Rc::clone(&calculation);
                            let memo_id = rt.create_memo_with_deps(&static_dep_ids, move |rt| {
                                let loops = SliceLoopSignals(calc.loop_inputs.as_ref());
                                let res = match calc.expr() {
                                    Some(expr) => eval_expr(
                                        expr,
                                        rt,
                                        calc.inputs.as_ref(),
                                        &[],
                                        &loops,
                                        &budget_clone,
                                        &calc.defaults,
                                    )
                                    .and_then(|v| {
                                        budget_clone.commit_retained_value(
                                            v,
                                            calc.cached_string.borrow().as_ref(),
                                        )
                                    }),
                                    None => Err(EvalError::Runtime(
                                        "passed prop expression is missing".to_string(),
                                    )),
                                };
                                *calc.cached_string.borrow_mut() = match &res {
                                    Ok(Value::String(s)) => s.downgrade_exclusive(),
                                    _ => None,
                                };
                                if res.as_ref().is_err_and(EvalError::is_retained_quota) {
                                    for &(_, dep_id) in calc.inputs.iter() {
                                        let _ = rt.get(dep_id);
                                    }
                                    for &(_, dep_id) in calc.loop_inputs.iter() {
                                        let _ = rt.get(dep_id);
                                    }
                                    let _ = rt.get(quota_epoch);
                                }
                                res
                            });
                            signal_slots[prop_id.index()] = Some(memo_id);
                            passed_prop_memos.push((prop_id, memo_id));
                            if prop_field.ty() == ValueType::String {
                                new_string_memos.push(StringMemo {
                                    owner: instance_id,
                                    id: memo_id,
                                    calculation,
                                });
                            }
                        }
                        PropArgValue::Action(action_id) => {
                            let reads_loops = action_reads_loop_vars(owner_comp.action(*action_id));
                            callbacks[prop_id.index()] = Some(CallbackBinding::Bound {
                                author: *owner_id,
                                action: *action_id,
                                loop_holder: reads_loops.then_some(instance_id),
                            });
                        }
                        PropArgValue::ForwardCallback(owner_field_id) => {
                            let forwarded = owner_callbacks
                                .get(owner_field_id.index())
                                .copied()
                                .flatten()
                                .unwrap_or(CallbackBinding::Unbound);
                            callbacks[prop_id.index()] = Some(forwarded);
                        }
                    }
                }
            }

            // 1.5. Resolve injected fields from the rendering parent's provider table (never
            //      from this instance's own provides), falling back to stored context defaults.
            for field in comp.fields() {
                if field.kind() != FieldKind::Inject {
                    continue;
                }
                let Some(ctx_id) = field.context() else {
                    return Err(format!(
                        "injected field `{}` of component `{}` has no resolved context",
                        field.name(),
                        comp.name()
                    ));
                };
                let Some(sig_id) = parent_providers
                    .get(&ctx_id)
                    .copied()
                    .or_else(|| context_defaults.signal(ctx_id))
                else {
                    return Err(format!(
                        "injected field `{}` of component `{}` refers to unknown context `{ctx_id}`",
                        field.name(),
                        comp.name()
                    ));
                };
                signal_slots[field.id().index()] = Some(sig_id);
            }

            // 2. Initialize omitted `prop`s and `state` fields in compiler `init_order`.
            for &field_id in comp.init_order() {
                let field = comp.field(field_id);
                if matches!(field.ty(), ValueType::Action(_)) {
                    continue;
                }
                if signal_slots[field_id.index()].is_some() {
                    // Already populated as a passed-prop memo in step 1.
                    continue;
                }
                let preserved_val = if field.kind() == FieldKind::State {
                    preserved.remove(field.name())
                } else if is_root && field.kind() == FieldKind::Prop {
                    preserved_root_props.remove(field.name())
                } else {
                    None
                };
                let host_initial_val = if preserved_val.is_none()
                    && is_root
                    && field.kind() == FieldKind::Prop
                {
                    host_initial_props.remove(field.name())
                } else {
                    None
                };
                let initial = if let Some(value) = preserved_val {
                    value
                } else if let Some(host_val) = host_initial_val {
                    let mut raw = convert_host_value(
                        &program,
                        component_id,
                        &defaults,
                        field.name(),
                        field.ty(),
                        host_val,
                        instance_budget.max_single_bytes,
                        instance_budget.max_total_bytes,
                    )
                    .map_err(|err| err.to_string())?;
                    let mut waves = 0_usize;
                    let mut candidates = Vec::new();
                    loop {
                        match instance_budget.try_commit_retained_value(raw, None) {
                            Ok(val) => break val,
                            Err((returned, EvalError::RetainedQuota(msg)))
                                if waves < max_waves =>
                            {
                                raw = returned;
                                waves += 1;
                                if try_reclaim_string_quota(
                                    rt,
                                    existing_string_memos,
                                    generation,
                                    max_single,
                                    quota_epoch,
                                    last_epoch,
                                    None,
                                    &mut candidates,
                                ) {
                                    continue;
                                }
                                return Err(format!("prop `{}`: {msg}", field.name()));
                            }
                            Err((_, err)) => {
                                return Err(format!("prop `{}`: {err}", field.name()));
                            }
                        }
                    }
                } else {
                    let mut waves = 0_usize;
                    let mut candidates = Vec::new();
                    loop {
                        let attempt = match field.init() {
                            Some(expr) => eval_expr(
                                expr,
                                rt,
                                signal_slots.as_slice(),
                                &[],
                                &NoLoops,
                                &instance_budget,
                                &defaults,
                            ),
                            None => default_value(field.ty(), &defaults).and_then(|value| {
                                value.ok_or_else(|| {
                                    if is_root {
                                        EvalError::Runtime(format!(
                                            "root component `{}` requires prop `{}`",
                                            comp.name(),
                                            field.name()
                                        ))
                                    } else {
                                        EvalError::Runtime(format!(
                                            "component `{}` requires prop `{}`",
                                            comp.name(),
                                            field.name()
                                        ))
                                    }
                                })
                            }),
                        }
                        .and_then(|raw| instance_budget.commit_retained_value(raw, None));
                        match attempt {
                            Ok(val) => break val,
                            Err(EvalError::RetainedQuota(msg)) if waves < max_waves => {
                                waves += 1;
                                if try_reclaim_string_quota(
                                    rt,
                                    existing_string_memos,
                                    generation,
                                    max_single,
                                    quota_epoch,
                                    last_epoch,
                                    None,
                                    &mut candidates,
                                ) {
                                    continue;
                                }
                                return Err(msg);
                            }
                            Err(err) => return Err(err.into_message()),
                        }
                    }
                };
                let id = rt.create_signal(Ok(initial));
                signal_slots[field_id.index()] = Some(id);
            }

            // 3. Build derived memos strictly in compiler-provided dependency-first topological
            //    order, capturing ONLY the handles listed in `derived_deps` for each memo (O(E)).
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
                    if is_root {
                        root_capture_count += dep_signals.len();
                    }
                    #[cfg(test)]
                    let recompute_counter = if is_root {
                        let c = Arc::new(AtomicUsize::new(0));
                        root_recompute_counts.insert(field.name().to_owned(), Arc::clone(&c));
                        Some(c)
                    } else {
                        None
                    };
                    let budget_clone = instance_budget.clone();
                    let calculation = Rc::new(MemoCalculation {
                        program: Arc::clone(&program),
                        defaults: Arc::clone(&defaults),
                        source: MemoExprSource::Derived {
                            component_id,
                            field_id,
                        },
                        inputs: dep_signals.into_boxed_slice(),
                        loop_inputs: Box::new([]),
                        cached_string: RefCell::new(None),
                    });
                    let calc = Rc::clone(&calculation);
                    let memo_id = rt.create_memo_with_deps(&static_dep_ids, move |rt| {
                        #[cfg(test)]
                        if let Some(counter) = &recompute_counter {
                            counter.fetch_add(1, Ordering::Relaxed);
                        }
                        // Build candidate value bounded only by single-string limit first, then
                        // revalidate exclusive credit for the cached string AFTER all upstream
                        // memos finish pulling so newly created aliases are never over-credited.
                        let res = match calc.expr() {
                            Some(expr) => eval_expr(
                                expr,
                                rt,
                                calc.inputs.as_ref(),
                                &[],
                                &NoLoops,
                                &budget_clone,
                                &calc.defaults,
                            )
                            .and_then(|v| {
                                budget_clone
                                    .commit_retained_value(v, calc.cached_string.borrow().as_ref())
                            }),
                            None => Err(missing_derived_initializer()),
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
                        new_string_memos.push(StringMemo {
                            owner: instance_id,
                            id: memo_id,
                            calculation,
                        });
                    }
                    memo_id
                } else {
                    rt.create_signal(Err(missing_derived_initializer()))
                };
                signal_slots[field_id.index()] = Some(id);
            }

            for (i, field) in comp.fields().iter().enumerate() {
                if !matches!(field.ty(), ValueType::Action(_)) && signal_slots[i].is_none() {
                    return Err(format!(
                        "component `{}` field `{}` was not initialized",
                        comp.name(),
                        field.name()
                    ));
                }
            }

            // 3.5. Build `provide` memos in this instance's scope and assemble the provider table
            //      that its rendered children see. Instances that provide nothing share their
            //      rendering parent's table.
            let mut provide_memos: Vec<(ContextId, SignalCell)> =
                Vec::with_capacity(comp.provides().len());
            let child_providers = if comp.provides().is_empty() {
                parent_providers
            } else {
                let mut table = (*parent_providers).clone();
                for (provide_index, provide) in comp.provides().iter().enumerate() {
                    let mut dep_fields = Vec::new();
                    collect_expr_fields(provide.expr(), &mut dep_fields);
                    dep_fields.sort_unstable();
                    dep_fields.dedup();
                    let mut dep_signals = Vec::with_capacity(dep_fields.len());
                    let mut static_dep_ids = Vec::with_capacity(dep_fields.len());
                    for dep_field_id in dep_fields {
                        let Some(handle) = signal_slots[dep_field_id.index()] else {
                            return Err(format!(
                                "provide `{}` of component `{}` depends on uninitialized field `{}`",
                                program.context(provide.context()).name(),
                                comp.name(),
                                comp.field(dep_field_id).name()
                            ));
                        };
                        dep_signals.push((dep_field_id, handle));
                        static_dep_ids.push(handle.untyped());
                    }
                    let budget_clone = instance_budget.clone();
                    let calculation = Rc::new(MemoCalculation {
                        program: Arc::clone(&program),
                        defaults: Arc::clone(&defaults),
                        source: MemoExprSource::Provide {
                            component_id,
                            provide_index,
                        },
                        inputs: dep_signals.into_boxed_slice(),
                        loop_inputs: Box::new([]),
                        cached_string: RefCell::new(None),
                    });
                    let calc = Rc::clone(&calculation);
                    let memo_id = rt.create_memo_with_deps(&static_dep_ids, move |rt| {
                        let res = match calc.expr() {
                            Some(expr) => eval_expr(
                                expr,
                                rt,
                                calc.inputs.as_ref(),
                                &[],
                                &NoLoops,
                                &budget_clone,
                                &calc.defaults,
                            )
                            .and_then(|v| {
                                budget_clone
                                    .commit_retained_value(v, calc.cached_string.borrow().as_ref())
                            }),
                            None => Err(EvalError::Runtime(
                                "provide expression is missing".to_string(),
                            )),
                        };
                        *calc.cached_string.borrow_mut() = match &res {
                            Ok(Value::String(s)) => s.downgrade_exclusive(),
                            _ => None,
                        };
                        if res.as_ref().is_err_and(EvalError::is_retained_quota) {
                            for &(_, dep_id) in calc.inputs.iter() {
                                let _ = rt.get(dep_id);
                            }
                            let _ = rt.get(quota_epoch);
                        }
                        res
                    });
                    if provide.expr().ty() == ValueType::String {
                        new_string_memos.push(StringMemo {
                            owner: instance_id,
                            id: memo_id,
                            calculation,
                        });
                    }
                    table.insert(provide.context(), memo_id);
                    provide_memos.push((provide.context(), memo_id));
                }
                Rc::new(table)
            };

            let own_theme_memo = match comp.theme() {
                Some(theme_member) => {
                    let mut dep_fields = Vec::new();
                    collect_expr_fields(theme_member.expr(), &mut dep_fields);
                    dep_fields.sort_unstable();
                    dep_fields.dedup();
                    let mut dep_signals = Vec::with_capacity(dep_fields.len());
                    let mut static_dep_ids = Vec::with_capacity(dep_fields.len());
                    for dep_field_id in dep_fields {
                        let Some(handle) = signal_slots[dep_field_id.index()] else {
                            return Err(format!(
                                "theme of component `{}` depends on uninitialized field `{}`",
                                comp.name(),
                                comp.field(dep_field_id).name()
                            ));
                        };
                        dep_signals.push((dep_field_id, handle));
                        static_dep_ids.push(handle.untyped());
                    }
                    let budget_clone = instance_budget.clone();
                    let calculation = Rc::new(MemoCalculation {
                        program: Arc::clone(&program),
                        defaults: Arc::clone(&defaults),
                        source: MemoExprSource::Theme { component_id },
                        inputs: dep_signals.into_boxed_slice(),
                        loop_inputs: Box::new([]),
                        cached_string: RefCell::new(None),
                    });
                    let calc = Rc::clone(&calculation);
                    let memo_id = rt.create_memo_with_deps(&static_dep_ids, move |rt| {
                        let res = match calc.expr() {
                            Some(expr) => eval_expr(
                                expr,
                                rt,
                                calc.inputs.as_ref(),
                                &[],
                                &NoLoops,
                                &budget_clone,
                                &calc.defaults,
                            )
                            .and_then(|v| match v {
                                Value::Theme(id) => Ok(Value::Theme(id)),
                                other => Err(EvalError::Runtime(format!(
                                    "theme member expected `theme`, found `{other}`"
                                ))),
                            }),
                            None => Err(EvalError::Runtime(
                                "theme expression is missing".to_string(),
                            )),
                        };
                        if res.as_ref().is_err_and(EvalError::is_retained_quota) {
                            for &(_, dep_id) in calc.inputs.iter() {
                                let _ = rt.get(dep_id);
                            }
                            let _ = rt.get(quota_epoch);
                        }
                        res
                    });
                    Some(memo_id)
                }
                None => None,
            };
            let theme_source = own_theme_memo.or(parent_theme_source);

            // 4. Verify all passed-prop, derived, provide, and theme memos initialized without error.
            let mut pull_memo = |id: SignalCell| -> Result<(), EvalError> {
                let mut waves = 0_usize;
                let mut candidates = Vec::new();
                loop {
                    match rt.get(id).clone() {
                        Ok(_) => return Ok(()),
                        Err(EvalError::RetainedQuota(msg)) if waves < max_waves => {
                            waves += 1;
                            if try_reclaim_string_quota(
                                rt,
                                existing_string_memos,
                                generation,
                                max_single,
                                quota_epoch,
                                last_epoch,
                                None,
                                &mut candidates,
                            ) {
                                continue;
                            }
                            return Err(EvalError::RetainedQuota(msg));
                        }
                        Err(err) => return Err(err),
                    }
                }
            };
            for (prop_id, memo_id) in passed_prop_memos {
                if let Err(err) = pull_memo(memo_id) {
                    return Err(format!(
                        "prop `{}` of component `{}` failed: {err}",
                        comp.field(prop_id).name(),
                        comp.name()
                    ));
                }
            }
            for &field_id in comp.derived_order() {
                let Some(id) = signal_slots[field_id.index()] else {
                    return Err(format!(
                        "derived field `{}` was not initialized",
                        comp.field(field_id).name()
                    ));
                };
                if let Err(err) = pull_memo(id) {
                    return Err(format!(
                        "derived field `{}` failed: {err}",
                        comp.field(field_id).name()
                    ));
                }
            }
            for (ctx_id, memo_id) in provide_memos {
                if let Err(err) = pull_memo(memo_id) {
                    return Err(format!(
                        "provide `{}` of component `{}` failed: {err}",
                        program.context(ctx_id).name(),
                        comp.name()
                    ));
                }
            }
            if let Some(memo_id) = own_theme_memo {
                if let Err(err) = pull_memo(memo_id) {
                    return Err(format!(
                        "theme of component `{}` failed: {err}",
                        comp.name()
                    ));
                }
            }

            Ok((
                signal_slots,
                loop_bindings,
                callbacks,
                child_providers,
                theme_source,
            ))
        });

        match init_result {
            Ok((signals, loop_bindings, callbacks, providers, theme_source)) => {
                self.string_memos.extend(new_string_memos);
                #[cfg(test)]
                if is_root {
                    self.memo_capture_count = root_capture_count;
                    self.memo_recompute_counts = root_recompute_counts;
                }
                Ok(Instance {
                    component_id,
                    scope,
                    signals,
                    loop_bindings,
                    callbacks,
                    providers,
                    theme_source,
                    rendering_parent,
                    owner,
                    call_node,
                    identity,
                    depth,
                    string_budget: instance_budget,
                    children: HashMap::new(),
                })
            }
            Err(err) => {
                self.string_memos.truncate(memo_mark);
                self.runtime.dispose_scope(scope);
                Err(err)
            }
        }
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
        instance_id: InstanceId,
        mut eval_once: impl FnMut(
            &mut Runtime,
            &[Option<SignalCell>],
            &StringMemoryBudget,
            &RecordDefaults,
        ) -> Result<Value, EvalError>,
    ) -> Result<Value, String> {
        self.sync_quota_epoch();
        let max_waves = self.string_memos.len().saturating_mul(2).saturating_add(4);
        let mut waves = 0_usize;
        let mut candidates = Vec::new();
        let max_single = self.string_budget.max_single_bytes;
        loop {
            let res = {
                let inst = self.instances.get(instance_id);
                eval_once(
                    &mut self.runtime,
                    inst.signals.as_slice(),
                    &inst.string_budget,
                    &self.defaults,
                )
            };
            if matches!(&res, Err(EvalError::RetainedQuota(_))) && waves < max_waves {
                waves += 1;
                if try_reclaim_string_quota(
                    &mut self.runtime,
                    &self.string_memos,
                    &self.string_budget.generation,
                    max_single,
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

    pub(crate) fn eval_in_env(
        &mut self,
        instance_id: InstanceId,
        env: &LoopEnv,
        expr: &TypedExpr,
    ) -> Result<Value, String> {
        self.eval_with_reclaim(instance_id, |rt, signals, budget, defaults| {
            eval_expr(expr, rt, signals, &[], env, budget, defaults)
        })
    }

    /// Evaluate `expr` in `instance_id` using retained loop/pattern values between frames
    /// (RFC 0011 Editing, current value). Must not run while a frame preparation is open.
    pub(crate) fn eval_in_loop_values(
        &mut self,
        instance_id: InstanceId,
        loop_values: &[(LoopVarId, Value)],
        expr: &TypedExpr,
    ) -> Result<Value, String> {
        assert!(
            !self.has_open_preparation(),
            "between-frame expression evaluation must not run while a frame preparation is open"
        );
        let loops = SliceLoopValues(loop_values);
        self.eval_with_reclaim(instance_id, |rt, signals, budget, defaults| {
            eval_expr(expr, rt, signals, &[], &loops, budget, defaults)
        })
    }

    pub(crate) fn eval_in_key_env(
        &mut self,
        instance_id: InstanceId,
        parent: &LoopEnv,
        item_var: LoopVarId,
        item: &Value,
        expr: &TypedExpr,
    ) -> Result<Value, String> {
        let key_env = KeyLoopEnv {
            parent,
            item_var,
            item,
        };
        self.eval_with_reclaim(instance_id, |rt, signals, budget, defaults| {
            eval_expr(expr, rt, signals, &[], &key_env, budget, defaults)
        })
    }

    #[cfg(test)]
    pub(crate) fn eval_in(
        &mut self,
        instance_id: InstanceId,
        expr: &TypedExpr,
    ) -> Result<Value, String> {
        self.eval_with_reclaim(instance_id, |rt, signals, budget, defaults| {
            eval_expr(expr, rt, signals, &[], &NoLoops, budget, defaults)
        })
    }

    #[cfg(test)]
    pub(crate) fn eval(&mut self, expr: &TypedExpr) -> Result<Value, String> {
        self.eval_in(InstanceId::ROOT, expr)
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
        self.field_id(name)
            .and_then(|id| self.instances.get(InstanceId::ROOT).signals[id.index()])
    }

    #[cfg(test)]
    pub(crate) fn instance_field_value(
        &mut self,
        instance_id: InstanceId,
        name: &str,
    ) -> Result<Value, String> {
        let comp_id = self.instances.get(instance_id).component_id;
        let Some(field_id) = self
            .program
            .component(comp_id)
            .fields()
            .iter()
            .find(|f| f.name() == name)
            .map(|f| f.id())
        else {
            return Err(format!("undefined identifier `{name}`"));
        };
        let Some(sig_id) = self.instances.get(instance_id).signals[field_id.index()] else {
            return Err(format!("field `{name}` has no runtime value"));
        };
        self.eval_with_reclaim(instance_id, |rt, _, _, _| rt.get(sig_id).clone())
    }

    #[cfg(test)]
    pub(crate) fn field_value(&mut self, name: &str) -> Result<Value, String> {
        self.instance_field_value(InstanceId::ROOT, name)
    }

    #[cfg(test)]
    pub(crate) fn eval_template(&mut self, parts: &[TemplatePart]) -> Result<Value, String> {
        self.eval_with_reclaim(InstanceId::ROOT, |rt, signals, budget, _| {
            interpolate_template(parts, rt, signals, &[], &NoLoops, budget).map(Value::String)
        })
    }

    #[cfg(test)]
    pub(crate) fn record_default_eval_count(&self) -> usize {
        self.defaults.eval_count
    }

    #[cfg(test)]
    pub(crate) fn context_default_eval_count(&self) -> usize {
        self.context_defaults.eval_count
    }

    #[cfg(test)]
    pub(crate) fn run_action(&mut self, action_id: ActionId) -> Result<(), String> {
        self.run_action_in(InstanceId::ROOT, action_id)
    }

    #[cfg(test)]
    pub(crate) fn run_action_in(
        &mut self,
        instance_id: InstanceId,
        action_id: ActionId,
    ) -> Result<(), String> {
        self.run_action_in_with_loops(instance_id, action_id, &[])
    }

    #[cfg(test)]
    pub(crate) fn run_action_in_with_loops(
        &mut self,
        instance_id: InstanceId,
        action_id: ActionId,
        loop_values: &[(LoopVarId, Value)],
    ) -> Result<(), String> {
        let mut ignored = HostEventQueue::new();
        self.run_action_tracked(instance_id, action_id, &[], loop_values, &mut ignored)
            .0
    }

    pub(crate) fn run_action_in_with_loops_and_events(
        &mut self,
        instance_id: InstanceId,
        action_id: ActionId,
        loop_values: &[(LoopVarId, Value)],
        host_events: &mut HostEventQueue,
    ) -> Result<(), String> {
        self.run_action_tracked(instance_id, action_id, &[], loop_values, host_events)
            .0
    }

    pub(crate) fn run_action_in_with_params_loops_and_events(
        &mut self,
        instance_id: InstanceId,
        action_id: ActionId,
        params: &[Value],
        loop_values: &[(LoopVarId, Value)],
        host_events: &mut HostEventQueue,
    ) -> (Result<(), String>, bool) {
        self.run_action_tracked(instance_id, action_id, params, loop_values, host_events)
    }

    fn run_action_tracked(
        &mut self,
        instance_id: InstanceId,
        action_id: ActionId,
        params: &[Value],
        loop_values: &[(LoopVarId, Value)],
        host_events: &mut HostEventQueue,
    ) -> (Result<(), String>, bool) {
        debug_assert!(
            !self.has_open_preparation(),
            "actions must not run while a frame preparation is open"
        );
        // Validate handle before entering `runtime.batch` so a stale handle panics cleanly
        // without poisoning the runtime.
        let _ = self.instances.get(instance_id);
        let program = Arc::clone(&self.program);
        let defaults = Arc::clone(&self.defaults);
        let root_component_id = self.component_id;
        let instances = &self.instances;
        let string_memos = &self.string_memos;
        let generation = &self.string_budget.generation;
        let max_single = self.string_budget.max_single_bytes;
        let quota_epoch = self.quota_epoch;
        let last_epoch = &mut self.last_synced_release_epoch;
        let mut budget = ActionBudget::default();
        let mut wrote_state = false;
        let result = self.runtime.batch(|rt| {
            let mut cx = ActionExecContext {
                program: &program,
                defaults: &defaults,
                root_component_id,
                instances,
                string_memos,
                generation,
                max_single,
                quota_epoch,
                last_epoch,
                budget: &mut budget,
                wrote_state: &mut wrote_state,
                host_events,
            };
            cx.run_action(
                rt,
                instance_id,
                action_id,
                params,
                ActionLoopSource::Values(loop_values),
            )
        });
        (result, wrote_state)
    }

    /// Apply a batch of [`HostWrite`]s to root props in order inside one reactive batch (RFC 0010).
    ///
    /// Returns `(applied_any, errors)`. Errors are collected inside the batch and returned after
    /// the batch completes so callers never invoke error handlers inside a batch.
    pub(crate) fn apply_host_writes(
        &mut self,
        writes: Vec<HostWrite>,
    ) -> (bool, Vec<RuntimeError>) {
        debug_assert!(
            !self.has_open_preparation(),
            "host writes must not apply while a frame preparation is open"
        );
        if writes.is_empty() {
            return (false, Vec::new());
        }
        let program = Arc::clone(&self.program);
        let defaults = Arc::clone(&self.defaults);
        let root_comp_id = self.component_id;
        let root_inst = self.instances.get(InstanceId::ROOT);
        let string_memos = &self.string_memos;
        let generation = &self.string_budget.generation;
        let max_single = self.string_budget.max_single_bytes;
        let quota_epoch = self.quota_epoch;
        let last_epoch = &mut self.last_synced_release_epoch;
        let host_state = &mut self.host_state;
        let mut applied_any = false;
        let mut batch_errors = Vec::new();

        self.runtime.batch(|rt| {
            for write in writes {
                match write {
                    HostWrite::Set { prop, value } => {
                        let field = match lookup_root_prop(&program, root_comp_id, &prop) {
                            Ok(field) => field,
                            Err(err) => {
                                release_host_value(value);
                                host_state.stopped_patches.insert(prop.clone());
                                batch_errors.push(RuntimeError::HostWrite {
                                    prop,
                                    reason: err.reason(),
                                });
                                continue;
                            }
                        };
                        if matches!(field.ty(), ValueType::Action(_)) {
                            release_host_value(value);
                            host_state.stopped_patches.insert(prop.clone());
                            batch_errors.push(RuntimeError::HostWrite {
                                prop: prop.clone(),
                                reason: HostError::ActionPropValue { prop }.reason(),
                            });
                            continue;
                        }
                        let Some(sig_id) = root_inst
                            .signals
                            .get(field.id().index())
                            .copied()
                            .flatten()
                        else {
                            release_host_value(value);
                            host_state.stopped_patches.insert(prop.clone());
                            batch_errors.push(RuntimeError::HostWrite {
                                prop,
                                reason: "root prop has no runtime signal".to_string(),
                            });
                            continue;
                        };
                        let raw = match convert_host_value(
                            &program,
                            root_comp_id,
                            &defaults,
                            &prop,
                            field.ty(),
                            value,
                            max_single,
                            root_inst.string_budget.max_total_bytes,
                        ) {
                            Ok(raw) => raw,
                            Err(err) => {
                                host_state.stopped_patches.insert(prop.clone());
                                batch_errors.push(RuntimeError::HostWrite {
                                    prop,
                                    reason: err.reason(),
                                });
                                continue;
                            }
                        };
                        match commit_root_prop_with_reclaim(
                            rt,
                            sig_id,
                            raw,
                            &root_inst.string_budget,
                            string_memos,
                            generation,
                            max_single,
                            quota_epoch,
                            last_epoch,
                        ) {
                            Ok(committed) => {
                                rt.set(sig_id, Ok(committed));
                                sync_release_epoch(rt, generation, quota_epoch, last_epoch);
                                host_state.written_props.insert(prop.clone());
                                host_state.stopped_patches.remove(&prop);
                                applied_any = true;
                            }
                            Err(reason) => {
                                host_state.stopped_patches.insert(prop.clone());
                                batch_errors.push(RuntimeError::HostWrite { prop, reason });
                            }
                        }
                    }
                    HostWrite::Patch { prop, ops } => {
                        let field = match lookup_root_prop(&program, root_comp_id, &prop) {
                            Ok(field) => field,
                            Err(err) => {
                                release_patch_ops(ops);
                                host_state.stopped_patches.insert(prop.clone());
                                batch_errors.push(RuntimeError::HostWrite {
                                    prop,
                                    reason: err.reason(),
                                });
                                continue;
                            }
                        };
                        if matches!(field.ty(), ValueType::Action(_)) {
                            release_patch_ops(ops);
                            host_state.stopped_patches.insert(prop.clone());
                            batch_errors.push(RuntimeError::HostWrite {
                                prop: prop.clone(),
                                reason: HostError::ActionPropValue { prop }.reason(),
                            });
                            continue;
                        }
                        if host_state.stopped_patches.contains(&prop) {
                            release_patch_ops(ops);
                            batch_errors.push(RuntimeError::HostWrite {
                                prop,
                                reason: "patches are stopped after a failed write; a whole write is needed to resume".to_string(),
                            });
                            continue;
                        }
                        let Some(sig_id) = root_inst
                            .signals
                            .get(field.id().index())
                            .copied()
                            .flatten()
                        else {
                            release_patch_ops(ops);
                            host_state.stopped_patches.insert(prop.clone());
                            batch_errors.push(RuntimeError::HostWrite {
                                prop,
                                reason: "root prop has no runtime signal".to_string(),
                            });
                            continue;
                        };
                        if ops.is_empty() {
                            continue;
                        }
                        let current = match rt.get(sig_id) {
                            Ok(val) => val.clone(),
                            Err(err) => {
                                release_patch_ops(ops);
                                host_state.stopped_patches.insert(prop.clone());
                                batch_errors.push(RuntimeError::HostWrite {
                                    prop,
                                    reason: err.to_string(),
                                });
                                continue;
                            }
                        };
                        let patched = match apply_patch_ops(
                            &program,
                            root_comp_id,
                            &defaults,
                            &prop,
                            field.ty(),
                            current,
                            ops,
                            max_single,
                            root_inst.string_budget.max_total_bytes,
                        ) {
                            Ok(val) => val,
                            Err(reason) => {
                                host_state.stopped_patches.insert(prop.clone());
                                batch_errors.push(RuntimeError::HostWrite { prop, reason });
                                continue;
                            }
                        };
                        match commit_root_prop_with_reclaim(
                            rt,
                            sig_id,
                            patched,
                            &root_inst.string_budget,
                            string_memos,
                            generation,
                            max_single,
                            quota_epoch,
                            last_epoch,
                        ) {
                            Ok(committed) => {
                                rt.set(sig_id, Ok(committed));
                                sync_release_epoch(rt, generation, quota_epoch, last_epoch);
                                host_state.written_props.insert(prop);
                                applied_any = true;
                            }
                            Err(reason) => {
                                host_state.stopped_patches.insert(prop.clone());
                                batch_errors.push(RuntimeError::HostWrite { prop, reason });
                            }
                        }
                    }
                }
            }
        });

        (applied_any, batch_errors)
    }
}

fn sync_release_epoch(
    rt: &mut Runtime,
    generation: &GenerationBudget,
    quota_epoch: SignalId<u64>,
    last_epoch: &mut u64,
) {
    let current = generation.release_epoch();
    if current != *last_epoch {
        *last_epoch = current;
        rt.set(quota_epoch, current);
    }
}

#[allow(clippy::too_many_arguments)]
fn commit_root_prop_with_reclaim(
    rt: &mut Runtime,
    sig_id: SignalCell,
    mut raw: Value,
    instance_budget: &StringMemoryBudget,
    string_memos: &[StringMemo],
    generation: &GenerationBudget,
    max_single: usize,
    quota_epoch: SignalId<u64>,
    last_epoch: &mut u64,
) -> Result<Value, String> {
    let max_waves = string_memos.len().saturating_mul(2).saturating_add(4);
    let mut waves = 0_usize;
    let mut candidates = Vec::new();
    loop {
        sync_release_epoch(rt, generation, quota_epoch, last_epoch);
        let old_slot_ref = match rt.get(sig_id) {
            Ok(Value::String(prev)) => prev.downgrade_exclusive(),
            _ => None,
        };
        match instance_budget.try_commit_retained_value(raw, old_slot_ref.as_ref()) {
            Ok(val) => return Ok(val),
            Err((returned, EvalError::RetainedQuota(msg))) if waves < max_waves => {
                raw = returned;
                waves += 1;
                if try_reclaim_string_quota(
                    rt,
                    string_memos,
                    generation,
                    max_single,
                    quota_epoch,
                    last_epoch,
                    old_slot_ref.as_ref().map(|_| sig_id.untyped()),
                    &mut candidates,
                ) {
                    continue;
                }
                return Err(msg);
            }
            Err((_, err)) => return Err(err.into_message()),
        }
    }
}

#[derive(Clone, Copy)]
enum ActionLoopSource<'a> {
    Values(&'a [(LoopVarId, Value)]),
    InstanceSignals(InstanceId),
}

struct ActionExecContext<'a> {
    program: &'a ExecutableProgram,
    defaults: &'a RecordDefaults,
    root_component_id: ComponentId,
    instances: &'a InstanceTable,
    string_memos: &'a [StringMemo],
    generation: &'a GenerationBudget,
    max_single: usize,
    quota_epoch: SignalId<u64>,
    last_epoch: &'a mut u64,
    budget: &'a mut ActionBudget,
    wrote_state: &'a mut bool,
    host_events: &'a mut HostEventQueue,
}

impl ActionExecContext<'_> {
    fn sync_epoch(&mut self, rt: &mut Runtime) {
        sync_release_epoch(rt, self.generation, self.quota_epoch, self.last_epoch);
    }

    fn queue_host_event(&mut self, prop: FieldId, args: &[Value]) -> Result<(), String> {
        let root_comp = self.program.component(self.root_component_id);
        let Some(field) = root_comp.fields().get(prop.index()) else {
            return Err(format!("undefined host callback `{prop}`"));
        };
        let ValueType::Action(action_ty_id) = field.ty() else {
            return Err(format!("root prop `{}` is not an `action`", field.name()));
        };
        let param_types = self.program.types().action_params(action_ty_id);
        self.host_events
            .push_event(self.program, field.name(), param_types, args)
    }

    fn eval_in_action(
        &self,
        expr: &TypedExpr,
        rt: &mut Runtime,
        instance: &Instance,
        params: &[Value],
        loop_source: ActionLoopSource<'_>,
    ) -> Result<Value, EvalError> {
        match loop_source {
            ActionLoopSource::Values(values) => {
                let loops = SliceLoopValues(values);
                eval_expr(
                    expr,
                    rt,
                    instance.signals.as_slice(),
                    params,
                    &loops,
                    &instance.string_budget,
                    self.defaults,
                )
            }
            ActionLoopSource::InstanceSignals(holder_id) => {
                let loops = SliceLoopSignals(&self.instances.get(holder_id).loop_bindings);
                eval_expr(
                    expr,
                    rt,
                    instance.signals.as_slice(),
                    params,
                    &loops,
                    &instance.string_budget,
                    self.defaults,
                )
            }
        }
    }

    fn run_action(
        &mut self,
        rt: &mut Runtime,
        instance_id: InstanceId,
        action_id: ActionId,
        params: &[Value],
        loop_source: ActionLoopSource<'_>,
    ) -> Result<(), String> {
        let instance = self.instances.get(instance_id);
        let action = self
            .program
            .component(instance.component_id)
            .actions()
            .get(action_id.index())
            .ok_or_else(|| format!("invalid action id `{action_id}`"))?;
        if action.params().len() != params.len() {
            return Err(format!(
                "action `{action_id}` expected {} argument(s), got {}",
                action.params().len(),
                params.len()
            ));
        }
        let max_waves = self.string_memos.len().saturating_mul(2).saturating_add(4);
        for stmt in action.statements() {
            match stmt {
                ActionStmt::Assign(stmt) => {
                    let Some(sig_id) = instance
                        .signals
                        .get(stmt.target().index())
                        .copied()
                        .flatten()
                    else {
                        return Err(format!("undefined assignment target `{}`", stmt.target()));
                    };
                    let mut waves = 0_usize;
                    let mut candidates = Vec::new();
                    let committed = loop {
                        self.sync_epoch(rt);
                        // Retain a weak ref to the target slot's current string BEFORE evaluating
                        // the RHS, then revalidate exclusive ownership AFTER RHS memos finish pulling.
                        let old_slot_ref = match rt.get(sig_id) {
                            Ok(Value::String(prev)) => prev.downgrade_exclusive(),
                            _ => None,
                        };
                        let attempt = self
                            .eval_in_action(stmt.value(), rt, instance, params, loop_source)
                            .and_then(|v| {
                                instance
                                    .string_budget
                                    .commit_retained_value(v, old_slot_ref.as_ref())
                            });
                        match attempt {
                            Ok(val) => break val,
                            Err(EvalError::RetainedQuota(msg)) if waves < max_waves => {
                                waves += 1;
                                if try_reclaim_string_quota(
                                    rt,
                                    self.string_memos,
                                    self.generation,
                                    self.max_single,
                                    self.quota_epoch,
                                    self.last_epoch,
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
                    *self.wrote_state = true;
                    self.sync_epoch(rt);
                }
                ActionStmt::Invoke(inv) => {
                    // RFC 0006 Execution:
                    // 1. Check invocation limits before evaluating arguments.
                    self.budget.enter_invocation()?;
                    // 2. Evaluate arguments from left to right in the invoking block's context.
                    let eval_result = (|| -> Result<Vec<Value>, String> {
                        let mut arg_values = Vec::with_capacity(inv.args().len());
                        for arg_expr in inv.args() {
                            let mut waves = 0_usize;
                            let mut candidates = Vec::new();
                            let value = loop {
                                self.sync_epoch(rt);
                                match self.eval_in_action(
                                    arg_expr,
                                    rt,
                                    instance,
                                    params,
                                    loop_source,
                                ) {
                                    Ok(val) => break val,
                                    Err(EvalError::RetainedQuota(msg)) if waves < max_waves => {
                                        waves += 1;
                                        if try_reclaim_string_quota(
                                            rt,
                                            self.string_memos,
                                            self.generation,
                                            self.max_single,
                                            self.quota_epoch,
                                            self.last_epoch,
                                            None,
                                            &mut candidates,
                                        ) {
                                            continue;
                                        }
                                        return Err(msg);
                                    }
                                    Err(err) => return Err(err.into_message()),
                                }
                            };
                            arg_values.push(value);
                        }
                        Ok(arg_values)
                    })();
                    let arg_values = match eval_result {
                        Ok(values) => values,
                        Err(err) => {
                            self.budget.leave_invocation();
                            return Err(err);
                        }
                    };
                    // 3. Resolve the callee in the invoking instance and run the bound block
                    //    in its author instance with its parameters bound to `arg_values`.
                    let result = match resolve_callback(&instance.callbacks, inv.callee()) {
                        Ok(CallbackBinding::Unbound) => Ok(()),
                        Ok(CallbackBinding::Bound {
                            author,
                            action,
                            loop_holder,
                        }) => {
                            let next_loops = match loop_holder {
                                Some(holder) => ActionLoopSource::InstanceSignals(holder),
                                None => ActionLoopSource::Values(&[]),
                            };
                            self.run_action(rt, author, action, &arg_values, next_loops)
                        }
                        Ok(CallbackBinding::Host { prop }) => {
                            self.queue_host_event(prop, &arg_values)
                        }
                        Err(err) => Err(err),
                    };
                    self.budget.leave_invocation();
                    result?;
                }
            }
        }
        Ok(())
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
            Some(TypedExprKind::FieldRead(_) | TypedExprKind::LoopRead(_))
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

/// Refresh one dirty holder across any instance of the generation, then give the caller a chance
/// to commit with the released bytes or newly exclusive slot. Empty and failed caches have no
/// allocation to release.
#[allow(clippy::too_many_arguments)]
fn try_reclaim_string_quota(
    rt: &mut Runtime,
    string_memos: &[StringMemo],
    generation: &GenerationBudget,
    max_single: usize,
    quota_epoch: SignalId<u64>,
    last_synced_epoch: &mut u64,
    assignment_target: Option<UntypedSignalId>,
    candidates: &mut Vec<usize>,
) -> bool {
    let before = generation.release_epoch();
    if before != *last_synced_epoch {
        *last_synced_epoch = before;
        rt.set(quota_epoch, before);
        return true;
    }
    // A demanded RHS or an earlier pull may have settled other candidates.
    let next_holder = |candidates: &mut Vec<usize>| {
        while let Some(i) = candidates.pop() {
            let memo = &string_memos[i];
            if rt.is_memo_dirty(memo.id) && memo.calculation.cached_string.borrow().is_some() {
                return Some(memo.id);
            }
        }
        None
    };
    let candidate = next_holder(candidates).or_else(|| {
        *candidates = quota_reclaim_candidates(rt, string_memos, max_single, assignment_target);
        candidates.pop().map(|i| string_memos[i].id)
    });
    if let Some(id) = candidate {
        let _ = rt.get(id);
    }
    let after = generation.release_epoch();
    if after != *last_synced_epoch {
        *last_synced_epoch = after;
        rt.set(quota_epoch, after);
        return true;
    }
    candidate.is_some()
}

/// A validated program gives every derived field an initializer.
fn missing_derived_initializer() -> EvalError {
    EvalError::Runtime("derived field has no initializer".to_string())
}

fn eval_expr(
    expr: &TypedExpr,
    runtime: &mut Runtime,
    signals: &(impl SignalLookup + ?Sized),
    params: &[Value],
    loops: &(impl LoopLookup + ?Sized),
    string_budget: &StringMemoryBudget,
    defaults: &RecordDefaults,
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
            interpolate_template(parts, runtime, signals, params, loops, string_budget)
                .map(Value::String)
        }
        TypedExprKind::FieldRead(field_id) => {
            let id = signals
                .lookup(*field_id)
                .ok_or_else(|| EvalError::Runtime(format!("uninitialized field `{field_id}`")))?;
            runtime.get(id).clone()
        }
        TypedExprKind::ParamRead(param_id) => params
            .get(param_id.index())
            .cloned()
            .ok_or_else(|| EvalError::Runtime(format!("undefined parameter `{param_id}`"))),
        TypedExprKind::LoopRead(loop_var_id) => loops.lookup_loop(*loop_var_id, runtime),
        TypedExprKind::Theme(theme_id) => Ok(Value::Theme(defaults.theme(*theme_id)?)),
        TypedExprKind::Binary { op, lhs, rhs } => {
            let l = eval_expr(
                lhs,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            let r = eval_expr(
                rhs,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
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
        TypedExprKind::Unary { op, operand } => {
            let value = eval_expr(
                operand,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            match (op, &value, value.number()) {
                (UnaryOp::Neg, _, Some(n)) => Ok(match n.negate() {
                    Number::Int(n) => Value::Int(n),
                    Number::Float(n) => Value::Float(n),
                }),
                (UnaryOp::Not, Value::Bool(v), _) => Ok(Value::Bool(!v)),
                _ => Err(EvalError::Runtime(format!(
                    "prefix operator `{op:?}` cannot be applied to `{value}`"
                ))),
            }
        }
        TypedExprKind::Compare { op, lhs, rhs } => {
            let l = eval_expr(
                lhs,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            let r = eval_expr(
                rhs,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            compare_values(*op, &l, &r).map(Value::Bool)
        }
        TypedExprKind::Logical { op, lhs, rhs } => {
            let l = eval_bool_operand(
                *op,
                lhs,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            // The right operand is evaluated only when the left one cannot decide the result,
            // so an operand that is skipped cannot fail.
            let decided = match op {
                LogicOp::And => !l,
                LogicOp::Or => l,
            };
            if decided {
                return Ok(Value::Bool(l));
            }
            eval_bool_operand(
                *op,
                rhs,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )
            .map(Value::Bool)
        }
        TypedExprKind::IntToFloat(inner) => {
            match eval_expr(
                inner,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )? {
                Value::Int(v) => Ok(Value::Float(v as f64)),
                Value::Float(v) => Ok(Value::Float(v)),
                other => Err(EvalError::Runtime(format!(
                    "expected int for float coercion, found `{other}`"
                ))),
            }
        }
        TypedExprKind::List(items) => {
            // Both limits are checked before the list is built, and the running size stops
            // the evaluation at the first element that would exceed the value size limit.
            check_list_len(items.len())?;
            let mut size = items.len();
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                let value = eval_expr(
                    item,
                    runtime,
                    signals,
                    params,
                    loops,
                    string_budget,
                    defaults,
                )?;
                size = size.saturating_add(value.size());
                check_value_size(size)?;
                values.push(value);
            }
            Ok(Value::List(Compound::new(values, size)))
        }
        TypedExprKind::Record { record, fields } => {
            let stored = defaults.of(*record)?;
            let mut supplied: Vec<Option<Value>> = vec![None; stored.len()];
            for (index, value) in fields {
                let value = eval_expr(
                    value,
                    runtime,
                    signals,
                    params,
                    loops,
                    string_budget,
                    defaults,
                )?;
                *supplied
                    .get_mut(*index)
                    .ok_or_else(|| invalid_field(*index))? = Some(value);
            }
            // A field the construction omits takes the stored value of its default.
            let mut items = Vec::with_capacity(supplied.len());
            for (value, default) in supplied.into_iter().zip(stored) {
                let value = value.or_else(|| default.clone()).ok_or_else(|| {
                    EvalError::Runtime("record field has no stored default".to_string())
                })?;
                items.push(value);
            }
            let size = compound_size(&items);
            check_value_size(size)?;
            Ok(Value::Record(Compound::new(items, size)))
        }
        TypedExprKind::FieldGet { target, index } => {
            let fields = eval_record(
                target,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            fields
                .items()
                .get(*index)
                .cloned()
                .ok_or_else(|| invalid_field(*index))
        }
        TypedExprKind::RecordWith { base, fields } => {
            let base = eval_record(
                base,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            let mut items = base.items().to_vec();
            drop(base);
            for (index, value) in fields {
                let value = eval_expr(
                    value,
                    runtime,
                    signals,
                    params,
                    loops,
                    string_budget,
                    defaults,
                )?;
                *items.get_mut(*index).ok_or_else(|| invalid_field(*index))? = value;
            }
            let size = compound_size(&items);
            check_value_size(size)?;
            Ok(Value::Record(Compound::new(items, size)))
        }
        TypedExprKind::ListLen(list) => {
            let list = eval_list(
                list,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            Ok(Value::Int(i64::try_from(list.len()).unwrap_or(i64::MAX)))
        }
        TypedExprKind::ListAppend { list, item } => {
            let list = eval_list(
                list,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            let item = eval_expr(
                item,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            check_list_len(list.len().saturating_add(1))?;
            let size = list.size().saturating_add(1).saturating_add(item.size());
            check_value_size(size)?;
            let mut items = Vec::with_capacity(list.len() + 1);
            items.extend_from_slice(list.items());
            items.push(item);
            Ok(Value::List(Compound::new(items, size)))
        }
        TypedExprKind::ListRemoveAt { list, index } => {
            let list = eval_list(
                list,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            let index = eval_index(
                index,
                &list,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            let removed = &list.items()[index];
            let size = list.size().saturating_sub(1 + removed.size());
            let mut items = Vec::with_capacity(list.len() - 1);
            items.extend_from_slice(&list.items()[..index]);
            items.extend_from_slice(&list.items()[index + 1..]);
            Ok(Value::List(Compound::new(items, size)))
        }
        TypedExprKind::ListSetAt { list, index, item } => {
            let list = eval_list(
                list,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            let index = eval_index(
                index,
                &list,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            let item = eval_expr(
                item,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            let size = list
                .size()
                .saturating_sub(list.items()[index].size())
                .saturating_add(item.size());
            check_value_size(size)?;
            let mut items = list.items().to_vec();
            items[index] = item;
            Ok(Value::List(Compound::new(items, size)))
        }
        TypedExprKind::None => Ok(Value::None),
        TypedExprKind::Some(inner) => {
            let value = eval_expr(
                inner,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )?;
            let size = 1usize.saturating_add(value.size());
            check_value_size(size)?;
            Ok(Value::Some(Compound::new(vec![value], size)))
        }
        TypedExprKind::OptionIsSome(option) => match eval_option(
            option,
            runtime,
            signals,
            params,
            loops,
            string_budget,
            defaults,
        )? {
            Some(_) => Ok(Value::Bool(true)),
            None => Ok(Value::Bool(false)),
        },
        TypedExprKind::OptionIsNone(option) => match eval_option(
            option,
            runtime,
            signals,
            params,
            loops,
            string_budget,
            defaults,
        )? {
            Some(_) => Ok(Value::Bool(false)),
            None => Ok(Value::Bool(true)),
        },
        TypedExprKind::OptionUnwrapOr { option, default } => match eval_option(
            option,
            runtime,
            signals,
            params,
            loops,
            string_budget,
            defaults,
        )? {
            Some(inner) => Ok(inner),
            None => eval_expr(
                default,
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            ),
        },
        TypedExprKind::If(if_expr) => eval_if_expr(
            if_expr,
            runtime,
            signals,
            params,
            loops,
            string_budget,
            defaults,
        ),
    }
}

/// Evaluate a conditional expression iteratively across both its branches and any nested
/// conditional in the selected value position, so nested `if` values consume no extra stack
/// frames and `eval_expr`'s own frame does not grow.
#[inline(never)]
fn eval_if_expr(
    mut if_expr: &TypedIfExpr,
    runtime: &mut Runtime,
    signals: &(impl SignalLookup + ?Sized),
    params: &[Value],
    loops: &(impl LoopLookup + ?Sized),
    string_budget: &StringMemoryBudget,
    defaults: &RecordDefaults,
) -> Result<Value, EvalError> {
    loop {
        let mut selected = if_expr.else_value();
        for branch in if_expr.branches() {
            match eval_expr(
                branch.condition(),
                runtime,
                signals,
                params,
                loops,
                string_budget,
                defaults,
            )? {
                Value::Bool(true) => {
                    selected = branch.value();
                    break;
                }
                Value::Bool(false) => {}
                other => return Err(non_bool_condition_error(&other)),
            }
        }
        if let TypedExprKind::If(nested) = selected.kind() {
            if_expr = nested;
            continue;
        }
        return eval_expr(
            selected,
            runtime,
            signals,
            params,
            loops,
            string_budget,
            defaults,
        );
    }
}

#[inline(never)]
fn non_bool_condition_error(other: &Value) -> EvalError {
    EvalError::Runtime(format!(
        "conditional expression condition must be `bool`, found `{other}`"
    ))
}

/// Evaluate an operand that the compiler has typed as an option.
fn eval_option(
    operand: &TypedExpr,
    runtime: &mut Runtime,
    signals: &(impl SignalLookup + ?Sized),
    params: &[Value],
    loops: &(impl LoopLookup + ?Sized),
    string_budget: &StringMemoryBudget,
    defaults: &RecordDefaults,
) -> Result<Option<Value>, EvalError> {
    match eval_expr(
        operand,
        runtime,
        signals,
        params,
        loops,
        string_budget,
        defaults,
    )? {
        Value::None => Ok(None),
        Value::Some(cells) => cells
            .items()
            .first()
            .cloned()
            .map(Some)
            .ok_or_else(|| EvalError::Runtime("malformed `some` value".to_string())),
        Value::Theme(id) => Err(EvalError::Runtime(format!(
            "expected an option, found `<theme {}>`",
            id.name
        ))),
        other => Err(EvalError::Runtime(format!(
            "expected an option, found `{other}`"
        ))),
    }
}

fn invalid_field(index: usize) -> EvalError {
    EvalError::Runtime(format!("record has no field #{index}"))
}

/// Evaluate an operand that the compiler has typed as a record.
fn eval_record(
    operand: &TypedExpr,
    runtime: &mut Runtime,
    signals: &(impl SignalLookup + ?Sized),
    params: &[Value],
    loops: &(impl LoopLookup + ?Sized),
    string_budget: &StringMemoryBudget,
    defaults: &RecordDefaults,
) -> Result<Compound, EvalError> {
    match eval_expr(
        operand,
        runtime,
        signals,
        params,
        loops,
        string_budget,
        defaults,
    )? {
        Value::Record(fields) => Ok(fields),
        other => Err(EvalError::Runtime(format!(
            "expected a record, found `{other}`"
        ))),
    }
}

/// Evaluate an operand that the compiler has typed as a list.
fn eval_list(
    operand: &TypedExpr,
    runtime: &mut Runtime,
    signals: &(impl SignalLookup + ?Sized),
    params: &[Value],
    loops: &(impl LoopLookup + ?Sized),
    string_budget: &StringMemoryBudget,
    defaults: &RecordDefaults,
) -> Result<Compound, EvalError> {
    match eval_expr(
        operand,
        runtime,
        signals,
        params,
        loops,
        string_budget,
        defaults,
    )? {
        Value::List(items) => Ok(items),
        other => Err(EvalError::Runtime(format!(
            "expected a list, found `{other}`"
        ))),
    }
}

/// Evaluate a zero-based list index and check it against `0..len`.
#[allow(clippy::too_many_arguments)]
fn eval_index(
    operand: &TypedExpr,
    list: &Compound,
    runtime: &mut Runtime,
    signals: &(impl SignalLookup + ?Sized),
    params: &[Value],
    loops: &(impl LoopLookup + ?Sized),
    string_budget: &StringMemoryBudget,
    defaults: &RecordDefaults,
) -> Result<usize, EvalError> {
    match eval_expr(
        operand,
        runtime,
        signals,
        params,
        loops,
        string_budget,
        defaults,
    )? {
        Value::Int(index) => usize::try_from(index)
            .ok()
            .filter(|&index| index < list.len())
            .ok_or_else(|| {
                EvalError::Runtime(format!(
                    "list index {index} is out of range for a list of {} element(s)",
                    list.len()
                ))
            }),
        other => Err(EvalError::Runtime(format!(
            "expected an int index, found `{other}`"
        ))),
    }
}

/// Evaluate one operand of `&&` or `||`, which the compiler has typed as `bool`.
#[allow(clippy::too_many_arguments)]
fn eval_bool_operand(
    op: LogicOp,
    operand: &TypedExpr,
    runtime: &mut Runtime,
    signals: &(impl SignalLookup + ?Sized),
    params: &[Value],
    loops: &(impl LoopLookup + ?Sized),
    string_budget: &StringMemoryBudget,
    defaults: &RecordDefaults,
) -> Result<bool, EvalError> {
    match eval_expr(
        operand,
        runtime,
        signals,
        params,
        loops,
        string_budget,
        defaults,
    )? {
        Value::Bool(v) => Ok(v),
        other => Err(EvalError::Runtime(format!(
            "logical operator `{op:?}` cannot be applied to `{other}`"
        ))),
    }
}

fn apply_comparison<T: PartialOrd + ?Sized>(op: CompareOp, a: &T, b: &T) -> bool {
    match op {
        CompareOp::Eq => a == b,
        CompareOp::Ne => a != b,
        CompareOp::Lt => a < b,
        CompareOp::Le => a <= b,
        CompareOp::Gt => a > b,
        CompareOp::Ge => a >= b,
    }
}

/// Two `int` operands compare exactly as `i64`. When either operand is a `float`, an `int`
/// converts with `as f64` (nearest value, ties to even) and the comparison is IEEE 754; Weft
/// floats are always finite, so it is total and `0.0 == -0.0`. Strings compare by UTF-8 bytes
/// and booleans by value, with equality only. Two lists compare element by element and two
/// records field by field, with equality only; the compiler gives both operands one type.
fn compare_values(op: CompareOp, l: &Value, r: &Value) -> Result<bool, EvalError> {
    let equality = matches!(op, CompareOp::Eq | CompareOp::Ne);
    match (l, r) {
        (Value::List(a), Value::List(b))
        | (Value::Record(a), Value::Record(b))
        | (Value::Some(a), Value::Some(b))
            if equality =>
        {
            Ok((a == b) == (op == CompareOp::Eq))
        }
        (Value::None, Value::None) if equality => Ok(op == CompareOp::Eq),
        (Value::None, Value::Some(_)) | (Value::Some(_), Value::None) if equality => {
            Ok(op == CompareOp::Ne)
        }
        (Value::Int(a), Value::Int(b)) => Ok(apply_comparison(op, a, b)),
        (Value::String(a), Value::String(b)) if equality => {
            Ok(apply_comparison(op, a.as_str(), b.as_str()))
        }
        (Value::Bool(a), Value::Bool(b)) if equality => Ok(apply_comparison(op, a, b)),
        (Value::Theme(a), Value::Theme(b)) if equality => Ok((a == b) == (op == CompareOp::Eq)),
        _ => match (l.number(), r.number()) {
            (Some(a), Some(b)) => Ok(apply_comparison(op, &a.as_f64(), &b.as_f64())),
            _ => Err(EvalError::Runtime(format!(
                "comparison `{op:?}` cannot be applied to `{l}` and `{r}`"
            ))),
        },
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
    params: &[Value],
    loops: &(impl LoopLookup + ?Sized),
    budget: &StringMemoryBudget,
) -> Result<SharedStr, EvalError> {
    let lit_len: usize = parts
        .iter()
        .map(|part| match part {
            TemplatePart::Literal(s) => s.len(),
            TemplatePart::Field { .. } | TemplatePart::Param { .. } | TemplatePart::Loop { .. } => {
                0
            }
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
            TemplatePart::Param { param, .. } => {
                let value = params.get(param.index()).ok_or_else(|| {
                    EvalError::Runtime(format!(
                        "undefined parameter `{param}` in string interpolation"
                    ))
                })?;
                match value {
                    Value::String(s) => {
                        append_within_single_budget(&mut out, s.as_str(), budget)?;
                    }
                    other => {
                        let formatted = other.to_string();
                        append_within_single_budget(&mut out, &formatted, budget)?;
                    }
                }
            }
            TemplatePart::Loop { var, .. } => {
                let value = loops.lookup_loop(*var, runtime)?;
                match value {
                    Value::String(s) => {
                        append_within_single_budget(&mut out, s.as_str(), budget)?;
                    }
                    other => {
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
