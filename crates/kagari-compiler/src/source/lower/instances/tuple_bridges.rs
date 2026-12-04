//! Shared intrinsic tuple tables carry explicit element capabilities.
use crate::source::lower::{
    MirLoweringError,
    instances::{InstancePlanner, InterfaceBridgeRequest},
};
use kagari_common::span::Span;
use kagari_contract::types::{InterfaceTableApplication, bridges::InterfaceTableKey};
use kagari_hir::types::{GenericParameterType, NominalType, TypeId};
use kagari_types::{
    language::Protocol,
    ty::{
        GenericParam,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
};
use std::num::NonZeroU32;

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
        let (_, tuple_protocol) = bare_tuple_protocol(interface)
            .ok_or(MirLoweringError::MissingBinding("tuple interface protocol"))?;
        if items.is_empty() {
            let declaration =
                self.intrinsic_interface_bridge(&TypeId::Tuple(vec![]), interface, span)?;
            return Ok(InterfaceTableApplication {
                key: declaration,
                arguments: vec![],
            });
        }
        let module = self.owner_identity().clone();
        let arity = NonZeroU32::try_from(
            u32::try_from(items.len())
                .map_err(|_| MirLoweringError::MissingBinding("tuple table arity"))?,
        )
        .map_err(|_| MirLoweringError::MissingBinding("tuple table arity"))?;
        let key = InterfaceTableKey::SharedTuple {
            module: module.clone(),
            protocol: tuple_protocol,
            arity,
        };
        if !self
            .interface_bridges
            .iter()
            .any(|request| request.key == key)
        {
            self.charge_layout_instance(span)?;
            let owner = BinderOwner::Tuple(Box::new(TupleBinder {
                module,
                protocol: tuple_protocol,
                arity: arity.get(),
                role: TupleBinderRole::Table,
            }));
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

            self.interface_instances.push(InterfaceTableApplication {
                key: key.clone(),
                arguments: parameters.iter().map(GenericParam::as_type).collect(),
            });
            self.interface_bridges.push(InterfaceBridgeRequest {
                origin: self.span_origin.clone(),
                key: key.clone(),
                parameters,
                receiver,
                interface: interface.clone(),
                span,
            });
        }
        Ok(InterfaceTableApplication {
            key,
            arguments: items.iter().map(|item| self.encode_type(item)).collect(),
        })
    }
}
