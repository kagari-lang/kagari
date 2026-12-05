//! One bounded traversal for mutually dependent method and construction evidence.
use crate::call_contracts::{
    construction::evidence::{ConstructionSelection, ConstructionWitness},
    witness::OperationWitness,
};
use std::iter;

use kagari_base::{
    cancellation::CancellationToken,
    identity::references::{DefinitionReferenceError, check_cancel},
};

/// Borrow one node in the shared operation/construction proof tree.
/// File aggregate accounting uses the same child edges as codecs and admission.
#[derive(Clone, Copy)]
pub enum EvidenceRef<'a> {
    Operation(&'a OperationWitness),
    Construction(&'a ConstructionWitness),
}

impl<'a> EvidenceRef<'a> {
    pub fn children(self) -> (&'a [OperationWitness], &'a [ConstructionWitness]) {
        match self {
            Self::Operation(OperationWitness::SharedMethod(method)) => {
                (&method.operations, &method.constructions)
            }
            Self::Operation(OperationWitness::SharedAdapter(adapter)) => {
                (&adapter.call.operations, &adapter.call.constructions)
            }
            Self::Construction(ConstructionWitness {
                selection:
                    ConstructionSelection::Declared {
                        operations,
                        constructions,
                        ..
                    },
                ..
            }) => (operations, constructions),
            _ => (&[], &[]),
        }
    }

    /// Visit all member operations, including those nested below constructions.
    pub fn operations(self) -> impl Iterator<Item = &'a OperationWitness> {
        let mut pending = vec![self];
        iter::from_fn(move || {
            while let Some(node) = pending.pop() {
                let (operations, constructions) = node.children();
                pending.extend(constructions.iter().rev().map(Self::Construction));
                pending.extend(operations.iter().rev().map(Self::Operation));
                if let Self::Operation(operation) = node {
                    return Some(operation);
                }
            }
            None
        })
    }

    pub(crate) fn check_shape(
        self,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        let mut pending = vec![(self, 0)];
        let mut count = 0;
        while let Some((node, depth)) = pending.pop() {
            check_cancel(cancel)?;
            count += 1;
            if count > 4096 || depth > 64 {
                return Err(DefinitionReferenceError::LimitExceeded);
            }
            let (operations, constructions) = node.children();
            if operations.len() > 4096 || constructions.len() > 4096 {
                return Err(DefinitionReferenceError::LimitExceeded);
            }
            pending.extend(
                constructions
                    .iter()
                    .rev()
                    .map(|child| (Self::Construction(child), depth + 1)),
            );
            pending.extend(
                operations
                    .iter()
                    .rev()
                    .map(|child| (Self::Operation(child), depth + 1)),
            );
        }
        Ok(())
    }
}
