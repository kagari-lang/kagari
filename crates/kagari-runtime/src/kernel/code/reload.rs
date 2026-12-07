//! Directional publication compatibility, using only independently verified facts.
mod exports;

use std::collections::{HashMap, HashSet};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_bytecode::compact::program::CompactProgram;
use kagari_exec::{
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTable, ModuleContract, PublicItem,
        named::{
            NamedContract, NamedDeclaration,
            correspondence::{
                DeclarationCorrespondence,
                normalization::{DefinitionNormalization, NormalizeDefinitions},
            },
        },
    },
    exports::ProgramExports,
    ids::FunctionRef,
};
use kagari_types::ty::TyKind;

use super::{LinkError, ProgramImage, poll};

#[derive(Debug)]
pub(super) struct ReloadFacts {
    modules: Vec<(ModuleIdentity, ModuleContract)>,
    exports: ProgramExports,
}

impl ReloadFacts {
    pub(super) fn capture(
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut modules = Vec::with_capacity(program.modules.len());
        for module in &program.modules {
            poll(cancel)?;
            let contract = &module.contract;
            // Import placement and foreign dependencies can change with a body.
            let contract = ModuleContract {
                named_declarations: contract.named_declarations.clone(),
                public_items: contract.public_items.clone(),
                private_types: contract.private_types.clone(),
                trait_contracts: contract.trait_contracts.clone(),
                native_declarations: contract.native_declarations.clone(),
                ..ModuleContract::default()
            };
            modules.push((module.identity.clone(), contract));
        }
        Ok(Self {
            modules,
            exports: program.exports.clone(),
        })
    }

    fn scope(
        &self,
        bodies: Vec<ConcreteFunctionIdentity>,
        correspondence: &mut DeclarationCorrespondence,
        cancel: &CancellationToken,
    ) -> Result<Scope, LinkError> {
        let scope = Scope {
            contracts: self
                .modules
                .iter()
                .map(|(_, contract)| contract.clone())
                .collect(),
            bodies,
        };
        correspondence
            .import(
                &scope,
                self.modules.iter().flat_map(|(_, contract)| {
                    contract
                        .named_declarations
                        .iter()
                        .filter(|record| {
                            matches!(record.contract, NamedContract::Implementation(_))
                        })
                        .cloned()
                }),
                cancel,
            )
            .map_err(LinkError::from)
    }
}

/// Both sides enter one comparison scope. Normalized keys are never executable
/// identity or diagnostics; the originals remain owned by their exact image.
struct Scope {
    contracts: Vec<ModuleContract>,
    bodies: Vec<ConcreteFunctionIdentity>,
}

impl DefinitionReferences for Scope {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.contracts.visit_definition_ids(visit, cancel)?;
        self.bodies.visit_definition_ids(visit, cancel)
    }
}

impl NormalizeDefinitions for Scope {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            contracts: self.contracts.normalize_definitions(mapper)?,
            bodies: self.bodies.normalize_definitions(mapper)?,
        })
    }
}

pub(super) struct ReloadPlan {
    old: Vec<ModuleContract>,
    new: Scope,
    stable_slots: HashMap<ConcreteFunctionIdentity, FunctionRef>,
}

impl ReloadPlan {
    pub(super) fn new(
        base: &ProgramImage,
        candidate: &ReloadFacts,
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut correspondence = DeclarationCorrespondence::new();
        let mut old_ids = Vec::new();
        let mut slots = Vec::new();
        for (slot, body) in base.active_funcs.iter().enumerate() {
            poll(cancel)?;
            if let Some(body) = body {
                old_ids.push(body.identity.as_ref().clone());
                slots.push(FunctionRef::new(slot));
            }
        }
        let old = base.reload.scope(old_ids, &mut correspondence, cancel)?;
        let mut new_ids = Vec::with_capacity(program.functions.len());
        for body in &program.functions {
            poll(cancel)?;
            new_ids.push(body.identity.clone());
        }
        let new = candidate.scope(new_ids, &mut correspondence, cancel)?;
        let mut stable_slots = HashMap::with_capacity(slots.len());
        for (key, slot) in old.bodies.into_iter().zip(slots) {
            poll(cancel)?;
            if stable_slots.insert(key, slot).is_some() {
                return Err(LinkError::ReloadIdentity(
                    DefinitionReferenceError::InvalidContract,
                ));
            }
        }
        Ok(Self {
            old: old.contracts,
            new,
            stable_slots,
        })
    }

    pub(super) fn slot(&self, wire: FunctionRef) -> Option<FunctionRef> {
        self.stable_slots
            .get(&self.new.bodies[wire.index()])
            .copied()
    }

    pub(super) fn check(
        &self,
        previous: &ReloadFacts,
        candidate: &ReloadFacts,
        root: &ModuleIdentity,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let old = modules(previous, &self.old);
        let new = modules(candidate, &self.new.contracts);
        let old_impls = trait_impls(&self.old);
        let new_impls = trait_impls(&self.new.contracts);
        let old_types = nominal_types(&old, cancel)?;
        let new_types = nominal_types(&new, cancel)?;
        for (&declaration, record) in &new_impls {
            poll(cancel)?;
            if !old_impls.contains_key(declaration) {
                let NamedContract::Implementation(header) = &record.contract else {
                    unreachable!()
                };
                let nominal = match header.receiver.kind() {
                    TyKind::Struct(ty) | TyKind::Enum(ty) | TyKind::NativeObject(ty) => {
                        Some(&ty.declaration)
                    }
                    TyKind::Host(id) => Some(id),
                    _ => None,
                };
                if nominal.is_none_or(|id| old_types.contains(id) || !new_types.contains(id)) {
                    return Err(LinkError::IncompatibleDeclaration(declaration.clone()));
                }
            }
        }
        for (&identity, prior) in &old {
            poll(cancel)?;
            let next = new
                .get(identity)
                .ok_or_else(|| LinkError::MissingModule(identity.clone()))?;
            for record in &prior.named_declarations {
                poll(cancel)?;
                // Compact does not carry the legacy indexed-body comparison
                // seal for these locals. Do not pair them by occurrence alone.
                if record.ambiguous_local_body.is_some() {
                    return Err(LinkError::AmbiguousLocal(record.declaration.clone()));
                }
            }
            preserve(
                &prior.named_declarations,
                &next.named_declarations,
                |record| &record.declaration,
                cancel,
            )?;
            preserve(
                &prior.private_types,
                &next.private_types,
                |record| &record.declaration,
                cancel,
            )?;
            preserve(
                &prior.trait_contracts,
                &next.trait_contracts,
                |record| &record.declaration,
                cancel,
            )?;
            preserve(
                &prior.native_declarations,
                &next.native_declarations,
                |record| &record.declaration,
                cancel,
            )?;
            preserve_public(identity, &prior.public_items, &next.public_items, cancel)?;
        }
        exports::check(
            root,
            &previous.exports,
            &candidate.exports,
            &old,
            &new,
            cancel,
        )
    }
}

fn modules<'a>(
    facts: &'a ReloadFacts,
    contracts: &'a [ModuleContract],
) -> HashMap<&'a ModuleIdentity, &'a ModuleContract> {
    facts
        .modules
        .iter()
        .zip(contracts)
        .map(|((id, _), contract)| (id, contract))
        .collect()
}

fn trait_impls(contracts: &[ModuleContract]) -> HashMap<&DefinitionId, &NamedDeclaration> {
    contracts.iter().flat_map(|contract| &contract.named_declarations).filter_map(|record| {
        matches!(&record.contract, NamedContract::Implementation(header) if header.trait_type.is_some())
            .then_some((&record.declaration, record))
    }).collect()
}

fn nominal_types(
    modules: &HashMap<&ModuleIdentity, &ModuleContract>,
    cancel: &CancellationToken,
) -> Result<HashSet<DefinitionId>, LinkError> {
    let mut types = HashSet::new();
    for (&id, module) in modules {
        let root = DefinitionId::root(id.clone())
            .map_err(|_| DefinitionReferenceError::InvalidContract)?;
        for ty in &module.private_types {
            poll(cancel)?;
            types.insert(ty.declaration.clone());
        }
        for item in &module.public_items {
            poll(cancel)?;
            if let PublicItem::Type(ty) = item {
                types.insert(
                    root.child(ty.kind.definition_kind(), &ty.name, 0)
                        .map_err(|_| DefinitionReferenceError::InvalidContract)?,
                );
            }
        }
    }
    Ok(types)
}

fn preserve<T: PartialEq>(
    old: &[T],
    new: &[T],
    id: impl Fn(&T) -> &DefinitionId,
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    let mut index = HashMap::with_capacity(new.len());
    for record in new {
        poll(cancel)?;
        let key = id(record);
        if index
            .insert(key, record)
            .is_some_and(|other| other != record)
        {
            return Err(LinkError::IncompatibleDeclaration(key.clone()));
        }
    }
    for record in old {
        poll(cancel)?;
        if index.get(id(record)).copied() != Some(record) {
            return Err(LinkError::IncompatibleDeclaration(id(record).clone()));
        }
    }
    Ok(())
}

fn preserve_public(
    owner: &ModuleIdentity,
    old: &[PublicItem],
    new: &[PublicItem],
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    let mut ordinary = HashMap::new();
    let mut interfaces = HashMap::new();
    let mut inherent = HashMap::new();
    for item in new {
        poll(cancel)?;
        match item {
            PublicItem::InterfaceTable(table) => {
                interfaces.insert(&table.key, table.as_ref());
            }
            PublicItem::InherentTable(table) => {
                for method in &table.methods {
                    poll(cancel)?;
                    inherent.insert((&table.declaration, method.signature.name.as_str()), method);
                }
            }
            item => {
                ordinary.insert((item.category(), item.name()), item);
            }
        }
    }
    for item in old {
        poll(cancel)?;
        let preserved = match item {
            PublicItem::InterfaceTable(table) => interfaces
                .get(&table.key)
                .is_some_and(|next| interface_preserved(table, next)),
            PublicItem::InherentTable(table) => {
                let mut same = true;
                for method in &table.methods {
                    poll(cancel)?;
                    same &= inherent
                        .get(&(&table.declaration, method.signature.name.as_str()))
                        .copied()
                        == Some(method);
                }
                same
            }
            item => ordinary.get(&(item.category(), item.name())).copied() == Some(item),
        };
        if !preserved {
            return Err(LinkError::IncompatiblePublicContract(owner.clone()));
        }
    }
    Ok(())
}

fn interface_preserved(old: &InterfaceTable, new: &InterfaceTable) -> bool {
    old.associated_type_families == new.associated_type_families
        && old.associated_consts == new.associated_consts
        && old.generic_params == new.generic_params
        && old.bounds == new.bounds
        && old.trait_type == new.trait_type
        && old.for_type == new.for_type
        && old.methods.len() == new.methods.len()
        && old
            .methods
            .iter()
            .all(|method| new.methods.contains(method))
        && old.method_origins == new.method_origins
}
