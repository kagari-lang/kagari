//! Visit the existing checked witness graph; forwarding retains its binder authority.
use crate::declarations::callable::CallableImplementation;
use crate::{
    call_contracts::{
        construction::evidence::{ConstructionSelection, ConstructionWitness},
        evidence::EvidenceRef,
    },
    native_import::callables::NativeCallableApplication,
    updates::{
        demands::{CoverageCheck, requests::Request},
        limits::{Budget, UpdateError},
    },
};

impl CoverageCheck<'_> {
    pub(super) fn operation(
        &mut self,
        value: &NativeCallableApplication,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        self.evidence(EvidenceRef::Operation(value), budget)
    }

    pub(super) fn witness(
        &mut self,
        value: &ConstructionWitness,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        self.evidence(EvidenceRef::Construction(value), budget)
    }

    fn evidence(
        &mut self,
        root: EvidenceRef<'_>,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        root.check_shape(budget.cancel)?;
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            budget.visit()?;
            match node {
                EvidenceRef::Operation(call) => {
                    let instance = &call.instance;
                    match call.implementation {
                        CallableImplementation::Script => self.direct(instance, budget)?,
                        CallableImplementation::Native(ref binding) => {
                            if !self.native_application(
                                instance,
                                Some((binding, &call.signature)),
                                budget,
                            )? {
                                self.requests.missing(
                                    Request::NativeApplication(instance.clone()),
                                    budget,
                                )?;
                            }
                        }
                        _ => return Err(UpdateError::InvalidEvidence),
                    }
                }
                EvidenceRef::Construction(witness) => match &witness.selection {
                    ConstructionSelection::Declared { implementation, .. } => {
                        self.construction(implementation, budget)?
                    }
                    ConstructionSelection::Interface => {}
                },
            }
            let (operations, constructions) = node.children();
            budget.records(operations.len() + constructions.len())?;
            pending.extend(operations.iter().map(EvidenceRef::Operation));
            pending.extend(constructions.iter().map(EvidenceRef::Construction));
        }
        Ok(())
    }
}
