//! Static `.wf` value types and the per-analysis type table (RFC 0006).
//!
//! [`ValueType`] stays `Copy` and cheap to compare: compound types are interned in one
//! [`TypeTable`] per analysis that every module of the graph shares, so two occurrences of
//! `list<int>` carry the same id and type equality is `==`.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use weft_syntax::Span;

use crate::program::TypedExpr;

/// Maximum nesting of lists and records inside one another (RFC 0006 Limits).
pub const MAX_TYPE_DEPTH: usize = 32;

/// Interned `list<T>` type, valid only within the [`TypeTable`] that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ListTypeId(u32);

/// Interned `option<T>` type, valid only within the [`TypeTable`] that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OptionTypeId(u32);

/// Nominal record type, naming one declaration (identified by its defining file and name)
/// within the [`TypeTable`] that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RecordId(u32);

/// Interned `action(T, ...)` type, valid only within the [`TypeTable`] that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ActionTypeId(u32);

impl ListTypeId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

impl OptionTypeId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

impl RecordId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

impl ActionTypeId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Static `.wf` value type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValueType {
    Int,
    Float,
    String,
    Bool,
    Theme,
    List(ListTypeId),
    Option(OptionTypeId),
    Record(RecordId),
    Action(ActionTypeId),
}

impl ValueType {
    pub fn is_numeric(self) -> bool {
        matches!(self, Self::Int | Self::Float)
    }

    /// `int`, `float`, `string` or `bool`: the types a label or placeholder can display.
    pub fn is_scalar(self) -> bool {
        matches!(self, Self::Int | Self::Float | Self::String | Self::Bool)
    }

    /// Short label of the type's kind. Use [`TypeTable::label`] for the full spelling of a
    /// compound type.
    pub fn label(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Float => "float",
            Self::String => "string",
            Self::Bool => "bool",
            Self::Theme => "theme",
            Self::List(_) => "list",
            Self::Option(_) => "option",
            Self::Record(_) => "record",
            Self::Action(_) => "action",
        }
    }
}

/// One field of a record declaration with its resolved type.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordField {
    pub(crate) name: String,
    pub(crate) ty: ValueType,
    /// Whether the declaration wrote `= expression`.
    pub(crate) has_default: bool,
    /// Lowered constant default, present only for an error-free declaration.
    pub(crate) default: Option<TypedExpr>,
    pub(crate) span: Span,
}

impl RecordField {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub const fn ty(&self) -> ValueType {
        self.ty
    }

    /// Whether a construction may omit this field.
    pub const fn has_default(&self) -> bool {
        self.has_default
    }

    /// Lowered constant default. The engine evaluates it once per program generation, and a
    /// construction that omits the field uses the stored value.
    pub const fn default(&self) -> Option<&TypedExpr> {
        self.default.as_ref()
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// A record declaration: its defining file and name identify the type.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordDef {
    pub(crate) name: String,
    pub(crate) file: Option<Arc<Path>>,
    pub(crate) public: bool,
    pub(crate) span: Span,
    pub(crate) fields: Vec<RecordField>,
    /// Nesting depth of the record: one more than its deepest field type.
    pub(crate) depth: usize,
    /// The declaration has an error, so every use of the record stays silent and its type is
    /// unknown. `fields` then holds only the fields that resolved.
    pub(crate) broken: bool,
}

impl RecordDef {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Root-relative defining file, or `None` for single-buffer analysis.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    pub const fn is_public(&self) -> bool {
        self.public
    }

    pub const fn span(&self) -> Span {
        self.span
    }

    /// Fields in declaration order.
    pub fn fields(&self) -> &[RecordField] {
        &self.fields
    }

    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }

    /// Whether every field declares a default, so `Name()` and the type's default value exist.
    pub fn has_default(&self) -> bool {
        self.fields.iter().all(|f| f.has_default)
    }
}

/// Interner and record table shared by every module of one analysis.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TypeTable {
    lists: Vec<ValueType>,
    list_ids: HashMap<ValueType, ListTypeId>,
    options: Vec<ValueType>,
    option_ids: HashMap<ValueType, OptionTypeId>,
    actions: Vec<Box<[ValueType]>>,
    action_ids: HashMap<Box<[ValueType]>, ActionTypeId>,
    records: Vec<RecordDef>,
    default_order: Vec<RecordId>,
}

impl TypeTable {
    /// Intern `list<elem>`. The caller checks the nesting limit with [`TypeTable::depth`].
    pub(crate) fn list_of(&mut self, elem: ValueType) -> ValueType {
        if let Some(&id) = self.list_ids.get(&elem) {
            return ValueType::List(id);
        }
        let id = ListTypeId(u32::try_from(self.lists.len()).expect("list type count fits u32"));
        self.lists.push(elem);
        self.list_ids.insert(elem, id);
        ValueType::List(id)
    }

    /// Intern `option<inner>`. The caller checks the nesting limit with [`TypeTable::depth`].
    pub(crate) fn option_of(&mut self, inner: ValueType) -> ValueType {
        if let Some(&id) = self.option_ids.get(&inner) {
            return ValueType::Option(id);
        }
        let id =
            OptionTypeId(u32::try_from(self.options.len()).expect("option type count fits u32"));
        self.options.push(inner);
        self.option_ids.insert(inner, id);
        ValueType::Option(id)
    }

    /// Intern `action(params...)`.
    pub(crate) fn action_of(&mut self, params: &[ValueType]) -> ValueType {
        if let Some(&id) = self.action_ids.get(params) {
            return ValueType::Action(id);
        }
        let id =
            ActionTypeId(u32::try_from(self.actions.len()).expect("action type count fits u32"));
        let boxed: Box<[ValueType]> = params.into();
        self.actions.push(boxed.clone());
        self.action_ids.insert(boxed, id);
        ValueType::Action(id)
    }

    pub(crate) fn add_record(&mut self, def: RecordDef) -> RecordId {
        let id = RecordId(u32::try_from(self.records.len()).expect("record count fits u32"));
        self.records.push(def);
        id
    }

    pub(crate) fn record_mut(&mut self, id: RecordId) -> &mut RecordDef {
        &mut self.records[id.index()]
    }

    /// Id that the next [`TypeTable::add_record`] call returns.
    pub(crate) fn next_record_id(&self) -> RecordId {
        RecordId(u32::try_from(self.records.len()).expect("record count fits u32"))
    }

    pub(crate) fn push_default_order(&mut self, id: RecordId) {
        self.default_order.push(id);
    }

    /// Every record of the analyzed graph, ordered so that each record follows the records
    /// its field defaults construct. Evaluating defaults in this order never needs a default
    /// that is not stored yet.
    pub fn default_order(&self) -> &[RecordId] {
        &self.default_order
    }

    /// Element type of an interned list type.
    pub fn list_element(&self, id: ListTypeId) -> ValueType {
        self.lists[id.index()]
    }

    /// Inner type of an interned option type.
    pub fn option_inner(&self, id: OptionTypeId) -> ValueType {
        self.options[id.index()]
    }

    /// Parameter types of an interned action type.
    pub fn action_params(&self, id: ActionTypeId) -> &[ValueType] {
        &self.actions[id.index()]
    }

    pub fn record(&self, id: RecordId) -> &RecordDef {
        &self.records[id.index()]
    }

    /// All records of the analyzed graph, indexed by [`RecordId`].
    pub fn records(&self) -> &[RecordDef] {
        &self.records
    }

    /// Full spelling of a type for diagnostics and `weft ir`, such as `list<Todo>`.
    pub fn label(&self, ty: ValueType) -> String {
        let mut out = String::new();
        self.write_type(ty, false, &mut out);
        out
    }

    /// Write `ty`, naming a record by its bare name or, for a descriptor, by defining file and
    /// name. List and option nesting is unwound in a loop, and an action parameter is never an
    /// action, so the recursion is one level deep.
    fn write_type(&self, ty: ValueType, descriptor: bool, out: &mut String) {
        let mut ty = ty;
        let mut wrappers = 0usize;
        loop {
            match ty {
                ValueType::List(id) => {
                    out.push_str("list<");
                    wrappers += 1;
                    ty = self.list_element(id);
                }
                ValueType::Option(id) => {
                    out.push_str("option<");
                    wrappers += 1;
                    ty = self.option_inner(id);
                }
                _ => break,
            }
        }
        match ty {
            ValueType::Record(id) if descriptor => self.write_record_name(id, out),
            ValueType::Record(id) => out.push_str(&self.record(id).name),
            ValueType::Action(id) => {
                out.push_str("action");
                let params = self.action_params(id);
                if descriptor || !params.is_empty() {
                    out.push('(');
                    for (i, param) in params.iter().enumerate() {
                        if i > 0 {
                            out.push_str(if descriptor { "," } else { ", " });
                        }
                        self.write_type(*param, descriptor, out);
                    }
                    out.push(')');
                }
            }
            ValueType::Int
            | ValueType::Float
            | ValueType::String
            | ValueType::Bool
            | ValueType::Theme => {
                out.push_str(ty.label());
            }
            ValueType::List(_) | ValueType::Option(_) => {
                unreachable!("list and option wrappers are unwound above");
            }
        }
        for _ in 0..wrappers {
            out.push('>');
        }
    }

    /// Whether the type has a default value: scalars, lists, options and callbacks always do, and a
    /// record does when every field declares a default.
    pub fn has_default(&self, ty: ValueType) -> bool {
        match ty {
            ValueType::Record(id) => self.record(id).has_default(),
            ValueType::Theme => false,
            ValueType::Int
            | ValueType::Float
            | ValueType::String
            | ValueType::Bool
            | ValueType::List(_)
            | ValueType::Option(_)
            | ValueType::Action(_) => true,
        }
    }

    /// Nesting of lists, options and records inside one another. A scalar or action has depth 0,
    /// `list<int>`, `option<int>` and a record of scalars have depth 1.
    pub fn depth(&self, ty: ValueType) -> usize {
        let mut ty = ty;
        let mut depth = 0usize;
        loop {
            match ty {
                ValueType::List(id) => {
                    depth += 1;
                    ty = self.list_element(id);
                }
                ValueType::Option(id) => {
                    depth += 1;
                    ty = self.option_inner(id);
                }
                ValueType::Record(id) => return depth + self.record(id).depth,
                ValueType::Int
                | ValueType::Float
                | ValueType::String
                | ValueType::Bool
                | ValueType::Theme
                | ValueType::Action(_) => return depth,
            }
        }
    }

    /// The record that `ty` names directly or through list and option wrappers, if any.
    pub(crate) fn mentioned_record(&self, ty: ValueType) -> Option<RecordId> {
        let mut ty = ty;
        loop {
            match ty {
                ValueType::List(id) => ty = self.list_element(id),
                ValueType::Option(id) => ty = self.option_inner(id),
                ValueType::Record(id) => return Some(id),
                ValueType::Int
                | ValueType::Float
                | ValueType::String
                | ValueType::Bool
                | ValueType::Theme
                | ValueType::Action(_) => return None,
            }
        }
    }

    /// Program-independent canonical description of a type for comparing the types of two
    /// different programs, as hot reload does. It names each record by its defining file and
    /// name and lists, once per record the type reaches, the record's field names in order
    /// with their types, so a change anywhere in the reachable declarations changes it.
    pub fn descriptor(&self, ty: ValueType) -> String {
        let mut reached: BTreeSet<RecordId> = BTreeSet::new();
        let mut pending = Vec::new();
        self.mentioned_in_descriptor(ty, &mut pending);
        while let Some(id) = pending.pop() {
            if !reached.insert(id) {
                continue;
            }
            for field in &self.record(id).fields {
                self.mentioned_in_descriptor(field.ty, &mut pending);
            }
        }
        let mut text = String::new();
        self.write_type(ty, true, &mut text);
        let mut definitions: Vec<String> = reached
            .iter()
            .map(|&id| {
                let mut def = String::new();
                self.write_record_name(id, &mut def);
                def.push('{');
                for (i, field) in self.record(id).fields.iter().enumerate() {
                    if i > 0 {
                        def.push(',');
                    }
                    def.push_str(&field.name);
                    def.push(':');
                    self.write_type(field.ty, true, &mut def);
                }
                def.push('}');
                def
            })
            .collect();
        definitions.sort();
        for def in definitions {
            text.push(';');
            text.push_str(&def);
        }
        text
    }

    fn mentioned_in_descriptor(&self, ty: ValueType, out: &mut Vec<RecordId>) {
        match ty {
            ValueType::Action(id) => out.extend(
                self.action_params(id)
                    .iter()
                    .filter_map(|&param| self.mentioned_record(param)),
            ),
            other => out.extend(self.mentioned_record(other)),
        }
    }

    fn write_record_name(&self, id: RecordId, out: &mut String) {
        let record = self.record(id);
        out.push_str("record ");
        match record.file() {
            Some(file) => out.push_str(&file.to_string_lossy().replace('\\', "/")),
            None => out.push_str("<source>"),
        }
        out.push_str("::");
        out.push_str(&record.name);
    }
}
