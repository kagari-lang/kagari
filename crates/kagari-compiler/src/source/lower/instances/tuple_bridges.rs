//! Shared intrinsic tuple tables carry explicit element capabilities.
use crate::source::lower::{
    MirLoweringError,
    instances::{InstancePlanner, InterfaceBridgeRequest, bridge_identities::BridgeKey},
};
use kagari_common::span::Span;
use kagari_contract::types::ConcreteFunctionIdentity;
use kagari_hir::types::{GenericParameterType, NominalType, TypeId};
use kagari_types::{language::Protocol, ty::GenericParam};

impl InstancePlanner<'_> {
    pub(super) fn tuple_interface_bridge(
        &mut self,
        items: &[TypeId],
        interface: &NominalType,
        span: Span,
    ) -> Result<ConcreteFunctionIdentity, MirLoweringError> {
        let protocol = Protocol::from_definition(&interface.declaration)
            .filter(|protocol| {
                matches!(
                    protocol,
                    Protocol::PartialEq | Protocol::Eq | Protocol::Hash
                )
            })
            .ok_or(MirLoweringError::MissingBinding("tuple interface protocol"))?;
        let existing = self
            .interface_bridges
            .iter()
            .find(|request| {
                request.parameters.len() == items.len()
                    && !request.parameters.is_empty()
                    && &request.interface == interface
            })
            .map(|request| request.declaration.clone());
        let declaration = if let Some(declaration) = existing {
            declaration
        } else {
            let root = self.output_root();
            self.charge_layout_instance(span)?;
            let declaration = self.bridge_identities.assign(
                root,
                self.module.headers().implementations.len(),
                BridgeKey::Tuple(items.len(), interface.clone()),
            )?;
            let parameters: Vec<_> = (0..items.len())
                .map(|position| GenericParam {
                    owner: declaration.clone(),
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
            self.interface_instances.push(ConcreteFunctionIdentity {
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
        Ok(ConcreteFunctionIdentity {
            declaration,
            arguments: items.iter().map(|item| self.encode_type(item)).collect(),
        })
    }
}
