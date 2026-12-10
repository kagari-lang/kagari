//! Bounded linked proofs over validated portable implementation and layout records.
//! This catalog borrows executable contracts; it does not reconstruct source
//! signatures or infer types. Declaration validity remains the module verifier's
//! responsibility, while this layer checks dependency-dependent obligations.

mod callables;
mod composition;
mod construction;
pub mod implementation;
mod normalize;
mod ownership;
mod protocols;
pub mod resources;
mod search;
mod structural;

use crate::{
    declarations::{
        FnDecl, NativeDeclaration, TraitDef,
        verify::{DeclarationValidationError, validate_native_declarations},
    },
    exec_types::{
        materialization,
        proofs::{
            implementation::Implementation,
            resources::{IndexedRecords, ProgramProofs, ProofModule, Record, ScopedRecords},
        },
    },
    layout::EnumLayout,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_types::ty::{
    GenericBound, GenericParam, NominalTy, Ty, inheritance,
    substitution::{TypeSubstitution, TypeTransformError},
};
use std::{
    cell::Cell,
    collections::{BTreeMap, HashSet},
    slice,
};

const MAX_IMPLEMENTATIONS: usize = 4096;
const MAX_NATIVE_DECLARATIONS: usize = 4096;
const MAX_CHECKS: usize = 100_000;
const MAX_DEPTH: usize = 64;

pub struct ProofCatalog<'a> {
    implementations: ScopedRecords<Implementation<'a>>,
    construction_bridges: ScopedRecords<Implementation<'a>>,
    enumerations: ScopedRecords<(NominalTy, Vec<&'a Ty>)>,
    contracts: ScopedRecords<(DefinitionId, &'a TraitDef)>,
    native_declarations: ScopedRecords<(DefinitionId, &'a NativeDeclaration)>,
}

struct Budget<'a> {
    left: Cell<usize>,
    cancel: &'a CancellationToken,
}

impl<'a> Budget<'a> {
    fn new(cancel: &'a CancellationToken) -> Self {
        Self {
            left: Cell::new(MAX_CHECKS),
            cancel,
        }
    }

    fn step(&self, depth: usize) -> Result<(), TypeTransformError> {
        self.cancel
            .check()
            .map_err(|_| TypeTransformError::Cancelled)?;
        if depth >= MAX_DEPTH || self.left.get() == 0 {
            return Err(TypeTransformError::LimitExceeded);
        }
        self.left.set(self.left.get() - 1);
        Ok(())
    }
}

impl<'a> ProofCatalog<'a> {
    pub fn trait_contract(&self, declaration: &DefinitionId) -> Option<&'a TraitDef> {
        self.contracts.get(declaration).copied()
    }

    /// Resolve checked native declaration facts for a shared entry application.
    pub fn native_declaration(&self, declaration: DefinitionId) -> Option<&'a NativeDeclaration> {
        self.native_declarations.get(&declaration).copied()
    }

    /// Check linked proofs over the caller’s admitted declaration records.
    ///
    /// The caller owns ABI and membership admission; exact names alone do not
    /// establish authority. Cancellation, limits and invalid proofs return errors.
    pub fn new(
        implementations: Vec<Implementation<'a>>,
        enumerations: impl IntoIterator<Item = &'a EnumLayout>,
        contracts: impl IntoIterator<Item = (DefinitionId, &'a TraitDef)>,
        native_declarations: impl IntoIterator<Item = &'a NativeDeclaration>,
        cancel: &CancellationToken,
    ) -> Result<Self, TypeTransformError> {
        let result = ProgramProofs::new(
            vec![ProofModule {
                implementations,
                enumerations: enumerations.into_iter().collect(),
                contracts: contracts.into_iter().collect(),
                native_declarations: native_declarations.into_iter().collect(),
            }],
            cancel,
        )?
        .into_catalog();
        result.validate_linked(cancel)?;
        Ok(result)
    }
}

impl<'a> ProgramProofs<'a> {
    pub fn new(
        modules: Vec<ProofModule<'a>>,
        cancel: &CancellationToken,
    ) -> Result<Self, TypeTransformError> {
        let module_count = modules.len();
        let mut implementation_inputs = Vec::new();
        let mut enumerations = Vec::new();
        let mut contracts = Vec::new();
        let mut native_declarations = Vec::new();
        for (index, module) in modules.into_iter().enumerate() {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            implementation_inputs.extend(
                module
                    .implementations
                    .into_iter()
                    .map(|record| (index, record)),
            );
            enumerations.extend(
                module
                    .enumerations
                    .into_iter()
                    .map(|record| (index, record)),
            );
            contracts.extend(module.contracts.into_iter().map(|record| (index, record)));
            native_declarations.extend(
                module
                    .native_declarations
                    .into_iter()
                    .map(|record| (index, record)),
            );
        }
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        let copier = TypeSubstitution::default();
        let mut ids = HashSet::new();
        let mut count = 0;
        let mut implementations = Vec::new();
        let mut construction_bridges = Vec::new();
        for (module, implementation) in implementation_inputs {
            #[cfg(test)]
            preparation_tests::record(cancel);
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;

            match &implementation {
                Implementation::Interface(record) => validate_reference_shape(*record, cancel)?,
                Implementation::Native { implementation, .. } => {
                    validate_reference_shape(*implementation, cancel)?
                }
            }
            if let Some(declaration) = implementation.declaration() {
                for method in implementation.methods() {
                    declaration
                        .child(DefinitionKind::Method, &method.signature.name, 0)
                        .map_err(|_| TypeTransformError::InvalidContract)?;
                }
            }
            if !ids.insert(implementation.key()) || implementation.interface().is_none() {
                return Err(TypeTransformError::InvalidContract);
            }
            count += 1;
            if count > MAX_IMPLEMENTATIONS {
                return Err(TypeTransformError::LimitExceeded);
            }
            copier.apply_nominal(
                implementation.interface().expect("checked trait source"),
                cancel,
            )?;
            copier.apply(implementation.receiver(), cancel)?;
            copier.apply_bounds(implementation.bounds(), cancel)?;
            if implementation.is_bridge() {
                construction_bridges.push(Record::new(implementation, module));
            } else {
                implementations.push(Record::new(implementation, module));
            }
        }
        let mut payloads: BTreeMap<NominalTy, Record<Vec<&'a Ty>>> = BTreeMap::new();
        for (module, layout) in enumerations {
            #[cfg(test)]
            preparation_tests::record(cancel);
            validate_reference_shape(layout, cancel)?;
            let key = NominalTy {
                declaration: layout.declaration.clone(),
                arguments: layout.arguments.clone(),
                associated_types: BTreeMap::new(),
            };
            let key = copier.apply_nominal(&key, cancel)?;
            let payload: Vec<_> = layout
                .variants
                .iter()
                .flat_map(|variant| &variant.payload)
                .collect();
            for ty in &payload {
                copier.apply(ty, cancel)?;
            }
            if let Some(old) = payloads.get_mut(&key) {
                if old.value != payload {
                    return Err(TypeTransformError::InvalidContract);
                }
                old.modules.push(module);
            } else {
                payloads.insert(key, Record::new(payload, module));
            }
        }
        let mut declarations: BTreeMap<DefinitionId, Record<&'a TraitDef>> = BTreeMap::new();
        for (module, (id, contract)) in contracts {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            if let Some(old) = declarations.get_mut(&id) {
                if old.value != contract {
                    return Err(TypeTransformError::InvalidContract);
                }
                old.modules.push(module);
                continue;
            }
            #[cfg(test)]
            preparation_tests::record(cancel);

            validate_reference_shape(contract, cancel)?;
            for method in &contract.methods {
                (id).child(DefinitionKind::Method, &method.signature.name, 0)
                    .ok()
                    .ok_or(TypeTransformError::InvalidContract)?;
            }
            declarations.insert(id, Record::new(contract, module));
        }
        let mut templates = BTreeMap::new();
        for (module, template) in native_declarations {
            #[cfg(test)]
            preparation_tests::record(cancel);
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            if templates.len() >= MAX_NATIVE_DECLARATIONS {
                return Err(TypeTransformError::LimitExceeded);
            }
            validate_reference_shape(template, cancel)?;
            let owner = &template.declaration;
            validate_native_declarations(slice::from_ref(template), owner.module(), cancel)
                .map_err(|error| match error {
                    DeclarationValidationError::Cancelled => TypeTransformError::Cancelled,
                    _ => TypeTransformError::InvalidContract,
                })?;
            if templates
                .insert(template.declaration.clone(), Record::new(template, module))
                .is_some()
            {
                return Err(TypeTransformError::InvalidContract);
            }
        }
        Ok(Self {
            implementations: IndexedRecords::new(implementations, module_count, cancel)?,
            construction_bridges: IndexedRecords::new(construction_bridges, module_count, cancel)?,
            enumerations: IndexedRecords::from_map(payloads, module_count, cancel)?,
            contracts: IndexedRecords::from_map(declarations, module_count, cancel)?,
            native_declarations: IndexedRecords::from_map(templates, module_count, cancel)?,
        })
    }
}

impl<'a> ProofCatalog<'a> {
    fn validate_linked(&self, cancel: &CancellationToken) -> Result<(), TypeTransformError> {
        for implementation in self.implementations.iter() {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            let Implementation::Interface(table) = implementation else {
                continue;
            };
            for origin in &table.method_origins {
                cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
                let Some(actual) = self.native_declaration(origin.placement.clone()) else {
                    continue;
                };
                let source = self
                    .native_declaration(origin.authored.clone())
                    .ok_or(TypeTransformError::InvalidContract)?;
                let expected = materialization::native(source, table, origin, cancel)?;
                if expected != *actual {
                    return Err(TypeTransformError::InvalidContract);
                }
            }
        }
        for template in self.native_declarations.values() {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            for required in &template.callable_requirements {
                cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
                if !self.callable_requirement_valid(required)
                    || !self.holds(
                        &required.interface,
                        &required.receiver,
                        &template.function.signature.bounds,
                        cancel,
                    )?
                {
                    return Err(TypeTransformError::InvalidContract);
                }
            }
        }
        Ok(())
    }

    pub fn ancestry(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        cancel: &CancellationToken,
    ) -> Result<Vec<NominalTy>, TypeTransformError> {
        validate_reference_shape(interface, cancel)?;
        validate_reference_shape(receiver, cancel)?;
        inheritance::trait_closure(interface, receiver, cancel, &|id| {
            self.trait_contract(id).map(TraitDef::ancestry)
        })
    }

    /// A protocol slot from a validated carried trait declaration.
    pub fn method(&self, interface: &DefinitionId, slot: usize) -> Option<&FnDecl> {
        self.contracts.get(interface)?.methods.get(slot)
    }

    /// Trait-owned generic parameters, separately from a method's local scope.
    pub fn parameters(&self, interface: &DefinitionId) -> Option<&[GenericParam]> {
        self.contracts
            .get(interface)
            .map(|contract| contract.generic_params.as_slice())
    }

    pub fn expand_bounds(
        &self,
        bounds: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<Vec<GenericBound>, TypeTransformError> {
        let mut expanded = TypeSubstitution::default().apply_bounds(bounds, cancel)?;
        for bound in &expanded {
            validate_reference_shape(bound, cancel)?;
        }
        let budget = Budget::new(cancel);
        for bound in &mut expanded {
            let mut additional = Vec::new();
            for interface in &bound.constraints {
                budget.step(0)?;
                for inherited in self.ancestry(interface, &bound.ty, cancel)? {
                    budget.step(0)?;
                    if !bound.constraints.contains(&inherited) && !additional.contains(&inherited) {
                        additional.push(inherited);
                    }
                }
            }
            bound.constraints.extend(additional);
        }
        Ok(expanded)
    }
}

fn satisfies(available: &NominalTy, required: &NominalTy) -> bool {
    available.satisfies(required)
}

fn validate_reference_shape<T: DefinitionReferences>(
    record: &T,
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError> {
    record
        .visit_definition_ids(&mut |_| Ok(()), cancel)
        .map_err(|error| match error {
            DefinitionReferenceError::Cancelled => TypeTransformError::Cancelled,
            _ => TypeTransformError::InvalidContract,
        })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod preparation_tests;
