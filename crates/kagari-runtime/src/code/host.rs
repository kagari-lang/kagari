//! Host operand preparation. Every carried descriptor must resolve at link
//! time; linked bodies retain only the adapters they actually call.

use std::{
    collections::{HashMap, hash_map::Entry},
    fmt::{self, Debug, Formatter},
    sync::Arc,
};

use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_bytecode::program::{
    CompactModule,
    contract::{ServiceRole, Shape},
};
use kagari_exec::declarations::host::HostFieldRef;
use kagari_types::ty::TyKind;

use crate::host::{BoundHostField, HostBindings, HostFault};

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

pub(super) struct ModuleHostFields(Vec<Arc<BoundHostField>>);

impl ModuleHostFields {
    pub(super) fn new(
        module: &CompactModule,
        bindings: Option<&HostBindings>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        for layout in &module.layouts {
            poll(cancel)?;
            if let Shape::Service {
                role: ServiceRole::Host,
                binding,
                ty,
            } = &layout.shape
            {
                let id = layout.declaration().expect("verified Host layout");
                let error = |source| LinkError::HostSchema {
                    declaration: id.clone(),
                    source,
                };
                // B2. The installed schema is a single zero-argument Host
                // application. A matching name cannot erase a different key.
                let schema = bindings
                    .ok_or_else(|| error(HostFault::MissingSchema))?
                    .schema_for_declaration(id)
                    .map_err(error)?;
                if ty != schema.ty()
                    || binding.owner != *id.module()
                    || !binding.arguments.is_empty()
                    || id.name() != Some(binding.symbol.as_str())
                {
                    return Err(error(HostFault::SchemaMismatch));
                }
            }
        }
        let mut fields = Vec::with_capacity(module.host_fields.len());
        for request in &module.host_fields {
            poll(cancel)?;
            let TyKind::Host(host) = request.owner.kind() else {
                unreachable!("verified Host field owner");
            };
            let id = host
                .declaration
                .child(DefinitionKind::Field, &request.binding, 0)
                .ok()
                .and_then(|id| HostFieldRef::new(id).ok())
                .ok_or_else(|| LinkError::HostField {
                    field: host.declaration.clone(),
                    source: HostFault::InvalidField,
                })?;
            let field = bindings
                .ok_or(HostFault::MissingSchema)
                .and_then(|b| b.link_field(&id, &module.identity, request))
                .map_err(|source| LinkError::HostField {
                    field: id.field().clone(),
                    source,
                })?;
            fields.push(field);
        }
        Ok(Self(fields))
    }
}

#[derive(Default)]
pub(super) struct BodyHostFields {
    indices: HashMap<u32, u32>,
    fields: Vec<Arc<BoundHostField>>,
}

impl BodyHostFields {
    pub(super) fn link(&mut self, wire: u32, module: &ModuleHostFields) -> u32 {
        match self.indices.entry(wire) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let index = self.fields.len() as u32;
                self.fields.push(Arc::clone(&module.0[wire as usize]));
                *entry.insert(index)
            }
        }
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
