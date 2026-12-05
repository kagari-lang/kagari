//! Program-owned declaration indexes and dependency-scoped proof views.
use crate::{
    module::BytecodeModule,
    trait_bounds::{LinkedValidationError, declarations},
    verifier::BytecodeVerificationError,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_contract::{
    declarations::{TraitDef, ownership::ReceiverOwners},
    types::{
        InterfaceTable, PublicItem,
        proofs::{
            ProofCatalog,
            implementation::Implementation,
            resources::{ProgramProofs, ProofModule},
        },
    },
};
use std::{collections::HashMap, sync::Arc};

pub(crate) struct VerificationResources<'a> {
    pub modules: Vec<&'a BytecodeModule>,
    pub module_indices: HashMap<&'a ModuleIdentity, usize>,
    pub declarations: Vec<Vec<(DefinitionId, &'a TraitDef)>>,
    pub tables: Vec<Vec<&'a InterfaceTable>>,
    proofs: ProgramProofs<'a>,
    scopes: HashMap<Arc<[usize]>, Arc<VerificationScope<'a>>>,
}

pub(crate) struct VerificationScope<'a> {
    pub positions: Arc<[usize]>,
    pub modules: Vec<&'a BytecodeModule>,
    pub catalog: ProofCatalog<'a>,
}

impl<'a> VerificationResources<'a> {
    pub fn new(
        modules: Vec<&'a BytecodeModule>,
        cancel: &CancellationToken,
    ) -> Result<Self, BytecodeVerificationError> {
        let mut records = Vec::with_capacity(modules.len());
        let mut all_declarations = Vec::with_capacity(modules.len());
        let mut all_tables = Vec::with_capacity(modules.len());
        let mut module_indices = HashMap::new();
        for (index, module) in modules.iter().enumerate() {
            cancel
                .check()
                .map_err(|_| BytecodeVerificationError::Cancelled)?;
            module_indices.insert(&module.identity, index);
            let declarations =
                declarations(module).map_err(LinkedValidationError::into_verification)?;
            let tables = module
                .public_items
                .iter()
                .filter_map(|item| match item {
                    PublicItem::InterfaceTable(table) if !table.key.is_bridge() => {
                        Some(table.as_ref())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            records.push(ProofModule {
                implementations: module
                    .public_items
                    .iter()
                    .filter_map(|item| match item {
                        PublicItem::InterfaceTable(table) => Some(Implementation::Interface(table)),
                        _ => None,
                    })
                    .collect(),
                enumerations: module.enumerations.iter().collect(),
                contracts: declarations.clone(),
                native_declarations: module.native_declarations.iter().collect(),
            });
            all_declarations.push(declarations);
            all_tables.push(tables);
        }
        ReceiverOwners::from_types(modules.iter().flat_map(|module| {
            module.public_items.iter().filter_map(|item| match item {
                PublicItem::Type(ty) => Some((&module.identity, ty)),
                _ => None,
            })
        }))
        .map_err(|_| BytecodeVerificationError::InvalidInterfaceTable)?;
        let proofs = ProgramProofs::new(records, cancel)
            .map_err(|error| LinkedValidationError::from(error).into_verification())?;
        Ok(Self {
            modules,
            module_indices,
            declarations: all_declarations,
            tables: all_tables,
            proofs,
            scopes: HashMap::new(),
        })
    }

    /// Reuse closure-wide admission only for the exact sorted module positions.
    /// This owner lives for one immutable graph and receives at most one query
    /// per module; function-local assumptions and proof searches are not cached.
    pub fn scope(
        &mut self,
        indices: &[usize],
        cancel: &CancellationToken,
    ) -> Result<Arc<VerificationScope<'a>>, BytecodeVerificationError> {
        cancel
            .check()
            .map_err(|_| BytecodeVerificationError::Cancelled)?;
        if let Some(scope) = self.scopes.get(indices) {
            return Ok(scope.clone());
        }

        let catalog = self
            .proofs
            .view(indices.iter().copied(), cancel)
            .map_err(|error| LinkedValidationError::from(error).into_verification())?;
        let modules = indices
            .iter()
            .map(|index| self.modules[*index])
            .collect::<Vec<_>>();
        if !catalog
            .overrides_valid(cancel)
            .map_err(|error| LinkedValidationError::from(error).into_verification())?
        {
            return Err(LinkedValidationError::Contract.into_verification());
        }
        let scope = Arc::new(VerificationScope {
            positions: Arc::from(indices),
            modules,
            catalog,
        });
        self.scopes.insert(scope.positions.clone(), scope.clone());
        Ok(scope)
    }
}
