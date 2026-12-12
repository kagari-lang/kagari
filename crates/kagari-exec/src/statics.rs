//! Persistent storage contracts, independent of executable generation and live state.
use crate::{
    declarations::callable::CallableImplementation,
    exec_types::{
        ConcreteFunctionIdentity, ModuleContract, PublicItem,
        identity::last_segment,
        named::{
            NamedContract,
            correspondence::normalization::{DefinitionNormalization, NormalizeDefinitions},
        },
    },
};
pub mod wire;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_types::{
    ty::{Ty, validation::types_in_scope},
    visibility::Visibility,
};
use std::{collections::HashSet, slice};

/// A closed storage contract. Initializer code and current values are not public ABI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticContract {
    pub declaration: DefinitionId,
    pub supplier: ModuleIdentity,
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
    pub visibility: Visibility,
}

impl StaticContract {
    /// Check identity, lexical scope and durable type shape without executing code.
    pub fn valid(&self, cancel: &CancellationToken) -> bool {
        let view = &self.declaration;

        view.module() == &self.supplier
            && view.parent().is_some_and(|owner| {
                owner.is_root()
                    || (self.visibility == Visibility::Private
                        && matches!(
                            owner.kind(),
                            Some(DefinitionKind::Function | DefinitionKind::Method)
                        ))
            })
            && last_segment(view).is_some_and(|part| {
                part.kind == DefinitionKind::Static
                    && part.name == self.name
                    && part.occurrence == 0
            })
            && !self.name.is_empty()
            && self.ty.is_concrete()
            && types_in_scope(slice::from_ref(&self.ty), &[], cancel)
    }

    /// Match the complete body key to this checked storage declaration.
    pub fn accepts_initializer_identity(&self, identity: &ConcreteFunctionIdentity) -> bool {
        identity.initializes_static(&self.declaration)
    }

    /// A local cell follows the authored function, including its lexical children.
    pub fn local_owner(&self) -> Option<&DefinitionId> {
        self.declaration.parent().filter(|owner| !owner.is_root())
    }

    /// Check lexical ownership independently of the module's descriptor table.
    pub fn permits_body(&self, source: &DefinitionId) -> bool {
        self.local_owner()
            .is_none_or(|owner| owner.contains(source))
    }
}

/// An indexed binding to a declaration and its supplier's hidden initializer.
/// Importing modules repeat this verified descriptor, not the storage allocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticDescriptor<I> {
    pub contract: StaticContract,
    pub initializer: I,
}

/// Check declaration access once for the module's complete descriptor table.
/// An unused generic function can own a cell without a concrete application.
/// Inherited methods and relocated locals carry their authored lexical scope.
/// Each instruction must also pass [`StaticContract::permits_body`].
pub fn validate_access<I>(
    module: &ModuleIdentity,
    abi: &ModuleContract,
    slots: &[StaticDescriptor<I>],
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    let mut pending = HashSet::new();
    for slot in slots {
        check_cancel(cancel)?;
        let contract = &slot.contract;
        if let Some(owner) = contract.local_owner() {
            pending.insert(owner);
        } else if !contract.visibility.allows(&contract.supplier, module) {
            return Err(DefinitionReferenceError::InvalidContract);
        }
    }
    if pending.is_empty() {
        return Ok(());
    }
    for record in &abi.named_declarations {
        check_cancel(cancel)?;
        if matches!(&record.contract, NamedContract::Function(function)
            if function.implementation == CallableImplementation::Script)
        {
            pending.remove(&record.declaration);
        }
    }
    if pending.is_empty() {
        return Ok(());
    }
    for item in &abi.public_items {
        check_cancel(cancel)?;
        if let PublicItem::InterfaceTable(table) = item {
            for origin in &table.method_origins {
                check_cancel(cancel)?;
                if origin.authored.module() != module {
                    pending.remove(&origin.authored);
                }
            }
        }
    }
    for origin in &abi.function_origins {
        check_cancel(cancel)?;
        if origin.authored.module() != module {
            let mut source = Some(&origin.authored);
            while let Some(id) = source {
                pending.remove(id);
                source = id.parent();
            }
        }
    }
    if pending.is_empty() {
        Ok(())
    } else {
        Err(DefinitionReferenceError::InvalidContract)
    }
}

impl NormalizeDefinitions for StaticContract {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            declaration: mapper.reference(&self.declaration)?,
            supplier: self.supplier.clone(),
            name: self.name.clone(),
            ty: self.ty.normalize_definitions(mapper)?,
            mutable: self.mutable,
            visibility: self.visibility,
        })
    }
}

impl DefinitionReferences for StaticContract {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(&self.declaration)?;
        self.ty.visit_definition_ids(visit, cancel)
    }
}

impl<I: Clone> NormalizeDefinitions for StaticDescriptor<I> {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            contract: self.contract.normalize_definitions(mapper)?,
            initializer: self.initializer.clone(),
        })
    }
}

impl<I> DefinitionReferences for StaticDescriptor<I> {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.contract.visit_definition_ids(visit, cancel)
    }
}
