//! Portable construction selections; a method list is not a conformance proof.
use crate::{
    call_contracts::{evidence::EvidenceRef, interface::linked_dynamic_interface_valid},
    declarations::TraitDef,
    exec_types::{InterfaceTableApplication, proofs::ProofCatalog},
    native_import::callables::NativeCallableApplication,
};
use kagari_base::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError,
};
use kagari_types::ty::{
    GenericBound, GenericParam, NominalTy, Ty, TyKind,
    inheritance::interface_upcast_targets,
    substitution::{TypeSubstitution, TypeTransformError},
    validation::types_in_scope,
};
use std::{iter, slice};

/// For `erase<T: Read>(x: T) -> Read`, receiver is T and interface is Read.
/// Both types belong to the supplying caller's binder scope.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConstructionRequirement {
    pub receiver: Ty,
    pub interface: NominalTy,
}

impl ConstructionRequirement {
    /// Normalize selected associated outputs using the supplying executable catalog.
    pub fn normalize(
        &self,
        catalog: &ProofCatalog<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, TypeTransformError> {
        let TyKind::Trait(interface) = catalog
            .normalize(&Ty::interface(self.interface.clone()), cancel)?
            .into_kind()
        else {
            return Err(TypeTransformError::InvalidContract);
        };
        Ok(Self {
            receiver: catalog.normalize(&self.receiver, cancel)?,
            interface,
        })
    }

    /// Apply exactly one binder layer, retaining associated-output expressions.
    pub fn apply(
        &self,
        substitution: &TypeSubstitution<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, TypeTransformError> {
        Ok(Self {
            receiver: substitution.apply(&self.receiver, cancel)?,
            interface: substitution.apply_nominal(&self.interface, cancel)?,
        })
    }

    pub fn structurally_valid(
        &self,
        parameters: &[GenericParam],
        cancel: &CancellationToken,
    ) -> bool {
        let Ok(interface) = TypeSubstitution::default().apply_nominal(&self.interface, cancel)
        else {
            return false;
        };
        self.receiver.within_wire_limits()
            && Ty::interface(interface.clone()).within_wire_limits()
            && types_in_scope(
                [&self.receiver, &Ty::interface(interface)],
                parameters,
                cancel,
            )
    }
}

/// An exact selection supplied by a checked caller, including an empty trait.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConstructionWitness {
    pub requirement: ConstructionRequirement,
    pub selection: ConstructionSelection,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConstructionSelection {
    /// Includes existing synthesized intrinsic tables. Dependencies belong to the
    /// selected implementation's receiver bounds, not an arbitrary trait method.
    Declared {
        implementation: InterfaceTableApplication,
        operations: Vec<NativeCallableApplication>,
        constructions: Vec<ConstructionWitness>,
    },
    /// Retain/copy or upcast an already boxed interface through its checked view.
    Interface,
}

impl ConstructionWitness {
    /// Visit this witness and all nested construction bounds. Keep one slice
    /// per depth so consumers can charge each node before visiting children.
    /// Siblings follow the stack order used for construction discovery.
    pub fn tree(&self) -> impl Iterator<Item = &Self> {
        let mut pending = vec![slice::from_ref(self)];
        iter::from_fn(move || {
            let (witness, siblings) = pending.pop()?.split_last()?;
            if !siblings.is_empty() {
                pending.push(siblings);
            }
            if let ConstructionSelection::Declared { constructions, .. } = &witness.selection
                && !constructions.is_empty()
            {
                pending.push(constructions);
            }
            Some(witness)
        })
    }

    /// Bound the combined construction and method dependency tree before recursion.
    pub(crate) fn check_shape(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        EvidenceRef::Construction(self).check_shape(cancel)
    }

    pub fn structurally_valid(
        &self,
        parameters: &[GenericParam],
        cancel: &CancellationToken,
    ) -> bool {
        if !parameters.is_empty() || self.check_shape(cancel).is_err() {
            return false;
        }
        let mut pending = vec![(self, 0)];
        let mut count = 0;
        while let Some((witness, depth)) = pending.pop() {
            count += 1;
            if count > 4096
                || depth > 64
                || cancel.check().is_err()
                || !witness.requirement.structurally_valid(parameters, cancel)
            {
                return false;
            }
            match &witness.selection {
                ConstructionSelection::Declared {
                    implementation,
                    operations,
                    constructions,
                } => {
                    if !implementation.key.valid()
                        || implementation.arguments.len() > 4096
                        || operations.len() > 4096
                        || constructions.len() > 4096
                        || !types_in_scope(&implementation.arguments, parameters, cancel)
                        || operations
                            .iter()
                            .any(|operation| !operation.structurally_valid_with(cancel))
                    {
                        return false;
                    }
                    pending.extend(constructions.iter().map(|child| (child, depth + 1)));
                }
                ConstructionSelection::Interface => {
                    if !matches!((witness.requirement.receiver).kind(), TyKind::Trait(_)) {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Validate against checked declarations, without caller binders or assumptions.
    pub fn valid(
        &self,
        catalog: &ProofCatalog<'_>,
        parameters: &[GenericParam],
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if !assumptions.is_empty()
            || !self.structurally_valid(parameters, cancel)
            || !linked_dynamic_interface_valid(
                parameters,
                &self.requirement.interface,
                catalog,
                cancel,
            )?
        {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            return Ok(false);
        }
        match &self.selection {
            ConstructionSelection::Declared { .. } => {
                catalog.construction_matches(self, parameters, assumptions, cancel)
            }
            ConstructionSelection::Interface => {
                let TyKind::Trait(source) = self.requirement.receiver.kind() else {
                    return Ok(false);
                };
                Ok(
                    interface_upcast_targets(source, &self.requirement.receiver, cancel, &|id| {
                        catalog.trait_contract(id).map(TraitDef::ancestry)
                    })?
                    .contains(&self.requirement.interface),
                )
            }
        }
    }
}

mod references;
