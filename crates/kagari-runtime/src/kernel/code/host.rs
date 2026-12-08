//! Host operand preparation. Every carried descriptor must resolve at link
//! time; linked bodies retain only the adapters they actually call.

use std::{
    collections::{HashMap, hash_map::Entry},
    fmt::{self, Debug, Formatter},
    sync::Arc,
};

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_bytecode::compact::program::CompactModule;
use kagari_exec::declarations::{TypeDeclaration, host::HostFieldRef};

use crate::kernel::host::{BoundHostField, HostBindings, HostFault};

use super::{LinkError, poll};

#[derive(Clone, Default)]
pub(super) struct HostInstallation(Option<Arc<HostBindings>>);

impl HostInstallation {
    pub(super) fn new(bindings: Option<Arc<HostBindings>>) -> Self {
        Self(bindings)
    }

    pub(super) fn bindings(&self) -> Option<&HostBindings> {
        self.0.as_deref()
    }
}

impl Debug for HostInstallation {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HostInstallation")
            .field("installed", &self.0.is_some())
            .finish()
    }
}

pub(super) struct ModuleHostFields<'a> {
    bindings: Option<&'a HostBindings>,
    schemas: HashMap<&'a DefinitionId, &'a TypeDeclaration>,
    fields: &'a [HostFieldRef],
    linked: HashMap<u32, Arc<BoundHostField>>,
}

impl<'a> ModuleHostFields<'a> {
    pub(super) fn new(
        module: &'a CompactModule,
        bindings: Option<&'a HostBindings>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut schemas = HashMap::new();
        for schema in &module.external_types {
            poll(cancel)?;
            // Check exact installed schemas even for fieldless Host ingress.
            bindings
                .ok_or(HostFault::MissingSchema)
                .and_then(|bindings| bindings.schema(schema))
                .map_err(|source| LinkError::HostSchema {
                    declaration: schema.declaration.clone(),
                    source,
                })?;
            schemas.insert(&schema.declaration, schema);
        }
        let mut linked = Self {
            bindings,
            schemas,
            fields: &module.host_fields,
            linked: HashMap::new(),
        };
        for (wire, _) in module.host_fields.iter().enumerate() {
            poll(cancel)?;
            linked.field(wire as u32)?;
        }
        Ok(linked)
    }

    fn field(&mut self, wire: u32) -> Result<&Arc<BoundHostField>, LinkError> {
        Ok(match self.linked.entry(wire) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let field = &self.fields[wire as usize];
                let schema = self.schemas[field.owner()];
                let bindings = self
                    .bindings
                    .expect("verified Host field has a linked schema");
                let bound =
                    bindings
                        .link_field(field, schema)
                        .map_err(|source| LinkError::HostField {
                            field: field.field().clone(),
                            source,
                        })?;
                entry.insert(bound)
            }
        })
    }
}

#[derive(Default)]
pub(super) struct BodyHostFields {
    indices: HashMap<u32, u32>,
    fields: Vec<Arc<BoundHostField>>,
}

impl BodyHostFields {
    pub(super) fn link(
        &mut self,
        wire: u32,
        module: &mut ModuleHostFields<'_>,
    ) -> Result<u32, LinkError> {
        Ok(match self.indices.entry(wire) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let index = u32::try_from(self.fields.len())
                    .expect("verified module bounds Host field descriptors");
                self.fields.push(Arc::clone(module.field(wire)?));
                *entry.insert(index)
            }
        })
    }

    pub(super) fn finish(self) -> HostFields {
        HostFields(self.fields.into_boxed_slice())
    }
}

pub(super) struct HostFields(Box<[Arc<BoundHostField>]>);

impl HostFields {
    pub(super) fn get(&self, index: u32) -> &BoundHostField {
        &self.0[index as usize]
    }
}

impl Debug for HostFields {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HostFields")
            .field("count", &self.0.len())
            .finish()
    }
}
