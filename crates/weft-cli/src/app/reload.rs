use super::*;

impl FrameCoordinator {
    pub(super) fn from_program(program: Program) -> Result<Self, String> {
        let live = LiveComponent::instantiate(
            program.decl,
            &program.compiled,
            StringMemoryBudget::new(
                DEFAULT_MAX_INTERPOLATED_STRING_BYTES,
                DEFAULT_MAX_TOTAL_RETAINED_STRING_BYTES,
            ),
            HashMap::new(),
        )?;
        let mut coordinator = Self::new(live);
        coordinator.entry = Some(program.entry);
        Ok(coordinator)
    }

    pub(super) fn accept_reload(&mut self, result: Revision, diagnostics: &mut impl Write) {
        self.pending = match result {
            Ok(program) => Some(program),
            Err(error) => {
                error.report(diagnostics);
                None
            }
        };
    }
}

impl LiveComponent {
    pub(super) fn migrate(&mut self, program: &Program, preserve: bool) -> Result<Self, String> {
        let budget = StringMemoryBudget::new(
            self.string_budget.max_single_bytes,
            self.string_budget.max_total_bytes,
        );
        let mut preserved = HashMap::new();
        if preserve {
            // Keep allocation identity across aliases while giving every distinct retained
            // buffer a tracker owned exclusively by the candidate generation.
            let mut strings = HashMap::new();
            for field in self
                .decl
                .fields
                .iter()
                .filter(|f| f.kind == FieldKind::State)
            {
                let Some(next) = program.compiled.reactive_fields.get(&field.name) else {
                    continue;
                };
                if next.kind != FieldKind::State
                    || next.ty.as_ref() != self.field_types.get(&field.name)
                {
                    continue;
                }
                let mut value = self
                    .runtime
                    .get(self.signals[&field.name])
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
                preserved.insert(field.name.clone(), value);
            }
        }
        Self::instantiate(
            Arc::clone(&program.decl),
            &program.compiled,
            budget,
            preserved,
        )
    }
}
