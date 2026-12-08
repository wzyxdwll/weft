use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use weft_compiler::program::{Component, ComponentId};
use weft_compiler::ExecutableProgram;
use weft_layout::Size;
use weft_render::FontWeight;
use weft_syntax::FieldKind;

use crate::coordinator::FrameCoordinator;
use crate::frame::{prepare_frame_with_migration, PreparedFrame};
use crate::live::{InstanceId, InstanceIdentity, LiveComponent};
use crate::value::{
    EvalError, Rebound, StringMemoryBudget, Value, DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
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
        let entry = Some(Arc::from(revision.entry.as_path()));
        let live = LiveComponent::instantiate_entry(
            revision.program,
            revision.component_id,
            entry,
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

/// Ephemeral migration state spanning root instantiation and initial frame preparation of one
/// reload candidate. Holds one [`Rebound`] table for the whole candidate so allocations shared
/// across instances before the reload remain shared after it, and drops before the candidate is
/// returned or committed.
pub(crate) struct MigrationContext<'a> {
    old: &'a mut LiveComponent,
    preserve: bool,
    rebound: Rebound,
}

impl MigrationContext<'_> {
    fn extract_instance_state(
        &mut self,
        old_id: InstanceId,
        next_program: &ExecutableProgram,
        next_comp_id: ComponentId,
        budget: &StringMemoryBudget,
    ) -> Result<HashMap<String, Value>, String> {
        // Keep allocation identity across aliases and across instances while giving every
        // distinct retained allocation a charge owned exclusively by the candidate generation.
        //
        // A state migrates only when its type is identical in both programs. The two type
        // tables are unrelated, so the types are compared by their canonical descriptors,
        // which spell out every record the type reaches: its defining file, name, and
        // field names and types in order.
        let next_comp = next_program.component(next_comp_id);
        let next_states: HashMap<&str, String> = next_comp
            .fields()
            .iter()
            .filter(|f| f.kind() == FieldKind::State)
            .map(|f| (f.name(), next_program.type_descriptor(f.ty())))
            .collect();
        let current_program = Arc::clone(&self.old.program);
        let current_comp_id = self.old.instances.get(old_id).component_id;
        let current_comp = current_program.component(current_comp_id);
        let mut preserved = HashMap::new();
        for field in current_comp
            .fields()
            .iter()
            .filter(|f| f.kind() == FieldKind::State)
        {
            let same_type = next_states
                .get(field.name())
                .is_some_and(|next| *next == current_program.type_descriptor(field.ty()));
            if !same_type {
                continue;
            }
            let Some(sig_id) = self.old.instances.get(old_id).signals[field.id().index()] else {
                continue;
            };
            let value = self
                .old
                .runtime
                .get(sig_id)
                .clone()
                .map_err(EvalError::into_message)?;
            if let Value::Theme(identity) = &value {
                let declared_in_candidate = next_program.themes().iter().any(|theme| {
                    theme.name() == identity.name.as_ref()
                        && theme.file() == identity.file.as_deref()
                });
                if !declared_in_candidate {
                    continue;
                }
            }
            let value = budget
                .rebind(&value, &mut self.rebound)
                .map_err(EvalError::into_message)?;
            preserved.insert(field.name().to_owned(), value);
        }
        Ok(preserved)
    }

    pub(crate) fn extract_migrated_root_state(
        &mut self,
        next_program: &ExecutableProgram,
        next_comp_id: ComponentId,
        budget: &StringMemoryBudget,
    ) -> Result<HashMap<String, Value>, String> {
        if !self.preserve {
            return Ok(HashMap::new());
        }
        self.extract_instance_state(InstanceId::ROOT, next_program, next_comp_id, budget)
    }

    pub(crate) fn extract_migrated_state(
        &mut self,
        identity: &InstanceIdentity,
        next_program: &ExecutableProgram,
        next_comp_id: ComponentId,
        budget: &StringMemoryBudget,
    ) -> Result<HashMap<String, Value>, String> {
        if !self.preserve {
            return Ok(HashMap::new());
        }
        let Some(&old_id) = self.old.instances_by_identity.get(identity) else {
            return Ok(HashMap::new());
        };
        self.extract_instance_state(old_id, next_program, next_comp_id, budget)
    }
}

impl LiveComponent {
    #[cfg(test)]
    pub(crate) fn migrate(&mut self, revision: &Revision, preserve: bool) -> Result<Self, String> {
        assert!(
            !self.has_open_preparation(),
            "old generation must have no open preparation when migrating"
        );
        let budget = self.string_budget.with_same_limits();
        let mut ctx = MigrationContext {
            old: self,
            preserve,
            rebound: Rebound::default(),
        };
        let preserved =
            ctx.extract_migrated_root_state(&revision.program, revision.component_id, &budget)?;
        drop(ctx);
        let mut candidate = Self::instantiate_entry(
            Arc::clone(&revision.program),
            revision.component_id,
            Some(Arc::from(revision.entry.as_path())),
            budget,
            preserved,
        )?;
        if preserve {
            candidate.record_prior_mounted_from(self);
        }
        Ok(candidate)
    }

    pub(crate) fn migrate_and_prepare<M>(
        &mut self,
        revision: &Revision,
        preserve: bool,
        viewport: Size,
        max_frame_text_bytes: usize,
        measure_text: M,
    ) -> Result<(Self, PreparedFrame), String>
    where
        M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
    {
        assert!(
            !self.has_open_preparation(),
            "old generation must have no open preparation when preparing a reload candidate"
        );
        let budget = self.string_budget.with_same_limits();
        let mut ctx = MigrationContext {
            old: self,
            preserve,
            rebound: Rebound::default(),
        };
        let preserved =
            ctx.extract_migrated_root_state(&revision.program, revision.component_id, &budget)?;
        let mut candidate = Self::instantiate_entry(
            Arc::clone(&revision.program),
            revision.component_id,
            Some(Arc::from(revision.entry.as_path())),
            budget,
            preserved,
        )?;
        let frame = prepare_frame_with_migration(
            &mut candidate,
            viewport,
            max_frame_text_bytes,
            measure_text,
            Some(&mut ctx),
        )?;
        drop(ctx);
        if preserve {
            candidate.record_prior_mounted_from(self);
        }
        Ok((candidate, frame))
    }
}
