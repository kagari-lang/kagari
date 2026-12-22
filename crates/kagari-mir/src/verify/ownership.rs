//! Declaration membership comes from the owner, not from uses or wire records.
use crate::{
    function::MirModule,
    verify::{MirVerificationError, MirVerificationErrorKind},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::MAX_PORTABLE_IDENTITY_RECORDS,
    },
};
use kagari_exec::{
    exec_types::identity::{AbiDeclarations, validate_membership},
    updates::{BodyRecord, SourceRecord, UpdateEvidence},
};
use std::collections::{HashMap, HashSet};

pub(crate) fn reference_error(cause: DefinitionReferenceError) -> MirVerificationError {
    MirVerificationError {
        function: None,
        block: None,
        instruction: None,
        span: None,
        kind: match cause {
            DefinitionReferenceError::Cancelled => MirVerificationErrorKind::Cancelled,
            DefinitionReferenceError::LimitExceeded => MirVerificationErrorKind::Limit {
                resource: "definitions",
                limit: MAX_PORTABLE_IDENTITY_RECORDS,
            },
            DefinitionReferenceError::InvalidContract => MirVerificationErrorKind::InvalidInstance,
        },
    }
}

fn declarations(
    module: &MirModule,
    cancel: &CancellationToken,
) -> Result<HashSet<DefinitionId>, DefinitionReferenceError> {
    let mut ids = AbiDeclarations::from(&module.abi).collect(&module.identity, cancel)?;
    let mut add = |id: &DefinitionId| {
        if id.module() != &module.identity {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        ids.insert(id.clone());
        Ok(())
    };
    // Locally declared bodies and the supplier's static slots contribute identities.
    // Generated placements, layouts, Native applications and copied slots do not.
    for function in &module.functions {
        check_cancel(cancel)?;
        let id = &function.instance.declaration;
        if function.instance.generated.is_some() {
            if !id.is_root() || id.module() != &module.identity {
                return Err(DefinitionReferenceError::InvalidContract);
            }
            continue;
        }
        match id.kind() {
            Some(DefinitionKind::Function | DefinitionKind::Method) => add(id)?,
            Some(DefinitionKind::Static) => {} // Declared by the supplier's slot, not by the body.
            _ => return Err(DefinitionReferenceError::InvalidContract),
        }
    }
    for slot in &module.module_slots {
        check_cancel(cancel)?;
        if slot.contract.supplier == module.identity {
            add(&slot.contract.declaration)?;
        }
    }
    for function in &module.functions {
        check_cancel(cancel)?;
        let id = &function.instance.declaration;
        if function.instance.generated.is_none()
            && !id.parent().is_some_and(|parent| {
                ids.contains(parent)
                    && (id.kind() != Some(DefinitionKind::Method) || !parent.is_root())
            })
        {
            return Err(DefinitionReferenceError::InvalidContract);
        }
    }
    Ok(ids)
}

pub(crate) fn validate_local(
    module: &MirModule,
    cancel: &CancellationToken,
) -> Result<HashSet<DefinitionId>, DefinitionReferenceError> {
    let declared = declarations(module, cancel)?;
    if module.dependencies.is_empty() {
        validate_membership(module, &declared, &HashSet::new(), cancel)?;
        return Ok(declared);
    }
    // Foreign declarations, including transitive imports, can only be resolved
    // by the linked verifier. A foreign name cannot excuse a missing local one.
    module.visit_definition_ids(
        &mut |id| {
            check_cancel(cancel)?;
            if id.module() != &module.identity || declared.contains(id) {
                Ok(())
            } else {
                Err(DefinitionReferenceError::InvalidContract)
            }
        },
        cancel,
    )?;
    Ok(declared)
}

pub(crate) struct ProgramDeclarations<'a> {
    owners: &'a HashMap<ModuleIdentity, usize>,
    declared: Vec<HashSet<DefinitionId>>,
}

#[derive(Default)]
pub(crate) struct ScopedEvidence<'a> {
    sources: Vec<&'a SourceRecord>,
    bodies: Vec<&'a BodyRecord>,
}

impl<'a> ProgramDeclarations<'a> {
    pub(crate) fn from_verified(
        owners: &'a HashMap<ModuleIdentity, usize>,
        declared: Vec<HashSet<DefinitionId>>,
    ) -> Self {
        debug_assert_eq!(owners.len(), declared.len());
        Self { owners, declared }
    }

    pub(crate) fn collect<'m>(
        modules: &[&'m MirModule],
        owners: &'a HashMap<ModuleIdentity, usize>,
        cancel: &CancellationToken,
    ) -> Result<Self, (&'m ModuleIdentity, DefinitionReferenceError)> {
        let mut declared = Vec::with_capacity(modules.len());
        for module in modules {
            let ids = declarations(module, cancel).map_err(|cause| (&module.identity, cause))?;
            declared.push(ids);
        }
        Ok(Self { owners, declared })
    }

    pub(crate) fn validate_in_closure(
        &self,
        record: &impl DefinitionReferences,
        visible: impl Fn(usize) -> bool + Copy,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.validate(record, visible, cancel)
    }

    /// Group checked placements by their reference scope without retaining dependency closures.
    pub(crate) fn evidence_by_module<'e>(
        &self,
        evidence: &'e UpdateEvidence,
        cancel: &CancellationToken,
    ) -> Result<Vec<ScopedEvidence<'e>>, (&'e ModuleIdentity, DefinitionReferenceError)> {
        let mut scopes: Vec<ScopedEvidence<'e>> = (0..self.declared.len())
            .map(|_| Default::default())
            .collect();
        let owner = |module: &'e ModuleIdentity| {
            check_cancel(cancel).map_err(|cause| (module, cause))?;
            self.owners
                .get(module)
                .copied()
                .ok_or((module, DefinitionReferenceError::InvalidContract))
        };
        for source in &evidence.sources {
            scopes[owner(source.declaration.module())?]
                .sources
                .push(source);
        }
        for body in &evidence.bodies {
            scopes[owner(body.requirement.origin.declaration.module())?]
                .bodies
                .push(body);
        }
        Ok(scopes)
    }

    pub(crate) fn validate_scoped_evidence(
        &self,
        evidence: ScopedEvidence<'_>,
        visible: impl Fn(usize) -> bool + Copy,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        for source in evidence.sources {
            self.check_reference(&source.declaration, visible, cancel)?;
            self.validate(&source.inputs, visible, cancel)?;
            self.validate(&source.calls, visible, cancel)?;
            // An authored default can be materialized under a foreign impl.
            self.validate(&source.bodies, |_| true, cancel)?;
        }
        for body in evidence.bodies {
            self.validate(body, visible, cancel)?;
        }
        Ok(())
    }

    pub(crate) fn validate_unscoped_evidence(
        &self,
        evidence: &UpdateEvidence,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        if let Some(manifest) = &evidence.source_manifest {
            self.validate(manifest, |_| true, cancel)?;
        }
        self.validate(&evidence.initializers, |_| true, cancel)?;
        self.validate(&evidence.targets, |_| true, cancel)?;
        self.validate(&evidence.selections, |_| true, cancel)
    }

    fn validate(
        &self,
        record: &impl DefinitionReferences,
        visible: impl Fn(usize) -> bool,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        record.visit_definition_ids(&mut |id| self.check_reference(id, &visible, cancel), cancel)
    }

    fn check_reference(
        &self,
        id: &DefinitionId,
        visible: impl Fn(usize) -> bool,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        if self
            .owners
            .get(id.module())
            .is_some_and(|&owner| visible(owner) && self.declared[owner].contains(id))
        {
            Ok(())
        } else {
            Err(DefinitionReferenceError::InvalidContract)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct InterruptedReferences {
        first: DefinitionId,
        second: DefinitionId,
    }

    impl DefinitionReferences for InterruptedReferences {
        fn visit_definition_ids(
            &self,
            visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
            cancel: &CancellationToken,
        ) -> Result<(), DefinitionReferenceError> {
            visit(&self.first)?;
            cancel.cancel();
            visit(&self.second)
        }
    }

    #[test]
    fn scoped_reference_walk_reports_cancellation_before_the_next_lookup() {
        let module = ModuleIdentity::single_file("consumer");
        let root = DefinitionId::root(module.clone()).unwrap();
        let record = InterruptedReferences {
            first: root.clone(),
            second: root.child(DefinitionKind::Function, "missing", 0).unwrap(),
        };
        let owners = [(module, 0)].into();
        let inventory = ProgramDeclarations {
            owners: &owners,
            declared: vec![[root].into()],
        };
        assert_eq!(
            inventory.validate_in_closure(
                &record,
                |owner| owner == 0,
                &CancellationToken::default(),
            ),
            Err(DefinitionReferenceError::Cancelled)
        );
    }
}
