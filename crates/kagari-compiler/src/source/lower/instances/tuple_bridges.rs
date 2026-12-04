//! Shared intrinsic tuple tables carry explicit element capabilities.
use crate::source::lower::{
    MirLoweringError,
    instances::{InstancePlanner, InterfaceBridgeRequest, bridge_identities::BridgeKey},
};
use kagari_common::span::Span;
use kagari_contract::types::InterfaceTableApplication;
use kagari_hir::types::{GenericParameterType, NominalType, TypeId};
use kagari_types::{
    language::Protocol,
    ty::{
        GenericParam,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
};

pub(super) fn tuple_protocol(protocol: Protocol) -> Option<TupleProtocol> {
    Some(match protocol {
        Protocol::PartialEq => TupleProtocol::PartialEq,
        Protocol::Eq => TupleProtocol::Eq,
        Protocol::Hash => TupleProtocol::Hash,
        _ => return None,
    })
}

pub(in crate::source::lower) fn bare_tuple_protocol(
    interface: &NominalType,
) -> Option<(Protocol, TupleProtocol)> {
    if !interface.arguments.is_empty() || !interface.associated_types.is_empty() {
        return None;
    }
    let protocol = Protocol::from_definition(&interface.declaration)?;
    Some((protocol, tuple_protocol(protocol)?))
}

impl InstancePlanner<'_> {
    pub(super) fn tuple_interface_bridge(
        &mut self,
        items: &[TypeId],
        interface: &NominalType,
        span: Span,
    ) -> Result<InterfaceTableApplication, MirLoweringError> {
        let (protocol, tuple_protocol) = bare_tuple_protocol(interface)
            .ok_or(MirLoweringError::MissingBinding("tuple interface protocol"))?;
        if items.is_empty() {
            let declaration =
                self.intrinsic_interface_bridge(&TypeId::Tuple(vec![]), interface, span)?;
            return Ok(InterfaceTableApplication {
                declaration,
                arguments: vec![],
            });
        }
        let root = self.output_root();
        let owner = BinderOwner::Tuple(Box::new(TupleBinder {
            module: root.module().clone(),
            protocol: tuple_protocol,
            arity: u32::try_from(items.len())
                .map_err(|_| MirLoweringError::MissingBinding("tuple table arity"))?,
            role: TupleBinderRole::Table,
        }));
        let existing = self
            .interface_bridges
            .iter()
            .find(|request| {
                request
                    .parameters
                    .first()
                    .is_some_and(|parameter| parameter.owner == owner)
            })
            .map(|request| request.declaration.clone());
        let declaration = if let Some(declaration) = existing {
            declaration
        } else {
            self.charge_layout_instance(span)?;
            let declaration = self.bridge_identities.assign(
                root,
                self.module.headers().implementations.len(),
                BridgeKey::Tuple(items.len(), interface.clone()),
            )?;
            let parameters: Vec<_> = (0..items.len())
                .map(|position| GenericParam {
                    owner: owner.clone(),
                    position,
                })
                .collect();
            let receiver = TypeId::Tuple(
                parameters
                    .iter()
                    .map(|parameter| {
                        TypeId::Generic(GenericParameterType {
                            owner: parameter.owner.clone(),
                            position: parameter.position,
                            name: format!("T{}", parameter.position),
                        })
                    })
                    .collect(),
            );
            if protocol != Protocol::Eq {
                self.enqueue_selected_protocol(protocol, &receiver, interface, span, true)?;
            }
            self.interface_instances.push(InterfaceTableApplication {
                declaration: declaration.clone(),
                arguments: parameters.iter().map(GenericParam::as_type).collect(),
            });
            self.interface_bridges.push(InterfaceBridgeRequest {
                origin: self.span_origin.clone(),
                declaration: declaration.clone(),
                parameters,
                receiver,
                interface: interface.clone(),
                span,
            });
            declaration
        };
        Ok(InterfaceTableApplication {
            declaration,
            arguments: items.iter().map(|item| self.encode_type(item)).collect(),
        })
    }
}
