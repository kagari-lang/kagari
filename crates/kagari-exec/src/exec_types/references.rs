//! Identity traversal of the owning ABI records.
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions, map_sequence,
};
use crate::exec_types::{
    CallableAdapterKey, ConcreteFunctionIdentity, GeneratedEntry, InterfaceTable,
    InterfaceTableApplication, MAX_EXECUTABLE_NESTING, ModuleContract, PublicItem, TraitContract,
    bridges::{BridgeWrapper, InterfaceTableKey, ProtocolHelper},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl NormalizeDefinitions for ModuleContract {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(ModuleContract {
            native_declarations: map_sequence(&self.native_declarations, |value| {
                (value).normalize_definitions(mapper)
            })?,
            public_items: map_sequence(&self.public_items, |value| {
                (value).normalize_definitions(mapper)
            })?,
            private_types: self.private_types.normalize_definitions(mapper)?,
            named_declarations: self.named_declarations.normalize_definitions(mapper)?,
            function_origins: self.function_origins.normalize_definitions(mapper)?,
            trait_references: map_sequence(&self.trait_references, |value| {
                (value).normalize_definitions(mapper)
            })?,
            trait_contracts: map_sequence(&self.trait_contracts, |value| {
                (value).normalize_definitions(mapper)
            })?,
        })
    }
}

impl DefinitionReferences for ModuleContract {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for value0 in &self.native_declarations {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.public_items {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        self.private_types.visit_definition_ids(visit, cancel)?;
        self.named_declarations
            .visit_definition_ids(visit, cancel)?;
        self.function_origins.visit_definition_ids(visit, cancel)?;
        for value0 in &self.trait_references {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.trait_contracts {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl NormalizeDefinitions for PublicItem {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(match self {
            Self::Function(field0) => PublicItem::Function((field0).normalize_definitions(mapper)?),
            Self::Const(field0) => PublicItem::Const((field0).normalize_definitions(mapper)?),
            Self::Static(value) => PublicItem::Static(value.normalize_definitions(mapper)?),
            Self::Type(field0) => PublicItem::Type((field0).normalize_definitions(mapper)?),
            Self::Trait(field0) => PublicItem::Trait((field0).normalize_definitions(mapper)?),
            Self::InherentTable(table) => {
                PublicItem::InherentTable(Box::new(table.normalize_definitions(mapper)?))
            }
            Self::InterfaceTable(field0) => PublicItem::InterfaceTable(Box::new(
                ((field0).as_ref()).normalize_definitions(mapper)?,
            )),
        })
    }
}

impl DefinitionReferences for PublicItem {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        match self {
            Self::Function(field0) => {
                (field0).visit_definition_ids(visit, cancel)?;
            }
            Self::Static(value) => value.visit_definition_ids(visit, cancel)?,
            Self::Const(field0) => {
                (field0).visit_definition_ids(visit, cancel)?;
            }
            Self::Type(field0) => {
                (field0).visit_definition_ids(visit, cancel)?;
            }
            Self::Trait(field0) => {
                (field0).visit_definition_ids(visit, cancel)?;
            }
            Self::InherentTable(table) => table.visit_definition_ids(visit, cancel)?,
            Self::InterfaceTable(field0) => {
                ((field0).as_ref()).visit_definition_ids(visit, cancel)?;
            }
        }
        Ok(())
    }
}

impl NormalizeDefinitions for InterfaceTable {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(InterfaceTable {
            method_origins: self.method_origins.normalize_definitions(mapper)?,
            associated_type_families: map_sequence(&self.associated_type_families, |value| {
                (value).normalize_definitions(mapper)
            })?,
            associated_consts: map_sequence(&self.associated_consts, |value| {
                (value).normalize_definitions(mapper)
            })?,
            key: self.key.normalize_definitions(mapper)?,
            name: self.name.clone(),
            generic_params: map_sequence(&self.generic_params, |value| {
                (value).normalize_definitions(mapper)
            })?,
            bounds: map_sequence(&self.bounds, |value| (value).normalize_definitions(mapper))?,
            trait_type: self.trait_type.normalize_definitions(mapper)?,
            for_type: self.for_type.normalize_definitions(mapper)?,
            methods: map_sequence(&self.methods, |value| (value).normalize_definitions(mapper))?,
        })
    }
}

impl DefinitionReferences for InterfaceTable {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.method_origins.visit_definition_ids(visit, cancel)?;
        for value0 in &self.associated_type_families {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.associated_consts {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        self.key.visit_definition_ids(visit, cancel)?;
        for value0 in &self.generic_params {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.bounds {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        self.trait_type.visit_definition_ids(visit, cancel)?;
        self.for_type.visit_definition_ids(visit, cancel)?;
        for value0 in &self.methods {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl NormalizeDefinitions for TraitContract {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(TraitContract {
            declaration: mapper.reference(&self.declaration)?,
            abi: self.abi.normalize_definitions(mapper)?,
        })
    }
}

impl DefinitionReferences for TraitContract {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(&self.declaration)?;
        self.abi.visit_definition_ids(visit, cancel)?;
        Ok(())
    }
}

impl NormalizeDefinitions for ConcreteFunctionIdentity {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        let mut entries = Vec::new();
        let mut identity = self;
        loop {
            mapper.check()?;
            if entries.len() == MAX_EXECUTABLE_NESTING {
                return Err(DefinitionReferenceError::LimitExceeded);
            }
            entries.push(identity);
            let Some(parent) = identity.enclosing() else {
                break;
            };
            identity = parent;
        }
        let mut mapped: Option<Self> = None;
        for entry in entries.into_iter().rev() {
            let generated = match (entry.generated.as_deref(), mapped) {
                (None, None) => None,
                (Some(GeneratedEntry::RelocatedLocal { authored }), None) => Some(
                    GeneratedEntry::RelocatedLocal {
                        authored: mapper.reference(authored)?,
                    }
                    .into(),
                ),
                (Some(GeneratedEntry::BridgeWrapper(key)), None) => Some(
                    GeneratedEntry::BridgeWrapper(BridgeWrapper {
                        table: key.table.normalize_definitions(mapper)?,
                        member: mapper.reference(&key.member)?,
                    })
                    .into(),
                ),
                (Some(GeneratedEntry::ProtocolHelper(helper)), None) => Some(
                    GeneratedEntry::ProtocolHelper(match helper {
                        ProtocolHelper::SharedTuple { .. } => helper.clone(),
                        ProtocolHelper::Closed {
                            protocol,
                            receiver,
                            interface,
                        } => ProtocolHelper::Closed {
                            protocol: *protocol,
                            receiver: receiver.normalize_definitions(mapper)?,
                            interface: interface
                                .as_ref()
                                .map(|interface| interface.normalize_definitions(mapper))
                                .transpose()?,
                        },
                    })
                    .into(),
                ),
                (Some(key), Some(parent)) => Some(
                    match key {
                        GeneratedEntry::CallableAdapter(key) => {
                            GeneratedEntry::CallableAdapter(CallableAdapterKey {
                                owner: parent.into(),
                                site: key.site,
                                receiver: key.receiver.normalize_definitions(mapper)?,
                                interface: key.interface.normalize_definitions(mapper)?,
                            })
                        }
                        GeneratedEntry::Closure { site, kind, .. } => GeneratedEntry::Closure {
                            owner: parent.into(),
                            site: *site,
                            kind: *kind,
                        },
                        GeneratedEntry::AsyncResume { .. } => GeneratedEntry::AsyncResume {
                            factory: parent.into(),
                        },
                        GeneratedEntry::RelocatedLocal { .. }
                        | GeneratedEntry::ProtocolHelper(_)
                        | GeneratedEntry::BridgeWrapper(_) => {
                            return Err(DefinitionReferenceError::InvalidContract);
                        }
                    }
                    .into(),
                ),
                _ => return Err(DefinitionReferenceError::InvalidContract),
            };
            mapped = Some(Self {
                declaration: mapper.reference(&entry.declaration)?,
                arguments: map_sequence(&entry.arguments, |value| {
                    value.normalize_definitions(mapper)
                })?,
                generated,
            });
        }
        mapped.ok_or(DefinitionReferenceError::InvalidContract)
    }
}

impl DefinitionReferences for ConcreteFunctionIdentity {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        let mut identity = self;
        for _ in 0..MAX_EXECUTABLE_NESTING {
            check_cancel(cancel)?;
            visit(&identity.declaration)?;
            identity.arguments.visit_definition_ids(visit, cancel)?;
            let Some(entry) = identity.generated.as_deref() else {
                return Ok(());
            };
            match entry {
                GeneratedEntry::RelocatedLocal { authored } => visit(authored)?,
                GeneratedEntry::BridgeWrapper(wrapper) => {
                    wrapper.table.visit_definition_ids(visit, cancel)?;
                    visit(&wrapper.member)?;
                }
                GeneratedEntry::CallableAdapter(adapter) => {
                    adapter.receiver.visit_definition_ids(visit, cancel)?;
                    adapter.interface.visit_definition_ids(visit, cancel)?;
                }
                GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                    receiver,
                    interface,
                    ..
                }) => {
                    receiver.visit_definition_ids(visit, cancel)?;
                    if let Some(interface) = interface {
                        interface.visit_definition_ids(visit, cancel)?;
                    }
                }
                _ => {}
            }
            let Some(parent) = entry.enclosing() else {
                return Ok(());
            };
            identity = parent;
        }
        Err(DefinitionReferenceError::LimitExceeded)
    }
}

impl NormalizeDefinitions for InterfaceTableKey {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(match self {
            Self::Authored(id) => Self::Authored(mapper.reference(id)?),
            Self::SharedTuple { .. } => self.clone(),
            Self::Intrinsic(key) => Self::intrinsic(
                key.module.clone(),
                key.receiver.normalize_definitions(mapper)?,
                key.interface.normalize_definitions(mapper)?,
            ),
        })
    }
}

impl DefinitionReferences for InterfaceTableKey {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        match self {
            Self::Authored(id) => visit(id),
            Self::Intrinsic(key) => {
                visit(
                    &DefinitionId::root(key.module.clone())
                        .map_err(|_| DefinitionReferenceError::InvalidContract)?,
                )?;
                key.receiver.visit_definition_ids(visit, cancel)?;
                key.interface.visit_definition_ids(visit, cancel)
            }
            Self::SharedTuple { module, .. } => visit(
                &DefinitionId::root(module.clone())
                    .map_err(|_| DefinitionReferenceError::InvalidContract)?,
            ),
        }
    }
}

impl NormalizeDefinitions for InterfaceTableApplication {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(Self {
            key: self.key.normalize_definitions(mapper)?,
            arguments: self.arguments.normalize_definitions(mapper)?,
        })
    }
}

impl DefinitionReferences for InterfaceTableApplication {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.key.visit_definition_ids(visit, cancel)?;
        for argument in &self.arguments {
            argument.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}
