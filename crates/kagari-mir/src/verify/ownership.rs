//! Declaration membership comes from the owner, not from uses or wire records.
use crate::{
    function::MirModule,
    verify::{MirVerificationError, MirVerificationErrorKind},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::MAX_PORTABLE_IDENTITY_RECORDS,
    },
};
use kagari_contract::{
    types::identity::{AbiDeclarations, validate_membership},
    updates::UpdateEvidence,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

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
        if ids.len() > MAX_PORTABLE_IDENTITY_RECORDS {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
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

fn portable_nodes(
    declared: &HashSet<DefinitionId>,
    remaining: usize,
    cancel: &CancellationToken,
) -> Result<usize, DefinitionReferenceError> {
    let extra = remaining
        .checked_sub(declared.len())
        .ok_or(DefinitionReferenceError::LimitExceeded)?;
    let mut ancestors = HashSet::new();
    for id in declared {
        check_cancel(cancel)?;
        let mut parent = id.parent();
        while let Some(id) = parent {
            // Count implicit wire ancestors without granting them membership.
            if declared.contains(id) || !ancestors.insert(id) {
                break;
            }
            if ancestors.len() > extra {
                return Err(DefinitionReferenceError::LimitExceeded);
            }
            parent = id.parent();
        }
    }
    Ok(declared.len() + ancestors.len())
}

pub(crate) fn validate_local(
    module: &MirModule,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    let declared = declarations(module, cancel)?;
    portable_nodes(&declared, MAX_PORTABLE_IDENTITY_RECORDS, cancel)?;
    if module.dependencies.is_empty() {
        return validate_membership(module, &declared, &HashSet::new(), cancel);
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
    )
}

pub(crate) struct ProgramDeclarations<'a> {
    owners: &'a HashMap<ModuleIdentity, usize>,
    declared: Vec<HashSet<DefinitionId>>,
}

impl<'a> ProgramDeclarations<'a> {
    pub(crate) fn collect<'m>(
        modules: &'m [MirModule],
        owners: &'a HashMap<ModuleIdentity, usize>,
        cancel: &CancellationToken,
    ) -> Result<Self, (&'m ModuleIdentity, DefinitionReferenceError)> {
        let mut declared = Vec::with_capacity(modules.len());
        let mut remaining = MAX_PORTABLE_IDENTITY_RECORDS;
        for module in modules {
            let ids = declarations(module, cancel).map_err(|cause| (&module.identity, cause))?;
            remaining -= portable_nodes(&ids, remaining, cancel)
                .map_err(|cause| (&module.identity, cause))?;
            declared.push(ids);
        }
        Ok(Self { owners, declared })
    }

    pub(crate) fn validate_in_closure(
        &self,
        record: &impl DefinitionReferences,
        index: usize,
        dependencies: &HashSet<usize>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.validate(
            record,
            |owner| owner == index || dependencies.contains(&owner),
            cancel,
        )
    }

    /// Check references after aggregate evidence admission has bounded the walk
    /// and reconciled authored sources and executable body placements.
    pub(crate) fn validate_evidence<'e>(
        &self,
        evidence: &'e UpdateEvidence,
        scopes: &[Arc<[usize]>],
        root: &'e ModuleIdentity,
        cancel: &CancellationToken,
    ) -> Result<(), (&'e ModuleIdentity, DefinitionReferenceError)> {
        let publication_error = |cause| (root, cause);
        check_cancel(cancel).map_err(publication_error)?;
        if let Some(manifest) = &evidence.source_manifest {
            self.validate(manifest, |_| true, cancel)
                .map_err(publication_error)?;
        }
        for source in &evidence.sources {
            let module = source.declaration.module();
            let error = |cause| (module, cause);
            let scope = self.evidence_scope(module, scopes).map_err(error)?;
            let visible = |owner| scope.binary_search(&owner).is_ok();
            self.check_reference(&source.declaration, visible, cancel)
                .map_err(error)?;
            if let Some(generic) = &source.generic {
                self.validate(generic, visible, cancel).map_err(error)?;
            }
            self.validate(&source.inputs, visible, cancel)
                .map_err(error)?;
            self.validate(&source.calls, visible, cancel)
                .map_err(error)?;
            // An authored default can be materialized under a foreign impl.
            self.validate(&source.bodies, |_| true, cancel)
                .map_err(error)?;
        }
        for body in &evidence.bodies {
            let module = body.requirement.origin.declaration.module();
            let error = |cause| (module, cause);
            let scope = self.evidence_scope(module, scopes).map_err(error)?;
            self.validate(body, |owner| scope.binary_search(&owner).is_ok(), cancel)
                .map_err(error)?;
        }
        self.validate(&evidence.initializers, |_| true, cancel)
            .map_err(publication_error)?;
        self.validate(&evidence.targets, |_| true, cancel)
            .map_err(publication_error)?;
        self.validate(&evidence.selections, |_| true, cancel)
            .map_err(publication_error)
    }

    fn evidence_scope<'s>(
        &self,
        module: &ModuleIdentity,
        scopes: &'s [Arc<[usize]>],
    ) -> Result<&'s [usize], DefinitionReferenceError> {
        let index = *self
            .owners
            .get(module)
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        Ok(&scopes[index])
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
                0,
                &HashSet::new(),
                &CancellationToken::default(),
            ),
            Err(DefinitionReferenceError::Cancelled)
        );
    }
}
