//! Retained update products enter the same bounded queues as checked source calls.

use crate::source::lower::{
    MirLoweringError,
    instances::{InstancePlanner, is_bare_tuple_protocol},
};
use kagari_base::span::Span;
use kagari_exec::{
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry, InterfaceTableApplication,
        bridges::{InterfaceTableKey, ProtocolHelper},
    },
    updates::DemandRequests,
};

use kagari_types::ty::TyKind;

impl InstancePlanner<'_> {
    pub(in crate::source::lower) fn request_products(
        &mut self,
        requests: &DemandRequests,
    ) -> Result<(), MirLoweringError> {
        let span = Span::default();
        for ty in &requests.layouts {
            self.check()?;
            self.layout_roots.push(((ty).clone(), span));
        }
        for request in &requests.functions {
            self.check()?;
            if self.request_protocol_helper(request, span)?
                || self.request_tuple_wrapper(request, span)?
            {
                continue;
            }
            if !self.owns(&request.declaration) {
                return Err(MirLoweringError::MissingBinding("requested instance owner"));
            }
            let arguments = request.arguments.to_vec();
            if !self.prepare_native_target(&request.declaration, &arguments, span)? {
                self.enqueue_interface_method(&request.declaration, &arguments, span)?;
            }
        }
        for witness in &requests.native_witnesses {
            self.prepare_native_witness(witness, span)?;
        }
        for request in &requests.constructions {
            self.request_construction(request, span)?;
        }

        Ok(())
    }

    fn request_protocol_helper(
        &mut self,
        request: &ConcreteFunctionIdentity,
        span: Span,
    ) -> Result<bool, MirLoweringError> {
        let Some(GeneratedEntry::ProtocolHelper(helper)) = request.generated.as_deref() else {
            return Ok(false);
        };
        let invalid = || MirLoweringError::MissingBinding("retained protocol helper placement");
        let module = self.owner_identity();
        if !request.valid_placement(module) {
            return Err(invalid());
        }
        let ProtocolHelper::Closed {
            protocol,
            receiver,
            interface,
        } = helper;
        let id = self.enqueue_protocol_body(
            module.clone(),
            *protocol,
            receiver,
            span,
            interface.as_ref(),
        )?;
        if self.instances[id.index()].lower(self.catalog, self.options, span)? != *request {
            return Err(invalid());
        }
        Ok(true)
    }

    fn request_tuple_wrapper(
        &mut self,
        request: &ConcreteFunctionIdentity,
        span: Span,
    ) -> Result<bool, MirLoweringError> {
        let Some(GeneratedEntry::BridgeWrapper(wrapper)) = request.generated.as_deref() else {
            return Ok(false);
        };
        let InterfaceTableKey::Intrinsic(key) = &wrapper.table else {
            return Ok(false);
        };
        if !matches!(key.receiver.kind(), TyKind::Tuple(_))
            || !is_bare_tuple_protocol(&key.interface)
        {
            return Ok(false);
        }
        if !request.valid_placement(self.owner_identity())
            || self.catalog.trait_method(&wrapper.member).is_none()
        {
            return Err(MirLoweringError::MissingBinding("retained tuple wrapper"));
        }
        self.request_construction(
            &InterfaceTableApplication {
                key: wrapper.table.clone(),
                arguments: vec![],
            },
            span,
        )?;
        Ok(true)
    }

    fn request_construction(
        &mut self,
        request: &InterfaceTableApplication,
        span: Span,
    ) -> Result<(), MirLoweringError> {
        self.check()?;
        let invalid = || MirLoweringError::MissingBinding("requested interface table");
        if request.key.module() != self.owner_identity() || !request.key.valid() {
            return Err(invalid());
        }
        let declaration = match &request.key {
            InterfaceTableKey::Authored(id) => id,
            InterfaceTableKey::Intrinsic(key) if request.arguments.is_empty() => {
                if matches!(key.receiver.kind(), TyKind::Tuple(_))
                    && is_bare_tuple_protocol(&key.interface)
                {
                    let applies = self.catalog.intrinsic_implementation(
                        &key.interface,
                        &key.receiver,
                        &Default::default(),
                        &self.options.cancel,
                    );
                    self.check()?;
                    if !applies {
                        return Err(invalid());
                    }
                    self.require_parent_interfaces(
                        &key.receiver,
                        &key.interface,
                        &Default::default(),
                        span,
                    )?;
                }
                let key = self.intrinsic_interface_bridge(&key.receiver, &key.interface, span)?;
                return if key == request.key {
                    Ok(())
                } else {
                    Err(invalid())
                };
            }
            _ => return Err(invalid()),
        };
        if self.catalog.implementation_signature(declaration).is_none() {
            return Err(MirLoweringError::MissingBinding(
                "requested interface table",
            ));
        }
        let arguments = request.arguments.to_vec();
        self.record_interface(declaration, &arguments, span)
    }
}
