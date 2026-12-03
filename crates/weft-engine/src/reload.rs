use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use weft_compiler::program::{Component, ComponentId};
use weft_compiler::{ExecutableProgram, ValueType};
use weft_syntax::FieldKind;

use crate::coordinator::FrameCoordinator;
use crate::live::LiveComponent;
use crate::value::{
    EvalError, SharedStr, StringMemoryBudget, Value, DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
    DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
};

#[derive(Debug)]
pub struct Revision {
    pub(crate) entry: PathBuf,
    pub(crate) program: Arc<ExecutableProgram>,
    pub(crate) component_id: ComponentId,
}

impl Revision {
    pub fn new(entry: PathBuf, program: Arc<ExecutableProgram>) -> Option<Self> {
        let component_id = program.runnable_component()?;
        Some(Self {
            entry,
            program,
            component_id,
        })
    }

    pub fn entry(&self) -> &Path {
        &self.entry
    }

    pub fn component_name(&self) -> &str {
        self.component().name()
    }

    pub(crate) fn component(&self) -> &Component {
        self.program.component(self.component_id)
    }
}

#[derive(Debug)]
pub enum ReloadUpdate {
    Ready(Revision),
    Invalidated,
}

impl FrameCoordinator {
    pub fn from_revision(revision: Revision) -> Result<Self, String> {
        let live = LiveComponent::instantiate(
            revision.program,
            revision.component_id,
            StringMemoryBudget::new(
                DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
                DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
            ),
            HashMap::new(),
        )?;
        let mut coordinator = Self::new(live);
        coordinator.entry = Some(revision.entry);
        Ok(coordinator)
    }

    pub fn accept_reload(&mut self, update: ReloadUpdate) {
        self.pending = match update {
            ReloadUpdate::Ready(revision) => Some(revision),
            ReloadUpdate::Invalidated => None,
        };
    }
}

impl LiveComponent {
    pub(crate) fn migrate(&mut self, revision: &Revision, preserve: bool) -> Result<Self, String> {
        let budget = StringMemoryBudget::new(
            self.string_budget.max_single_bytes,
            self.string_budget.max_total_bytes,
        );
        let mut preserved = HashMap::new();
        if preserve {
            // Keep allocation identity across aliases while giving every distinct retained
            // buffer a tracker owned exclusively by the candidate generation.
            let next_comp = revision.component();
            let next_states: HashMap<&str, ValueType> = next_comp
                .fields()
                .iter()
                .filter(|f| f.kind() == FieldKind::State)
                .map(|f| (f.name(), f.ty()))
                .collect();
            let mut strings = HashMap::new();
            let current_program = Arc::clone(&self.program);
            let current_comp = current_program.component(self.component_id);
            for field in current_comp
                .fields()
                .iter()
                .filter(|f| f.kind() == FieldKind::State)
            {
                if next_states.get(field.name()).copied() != Some(field.ty()) {
                    continue;
                }
                let mut value = self
                    .runtime
                    .get(self.signals[field.id().index()])
                    .clone()
                    .map_err(EvalError::into_message)?;
                if let Value::String(old) = &value {
                    let rebound = strings.entry(Arc::as_ptr(&old.text)).or_insert_with(|| {
                        let string = SharedStr {
                            text: old.to_arc_str(),
                            tracker: None,
                        };
                        budget.commit_retained_value(Value::String(string), None)
                    });
                    value = rebound.clone().map_err(EvalError::into_message)?;
                }
                preserved.insert(field.name().to_owned(), value);
            }
        }
        Self::instantiate(
            Arc::clone(&revision.program),
            revision.component_id,
            budget,
            preserved,
        )
    }
}
