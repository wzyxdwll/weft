use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use weft_compiler::program::{Component, ComponentId, Field};
use weft_compiler::{ExecutableProgram, ValueType};
use weft_layout::Size;
use weft_render::FontWeight;
use weft_syntax::FieldKind;

use crate::coordinator::FrameCoordinator;
use crate::frame::{prepare_frame_with_migration, PreparedFrame};
use crate::host::{HostSetup, HostValueMap};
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

    /// Executable program for this revision.
    pub fn program(&self) -> &Arc<ExecutableProgram> {
        &self.program
    }

    /// Root component id for this revision.
    pub fn component_id(&self) -> ComponentId {
        self.component_id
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
        Self::from_revision_with_host(revision, HostSetup::default())
    }

    /// Create a coordinator from `revision` with host-supplied initial root prop values and
    /// callback bindings (RFC 0010).
    pub fn from_revision_with_host(revision: Revision, setup: HostSetup) -> Result<Self, String> {
        let entry = Some(Arc::from(revision.entry.as_path()));
        let live = LiveComponent::instantiate_entry_with_host(
            revision.program,
            revision.component_id,
            entry,
            StringMemoryBudget::new(
                DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
                DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
            ),
            HashMap::new(),
            setup,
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

    pub(crate) fn extract_host_carry_over(
        &mut self,
        next_program: &ExecutableProgram,
        next_comp_id: ComponentId,
        budget: &StringMemoryBudget,
    ) -> Result<HashMap<String, Value>, String> {
        let current_program = Arc::clone(&self.old.program);
        let current_comp = current_program.component(self.old.component_id);
        let next_comp = next_program.component(next_comp_id);
        let next_props: HashMap<&str, &Field> = next_comp
            .fields()
            .iter()
            .filter(|f| f.kind() == FieldKind::Prop)
            .map(|f| (f.name(), f))
            .collect();

        let mut preserved_props = HashMap::new();
        for prop_name in &self.old.host_state.written_props {
            let Some(old_field) = current_comp
                .fields()
                .iter()
                .find(|f| f.kind() == FieldKind::Prop && f.name() == prop_name)
            else {
                return Err(format!(
                    "host prop `{prop_name}` is missing from active root component `{}`",
                    current_comp.name()
                ));
            };
            let Some(&next_field) = next_props.get(prop_name.as_str()) else {
                return Err(format!(
                    "host prop `{prop_name}` is not declared on root component `{}`",
                    next_comp.name()
                ));
            };
            if matches!(next_field.ty(), ValueType::Action(_)) {
                return Err(format!(
                    "host prop `{prop_name}` changed to an `action` type on root component `{}`",
                    next_comp.name()
                ));
            }
            if current_program.type_descriptor(old_field.ty())
                != next_program.type_descriptor(next_field.ty())
            {
                return Err(format!(
                    "host prop `{prop_name}` changed type on root component `{}`",
                    next_comp.name()
                ));
            }
            let Some(sig_id) = self
                .old
                .instances
                .get(InstanceId::ROOT)
                .signals
                .get(old_field.id().index())
                .copied()
                .flatten()
            else {
                return Err(format!(
                    "host prop `{prop_name}` has no runtime signal on active root component"
                ));
            };
            let value = self
                .old
                .runtime
                .get(sig_id)
                .clone()
                .map_err(|err| format!("host prop `{prop_name}`: {}", err.into_message()))?;
            if let Value::Theme(identity) = &value {
                let declared_in_candidate = next_program.themes().iter().any(|theme| {
                    theme.name() == identity.name.as_ref()
                        && theme.file() == identity.file.as_deref()
                });
                if !declared_in_candidate {
                    return Err(format!(
                        "host prop `{prop_name}` references theme `{}` which is not declared in the reloaded program",
                        identity.name
                    ));
                }
            }
            let rebound = budget
                .rebind(&value, &mut self.rebound)
                .map_err(|err| format!("host prop `{prop_name}`: {}", err.into_message()))?;
            preserved_props.insert(prop_name.clone(), rebound);
        }

        for cb_name in &self.old.host_state.bound_callbacks {
            let Some(old_field) = current_comp
                .fields()
                .iter()
                .find(|f| f.kind() == FieldKind::Prop && f.name() == cb_name)
            else {
                return Err(format!(
                    "host callback `{cb_name}` is missing from active root component `{}`",
                    current_comp.name()
                ));
            };
            let Some(&next_field) = next_props.get(cb_name.as_str()) else {
                return Err(format!(
                    "host callback `{cb_name}` is not declared on root component `{}`",
                    next_comp.name()
                ));
            };
            if !matches!(next_field.ty(), ValueType::Action(_)) {
                return Err(format!(
                    "host callback `{cb_name}` is no longer an `action` prop on root component `{}`",
                    next_comp.name()
                ));
            }
            if current_program.type_descriptor(old_field.ty())
                != next_program.type_descriptor(next_field.ty())
            {
                return Err(format!(
                    "host callback `{cb_name}` changed signature on root component `{}`",
                    next_comp.name()
                ));
            }
        }

        Ok(preserved_props)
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
        let host_state = self.host_state.clone();
        let mut ctx = MigrationContext {
            old: self,
            preserve,
            rebound: Rebound::default(),
        };
        let preserved_root_props =
            ctx.extract_host_carry_over(&revision.program, revision.component_id, &budget)?;
        let preserved =
            ctx.extract_migrated_root_state(&revision.program, revision.component_id, &budget)?;
        drop(ctx);
        let mut candidate = Self::instantiate_entry_inner(
            Arc::clone(&revision.program),
            revision.component_id,
            Some(Arc::from(revision.entry.as_path())),
            budget,
            preserved,
            preserved_root_props,
            HostValueMap::default(),
            host_state,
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
        let host_state = self.host_state.clone();
        let mut ctx = MigrationContext {
            old: self,
            preserve,
            rebound: Rebound::default(),
        };
        let preserved_root_props =
            ctx.extract_host_carry_over(&revision.program, revision.component_id, &budget)?;
        let preserved =
            ctx.extract_migrated_root_state(&revision.program, revision.component_id, &budget)?;
        let mut candidate = Self::instantiate_entry_inner(
            Arc::clone(&revision.program),
            revision.component_id,
            Some(Arc::from(revision.entry.as_path())),
            budget,
            preserved,
            preserved_root_props,
            HostValueMap::default(),
            host_state,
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
