//! Declaration inventory shared by executable admission boundaries.
use crate::types::{ModuleContract, PublicItem, TraitContract, named::NamedDeclaration};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::{DefinitionId, DefinitionIdError, DefinitionSegment},
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::{MAX_PORTABLE_IDENTITY_RECORDS, PortableDefinitionError},
    },
};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{FnDecl, NativeDeclaration, TraitDef, TypeDeclaration, TypeDef},
};
use std::collections::HashSet;

/// ABI declaration records carried by an executable module. Requirements, source
/// anchors, and wire references are not inventories and must not be supplied here.
#[derive(Clone, Copy)]
pub struct AbiDeclarations<'a> {
    pub public_items: &'a [PublicItem],
    pub private_types: &'a [TypeDeclaration],
    pub named_declarations: &'a [NamedDeclaration],
    pub trait_contracts: &'a [TraitContract],
    pub native_declarations: &'a [NativeDeclaration],
}

impl<'a> From<&'a ModuleContract> for AbiDeclarations<'a> {
    fn from(module: &'a ModuleContract) -> Self {
        Self {
            public_items: &module.public_items,
            private_types: &module.private_types,
            named_declarations: &module.named_declarations,
            trait_contracts: &module.trait_contracts,
            native_declarations: &module.native_declarations,
        }
    }
}

impl AbiDeclarations<'_> {
    /// Collect explicit declarations and implicit names actually owned by these
    /// records. This inventories identities, not visibility or executable proofs.
    /// The caller still verifies the ABI, and contributes executable-only records.
    pub fn collect(
        self,
        module: &ModuleIdentity,
        cancel: &CancellationToken,
    ) -> Result<HashSet<DefinitionId>, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let root = DefinitionId::root(module.clone()).map_err(identity_error)?;
        let mut inventory = Inventory {
            module,
            cancel,
            ids: HashSet::new(),
        };
        inventory.add(root.clone())?;
        for item in self.public_items {
            check_cancel(cancel)?;
            match item {
                PublicItem::Function(function) => {
                    inventory.child(&root, DefinitionKind::Function, &function.name)?;
                }
                PublicItem::Const(constant) => {
                    inventory.child(&root, DefinitionKind::Const, &constant.name)?;
                }
                PublicItem::Static(record) => inventory.add(record.declaration.clone())?,
                PublicItem::Type(record) => {
                    let id = inventory.child(&root, record.kind.definition_kind(), &record.name)?;
                    inventory.nominal(&id, record)?;
                }
                PublicItem::Trait(record) => {
                    let id = inventory.child(&root, DefinitionKind::Trait, &record.name)?;
                    inventory.interface(&id, record)?;
                }
                PublicItem::InterfaceTable(record) => {
                    inventory.add(record.declaration.clone())?;
                    inventory.methods(&record.declaration, &record.methods)?;
                    for family in &record.associated_type_families {
                        inventory.child(
                            &record.declaration,
                            DefinitionKind::AssociatedType,
                            family
                                .declaration
                                .name()
                                .ok_or(DefinitionReferenceError::InvalidContract)?,
                        )?;
                    }
                    for constant in &record.associated_consts {
                        inventory.child(
                            &record.declaration,
                            DefinitionKind::Const,
                            &constant.name,
                        )?;
                    }
                }
                PublicItem::InherentTable(record) => {
                    inventory.add(record.declaration.clone())?;
                    inventory.methods(&record.declaration, &record.methods)?;
                }
            }
        }
        for record in self.private_types {
            inventory.add(record.declaration.clone())?;
            inventory.nominal(&record.declaration, &record.definition)?;
        }
        for record in self.named_declarations {
            inventory.add(record.declaration.clone())?;
        }
        for record in self.trait_contracts {
            inventory.add(record.declaration.clone())?;
            inventory.interface(&record.declaration, &record.abi)?;
        }
        for record in self.native_declarations {
            inventory.add(record.declaration.clone())?;
            // A provider entry can have a different name or parent than the
            // script declaration. Foreign bindings remain references to their owner.
            if let CallableImplementation::Native(binding) = &record.function.implementation
                && binding.module() == module
            {
                if !matches!(
                    binding.kind(),
                    Some(DefinitionKind::Function | DefinitionKind::Method)
                ) {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
                inventory.add(binding.clone())?;
            }
        }
        Ok(inventory.ids)
    }
}

/// Reject any exact reference absent from the local or admitted dependency inventory.
/// These inventories must be collected independently of the references being checked.
pub fn validate_membership(
    record: &impl DefinitionReferences,
    declared: &HashSet<DefinitionId>,
    imported: &HashSet<DefinitionId>,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    check_cancel(cancel)?;
    record.visit_definition_ids(
        &mut |id| {
            check_cancel(cancel)?;
            if declared.contains(id) || imported.contains(id) {
                Ok(())
            } else {
                Err(DefinitionReferenceError::InvalidContract)
            }
        },
        cancel,
    )
}

struct Inventory<'a> {
    module: &'a ModuleIdentity,
    cancel: &'a CancellationToken,
    ids: HashSet<DefinitionId>,
}

impl Inventory<'_> {
    fn add(&mut self, id: DefinitionId) -> Result<(), DefinitionReferenceError> {
        check_cancel(self.cancel)?;
        if id.module() != self.module {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        self.ids.insert(id);
        if self.ids.len() > MAX_PORTABLE_IDENTITY_RECORDS {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        Ok(())
    }

    fn child(
        &mut self,
        parent: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
    ) -> Result<DefinitionId, DefinitionReferenceError> {
        let id = parent.child(kind, name, 0).map_err(identity_error)?;
        self.add(id.clone())?;
        Ok(id)
    }

    fn member(
        &mut self,
        owner: &DefinitionId,
        member: &DefinitionId,
        kind: DefinitionKind,
    ) -> Result<(), DefinitionReferenceError> {
        if member.parent() != Some(owner)
            || member.kind() != Some(kind)
            || member.occurrence() != Some(0)
        {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        self.add(member.clone())
    }

    fn methods(
        &mut self,
        owner: &DefinitionId,
        methods: &[FnDecl],
    ) -> Result<(), DefinitionReferenceError> {
        for method in methods {
            self.child(owner, DefinitionKind::Method, &method.name)?;
        }
        Ok(())
    }

    fn nominal(
        &mut self,
        owner: &DefinitionId,
        record: &TypeDef,
    ) -> Result<(), DefinitionReferenceError> {
        for field in &record.fields {
            self.child(owner, DefinitionKind::Field, &field.name)?;
        }
        for variant in &record.variants {
            self.child(owner, DefinitionKind::Variant, &variant.name)?;
        }
        Ok(())
    }

    fn interface(
        &mut self,
        owner: &DefinitionId,
        record: &TraitDef,
    ) -> Result<(), DefinitionReferenceError> {
        self.methods(owner, &record.methods)?;
        for member in &record.associated_types {
            self.member(owner, &member.declaration, DefinitionKind::AssociatedType)?;
        }
        for member in &record.associated_consts {
            self.member(owner, &member.declaration, DefinitionKind::Const)?;
        }
        Ok(())
    }
}

pub(crate) fn last_segment(id: &DefinitionId) -> Option<DefinitionSegment<'_>> {
    Some(DefinitionSegment {
        name: id.name()?,
        kind: id.kind()?,
        occurrence: id.occurrence()?,
    })
}

pub(crate) fn identity_error(_: DefinitionIdError) -> DefinitionReferenceError {
    DefinitionReferenceError::LimitExceeded
}

pub(crate) fn wire_error(error: PortableDefinitionError) -> DefinitionReferenceError {
    match error {
        PortableDefinitionError::RecordLimit | PortableDefinitionError::InvalidIdentity(_) => {
            DefinitionReferenceError::LimitExceeded
        }
        PortableDefinitionError::InvalidRecord | PortableDefinitionError::InvalidReference => {
            DefinitionReferenceError::InvalidContract
        }
    }
}

#[cfg(test)]
mod tests;
