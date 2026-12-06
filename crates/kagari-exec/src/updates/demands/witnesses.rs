//! Visit the existing checked witness graph; forwarding retains its binder authority.
use crate::declarations::callable::CallableImplementation;
use crate::{
    call_contracts::{
        construction::evidence::{ConstructionSelection, ConstructionWitness},
        evidence::EvidenceRef,
    },
    native_import::callables::NativeCallableApplication,
    updates::{
        DemandEnvelope,
        demands::{Walker, requests::Request},
        limits::{Budget, UpdateError},
    },
};

impl Walker<'_> {
    pub(super) fn operation(
        &mut self,
        value: &NativeCallableApplication,
        envelope: &DemandEnvelope,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        self.evidence(EvidenceRef::Operation(value), envelope, budget)
    }

    pub(super) fn witness(
        &mut self,
        value: &ConstructionWitness,
        envelope: &DemandEnvelope,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        self.evidence(EvidenceRef::Construction(value), envelope, budget)
    }

    fn evidence(
        &mut self,
        root: EvidenceRef<'_>,
        envelope: &DemandEnvelope,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        root.check_shape(budget.cancel)?;
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            budget.visit()?;
            match node {
                EvidenceRef::Operation(call) => {
                    let instance = call.instance.clone();
                    match call.implementation {
                        CallableImplementation::Script => {
                            self.direct(instance, envelope, budget)?
                        }
                        CallableImplementation::Native(ref binding) => {
                            let natives = self.find_natives(&instance, Some(binding), budget)?;
                            if natives.is_empty() {
                                self.requests.missing(Request::Native(instance), budget)?;
                            }
                            for index in natives {
                                if self.coverage.natives[index].import.signature != call.signature {
                                    return Err(UpdateError::InvalidEvidence);
                                }
                                self.native(index, envelope, budget)?;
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
