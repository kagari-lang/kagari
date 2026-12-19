//! Visit the existing checked witness graph; forwarding retains its binder authority.
use crate::declarations::callable::CallableImplementation;
use crate::{
    call_contracts::{
        construction::evidence::{ConstructionSelection, ConstructionWitness},
        evidence::EvidenceRef,
    },
    native_import::callables::NativeCallableApplication,
    updates::{
        UpdateError,
        demands::{CoverageCheck, requests::Request},
    },
};
use kagari_base::cancellation::CancellationToken;

impl CoverageCheck<'_> {
    pub(super) fn operation(
        &mut self,
        value: &NativeCallableApplication,
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        self.evidence(EvidenceRef::Operation(value), cancel)
    }

    pub(super) fn witness(
        &mut self,
        value: &ConstructionWitness,
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        self.evidence(EvidenceRef::Construction(value), cancel)
    }

    fn evidence(
        &mut self,
        root: EvidenceRef<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        root.check_shape(cancel)?;
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            cancel.check()?;
            match node {
                EvidenceRef::Operation(call) => {
                    let instance = &call.instance;
                    match call.implementation {
                        CallableImplementation::Script => self.direct(instance, cancel)?,
                        CallableImplementation::Native(ref binding) => {
                            if !self.native_application(
                                instance,
                                Some((binding, &call.signature)),
                                cancel,
                            )? {
                                self.requests.missing(
                                    Request::NativeApplication(instance.clone()),
                                    cancel,
                                )?;
                            }
                        }
                        _ => return Err(UpdateError::InvalidEvidence),
                    }
                }
                EvidenceRef::Construction(witness) => match &witness.selection {
                    ConstructionSelection::Declared { implementation, .. } => {
                        self.construction(implementation, cancel)?
                    }
                    ConstructionSelection::Interface => {}
                },
            }
            let (operations, constructions) = node.children();
            pending.extend(operations.iter().map(EvidenceRef::Operation));
            pending.extend(constructions.iter().map(EvidenceRef::Construction));
        }
        Ok(())
    }
}
